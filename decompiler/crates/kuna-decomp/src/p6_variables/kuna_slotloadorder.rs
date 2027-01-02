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
//! [`call_sees_write`] does the same for a call that may hold the slot's address, and for a
//! `LOAD` through one of several known addresses. It is asked in the forced merges as well.
//!
//! A call that gets the slot's address may write it. Once nothing reads the slot
//! after the call, no Varnode says so: `t = x; n = mark(&x); return n + t;`
//! printed `return mark(&x) + x;`. [`reads_across_call`] finds such a read, and
//! [`reads_shared_slot`] a value computed of the slot, which has to print ahead of the call.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::uintm;
use kuna_num::opcodes::OpCode;
use smallvec::SmallVec;

use crate::context::{BlockId, HighVariableId, OpId, VarnodeId};
use crate::cover::{Cover, PcodeOpSet};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::heritage::LoadGuard;
use crate::kuna_calleememory::preserves;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::merge::MergeContext;
use crate::op::PcodeOp;
use crate::variable::HighVariable;
use crate::p3_dataflow::kuna_stackstoreguard::{store_inside, unseen_store_inside};
use crate::varmap::ScopeLocal;
use crate::varnode::Varnode;

/// The blocks a walk to a `LOAD` enters at most; a longer walk keeps the two apart.
const MAX_BLOCKS: usize = 1024;

/// What a walk meets first in a block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Meets {
    Load,
    Write,
    Nothing,
}

/// Does a walk forward from one of `starts` (a block and the position to
/// scan from) meet a `LOAD` before a write on some path? A walk
/// that enters more than `limit` blocks counts as one that does.
pub(crate) fn load_before_write<B: Copy + Eq + std::hash::Hash, P: Copy + Default>(
    starts: &[(B, P)],
    limit: usize,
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
                if entered.len() > limit {
                    return true;
                }
                pending.push((to, P::default()));
            }
        }
    }
    false
}

type Events = SmallVec<[(uintm, Meets); 2]>;

/// The order numbers of some ops of each block.
type Orders = FxHashMap<BlockId, SmallVec<[uintm; 2]>>;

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
    load_before_write(starts, MAX_BLOCKS, &mut scan, successors)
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

/// The live operation, not a marker, that writes instance `i` of `high`.
fn write_of<'a>(fd: &'a Funcdata, high: &HighVariable, i: i32) -> Option<&'a PcodeOp> {
    let def = fd.vbank().get(high.get_instance(i))?.get_def()?;
    fd.obank().get(def).filter(|op| !op.is_dead() && !op.is_marker())
}

/// Is `op` a `COPY` of the variable `slot`?
fn copies_slot(fd: &Funcdata, slot: HighVariableId, op: &PcodeOp) -> bool {
    op.code() == OpCode::CPUI_COPY
        && op.get_in(0).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.get_high() == Some(slot))
}

/// Does `value` hold a `COPY` of `slot`, whose variable is `high`, over a call that may write the
/// slot? `o = y; if (a) inc(&y); y = o;` Joined, the two would lose the value from before the call.
fn holds_over_call(fd: &Funcdata, slot: VarnodeId, high: HighVariableId, value: &HighVariable) -> bool {
    let copies = (0..value.num_instances()).filter(|&i| write_of(fd, value, i).is_some_and(|op| copies_slot(fd, high, op)));
    let mut covers = copies.filter_map(|i| fd.vbank().get(value.get_instance(i))?.cover());
    covers.any(|cover| write_by_call_inside(fd, slot, cover))
}

/// Where each write of `value` stands. A `COPY` of `slot` into `value` writes what the slot
/// holds and is not one.
fn value_writes(fd: &Funcdata, slot: HighVariableId, value: &HighVariable) -> Vec<(BlockId, Option<uintm>)> {
    (0..value.num_instances())
        .filter_map(|i| write_of(fd, value, i))
        .filter(|op| !copies_slot(fd, slot, op))
        .filter_map(|op| Some((op.get_parent()?, Some(op.get_seq_num().get_order()))))
        .collect()
}

/// Appends the blocks that follow `block` to `out`.
fn successors(fd: &Funcdata, block: BlockId, out: &mut Vec<BlockId>) {
    let flow = fd.bblocks_ref().block(block);
    out.extend((0..flow.size_out()).map(|i| flow.get_out(i)));
}

/// The guarded `LOAD`s that may read one of the frame bytes `first` to `last`.
fn guarded_loads(fd: &Funcdata, first: u64, last: u64) -> impl Iterator<Item = (&LoadGuard, &PcodeOp)> {
    let stack = fd.get_arch().manage().get_stack_space();
    fd.get_load_guards()
        .iter()
        .filter(move |g| {
            !g.dynamic_stack
                && stack.is_some_and(|stack| Rc::ptr_eq(&g.spc, stack))
                && first <= g.maximum_offset
                && last >= g.minimum_offset
                && g.is_valid(fd, OpCode::CPUI_LOAD)
        })
        .filter_map(|g| Some((g, fd.obank().get(g.op)?)))
}

/// Is a guarded `LOAD` that may read the frame bytes of `slot` reached from one of the
/// [`value_writes`] of `value` before `slot` is written?
pub(crate) fn load_sees_write(fd: &Funcdata, slot: HighVariableId, value: HighVariableId) -> bool {
    if fd.get_load_guards().is_empty() {
        return false;
    }
    let Some(stack) = fd.get_arch().manage().get_stack_space() else {
        return false;
    };
    let (Some(tied), Some(other)) = (fd.high_bank().get(slot), fd.high_bank().get(value)) else {
        return false;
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
    for (_, op) in guarded_loads(fd, first, last) {
        has_load = true;
        if let Some(block) = op.get_parent() {
            events.entry(block).or_default().push((op.get_seq_num().get_order(), Meets::Load));
        }
    }
    if !has_load {
        return false;
    }
    let starts = value_writes(fd, slot, other);
    if starts.is_empty() {
        return false;
    }
    for op in (0..tied.num_instances()).filter_map(|i| write_of(fd, tied, i)) {
        if let Some(block) = op.get_parent() {
            events.entry(block).or_default().push((op.get_seq_num().get_order(), Meets::Write));
        }
    }
    walk_events(&starts, events, &mut |block, out| successors(fd, block, out))
}

/// Is a call reached from one of the [`value_writes`] of `value` before the frame slot of
/// `slot` is written, when a call can hold the slot's address, or does `value` keep the slot's
/// old value over such a call ([`holds_over_call`])? The call reads the bytes the
/// program left in the slot, and no Varnode shows it. So does a `LOAD` whose addresses are
/// known. `calls` is the merge's sorted set of the ops that may write the frame. A live marker
/// of the slot ends a path as a write does: it reads the slot's old value there, and a Cover
/// shows that. The walk has no block limit: what holds for two values must hold for them
/// joined, or a forced merge fails half way.
pub(crate) fn call_sees_write(fd: &Funcdata, slot: VarnodeId, value: HighVariableId, calls: &PcodeOpSet) -> bool {
    let high = |id| fd.high_bank().get(id);
    let Some(id) = fd.vbank().get(slot).and_then(|v| v.get_high()).filter(|_| is_shared(fd, slot)) else {
        return false;
    };
    let (Some(tied), Some(other)) = (high(id), high(value)) else { return false };
    if holds_over_call(fd, slot, id, other) {
        return true;
    }
    let starts = value_writes(fd, id, other);
    if starts.is_empty() {
        return false;
    }
    let mut loads = Orders::default();
    let bytes = fd.vbank().get(slot).map(|v| (v.get_offset(), v.get_offset().wrapping_add(v.get_size() as u64 - 1)));
    for (_, op) in bytes.into_iter().flat_map(|(a, b)| guarded_loads(fd, a, b)).filter(|(g, _)| g.is_range_locked()) {
        if let Some(block) = op.get_parent() {
            loads.entry(block).or_default().push(op.get_seq_num().get_order());
        }
    }
    let mut writes = Orders::default();
    for v in (0..tied.num_instances()).filter_map(|i| fd.vbank().get(tied.get_instance(i))) {
        let def = v.get_def().and_then(|op| fd.obank().get(op));
        if let Some(op) = def.filter(|op| !op.is_dead() && (!op.is_marker() || v.is_addr_tied())) {
            if let Some(block) = op.get_parent() {
                writes.entry(block).or_default().push(op.get_seq_num().get_order());
            }
        }
    }
    let mut scan = |block: BlockId, after: Option<uintm>| {
        let is_call = |op| fd.obank().get(op).is_some_and(|op| op.is_call());
        let next = |orders: &Orders| orders.get(&block)?.iter().copied().filter(|&o| after.is_none_or(|a| o > a)).min();
        let call = calls.ops_after(fd.block_index_pub(block), after).find(|&(op, _)| is_call(op)).map(|(_, order)| order);
        match (call.into_iter().chain(next(&loads)).min(), next(&writes)) {
            (Some(read), write) if write.is_none_or(|w| read <= w) => Meets::Load,
            (_, Some(_)) => Meets::Write,
            _ => Meets::Nothing,
        }
    };
    load_before_write(&starts, usize::MAX, &mut scan, &mut |block, out| successors(fd, block, out))
}

/// Does `op` read `slot` in the text after a call that may write it, though the program read it
/// before? `cover` runs from the slot's write, where a COPY would keep the value, to `op`. A store in
/// between that no Varnode shows rules the COPY out. A marker of the slot itself prints nothing.
pub(crate) fn reads_across_call(fd: &Funcdata, slot: VarnodeId, op: OpId, cover: &Cover) -> bool {
    let out = fd.obank().get(op).filter(|op| op.is_marker()).and_then(|op| op.get_out());
    let same = |out| fd.vbank().get(out).zip(fd.vbank().get(slot)).is_some_and(|(a, b)| a.get_addr() == b.get_addr());
    !out.is_some_and(same)
        && is_shared(fd, slot)
        && write_by_call_inside(fd, slot, cover)
        && !unseen_store_inside(fd, slot, cover)
}

/// Does a call that may write `slot` lie inside `cover`? A call whose body is known to leave the
/// slot's bytes alone does not count: the program may well read the slot behind it.
fn write_by_call_inside(fd: &Funcdata, slot: VarnodeId, cover: &Cover) -> bool {
    let Some(slot) = fd.vbank().get(slot) else {
        return false;
    };
    let keeps = |call: &FuncCallSpecs| preserves(fd, call, slot.get_addr(), slot.get_size());
    let mut calls = (0..fd.num_calls()).map(|i| fd.get_call_specs(i));
    calls.any(|call| op_inside(fd, cover, call.get_op()) && !keeps(call))
}

/// Does the live `op` lie inside `cover`, not at one of its ends?
fn op_inside(fd: &Funcdata, cover: &Cover, op: OpId) -> bool {
    let block = fd.obank().get(op).filter(|op| !op.is_dead()).and_then(|op| op.get_parent());
    block.is_some_and(|b| cover.contain(fd.block_index_pub(b), fd.op_cover_point_pub(op), 2))
}

/// Would the `LOAD` that gives `value`, printed where `value` is read, stand behind a write of a
/// frame slot that it may read? `t = v[i]; v[2] = 9; v[j] = t;` A merge can have put the write in
/// a COPY without the slot's address, so it is looked for among all values of the slot's variable.
pub(crate) fn crosses_slot_write(fd: &Funcdata, value: VarnodeId) -> bool {
    let Some(value) = fd.vbank().get(value) else { return false };
    let is_its = |guard: &&LoadGuard| value.get_def() == Some(guard.op) && !guard.dynamic_stack;
    let (Some(cover), Some(guard)) = (value.cover(), fd.get_load_guards().iter().find(is_its)) else {
        return false;
    };
    let (first, end) = read_bytes(fd, guard);
    let at = |offset| Address::new(Rc::clone(&guard.spc), offset);
    let slots = fd.vbank().iter_loc_addr_range(&at(first), &at(end)).filter_map(|vn| fd.vbank().get(vn));
    let tied = slots.filter(|slot| slot.is_addr_tied() && !slot.has_no_local_alias());
    tied.filter_map(|slot| fd.high_bank().get(slot.get_high()?)).any(|slot| {
        let written = (0..slot.num_instances()).filter(|&i| write_of(fd, slot, i).is_some());
        let mut writes = written.filter_map(|i| fd.vbank().get(slot.get_instance(i))?.get_def());
        writes.any(|op| op_inside(fd, cover, op))
    })
}

/// The first frame byte that the `LOAD` of `guard` may read and the one behind the last: those of
/// its known addresses, or without them the whole local that it indexes.
fn read_bytes(fd: &Funcdata, guard: &LoadGuard) -> (u64, u64) {
    let base = Address::new(Rc::clone(&guard.spc), guard.pointer_base);
    let local = || fd.get_scope_local()?.container_entry_key(&base, &Address::new_invalid());
    match local().filter(|_| !guard.is_range_locked()) {
        Some((_, first, size)) => (first, first.wrapping_add(size as u64)),
        None => (guard.minimum_offset, guard.maximum_offset.wrapping_add(1)),
    }
}

/// Does `op` read a frame slot that [`is_shared`]?
pub(crate) fn reads_shared_slot(fd: &Funcdata, op: OpId) -> bool {
    let Some(op) = fd.obank().get(op) else { return false };
    (0..op.num_input()).filter_map(|i| op.get_in(i)).any(|slot| is_shared(fd, slot))
}

/// Can code elsewhere reach the frame slot `slot` through its address? Once nothing reads the
/// slot after a call, no Varnode shows that the call may write it.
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
        load_before_write(starts, MAX_BLOCKS, &mut scan, &mut successors)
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
