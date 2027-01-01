use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode::*;
use kuna_num::pcoderaw::VarnodeData;

use super::super::super::kuna_symemu::{LiftedInsn, RawOp};
use super::super::bits::Bits;
use super::super::facts::{At, Facts, Loc, Place, Val};
use super::{after, destination, Walker};

const LONGEST_PATH: usize = 40;
const LARGEST_CASE: u64 = 1 << 10;
const ROOM_PER_TABLE: u64 = 16;
const MOST_PATHS: usize = 12;

#[derive(PartialEq)]
pub(super) struct Cases {
    pub read_at: Vec<(At, VarnodeData)>,
    pub kept_in: VarnodeData,
    pub rows: Vec<(u64, u64)>,
}

#[derive(Default, PartialEq)]
struct Known {
    vals: Vec<(Loc, Val)>,
    possible: Vec<(Loc, u64)>,
    same: Vec<(Loc, Loc)>,
}

type Path = Vec<Rc<LiftedInsn>>;

struct Way {
    path: Path,
    known: Known,
    predecessors: Vec<usize>,
    checked: Cell<usize>,
}

pub(super) struct Tried {
    ways: Vec<Way>,
    pub cases: Option<Rc<Cases>>,
}

struct Found {
    path: Vec<u64>,
    read_at: At,
    from: Loc,
    rows: Vec<(u64, u64)>,
    checked: bool,
}

struct Step {
    at: At,
    op: RawOp,
    before: Facts,
    goes_on: Option<bool>,
}

enum Outcome {
    Leaves,
    Reaches(u64),
    Unknown,
}

impl Walker<'_> {
    pub(super) fn cases_of(&mut self, jump: At) -> Option<Rc<Cases>> {
        let same = |way: &Way| {
            // Predecessors only accumulate within an exploration. A count
            // change is therefore equivalent to a change in the set.
            if !self
                .predecessors(&way.path)
                .eq(way.predecessors.iter().copied())
            {
                return false;
            }
            let changed = self.version(&way.path);
            if way.checked.get() != changed {
                if way.known != self.known_before(&way.path) {
                    return false;
                }
                way.checked.set(changed);
            }
            true
        };
        let tried = self.tables.get(&jump);
        if let Some(tried) = tried.filter(|tried| tried.ways.iter().all(same)) {
            return tried.cases.clone();
        }
        let fresh = self.rooms.len() as u64 * ROOM_PER_TABLE;
        let room = self.scratch.rows.offset + *self.rooms.entry(jump).or_insert(fresh);
        let mut ways = Vec::new();
        let path = vec![self.target.lift(jump.0).ok()?];
        let found = self.find_along(path, jump, &mut ways);
        let cases = found
            .and_then(|found| self.agreed(found, room))
            .map(Rc::new);
        let tried = Tried {
            ways,
            cases: cases.clone(),
        };
        self.kept = None;
        self.tables.insert(jump, tried);
        cases
    }

    pub(super) fn jumps_with_other_cases_now(&mut self) -> BTreeSet<u64> {
        let tried = self
            .tables
            .iter()
            .map(|(&jump, tried)| (jump, tried.cases.clone()));
        let tried: Vec<(At, Option<Rc<Cases>>)> = tried.collect();
        let changed = tried
            .into_iter()
            .filter(|(jump, before)| self.cases_of(*jump) != *before);
        changed.map(|(jump, _)| jump.0).collect()
    }

    fn predecessors<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = usize> + 'a {
        path.iter()
            .map(|insn| self.came_from.get(&insn.addr).map_or(0, BTreeSet::len))
    }

    fn version(&self, path: &Path) -> usize {
        self.changes.get(&path[0].addr).copied().unwrap_or_default()
    }

    fn insns_before(&self, path: &Path) -> Option<Vec<Rc<LiftedInsn>>> {
        let first = path.first()?.addr;
        if first == self.entry || path.len() >= LONGEST_PATH {
            return None;
        }
        let before = |&at: &u64| {
            let insn = self.target.lift(at).ok()?;
            let inner = |i: usize| destination(&insn, i).1 != 0 || after(&insn, i).1 != 0;
            let passes = insn.ops.iter().enumerate().all(|(i, op)| match op.opc {
                CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER => false,
                CPUI_CBRANCH => !inner(i),
                _ => true,
            });
            let seen = path.iter().any(|insn| insn.addr == at);
            (passes && !seen).then_some(insn)
        };
        self.came_from.get(&first)?.iter().map(before).collect()
    }

    fn find_along(&self, mut path: Path, jump: At, ways: &mut Vec<Way>) -> Option<Vec<Found>> {
        let mut before = self.insns_before(&path);
        while let Some([only]) = before.as_deref() {
            path.insert(0, Rc::clone(only));
            before = self.insns_before(&path);
        }
        let known = self.known_before(&path);
        let found = self.find_cases(&path, &known, jump);
        ways.push(Way {
            predecessors: self.predecessors(&path).collect(),
            checked: Cell::new(self.version(&path)),
            path: path.clone(),
            known,
        });
        if found.as_ref().is_some_and(|found| found.checked) {
            return found.map(|found| vec![found]);
        }
        let mut longer = before
            .into_iter()
            .flatten()
            .map(|insn| [&[insn], &path[..]].concat());
        let further: Option<Vec<Vec<Found>>> = longer
            .by_ref()
            .map(|path| {
                let room = ways.len() < MOST_PATHS;
                room.then(|| self.find_along(path, jump, ways)).flatten()
            })
            .collect();
        let further: Vec<Found> = further.unwrap_or_default().into_iter().flatten().collect();
        match found {
            Some(found) if !further.iter().all(|f| f.checked) || further.is_empty() => {
                Some(vec![found])
            }
            _ => (!further.is_empty()).then_some(further),
        }
    }

    fn agreed(&self, found: Vec<Found>, room: u64) -> Option<Cases> {
        let size = found.first()?.from.size;
        let register = |offset: u64| VarnodeData {
            offset,
            size: size as u32,
            ..self.scratch.rows.clone()
        };
        let mut rows = BTreeMap::new();
        for own in &found {
            let mut later = own
                .path
                .iter()
                .skip_while(|&&at| at != own.read_at.0)
                .skip(1);
            let read_again = later.any(|&at| found.iter().any(|other| other.read_at.0 == at));
            let unlike = |other: &Found| other.read_at == own.read_at && other.from != own.from;
            if read_again || own.from.size != size || found.iter().any(unlike) {
                return None;
            }
            for &(value, to) in &own.rows {
                if *rows.entry(value).or_insert(to) != to {
                    return None;
                }
            }
        }
        let read_at: BTreeMap<At, Loc> = found.iter().map(|f| (f.read_at, f.from)).collect();
        let read_at = read_at
            .into_iter()
            .map(|(at, from)| (at, register(from.at as u64)));
        Some(Cases {
            read_at: read_at.collect(),
            kept_in: register(room),
            rows: rows.into_iter().collect(),
        })
    }

    fn known_before(&self, insns: &[Rc<LiftedInsn>]) -> Known {
        let Some(first) = insns.first().map(|insn| (insn.addr, 0)) else {
            return Known::default();
        };
        let nodes = self.index.range((first, Vec::new())..);
        let nodes = nodes.take_while(|((at, _), _)| *at == first);
        let facts: Vec<&Facts> = nodes.map(|(_, &id)| &self.nodes[id].facts).collect();
        if facts.is_empty() {
            return Known::default();
        }
        let inputs = insns.iter().flat_map(|insn| &insn.ops);
        let inputs = inputs.flat_map(|op| &op.ins);
        let read: BTreeSet<Loc> = inputs.filter_map(|vn| self.location(vn)).collect();
        let known = |loc: Loc| {
            let val = facts.first()?.read(loc);
            let useful = matches!(val, Val::Const(_) | Val::FrameAddress(_));
            let same = facts.iter().all(|facts| facts.read(loc) == val);
            (useful && same).then_some((loc, val))
        };
        let mut vals: Vec<(Loc, Val)> = read.iter().copied().filter_map(known).collect();
        let slots = self.slots_read(insns, &vals);
        vals.extend(slots.into_iter().filter_map(known));
        let bits = |loc: Loc| -> Option<Vec<Rc<Bits>>> {
            facts.iter().map(|facts| facts.bits(loc)).collect()
        };
        let registers = read.iter().filter(|loc| loc.place == Place::Register);
        let bits: Vec<(Loc, Vec<Rc<Bits>>)> = registers
            .filter_map(|&loc| Some((loc, bits(loc)?)))
            .collect();
        let all_possible = |bits: &[Rc<Bits>]| bits.iter().fold(0, |all, b| all | b.possible());
        let possible = bits.iter().map(|(loc, bits)| (*loc, all_possible(bits)));
        let possible = possible.collect();
        let pairs = bits.iter().flat_map(|a| bits.iter().map(move |b| (a, b)));
        let same = pairs.filter(|(a, b)| !a.0.overlaps(b.0) && a.1 == b.1);
        Known {
            vals,
            possible,
            same: same.map(|(a, b)| (a.0, b.0)).collect(),
        }
    }

    fn slots_read(&self, insns: &[Rc<LiftedInsn>], given: &[(Loc, Val)]) -> BTreeSet<Loc> {
        let mut facts = Facts::default();
        for (loc, val) in given {
            facts.write(*loc, val.clone());
        }
        let mut slots = BTreeSet::new();
        for insn in insns {
            facts.forget_temporaries();
            for (i, op) in insn.ops.iter().enumerate() {
                if let (CPUI_LOAD, Some(out)) = (op.opc, &op.out) {
                    slots.extend(self.slot_at(&facts, &op.ins[1], out.size));
                }
                self.apply(&mut facts, op, (insn.addr, i));
            }
        }
        slots
    }

    fn apply(&self, facts: &mut Facts, op: &RawOp, here: At) {
        if op.opc == CPUI_STORE {
            self.store(facts, op);
        } else if let Some(out) = &op.out {
            let val = match self.result(facts, op, here) {
                Val::DecidedBy(_) => Val::Unknown,
                val => val,
            };
            self.assign(facts, out, val);
        }
    }

    fn steps_along(
        &self,
        insns: &[Rc<LiftedInsn>],
        given: &[(Loc, Val)],
        jump: At,
    ) -> Option<Vec<Step>> {
        let mut facts = Facts::default();
        for (loc, val) in given {
            facts.write(*loc, val.clone());
        }
        let mut steps = Vec::new();
        for (number, insn) in insns.iter().enumerate() {
            facts.forget_temporaries();
            let next = insns.get(number + 1).map(|next| (next.addr, 0));
            for (i, op) in insn.ops.iter().enumerate() {
                let here = (insn.addr, i);
                let mut goes_on = None;
                if op.opc == CPUI_CBRANCH {
                    let (taken, other) = (destination(insn, i), after(insn, i));
                    if taken.1 != 0 || other.1 != 0 {
                        return None;
                    }
                    goes_on = (taken != other).then_some(Some(taken) == next);
                }
                steps.push(Step {
                    at: here,
                    op: op.clone(),
                    before: facts.clone(),
                    goes_on,
                });
                if here == jump {
                    return Some(steps);
                }
                self.apply(&mut facts, op, here);
            }
        }
        None
    }

    fn inputs_wanted(&self, step: &Step, wanted: &mut BTreeSet<Loc>) {
        let to = match step.op.opc {
            CPUI_STORE => self.slot_at(&step.before, &step.op.ins[1], step.op.ins[2].size),
            _ => step.op.out.as_ref().and_then(|out| self.location(out)),
        };
        let Some(to) = to.filter(|to| wanted.iter().any(|loc| loc.overlaps(*to))) else {
            return;
        };
        wanted.retain(|loc| !loc.overlaps(to));
        let slot = match (step.op.opc, &step.op.out) {
            (CPUI_LOAD, Some(out)) => self.slot_at(&step.before, &step.op.ins[1], out.size),
            _ => None,
        };
        if let Some(slot) = slot {
            wanted.insert(slot);
            return;
        }
        let inputs = match step.op.opc {
            CPUI_STORE => &step.op.ins[2..],
            _ => &step.op.ins[..],
        };
        let unknown = inputs.iter().filter_map(|vn| self.location(vn));
        wanted.extend(unknown.filter(|&loc| !step.before.read(loc).is_constant()));
    }

    fn reached_with(&self, steps: &[Step], given: &[Loc], value: u64) -> Outcome {
        let mut facts = steps[0].before.clone();
        for loc in given {
            facts.write(*loc, Val::Const(value & calc_mask(loc.size as i32)));
        }
        for step in steps {
            let (op, here) = (&step.op, step.at);
            if here.1 == 0 {
                facts.forget_temporaries();
            }
            match (op.opc, step.goes_on) {
                (CPUI_BRANCHIND, _) => {
                    return match self.value(&facts, &op.ins[0]) {
                        Val::Const(to) if self.is_code(to) => Outcome::Reaches(to),
                        _ => Outcome::Unknown,
                    };
                }
                (CPUI_CBRANCH, Some(goes_on)) => {
                    if let Val::Const(holds) = self.value(&facts, &op.ins[1]) {
                        if (holds != 0) != goes_on {
                            return Outcome::Leaves;
                        }
                    }
                }
                _ => self.apply(&mut facts, op, here),
            }
        }
        Outcome::Unknown
    }

    fn bits_left_by_a_mask(&self, before: &[Step], from: Loc) -> Option<u64> {
        let out = |step: &Step| step.op.out.as_ref().and_then(|out| self.location(out));
        let sets = |step: &&Step| out(step).is_some_and(|out| out.overlaps(from));
        let set = before.iter().rev().find(sets)?;
        let masks = set.op.opc == CPUI_INT_AND && out(set) == Some(from);
        let mut inputs = set.op.ins.iter().filter(|_| masks);
        inputs.find_map(|vn| match self.value(&set.before, vn) {
            Val::Const(mask) if mask < LARGEST_CASE => Some(mask),
            _ => None,
        })
    }

    fn rows_from(
        &self,
        before: &[Step],
        steps: &[Step],
        from: Loc,
        known: &Known,
    ) -> Option<(Vec<(u64, u64)>, bool)> {
        let out = |step: &Step| step.op.out.as_ref().and_then(|out| self.location(out));
        let set = |loc: Loc| before.iter().filter_map(out).any(|out| out.overlaps(loc));
        let possible = known
            .possible
            .iter()
            .find(|(loc, _)| *loc == from && !set(from));
        let all = possible.map_or(calc_mask(from.size as i32), |&(_, mask)| mask);
        let largest = self.bits_left_by_a_mask(before, from).unwrap_or(all);
        let same = known
            .same
            .iter()
            .filter(|(a, b)| *a == from && !set(from) && !set(*b));
        let given: Vec<Loc> = same.map(|&(_, b)| b).chain([from]).collect();
        let powers = (LARGEST_CASE.trailing_zeros()..8 * from.size as u32).map(|bit| 1u64 << bit);
        let near = powers.flat_map(|power| [power, power + 1, power | 5, power - 1, !power]);
        let far = near.map(|value| value & largest).chain([largest]);
        let mut far = far.filter(|&value| value >= LARGEST_CASE);
        if !far.all(|value| matches!(self.reached_with(steps, &given, value), Outcome::Leaves)) {
            return None;
        }
        let mut rows = Vec::new();
        for value in 0..=largest.min(LARGEST_CASE - 1) {
            match self.reached_with(steps, &given, value) {
                Outcome::Leaves => {}
                Outcome::Reaches(to) => rows.push((value, to)),
                Outcome::Unknown => return None,
            }
        }
        let checked = rows.len() as u64 <= largest;
        (!rows.is_empty()).then_some((rows, checked))
    }

    fn find_cases(&self, insns: &[Rc<LiftedInsn>], known: &Known, jump: At) -> Option<Found> {
        let steps = self.steps_along(insns, &known.vals, jump)?;
        let mut wanted: BTreeSet<Loc> = self
            .location(&steps.last()?.op.ins[0])
            .into_iter()
            .collect();
        let (mut settled, mut unchecked) = (None, None);
        for first in (0..steps.len() - 1).rev() {
            let step = &steps[first];
            self.inputs_wanted(step, &mut wanted);
            let mut only = wanted.iter();
            let (Some(&from), None) = (only.next(), only.next()) else {
                continue;
            };
            let same = known.same.iter().filter(|(a, _)| *a == from);
            let mut named = same.map(|&(_, b)| b).chain([from]);
            let reads = step.op.opc == CPUI_CBRANCH || named.any(|loc| self.reads(step, loc));
            if from.place != Place::Register || (settled == Some(from) && !reads) {
                continue;
            }
            settled = Some(from);
            let (before, after) = steps.split_at(first);
            let Some((rows, checked)) = self.rows_from(before, after, from, known) else {
                continue;
            };
            let found = Found {
                path: insns.iter().map(|insn| insn.addr).collect(),
                read_at: step.at,
                from,
                rows,
                checked,
            };
            if checked {
                return Some(found);
            }
            unchecked.get_or_insert(found);
        }
        unchecked
    }

    fn is_code(&self, at: u64) -> bool {
        self.target.is_executable(at) && self.target.lift(at).is_ok()
    }

    fn reads(&self, step: &Step, loc: Loc) -> bool {
        let mut inputs = step.op.ins.iter().filter_map(|vn| self.location(vn));
        inputs.any(|input| input.overlaps(loc))
    }

    pub(super) fn rows_kept_at(&mut self, here: At) -> impl Iterator<Item = RawOp> + '_ {
        let kept = self.kept.get_or_insert_with(|| {
            let mut rows = BTreeMap::<At, Vec<RawOp>>::new();
            for cases in self
                .tables
                .values()
                .filter_map(|tried| tried.cases.as_ref())
            {
                for (at, from) in &cases.read_at {
                    rows.entry(*at).or_default().push(RawOp {
                        opc: CPUI_COPY,
                        out: Some(cases.kept_in.clone()),
                        ins: vec![from.clone()],
                    });
                }
            }
            rows
        });
        kept.get(&here).into_iter().flatten().cloned()
    }
}

pub(super) fn split_by_target(rows: &[(u64, u64)]) -> (Vec<(u64, u64)>, u64) {
    let mut times: BTreeMap<u64, usize> = BTreeMap::new();
    for &(_, to) in rows {
        *times.entry(to).or_default() += 1;
    }
    let most = times.into_iter().max_by_key(|&(to, times)| (times, to));
    let other = most.map_or(0, |(to, _)| to);
    let cases = rows.iter().copied().filter(|&(_, to)| to != other);
    (cases.collect(), other)
}
