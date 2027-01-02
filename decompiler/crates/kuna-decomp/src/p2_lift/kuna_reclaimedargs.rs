//! How many words does a call pass on the stack? The caller tells, whatever the
//! callee is: it pushes them, and directly after the call it moves `sp` over all of
//! them at once. A saved register is popped instead, which loads it, and room for
//! locals is made without a push.
//!
//! Both are read from the raw p-code with a made-up `sp`, so the proof needs no frame
//! offset, which a call can leave unknown. Where a branch depends on something unknown,
//! such as a mode register, both ways are followed, and must agree on `sp`. Assumed, as
//! for any call: the callee takes its own link off, and leaves no result in flight.

use super::super::{Loc, Prefix};
use super::{groups, read_known, Groups, Stops, OF};
use crate::architecture::Architecture;
use crate::context::{BlockId, OpId};
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;
use std::collections::{BTreeMap, BTreeSet};

/// The stack words of one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reclaimed {
    /// Of the return address, which the call itself puts below the arguments.
    pub link: u16,
    /// Of all arguments, named or not.
    pub words: u16,
}

/// Any two values, so that a constant in the code can't pass for a stack address.
const SAMPLES: [u16; 2] = [0x5a5a, 0xa4c6];
/// Operations to look at for one call. The pushes stand close in front of it.
const BUDGET: usize = 1 << 14;

/// Prove the counts of the calls whose callee is known to be variadic.
pub(super) fn find(data: &mut Funcdata, arch: &Architecture) {
    let variadic = |at: &Address| {
        at.get_space().is_some_and(|s| arch.kuna_protoorder_variadic.contains_key(&(s.get_index(), at.get_offset())))
    };
    let calls: Vec<OpId> =
        data.call_specs().iter().filter(|fc| variadic(fc.get_entry_address())).map(|fc| fc.get_op()).collect();
    if calls.is_empty() {
        return;
    }
    // Impossible branches are gone by now, and with them other dominators.
    data.structure_reset();
    let Some(proof) = Proof::new(data, arch) else { return };
    let found = calls
        .into_iter()
        .filter_map(|call| {
            let [first, second] = SAMPLES.map(|sp| {
                let words = proof.cleanup(call, sp)?;
                Some(Reclaimed { link: proof.pushed(call, words, sp)?, words })
            });
            Some((call, first.filter(|_| first == second)?))
        })
        .collect();
    data.kuna_reclaimed_args = found;
}

struct Proof<'a> {
    data: &'a Funcdata,
    groups: Groups,
    stops: Stops,
    sp: Loc,
    /// Index of the space `sp` points into, and its bytes per word.
    memory: (u64, i32),
}

/// What holds between two operations on every way there.
#[derive(Clone, PartialEq, Eq)]
struct State {
    known: Vec<(Loc, u64)>,
    /// The instruction of the last operation, and `sp` in front of it.
    at: Option<Address>,
    sp: u16,
    /// Pushed words right above `sp`.
    pushed: u16,
    /// First word and count of what this instruction stores.
    stored: Vec<(u16, u16)>,
    /// The same for all that was loaded so far, on any way.
    loaded: BTreeSet<(u16, u16)>,
}

impl State {
    /// Keep what `other` agrees with. `None` if the two ways differ in `sp`.
    fn merge(&self, other: &State) -> Option<State> {
        if self.at != other.at || self.sp != other.sp {
            return None;
        }
        let sorted = |known: &[(Loc, u64)]| {
            let mut known: Vec<_> = known.iter().map(|&(Loc(space, at, size), value)| (space, at, size, value)).collect();
            known.sort_unstable();
            known
        };
        let theirs = sorted(&other.known);
        let known = sorted(&self.known)
            .into_iter()
            .filter(|fact| theirs.binary_search(fact).is_ok())
            .map(|(space, at, size, value)| (Loc(space, at, size), value))
            .collect();
        Some(State {
            known,
            at: self.at.clone(),
            sp: self.sp,
            pushed: self.pushed.min(other.pushed),
            stored: self.stored.iter().filter(|word| other.stored.contains(word)).copied().collect(),
            loaded: self.loaded.union(&other.loaded).copied().collect(),
        })
    }
}

/// What a walk looks for.
enum Goal<'g> {
    /// How far `sp` first moves.
    Cleanup,
    /// The link of `call`, if `words` are pushed there. Only blocks of `region` lead to it.
    Pushed { call: OpId, words: u16, region: &'g BTreeSet<BlockId> },
}

impl<'a> Proof<'a> {
    fn new(data: &'a Funcdata, arch: &Architecture) -> Option<Self> {
        let stack = arch.manage().get_stack_space()?;
        let sp = stack.get_spacebase(0).ok()?;
        let memory = stack.get_contain()?;
        Some(Proof {
            data,
            groups: groups(arch)?,
            stops: Stops::new(arch),
            sp: Loc(sp.space.as_ref()?.get_index(), sp.offset, sp.size as i32),
            memory: (memory.get_index() as u64, memory.get_word_size() as i32),
        })
    }

    fn state(&self, sp: u16) -> State {
        State { known: vec![(self.sp, u64::from(sp))], at: None, sp, pushed: 0, stored: Vec::new(), loaded: BTreeSet::new() }
    }

    /// Behind a transfer only `sp` is known, and that no result is in flight.
    fn transferred(&self, sp: u16) -> Vec<(Loc, u64)> {
        let mut known = vec![(self.sp, u64::from(sp))];
        // Memory writes, address registers, D1 to OF, and writes to EXT.
        for (_, group) in self.groups[..OF].iter().enumerate().filter(|(i, _)| matches!(i, 0..=7 | 11..=13)) {
            let field = &group.count;
            known.push((field.location(), 0));
            known.extend(field.shared.get_space().map(|s| (Loc(s.get_index(), field.shared.get_offset(), field.size), 0)));
        }
        known
    }

    fn read<F: Fn(u64) -> bool>(&self, facts: &Prefix<'a, F>, at: Loc) -> Option<u64> {
        read_known(at, false, &facts.known)
    }

    fn stack_pointer<F: Fn(u64) -> bool>(&self, facts: &Prefix<'a, F>) -> Option<u16> {
        self.read(facts, self.sp).map(|v| v as u16)
    }

    /// The first word that the load or store `id` reaches, and how many, if the address is known.
    fn access<F: Fn(u64) -> bool>(&self, facts: &mut Prefix<'a, F>, id: OpId) -> Option<(u16, u16)> {
        let op = self.data.obank().get(id)?;
        let value = if op.code() == OpCode::CPUI_LOAD { op.get_out()? } else { op.get_in(2)? };
        let size = self.data.vbank().get(value)?.get_size();
        (facts.input(id, 0)? == self.memory.0).then_some(())?;
        Some((facts.input(id, 1)? as u16, u16::try_from(size / self.memory.1).ok()?))
    }

    /// The words that the first change of `sp` behind `call` drops, if none was loaded.
    fn cleanup(&self, call: OpId, sp: u16) -> Option<u16> {
        let op = self.data.obank().get(call)?;
        let state = State { known: self.transferred(sp), at: Some(op.get_addr().clone()), ..self.state(sp) };
        self.walk(&Goal::Cleanup, op.get_parent()?, Some(call), state, &mut { BUDGET })
    }

    /// Are the `words` above `sp` at `call` pushed for it on every way there? Then the
    /// size of its link.
    fn pushed(&self, call: OpId, words: u16, sp: u16) -> Option<u16> {
        let graph = self.data.bblocks_ref();
        let entry = self.data.bblocks_get_block(0);
        let target = self.data.obank().get(call)?.get_parent()?;
        let mut budget = BUDGET;
        let mut start = target;
        loop {
            if start == entry || self.starts_instruction(start) {
                // All blocks between the two, as every way to the call passes start.
                let mut region = BTreeSet::from([start, target]);
                let mut work = if start == target { Vec::new() } else { vec![target] };
                while let Some(block) = work.pop() {
                    let block = graph.block(block);
                    for from in (0..block.size_in()).map(|i| block.get_in(i)) {
                        if region.insert(from) {
                            work.push(from);
                        }
                    }
                }
                let mut state = self.state(sp);
                if start == entry {
                    state.known = self.transferred(sp);
                }
                if let Some(link) = self.walk(&Goal::Pushed { call, words, region: &region }, start, None, state, &mut budget) {
                    return Some(link);
                }
            }
            if budget == 0 {
                return None;
            }
            start = graph.block(start).get_immed_dom()?;
        }
    }

    /// Is no way into `block` from inside its first instruction?
    fn starts_instruction(&self, block: BlockId) -> bool {
        let address = |op: Option<OpId>| op.and_then(|op| self.data.obank().get(op)).map(|op| op.get_addr());
        let first = address(self.data.bb_op_head(block));
        let node = self.data.bblocks_ref().block(block);
        first.is_some()
            && (0..node.size_in()).all(|i| {
                let last = address(self.data.bb_op_tail(node.get_in(i)));
                last.is_some() && last != first
            })
    }

    fn walk(&self, goal: &Goal, start: BlockId, after: Option<OpId>, state: State, budget: &mut usize) -> Option<u16> {
        let graph = self.data.bblocks_ref();
        let mut states = BTreeMap::from([(start, state)]);
        // Blocks in front first, so that a join has seen all ways that lead to it.
        let mut queue = BTreeSet::from([(graph.block(start).get_index(), start)]);
        let mut skip = after;
        let mut result = None;
        while let Some((_, at)) = queue.pop_first() {
            let mut state = states.get(&at)?.clone();
            let mut facts = Prefix {
                data: self.data,
                known: std::mem::take(&mut state.known),
                previous: state.at.clone(),
                mode_switch: |_| false,
                loads: Vec::new(),
                registers: Some(self.sp.0),
            };
            let block = graph.block(at);
            let mut ops = self.data.bb_ops(at).into_iter();
            if let Some(op) = skip.take() {
                ops.by_ref().find(|&id| id == op)?;
            }
            let mut taken = None;
            let mut done = false;
            for id in ops {
                *budget = budget.checked_sub(1)?;
                let op = self.data.obank().get(id)?;
                if !self.enter(goal, &mut facts, &mut state, id, &mut result)? {
                    done = true;
                    break;
                }
                match op.code() {
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                        let Goal::Pushed { call, words, .. } = *goal else { return None };
                        let link = self.link(&facts, &state)?;
                        if id == call {
                            if state.pushed < words {
                                return None;
                            }
                            result = Some(link);
                        }
                        // Words that a call may have left are not the next one's.
                        if state.pushed != 0 && self.cleanup(id, state.sp).is_none() {
                            state.pushed = 0;
                        }
                        facts.known = self.transferred(state.sp);
                    }
                    OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND => return None,
                    OpCode::CPUI_BRANCH => {}
                    OpCode::CPUI_CBRANCH => {
                        taken = facts.input(id, 1).map(|v| i32::from((v != 0) != op.is_boolean_flip()));
                    }
                    OpCode::CPUI_CALLOTHER if op.get_out().is_none() && self.stops.contains(facts.input(id, 0)) => {}
                    code => {
                        match code {
                            OpCode::CPUI_STORE => state.stored.extend(self.access(&mut facts, id)),
                            OpCode::CPUI_LOAD => state.loaded.extend(self.access(&mut facts, id)),
                            _ => {}
                        }
                        if !facts.execute(id) {
                            return None;
                        }
                    }
                }
            }
            if done {
                continue;
            }
            for edge in 0..block.size_out() {
                let next = block.get_out(edge);
                if taken.is_some_and(|taken| block.size_out() == 2 && taken != edge)
                    || matches!(goal, Goal::Pushed { region, .. } if !region.contains(&next) || next == start)
                {
                    continue;
                }
                let mut state = state.clone();
                let mut facts = Prefix {
                    data: self.data,
                    known: facts.known.clone(),
                    previous: facts.previous.clone(),
                    mode_switch: |_| false,
                    loads: Vec::new(),
                    registers: facts.registers,
                };
                if let Some(first) = self.data.bb_op_head(next) {
                    if !self.enter(goal, &mut facts, &mut state, first, &mut result)? {
                        continue;
                    }
                }
                state.known = facts.known;
                if let Some(old) = states.get(&next) {
                    state = old.merge(&state)?;
                    if state == *old {
                        continue;
                    }
                }
                states.insert(next, state);
                queue.insert((graph.block(next).get_index(), next));
            }
        }
        result
    }

    /// Settle the last instruction if `next` starts another. `false` ends this way.
    fn enter<F: Fn(u64) -> bool>(
        &self, goal: &Goal, facts: &mut Prefix<'a, F>, state: &mut State, next: OpId, result: &mut Option<u16>,
    ) -> Option<bool> {
        let at = self.data.obank().get(next)?.get_addr();
        if state.at.as_ref() == Some(at) {
            return Some(true);
        }
        let now = self.stack_pointer(facts)?;
        let (down, up) = (state.sp.wrapping_sub(now), now.wrapping_sub(state.sp));
        if matches!(goal, Goal::Cleanup) && up != 0 {
            // Loads can wrap, so compare distances from the first word.
            let popped = state.loaded.iter().any(|&(from, size)| {
                (0..size).any(|i| from.wrapping_add(i).wrapping_sub(state.sp).wrapping_sub(1) < up)
            });
            if (up as i16) < 0 || popped || result.is_some_and(|words| words != up) {
                return None;
            }
            *result = Some(up);
            return Some(false);
        }
        if (down as i16) > 0 {
            state.pushed = if self.pushes(facts, state.sp, down) { state.pushed.checked_add(down)? } else { 0 };
        } else {
            state.pushed = state.pushed.saturating_sub(up);
        }
        state.sp = now;
        state.stored.clear();
        state.at = Some(at.clone());
        facts.enter(next);
        Some(true)
    }

    /// The words a call puts below the arguments. It stores them itself, and waits for
    /// the pushes to land.
    fn link<F: Fn(u64) -> bool>(&self, facts: &Prefix<'a, F>, state: &State) -> Option<u16> {
        let link = state.sp.wrapping_sub(self.stack_pointer(facts)?);
        let stored = (1..=4).contains(&link)
            && (0..link).all(|i| {
                let word = state.sp.wrapping_sub(i);
                state.stored.iter().any(|&(from, size)| word.wrapping_sub(from) < size)
            });
        let landed = self.groups[..2].iter().all(|g| self.read(facts, g.count.location()) == Some(0));
        (stored && landed).then_some(link)
    }

    /// Did the last instruction push `count` words down from `sp`, and nothing else?
    fn pushes<F: Fn(u64) -> bool>(&self, facts: &Prefix<'a, F>, sp: u16, count: u16) -> bool {
        let young = &self.groups[1];
        // Address, value, address, value of the one or two words of this instruction.
        let place = |i: usize| self.read(facts, young.payload[i].location()).map(|v| v as u16);
        let (first, second) = (Some(sp), Some(sp.wrapping_sub(1)));
        self.read(facts, young.count.location()) == Some(u64::from(count))
            && match count {
                1 => place(0) == first,
                2 => (place(0), place(2)) == (first, second) || (place(0), place(2)) == (second, first),
                _ => false,
            }
    }
}
