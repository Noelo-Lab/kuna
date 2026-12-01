//! Undefined call-target bindings from dynamic ELF relocations.
use std::collections::HashSet;

use object::{
    elf, Architecture, Object, ObjectSymbol, ObjectSymbolTable, RelocationFlags, RelocationTarget,
    SymbolKind,
};

/// The function pointer relocations handled by the PLT decoders.
pub(crate) fn pointer_relocation(arch: Architecture, kind: u32) -> bool {
    match arch {
        Architecture::X86_64_X32 => pointer_relocation(Architecture::X86_64, kind),
        Architecture::PowerPc => kind == elf::R_PPC_JMP_SLOT,
        Architecture::PowerPc64 => kind == elf::R_PPC64_JMP_SLOT,
        Architecture::Riscv32 | Architecture::Riscv64 => kind == elf::R_RISCV_JUMP_SLOT,
        Architecture::Sparc | Architecture::Sparc32Plus | Architecture::Sparc64 => {
            kind == elf::R_SPARC_JMP_SLOT
        }
        _ => crate::loader::kuna_dynrelocs::reloc_triple(arch)
            .is_some_and(|(_, glob, jump)| kind == glob || kind == jump),
    }
}

pub(crate) fn exported_function(info: u8, other: u8) -> bool {
    info & 15 == elf::STT_FUNC
        && matches!(info >> 4, elf::STB_GLOBAL | elf::STB_WEAK)
        && matches!(other & 3, elf::STV_DEFAULT | elf::STV_PROTECTED)
}

/// Relocated pointer slots bound unambiguously to an undefined function.
pub(crate) fn slots(file: &object::File) -> HashSet<u64> {
    let mut slots = HashSet::new();
    let (Some(symbols), Some(relocs)) = (file.dynamic_symbol_table(), file.dynamic_relocations())
    else {
        return slots;
    };
    let mut seen = HashSet::new();
    for (slot, reloc) in relocs {
        if !seen.insert(slot) {
            slots.remove(&slot);
            continue;
        }
        let RelocationFlags::Elf { r_type } = reloc.flags() else {
            continue;
        };
        if !pointer_relocation(file.architecture(), r_type) || reloc.addend() != 0 {
            continue;
        }
        let RelocationTarget::Symbol(index) = reloc.target() else {
            continue;
        };
        if symbols.symbol_by_index(index).is_ok_and(|s| {
            s.is_undefined() && matches!(s.kind(), SymbolKind::Text | SymbolKind::Unknown)
        }) {
            slots.insert(slot);
        }
    }
    slots
}
