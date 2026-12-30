//! (kuna `calleedeadarg`) The condition-flag values a path of the callee entry
//! walk still allows, so it does not follow one no run takes.
//!
//! A predicated instruction lifts to a branch to the next instruction and then
//! its writes. Thumb's `ite vs; movvs r3, #1; movvc r3, #0` is two of them on
//! opposite conditions: one always writes `r3`, and the path that skips both
//! does not exist. Followed, it reads the caller's `r3` in the `orr r3, r3, #1`
//! after the pair (jansson's armhf `json_real_set`).

use super::RawOp;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

/// The most flags one path's assumptions name; ARM has four.
const MAX_FLAGS: usize = 4;

/// The one-byte registers a path has assumed something about, and which of
/// their values, 0 or 1 each, it allows: bit `i` of `allowed` is the assignment
/// that gives `flags[k]` bit `k` of `i`. No flags means nothing assumed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FlagPath {
    flags: Vec<u64>,
    allowed: u16,
}

impl FlagPath {
    /// The path on which the condition `cond`, computed by `before`, is `value`:
    /// `None` where this one allows no such run. A condition that is not a
    /// boolean expression over a few flags as the instruction found them, one
    /// of whose flags `before` has rewritten since, or a path that would name
    /// too many, assumes nothing more. SPARC's `be` in front of a delay-slot
    /// `cmp` branches on the flags that `cmp` replaces.
    pub(super) fn assume(&self, before: &[RawOp], cond: &VarnodeData, value: bool, reg_idx: i32) -> Option<FlagPath> {
        let mut flags = self.flags.clone();
        let mut read = Vec::new();
        let rewritten = |flag: &u64| {
            before.iter().filter_map(|op| op.out.as_ref()).any(|o| {
                o.space.as_ref().is_some_and(|s| s.get_index() == reg_idx)
                    && (o.offset..o.offset.saturating_add(o.size as u64)).contains(flag)
            })
        };
        if !leaves(before, cond, reg_idx, &mut read) || read.iter().any(rewritten) {
            return Some(self.clone());
        }
        flags.extend(read.into_iter().filter(|f| !self.flags.contains(f)));
        if flags.is_empty() || flags.len() > MAX_FLAGS {
            return Some(self.clone());
        }
        let old = self.flags.len();
        let mut allowed = 0u16;
        for i in 0..1usize << flags.len() {
            let kept = old == 0 || self.allowed >> (i & ((1 << old) - 1)) & 1 == 1;
            let read = |flag: u64| flags.iter().position(|f| *f == flag).map_or(0, |k| (i >> k & 1) as u64);
            if kept && (eval(before, cond, reg_idx, &read) != 0) == value {
                allowed |= 1 << i;
            }
        }
        (allowed != 0).then_some(FlagPath { flags, allowed })
    }

    /// Forget what was assumed where `[offset, offset+size)` holds one of the flags.
    pub(super) fn wrote(&mut self, offset: u64, size: u64) {
        if self.flags.iter().any(|f| (offset..offset.saturating_add(size)).contains(f)) {
            *self = FlagPath::default();
        }
    }

    /// Does this path allow every run `other` does?
    pub(super) fn covers(&self, other: &FlagPath) -> bool {
        self.flags.is_empty() || self == other
    }
}

/// The op of `ops` that last writes exactly `v`, with the ops before it; `Err`
/// where one writes part of it.
fn definition<'a>(ops: &'a [RawOp], v: &VarnodeData) -> Result<Option<(&'a RawOp, &'a [RawOp])>, ()> {
    let space = v.space.as_ref().map(|s| s.get_index());
    for (k, op) in ops.iter().enumerate().rev() {
        let Some(o) = op.out.as_ref().filter(|o| o.space.as_ref().map(|s| s.get_index()) == space) else { continue };
        if o.offset == v.offset && o.size == v.size {
            return Ok(Some((op, &ops[..k])));
        }
        if o.offset < v.offset + v.size as u64 && v.offset < o.offset + o.size as u64 {
            return Err(());
        }
    }
    Ok(None)
}

fn is_constant(v: &VarnodeData) -> bool {
    v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
}

/// Add the flags `v` is computed from to `flags`; false where it is not a
/// boolean expression of flags and constants.
fn leaves(ops: &[RawOp], v: &VarnodeData, reg_idx: i32, flags: &mut Vec<u64>) -> bool {
    if is_constant(v) {
        return true;
    }
    match definition(ops, v) {
        Err(()) => false,
        Ok(None) => {
            let flag = v.size == 1 && v.space.as_ref().is_some_and(|s| s.get_index() == reg_idx);
            if flag && !flags.contains(&v.offset) {
                flags.push(v.offset);
            }
            flag && flags.len() <= MAX_FLAGS
        }
        Ok(Some((op, before))) => {
            matches!(
                op.opc,
                OpCode::CPUI_COPY
                    | OpCode::CPUI_BOOL_NEGATE
                    | OpCode::CPUI_BOOL_AND
                    | OpCode::CPUI_BOOL_OR
                    | OpCode::CPUI_BOOL_XOR
                    | OpCode::CPUI_INT_EQUAL
                    | OpCode::CPUI_INT_NOTEQUAL
            ) && op.ins.iter().all(|i| leaves(before, i, reg_idx, flags))
        }
    }
}

/// The value of `v` where each flag has the value `read` gives it. Asked only
/// of an expression [`leaves`] accepted.
fn eval(ops: &[RawOp], v: &VarnodeData, reg_idx: i32, read: &dyn Fn(u64) -> u64) -> u64 {
    if is_constant(v) {
        return v.offset;
    }
    let Ok(Some((op, before))) = definition(ops, v) else { return read(v.offset) };
    let arg = |k: usize| op.ins.get(k).map_or(0, |i| eval(before, i, reg_idx, read));
    match op.opc {
        OpCode::CPUI_COPY => arg(0),
        OpCode::CPUI_BOOL_NEGATE => u64::from(arg(0) == 0),
        OpCode::CPUI_BOOL_AND => arg(0) & arg(1),
        OpCode::CPUI_BOOL_OR => arg(0) | arg(1),
        OpCode::CPUI_BOOL_XOR => arg(0) ^ arg(1),
        OpCode::CPUI_INT_NOTEQUAL => u64::from(arg(0) != arg(1)),
        _ => u64::from(arg(0) == arg(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::AddrSpace;
    use std::rc::Rc;

    const REG: i32 = 3;
    const UNIQUE: i32 = 5;
    const NG: u64 = 0x64;
    const ZR: u64 = 0x65;
    const OV: u64 = 0x67;

    fn space(kind: spacetype, idx: i32) -> Rc<AddrSpace> {
        Rc::new(AddrSpace::new(kind, "s", false, 8, 1, idx, 0, 1, 1))
    }
    fn reg(off: u64) -> VarnodeData {
        VarnodeData { space: Some(space(spacetype::IPTR_PROCESSOR, REG)), offset: off, size: 1 }
    }
    fn tmp(off: u64) -> VarnodeData {
        VarnodeData { space: Some(space(spacetype::IPTR_INTERNAL, UNIQUE)), offset: off, size: 1 }
    }
    fn op(opc: OpCode, out: VarnodeData, ins: Vec<VarnodeData>) -> RawOp {
        RawOp { opc, out: Some(out), ins }
    }

    /// `ite ne; movne; moveq`: the first branch skips on `ZR`, the second on `!ZR`.
    #[test]
    fn no_path_skips_two_moves_on_opposite_conditions() {
        let ne = [op(OpCode::CPUI_BOOL_NEGATE, tmp(0), vec![reg(ZR)]), op(OpCode::CPUI_BOOL_NEGATE, tmp(8), vec![tmp(0)])];
        let eq = [op(OpCode::CPUI_BOOL_NEGATE, tmp(0), vec![reg(ZR)])];
        let start = FlagPath::default();
        let skipped = start.assume(&ne, &tmp(8), true, REG).expect("ZR may be set");
        assert!(skipped.assume(&eq, &tmp(0), true, REG).is_none(), "ZR set and clear");
        assert!(skipped.assume(&eq, &tmp(0), false, REG).is_some());
        let ran = start.assume(&ne, &tmp(8), false, REG).expect("ZR may be clear");
        assert!(ran.assume(&eq, &tmp(0), true, REG).is_some());
        assert!(start.covers(&skipped) && !skipped.covers(&start) && !skipped.covers(&ran));
    }

    #[test]
    fn a_write_of_a_flag_ends_what_was_assumed() {
        let mut path = FlagPath::default().assume(&[], &reg(ZR), true, REG).unwrap();
        path.wrote(ZR + 1, 4);
        assert!(path.assume(&[], &reg(ZR), false, REG).is_none());
        path.wrote(ZR - 1, 4);
        assert_eq!(path, FlagPath::default());
    }

    /// `gt` is `!ZR && NG == OV`; `le` on the path `gt` ran on is impossible.
    #[test]
    fn a_condition_over_three_flags_is_the_complement_of_its_opposite() {
        let gt = [
            op(OpCode::CPUI_BOOL_NEGATE, tmp(0), vec![reg(ZR)]),
            op(OpCode::CPUI_INT_EQUAL, tmp(8), vec![reg(NG), reg(OV)]),
            op(OpCode::CPUI_BOOL_AND, tmp(16), vec![tmp(0), tmp(8)]),
        ];
        let le = [
            op(OpCode::CPUI_INT_NOTEQUAL, tmp(8), vec![reg(NG), reg(OV)]),
            op(OpCode::CPUI_BOOL_OR, tmp(16), vec![reg(ZR), tmp(8)]),
        ];
        let ran = FlagPath::default().assume(&gt, &tmp(16), true, REG).unwrap();
        assert!(ran.assume(&le, &tmp(16), true, REG).is_none());
        assert_eq!(ran.assume(&le, &tmp(16), false, REG), Some(ran.clone()));
    }

    /// SPARC `be` with a `cmp` in its delay slot: the condition is read, the
    /// flags are rewritten, and then the branch is taken.
    #[test]
    fn a_flag_rewritten_after_the_condition_read_it_assumes_nothing() {
        let be = [
            op(OpCode::CPUI_COPY, tmp(0), vec![reg(ZR)]),
            op(OpCode::CPUI_INT_EQUAL, reg(ZR), vec![tmp(8), tmp(16)]),
        ];
        for value in [true, false] {
            assert_eq!(FlagPath::default().assume(&be, &tmp(0), value, REG), Some(FlagPath::default()));
        }
    }

    #[test]
    fn a_condition_that_is_no_flag_expression_assumes_nothing() {
        let wide = VarnodeData { size: 4, ..reg(0x20) };
        let ops = [op(OpCode::CPUI_INT_EQUAL, tmp(0), vec![wide.clone(), wide])];
        assert_eq!(FlagPath::default().assume(&ops, &tmp(0), true, REG), Some(FlagPath::default()));
    }
}
