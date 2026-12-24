//! Mach-O `__stubs` / indirect-symbol import-name resolution — the kuna analog
//! of Ghidra's `MachoProgramBuilder.processIndirectSymbols` / `processStubs`
//! (`Ghidra/Features/MachO/.../macho/MachoProgramBuilder.java`).
//!
//! ## Why this lives in kuna at all
//!
//! kuna ports Ghidra's C++ *decompiler*; resolving a Mach-O call target
//! (`0x1000005cc`) to its imported function name (`printf`) is done by Ghidra's
//! Java *loader* layer, which the port never carried over. Without it a CALL
//! that lands on a `__stubs` entry has no symbol, so `FlowInfo::queryCall` (kuna
//! `decompile_drive.rs::query_call`) finds nothing and the printer falls back to
//! `sub_<addr>`. This module reconstructs the stub/slot → name mapping straight
//! from the indirect-symbol table, so the loader can register the imports as
//! ordinary `FunctionSymbol`s in the same stream as the `LC_SYMTAB` defined
//! functions — exactly the ELF `elf_plt` / PE `pe_iat` model.
//!
//! ## What a Mach-O call to an import looks like (and what we name)
//!
//! A classic (non-chained-fixup) Mach-O references an imported function through a
//! **`__TEXT,__stubs`** entry — a tiny stub the static linker emits. A *direct*
//! `bl`/`callq` targets the stub **directly** (verified on the vendored fixture:
//! x86-64 `callq 0x1000005cc`, arm64 `bl 0x1000005a0`), so — unlike the PE IAT
//! slot or the ELF GOT slot — there is **no pointer to constant-fold and no
//! per-arch stub decode**. Naming the stub *entry* address is enough, and that
//! is **arch-independent**: the entry address is pure section metadata
//! (`sec.addr + i*reserved2`), not a decoded instruction.
//!
//! We additionally name the **symbol-pointer slots**
//! (`S_LAZY_SYMBOL_POINTERS` / `S_NON_LAZY_SYMBOL_POINTERS`, i.e.
//! `__la_symbol_ptr` / `__got`) — the GOT analog — so that a *folded indirect*
//! `call [ptr]` (e.g. a `__got`-routed call in `-fno-plt`-style codegen) also
//! resolves. This is the defensive ELF-GOT-slot mirror.
//!
//! ## Algorithm (matches Ghidra's `processIndirectSymbols`)
//!
//! The `LC_DYSYMTAB` load command carries the **indirect-symbol table**: a flat
//! array of symbol-table indices. Each `S_SYMBOL_STUBS` /
//! `S_*_SYMBOL_POINTERS` section's `reserved1` is that section's start offset
//! into the indirect table, and its entry stride is `reserved2` (stubs) or the
//! pointer width (pointers). For the `i`-th entry the imported name is the
//! `LC_SYMTAB` symbol at the indirect index, and the named address is
//! `sec.addr + i*stride`. We:
//!
//!   1. skip `INDIRECT_SYMBOL_LOCAL` / `INDIRECT_SYMBOL_ABS` entries (a
//!      relocated-away local / absolute symbol, not an import — the
//!      self-correction analog),
//!   2. skip `n_strx == 0` (no name),
//!   3. strip the leading `_` the C ABI prepends (`_printf` → `printf`) — the
//!      `strip_version` analog.
//!
//! Everything degrades gracefully: a non-Mach-O input, a missing `LC_DYSYMTAB`,
//! a fat binary with no usable slice, or an unparsable layout yields fewer (or
//! zero) entries. This module never panics and never errors — it only ever
//! produces *more* names (design §3.3, §8 PR-7).

use object::macho::{INDIRECT_SYMBOL_ABS, INDIRECT_SYMBOL_LOCAL};
use object::read::macho::{MachHeader, Nlist, Section, Segment, SymbolTable};
use object::FileKind;

use std::sync::{Arc, Mutex};

use super::macho_fat::{select_fat_slice, SlicePref};

use super::format::{ImportSym, ImportSymKind};

/// Resolve a Mach-O image's `__stubs` entries and symbol-pointer slots to their
/// imported function names.
///
/// Returns one [`ImportSym`] per named `__stubs` entry (`addr` = the stub VA a
/// `bl`/`callq` targets directly) and one per named symbol-pointer slot (`addr`
/// = the pointer VA a folded indirect `call [ptr]` resolves), plus the Mach-O
/// exports. Empty when the input is not a Mach-O, has no `LC_DYSYMTAB`, selects
/// no fat slice, or the layout is unparsable — never an error.
pub(crate) fn resolve_macho_imports(file: &object::File, bytes: &[u8]) -> Vec<ImportSym> {
    resolve_macho_indirect_symbols(file, bytes).imports
}

/// Resolve the exact pointer-width ranges occupied by imported Mach-O lazy and
/// non-lazy symbol-pointer entries. Stub entries, exports, indirect LOCAL/ABS
/// entries, and ordinary data sections are excluded.
pub(crate) fn resolve_macho_import_slots(
    file: &object::File,
    bytes: &[u8],
) -> Vec<(u64, u64)> {
    resolve_macho_indirect_symbols(file, bytes).import_slots
}

/// Resolve the symbol-pointer slots whose import is a data object (`(slot VA,
/// import name)`, the name without its leading `_`), which
/// [`resolve_macho_imports`] leaves out: see [`super::kuna_machodataslots`].
pub(crate) fn resolve_macho_data_import_slots(
    file: &object::File,
    bytes: &[u8],
) -> Vec<(u64, Vec<u8>)> {
    resolve_macho_indirect_symbols(file, bytes).data_slots.into_iter().map(|(addr, name, _)| (addr, name)).collect()
}

/// [`resolve_macho_data_import_slots`] with each import's own spelling, as
/// `(slot VA, import name, spelling)` (`OBJC_CLASS_$_NSObject`,
/// `_OBJC_CLASS_$_NSObject`), for the slot records.
pub(crate) fn resolve_macho_data_import_slot_spellings(
    file: &object::File,
    bytes: &[u8],
) -> Vec<(u64, Vec<u8>, Vec<u8>)> {
    resolve_macho_indirect_symbols(file, bytes).data_slots
}

#[derive(Default)]
struct MachOIndirectSymbols {
    imports: Vec<ImportSym>,
    import_slots: Vec<(u64, u64)>,
    data_slots: Vec<(u64, Vec<u8>, Vec<u8>)>,
}

fn resolve_macho_indirect_symbols(
    file: &object::File,
    bytes: &[u8],
) -> MachOIndirectSymbols {
    match FileKind::parse(bytes) {
        // A thin Mach-O: parse with the matching-width typed header.
        Ok(FileKind::MachO64) => {
            collect::<object::macho::MachHeader64<Endianness>>(file, bytes)
        }
        Ok(FileKind::MachO32) => {
            collect::<object::macho::MachHeader32<Endianness>>(file, bytes)
        }
        // A fat / universal binary (`0xcafebabe` / `0xcafebabf`): select one
        // slice through the *canonical* slice selector (so the import walk can
        // never drift onto a different slice than the loadimage), then re-dispatch
        // on that slice's thin magic (design §3.4). On the live path the engine
        // (`bootstrap_from_object`) has already peeled the slice before this runs,
        // so `bytes` is thin here and these arms are a defensive fallback for any
        // caller that still hands fat bytes; they use the default preference (the
        // engine's `--slice`/`--target` override applies at the dispatch peel).
        Ok(FileKind::MachOFat32 | FileKind::MachOFat64) => {
            match select_fat_slice(bytes, SlicePref::default()) {
                Some(slice) => resolve_macho_indirect_symbols(file, slice),
                None => MachOIndirectSymbols::default(),
            }
        }
        _ => MachOIndirectSymbols::default(),
    }
}

/// The endianness the typed `MachHeader` parsers are instantiated with — the
/// `object`-crate runtime-`Endianness` so a BE Mach-O (rare, classic PPC) also
/// parses. The header's magic disambiguates LE/BE at parse time.
type Endianness = object::Endianness;

/// Walk the `LC_DYSYMTAB` indirect-symbol table of a typed Mach-O header,
/// naming each `S_SYMBOL_STUBS` entry + each symbol-pointer slot, then append
/// the exports. Generic over the header width so x86-64 (64) and i386 (32)
/// share one body.
fn collect<Mach>(neutral: &object::File, bytes: &[u8]) -> MachOIndirectSymbols
where
    Mach: MachHeader<Endian = Endianness>,
{
    let mut out = MachOIndirectSymbols::default();

    // The typed file view exposes the load commands + symbol table the neutral
    // `object::File` does not surface in the shape we need (the raw section
    // `reserved1`/`reserved2` and the flat indirect-symbol slice).
    let header = match Mach::parse(bytes, 0) {
        Ok(h) => h,
        Err(_) => return finish_with_exports(neutral, out),
    };
    let endian = match header.endian() {
        Ok(e) => e,
        Err(_) => return finish_with_exports(neutral, out),
    };

    // Build the section list + the symbol table from the load commands in one
    // pass; pull the `LC_DYSYMTAB` indirect-symbol slice from the same walk.
    let mut commands = match header.load_commands(endian, bytes, 0) {
        Ok(c) => c,
        Err(_) => return finish_with_exports(neutral, out),
    };

    let mut symtab: Option<SymbolTable<Mach>> = None;
    let mut indirect: &[object::U32<Endianness>] = &[];
    // Collect the typed sections so we can read `reserved1`/`reserved2`/`addr`
    // (the neutral `ObjectSection` view drops `reserved*`).
    let mut sections: Vec<&Mach::Section> = Vec::new();

    // Walk the load commands once, harvesting `LC_SYMTAB` (the name table),
    // `LC_DYSYMTAB` (the indirect-symbol index array), and every segment's
    // sections (for the per-section `reserved1`/`reserved2`/`addr`). This is the
    // canonical `object`-crate dispatch (`Segment::from_command` / `command
    // .symtab()` / `command.dysymtab()`), the same one `MachOFile::parse` uses.
    while let Ok(Some(command)) = commands.next() {
        if let Ok(Some((segment, section_data))) = Mach::Segment::from_command(command) {
            if let Ok(secs) = segment.sections(endian, section_data) {
                for sec in secs {
                    sections.push(sec);
                }
            }
        } else if let Ok(Some(symtab_command)) = command.symtab() {
            if let Ok(st) = symtab_command.symbols::<Mach, _>(endian, bytes) {
                symtab = Some(st);
            }
        } else if let Ok(Some(dysymtab_command)) = command.dysymtab() {
            if let Ok(idx) = dysymtab_command.indirect_symbols(endian, bytes) {
                indirect = idx;
            }
        }
    }

    if kuna_decomp::kuna_dyldcache::dyldcrossrefs_enabled() {
        for xref in super::kuna_dyldcache::xrefs::read_note(bytes) {
            if xref.kind == super::kuna_dyldcache::xrefs::XrefKind::Slot {
                out.import_slots.push((xref.addr, xref.addr.saturating_add(8)));
            }
            out.imports.push(ImportSym::spelled(
                xref.addr,
                strip_leading_underscore(&xref.name),
                &xref.name,
                ImportSymKind::Import,
            ));
        }
    }

    let symtab = match symtab {
        Some(st) => st,
        None => return finish_with_exports(neutral, out),
    };
    let strings = symtab.strings();

    for &sec in &sections {
        // `Section::indirect_symbols` returns this section's window into the
        // flat indirect table (using `reserved1` as the start and `reserved2` /
        // pointer-width as the stride) — empty for any non-stub/non-pointer
        // section, so we only process the import-bearing ones.
        let entries = match sec.indirect_symbols(endian, indirect) {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entries.is_empty() {
            continue;
        }
        // The per-entry stride: `reserved2` for stub sections, the pointer width
        // for symbol-pointer sections. Mirrors `Section::indirect_symbols`'s own
        // `entry_size`, recomputed here because we need it for the address.
        let section_type = sec.section_type(endian);
        let (stride, import_slot) = match section_type {
            object::macho::S_SYMBOL_STUBS => (sec.reserved2(endian) as u64, false),
            object::macho::S_LAZY_SYMBOL_POINTERS
            | object::macho::S_NON_LAZY_SYMBOL_POINTERS => {
                (
                    std::mem::size_of::<Mach::Word>() as u64,
                    is_external_import_slot_section(section_type),
                )
            }
            object::macho::S_LAZY_DYLIB_SYMBOL_POINTERS
            | object::macho::S_THREAD_LOCAL_VARIABLE_POINTERS => {
                (std::mem::size_of::<Mach::Word>() as u64, false)
            }
            _ => continue,
        };
        if stride == 0 {
            continue;
        }
        let base = sec.addr(endian).into();

        for (i, raw_idx) in entries.iter().enumerate() {
            let raw = raw_idx.get(endian);
            // A relocated-away local / absolute symbol is not an import.
            if !is_imported_indirect_symbol(raw) {
                continue;
            }
            let nlist = match symtab.symbol(object::read::SymbolIndex(raw as usize)) {
                Ok(n) => n,
                Err(_) => continue,
            };
            if nlist.n_strx(endian) == 0 {
                continue; // no name
            }
            let raw_name = match nlist.name(endian, strings) {
                Ok(n) if !n.is_empty() => n,
                _ => continue,
            };
            let name = strip_leading_underscore(raw_name);
            if name.is_empty() {
                continue;
            }
            let Some(offset) = (i as u64).checked_mul(stride) else {
                continue;
            };
            let Some(addr) = base.checked_add(offset) else {
                continue;
            };
            if import_slot {
                if let Some(last_open) = addr.checked_add(stride) {
                    out.import_slots.push((addr, last_open));
                }
                if super::kuna_machodataslots::is_data_import(raw_name) {
                    out.data_slots.push((addr, name, raw_name.to_vec()));
                    continue;
                }
            }
            out.imports.push(ImportSym::spelled(addr, name, raw_name, ImportSymKind::Import));
        }
    }

    if header.filetype(endian) == object::macho::MH_KEXT_BUNDLE
        && header.flags(endian) & object::macho::MH_DYLIB_IN_CACHE != 0
    {
        let bound = push_kext_bound_imports(&symtab, endian, &mut out);
        push_kext_bound_slots::<Mach>(&sections, endian, bytes, &bound, &mut out);
    }
    finish_with_exports(neutral, out)
}

/// (kuna `kernelcache`) A kext cut out of a kernel collection carries each
/// import the collection bound as an `N_ABS | N_EXT` symbol at the callee's
/// address (see `kuna_kernelcache`), the target of the kext's direct calls.
/// Only a kext whose header says it lives in a collection (`MH_DYLIB_IN_CACHE`,
/// which the kext headers of a kernel collection carry) is read this way; a
/// standalone kext's absolute symbols stay what they are. Returns the name
/// bound at each address.
fn push_kext_bound_imports<Mach: MachHeader<Endian = Endianness>>(
    symtab: &SymbolTable<Mach>,
    endian: Endianness,
    out: &mut MachOIndirectSymbols,
) -> std::collections::HashMap<u64, (Vec<u8>, Vec<u8>)> {
    use object::read::macho::Nlist;
    let mut bound = std::collections::HashMap::new();
    for nlist in symtab.iter() {
        let n_type = nlist.n_type();
        if n_type & object::macho::N_STAB != 0
            || n_type & object::macho::N_TYPE != object::macho::N_ABS
            || n_type & object::macho::N_EXT == 0
        {
            continue;
        }
        let addr: u64 = nlist.n_value(endian).into();
        let Ok(name) = nlist.name(endian, symtab.strings()) else { continue };
        if addr != 0 && !name.is_empty() {
            let spelling = name;
            let name = strip_leading_underscore(name);
            bound.entry(addr).or_insert_with(|| (name.clone(), spelling.to_vec()));
            out.imports.push(ImportSym::spelled(addr, name, spelling, ImportSymKind::Import));
        }
    }
    bound
}

/// (kuna `kernelcache-boot`) The pointer slots of such a kext that hold a bound
/// import's address. The collection's builder turned each bind of a
/// symbol-pointer section (`__got`, `__auth_got`) or of `__auth_ptr` into a
/// rebase, so once the peel has written the address, the slot's value is the
/// only record of what it is bound to. Each such slot the indirect-symbol
/// table did not already name is an import slot of that function, as a bind
/// slot of a user-space image is.
fn push_kext_bound_slots<Mach: MachHeader<Endian = Endianness>>(
    sections: &[&Mach::Section],
    endian: Endianness,
    bytes: &[u8],
    bound: &std::collections::HashMap<u64, (Vec<u8>, Vec<u8>)>,
    out: &mut MachOIndirectSymbols,
) {
    const WIDTH: u64 = 8;
    if bound.is_empty() || std::mem::size_of::<Mach::Word>() as u64 != WIDTH {
        return;
    }
    let named: std::collections::HashSet<u64> = out.imports.iter().map(|i| i.addr).collect();
    for sec in sections {
        let pointers = is_external_import_slot_section(sec.section_type(endian))
            || trim_section_name(sec.name()) == b"__auth_ptr";
        let Some(data) = sec.data(endian, bytes).ok().filter(|_| pointers) else { continue };
        let base: u64 = sec.addr(endian).into();
        for (i, word) in data.chunks_exact(WIDTH as usize).enumerate() {
            let target = u64::from_le_bytes(word.try_into().unwrap());
            let Some(addr) = base.checked_add(i as u64 * WIDTH).filter(|a| !named.contains(a)) else { continue };
            let Some((name, spelling)) = bound.get(&target) else { continue };
            out.imports.push(ImportSym::spelled(addr, name.clone(), spelling, ImportSymKind::Import));
            out.import_slots.push((addr, addr.saturating_add(WIDTH)));
        }
    }
}

fn trim_section_name(raw: &[u8]) -> &[u8] {
    &raw[..raw.iter().position(|&b| b == 0).unwrap_or(raw.len())]
}

/// True only for the two typed Mach-O section classes whose entries the dynamic
/// loader fills with imported symbol addresses. Other indirect-symbol section
/// classes remain useful for naming, but are not external-reference slots.
fn is_external_import_slot_section(section_type: u32) -> bool {
    matches!(
        section_type,
        object::macho::S_LAZY_SYMBOL_POINTERS | object::macho::S_NON_LAZY_SYMBOL_POINTERS
    )
}

/// LOCAL and ABS indirect-table sentinels do not name a symbol imported from
/// another image, even when they occur in a symbol-pointer section.
fn is_imported_indirect_symbol(raw: u32) -> bool {
    raw & (INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS) == 0
}

/// Append the Mach-O exports that lie in code as additive funcsyms, so a call
/// to an exported function of this image resolves. Shared tail of every
/// `collect` exit path (including the early-return error arms), mirroring
/// `pe_iat`'s export append. An export outside every code section (a
/// `__DATA` global, an Objective-C class object, an `N_ABS` value) names data,
/// not an entry; [`data_exports`] reports those.
fn finish_with_exports(
    neutral: &object::File,
    mut out: MachOIndirectSymbols,
) -> MachOIndirectSymbols {
    for e in named_exports(neutral).iter() {
        if e.code {
            let name = strip_leading_underscore(&e.name);
            out.imports.push(ImportSym::spelled(e.addr, name, &e.name, ImportSymKind::Export));
        }
    }
    out
}

/// One named Mach-O export.
struct NamedExport {
    addr: u64,
    /// The name as the symbol table or the trie spells it (`_audit_global`).
    name: Vec<u8>,
    /// The address lies inside a section the loader classifies as code
    /// ([`code_ranges`]); an absolute trie export never does.
    code: bool,
    /// Only the export trie holds this name at this address.
    trie_only: bool,
    /// An absolute trie export: a value, not an address in this image.
    absolute: bool,
}

/// The image's named exports: the external-defined `nlist` entries `object`
/// reads, then, in address order, each export-trie name
/// ([`super::macho_trie`]) they do not already hold at that address, so an
/// image whose symbol table was stripped (`strip -N`) or only partly kept
/// still names its exports.
///
/// `format::resolve_imports` runs about twenty times per load and each run
/// reaches this, so the last two answers are kept, keyed by the bytes they are
/// read from (compared in full, so an image never reads another's answer).
fn named_exports(neutral: &object::File) -> Arc<[NamedExport]> {
    static CACHE: Mutex<Vec<([Vec<u8>; 4], Arc<[NamedExport]>)>> = Mutex::new(Vec::new());
    let key = super::macho_trie::export_inputs(neutral);
    if let Some(key) = key {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let hit = cache.iter().find(|(held, _)| held.iter().zip(key).all(|(a, b)| a.as_slice() == b));
        if let Some((_, hit)) = hit {
            return Arc::clone(hit);
        }
    }
    let found: Arc<[NamedExport]> = Arc::from(read_named_exports(neutral));
    if let Some(key) = key {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() == 2 {
            cache.remove(0);
        }
        cache.push((key.map(<[u8]>::to_vec), Arc::clone(&found)));
    }
    found
}

/// [`named_exports`], uncached.
fn read_named_exports(neutral: &object::File) -> Vec<NamedExport> {
    use object::read::Object;
    let code = code_ranges(neutral);
    let mut out: Vec<NamedExport> = neutral
        .exports()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| !e.name().is_empty())
        .map(|e| NamedExport {
            addr: e.address(),
            name: e.name().to_vec(),
            code: in_ranges(&code, e.address()),
            trie_only: false,
            absolute: false,
        })
        .collect();
    let trie = super::macho_trie::exports(neutral, &code);
    let mut held = vec![false; trie.len()];
    for e in &out {
        if let Ok(i) = trie.binary_search_by(|t| (t.addr, t.name.as_slice()).cmp(&(e.addr, e.name.as_slice()))) {
            held[i] = true;
        }
    }
    for (e, _) in trie.into_iter().zip(held).filter(|(e, held)| !held && !e.name.is_empty()) {
        let absolute = e.kind == super::macho_trie::ExportKind::Absolute;
        out.push(NamedExport {
            code: !absolute && in_ranges(&code, e.addr),
            addr: e.addr,
            name: e.name,
            trie_only: true,
            absolute,
        });
    }
    out
}

/// The export-trie names in code that the symbol table does not hold, as
/// `(address, name)` spelled as the symbol table would spell them
/// (`_audit_exported_function`): function entries of an image whose symbol
/// table was stripped. Empty for a non-Mach-O image.
pub(crate) fn trie_functions(file: &object::File) -> Vec<(u64, Vec<u8>)> {
    if file.format() != object::BinaryFormat::MachO {
        return Vec::new();
    }
    named_exports(file)
        .iter()
        .filter(|e| e.code && e.trie_only)
        .map(|e| (e.addr, e.name.clone()))
        .collect()
}

/// The `[start, start+size)` extents of the Mach-O sections the loader
/// classifies as code (`MachOFormat::section_bits` `CODE`: an
/// `S_ATTR_PURE_INSTRUCTIONS` section or `__TEXT,__text`).
pub(crate) fn code_ranges(neutral: &object::File) -> Vec<(u64, u64)> {
    use object::read::{Object, ObjectSection};
    use super::format::ObjectFormat;
    let fmt = super::format::macho::MachOFormat;
    neutral
        .sections()
        .filter(|sec| {
            fmt.section_bits(sec.name().unwrap_or(""), sec.kind(), sec.flags())
                & kuna_sleigh::loadimage::section_flags::CODE
                != 0
        })
        .map(|sec| (sec.address(), sec.size()))
        .collect()
}

/// Whether `addr` lies inside one of `ranges` (`(start, size)` pairs).
pub(crate) fn in_ranges(ranges: &[(u64, u64)], addr: u64) -> bool {
    ranges.iter().any(|&(start, size)| addr >= start && addr - start < size)
}

/// The Mach-O exports that name data rather than code, as `(address, name)`:
/// each named export outside every code section, under both its symbol-table
/// spelling (`_audit_global`) and the C spelling the export resolver gives a
/// function (`audit_global`). Empty for a non-Mach-O image.
pub fn data_exports(file: &object::File) -> Vec<(u64, Vec<u8>)> {
    if file.format() != object::BinaryFormat::MachO {
        return Vec::new();
    }
    let mut out = Vec::new();
    for e in named_exports(file).iter().filter(|e| !e.code) {
        let stripped = strip_leading_underscore(&e.name);
        if stripped != e.name && !stripped.is_empty() {
            out.push((e.addr, stripped));
        }
        out.push((e.addr, e.name.clone()));
    }
    out
}

/// The widest extent [`data_symbols`] guesses for a Mach-O data symbol: one
/// 64-bit scalar or pointer. A release image strips its local symbols, so the
/// gap after an exported object often holds unnamed data a wider guess would
/// name after it.
const MAX_DATA_EXTENT: u64 = 8;

/// The defined Mach-O symbols that name data, as `(address, raw name, size)`:
/// each named `N_SECT` symbol inside its own section when that section is not
/// code ([`code_ranges`]), plus a symbol at the image base, which labels the
/// Mach header (`__mh_execute_header`, numbered into `__text` but addressed
/// before it). Spelled as the symbol table spells them (`_audit_global`).
/// Then each export-trie name outside code the symbol table lacks, placed by
/// the section that holds its address, so a stripped image names the data it
/// exports as its unstripped original does. An `nlist` records no size, so a
/// symbol extends to the next symbol of its section or the section's end, as
/// `lldb` sizes them, but at most [`MAX_DATA_EXTENT`] bytes; the header symbol
/// is one byte. Empty for a non-Mach-O image.
pub fn data_symbols(file: &object::File) -> Vec<(u64, Vec<u8>, u64)> {
    use object::read::{Object, ObjectSection, ObjectSegment, ObjectSymbol};
    if file.format() != object::BinaryFormat::MachO {
        return Vec::new();
    }
    let code = code_ranges(file);
    let header = file
        .segments()
        .filter(|seg| seg.file_range().1 != 0)
        .map(|seg| seg.address())
        .min();
    let mut sections: std::collections::HashMap<usize, Option<(u64, u64)>> =
        std::collections::HashMap::new();
    let mut starts: std::collections::HashMap<usize, Vec<u64>> = std::collections::HashMap::new();
    let mut named = Vec::new();
    for sym in file.symbols() {
        if sym.is_undefined() || sym.kind() == object::SymbolKind::Section {
            continue;
        }
        let Some(index) = sym.section_index() else { continue };
        let addr = sym.address();
        let bounds = *sections.entry(index.0).or_insert_with(|| {
            file.section_by_index(index).ok().map(|sec| (sec.address(), sec.size()))
        });
        let inside = bounds.is_some_and(|(lo, size)| addr >= lo && addr - lo < size);
        if inside {
            starts.entry(index.0).or_default().push(addr);
        }
        if !(inside || Some(addr) == header) || in_ranges(&code, addr) {
            continue;
        }
        match sym.name_bytes() {
            Ok(name) if !name.is_empty() => named.push((addr, name.to_vec(), inside.then_some(index.0))),
            _ => {}
        }
    }
    let exports = named_exports(file);
    let trie: Vec<&NamedExport> =
        exports.iter().filter(|e| e.trie_only && !e.code && !e.absolute).collect();
    if !trie.is_empty() {
        let mut extents: Vec<(u64, u64, usize)> =
            file.sections().map(|sec| (sec.address(), sec.size(), sec.index().0)).collect();
        extents.sort_unstable();
        for e in trie {
            let below = extents.partition_point(|&(lo, _, _)| lo <= e.addr);
            let section = below
                .checked_sub(1)
                .map(|i| extents[i])
                .filter(|&(lo, size, _)| e.addr - lo < size);
            match section {
                Some((lo, size, index)) => {
                    sections.entry(index).or_insert(Some((lo, size)));
                    starts.entry(index).or_default().push(e.addr);
                    named.push((e.addr, e.name.clone(), Some(index)));
                }
                None if Some(e.addr) == header => named.push((e.addr, e.name.clone(), None)),
                None => {}
            }
        }
    }
    for list in starts.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    named
        .into_iter()
        .map(|(addr, name, section)| {
            let size = section
                .and_then(|index| {
                    let (lo, len) = sections.get(&index).copied().flatten()?;
                    let end = lo + len;
                    let next = starts.get(&index).and_then(|list| {
                        list.get(list.partition_point(|&start| start <= addr)).copied()
                    });
                    Some((next.unwrap_or(end).min(end) - addr).min(MAX_DATA_EXTENT))
                })
                .unwrap_or(1);
            (addr, name, size)
        })
        .collect()
}

/// Strip the single leading `_` the C ABI prepends to Mach-O symbol names
/// (`_printf` → `printf`, `_main` → `main`). A name without the prefix (a
/// C++-mangled `__Z…`, a Swift `_$s…`, or an already-clean name) keeps exactly
/// one leading `_` removed — matching Ghidra's `SymbolUtilities` underscore
/// trim and the ELF `strip_version` posture (clean the ABI decoration, leave the
/// rest for the demangler downstream).
fn strip_leading_underscore(name: &[u8]) -> Vec<u8> {
    match name.split_first() {
        Some((b'_', rest)) => rest.to_vec(),
        _ => name.to_vec(),
    }
}

// Fat-slice selection (`select_fat_slice` / the arch-preference policy) lives in
// the canonical `super::macho_fat` module — the single slice-selection point the
// engine dispatch and this import walk both route through (so they can never pick
// different slices).

#[cfg(test)]
mod tests {
    //! Synthetic indirect-symbol tests mirroring `elf_plt.rs` / `pe_iat.rs`. The
    //! `__stubs` *walk* is covered end-to-end by the real-Mach-O console gate
    //! (`verify_macho_imports`); here we unit-test the two pieces of pure logic
    //! that are awkward to reach through a linked binary: the leading-underscore
    //! strip and the stub-entry address arithmetic + indirect-table filtering.
    use super::*;

    /// `_printf` → `printf`; a name without the C-ABI underscore is untouched.
    #[test]
    fn underscore_strip() {
        assert_eq!(strip_leading_underscore(b"_printf"), b"printf".to_vec());
        assert_eq!(strip_leading_underscore(b"_main"), b"main".to_vec());
        // A clean / already-demanglable name keeps exactly one `_` removed.
        assert_eq!(strip_leading_underscore(b"__Znwm"), b"_Znwm".to_vec());
        // No underscore: untouched.
        assert_eq!(strip_leading_underscore(b"foo"), b"foo".to_vec());
        // Empty stays empty.
        assert_eq!(strip_leading_underscore(b""), b"".to_vec());
    }

    /// The pure stub-naming arithmetic + indirect-table filtering the real walk
    /// performs, exercised against a synthetic `S_SYMBOL_STUBS` layout
    /// (1 import + 1 LOCAL placeholder) — no linker / `object::File` needed.
    ///
    /// Models the vendored x86-64 fixture: `__stubs` @ 0x1000005cc, `reserved2`
    /// (stub size) = 6, indirect index 0 → `_printf`, index 1 → INDIRECT_LOCAL.
    #[test]
    fn synthetic_stub_naming() {
        // The flat indirect-symbol table, as the section's window into it.
        let indirect: [u32; 2] = [4 /* -> _printf */, INDIRECT_SYMBOL_LOCAL];
        // A name table keyed by symbol index (stand-in for the `LC_SYMTAB`).
        let symbol_name = |idx: u32| -> Option<&'static [u8]> {
            match idx {
                4 => Some(b"_printf"),
                _ => None,
            }
        };

        let stub_base: u64 = 0x1000005cc;
        let stride: u64 = 6; // reserved2 for the x86-64 fixture

        let mut out: Vec<ImportSym> = Vec::new();
        for (i, &raw) in indirect.iter().enumerate() {
            if raw & (INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS) != 0 {
                continue; // the LOCAL placeholder is skipped
            }
            let Some(raw_name) = symbol_name(raw) else { continue };
            let name = strip_leading_underscore(raw_name);
            let addr = stub_base + (i as u64) * stride;
            out.push(ImportSym::spelled(addr, name, raw_name, ImportSymKind::Import));
        }

        assert_eq!(out.len(), 1, "only the real import is named, the LOCAL is skipped");
        assert_eq!(out[0].addr, 0x1000005cc, "stub entry 0 is at the section base");
        assert_eq!(out[0].name, b"printf".to_vec(), "_printf is named, `_` stripped");
    }

    /// Symbol-pointer slots (`__la_symbol_ptr` / `__got`) are named at
    /// `base + i*ptr` — the GOT-slot analog, for a folded indirect `call [ptr]`.
    #[test]
    fn synthetic_pointer_slot_naming() {
        let indirect: [u32; 1] = [4]; // -> _printf
        let slot_base: u64 = 0x100003000;
        let ptr: u64 = 8; // 64-bit pointer width
        let mut out: Vec<ImportSym> = Vec::new();
        for (i, &raw) in indirect.iter().enumerate() {
            if raw & (INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS) != 0 {
                continue;
            }
            let name = strip_leading_underscore(b"_printf");
            out.push(ImportSym::spelled(slot_base + (i as u64) * ptr, name, b"_printf", ImportSymKind::Import));
            let _ = raw;
        }
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].addr, 0x100003000);
        assert_eq!(out[0].name, b"printf".to_vec());
    }

    /// External-reference painting has a narrower eligibility rule than import
    /// naming: only lazy/non-lazy pointers with real imported symbol indices.
    #[test]
    fn external_import_slot_eligibility_is_exact() {
        assert!(is_external_import_slot_section(
            object::macho::S_LAZY_SYMBOL_POINTERS
        ));
        assert!(is_external_import_slot_section(
            object::macho::S_NON_LAZY_SYMBOL_POINTERS
        ));
        for section_type in [
            object::macho::S_SYMBOL_STUBS,
            object::macho::S_LAZY_DYLIB_SYMBOL_POINTERS,
            object::macho::S_THREAD_LOCAL_VARIABLE_POINTERS,
            object::macho::S_REGULAR,
        ] {
            assert!(!is_external_import_slot_section(section_type));
        }

        assert!(is_imported_indirect_symbol(4));
        assert!(!is_imported_indirect_symbol(INDIRECT_SYMBOL_LOCAL));
        assert!(!is_imported_indirect_symbol(INDIRECT_SYMBOL_ABS));
        assert!(!is_imported_indirect_symbol(
            INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS
        ));
    }

    /// Only the typed `__got` indirect-symbol entry is an external-reference
    /// slot. The adjacent `__objc_msgrefs` pointer has the same width and names
    /// the same undefined function, but is ordinary Objective-C metadata.
    #[test]
    fn import_slot_ranges_exclude_objc_message_refs() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/macho_import_slots"
        );
        let bytes = std::fs::read(path).expect("read macho_import_slots");
        let file = object::File::parse(bytes.as_slice()).expect("parse macho_import_slots");

        let slots = resolve_macho_import_slots(&file, &bytes);
        assert_eq!(slots, vec![(0x100001000, 0x100001008)]);
        assert!(
            !slots
                .iter()
                .any(|&(first, last)| first < 0x100002010 && last > 0x100002000),
            "__objc_msgrefs must not be painted externref: {slots:?}"
        );
    }
}
