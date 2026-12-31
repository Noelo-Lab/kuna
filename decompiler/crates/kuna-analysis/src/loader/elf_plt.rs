//! ELF PLT/GOT import-name resolution — the kuna analog of Ghidra's Java
//! `ElfDefaultGotPltMarkup` + `ElfProgramBuilder::createExternalFunctionLinkage`
//! (`Ghidra/Features/Base/.../elf/ElfDefaultGotPltMarkup.java`,
//! `.../opinion/ElfProgramBuilder.java`).
//!
//! ## Why this lives in kuna at all
//!
//! kuna ports Ghidra's C++ *decompiler*; the resolution of a PLT stub
//! (`0x400510`) to its imported library name (`puts`) is done by Ghidra's Java
//! *loader/analyzer* layer, which the port never carried over.  Without it a CALL
//! to a PLT stub has no symbol, so `FlowInfo::queryCall` (kuna
//! `decompile_drive.rs::query_call`) finds nothing and the printer falls back to
//! `sub_<addr>`.  This module reconstructs the stub→name mapping straight from the
//! ELF, so the loader can register the imports as ordinary `FunctionSymbol`s in
//! the same stream as the `.symtab`/`.dynsym` defined functions (the
//! "correct-names" model — the full external-location/thunk object model is a
//! deferred follow-up).
//!
//! ## Algorithm (matches `ElfDefaultGotPltMarkup`'s correlation)
//!
//! 1. **`got_slot → name`** from the dynamic relocations: each relocation's
//!    `r_offset` is a GOT slot address and its symbol index resolves (in the
//!    *dynamic* symbol table) to the imported name.  See [`build_got_name_map`].
//! 2. **`plt_stub → got_slot`** by decoding each `.plt*` section's indirect jump
//!    per architecture, then matching the decoded GOT target against the map.
//!    Matching the *decoded target* (rather than trusting PLT-entry order) is
//!    self-correcting: the resolver stub (PLT0) and `IRELATIVE`/IFUNC stubs jump
//!    to slots that are not symbol-bearing relocations, so they fall out of the
//!    map and are dropped automatically.
//!
//! Both inputs are section-keyed, so an ELF with no usable section table gets
//! neither.  [`resolve_from_dynamic_segment`] re-derives them from `PT_DYNAMIC`
//! (see [`crate::loader::elf_dynseg`]) and runs only when the section path found
//! nothing at all.
//!
//! Everything degrades gracefully: an unsupported architecture, a missing
//! dynamic symbol table, or an undecodable stub yields fewer (or zero) entries,
//! leaving the pre-existing behavior unchanged.  This module never panics and
//! never errors — it only ever produces *more* names.

pub(crate) mod defined;
pub(crate) mod undefined;
mod x86_segments;

use std::collections::{HashMap, HashSet};

use object::read::{Object, ObjectSection, ObjectSymbol};
use object::{Architecture, RelocationTarget};

/// One resolved PLT-stub import: the stub entry address (the CALL target the
/// decompiler sees) and the clean imported name.
#[derive(Clone, Debug)]
pub(crate) struct PltSym {
    /// PLT stub entry address (`FunctionSymbol` address; what a CALL targets).
    pub addr: u64,
    /// Imported function name (raw `.dynstr` bytes, `@VERSION` stripped).
    pub name: Vec<u8>,
    /// The GOT slot the stub jumps through, when it was decoded from the stub, or
    /// a MIPS stub's own by the GOT layout.
    pub slot: Option<u64>,
    /// (kuna) What states `name`: the symbol table, or the loader for an IFUNC
    /// stub's `ifunc_<resolver>`, which it composes and no symbol names.
    pub source: crate::kuna_namesource::NameSource,
}

/// Resolve PLT-stub call targets to their imported function names.
///
/// Returns one `(stub_addr, name)` per decodable PLT entry whose decoded GOT
/// target matches a symbol-bearing dynamic relocation.  Empty when the binary
/// has no dynamic imports, an unsupported architecture, or stubs this decoder
/// does not recognize.
///
/// `bytes` is the raw image, used only by the `PT_DYNAMIC` fallback below.
pub(crate) fn resolve_plt_imports(file: &object::File, bytes: &[u8]) -> Vec<PltSym> {
    resolve_with_source(file, bytes, None).0
}

/// Whether the decoder had to scan executable segments without PLT section bounds.
pub(crate) fn resolve_with_source(
    file: &object::File,
    bytes: &[u8],
    bindings: Option<&super::elf_dynseg::Bindings<'_>>,
) -> (Vec<PltSym>, bool) {
    let out = resolve_from_sections(file, super::nso::is_view(bytes));
    if !out.is_empty() {
        return (out, false);
    }
    // Every input above is keyed on the section table, so an ELF without one
    // yields nothing at all.  Re-derive the same facts from `PT_DYNAMIC`, which
    // is how the run-time loader finds them.  See [`resolve_from_dynamic_segment`].
    (resolve_from_dynamic_segment(file, bytes, bindings), true)
}

/// The section-driven resolution: `.dynsym`/`SHT_RELA` for the names, `.plt*`
/// for the stubs.  Unchanged behavior for any image whose section table is
/// intact — which is every image that ever reached this code before.
fn resolve_from_sections(file: &object::File, nso: bool) -> Vec<PltSym> {
    let arch = file.architecture();
    if arch == Architecture::PowerPc {
        return super::kuna_ppc32_imports::resolve(file);
    }

    // MIPS has no regular `.plt` code section and emits NO `R_MIPS_JUMP_SLOT`
    // relocations for its lazy imports: the stub→name correspondence is carried by
    // the dynamic table's GOT layout (`DT_MIPS_LOCAL_GOTNO`/`DT_MIPS_GOTSYM`), not
    // by relocations.  It therefore runs its own resolver (`resolve_mips_imports`)
    // *before* the relocation-driven path below, which would otherwise early-return
    // on the empty `build_got_name_map`.  See [`resolve_mips_imports`].
    if super::kuna_mipsabi::is_mips(arch) {
        return resolve_mips_imports(file);
    }

    let got_to_name = build_got_name_map(file);
    // (kuna ifuncfpret) A statically-linked binary can have NO symbol-named PLT
    // imports yet still carry IFUNC (IRELATIVE) `.plt.sec` stubs to name, so the
    // early-out must also account for the ifunc pass below.
    let ifunc_enabled = kuna_decomp::kuna_ifuncfpret::ifuncfpret_enabled();
    if got_to_name.is_empty() && !(ifunc_enabled && !build_got_ifunc_map(file).is_empty()) {
        return Vec::new();
    }

    let mut out: Vec<PltSym> = Vec::new();
    // GOT slots already named, so an import that appears in both `.plt.sec` (the
    // CET call target) and `.plt` (the lazy-resolution stub) is named once, at
    // the higher-priority section.
    let mut named_got: HashSet<u64> = HashSet::new();

    if nso && arch == Architecture::Aarch64 {
        if let Some(text) = file.section_by_name(".text") {
            let data = text.data().unwrap_or_default();
            for off in (0..data.len().saturating_sub(15)).step_by(4) {
                let stub = &data[off..off + 16];
                if stub[12..] != 0xd61f0220u32.to_le_bytes() {
                    continue;
                }
                let add = u32::from_le_bytes(stub[8..12].try_into().unwrap());
                let ldr = u32::from_le_bytes(stub[4..8].try_into().unwrap());
                if add & 0xffc003ff != 0x91000210 || (add >> 10) & 4095 != ((ldr >> 10) & 4095) * 8 {
                    continue;
                }
                let entry = text.address().wrapping_add(off as u64);
                if let Some(slot) = aarch64_slot(entry, stub) {
                    record(entry, slot, &got_to_name, &mut out, &mut named_got);
                }
            }
        }
        return out;
    }

    // (kuna) i386-PIE PLT stubs are GOT-relative (`jmp *disp(%ebx)`, `FF A3
    // <disp32>`), so decoding them needs the GOT base that `%ebx` holds at the
    // call site.  Derive it once (angr `test_decompiling_nl_i386_pie`) and thread
    // it to `decode_i386`; `None` off-i386 or when no GOT anchor exists (non-PIC
    // i386), in which case `decode_i386` decodes only the non-PIC `FF 25 <abs32>`
    // form exactly as before.
    let i386_got_base = if matches!(arch, Architecture::I386) {
        i386_got_base(file)
    } else {
        None
    };

    for (vma, data, _) in plt_sections(file) {
        decode_plt_section(file, vma, data, i386_got_base, &got_to_name, &mut out, &mut named_got);
    }

    // (kuna ifuncfpret) Name the x86-64 `.plt.sec`/`.iplt` IFUNC (IRELATIVE) stubs
    // the symbol-keyed pass above leaves undiscovered, so a tail `jmp` to one is
    // recovered as a tail call (`tailcalljump`) rather than flowing into the stub
    // body and dropping the callee's return type.  Gated by `option ifuncfpret`.
    if ifunc_enabled {
        let ifunc = build_got_ifunc_map(file);
        if !ifunc.is_empty() {
            for sec in file.sections() {
                let name = match sec.name() {
                    Ok(n) => n,
                    Err(_) => continue,
                };
                if !matches!(name, ".plt.sec" | ".plt" | ".iplt") {
                    continue;
                }
                if let Ok(data) = sec.data() {
                    decode_x86_64_ifunc_stubs(
                        sec.address(),
                        data,
                        &ifunc,
                        &got_to_name,
                        &mut out,
                        &mut named_got,
                    );
                }
            }
        }
    }

    // PowerPC ELFv2 (and the older `bss-plt` ABI) has no decodable `.plt` *code*
    // section: `.plt` is a NOBITS data table (the runtime GOT for imports) and the
    // linker synthesizes the call stubs inline in `.text`.  Resolve those stubs
    // separately — they are TOC-relative, so they need the TOC base, which the
    // per-section scan above does not carry.  See [`decode_ppc64_text`].
    if matches!(arch, Architecture::PowerPc64 | Architecture::PowerPc) {
        decode_ppc_text(file, arch, &got_to_name, &mut out, &mut named_got);
        out.extend(super::elfv1_imports::resolve(file));
    }

    out
}

/// Sectionless fallback: name the PLT stubs of an ELF whose section table is
/// missing or unusable, from its `PT_DYNAMIC` segment.
///
/// On x86-64 a named PLT section bounds the section scan. Without those
/// bounds, recognize complete linker entries outside known function bodies.
/// PowerPC and MIPS are excluded: neither resolves through a `.plt` code section
/// at all (PowerPC's stubs are TOC-relative and inline in `.text`, MIPS carries
/// the correspondence in its GOT layout), so both need a section-derived anchor
/// this path cannot supply.
fn resolve_from_dynamic_segment(
    file: &object::File,
    bytes: &[u8],
    bindings: Option<&super::elf_dynseg::Bindings<'_>>,
) -> Vec<PltSym> {
    let arch = file.architecture();
    if super::kuna_mipsabi::is_mips(arch) || matches!(arch, Architecture::PowerPc | Architecture::PowerPc64) {
        return Vec::new();
    }
    let x86 = matches!(arch, Architecture::X86_64 | Architecture::X86_64_X32);
    let Some(imports) = super::elf_dynseg::dynamic_imports(bytes) else {
        return Vec::new();
    };
    if imports.got_to_name.is_empty() {
        return Vec::new();
    }

    // `DT_PLTGOT` *is* `_GLOBAL_OFFSET_TABLE_`, so it is the same anchor
    // [`i386_got_base`] reads off `.got.plt` when the sections are there.
    let i386_got_base = if matches!(arch, Architecture::I386) {
        imports.pltgot
    } else {
        None
    };

    let mut out: Vec<PltSym> = Vec::new();
    let mut named_got: HashSet<u64> = HashSet::new();
    if x86 {
        // Section bounds can survive the loss of the relocation section.
        let segments = super::elf_dynseg::exec_segments(bytes);
        let sections: Vec<_> = plt_sections(file).into_iter()
            .filter_map(|(vma, data, _)| x86_segments::mapped_section(&segments, vma, data))
            .collect();
        // A PLT section, resolver header or PLT relocation supplies the first
        // boundary. No number of exports can establish one on their own.
        if sections.is_empty() && imports.pltgot.is_none() && imports.plt_slots.is_empty() {
            return out;
        }
        let recovered = (bindings.is_none() && file.dynamic_symbol_table().is_none())
            .then(|| super::elf_dynseg::bindings(file, bytes));
        return x86_segments::stubs(file, segments, sections, &imports, bindings.or(recovered.as_ref()));
    }
    for (vma, data) in super::elf_dynseg::exec_segments(bytes) {
        decode_plt_section(
            file,
            vma,
            data,
            i386_got_base,
            &imports.got_to_name,
            &mut out,
            &mut named_got,
        );
    }
    out
}

/// Section-scan priority for the PLT-bearing sections, lowest scanned first.
/// `.plt.sec`/`.plt.got` (the real CET call targets / GOT-relative stubs) take
/// precedence over `.plt` (the lazy-resolution stubs) for the same GOT slot.
fn plt_sections<'a>(file: &object::File<'a>) -> Vec<(u64, &'a [u8], u8)> {
    let mut sections: Vec<_> = file.sections().filter_map(|section| {
        let priority = plt_section_priority(section.name().ok()?)?;
        Some((section.address(), section.data().ok()?, priority))
    }).collect();
    sections.sort_by_key(|&(_, _, priority)| priority);
    sections
}

fn plt_section_priority(name: &str) -> Option<u8> {
    match name {
        ".plt.sec" => Some(0),
        ".plt.got" => Some(1),
        ".plt" => Some(2),
        // `.iplt` (IFUNC) carries IRELATIVE relocations (no symbol) → no names;
        // skip it explicitly rather than scanning for nothing.
        _ => None,
    }
}

/// Build `got_slot_addr → import_name` from the dynamic relocations.
///
/// The relocation's `RelocationTarget::Symbol(idx)` indexes the **dynamic**
/// symbol table (`.dynsym`), NOT `.symtab`; `Object::symbol_by_index` would
/// resolve the wrong table, so we build a `dynidx → name` map from
/// [`object::read::Object::dynamic_symbols`] keyed on each symbol's own index.
///
/// All symbol-bearing dynamic relocations are included (not just `JUMP_SLOT`):
/// it is harmless because only offsets that a decoded PLT stub actually
/// references are ever queried, and a GOT slot has exactly one relocation.
fn build_got_name_map(file: &object::File) -> HashMap<u64, Vec<u8>> {
    let mut dynnames: HashMap<usize, Vec<u8>> = HashMap::new();
    for s in file.dynamic_symbols() {
        if let Ok(n) = s.name_bytes() {
            if !n.is_empty() {
                dynnames.insert(s.index().0, strip_version(n));
            }
        }
    }

    let mut map: HashMap<u64, Vec<u8>> = HashMap::new();
    if let Some(relocs) = file.dynamic_relocations() {
        for (got_off, reloc) in relocs {
            if let RelocationTarget::Symbol(idx) = reloc.target() {
                if let Some(name) = dynnames.get(&idx.0) {
                    map.entry(got_off).or_insert_with(|| name.clone());
                }
            }
        }
    }
    map
}

/// Build `got_slot_addr → ifunc_resolver_addr` from the `R_*_IRELATIVE`
/// (IFUNC) dynamic relocations.  Unlike a `JUMP_SLOT`, an IRELATIVE slot carries
/// **no symbol** — its addend is the address of the STT_GNU_IFUNC *resolver*, so
/// [`build_got_name_map`] never names it and its `.plt.sec` stub is left
/// undiscovered.  A function whose last act is a tail `jmp` to such a stub (a
/// glibc math/mem/str wrapper: `sub_15620`/`log`) therefore flows INTO the stub,
/// renders `(*dat_...)(...)`, and loses its return type.  Naming the stub (below)
/// makes it a `FunctionSymbol`, so `tailcalljump` recovers the tail jump.
/// x86-64 only (the `R_X86_64_IRELATIVE` = 37 relocation).
fn build_got_ifunc_map(file: &object::File) -> HashMap<u64, u64> {
    const R_X86_64_IRELATIVE: u32 = 37;
    let mut map: HashMap<u64, u64> = HashMap::new();
    if !matches!(
        file.architecture(),
        object::Architecture::X86_64 | object::Architecture::X86_64_X32
    ) {
        return map;
    }
    if let Some(relocs) = file.dynamic_relocations() {
        for (got_off, reloc) in relocs {
            if let object::RelocationFlags::Elf { r_type } = reloc.flags() {
                if r_type == R_X86_64_IRELATIVE {
                    // The resolver address is the reloc addend (no symbol).
                    map.entry(got_off).or_insert(reloc.addend() as u64);
                }
            }
        }
    }
    map
}

/// Emit a `PltSym` for each x86-64 `.plt.sec`/`.plt`/`.iplt` stub whose GOT slot
/// is an IFUNC (IRELATIVE) slot not otherwise named — the [`decode_x86_64`] scan
/// restricted to the ifunc map, naming the stub `ifunc.<resolver_hex>` so it
/// becomes a discovered `FunctionSymbol` and a tail `jmp` to it is recovered as a
/// tail call (`tailcalljump`) instead of flowing into the stub body.
fn decode_x86_64_ifunc_stubs(
    vma: u64,
    data: &[u8],
    ifunc: &HashMap<u64, u64>,
    named: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    let mut i = 0usize;
    while i + 6 <= data.len() {
        if data[i] == 0xFF && data[i + 1] == 0x25 {
            let disp = i32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]]);
            let insn_addr = vma + i as u64;
            let got = insn_addr.wrapping_add(6).wrapping_add(disp as i64 as u64);
            if let Some(&resolver) = ifunc.get(&got) {
                if !named.contains_key(&got) && named_got.insert(got) {
                    let stub =
                        vma + x86_stub_start(data, i, &[0xF3, 0x0F, 0x1E, 0xFA]) as u64;
                    out.push(PltSym {
                        addr: stub,
                        name: format!("ifunc_{resolver:x}").into_bytes(),
                        slot: None,
                        source: crate::kuna_namesource::NameSource::Composed,
                    });
                }
            }
            i += 6;
        } else {
            i += 1;
        }
    }
}

/// Strip a glibc-style `@VERSION` / `@@VERSION` suffix from a symbol name.  The
/// raw `.dynstr` string is usually already clean (`puts`); this is defensive for
/// symbol-versioned libraries that fold the version into the string.  Shared with
/// [`crate::loadimage_object`] for the `.symtab`/`.dynsym` paths.
///
/// MSVC C++ mangling (multi-format loader PR-9) uses `@` *structurally* as the
/// namespace/type separator (`?foo@Bar@@QEAAHH@Z`), so a leading-`?` name is
/// returned verbatim — truncating at the first `@` would corrupt every MSVC
/// COFF/PE symbol before the demangler ever sees it. No glibc-versioned symbol
/// ever starts with `?`, so this guard never changes the ELF behavior.
pub(crate) fn strip_version(name: &[u8]) -> Vec<u8> {
    if name.first() == Some(&b'?') {
        return name.to_vec();
    }
    match name.iter().position(|&b| b == b'@') {
        Some(p) => name[..p].to_vec(),
        None => name.to_vec(),
    }
}

/// Decode every recognizable PLT stub in one `.plt*` section, pushing a
/// [`PltSym`] for each whose decoded GOT target is in `map` and not yet named.
fn decode_plt_section(
    file: &object::File,
    vma: u64,
    data: &[u8],
    i386_got_base: Option<u64>,
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    match file.architecture() {
        Architecture::X86_64 | Architecture::X86_64_X32 => {
            decode_x86_64(vma, data, map, out, named_got)
        }
        Architecture::I386 => decode_i386(vma, data, i386_got_base, map, out, named_got),
        Architecture::Aarch64 | Architecture::Aarch64_Ilp32 => {
            decode_aarch64(vma, data, map, out, named_got)
        }
        Architecture::Arm => decode_arm(vma, data, map, out, named_got),
        Architecture::Riscv64 | Architecture::Riscv32 => {
            decode_riscv(vma, data, map, out, named_got)
        }
        Architecture::Sparc | Architecture::Sparc32Plus | Architecture::Sparc64 => {
            decode_sparc(vma, data, if file.is_64() { 32 } else { 12 }, map, out, named_got)
        }
        // PowerPC's stubs are not in a `.plt*` *code* section (`.plt` is a NOBITS
        // data table; the call stubs live in `.text`), so they are resolved out of
        // band in [`resolve_plt_imports`] via [`decode_ppc_text`], not here.
        //
        // MIPS has no `.plt` code section either (`.MIPS.stubs` + `$gp`-relative
        // GOT); it is resolved out of band by [`resolve_mips_imports`] before this
        // point (the GOT layout carries the names).  See docs/missing-analyses.md.
        _ => {}
    }
}

/// Push `(stub, got)`'s name if `got` is a known import not yet named.
fn record(
    stub: u64,
    got: u64,
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    if let Some(name) = map.get(&got) {
        if named_got.insert(got) {
            out.push(PltSym {
                addr: stub,
                name: name.clone(),
                slot: Some(got),
                source: crate::kuna_namesource::NameSource::SymbolTable,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// x86-64 / x86-32
// ---------------------------------------------------------------------------

/// x86-64 PLT stub: `[endbr64] [bnd] FF 25 <disp32>` = RIP-relative
/// `jmp *got(%rip)`.  The GOT slot is `rip + disp32` where `rip` is the address
/// of the byte after the 6-byte `FF 25 <disp32>`.  For CET `.plt.sec` the stub
/// entry (the real call target) starts at the leading `endbr64`, so the recorded
/// address is backed up over the `endbr64` (+ optional `bnd` prefix).
fn decode_x86_64(
    vma: u64,
    data: &[u8],
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    visit_x86_jumps(vma, data, 0..data.len(), |stub, _, got| record(stub, got, map, out, named_got));
}

fn visit_x86_jumps(vma: u64, data: &[u8], range: std::ops::Range<usize>, mut visit: impl FnMut(u64, u64, u64)) {
    let mut i = range.start;
    while i + 6 <= range.end {
        if data[i] == 0xFF && data[i + 1] == 0x25 {
            let disp = i32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]]);
            let insn_addr = vma + i as u64;
            // rip = insn_addr + 6 (next instruction), GOT = rip + sign(disp32).
            let got = insn_addr.wrapping_add(6).wrapping_add(disp as i64 as u64);
            let stub = vma + x86_stub_start(data, i, /*endbr64*/ &[0xF3, 0x0F, 0x1E, 0xFA]) as u64;
            visit(stub, insn_addr, got);
            i += 6;
        } else {
            i += 1;
        }
    }
}

/// x86-32 PLT stub.  Two forms:
///
/// * **Non-PIC**: `[endbr32] FF 25 <abs32>` = `jmp *abs32` where the disp32 is
///   the absolute GOT slot address (operand IS the slot).
/// * **PIE / PIC** (`i386_got_base = Some(base)`): `[endbr32] FF A3 <disp32>` =
///   `jmp *disp32(%ebx)`, GOT-relative, where `%ebx` holds the GOT base (the PIC
///   prologue's `call __x86.get_pc_thunk.bx; add $_,%ebx` sets it to
///   `_GLOBAL_OFFSET_TABLE_`).  The slot is `base + sign(disp32)`.  This is the
///   i386-PIE analog of [`decode_x86_64`] (RIP-relative) / [`decode_aarch64`]
///   (adrp/ldr veneer); naming these stubs lets the no-return pass flag `exit`
///   and collapses the spurious fall-through loop (angr
///   `test_decompiling_nl_i386_pie`).  `i386_got_base` is `None` when the GOT
///   base could not be derived, in which case
///   the `FF A3` form is skipped (byte-identical to the pre-fix behavior); the
///   non-PIC `FF 25` arm is unaffected either way.
fn decode_i386(
    vma: u64,
    data: &[u8],
    i386_got_base: Option<u64>,
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    let mut i = 0usize;
    while i + 6 <= data.len() {
        if data[i] == 0xFF && data[i + 1] == 0x25 {
            // Absolute (non-PIC): operand IS the GOT slot address.
            let got = u32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]]) as u64;
            let stub = vma + x86_stub_start(data, i, /*endbr32*/ &[0xF3, 0x0F, 0x1E, 0xFB]) as u64;
            record(stub, got, map, out, named_got);
            i += 6;
        } else if data[i] == 0xFF && data[i + 1] == 0xA3 {
            // PIE / PIC: `jmp *disp32(%ebx)`, slot = GOT_base + sign(disp32).
            // Only resolvable with the derived GOT base (option-gated); without
            // it the stub is left to the `sub_<addr>` fallback (pre-fix behavior).
            if let Some(base) = i386_got_base {
                let disp =
                    i32::from_le_bytes([data[i + 2], data[i + 3], data[i + 4], data[i + 5]]);
                let got = base.wrapping_add(disp as i64 as u64);
                let stub = vma + x86_stub_start(data, i, /*endbr32*/ &[0xF3, 0x0F, 0x1E, 0xFB]) as u64;
                record(stub, got, map, out, named_got);
            }
            i += 6;
        } else {
            i += 1;
        }
    }
}

/// Derive the i386 PIC GOT base (the value `%ebx` holds) for resolving the PIE
/// `jmp *disp(%ebx)` (`FF A3 <disp32>`) PLT stubs: prefer the
/// `_GLOBAL_OFFSET_TABLE_` symbol value, falling back to the `.got.plt` then
/// `.got` section address.  `None` when no GOT anchor is present (a non-PIC i386
/// binary, where the `FF A3` form does not occur).  The i386 analog of
/// [`decode_ppc_text`]'s `.got + 0x8000` TOC-base derivation.
fn i386_got_base(file: &object::File) -> Option<u64> {
    // `_GLOBAL_OFFSET_TABLE_` is the exact base `%ebx` is set to; it may live in
    // `.symtab` (LOCAL) or `.dynsym`.
    for sym in file.symbols() {
        if sym.name_bytes() == Ok(&b"_GLOBAL_OFFSET_TABLE_"[..]) {
            return Some(sym.address());
        }
    }
    for sym in file.dynamic_symbols() {
        if sym.name_bytes() == Ok(&b"_GLOBAL_OFFSET_TABLE_"[..]) {
            return Some(sym.address());
        }
    }
    // Stripped of the GOT symbol: the section base is the same anchor.
    for name in [".got.plt", ".got"] {
        if let Some(s) = file.sections().find(|s| s.name() == Ok(name)) {
            return Some(s.address());
        }
    }
    None
}

/// Compute the stub entry start (section-relative) for an x86 `FF 25` at index
/// `i`, backing up over a CET `endbr` (`endbr64`/`endbr32`, 4 bytes) and an
/// optional `bnd` prefix (`F2`).  Without CET the stub starts at the `FF`.
fn x86_stub_start(data: &[u8], i: usize, endbr: &[u8; 4]) -> usize {
    // `[endbr] [F2] FF ...`  → start at endbr.
    if i >= 5 && data[i - 1] == 0xF2 && &data[i - 5..i - 1] == endbr {
        return i - 5;
    }
    // `[endbr] FF ...`       → start at endbr.
    if i >= 4 && &data[i - 4..i] == endbr {
        return i - 4;
    }
    // `[F2] FF ...`          → start at the bnd prefix.
    if i >= 1 && data[i - 1] == 0xF2 {
        return i - 1;
    }
    i
}

// ---------------------------------------------------------------------------
// AArch64 / ARM32 / RISC-V  (filled in by the per-arch follow-up; each decodes
// the stub's GOT reference and calls `record(stub, got, …)`).  Until then they
// no-op, so those arches keep the pre-fix behavior.
// ---------------------------------------------------------------------------

/// AArch64 PLT entry as GNU `ld` and `lld` write it (16 bytes, or 20 and more
/// with `bti c` and `autia1716`):
/// ```text
///     [bti c]
///     adrp x16, GOT_page          ; PC-relative page of the GOT slot
///     ldr  x17, [x16, #lo12]      ; 64-bit unsigned-offset load (scaled by 8)
///     add  x16, x16, #lo12
///     [autia1716]
///     br   x17
/// ```
/// `got = (adrp_addr & !0xFFF) + (sign_extend_21(immhi:immlo) << 12) + imm12*8`.
/// A64 is fixed 32-bit little-endian, so we scan at 4-byte alignment for the
/// shared prefix ([`aarch64_plt_prefix`]). PLT0's `adrp`/`ldr` pair matches it
/// too, but reads the GOT's first slot, which no import owns, so the
/// import-slot lookup in `record` drops it. A `bti c` that opens the entry is
/// where the name goes, since callers branch there.
fn decode_aarch64(
    vma: u64,
    data: &[u8],
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    let word = |at: u64| {
        let from = usize::try_from(at.checked_sub(vma)?).ok()?;
        Some(u32::from_le_bytes(data.get(from..from.checked_add(4)?)?.try_into().ok()?))
    };
    for i in 0..data.len() / 4 {
        let entry = vma.wrapping_add(i as u64 * 4);
        if let Some(prefix) = aarch64_plt_prefix(entry, word) {
            record(entry, prefix.slot, map, out, named_got);
        }
    }
}

/// The part of an AArch64 PLT entry GNU `ld` and `lld` agree on: an optional
/// `bti c`, then `adrp x16, page; ldr x17, [x16, #off]`. The one rule the
/// loader names an entry by and [`aarch64_plt_forwards`] starts from, so the
/// two cannot drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Aarch64PltPrefix {
    /// The GOT slot the `adrp`/`ldr` pair reads.
    slot: u64,
    /// The address of the instruction after the `ldr`.
    next: u64,
}

/// [`Aarch64PltPrefix`] of the entry that starts at `entry`, reading
/// instruction words through `word`.
fn aarch64_plt_prefix(entry: u64, word: impl Fn(u64) -> Option<u32>) -> Option<Aarch64PltPrefix> {
    const BTI_C: u32 = 0xd503_245f;
    let adrp_at = if word(entry)? == BTI_C { entry.checked_add(4)? } else { entry };
    let slot = aarch64_slot_words(adrp_at, word(adrp_at)?, word(adrp_at.checked_add(4)?)?)?;
    Some(Aarch64PltPrefix { slot, next: adrp_at.checked_add(8)? })
}

/// Is the AArch64 code at `entry`, read through `word`, a stub that loads its own
/// GOT slot and branches through it? GNU ld and lld write the template
/// `[bti c] adrp x16, slot; ldr x17, [x16, #slot]; add x16, x16, #slot`, then
/// `[autia1716 | autib1716] br x17`, or `braa x17, x16` in lld's PAuth ABI
/// entry. This is the shape only: it compares no immediate, so it does not say
/// that the `ldr` and `add` offsets agree, and it does not say that an import
/// owns the slot (`LoadImage::is_elf_import_entry` does). A caller that needs
/// the first asks here and the second there, and keeps the instruction layout
/// in this file.
pub fn aarch64_plt_forwards(entry: u64, word: impl Fn(u64) -> Option<u32>) -> bool {
    let Some(prefix) = aarch64_plt_prefix(entry, &word) else {
        return false;
    };
    let at = prefix.next;
    if !word(at).is_some_and(|w| w & 0xff80_03ff == 0x9100_0210) {
        return false;
    }
    let authenticated = matches!(at.checked_add(4).and_then(&word), Some(0xd503_219f | 0xd503_21df));
    let branch = if authenticated { at.checked_add(8) } else { at.checked_add(4) };
    matches!(branch.and_then(word), Some(0xd61f_0220 | 0xd71f_0a30))
}

fn aarch64_slot(adrp_addr: u64, bytes: &[u8]) -> Option<u64> {
    let adrp = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
    let ldr = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?);
    aarch64_slot_words(adrp_addr, adrp, ldr)
}

fn aarch64_slot_words(adrp_addr: u64, adrp: u32, ldr: u32) -> Option<u64> {
    // adrp Xd, imm: op=1 (bit31), bits[28:24]=10000; immlo=bits[30:29],
    // immhi=bits[23:5], Rd=bits[4:0].
    let is_adrp = (adrp >> 31) & 1 == 1 && (adrp >> 24) & 0x1f == 0b1_0000;
    let adrp_rd = adrp & 0x1f;
    // ldr Xt,[Xn,#imm] 64-bit unsigned offset: size=11(bits[31:30]),
    // bits[29:24]=111001, opc=01(bits[23:22]=LDR), imm12=bits[21:10],
    // Rn=bits[9:5], Rt=bits[4:0].
    let is_ldr = (ldr >> 30) & 0x3 == 0b11
        && (ldr >> 24) & 0x3f == 0b11_1001
        && (ldr >> 22) & 0x3 == 0b01;
    let ldr_rn = (ldr >> 5) & 0x1f;
    let ldr_rt = ldr & 0x1f;

    if is_adrp && adrp_rd == 16 && is_ldr && ldr_rn == 16 && ldr_rt == 17 {
        let immlo = ((adrp >> 29) & 0x3) as i64;
        let immhi = ((adrp >> 5) & 0x7_ffff) as i64; // 19 bits
        let mut imm21 = (immhi << 2) | immlo;
        if imm21 & (1 << 20) != 0 {
            imm21 -= 1 << 21; // sign-extend the 21-bit page offset
        }
        let page_off = imm21 << 12;
        let ldr_off = (((ldr >> 10) & 0xfff) as u64) * 8; // 64-bit scale
        return Some((adrp_addr & !0xFFF)
            .wrapping_add(page_off as u64)
            .wrapping_add(ldr_off));
    }
    None
}

/// ARM A32 "modified immediate" (data-processing operand2): an 8-bit value
/// `imm8` rotated right by `2*rot`.  `op2` is the low 12 bits of the instruction.
fn arm_modified_immediate(op2: u32) -> u32 {
    let rot = (op2 >> 8) & 0xF;
    let imm8 = op2 & 0xFF;
    imm8.rotate_right(2 * rot)
}

/// ARM (32-bit, little-endian, ARM-state) classic GNU `ld` import veneer
/// (12-byte entry):
/// ```text
///     add ip, pc, #a        ; pc here = entry+8 (ARM pipeline offset)
///     add ip, ip, #b
///     ldr pc, [ip, #c]!     ; pre-indexed, U=1 (additive)
/// ```
/// `got = (entry + 8) + a + b + c`, where `a`/`b` are modified immediates and `c`
/// is the 12-bit `ldr` offset.  Scanned at 4-byte alignment; the 20-byte PLT0
/// header and Thumb veneers do not match.
fn decode_arm(
    vma: u64,
    data: &[u8],
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    for (i, code) in data.windows(12).step_by(4).enumerate() {
        let entry = vma.wrapping_add(i as u64 * 4);
        if let Some(slot) = arm_slot(entry, code, true) {
            let named = out.len();
            record(entry, slot, map, out, named_got);
            if out.len() > named && arm_thumb_entry(data, i * 4) {
                let thumb = PltSym { addr: entry.wrapping_sub(4), ..out[named].clone() };
                out.push(thumb);
            }
        }
    }
}

/// Every Thumb entry among an ARM image's named PLT stubs, as `(entry, stub)`,
/// both even and ascending. Taken from the names ([`resolve_plt_imports`]), so
/// an entry is paired exactly where it is named.
pub(crate) fn arm_thumb_entries(file: &object::File) -> Vec<(u64, u64)> {
    let object::File::Elf32(elf) = file else { return Vec::new() };
    if file.architecture() != Architecture::Arm {
        return Vec::new();
    }
    arm_thumb_pairs(&resolve_plt_imports(file, elf.data()))
}

/// The `(entry, stub)` pairs among the ARM stubs `syms`: [`decode_arm`] names
/// a Thumb entry four bytes before its stub, through the stub's slot.
pub(crate) fn arm_thumb_pairs(syms: &[PltSym]) -> Vec<(u64, u64)> {
    let slots: HashMap<u64, u64> = syms.iter().filter_map(|s| Some((s.addr, s.slot?))).collect();
    let mut out: Vec<(u64, u64)> = syms
        .iter()
        .filter_map(|entry| {
            let stub = entry.addr.wrapping_add(4);
            (slots.get(&stub) == Some(&entry.slot?)).then_some((entry.addr, stub))
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Whether `at` is beside one of the Thumb `entries` ([`arm_thumb_entries`]):
/// in the halfword the entry's `bx pc` skips, or in the word in front of the
/// entry, which ends the PLT header or the stub before. No function starts at
/// either, though both decode into the entry.
pub(crate) fn beside_arm_thumb_entry(entries: &[(u64, u64)], at: u64) -> bool {
    let i = entries.partition_point(|&(entry, _)| entry < at);
    i.checked_sub(1).is_some_and(|before| at < entries[before].1)
        || entries.get(i).is_some_and(|&(entry, _)| at < entry && entry - at <= 4)
}

/// Whether the four bytes before the ARM stub at `stub` in `data` are the
/// Thumb entry GNU ld puts there for a Thumb caller's `b.w`, which cannot
/// change mode: `bx pc` and the halfword it skips, `b .-2` or a `nop`. PLT
/// code is read as little-endian, as [`decode_arm`] reads the stub.
fn arm_thumb_entry(data: &[u8], stub: usize) -> bool {
    let half = |off: usize| Some(u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?));
    let Some(at) = stub.checked_sub(4) else { return false };
    half(at) == Some(0x4778) && matches!(half(at + 2), Some(0xe7fd | 0x46c0))
}

fn arm_slot(entry: u64, code: &[u8], little: bool) -> Option<u64> {
    let read_word = |off: usize| {
        let bytes = code.get(off..off + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) })
    };
    let (w0, w1, w2) = (read_word(0)?, read_word(4)?, read_word(8)?);
    // `add ip, <Rn>, #imm`: cond=0xE, I=1,S=0,opcode=ADD → bits[27:20]==0x28,
    // Rd field == 12 (ip).
    let is_add_ip = |w: u32, rn: u32| -> bool {
        (w >> 28) == 0xE
            && ((w >> 20) & 0xFF) == 0x28
            && ((w >> 16) & 0xF) == rn
            && ((w >> 12) & 0xF) == 12
    };

    // `ldr pc, [ip, #imm]!`: cond=0xE, bits[27:20]==0x5B (P=1,U=1,W=1,L=1,
    // immediate), Rn=12(ip), Rt=15(pc).
    let is_ldr_pc_ip = (w2 >> 28) == 0xE
        && ((w2 >> 20) & 0xFF) == 0x5B
        && ((w2 >> 16) & 0xF) == 12
        && ((w2 >> 12) & 0xF) == 15;

    if is_add_ip(w0, 15) && is_add_ip(w1, 12) && is_ldr_pc_ip {
        let a = arm_modified_immediate(w0 & 0xFFF) as u64;
        let b = arm_modified_immediate(w1 & 0xFFF) as u64;
        let c = (w2 & 0xFFF) as u64; // U=1 → additive offset
        let got = entry
            .wrapping_add(8) // ARM pipeline: pc = entry + 8
            .wrapping_add(a)
            .wrapping_add(b)
            .wrapping_add(c);
        return Some(got);
    }
    None
}

/// RISC-V (RV32/RV64) standard GNU `ld` import veneer (16-byte entry):
/// ```text
///     auipc t3, %pcrel_hi(got)     ; t3 = pc + (hi20 << 12)
///     l[wd] t3, %pcrel_lo(t3)(t3)  ; ld (RV64, funct3=3) / lw (RV32, funct3=2)
///     jalr  t1, t3
///     nop                          ; (c.nop padding, ignored)
/// ```
/// `got = auipc_addr + (hi20 << 12) + sign_extend_12(lo12)` (`t3`=x28, `t1`=x6).
/// Scanned at 4-byte alignment; the 32-byte PLT0 header does not match.
fn decode_riscv(
    vma: u64,
    data: &[u8],
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    let word = |off: usize| -> Option<u32> {
        data.get(off..off + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };

    let mut off = 0usize;
    while off + 8 <= data.len() {
        let auipc = match word(off) {
            Some(w) => w,
            None => break,
        };
        // auipc t3, imm: opcode 0x17 (bits[6:0]), rd 28 (bits[11:7]).
        if (auipc & 0x7f) != 0x17 || ((auipc >> 7) & 0x1f) != 28 {
            off += 4;
            continue;
        }
        let load = match word(off + 4) {
            Some(w) => w,
            None => break,
        };
        // l[wd] t3, lo12(t3): opcode 0x03, funct3 ∈ {2 (lw), 3 (ld)}, rd 28,
        // rs1 28.
        let funct3 = (load >> 12) & 0x7;
        let load_ok = (load & 0x7f) == 0x03
            && (funct3 == 2 || funct3 == 3)
            && ((load >> 7) & 0x1f) == 28
            && ((load >> 15) & 0x1f) == 28;
        if !load_ok {
            off += 4;
            continue;
        }

        let hi20 = (auipc >> 12) & 0xf_ffff; // imm[31:12], used as-is
        let imm12 = (load >> 20) & 0xfff;
        let lo12 = ((imm12 as i32) << 20) >> 20; // sign-extend 12-bit
        let auipc_addr = vma.wrapping_add(off as u64);
        let got = auipc_addr
            .wrapping_add((hi20 as u64) << 12)
            .wrapping_add(lo12 as i64 as u64);
        record(auipc_addr, got, map, out, named_got);
        off += 16; // skip the rest of the 16-byte veneer
    }
}

// ---------------------------------------------------------------------------
// PowerPC64 ELFv2 (and PPC32) — TOC-relative `.text` call stubs
// ---------------------------------------------------------------------------

/// Resolve the PowerPC64 ELFv2 PLT call stubs the linker writes into `.text`
/// (`.plt` is a NOBITS table of slots, not code), recognized by
/// [`super::kuna_ppc64_stubs`]. A stub's TOC-relative forms use the ELFv2 TOC
/// pointer, `.got + 0x8000`, when the image uses one TOC. Each stub is
/// named after the import whose `R_PPC64_JMP_SLOT` slot it loads, unless it
/// lies at or inside a defined function.
///
/// PPC32 uses the separate relocation-validated `kuna_ppc32_imports` resolver.
fn decode_ppc_text(
    file: &object::File,
    arch: Architecture,
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    if arch != Architecture::PowerPc64 {
        return;
    }
    let Some(text) = file.sections().find(|s| s.name() == Ok(".text")) else {
        return;
    };
    let Ok(data) = text.data() else {
        return;
    };
    let jump_slots = super::kuna_ppc64_stubs::jump_slots(file);
    let name = |slot: u64| jump_slots.contains(&slot).then(|| map.get(&slot)).flatten().map(Vec::as_slice);
    let stubs = decode_ppc64_stubs(text.address(), data, file.is_little_endian(), super::kuna_ppc64_stubs::single_toc(file), name);
    if stubs.is_empty() {
        return;
    }
    let functions = super::kuna_ppc64_stubs::function_extents(file);
    for stub in stubs {
        if !super::kuna_ppc64_stubs::in_function(&functions, stub.addr) {
            named_got.extend(stub.slot);
            out.push(stub);
        }
    }
}

/// The ELFv2 PLT call stubs in a `.text` blob at `vma` whose slot `name`s an
/// import, in address order. `toc_base` is the TOC pointer, if there is one.
fn decode_ppc64_stubs<'n>(vma: u64, data: &[u8], little: bool, toc_base: Option<u64>, name: impl Fn(u64) -> Option<&'n [u8]>) -> Vec<PltSym> {
    let word = |off: usize| -> Option<u32> {
        let b: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 4 <= data.len() {
        match super::kuna_ppc64_stubs::stub_at(word, vma, off, toc_base).and_then(|(slot, len, inner)| Some((slot, len, inner, name(slot)?))) {
            Some((slot, len, inner, import)) => {
                for entry in [off].into_iter().chain(inner.then_some(off + 4)) {
                    out.push(PltSym {
                        addr: vma.wrapping_add(entry as u64),
                        name: import.to_vec(),
                        slot: Some(slot),
                        source: crate::kuna_namesource::NameSource::SymbolTable,
                    });
                }
                off += len;
            }
            None => off += 4,
        }
    }
    out
}

// ---------------------------------------------------------------------------
// SPARC (SPARC v9 / 32-bit, big-endian)
// ---------------------------------------------------------------------------

/// SPARC PLT import veneer (big-endian fixed 32-bit instructions):
/// ELF32 uses 12-byte entries (`sethi %hi(...),%g1; b,a <resolver>; nop`);
/// ELF64 uses 32-byte entries (`sethi; b,a %xcc,<resolver>; nop*6`).
/// Unlike every other arch, SPARC's `.rela.plt` `R_SPARC_JMP_SLOT` relocation
/// `r_offset` **is the PLT entry address itself** (the linker rewrites the
/// in-place stub at resolution time — see Ghidra's `SPARC*_ElfRelocationHandler`),
/// not a separate `.got` slot.  So the "got_slot → name" map ([`build_got_name_map`])
/// is already keyed on the call target the decompiler sees, and the relocation,
/// not a stride, fixes each entry boundary: the decoder visits every word and
/// records a `sethi %g1`-headed word whose address is a known symbol-bearing
/// relocation and which has a complete ABI-sized entry behind it. A window that
/// starts mid-table (the sectionless `PT_LOAD` scan) therefore finds the same
/// entries as `.plt`. Reserved PLT0 entries and non-symbol relocations fall out
/// of the map automatically (here `stub == got`).
fn decode_sparc(
    vma: u64,
    data: &[u8],
    entry_size: usize,
    map: &HashMap<u64, Vec<u8>>,
    out: &mut Vec<PltSym>,
    named_got: &mut HashSet<u64>,
) {
    for (index, entry) in data.windows(entry_size).step_by(4).enumerate() {
        // `sethi %hi(...),%g1`: op=00, rd=1, op2=100.
        let w0 = u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let is_sethi_g1 = (w0 >> 30) == 0b00 && ((w0 >> 25) & 0x1f) == 1 && ((w0 >> 22) & 0x7) == 0b100;
        if is_sethi_g1 {
            let addr = vma.wrapping_add((index * 4) as u64);
            record(addr, addr, map, out, named_got);
        }
    }
}

// ---------------------------------------------------------------------------
// MIPS (.MIPS.stubs / GOT layout)
// ---------------------------------------------------------------------------

/// Resolve MIPS import names from the dynamic-symbol GOT layout — the kuna analog
/// of Ghidra's `MIPS_ElfExtension.fixupGot` + `processMipsStubsSection`
/// (`Ghidra/Processors/MIPS/.../elf/extend/MIPS_ElfExtension.java`).
///
/// ## Why MIPS is different
///
/// Unlike x86/ARM/RISC-V, the GNU MIPS o32 toolchain emits **no `.plt` code
/// section and no `R_MIPS_JUMP_SLOT` relocations** for its lazy imports.  Instead
/// the dynamic linker resolves a fixed slice of the GOT in *symbol-table order*:
/// the doc anchor is the "MIPS Multi-GOT" layout (the cr0.org
/// `mips.elf.external.resolution.txt` paper that Ghidra cites).  The
/// correspondence is purely positional:
///
/// * `DT_MIPS_LOCAL_GOTNO` (0x7000000a) — the count of *local* GOT entries that
///   precede the first global (external-symbol) GOT entry.
/// * `DT_MIPS_GOTSYM` (0x70000013) — the **first** dynamic-symbol index that has a
///   GOT entry.  Dynamic symbols `[GOTSYM .. dynsym_count)` map 1:1, in order, to
///   GOT entries starting at index `LOCAL_GOTNO`:
///
///   ```text
///     got_index(i) = LOCAL_GOTNO + (i - GOTSYM)        for i >= GOTSYM
///   ```
///
/// * `DT_PLTGOT` (3) — the GOT base address (`gotBaseOffset`).
///
/// For an **undefined FUNC** dynamic symbol (an import), the GOT slot is
/// initialized to the address of that import's lazy-binding stub in `.MIPS.stubs`
/// (and that same stub address is the symbol's `st_value`).  At a MIPS call site
/// the compiler emits `lw $t9, off($gp); jalr $t9` — an indirect call through the
/// GOT slot.  With kuna's `$gp` recovery (Increment 17) the engine constant-folds
/// the GOT load to that slot's contents (the stub address), so naming the **stub
/// address** as a `FunctionSymbol` makes the call render `puts(...)` instead of
/// `sub_<addr>` — exactly mirroring `createExternalFunctionLinkage(symName,
/// refAddr, gotEntryAddr)` where `refAddr` is the GOT-slot contents (the stub).
///
/// Both naming targets are emitted: the **stub address** (`refAddr`, the indirect
/// call target the decompiler sees) and, defensively, the **GOT slot address**
/// itself (in case a future pass names the slot directly).  Everything degrades
/// gracefully: a missing `DT_MIPS_*` tag, a missing GOT, or a 0 slot yields fewer
/// (or zero) entries and leaves behavior unchanged — this never panics or errors.
fn resolve_mips_imports(file: &object::File) -> Vec<PltSym> {
    let mut out: Vec<PltSym> = Vec::new();
    for ext in mips_external_got_entries(file) {
        // The GOT slot's static contents = the `.MIPS.stubs` stub address (the
        // import's `refAddr`); this is the indirect call target the decompiler
        // resolves after $gp recovery.  Skip a 0 slot (unresolvable).
        if ext.stub_addr != 0 {
            out.push(PltSym {
                addr: ext.stub_addr,
                name: ext.name,
                slot: Some(ext.slot_addr),
                source: crate::kuna_namesource::NameSource::SymbolTable,
            });
        }
    }
    out
}

/// (kuna) `(slot, import)` for each MIPS global GOT entry of an undefined
/// function: the word the dynamic linker fills with the import's address,
/// which a `.MIPS.stubs` entry named by [`resolve_mips_imports`] stands in for
/// until then. Empty off MIPS.
pub(crate) fn mips_import_slots(file: &object::File) -> Vec<(u64, Vec<u8>)> {
    if !super::kuna_mipsabi::is_mips(file.architecture()) {
        return Vec::new();
    }
    mips_external_got_entries(file).into_iter().map(|ext| (ext.slot_addr, ext.name)).collect()
}

/// The libraries glibc itself provides, whose `GLIBC_*` versions name glibc's
/// own definitions.
const GLIBC_LIBRARIES: &[&[u8]] = &[
    b"libc.so.6", b"libm.so.6", b"libpthread.so.0", b"libdl.so.2", b"librt.so.1", b"libutil.so.1",
    b"libresolv.so.2", b"libanl.so.1",
];

/// The names of the MIPS image's undefined dynamic functions whose symbol
/// requires a public `GLIBC_*` version of a glibc library, so the link resolved
/// them to glibc's own definitions. `GLIBC_PRIVATE` is glibc's internal
/// interface, which its headers do not declare, and a name also imported under
/// another version is left out. Empty off-MIPS and without symbol versioning.
pub(crate) fn mips_glibc_import_names(file: &object::File) -> HashSet<Vec<u8>> {
    if !super::kuna_mipsabi::is_mips(file.architecture()) {
        return HashSet::new();
    }
    let required = required_versions(file).unwrap_or_default();
    let (mut glibc, mut other) = (HashSet::new(), HashSet::new());
    if required.is_empty() {
        return glibc;
    }
    for sym in file.dynamic_symbols() {
        if sym.kind() != object::SymbolKind::Text || !sym.is_undefined() {
            continue;
        }
        let Ok(name) = sym.name_bytes() else { continue };
        let by_glibc = required.get(&sym.index().0).is_some_and(is_public_glibc);
        if by_glibc { &mut glibc } else { &mut other }.insert(strip_version(name));
    }
    glibc.retain(|name| !other.contains(name));
    glibc
}

/// Whether a library `file` at `version` is glibc's public interface.
fn is_public_glibc(&(file, version): &(&[u8], &[u8])) -> bool {
    GLIBC_LIBRARIES.contains(&file) && version.starts_with(b"GLIBC_") && version != b"GLIBC_PRIVATE"
}

/// The other libraries whose functions the built-in signatures describe, each by
/// its file name before `.so`: another system's or architecture's C library, the
/// C++ and compiler runtimes, libcrypt and libselinux.
const DESCRIBED_LIBRARIES: &[&[u8]] = &[
    b"libc", b"libm", b"libdl", b"libthr", b"libcrypt", b"libselinux", b"libgcc_s", b"libstdc++", b"libc++",
    b"libc++abi", b"libcxxrt",
];

/// Whether the built-in signatures describe the functions a library `file` defines
/// at `version`.
fn is_described(required: &(&[u8], &[u8])) -> bool {
    let (file, version) = *required;
    let stem = file.windows(3).position(|at| at == b".so").map_or(file, |end| &file[..end]);
    is_public_glibc(required) || (DESCRIBED_LIBRARIES.contains(&stem) && version != b"GLIBC_PRIVATE")
}

/// The library file and version each undefined dynamic symbol requires, by the
/// symbol's index.
type RequiredVersions<'data> = HashMap<usize, (&'data [u8], &'data [u8])>;

/// The [`RequiredVersions`] of an ELF image, empty where no import requires one, or
/// `None` where the image has version tables that cannot be read.
fn required_versions<'data>(file: &object::File<'data>) -> Option<RequiredVersions<'data>> {
    match file {
        object::File::Elf32(elf) => read_versions(elf),
        object::File::Elf64(elf) => read_versions(elf),
        _ => Some(HashMap::new()),
    }
}

/// [`required_versions`] for one ELF class. The section table is what the tables
/// are read by, so a dynamic segment that names them without it is unreadable.
fn read_versions<'data, Elf, R>(
    elf: &object::read::elf::ElfFile<'data, Elf, R>,
) -> Option<RequiredVersions<'data>>
where
    Elf: object::read::elf::FileHeader,
    R: object::ReadRef<'data>,
{
    use object::read::elf::{Dyn, ProgramHeader};
    let endian = elf.endian();
    let mut required = HashMap::new();
    let Some(versions) = elf.elf_section_table().versions(endian, elf.data()).ok()? else {
        let mut dynamic = elf.elf_program_headers().iter()
            .filter_map(|segment| segment.dynamic(endian, elf.data()).ok().flatten())
            .flatten();
        let named = dynamic.any(|entry| {
            matches!(entry.tag(endian), object::elf::DT_VERSYM | object::elf::DT_VERNEED)
        });
        return (!named).then_some(required);
    };
    for sym in elf.dynamic_symbols().filter(|sym| sym.is_undefined()) {
        let index = versions.version_index(endian, sym.index());
        if let Some(version) = versions.version(index).ok()? {
            required.insert(sym.index().0, (version.file()?, version.name()));
        }
    }
    Some(required)
}

/// The dynamic symbol each GOT slot is bound to, by its index: a relocation's, or
/// on MIPS the GOT layout's.
fn slot_symbols(file: &object::File) -> HashMap<u64, usize> {
    let mut symbols = HashMap::new();
    for (slot, reloc) in file.dynamic_relocations().into_iter().flatten() {
        if let RelocationTarget::Symbol(index) = reloc.target() {
            symbols.entry(slot).or_insert(index.0);
        }
    }
    if super::kuna_mipsabi::is_mips(file.architecture()) {
        symbols.extend(mips_external_got_entries(file).iter().map(|ext| (ext.slot_addr, ext.symbol_index as usize)));
    }
    symbols
}

/// The addresses, of `stubs` and GOT slots, whose import nothing ties to a library
/// the built-in signatures describe, so its name alone states nothing: the version of
/// the slot's own symbol names another library, or it has none where glibc's functions
/// have one, or the version tables cannot be read. A C library without versions leaves
/// the name (musl's functions stay bare beside libgcc's versioned ones).
pub(crate) fn unproven_imports(file: &object::File, stubs: &[PltSym]) -> HashSet<u64> {
    let symbols = slot_symbols(file);
    let required = required_versions(file);
    let glibc = required.as_ref().is_some_and(|required| required.values().any(is_public_glibc));
    let proven = |slot: Option<u64>| required.as_ref().is_some_and(|required| {
        slot.and_then(|slot| required.get(symbols.get(&slot)?)).map_or(!glibc, is_described)
    });
    let slots = symbols.keys().map(|&slot| (slot, Some(slot)));
    stubs.iter().map(|stub| (stub.addr, stub.slot)).chain(slots)
        .filter(|&(_, slot)| !proven(slot))
        .map(|(addr, _)| addr)
        .collect()
}

/// The MIPS GOT external slots' `[start, stop]` (inclusive) byte ranges, to be
/// marked **constant** so the engine folds the `lw $t9, off($gp)` indirect-call
/// load to the stub address (the analog of `setConstant` on the GOT pointer
/// entries in Ghidra's `MIPS_ElfExtension.fixupGot`).  Empty off-MIPS or when the
/// `DT_MIPS_*` tags are absent.  One slot per undefined function import that has
/// a lazy stub. A slot holding 0 belongs to an import with no stub (its address
/// is taken, or it is a weak reference); the dynamic linker writes the import's
/// address there at load time, so the 0 is not its value and the slot stays
/// variable.
pub(crate) fn mips_got_const_ranges(file: &object::File) -> Vec<(u64, u64)> {
    if !super::kuna_mipsabi::is_mips(file.architecture()) {
        return Vec::new();
    }
    let ptr = if file.is_64() { 8u64 } else { 4u64 };
    mips_external_got_entries(file)
        .into_iter()
        .filter(|e| e.stub_addr != 0)
        .map(|e| (e.slot_addr, e.slot_addr.wrapping_add(ptr - 1)))
        .collect()
}

/// One external-symbol GOT entry on MIPS: the dynsym name, the GOT slot address,
/// and the slot's static contents (the `.MIPS.stubs` stub address it points at).
struct MipsExtGot {
    symbol_index: u64,
    name: Vec<u8>,
    slot_addr: u64,
    stub_addr: u64,
}

/// Walk the MIPS external-symbol GOT window — dynsym indices `[GOTSYM, count)`
/// map 1:1, in order, to GOT entries starting at index `LOCAL_GOTNO`
/// (`got_index(i) = LOCAL_GOTNO + (i - GOTSYM)`).  Yields one [`MipsExtGot`] per
/// **undefined FUNC** import (Ghidra's `isFunction() && sectionHeaderIndex == 0`).
/// Empty when the `DT_MIPS_LOCAL_GOTNO`/`DT_MIPS_GOTSYM`/`DT_PLTGOT` tags are
/// absent.  Shared by [`resolve_mips_imports`] (naming) and
/// [`mips_got_const_ranges`] (constant-folding); never panics or errors.
fn mips_external_got_entries(file: &object::File) -> Vec<MipsExtGot> {
    let mut out: Vec<MipsExtGot> = Vec::new();

    // The dynamic table tags we need, read straight from the `.dynamic` bytes.
    let Some((local_gotno, gotsym, got_base)) = read_mips_dynamic_tags(file) else {
        return out;
    };

    // The dynamic symbols, by index (the positional GOT correspondence is by
    // `.dynsym` index).
    let mut dynsyms: Vec<(usize, object::read::Symbol)> = Vec::new();
    for s in file.dynamic_symbols() {
        dynsyms.push((s.index().0, s));
    }
    if dynsyms.is_empty() {
        return out;
    }
    let dynsym_count = dynsyms.iter().map(|(i, _)| *i).max().unwrap_or(0) + 1;

    let ptr = if file.is_64() { 8usize } else { 4usize };
    let le = file.is_little_endian();

    for &(idx, ref sym) in &dynsyms {
        if idx < gotsym as usize || idx >= dynsym_count {
            continue;
        }
        // Only undefined FUNC imports name a stub.
        if sym.kind() != object::SymbolKind::Text || !sym.is_undefined() {
            continue;
        }
        let name = match sym.name_bytes() {
            Ok(n) if !n.is_empty() => strip_version(n),
            _ => continue,
        };
        let Some(slot_addr) = local_gotno.checked_add(idx as u64 - gotsym)
            .and_then(|index| index.checked_mul(ptr as u64))
            .and_then(|offset| got_base.checked_add(offset)) else { continue };
        let stub_addr = read_word_at_vma(file, slot_addr, ptr, le).unwrap_or(0);
        out.push(MipsExtGot { name, slot_addr, stub_addr, symbol_index: idx as u64 });
    }

    out
}

/// Read `(DT_MIPS_LOCAL_GOTNO, DT_MIPS_GOTSYM, DT_PLTGOT)` from the `.dynamic`
/// section, or `None` if any is absent.  Tags/vals are `Elf{32,64}_Dyn` pairs.
fn read_mips_dynamic_tags(file: &object::File) -> Option<(u64, u64, u64)> {
    const DT_NULL: u64 = 0;
    const DT_PLTGOT: u64 = 3;
    const DT_MIPS_LOCAL_GOTNO: u64 = 0x7000_000a;
    const DT_MIPS_GOTSYM: u64 = 0x7000_0013;

    let data = file.section_by_name(".dynamic")?.data().ok()?;
    let is64 = file.is_64();
    let le = file.is_little_endian();
    let entsz = if is64 { 16usize } else { 8usize };

    let mut local_gotno: Option<u64> = None;
    let mut gotsym: Option<u64> = None;
    let mut pltgot: Option<u64> = None;

    let mut off = 0usize;
    while off + entsz <= data.len() {
        let (tag, val) = if is64 {
            (read_u64_le(&data[off..], le), read_u64_le(&data[off + 8..], le))
        } else {
            (read_u32_le(&data[off..], le) as u64, read_u32_le(&data[off + 4..], le) as u64)
        };
        off += entsz;
        if tag == DT_NULL {
            break;
        }
        match tag {
            DT_PLTGOT => pltgot = Some(val),
            DT_MIPS_LOCAL_GOTNO => local_gotno = Some(val),
            DT_MIPS_GOTSYM => gotsym = Some(val),
            _ => {}
        }
    }
    Some((local_gotno?, gotsym?, pltgot?))
}

/// Read a `ptr`-byte little/big-endian word from the section that contains `vma`
/// (the static-image base-0 assumption: the GOT vma is the file vma).  `None` if
/// no section covers it.
fn read_word_at_vma(file: &object::File, vma: u64, ptr: usize, le: bool) -> Option<u64> {
    for sec in file.sections() {
        let addr = sec.address();
        let size = sec.size();
        if size == 0 || vma < addr || vma >= addr.wrapping_add(size) {
            continue;
        }
        let data = sec.data().ok()?;
        let o = (vma - addr) as usize;
        if o + ptr > data.len() {
            return None;
        }
        return Some(if ptr == 8 {
            read_u64_le(&data[o..], le)
        } else {
            read_u32_le(&data[o..], le) as u64
        });
    }
    None
}

/// Read a 4-byte word honoring endianness (`le`); 0 on a short slice.
fn read_u32_le(b: &[u8], le: bool) -> u32 {
    if b.len() < 4 {
        return 0;
    }
    let a = [b[0], b[1], b[2], b[3]];
    if le {
        u32::from_le_bytes(a)
    } else {
        u32::from_be_bytes(a)
    }
}

/// Read an 8-byte word honoring endianness (`le`); 0 on a short slice.
fn read_u64_le(b: &[u8], le: bool) -> u64 {
    if b.len() < 8 {
        return 0;
    }
    let a = [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]];
    if le {
        u64::from_le_bytes(a)
    } else {
        u64::from_be_bytes(a)
    }
}

#[cfg(test)]
mod tests {
    //! Synthetic per-architecture decoder tests.  Each builds a `.plt`-shaped
    //! byte buffer (a dummy PLT0 header + one real import veneer whose bytes were
    //! emitted by `clang --target=<arch> -c`), inserts the expected GOT slot —
    //! computed *independently* from the assembled operands — into the name map,
    //! and asserts the decoder recovers the planted name at the veneer's entry
    //! address.  The x86 paths are covered end-to-end by the real-binary fixtures
    //! in `loadimage_object`'s tests.
    use super::*;

    #[test]
    fn only_public_glibc_versioned_mips_imports_are_bound_to_glibc() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/mips-glibc-imports");
        for (image, glibc) in [
            ("n32-glibc.elf", true),
            ("o32-glibc.elf", true),
            ("n64-glibc.elf", true),
            ("n32-pthread.elf", true),
            ("n32-unversioned.elf", false),
            ("n32-other.elf", false),
            ("n32-private.elf", false),
        ] {
            let bytes = std::fs::read(fixtures.join(image)).expect("fixture");
            let file = object::File::parse(bytes.as_slice()).expect("ELF");
            let mut imports: Vec<Vec<u8>> = resolve_mips_imports(&file).into_iter().map(|import| import.name).collect();
            let mut bound: Vec<Vec<u8>> = mips_glibc_import_names(&file).into_iter().collect();
            imports.sort_unstable();
            bound.sort_unstable();
            assert_eq!(imports.len(), 3, "{image}");
            assert_eq!(bound, if glibc { imports } else { Vec::new() }, "{image}");
            // Without versions the name is all there is; another library's is no proof.
            let stubs = resolve_mips_imports(&file);
            let unproven = unproven_imports(&file, &stubs);
            let named = glibc || image == "n32-unversioned.elf";
            assert!(stubs.iter().all(|stub| unproven.contains(&stub.addr) != named), "{image}");
        }
    }

    /// The dynamic segment still names the version tables of an image that has lost
    /// its section table, so its imports are not taken for ones without versions.
    #[test]
    fn version_tables_without_a_section_table_are_unreadable() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fauxware");
        let mut bytes = std::fs::read(fixture).expect("fixture");
        let file = object::File::parse(bytes.as_slice()).expect("ELF");
        assert_eq!(required_versions(&file).expect("readable")[&8], (&b"libc.so.6"[..], &b"GLIBC_2.2.5"[..]));
        // e_shoff, then e_shnum and e_shstrndx.
        bytes[0x28..0x30].fill(0);
        bytes[0x3c..0x40].fill(0);
        let file = object::File::parse(bytes.as_slice()).expect("ELF");
        assert!(required_versions(&file).is_none());
    }

    #[test]
    fn a_library_is_described_by_its_file_name_and_public_version() {
        for (file, version, described) in [
            ("libc.so.6", "GLIBC_2.34", true),
            ("libc.so.6", "GLIBC_PRIVATE", false),
            ("libc.so.7", "FBSD_1.0", true),
            ("libstdc++.so.6", "CXXABI_1.3", true),
            ("libutil.so.1", "GLIBC_2.2.5", true),
            ("libutil.so.1", "UTIL_1.0", false),
            ("libapp.so", "APP_1.0", false),
        ] {
            assert_eq!(is_described(&(file.as_bytes(), version.as_bytes())), described, "{file} {version}");
        }
    }

    /// GNU ld's, GNU ld's BTI and PAC, and lld's PAuth ABI entries are stubs that
    /// forward through their slot; a function that stops short, reads another
    /// register, ends in a call or has no `add` is not.
    #[test]
    fn aarch64_plt_forwards_is_the_linkers_template() {
        const BTI: u32 = 0xd503245f;
        const ADRP: u32 = 0xb0000010; // adrp x16, +0x1000
        const LDR: u32 = 0xf9415a11; // ldr x17, [x16, #0x2b0]
        const ADD: u32 = 0x910ac210; // add x16, x16, #0x2b0
        const AUTIA1716: u32 = 0xd503219f;
        const NOP: u32 = 0xd503201f;
        const BR: u32 = 0xd61f0220; // br x17
        const BRAA: u32 = 0xd71f0a30; // braa x17, x16
        const BLR: u32 = 0xd63f0220; // blr x17
        const LDR_X18: u32 = 0xf9415a12; // ldr x18, [x16, #0x2b0]
        const ADD_X17: u32 = 0x910ac211; // add x17, x16, #0x2b0
        let forwards = |entry: u64, words: &[u32]| {
            aarch64_plt_forwards(entry, |at| {
                let index = usize::try_from(at.checked_sub(0x1000)? / 4).ok()?;
                words.get(index).copied()
            })
        };
        for (entry, form, words) in [
            (0x1000, "GNU ld", vec![ADRP, LDR, ADD, BR]),
            (0x1000, "GNU ld, BTI and PAC", vec![BTI, ADRP, LDR, ADD, AUTIA1716, BR]),
            (0x1000, "lld, PAuth ABI", vec![ADRP, LDR, ADD, BRAA, NOP, NOP]),
            (0x1004, "the entry after a header word", vec![NOP, ADRP, LDR, ADD, BR]),
        ] {
            assert!(forwards(entry, &words), "{form}");
        }
        for (form, words) in [
            ("no add", vec![ADRP, LDR, BR]),
            ("a call, not a branch", vec![ADRP, LDR, ADD, BLR]),
            ("another register loaded", vec![ADRP, LDR_X18, ADD, BR]),
            ("the add writes x17", vec![ADRP, LDR, ADD_X17, BR]),
            ("no ldr", vec![ADRP, ADD, BR, NOP]),
            ("cut off after the add", vec![ADRP, LDR, ADD]),
            ("cut off after the authentication", vec![ADRP, LDR, ADD, AUTIA1716]),
            ("not a PLT entry", vec![NOP, NOP, NOP, NOP]),
        ] {
            assert!(!forwards(0x1000, &words), "{form}");
        }
    }

    #[test]
    fn aarch64_plt_decode() {
        // clang bytes: `adrp x16,0x3000; ldr x17,[x16,#0xff8]; add x16,x16,#0xff8; br x17`.
        let mut data: Vec<u8> = vec![0u8; 32]; // dummy PLT0 header
        data.extend_from_slice(&0xf0000010u32.to_le_bytes()); // adrp x16, +0x3000
        data.extend_from_slice(&0xf947fe11u32.to_le_bytes()); // ldr  x17,[x16,#0xff8]
        data.extend_from_slice(&0x913fe210u32.to_le_bytes()); // add  x16,x16,#0xff8
        data.extend_from_slice(&0xd61f0220u32.to_le_bytes()); // br   x17

        let vma = 0x10000u64;
        let adrp_addr = vma + 32;
        // got = (adrp_addr & !0xFFF) + page(0x3000) + ldr_off(0xff8)
        let expected_got = (adrp_addr & !0xFFF) + 0x3000 + 0xff8;
        assert_eq!(expected_got, 0x13ff8);

        let mut map: HashMap<u64, Vec<u8>> = HashMap::new();
        map.insert(expected_got, b"read".to_vec());
        let mut out: Vec<PltSym> = Vec::new();
        let mut named: HashSet<u64> = HashSet::new();
        decode_aarch64(vma, &data, &map, &mut out, &mut named);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].addr, adrp_addr);
        assert_eq!(out[0].name, b"read".to_vec());
    }

    #[test]
    fn arm_plt_decode() {
        // clang bytes: `add ip,pc,#0x600000; add ip,ip,#0x3000; ldr pc,[ip,#0xff8]!`.
        let veneer: [u8; 12] = [
            0x06, 0xc6, 0x8f, 0xe2, // add ip, pc, #0x600000
            0x03, 0xca, 0x8c, 0xe2, // add ip, ip, #0x3000
            0xf8, 0xff, 0xbc, 0xe5, // ldr pc, [ip, #0xff8]!
        ];
        let mut data = vec![0u8; 20]; // dummy PLT0 header
        data.extend_from_slice(&veneer);

        let vma = 0x10000u64;
        let entry = vma + 20;
        let (a, b, c): (u64, u64, u64) = (0x600000, 0x3000, 0xff8);
        let expected_got = (entry + 8) + a + b + c; // pipeline +8

        let mut map: HashMap<u64, Vec<u8>> = HashMap::new();
        map.insert(expected_got, b"read".to_vec());
        let mut out: Vec<PltSym> = Vec::new();
        let mut named: HashSet<u64> = HashSet::new();
        decode_arm(vma, &data, &map, &mut out, &mut named);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].addr, entry);
        assert_eq!(out[0].name, b"read".to_vec());
    }

    /// GNU ld's Thumb entry, `bx pc` and the halfword it skips, is four bytes
    /// in front of the stub and takes the stub's name. Anything else there
    /// names nothing more.
    #[test]
    fn arm_plt_thumb_entry_is_named_with_its_stub() {
        let veneer: [u8; 12] = [0x06, 0xc6, 0x8f, 0xe2, 0x03, 0xca, 0x8c, 0xe2, 0xf8, 0xff, 0xbc, 0xe5];
        let vma = 0x10000u64;
        let stub = vma + 20;
        let named = |before: [u8; 4]| {
            let mut data = vec![0u8; 16];
            data.extend_from_slice(&before);
            data.extend_from_slice(&veneer);
            let map = HashMap::from([(stub + 8 + 0x600000 + 0x3000 + 0xff8, b"read".to_vec())]);
            let (mut out, mut seen) = (Vec::new(), HashSet::new());
            decode_arm(vma, &data, &map, &mut out, &mut seen);
            assert!(out.iter().all(|s| s.name == b"read" && s.slot == out[0].slot));
            out.iter().map(|s| s.addr).collect::<Vec<u64>>()
        };
        assert_eq!(named([0x78, 0x47, 0xfd, 0xe7]), [stub, stub - 4], "bx pc; b .");
        assert_eq!(named([0x78, 0x47, 0xc0, 0x46]), [stub, stub - 4], "bx pc; nop");
        assert_eq!(named([0x78, 0x47, 0x00, 0xbf]), [stub], "bx pc and another halfword");
        assert_eq!(named([0xc0, 0x46, 0xfd, 0xe7]), [stub], "no bx pc");
        assert_eq!(named([0, 0, 0, 0]), [stub], "padding");
    }

    /// The word before an entry and the halfword it skips are beside it; the
    /// entry, its stub and everything else are not.
    #[test]
    fn beside_a_thumb_entry_is_no_function_start() {
        let entries = [(0x1ac, 0x1b0), (0x1bc, 0x1c0)];
        let beside: Vec<u64> =
            (0x198..0x1d0).step_by(2).filter(|&at| beside_arm_thumb_entry(&entries, at)).collect();
        assert_eq!(beside, [0x1a8, 0x1aa, 0x1ae, 0x1b8, 0x1ba, 0x1be]);
        assert!(!beside_arm_thumb_entry(&[], 0x1ae));
    }

    fn ppc64_words(words: &[u32], little: bool) -> Vec<u8> {
        words.iter().flat_map(|w| if little { w.to_le_bytes() } else { w.to_be_bytes() }).collect()
    }

    fn ppc64_named(vma: u64, words: &[u32], little: bool, toc: u64, slot: u64) -> Vec<(u64, Vec<u8>)> {
        let name = |s: u64| (s == slot).then_some(&b"free"[..]);
        decode_ppc64_stubs(vma, &ppc64_words(words, little), little, Some(toc), name).into_iter().map(|s| (s.addr, s.name)).collect()
    }

    /// The padded addis/ld stub in both byte orders, with a signed TOC displacement.
    #[test]
    fn ppc64_plt_decode() {
        let words = [0, 0, 0, 0, 0xf8410018, 0x3d82ffff, 0xe98c7ff0, 0x7d8903a6, 0x4e800420];
        assert_eq!(ppc64_named(0x620, &words, true, 0x27f00, 0x1fef0), [(0x630, b"free".to_vec())]);
        let be = [0xf8410018, 0x3d820002, 0xe98c0010, 0x7d8903a6, 0x4e800420];
        assert_eq!(ppc64_named(0x1000, &be, false, 0x40000, 0x40000 + (2 << 16) + 0x10), [(0x1000, b"free".to_vec())]);
    }

    #[test]
    fn ppc64_single_toc_follows_live_dynamic_options() {
        use object::elf::{DT_NULL, DT_PPC64_OPT, PPC64_OPT_MULTI_TOC, PPC64_OPT_TLS};

        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/ppc64-plt-stubs");
        for image in ["toc.elf", "be.elf"] {
            let mut bytes = std::fs::read(fixtures.join(image)).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let little = file.is_little_endian();
            let word = |v: u64| if little { v.to_le_bytes() } else { v.to_be_bytes() };
            let (off, len) = file.section_by_name(".dynamic").unwrap().file_range().unwrap();
            let toc = Some(file.section_by_name(".got").unwrap().address() + 0x8000);
            let mut decode = |entries: &[(i64, u32)]| {
                let table = &mut bytes[off as usize..(off + len) as usize];
                table.fill(0xff);
                for (entry, &(tag, val)) in table.chunks_exact_mut(16).zip(entries) {
                    entry[..8].copy_from_slice(&word(tag as u64));
                    entry[8..].copy_from_slice(&word(u64::from(val)));
                }
                super::super::kuna_ppc64_stubs::single_toc(&object::File::parse(bytes.as_slice()).unwrap())
            };
            assert_eq!(decode(&[(DT_PPC64_OPT, PPC64_OPT_TLS), (DT_NULL, 0)]), toc);
            assert_eq!(decode(&[(DT_PPC64_OPT, PPC64_OPT_TLS | PPC64_OPT_MULTI_TOC), (DT_NULL, 0)]), None);
            assert_eq!(decode(&[(DT_NULL, 0), (DT_PPC64_OPT, PPC64_OPT_MULTI_TOC)]), toc);
            assert_eq!(decode(&[(DT_PPC64_OPT, 0)]), None);
        }
    }

    #[test]
    fn ppc64_every_linker_stub_form_names_its_slot() {
        const MTCTR: u32 = 0x7d8903a6;
        const BCTR: u32 = 0x4e800420;
        const NOTOC: [u32; 4] = [0x7d8802a6, 0x429f0005, 0x7d6802a6, 0x7d8803a6];
        let toc = 0x47f00;
        let forms: [(&str, Vec<u32>, u64); 7] = [
            ("GNU ld, slot near the TOC", vec![0xf8410018, 0xe9828118, MTCTR, BCTR], toc - 32488),
            ("--plt-localentry", vec![0xe9828118, MTCTR, BCTR], toc - 32488),
            ("--plt-localentry, far", vec![0x3d820001, 0xe98c8018, MTCTR, BCTR], toc + 0x10000 - 32744),
            ("pc-relative caller", [&NOTOC[..], &[0x3d8b0003, 0xe98c0010, MTCTR, BCTR]].concat(), 0x10008 + 0x30010),
            ("pc-relative caller, near", [&NOTOC[..], &[0xe98b0010, MTCTR, BCTR]].concat(), 0x10008 + 0x10),
            ("Power10 pld", vec![0x04100003, 0xe5800018, MTCTR, BCTR], 0x10000 + 0x30018),
            ("lld, slot far from the TOC", vec![0xf8410018, 0x3d820001, 0xe98c8018, MTCTR, BCTR], toc + 0x10000 - 32744),
        ];
        for (form, words, slot) in forms {
            for little in [true, false] {
                assert_eq!(ppc64_named(0x10000, &words, little, toc, slot), [(0x10000, b"free".to_vec())], "{form}");
            }
        }
        let back = [0x0413ffff, 0xe580fff0, MTCTR, BCTR];
        assert_eq!(ppc64_named(0x10000, &back, true, toc, 0x10000 - 16).len(), 1, "a negative pld displacement");
    }

    #[test]
    fn ppc64_stub_for_both_callers_names_both_entries() {
        const MTCTR: u32 = 0x7d8903a6;
        const BCTR: u32 = 0x4e800420;
        const NOTOC: [u32; 4] = [0x7d8802a6, 0x429f0005, 0x7d6802a6, 0x7d8803a6];
        let forms: [(&str, Vec<u32>, u64); 2] = [
            ("pc-relative", [&[0xf8410018][..], &NOTOC[..], &[0x3d8b0003, 0xe98c0010, MTCTR, BCTR]].concat(), 0x1000c + 0x30010),
            ("Power10", vec![0xf8410018, 0x60000000, 0x04100003, 0xe5800018, MTCTR, BCTR], 0x10008 + 0x30018),
        ];
        for (form, words, slot) in forms {
            for little in [true, false] {
                let named = ppc64_named(0x10000, &words, little, 0x47f00, slot);
                assert_eq!(named, [(0x10000, b"free".to_vec()), (0x10004, b"free".to_vec())], "{form}");
            }
        }
        let padded = [0x60000000, 0x04100003, 0xe5800018, MTCTR, BCTR];
        assert_eq!(ppc64_named(0x10000, &padded, true, 0x47f00, 0x10004 + 0x30018), [(0x10004, b"free".to_vec())], "padding before a stub");
    }

    #[test]
    fn ppc64_near_stub_shapes_name_nothing() {
        const MTCTR: u32 = 0x7d8903a6;
        const BCTR: u32 = 0x4e800420;
        let toc = 0x47f00;
        let slot = toc - 32488;
        let refused: [(&str, Vec<u32>, u64); 9] = [
            ("a call, bctrl", vec![0xf8410018, 0xe9828118, MTCTR, 0x4e800421], slot),
            ("ctr from r11", vec![0xf8410018, 0xe9828118, 0x7d6903a6, BCTR], slot),
            ("based on r3", vec![0xf8410018, 0xe9838118, MTCTR, BCTR], slot),
            ("an lwa, not an ld", vec![0xf8410018, 0xe982811a, MTCTR, BCTR], slot),
            ("bcl past the next word", vec![0x7d8802a6, 0x429f0009, 0x7d6802a6, 0x7d8803a6, 0xe98b0010, MTCTR, BCTR], 0x10008 + 0x10),
            ("pld without R", vec![0x04000003, 0xe5800018, MTCTR, BCTR], 0x30018),
            ("pld from r12", vec![0x04100003, 0xe58c0018, MTCTR, BCTR], 0x10000 + 0x30018),
            ("cut before bctr", vec![0xf8410018, 0xe9828118, MTCTR], slot),
            ("an unrelocated slot", vec![0xf8410018, 0xe9828118, MTCTR, BCTR], slot + 8),
        ];
        for (shape, words, expected) in refused {
            assert!(ppc64_named(0x10000, &words, true, toc, expected).is_empty(), "{shape}");
        }
    }

    /// GNU ld's stub symbols and lld's `__plt_*` symbols give the expected
    /// entries, including the second entry for pc-relative callers after a TOC save.
    #[test]
    fn ppc64_fixture_stubs_are_the_linkers() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/ppc64-plt-stubs");
        let gnu: &[(u64, &str)] = &[(0x1000, "strlen"), (0x1020, "free")];
        let both: &[(u64, &str)] = &[(0x2e0, "strlen"), (0x2e4, "strlen"), (0x300, "free"), (0x304, "free")];
        for (image, expected) in [
            ("toc.elf", gnu),
            ("localentry.elf", gnu),
            ("notoc.elf", gnu),
            ("pld.elf", gnu),
            ("be.elf", gnu),
            ("lld-toc.elf", &[(0x13b0, "free"), (0x13c4, "strlen")][..]),
            ("lld-pld.elf", &[(0x1380, "free"), (0x13a0, "strlen")][..]),
            ("guards.elf", &[(0x1000, "free")][..]),
            ("both.elf", both),
            ("both-pld.elf", both),
            ("split.elf", &[][..]),
        ] {
            let bytes = std::fs::read(fixtures.join(image)).expect("fixture");
            let file = object::File::parse(bytes.as_slice()).expect("ELF");
            let mut stubs: Vec<(u64, Vec<u8>)> = resolve_plt_imports(&file, &bytes).into_iter().map(|s| (s.addr, s.name)).collect();
            stubs.sort_unstable();
            let expected: Vec<(u64, Vec<u8>)> = expected.iter().map(|&(a, n)| (a, n.as_bytes().to_vec())).collect();
            assert_eq!(stubs, expected, "{image}");
        }
    }

    #[test]
    fn riscv_plt_decode() {
        let vma = 0x10000u64;

        // Case A: positive lo12 — `auipc t3,0x3; ld t3,16(t3); jalr t1,t3; nop`.
        let mut data = vec![0u8; 32];
        data.extend_from_slice(&0x00003e17u32.to_le_bytes()); // auipc t3, 0x3
        data.extend_from_slice(&0x010e3e03u32.to_le_bytes()); // ld t3, 16(t3)
        data.extend_from_slice(&0x000e0367u32.to_le_bytes()); // jalr t1, t3
        data.extend_from_slice(&0x0001u16.to_le_bytes()); // c.nop
        let auipc_addr = vma + 32;
        let expected_got = auipc_addr + (0x3u64 << 12) + 0x10;

        let mut map: HashMap<u64, Vec<u8>> = HashMap::new();
        map.insert(expected_got, b"read".to_vec());
        let mut out: Vec<PltSym> = Vec::new();
        let mut named: HashSet<u64> = HashSet::new();
        decode_riscv(vma, &data, &map, &mut out, &mut named);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].addr, auipc_addr);
        assert_eq!(out[0].name, b"read".to_vec());

        // Case B: negative lo12 — `ld t3,-16(t3)` exercises sign extension.
        let mut data2 = vec![0u8; 32];
        data2.extend_from_slice(&0x00003e17u32.to_le_bytes()); // auipc t3, 0x3
        data2.extend_from_slice(&0xff0e3e03u32.to_le_bytes()); // ld t3, -16(t3)
        data2.extend_from_slice(&0x000e0367u32.to_le_bytes()); // jalr t1, t3
        data2.extend_from_slice(&0x0001u16.to_le_bytes()); // c.nop
        let expected_got2 = auipc_addr + (0x3u64 << 12) - 0x10;

        let mut map2: HashMap<u64, Vec<u8>> = HashMap::new();
        map2.insert(expected_got2, b"write".to_vec());
        let mut out2: Vec<PltSym> = Vec::new();
        let mut named2: HashSet<u64> = HashSet::new();
        decode_riscv(vma, &data2, &map2, &mut out2, &mut named2);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].addr, auipc_addr);
        assert_eq!(out2[0].name, b"write".to_vec());
    }

    #[test]
    fn i386_pie_plt_decode() {
        // Real `i386/nl` PIE stub shape: a PLT0 header (`push 0x4(%ebx);
        // jmp *0x8(%ebx)`) then 16-byte entries headed by `jmp *disp(%ebx)`
        // (`FF A3 <disp32>`).  GOT base = `_GLOBAL_OFFSET_TABLE_` = 0x9edc;
        // `_exit@plt` `jmp *0x14(%ebx)` → slot 0x9edc + 0x14 = 0x9ef0 (the
        // R_386_JUMP_SLOT r_offset for `_exit`, verified on the fixture).
        let base = 0x9edcu64;
        let vma = 0xe10u64;
        // PLT0: push 0x4(%ebx) = FF B3 04000000 ; jmp *0x8(%ebx) = FF A3 08000000.
        let mut data: Vec<u8> = vec![0xFF, 0xB3, 0x04, 0x00, 0x00, 0x00, 0xFF, 0xA3, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        // entry @ vma+0x30 (0xe40): `jmp *0x14(%ebx)` then push/jmp padding.
        let entry_off = 0x30usize;
        data.resize(entry_off, 0x00);
        data.extend_from_slice(&[0xFF, 0xA3, 0x14, 0x00, 0x00, 0x00]); // jmp *0x14(%ebx)
        data.extend_from_slice(&[0x68, 0x10, 0x00, 0x00, 0x00]); // push $0x10
        data.extend_from_slice(&[0xE9, 0xc0, 0xff, 0xff, 0xff]); // jmp .plt

        let entry = vma + entry_off as u64; // 0xe40
        let slot = base + 0x14; // 0x9ef0

        let mut map: HashMap<u64, Vec<u8>> = HashMap::new();
        map.insert(slot, b"_exit".to_vec());
        // The PLT0 resolver slot (base+8 = 0x9ee4) is NOT a symbol-bearing reloc,
        // so it must fall out of the map (self-correcting cross-check).

        // With the GOT base (option on): the stub at its entry is named `_exit`.
        let mut out: Vec<PltSym> = Vec::new();
        let mut named: HashSet<u64> = HashSet::new();
        decode_i386(vma, &data, Some(base), &map, &mut out, &mut named);
        assert_eq!(out.len(), 1, "exactly the symbol-bearing PIE stub is named");
        assert_eq!(out[0].addr, entry);
        assert_eq!(out[0].name, b"_exit".to_vec());

        // Option OFF (i386_got_base = None): the `FF A3` form is skipped entirely
        // (byte-identical to the pre-fix behavior — no PIE stub is named).
        let mut out_off: Vec<PltSym> = Vec::new();
        let mut named_off: HashSet<u64> = HashSet::new();
        decode_i386(vma, &data, None, &map, &mut out_off, &mut named_off);
        assert!(out_off.is_empty(), "FF A3 skipped when GOT base is absent");

        // The non-PIC `FF 25 <abs32>` arm is unaffected by the new param: an
        // absolute stub still resolves with either `i386_got_base` value.
        let abs_slot = 0x404000u64;
        let mut abs = abs_slot.to_le_bytes()[..4].to_vec();
        let mut data25 = vec![0xFF, 0x25];
        data25.append(&mut abs);
        let mut map25: HashMap<u64, Vec<u8>> = HashMap::new();
        map25.insert(abs_slot, b"puts".to_vec());
        let mut out25: Vec<PltSym> = Vec::new();
        let mut named25: HashSet<u64> = HashSet::new();
        decode_i386(0x500, &data25, None, &map25, &mut out25, &mut named25);
        assert_eq!(out25.len(), 1);
        assert_eq!(out25[0].name, b"puts".to_vec());
    }

    #[test]
    fn x86_64_ifunc_stub_naming() {
        // A CET `.plt.sec` IFUNC stub: `endbr64` (F3 0F 1E FA) then a `bnd jmp
        // *disp(%rip)` (F2 FF 25 <disp32>).  vma = 0x1000, so the FF 25 insn is at
        // 0x1004, rip = 0x100a, and disp is chosen so the GOT slot = 0x2000.
        let vma = 0x1000u64;
        let got = 0x2000u64;
        // Layout: endbr64 (4) + `bnd` prefix F2 (1), so the `FF 25` is at offset 5;
        // rip = vma + 5 + 6.  Pick disp so the GOT slot = 0x2000.
        let disp = (got as i64 - (vma as i64 + 5 + 6)) as i32;
        let mut data: Vec<u8> = vec![0xF3, 0x0F, 0x1E, 0xFA, 0xF2, 0xFF, 0x25];
        data.extend_from_slice(&disp.to_le_bytes());

        // The GOT slot is an IRELATIVE ifunc slot resolving via 0x15c80; it carries
        // no symbol, so the symbol-keyed `named` map does not contain it.
        let mut ifunc: HashMap<u64, u64> = HashMap::new();
        ifunc.insert(got, 0x15c80);
        let named: HashMap<u64, Vec<u8>> = HashMap::new();

        let mut out: Vec<PltSym> = Vec::new();
        let mut named_got: HashSet<u64> = HashSet::new();
        decode_x86_64_ifunc_stubs(vma, &data, &ifunc, &named, &mut out, &mut named_got);
        assert_eq!(out.len(), 1, "the ifunc stub is named");
        // The recorded address backs up over the `endbr64` to the stub entry.
        assert_eq!(out[0].addr, vma);
        assert_eq!(out[0].name, b"ifunc_15c80".to_vec());
        assert_eq!(out[0].source, crate::kuna_namesource::NameSource::Composed, "no symbol names it");

        // A GOT slot the symbol-keyed pass already named is NOT re-named as ifunc.
        let mut named2: HashMap<u64, Vec<u8>> = HashMap::new();
        named2.insert(got, b"already".to_vec());
        let mut out2: Vec<PltSym> = Vec::new();
        let mut named_got2: HashSet<u64> = HashSet::new();
        decode_x86_64_ifunc_stubs(vma, &data, &ifunc, &named2, &mut out2, &mut named_got2);
        assert!(out2.is_empty(), "an already-named slot is skipped");

        // A non-ifunc slot (not in the ifunc map) yields nothing.
        let empty: HashMap<u64, u64> = HashMap::new();
        let mut out3: Vec<PltSym> = Vec::new();
        let mut named_got3: HashSet<u64> = HashSet::new();
        decode_x86_64_ifunc_stubs(vma, &data, &empty, &named, &mut out3, &mut named_got3);
        assert!(out3.is_empty(), "no ifunc slot ⇒ no stub named");
    }

    #[test]
    fn sparc_plt_decode() {
        // Real `plt_sparc64` bytes: a 4-slot (0x80-byte) reserved PLT0 header,
        // then 32-byte import veneers each headed by `sethi %hi(...),%g1` (BE
        // 0x03xxxxxx) + `b,a %xcc,<resolver>`.  On SPARC the JMP_SLOT relocation
        // offset IS the entry address, so the name map is keyed on the entry vma.
        let vma = 0x202100u64;
        let entry = |i: usize| vma + 0x80 + (i as u64) * 32;
        let veneer = |hi: u32, ba: u32| -> [u8; 32] {
            let mut e = [0u8; 32];
            e[0..4].copy_from_slice(&hi.to_be_bytes()); // sethi %hi(...),%g1
            e[4..8].copy_from_slice(&ba.to_be_bytes()); // b,a %xcc,<resolver>
            // remaining 6 words are `nop` (0x01000000); zeros are fine for decode.
            e
        };

        let mut data = vec![0u8; 0x80]; // reserved PLT0 header (4 slots)
        data.extend_from_slice(&veneer(0x03000080, 0x306fffe7)); // __libc_start_main@plt
        data.extend_from_slice(&veneer(0x030000a0, 0x306fffdf)); // printf@plt
        data.extend_from_slice(&veneer(0x030000c0, 0x306fffd7)); // puts@plt

        // Only printf/puts are symbol-bearing relocations; __libc_start_main is
        // present too but here we name just the two libc imports the e2e asserts.
        let mut map: HashMap<u64, Vec<u8>> = HashMap::new();
        map.insert(entry(1), b"printf".to_vec());
        map.insert(entry(2), b"puts".to_vec());

        let mut out: Vec<PltSym> = Vec::new();
        let mut named: HashSet<u64> = HashSet::new();
        decode_sparc(vma, &data, 32, &map, &mut out, &mut named);

        // The PLT0 header and the unmapped entry(0) fall out; printf+puts named
        // at their own entry addresses (stub == reloc offset).
        assert_eq!(out.len(), 2);
        let mut got: Vec<(u64, Vec<u8>)> = out.iter().map(|p| (p.addr, p.name.clone())).collect();
        got.sort();
        assert_eq!(got, vec![(entry(1), b"printf".to_vec()), (entry(2), b"puts".to_vec())]);
    }

    #[test]
    fn sparc32_plt_decode_ignores_window_phase() {
        // A sectionless PT_LOAD window starts with its segment, 164 bytes before
        // `.plt` here, so the 12-byte entries do not sit at multiples of 12.
        let (vma, plt) = (0x2ff60u64, 0x30004u64);
        let mut data = vec![0u8; (plt - vma) as usize + 48];
        for (i, hi) in [0x03000030u32, 0x0300003c].into_iter().enumerate() {
            data.extend_from_slice(&hi.to_be_bytes());
            data.extend_from_slice(&(0x30bffff3 - 3 * i as u32).to_be_bytes());
            data.extend_from_slice(&0x01000000u32.to_be_bytes());
        }
        let map: HashMap<u64, Vec<u8>> =
            [(plt + 48, b"puts".to_vec()), (plt + 60, b"printf".to_vec())].into();
        let mut out: Vec<PltSym> = Vec::new();
        decode_sparc(vma, &data, 12, &map, &mut out, &mut HashSet::new());
        let got: Vec<(u64, Vec<u8>)> = out.iter().map(|p| (p.addr, p.name.clone())).collect();
        assert_eq!(got, vec![(plt + 48, b"puts".to_vec()), (plt + 60, b"printf".to_vec())]);
    }
}

/// Dynamic-symbol identities for validating lazy-binding stub instructions.
pub(super) fn mips_stub_identities(file: &object::File<'_>) -> Vec<(u64, u64)> {
    mips_external_got_entries(file).into_iter().map(|entry| (entry.stub_addr, entry.symbol_index)).collect()
}
