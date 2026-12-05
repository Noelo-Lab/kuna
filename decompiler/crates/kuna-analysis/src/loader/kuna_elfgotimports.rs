//! ELF `GLOB_DAT` GOT slots of undefined symbols — the ELF analog of a Mach-O
//! `__got` import slot (`elfgotimports`, committed under `importdata`).
//!
//! A `-fPIC` reference to data another image defines (`stdout`, `environ`, a
//! library's global) loads a GOT slot the dynamic loader fills with the symbol's
//! address (`R_*_GLOB_DAT`), then loads through it. kuna names PLT stubs and paints
//! PE/Mach-O import slots `externref`, but an ELF GOT data slot was neither, so the
//! read printed as `*dat_<slot>`. [`resolve`] lists those slots with the symbol each
//! one holds. [`crate::loader::format::elf::ElfFormat`] reports them as import slots
//! (pointer words, never function bodies), and [`ElfGotImportPass`] names them and
//! paints them `externref`, so `importdata` renders the read as the import exactly
//! as it does for a Mach-O `__got` slot.
//!
//! Only undefined symbols are taken. A `GLOB_DAT` naming a symbol the image defines
//! is filled in and folded by `dynrelocs`, which already renders the object itself
//! (`exported_value`, `&exported_value`); painting it `externref` would stop that
//! fold. The relocation types are `dynrelocs`' (x86-64, AArch64, i386, ARM).

use kuna_decomp::kuna_symbolnamechars::{sanitize_symbol_name_bytes, symbolnamechars_mode, NameChars};
use object::read::{Object, ObjectSymbol};
use object::{RelocationFlags, RelocationTarget, SymbolKind};

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};

/// `(slot VMA, symbol name)` for every `GLOB_DAT` slot whose symbol is undefined
/// in this image. Empty for a non-ELF input, a relocatable object, or a machine
/// `dynrelocs` does not handle.
pub(crate) fn resolve(file: &object::File) -> Vec<(u64, Vec<u8>)> {
    resolve_where(file, |_| true)
}

/// [`resolve`]'s slots that may hold a function: the symbol is a function or
/// untyped, not a data object or a TLS entity. A call or tail jump through such
/// a slot (`call *f@GOTPCREL(%rip)` in a `-fno-plt` build, a `.plt.got` stub's
/// own `jmp`) resolves to the `FunctionSymbol` [`ElfGotImportPass`] registers at
/// the slot, so the import facts keyed by entry address are emitted at the slot
/// as well as at the import's stub (`protos::loaded_import_addrs`, `noreturn`).
pub(crate) fn function_slots(file: &object::File) -> Vec<(u64, Vec<u8>)> {
    let mut slots = resolve_where(file, |kind| !is_data(kind));
    if !slots.is_empty() {
        let stable = stable_slot(file);
        slots.retain(|(slot, _)| stable(*slot));
    }
    slots
}

/// Default-visible definitions that x86 ELF function slots may bind to a
/// different implementation. A protected slot keeps its value after relocation,
/// but the dynamic linker can choose an implementation outside this image.
pub(crate) fn interposable_function_entries(file: &object::File) -> std::collections::BTreeSet<u64> {
    use object::{ObjectSymbolTable, SymbolFlags};
    let mut entries = std::collections::BTreeSet::new();
    if file.kind() != object::ObjectKind::Dynamic
        || file.format() != object::BinaryFormat::Elf
        || !matches!(file.architecture(), object::Architecture::I386 | object::Architecture::X86_64)
    {
        return entries;
    }
    let Some((_, glob_dat, jump_slot)) = crate::loader::kuna_dynrelocs::reloc_triple(file.architecture()) else {
        return entries;
    };
    let (Some(relocs), Some(symbols)) = (file.dynamic_relocations(), file.dynamic_symbol_table()) else {
        return entries;
    };
    for (_, reloc) in relocs {
        let RelocationFlags::Elf { r_type } = reloc.flags() else { continue };
        if r_type != glob_dat && r_type != jump_slot {
            continue;
        }
        let RelocationTarget::Symbol(index) = reloc.target() else { continue };
        let Ok(symbol) = symbols.symbol_by_index(index) else { continue };
        let SymbolFlags::Elf { st_info, st_other } = symbol.flags() else { continue };
        if !symbol.is_undefined() && !symbol.is_local() && st_other & 3 == object::elf::STV_DEFAULT
            && matches!(st_info & 15, object::elf::STT_FUNC | object::elf::STT_NOTYPE)
        {
            entries.insert(symbol.address());
        }
    }
    entries
}

/// On x86 a call through a function slot takes the slot's facts directly, so a
/// writable slot, which the program can reassign after relocation, gets none of
/// them; it keeps its import name, as a data slot does.
fn stable_slot<'a>(file: &'a object::File) -> impl Fn(u64) -> bool + 'a {
    let bytes = match file {
        object::File::Elf64(elf) if file.architecture() == object::Architecture::X86_64 => Some(elf.data()),
        object::File::Elf32(elf) if file.architecture() == object::Architecture::I386 => Some(elf.data()),
        _ => None,
    };
    let relro = bytes.and_then(super::kuna_dynrelocs::protected_pages);
    move |slot| bytes.is_none() || super::kuna_dynrelocs::protected_slot(file, slot, relro)
}

/// Can the program not reassign the slot after relocation, on any architecture?
/// The whole slot sits in a read-only segment or under RELRO, so its value stays
/// the import's address.
fn sealed_slot<'a>(file: &'a object::File) -> impl Fn(u64) -> bool + 'a {
    let bytes = match file {
        object::File::Elf64(elf) => Some(elf.data()),
        object::File::Elf32(elf) => Some(elf.data()),
        _ => None,
    };
    let relro = bytes.and_then(super::kuna_dynrelocs::protected_pages);
    move |slot| bytes.is_some() && super::kuna_dynrelocs::protected_slot(file, slot, relro)
}

/// Is a symbol of `kind` a data object rather than a function or untyped?
fn is_data(kind: SymbolKind) -> bool {
    matches!(kind, SymbolKind::Data | SymbolKind::Tls)
}

fn resolve_where(file: &object::File, keep: impl Fn(SymbolKind) -> bool) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    if file.format() != object::BinaryFormat::Elf || file.kind() == object::ObjectKind::Relocatable {
        return out;
    }
    let Some((_, r_glob_dat, _)) = crate::loader::kuna_dynrelocs::reloc_triple(file.architecture()) else {
        return out;
    };
    let Some(relocs) = file.dynamic_relocations() else {
        return out;
    };
    let imports: std::collections::HashMap<usize, Vec<u8>> = file
        .dynamic_symbols()
        .filter(|s| s.is_undefined() && keep(s.kind()))
        .filter_map(|s| {
            let name = crate::loader::elf_plt::strip_version(s.name_bytes().ok()?);
            (!name.is_empty()).then_some((s.index().0, name))
        })
        .collect();
    for (offset, reloc) in relocs {
        if reloc.flags() != (RelocationFlags::Elf { r_type: r_glob_dat }) {
            continue;
        }
        if let RelocationTarget::Symbol(idx) = reloc.target() {
            if let Some(name) = imports.get(&idx.0) {
                out.push((offset, name.clone()));
            }
        }
    }
    out
}

/// [`resolve`]'s slots with their `[slot, slot + ptr)` ranges. A slot whose word
/// would run past the end of the address space is dropped.
fn ranged(file: &object::File) -> Vec<((u64, u64), Vec<u8>)> {
    let width = if file.is_64() { 8 } else { 4 };
    resolve(file).into_iter().filter_map(|(slot, name)| Some(((slot, slot.checked_add(width)?), name))).collect()
}

/// The `[slot, slot + ptr)` ranges of [`resolve`]'s slots.
pub(crate) fn slots(file: &object::File) -> Vec<(u64, u64)> {
    ranged(file).into_iter().map(|(range, _)| range).collect()
}

/// The name a slot is minted under: the import's bytes through the same
/// `symbolnamechars` sanitizer every other name the loader mints goes through.
fn minted_name(name: &[u8], mode: NameChars) -> String {
    String::from_utf8_lossy(&sanitize_symbol_name_bytes(name, mode)).into_owned()
}

/// Names each undefined-symbol `GLOB_DAT` slot for its import (a symbol-table
/// name, not a function-inventory entry), paints it `externref`, and says
/// whether the import is a data object (the symbol is typed data or TLS) or a
/// function (typed a function), so a read of the slot's own value prints
/// `&<import>` or `<import>`. An untyped symbol, which a link against no
/// library that defines it leaves, may be either, so its slot is neither and a
/// read of its value keeps the slot's name; so does a slot the program could
/// reassign after relocation (`sealed_slot`), whose value need not be the
/// import's any more. Its output is committed only when `importdata` is on.
pub struct ElfGotImportPass;

impl AnalysisPass for ElfGotImportPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "elfgotimports"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        let mode = symbolnamechars_mode();
        let slots_of = |keep: fn(SymbolKind) -> bool| -> std::collections::HashSet<u64> {
            resolve_where(ctx.file, keep).into_iter().map(|(slot, _)| slot).collect()
        };
        let data = slots_of(is_data);
        let functions = slots_of(|kind| kind == SymbolKind::Text);
        let sealed = sealed_slot(ctx.file);
        for ((slot, end), name) in ranged(ctx.file) {
            out.externref.push((slot, end));
            out.import_slot_names.push((slot, minted_name(&name, mode)));
            if !sealed(slot) {
                continue;
            }
            if data.contains(&slot) {
                out.data_import_slots.push(slot);
            } else if functions.contains(&slot) {
                out.function_import_slots.push(slot);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use object::read::{Object, ObjectSection};

    use object::SymbolKind;

    use super::{function_slots, is_data, minted_name, ranged, resolve, resolve_where, sealed_slot, slots, NameChars};

    fn fixture() -> Vec<u8> {
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elf_gotdata_x86_64.so")).unwrap()
    }

    #[test]
    fn a_function_slot_is_any_undefined_slot_but_a_typed_data_one() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../tests/fixtures/got-slot-imports/shared_x86_64.so"
        ))
        .unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let named = |slots: Vec<(u64, Vec<u8>)>| {
            let mut slots: Vec<_> =
                slots.into_iter().map(|(slot, name)| (slot, String::from_utf8(name).unwrap())).collect();
            slots.sort();
            slots
        };
        let functions = named(function_slots(&file));
        let expected = [(0x3fb8, "memcmp"), (0x3fc8, "exit"), (0x3fd0, "strlen"), (0x3fe0, "free")];
        assert_eq!(functions, expected.map(|(slot, name)| (slot, name.to_string())));
        assert!(named(resolve(&file)).contains(&(0x3fc0, "counter".to_string())));
        let untyped_bytes = fixture();
        let untyped = object::File::parse(&*untyped_bytes).unwrap();
        assert_eq!(function_slots(&untyped), resolve(&untyped));
    }

    #[test]
    fn a_slot_holds_data_or_a_function_by_its_symbols_type() {
        let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elf_slotvalues_x86_64.so")).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let named = |keep: fn(SymbolKind) -> bool| {
            let mut slots: Vec<_> = resolve_where(&file, keep)
                .into_iter()
                .map(|(slot, name)| (slot, String::from_utf8(name).unwrap()))
                .collect();
            slots.sort();
            slots
        };
        assert_eq!(named(is_data), [(0x2540, "imported_counter".to_string())]);
        assert_eq!(
            named(|kind| kind == SymbolKind::Text),
            [(0x2530, "read".to_string()), (0x2538, "memcpy".to_string())]
        );
        assert!(resolve(&file).contains(&(0x2548, b"hook".to_vec())));
    }

    /// The fixture with its `PT_GNU_RELRO` header turned into `PT_NULL`, as a
    /// `-z norelro` link leaves the `.got` writable.
    fn unsealed(name: &str) -> Vec<u8> {
        let mut bytes = std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let word = |b: &[u8], at: usize, n: usize| b[at..at + n].iter().rev().fold(0usize, |v, &x| v << 8 | x as usize);
        let (phoff, phentsize, phnum) = (word(&bytes, 0x20, 8), word(&bytes, 0x36, 2), word(&bytes, 0x38, 2));
        for header in (0..phnum).map(|i| phoff + i * phentsize) {
            if word(&bytes, header, 4) == 0x6474_e552 {
                bytes[header..header + 4].fill(0);
            }
        }
        bytes
    }

    #[test]
    fn a_slot_outside_relro_is_not_sealed_on_any_architecture() {
        for (name, slot) in [("elf_slotvalues_x86_64.so", 0x2530), ("elf_slotvalues_aarch64.so", 0x20518)] {
            let bytes = std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            let file = object::File::parse(&*bytes).unwrap();
            assert!(sealed_slot(&file)(slot), "{name}");
            let bytes = unsealed(name);
            let file = object::File::parse(&*bytes).unwrap();
            assert!(!sealed_slot(&file)(slot), "{name}");
        }
    }

    #[test]
    fn a_slot_name_is_sanitized_like_every_minted_name() {
        assert_eq!(minted_name(b"stdout", NameChars::Safe), "stdout");
        let hostile = minted_name(b"imported_c\nunter*/x", NameChars::Safe);
        assert!(!hostile.contains('\n') && !hostile.contains("*/"), "{hostile:?}");
    }

    #[test]
    fn a_slot_at_the_top_of_the_address_space_is_dropped() {
        let mut bytes = fixture();
        let (off, len) = {
            let file = object::File::parse(&*bytes).unwrap();
            assert_eq!(slots(&file).len(), 3);
            file.section_by_name(".rela.dyn").unwrap().file_range().unwrap()
        };
        let stdout_slot = 0x2690u64.to_le_bytes();
        let at = (off..off + len)
            .step_by(24)
            .find(|&at| bytes[at as usize..at as usize + 8] == stdout_slot)
            .unwrap() as usize;
        bytes[at..at + 8].copy_from_slice(&0xffff_ffff_ffff_fffcu64.to_le_bytes());
        let file = object::File::parse(&*bytes).unwrap();
        assert!(resolve(&file).iter().any(|&(slot, _)| slot == 0xffff_ffff_ffff_fffc));
        assert_eq!(slots(&file), [(0x2680, 0x2688), (0x2688, 0x2690)]);
        assert_eq!(ranged(&file).len(), 2);
    }
}
