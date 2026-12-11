//! (kuna) A value stays out of a frame slot that a guarded `LOAD` may still read.
//!
//! A Cover ends at a variable's last direct read, so an address-tied frame
//! slot looks free once nothing names it again, and `Merge::merge_adjacent`
//! lets the output of `t = slot & x` take the slot's variable. The slot then
//! prints as written where `t` is computed. A `LOAD` through a computed frame
//! address reads the slot's memory, not its Varnode: heritage's LOAD guard
//! keeps the value such a `LOAD` may read alive, but no Cover reaches the
//! `LOAD`, so `t = slot & x; y = frame[i];` printed `slot = slot & x;
//! y = frame[i];` and `frame[i]` read `t` when it indexes the slot.
//! [`load_sees_write`] finds a guarded `LOAD` of the slot's bytes that is
//! reached from a write of the value before the slot is written again.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, HighVariableId, OpId};
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashSet;
use crate::merge::MergeContext;

/// The blocks one walk enters at most; a longer walk keeps the two apart.
const MAX_BLOCKS: usize = 1024;

/// What a walk meets first in a block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Meets {
    Load,
    Write,
    Nothing,
}

/// Does a walk forward from one of `starts` (a block and the position to
/// scan from) meet a `LOAD` before a write on some path?
pub(crate) fn load_before_write<B: Copy + Eq + std::hash::Hash>(
    starts: &[(B, usize)],
    scan: &mut dyn FnMut(B, usize) -> Meets,
    successors: &mut dyn FnMut(B, &mut Vec<B>),
) -> bool {
    let mut entered: FxHashSet<B> = FxHashSet::default();
    let mut pending: Vec<(B, usize)> = starts.to_vec();
    let mut next: Vec<B> = Vec::new();
    while let Some((block, from)) = pending.pop() {
        match scan(block, from) {
            Meets::Load => return true,
            Meets::Write => continue,
            Meets::Nothing => {}
        }
        next.clear();
        successors(block, &mut next);
        for &to in &next {
            if entered.insert(to) {
                if entered.len() > MAX_BLOCKS {
                    return true;
                }
                pending.push((to, 0));
            }
        }
    }
    false
}

/// Must the HighVariables `a` and `b` stay apart because one is an
/// address-tied frame slot and a write of the other would reach a guarded
/// `LOAD` of the slot ([`load_sees_write`])?
pub fn keeps_apart(ctx: &mut dyn MergeContext, a: HighVariableId, b: HighVariableId) -> bool {
    if a == b {
        return false;
    }
    let (slot, value) = match (ctx.high_is_addr_tied(a), ctx.high_is_addr_tied(b)) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return false,
    };
    ctx.slot_load_sees_write(slot, value)
}

/// Is a guarded `LOAD` that may read the frame bytes of `slot` reached from a
/// write of `value` before `slot` is written? A write is a live operation,
/// not a marker, whose output is an instance; a `COPY` of `slot` into `value`
/// writes what the slot holds and is not one.
pub(crate) fn load_sees_write(fd: &Funcdata, slot: HighVariableId, value: HighVariableId) -> bool {
    let guards = fd.get_load_guards();
    if guards.is_empty() {
        return false;
    }
    let Some(stack) = fd.get_arch().manage().get_stack_space() else {
        return false;
    };
    let (Some(tied), Some(other)) = (fd.high_bank().get(slot), fd.high_bank().get(value)) else {
        return false;
    };
    let write = |high: &crate::variable::HighVariable, i: i32| -> Option<OpId> {
        let def = fd.vbank().get(high.get_instance(i))?.get_def()?;
        fd.obank().get(def).filter(|op| !op.is_dead() && !op.is_marker()).map(|_| def)
    };
    let bytes = (0..tied.num_instances()).find_map(|i| {
        fd.vbank()
            .get(tied.get_instance(i))
            .filter(|v| v.is_addr_tied() && !v.is_persist() && v.get_space().get_index() == stack.get_index())
            .map(|v| (v.get_offset(), v.get_offset().wrapping_add(v.get_size() as u64 - 1)))
    });
    let Some((first, last)) = bytes else {
        return false;
    };
    let loads: FxHashSet<OpId> = guards
        .iter()
        .filter(|g| {
            !g.dynamic_stack
                && Rc::ptr_eq(&g.spc, stack)
                && first <= g.maximum_offset
                && last >= g.minimum_offset
                && g.is_valid(fd, OpCode::CPUI_LOAD)
        })
        .map(|g| g.op)
        .collect();
    if loads.is_empty() {
        return false;
    }
    let mut starts: Vec<(BlockId, usize)> = Vec::new();
    for i in 0..other.num_instances() {
        let Some(def) = write(other, i) else {
            continue;
        };
        let Some(op) = fd.obank().get(def) else {
            continue;
        };
        if op.code() == OpCode::CPUI_COPY
            && op.get_in(0).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.get_high() == Some(slot))
        {
            continue;
        }
        let Some(block) = op.get_parent() else {
            continue;
        };
        if let Some(at) = fd.bb_ops(block).iter().position(|&op| op == def) {
            starts.push((block, at + 1));
        }
    }
    if starts.is_empty() {
        return false;
    }
    let writes: FxHashSet<OpId> = (0..tied.num_instances()).filter_map(|i| write(tied, i)).collect();
    let mut scan = |block: BlockId, from: usize| {
        for op in fd.bb_ops(block).into_iter().skip(from) {
            if loads.contains(&op) {
                return Meets::Load;
            }
            if writes.contains(&op) {
                return Meets::Write;
            }
        }
        Meets::Nothing
    };
    let mut successors = |block: BlockId, out: &mut Vec<BlockId>| {
        let flow = fd.bblocks_ref().block(block);
        out.extend((0..flow.size_out()).map(|i| flow.get_out(i)));
    };
    load_before_write(&starts, &mut scan, &mut successors)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks are indices; each holds the events it meets in order.
    fn walk(blocks: &[(&[Meets], &[usize])], starts: &[(usize, usize)]) -> bool {
        let mut scan = |b: usize, from: usize| {
            blocks[b].0.iter().skip(from).copied().find(|&m| m != Meets::Nothing).unwrap_or(Meets::Nothing)
        };
        let mut successors = |b: usize, out: &mut Vec<usize>| out.extend_from_slice(blocks[b].1);
        load_before_write(starts, &mut scan, &mut successors)
    }

    #[test]
    fn a_load_after_the_write_in_its_block_is_met() {
        let blocks: &[(&[Meets], &[usize])] = &[(&[Meets::Nothing, Meets::Nothing, Meets::Load], &[])];
        assert!(walk(blocks, &[(0, 1)]));
    }

    #[test]
    fn a_load_before_the_write_in_its_block_is_not() {
        let blocks: &[(&[Meets], &[usize])] = &[(&[Meets::Load, Meets::Nothing], &[])];
        assert!(!walk(blocks, &[(0, 2)]));
    }

    #[test]
    fn a_write_of_the_slot_ends_the_path() {
        let blocks: &[(&[Meets], &[usize])] =
            &[(&[Meets::Nothing], &[1, 2]), (&[Meets::Write, Meets::Load], &[]), (&[Meets::Write], &[1])];
        assert!(!walk(blocks, &[(0, 1)]));
    }

    #[test]
    fn a_load_on_one_of_two_paths_is_met() {
        let blocks: &[(&[Meets], &[usize])] =
            &[(&[Meets::Nothing], &[1, 2]), (&[Meets::Write], &[]), (&[Meets::Nothing], &[3]), (&[Meets::Load], &[])];
        assert!(walk(blocks, &[(0, 1)]));
    }

    #[test]
    fn a_loop_back_to_the_block_reads_its_head() {
        let blocks: &[(&[Meets], &[usize])] = &[(&[Meets::Load, Meets::Nothing], &[0])];
        assert!(walk(blocks, &[(0, 2)]));
    }

    #[test]
    fn a_loop_with_no_load_ends() {
        let blocks: &[(&[Meets], &[usize])] = &[(&[Meets::Nothing], &[1]), (&[Meets::Nothing], &[0])];
        assert!(!walk(blocks, &[(0, 1)]));
    }
}
