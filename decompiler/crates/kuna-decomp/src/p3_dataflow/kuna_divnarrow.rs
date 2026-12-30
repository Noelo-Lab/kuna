//! Divide at the width of the operands instead of the width of the instruction.
//!
//! A hardware divide takes a dividend twice as wide as its divisor, so x86-64
//! `div r64` lifts to a 16-byte `INT_DIV`/`INT_REM` even when `xor edx,edx`
//! cleared the high half, and `idiv r64` to a 16-byte `INT_SDIV`/`INT_SREM` of
//! a `cqo` extension.  `RuleSubCommute` narrows such a division by pushing the
//! one `SUBPIECE` that reads it through both extensions.  It stops at a
//! constant dividend, at a constant divisor still under an extension wider than
//! the read, and at a quotient read twice, and the wide division then reaches
//! the output:
//!
//! ```text
//!   SUB164(ZEXT416(n) / ZEXT816(4),0)
//!   SUB168((ZEXT816(0) << 0x40 | ZEXT816(0xffffffffffffffff)) / ZEXT816(n),0)
//! ```
//!
//! This rule handles those shapes.  It shows that each operand fits in half the
//! width of the division and divides there:
//!
//! ```text
//!   zext(a) /  zext(b)  =>  zext(a /  b)      likewise %
//!   sext(a) s/ sext(b)  =>  sext(a s/ b)      likewise s%
//! ```
//!
//! The signed quotient has one exception, the most negative value divided by
//! -1, which fits the wide division and not the narrow one.  A signed division
//! is therefore narrowed when its operands rule that case out, or when it is
//! x86's `idiv` of a two-register dividend and only its low half is read: the
//! instruction itself faults there, so no run reads the quotient.

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::{self, *};

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// Operations followed below a constant operand: a `cqo` dividend is an OR of a
/// shifted extension of the high `SUBPIECE` of a sign extension.
const MAX_DEPTH: u32 = 5;
/// Copies of a result followed to its readers.
const MAX_COPIES: usize = 16;

pub struct RuleDivNarrow {
    group: String,
}

impl RuleDivNarrow {
    pub fn new(group: impl Into<String>) -> Self {
        Self { group: group.into() }
    }
}

/// The value of one operand of the division.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operand {
    Const(u128),
    Zext(VarnodeId),
    Sext(VarnodeId),
}

fn size(data: &Funcdata, vn: VarnodeId) -> i32 {
    data.vbank().get(vn).expect("divnarrow: stale varnode").get_size()
}

fn is_free(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("divnarrow: stale varnode").is_free()
}

fn constant(data: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let node = data.vbank().get(vn)?;
    node.is_constant().then(|| node.get_offset())
}

fn def(data: &Funcdata, vn: VarnodeId) -> Option<&crate::op::PcodeOp> {
    data.obank().get(data.vbank().get(vn)?.get_def()?)
}

fn wide_mask(width: i32) -> u128 {
    u128::MAX >> ((16 - width) * 8)
}

/// `value` of `width` bytes sign extended to 16.
fn sign_extended(value: u128, width: i32) -> u128 {
    let unused = (16 - width) * 8;
    (((value << unused) as i128) >> unused) as u128
}

/// The value of `vn` when it is built from constants.  Constant folding stops
/// at 8 bytes, so `(0 << 64) | 5` keeps its operations.
fn wide_constant(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<u128> {
    let width = size(data, vn);
    if let Some(value) = constant(data, vn) {
        // A wider constant carries 64 bits; bit 63 does not say whether the
        // rest is zeros or a sign.
        let exact = width <= 8 || value >> 63 == 0;
        return exact.then_some(value as u128 & wide_mask(width.min(8)));
    }
    if depth == 0 || width > 16 {
        return None;
    }
    let op = def(data, vn)?;
    let first = wide_constant(data, op.get_in(0)?, depth - 1)?;
    let second = || wide_constant(data, op.get_in(1)?, depth - 1);
    let value = match op.code() {
        CPUI_COPY | CPUI_INT_ZEXT => first,
        CPUI_INT_SEXT => sign_extended(first, size(data, op.get_in(0)?)),
        CPUI_INT_LEFT => first.checked_shl(u32::try_from(second()?).ok()?).unwrap_or(0),
        CPUI_INT_OR => first | second()?,
        CPUI_SUBPIECE => first.checked_shr(u32::try_from(second()?).ok()?.checked_mul(8)?).unwrap_or(0),
        CPUI_PIECE => (first << (size(data, op.get_in(1)?) * 8)) | second()?,
        _ => return None,
    };
    Some(value & wide_mask(width))
}

fn operand(data: &Funcdata, vn: VarnodeId) -> Option<Operand> {
    if let Some(value) = wide_constant(data, vn, MAX_DEPTH) {
        return Some(Operand::Const(value));
    }
    let op = def(data, vn)?;
    let value = op.get_in(0)?;
    if is_free(data, value) {
        return None;
    }
    match op.code() {
        CPUI_INT_ZEXT => Some(Operand::Zext(value)),
        CPUI_INT_SEXT => Some(Operand::Sext(value)),
        _ => None,
    }
}

/// Is the literal of the negative constant `low` of `half` bytes unsigned in C?
/// `-0xfffffffd` negates an `unsigned int` and is 3, and the most negative value
/// of either width has no signed literal.
fn literal_is_unsigned(low: u128, half: i32) -> bool {
    let value = sign_extended(low, half) as i128;
    value < 0 && matches!(value.unsigned_abs(), 0x8000_0000..=0xffff_ffff | 0x8000_0000_0000_0000)
}

/// Does extending the low `half` bytes of `operand` give all of it?  A constant
/// whose literal is unsigned in C is left wide: it would make the narrower
/// signed division an unsigned one.
fn fits(data: &Funcdata, operand: Operand, half: i32, signed: bool) -> bool {
    match operand {
        Operand::Const(value) if signed => {
            let low = value & wide_mask(half);
            !literal_is_unsigned(low, half) && sign_extended(value, half * 2) == sign_extended(low, half)
        }
        Operand::Const(value) => value <= wide_mask(half),
        Operand::Sext(vn) => signed && size(data, vn) <= half,
        // A zero extension that does not reach the sign bit is not negative.
        Operand::Zext(vn) if signed => size(data, vn) < half,
        Operand::Zext(vn) => size(data, vn) <= half,
    }
}

/// Can `a s/ b`, whose operands fit, be the most negative value of `half` bytes
/// divided by -1?
fn may_overflow(data: &Funcdata, a: Operand, b: Operand, half: i32) -> bool {
    let dividend = match a {
        Operand::Const(_) => false,
        Operand::Zext(vn) | Operand::Sext(vn) => size(data, vn) == half,
    };
    let divisor = match b {
        Operand::Const(value) => value & wide_mask(half) == wide_mask(half),
        Operand::Zext(_) => false,
        Operand::Sext(_) => true,
    };
    dividend && divisor
}

/// Does the instruction behind a division of `width` bytes fault when the
/// quotient needs more than half of them?  x86's `idiv` with a dividend of two
/// registers does.  A compiler may have widened the operands of any other
/// division to avoid the fault, and other targets do not fault at all.
fn faults_on_overflow(data: &Funcdata, width: i32) -> bool {
    let arch = data.get_arch();
    (arch.x64_float_lane && width == 16) || (arch.x86_32_slots && width == 8)
}

/// Is `out` read only through its low `half` bytes?
fn reads_low(data: &Funcdata, out: VarnodeId, half: i32) -> bool {
    let readers = data.vbank().get(out).expect("divnarrow: stale varnode").descend_iter();
    readers.into_iter().all(|reader| low_read(data, reader).is_some_and(|(_, read)| read <= half))
}

/// The width of the low-end `SUBPIECE` at `reader`.
fn low_read(data: &Funcdata, reader: OpId) -> Option<(VarnodeId, i32)> {
    let op = data.obank().get(reader)?;
    let out = op.get_out()?;
    (op.code() == CPUI_SUBPIECE && constant(data, op.get_in(1)?) == Some(0)).then(|| (out, size(data, out)))
}

/// Is the division read by one `SUBPIECE` that `RuleSubCommute` pushes through
/// both operands, or that `RuleSubZext` folds into the extension reading it?
fn subpiece_commutes(data: &Funcdata, out: VarnodeId, divisor_vn: VarnodeId, a: Operand, b: Operand, signed: bool) -> bool {
    let Some((read, width)) = data.lone_descend(out).and_then(|reader| low_read(data, reader)) else {
        return false;
    };
    let extension = if signed { CPUI_INT_SEXT } else { CPUI_INT_ZEXT };
    let extended = |operand| match operand {
        Operand::Zext(vn) if !signed => Some(size(data, vn)),
        Operand::Sext(vn) if signed => Some(size(data, vn)),
        _ => None,
    };
    let Some(dividend) = extended(a) else { return false };
    let commutes = match b {
        Operand::Const(value) if constant(data, divisor_vn).is_some() => {
            let small = if signed { sign_extended(value, size(data, out)) } else { value };
            let back = if signed { sign_extended(value, width) } else { value & wide_mask(width) };
            dividend <= width && small == back
        }
        Operand::Const(_) => def(data, divisor_vn)
            .filter(|op| op.code() == extension)
            .and_then(|op| op.get_in(0))
            .is_some_and(|value| dividend.max(size(data, value)) <= width),
        _ => extended(b).is_some_and(|divisor| dividend == divisor || dividend.max(divisor) <= width),
    };
    commutes
        || data.lone_descend(read).and_then(|next| data.obank().get(next)).is_some_and(|next| {
            next.code() == CPUI_INT_ZEXT && next.get_out().is_some_and(|whole| size(data, whole) == size(data, out))
        })
}

/// Does arithmetic take the result at its full width, directly or through
/// copies?  A narrower division then only moves the extension behind it, and can
/// hide it from a rule that has yet to fold both: `RuleModOpt` makes `x % c` of
/// `x - (x / c) * c`, whose product may still be a shift and a difference, and a
/// long division shifts each remainder into the high half of the next dividend.
/// That shift also counts behind the register the remainder goes through, except
/// at 16 bytes, which print as two assembled halves and not as a shift.
fn continues_wide(data: &Funcdata, out: VarnodeId, half: i32) -> bool {
    let high = Some(half as u64 * 8);
    // A value, and whether it is the low half of the result.
    let mut values = vec![(out, false)];
    let mut next = 0;
    while let Some(&(vn, low)) = values.get(next) {
        next += 1;
        let Some(value) = data.vbank().get(vn) else { continue };
        for op in value.descend_iter().filter_map(|reader| data.obank().get(reader)) {
            let operand = op.get_in(1).and_then(|vn| constant(data, vn));
            let low = match op.code() {
                CPUI_INT_LEFT if !low || operand == high => return true,
                CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_MULT | CPUI_INT_2COMP if !low => return true,
                CPUI_COPY => low,
                CPUI_INT_ZEXT if half == 4 => low,
                CPUI_PIECE if half == 4 && op.get_in(1) == Some(vn) => low,
                CPUI_SUBPIECE if half == 4 && operand == Some(0) => true,
                CPUI_INT_AND if half == 4 && operand == Some(calc_mask(half)) => true,
                _ => continue,
            };
            if let Some(copy) = op.get_out().filter(|&copy| values.len() < MAX_COPIES && values.iter().all(|v| v.0 != copy)) {
                values.push((copy, low));
            }
        }
    }
    false
}

fn insert_before(
    data: &mut Funcdata,
    before: OpId,
    code: OpCode,
    width: i32,
    inputs: &[VarnodeId],
) -> VarnodeId {
    let address = data.obank().get(before).expect("divnarrow: stale op").get_addr().clone();
    let op = data.new_op(inputs.len() as i32, address);
    data.op_set_opcode(op, crate::typeop::seam_type_op_for(code));
    let out = data.new_unique_out_unlaned(width, op).expect("divnarrow: output");
    data.op_set_all_input(op, inputs).expect("divnarrow: inputs");
    data.op_insert_before(op, before);
    out
}

/// The low `half` bytes of `operand` as a varnode readable at `before`.
fn materialize(data: &mut Funcdata, before: OpId, operand: Operand, half: i32) -> VarnodeId {
    let (vn, code) = match operand {
        Operand::Const(value) => return data.new_constant(half, value as u64 & calc_mask(half)),
        Operand::Zext(vn) => (vn, CPUI_INT_ZEXT),
        Operand::Sext(vn) => (vn, CPUI_INT_SEXT),
    };
    if size(data, vn) == half {
        vn
    } else {
        insert_before(data, before, code, half, &[vn])
    }
}

impl Rule for RuleDivNarrow {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![CPUI_INT_DIV, CPUI_INT_REM, CPUI_INT_SDIV, CPUI_INT_SREM]
    }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups
            .contains(&self.group)
            .then(|| Box::new(Self::new(self.group.clone())) as Box<dyn Rule>)
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        let Some(division) = data.obank().get(op) else { return 0 };
        let (Some(dividend), Some(divisor), Some(out)) =
            (division.get_in(0), division.get_in(1), division.get_out())
        else {
            return 0;
        };
        let code = division.code();
        let width = size(data, out);
        // A reader of a few bytes can have cut the 16-byte division, to 12 say.
        if !matches!(width, 8..=16) || size(data, dividend) != width || size(data, divisor) != width {
            return 0;
        }
        let half = if width == 8 { 4 } else { 8 };
        let signed = matches!(code, CPUI_INT_SDIV | CPUI_INT_SREM);
        let Some(a) = operand(data, dividend).filter(|&a| fits(data, a, half, signed)) else { return 0 };
        let Some(b) = operand(data, divisor).filter(|&b| fits(data, b, half, signed)) else { return 0 };
        // Constant folding owns a division of two constants it can hold.
        if width <= 8 && matches!((a, b), (Operand::Const(_), Operand::Const(_))) {
            return 0;
        }
        if subpiece_commutes(data, out, divisor, a, b, signed) || continues_wide(data, out, half) {
            return 0;
        }
        if signed && may_overflow(data, a, b, half) && !(faults_on_overflow(data, width) && reads_low(data, out, half)) {
            return 0;
        }
        let a = materialize(data, op, a, half);
        let b = materialize(data, op, b, half);
        let narrow = insert_before(data, op, code, half, &[a, b]);
        data.op_set_all_input(op, &[narrow]).expect("divnarrow: inputs");
        let extend = if signed { CPUI_INT_SEXT } else { CPUI_INT_ZEXT };
        data.op_set_opcode(op, crate::typeop::seam_type_op_for(extend));
        1
    }
}

#[cfg(test)]
mod tests;
