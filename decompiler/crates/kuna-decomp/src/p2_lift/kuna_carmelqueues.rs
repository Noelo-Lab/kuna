//! (kuna `carmelc tasking`) No queued effect crosses a transfer, unless the other
//! side can see that it is still queued.
//!
//! A store, a port write, or a word for `pacfg` or `intbase` lands some issues behind its
//! own. An instruction in between reads the old word, also behind a call or
//! return, and portable C passes every queue on. In TASKING C one rule holds at every
//! transfer: the shared queues are empty. The side that leaves lands what it
//! still has, in order, and drops the old words of pointers, operands and loops.
//!
//! That is the same program unless the other side reads an old word before it
//! lands. [`survey`] looks at each transfer between two known functions: the
//! counts still set there, and the code behind it as far as they last ([`sees`]). An
//! edge that shows an old word keeps the queues on both sides, and so does every other
//! edge into the same function. It still finds real zeros on them, since the
//! other callers have landed everything. For a caller or target outside the image, or one that
//! only a pointer names, the rule is a contract. The project header states it.
//!
//! The mode registers `ecfg` and `pacfg` decide how every sum, store and pointer step
//! works. C from `ccarm` needs both to be zero. The survey follows their values through all
//! known calls and returns. A function whose callers agree on a value starts with it. One without a
//! known caller starts with zero, and says so if a live statement depends on that
//! ([`settle_modes`]). An interrupt handler starts with whatever the interrupted code had. If
//! callers differ, the registers stay in the C.

use super::super::kuna_carmelmask::Builder;
use super::*;
use crate::context::VarnodeId;
use super::kuna_keptregisters::Change;
use std::collections::BTreeSet;

const READY: usize = 0;
const YOUNG: usize = 1;
const POINTER: [usize; 2] = [2, 3];
/// The words for `pacfg` and `intbase`, the oldest first.
const MODES: [usize; 4] = [4, 5, 6, 7];
/// `pacfg`, `intbase` and `fftv` themselves. They are no queue.
const EFFECTIVE: std::ops::Range<usize> = 8..11;
const PORT: [usize; 3] = [13, 12, 11];
/// All of memory can be devices, so a read of DATA, EXT or IO also stays behind an
/// earlier write to another of them.
const MEMORY: u32 = 1 << YOUNG | 1 << PORT[1] | 1 << PORT[2];
const ONE_PASS: usize = 20;
const AGES: std::ops::Range<usize> = 14..20;
const QUEUES: u32 = ((1 << GROUP_COUNT) - 1) & !(0b111 << EFFECTIVE.start | 1 << ECFG);
const NAMES: [&str; 2] = ["ecfg", "pacfg"];
const LONGEST: u32 = 5;

/// How many issues behind a transfer can still read the word before a write in
/// this group. One that lands before the first of them reads anything has none.
const fn window(group: usize) -> u32 {
    match group {
        1 | 3 | 5 | 12 | OF => 1,
        2 | 6 | 11 => 2,
        7 | 19 => 3,
        14..=18 => LONGEST,
        _ => 0,
    }
}

fn visible(clock: u32) -> u32 {
    (0..GROUP_COUNT).filter(|&i| clock <= window(i)).fold(0, |mask, i| mask | 1 << i)
}

/// What the groups hold, for the reader of the C.
const ON_THE_WAY: [(&str, &[usize]); 6] = [
    ("a store", &[READY, YOUNG]), ("a port write", &PORT), ("a word for pacfg or intbase", &MODES), ("a pointer", &POINTER),
    ("a loop register", &[14, 15, 16, 17, 18, 19]), ("an operand", &[OF]),
];

/// The groups whose count is not known to be empty for the other side.
fn queued(counts: &Counts) -> u32 {
    (0..GROUP_COUNT).filter(|&i| window(i) != 0 && counts[i].is_none_or(|n| {
        n & if AGES.contains(&i) { 0x1f } else { u64::MAX } != 0
    })).fold(0, |mask, i| mask | 1 << i)
}

/// Groups that are only right together.
fn whole(mask: u32) -> u32 {
    let mut out = mask;
    for set in [POINTER[0]..POINTER[1] + 1, AGES] {
        let set = set.fold(0, |all, i| all | 1 << i);
        if mask & set != 0 { out |= set; }
    }
    out
}

type Modes = [Option<u64>; MODE_REGISTERS.len()];

fn join(a: Modes, b: Modes) -> Modes { std::array::from_fn(|i| a[i].filter(|_| a[i] == b[i])) }

const SAME: ModeEffect = ModeEffect { change: Change::SAME, handed: None };
const UNKNOWN: ModeEffect = ModeEffect { change: Change::UNKNOWN, handed: None };

/// One function between its callers and its callees.
#[derive(Clone, Copy)]
struct Edges {
    /// The queues that stay explicit at the entry and at the returns.
    entry: u32,
    exit: u32,
    /// The mode registers at the entry, unless callers differ.
    modes: Modes,
    /// The registers whose value here comes from a function without a known caller.
    assumed: [bool; MODE_REGISTERS.len()],
    leaves: [ModeEffect; MODE_REGISTERS.len()],
}

/// The contract.
const CONTRACT: Edges = Edges {
    entry: 0, exit: 0, modes: [Some(0); MODE_REGISTERS.len()], assumed: [true; MODE_REGISTERS.len()], leaves: [SAME; MODE_REGISTERS.len()],
};

#[derive(Default)]
pub(crate) struct Queues {
    edges: BTreeMap<u64, Edges>,
    dynamic_ecfg: bool,
    /// The functions that are printed.
    printed: BTreeSet<u64>,
    /// The values of the mode registers that known callers pass, by function.
    passed: BTreeMap<u64, [Vec<u64>; MODE_REGISTERS.len()]>,
    /// The functions that count their hardware loops from the level of the caller.
    shared_blocks: BTreeSet<u64>,
    /// `lsa` and the latch that only a return from an interrupt writes.
    loop_start: Option<Loc>,
    latch: Option<Loc>,
    stack: Option<Loc>,
    stops: Stops,
}

enum Target { Known(u64), Unknown, Loop }

/// Flow ends a function in front of the next one with a halt, not with a return address.
fn is_cut(data: &Funcdata, id: OpId) -> bool {
    // A recovered tail call also ends in RETURN 1, but has no halt flag.
    // It does not fall through to the next function (often another vector).
    data.obank().get(id).filter(|op| op.code() == OpCode::CPUI_RETURN && op.get_halt_type() != 0).and_then(|op| op.get_in(0))
        .and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_constant())
}

impl Queues {
    fn at(&self, entry: u64) -> Edges {
        let mut edges = self.edges.get(&entry).copied().unwrap_or(CONTRACT);
        if self.dynamic_ecfg {
            edges.modes[0] = None;
            edges.assumed[0] = false;
        }
        edges
    }

    /// The values of `ecfg` (0) or `pacfg` (1) that the known callers of each function pass.
    pub(crate) fn passed(&self, register: usize) -> impl Iterator<Item = (u64, &[u64])> {
        self.passed.iter().map(move |(&at, values)| (at, values[register].as_slice()))
    }

    pub(crate) fn has_caller(&self, entry: u64) -> bool {
        self.passed.contains_key(&entry)
    }

    /// Does everything in flight land at a call of the function at `entry`, and at its returns?
    pub(super) fn lands(&self, entry: u64) -> [bool; 2] {
        let edges = self.at(entry);
        [edges.entry & QUEUES == 0, edges.exit & QUEUES == 0]
    }

    /// What the function at `entry` can take for granted there.
    pub(super) fn entry(&self, entry: u64) -> Counts {
        let edges = self.at(entry);
        let kept = edges.entry | !QUEUES;
        let mut counts: Counts = std::array::from_fn(|i| (kept & (1 << i) == 0).then_some(0));
        for (i, value) in MODE_REGISTERS.into_iter().zip(edges.modes) { counts[i] = value; }
        counts
    }

    /// Note the modes that the first function of `edge` has where it calls the second. True if
    /// those at the entry of the second change.
    fn pass_on(
        &mut self, calls: &mut BTreeMap<u64, BTreeMap<u64, Modes>>, edge: (u64, u64), modes: Modes,
        handlers: &BTreeSet<u64>, visits: &BTreeMap<u64, usize>,
    ) -> bool {
        let (at, to) = edge;
        if calls.entry(to).or_default().insert(at, modes) == Some(modes) { return false; }
        // Keep the actual values in `calls` to check explicit entry assertions.
        let mut modes = calls[&to].values().copied().reduce(join).unwrap();
        if self.dynamic_ecfg { modes[0] = None; }
        let edges = self.edges.entry(to).or_insert(CONTRACT);
        edges.assumed = [false; 2];
        if handlers.contains(&to) || visits.get(&to).is_some_and(|&n| n > MAX_VISITS) || edges.modes == modes { return false; }
        edges.modes = modes;
        true
    }

    /// The effects of `body` if nothing were known of the mode registers at its entry.
    fn free_plan(
        &self, body: &Funcdata, groups: &Groups, operands: &Operands, behind: &BTreeMap<OpId, Leaf>, stops: Stops,
    ) -> Plan {
        let mut given = self.entry(body.get_address().get_offset());
        for i in MODE_REGISTERS { given[i] = None; }
        proof(body, groups, operands, Some(behind), stops, Some(&given))
            .unwrap_or_else(|| conservative(body, groups, operands, Some(behind), Some(&given)))
    }

    /// Are the hardware loops of the function at `entry` its own?
    pub(crate) fn owns_blocks(&self, entry: u64) -> bool { !self.shared_blocks.contains(&entry) }

    /// Does the function at `entry` say what it expects in a mode register?
    pub(super) fn states_modes(&self, entry: u64) -> bool {
        let edges = self.at(entry);
        edges.assumed.contains(&true) || edges.modes.iter().any(|mode| mode.is_some_and(|value| value != 0))
    }

    /// The queues to read behind `call`. A call through a pointer keeps to the contract.
    fn behind(&self, data: &Funcdata, call: OpId) -> u32 {
        match self.target(data, call) {
            Target::Loop => QUEUES,
            Target::Known(at) => self.at(at).exit,
            Target::Unknown => 0,
        }
    }

    /// What `call` does with the mode registers.
    fn after(&self, data: &Funcdata, call: OpId) -> [Change; 2] {
        match self.target(data, call) {
            Target::Known(at) => self.at(at).leaves,
            Target::Unknown => CONTRACT.leaves,
            Target::Loop => [UNKNOWN; 2],
        }.map(|leaves| leaves.change)
    }

    /// What `data` does with the mode registers up to its returns, its calls and `reads`.
    fn modes_after(
        &self, data: &Funcdata, groups: &Groups, operands: &Operands, stops: Stops, reads: &BTreeSet<OpId>,
    ) -> Option<([Change; 2], BTreeMap<OpId, [Change; 2]>)> {
        let own = self.at(data.get_address().get_offset());
        let empty: Vec<Loc> = (0..GROUP_COUNT).filter(|&i| QUEUES & !own.entry & (1 << i) != 0).map(|i| groups[i].count_location()).collect();
        kuna_keptregisters::modes_after(
            data, operands, stops, MODE_REGISTERS.map(|i| groups[i].count_location()),
            kuna_keptregisters::HEADS.map(|i| groups[i].count_location()), &empty, &MODES.map(|i| groups[i].count_location()),
            |call| self.behind(data, call) == 0, &|call| self.after(data, call),
            |id| self.next(data, id).filter(|_| is_cut(data, id)).map(|to| self.at(to).leaves.map(|leaves| leaves.change)),
            reads,
        )
    }

    /// Fill in what `reads` find where the function has restored a mode register from its frame:
    /// once with the values at the entry, and once without them.
    pub(super) fn restored(
        &self, data: &mut Funcdata, groups: &Groups, operands: &Operands, stops: Stops, plan: &mut Plan, unstated: Option<&mut ModeReads>,
    ) {
        let reads = &mut plan.modes;
        let open: BTreeSet<OpId> = reads.iter().filter(|(_, read)| read.1.is_none()).map(|(&(id, _), _)| id).collect();
        let pointers: Vec<&Escape> = plan.escapes.iter().filter(|exit| exit.call && matches!(self.target(data, exit.id), Target::Unknown)).collect();
        let settled = |exit: &&Escape| MODE_REGISTERS.iter().all(|&i| exit.count[i].is_some());
        let seen = if open.is_empty() && pointers.iter().all(settled) { None } else { self.modes_after(data, groups, operands, stops, &open) };
        let seen = seen.map(|(_, seen)| seen).unwrap_or_default();
        self.mark_calls(data, &pointers, &seen);
        let modes = self.at(data.get_address().get_offset()).modes;
        let mut fill = |reads: &mut ModeReads, modes: Modes| for (&(id, _), (register, value)) in reads.iter_mut() {
            let i = usize::from(*register != MODE_REGISTERS[0]);
            if value.is_none() { *value = seen.get(&id).and_then(|changes| changes[i].apply(modes[i])); }
        };
        fill(reads, modes);
        if let Some(reads) = unstated { fill(reads, [None; 2]); }
    }

    /// Say where a call through a pointer does not keep to the contract, which wants both at zero.
    fn mark_calls(&self, data: &mut Funcdata, calls: &[&Escape], seen: &BTreeMap<OpId, [Change; 2]>) {
        let modes = self.at(data.get_address().get_offset()).modes;
        let mut found = BTreeSet::new();
        for exit in calls {
            for (i, register) in MODE_REGISTERS.into_iter().enumerate() {
                match exit.count[register].or_else(|| seen.get(&exit.id)?[i].apply(modes[i])) {
                    Some(0) => {}
                    Some(value) => { found.insert(format!("{} = {value:#x}", NAMES[i])); }
                    None => { found.insert(format!("{} not known", NAMES[i])); }
                }
            }
        }
        if !found.is_empty() {
            data.warning_header(&format!("calls an unknown function with {}", found.into_iter().collect::<Vec<_>>().join(", ")));
        }
    }

    pub(super) fn behind_calls(&self, data: &Funcdata) -> BTreeMap<OpId, Leaf> {
        data.call_specs().iter().map(|fc| {
            let id = fc.get_op();
            let leaves = match self.target(data, id) {
                Target::Known(at) => self.at(at).leaves,
                Target::Unknown | Target::Loop => CONTRACT.leaves,
            };
            let mut leaf = Leaf { empty: QUEUES & !self.behind(data, id), modes: Some(leaves), ..Leaf::default() };
            for (i, leaves) in MODE_REGISTERS.into_iter().zip(leaves) {
                if leaves.change.apply(Some(0)) == Some(0) { leaf.quiet |= 1 << i; }
            }
            (id, leaf)
        }).collect()
    }

    /// The printed function that code cut off at `id` runs on into.
    fn next(&self, data: &Funcdata, id: OpId) -> Option<u64> {
        let at = data.obank().get(id)?.get_addr().get_offset();
        self.printed.range(at + 1..).next().copied()
    }

    fn target(&self, data: &Funcdata, call: OpId) -> Target {
        let Some(fc) = data.get_call_specs_index(call).map(|i| data.get_call_specs(i)) else { return Target::Unknown };
        if let Some(at) = crate::p4_calls::kuna_loopkeep::target(data, fc).filter(|at| !at.is_invalid()) {
            return Target::Known(at.get_offset());
        }
        // Flow makes a call of a loop end that it could not follow. It goes on in this function.
        let to = data.obank().get(call).and_then(|op| op.get_in(0)).and_then(|v| super::super::location(data, v));
        if to.is_some() && to == self.loop_start { Target::Loop } else { Target::Unknown }
    }
}


/// Where a value of one instruction comes from.
#[derive(Clone, Copy, PartialEq)]
enum From { Constant, Stack, /** A word that a register had before. */ Held, Other, Mixed }

/// The accesses of the function's own stack. As long as no address of the stack gets out, a
/// store through another pointer cannot reach a word there.
#[derive(Default)]
struct Frame {
    loads: BTreeSet<OpId>,
    /// The instructions that store on the stack, or may.
    stores: BTreeSet<Address>,
}

impl Frame {
    fn new(data: &Funcdata, groups: &Groups, stack: Option<Loc>) -> Self {
        let mut frame = Self::default();
        let Some(sp) = stack else { return frame };
        let history: Vec<Loc> = POINTER.iter().flat_map(|&i| groups[i].payload.iter().map(|field| field.location())).collect();
        let [a, v, b, w] = std::array::from_fn(|i| groups[YOUNG].payload[i].location());
        let registers = sp.0 as u64;
        let mut values: BTreeMap<(u64, i32), From> = BTreeMap::new();
        let mut at = None;
        for i in 0..data.bblocks_get_size() {
            for id in data.bb_ops(data.bblocks_get_block(i)) {
                let op = data.obank().get(id).unwrap();
                if at.as_ref() != Some(op.get_addr()) {
                    values.clear();
                    at = Some(op.get_addr().clone());
                }
                let from = |v: VarnodeId| {
                    let v = data.vbank().get(v).unwrap();
                    if v.is_constant() { return From::Constant; }
                    if (v.get_space().get_index(), v.get_offset(), v.get_size()) == (sp.0, sp.1, sp.2) { return From::Stack; }
                    values.get(&(v.get_offset(), v.get_size())).copied()
                        .filter(|_| v.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL).unwrap_or(From::Other)
                };
                let input = |slot| op.get_in(slot).map_or(From::Other, from);
                let space = |slot| op.get_in(slot).and_then(|v| data.vbank().get(v)).map_or(0, |v| v.get_offset());
                let value = match op.code() {
                    OpCode::CPUI_COPY => input(0),
                    OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => match (input(0), input(1)) {
                        (From::Constant, other) | (other, From::Constant) => other,
                        (From::Stack | From::Mixed, _) | (_, From::Stack | From::Mixed) => From::Mixed,
                        _ => From::Other,
                    },
                    OpCode::CPUI_LOAD if space(0) == registers => From::Held,
                    OpCode::CPUI_LOAD => {
                        if input(1) == From::Stack { frame.loads.insert(id); }
                        From::Other
                    }
                    OpCode::CPUI_STORE => {
                        if matches!(input(2), From::Stack | From::Mixed) && space(0) != registers { return Self::default(); }
                        continue;
                    }
                    _ => From::Other,
                };
                let Some(out) = op.get_out().and_then(|v| data.vbank().get(v)) else { continue };
                if out.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL {
                    values.entry((out.get_offset(), out.get_size())).and_modify(|old| *old = match (*old, value) {
                        (old, new) if old == new => old,
                        (From::Stack, From::Held) | (From::Held, From::Stack) => From::Stack,
                        (From::Stack | From::Mixed, _) | (_, From::Stack | From::Mixed) => From::Mixed,
                        _ => From::Other,
                    }).or_insert(value);
                    continue;
                }
                if !matches!(value, From::Stack | From::Mixed) { continue; }
                let out = Loc(out.get_space().get_index(), out.get_offset(), out.get_size());
                if out.overlaps(a) || out.overlaps(b) { frame.stores.insert(op.get_addr().clone()); continue; }
                let kept = !out.overlaps(v) && !out.overlaps(w) && (out.overlaps(sp) || history.iter().any(|&loc| loc.overlaps(out)));
                if !kept { return Self::default(); }
            }
        }
        frame
    }
}

struct Reader<'a> {
    data: &'a Funcdata, groups: &'a Groups, plan: &'a Plan, stops: Stops,
    /// Loads that cannot meet the store in question.
    apart: Option<&'a BTreeSet<OpId>>,
    /// The transfers that pass stores on. All of them, if not known.
    passing: Option<&'a BTreeSet<OpId>>,
}

impl Reader<'_> {
    /// The groups in `counts` with an old word that the code behind `from`, or
    /// behind the entry, can read in its first `limit` issues. A read of memory counts for any
    /// address. A transfer passes on what is left, which counts as well.
    fn sees(&self, from: Option<OpId>, counts: u32, limit: u32) -> u32 {
        let data = self.data;
        let start = match from {
            Some(id) => {
                let Some(bb) = data.obank().get(id).and_then(|op| op.get_parent()) else { return counts };
                (bb, data.bb_ops(bb).iter().position(|&op| op == id).map_or(0, |i| i + 1), 0)
            }
            None => (data.bblocks_get_block(0), 0, 0),
        };
        self.from(start, counts, limit)
    }

    /// The same from operation `start.1` of a block on, `start.2` issues behind the transfer.
    fn from(&self, start: (BlockId, usize, u32), counts: u32, limit: u32) -> u32 {
        let data = self.data;
        let young = self.groups[YOUNG].count_location();
        let cuts: BTreeSet<(BlockId, i32)> = self.plan.cuts.iter().copied().collect();
        let mut found = 0;
        let mut seen = BTreeSet::new();
        let mut todo = vec![start];
        'path: while let Some((bb, skip, mut clock)) = todo.pop() {
            if skip == 0 && !seen.insert((bb, clock)) { continue; }
            for &id in &data.bb_ops(bb)[skip..] {
                let op = data.obank().get(id).unwrap();
                let begins = op.code() == OpCode::CPUI_COPY
                    && op.get_out().and_then(|v| super::super::location(data, v)) == Some(young)
                    && op.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() == 0);
                if begins {
                    clock += 1;
                    if clock > limit { continue 'path; }
                    continue;
                }
                let shown = visible(clock) & counts;
                let leaves = match op.code() {
                    OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN => true,
                    // The end of a block goes on in this function.
                    OpCode::CPUI_BRANCHIND => data.bblocks_ref().block(bb).size_out() == 0,
                    _ => false,
                };
                if leaves {
                    if self.passing.is_none_or(|passing| passing.contains(&id)) { found |= visible(clock + 1) & counts; }
                    continue 'path;
                }
                // The start of an issue moves the queues on before anything reads.
                found |= shown & self.reads(id) & if clock == 0 { MEMORY } else { u32::MAX };
            }
            let block = data.bblocks_ref().block(bb);
            for i in (0..block.size_out()).filter(|&i| !cuts.contains(&(bb, i))) { todo.push((block.get_out(i), 0, clock)); }
        }
        found
    }

    /// The stores of the issue behind the one that `start` is in.
    fn next_issue(&self, start: (BlockId, usize)) -> Vec<OpId> {
        let data = self.data;
        let young = self.groups[YOUNG].count_location();
        let mut seen = BTreeSet::new();
        let mut found = Vec::new();
        let mut todo = vec![(start.0, start.1, 0)];
        'path: while let Some((bb, skip, mut clock)) = todo.pop() {
            if skip == 0 && !seen.insert((bb, clock)) { continue; }
            for &id in &data.bb_ops(bb)[skip..] {
                let op = data.obank().get(id).unwrap();
                if op.code() != OpCode::CPUI_COPY || op.get_out().and_then(|v| super::super::location(data, v)) != Some(young) { continue; }
                match op.get_in(0).and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant()).map(|v| v.get_offset()) {
                    Some(0) if clock == 1 => continue 'path,
                    Some(0) => clock = 1,
                    _ if clock == 1 => found.push(id),
                    _ => {}
                }
            }
            let block = data.bblocks_ref().block(bb);
            todo.extend((0..block.size_out()).map(|i| (block.get_out(i), 0, clock)));
        }
        found
    }

    /// The groups that change what `id` reads.
    fn reads(&self, id: OpId) -> u32 {
        const ALL: u32 = u32::MAX;
        let data = self.data;
        let op = data.obank().get(id).unwrap();
        let manage = data.get_arch().manage();
        let memory = |index: i32| ["DATA", "EXT", "IO"].iter()
            .any(|name| manage.get_space_by_name(name).is_some_and(|space| space.get_index() == index)).then_some(MEMORY);
        let mut found = 0;
        match op.code() {
            OpCode::CPUI_LOAD if self.apart.is_some_and(|apart| apart.contains(&id)) => {}
            OpCode::CPUI_LOAD => {
                let space = op.get_in(0).and_then(|v| data.vbank().get(v)).map(|v| v.get_offset() as i32);
                found |= match (space.and_then(memory), &self.plan.indexed) {
                    (Some(mask), _) => mask,
                    (None, None) => ALL,
                    // Missing in the proof when it does not run.
                    (None, Some(indexed)) => match indexed.get(&id) {
                        Some(Some(at)) => self.word(*at),
                        Some(None) => ALL,
                        None => 0,
                    },
                };
            }
            OpCode::CPUI_CALLOTHER => {
                let index = op.get_in(0).and_then(|v| data.vbank().get(v)).map(|v| v.get_offset());
                if !self.stops.contains(index) { return ALL; }
            }
            _ => {}
        }
        let out = op.get_out().and_then(|v| super::super::location(data, v));
        for at in (0..op.num_input()).filter_map(|slot| super::super::location(data, op.get_in(slot)?)) {
            if let Some(mask) = memory(at.0) { found |= mask; continue; }
            let word = self.word(at);
            // A later write moves the old words on. A reader then finds them at their new place.
            let moved = op.code() == OpCode::CPUI_COPY && out.is_some_and(|out| self.word(out) & word != 0);
            if !moved { found |= word; }
            for i in AGES.filter(|&i| self.groups[i].count_location().overlaps(at)) {
                let ages = op.code() == OpCode::CPUI_INT_LEFT && out == Some(at);
                if !ages { found |= 1 << i; }
            }
        }
        found
    }

    /// The groups that keep an old word at `at`, or that land there.
    fn word(&self, at: Loc) -> u32 {
        let holds = |i: usize| self.groups[i].payload.iter().any(|field| field.location().overlaps(at));
        let mut mask = 0;
        if POINTER.into_iter().any(holds) { mask |= 1 << POINTER[0] | 1 << POINTER[1]; }
        if AGES.chain([ONE_PASS]).any(holds) { mask |= AGES.fold(0, |all, i| all | 1 << i); }
        if holds(OF) { mask |= 1 << OF; }
        if [EFFECTIVE.start, EFFECTIVE.start + 1].into_iter().any(|i| self.groups[i].count_location().overlaps(at)) {
            mask |= MODES.into_iter().fold(0, |all, i| all | 1 << i);
        }
        mask
    }
}

/// What `body` can see of `counts`, left behind the call `from` or at its entry.
fn sees(
    body: &Funcdata, queues: &Queues, groups: &Groups, operands: &Operands, stops: Stops, from: Option<OpId>, counts: &Counts,
) -> u32 {
    let mut given = queues.entry(body.get_address().get_offset());
    let mut calls = queues.behind_calls(body);
    match from {
        Some(call) => { calls.insert(call, Leaf { exits: Some(*counts), ..Leaf::default() }); }
        None => given = *counts,
    }
    let plan = proof(body, groups, operands, Some(&calls), stops, Some(&given))
        .unwrap_or_else(|| conservative(body, groups, operands, Some(&calls), Some(&given)));
    whole(Reader { data: body, groups, plan: &plan, stops, apart: None, passing: None }.sees(from, queued(counts), LONGEST))
}

/// The mode registers at a transfer, with the words for them that are still on their way.
fn modes_at(counts: &Counts) -> Modes {
    let mut modes = MODE_REGISTERS.map(|i| counts[i]);
    for queue in MODES {
        match counts[queue] {
            Some(tag) if tag >> 16 == 1 => modes[1] = Some(tag & 0xffff),
            Some(_) => {}
            None => modes[1] = None,
        }
    }
    modes
}

/// Does `body` itself write each mode register? The step that lands a queued word writes
/// in every issue and does not count, the start of such a word does.
fn writes_modes(body: &Funcdata, groups: &Groups) -> [bool; MODE_REGISTERS.len()] {
    let place = |v| super::super::location(body, v);
    let [ecfg, pacfg] = MODE_REGISTERS.map(|i| groups[i].count_location());
    let (landing, newest) = (groups[MODES[0]].count_location(), groups[MODES[3]].count_location());
    let mut found = [false; 2];
    for op in body.obank().iter_alive().filter_map(|id| body.obank().get(id)) {
        let Some(out) = op.get_out().and_then(place) else { continue };
        let copied = op.get_in(0).filter(|_| op.code() == OpCode::CPUI_COPY);
        found[0] |= out.overlaps(ecfg);
        found[1] |= out.overlaps(pacfg) && !copied.and_then(place).is_some_and(|from| from.overlaps(landing));
        found[1] |= out.overlaps(newest)
            && !copied.and_then(|v| body.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() == 0);
    }
    found
}

/// A function read this often without an end gets no more assumptions.
const MAX_VISITS: usize = 12;

/// Find what crosses the edges between the functions of the image. A printed
/// function that cannot be read may leave anything behind. For code outside the image the contract holds.
/// `open` lists the functions that a body calls which `lift` refuses.
/// `deep` lists the functions that a walk from one of them finds in more loops than the chip has.
pub(crate) fn survey(
    arch: &Architecture, mut lift: impl FnMut(&Address) -> Option<Funcdata>, open: impl Fn(&Address) -> Vec<Address>,
    deep: impl Fn(&Address) -> Vec<u64>,
) -> Queues {
    let mut queues = Queues { dynamic_ecfg: arch.tasking_c && arch.carmel_dynamic_ecfg, ..Queues::default() };
    let (Some(groups), Some(operands), Some(code)) = (groups(arch), Operands::new(arch), arch.manage().get_default_code_space())
    else { return queues };
    let place = |name| {
        let r = arch.translate().get_register_data(name).ok()?;
        Some(Loc(r.space?.get_index(), r.offset, r.size as i32))
    };
    queues.loop_start = place("lsa");
    queues.latch = place("insideException");
    queues.stack = place("sp");
    let stops = Stops::new(arch);
    queues.stops = stops;
    let address = |at| Address::new(Rc::clone(&code), at);
    let mut work: VecDeque<u64> = arch.symboltab.function_entry_offsets(&code).into();
    // An asserted external has a symbol, not a body that failed to lift.
    // Keep the ordinary outside-image contract, even for a named target.
    {
        let loader = arch.translate().loader_rc();
        let mut image = loader.borrow_mut();
        work.retain(|&at| image.load_fill(&mut [0], &address(at)).is_ok());
    }
    queues.printed = work.iter().copied().collect();
    let mut waiting = queues.printed.clone();
    let mut visits: BTreeMap<u64, usize> = BTreeMap::new();
    // By callee and caller: the mode registers at the calls.
    let mut calls: BTreeMap<u64, BTreeMap<u64, Modes>> = BTreeMap::new();
    let mut left: BTreeMap<u64, Counts> = BTreeMap::new();
    let mut handlers = BTreeSet::new();
    // The functions that a body calls which cannot be read, with modes nobody knows.
    let mut unread = BTreeSet::new();
    let places = super::kuna_carmelblocks::Places::new(arch);
    // Where a block that opens saves the start of the one around it.
    let outer = arch.translate().get_register_data("lsa1").ok()
        .and_then(|r| Some(Loc(r.space.as_ref()?.get_index(), r.offset, r.size as i32)));
    loop {
        while let Some(at) = work.pop_front() {
            waiting.remove(&at);
            let visit = visits.entry(at).or_default();
            *visit += 1;
            let tired = *visit > MAX_VISITS;
            let mut own = queues.at(at);
            let Some(body) = lift(&address(at)).filter(|body| body.bblocks_get_size() != 0) else {
                if queues.printed.contains(&at) {
                    left.insert(at, [None; GROUP_COUNT]);
                    own.leaves = [UNKNOWN; 2];
                    queues.shared_blocks.insert(at);
                    // Its C keeps to the contract, whatever other callers set.
                    for to in open(&address(at)).iter().map(Address::get_offset) {
                        unread.insert(to);
                        queues.pass_on(&mut calls, (at, to), [Some(0); 2], &handlers, &visits);
                        if waiting.insert(to) { work.push_back(to); }
                    }
                    if queues.edges.insert(at, own).is_none_or(|old| old.leaves != own.leaves) {
                        work.extend(calls.get(&at).into_iter().flat_map(BTreeMap::keys).filter(|&&caller| waiting.insert(caller)));
                    }
                }
                continue;
            };
            let returns_interrupt = body.obank().iter_alive().any(|id| {
                let out = body.obank().get(id).and_then(|op| op.get_out());
                out.and_then(|v| super::super::location(&body, v)).is_some_and(|out| Some(out) == queues.latch)
            });
            if returns_interrupt { handlers.insert(at); }
            if visits[&at] == 1 {
                if places.as_ref().is_none_or(|places| places.names(&body)) { queues.shared_blocks.insert(at); }
                // A function without a block adds no level to those of its callees.
                let opens = outer.is_none_or(|outer| body.obank().iter_alive().any(|id| {
                    let out = body.obank().get(id).and_then(|op| op.get_out());
                    out.and_then(|v| super::super::location(&body, v)).is_some_and(|out| out.overlaps(outer))
                }));
                if opens { queues.shared_blocks.extend(deep(&address(at))); }
            }
            if returns_interrupt || tired { own.modes = [None; 2]; }
            queues.edges.insert(at, own);
            let behind = queues.behind_calls(&body);
            let given = queues.entry(at);
            let mut plan = proof(&body, &groups, &operands, Some(&behind), stops, Some(&given))
                .unwrap_or_else(|| conservative(&body, &groups, &operands, Some(&behind), Some(&given)));
            queues.run_out(&body, &groups, &mut plan);
            let mut returned: Option<Counts> = None;
            let mut result: Option<Modes> = None;
            let mut writes = writes_modes(&body, &groups);
            // What the walk finds does not depend on the modes that the callers have: two calls, the
            // second with what the first one left, would otherwise hold each other at "unknown".
            // It also sees where the mode comes back from the function's own frame.
            let through = |call: &crate::fspec::FuncCallSpecs| queues.after(&body, call.get_op()) != [Change::SAME; 2];
            let runs_on = body.obank().iter_code(OpCode::CPUI_RETURN).any(|id| is_cut(&body, id));
            let found = (writes != [false; 2] || body.call_specs().iter().any(through) || runs_on).then(|| {
                queues.modes_after(&body, &groups, &operands, stops, &BTreeSet::new())
            }).flatten();
            let mut sent: BTreeMap<u64, Modes> = BTreeMap::new();
            for exit in &plan.escapes {
                let mut modes = modes_at(&exit.count);
                if let Some(changes) = found.as_ref().and_then(|(_, calls)| calls.get(&exit.id)) {
                    for i in 0..modes.len() { modes[i] = modes[i].or_else(|| changes[i].apply(own.modes[i])); }
                }
                let cut = !exit.call && is_cut(&body, exit.id);
                if !exit.call && !cut {
                    returned = Some(returned.map_or(exit.count, |all| intersect(all, exit.count)));
                    result = Some(result.map_or(modes, |all| join(all, modes)));
                    continue;
                }
                let to = match queues.target(&body, exit.id) {
                    _ if cut => queues.next(&body, exit.id),
                    Target::Known(to) => Some(to),
                    Target::Unknown | Target::Loop => None,
                };
                let Some(to) = to else { continue };
                let through = queues.at(to).leaves;
                for (writes, leaves) in writes.iter_mut().zip(through) { *writes |= leaves != SAME; }
                // The other function returns for this one. Its value is not followed.
                if cut { result = Some([None; 2]); }
                sent.entry(to).and_modify(|all| *all = join(*all, modes)).or_insert(modes);
                if !queues.edges.contains_key(&to) && waiting.insert(to) { work.push_back(to); }
                if queued(&exit.count) == 0 { continue; }
                let mask = lift(&address(to)).filter(|callee| callee.bblocks_get_size() != 0).map_or(0, |callee| {
                    sees(&callee, &queues, &groups, &operands, stops, None, &exit.count)
                });
                let edges = queues.edges.entry(to).or_insert(CONTRACT);
                if mask & !edges.entry != 0 {
                    edges.entry |= mask;
                    if waiting.insert(to) { work.push_back(to); }
                }
            }
            match returned.filter(|counts| queued(counts) != 0) {
                Some(counts) => { left.insert(at, counts); }
                None => { left.remove(&at); }
            }
            let mut free = None;
            if writes != [false; 2] && result.is_some_and(|all| all != [None; 2]) {
                let plan = queues.free_plan(&body, &groups, &operands, &behind, stops);
                free = plan.escapes.iter().filter(|exit| !exit.call && !is_cut(&body, exit.id)).map(|exit| modes_at(&exit.count)).reduce(join);
            }
            let leaves = std::array::from_fn(|i| {
                if !writes[i] { return SAME; }
                let change = found.as_ref().map_or(Change::UNKNOWN, |(all, _)| all[i]);
                // A function that cannot settle keeps no value.
                let value = result.and_then(|all| all[i]).filter(|_| !tired && change.apply(own.modes[i]).is_none());
                match value {
                    Some(value) if free.is_some_and(|free| free[i] == Some(value)) => ModeEffect { change: Change::to(value), handed: None },
                    handed => ModeEffect { change, handed },
                }
            });
            if leaves != own.leaves {
                queues.edges.get_mut(&at).unwrap().leaves = leaves;
                work.extend(calls.get(&at).into_iter().flat_map(BTreeMap::keys).filter(|&&caller| waiting.insert(caller)));
            }
            for (to, modes) in sent {
                if queues.pass_on(&mut calls, (at, to), modes, &handlers, &visits) && waiting.insert(to) { work.push_back(to); }
            }
        }
        for (&at, counts) in &left {
            for &caller in calls.get(&at).into_iter().flat_map(BTreeMap::keys) {
                let Some(body) = lift(&address(caller)) else { continue };
                let mask = body.call_specs().iter().map(|fc| fc.get_op())
                    .filter(|&call| matches!(queues.target(&body, call), Target::Known(to) if to == at))
                    .fold(0, |mask, call| mask | sees(&body, &queues, &groups, &operands, stops, Some(call), counts));
                let edges = queues.edges.entry(at).or_insert(CONTRACT);
                if mask & !edges.exit != 0 {
                    edges.exit |= mask;
                    work.extend(std::iter::once(&at).chain(calls[&at].keys()).filter(|&&at| waiting.insert(at)));
                }
            }
        }
        if work.is_empty() { break; }
    }
    // A caller of code that names the loops has to show it the real ones.
    let mut open: Vec<u64> = queues.shared_blocks.iter().copied().collect();
    while let Some(at) = open.pop() {
        open.extend(calls.get(&at).into_iter().flat_map(BTreeMap::keys).copied().filter(|&caller| queues.shared_blocks.insert(caller)));
    }
    // Functions that only call each other show nothing about their first caller.
    let mut callees: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (&to, from) in &calls { for &at in from.keys() { callees.entry(at).or_default().push(to); } }
    let mut reached: Vec<u64> = queues.edges.keys().copied()
        .filter(|at| calls.get(at).is_none_or(|from| from.keys().all(|caller| caller == at))).collect();
    let mut grounded: BTreeSet<u64> = reached.iter().copied().collect();
    let first = grounded.clone();
    while let Some(at) = reached.pop() {
        reached.extend(callees.get(&at).into_iter().flatten().copied().filter(|&to| grounded.insert(to)));
    }
    let mut handed: Vec<u64> = Vec::new();
    for (&at, edges) in &mut queues.edges {
        let assumed = !handlers.contains(&at) && (first.contains(&at) || !grounded.contains(&at) || unread.contains(&at));
        edges.assumed = edges.modes.map(|mode| assumed && mode.is_some());
        if assumed { handed.push(at); }
    }
    // A caller that has the value only from its own entry hands the assumption on.
    while let Some(at) = handed.pop() {
        let from = queues.at(at).assumed;
        let takes = |to: &u64| { let to = queues.at(*to); (0..from.len()).any(|i| from[i] && !to.assumed[i] && to.modes[i].is_some()) };
        if !callees.get(&at).is_some_and(|callees| callees.iter().any(takes)) { continue; }
        let Some(body) = lift(&address(at)).filter(|body| body.bblocks_get_size() != 0) else { continue };
        let plan = queues.free_plan(&body, &groups, &operands, &queues.behind_calls(&body), stops);
        for exit in &plan.escapes {
            let to = if is_cut(&body, exit.id) { queues.next(&body, exit.id) } else if !exit.call { None } else {
                match queues.target(&body, exit.id) { Target::Known(to) => Some(to), _ => None }
            };
            let Some(edges) = to.and_then(|to| queues.edges.get_mut(&to)) else { continue };
            let own = modes_at(&exit.count);
            let before = edges.assumed;
            for i in 0..own.len() { edges.assumed[i] |= from[i] && own[i].is_none() && edges.modes[i].is_some(); }
            if edges.assumed != before { handed.push(to.unwrap()); }
        }
    }
    for (&to, from) in &calls {
        queues.passed.insert(to, std::array::from_fn(|i| from.values().filter_map(|modes| modes[i]).collect::<BTreeSet<_>>().into_iter().collect()));
    }
    queues
}

/// The mode registers that a function takes for granted, until the first dead code is gone.
#[derive(Clone, Debug, Default)]
pub(crate) struct Assumed { modes: Vec<(Address, u64, &'static str, bool)>, passes: u32 }

/// Where a register space has nothing. A read there stands for a mode at the entry.
const ASSUMED: u64 = 0x1f00;

/// Say which assumed mode registers still matter once dead code is gone, and put in their
/// values. Returns the number of changes.
pub(crate) fn settle_modes(data: &mut Funcdata) -> i32 {
    if data.kuna_assumed_modes.modes.is_empty() { return 0; }
    data.kuna_assumed_modes.passes += 1;
    if data.kuna_assumed_modes.passes < 2 { return 0; }
    let assumed = std::mem::take(&mut data.kuna_assumed_modes);
    let (mut text, mut changes) = ([Vec::new(), Vec::new()], 0);
    for (at, value, name, assumed) in assumed.modes {
        let Some(vn) = data.find_varnode_input(2, &at) else { continue };
        let mut used = false;
        for id in data.descend_snapshot(vn) {
            let Some(op) = data.obank().get(id) else { continue };
            let slots: Vec<i32> = (0..op.num_input()).filter(|&slot| op.get_in(slot) == Some(vn)).collect();
            let copied = op.code() == OpCode::CPUI_COPY;
            if op.code() == OpCode::CPUI_INDIRECT { continue; }
            used |= !copied || op.get_out().is_some_and(|out| !data.descend_snapshot(out).is_empty());
            for slot in slots {
                let word = data.new_constant(2, value);
                if data.op_set_input(id, word, slot).is_ok() { changes += 1; }
            }
        }
        // The contract already says zero.
        if used && (assumed || value != 0) { text[usize::from(assumed)].push(format!("{name} = {value:#x}").replace("= 0x0", "= 0")); }
    }
    for (how, text) in ["every known caller sets", "assumes"].into_iter().zip(text).filter(|(_, text)| !text.is_empty()) {
        data.warning_header(&format!("{how} {} at entry", text.join(", ")));
    }
    changes
}

impl Queues {
    /// Put the known values of the mode registers into `data`. `unstated` is what holds
    /// without the values at the entry: the rest stands for them until [`settle_modes`].
    pub(super) fn set_modes(
        &self, data: &mut Funcdata, plan: &mut Plan, unstated: Option<Option<(ModeReads, Vec<(BlockId, i32)>)>>,
    ) -> KunaResult<()> {
        let edges = self.at(data.get_address().get_offset());
        let free = unstated.map(|found| found.unwrap_or_default());
        let mut assumed: [Option<Address>; 2] = [None, None];
        let entry = data.bblocks_get_block(0);
        for (&(id, slot), &(register, value)) in &plan.modes {
            let Some(value) = value else { continue };
            let Some(vn) = data.obank().get(id).and_then(|op| op.get_in(slot)) else { continue };
            let Some((at, size)) = data.vbank().get(vn).map(|v| (v.get_addr().clone(), v.get_size())) else { continue };
            let i = usize::from(register != MODE_REGISTERS[0]);
            let depends = free.as_ref().is_some_and(|(reads, _)| reads.get(&(id, slot)).is_none_or(|read| read.1.is_none()));
            let word = if depends && size == 2 && edges.modes[i] == Some(value) {
                if assumed[i].is_none() {
                    let from = Address::new(Rc::clone(at.get_space().unwrap()), ASSUMED + 2 * i as u64);
                    let addr = data.get_address().clone();
                    let op = data.new_op(1, addr);
                    data.op_set_opcode_code(op, OpCode::CPUI_COPY);
                    let source = data.new_varnode(2, &from, None);
                    data.op_set_input(op, source, 0)?;
                    let out = data.new_unique_out(2, op)?;
                    data.op_insert_begin(op, entry);
                    assumed[i] = data.vbank().get(out).map(|v| v.get_addr().clone());
                    data.kuna_assumed_modes.modes.push((from, value, NAMES[i], edges.assumed[i]));
                }
                data.new_varnode(2, assumed[i].as_ref().unwrap(), None)
            } else {
                data.new_constant(size, value)
            };
            data.op_set_input(id, word, slot)?;
        }
        // Leave the branches that only the assumption decides to the ordinary rules.
        if let Some((_, cuts)) = free { plan.cuts = cuts; }
        Ok(())
    }

    /// Different ages that meet are no longer one known count, but the clocks
    /// behind them still shift out every bit that one of them had.
    pub(super) fn run_out(&self, data: &Funcdata, groups: &Groups, plan: &mut Plan) {
        const FIRST: usize = AGES.start;
        type Bits = [u8; AGES.end - FIRST];
        if plan.escapes.iter().all(|exit| AGES.into_iter().all(|i| exit.count[i].is_some())) { return; }
        let heads: [Loc; AGES.end - FIRST] = std::array::from_fn(|i| groups[FIRST + i].count_location());
        let cuts: BTreeSet<(BlockId, i32)> = plan.cuts.iter().copied().collect();
        let constant = |v| data.vbank().get(v).filter(|v| v.is_constant()).map(|v| v.get_offset());
        let mut before: BTreeMap<BlockId, Bits> = BTreeMap::new();
        let mut leaving: BTreeMap<OpId, Bits> = BTreeMap::new();
        let first = data.bblocks_get_block(0);
        let mut work = vec![(first, std::array::from_fn(|i| if plan.initial[FIRST + i] == Some(0) { 0 } else { u8::MAX }))];
        while let Some((bb, mut bits)) = work.pop() {
            match before.get_mut(&bb) {
                Some(old) => {
                    let joined = std::array::from_fn(|i| old[i] | bits[i]);
                    if joined == *old { continue; }
                    *old = joined;
                    bits = joined;
                }
                None => { before.insert(bb, bits); }
            }
            for id in data.bb_ops(bb) {
                let op = data.obank().get(id).unwrap();
                if matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN) {
                    leaving.insert(id, bits);
                    let read = self.behind(data, id);
                    bits = std::array::from_fn(|i| if read & (1 << (FIRST + i)) == 0 { 0 } else { u8::MAX });
                    continue;
                }
                if op.code() == OpCode::CPUI_STORE {
                    let at = plan.indexed.as_ref().and_then(|all| all.get(&id));
                    if at.is_some_and(|at| at.is_none_or(|at| heads.iter().any(|head| head.overlaps(at)))) {
                        bits = [u8::MAX; AGES.end - FIRST];
                    }
                    continue;
                }
                let Some(out) = op.get_out().and_then(|v| super::super::location(data, v)) else { continue };
                for (i, &head) in heads.iter().enumerate().filter(|(_, head)| head.overlaps(out)) {
                    let own = op.get_in(0).and_then(|v| super::super::location(data, v)) == Some(head);
                    let value = op.get_in(op.num_input() - 1).and_then(constant);
                    bits[i] = match (op.code(), value) {
                        _ if out != head => u8::MAX,
                        (OpCode::CPUI_COPY, Some(value)) => value as u8,
                        (OpCode::CPUI_INT_LEFT, Some(count)) if own => bits[i].checked_shl(count as u32).unwrap_or(0),
                        (OpCode::CPUI_INT_OR, Some(value)) if own => bits[i] | value as u8,
                        _ => u8::MAX,
                    };
                }
            }
            let block = data.bblocks_ref().block(bb);
            for i in (0..block.size_out()).filter(|&i| !cuts.contains(&(bb, i))) { work.push((block.get_out(i), bits)); }
        }
        for exit in &mut plan.escapes {
            let Some(bits) = leaving.get(&exit.id) else { continue };
            for i in AGES {
                // The other side looks at five clocks at most.
                if exit.count[i].is_none() && bits[i - FIRST] & 0x1f == 0 { exit.count[i] = Some(0); }
            }
        }
    }

    /// Land each store at its own place, if nothing can read memory before it would land.
    /// Then no path has to remember it. A port write behind it could overtake it, and an older
    /// store still on its way must not. True if anything landed.
    pub(super) fn land_in_place(&self, data: &mut Funcdata, groups: &Groups) -> KunaResult<bool> {
        let young = &groups[YOUNG];
        let own = self.at(data.get_address().get_offset()).entry;
        let carried = data.call_specs().iter().fold(own, |all, fc| all | self.behind(data, fc.get_op()));
        if carried & (1 << READY | 1 << YOUNG) != 0 || self.writes_ports(data, groups) { return Ok(false); }
        let plan = Plan::nothing();
        let frame = Frame::new(data, groups, self.stack);
        let passing = self.passing_stores(data);
        let reader = Reader { data, groups, plan: &plan, stops: self.stops, apart: None, passing: Some(&passing) };
        let outside = Reader { apart: Some(&frame.loads), ..reader };
        // The first or second store of an issue, by the operation that counts it.
        let mut sites = BTreeMap::new();
        for id in data.obank().iter_code(OpCode::CPUI_COPY) {
            let op = data.obank().get(id).unwrap();
            if op.get_out().and_then(|v| super::super::location(data, v)) != Some(young.count_location()) { continue; }
            let count = op.get_in(0).and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant()).map(|v| v.get_offset());
            if let (Some(n @ 1..=2), Some(bb)) = (count, op.get_parent()) {
                let behind = data.bb_ops(bb).iter().position(|&op| op == id).unwrap() + 1;
                sites.insert(id, (n as usize - 1, bb, behind));
            }
        }
        let mut found: BTreeSet<OpId> = sites.iter()
            .filter(|(&id, &(_, bb, behind))| {
                let on_stack = data.obank().get(id).is_some_and(|op| frame.stores.contains(op.get_addr()));
                (if on_stack { &reader } else { &outside }).from((bb, behind, 0), MEMORY, 1) == 0
            }).map(|(&id, _)| id).collect();
        let mut late: Vec<OpId> = sites.keys().copied().filter(|id| !found.contains(id)).collect();
        while let Some(id) = late.pop() {
            let (_, bb, behind) = sites[&id];
            for next in reader.next_issue((bb, behind)) {
                if found.remove(&next) { late.push(next); }
            }
        }
        for &id in &found {
            let word = 2 * sites[&id].0;
            let mut build = Builder { addr: data.obank().get(id).unwrap().get_addr().clone(), data: &mut *data };
            let [at, value] = [&young.payload[word], &young.payload[word + 1]];
            let at = build.data.new_varnode(at.size, &at.private, None);
            let value = build.data.new_varnode(value.size, &value.private, None);
            let landed = store(&mut build, "DATA", at, value)?;
            let clear = clear(&mut build, young)?;
            build.insert(clear, (id, true));
            build.insert(landed, (id, true));
        }
        Ok(!found.is_empty())
    }

    /// Does the function write a word outside the core?
    fn writes_ports(&self, data: &Funcdata, groups: &Groups) -> bool {
        let tag = groups[PORT[2]].count_location();
        data.obank().iter_alive().filter_map(|id| data.obank().get(id)).any(|op| {
            op.get_out().and_then(|v| super::super::location(data, v)).is_some_and(|out| out.overlaps(tag))
                && !op.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() == 0)
        })
    }

    /// Where paths meet with different stores on their way, land the stores at the end of
    /// each path. The oldest ones land there anyway, before the next issue reads. The others
    /// can go early if no first issue behind the block reads memory. True if anything landed.
    pub(super) fn land_at_joins(&self, data: &mut Funcdata, groups: &Groups, plan: &Plan) -> KunaResult<bool> {
        let mut found = Vec::new();
        let passing = self.passing_stores(data);
        let ports = self.writes_ports(data, groups);
        for (&bb, &[_, end]) in &plan.stores {
            if end.iter().all(|n| n.is_none_or(|n| n == 0)) { continue; }
            let block = data.bblocks_ref().block(bb);
            let behind: Vec<BlockId> = (0..block.size_out()).filter(|&i| !plan.cuts.contains(&(bb, i))).map(|i| block.get_out(i)).collect();
            // Every way out has to begin an issue.
            let begins = |to: &BlockId| data.bb_op_head(*to).and_then(|id| data.obank().get(id)).is_some_and(|op| op.is_instruction_start());
            if behind.is_empty() || !behind.iter().all(begins) { continue; }
            let differs = |queue: usize| end[queue].is_some_and(|n| n != 0)
                && behind.iter().any(|to| plan.stores.get(to).is_some_and(|&[start, _]| start[queue].is_none()));
            let [ready, young] = [differs(READY), differs(YOUNG)];
            let young = young && !ports && end[READY].is_some() && !behind.iter().any(|&to| self.reads_first(data, groups, &passing, to));
            if ready || young { found.push((bb, end, young)); }
        }
        for &(bb, end, young) in &found {
            let last = data.bb_op_tail(bb).filter(|&id| data.obank().get(id).is_some_and(|op| {
                matches!(op.code(), OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH)
            }));
            let addr = data.bb_op_tail(bb).and_then(|id| data.obank().get(id)).map_or_else(|| data.get_address().clone(), |op| op.get_addr().clone());
            let mut build = Builder { data, addr };
            for (queue, &count) in end.iter().enumerate().take(if young { 2 } else { 1 }) {
                let (group, count) = (&groups[queue], count.unwrap_or(0));
                if count == 0 { continue; }
                let mut ops = Vec::new();
                for word in group.payload.chunks(2).take(count as usize) {
                    let at = build.data.new_varnode(word[0].size, &word[0].private, None);
                    let value = build.data.new_varnode(word[1].size, &word[1].private, None);
                    ops.push(store(&mut build, "DATA", at, value)?);
                }
                ops.push(clear(&mut build, group)?);
                for op in ops {
                    match last {
                        Some(last) => build.insert(op, (last, false)),
                        None => build.data.op_insert_end(op, bb),
                    }
                }
            }
        }
        Ok(!found.is_empty())
    }

    /// The calls and returns whose other side sees a store before it lands.
    fn passing_stores(&self, data: &Funcdata) -> BTreeSet<OpId> {
        let own = self.at(data.get_address().get_offset());
        data.obank().iter_alive().filter(|&id| {
            let code = data.obank().get(id).unwrap().code();
            let keep = match code {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN if is_cut(data, id) => {
                    self.next(data, id).map_or(0, |next| self.at(next).entry)
                }
                OpCode::CPUI_RETURN => own.exit,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => match self.target(data, id) {
                    Target::Loop => QUEUES,
                    Target::Known(at) => self.at(at).entry,
                    Target::Unknown => 0,
                },
                _ => 0,
            };
            keep & (1 << READY | 1 << YOUNG) != 0
        }).collect()
    }

    /// Can the first issue at `start` read memory, or pass a store on?
    fn reads_first(&self, data: &Funcdata, groups: &Groups, passing: &BTreeSet<OpId>, start: BlockId) -> bool {
        let plan = Plan::nothing();
        Reader { data, groups, plan: &plan, stops: self.stops, apart: None, passing: Some(passing) }.from((start, 0, 0), MEMORY, 1) != 0
    }

    /// Before each transfer of `plan`, land what is queued and need not cross it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn land(
        &self, data: &mut Funcdata, groups: &Groups, operands: &Operands, plan: &mut Plan, stops: Stops,
        lift: &mut impl FnMut(&Address, u32) -> Option<Funcdata>,
    ) -> KunaResult<()> {
        self.note_interrupt(data, groups, plan, stops);
        let own = self.at(data.get_address().get_offset());
        let mut kept = data.call_specs().iter().fold(own.entry | own.exit, |all, fc| all | self.behind(data, fc.get_op()));
        let mut branched = false;
        let mut unseen = false;
        // What no one checks: a pointer names the callee, or no known function calls this one.
        let (mut called, mut returned) = (0, 0);
        for exit in &mut plan.escapes {
            let next = if is_cut(data, exit.id) { self.next(data, exit.id) } else { None };
            let keep = if let Some(next) = next { self.at(next).entry } else if !exit.call { own.exit } else {
                match self.target(data, exit.id) {
                    Target::Loop => QUEUES,
                    Target::Known(at) => {
                        let keep = self.at(at).entry;
                        // Flow can still turn a jump into a call that the survey did not see.
                        if queued(&exit.count) & !keep != 0 {
                            let to = Address::new(Rc::clone(data.get_address().get_space().unwrap()), at);
                            let callee = lift(&to, u32::MAX).filter(|callee| callee.bblocks_get_size() != 0);
                            unseen |= callee.is_none_or(|callee| {
                                sees(&callee, self, groups, operands, stops, None, &exit.count) & !keep != 0
                            });
                        }
                        keep
                    }
                    Target::Unknown => 0,
                }
            };
            // An operand is there only if something has just written it.
            let late = queued(&exit.count) & !keep & if exit.of_writes == 0 { !(1 << OF) } else { !0 };
            if !exit.call && next.is_none() && own.assumed.contains(&true) { returned |= late; }
            if exit.call && matches!(self.target(data, exit.id), Target::Unknown) { called |= late; }
            kept |= keep & queued(&exit.count);
            let mut lander = Lander {
                groups, counts: exit.count, at: exit.id, branched: false,
                build: Builder { addr: data.obank().get(exit.id).unwrap().get_addr().clone(), data: &mut *data },
            };
            // The oldest first, as the clocks would.
            for (age, &mode) in MODES.iter().enumerate() {
                if keep & (1 << mode) == 0 && lander.mode(mode)? {
                    exit.changed |= 0b11 << EFFECTIVE.start;
                    let landed = modes_at(&std::array::from_fn(|i| if i == mode || i == EFFECTIVE.start { exit.count[i] } else { Some(0) }));
                    exit.count[EFFECTIVE.start] = landed[1];
                    exit.count[EFFECTIVE.start + 1] = None;
                }
                if let Some(&stores) = [READY, YOUNG].get(age).filter(|&&i| keep & (1 << i) == 0) { lander.stores(stores)?; }
                if let Some(&port) = PORT.get(age).filter(|&&i| keep & (1 << i) == 0) { lander.port(port)?; }
            }
            branched |= lander.branched;
            for i in (0..GROUP_COUNT).filter(|&i| QUEUES & !keep & (1 << i) != 0) { exit.count[i] = Some(0); }
        }
        if branched { data.structure_reset(); }
        if kept & QUEUES != 0 {
            data.warning_header("Pipeline: another function can see a write of this one before it lands, or the reverse. The pending words are explicit.");
        }
        if unseen {
            data.warning_header("Pipeline: a callee can read the word before a write that is on its way at the call. This C lands the write first.");
        }
        for (what, groups) in [("calls an unknown function", called), ("returns to an unknown caller", returned)] {
            let found: Vec<&str> = ON_THE_WAY.iter().filter(|(_, of)| of.iter().any(|&i| groups & (1 << i) != 0)).map(|(name, _)| *name).collect();
            if !found.is_empty() {
                data.warning_header(&format!("{what} while {} can be on its way. This C lands it first.", found.join(" or ")));
            }
        }
        Ok(())
    }

    /// The entry of an interrupt loses two clocks. Only a word for a mode or a
    /// loop register that the interrupted code has just written lands later.
    fn note_interrupt(&self, data: &mut Funcdata, groups: &Groups, plan: &Plan, stops: Stops) {
        let Some(latch) = self.latch else { return };
        let returns = data.obank().iter_alive().any(|id| {
            data.obank().get(id).and_then(|op| op.get_out()).and_then(|v| super::super::location(data, v)) == Some(latch)
        });
        let late = AGES.fold(1 << MODES[1], |all, i| all | 1 << i);
        if returns && (Reader { data, groups, plan, stops, apart: None, passing: None }).sees(None, late, 1) != 0 {
            data.warning_header("Interrupt entry: the first issue still reads the old word of a mode or loop register that the interrupted code wrote just before.");
        }
    }
}

/// Lands words in front of one transfer.
struct Lander<'a> { build: Builder<'a>, groups: &'a Groups, counts: Counts, at: OpId, branched: bool }

impl Lander<'_> {
    fn read(&mut self, at: &Address, size: i32) -> VarnodeId { self.build.data.new_varnode(size, at, None) }

    fn compute(&mut self, code: OpCode, inputs: &[VarnodeId], size: i32) -> KunaResult<VarnodeId> {
        let op = self.build.op(code, inputs)?;
        let out = self.build.data.new_unique_out(size, op)?;
        self.build.insert(op, (self.at, false));
        Ok(out)
    }

    /// `ops`, if the comparison of `left` and `right` holds, or always without one.
    fn when(
        &mut self, test: Option<(OpCode, VarnodeId, VarnodeId)>, ops: impl FnOnce(&mut Builder) -> KunaResult<Vec<OpId>>,
    ) -> KunaResult<()> {
        let place = (self.at, false);
        let Some((code, left, right)) = test else {
            for op in ops(&mut self.build)? { self.build.insert(op, place); }
            return Ok(());
        };
        let test = self.compute(code, &[left, right], 1)?;
        let target = self.build.data.new_code_ref(&self.build.addr);
        self.branched = true;
        self.build.when(target, test, place, ops)
    }

    /// One or two stores in DATA.
    fn stores(&mut self, group: usize) -> KunaResult<()> {
        let [a, v, b, w] = &self.groups[group].payload[..] else { return Ok(()) };
        let count = &self.groups[group].count;
        for (n, at, word) in [(0, a, v), (1, b, w)] {
            let test = match self.counts[group] {
                Some(count) if count <= n => continue,
                Some(_) => None,
                None => {
                    let held = self.read(&count.private, count.size);
                    let limit = self.build.data.new_constant(count.size, if n == 0 { 0 } else { 2 });
                    Some((if n == 0 { OpCode::CPUI_INT_NOTEQUAL } else { OpCode::CPUI_INT_EQUAL }, held, limit))
                }
            };
            self.when(test, |build| {
                let to = build.data.new_varnode(at.size, &at.private, None);
                let value = build.data.new_varnode(word.size, &word.private, None);
                Ok(vec![store(build, "DATA", to, value)?])
            })?;
        }
        Ok(())
    }

    /// One word for a port of EXT, or of IO. The tag is positive or negative.
    fn port(&mut self, group: usize) -> KunaResult<()> {
        let (tag, word) = (&self.groups[group].count, &self.groups[group].payload[0]);
        for (space, size, bits, code) in [("EXT", 2, 0x1ff, OpCode::CPUI_INT_SLESS), ("IO", 3, 0xff_ffff, OpCode::CPUI_INT_SLESS)] {
            let external = space == "EXT";
            let test = match self.counts[group] {
                Some(tag) if tag == 0 || (tag as u32 as i32 > 0) != external => continue,
                Some(_) => None,
                None => {
                    let zero = self.build.data.new_constant(tag.size, 0);
                    let held = self.read(&tag.private, tag.size);
                    Some(if external { (code, zero, held) } else { (code, held, zero) })
                }
            };
            let to = match self.counts[group] {
                Some(tag) => self.build.data.new_constant(size, tag & bits),
                None => {
                    let held = self.read(&tag.private, tag.size);
                    let low = self.build.data.new_constant(4, 0);
                    let at = self.compute(OpCode::CPUI_SUBPIECE, &[held, low], size)?;
                    if external {
                        let mask = self.build.data.new_constant(size, bits);
                        self.compute(OpCode::CPUI_INT_AND, &[at, mask], size)?
                    } else { at }
                }
            };
            self.when(test, |build| {
                let value = build.data.new_varnode(word.size, &word.private, None);
                Ok(vec![store(build, space, to, value)?])
            })?;
        }
        Ok(())
    }

    /// One word for `pacfg` or `intbase`, below its kind. False if there is none.
    fn mode(&mut self, group: usize) -> KunaResult<bool> {
        if self.counts[group] == Some(0) { return Ok(false); }
        let tag = &self.groups[group].count;
        for (i, kind) in [(EFFECTIVE.start, 1), (EFFECTIVE.start + 1, 2)] {
            let to = &self.groups[i].count;
            let test = match self.counts[group] {
                Some(tag) if tag >> 16 != kind => continue,
                Some(_) => None,
                None => {
                    let held = self.read(&(&tag.private + 2), 2);
                    let kind = self.build.data.new_constant(2, kind);
                    Some((OpCode::CPUI_INT_EQUAL, held, kind))
                }
            };
            self.when(test, |build| {
                let word = build.data.new_varnode(to.size, &tag.private, None);
                let op = build.op(OpCode::CPUI_COPY, &[word])?;
                build.data.new_varnode_out(to.size, &to.private, op)?;
                Ok(vec![op])
            })?;
        }
        Ok(true)
    }
}

/// Empty a store queue. A plain zero would look like the start of the next clock.
fn clear(build: &mut Builder, group: &Group) -> KunaResult<OpId> {
    let held = build.data.new_varnode(group.count.size, &group.count.private, None);
    let none = build.data.new_constant(group.count.size, 0);
    let op = build.op(OpCode::CPUI_INT_AND, &[held, none])?;
    build.data.new_varnode_out(group.count.size, &group.count.private, op)?;
    Ok(op)
}

fn store(build: &mut Builder, space: &str, at: VarnodeId, value: VarnodeId) -> KunaResult<OpId> {
    let space = build.data.get_arch().manage().get_space_by_name(space)
        .ok_or_else(|| kuna_base::error::KunaError::lowlevel("Carmel memory space is missing"))?.clone();
    let space = build.data.new_varnode_space(&space);
    build.op(OpCode::CPUI_STORE, &[space, at, value])
}
