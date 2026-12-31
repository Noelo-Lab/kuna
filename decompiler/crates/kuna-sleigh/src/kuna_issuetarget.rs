//! A direct branch for a jump whose target only the delay group's length decides.
//!
//! A template can branch to `inst_next`, which lies behind the whole group, but to
//! no address computed from it: an operand's address is fixed before the slots are
//! read. `delayslot_issues` counts instructions of any length, so a template that
//! rounds the end of its group up has to write `goto [target]` with
//! `target = (inst_next + 3) & ~3`. By the time the group is emitted that is a
//! constant. Readers that follow only direct branches should see it as one.
//!
//! The operations that compute the target stay. Nothing but the last operation
//! changes, so every relative branch keeps its distance.

use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_num::opbehavior::*;
use kuna_num::opcodes::OpCode::{self, *};
use kuna_num::pcoderaw::VarnodeData;

use super::PcodeCacher;

/// The operations a target may be computed with.
fn behavior(opc: OpCode) -> Option<&'static dyn OpBehavior> {
    Some(match opc {
        CPUI_COPY => &OpBehaviorCopy,
        CPUI_INT_ZEXT => &OpBehaviorIntZext,
        CPUI_INT_SEXT => &OpBehaviorIntSext,
        CPUI_INT_ADD => &OpBehaviorIntAdd,
        CPUI_INT_SUB => &OpBehaviorIntSub,
        CPUI_INT_MULT => &OpBehaviorIntMult,
        CPUI_INT_DIV => &OpBehaviorIntDiv,
        CPUI_INT_AND => &OpBehaviorIntAnd,
        CPUI_INT_OR => &OpBehaviorIntOr,
        CPUI_INT_XOR => &OpBehaviorIntXor,
        CPUI_INT_LEFT => &OpBehaviorIntLeft,
        CPUI_INT_RIGHT => &OpBehaviorIntRight,
        CPUI_SUBPIECE => &OpBehaviorSubpiece,
        _ => return None,
    })
}

/// Can `opc` leave the straight line, or write where its output does not say?
fn special(opc: OpCode) -> bool {
    matches!(
        opc,
        CPUI_BRANCH | CPUI_CBRANCH | CPUI_BRANCHIND | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER | CPUI_RETURN | CPUI_STORE
    )
}

struct Constant<'a> {
    cache: &'a PcodeCacher,
    /// The first operation the value depends on.
    first: usize,
    /// Operations left to evaluate.
    budget: usize,
}

impl Constant<'_> {
    /// The value `vn` holds in front of operation `at`, computed from constants
    /// alone, with only straight-line operations since the first of them.
    fn value(&mut self, vn: &VarnodeData, at: usize) -> Option<u64> {
        if !(1..=8).contains(&vn.size) {
            return None;
        }
        let mask = calc_mask(vn.size as i32);
        let space = vn.space.as_ref()?;
        match space.get_type() {
            spacetype::IPTR_CONSTANT => return Some(vn.offset & mask),
            spacetype::IPTR_INTERNAL => {}
            _ => return None,
        }
        let end = vn.offset.checked_add(vn.size.into())?;
        let cache = self.cache;
        for (index, op) in cache.issued[..at].iter().enumerate().rev() {
            if special(op.opc) {
                return None;
            }
            let Some(out) = op.outvar.map(|out| &cache.pool[out]) else { continue };
            let out_end = out.offset.checked_add(out.size.into())?;
            if !out.space.as_ref().is_some_and(|s| Rc::ptr_eq(s, space)) || out_end <= vn.offset || end <= out.offset {
                continue;
            }
            // The whole of `vn` is part of this one result, or nothing is known.
            if vn.offset < out.offset || out_end < end || out.size > 8 {
                return None;
            }
            self.budget = self.budget.checked_sub(1)?;
            self.first = self.first.min(index);
            let result = self.result(index)? & calc_mask(out.size as i32);
            let below = if space.is_big_endian() { out_end - end } else { vn.offset - out.offset };
            return Some(result >> (8 * below) & mask);
        }
        None
    }

    fn result(&mut self, index: usize) -> Option<u64> {
        let op = &self.cache.issued[index];
        let compute = behavior(op.opc)?;
        let input = op.invar?;
        let (size_out, size_in) = (self.cache.pool[op.outvar?].size as i32, self.cache.pool[input].size as i32);
        let first = self.value(&self.cache.pool[input], index)?;
        match op.isize {
            1 => compute.evaluate_unary(size_out, size_in, first),
            2 => {
                let second = self.value(&self.cache.pool[input + 1], index)?;
                compute.evaluate_binary(size_out, size_in, first, second)
            }
            _ => return None,
        }
        .ok()
    }
}

/// Make the last operation of a counted delay group in `code` a direct branch
/// where it jumps to a constant held in a temporary.
pub(super) fn finish(cache: &mut PcodeCacher, code: &Rc<AddrSpace>) {
    const MOST_OPERATIONS: usize = 16;
    let Some(at) = cache.issued.len().checked_sub(1) else { return };
    let Some(input) = Some(&cache.issued[at]).filter(|op| op.opc == CPUI_BRANCHIND).and_then(|op| op.invar) else {
        return;
    };
    let target = &cache.pool[input];
    if !target.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL) {
        return;
    }
    let mut constant = Constant { cache, first: at, budget: MOST_OPERATIONS };
    let Some(value) = constant.value(target, at) else { return };
    let first = constant.first;
    // An edge behind the first operation, or to the branch itself, brings
    // whatever the temporary held on the way there.
    if cache.label_refs.iter().any(|edge| {
        let label = cache.labels.get(cache.pool[edge.dataptr].offset as usize).copied().unwrap_or(u64::MAX);
        label > first as u64 && label <= at as u64
    }) {
        return;
    }
    // An indirect branch counts in addressable units, a direct one in bytes.
    // Past the end of the space the two need not wrap alike.
    let Some(offset) = value.checked_mul(code.get_word_size().into()).filter(|&o| o <= code.get_highest()) else {
        return;
    };
    let direct = cache.allocate_varnodes(1);
    cache.pool[direct] = VarnodeData { space: Some(Rc::clone(code)), offset, size: code.get_addr_size() };
    let jump = &mut cache.issued[at];
    (jump.opc, jump.invar) = (CPUI_BRANCH, Some(direct));
}

#[cfg(test)]
#[path = "kuna_issuetarget/tests.rs"]
mod tests;
