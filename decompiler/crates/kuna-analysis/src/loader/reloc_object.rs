//! (kuna) Relocatable-object (`.o` / `.obj`) load-layout + relocation engine —
//! the loader-tier capability angr's CLE `ELF` backend has and kuna lacked.
//!
//! ## Why this exists
//!
//! A linked image (`ET_EXEC`/`ET_DYN`, a PE) says where its bytes live, so the
//! faithful [`crate::loadimage_object`] backend builds its byte map from
//! `file.segments()`.  A **relocatable object** — the `.o`/`.obj` a compiler
//! emits before link — does not, and each format fails that differently:
//!
//! - an ELF `ET_REL` has *no program headers* (`readelf -l ptx.o` → "There are no
//!   program headers in this file"), so `file.segments()` is empty, the byte map
//!   is empty, and **every** function fails to lift (`Unable to load N bytes`);
//! - a COFF `.obj` *does* present its sections as segments, but every one of them
//!   at VMA 0 — so the byte map is whichever section happens to sort first, and
//!   with MSVC function-level linking (`/Gy`, one COMDAT `.text` per function)
//!   all but one function collapse onto address 0 and vanish.
//!
//! angr's CLE loader instead lays the memory-resident sections out at a synthetic
//! base, applies the relocations, and binds the symbols, so an object decompiles
//! fully.  This module reproduces exactly that, format-neutrally: which sections
//! are memory-resident is the [`ObjectFormat::is_alloc_section`] question, and
//! everything below it is shared.
//!
//! ## What it does (the angr CLE relocatable path, distilled)
//!
//! 1. **Section layout.** Each memory-resident section (`.text`, `.text.startup`,
//!    `.rodata*`, `.data*`, `.bss`, and every COFF COMDAT `.text$mn`) is assigned
//!    a non-overlapping load VMA above [`RELOC_BASE`] (`0x400000`, matching angr's
//!    default so the testcase's `0x400660` lines up), respecting each section's
//!    alignment.  Initialized bytes are snapshotted; `NOBITS` (`.bss`) is
//!    zero-filled.
//! 2. **Relocations.** For each laid-out section, every relocation that applies
//!    to it is resolved and patched into the snapshotted bytes. Generic
//!    absolute, relative, PLT-relative, and image-offset fields support
//!    8/16/32/64-bit widths in the object's byte order. [`super::reloc_apply`]
//!    additionally decodes ARM branch/data fields, AArch64 branch/page/low-12
//!    fields, PowerPC branch, 16-bit half and TOC fields, and 32-bit SPARC
//!    call, `sethi`/`or` split-immediate, and `DISP32` fields, and Hexagon
//!    branch, `immext` and GOT fields against a synthetic GOT, without
//!    overwriting opcode bits. MIPS fields, with o32's paired `HI16`/`LO16`
//!    addends and the `$gp`-relative and GOT forms against a synthetic `_gp`
//!    and GOT laid out between the other sections and the small data, are
//!    [`super::kuna_mipsreloc`]'s. A PowerPC64 ELFv1 function symbol names an
//!    `.opd` descriptor; it is registered, and called, at the descriptor's code.
//!    `A` is the entry's addend for a RELA table and the in-place field value for
//!    a REL-style one (COFF, 32-bit ELF). Entries that cannot be applied are left
//!    untouched and grouped by architecture, relocation type, and failure
//!    reason. One bounded report per public load carries exact counts, at most
//!    eight groups, and at most three samples per group.
//! 3. **Symbol rebasing + externs.** Each defined function symbol is shifted from
//!    its section-relative `st_value` to `section_load_vma + st_value`; each
//!    *undefined* referenced symbol (an external like `xmalloc`/`strlen`) is
//!    assigned a synthetic address in an "extern" area above the laid-out
//!    sections (the angr extern-object analog) and, when it is a function,
//!    registered as a function symbol so the call renders by name.
//!
//! The result is fed back into [`crate::loadimage_object::ObjectLoadImage`] as the
//! same `(segments, sections, funcsyms)` triple the linked path produces, so the
//! rest of the loader (`load_fill`, `getNextSection`, `getReadonly`,
//! `getNextSymbol`) is unchanged.

use std::collections::HashMap;

use object::read::{Object, ObjectSection, ObjectSymbol};
use object::{
    Architecture, RelocationFlags, RelocationTarget, SectionIndex, SectionKind, SymbolIndex,
    SymbolKind, SymbolSection,
};

use super::format::ObjectFormat;
use super::kuna_mipsreloc;
use super::reloc_apply::{self, RelocationFailure};

/// Synthetic load base for the first `SHF_ALLOC` section (angr's CLE default for
/// a relocatable object, so a `.o` lifted by kuna and by angr share addresses).
pub const RELOC_BASE: u64 = 0x40_0000;

/// One section in the synthetic relocatable-object address space.
///
/// The object-file coordinates are retained alongside the synthetic VMA so
/// front-ends can present stable selectors such as `.text+0x24` without
/// exposing the loader's implementation address as though it came from the
/// input file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocSectionInfo {
    pub index: usize,
    pub name: String,
    pub vma: u64,
    pub size: u64,
}

/// Provenance for a function symbol in a relocatable object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelocSymbolInfo {
    pub name: String,
    pub vma: u64,
    pub section_index: Option<usize>,
    pub section_name: Option<String>,
    pub section_offset: Option<u64>,
    pub binding: String,
    pub undefined: bool,
}

/// The most zero-fill one object's layout will allocate for bytes its file does
/// not hold (`SHT_NOBITS`, or a section extent past the end of the file). A
/// section header declares that size freely, so it is a claim, not a length.
/// Code gets none: bytes the file does not hold are not instructions.
const ZERO_FILL_LIMIT: u64 = 256 << 20;

const DIAGNOSTIC_SAMPLE_LIMIT: usize = 3;
const DIAGNOSTIC_GROUP_LIMIT: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RelocDiagnosticKey {
    architecture: Architecture,
    r_type: Option<u32>,
    reason: RelocationFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RelocDiagnosticGroup {
    key: RelocDiagnosticKey,
    count: usize,
    samples: Vec<(u64, u64)>,
}

/// Bounded-detail relocation failures. Counts are exact, while only a few
/// addresses per architecture/type/reason group are retained for display.
#[derive(Debug, Clone, Default)]
pub struct RelocDiagnostics {
    groups: HashMap<RelocDiagnosticKey, RelocDiagnosticGroup>,
    total: usize,
    truncated: Vec<TruncatedSection>,
    truncated_total: usize,
}

/// A section laid out shorter than its header declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatedSection {
    pub name: String,
    pub declared: u64,
    pub laid: u64,
}

impl RelocDiagnostics {
    fn record(
        &mut self,
        architecture: Architecture,
        r_type: Option<u32>,
        reason: RelocationFailure,
        section_vma: u64,
        offset: u64,
    ) {
        self.total += 1;
        let key = RelocDiagnosticKey {
            architecture,
            r_type,
            reason,
        };
        let group = self
            .groups
            .entry(key.clone())
            .or_insert_with(|| RelocDiagnosticGroup {
                key,
                count: 0,
                samples: Vec::new(),
            });
        group.count += 1;
        if group.samples.len() < DIAGNOSTIC_SAMPLE_LIMIT {
            group.samples.push((section_vma, offset));
        }
    }

    fn record_truncated(&mut self, name: &str, declared: u64, laid: u64) {
        self.truncated_total += 1;
        if self.truncated.len() < DIAGNOSTIC_GROUP_LIMIT {
            self.truncated.push(TruncatedSection { name: name.to_string(), declared, laid });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0 && self.truncated_total == 0
    }

    /// The sections laid out short, up to the display limit.
    pub fn truncated_sections(&self) -> &[TruncatedSection] {
        &self.truncated
    }

    pub fn total(&self) -> usize {
        self.total
    }

    /// Render a fixed-size diagnostic report. The number of relocation records
    /// affects counts only, never the number of emitted stderr lines.
    pub fn report_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .truncated
            .iter()
            .map(|t| {
                format!(
                    "section {:?} declares {:#x} byte(s), more than the file holds; laid out {:#x} \
                     (code is not zero-filled, data up to {:#x} per object)",
                    t.name, t.declared, t.laid, ZERO_FILL_LIMIT
                )
            })
            .collect();
        if self.truncated_total > self.truncated.len() {
            lines.push(format!(
                "{} more truncated section(s) suppressed",
                self.truncated_total - self.truncated.len()
            ));
        }
        if self.total == 0 {
            return lines;
        }
        let mut groups: Vec<&RelocDiagnosticGroup> = self.groups.values().collect();
        groups.sort_by_key(|group| {
            (
                group.key.architecture as u32,
                group.key.r_type,
                group.key.reason,
            )
        });
        let shown = groups.len().min(DIAGNOSTIC_GROUP_LIMIT);
        let hidden = groups.len() - shown;
        lines.push(format!(
            "{} relocation(s) skipped in {} group(s); showing {} group(s), {} suppressed",
            self.total,
            groups.len(),
            shown,
            hidden
        ));
        for group in groups.into_iter().take(DIAGNOSTIC_GROUP_LIMIT) {
            let kind = group
                .key
                .r_type
                .map(|r_type| {
                    format!(
                        "{} ({r_type})",
                        relocation_name(group.key.architecture, r_type)
                    )
                })
                .unwrap_or_else(|| "non-ELF".to_string());
            let samples = group
                .samples
                .iter()
                .map(|(base, offset)| format!("{base:#x}+{offset:#x}"))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!(
                "arch={:?} type={kind} reason={} count={} samples=[{}] sample(s)-suppressed={}",
                group.key.architecture,
                group.key.reason.label(),
                group.count,
                samples,
                group.count.saturating_sub(group.samples.len())
            ));
        }
        lines
    }
}

/// The laid-out image of a relocatable object: the same three streams the linked
/// `PT_LOAD` path produces, ready to drop into `ObjectLoadImage`.
pub struct RelocLayout {
    /// Loadable regions `(vma, bytes)` — one per laid-out `SHF_ALLOC` section,
    /// relocations already applied.  Feeds `ObjectLoadImage::segments`.
    pub segments: Vec<(u64, Vec<u8>)>,
    /// `(vma, size, flags)` per laid-out section, for the `getNextSection` /
    /// `getReadonly` info walks.  Feeds `ObjectLoadImage::sections`.
    pub sections: Vec<(u64, u64, u32)>,
    /// `(addr, name)` function symbols — defined functions rebased to their load
    /// VMA plus each external call target.  Feeds `ObjectLoadImage::funcsyms`
    /// (demangle + dedup happen there, as on the linked path).
    pub funcsyms: Vec<(u64, Vec<u8>)>,
    /// `(addr, size)` of each defined function symbol whose symbol table
    /// states a size, the largest when two share an address.
    pub funcsizes: Vec<(u64, u64)>,
    /// Non-fatal relocation diagnostics, aggregated with bounded samples. The
    /// caller prints one report for the load; analysis-side layout reuse stays
    /// silent.
    pub diagnostics: RelocDiagnostics,
    /// The section -> load-VMA map the layout assigned, keyed by the parsed
    /// object's own [`SectionIndex`].  A section absent from this map was NOT
    /// laid out (a `.debug_*`/`.rela.*` table, or an empty `SHF_ALLOC`
    /// placeholder) and has no address in the loaded image.  Exposed so the
    /// analysis tier can rebase a pre-link fact through its OWN section's delta
    /// (see [`crate::loader::kuna_relocrebase`]) — sections are laid out
    /// non-contiguously, so there is no single global offset.
    pub section_vma: HashMap<SectionIndex, u64>,
    /// `(section, laid size)` for each section laid out shorter than its header
    /// declares, a dropped one at size 0.
    pub shortened: Vec<(SectionIndex, u64)>,
    /// The undefined/COMMON symbol -> synthetic address map, keyed by the parsed
    /// object's own [`SymbolIndex`].  Same purpose as [`Self::section_vma`], for
    /// the externs.
    pub extern_addr: HashMap<SymbolIndex, u64>,
    /// The half-open `[lo, hi)` extent of the synthetic extern area, `None` when
    /// the object referenced no undefined symbol.
    pub extern_range: Option<(u64, u64)>,
    /// Half-open extent of allocated ELF COMMON storage, separate from extern slots.
    pub common_range: Option<(u64, u64)>,
    /// Half-open extent of a MIPS object's synthetic GOT: its entries hold what
    /// the relocations put there and nothing else writes them, except its
    /// [`Self::import_slots`].
    pub got_range: Option<(u64, u64)>,
    /// A MIPS object's synthetic `$gp`.
    pub gp: Option<u64>,
    /// Half-open import slots: an undefined weak symbol's GOT entry or the
    /// word allocated for its other address forms, which the run-time loader
    /// fills and which therefore does not fold. Disjoint from the extern slots
    /// and from [`Self::common_range`].
    pub import_slots: Vec<(u64, u64)>,
    /// MIPS weak import words whose symbol has no evidence of being a callee.
    pub data_slots: Vec<(SymbolIndex, u64)>,
    pub nullable_relocations: Vec<kuna_decomp::kuna_nullable_reloc::NullableRelocation>,
    /// Additional addresses of the same logical import, `(alias, canonical)`:
    /// its import slot, beside the synthetic extern address it is entered at.
    pub function_address_aliases: Vec<(u64, u64)>,
    /// A PowerPC64 ELFv1 object's function descriptors: `(descriptor, entry,
    /// TOC)`, sorted by descriptor address.
    pub opd: Vec<(u64, u64, Option<u64>)>,
    /// Public object-coordinate map for selectors and machine-readable output.
    pub section_info: Vec<RelocSectionInfo>,
    /// Defined and undefined callable symbols with their original provenance.
    pub symbol_info: Vec<RelocSymbolInfo>,
}

/// One laid-out `SHF_ALLOC` section: its load VMA and a *mutable* byte buffer the
/// relocation pass patches in place.
struct LaidSection {
    index: SectionIndex,
    vma: u64,
    size: u64,
    flags: u32,
    data: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct ResolvedRelocationTarget {
    address: u64,
    /// Defined `STT_FUNC` symbols carry their ARM/Thumb state in bit zero.
    /// Undefined extern slots and section targets deliberately remain unknown:
    /// their synthetic address must not invent an execution state.
    thumb: Option<bool>,
}

/// Lay a relocatable object (an ELF `ET_REL` or a COFF `.obj`) out into a
/// loadable image: synthesize the section layout, apply the relocations, and
/// rebase / extern-bind the symbols.  The kuna analog of angr CLE's `ELF`
/// relocatable backend.
///
/// `fmt` supplies the two per-format questions — which sections are memory-
/// resident ([`ObjectFormat::is_alloc_section`]) and the section-flag translation
/// (`section_bits`, identical to the linked path, so `.rodata` lands read-only
/// (string literals fold) and `.text` lands as code).
pub fn layout_relocatable(file: &object::File, fmt: &dyn ObjectFormat) -> RelocLayout {
    let mut diagnostics = RelocDiagnostics::default();
    let architecture = file.architecture();
    let little_endian = file.is_little_endian();

    // --- Pass 1: assign a load VMA to every SHF_ALLOC section, snapshot bytes.
    let mut laid: Vec<LaidSection> = Vec::new();
    let mut vma_of: HashMap<SectionIndex, u64> = HashMap::new();
    let mut section_info: Vec<RelocSectionInfo> = Vec::new();
    let mut cursor = RELOC_BASE;
    let mut zero_fill_left = ZERO_FILL_LIMIT;
    let mut shortened: Vec<(SectionIndex, u64)> = Vec::new();
    // Not mapped at run time: .rela.*, .symtab, .debug_*, … An empty section
    // occupies no memory; laying it out would alias the next section's VMA (a
    // COFF object carries empty `.text`/`.data`/`.bss` placeholders ahead of its
    // per-function COMDATs) for no gain.
    let mut alloc: Vec<_> = file
        .sections()
        .filter(|sec| fmt.is_alloc_section(sec.kind(), sec.flags()) && sec.size() != 0)
        .collect();
    // MIPS: the linker's `$gp` and GOT, which sit between the other sections
    // and the small data `$gp` reaches.
    let mips = matches!(
        architecture,
        Architecture::Mips | Architecture::Mips64 | Architecture::Mips64_N32
    ) && file.format() == object::BinaryFormat::Elf;
    let mut gp: Option<kuna_mipsreloc::Gp> = None;
    let mut got_entries = 0;
    if mips {
        alloc.sort_by_key(|sec| kuna_mipsreloc::is_small_data(sec.name().unwrap_or("")));
        let sized: Vec<(SectionIndex, u64)> = alloc.iter().map(|s| (s.index(), s.size())).collect();
        got_entries = kuna_mipsreloc::entry_bound(file, &sized);
    }
    let small = alloc
        .iter()
        .position(|sec| mips && kuna_mipsreloc::is_small_data(sec.name().unwrap_or("")))
        .unwrap_or(alloc.len());
    for (i, sec) in alloc.iter().enumerate() {
        if mips && i == small {
            let g = kuna_mipsreloc::Gp::new(align_up(cursor, 16), if file.is_64() { 8 } else { 4 }, got_entries, little_endian);
            cursor = align_up(cursor, 16).wrapping_add(g.size());
            gp = Some(g);
        }
        let declared = sec.size();
        let align = sec.align().max(1);
        let vma = align_up(cursor, align);
        // PROGBITS bytes verbatim; NOBITS (.bss) and a short data extent are
        // zero-filled to the RAM size, within the object's zero-fill budget.
        let mut data: Vec<u8> = if matches!(sec.kind(), SectionKind::UninitializedData) {
            Vec::new()
        } else {
            sec.data().map(|d| d.to_vec()).unwrap_or_default()
        };
        let held = data.len() as u64;
        let flags = fmt.section_bits(sec.name().unwrap_or(""), sec.kind(), sec.flags());
        let code = flags & kuna_sleigh::loadimage::section_flags::CODE != 0
            || sec.kind() == SectionKind::Text;
        let fillable = if code { 0 } else { zero_fill_left };
        let fill = declared.saturating_sub(held).min(fillable);
        zero_fill_left -= fill;
        let size = declared.min(held + fill);
        if fill != 0 {
            data.resize((held + fill) as usize, 0);
        }
        if size < declared {
            diagnostics.record_truncated(sec.name().unwrap_or(""), declared, size);
            shortened.push((sec.index(), size));
            if size == 0 {
                continue;
            }
        }
        vma_of.insert(sec.index(), vma);
        section_info.push(RelocSectionInfo {
            index: sec.index().0,
            name: sec.name().unwrap_or("").to_string(),
            vma,
            size,
        });
        laid.push(LaidSection {
            index: sec.index(),
            vma,
            size,
            flags,
            data,
        });
        cursor = vma.wrapping_add(size);
    }
    if mips && gp.is_none() {
        let g = kuna_mipsreloc::Gp::new(align_up(cursor, 16), if file.is_64() { 8 } else { 4 }, got_entries, little_endian);
        cursor = align_up(cursor, 16).wrapping_add(g.size());
        gp = Some(g);
    }
    let got_base = gp.as_ref().map(|g| g.base());
    // Every Hexagon is little-endian; a table is made for nothing else.
    let mut hexagon_got = (architecture == Architecture::Hexagon && little_endian)
        .then(|| hexagon_got_slots(file, &vma_of))
        .flatten()
        .map(|slots| SymbolGot::new(align_up(cursor, 16), slots));
    if let Some(got) = &hexagon_got {
        cursor = got.base.wrapping_add(got.size());
    }
    let input_gp = if mips { kuna_mipsreloc::input_gp(file) } else { Ok(0) };
    let weak = |target: RelocationTarget| match target {
        RelocationTarget::Symbol(idx) => file.symbol_by_index(idx).is_ok_and(|s| s.is_undefined() && s.is_weak()),
        _ => false,
    };

    // Externs (undefined referenced symbols) live in a synthetic area above the
    // laid-out sections — the angr extern-object analog.  Allocated on demand.
    let mut extern_cursor = align_up(cursor.wrapping_add(0x1000), 0x1000);
    let mut extern_of: HashMap<SymbolIndex, u64> = HashMap::new();
    let mut extern_order: Vec<(SymbolIndex, u64)> = Vec::new();
    let mut common_allocator = super::kuna_commonalloc::CommonAllocator::new(
        extern_cursor,
        file.symbols().filter(|symbol| symbol.section() == SymbolSection::Undefined).count(),
        file.is_64(),
    );
    let weak_limit = common_allocator
        .reserve(super::kuna_nullable_reloc::reserved_bytes(file))
        .unwrap_or(0);
    // Externs reached through a PLT-relative relocation (`R_X86_64_PLT32`) or a
    // branch/call instruction field are *code targets* — even when the undefined
    // symbol is `STT_NOTYPE` (object `SymbolKind::Unknown`), which gcc emits for
    // plain `extern` calls. Used to register them as function symbols so the
    // site renders by name. A tail call is a plain jump relocation, so this must
    // not be narrowed to call-spelled relocations: the branch is patched to the
    // synthetic slot either way, and an unnamed slot leaves the *calling*
    // function undecompilable.
    let mut code_externs: std::collections::HashSet<SymbolIndex> = std::collections::HashSet::new();

    // ELFv2 defines `.TOC.` as `.toc + 0x8000`. Split TOC relocations use that
    // base rather than the target section's own VMA. An object with no `.toc`
    // (medium-model code reaching its data directly) still has a TOC: the
    // linker's `.got`, 256-aligned after the other sections.
    let toc = file
        .sections()
        .find(|section| section.name().ok() == Some(".toc"))
        .and_then(|section| vma_of.get(&section.index()).copied())
        .or_else(|| (architecture == Architecture::PowerPc64).then(|| align_up(cursor, 256)))
        .map(|base| base.wrapping_add(0x8000))
        .or_else(|| hexagon_got.as_ref().map(|got| got.base));
    let opd = (architecture == Architecture::PowerPc64)
        .then(|| file.section_by_name(".opd"))
        .flatten()
        .filter(|section| vma_of.contains_key(&section.index()));
    let opd_entries = opd.as_ref().map(|s| descriptor_entries(file, s, &vma_of)).unwrap_or_default();
    let opd_index = opd.as_ref().map(|s| s.index());

    // --- Pass 2: apply relocations, patching each laid-out section's bytes.
    for li in 0..laid.len() {
        let sec_index = laid[li].index;
        let sec_vma = laid[li].vma;
        let Ok(sec) = file.section_by_index(sec_index) else {
            continue;
        };
        // Collect first so the `laid` buffer can be borrowed mutably below.
        let relocs: Vec<(u64, object::Relocation)> = sec.relocations().collect();
        let lo_halves = if mips {
            kuna_mipsreloc::lo_halves(file, &relocs, sec.data().unwrap_or(&[]), little_endian)
        } else {
            Vec::new()
        };
        if let Some(g) = gp.as_mut() {
            let gp_value = g.gp();
            let mut resolve = |target: RelocationTarget| {
                let local = kuna_mipsreloc::is_local(file, target);
                if let RelocationTarget::Symbol(idx) = target {
                    if let Some(special) = kuna_mipsreloc::special_symbol(file, idx, gp_value) {
                        let address = special.unwrap_or(0);
                        return Some(kuna_mipsreloc::Target { address, local, gp_disp: special.is_none() });
                    }
                }
                let address = match target {
                    RelocationTarget::Symbol(idx) => {
                        resolve_symbol(
                            file,
                            idx,
                            &vma_of,
                            &mut extern_of,
                            &mut extern_order,
                            &mut extern_cursor,
                            &mut common_allocator,
                            architecture,
                        )?
                        .address
                    }
                    RelocationTarget::Section(idx) => *vma_of.get(&idx)?,
                    RelocationTarget::Absolute => 0,
                    _ => return None,
                };
                Some(kuna_mipsreloc::Target { address, local, gp_disp: false })
            };
            for (_, reloc) in &relocs {
                if let (Some(r_type), RelocationTarget::Symbol(idx)) = (kuna_mipsreloc::r_type_of(reloc), reloc.target()) {
                    if kuna_mipsreloc::targets_code(r_type) {
                        code_externs.insert(idx);
                    }
                }
            }
            let applied = g.apply_section(
                architecture,
                &mut laid[li].data,
                sec_vma,
                &relocs,
                &lo_halves,
                input_gp,
                &weak,
                &mut resolve,
            );
            for (record, reason) in applied.failures {
                let (offset, reloc) = &relocs[record];
                diagnostics.record(architecture, kuna_mipsreloc::r_type_of(reloc), reason, sec_vma, *offset);
            }
            for callee in applied.callees {
                if let RelocationTarget::Symbol(idx) = callee {
                    code_externs.insert(idx);
                }
            }
            continue;
        }
        if matches!(architecture, Architecture::Sparc | Architecture::Sparc32Plus)
            && sec.kind() == SectionKind::Text
        {
            code_externs.extend(super::kuna_sparc_relcode::code_targets(
                &laid[li].data,
                &relocs,
                little_endian,
            ));
        }
        for (offset, reloc) in relocs {
            let r_type = kuna_mipsreloc::r_type_of(&reloc);
            let spec = match reloc_apply::classify(architecture, &reloc) {
                Ok(Some(spec)) => spec,
                Ok(None) => continue,
                Err(reason) => {
                    diagnostics.record(architecture, r_type, reason, sec_vma, offset);
                    continue;
                }
            };
            let off = offset as usize;
            let Some(end) = off.checked_add(spec.width()) else {
                diagnostics.record(
                    architecture,
                    r_type,
                    RelocationFailure::PastSectionEnd,
                    sec_vma,
                    offset,
                );
                continue;
            };
            if end > laid[li].data.len() {
                diagnostics.record(
                    architecture,
                    r_type,
                    RelocationFailure::PastSectionEnd,
                    sec_vma,
                    offset,
                );
                continue;
            }
            let spec = spec.refine_call_from_field(&laid[li].data[off..end], little_endian);
            // The assembler sometimes puts both halves of a constant on the wrong words.
            let behind_immext = || {
                let front = off.checked_sub(4).and_then(|at| laid[li].data.get(at..off));
                front.and_then(|w| w.try_into().ok()).is_some_and(|w| reloc_apply::is_immext(u32::from_le_bytes(w)))
            };
            if spec.hexagon().is_some_and(|h| h.follows_immext()) && !behind_immext() {
                diagnostics.record(architecture, r_type, RelocationFailure::InvalidEncoding, sec_vma, offset);
                continue;
            }
            let special = match reloc.target() {
                // `.TOC.`, which ELFv2 code reaches `r2` through, is the linker's.
                RelocationTarget::Symbol(idx) if architecture == Architecture::PowerPc64 => toc
                    .filter(|_| {
                        file.symbol_by_index(idx)
                            .is_ok_and(|sym| sym.is_undefined() && sym.name() == Ok(".TOC."))
                    })
                    .map(Some),
                RelocationTarget::Symbol(idx) if hexagon_got.is_some() && names_got(file, idx) => {
                    hexagon_got.as_ref().map(|got| Some(got.base))
                }
                _ => None,
            };
            // A call to a static function names `.opd` plus the descriptor's
            // offset; the branch reaches that descriptor's code, so `S` is the
            // entry less the addend the encoder adds back.
            let descriptor = match (opd_index, reloc.target()) {
                (Some(opd), target) if spec.targets_code() => match target {
                    RelocationTarget::Symbol(idx) => file
                        .symbol_by_index(idx)
                        .ok()
                        .filter(|sym| sym.section() == SymbolSection::Section(opd))
                        .map(|sym| sym.address()),
                    RelocationTarget::Section(index) if index == opd => Some(0),
                    _ => None,
                }
                .and_then(|at| opd_entries.get(&at.wrapping_add(reloc.addend() as u64)).copied())
                .map(|entry| entry.wrapping_sub(reloc.addend() as u64)),
                _ => None,
            };
            // S — the resolved value of the relocation's target.
            let target = if let Some(address) = descriptor {
                Some(ResolvedRelocationTarget {
                    address,
                    thumb: None,
                })
            } else if let Some(address) = special {
                Some(ResolvedRelocationTarget {
                    address: address.unwrap_or(0),
                    thumb: None,
                })
            } else if !spec.requires_symbol() {
                Some(ResolvedRelocationTarget {
                    address: 0,
                    thumb: None,
                })
            } else {
                match reloc.target() {
                    RelocationTarget::Symbol(sym_idx) => {
                        // Instruction branches mark even STT_NOTYPE undefined symbols
                        // as callable externs, including r_types object leaves Unknown.
                        if spec.targets_code() {
                            code_externs.insert(sym_idx);
                        }
                        resolve_symbol(
                            file,
                            sym_idx,
                            &vma_of,
                            &mut extern_of,
                            &mut extern_order,
                            &mut extern_cursor,
                            &mut common_allocator,
                            architecture,
                        )
                    }
                    RelocationTarget::Section(sidx) => {
                        vma_of.get(&sidx).map(|address| ResolvedRelocationTarget {
                            address: *address,
                            thumb: None,
                        })
                    }
                    _ => None,
                }
            };
            let Some(target) = target else {
                diagnostics.record(
                    architecture,
                    r_type,
                    RelocationFailure::UnresolvedTarget,
                    sec_vma,
                    offset,
                );
                continue;
            };
            let place = sec_vma.wrapping_add(offset);
            let address = match hexagon_got.as_mut().filter(|_| spec.hexagon().is_some_and(|h| h.needs_slot())) {
                Some(got) => got.slot(target.address),
                None => target.address,
            };
            if let Err(reason) = reloc_apply::apply(
                spec,
                &reloc,
                &mut laid[li].data[off..end],
                little_endian,
                address,
                place,
                target.thumb,
                toc,
            ) {
                diagnostics.record(architecture, r_type, reason, sec_vma, offset);
            }
        }
    }

    // --- Function symbols: defined (rebased) + extern call targets.
    let mut funcsyms: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut funcsizes: Vec<(u64, u64)> = Vec::new();
    let mut symbol_info: Vec<RelocSymbolInfo> = Vec::new();
    let mut opd_descriptors: Vec<(u64, u64)> = Vec::new();
    for sym in file.symbols() {
        if sym.kind() != SymbolKind::Text {
            continue;
        }
        let SymbolSection::Section(sec_idx) = sym.section() else {
            continue;
        };
        let Some(&base) = vma_of.get(&sec_idx) else {
            continue;
        };
        let name = match sym.name_bytes() {
            Ok(n) if !n.is_empty() => n.to_vec(),
            _ => continue,
        };
        // An ELFv1 function symbol names its descriptor; the function is the
        // code the descriptor points at.
        let (vma, sec_idx, offset) = if Some(sec_idx) == opd_index {
            let Some(&entry) = opd_entries.get(&sym.address()) else { continue };
            let Some(code) = laid.iter().find(|l| l.vma <= entry && entry < l.vma + l.size) else {
                continue;
            };
            opd_descriptors.push((base.wrapping_add(sym.address()), entry));
            (entry, code.index, entry - code.vma)
        } else {
            (base.wrapping_add(sym.address()), sec_idx, sym.address())
        };
        let section_name = file
            .section_by_index(sec_idx)
            .ok()
            .and_then(|section| section.name().ok())
            .unwrap_or("")
            .to_string();
        symbol_info.push(RelocSymbolInfo {
            name: String::from_utf8_lossy(&name).into_owned(),
            vma,
            section_index: Some(sec_idx.0),
            section_name: Some(section_name),
            section_offset: Some(offset),
            binding: symbol_binding(&sym),
            undefined: false,
        });
        funcsyms.push((vma, name));
        if sym.size() > 0 {
            funcsizes.push((vma, sym.size()));
        }
    }
    funcsizes.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    funcsizes.dedup_by_key(|s| s.0);
    // An undefined weak symbol's import slot: its MIPS GOT entry, or the word
    // allocated here for its other address forms, which the run-time loader
    // fills. The function stays at its synthetic extern address, where direct
    // references reach it, and the slot is another address of that function, so
    // `(*slot)(x)` calls the import while a test of the slot still reads it.
    let mut import_slots = Vec::new();
    let mut function_address_aliases = Vec::new();
    let weak_storage_start = extern_cursor;
    let mut nullable_slots: HashMap<_, _> = gp.as_ref()
        .map(|g| g.imports().collect()).unwrap_or_default();
    let mut data_slots = Vec::new();
    let (nullable_relocations, allocated) = super::kuna_nullable_reloc::references(
        file, &vma_of, &extern_of, &mut nullable_slots, &mut extern_cursor, weak_limit);
    let pointer_size = if file.is_64() { 8 } else { 4 };
    for (idx, slot) in gp.iter().flat_map(|g| g.imports()).chain(allocated) {
        import_slots.push((slot, slot + pointer_size));
        let Ok(sym) = file.symbol_by_index(idx) else { continue };
        if !code_externs.contains(&idx) && sym.kind() != SymbolKind::Text {
            // SymbolKind::Unknown also covers processor-specific ELF types.
            if mips && matches!(sym.flags(), object::SymbolFlags::Elf { st_info, .. }
                if matches!(st_info & 0xf, object::elf::STT_OBJECT | object::elf::STT_NOTYPE)) {
                data_slots.push((idx, slot));
            }
            continue;
        }
        let Ok(name) = sym.name_bytes() else { continue };
        if name.is_empty() {
            continue;
        }
        if let Some(&entry) = extern_of.get(&idx) {
            function_address_aliases.push((slot, entry));
            continue;
        }
        symbol_info.push(RelocSymbolInfo {
            name: String::from_utf8_lossy(name).into_owned(),
            vma: slot,
            section_index: None,
            section_name: None,
            section_offset: None,
            binding: symbol_binding(&sym),
            undefined: true,
        });
        funcsyms.push((slot, name.to_vec()));
    }
    // Extern functions: name each external *code target* at its synthetic slot
    // so `call ext` renders by name instead of a bare address. A code target is
    // an undefined symbol reached through a PLT-relative reloc (reliable even for
    // the `STT_NOTYPE` symbols gcc emits for `extern` calls), through a branch or
    // call instruction field, or one typed `STT_FUNC`. Pure data externs (e.g.
    // `stdout`, referenced by PC32 to an `STT_OBJECT`) are addressed but
    // deliberately left unnamed here.
    for (sym_idx, addr) in &extern_order {
        let Ok(sym) = file.symbol_by_index(*sym_idx) else {
            continue;
        };
        let is_func = code_externs.contains(sym_idx) || sym.kind() == SymbolKind::Text;
        if !is_func {
            continue;
        }
        if let Ok(n) = sym.name_bytes() {
            if !n.is_empty() {
                symbol_info.push(RelocSymbolInfo {
                    name: String::from_utf8_lossy(n).into_owned(),
                    vma: *addr,
                    section_index: None,
                    section_name: None,
                    section_offset: None,
                    binding: symbol_binding(&sym),
                    undefined: true,
                });
                funcsyms.push((*addr, n.to_vec()));
            }
        }
    }

    let mut segments: Vec<(u64, Vec<u8>)> = laid.iter().map(|l| (l.vma, l.data.clone())).collect();
    let mut sections: Vec<(u64, u64, u32)> = laid.iter().map(|l| (l.vma, l.size, l.flags)).collect();
    if extern_cursor > weak_storage_start {
        segments.push((weak_storage_start, vec![0; (extern_cursor - weak_storage_start) as usize]));
        sections.push((weak_storage_start, extern_cursor - weak_storage_start,
            fmt.section_bits(".kuna.weak", SectionKind::Data, object::SectionFlags::Elf {
                sh_flags: u64::from(object::elf::SHF_ALLOC | object::elf::SHF_WRITE),
            })));
    }
    let got = match (&gp, got_base, &hexagon_got) {
        (Some(g), Some(base), _) if g.size() != 0 => Some((base, g.bytes())),
        (_, _, Some(got)) => Some((got.base, got.bytes())),
        _ => None,
    };
    let got_range = match got {
        Some((base, bytes)) => {
            let size = bytes.len() as u64;
            segments.push((base, bytes));
            sections.push((
                base,
                size,
                fmt.section_bits(
                    ".got",
                    SectionKind::Data,
                    object::SectionFlags::Elf { sh_flags: u64::from(object::elf::SHF_ALLOC | object::elf::SHF_WRITE) },
                ),
            ));
            segments.sort_by_key(|s| s.0);
            sections.sort_by_key(|s| s.0);
            Some((base, base + size))
        }
        None => None,
    };
    let extern_range = extern_order
        .iter()
        .map(|(_, a)| *a)
        .min()
        .map(|lo| (lo, extern_cursor));
    RelocLayout {
        segments,
        sections,
        funcsyms,
        funcsizes,
        diagnostics,
        section_vma: vma_of,
        shortened,
        extern_addr: extern_of,
        extern_range,
        common_range: common_allocator.range(),
        got_range,
        gp: gp.as_ref().map(kuna_mipsreloc::Gp::gp),
        import_slots,
        data_slots,
        nullable_relocations,
        function_address_aliases,
        opd: {
            opd_descriptors.sort_unstable();
            opd_descriptors.dedup();
            opd_descriptors
                .into_iter()
                .map(|(address, entry)| (address, entry, toc))
                .collect()
        },
        section_info,
        symbol_info,
    }
}

fn symbol_binding<'data, S: ObjectSymbol<'data>>(sym: &S) -> String {
    crate::kuna_namesource::symbol_binding(sym).to_string()
}

/// Resolve a relocation's target symbol to a load address.  A defined symbol maps
/// to `section_load_vma + st_value`; an *undefined* symbol is bound to a fresh
/// synthetic extern slot. ELF COMMON symbols use separate size/alignment-aware
/// storage; both address bindings are reused on subsequent references.
/// Absolute symbols pass through.  `None` for a symbol in a non-laid section
/// (e.g. a `.debug_*`-only symbol) — the caller warns and skips.
fn resolve_symbol(
    file: &object::File,
    idx: SymbolIndex,
    vma_of: &HashMap<SectionIndex, u64>,
    extern_of: &mut HashMap<SymbolIndex, u64>,
    extern_order: &mut Vec<(SymbolIndex, u64)>,
    extern_cursor: &mut u64,
    common_allocator: &mut super::kuna_commonalloc::CommonAllocator,
    architecture: Architecture,
) -> Option<ResolvedRelocationTarget> {
    let sym = file.symbol_by_index(idx).ok()?;
    match sym.section() {
        SymbolSection::Section(sec_idx) => {
            vma_of.get(&sec_idx).map(|base| ResolvedRelocationTarget {
                address: base.wrapping_add(sym.address()),
                thumb: (architecture == Architecture::Arm && sym.kind() == SymbolKind::Text)
                    .then(|| sym.address() & 1 != 0),
            })
        }
        SymbolSection::Undefined | SymbolSection::Common => {
            if let Some(&a) = extern_of.get(&idx) {
                return Some(ResolvedRelocationTarget {
                    address: a,
                    thumb: None,
                });
            }
            let common_alignment = match (sym.section(), file.format()) {
                (SymbolSection::Common, object::BinaryFormat::Elf) => Some(sym.address()),
                // COFF records the size, but no separate alignment. Give its
                // synthetic storage a conservative 16-byte alignment.
                (SymbolSection::Common, object::BinaryFormat::Coff) => Some(16),
                _ => None,
            };
            let a = if let Some(alignment) = common_alignment {
                common_allocator.allocate(sym.size(), alignment)?
            } else {
                let a = *extern_cursor;
                *extern_cursor = extern_cursor.wrapping_add(16);
                extern_order.push((idx, a));
                a
            };
            extern_of.insert(idx, a);
            Some(ResolvedRelocationTarget {
                address: a,
                thumb: None,
            })
        }
        SymbolSection::Absolute => Some(ResolvedRelocationTarget {
            address: sym.address(),
            thumb: (architecture == Architecture::Arm && sym.kind() == SymbolKind::Text)
                .then(|| sym.address() & 1 != 0),
        }),
        _ => None,
    }
}

/// Each ELFv1 descriptor's entry, by its offset in `.opd`: the target of the
/// `R_PPC64_ADDR64` that fills its first doubleword.
fn descriptor_entries(
    file: &object::File,
    opd: &object::Section,
    vma_of: &HashMap<SectionIndex, u64>,
) -> HashMap<u64, u64> {
    let mut out = HashMap::new();
    for (offset, reloc) in opd.relocations() {
        if reloc.flags() != (RelocationFlags::Elf { r_type: object::elf::R_PPC64_ADDR64 }) {
            continue;
        }
        let base = match reloc.target() {
            RelocationTarget::Section(index) => vma_of.get(&index).copied(),
            RelocationTarget::Symbol(index) => file.symbol_by_index(index).ok().and_then(|sym| match sym.section() {
                SymbolSection::Section(sec) => vma_of.get(&sec).map(|v| v.wrapping_add(sym.address())),
                _ => None,
            }),
            _ => None,
        };
        if let Some(base) = base {
            out.insert(offset, base.wrapping_add(reloc.addend() as u64));
        }
    }
    out
}

/// Whether this object is one the loader lays out synthetically — i.e. whether
/// the addresses the raw [`object`] view reports are **pre-link** ones, in a
/// different address space than every address the engine holds.
///
/// The analysis tier parses the object independently of the loader, so a pass
/// that reads a raw section/symbol address and hands it to a tier that decodes
/// through the *loaded* image is making a category error: on a relocatable object
/// it seeds `.text`+0x60 rather than the rebased `0x400060`, inventing a phantom
/// `sub_60` beside the real function. Passes that would do that ask here first.
pub fn is_synthetically_laid_out(file: &object::File) -> bool {
    crate::loader::format::detect(file).is_ok_and(|f| f.relocatable_layout(file))
}

fn relocation_name(architecture: Architecture, r_type: u32) -> &'static str {
    match (architecture, r_type) {
        (Architecture::Arm, object::elf::R_ARM_CALL) => "R_ARM_CALL",
        (Architecture::Arm, object::elf::R_ARM_JUMP24) => "R_ARM_JUMP24",
        (Architecture::Arm, object::elf::R_ARM_THM_PC22) => "R_ARM_THM_CALL",
        (Architecture::Arm, object::elf::R_ARM_THM_JUMP24) => "R_ARM_THM_JUMP24",
        (Architecture::Arm, object::elf::R_ARM_REL32) => "R_ARM_REL32",
        (Architecture::Arm, object::elf::R_ARM_PREL31) => "R_ARM_PREL31",
        (Architecture::Aarch64, object::elf::R_AARCH64_CALL26) => "R_AARCH64_CALL26",
        (Architecture::Aarch64, object::elf::R_AARCH64_JUMP26) => "R_AARCH64_JUMP26",
        (Architecture::Aarch64, object::elf::R_AARCH64_ADR_PREL_PG_HI21) => {
            "R_AARCH64_ADR_PREL_PG_HI21"
        }
        (Architecture::Aarch64, object::elf::R_AARCH64_ADD_ABS_LO12_NC) => {
            "R_AARCH64_ADD_ABS_LO12_NC"
        }
        (Architecture::PowerPc64, object::elf::R_PPC64_REL24) => "R_PPC64_REL24",
        (Architecture::PowerPc64, object::elf::R_PPC64_TOC16_HA) => "R_PPC64_TOC16_HA",
        (Architecture::PowerPc64, object::elf::R_PPC64_TOC16_LO_DS) => "R_PPC64_TOC16_LO_DS",
        (Architecture::PowerPc64, object::elf::R_PPC64_TOC) => "R_PPC64_TOC",
        (Architecture::Sparc | Architecture::Sparc32Plus, object::elf::R_SPARC_WDISP30) => {
            "R_SPARC_WDISP30"
        }
        (Architecture::Sparc | Architecture::Sparc32Plus, object::elf::R_SPARC_HI22) => {
            "R_SPARC_HI22"
        }
        (Architecture::Sparc | Architecture::Sparc32Plus, object::elf::R_SPARC_LO10) => {
            "R_SPARC_LO10"
        }
        (Architecture::Bpf, object::elf::R_BPF_64_64) => "R_BPF_64_64",
        (Architecture::Bpf, object::elf::R_BPF_64_32) => "R_BPF_64_32",
        _ => "ELF relocation",
    }
}

/// The global offset table a linker would make for a Hexagon object: one word for
/// each address that code loads through it.
struct SymbolGot {
    base: u64,
    /// How many words it has room for.
    slots: usize,
    /// What the words hold, in the order code first refers to them.
    targets: Vec<u64>,
    index: HashMap<u64, usize>,
}

impl SymbolGot {
    fn new(base: u64, slots: usize) -> Self {
        Self { base, slots, targets: Vec::new(), index: HashMap::new() }
    }

    fn size(&self) -> u64 {
        self.slots.max(1) as u64 * 4
    }

    /// The address of the word that holds `target`.
    fn slot(&mut self, target: u64) -> u64 {
        let at = *self.index.entry(target).or_insert_with(|| {
            self.targets.push(target);
            self.targets.len() - 1
        });
        self.base + 4 * at as u64
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self.targets.iter().flat_map(|t| (*t as u32).to_le_bytes()).collect();
        out.resize(self.size() as usize, 0);
        out
    }
}

/// How many words the global offset table of a Hexagon object needs at most, or
/// `None` if nothing refers to the table.
fn hexagon_got_slots<'d, O: Object<'d>>(file: &O, vma_of: &HashMap<SectionIndex, u64>) -> Option<usize> {
    let mut used = false;
    let mut slots = 0;
    for section in file.sections().filter(|s| vma_of.contains_key(&s.index())) {
        for (_, reloc) in section.relocations() {
            let kind = match reloc.flags() {
                RelocationFlags::Elf { r_type } => reloc_apply::HexagonRelocation::from_type(r_type),
                _ => None,
            };
            slots += usize::from(kind.is_some_and(|k| k.needs_slot()));
            used |= kind.is_some_and(|k| k.uses_got())
                || matches!(reloc.target(), RelocationTarget::Symbol(idx) if names_got(file, idx));
        }
    }
    used.then_some(slots)
}

/// Is this undefined symbol the start of the global offset table, which only a
/// linker defines?
fn names_got<'d, O: Object<'d>>(file: &O, idx: SymbolIndex) -> bool {
    file.symbol_by_index(idx).is_ok_and(|s| s.is_undefined() && s.name() == Ok("_GLOBAL_OFFSET_TABLE_"))
}

/// Round `value` up to a multiple of `align` (a power of two ≥ 1).
fn align_up(value: u64, align: u64) -> u64 {
    debug_assert!(align >= 1);
    let mask = align - 1;
    value.wrapping_add(mask) & !mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::format::elf::ElfFormat;
    use object::write;
    use object::{
        Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags,
        SymbolKind, SymbolScope,
    };

    #[test]
    fn arm_thumb_relocations_match_gnu_linked_text() {
        let object = include_bytes!("../../tests/fixtures/arm_thumb_abi_fixture.o");
        let linked = include_bytes!("../../tests/fixtures/arm_thumb_abi_linked.elf");
        let object = object::File::parse(&object[..]).unwrap();
        let linked = object::File::parse(&linked[..]).unwrap();
        let loaded = layout_relocatable(&object, &ElfFormat);
        let diagnostics = loaded.diagnostics.report_lines();
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");

        for section in object
            .sections()
            .filter(|section| section.kind() == SectionKind::Text && section.size() != 0)
        {
            let name = section.name().unwrap();
            let expected = linked.section_by_name(name).unwrap();
            let vma = loaded.section_vma[&section.index()];
            assert_eq!(vma, expected.address(), "{name}");
            let (_, bytes) = loaded
                .segments
                .iter()
                .find(|(base, _)| *base == vma)
                .unwrap();
            assert_eq!(bytes.as_slice(), expected.data().unwrap(), "{name}");
        }
    }

    /// Hand-assemble a minimal little-endian ELF64 **ET_REL** (no program
    /// headers) with one `.text` (ALLOC|EXEC), one `.data` (ALLOC|WRITE), a
    /// `.symtab` (`myfunc`@.text, `datum`@.data, undefined `ext_call`), and a
    /// `.rela.text` exercising one of each relocation kind the corpus uses:
    ///   off 4  : R_X86_64_PC32  -> datum   (addend -4)
    ///   off 10 : R_X86_64_PLT32 -> ext_call(addend -4)
    ///   off 16 : R_X86_64_64    -> datum   (addend  0)
    ///   off 24 : R_X86_64_32    -> datum   (addend  0)
    /// Needs no external toolchain.
    fn build_et_rel() -> Vec<u8> {
        // Section header indices (must match shndx / link / info below):
        //   0 null, 1 .text, 2 .data, 3 .symtab, 4 .strtab, 5 .rela.text, 6 .shstrtab
        const TEXT: usize = 32;
        let text = vec![0u8; TEXT];
        let data = vec![0u8; 8];

        // --- .strtab (symbol names) -------------------------------------
        let mut strtab = vec![0u8];
        let push_str = |s: &mut Vec<u8>, n: &str| {
            let off = s.len() as u32;
            s.extend_from_slice(n.as_bytes());
            s.push(0);
            off
        };
        let n_myfunc = push_str(&mut strtab, "myfunc");
        let n_datum = push_str(&mut strtab, "datum");
        let n_extcall = push_str(&mut strtab, "ext_call");

        // --- .symtab (Elf64_Sym = 24 bytes) -----------------------------
        let mut symtab: Vec<u8> = vec![0u8; 24]; // [0] null
        let push_sym = |s: &mut Vec<u8>, name: u32, info: u8, shndx: u16, value: u64| {
            s.extend_from_slice(&name.to_le_bytes()); // st_name
            s.push(info); // st_info
            s.push(0); // st_other
            s.extend_from_slice(&shndx.to_le_bytes()); // st_shndx
            s.extend_from_slice(&value.to_le_bytes()); // st_value
            s.extend_from_slice(&0u64.to_le_bytes()); // st_size
        };
        // STB_GLOBAL<<4 | STT_FUNC(2) = 0x12 ; STT_OBJECT(1) = 0x11
        push_sym(&mut symtab, n_myfunc, 0x12, 1, 0); // [1] myfunc @ .text+0
        push_sym(&mut symtab, n_datum, 0x11, 2, 0); // [2] datum  @ .data+0
        push_sym(&mut symtab, n_extcall, 0x12, 0, 0); // [3] ext_call UNDEF

        // --- .rela.text (Elf64_Rela = 24 bytes) -------------------------
        let mut rela: Vec<u8> = Vec::new();
        let push_rela = |s: &mut Vec<u8>, off: u64, sym: u64, ty: u64, addend: i64| {
            s.extend_from_slice(&off.to_le_bytes());
            s.extend_from_slice(&((sym << 32) | ty).to_le_bytes());
            s.extend_from_slice(&addend.to_le_bytes());
        };
        push_rela(&mut rela, 4, 2, 2, -4); // PC32  datum
        push_rela(&mut rela, 10, 3, 4, -4); // PLT32 ext_call
        push_rela(&mut rela, 16, 2, 1, 0); // 64    datum
        push_rela(&mut rela, 24, 2, 10, 0); // 32    datum

        // --- .shstrtab (section names) ----------------------------------
        let mut shstr = vec![0u8];
        let s_text = push_str(&mut shstr, ".text");
        let s_data = push_str(&mut shstr, ".data");
        let s_symtab = push_str(&mut shstr, ".symtab");
        let s_strtab = push_str(&mut shstr, ".strtab");
        let s_rela = push_str(&mut shstr, ".rela.text");
        let s_shstr = push_str(&mut shstr, ".shstrtab");

        // --- file body offsets ------------------------------------------
        let mut buf: Vec<u8> = Vec::new();
        let ehdr_size = 64u64;
        buf.resize(ehdr_size as usize, 0); // Ehdr filled in last
        let off_text = buf.len() as u64;
        buf.extend_from_slice(&text);
        let off_data = buf.len() as u64;
        buf.extend_from_slice(&data);
        let off_symtab = buf.len() as u64;
        buf.extend_from_slice(&symtab);
        let off_strtab = buf.len() as u64;
        buf.extend_from_slice(&strtab);
        let off_rela = buf.len() as u64;
        buf.extend_from_slice(&rela);
        let off_shstr = buf.len() as u64;
        buf.extend_from_slice(&shstr);
        // align section headers to 8
        while buf.len() % 8 != 0 {
            buf.push(0);
        }
        let sh_off = buf.len() as u64;

        // --- section headers (Elf64_Shdr = 64 bytes) --------------------
        #[allow(clippy::too_many_arguments)]
        let push_shdr = |b: &mut Vec<u8>,
                         name: u32,
                         sh_type: u32,
                         sh_flags: u64,
                         addr: u64,
                         offset: u64,
                         size: u64,
                         link: u32,
                         info: u32,
                         align: u64,
                         entsize: u64| {
            b.extend_from_slice(&name.to_le_bytes());
            b.extend_from_slice(&sh_type.to_le_bytes());
            b.extend_from_slice(&sh_flags.to_le_bytes());
            b.extend_from_slice(&addr.to_le_bytes());
            b.extend_from_slice(&offset.to_le_bytes());
            b.extend_from_slice(&size.to_le_bytes());
            b.extend_from_slice(&link.to_le_bytes());
            b.extend_from_slice(&info.to_le_bytes());
            b.extend_from_slice(&align.to_le_bytes());
            b.extend_from_slice(&entsize.to_le_bytes());
        };
        // SHF_WRITE=1, SHF_ALLOC=2, SHF_EXECINSTR=4, SHF_INFO_LINK=0x40
        push_shdr(&mut buf, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0); // [0] null
        push_shdr(
            &mut buf,
            s_text,
            1,
            0x2 | 0x4,
            0,
            off_text,
            TEXT as u64,
            0,
            0,
            16,
            0,
        ); // [1] .text
        push_shdr(&mut buf, s_data, 1, 0x2 | 0x1, 0, off_data, 8, 0, 0, 8, 0); // [2] .data
        push_shdr(
            &mut buf,
            s_symtab,
            2,
            0,
            0,
            off_symtab,
            symtab.len() as u64,
            4,
            1,
            8,
            24,
        ); // [3] .symtab
        push_shdr(
            &mut buf,
            s_strtab,
            3,
            0,
            0,
            off_strtab,
            strtab.len() as u64,
            0,
            0,
            1,
            0,
        ); // [4] .strtab
        push_shdr(
            &mut buf,
            s_rela,
            4,
            0x40,
            0,
            off_rela,
            rela.len() as u64,
            3,
            1,
            8,
            24,
        ); // [5] .rela.text
        push_shdr(
            &mut buf,
            s_shstr,
            3,
            0,
            0,
            off_shstr,
            shstr.len() as u64,
            0,
            0,
            1,
            0,
        ); // [6] .shstrtab

        // --- Ehdr -------------------------------------------------------
        let mut e: Vec<u8> = Vec::new();
        e.extend_from_slice(&[0x7f, b'E', b'L', b'F']);
        e.push(2); // ELFCLASS64
        e.push(1); // ELFDATA2LSB
        e.push(1); // version
        e.extend_from_slice(&[0u8; 9]); // OSABI + pad
        e.extend_from_slice(&1u16.to_le_bytes()); // e_type = ET_REL
        e.extend_from_slice(&62u16.to_le_bytes()); // e_machine = EM_X86_64
        e.extend_from_slice(&1u32.to_le_bytes()); // e_version
        e.extend_from_slice(&0u64.to_le_bytes()); // e_entry
        e.extend_from_slice(&0u64.to_le_bytes()); // e_phoff = 0 (no phdrs)
        e.extend_from_slice(&sh_off.to_le_bytes()); // e_shoff
        e.extend_from_slice(&0u32.to_le_bytes()); // e_flags
        e.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize
        e.extend_from_slice(&0u16.to_le_bytes()); // e_phentsize
        e.extend_from_slice(&0u16.to_le_bytes()); // e_phnum
        e.extend_from_slice(&64u16.to_le_bytes()); // e_shentsize
        e.extend_from_slice(&7u16.to_le_bytes()); // e_shnum
        e.extend_from_slice(&6u16.to_le_bytes()); // e_shstrndx
        buf[..64].copy_from_slice(&e[..64]);
        buf
    }

    fn le32(b: &[u8]) -> u32 {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
    fn le64(b: &[u8]) -> u64 {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[..8]);
        u64::from_le_bytes(a)
    }

    #[test]
    fn et_rel_layout_relocations_and_symbols() {
        let bytes = build_et_rel();
        let file = object::File::parse(&*bytes).expect("parse ET_REL");
        assert_eq!(file.kind(), object::ObjectKind::Relocatable);
        assert!(file.segments().next().is_none(), "ET_REL has no PT_LOAD");

        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(
            layout.diagnostics.is_empty(),
            "unexpected diagnostics: {:?}",
            layout.diagnostics
        );

        // .text is the first SHF_ALLOC section -> RELOC_BASE; .data follows it.
        let (text_vma, text) = layout
            .segments
            .iter()
            .find(|(v, _)| *v == RELOC_BASE)
            .map(|(v, d)| (*v, d.clone()))
            .expect(".text at RELOC_BASE");
        assert_eq!(text_vma, 0x40_0000);
        let data_vma = layout
            .segments
            .iter()
            .map(|(v, _)| *v)
            .find(|v| *v != RELOC_BASE)
            .expect(".data laid out");
        assert!(data_vma > text_vma, ".data above .text");

        // Defined function `myfunc` rebased to .text load VMA; `datum` (data) is
        // NOT a function symbol; extern `ext_call` bound above the sections.
        let func = |name: &str| {
            layout
                .funcsyms
                .iter()
                .find(|(_, n)| n == name.as_bytes())
                .map(|(a, _)| *a)
        };
        assert_eq!(func("myfunc"), Some(text_vma), "myfunc rebased");
        assert_eq!(func("datum"), None, "data symbol is not a funcsym");
        let ext = func("ext_call").expect("ext_call bound");
        assert!(ext >= data_vma, "extern above the laid-out sections");

        // PC32 @4 : S + A - P = data_vma - 4 - (text_vma+4)
        assert_eq!(
            le32(&text[4..8]) as i32,
            (data_vma as i64 - 4 - (text_vma as i64 + 4)) as i32
        );
        // PLT32 @10: ext - 4 - (text_vma+10)
        assert_eq!(
            le32(&text[10..14]) as i32,
            (ext as i64 - 4 - (text_vma as i64 + 10)) as i32
        );
        // R_X86_64_64 @16 : S + A = data_vma (8 bytes)
        assert_eq!(le64(&text[16..24]), data_vma);
        // R_X86_64_32 @24 : S + A = data_vma (4 bytes)
        assert_eq!(le32(&text[24..28]) as u64, data_vma);
    }

    fn add_symbol(
        object: &mut write::Object<'_>,
        name: &[u8],
        section: write::SymbolSection,
        value: u64,
        kind: SymbolKind,
    ) -> write::SymbolId {
        object.add_symbol(write::Symbol {
            name: name.to_vec(),
            value,
            size: 0,
            kind,
            scope: SymbolScope::Linkage,
            weak: false,
            section,
            flags: SymbolFlags::None,
        })
    }

    fn add_elf_relocation(
        object: &mut write::Object<'_>,
        section: write::SectionId,
        offset: u64,
        symbol: write::SymbolId,
        r_type: u32,
    ) {
        object
            .add_relocation(
                section,
                write::Relocation {
                    offset,
                    symbol,
                    addend: 0,
                    flags: RelocationFlags::Elf { r_type },
                },
            )
            .expect("add synthetic ELF relocation");
    }

    #[test]
    fn arm_thumb_invalid_relocations_preserve_the_section() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        let original = [
            0, 0x40, 0xf2, 0, 0, 0, 0xfe, 0xe7, 0, 0xbf, 0x70, 0x47, 0x1e, 0xff, 0x2f, 0xe1,
        ];
        object.append_section_data(text, &original, 4);
        let arm = add_symbol(
            &mut object, b"arm_target", write::SymbolSection::Section(text), 12, SymbolKind::Text,
        );
        add_elf_relocation(&mut object, text, 1, arm, object::elf::R_ARM_THM_MOVW_ABS_NC);
        add_elf_relocation(&mut object, text, 6, arm, object::elf::R_ARM_THM_PC11);
        add_elf_relocation(&mut object, text, 8, arm, object::elf::R_ARM_THM_PC11);

        let bytes = object.write().unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let layout = layout_relocatable(&file, &ElfFormat);
        assert_eq!(layout.diagnostics.total(), 3);
        let diagnostics = layout.diagnostics.report_lines();
        for reason in [
            RelocationFailure::MisalignedSite,
            RelocationFailure::RequiresVeneer,
            RelocationFailure::InvalidEncoding,
        ] {
            assert!(diagnostics.iter().any(|line| line.contains(reason.label())), "{diagnostics:?}");
        }
        assert_eq!(layout.segments[0].1, original);
    }

    #[test]
    fn arm_calls_bind_local_and_untyped_external_targets() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(
            text,
            &[
                0xfe, 0xff, 0xff, 0xeb, // bl, implicit addend -8
                0xfe, 0xff, 0xff, 0xeb, // bl, implicit addend -8
                0x1e, 0xff, 0x2f, 0xe1, // bx lr
            ],
            4,
        );
        let local = add_symbol(
            &mut object,
            b"local_status",
            write::SymbolSection::Section(text),
            8,
            SymbolKind::Text,
        );
        let external = add_symbol(
            &mut object,
            b"external_status",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        add_elf_relocation(&mut object, text, 0, local, object::elf::R_ARM_CALL);
        add_elf_relocation(&mut object, text, 4, external, object::elf::R_ARM_CALL);

        let bytes = object.write().expect("write synthetic ARM ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic ARM ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        let code = &layout.segments[0].1;
        assert_eq!(le32(&code[..4]), 0xeb00_0000, "local BL reaches .text+8");
        assert_ne!(le32(&code[4..8]) & 0x00ff_ffff, 0x00ff_fffe);
        assert!(
            layout
                .funcsyms
                .iter()
                .any(|(_, name)| name == b"external_status"),
            "untyped CALL target is named as an extern function"
        );
    }

    #[test]
    fn arm_jump24_link_instruction_binds_untyped_external_call() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(
            text,
            &[
                0xfe, 0xff, 0xff, 0x1b, // blne, implicit addend -8
                0x1e, 0xff, 0x2f, 0xe1, // bx lr
            ],
            4,
        );
        let external = add_symbol(
            &mut object,
            b"external_status",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        add_elf_relocation(
            &mut object,
            text,
            0,
            external,
            object::elf::R_ARM_JUMP24,
        );

        let bytes = object.write().expect("write synthetic ARM ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic ARM ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        assert_eq!(
            le32(&layout.segments[0].1[..4]) & 0xff00_0000,
            0x1b00_0000,
            "conditional BL opcode must be retained"
        );
        assert!(
            layout
                .funcsyms
                .iter()
                .any(|(_, name)| name == b"external_status"),
            "link-bit JUMP24 target must retain callable external identity"
        );
    }

    #[test]
    fn arm_typed_calls_interwork_in_both_directions() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(
            text,
            &[
                0x00, 0x00, 0x00, 0xeb, // ARM BL to Thumb target
                0x00, 0xf0, 0x00, 0xf8, // Thumb BL to ARM target
                0x70, 0x47, 0x00, 0xbf, // Thumb target: bx lr; nop
                0x1e, 0xff, 0x2f, 0xe1, // ARM target: bx lr
            ],
            4,
        );
        let thumb_target = add_symbol(
            &mut object,
            b"thumb_target",
            write::SymbolSection::Section(text),
            9,
            SymbolKind::Text,
        );
        let arm_target = add_symbol(
            &mut object,
            b"arm_target",
            write::SymbolSection::Section(text),
            12,
            SymbolKind::Text,
        );
        add_elf_relocation(&mut object, text, 0, thumb_target, object::elf::R_ARM_CALL);
        add_elf_relocation(
            &mut object,
            text,
            4,
            arm_target,
            object::elf::R_ARM_THM_PC22,
        );

        let bytes = object.write().expect("write mixed-state ARM ET_REL");
        let file = object::File::parse(&*bytes).expect("parse mixed-state ARM ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        let code = &layout.segments[0].1;
        assert_eq!(le32(&code[..4]), 0xfa00_0002, "ARM BL became BLX");
        assert_eq!(
            &code[4..8],
            &[0x00, 0xf0, 0x04, 0xe8],
            "Thumb BL became BLX"
        );
    }

    #[test]
    fn aarch64_calls_and_low12_relocations_apply_together() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        let data = object.section_id(write::StandardSection::Data);
        object.append_section_data(
            text,
            &[
                0x00, 0x00, 0x00, 0x94, // bl local
                0x00, 0x00, 0x00, 0x94, // bl external
                0x00, 0x00, 0x00, 0x90, // adrp x0, data
                0x00, 0x00, 0x00, 0x91, // add x0, x0, data@lo12
                0xc0, 0x03, 0x5f, 0xd6, // ret
            ],
            4,
        );
        object.append_section_data(data, &[0; 16], 16);
        let local = add_symbol(
            &mut object,
            b"local_status",
            write::SymbolSection::Section(text),
            16,
            SymbolKind::Text,
        );
        let external = add_symbol(
            &mut object,
            b"external_status",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        let datum = add_symbol(
            &mut object,
            b"datum",
            write::SymbolSection::Section(data),
            0,
            SymbolKind::Data,
        );
        add_elf_relocation(&mut object, text, 0, local, object::elf::R_AARCH64_CALL26);
        add_elf_relocation(
            &mut object,
            text,
            4,
            external,
            object::elf::R_AARCH64_CALL26,
        );
        add_elf_relocation(
            &mut object,
            text,
            8,
            datum,
            object::elf::R_AARCH64_ADR_PREL_PG_HI21,
        );
        add_elf_relocation(
            &mut object,
            text,
            12,
            datum,
            object::elf::R_AARCH64_ADD_ABS_LO12_NC,
        );

        let bytes = object.write().expect("write synthetic AArch64 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic AArch64 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        let code = &layout.segments[0].1;
        assert_eq!(le32(&code[..4]), 0x9400_0004);
        assert!(layout
            .funcsyms
            .iter()
            .any(|(_, name)| name == b"external_status"));
        assert_eq!(le32(&code[12..16]) & 0x003f_fc00, 0x0000_8000);
    }

    #[test]
    fn hexagon_got_words_follow_the_order_of_use() {
        let mut object = write::Object::new(BinaryFormat::Elf, Architecture::Hexagon, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        // { immext; r1 = memw(r2+##) } three times, and a nop with the halves of a constant.
        let load = [0x0000_4000u32, 0x9182_c001];
        let words: Vec<u8> = [load, load, load, [0x7f00_4000, 0x9182_c001]].concat().iter().flat_map(|w| w.to_le_bytes()).collect();
        object.append_section_data(text, &words, 16);
        let undefined = |object: &mut write::Object, name: &[u8]| {
            add_symbol(object, name, write::SymbolSection::Undefined, 0, SymbolKind::Unknown)
        };
        let (second, first) = (undefined(&mut object, b"second"), undefined(&mut object, b"first"));
        for (at, symbol) in [(0, first), (8, second), (16, first), (24, second)] {
            add_elf_relocation(&mut object, text, at, symbol, 69);
            add_elf_relocation(&mut object, text, at + 4, symbol, 71);
        }
        let bytes = object.write().expect("write a Hexagon object");
        let file = object::File::parse(&*bytes).expect("parse a Hexagon object");
        let layout = layout_relocatable(&file, &ElfFormat);
        let (got, end) = layout.got_range.expect("a global offset table");
        let segment = |at: u64| &layout.segments.iter().find(|(vma, _)| *vma == at).unwrap().1;
        let code: Vec<u32> = segment(RELOC_BASE).chunks(4).map(le32).collect();
        // `first` has the first word, `second` the next one, and a second use shares its word.
        assert_eq!(code[1], 0x9182_c001);
        assert_eq!(code[3], 0x9182_c081);
        assert_eq!(code[5], code[1]);
        assert_eq!(code[6..], [0x7f00_4000, 0x9182_c001], "misplaced halves change nothing");
        let held: Vec<u64> = segment(got).chunks(4).map(|w| u64::from(le32(w))).collect();
        assert_eq!(end - got, 4 * held.len() as u64);
        let address = |name: &str| layout.symbol_info.iter().find(|s| s.name == name).map(|s| s.vma);
        assert_ne!(held[0], held[1]);
        for (word, name) in [(held[0], "first"), (held[1], "second")] {
            assert!(address(name).is_none_or(|vma| vma == word), "{name}");
        }
    }

    #[test]
    fn ppc64_big_endian_calls_and_toc_family_apply() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::PowerPc64, Endianness::Big);
        let text = object.section_id(write::StandardSection::Text);
        let toc_section = object.add_section(Vec::new(), b".toc".to_vec(), SectionKind::Data);
        object.append_section_data(
            text,
            &[
                0x48, 0x00, 0x00, 0x01, // bl local
                0x48, 0x00, 0x00, 0x01, // bl external
                0x4e, 0x80, 0x00, 0x20, // blr
                0x3c, 0x42, 0x00, 0x00, // addis ..., .toc@ha
                0xe8, 0x42, 0x00, 0x02, // ld ..., .toc@l (DS low bits kept)
            ],
            4,
        );
        object.append_section_data(toc_section, &[0; 8], 8);
        let local = add_symbol(
            &mut object,
            b".local_status",
            write::SymbolSection::Section(text),
            8,
            SymbolKind::Text,
        );
        let external = add_symbol(
            &mut object,
            b".external_status",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        let toc_symbol = add_symbol(
            &mut object,
            b".toc",
            write::SymbolSection::Section(toc_section),
            0,
            SymbolKind::Data,
        );
        add_elf_relocation(&mut object, text, 0, local, object::elf::R_PPC64_REL24);
        add_elf_relocation(&mut object, text, 4, external, object::elf::R_PPC64_REL24);
        add_elf_relocation(
            &mut object,
            text,
            14,
            toc_symbol,
            object::elf::R_PPC64_TOC16_HA,
        );
        add_elf_relocation(
            &mut object,
            text,
            18,
            toc_symbol,
            object::elf::R_PPC64_TOC16_LO_DS,
        );

        let bytes = object.write().expect("write synthetic PPC64 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic PPC64 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        let code = &layout.segments[0].1;
        assert_eq!(
            u32::from_be_bytes(code[..4].try_into().unwrap()),
            0x4800_0009
        );
        assert_eq!(&code[14..16], &[0x00, 0x00]);
        assert_eq!(&code[18..20], &[0x80, 0x02]);
        assert!(layout
            .funcsyms
            .iter()
            .any(|(_, name)| name == b".external_status"));
    }

    /// A scaled low-12 relocation encodes bits 11:scale of the *page offset*.
    /// Padding `.text` past a page boundary puts a bit above 11 in the symbol
    /// address, which must not reach the immediate.
    #[test]
    fn aarch64_low12_resolves_a_symbol_on_a_later_page() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        let data = object.section_id(write::StandardSection::Data);
        let mut code: Vec<u8> = Vec::new();
        for _ in 0..0x400 {
            code.extend_from_slice(&0xd503_201fu32.to_le_bytes()); // nop
        }
        code.extend_from_slice(&0x9000_0003u32.to_le_bytes()); // adrp x3, datum
        code.extend_from_slice(&0xb940_0060u32.to_le_bytes()); // ldr w0, [x3, :lo12:datum]
        code.extend_from_slice(&0xd65f_03c0u32.to_le_bytes()); // ret
        object.append_section_data(text, &code, 4);
        object.append_section_data(data, &[0; 0x20], 8);
        let datum = add_symbol(
            &mut object,
            b"datum",
            write::SymbolSection::Section(data),
            0x18,
            SymbolKind::Data,
        );
        add_elf_relocation(
            &mut object,
            text,
            0x1000,
            datum,
            object::elf::R_AARCH64_ADR_PREL_PG_HI21,
        );
        add_elf_relocation(
            &mut object,
            text,
            0x1004,
            datum,
            object::elf::R_AARCH64_LDST32_ABS_LO12_NC,
        );

        let bytes = object.write().expect("write paged AArch64 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse paged AArch64 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);

        let data_index = file
            .sections()
            .find(|section| section.name().ok() == Some(".data"))
            .expect("synthetic .data")
            .index();
        let datum_vma = layout.section_vma[&data_index] + 0x18;
        assert!(datum_vma & 0xf000 != 0, "datum must sit past a page boundary");

        let text_vma = layout.segments[0].0;
        let code = &layout.segments[0].1;
        let adrp = le32(&code[0x1000..0x1004]);
        let ldr = le32(&code[0x1004..0x1008]);
        let pages = (((adrp >> 5) & 0x7ffff) << 2) | ((adrp >> 29) & 3);
        let page_base =
            ((text_vma + 0x1000) & !0xfff).wrapping_add(u64::from(pages).wrapping_shl(12));
        let offset = u64::from((ldr >> 10) & 0xfff) << 2;
        assert_eq!(page_base + offset, datum_vma);
    }

    /// A tail call is spelled as a jump relocation, not a call one. Its
    /// undefined target still needs a named extern slot: the branch is patched
    /// to that slot either way, and an unnamed one leaves the *calling*
    /// function undecompilable.
    #[test]
    fn aarch64_tail_call_to_an_undefined_symbol_binds_an_extern_function() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(
            text,
            &[
                0x00, 0x00, 0x00, 0x14, // b tail_only
                0xc0, 0x03, 0x5f, 0xd6, // ret
            ],
            4,
        );
        let external = add_symbol(
            &mut object,
            b"tail_only",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        add_elf_relocation(&mut object, text, 0, external, object::elf::R_AARCH64_JUMP26);

        let bytes = object.write().expect("write synthetic AArch64 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic AArch64 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        let slot = layout
            .funcsyms
            .iter()
            .find(|(_, name)| name == b"tail_only")
            .expect("jump-only extern is named")
            .0;
        let code = &layout.segments[0].1;
        let displacement = ((le32(&code[..4]) & 0x03ff_ffff) as i32) << 6 >> 4;
        assert_eq!(
            layout.segments[0].0.wrapping_add_signed(displacement.into()),
            slot,
            "the patched branch must reach the named slot"
        );
    }

    #[test]
    fn sparc_split_relocation_names_only_matching_jmpl_targets() {
        for (name, high, low, same_symbol, addend, expected) in [
            ("tail", 0x03000000u32, 0x81c06000u32, true, 0, true),
            ("call", 0x03000000, 0x9fc06000, true, 0, true),
            ("load", 0x03000000, 0xc2006000, true, 0, false),
            ("address", 0x03000000, 0x82106000, true, 0, false),
            ("other_register", 0x03000000, 0x81c0a000, true, 0, false),
            ("register_jump", 0x03000000, 0x81c04000, true, 0, false),
            ("zero_register", 0x01000000, 0x81c02000, true, 0, false),
            ("other_symbol", 0x03000000, 0x81c06000, false, 0, false),
            ("interior_target", 0x03000000, 0x81c06000, true, 4, false),
        ] {
            let mut object =
                write::Object::new(BinaryFormat::Elf, Architecture::Sparc, Endianness::Big);
            let text = object.section_id(write::StandardSection::Text);
            let code: Vec<u8> = high
                .to_be_bytes()
                .into_iter()
                .chain(low.to_be_bytes())
                .collect();
            object.append_section_data(text, &code, 4);
            let target = add_symbol(
                &mut object,
                b"provider",
                write::SymbolSection::Undefined,
                0,
                SymbolKind::Unknown,
            );
            let high_target = if same_symbol {
                target
            } else {
                add_symbol(
                    &mut object,
                    b"other",
                    write::SymbolSection::Undefined,
                    0,
                    SymbolKind::Unknown,
                )
            };
            add_elf_relocation(&mut object, text, 0, high_target, object::elf::R_SPARC_HI22);
            object
                .add_relocation(
                    text,
                    write::Relocation {
                        offset: 4,
                        symbol: target,
                        addend,
                        flags: RelocationFlags::Elf {
                            r_type: object::elf::R_SPARC_LO10,
                        },
                    },
                )
                .expect("add low relocation");
            let bytes = object.write().expect("write SPARC object");
            let file = object::File::parse(&*bytes).expect("parse SPARC object");
            let layout = layout_relocatable(&file, &ElfFormat);
            assert_eq!(
                layout
                    .funcsyms
                    .iter()
                    .any(|(_, symbol)| symbol == b"provider"),
                expected,
                "{name}",
            );
            if expected {
                assert!(
                    layout.diagnostics.is_empty(),
                    "{name}: {:?}",
                    layout.diagnostics
                );
                let slot = layout
                    .funcsyms
                    .iter()
                    .find(|(_, symbol)| symbol == b"provider")
                    .unwrap()
                    .0;
                let patched = &layout.segments[0].1;
                let high = u32::from_be_bytes(patched[..4].try_into().unwrap());
                let low = u32::from_be_bytes(patched[4..8].try_into().unwrap());
                assert_eq!(((high & 0x3fffff) << 10 | low & 0x3ff) as u64, slot);
            }
        }
    }

    #[test]
    fn arm_tail_call_to_an_undefined_symbol_binds_an_extern_function() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(
            text,
            &[
                0xfe, 0xff, 0xff, 0xea, // b tail_only, implicit addend -8
                0x1e, 0xff, 0x2f, 0xe1, // bx lr
            ],
            4,
        );
        let external = add_symbol(
            &mut object,
            b"tail_only",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        add_elf_relocation(&mut object, text, 0, external, object::elf::R_ARM_JUMP24);

        let bytes = object.write().expect("write synthetic ARM ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic ARM ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        assert!(
            layout.funcsyms.iter().any(|(_, name)| name == b"tail_only"),
            "jump-only extern is named"
        );
        assert_eq!(
            le32(&layout.segments[0].1[..4]) & 0xff00_0000,
            0xea00_0000,
            "the unconditional branch opcode must be retained"
        );
    }

    #[test]
    fn ppc64_rel24_binds_external_targets_for_branches_and_calls_alike() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::PowerPc64, Endianness::Big);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(
            text,
            &[
                0x48, 0x00, 0x00, 0x00, // b branch_target
                0x48, 0x00, 0x00, 0x01, // bl call_target
                0x4e, 0x80, 0x00, 0x20, // blr
            ],
            4,
        );
        let branch_target = add_symbol(
            &mut object,
            b"branch_target",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        let call_target = add_symbol(
            &mut object,
            b"call_target",
            write::SymbolSection::Undefined,
            0,
            SymbolKind::Unknown,
        );
        add_elf_relocation(
            &mut object,
            text,
            0,
            branch_target,
            object::elf::R_PPC64_REL24,
        );
        add_elf_relocation(
            &mut object,
            text,
            4,
            call_target,
            object::elf::R_PPC64_REL24,
        );

        let bytes = object.write().expect("write synthetic PPC64 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic PPC64 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics);
        assert!(layout
            .funcsyms
            .iter()
            .any(|(_, name)| name == b"branch_target"));
        assert!(layout
            .funcsyms
            .iter()
            .any(|(_, name)| name == b"call_target"));
    }

    #[test]
    fn past_section_relocations_are_counted_without_touching_bytes() {
        let mut object =
            write::Object::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let text = object.section_id(write::StandardSection::Text);
        object.append_section_data(text, &0xe12f_ff1eu32.to_le_bytes(), 4);
        let target = add_symbol(
            &mut object,
            b"target",
            write::SymbolSection::Section(text),
            0,
            SymbolKind::Text,
        );
        add_elf_relocation(&mut object, text, 4, target, object::elf::R_ARM_CALL);

        let bytes = object.write().expect("write out-of-bounds relocation");
        let file = object::File::parse(&*bytes).expect("parse out-of-bounds relocation");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert_eq!(layout.diagnostics.total(), 1);
        assert!(layout
            .diagnostics
            .report_lines()
            .iter()
            .any(|line| { line.contains(RelocationFailure::PastSectionEnd.label()) }));
        assert_eq!(layout.segments[0].1, 0xe12f_ff1eu32.to_le_bytes());
    }

    #[test]
    fn relocation_diagnostic_detail_is_bounded_but_counts_are_exact() {
        let mut diagnostics = RelocDiagnostics::default();
        for offset in 0..4_000 {
            diagnostics.record(
                Architecture::Arm,
                Some(255),
                RelocationFailure::Unsupported,
                RELOC_BASE,
                offset * 4,
            );
        }
        let lines = diagnostics.report_lines();
        assert_eq!(diagnostics.total(), 4_000);
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].contains("4000 relocation(s) skipped"),
            "{:?}",
            lines
        );
        assert!(lines[1].contains("count=4000"), "{:?}", lines);
        assert!(
            lines[1].contains("sample(s)-suppressed=3997"),
            "{:?}",
            lines
        );
        assert!(lines.iter().map(String::len).sum::<usize>() < 512);
    }

    #[test]
    fn relocation_diagnostics_render_every_reason_and_cap_groups_deterministically() {
        let reasons = [
            RelocationFailure::Unsupported,
            RelocationFailure::UnresolvedTarget,
            RelocationFailure::MissingToc,
            RelocationFailure::PastSectionEnd,
            RelocationFailure::RequiresVeneer,
            RelocationFailure::Misaligned,
            RelocationFailure::OutOfRange,
            RelocationFailure::InvalidEncoding,
        ];
        let mut diagnostics = RelocDiagnostics::default();
        for (r_type, reason) in reasons.into_iter().enumerate() {
            diagnostics.record(
                Architecture::Arm,
                Some(r_type as u32),
                reason,
                RELOC_BASE,
                0,
            );
        }
        let lines = diagnostics.report_lines();
        assert_eq!(lines.len(), reasons.len() + 1);
        for reason in reasons {
            assert!(
                lines.iter().any(|line| line.contains(reason.label())),
                "missing reason {reason:?}: {lines:?}"
            );
        }

        let mut capped = RelocDiagnostics::default();
        for r_type in 0..10 {
            capped.record(
                Architecture::Arm,
                Some(r_type),
                RelocationFailure::Unsupported,
                RELOC_BASE,
                0,
            );
        }
        let lines = capped.report_lines();
        assert_eq!(lines.len(), DIAGNOSTIC_GROUP_LIMIT + 1);
        assert!(lines[0].contains("showing 8 group(s), 2 suppressed"));
        for (r_type, line) in lines.iter().skip(1).enumerate() {
            assert!(line.contains(&format!("({r_type})")), "{lines:?}");
        }
        assert!(!lines
            .iter()
            .any(|line| line.contains("(8)") || line.contains("(9)")));
    }

    fn word_at(layout: &RelocLayout, address: u64, width: usize) -> u64 {
        let (base, data) = layout
            .segments
            .iter()
            .find(|(vma, data)| *vma <= address && address < vma + data.len() as u64)
            .expect("address in a laid-out segment");
        let at = (address - base) as usize;
        data[at..at + width].iter().fold(0, |acc, b| (acc << 8) | u64::from(*b))
    }

    fn half(layout: &RelocLayout, insn: u64) -> i64 {
        i64::from(word_at(layout, insn, 4) as u16 as i16)
    }

    /// An o32 PIC prologue, a call through the GOT, a direct `jal`, a
    /// `%hi`/`%lo` address and a `$gp`-relative load: each resolves against the
    /// synthetic `_gp` and GOT the layout makes.
    #[test]
    fn mips_object_gets_a_gp_a_got_and_its_calls_and_addresses() {
        let mut object = write::Object::new(BinaryFormat::Elf, Architecture::Mips, Endianness::Big);
        let text = object.section_id(write::StandardSection::Text);
        let data = object.section_id(write::StandardSection::Data);
        let sdata = object.add_section(Vec::new(), b".sdata".to_vec(), SectionKind::Data);
        let words: [u32; 13] = [
            0x3c1c_0000, // lui gp, %hi(_gp_disp)
            0x279c_0000, // addiu gp, gp, %lo(_gp_disp)
            0x0399_e021, // addu gp, gp, t9
            0x8f99_0000, // lw t9, %call16(ext)(gp)
            0x0320_f809, // jalr t9
            0x0000_0000,
            0x0c00_0000, // jal local_f
            0x0000_0000,
            0x3c02_0000, // lui v0, %hi(datum)
            0x8c42_0004, // lw v0, %lo(datum+4)(v0)
            0x8f83_0000, // lw v1, %gp_rel(small)(gp)
            0x03e0_0008, // local_f: jr ra
            0x0000_0000,
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        object.append_section_data(text, &code, 4);
        object.append_section_data(data, &[0; 16], 4);
        object.append_section_data(sdata, &[0; 8], 4);
        let gp_disp = add_symbol(&mut object, b"_gp_disp", write::SymbolSection::Undefined, 0, SymbolKind::Unknown);
        let ext = add_symbol(&mut object, b"ext", write::SymbolSection::Undefined, 0, SymbolKind::Unknown);
        let local_f = add_symbol(&mut object, b"local_f", write::SymbolSection::Section(text), 0x2c, SymbolKind::Text);
        let datum = add_symbol(&mut object, b"datum", write::SymbolSection::Section(data), 8, SymbolKind::Data);
        let small = add_symbol(&mut object, b"small", write::SymbolSection::Section(sdata), 4, SymbolKind::Data);
        add_elf_relocation(&mut object, text, 0, gp_disp, object::elf::R_MIPS_HI16);
        add_elf_relocation(&mut object, text, 4, gp_disp, object::elf::R_MIPS_LO16);
        add_elf_relocation(&mut object, text, 12, ext, object::elf::R_MIPS_CALL16);
        add_elf_relocation(&mut object, text, 16, ext, object::elf::R_MIPS_JALR);
        add_elf_relocation(&mut object, text, 24, local_f, object::elf::R_MIPS_26);
        add_elf_relocation(&mut object, text, 32, datum, object::elf::R_MIPS_HI16);
        add_elf_relocation(&mut object, text, 36, datum, object::elf::R_MIPS_LO16);
        add_elf_relocation(&mut object, text, 40, small, object::elf::R_MIPS_GPREL16);

        let bytes = object.write().expect("write synthetic MIPS ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic MIPS ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics.report_lines());
        let vma = |name: &str| layout.section_info.iter().find(|s| s.name == name).unwrap().vma;
        let (text, data, sdata) = (vma(".text"), vma(".data"), vma(".sdata"));
        let (got, got_end) = layout.got_range.expect("a GOT");
        let gp = got + 0x7ff0;
        assert!(got > data && sdata >= got_end, "the GOT sits before the small data");

        let rebuilt = ((word_at(&layout, text, 4) as i64 & 0xffff) << 16) + half(&layout, text + 4) + text as i64;
        assert_eq!(rebuilt as u64, gp, "the prologue rebuilds _gp from t9");
        let slot = (gp as i64 + half(&layout, text + 12)) as u64;
        assert!(got <= slot && slot < got_end);
        let ext_at = layout.funcsyms.iter().find(|(_, n)| n == b"ext").expect("ext is a function").0;
        assert_eq!(word_at(&layout, slot, 4), ext_at, "ext's GOT entry");
        assert_eq!(word_at(&layout, text + 16, 4), 0x0320_f809, "JALR is a hint");
        assert_eq!(word_at(&layout, text + 24, 4), 0x0c00_0000 | ((text + 0x2c) >> 2));
        let hi = (word_at(&layout, text + 32, 4) as i64 & 0xffff) << 16;
        assert_eq!((hi + half(&layout, text + 36)) as u64, data + 8 + 4);
        assert_eq!((gp as i64 + half(&layout, text + 40)) as u64, sdata + 4);
    }

    /// PowerPC32 calls: `REL24` to a local function, and the `PLTREL24` of a
    /// `-fPIC` object, whose addend is no part of the target; `@ha`/`@l`
    /// address halves.
    #[test]
    fn ppc32_object_calls_and_address_halves_apply() {
        let mut object = write::Object::new(BinaryFormat::Elf, Architecture::PowerPc, Endianness::Big);
        let text = object.section_id(write::StandardSection::Text);
        let data = object.section_id(write::StandardSection::Data);
        let words: [u32; 5] = [
            0x4800_0001, // bl local_f
            0x4800_0001, // bl ext@plt
            0x3d20_0000, // lis r9, datum@ha
            0x8069_0000, // lwz r3, datum@l(r9)
            0x4e80_0020, // local_f: blr
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        object.append_section_data(text, &code, 4);
        object.append_section_data(data, &[0; 0x9000], 4);
        let local_f = add_symbol(&mut object, b"local_f", write::SymbolSection::Section(text), 16, SymbolKind::Text);
        let ext = add_symbol(&mut object, b"ext", write::SymbolSection::Undefined, 0, SymbolKind::Unknown);
        let datum = add_symbol(&mut object, b"datum", write::SymbolSection::Section(data), 0x8ff0, SymbolKind::Data);
        add_elf_relocation(&mut object, text, 0, local_f, object::elf::R_PPC_REL24);
        object
            .add_relocation(
                text,
                write::Relocation {
                    offset: 4,
                    symbol: ext,
                    addend: 0x8000,
                    flags: RelocationFlags::Elf { r_type: object::elf::R_PPC_PLTREL24 },
                },
            )
            .unwrap();
        add_elf_relocation(&mut object, text, 10, datum, object::elf::R_PPC_ADDR16_HA);
        add_elf_relocation(&mut object, text, 14, datum, object::elf::R_PPC_ADDR16_LO);

        let bytes = object.write().expect("write synthetic PPC32 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic PPC32 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics.report_lines());
        let vma = |name: &str| layout.section_info.iter().find(|s| s.name == name).unwrap().vma;
        let (text, data) = (vma(".text"), vma(".data"));
        assert_eq!(word_at(&layout, text, 4), 0x4800_0011);
        let ext_at = layout.funcsyms.iter().find(|(_, n)| n == b"ext").expect("ext is a function").0;
        assert_eq!(word_at(&layout, text + 4, 4), 0x4800_0001 | (ext_at - (text + 4)));
        let hi = (word_at(&layout, text + 8, 4) as i64 & 0xffff) << 16;
        assert_eq!((hi + half(&layout, text + 12)) as u64, data + 0x8ff0);
        assert!(layout.got_range.is_none());
    }

    /// A PowerPC64 ELFv1 object names each function by its `.opd`
    /// descriptor. The function is the code the descriptor points at, and a
    /// call to the descriptor's symbol branches there.
    #[test]
    fn ppc64_elfv1_descriptors_name_and_receive_calls_at_their_code() {
        let mut object = write::Object::new(BinaryFormat::Elf, Architecture::PowerPc64, Endianness::Big);
        let text = object.section_id(write::StandardSection::Text);
        let opd = object.add_section(Vec::new(), b".opd".to_vec(), SectionKind::Data);
        let toc = object.add_section(Vec::new(), b".toc".to_vec(), SectionKind::Data);
        let words: [u32; 4] = [0x4800_0001, 0x4800_0001, 0x4e80_0020, 0x4e80_0020];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        object.append_section_data(text, &code, 4);
        object.append_section_data(opd, &[0; 48], 8);
        let opd_sym = object.section_symbol(opd);
        object.append_section_data(toc, &[0; 8], 8);
        let text_sym = object.section_symbol(text);
        let f = add_symbol(&mut object, b"f", write::SymbolSection::Section(opd), 0, SymbolKind::Text);
        let g = add_symbol(&mut object, b"g", write::SymbolSection::Section(opd), 24, SymbolKind::Text);
        let _ = f;
        add_elf_relocation(&mut object, text, 0, g, object::elf::R_PPC64_REL24);
        // A call to a static function: `.opd` plus its descriptor's offset.
        object
            .add_relocation(
                text,
                write::Relocation {
                    offset: 4,
                    symbol: opd_sym,
                    addend: 24,
                    flags: RelocationFlags::Elf { r_type: object::elf::R_PPC64_REL24 },
                },
            )
            .unwrap();
        for (offset, addend) in [(0u64, 0i64), (24, 12)] {
            object
                .add_relocation(
                    opd,
                    write::Relocation {
                        offset,
                        symbol: text_sym,
                        addend,
                        flags: RelocationFlags::Elf { r_type: object::elf::R_PPC64_ADDR64 },
                    },
                )
                .unwrap();
        }

        let bytes = object.write().expect("write synthetic PPC64 ELFv1 ET_REL");
        let file = object::File::parse(&*bytes).expect("parse synthetic PPC64 ELFv1 ET_REL");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics.report_lines());
        let vma = |name: &str| layout.section_info.iter().find(|s| s.name == name).unwrap().vma;
        let (text, opd) = (vma(".text"), vma(".opd"));
        let at = |name: &[u8]| layout.funcsyms.iter().find(|(_, n)| n == name).map(|f| f.0);
        assert_eq!(at(b"f"), Some(text));
        assert_eq!(at(b"g"), Some(text + 12));
        assert_eq!(word_at(&layout, text, 4), 0x4800_000d, "bl g reaches g's code");
        assert_eq!(word_at(&layout, text + 4, 4), 0x4800_0009, "bl .opd+24 reaches g's code");
        let descriptors: Vec<(u64, u64)> = layout.opd.iter().map(|d| (d.0, d.1)).collect();
        assert_eq!(descriptors, vec![(opd, text), (opd + 24, text + 12)]);
        assert!(layout.opd.iter().all(|d| d.2 == Some(vma(".toc") + 0x8000)));
    }

    /// Medium-model code with no `.toc` reaches its data as `@toc@ha`/`@toc@l`
    /// halves; the TOC the linker would make still resolves them, and its
    /// base is the descriptor's TOC.
    #[test]
    fn ppc64_object_without_a_toc_section_still_has_a_toc() {
        let mut object = write::Object::new(BinaryFormat::Elf, Architecture::PowerPc64, Endianness::Big);
        let text = object.section_id(write::StandardSection::Text);
        let data = object.section_id(write::StandardSection::Data);
        let opd = object.add_section(Vec::new(), b".opd".to_vec(), SectionKind::Data);
        let words: [u32; 3] = [0x3d22_0000, 0x3869_0000, 0x4e80_0020]; // addis r9,r2; addi r3,r9; blr
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        object.append_section_data(text, &code, 4);
        object.append_section_data(data, &[0; 0x100], 8);
        object.append_section_data(opd, &[0; 24], 8);
        let text_sym = object.section_symbol(text);
        let datum = add_symbol(&mut object, b"datum", write::SymbolSection::Section(data), 0x40, SymbolKind::Data);
        add_symbol(&mut object, b"f", write::SymbolSection::Section(opd), 0, SymbolKind::Text);
        for (section, offset, symbol, r_type, addend) in [
            (text, 2u64, datum, object::elf::R_PPC64_TOC16_HA, 0i64),
            (text, 6, datum, object::elf::R_PPC64_TOC16_LO, 0),
            (opd, 0, text_sym, object::elf::R_PPC64_ADDR64, 0),
        ] {
            object
                .add_relocation(section, write::Relocation { offset, symbol, addend, flags: RelocationFlags::Elf { r_type } })
                .unwrap();
        }
        let toc_word = write::Relocation {
            offset: 8,
            symbol: object.section_symbol(opd),
            addend: 0,
            flags: RelocationFlags::Elf { r_type: object::elf::R_PPC64_TOC },
        };
        object.add_relocation(opd, toc_word).unwrap();

        let bytes = object.write().expect("write synthetic PPC64 ET_REL without .toc");
        let file = object::File::parse(&*bytes).expect("parse synthetic PPC64 ET_REL without .toc");
        let layout = layout_relocatable(&file, &ElfFormat);
        assert!(layout.diagnostics.is_empty(), "{:?}", layout.diagnostics.report_lines());
        let vma = |name: &str| layout.section_info.iter().find(|s| s.name == name).unwrap().vma;
        let toc = layout.opd.first().and_then(|d| d.2).expect("the descriptor's TOC");
        assert_eq!(word_at(&layout, vma(".opd") + 8, 8), toc);
        let reached = toc as i64 + (half(&layout, vma(".text")) << 16) + half(&layout, vma(".text") + 4);
        assert_eq!(reached as u64, vma(".data") + 0x40);
    }

    /// `floatparam_x86_64.o` with the `sh_size` of the named section replaced.
    fn with_section_size(name: &str, size: u64) -> Vec<u8> {
        with_section_field(include_bytes!("../../tests/fixtures/floatparam_x86_64.o"), name, 0x20, size)
    }

    /// `image` with one 8-byte section header field of the named section replaced.
    fn with_section_field(image: &[u8], name: &str, field: usize, value: u64) -> Vec<u8> {
        let mut bytes = image.to_vec();
        let index = object::File::parse(image).unwrap().section_by_name(name).unwrap().index().0;
        let shoff = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
        let at = shoff + index * 64 + field;
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        bytes
    }

    fn laid(bytes: &[u8]) -> RelocLayout {
        layout_relocatable(&object::File::parse(bytes).unwrap(), &ElfFormat)
    }

    fn section<'a>(layout: &'a RelocLayout, name: &str) -> Option<&'a RelocSectionInfo> {
        layout.section_info.iter().find(|s| s.name == name)
    }

    #[test]
    fn declared_zero_fill_is_bounded_per_object() {
        let plain = laid(include_bytes!("../../tests/fixtures/floatparam_x86_64.o"));
        assert!(plain.diagnostics.is_empty(), "{:?}", plain.diagnostics);
        assert_eq!(section(&plain, ".bss").unwrap().size, 8);

        let within = laid(&with_section_size(".bss", 1 << 20));
        assert!(within.diagnostics.is_empty(), "{:?}", within.diagnostics);
        assert_eq!(section(&within, ".bss").unwrap().size, 1 << 20);

        for declared in [ZERO_FILL_LIMIT + 1, 0x9110_9de2, 0x00ff_ffff_ffff_0000, u64::MAX] {
            let layout = laid(&with_section_size(".bss", declared));
            let bss = section(&layout, ".bss").unwrap();
            assert_eq!(bss.size, ZERO_FILL_LIMIT, "{declared:#x}");
            assert_eq!(
                layout.diagnostics.truncated_sections(),
                [TruncatedSection { name: ".bss".into(), declared, laid: ZERO_FILL_LIMIT }]
            );
            let total: usize = layout.segments.iter().map(|(_, data)| data.len()).sum();
            assert!(total as u64 <= ZERO_FILL_LIMIT + (1 << 20), "{total:#x}");
            assert_eq!(section(&layout, ".text"), section(&plain, ".text"));
            assert_eq!(section(&layout, ".data").unwrap().size, 4);
            assert!(layout.diagnostics.report_lines()[0].contains("\".bss\""));
        }
    }

    #[test]
    fn a_file_backed_extent_past_the_file_is_bounded_and_code_is_never_filled() {
        let declared = u64::MAX / 2;
        let layout = laid(&with_section_size(".text", declared));
        assert!(section(&layout, ".text").is_none());
        assert_eq!(
            layout.diagnostics.truncated_sections(),
            [TruncatedSection { name: ".text".into(), declared, laid: 0 }]
        );
        assert_eq!(section(&layout, ".bss").unwrap().size, 8);

        let layout = laid(&with_section_size(".data", declared));
        assert_eq!(section(&layout, ".bss").unwrap().size, 8);
        assert_eq!(section(&layout, ".data").unwrap().size, ZERO_FILL_LIMIT - 8);
        assert_eq!(layout.diagnostics.truncated_sections().len(), 1);
    }

    #[test]
    fn the_analyzer_view_carries_the_laid_sizes() {
        for (name, declared, laid) in [(".text", 1u64 << 40, 0), (".bss", 1 << 40, ZERO_FILL_LIMIT)] {
            let bytes = with_section_size(name, declared);
            let file = object::File::parse(&*bytes).unwrap();
            let view = crate::loader::kuna_relocrebase::rebased_view(&file, &bytes).unwrap();
            let seen = object::File::parse(&*view.bytes).unwrap();
            assert_eq!(seen.section_by_name(name).unwrap().size(), laid, "{name}");
            assert!(view.ranges.iter().all(|&(lo, hi)| hi - lo <= ZERO_FILL_LIMIT));
        }
    }

    #[test]
    fn executable_zero_fill_storage_is_not_filled() {
        const WRITE_ALLOC_EXEC: u64 = 0x7;
        let bytes = with_section_field(&with_section_size(".bss", 1 << 40), ".bss", 0x8, WRITE_ALLOC_EXEC);
        let layout = laid(&bytes);
        assert!(section(&layout, ".bss").is_none());
        assert_eq!(layout.diagnostics.truncated_sections()[0].laid, 0);
    }

    #[test]
    fn an_object_left_with_no_section_still_gets_the_patched_view() {
        let mut bytes = with_section_size(".text", 1 << 40);
        for name in [".rodata.cst4", ".bss", ".data"] {
            bytes = with_section_field(&bytes, name, 0x20, 0);
        }
        let file = object::File::parse(&*bytes).unwrap();
        assert!(laid(&bytes).section_vma.is_empty());
        let view = crate::loader::kuna_relocrebase::rebased_view(&file, &bytes).unwrap();
        let seen = object::File::parse(&*view.bytes).unwrap();
        assert_eq!(seen.section_by_name(".text").unwrap().size(), 0);
    }
}
