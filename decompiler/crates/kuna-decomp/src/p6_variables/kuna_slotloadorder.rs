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
//!
//! A call that gets the slot's address may write it. Once nothing reads the slot
//! after the call, no Varnode says so: `t = x; n = mark(&x); return n + t;`
//! printed `return mark(&x) + x;`. [`reads_across_call`] finds such a read, and
//! [`reads_shared_slot`] a value computed of the slot, which has to print ahead of the call.

use std::rc::Rc;

use kuna_base::types::uintm;
use kuna_num::opcodes::OpCode;
use smallvec::SmallVec;

use crate::context::{BlockId, HighVariableId, OpId, VarnodeId};
use crate::cover::Cover;
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::kuna_calleememory::preserves;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::merge::MergeContext;
use crate::p3_dataflow::kuna_stackstoreguard::{store_inside, unseen_store_inside};
use crate::varmap::ScopeLocal;
use crate::varnode::Varnode;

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
pub(crate) fn load_before_write<B: Copy + Eq + std::hash::Hash, P: Copy + Default>(
    starts: &[(B, P)],
    scan: &mut dyn FnMut(B, P) -> Meets,
    successors: &mut dyn FnMut(B, &mut Vec<B>),
) -> bool {
    let mut entered: FxHashSet<B> = FxHashSet::default();
    let mut pending: Vec<(B, P)> = starts.to_vec();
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
                pending.push((to, P::default()));
            }
        }
    }
    false
}

type Events = SmallVec<[(uintm, Meets); 2]>;

/// Basic-block order numbers are strictly increasing in list order. Only
/// guarded loads and writes can end the walk. Load wins when a single
/// operation does both, just as in the list scan.
fn walk_events<B: Copy + Eq + std::hash::Hash>(
    starts: &[(B, Option<uintm>)],
    mut events: FxHashMap<B, Events>,
    successors: &mut dyn FnMut(B, &mut Vec<B>),
) -> bool {
    for block in events.values_mut() {
        block.sort_by_key(|&(order, _)| order);
    }
    let mut scan = |block, after: Option<uintm>| {
        let Some(list) = events.get(&block) else {
            return Meets::Nothing;
        };
        let i = after.map_or(0, |start| list.partition_point(|&(order, _)| order <= start));
        list.get(i).map_or(Meets::Nothing, |&(_, event)| event)
    };
    load_before_write(starts, &mut scan, successors)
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
    let write = |high: &crate::variable::HighVariable, i: i32| {
        let def = fd.vbank().get(high.get_instance(i))?.get_def()?;
        fd.obank().get(def).filter(|op| !op.is_dead() && !op.is_marker())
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
    let mut events: FxHashMap<BlockId, Events> = FxHashMap::default();
    let mut has_load = false;
    for g in guards {
        if !g.dynamic_stack
            && Rc::ptr_eq(&g.spc, stack)
            && first <= g.maximum_offset
            && last >= g.minimum_offset
            && g.is_valid(fd, OpCode::CPUI_LOAD)
        {
            has_load = true;
            let op = fd.obank().get(g.op).expect("valid load guard");
            if let Some(block) = op.get_parent() {
                events.entry(block).or_default().push((op.get_seq_num().get_order(), Meets::Load));
            }
        }
    }
    if !has_load {
        return false;
    }
    let mut starts = Vec::new();
    for i in 0..other.num_instances() {
        let Some(op) = write(other, i) else {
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
        starts.push((block, Some(op.get_seq_num().get_order())));
    }
    if starts.is_empty() {
        return false;
    }
    for op in (0..tied.num_instances()).filter_map(|i| write(tied, i)) {
        if let Some(block) = op.get_parent() {
            events.entry(block).or_default().push((op.get_seq_num().get_order(), Meets::Write));
        }
    }
    let mut successors = |block: BlockId, out: &mut Vec<BlockId>| {
        let flow = fd.bblocks_ref().block(block);
        out.extend((0..flow.size_out()).map(|i| flow.get_out(i)));
    };
    walk_events(&starts, events, &mut successors)
}

/// Does `op` read `slot` in the text after a call that may write it, though the program read it
/// before? `cover` runs from the slot's write, where a COPY would keep the value, to `op`. A store in
/// between that no Varnode shows rules the COPY out. A marker of the slot itself prints nothing,
/// and a call whose body is known to leave the slot's bytes alone does not count.
pub(crate) fn reads_across_call(fd: &Funcdata, slot: VarnodeId, op: OpId, cover: &Cover) -> bool {
    let Some(slot) = fd.vbank().get(slot).filter(|_| is_shared(fd, slot) && !unseen_store_inside(fd, slot, cover)) else { return false };
    let marked = fd.obank().get(op).filter(|op| op.is_marker()).and_then(|op| fd.vbank().get(op.get_out()?));
    let inside = |op: OpId| {
        let block = fd.obank().get(op).filter(|op| !op.is_dead()).and_then(|op| op.get_parent());
        block.is_some_and(|b| cover.contain(fd.block_index_pub(b), fd.op_cover_point_pub(op), 2))
    };
    let keeps = |call: &FuncCallSpecs| preserves(fd, call, slot.get_addr(), slot.get_size());
    !marked.is_some_and(|out| out.get_addr() == slot.get_addr())
        && (0..fd.num_calls()).map(|i| fd.get_call_specs(i)).any(|call| inside(call.get_op()) && !keeps(call))
}

/// Does `op` read a frame slot that [`is_shared`]?
pub(crate) fn reads_shared_slot(fd: &Funcdata, op: OpId) -> bool {
    let Some(op) = fd.obank().get(op) else { return false };
    (0..op.num_input()).filter_map(|i| op.get_in(i)).any(|slot| is_shared(fd, slot))
}

/// Can code elsewhere reach the frame slot `slot` through its address?
fn is_shared(fd: &Funcdata, slot: VarnodeId) -> bool {
    let private = |slot: &Varnode| {
        let parameter = |scope: &ScopeLocal| scope.keeps_parameter(slot.get_offset(), slot.get_size());
        slot.has_no_local_alias() || fd.get_scope_local().is_some_and(parameter)
    };
    fd.vbank().get(slot).zip(fd.get_arch().manage().get_stack_space()).is_some_and(|(slot, stack)| {
        slot.is_addr_tied() && Rc::ptr_eq(slot.get_space(), stack) && !private(slot)
    })
}

/// Is a value of `value` still read after a guarded `STORE` that may write the frame
/// bytes of `slot`? What reads it there reads the bytes from before the `STORE`, and the
/// slot holds the bytes from after it.
pub(crate) fn outlives_store(fd: &Funcdata, slot: HighVariableId, value: HighVariableId) -> bool {
    let (Some(tied), Some(other)) = (fd.high_bank().get(slot), fd.high_bank().get(value)) else {
        return false;
    };
    let slot = (0..tied.num_instances())
        .map(|i| tied.get_instance(i))
        .find(|&v| fd.vbank().get(v).is_some_and(|v| v.is_addr_tied()));
    slot.is_some_and(|slot| {
        (0..other.num_instances())
            .filter_map(|i| fd.vbank().get(other.get_instance(i))?.cover())
            .any(|cover| store_inside(fd, slot, cover))
    })
}

/// Does `op` read `slot` in the text after a guarded `STORE` that may write it, though the
/// program read it before? `cover` runs from the slot's write to `op`. A marker of the slot
/// itself prints nothing.
pub(crate) fn reads_across_store(fd: &Funcdata, slot: VarnodeId, op: OpId, cover: &Cover) -> bool {
    let out = fd.obank().get(op).filter(|op| op.is_marker()).and_then(|op| op.get_out());
    let same = |out| fd.vbank().get(out).zip(fd.vbank().get(slot)).is_some_and(|(a, b)| a.get_addr() == b.get_addr());
    !out.is_some_and(same) && store_inside(fd, slot, cover) && !unseen_store_inside(fd, slot, cover)
}

/// Would `value`, printed where it is read, read a frame slot again after a guarded `STORE`
/// that may write it? A conversion to a float reads through the extension in front of it, whose
/// nine bytes no variable of the C can hold.
pub(crate) fn rereads_slot(fd: &Funcdata, value: VarnodeId) -> bool {
    let Some(value) = fd.vbank().get(value) else {
        return false;
    };
    let (Some(cover), Some(def)) = (value.cover(), value.get_def().and_then(|op| fd.obank().get(op))) else {
        return false;
    };
    let extended = |vn: VarnodeId| {
        let odd = fd.vbank().get(vn).filter(|v| !v.get_size().unsigned_abs().is_power_of_two())?;
        let extension = odd.get_def().and_then(|op| fd.obank().get(op));
        extension.filter(|op| matches!(op.code(), OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT))?.get_in(0)
    };
    let mut read = (0..def.num_input()).filter_map(|i| def.get_in(i)).map(|vn| extended(vn).unwrap_or(vn));
    read.any(|slot| store_inside(fd, slot, cover))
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
    fn sparse_events_match_the_list_scan() {
        use Meets::*;
        for mut pattern in 0..729 {
            let mut rows = [[Nothing; 3]; 2];
            let mut events: FxHashMap<usize, Events> = FxHashMap::default();
            let order = [0, 7, uintm::MAX];
            for (b, row) in rows.iter_mut().enumerate() {
                for i in (0..3).rev() {
                    row[i] = [Nothing, Load, Write][pattern % 3];
                    pattern /= 3;
                    if row[i] != Nothing {
                        events.entry(b).or_default().push((order[i], row[i]));
                    }
                    if row[i] == Load {
                        events.entry(b).or_default().push((order[i], Write));
                    }
                }
            }
            let blocks: &[(&[Meets], &[usize])] = &[(&rows[0], &[1]), (&rows[1], &[0])];
            for i in 0..3 {
                let mut successors = |b: usize, out: &mut Vec<usize>| out.extend_from_slice(blocks[b].1);
                assert_eq!(
                    walk_events(&[(0, Some(order[i])), (1, Some(order[2]))], events.clone(), &mut successors),
                    walk(blocks, &[(0, i + 1), (1, 3)]),
                );
            }
        }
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
