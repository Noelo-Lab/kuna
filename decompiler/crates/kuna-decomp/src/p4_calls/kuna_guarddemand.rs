//! (kuna) Which guard bytes the functions of a Carmel program need, before any of them is
//! decompiled.
//!
//! What [`crate::p4_calls::kuna_callguards`] sets at calls and returns depends on callers
//! and callees. Learned from finished functions, it means to decompile many of them again.
//! Here the raw p-code of each function is followed once, from every use back to the entry
//! and to the calls ([`Flow::of`]). A byte is needed if an effect of the function depends
//! on it: a store, a branch, a result. It can also depend on whether the function's own
//! callers read a byte above its result, or on what a callee reads. These conditions are
//! kept as a set per byte, and [`solve`] settles them for the whole program.
//!
//! This can name a byte that the finished function does not read, which costs one
//! assignment at each call. What it misses is still found afterwards
//! ([`crate::p4_calls::kuna_callguards::due`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::Translate as _;

use crate::architecture::Architecture;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::database::DatabaseArch as _;
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;
use crate::p4_calls::kuna_callguards::{Guards, Results, BYTES};

type Key = (int4, uintb);
type Place = (int4, uintb);

/// The conditions under which a byte is needed: bit 0 always, then the two bytes above the
/// own result, then three bytes for each callee.
type Needed = u128;
const ALWAYS: Needed = 1;
const CALLEES: usize = 41;

fn own(n: usize) -> Needed {
    2 << n
}

fn callee_reads(callee: usize, n: usize) -> Needed {
    if callee < CALLEES { 1 << (3 + 3 * callee + n) } else { ALWAYS }
}

/// What one function needs.
pub(crate) struct Flow {
    entry: [Needed; 3],
    /// For each function it calls, the bytes above the result that it reads there.
    pub(crate) calls: Vec<(Key, [Needed; 2])>,
}

/// Registers from here on are latches inside the processor. An instruction puts its
/// operands there, and no later one reads them, except for what is in flight.
const LATCHES: uintb = 0x1000;

/// What is needed at one point, where that is not the usual ([`Follower::usual`]).
#[derive(Clone, Default, PartialEq)]
struct Live(BTreeMap<Place, Needed>);

struct Follower<'a> {
    data: &'a Funcdata,
    guards: [Place; 3],
    in_flight: &'a BTreeSet<Place>,
    temporaries: BTreeSet<int4>,
    callees: Vec<Key>,
    /// The flag register, and the instructions that set it beside a result in an accumulator.
    /// Bytes cannot tell which flags a later branch reads. A comparison is there for its
    /// flags, but a calculation mostly is not, and asking for a guard byte without need gives
    /// a function an argument that it does not have. What is missed here is found when the
    /// function is decompiled.
    flags: Place,
    calculations: Vec<uintb>,
    /// The bytes of both operands that do not matter to the result, as in the test whether a sum
    /// saturates in a mode where none does.
    idle: BTreeMap<OpId, [u8; 2]>,
    /// The guard bytes that a call leaves as they were, so what reads them behind it reads
    /// what was there before.
    kept: &'a BTreeMap<OpId, Guards>,
}

impl Follower<'_> {
    /// Memory and the registers of the program are needed behind a return and by a callee.
    fn usual(&self, place: Place) -> Needed {
        let latch = place.0 == self.guards[0].0 && place.1 >= LATCHES && !self.in_flight.contains(&place);
        if latch || self.temporaries.contains(&place.0) { 0 } else { ALWAYS }
    }

    fn at(&self, live: &Live, place: Place) -> Needed {
        live.0.get(&place).copied().unwrap_or_else(|| self.usual(place))
    }

    fn set(&self, live: &mut Live, place: Place, needed: Needed) {
        if needed == self.usual(place) {
            live.0.remove(&place);
        } else {
            live.0.insert(place, needed);
        }
    }

    /// Behind a return and in front of a call. `guards` are the conditions for the three
    /// guard bytes.
    fn boundary(&self, guards: [Needed; 3]) -> Live {
        let mut live = Live::default();
        for (place, needed) in self.guards.iter().zip(guards) {
            self.set(&mut live, *place, needed);
        }
        live
    }

    fn join(&self, to: &mut Live, from: &Live) {
        let places: Vec<Place> = to.0.keys().chain(from.0.keys()).copied().collect();
        for place in places {
            let needed = self.at(to, place) | self.at(from, place);
            self.set(to, place, needed);
        }
    }

    /// Before `op`, given what is needed behind it.
    /// `position` gives the block and its preceding operations; `id` is the operation's own.
    fn step(
        &self, op: &PcodeOp, id: OpId, position: (BlockId, &[OpId]), live: &mut Live, calls: &mut BTreeMap<Key, [Needed; 2]>, callee: Option<Key>,
    ) {
        use OpCode::*;
        match op.code() {
            CPUI_CALL | CPUI_CALLIND => {
                let behind = [0, 1].map(|n| self.at(live, self.guards[n]));
                let kept = self.kept.get(&id).copied().unwrap_or_default();
                let index = callee.and_then(|key| self.callees.iter().position(|k| *k == key));
                if let Some(key) = callee {
                    let seen = calls.entry(key).or_default();
                    (0..2).filter(|n| !kept[*n]).for_each(|n| seen[n] |= behind[n]);
                }
                *live = self.boundary(std::array::from_fn(|n| {
                    let through = if n < 2 && kept[n] { behind[n] } else { 0 };
                    through | index.map_or(0, |i| callee_reads(i, n))
                }));
                return;
            }
            CPUI_RETURN if op.get_halt_type() == 0 => {
                *live = self.boundary([own(0), own(1), 0]);
                return;
            }
            CPUI_RETURN => {
                *live = self.boundary([0; 3]);
                return;
            }
            _ => {}
        }
        let place = |vn| {
            let v = self.data.vbank().get(vn)?;
            (!v.is_constant()).then(|| ((v.get_space().get_index(), v.get_offset()), v.get_size()))
        };
        let out = op.get_out().and_then(place);
        if out.is_some_and(|(at, _)| at == self.flags) && self.calculations.binary_search(&op.get_addr().get_offset()).is_ok() {
            // The register stays needed: the flags that this does not set are those of before.
            return;
        }
        let needed: Vec<Needed> = match out {
            Some(((space, offset), size)) => (0..size as uintb)
                .map(|i| {
                    let needed = self.at(live, (space, offset + i));
                    self.set(live, (space, offset + i), 0);
                    needed
                })
                .collect(),
            None => vec![ALWAYS],
        };
        let all = if matches!(op.code(), CPUI_STORE | CPUI_CALLOTHER) || out.is_none() {
            ALWAYS
        } else {
            needed.iter().fold(0, |all, n| all | n)
        };
        if all == 0 {
            return;
        }
        // Subtracting an operand from itself also fixes the borrow and overflow flags.
        if matches!(
            op.code(),
            CPUI_INT_XOR | CPUI_INT_SUB | CPUI_INT_SBORROW | CPUI_INT_LESS | CPUI_INT_LESSEQUAL
                | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL | CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL
        )
            && op.get_in(0).zip(op.get_in(1)).is_some_and(|(a, b)| self.same_inputs(a, b, position, op.get_addr()))
        {
            return;
        }
        for slot in 0..op.num_input() {
            let Some(((space, offset), size)) = op.get_in(slot).and_then(place) else { continue };
            let idle = self.idle.get(&id).and_then(|idle| idle.get(slot as usize)).copied().unwrap_or(0);
            for i in 0..size {
                if i < 8 && idle >> i & 1 != 0 {
                    continue;
                }
                let of = match self.goes_to(op, slot, i) {
                    Some((from, to)) => (from.max(0)..to.saturating_add(1).min(needed.len() as int4))
                        .fold(0, |all, n| all | needed[n as usize]),
                    None => all,
                };
                if of != 0 {
                    let before = self.at(live, (space, offset + i as uintb));
                    self.set(live, (space, offset + i as uintb), before | of);
                }
            }
        }
    }

    /// Address updates in the other slot can branch between sampling the operands
    /// and using them. Follow only unchanged latches within this instruction.
    fn same_inputs(&self, a: VarnodeId, b: VarnodeId, (bb, ahead): (BlockId, &[OpId]), at: &Address) -> bool {
        if self.same(a, b, ahead, at, 0) {
            return true;
        }
        let bank = self.data.vbank();
        let (Some(x), Some(y)) = (bank.get(a), bank.get(b)) else { return false };
        let reg = self.guards[0].0;
        if x.get_size() != y.get_size() || [x, y].iter().any(|v| v.get_space().get_index() != reg || v.get_offset() < LATCHES) {
            return false;
        }
        let mut pending = vec![bb];
        let mut seen = BTreeSet::new();
        while let Some(block) = pending.pop() {
            if !seen.insert(block) {
                continue;
            }
            let ops = if block == bb { ahead } else { &self.data.bb_ops(block)[..] };
            if block != bb && self.same(a, b, ops, at, 0) {
                continue;
            }
            for id in ops {
                let Some(op) = self.data.obank().get(*id) else { return false };
                if op.get_addr() != at || op.is_call() || op.code() == OpCode::CPUI_CALLOTHER {
                    return false;
                }
                let Some(out) = op.get_out().and_then(|vn| bank.get(vn)) else { continue };
                if out.get_space().get_index() == reg && [x, y].iter().any(|v| {
                    out.get_offset() < v.get_offset() + v.get_size() as uintb && v.get_offset() < out.get_offset() + out.get_size() as uintb
                }) {
                    return false;
                }
            }
            let node = self.data.bblocks_ref().block(block);
            if node.size_in() == 0 || block == self.data.bblocks_get_block(0) {
                return false;
            }
            for i in 0..node.size_in() {
                let pred = node.get_in(i);
                if pred == bb {
                    return false;
                }
                pending.push(pred);
            }
        }
        true
    }

    /// Do `a` and `b`, read behind the operations `ahead`, hold the same value for sure? An
    /// instruction reads each operand into a temporary of its own, so their definitions in
    /// the instruction `at` are compared.
    fn same(&self, a: VarnodeId, b: VarnodeId, ahead: &[OpId], at: &Address, depth: usize) -> bool {
        const DEPTH: usize = 8;
        let vbank = self.data.vbank();
        let (Some(x), Some(y)) = (vbank.get(a), vbank.get(b)) else { return false };
        if x.get_size() != y.get_size() || x.is_constant() != y.is_constant() || depth > DEPTH {
            return false;
        }
        let place = |v: &crate::varnode::Varnode| (v.get_space().get_index(), v.get_offset());
        if x.is_constant() || place(x) == place(y) {
            return x.get_offset() == y.get_offset();
        }
        // The last write of each in this instruction.
        let written = |v: &crate::varnode::Varnode| {
            let (space, from) = place(v);
            let to = from + v.get_size() as uintb;
            for (i, id) in ahead.iter().enumerate().rev() {
                let op = self.data.obank().get(*id)?;
                if op.get_addr() != at {
                    return None;
                }
                let Some(out) = op.get_out().and_then(|vn| vbank.get(vn)) else { continue };
                let (other, start) = place(out);
                if other == space && start < to && from < start + out.get_size() as uintb {
                    return (start == from && out.get_size() == v.get_size()).then_some((i, op));
                }
            }
            None
        };
        let (Some((i, first)), Some((j, second))) = (written(x), written(y)) else { return false };
        // What the first one read must still be there for the second one.
        let between = &ahead[i.min(j)..i.max(j)];
        let kept = |vn: VarnodeId| {
            vbank.get(vn).is_some_and(|v| {
                v.is_constant() || {
                    let (space, from) = place(v);
                    between.iter().filter_map(|id| self.data.obank().get(*id)?.get_out()).filter_map(|vn| vbank.get(vn)).all(|out| {
                        let (other, start) = place(out);
                        other != space || start >= from + v.get_size() as uintb || from >= start + out.get_size() as uintb
                    })
                }
            })
        };
        !first.is_call()
            && first.code() != OpCode::CPUI_LOAD
            && first.code() != OpCode::CPUI_CALLOTHER
            && first.code() == second.code()
            && first.num_input() == second.num_input()
            && (0..first.num_input()).all(|slot| {
                first.get_in(slot).zip(second.get_in(slot)).is_some_and(|(a, b)| {
                    kept(a) && kept(b) && self.same(a, b, &ahead[..i.min(j)], at, depth + 1)
                })
            })
    }

    /// The first and the last byte of the output that byte `i` of the input `slot` can
    /// change, or `None` for any of them.
    fn goes_to(&self, op: &PcodeOp, slot: int4, i: int4) -> Option<(int4, int4)> {
        use OpCode::*;
        const NOWHERE: (int4, int4) = (0, -1);
        let input = |slot| op.get_in(slot).and_then(|vn| self.data.vbank().get(vn));
        let constant = |slot| input(slot).filter(|v| v.is_constant()).map(|v| v.get_offset());
        // By how many bytes, and whether a byte ends up in two.
        let shift = || constant(1).map(|bits| (bits.min(1 << 12) / 8, bits % 8 != 0)).map(|(n, part)| (n as int4, int4::from(part)));
        let last = |slot| input(slot).is_some_and(|v| i + 1 == v.get_size());
        Some(match op.code() {
            CPUI_COPY | CPUI_INT_ZEXT | CPUI_INT_OR | CPUI_INT_XOR | CPUI_INT_NEGATE => (i, i),
            // The sign goes to every byte above, and to none below.
            CPUI_INT_SEXT => (i, if last(0) { int4::MAX } else { i }),
            CPUI_PIECE if slot == 1 => (i, i),
            CPUI_PIECE => {
                let at = i + input(1)?.get_size();
                (at, at)
            }
            CPUI_SUBPIECE => {
                let at = i - constant(1)? as int4;
                (at, at)
            }
            // A carry only goes up.
            CPUI_INT_ADD | CPUI_INT_SUB | CPUI_INT_2COMP | CPUI_INT_MULT => (i, int4::MAX),
            CPUI_INT_LEFT if slot == 0 => match shift() {
                Some((n, part)) => (i + n, i + n + part),
                None => (i, int4::MAX),
            },
            CPUI_INT_RIGHT if slot == 0 => {
                let (n, part) = shift()?;
                (i - n - part, i - n)
            }
            CPUI_INT_SRIGHT if slot == 0 => {
                let (n, part) = shift()?;
                (i - n - part, if last(0) { int4::MAX } else { i - n })
            }
            CPUI_INT_AND => match constant(1 - slot) {
                Some(mask) if i < 8 && (mask >> (8 * i)) & 0xff == 0 => NOWHERE,
                _ => (i, i),
            },
            _ => return None,
        })
    }
}

impl Flow {
    /// Follow the raw body `data`. `in_flight` are the latches that later instructions read,
    /// `kept` the guard bytes that calls leave as they were.
    pub(crate) fn of(
        data: &Funcdata, arch: &Architecture, in_flight: &BTreeSet<Place>, kept: &BTreeMap<OpId, Guards>,
    ) -> Option<Flow> {
        let mut guards = [(0, 0); 3];
        for (place, name) in guards.iter_mut().zip(BYTES) {
            let byte = arch.translate().get_register_data(name).ok()?;
            *place = (byte.space?.get_index(), byte.offset);
        }
        let temporaries = data
            .vbank()
            .iter_unordered()
            .map(|(_, v)| v.get_space())
            .filter(|space| space.get_type() == spacetype::IPTR_INTERNAL)
            .map(|space| space.get_index())
            .collect();
        let target: BTreeMap<OpId, Key> = data
            .call_specs()
            .iter()
            .filter_map(|fc| {
                let at = crate::p4_calls::kuna_loopkeep::target(data, fc).filter(|at| !at.is_invalid())?;
                Some((fc.get_op(), (at.get_space()?.get_index(), at.get_offset())))
            })
            .collect();
        let callees: Vec<Key> = target.values().copied().collect::<BTreeSet<_>>().into_iter().collect();
        let est = arch.translate().get_register_data("est").ok()?;
        let flags = (est.space?.get_index(), est.offset);
        // The six accumulators, `gb0` in the first of them.
        let first = guards[0].1 & !7;
        let accumulators = first..first + 6 * (guards[1].1 - guards[0].1);
        let mut calculations: Vec<uintb> = Vec::new();
        let writes = data
            .obank()
            .iter_alive()
            .filter_map(|id| data.obank().get(id))
            .filter(|op| {
                op.get_out().and_then(|vn| data.vbank().get(vn)).is_some_and(|v| {
                    v.get_space().get_index() == flags.0 && accumulators.contains(&v.get_offset())
                })
            })
            .map(|op| op.get_addr().get_offset());
        for at in writes {
            if calculations.last() != Some(&at) {
                calculations.push(at);
            }
        }
        calculations.sort_unstable();
        let mut follower = Follower { data, guards, in_flight, temporaries, callees, flags, calculations, idle: BTreeMap::new(), kept };
        let flow = Self::follow(&follower, &target)?;
        if flow.entry.iter().chain(flow.calls.iter().flat_map(|(_, behind)| behind)).all(|needed| needed & ALWAYS == 0) {
            return Some(flow);
        }
        follower.idle = crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::idle_operands(arch, data);
        if follower.idle.is_empty() { Some(flow) } else { Self::follow(&follower, &target) }
    }

    /// Follow each use back until nothing changes. `target` has the callees of direct calls.
    fn follow(follower: &Follower, target: &BTreeMap<OpId, Key>) -> Option<Flow> {
        let data = follower.data;
        let mut calls = BTreeMap::new();
        let mut before: BTreeMap<BlockId, Live> = BTreeMap::new();
        let mut work: VecDeque<BlockId> = (0..data.bblocks_get_size()).rev().map(|i| data.bblocks_get_block(i)).collect();
        while let Some(bb) = work.pop_front() {
            let block = data.bblocks_ref().block(bb);
            let mut live: Option<Live> = None;
            for next in (0..block.size_out()).filter_map(|i| before.get(&block.get_out(i))) {
                match &mut live {
                    Some(live) => follower.join(live, next),
                    None => live = Some(next.clone()),
                }
            }
            let mut live = live.unwrap_or_else(|| follower.boundary([0; 3]));
            let ops = data.bb_ops(bb);
            for (i, id) in ops.iter().enumerate().rev() {
                if let Some(op) = data.obank().get(*id) {
                    follower.step(op, *id, (bb, &ops[..i]), &mut live, &mut calls, target.get(id).copied());
                }
            }
            if before.get(&bb) != Some(&live) {
                before.insert(bb, live);
                for from in (0..block.size_in()).map(|i| block.get_in(i)) {
                    if !work.contains(&from) {
                        work.push_back(from);
                    }
                }
            }
        }
        let first = (data.bblocks_get_size() != 0).then(|| data.bblocks_get_block(0)).and_then(|bb| before.get(&bb))?;
        let entry = follower.guards.map(|place| follower.at(first, place));
        let calls = follower.callees.iter().map(|key| (*key, calls.get(key).copied().unwrap_or_default())).collect();
        Some(Flow { entry, calls })
    }
}

/// The bytes that each function reads at its entry, and those above its result that a
/// caller reads. A prototype states the C result, not the guard a later call consumes.
pub(crate) fn solve(flows: &BTreeMap<Key, Flow>, declared: &BTreeSet<Key>) -> (BTreeMap<Key, Guards>, BTreeMap<Key, Results>) {
    let mut needs: BTreeMap<Key, Guards> = BTreeMap::new();
    let mut wanted: BTreeMap<Key, Results> = BTreeMap::new();
    loop {
        let mut changed = false;
        for (key, flow) in flows {
            let result = wanted.get(key).copied().unwrap_or_default();
            let mut met = ALWAYS;
            (0..2).filter(|n| result[*n]).for_each(|n| met |= own(n));
            for (i, (callee, _)) in flow.calls.iter().enumerate() {
                let reads = needs.get(callee).copied().unwrap_or_default();
                (0..3).filter(|n| reads[*n]).for_each(|n| met |= callee_reads(i, n));
            }
            let mut raise = |flag: &mut bool, needed: Needed| {
                if needed & met != 0 && !std::mem::replace(flag, true) {
                    changed = true;
                }
            };
            let entry = needs.entry(*key).or_default();
            (0..3).for_each(|n| raise(&mut entry[n], flow.entry[n]));
            for (callee, behind) in &flow.calls {
                // For a stated result, follow only demand from another call or a
                // forwarded guard. A local use of the C result alone is not enough.
                let mask = if declared.contains(callee) { !ALWAYS } else { Needed::MAX };
                let above = wanted.entry(*callee).or_default();
                (0..2).for_each(|n| raise(&mut above[n], behind[n] & mask));
            }
        }
        if !changed {
            return (needs, wanted);
        }
    }
}
