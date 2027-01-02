use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode::{self, *};
use kuna_num::pcoderaw::VarnodeData;

use super::super::kuna_devirtflow::Abi;
use super::super::kuna_symemu::{classify_space, LiftedInsn, RawOp, Space, SymTarget};
use super::bits::{Atom, Bits};
use super::facts::{At, Cause, Facts, Loc, Place, Reads, SetSinceDispatch, Val};

mod cases;
mod choices;
mod dispatch;

use cases::{split_by_target, Tried};

const FEWEST_TESTS: usize = 3;
const FEWEST_STATES: usize = 3;
const MAX_ROUNDS: usize = 24;
const SMALLEST_SHARE: usize = 2;
const NODES_AT_CHECKS: [usize; 4] = [1_000, 4_000, 16_000, 64_000];
const FEWEST_COUNTS: usize = 32;
const MAX_STEPS: usize = 300_000;
const FARTHEST_NEXT_TEST: usize = 64;
const LONGEST_SIMPLE_CALLEE: usize = 48;
const LONGEST_QUIET_CALLEE: usize = 2_000;
const LARGEST_FRAME: i64 = 1 << 24;
const ALIGNED_FRAME: i64 = -(1 << 30);
const COARSEST_ALIGNMENT: u64 = 1 << 12;
const HARMLESS_OPERATIONS: [&str; 4] = ["LOCK", "UNLOCK", "XACQUIRE", "XRELEASE"];

pub(super) type Evaluate<'a> = dyn Fn(OpCode, u32, u32, &[u64]) -> Option<u64> + 'a;

pub(super) enum Exit<T> {
    Jump(T),
    Branch {
        cond: VarnodeData,
        taken: T,
        other: T,
    },
    Switch {
        on: VarnodeData,
        cases: Vec<(u64, T)>,
        other: T,
    },
    Leave,
}

impl<T> Exit<T> {
    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> Exit<U> {
        match self {
            Exit::Jump(to) => Exit::Jump(f(to)),
            Exit::Branch { cond, taken, other } => Exit::Branch {
                cond,
                taken: f(taken),
                other: f(other),
            },
            Exit::Switch { on, cases, other } => Exit::Switch {
                on,
                cases: cases.into_iter().map(|(row, to)| (row, f(to))).collect(),
                other: f(other),
            },
            Exit::Leave => Exit::Leave,
        }
    }

    pub fn targets(&self) -> Vec<&T> {
        match self {
            Exit::Jump(to) => vec![to],
            Exit::Branch { taken, other, .. } => vec![taken, other],
            Exit::Switch { cases, other, .. } => {
                cases.iter().map(|(_, to)| to).chain([other]).collect()
            }
            Exit::Leave => Vec::new(),
        }
    }
}

type Key = Vec<Option<u64>>;

struct Node {
    at: At,
    facts: Facts,
}

pub(super) struct Block {
    pub at: At,
    pub ops: Vec<RawOp>,
    pub exit: Exit<usize>,
}

#[derive(Default)]
pub(super) struct Graph {
    pub blocks: Vec<Block>,
    pub states: usize,
    skipped: BTreeSet<u64>,
    pub undecided_tests: usize,
    pub open_jumps: usize,
    pub rounds: Rounds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Rounds {
    #[default]
    None,
    WithWorkInEach,
    OnlyDispatch,
}

impl Graph {
    pub fn instructions(&self) -> usize {
        let addresses: BTreeSet<u64> = self.blocks.iter().map(|b| b.at.0).collect();
        addresses.union(&self.skipped).count()
    }

    pub fn refusal(&self) -> Option<&'static str> {
        if self.states < FEWEST_STATES || self.rounds == Rounds::None {
            Some("no dispatcher found")
        } else if self.undecided_tests > 0 || self.open_jumps > 0 {
            Some("the dispatcher's state is not known everywhere")
        } else if self.rounds == Rounds::WithWorkInEach {
            Some("every round of the loop reads data or makes a call, as in a state machine")
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Undecided {
    sites: BTreeMap<Loc, BTreeSet<At>>,
    wanted: BTreeSet<Cause>,
    choosing: BTreeSet<At>,
    tests: BTreeSet<At>,
    jumps: BTreeSet<At>,
    here: Seen,
    in_a_row: Vec<(At, At, Vec<Loc>)>,
}

#[derive(Default)]
struct Seen {
    test: Option<At>,
    dispatched: bool,
    skipped: Option<(u64, u64)>,
    set_anew: Vec<Loc>,
    replaced: Vec<Loc>,
    returns_with_second_left_over: Option<bool>,
    flow: Vec<Flow>,
    node: usize,
}

struct Flow {
    from: Vec<Loc>,
    to: Option<Loc>,
}

impl Seen {
    fn demand_before(&self, mut demand: BTreeSet<Loc>) -> BTreeSet<Loc> {
        for flow in self.flow.iter().rev() {
            let wanted = match flow.to {
                Some(to) => {
                    let wanted = demand.iter().any(|loc| loc.overlaps(to));
                    demand.retain(|&loc| !to.covers(loc));
                    wanted
                }
                None => true,
            };
            if wanted {
                demand.extend(&flow.from);
            }
        }
        demand
    }
}

impl Undecided {
    fn tests_of_one_value<'a>(
        &'a self,
        loc: Loc,
        sites: &'a BTreeSet<At>,
    ) -> impl Iterator<Item = (At, At)> + 'a {
        let same_value = self.in_a_row.iter().filter(move |(a, b, set)| {
            let reset = set.iter().any(|s| s.overlaps(loc));
            !reset && sites.contains(a) && sites.contains(b)
        });
        same_value.map(|&(a, b, _)| (a, b))
    }

    fn tests_another_value_too(
        &self,
        sites: &BTreeSet<At>,
        state: Loc,
        tests_of_the_state: &BTreeSet<At>,
    ) -> bool {
        if sites.len() == tests_of_the_state.len() || !sites.is_superset(tests_of_the_state) {
            return false;
        }
        let extra = |at: &At| sites.contains(at) && !tests_of_the_state.contains(at);
        let back = self.in_a_row.iter();
        let mut back = back
            .filter(|(a, b, _)| extra(a) && tests_of_the_state.contains(b))
            .peekable();
        let sets_the_state = |set: &[Loc]| set.iter().any(|s| s.overlaps(state));
        back.peek().is_some() && back.all(|(_, _, set)| sets_the_state(set))
    }

    fn dispatch(&self, known_tests: usize, may_be_a_state: impl Fn(&Loc) -> bool) -> Vec<Loc> {
        let dispatches = |loc: Loc, sites: &BTreeSet<At>| {
            if sites.len() < FEWEST_TESTS {
                return false;
            }
            let mut pairs = BTreeSet::new();
            let same_value = self.tests_of_one_value(loc, sites);
            let mut distinct = same_value.filter(|&pair| pairs.insert(pair));
            distinct.nth(FEWEST_TESTS - 2).is_some()
        };
        let possible = self.sites.iter().filter(|(loc, _)| may_be_a_state(loc));
        let mut found: Vec<(&Loc, &BTreeSet<At>)> = possible
            .filter(|(&loc, sites)| dispatches(loc, sites))
            .collect();
        let all = found.clone();
        found.retain(|(_, sites)| {
            let mut narrower = all
                .iter()
                .filter(|(_, fewer)| SMALLEST_SHARE * fewer.len() >= sites.len());
            !narrower.any(|(&loc, fewer)| self.tests_another_value_too(sites, loc, fewer))
        });
        let follows_another = |sites: &BTreeSet<At>| {
            let mut larger = found.iter().filter(|(_, all)| all.len() > sites.len());
            larger.any(|(_, all)| !all.is_disjoint(sites))
        };
        let leading = found.iter().filter(|(_, sites)| !follows_another(sites));
        let most = found.iter().map(|(_, sites)| sites.len()).max();
        let most = most.unwrap_or(0).max(known_tests);
        let large = leading.filter(|(_, sites)| SMALLEST_SHARE * sites.len() >= most);
        large.map(|(&loc, _)| loc).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Called {
    Followed,
    Returns,
    NeverReturns,
}

#[derive(Default)]
struct Step {
    values: BTreeSet<u64>,
    inputs: BTreeSet<u64>,
}

impl Step {
    fn feeds_itself(&self) -> bool {
        2 * self.values.intersection(&self.inputs).count() >= self.values.len()
    }
}

#[derive(Clone)]
pub(super) struct Scratch {
    pub flag: VarnodeData,
    pub constants: Rc<AddrSpace>,
    pub code: Rc<AddrSpace>,
    pub second_return: VarnodeData,
    pub undefined: VarnodeData,
    pub rows: VarnodeData,
}

impl Scratch {
    fn go_to(&self, code: u64) -> RawOp {
        RawOp {
            opc: CPUI_BRANCH,
            out: None,
            ins: vec![VarnodeData {
                space: Some(Rc::clone(&self.code)),
                offset: code,
                size: self.code.get_addr_size(),
            }],
        }
    }

    fn forget_second_return(&self) -> RawOp {
        RawOp {
            opc: CPUI_COPY,
            out: Some(self.second_return.clone()),
            ins: vec![self.undefined.clone()],
        }
    }

    fn is_set(&self, vn: &VarnodeData) -> RawOp {
        let zero = VarnodeData {
            space: Some(Rc::clone(&self.constants)),
            offset: 0,
            size: vn.size,
        };
        RawOp {
            opc: CPUI_INT_NOTEQUAL,
            out: Some(self.flag.clone()),
            ins: vec![vn.clone(), zero],
        }
    }
}

pub(super) struct Walker<'a> {
    target: &'a dyn SymTarget,
    abi: &'a Abi,
    evaluate: &'a Evaluate<'a>,
    scratch: Scratch,
    entry: u64,
    tracked: Vec<Loc>,
    states: BTreeSet<Loc>,
    forks: BTreeSet<At>,
    tests: BTreeSet<At>,
    counters: BTreeSet<At>,
    steps: BTreeMap<At, Step>,
    needless_splits: BTreeSet<(At, Loc)>,
    nodes: Vec<Node>,
    index: BTreeMap<(At, Key), usize>,
    undecided: Undecided,
    dispatches: BTreeSet<At>,
    work: BTreeSet<u64>,
    steps_left: usize,
    came_from: BTreeMap<u64, BTreeSet<u64>>,
    tables: BTreeMap<At, Tried>,
    changes: BTreeMap<u64, usize>,
    kept: Option<BTreeMap<At, Vec<RawOp>>>,
    chains: dispatch::Chains,
    rooms: BTreeMap<At, u64>,
    quiet_callees: RefCell<BTreeMap<u64, bool>>,
    may_change_the_caller: Option<bool>,
}

type Successor = (At, Facts);

impl<'a> Walker<'a> {
    pub fn new(
        target: &'a dyn SymTarget,
        abi: &'a Abi,
        evaluate: &'a Evaluate<'a>,
        scratch: Scratch,
        entry: u64,
    ) -> Self {
        Self {
            target,
            abi,
            evaluate,
            scratch,
            entry,
            tracked: Vec::new(),
            states: BTreeSet::new(),
            forks: BTreeSet::new(),
            tests: BTreeSet::new(),
            counters: BTreeSet::new(),
            steps: BTreeMap::new(),
            needless_splits: BTreeSet::new(),
            nodes: Vec::new(),
            index: BTreeMap::new(),
            undecided: Undecided::default(),
            dispatches: BTreeSet::new(),
            work: BTreeSet::new(),
            steps_left: MAX_STEPS,
            came_from: BTreeMap::new(),
            tables: BTreeMap::new(),
            changes: BTreeMap::new(),
            kept: None,
            chains: dispatch::Chains::default(),
            rooms: BTreeMap::new(),
            quiet_callees: RefCell::default(),
            may_change_the_caller: None,
        }
    }

    fn is_quiet(&self, callee: u64) -> bool {
        if self.may_change_the_caller.is_some() {
            return false;
        }
        if let Some(&known) = self.quiet_callees.borrow().get(&callee) {
            return known;
        }
        let scratch = self.scratch.clone();
        let mut inside = Walker::new(self.target, self.abi, self.evaluate, scratch, callee);
        inside.steps_left = LONGEST_QUIET_CALLEE;
        inside.may_change_the_caller = Some(false);
        let explored = matches!(inside.explore(), Ok(None));
        let quiet = explored && inside.may_change_the_caller == Some(false);
        self.quiet_callees.borrow_mut().insert(callee, quiet);
        quiet
    }

    fn note_changes_for_the_caller(&mut self, facts: &Facts, op: &RawOp) {
        let Some(may_change) = self.may_change_the_caller else {
            return;
        };
        let outside = match op.opc {
            CPUI_CALL | CPUI_CALLIND | CPUI_BRANCHIND => true,
            CPUI_CALLOTHER => op.out.is_none() && !self.is_harmless(op),
            CPUI_STORE => match self.value(facts, &op.ins[1]) {
                Val::FrameAddress(at) => at + op.ins[2].size as i64 > 0,
                Val::Const(_) => false,
                _ => true,
            },
            _ => false,
        };
        self.may_change_the_caller = Some(may_change || outside);
    }

    fn is_harmless(&self, op: &RawOp) -> bool {
        let name = self.target.userop_name(op.ins[0].offset);
        name.is_some_and(|name| HARMLESS_OPERATIONS.contains(&name.as_str()))
    }

    pub fn run(&mut self) -> Result<Graph, String> {
        let mut accepted = None;
        for _ in 0..MAX_ROUNDS {
            let (graph, seen) = match self.round() {
                Ok(Some(settled)) => settled,
                Ok(None) if accepted.is_none() => continue,
                Ok(None) => break,
                Err(why) => return accepted.ok_or(why),
            };
            let size = graph.blocks.len();
            let smaller = |found: &Graph| graph.refusal().is_some() || found.blocks.len() < size;
            if let Some(accepted) = accepted.take_if(|found| smaller(found)) {
                return Ok(accepted);
            }
            if graph.refusal().is_some() {
                return Ok(graph);
            }
            let known = self.needless_splits.len();
            let needless = self.find_needless_splits(&graph.blocks, &seen);
            self.needless_splits.extend(needless);
            if self.needless_splits.len() == known {
                return Ok(graph);
            }
            accepted = Some(graph);
        }
        accepted.ok_or_else(|| "the state variables did not settle".into())
    }

    fn round(&mut self) -> Result<Option<(Graph, Vec<Seen>)>, String> {
        if let Some(counters) = self.explore()? {
            self.counters.extend(counters);
            return Ok(None);
        }
        let found = self.graph()?;
        Ok(if self.track_more() { None } else { Some(found) })
    }

    fn demand(&self, blocks: &[Block], seen: &[Seen]) -> Vec<BTreeSet<Loc>> {
        let mut demand = vec![BTreeSet::new(); blocks.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for (id, block) in blocks.iter().enumerate().rev() {
                let targets = block.exit.targets().into_iter();
                let after = targets.flat_map(|&to| demand[to].iter().copied()).collect();
                let before = seen[id].demand_before(after);
                changed |= before != demand[id];
                demand[id] = before;
            }
        }
        demand
    }

    fn find_needless_splits(&self, blocks: &[Block], seen: &[Seen]) -> BTreeSet<(At, Loc)> {
        let demand = self.demand(blocks, seen);
        let mut copies: BTreeMap<At, Vec<usize>> = BTreeMap::new();
        for (id, block) in blocks.iter().enumerate() {
            copies.entry(block.at).or_default().push(id);
        }
        let mut needless = BTreeSet::new();
        for (at, copies) in copies {
            let demanded: BTreeSet<Loc> = copies
                .iter()
                .flat_map(|&id| demand[id].iter().copied())
                .collect();
            let differs = |loc: Loc| {
                let held = |&id: &usize| self.nodes[seen[id].node].facts.read(loc);
                let first = copies.first().map(held);
                copies.iter().any(|id| Some(held(id)) != first)
            };
            let only_derived = |&loc: &Loc| !self.tracked.iter().any(|t| t.covers(loc));
            if demanded
                .iter()
                .any(|loc| only_derived(loc) && differs(*loc))
            {
                continue;
            }
            let idle = |tracked: &&Loc| !demanded.iter().any(|loc| loc.overlaps(**tracked));
            needless.extend(self.tracked.iter().filter(idle).map(|&loc| (at, loc)));
        }
        needless
    }

    fn values_per_step(&self) -> BTreeMap<At, usize> {
        let counted = |(at, step): (&At, &Step)| (*at, step.values.len());
        self.steps.iter().map(counted).collect()
    }

    fn fastest_counters(&self, earlier: &BTreeMap<At, usize>) -> Option<Vec<At>> {
        let grew = |at: &At, now: usize| now >= 3 * earlier.get(at).copied().unwrap_or(1);
        let growing = self
            .steps
            .iter()
            .map(|(at, step)| (at, step.values.len(), step.feeds_itself()))
            .filter(|&(at, count, _)| count >= FEWEST_COUNTS && grew(at, count));
        let feeding = growing.clone().filter(|&(_, _, feeds_itself)| feeds_itself);
        if let Some(most) = feeding.clone().map(|(_, count, _)| count).max() {
            let fastest = feeding.filter(|&(_, count, _)| 4 * count >= 3 * most);
            return Some(fastest.map(|(at, ..)| *at).collect());
        }
        let states = self.states.iter().map(|&state| self.values_held_in(state));
        let states = states.max().unwrap_or(0);
        let one = growing.max_by_key(|&(_, count, _)| count)?;
        (one.1 > states).then(|| vec![*one.0])
    }

    fn values_held_in(&self, loc: Loc) -> usize {
        let held = self.nodes.iter().map(|node| node.facts.read(loc));
        let constants = held.filter_map(|val| match val {
            Val::Const(c) => Some(c),
            _ => None,
        });
        constants.collect::<BTreeSet<u64>>().len()
    }

    fn entry_facts(&self) -> Facts {
        let mut facts = Facts::default();
        facts.write(self.stack_pointer(), Val::FrameAddress(0));
        if let Some(df) = self.abi.df {
            let at = df as i64;
            facts.write(
                Loc {
                    place: Place::Register,
                    at,
                    size: 1,
                },
                Val::Const(0),
            );
        }
        facts
    }

    fn stack_pointer(&self) -> Loc {
        Loc {
            place: Place::Register,
            at: self.abi.sp as i64,
            size: self.abi.ptr_size,
        }
    }

    fn first_return(&self) -> Loc {
        Loc {
            at: self.abi.return_reg as i64,
            ..self.stack_pointer()
        }
    }

    fn explore(&mut self) -> Result<Option<Vec<At>>, String> {
        self.nodes.clear();
        self.index.clear();
        self.steps.clear();
        self.came_from.clear();
        self.tables.clear();
        self.changes.clear();
        self.kept = None;
        self.chains = dispatch::Chains::find(self);
        let mut earlier = BTreeMap::new();
        let mut checks = NODES_AT_CHECKS.iter().peekable();
        let (mut pending, mut sweep) = (BTreeSet::new(), 0);
        let entry = (self.entry, 0);
        self.arrive(entry, self.entry_facts(), &mut pending);
        while self.steps_left > 0 {
            self.steps_left -= 1;
            let ahead = pending.range(sweep..).next().or(pending.first());
            let Some(id) = ahead.copied() else {
                let changed = self.jumps_with_other_cases_now();
                if changed.is_empty() {
                    return Ok(None);
                }
                let nodes = self.nodes.iter().enumerate();
                let again = nodes.filter(|(_, node)| changed.contains(&node.at.0));
                pending.extend(again.map(|(id, _)| id));
                continue;
            };
            pending.remove(&id);
            sweep = id + 1;
            let (at, facts) = (self.nodes[id].at, self.nodes[id].facts.clone());
            self.undecided.here = Seen::default();
            let (_, exit) = self.step(at, facts, false)?;
            for (to, facts) in successors(exit) {
                if to.1 == 0 {
                    self.came_from.entry(to.0).or_default().insert(at.0);
                }
                self.arrive(to, facts, &mut pending);
            }
            if checks
                .next_if(|&&nodes| self.nodes.len() >= nodes)
                .is_some()
            {
                if !earlier.is_empty() {
                    let counters = self.fastest_counters(&earlier);
                    if counters.is_some() {
                        return Ok(counters);
                    }
                }
                if checks.peek().is_none() {
                    return Err("the function has too many states".into());
                }
                earlier = self.values_per_step();
            }
        }
        Err("the walk took too many steps".into())
    }

    fn key_of(&self, at: At, facts: &Facts) -> Key {
        let constant = |&loc: &Loc| match facts.read(loc) {
            Val::Const(c) if !self.needless_splits.contains(&(at, loc)) => Some(c),
            _ => None,
        };
        self.tracked.iter().map(constant).collect()
    }

    fn arrive(&mut self, at: At, facts: Facts, pending: &mut BTreeSet<usize>) {
        let key = self.key_of(at, &facts);
        match self.index.get(&(at, key.clone())) {
            Some(&id) => {
                if !self.nodes[id].facts.join(&facts) {
                    return;
                }
                pending.insert(id);
            }
            None => {
                let id = self.nodes.len();
                self.index.insert((at, key), id);
                self.nodes.push(Node { at, facts });
                pending.insert(id);
            }
        }
        // Only table paths whose entry facts changed can have new inputs.
        if at.1 == 0 && !self.tables.is_empty() {
            *self.changes.entry(at.0).or_default() += 1;
        }
    }

    fn rounds(&self, blocks: &[Block]) -> Rounds {
        let mut next: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        let mut copies: BTreeMap<u64, usize> = BTreeMap::new();
        for block in blocks {
            *copies.entry(block.at.0).or_default() += 1;
            let to = block.exit.targets().into_iter().map(|&to| blocks[to].at);
            let elsewhere = to.filter(|to| to.1 == 0).map(|to| to.0);
            next.entry(block.at.0).or_default().extend(elsewhere);
        }
        let comes_back = |start: u64, without: u64| {
            let mut seen = BTreeSet::from([without]);
            let mut pending = vec![start];
            while let Some(at) = pending.pop() {
                for &to in next.get(&at).into_iter().flatten() {
                    if to == start {
                        return true;
                    }
                    if seen.insert(to) {
                        pending.push(to);
                    }
                }
            }
            false
        };
        let dispatches = self.dispatches.iter().map(|at| at.0);
        let looping = dispatches.filter(|&at| comes_back(at, at));
        let Some(dispatcher) = looping.max_by_key(|at| copies.get(at)) else {
            return Rounds::None;
        };
        if self.work.iter().any(|&at| !comes_back(dispatcher, at)) {
            Rounds::WithWorkInEach
        } else {
            Rounds::OnlyDispatch
        }
    }

    fn tests_in_a_row(&self, blocks: &[Block], seen: &[Seen]) -> Vec<(At, At, Vec<Loc>)> {
        let next_test = |from: usize| {
            let (mut at, mut set) = (from, Vec::new());
            for _ in 0..FARTHEST_NEXT_TEST {
                set.extend(&seen[at].set_anew);
                match blocks[at].exit {
                    _ if self.work.contains(&blocks[at].at.0) => return None,
                    Exit::Jump(to) => at = to,
                    Exit::Branch { .. } => return seen[at].test.map(|test| (test, set)),
                    Exit::Switch { .. } | Exit::Leave => return None,
                }
            }
            None
        };
        let mut pairs = Vec::new();
        for (block, seen) in blocks.iter().zip(seen) {
            let Some(test) = seen.test else { continue };
            let followers = block.exit.targets().into_iter().map(|&to| next_test(to));
            let others = followers.flatten().filter(|(next, _)| *next != test);
            pairs.extend(others.map(|(next, set)| (test, next, set)));
        }
        pairs
    }

    fn states_with_own_code(
        &self,
        state: Loc,
        values: &[Option<u64>],
        blocks: &[Block],
        seen: &[Seen],
    ) -> usize {
        // Keep the original instruction horizon even across a shortcut. A
        // skipped pair is one CMP and one dispatching JNZ. The latter sets
        // the code address to the next CMP, including on the last step.
        let code_of = |from: usize, mut left: usize| {
            let (mut at, mut code) = (from, from);
            while left > 0 {
                left -= 1;
                let replaced = seen[at].replaced.iter().any(|r| r.overlaps(state));
                match blocks[at].exit {
                    Exit::Jump(to) if at == from || !replaced => {
                        if let Some((start, end)) = seen[at].skipped {
                            let skipped = self.chains.prefix(start, end);
                            if left < skipped.len() {
                                return (skipped[left & !1], 0);
                            }
                            left -= skipped.len();
                        }
                        if seen[at].dispatched {
                            code = to;
                        }
                        at = to;
                    }
                    _ => break,
                }
            }
            blocks[code].at
        };
        let dispatched = (0..blocks.len()).filter(|&id| seen[id].dispatched);
        let (mut different, mut codes) = (BTreeSet::new(), BTreeSet::new());
        let mut longest = BTreeMap::<u64, u64>::new();
        for (id, value) in dispatched.filter_map(|id| Some((id, values[id]?))) {
            different.insert(value);
            codes.insert(code_of(id, FARTHEST_NEXT_TEST));
            let (Some((start, end)), Exit::Jump(to)) = (seen[id].skipped, &blocks[id].exit) else {
                continue;
            };
            // Only the last few skipped jumps can see beyond the prefix.
            // Earlier ones end inside it and can be counted once per chain.
            let n = self.chains.prefix(start, end).len();
            for distance in (1..=n.min(FARTHEST_NEXT_TEST)).step_by(2) {
                codes.insert(code_of(*to, FARTHEST_NEXT_TEST - distance));
            }
            let farthest = longest.entry(start).or_default();
            *farthest = (*farthest).max(end);
        }
        for (start, end) in longest {
            let prefix = self.chains.prefix(start, end);
            codes.extend(
                prefix
                    .iter()
                    .skip(FARTHEST_NEXT_TEST)
                    .step_by(2)
                    .map(|&at| (at, 0)),
            );
        }
        if 2 * codes.len() >= different.len() {
            codes.len()
        } else {
            0
        }
    }

    fn graph(&mut self) -> Result<(Graph, Vec<Seen>), String> {
        self.undecided = Undecided::default();
        self.dispatches.clear();
        self.work.clear();
        let mut numbers = BTreeMap::from([(0, 0)]);
        let mut order = vec![0];
        let mut blocks = Vec::new();
        let mut seen = Vec::new();
        while let Some(&id) = order.get(blocks.len()) {
            let (at, facts) = (self.nodes[id].at, self.nodes[id].facts.clone());
            self.undecided.here = Seen {
                node: id,
                ..Seen::default()
            };
            let (ops, exit) = self.step(at, facts, true)?;
            seen.push(std::mem::take(&mut self.undecided.here));
            let exit = exit.map(|(to, facts)| {
                let id = self.index[&(to, self.key_of(to, &facts))];
                *numbers.entry(id).or_insert_with(|| {
                    order.push(id);
                    order.len() - 1
                })
            });
            blocks.push(Block { at, ops, exit });
        }
        self.undecided.in_a_row = self.tests_in_a_row(&blocks, &seen);
        let states = (0..self.tracked.len()).map(|tracked| {
            let values: Vec<Option<u64>> = order
                .iter()
                .map(
                    |&id| match self.nodes[id].facts.read(self.tracked[tracked]) {
                        Val::Const(value) => Some(value),
                        _ => None,
                    },
                )
                .collect();
            self.states_with_own_code(self.tracked[tracked], &values, &blocks, &seen)
        });
        let states = states.max().unwrap_or(0);
        let mut returns = seen.iter().filter_map(|s| s.returns_with_second_left_over);
        if returns.all(|left_over| left_over) {
            for (block, seen) in blocks.iter_mut().zip(&seen) {
                if seen.returns_with_second_left_over.is_some() {
                    let before_the_return = block.ops.len() - 1;
                    let forget = self.scratch.forget_second_return();
                    block.ops.insert(before_the_return, forget);
                }
            }
        }
        let mut farthest = BTreeMap::<u64, u64>::new();
        for (start, end) in seen.iter().filter_map(|s| s.skipped) {
            let last = farthest.entry(start).or_default();
            *last = (*last).max(end);
        }
        let skipped = farthest
            .into_iter()
            .flat_map(|(start, end)| self.chains.prefix(start, end).iter().copied())
            .collect();
        let graph = Graph {
            skipped,
            states,
            undecided_tests: self.undecided.tests.intersection(&self.dispatches).count(),
            open_jumps: self.undecided.jumps.len(),
            rounds: self.rounds(&blocks),
            blocks,
        };
        Ok((graph, seen))
    }

    fn is_flag(&self, loc: Loc) -> bool {
        let (first, last) = self.abi.flag_regs;
        loc.place == Place::Register && (first as i64..=last as i64).contains(&loc.at)
    }

    fn note_choice(&mut self, to: Option<Loc>, val: &Val) {
        let Some(to) = to else { return };
        let derived = |cause: &Cause| matches!(cause, Cause::Merge(loc) if loc.overlaps(to));
        if !val
            .causes()
            .is_some_and(|causes| causes.iter().any(derived))
        {
            self.undecided.here.set_anew.push(to);
        }
        let Val::DecidedBy(causes) = val else { return };
        let mut states = self.tracked.iter().filter(|&&loc| !self.is_flag(loc));
        if states.any(|state| state.overlaps(to)) {
            self.undecided.choosing.extend(flags_among(causes));
        }
    }

    fn track_more(&mut self) -> bool {
        let may_be_a_state = |loc: &Loc| !self.is_flag(*loc) && !self.tracked.contains(loc);
        let dispatch = self.undecided.dispatch(self.tests.len(), may_be_a_state);
        let undecided = std::mem::take(&mut self.undecided);
        let (mut wanted, choosing) = (undecided.wanted.clone(), &undecided.choosing);
        let known_states = self.states.len();
        self.states.extend(&dispatch);
        wanted.extend(dispatch.into_iter().map(Cause::Merge));
        let mut more = self.states.len() > known_states;
        for cause in wanted {
            more |= match cause {
                Cause::Flag(at) => choosing.contains(&at) && self.forks.insert(at),
                Cause::Merge(loc) if self.tracked.contains(&loc) => false,
                Cause::Merge(loc) => {
                    self.tracked.push(loc);
                    true
                }
            };
        }
        let known = self.tests.len();
        let states = self.tracked.iter().filter(|&&loc| !self.is_flag(loc));
        let tested = states.filter_map(|loc| Some((*loc, undecided.sites.get(loc)?)));
        let tests = tested.flat_map(|(loc, sites)| undecided.tests_of_one_value(loc, sites));
        let tests: Vec<At> = tests.flat_map(|(a, b)| [a, b]).collect();
        self.tests.extend(tests);
        more | (self.tests.len() > known)
    }

    fn step(
        &mut self,
        at: At,
        mut facts: Facts,
        emit: bool,
    ) -> Result<(Vec<RawOp>, Exit<Successor>), String> {
        let elsewhere = at.1 == 0 && at.0 != self.entry && self.target.is_function_entry(at.0);
        if elsewhere {
            self.may_change_the_caller = self.may_change_the_caller.map(|_| true);
            return Ok((vec![self.scratch.go_to(at.0)], Exit::Leave));
        }
        let unreadable = |_| format!("the instruction at {:#x} could not be read", at.0);
        let insn = self.target.lift(at.0).map_err(unreadable)?;
        facts.forget_atoms_set_again(at);
        let mut copied = Vec::new();
        let mut i = at.1;
        while let Some(op) = insn.ops.get(i) {
            let here = (at.0, i);
            let next = after(&insn, i);
            // Exploration needs the transfer function only. Graph replay keeps
            // the operations and traces the dependencies of each output.
            if emit {
                copied.extend(self.rows_kept_at(here));
                self.note_flow(&facts, op, here);
                if !matches!(op.opc, CPUI_BRANCH | CPUI_CBRANCH | CPUI_BRANCHIND) {
                    copied.push(op.clone());
                }
            }
            self.note_second_return_read(&mut facts, &insn, i);
            self.note_changes_for_the_caller(&facts, op);
            match op.opc {
                CPUI_BRANCH => {
                    return Ok((copied, Exit::Jump(leaving(destination(&insn, i), facts))));
                }
                CPUI_CBRANCH => match self.value(&facts, &op.ins[1]) {
                    Val::Const(holds) => {
                        if self.tests.contains(&here) {
                            self.dispatches.insert(here);
                            self.undecided.here.dispatched = true;
                            facts.results_set = SetSinceDispatch::default();
                        }
                        if holds != 0 {
                            let mut to = destination(&insn, i);
                            if to.1 == 0 && self.tests.contains(&here) {
                                if let Some(selected) = self.chains.select(self, to.0, &mut facts) {
                                    if emit && selected != to.0 {
                                        self.undecided.here.skipped = Some((to.0, selected));
                                    }
                                    to.0 = selected;
                                }
                            }
                            return Ok((copied, Exit::Jump(leaving(to, facts))));
                        }
                    }
                    val => {
                        self.note_undecided_test(&facts, here, &val);
                        let cond = op.ins[1].clone();
                        let to = destination(&insn, i);
                        return Ok((copied, self.branch(cond, to, next, facts)));
                    }
                },
                CPUI_BRANCHIND => {
                    let val = self.value(&facts, &op.ins[0]);
                    if let Val::Const(to) = val {
                        self.dispatches.insert(here);
                        self.undecided.here.dispatched = true;
                        facts.results_set = SetSinceDispatch::default();
                        return Ok((copied, Exit::Jump(leaving((to, 0), facts))));
                    }
                    let causes = val.causes().unwrap_or_default();
                    if let Some(found) = self.cases_of(here).filter(|_| causes.is_empty()) {
                        let (cases, other) = split_by_target(&found.rows);
                        let to = |to: u64| leaving((to, 0), facts.clone());
                        let exit = Exit::Switch {
                            on: found.kept_in.clone(),
                            cases: cases.into_iter().map(|(row, at)| (row, to(at))).collect(),
                            other: to(other),
                        };
                        return Ok((copied, exit));
                    }
                    self.undecided.choosing.extend(flags_among(&causes));
                    self.undecided.wanted.extend(causes);
                    if !self.jumps_through_a_pointer(&facts, &insn, i) {
                        self.undecided.jumps.insert(here);
                    }
                    if emit {
                        copied.push(op.clone());
                    }
                    return Ok((copied, Exit::Leave));
                }
                CPUI_RETURN => {
                    let second = self.location(&self.scratch.second_return);
                    let constant = second.is_some_and(|loc| facts.read(loc).is_constant());
                    let set = facts.results_set;
                    let from_before = facts.second_return.any && set.first && !set.second;
                    let left_over =
                        from_before || constant && facts.second_return.only_for_dispatch();
                    self.undecided.here.returns_with_second_left_over = Some(left_over);
                    return Ok((copied, Exit::Leave));
                }
                CPUI_CALL | CPUI_CALLIND => {
                    let called = self.call(&mut facts, &insn, i);
                    facts.results_set = SetSinceDispatch {
                        first: true,
                        second: true,
                    };
                    if called != Called::Followed {
                        self.work.insert(at.0);
                    }
                    if called == Called::NeverReturns {
                        return Ok((copied, Exit::Leave));
                    }
                }
                CPUI_STORE => {
                    if self.leaves_the_frame(&facts, op) {
                        self.work.insert(at.0);
                    }
                    if let Some(loc) = self.constant_stored(&facts, op) {
                        self.undecided.here.replaced.push(loc);
                    }
                    let slot = self.slot_at(&facts, &op.ins[1], op.ins[2].size);
                    let stored = self.value(&facts, &op.ins[2]);
                    let choices = self.choices_stored(&facts, op);
                    if let (Some(slot), Some(choices)) = (slot, &choices) {
                        if self.states.contains(&slot) {
                            self.undecided.here.replaced.push(slot);
                            let exit = self.one_by_one(slot, &op.ins[2], choices, next, &facts);
                            return Ok((copied, exit));
                        }
                    }
                    self.note_choice(slot, &stored);
                    let bits = self.bits_of(&mut facts, &op.ins[2], here, 2);
                    self.store(&mut facts, op);
                    if let (Some(slot), Some(bits)) = (slot, bits) {
                        if !stored.is_constant() && !stored.points_into_frame() {
                            facts.set_bits(slot, bits);
                        }
                    }
                    if let (Some(slot), Some(choices)) = (slot, choices) {
                        facts.set_choices(slot, choices.results());
                    }
                }
                _ => {
                    if op.opc == CPUI_LOAD && self.leaves_the_frame(&facts, op) {
                        self.work.insert(at.0);
                    }
                    if op.opc == CPUI_CALLOTHER {
                        self.user_operation(&mut facts, op);
                    }
                    let Some(out) = &op.out else {
                        i += 1;
                        continue;
                    };
                    if let Some(old_top) = self.aligned_from(&facts, op) {
                        facts.end_frames_below(old_top);
                        facts.aligned_below = Some(old_top);
                        facts.write(self.stack_pointer(), Val::FrameAddress(ALIGNED_FRAME));
                        i += 1;
                        continue;
                    }
                    let (val, bits) = self.outcome(&mut facts, op, here);
                    let val = self.counted(&facts, op, here, val);
                    let splits = self.forks.contains(&here)
                        && val == Val::DecidedBy(BTreeSet::from([Cause::Flag(here)]));
                    if splits {
                        let mut exit = self.branch(out.clone(), next, next, facts);
                        if let Exit::Branch { cond, .. } = &mut exit {
                            if cond.size != self.scratch.flag.size {
                                copied.push(self.scratch.is_set(cond));
                                *cond = self.scratch.flag.clone();
                            }
                        }
                        return Ok((copied, exit));
                    }
                    let to = self.location(out);
                    if val.is_constant() && !self.changes_in_place(op) {
                        self.undecided.here.replaced.extend(to);
                    }
                    let chosen = matches!(val, Val::DecidedBy(_));
                    let choices = self.choices_computed(&facts, op).filter(|_| chosen);
                    if let (Some(to), Some(choices)) = (to, &choices) {
                        if self.states.contains(&to) {
                            self.undecided.here.replaced.push(to);
                            let exit = self.one_by_one(to, out, choices, next, &facts);
                            return Ok((copied, exit));
                        }
                    }
                    self.note_choice(to, &val);
                    self.assign(&mut facts, out, val);
                    if let (Some(to), Some(bits)) = (to, bits) {
                        facts.set_bits(to, bits);
                    }
                    if let (Some(to), Some(choices)) = (to, choices) {
                        facts.set_choices(to, choices.results());
                    }
                }
            }
            i += 1;
        }
        let next = (at.0 + insn.len as u64, 0);
        Ok((copied, Exit::Jump(leaving(next, facts))))
    }

    fn branch(&self, cond: VarnodeData, taken: At, other: At, facts: Facts) -> Exit<Successor> {
        let given = |to: At, holds: u64| {
            let mut facts = facts.clone();
            self.assign(&mut facts, &cond, Val::Const(holds));
            leaving(to, facts)
        };
        Exit::Branch {
            taken: given(taken, 1),
            other: given(other, 0),
            cond,
        }
    }

    fn changes_in_place(&self, op: &RawOp) -> bool {
        let out = op.out.as_ref().and_then(|vn| self.location(vn));
        let mut inputs = op.ins.iter().filter_map(|vn| self.location(vn));
        out.is_some_and(|out| inputs.any(|from| from.overlaps(out)))
    }

    fn counted(&mut self, facts: &Facts, op: &RawOp, here: At, val: Val) -> Val {
        if self.counters.contains(&here) && !val.points_into_frame() {
            return Val::Unknown;
        }
        if let (Val::Const(c), false) = (&val, matches!(op.opc, CPUI_COPY | CPUI_LOAD)) {
            let named = op.ins.iter().filter(|vn| space_of(vn) != Space::Const);
            let inputs: Vec<Val> = named.map(|vn| self.value(facts, vn)).collect();
            let inputs = inputs.iter().filter_map(|val| match val {
                Val::Const(input) if input != c => Some(*input),
                _ => None,
            });
            let step = self.steps.entry(here).or_default();
            step.values.insert(*c);
            step.inputs.extend(inputs);
        }
        val
    }

    fn leaves_the_frame(&self, facts: &Facts, op: &RawOp) -> bool {
        matches!(
            self.value(facts, &op.ins[1]),
            Val::Unknown | Val::DecidedBy(_)
        )
    }

    fn jumps_through_a_pointer(&self, facts: &Facts, insn: &LiftedInsn, i: usize) -> bool {
        let to = &insn.ops[i].ins[0];
        let loaded = insn.ops[..i]
            .iter()
            .rev()
            .find(|op| op.out.as_ref() == Some(to));
        loaded.is_some_and(|op| op.opc == CPUI_LOAD && self.value(facts, &op.ins[1]).is_constant())
    }

    fn is_second_return(&self, vn: &VarnodeData) -> bool {
        let second = &self.scratch.second_return;
        space_of(vn) == Space::Register
            && vn.offset < second.offset + second.size as u64
            && second.offset < vn.offset + vn.size as u64
    }

    fn note_second_return_read(&self, facts: &mut Facts, insn: &LiftedInsn, i: usize) {
        let op = &insn.ops[i];
        let written = |op: &RawOp| op.out.as_ref().is_some_and(|o| self.is_second_return(o));
        let read = op.ins.iter().any(|vn| self.is_second_return(vn));
        if read && !insn.ops[..i].iter().any(written) {
            let settled = match op.opc {
                CPUI_STORE => !self.leaves_the_frame(facts, op),
                CPUI_CALL | CPUI_CALLIND | CPUI_RETURN => false,
                CPUI_CBRANCH => self.value(facts, &op.ins[1]).is_constant(),
                CPUI_BRANCHIND => self.value(facts, &op.ins[0]).is_constant(),
                _ => self.outcome(facts, op, (insn.addr, i)).0.is_constant(),
            };
            facts.second_return.note(settled);
        }
        if written(op) {
            facts.second_return = Reads::default();
            facts.results_set.second = true;
        }
        let result = op.out.as_ref().and_then(|out| self.location(out));
        if result.is_some_and(|out| out.overlaps(self.first_return())) && !self.changes_in_place(op)
        {
            facts.results_set.first = true;
        }
    }

    fn note_flow(&mut self, facts: &Facts, op: &RawOp, here: At) {
        let in_the_frame = |ptr: &VarnodeData, size: u32| self.slot_at(facts, ptr, size);
        let to = match op.opc {
            CPUI_STORE => in_the_frame(&op.ins[1], op.ins[2].size),
            _ => op.out.as_ref().and_then(|out| self.location(out)),
        };
        let decides = self.tests.contains(&here) || op.opc == CPUI_BRANCHIND;
        if to.is_none() && !decides {
            return;
        }
        let constant = |loc: &Loc| facts.read(*loc).is_constant();
        let named = op.ins.iter().filter_map(|vn| self.location(vn));
        let mut from: Vec<Loc> = named.filter(constant).collect();
        if let (CPUI_LOAD, Some(out)) = (op.opc, &op.out) {
            from.extend(in_the_frame(&op.ins[1], out.size).filter(constant));
        }
        self.undecided.here.flow.push(Flow { from, to });
    }

    fn note_undecided_test(&mut self, facts: &Facts, here: At, val: &Val) {
        self.undecided.here.test = Some(here);
        if self.tests.contains(&here) {
            self.undecided.tests.insert(here);
        }
        let Val::DecidedBy(causes) = val else { return };
        if self.tests.contains(&here) {
            self.undecided.wanted.extend(causes);
        }
        for cause in causes {
            if let Cause::Merge(loc) = cause {
                let choices = facts.choices(*loc);
                if choices.is_some_and(|choices| choices.len() < FEWEST_STATES) {
                    continue;
                }
                let sites = self.undecided.sites.entry(*loc).or_default();
                sites.insert(here);
            }
        }
    }

    fn location(&self, vn: &VarnodeData) -> Option<Loc> {
        let place = match space_of(vn) {
            Space::Register => Place::Register,
            Space::Unique => Place::Temporary,
            _ => return None,
        };
        let size = u8::try_from(vn.size).ok()?;
        Some(Loc {
            place,
            at: vn.offset as i64,
            size,
        })
    }

    fn value(&self, facts: &Facts, vn: &VarnodeData) -> Val {
        if space_of(vn) == Space::Const {
            return if vn.size <= 8 {
                Val::Const(vn.offset & calc_mask(vn.size as i32))
            } else {
                Val::Unknown
            };
        }
        if space_of(vn) == Space::Ram {
            let fixed = self.image_constant(vn.offset, vn.size);
            return fixed.map_or(Val::Unknown, Val::Const);
        }
        self.location(vn)
            .map_or(Val::Unknown, |loc| facts.read(loc))
    }

    fn assign(&self, facts: &mut Facts, out: &VarnodeData, val: Val) {
        match self.location(out) {
            Some(loc) => facts.write(loc, val),
            None if val.points_into_frame() => facts.let_frame_escape(),
            None => {}
        }
    }

    fn frame_loc(&self, at: i64, size: u32) -> Option<Loc> {
        let size = u8::try_from(size).ok()?;
        Some(Loc {
            place: Place::Frame,
            at,
            size,
        })
    }

    fn slot(&self, facts: &Facts, at: i64, size: u32) -> Option<Loc> {
        let aligned = (ALIGNED_FRAME - LARGEST_FRAME..ALIGNED_FRAME + LARGEST_FRAME).contains(&at);
        let apart = match facts.aligned_below {
            Some(_) if aligned => at + size as i64 <= ALIGNED_FRAME,
            Some(old_top) => at >= old_top,
            None => true,
        };
        self.frame_loc(at, size).filter(|_| apart)
    }

    fn slot_at(&self, facts: &Facts, ptr: &VarnodeData, size: u32) -> Option<Loc> {
        match self.value(facts, ptr) {
            Val::FrameAddress(at) => self.slot(facts, at, size),
            _ => None,
        }
    }

    fn constant_stored(&self, facts: &Facts, op: &RawOp) -> Option<Loc> {
        let constant = self.value(facts, &op.ins[2]).is_constant();
        let slot = self.slot_at(facts, &op.ins[1], op.ins[2].size);
        slot.filter(|_| constant)
    }

    fn bits_of(
        &self,
        facts: &mut Facts,
        vn: &VarnodeData,
        here: At,
        input: usize,
    ) -> Option<Rc<Bits>> {
        if vn.size > 8 {
            return None;
        }
        if let Val::Const(c) = self.value(facts, vn) {
            return Some(Rc::new(Bits::constant(c)));
        }
        let loc = self.location(vn);
        if let Some(known) = loc.and_then(|loc| facts.bits(loc)) {
            return Some(known);
        }
        let atom = Atom {
            at: here,
            input: Some(input),
        };
        let bits = Rc::new(Bits::of(atom, calc_mask(vn.size as i32)));
        if let Some(loc) = loc {
            facts.set_bits(loc, Rc::clone(&bits));
        }
        Some(bits)
    }

    fn bits_loaded(&self, facts: &mut Facts, op: &RawOp, here: At, size: u32) -> Rc<Bits> {
        let slot = self.slot_at(facts, &op.ins[1], size);
        if let Some(known) = slot.and_then(|slot| facts.bits(slot)) {
            return known;
        }
        let atom = Atom {
            at: here,
            input: None,
        };
        let bits = Rc::new(Bits::of(atom, calc_mask(size as i32)));
        if let Some(slot) = slot {
            facts.set_bits(slot, Rc::clone(&bits));
        }
        bits
    }

    fn outcome(&self, facts: &mut Facts, op: &RawOp, here: At) -> (Val, Option<Rc<Bits>>) {
        let val = self.result(facts, op, here);
        let out = op.out.as_ref().map_or(0, |vn| vn.size);
        if val.is_constant() || val.points_into_frame() || out > 8 {
            return (val, None);
        }
        let bits = if op.opc == CPUI_LOAD {
            Some(self.bits_loaded(facts, op, here, out))
        } else {
            let inputs = op.ins.iter().enumerate();
            let inputs: Option<Vec<Rc<Bits>>> = inputs
                .map(|(input, vn)| self.bits_of(facts, vn, here, input))
                .collect();
            let atom = Atom {
                at: here,
                input: None,
            };
            let width = op.ins.first().map_or(0, |vn| vn.size);
            inputs.map(|inputs| Rc::new(Bits::result(op.opc, out, width, &inputs, atom)))
        };
        match bits.as_ref().and_then(|bits| bits.as_constant()) {
            Some(settled) => (Val::Const(settled), None),
            None => (val, bits),
        }
    }

    fn store(&self, facts: &mut Facts, op: &RawOp) {
        let (ptr, val) = (self.value(facts, &op.ins[1]), self.value(facts, &op.ins[2]));
        match ptr {
            Val::FrameAddress(at) => match self.slot(facts, at, op.ins[2].size) {
                Some(loc) => facts.write(loc, val),
                None => facts.forget_frame(),
            },
            _ => {
                if val.points_into_frame() {
                    facts.let_frame_escape();
                }
                let may_hit_the_frame = ptr == Val::SomeFrameAddress || facts.frame_escaped();
                if may_hit_the_frame && !matches!(ptr, Val::Const(_)) {
                    facts.forget_frame();
                }
            }
        }
    }

    fn load(&self, facts: &Facts, op: &RawOp, size: u32) -> Val {
        match self.value(facts, &op.ins[1]) {
            Val::FrameAddress(at) => self
                .slot(facts, at, size)
                .map_or(Val::Unknown, |loc| facts.read(loc)),
            Val::Const(at) => self
                .image_constant(at, size)
                .map_or(Val::Unknown, Val::Const),
            Val::DecidedBy(causes) => Val::DecidedBy(causes),
            Val::SomeFrameAddress if size == self.abi.ptr_size as u32 => Val::SomeFrameAddress,
            _ => Val::Unknown,
        }
    }

    fn image_constant(&self, at: u64, size: u32) -> Option<u64> {
        let mut bytes = [0u8; 8];
        let bytes = bytes.get_mut(..size as usize)?;
        let filled_by_the_loader = self.target.is_function_entry(at);
        let fixed = !filled_by_the_loader && self.target.holds_fixed_bytes(at, size);
        if !fixed || !self.target.read_bytes(at, bytes) {
            return None;
        }
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |value, &b| value << 8 | b as u64),
        )
    }

    fn survives_a_call(&self, loc: Loc) -> bool {
        let preserved = |&(at, size): &(u64, u8)| Loc {
            place: Place::Register,
            at: at as i64,
            size,
        };
        let mut preserved = self.abi.callee_saved.iter().map(preserved);
        preserved.any(|register| register.covers(loc))
    }

    fn bytes_popped_by_return(&self, insn: &LiftedInsn) -> Option<i64> {
        let (last, before) = insn.ops.split_last()?;
        if last.opc != CPUI_RETURN {
            return None;
        }
        let mut facts = self.entry_facts();
        for (i, op) in before.iter().enumerate() {
            let val = self.result(&facts, op, (insn.addr, i));
            self.assign(&mut facts, op.out.as_ref()?, val);
        }
        match facts.read(self.stack_pointer()) {
            Val::FrameAddress(popped) => Some(popped),
            _ => None,
        }
    }

    fn register_taking_the_return_address(&self, callee: u64) -> Option<(VarnodeData, i64)> {
        let first = self.target.lift(callee).ok()?;
        let then = self.target.lift(callee + first.len as u64).ok()?;
        let popped = self.bytes_popped_by_return(&then)?;
        let from_the_stack = |vn: &VarnodeData| {
            self.location(vn)
                .is_some_and(|loc| loc == self.stack_pointer())
        };
        let mut taken: Option<VarnodeData> = None;
        for op in &first.ops {
            let out = op.out.as_ref()?;
            let passes_on = match op.opc {
                CPUI_LOAD => from_the_stack(&op.ins[1]),
                CPUI_COPY => taken.as_ref() == Some(&op.ins[0]),
                _ => false,
            };
            if !passes_on || out.size != self.abi.ptr_size as u32 {
                return None;
            }
            taken = Some(out.clone());
        }
        taken
            .filter(|vn| space_of(vn) == Space::Register && !from_the_stack(vn))
            .map(|register| (register, popped))
    }

    fn after_a_simple_callee(&self, facts: &Facts, callee: u64) -> Option<(Facts, Called)> {
        let writes_the_frame = |facts: &Facts, op: &RawOp| {
            op.opc == CPUI_STORE && self.value(facts, &op.ins[1]).points_into_frame()
        };
        let Val::FrameAddress(returns_at) = facts.read(self.stack_pointer()) else {
            return None;
        };
        let (mut facts, mut at, mut writes) = (facts.clone(), callee, false);
        for _ in 0..LONGEST_SIMPLE_CALLEE {
            facts.forget_temporaries();
            let insn = self.target.lift(at).ok()?;
            at += insn.len as u64;
            for (i, op) in insn.ops.iter().enumerate() {
                match op.opc {
                    CPUI_RETURN => {
                        facts.forget_temporaries();
                        let Val::FrameAddress(sp) = facts.read(self.stack_pointer()) else {
                            return None;
                        };
                        if facts.read(self.first_return()).points_into_frame() {
                            facts.let_frame_escape();
                        }
                        facts.forget(|loc| {
                            loc.place == Place::Register && !self.survives_a_call(loc)
                        });
                        facts.end_frames_below(sp);
                        let called = if writes {
                            Called::Followed
                        } else {
                            Called::Returns
                        };
                        return (sp > returns_at).then_some((facts, called));
                    }
                    CPUI_BRANCH if space_of(&op.ins[0]) != Space::Const => at = op.ins[0].offset,
                    CPUI_BRANCH | CPUI_CBRANCH | CPUI_BRANCHIND | CPUI_CALL | CPUI_CALLIND
                    | CPUI_CALLOTHER => return None,
                    CPUI_STORE => {
                        let slot = self.slot_at(&facts, &op.ins[1], op.ins[2].size);
                        writes |= writes_the_frame(&facts, op)
                            && slot.is_none_or(|slot| slot.at > returns_at);
                        self.store(&mut facts, op);
                    }
                    _ => {
                        let here = (insn.addr, i);
                        let val = match self.result(&facts, op, here) {
                            Val::DecidedBy(causes) if causes.contains(&Cause::Flag(here)) => {
                                Val::Unknown
                            }
                            val => val,
                        };
                        self.assign(&mut facts, op.out.as_ref()?, val);
                    }
                }
            }
        }
        None
    }

    fn aligned_from(&self, facts: &Facts, op: &RawOp) -> Option<i64> {
        let sp = self.stack_pointer();
        let to = op.out.as_ref().and_then(|out| self.location(out));
        if op.opc != CPUI_INT_AND || to != Some(sp) || facts.aligned_below.is_some() {
            return None;
        }
        let (from, mask) = (self.value(facts, &op.ins[0]), self.value(facts, &op.ins[1]));
        let (Val::FrameAddress(at), Val::Const(mask)) = (from, mask) else {
            return None;
        };
        let cleared = !mask & calc_mask(sp.size as i32);
        let aligns = cleared < COARSEST_ALIGNMENT && (cleared + 1).is_power_of_two();
        aligns.then_some(at)
    }

    fn displaced(&self, at: i64, by: i64) -> i64 {
        let unused = 64 - 8 * self.abi.ptr_size as u32;
        (at.wrapping_add(by) << unused) >> unused
    }

    fn call(&self, facts: &mut Facts, insn: &LiftedInsn, i: usize) -> Called {
        let op = &insn.ops[i];
        let callee = match self.value(facts, &op.ins[0]) {
            _ if op.opc == CPUI_CALL => Some(op.ins[0].offset),
            Val::Const(at) => Some(at),
            _ => None,
        };
        if callee.is_some_and(|at| self.target.noreturn_function(at)) {
            return Called::NeverReturns;
        }
        let sp = facts.read(self.stack_pointer());
        let pushed = insn.ops[..i].iter().any(|op| op.opc == CPUI_STORE);
        let return_address = if pushed { self.abi.ptr_size } else { 0 } as i64;
        let back_at = match sp {
            Val::FrameAddress(at) => Some(self.displaced(at, return_address)),
            _ => None,
        };
        let taker = callee.and_then(|at| self.register_taking_the_return_address(at));
        if let (Some((register, popped)), &Val::FrameAddress(at), true) = (taker, &sp, pushed) {
            let slot = self.frame_loc(at, register.size);
            let address = slot.map_or(Val::Unknown, |slot| facts.read(slot));
            self.assign(facts, &register, address);
            let left = Val::FrameAddress(self.displaced(at, popped));
            facts.write(self.stack_pointer(), left);
            return Called::Followed;
        }
        if let Some((after, called)) = callee.and_then(|at| self.after_a_simple_callee(facts, at)) {
            *facts = after;
            return called;
        }
        self.give_away_registers(facts, pushed);
        if facts.frame_holds_its_own_address(back_at.unwrap_or(i64::MIN)) {
            facts.let_frame_escape();
        }
        if facts.frame_escaped() && !callee.is_some_and(|at| self.is_quiet(at)) {
            facts.forget_frame();
        }
        let callees_end = back_at.unwrap_or(i64::MAX);
        facts.forget(|loc| match loc.place {
            Place::Register => !self.survives_a_call(loc),
            Place::Temporary => false,
            Place::Frame => loc.at < callees_end,
        });
        let popped = callee.and_then(|at| self.target.declared_pop(at));
        let sp = match (back_at, popped) {
            (Some(_), None) if pushed && self.target.callee_cleans() => Val::SomeFrameAddress,
            (Some(at), popped) => Val::FrameAddress(self.displaced(at, popped.unwrap_or(0) as i64)),
            (None, _) => sp,
        };
        facts.write(self.stack_pointer(), sp);
        Called::Returns
    }

    fn give_away_registers(&self, facts: &mut Facts, by_convention: bool) {
        let held = |&at: &u64| {
            let loc = Loc {
                place: Place::Register,
                at: at as i64,
                size: self.abi.ptr_size,
            };
            let passed = !by_convention || !self.survives_a_call(loc);
            at != self.abi.sp && passed && facts.read(loc).points_into_frame()
        };
        if self.abi.gprs.iter().any(held) {
            facts.let_frame_escape();
        }
    }

    fn user_operation(&self, facts: &mut Facts, op: &RawOp) {
        let changes_registers = op.out.is_none() && !self.is_harmless(op);
        if changes_registers {
            self.give_away_registers(facts, false);
        }
        let in_the_frame = |vn: &VarnodeData| self.value(facts, vn).points_into_frame();
        let given_the_frame = op.ins.iter().any(in_the_frame);
        if given_the_frame {
            facts.let_frame_escape();
        }
        if facts.frame_escaped() && (changes_registers || given_the_frame) {
            facts.forget_frame();
        }
        if changes_registers {
            facts.forget(|loc| loc.place == Place::Register && !self.survives_a_call(loc));
        }
    }

    fn result(&self, facts: &Facts, op: &RawOp, here: At) -> Val {
        let out = op.out.as_ref().map_or(0, |vn| vn.size);
        if op.opc == CPUI_LOAD {
            return self.load(facts, op, out);
        }
        let vals: Vec<Val> = op.ins.iter().map(|vn| self.value(facts, vn)).collect();
        if let Some(val) = self.frame_result(op, &vals, out) {
            return val;
        }
        if out > 8 || op.ins.iter().any(|vn| vn.size > 8) {
            return Val::Unknown;
        }
        if let Some(val) = settled_by_one_side(op, &vals) {
            return Val::Const(val);
        }
        let constants: Option<Vec<u64>> = vals
            .iter()
            .map(|val| match val {
                Val::Const(c) => Some(*c),
                _ => None,
            })
            .collect();
        if let Some(constants) = constants {
            let width = op.ins.first().map_or(0, |vn| vn.size);
            return (self.evaluate)(op.opc, out, width, &constants)
                .map_or(Val::Unknown, |c| Val::Const(c & calc_mask(out as i32)));
        }
        let causes: Option<Vec<BTreeSet<Cause>>> = vals.iter().map(Val::causes).collect();
        match causes {
            Some(causes) if is_computed(op.opc) => {
                Val::decided_by(causes.into_iter().flatten().collect())
            }
            _ if is_one_bit(op, &vals) => Val::DecidedBy(BTreeSet::from([Cause::Flag(here)])),
            _ => Val::Unknown,
        }
    }

    fn frame_result(&self, op: &RawOp, vals: &[Val], out: u32) -> Option<Val> {
        if !vals.iter().any(Val::points_into_frame) {
            return None;
        }
        let pointer = out == self.abi.ptr_size as u32;
        let moved = match (op.opc, vals) {
            (CPUI_COPY, [Val::FrameAddress(at)]) => Some(*at),
            (CPUI_INT_ADD, [Val::FrameAddress(at), Val::Const(c)])
            | (CPUI_INT_ADD, [Val::Const(c), Val::FrameAddress(at)]) => {
                Some(self.displaced(*at, *c as i64))
            }
            (CPUI_INT_SUB, [Val::FrameAddress(at), Val::Const(c)]) => {
                Some(self.displaced(*at, (*c as i64).wrapping_neg()))
            }
            _ => None,
        };
        Some(match moved {
            Some(at) if pointer => Val::FrameAddress(at),
            _ if out >= self.abi.ptr_size as u32 => Val::SomeFrameAddress,
            _ => Val::Unknown,
        })
    }
}

fn space_of(vn: &VarnodeData) -> Space {
    vn.space.as_ref().map_or(Space::Other, classify_space)
}

fn flags_among(causes: &BTreeSet<Cause>) -> impl Iterator<Item = At> + '_ {
    causes.iter().filter_map(|cause| match cause {
        Cause::Flag(at) => Some(*at),
        Cause::Merge(_) => None,
    })
}

fn after(insn: &LiftedInsn, i: usize) -> At {
    if i + 1 < insn.ops.len() {
        (insn.addr, i + 1)
    } else {
        (insn.addr + insn.len as u64, 0)
    }
}

fn destination(insn: &LiftedInsn, i: usize) -> At {
    let to = &insn.ops[i].ins[0];
    if space_of(to) != Space::Const {
        return (to.offset, 0);
    }
    let unused = 64 - 8 * to.size.clamp(1, 8);
    let distance = ((to.offset << unused) as i64) >> unused;
    let op = i as i64 + distance;
    if op == insn.ops.len() as i64 {
        (insn.addr + insn.len as u64, 0)
    } else {
        (insn.addr, op as usize)
    }
}

fn leaving(to: At, mut facts: Facts) -> Successor {
    if to.1 == 0 {
        facts.forget_temporaries();
    }
    (to, facts)
}

fn successors(exit: Exit<Successor>) -> Vec<Successor> {
    match exit {
        Exit::Jump(to) => vec![to],
        Exit::Branch { taken, other, .. } => vec![taken, other],
        Exit::Switch { cases, other, .. } => {
            cases.into_iter().map(|(_, to)| to).chain([other]).collect()
        }
        Exit::Leave => Vec::new(),
    }
}

fn is_computed(opc: OpCode) -> bool {
    !matches!(
        opc,
        CPUI_CALLOTHER
            | CPUI_MULTIEQUAL
            | CPUI_INDIRECT
            | CPUI_SEGMENTOP
            | CPUI_CPOOLREF
            | CPUI_NEW
    )
}

fn settled_by_one_side(op: &RawOp, vals: &[Val]) -> Option<u64> {
    let same = matches!(&op.ins[..], [a, b] if a == b);
    let has = |c: u64| vals.contains(&Val::Const(c));
    match op.opc {
        CPUI_INT_XOR | CPUI_INT_SUB | CPUI_BOOL_XOR if same => Some(0),
        CPUI_INT_LESS | CPUI_INT_SLESS | CPUI_INT_SBORROW | CPUI_INT_NOTEQUAL if same => Some(0),
        CPUI_INT_EQUAL if same => Some(1),
        CPUI_INT_AND | CPUI_INT_MULT | CPUI_BOOL_AND if has(0) => Some(0),
        CPUI_BOOL_OR if has(1) => Some(1),
        _ => None,
    }
}

fn is_one_bit(op: &RawOp, vals: &[Val]) -> bool {
    match op.opc {
        CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL | CPUI_INT_LESS | CPUI_INT_LESSEQUAL
        | CPUI_INT_SLESS | CPUI_INT_SLESSEQUAL | CPUI_INT_CARRY | CPUI_INT_SCARRY
        | CPUI_INT_SBORROW | CPUI_BOOL_NEGATE | CPUI_BOOL_AND | CPUI_BOOL_OR | CPUI_BOOL_XOR
        | CPUI_FLOAT_EQUAL | CPUI_FLOAT_NOTEQUAL | CPUI_FLOAT_LESS | CPUI_FLOAT_LESSEQUAL
        | CPUI_FLOAT_NAN => true,
        CPUI_INT_AND => vals.contains(&Val::Const(1)),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
