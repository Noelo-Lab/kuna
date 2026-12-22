//! The pointer slots of an ELF image that the dynamic loader fills with the
//! address of a data symbol another image defines, found by the symbol's name.
//!
//! `kuna xrefs --to stdout` selects by name, and a data import has no address
//! in the image: what the code reads is the slot holding its address. The slot
//! is named when `importdata` paints it ([`super::kuna_elfgotimports`]), on the
//! machines `dynrelocs` knows. [`slots`] reads the same identity from the
//! dynamic symbol and its relocation whatever is painted, on x86, ARM,
//! AArch64, PowerPC and RISC-V: a `GLOB_DAT` word, or on the machines whose
//! relocations state their addend (PowerPC, RISC-V, x86-64, AArch64) an
//! absolute-address word with no addend in a `.got*` section. PowerPC `-fPIC`
//! keeps `R_PPC_ADDR32` words in `.got2`, a RISC-V GOT entry is an
//! `R_RISCV_64`, and a PowerPC64 TOC entry is an `R_PPC64_ADDR64` word in
//! `.got`, or in `.toc` where the linker keeps that section apart; it is read
//! only in an image with one TOC base, where the walk files the loads of it.
//!
//! The name must select one import. A symbol typed as a function, one the
//! image calls through a `JUMP_SLOT` and a thread-local one are not data
//! imports, and a name two undefined symbols carry (one per symbol version)
//! selects neither. A symbol with no type and no `JUMP_SLOT`, as in a library
//! linked without its dependencies, is taken for data. MIPS, whose global GOT
//! entries carry no relocation, is not read.
//!
//! A slot is storage for the import's address, not the import: a reference to
//! it is a read of the pointer.

use object::read::{Object, ObjectSection, ObjectSymbol};
use object::{elf, Architecture, RelocationFlags, RelocationTarget, SymbolKind};

/// The `GLOB_DAT`, absolute-word and `JUMP_SLOT` relocation types of the
/// image's machine, each where it has one. No absolute word is read on i386
/// and ARM, whose relocations leave the addend in the word.
fn word_types(file: &object::File) -> Option<(Option<u32>, Option<u32>, u32)> {
    Some(match file.architecture() {
        Architecture::X86_64 | Architecture::X86_64_X32 => {
            (Some(elf::R_X86_64_GLOB_DAT), Some(elf::R_X86_64_64), elf::R_X86_64_JUMP_SLOT)
        }
        Architecture::Aarch64 => {
            (Some(elf::R_AARCH64_GLOB_DAT), Some(elf::R_AARCH64_ABS64), elf::R_AARCH64_JUMP_SLOT)
        }
        Architecture::I386 => (Some(elf::R_386_GLOB_DAT), None, elf::R_386_JMP_SLOT),
        Architecture::Arm => (Some(elf::R_ARM_GLOB_DAT), None, elf::R_ARM_JUMP_SLOT),
        Architecture::PowerPc => (Some(elf::R_PPC_GLOB_DAT), Some(elf::R_PPC_ADDR32), elf::R_PPC_JMP_SLOT),
        Architecture::PowerPc64 => {
            (Some(elf::R_PPC64_GLOB_DAT), Some(elf::R_PPC64_ADDR64), elf::R_PPC64_JMP_SLOT)
        }
        Architecture::Riscv64 => (None, Some(elf::R_RISCV_64), elf::R_RISCV_JUMP_SLOT),
        Architecture::Riscv32 => (None, Some(elf::R_RISCV_32), elf::R_RISCV_JUMP_SLOT),
        _ => return None,
    })
}

/// The slots holding the address of the undefined dynamic data symbol `name`,
/// in address order. Empty when the image imports no one data symbol of that
/// name or nothing the loader fills holds its address.
pub fn slots(file: &object::File, name: &str) -> Vec<u64> {
    if file.format() != object::BinaryFormat::Elf || file.kind() == object::ObjectKind::Relocatable {
        return Vec::new();
    }
    let Some((glob_dat, word, jump_slot)) = word_types(file) else {
        return Vec::new();
    };
    let mut named = file
        .dynamic_symbols()
        .filter(|s| s.is_undefined())
        .filter(|s| s.name_bytes().is_ok_and(|n| super::elf_plt::strip_version(n) == name.as_bytes()));
    let (Some(import), None) = (named.next(), named.next()) else {
        return Vec::new();
    };
    if matches!(import.kind(), SymbolKind::Tls | SymbolKind::Text) {
        return Vec::new();
    }
    let toc = file.architecture() == Architecture::PowerPc64;
    if toc && super::kuna_ppc64_stubs::uniform_toc(file).is_none() {
        return Vec::new();
    }
    let in_got = |at: u64| {
        file.sections().any(|s| {
            at >= s.address()
                && at - s.address() < s.size()
                && s.name_bytes().is_ok_and(|n| n.starts_with(b".got") || toc && n == b".toc")
        })
    };
    let mut slots = Vec::new();
    for (at, reloc) in file.dynamic_relocations().into_iter().flatten() {
        let RelocationTarget::Symbol(index) = reloc.target() else { continue };
        let RelocationFlags::Elf { r_type } = reloc.flags() else { continue };
        if index != import.index() {
            continue;
        }
        if r_type == jump_slot {
            return Vec::new();
        }
        let absolute = Some(r_type) == word && !reloc.has_implicit_addend() && reloc.addend() == 0 && in_got(at);
        if Some(r_type) == glob_dat || absolute {
            slots.push(at);
        }
    }
    slots.sort_unstable();
    slots.dedup();
    slots
}

#[cfg(test)]
mod tests {
    use super::slots;

    fn of(fixture: &str, name: &str) -> Vec<u64> {
        let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).unwrap();
        slots(&object::File::parse(&*bytes).unwrap(), name)
    }

    #[test]
    fn an_import_is_found_in_its_got_word() {
        assert_eq!(of("gotslot_ppc_gcc_smallpic.so", "shared_count"), [0x1fe8]);
        assert_eq!(of("gotslot_ppc_gcc_bigpic.so", "shared_count"), [0x1f50]);
        assert_eq!(of("gotslot_arm_clang.so", "shared_count"), [0x20470]);
        assert_eq!(of("gotslot_riscv64_gcc.so", "shared_count"), [0x1fd8]);
        assert_eq!(of("gotslot_ppc64_gcc.so", "shared_count"), [0x1f08]);
        assert_eq!(of("gotslot_ppc64le_gcc.so", "shared_count"), [0x1f08]);
        assert_eq!(of("gotslot_ppc64le_clang.so", "shared_count"), [0x20710]);
        assert_eq!(of("elf_gotdata_x86_64.so", "imported_counter"), [0x2680]);
        assert_eq!(of("elf_gotdata_aarch64.so", "stdout"), [0x205d0]);
    }

    #[test]
    fn an_import_of_two_units_has_both_words() {
        assert_eq!(of("gotslot_ppc_gcc_twoslots.so", "shared_count"), [0x1f4c, 0x1f58]);
    }

    /// A defined global, a symbol called through a jump slot and an unknown
    /// name have no import slot.
    #[test]
    fn only_a_data_slot_of_an_undefined_symbol_counts() {
        for fixture in
            ["gotslot_ppc_gcc_smallpic.so", "gotslot_riscv64_gcc.so", "gotslot_arm_clang.so", "gotslot_ppc64_gcc.so"]
        {
            assert_eq!(of(fixture, "own_count"), [] as [u64; 0], "{fixture}");
            assert_eq!(of(fixture, "shared_step"), [] as [u64; 0], "{fixture}");
            assert_eq!(of(fixture, "absent"), [] as [u64; 0], "{fixture}");
        }
    }

    /// `stepped` has a GOT word beside its jump slot, with a function type in
    /// the first build and none in the second.
    #[test]
    fn a_function_with_a_got_word_is_no_data_import() {
        assert_eq!(of("importkinds_riscv64_gcc.so", "counted"), [0x1fd8]);
        assert_eq!(of("importkinds_riscv64_gcc.so", "stepped"), [] as [u64; 0]);
        assert_eq!(of("importkinds_riscv64_gcc_untyped.so", "counted"), [0x1fe8]);
        assert_eq!(of("importkinds_riscv64_gcc_untyped.so", "stepped"), [] as [u64; 0]);
    }

    /// `value@V1` and `value@V2` are two imports, each with its own word.
    #[test]
    fn a_name_two_versions_carry_selects_neither() {
        assert_eq!(of("importkinds_riscv64_gcc.so", "value"), [] as [u64; 0]);
    }
}
