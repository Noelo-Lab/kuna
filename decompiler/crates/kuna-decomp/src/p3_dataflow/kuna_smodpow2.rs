//! Signed remainder by a power of two whose negative-operand arm is a
//! conditional negate.  gcc for ARM computes `x % 2^n` as `t = -x; r = x & m;
//! t &= m; if (t >= 0) r = -t;` with `m = 2^n - 1` (`rsbs r3,r0,#0; and
//! r0,r0,#m; and r3,r3,#m; it pl; rsbpl r0,r3,#0`), so the remainder is a
//! MULTIEQUAL of `x & m` and `-((-x) & m)` at the join of a branch on the sign
//! of `x` or `-x`.  [`RuleSignModBranch`] turns that MULTIEQUAL into
//! `INT_SREM(x, 2^n)`; the negate, the masks and the branch then fall to
//! dead-code and empty-block removal.
//!
//! When the masks work on the low bytes of a wider `x` (a `char` or `short`
//! remainder of an `int` sum), the join becomes those low bytes of the wide
//! remainder: truncation commutes with the mask and the negation.
//!
//! The rewrite is exact: `x & m` is the remainder for every `x >= 0`, and
//! `-((-x) & m)` for every `x <= 0`, the minimum included (both arms are 0
//! there, as `x % 2^n` is, while `n < 8 * size - 1`).  So any branch that takes
//! the `&` arm when `x > 0` and the negate arm when `x < 0` computes the
//! remainder, whichever way it decides `0` and the minimum.

use kuna_base::address::calc_mask;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use super::kuna_sdivpow2::{constant, deciding_edge, def_op, input, same, size};
use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// `vn` as `-a`: `INT_2COMP(a)` or `a * -1`.
fn negated(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    let op = data.vbank().get(vn)?.get_def()?;
    let o = data.obank().get(op)?;
    match o.code() {
        OpCode::CPUI_INT_2COMP => o.get_in(0),
        OpCode::CPUI_INT_MULT => {
            let a = o.get_in(0)?;
            (constant(data, o.get_in(1)?) == Some(calc_mask(size(data, vn)))).then_some(a)
        }
        _ => None,
    }
}

/// `vn` as `a & m` with `m = 2^n - 1`, `1 <= n <= 8 * size - 2`: `(a, n)`.
fn low_mask(data: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, u32)> {
    let and = def_op(data, vn, OpCode::CPUI_INT_AND)?;
    let (a, b) = (input(data, and, 0)?, input(data, and, 1)?);
    let (a, m) = match (constant(data, a), constant(data, b)) {
        (None, Some(m)) => (a, m),
        (Some(m), None) => (b, m),
        _ => return None,
    };
    let n = m.trailing_ones();
    (m != 0 && m & m.wrapping_add(1) == 0 && n <= 8 * size(data, vn) as u32 - 2).then_some((a, n))
}

/// `vn` without a truncation to its low bytes: `a` for `SUBPIECE(a, 0)`.
fn untruncated(data: &Funcdata, vn: VarnodeId) -> VarnodeId {
    def_op(data, vn, OpCode::CPUI_SUBPIECE)
        .filter(|&op| input(data, op, 1).and_then(|k| constant(data, k)) == Some(0))
        .and_then(|op| input(data, op, 0))
        .unwrap_or(vn)
}

/// The value the boolean `cond` tests the sign of, and whether `cond` is true
/// on its negative side (`s < 0`, `s <= 0`) rather than its positive one
/// (`s > 0`, `s >= 0`).
fn sign_test(data: &Funcdata, cond: VarnodeId) -> Option<(VarnodeId, bool)> {
    let op = data.vbank().get(cond)?.get_def()?;
    let o = data.obank().get(op)?;
    let a = o.get_in(0)?;
    if o.code() == OpCode::CPUI_BOOL_NEGATE {
        return sign_test(data, a).map(|(s, negative)| (s, !negative));
    }
    let b = o.get_in(1)?;
    let (ka, kb) = (constant(data, a), constant(data, b));
    let minus_one = |k: Option<u64>, s: VarnodeId| k == Some(calc_mask(size(data, s)));
    match o.code() {
        // s < 0, s < 1, 0 < s, -1 < s
        OpCode::CPUI_INT_SLESS if ka.is_none() && matches!(kb, Some(0 | 1)) => Some((a, true)),
        OpCode::CPUI_INT_SLESS if kb.is_none() && (ka == Some(0) || minus_one(ka, b)) => Some((b, false)),
        // s <= 0, s <= -1, 0 <= s, 1 <= s
        OpCode::CPUI_INT_SLESSEQUAL if ka.is_none() && (kb == Some(0) || minus_one(kb, a)) => Some((a, true)),
        OpCode::CPUI_INT_SLESSEQUAL if kb.is_none() && matches!(ka, Some(0 | 1)) => Some((b, false)),
        _ => None,
    }
}

/// The dividend `x` and power `n` when the two-input MULTIEQUAL `phi` is
/// `x & m` on one edge of a sign branch and `-((-x) & m)` on the other, the
/// negate's edge taken when `x < 0`, or the same of the low bytes of `x` and
/// `-x`.  `x` is the operand the branch's test reads (directly or under its
/// negation), so it reaches the join.
fn remainder(data: &Funcdata, phi: OpId) -> Option<(VarnodeId, u32)> {
    let p = data.obank().get(phi)?;
    if p.num_input() != 2 {
        return None;
    }
    let ins = [p.get_in(0)?, p.get_in(1)?];
    // Cheap reject first: one input a mask, the other a negation.
    let code = |vn: VarnodeId| data.vbank().get(vn)?.get_def().and_then(|op| Some(data.obank().get(op)?.code()));
    let is_neg = |c: Option<OpCode>| matches!(c, Some(OpCode::CPUI_INT_2COMP | OpCode::CPUI_INT_MULT));
    let (c0, c1) = (code(ins[0]), code(ins[1]));
    let and = Some(OpCode::CPUI_INT_AND);
    if !(c0 == and && is_neg(c1) || is_neg(c0) && c1 == and) {
        return None;
    }
    let join = p.get_parent()?;
    let sz = size(data, ins[0]);
    if !(1..=8).contains(&sz) || size(data, ins[1]) != sz || p.get_out().map(|o| size(data, o)) != Some(sz) {
        return None;
    }
    // Which slot is the plain `x & m`, which the negated `-(t & m)`.
    let (and_slot, (xa, n), (t, nt)) = if let (Some(a), Some(nb)) = (low_mask(data, ins[0]), negated(data, ins[1])) {
        (0, a, low_mask(data, nb)?)
    } else {
        let nb = negated(data, ins[0])?;
        (1, low_mask(data, ins[1])?, low_mask(data, nb)?)
    };
    // The masks may read the low bytes of a wider `x` and `-x`.
    let (xa, t) = (untruncated(data, xa), untruncated(data, t));
    let wide = size(data, xa);
    if n != nt || size(data, t) != wide || wide > 8 || n > 8 * wide as u32 - 2 {
        return None;
    }
    let (branch, and_edge) = deciding_edge(data, join, and_slot)?;
    let (branch_neg, neg_edge) = deciding_edge(data, join, 1 - and_slot)?;
    if branch != branch_neg || and_edge == neg_edge {
        return None;
    }
    let cb = data.obank().get(data.bb_op_tail(branch)?)?;
    if cb.code() != OpCode::CPUI_CBRANCH {
        return None;
    }
    let (subject, negative_side) = sign_test(data, cb.get_in(1)?)?;
    // The test reads `x` itself, or `-x`, whose negative side is `x`'s positive one.
    let (x, x_negative_when_true) = match negated(data, subject) {
        Some(x) if same(data, x, xa) => (x, !negative_side),
        _ if same(data, subject, xa) => (subject, negative_side),
        _ => return None,
    };
    if size(data, x) != wide || data.vbank().get(x).is_none_or(|v| v.is_free()) {
        return None;
    }
    // The negated arm masks `-x`: `subject` itself, or another negation of `x`.
    if !(same(data, t, subject) && subject != x || negated(data, t).is_some_and(|y| same(data, y, x))) {
        return None;
    }
    let true_edge = if cb.is_boolean_flip() { 0 } else { 1 };
    let x_negative_edge = if x_negative_when_true { true_edge } else { 1 - true_edge };
    (neg_edge == x_negative_edge).then_some((x, n))
}

/// Rule `RuleSignModBranch` (name "signmodbranch"): a MULTIEQUAL that is
/// `x % 2^n` computed by a conditional negate becomes `INT_SREM(x, 2^n)`, or
/// its low bytes when the MULTIEQUAL is narrower than `x`.
pub struct RuleSignModBranch;

impl Rule for RuleSignModBranch {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_MULTIEQUAL]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        grouplist.contains("analysis").then(|| Box::new(RuleSignModBranch) as Box<dyn Rule>)
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let Some((x, n)) = remainder(data, op) else { return 0 };
        let Some(bb) = data.obank().get(op).and_then(|o| o.get_parent()) else { return 0 };
        let sz = size(data, x);
        let out_size = data.obank().get(op).and_then(|o| o.get_out()).map_or(sz, |o| size(data, o));
        data.op_uninsert(op);
        if out_size == sz {
            data.op_set_opcode_code(op, OpCode::CPUI_INT_SREM);
            data.op_insert_begin(op, bb);
            data.op_set_input(op, x, 0).expect("signmodbranch: dividend");
            let d = data.new_constant(sz, 1u64 << n);
            data.op_set_input(op, d, 1).expect("signmodbranch: divisor");
            return 1;
        }
        // The join keeps its low bytes of the wide remainder.
        data.op_set_opcode_code(op, OpCode::CPUI_SUBPIECE);
        data.op_insert_begin(op, bb);
        let addr = data.obank().get(op).expect("signmodbranch: op").get_addr().clone();
        let rem = data.new_op(2, addr);
        data.op_set_opcode_code(rem, OpCode::CPUI_INT_SREM);
        let r = data.new_unique_out(sz, rem).expect("signmodbranch: remainder");
        data.op_set_input(rem, x, 0).expect("signmodbranch: dividend");
        let d = data.new_constant(sz, 1u64 << n);
        data.op_set_input(rem, d, 1).expect("signmodbranch: divisor");
        data.op_insert_before(rem, op);
        data.op_set_input(op, r, 0).expect("signmodbranch: low bytes");
        let zero = data.new_constant(4, 0);
        data.op_set_input(op, zero, 1).expect("signmodbranch: offset");
        1
    }
}

#[cfg(test)]
#[path = "kuna_smodpow2/tests.rs"]
mod tests;
