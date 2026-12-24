//! Address provenance of x86 ELF indirect transfers and immediates.

use crate::context::OpId;
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;
use kuna_sleigh::loadimage::FixupCoverage;

/// How a near indirect x86 `call`/`jmp` addresses the word it transfers through.
#[derive(Debug, PartialEq, Eq)]
pub enum Operand {
    /// `[rip + disp32]`: the word at this address, which moves with the image.
    RipRelative(u64),
    /// `[disp32]` with no base register: a fixed address, whatever the load base.
    Absolute(u64),
    /// A register, or a memory word a register addresses.
    Register,
}

/// The operand of the near indirect transfer (`ff /2`, `ff /4`) at the start of
/// `bytes`, decoded at `site` past its legacy and REX prefixes.
pub fn transfer_operand(bytes: &[u8], site: u64, long_mode: bool) -> Option<Operand> {
    let prefixes = bytes
        .iter()
        .take_while(|&&b| {
            matches!(b, 0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 | 0x66 | 0xf0 | 0xf2 | 0xf3)
                || (long_mode && b & 0xf0 == 0x40)
        })
        .count();
    let [0xff, modrm, rest @ ..] = bytes.get(prefixes..)? else {
        return None;
    };
    if !matches!((modrm >> 3) & 7, 2 | 4) {
        return None;
    }
    let disp = |at: &[u8]| Some(i32::from_le_bytes(at.get(..4)?.try_into().ok()?));
    let fixed = |d: i32| if long_mode { d as i64 as u64 } else { u64::from(d as u32) };
    match (modrm >> 6, modrm & 7) {
        (0, 5) if long_mode => {
            let next = site.wrapping_add(prefixes as u64 + 6);
            Some(Operand::RipRelative(next.wrapping_add_signed(i64::from(disp(rest)?))))
        }
        (0, 5) => Some(Operand::Absolute(fixed(disp(rest)?))),
        (0, 4) if rest.first()? & 7 == 5 => Some(Operand::Absolute(fixed(disp(rest.get(1..)?)?))),
        _ => Some(Operand::Register),
    }
}

/// In a position-independent image, a fixed absolute memory word can share the
/// link-time VMA of a GOT slot, but not its run-time address. A RIP-relative
/// operand must name the slot; a register-based one (i386 PIC's GOT base) moves
/// with the image.
pub(crate) fn can_bind_import(data: &Funcdata, op: OpId, slot: &Address) -> bool {
    let arch = data.get_arch();
    if !arch.x86_dynamic_elf {
        return true;
    }
    let Some(site) = data.obank().get(op).map(|op| op.get_addr()) else {
        return false;
    };
    let Some(loader) = &arch.loader else {
        return false;
    };
    let mut bytes = [0; 15];
    if loader.borrow_mut().load_fill(&mut bytes, site).is_err() {
        return false;
    }
    match transfer_operand(&bytes, site.get_offset(), site.get_addr_size() == 8) {
        Some(Operand::RipRelative(word)) => word == slot.get_offset(),
        Some(Operand::Absolute(_)) => false,
        Some(Operand::Register) | None => true,
    }
}

/// Does `bytes` start with x86-64 `mov r32, imm32`? Its other forms can hold an
/// address in a position-independent image: `lea` computes one from the
/// instruction's own, and a 64-bit immediate can take a load-time relocation.
fn moves_imm32(bytes: &[u8]) -> bool {
    matches!(bytes, [0xb8..=0xbf, ..] | [0x40..=0x47, 0xb8..=0xbf, ..])
}

/// Mark the constant of an x86-64 `mov r32, imm32` as a plain number, so nothing
/// names it after the function or data that happens to lie there. `ops` is the
/// p-code just lifted at `at`: SLEIGH folds `lea`'s address into the same
/// constant COPY, and only the instruction tells the two apart.
///
/// Only in a 64-bit position-independent ELF whose load-time fixups are all known
/// and leave the instruction alone: the immediate then never moves with the image.
/// An i386 image can relocate the same field, so its constants stay unmarked.
pub(crate) fn mark_plain_immediate(data: &mut Funcdata, at: &Address, ops: &[OpId]) {
    if !data.get_arch().x86_dynamic_elf || at.get_addr_size() != 8 {
        return;
    }
    let constant = ops.iter().find_map(|&op| {
        let op = data.obank().get(op).filter(|op| op.code() == OpCode::CPUI_COPY)?;
        op.get_in(0).filter(|&vn| data.vbank().get(vn).is_some_and(|v| v.is_constant() && v.get_offset() != 0))
    });
    let Some((constant, loader)) = constant.zip(data.get_arch().loader.clone()) else {
        return;
    };
    let mut bytes = [0; 6];
    if loader.borrow_mut().load_fill(&mut bytes, at).is_err() || !moves_imm32(&bytes) {
        return;
    }
    let FixupCoverage::Complete(fixups) = loader.borrow().fixup_coverage() else {
        return;
    };
    let start = at.get_offset();
    if fixups.range(start..start.saturating_add(bytes.len() as u64)).next().is_none() {
        data.vbank_mut().get_mut(constant).expect("a constant just read").set_synthetic_literal(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_32_bit_immediate_move_is_a_plain_number() {
        assert!(moves_imm32(&[0xbe, 0, 0, 1, 0])); // mov $0x10000,%esi
        assert!(moves_imm32(&[0x41, 0xb8, 0, 0, 1, 0])); // mov $0x10000,%r8d
        assert!(!moves_imm32(&[0x48, 0xbe, 0, 0, 1, 0])); // movabs $0x10000,%rsi
        assert!(!moves_imm32(&[0x48, 0x8d, 0x35, 0, 0, 1])); // lea 0x10000(%rip),%rsi
    }

    #[test]
    fn transfer_operand_reads_the_addressing_mode_past_prefixes() {
        let rip = [0xff, 0x15, 0xf8, 0xff, 0xff, 0xff];
        assert_eq!(transfer_operand(&rip, 0x410002, true), Some(Operand::RipRelative(0x410000)));
        let bnd_jmp = [0xf2, 0xff, 0x25, 0xf7, 0xff, 0xff, 0xff];
        assert_eq!(transfer_operand(&bnd_jmp, 0x410002, true), Some(Operand::RipRelative(0x410000)));
        let rex_jmp = [0x48, 0xff, 0x25, 0, 0, 0, 0];
        assert_eq!(transfer_operand(&rex_jmp, 0x1000, true), Some(Operand::RipRelative(0x1007)));
        let absolute = [0xff, 0x14, 0x25, 0, 0, 0x41, 0];
        assert_eq!(transfer_operand(&absolute, 0, true), Some(Operand::Absolute(0x410000)));
        assert_eq!(transfer_operand(&rip, 0, false), Some(Operand::Absolute(0xfffffff8)));
        let got_base = [0xff, 0x93, 0xf8, 0xff, 0xff, 0xff];
        assert_eq!(transfer_operand(&got_base, 0, false), Some(Operand::Register));
        assert_eq!(transfer_operand(&[0x41, 0xff, 0xd4], 0, true), Some(Operand::Register));
        assert_eq!(transfer_operand(&[0xe8, 0, 0, 0, 0], 0, true), None);
    }
}
