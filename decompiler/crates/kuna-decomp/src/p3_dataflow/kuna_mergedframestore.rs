//! Keep a stack slot tied to a STORE whose frame address has not collapsed yet.
//!
//! A STORE through `phi(&slot, p)`, spilled or not, becomes a write of `slot` only
//! once the merge loses its other arms, and otherwise may write it. The slot's
//! reads are linked first, and would then keep the value from before the STORE.
//! The addresses such a pointer may
//! hold are known, so only the ranges they reach get a guard, and a guard goes
//! again when its pointer turns out to be some other address.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use super::heritage::LoadGuard;
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The offsets at which one pointer may pass the same value. Stepped around a loop, it
/// passes any bound; it indexes an array, which `kuna_stackstoreguard.rs` guards.
const MAX_STEPS: usize = 16;

/// The values followed per pointer, each counted once per offset.
const MAX_STATES: usize = 4096;

#[derive(Debug, Default)]
pub(super) struct MergedFrameStores {
    /// This pass's unresolved STOREs that may write the stack space, once asked for.
    targets: Option<Targets>,
    guards: Vec<Guard>,
}

#[derive(Debug)]
struct Guard {
    indirect: OpId,
    store: OpId,
    /// The pointer could reach the range when the guard was built. Without this,
    /// some arm of it was only waiting to be linked.
    evidence: bool,
}

/// The STOREs of one pass by the frame bytes they may write.
#[derive(Debug, Default)]
struct Targets {
    /// `[first, last]` in stack offsets, in order.
    writes: Vec<(u64, u64, OpId)>,
    widest: u64,
    /// STOREs whose pointer has an arm this pass has yet to link.
    unlinked: Vec<OpId>,
}

/// Where a pointer may lead.
#[derive(Debug, Default)]
struct Reach {
    /// Stack offsets, in bytes.
    offsets: Vec<u64>,
    /// Some arm reads storage this heritage pass has yet to link.
    unlinked: bool,
    /// Some arm is a value this walk does not follow, so it may lead anywhere.
    unknown: bool,
}

impl MergedFrameStores {
    pub(super) fn begin_pass(&mut self) {
        self.targets = None;
    }

    pub(super) fn clear(&mut self) {
        self.targets = None;
        self.guards.clear();
    }

    /// The STOREs, other than those in `guarded`, that may write a byte of
    /// `size` bytes of the frame at `addr`, and whether their pointer is known
    /// to reach it.
    pub(super) fn stores_over(&mut self, fd: &Funcdata, addr: &Address, size: int4, guarded: &[OpId]) -> Vec<(OpId, bool)> {
        let Some(stack) = addr.get_space().filter(|spc| spc.get_type() == spacetype::IPTR_SPACEBASE) else {
            return Vec::new();
        };
        if fd.get_arch().manage().get_stack_space().is_none_or(|s| !Rc::ptr_eq(s, stack)) {
            return Vec::new();
        }
        let targets = self.targets.get_or_insert_with(|| Targets::of(fd, stack));
        let mut found: Vec<(OpId, bool)> = Vec::new();
        for (first, last) in spans(stack, addr.get_offset(), size) {
            targets.over(first, last, &mut found);
        }
        found.extend(targets.unlinked.iter().map(|&store| (store, false)));
        let mut seen = HashSet::new();
        found.retain(|&(store, _)| !guarded.contains(&store) && seen.insert(store));
        found
    }

    pub(super) fn record(&mut self, indirect: OpId, store: OpId, evidence: bool) {
        self.guards.push(Guard { indirect, store, evidence });
    }

    /// Drop the guards whose STORE cannot write their range. One that was built on
    /// a frame address goes only when every arm of the pointer is known to lead
    /// elsewhere; one that waited for a link goes when the linked arms show no
    /// frame address. A STORE that resolved to a write is left to
    /// `RuleIndirectCollapse`.
    pub(super) fn prune(&mut self, fd: &mut Funcdata, store_guard: &mut [LoadGuard]) {
        if self.guards.is_empty() {
            return;
        }
        let Some(stack) = fd.get_arch().manage().get_stack_space().cloned() else { return };
        let mut dropped = Vec::new();
        let mut pointers = Pointers::new(fd, &stack);
        self.guards.retain_mut(|guard| {
            let Some((slot, width)) = guarded_range(fd, guard.indirect) else { return false };
            if fd.obank().get(guard.store).is_none_or(|op| op.is_dead() || op.code() != OpCode::CPUI_STORE) {
                return false;
            }
            let keep = match store_reach(&mut pointers, guard.store) {
                // No finite reach, as for a pointer stepped by a loop: `kuna_stackstoreguard.rs`
                // decides, unless the pointer once was a known frame address.
                None => guard.evidence,
                Some((reach, size)) => {
                    let covers = reach.covers(&stack, size, slot, width);
                    guard.evidence |= covers;
                    reach.unlinked || covers || guard.evidence && reach.unknown
                }
            };
            if !keep {
                dropped.push(guard.indirect);
                for other in store_guard.iter_mut().filter(|other| other.op == guard.store) {
                    other.slots.retain(|&held| held != (slot, width));
                }
            }
            keep
        });
        for indirect in dropped {
            let guard = fd.obank().get(indirect).expect("merged frame store guard");
            let input = guard.get_in(0).expect("merged frame store input");
            let output = guard.get_out().expect("merged frame store output");
            fd.total_replace(output, input).expect("remove merged frame store guard");
            fd.op_destroy(indirect);
        }
    }
}

impl Targets {
    fn of(fd: &Funcdata, stack: &Rc<AddrSpace>) -> Self {
        let mut targets = Targets::default();
        let mut pointers = Pointers::new(fd, stack);
        for store in fd.obank().iter_code(OpCode::CPUI_STORE) {
            let Some((reach, size)) = store_reach(&mut pointers, store) else { continue };
            for &at in &reach.offsets {
                targets.writes.extend(spans(stack, at, size).map(|(first, last)| (first, last, store)));
            }
            if reach.unlinked {
                targets.unlinked.push(store);
            }
        }
        targets.writes.sort_unstable_by_key(|&(first, last, _)| (first, last));
        targets.widest = targets.writes.iter().map(|&(first, last, _)| last - first).max().unwrap_or(0);
        // These guard every range. Past the bound the existing policy decides.
        if !super::kuna_spillstoreguard::within_budget(fd, &targets.unlinked, &HashMap::new()) {
            targets.unlinked.clear();
        }
        targets
    }

    fn over(&self, first: u64, last: u64, found: &mut Vec<(OpId, bool)>) {
        let from = self.writes.partition_point(|&(at, ..)| at < first.saturating_sub(self.widest));
        found.extend(
            self.writes[from..]
                .iter()
                .take_while(|&&(at, ..)| at <= last)
                .filter(|&&(_, end, _)| end >= first)
                .map(|&(.., store)| (store, true)),
        );
    }
}

impl Reach {
    fn covers(&self, stack: &AddrSpace, written: int4, slot: u64, width: int4) -> bool {
        self.offsets.iter().any(|&at| {
            spans(stack, at, written).any(|(first, last)| spans(stack, slot, width).any(|(from, to)| first <= to && from <= last))
        })
    }
}

/// The bytes `[at, at + size)` as inclusive runs, in two where they pass the top
/// of the space.
fn spans(space: &AddrSpace, at: u64, size: int4) -> impl Iterator<Item = (u64, u64)> {
    let highest = space.get_highest();
    let more = size.max(1) as u64 - 1;
    let left = highest - at.min(highest);
    let wrapped = (more > left).then(|| (0, more - left - 1));
    std::iter::once((at, at.saturating_add(more).min(highest))).chain(wrapped)
}

/// The stack range a live guard `INDIRECT` covers.
fn guarded_range(fd: &Funcdata, indirect: OpId) -> Option<(u64, int4)> {
    let op = fd.obank().get(indirect).filter(|op| !op.is_dead() && op.code() == OpCode::CPUI_INDIRECT)?;
    let out = fd.vbank().get(op.get_out()?)?;
    Some((out.get_offset(), out.get_size()))
}

/// Where a live STORE into the frame's memory may write, and how many bytes.
/// `None` for another space, a frame link and a pointer without a finite reach.
fn store_reach<'p>(pointers: &'p mut Pointers<'_>, store: OpId) -> Option<(&'p Reach, int4)> {
    let (fd, stack) = (pointers.fd, pointers.stack);
    let op = fd.obank().get(store).filter(|op| !op.is_dead())?;
    let index = fd.vbank().get(op.get_in(0)?)?.get_offset();
    let manage = fd.get_arch().manage();
    if index >= manage.num_spaces() as u64 {
        return None;
    }
    let space = manage.get_space(index as int4)?;
    if !Rc::ptr_eq(space, stack) && stack.get_contain().is_none_or(|memory| !Rc::ptr_eq(memory, space)) {
        return None;
    }
    let pointer = op.get_in(1)?;
    if becomes_stack_pointer(fd, pointer, stack) {
        return None;
    }
    let size = fd.vbank().get(op.get_in(2)?)?.get_size();
    Some((pointers.reach(pointer)?, size))
}

/// Is `pointer` a stack pointer saved in the frame, which the function restores? What
/// it stores there is the frame link of the stack it returns to, no local, and
/// `kuna_stackalloc.rs` recognizes a dynamic allocation by it. A frame pointer kept in
/// a register is restored from too, but addresses locals.
fn becomes_stack_pointer(fd: &Funcdata, mut pointer: VarnodeId, stack: &Rc<AddrSpace>) -> bool {
    let copied = |vn: VarnodeId| {
        let def = fd.vbank().get(vn)?.get_def().and_then(|def| fd.obank().get(def))?;
        def.get_in(0).filter(|_| def.code() == OpCode::CPUI_COPY)
    };
    let in_frame = |vn: VarnodeId| fd.vbank().get(vn).is_some_and(|v| Rc::ptr_eq(v.get_space(), stack));
    let mut chain = vec![pointer];
    while let Some(from) = copied(pointer).filter(|_| !in_frame(pointer)) {
        pointer = from;
        chain.push(from);
    }
    if !in_frame(pointer) {
        return false;
    }
    // The registers the reload went to: on the way to the store, and the copies made
    // on the side.
    let is_stack_pointer = |vn: VarnodeId| {
        let at = fd.vbank().get(vn).and_then(|v| fd.get_arch().manage().get_space_by_spacebase(v.get_addr(), v.get_size()));
        at.is_some_and(|space| Rc::ptr_eq(&space, stack))
    };
    let on_the_way = chain.clone();
    let mut work = chain;
    while let Some(vn) = work.pop() {
        if is_stack_pointer(vn) {
            return true;
        }
        let Some(value) = fd.vbank().get(vn) else { continue };
        let copies = value.descend_iter().filter_map(|op| fd.obank().get(op)).filter(|op| op.code() == OpCode::CPUI_COPY);
        work.extend(copies.filter_map(|copy| copy.get_out()).filter(|out| !on_the_way.contains(out)));
    }
    false
}

/// Where pointers lead, each worked out once. A pointer kept in the frame leads where
/// every value of its slot does, and which slot that is depends on the pointer it is
/// loaded through: that one gets its own [`Walk`], and each address found there adds
/// the slot's values to the walks that load from it.
struct Pointers<'a> {
    fd: &'a Funcdata,
    stack: &'a Rc<AddrSpace>,
    index: HashMap<VarnodeId, usize>,
    walks: Vec<Walk>,
}

/// The addresses one pointer may hold, through copies, merges and constant steps.
/// A constant and an incoming register other than the stack pointer lead outside
/// the frame.
#[derive(Default)]
struct Walk {
    reach: Reach,
    /// The values followed, each with the steps between it and the pointer.
    seen: HashMap<VarnodeId, Vec<u64>>,
    states: usize,
    work: Vec<(VarnodeId, u64)>,
    /// The loads through this pointer: the walk each belongs to, the steps after it
    /// and its width.
    loads: Vec<(usize, u64, int4)>,
    /// Past [`MAX_STEPS`] or [`MAX_STATES`], or a load on the way is.
    unbounded: bool,
}

impl<'a> Pointers<'a> {
    fn new(fd: &'a Funcdata, stack: &'a Rc<AddrSpace>) -> Self {
        Pointers { fd, stack, index: HashMap::new(), walks: Vec::new() }
    }

    /// `None` when the pointer is stepped by a loop, or takes too many states.
    fn reach(&mut self, pointer: VarnodeId) -> Option<&Reach> {
        let mut active = Vec::new();
        let walk = self.walk(pointer, &mut active);
        while let Some(at) = active.pop() {
            while let Some((vn, step)) = self.walks[at].work.pop() {
                let Walk { seen, states, unbounded, .. } = &mut self.walks[at];
                let steps = seen.entry(vn).or_default();
                if *unbounded || steps.contains(&step) {
                    continue;
                }
                steps.push(step);
                *states += 1;
                let more = steps.len() <= MAX_STEPS && *states <= MAX_STATES;
                if !more || self.follow(at, vn, step, &mut active).is_none() {
                    self.give_up(at);
                }
            }
        }
        let walk = &self.walks[walk];
        (!walk.unbounded).then_some(&walk.reach)
    }

    fn walk(&mut self, pointer: VarnodeId, active: &mut Vec<usize>) -> usize {
        if let Some(&walk) = self.index.get(&pointer) {
            return walk;
        }
        let walk = self.walks.len();
        self.walks.push(Walk { work: vec![(pointer, 0)], ..Walk::default() });
        self.index.insert(pointer, walk);
        active.push(walk);
        walk
    }

    /// Mark a walk, and those that load through its pointer, as unbounded.
    fn give_up(&mut self, at: usize) {
        let mut work = vec![at];
        while let Some(at) = work.pop() {
            if !std::mem::replace(&mut self.walks[at].unbounded, true) {
                work.extend(self.walks[at].loads.iter().map(|&(walk, ..)| walk));
            }
        }
    }

    /// Add the values written to the slot at `offset` to the walk of a load of it.
    fn load(&mut self, (walk, step, size): (usize, u64, int4), offset: u64, active: &mut Vec<usize>) {
        let slot = Address::new(Rc::clone(self.stack), offset);
        self.walks[walk].work.extend(slot_writes(self.fd, &slot, size).map(|w| (w, step)));
        active.push(walk);
    }

    fn follow(&mut self, at: usize, vn: VarnodeId, step: u64, active: &mut Vec<usize>) -> Option<()> {
        let (fd, stack) = (self.fd, self.stack);
        let value = fd.vbank().get(vn)?;
        if value.is_constant() {
            return Some(());
        }
        if value.is_input() {
            let base = value.is_spacebase()
                && fd
                    .get_arch()
                    .manage()
                    .get_space_by_spacebase(value.get_addr(), value.get_size())
                    .is_some_and(|space| Rc::ptr_eq(&space, stack));
            if base && !self.walks[at].reach.offsets.contains(&step) {
                self.walks[at].reach.offsets.push(step);
                for i in 0..self.walks[at].loads.len() {
                    self.load(self.walks[at].loads[i], step, active);
                }
            }
            return Some(());
        }
        let Walk { reach, work, .. } = &mut self.walks[at];
        let Some(op) = value.get_def().and_then(|def| fd.obank().get(def)) else {
            if Rc::ptr_eq(value.get_space(), stack) {
                // A spilled pointer is whatever its slot was given. A write of
                // another width or through a pointer may still change it.
                reach.unknown = true;
                work.extend(slot_writes(fd, value.get_addr(), value.get_size()).map(|w| (w, step)));
            } else {
                reach.unlinked = true;
            }
            return Some(());
        };
        match op.code() {
            OpCode::CPUI_COPY => work.push((op.get_in(0)?, step)),
            OpCode::CPUI_INDIRECT => {
                // The value from before the effect, or whatever the effect left.
                reach.unknown = true;
                if !op.is_indirect_creation() {
                    work.push((op.get_in(0)?, step));
                }
            }
            OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).map(|arm| (arm, step))),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
                let (a, b) = (op.get_in(0)?, op.get_in(1)?);
                let (base, by) = match (constant(fd, a), constant(fd, b)) {
                    (_, Some(by)) => (a, by),
                    (Some(by), None) => (b, by),
                    (None, None) => {
                        reach.unknown = true;
                        return Some(());
                    }
                };
                let by = AddrSpace::address_to_byte(by, stack.get_word_size());
                work.push((base, stack.wrap_offset(step.wrapping_add(by))));
            }
            OpCode::CPUI_LOAD => {
                // The pointer lies in the frame itself, and its load has yet to
                // become a read of the slot.
                reach.unknown = true;
                let load = (at, step, value.get_size());
                let through = self.walk(op.get_in(1)?, active);
                if self.walks[through].unbounded {
                    return None;
                }
                self.walks[through].loads.push(load);
                for i in 0..self.walks[through].reach.offsets.len() {
                    self.load(load, self.walks[through].reach.offsets[i], active);
                }
            }
            _ => reach.unknown = true,
        }
        Some(())
    }
}

/// Every value the function writes to the stack slot at `addr` as a whole.
fn slot_writes<'a>(fd: &'a Funcdata, addr: &Address, size: int4) -> impl Iterator<Item = VarnodeId> + 'a {
    fd.vbank().iter_loc_size_addr(size, addr).filter(|&w| fd.vbank().get(w).is_some_and(|w| w.is_written()))
}

fn constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let value = fd.vbank().get(vn)?;
    if value.is_constant() {
        return Some(value.get_offset());
    }
    let def = fd.obank().get(value.get_def()?).filter(|op| op.code() == OpCode::CPUI_COPY)?;
    fd.vbank().get(def.get_in(0)?).filter(|v| v.is_constant()).map(|v| v.get_offset())
}

/// Does a write of `vn` run past the top of its space, where an overlap with the
/// bytes from offset 0 does not show in the offsets?
pub(crate) fn passes_top(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).is_some_and(|v| {
        v.get_space().get_type() == spacetype::IPTR_SPACEBASE
            && v.get_size() as u64 > (v.get_space().get_highest() - v.get_offset()).saturating_add(1)
    })
}

/// `guard` is an `INDIRECT` at a STORE that resolved to `write`, a write of some
/// of the guarded bytes. On the stack, turn it into the slot's value after that
/// write: the written bytes, between the bytes the slot already held. Elsewhere
/// the rebuilt value would be a wider write than the program makes. Returns
/// whether the guard was replaced.
pub(crate) fn resolve_partial(data: &mut Funcdata, guard: OpId, write: OpId) -> bool {
    let output = |data: &Funcdata, op: OpId| data.obank().get(op).and_then(|o| o.get_out());
    let (Some(out), Some(written)) = (output(data, guard), output(data, write)) else { return false };
    let Some(old) = data.obank().get(guard).and_then(|o| o.get_in(0)) else { return false };
    // Renaming leaves the old value free where it did not reach the guard's block.
    if data.vbank().get(old).is_none_or(|v| v.is_free()) || passes_top(data, out) || passes_top(data, written) {
        return false;
    }
    // The written bytes' place in the slot, counted from the least significant.
    let (start, width, size) = {
        let (slot, part) = (data.vbank().get(out).expect("slot"), data.vbank().get(written).expect("part"));
        if slot.get_space().get_type() != spacetype::IPTR_SPACEBASE || !Rc::ptr_eq(slot.get_space(), part.get_space()) {
            return false;
        }
        let (size, width) = (slot.get_size() as i64, part.get_size() as i64);
        let distance = part.get_offset().wrapping_sub(slot.get_offset()) as i64;
        if distance >= size || distance <= -width {
            return false;
        }
        (if slot.get_space().is_big_endian() { size - width - distance } else { distance }, width, size)
    };
    let (low, high) = (start.max(0), (start + width).min(size));
    if low == 0 && high == size {
        return false;
    }

    let addr = data.obank().get(write).expect("partial write").get_addr().clone();
    data.op_uninsert(guard);
    let mut last = write;
    let mut whole: Option<(VarnodeId, i64)> = None;
    for (from, skip, bytes) in [(old, 0, low), (written, low - start, high - low), (old, high, size - high)] {
        if bytes == 0 {
            continue;
        }
        let part = if data.vbank().get(from).is_some_and(|v| v.get_size() as i64 == bytes) {
            from
        } else {
            let op = data.new_op(2, addr.clone());
            data.op_set_opcode_code(op, OpCode::CPUI_SUBPIECE);
            let cut = data.new_unique_out(bytes as int4, op).expect("partial write cut");
            let skip = data.new_constant(4, skip as u64);
            data.op_set_input(op, from, 0).expect("partial write cut");
            data.op_set_input(op, skip, 1).expect("partial write cut");
            data.op_insert_after(op, last);
            last = op;
            cut
        };
        let Some((lower, below)) = whole else {
            whole = Some((part, bytes));
            continue;
        };
        let joined = below + bytes;
        let op = if joined == size { guard } else { data.new_op(2, addr.clone()) };
        data.op_set_opcode_code(op, OpCode::CPUI_PIECE);
        let value = if joined == size { out } else { data.new_unique_out(joined as int4, op).expect("partial write join") };
        data.op_set_input(op, part, 0).expect("partial write join");
        data.op_set_input(op, lower, 1).expect("partial write join");
        data.op_insert_after(op, last);
        last = op;
        whole = Some((value, joined));
    }
    true
}

#[cfg(test)]
#[path = "kuna_mergedframestore/tests.rs"]
mod tests;
