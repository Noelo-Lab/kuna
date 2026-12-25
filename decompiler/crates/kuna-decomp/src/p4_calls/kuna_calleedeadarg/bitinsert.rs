//! (kuna `calleedeadarg`) A register a callee fills piece by piece.
//!
//! gcc -O0 returns a struct of two floats on AArch64 through `x0`: `bfxil x0,
//! x1, #0, #32` puts one in its low half and `bfi x0, x1, #32, #32` the other
//! in its high half. Each instruction reads the whole register and gives back
//! the half it keeps, so the callee entry walk saw box2d's `b2Sub` read the
//! `x0` its callers had left there. Where the pieces that follow replace every
//! bit the first one kept, the register is only written ([`fills`]).

use super::{EntryEmit, RawOp};
use kuna_base::address::{calc_mask, Address};
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

/// How many instructions after the first piece the others may take.
const MAX_SPAN: usize = 8;

/// An instruction whose one register result keeps some whole bytes of the
/// register it goes to and depends on nothing else of it.
struct Piece {
    reg: VarnodeData,
    /// The register-space offsets of the bytes kept.
    kept: Vec<u64>,
}

/// What a temporary holds of the register's old value: bits still in their
/// place, bits it otherwise depends on, and bits that are zero.
#[derive(Clone, Copy, Default)]
struct Bits {
    kept: u64,
    mixed: u64,
    zero: u64,
    value: Option<u64>,
}

impl Bits {
    fn constant(value: u64) -> Bits {
        Bits { zero: !value, value: Some(value), ..Bits::default() }
    }
    fn old(&self) -> u64 {
        self.kept | self.mixed
    }
}

/// Do the instructions from `at` on, the one in `emit` of `len` bytes first,
/// replace a whole register piece by piece? The register, where `emit` keeps
/// some of it and what follows reads none of that before replacing it.
pub(super) fn fills<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    emit: &EntryEmit,
    at: &Address,
    len: int4,
    reg_idx: int4,
) -> Option<VarnodeData> {
    let first = piece(emit, reg_idx)?;
    let mut kept = first.kept;
    let mut at = at + len as i64;
    for _ in 0..MAX_SPAN {
        let mut next = EntryEmit::default();
        let len = tr.one_instruction(&mut next, &at).ok().filter(|&n| n > 0)?;
        if next.internal_flow || next.ops.iter().any(|o| leaves(o.opc)) {
            return None;
        }
        match piece(&next, reg_idx).filter(|p| p.reg.offset == first.reg.offset && p.reg.size == first.reg.size) {
            Some(p) => kept.retain(|b| p.kept.contains(b)),
            None => {
                let holds = |v: &VarnodeData, b: &u64| in_space(v, reg_idx) && (v.offset..v.offset + v.size as u64).contains(b);
                if next.ops.iter().flat_map(|o| &o.ins).any(|v| kept.iter().any(|b| holds(v, b))) {
                    return None;
                }
                kept.retain(|b| !next.ops.iter().filter_map(|o| o.out.as_ref()).any(|v| holds(v, b)));
            }
        }
        if kept.is_empty() {
            return Some(first.reg);
        }
        at = &at + len as i64;
    }
    None
}

/// Make the instruction in `emit` read nothing of `reg`: a zero stands for it.
pub(super) fn forget(emit: &mut EntryEmit, reg: &VarnodeData, reg_idx: int4) {
    let constant = emit.ops.iter().flat_map(|o| &o.ins).find(|v| is_constant(v)).and_then(|v| v.space.clone());
    for v in emit.ops.iter_mut().flat_map(|o| &mut o.ins) {
        if overlaps(v, reg, reg_idx) {
            *v = VarnodeData { space: constant.clone(), offset: 0, size: v.size };
        }
    }
}

fn leaves(opc: OpCode) -> bool {
    matches!(
        opc,
        OpCode::CPUI_BRANCH
            | OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_RETURN
    )
}

fn in_space(v: &VarnodeData, idx: int4) -> bool {
    v.space.as_ref().is_some_and(|s| s.get_index() == idx)
}

fn is_constant(v: &VarnodeData) -> bool {
    v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
}

fn overlaps(v: &VarnodeData, reg: &VarnodeData, reg_idx: int4) -> bool {
    in_space(v, reg_idx) && v.offset < reg.offset + reg.size as u64 && reg.offset < v.offset + v.size as u64
}

/// The [`Piece`] the instruction in `emit` is, if it is one.
fn piece(emit: &EntryEmit, reg_idx: int4) -> Option<Piece> {
    let mut written = emit.ops.iter().filter_map(|o| o.out.as_ref()).filter(|v| in_space(v, reg_idx));
    let reg = written.next().filter(|r| r.size <= 8)?.clone();
    if written.next().is_some()
        || emit.internal_flow
        || emit.ops.iter().any(|o| leaves(o.opc) || matches!(o.opc, OpCode::CPUI_LOAD | OpCode::CPUI_STORE))
        || !emit.ops.iter().flat_map(|o| &o.ins).any(|v| overlaps(v, &reg, reg_idx))
    {
        return None;
    }
    let big_endian = reg.space.as_ref().is_some_and(|s| s.is_big_endian());
    let mut temps: Vec<(VarnodeData, Bits)> = Vec::new();
    for op in &emit.ops {
        let out = op.out.as_ref()?;
        let bits = result(op, |v| read(v, &reg, reg_idx, big_endian, &temps));
        if in_space(out, reg_idx) {
            if bits.mixed != 0 {
                return None;
            }
            let mut kept = Vec::new();
            for k in 0..reg.size as u64 {
                match bits.kept >> (8 * k) & 0xff {
                    0 => {}
                    0xff => kept.push(if big_endian { reg.offset + reg.size as u64 - 1 - k } else { reg.offset + k }),
                    _ => return None,
                }
            }
            return (!kept.is_empty() && kept.len() < reg.size as usize).then_some(Piece { reg, kept });
        }
        temps.push((out.clone(), bits));
    }
    None
}

/// What the operand `v` holds of `reg`.
fn read(v: &VarnodeData, reg: &VarnodeData, reg_idx: int4, big_endian: bool, temps: &[(VarnodeData, Bits)]) -> Bits {
    let mask = calc_mask(v.size as int4);
    if is_constant(v) {
        return Bits::constant(v.offset & mask);
    }
    if overlaps(v, reg, reg_idx) {
        let (low, reg_low) = if big_endian {
            (v.offset + v.size as u64, reg.offset + reg.size as u64)
        } else {
            (v.offset, reg.offset)
        };
        let in_place = low == reg_low && v.size <= reg.size;
        return if in_place { Bits { kept: mask, ..Bits::default() } } else { Bits { mixed: mask, ..Bits::default() } };
    }
    if in_space(v, reg_idx) {
        return Bits::default();
    }
    let same = |t: &VarnodeData| {
        t.offset == v.offset && t.size == v.size && t.space.as_ref().map(|s| s.get_index()) == v.space.as_ref().map(|s| s.get_index())
    };
    match temps.iter().rev().find(|(t, _)| same(t)) {
        Some((_, bits)) => *bits,
        // A part of a temporary, or memory.
        None => Bits { mixed: mask, ..Bits::default() },
    }
}

/// What the result of `op` holds, from what its operands do.
fn result(op: &RawOp, read: impl Fn(&VarnodeData) -> Bits) -> Bits {
    let mask = op.out.as_ref().map_or(0, |o| calc_mask(o.size as int4));
    let ins: Vec<Bits> = op.ins.iter().map(read).collect();
    let bits = match (op.opc, ins.as_slice()) {
        (OpCode::CPUI_COPY, [a]) => *a,
        (OpCode::CPUI_INT_ZEXT, [a]) => {
            let above = !calc_mask(op.ins[0].size as int4);
            Bits { zero: a.zero | above, ..*a }
        }
        (OpCode::CPUI_INT_NEGATE, [Bits { value: Some(a), .. }]) => Bits::constant(!a & mask),
        (OpCode::CPUI_INT_ADD, [Bits { value: Some(a), .. }, Bits { value: Some(b), .. }]) => {
            Bits::constant(a.wrapping_add(*b) & mask)
        }
        (OpCode::CPUI_INT_SUB, [Bits { value: Some(a), .. }, Bits { value: Some(b), .. }]) => {
            Bits::constant(a.wrapping_sub(*b) & mask)
        }
        (OpCode::CPUI_INT_RIGHT, [Bits { value: Some(a), .. }, Bits { value: Some(b), .. }]) => {
            Bits::constant(if *b < 64 { a >> b } else { 0 })
        }
        (OpCode::CPUI_INT_LEFT, [Bits { value: Some(a), .. }, Bits { value: Some(b), .. }]) => {
            Bits::constant(if *b < 64 { (a << b) & mask } else { 0 })
        }
        (OpCode::CPUI_INT_AND, [a, b]) => {
            let zero = a.zero | b.zero;
            match (a.value, b.value) {
                (Some(x), Some(y)) => Bits::constant(x & y),
                (_, Some(_)) => Bits { kept: a.kept & !zero, mixed: a.mixed & !zero, zero, value: None },
                (Some(_), _) => Bits { kept: b.kept & !zero, mixed: b.mixed & !zero, zero, value: None },
                _ => Bits { kept: 0, mixed: (a.old() | b.old()) & !zero, zero, value: None },
            }
        }
        (OpCode::CPUI_INT_OR, [a, b]) => {
            let kept = (a.kept & b.zero) | (b.kept & a.zero);
            Bits { kept, mixed: (a.old() | b.old()) & !kept, zero: a.zero & b.zero, value: None }
        }
        (_, ins) => Bits { mixed: if ins.iter().any(|b| b.old() != 0) { mask } else { 0 }, ..Bits::default() },
    };
    Bits { kept: bits.kept & mask, mixed: bits.mixed & mask, ..bits }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::AddrSpace;
    use std::rc::Rc;

    const REG: int4 = 3;

    fn space(kind: spacetype, idx: int4) -> Rc<AddrSpace> {
        Rc::new(AddrSpace::new(kind, "s", false, 8, 1, idx, 0, 1, 1))
    }
    fn reg(offset: u64, size: u32) -> VarnodeData {
        VarnodeData { space: Some(space(spacetype::IPTR_PROCESSOR, REG)), offset, size }
    }
    fn tmp(offset: u64) -> VarnodeData {
        VarnodeData { space: Some(space(spacetype::IPTR_INTERNAL, 5)), offset, size: 8 }
    }
    fn con(offset: u64) -> VarnodeData {
        VarnodeData { space: Some(space(spacetype::IPTR_CONSTANT, 0)), offset, size: 8 }
    }
    fn op(opc: OpCode, out: VarnodeData, ins: Vec<VarnodeData>) -> RawOp {
        RawOp { opc, out: Some(out), ins }
    }
    /// `reg(8) = (reg(8) & ~mask) | (reg(16) & mask)`, as `bfxil` lifts.
    fn insert(mask: u64, source: VarnodeData) -> EntryEmit {
        let ops = vec![
            op(OpCode::CPUI_COPY, tmp(0), vec![reg(8, 8)]),
            op(OpCode::CPUI_INT_NEGATE, tmp(8), vec![con(mask)]),
            op(OpCode::CPUI_INT_AND, tmp(16), vec![source, con(mask)]),
            op(OpCode::CPUI_INT_AND, tmp(24), vec![tmp(0), tmp(8)]),
            op(OpCode::CPUI_INT_OR, reg(8, 8), vec![tmp(24), tmp(16)]),
        ];
        EntryEmit { ops, internal_flow: false }
    }

    #[test]
    fn an_insertion_keeps_the_bytes_its_mask_leaves() {
        let low = piece(&insert(0xffff_ffff, reg(16, 8)), REG).expect("bfxil x0, x1, #0, #32");
        assert_eq!(low.kept, vec![12, 13, 14, 15]);
        let high = piece(&insert(0xffff_ffff_0000_0000, reg(16, 8)), REG).expect("bfi x0, x1, #32, #32");
        assert_eq!(high.kept, vec![8, 9, 10, 11]);
        assert!(piece(&insert(0xffff_fff0, reg(16, 8)), REG).is_none(), "a byte kept in part");
        assert!(piece(&insert(0xffff_ffff, reg(8, 8)), REG).is_none(), "x0 into itself replaces nothing");
    }

    #[test]
    fn a_register_that_reaches_its_result_otherwise_is_read() {
        let shifted = |source: VarnodeData| {
            let mut emit = insert(0xffff_ffff, tmp(32));
            emit.ops.insert(0, op(OpCode::CPUI_INT_RIGHT, tmp(32), vec![source, con(32)]));
            emit
        };
        assert!(piece(&shifted(reg(16, 8)), REG).is_some(), "bfxil x0, x1, #32, #32");
        assert!(piece(&shifted(reg(8, 8)), REG).is_none(), "bfxil x0, x0, #32, #32");
        let add = EntryEmit {
            ops: vec![op(OpCode::CPUI_INT_ADD, reg(8, 8), vec![reg(8, 8), con(1)])],
            internal_flow: false,
        };
        assert!(piece(&add, REG).is_none(), "add x0, x0, #1");
    }

    #[test]
    fn a_forgotten_register_is_read_no_more() {
        let mut emit = insert(0xffff_ffff, reg(16, 8));
        forget(&mut emit, &reg(8, 8), REG);
        let reads: Vec<u64> = emit.ops.iter().flat_map(|o| &o.ins).filter(|v| in_space(v, REG)).map(|v| v.offset).collect();
        assert_eq!(reads, vec![16], "x1 is still read");
        assert!(emit.ops.last().is_some_and(|o| o.out.as_ref().is_some_and(|v| v.offset == 8)), "x0 is still written");
    }
}
