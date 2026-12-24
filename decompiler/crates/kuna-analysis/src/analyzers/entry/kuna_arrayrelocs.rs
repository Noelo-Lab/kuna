//! (kuna) An init or fini array element as the dynamic loader leaves it.
//!
//! [`super::read_pointer_table`] read each element from the bytes the file
//! stores. In a position-independent image the loader computes it instead:
//! the element carries a relative relocation whose addend is the function's
//! address. GNU ld also stores that address in the word on x86-64 and AArch64;
//! LLD leaves the word zero, as GNU ld does on PowerPC32 and RISC-V, so the
//! constructors and destructors of such an image were dropped as null pointers
//! and never seeded or named.
//!
//! [`relocated`] takes the addend where one relative relocation that states
//! it covers exactly the element, on x86-64, AArch64, RISC-V and PowerPC32.
//! Every other element keeps its stored word: one with no relocation, one a
//! symbolic relocation fills, and every element on a machine not named here,
//! whether its relocations leave the addend in the word (ARM, i386, MIPS) or
//! state it (SPARC, s390x, LoongArch, the ILP32 ABIs). PowerPC64 has its own
//! reader (`loader::elfv1::relocated_words`).

use object::read::Object;
use object::{elf, Architecture, RelocationFlags, RelocationTarget};
use std::collections::HashMap;

/// The machine's relative relocation, where its relocations state their addend.
fn relative_type(file: &object::File) -> Option<u32> {
    Some(match file.architecture() {
        Architecture::X86_64 => elf::R_X86_64_RELATIVE,
        Architecture::Aarch64 => elf::R_AARCH64_RELATIVE,
        Architecture::Riscv64 | Architecture::Riscv32 => elf::R_RISCV_RELATIVE,
        Architecture::PowerPc => elf::R_PPC_RELATIVE,
        _ => return None,
    })
}

/// The `width`-byte elements at `begin`, each replaced by the addend of the
/// relative relocation on it when that is the only relocation there: a slot
/// two relocations start in keeps its stored word.
pub(super) fn relocated(file: &object::File, begin: u64, width: usize, mut stored: Vec<u64>) -> Vec<u64> {
    let Some(relative) = relative_type(file) else { return stored };
    let end = begin.saturating_add((width * stored.len()) as u64);
    let mut addends: HashMap<u64, Option<u64>> = HashMap::new();
    for (slot, reloc) in file.dynamic_relocations().into_iter().flatten() {
        if slot < begin || slot >= end {
            continue;
        }
        let addend = (reloc.flags() == RelocationFlags::Elf { r_type: relative }
            && !reloc.has_implicit_addend()
            && matches!(reloc.target(), RelocationTarget::Absolute))
        .then_some(reloc.addend() as u64);
        addends.entry(slot).and_modify(|seen| *seen = None).or_insert(addend);
    }
    let mask = if width >= 8 { u64::MAX } else { (1u64 << (8 * width)) - 1 };
    for (i, word) in stored.iter_mut().enumerate() {
        let slot = begin.wrapping_add((i * width) as u64);
        if let Some(&Some(addend)) = addends.get(&slot) {
            *word = addend & mask;
        }
    }
    stored
}
