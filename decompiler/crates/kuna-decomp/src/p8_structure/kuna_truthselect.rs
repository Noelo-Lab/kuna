//! (kuna `iteregion auto`) Print a flag's choice between two values as a select
//! in an optimized function.
//!
//! An optimizing compiler lowers `v = flag ? X : Y;` to a load of `Y`, the
//! test and a conditional move of `X`, which lifts to a copy of `Y` as the last
//! statement before the branch and a one-statement clause copying `X` to the
//! same variable:
//!
//! ```c
//! v = "cancel";          // printed as  v = (!a0) ? "request" : "cancel";
//! if (!a0)
//!   v = "request";
//! ```
//!
//! Authors write clamps and conditional updates with an `if`, and those lower
//! to the same shape, so [`matched`] prints the select only for the two classes
//! the source mostly wrote as one: the test is the truth of one variable (`v`,
//! `!v`, `v != 0`, `v == 0`), or both values are constants that the test does
//! not compare against.  Each value is a constant or a variable, the test reads
//! neither the assigned variable nor anything with a side effect, so evaluating
//! one value after the test computes what the two statements did.  Unoptimized
//! functions keep the decision [`crate::p8_structure::kuna_o0select`] records.

use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_iteregion::{leaf_bblock, printed_ops, IteAssignMatch};

/// How many operators deep the test's expression is read.
const TEST_DEPTH: u32 = 16;

/// What a value of the select is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Value {
    /// A number, character, string or data address, and its size.
    Constant(u64, int4),
    /// A variable read by name.
    Variable(VarnodeId),
}

/// The select an `if` without an `else` prints as, if it is one: `true_op` is
/// the clause's assignment, and the condition leaf's last statement before the
/// `CBRANCH` assigns the same variable the other value.
pub(crate) fn matched(
    fd: &Funcdata,
    cond_block: BlockId,
    cbranch: OpId,
    true_clause: BlockId,
) -> Option<IteAssignMatch> {
    if !fd.get_arch().iteregion_record || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(fd) {
        return None;
    }
    let (true_op, x) = assignment(fd, single(fd, true_clause)?)?;
    let cond_bb = fd.obank().get(cbranch)?.get_parent()?;
    let ops = printed_ops(fd, cond_bb);
    let [.., else_op, last] = ops[..] else { return None };
    if last != cbranch {
        return None;
    }
    let (_, y) = assignment(fd, else_op)?;
    let mut between = fd.bb_op_next(else_op);
    while let Some(op) = between.filter(|&op| op != cbranch) {
        if crate::kuna_stackbytes::assignment(fd, op).is_some() {
            return None;
        }
        between = fd.bb_op_next(op);
    }
    let dest = fd.obank().get(true_op)?.get_out()?;
    let other = fd.obank().get(else_op)?.get_out()?;
    let high = |v: VarnodeId| fd.vbank().get(v).and_then(|v| v.get_high());
    if high(dest).is_none() || high(dest) != high(other) || !register(fd, dest) || !register(fd, other) {
        return None;
    }
    if high(dest).and_then(|h| fd.high_bank().get(h)).is_none_or(|h| global_variable(fd, h)) {
        return None;
    }
    if [x, y].iter().any(|v| matches!(v, Value::Variable(w) if high(*w) == high(dest))) {
        return None;
    }
    let test = fd.obank().get(cbranch)?.get_in(1)?;
    let mut leaves = Vec::new();
    if !read(fd, test, TEST_DEPTH, &mut leaves) || leaves.iter().any(|&l| high(l).is_some() && high(l) == high(dest)) {
        return None;
    }
    let constants = |v: Value| matches!(v, Value::Constant(..));
    let compared = |v: Value| match v {
        Value::Constant(c, size) => leaves.iter().any(|&l| same_constant(fd, l, c, size)),
        _ => true,
    };
    let chosen = truth(fd, test) || constants(x) && constants(y) && !compared(x) && !compared(y);
    chosen.then_some(IteAssignMatch {
        cond_block,
        cbranch,
        true_op,
        else_op: Some(else_op),
        dest,
        hoisted: true,
    })
}

/// The single printed op of the clause `id`.
fn single(fd: &Funcdata, id: BlockId) -> Option<OpId> {
    let ops = printed_ops(fd, leaf_bblock(fd, id)?);
    match ops[..] {
        [op] => Some(op),
        _ => None,
    }
}

/// `op` as an assignment of a constant or a variable to a variable.
pub(crate) fn assignment(fd: &Funcdata, op: OpId) -> Option<(OpId, Value)> {
    let o = fd.obank().get(op)?;
    let out = fd.vbank().get(o.get_out()?)?;
    if out.is_implied() {
        return None;
    }
    let value = match o.code() {
        OpCode::CPUI_COPY => value(fd, o.get_in(0)?)?,
        OpCode::CPUI_PTRSUB => Value::Constant(address(fd, op)?, out.get_size()),
        OpCode::CPUI_LOAD => Value::Variable(global(fd, op)?),
        _ => return None,
    };
    Some((op, value))
}

/// The value `vn` as a select arm: a constant, a variable, a global's address
/// or a global read through its constant address.
fn value(fd: &Funcdata, vn: VarnodeId) -> Option<Value> {
    let v = fd.vbank().get(vn)?;
    if v.is_constant() {
        return Some(Value::Constant(v.get_offset(), v.get_size()));
    }
    if !v.is_implied() {
        return (!v.is_annotation()).then_some(Value::Variable(vn));
    }
    let def = v.get_def()?;
    let op = fd.obank().get(def)?;
    match op.code() {
        OpCode::CPUI_COPY => value(fd, op.get_in(0)?),
        OpCode::CPUI_PTRSUB => Some(Value::Constant(address(fd, def)?, v.get_size())),
        OpCode::CPUI_LOAD => Some(Value::Variable(global(fd, def)?)),
        _ => None,
    }
}

/// The address a `PTRSUB` of two constants names.
fn address(fd: &Funcdata, op: OpId) -> Option<u64> {
    let o = fd.obank().get(op)?;
    let base = constant(fd, o.get_in(0)?)?;
    let off = constant(fd, o.get_in(1)?)?;
    Some(base.wrapping_add(off))
}

/// The address varnode of a `LOAD` from a constant address (a global read by
/// name).
fn global(fd: &Funcdata, op: OpId) -> Option<VarnodeId> {
    let addr = fd.obank().get(op)?.get_in(1)?;
    let a = fd.vbank().get(addr)?;
    if a.is_constant() {
        return Some(addr);
    }
    let def = fd.obank().get(a.get_def().filter(|_| a.is_implied())?)?;
    (def.code() == OpCode::CPUI_PTRSUB && address(fd, a.get_def()?).is_some()).then_some(addr)
}

/// Whether `vn` is a register or a temporary, as a conditional move writes:
/// two stores to a variable in memory are the source's own statements.
pub(crate) fn register(fd: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    let s = v.get_space();
    match s.get_type() {
        spacetype::IPTR_INTERNAL => true,
        spacetype::IPTR_PROCESSOR => s.get_name() == "register",
        _ => false,
    }
}

/// Whether the variable `h` is a global: the compiler kept its value in a
/// register and stored it once, after the source's statements.
pub(crate) fn global_variable(fd: &Funcdata, h: &crate::variable::HighVariable) -> bool {
    h.kuna_global() || (0..h.num_instances()).any(|i| fd.vbank().get(h.get_instance(i)).is_some_and(|v| v.is_persist()))
}

fn constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    fd.vbank().get(vn).filter(|v| v.is_constant()).map(|v| v.get_offset())
}

/// Whether the constant `vn` is the value `c` of `size` bytes.
fn same_constant(fd: &Funcdata, vn: VarnodeId, c: u64, size: int4) -> bool {
    fd.vbank()
        .get(vn)
        .filter(|v| v.is_constant())
        .is_some_and(|v| same_value((v.get_offset(), v.get_size()), (c, size)))
}

/// Whether two constants of the given sizes are one number, zero- or
/// sign-extended (`-1` in four bytes and in eight).
fn same_value(a: (u64, int4), b: (u64, int4)) -> bool {
    let widen = |(x, s): (u64, int4)| {
        let bits = 8 * s.clamp(1, 8) as u32;
        let zext = if bits == 64 { x } else { x & ((1u64 << bits) - 1) };
        let sext = (((zext << (64 - bits)) as i64) >> (64 - bits)) as u64;
        (zext, sext)
    };
    let ((az, asx), (bz, bsx)) = (widen(a), widen(b));
    az == bz || asx == bsx
}


/// Collect the varnodes the printed expression `vn` reads; `false` when it
/// calls, or is deeper than `depth`.
fn read(fd: &Funcdata, vn: VarnodeId, depth: u32, leaves: &mut Vec<VarnodeId>) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    leaves.push(vn);
    if !v.is_implied() {
        return true;
    }
    let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { return true };
    if depth == 0 || op.is_call() {
        return false;
    }
    (0..op.num_input()).all(|i| op.get_in(i).is_some_and(|w| read(fd, w, depth - 1, leaves)))
}

/// Whether the test `vn` is the truth of one variable: `v`, `!v`, `v != 0`
/// or `v == 0`.
fn truth(fd: &Funcdata, mut vn: VarnodeId) -> bool {
    loop {
        let Some(v) = fd.vbank().get(vn) else { return false };
        if v.is_constant() {
            return false;
        }
        if !v.is_implied() {
            return true;
        }
        let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else { return false };
        match op.code() {
            OpCode::CPUI_BOOL_NEGATE => match op.get_in(0) {
                Some(w) => vn = w,
                None => return false,
            },
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                let (Some(a), Some(b)) = (op.get_in(0), op.get_in(1)) else { return false };
                let zero = |w: VarnodeId| constant(fd, w) == Some(0);
                let var = |w: VarnodeId| matches!(value(fd, w), Some(Value::Variable(_)));
                return zero(b) && var(a) || zero(a) && var(b);
            }
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::same_value;

    #[test]
    fn a_constant_is_the_same_number_at_any_width() {
        assert!(same_value((0xffff_ffff, 4), (u64::MAX, 8)));
        assert!(same_value((10, 4), (10, 8)));
        assert!(same_value((0xff, 1), (0xff, 4)));
        assert!(!same_value((10, 4), (3, 4)));
        assert!(!same_value((0x1_0000_000a, 8), (10, 8)));
    }
}
