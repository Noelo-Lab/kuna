//! Keep pending writes local until a transfer can expose them. The raw
//! p-code alone decides what advances, which address is used, and when the
//! store is observed. There are no instruction or issue counts here.

use super::{Loc, Prefix, read_known};
use crate::{architecture::Architecture, context::{BlockId, OpId, VarnodeId}, dtype::{Datatype, type_metatype}, funcdata::Funcdata, p4_calls::kuna_loopkeep};
use kuna_base::{address::Address, error::KunaResult};
use kuna_num::opcodes::OpCode;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

#[path = "kuna_reclaimedargs.rs"]
pub(crate) mod kuna_reclaimedargs;
#[path = "kuna_keptregisters.rs"]
pub(crate) mod kuna_keptregisters;
#[path = "kuna_carmelblocks.rs"]
mod kuna_carmelblocks;
#[path = "kuna_carmelqueues.rs"]
pub(crate) mod kuna_carmelqueues;

struct Field {
    private: Address,
    shared: Address,
    size: i32,
    ty: Rc<Datatype>,
}

impl Field {
    fn location(&self) -> Loc {
        Loc(self.private.get_space().unwrap().get_index(), self.private.get_offset(), self.size)
    }
    fn unsigned(arch: &Architecture, local: &str, shared: &str) -> Option<Self> {
        let a = arch.translate().get_register_data(local).ok()?;
        let b = arch.translate().get_register_data(shared).ok()?;
        let ty = arch.types().get_base(a.size as i32, type_metatype::TYPE_UINT).ok()?;
        (a.size == b.size).then_some(Field {
            private: Address::new(a.space?, a.offset),
            shared: Address::new(b.space?, b.offset),
            ty, size: a.size as i32,
        })
    }
}

// A tagged OF write carries its own value. The consumer sees its word
// when the tag reaches D1. Carry the effective modes separately: they
// may outlive the last queued update.
/// The store and limiter mode. It has no private copy, so nothing is passed on.
const ECFG: usize = 21;
const OF: usize = 22;
const GROUP_COUNT: usize = OF + 1;
type Groups = [Group; GROUP_COUNT];

/// Which of the guard bytes `gb0` to `gb2` each call of the raw body `data` to one of the
/// `wanted` functions leaves as they were ([`kuna_keptregisters::left_alone`]). The value
/// below a byte has to stay as well, or the C takes both from the callee.
pub(crate) fn guards_left_alone(
    arch: &Architecture, data: &Funcdata, wanted: impl Fn(&Address) -> bool,
    known: &mut BTreeMap<u64, kuna_keptregisters::Held>, lift: impl FnMut(&Address, u32) -> Option<Funcdata>,
) -> BTreeMap<OpId, [bool; 3]> {
    let (Some(groups), Some(operands)) = (groups(arch), Operands::new(arch)) else { return BTreeMap::new() };
    let found = kuna_keptregisters::left_alone(data, &operands, &groups, Stops::new(arch), wanted, known, lift);
    let whole = |kept: kuna_keptregisters::Bytes, n: usize| kept >> (8 * n) & 0x1f == 0x1f;
    found.into_iter().map(|(call, kept)| (call, std::array::from_fn(|n| whole(kept, n)))).collect()
}

/// The bytes of operands that do not matter to the raw body `data` in the mode that it sets
/// itself in `ecfg` ([`kuna_keptregisters::idle_operands`]). A value stated for its entry does
/// not count: its callers learn only what holds without.
pub(crate) fn idle_operands(arch: &Architecture, data: &Funcdata) -> BTreeMap<OpId, [u8; 2]> {
    let (Some(groups), Some(operands)) = (groups(arch), Operands::new(arch)) else { return BTreeMap::new() };
    let mode = arch.translate().get_register_data("ecfg").ok()
        .and_then(|r| Some(Loc(r.space.as_ref()?.get_index(), r.offset, i32::try_from(r.size).ok()?)));
    let Some(mode) = mode else { return BTreeMap::new() };
    kuna_keptregisters::idle_operands(data, &operands, &groups, Stops::new(arch), mode)
}

/// The bytes of what can be in flight where a function returns or calls another one. The
/// copies of the accumulators that every issue makes for the next one are left out.
pub(crate) fn in_flight(arch: &Architecture) -> Option<std::collections::BTreeSet<(i32, u64)>> {
    let groups = groups(arch)?;
    let counts = groups.iter().map(|group| group.count.location());
    let fields = groups[..OF].iter().flat_map(|group| group.payload.iter().map(Field::location));
    Some(counts.chain(fields).flat_map(|at| (0..at.2.max(0) as u64).map(move |i| (at.0, at.1 + i))).collect())
}

fn groups(arch: &Architecture) -> Option<Groups> {
    let scalar = |local, shared| Some(Group {
        count: Field::unsigned(arch, local, shared)?, payload: Vec::new(),
    });
    Some([
        Group::new(arch, "Ready")?, Group::new(arch, "Young")?,
        Group::pointers(arch, 0)?, Group::pointers(arch, 1)?,
        scalar("lateD1", "pendingD1")?, scalar("lateD2", "pendingD2")?,
        scalar("lateDA", "pendingDA")?, scalar("lateOF", "pendingOF")?,
        scalar("pacfg", "activeMode")?, scalar("intbase", "vectorBase")?, scalar("fftv", "fftLimit")?,
        Group::external(arch, "Young")?, Group::external(arch, "Middle")?, Group::external(arch, "Ready")?,
        Group::history(arch, "lsaAge", &[
            "heldLsa1", "levelLsa1", "heldLsa2", "levelLsa2", "heldLsa3", "levelLsa3",
        ])?,
        Group::history(arch, "leaAge", &[
            "heldLea1", "levelLea1", "heldLea2", "levelLea2", "heldLea3", "levelLea3",
        ])?,
        Group::history(arch, "lcAge", &[
            "heldLc1", "levelLc1", "heldLc2", "levelLc2", "heldLc3", "levelLc3",
        ])?,
        Group::history(arch, "statusAge", &["heldStatus1", "heldStatus2", "heldStatus3"])?,
        Group::history(arch, "countAge", &["priorCount"])?,
        Group::history(arch, "startAge", &[])?,
        Group::history(arch, "onePass", &["previousStart"])?,
        scalar("ecfg", "ecfg")?,
        Group::history(arch, "ofValid", &[
            "ofA0l", "ofA0h", "ofA1l", "ofA1h", "ofA2l", "ofA2h",
            "ofA3l", "ofA3h", "ofA4l", "ofA4h", "ofA5l", "ofA5h", "ofMinmax",
        ])?,
    ])
}

struct Group {
    count: Field,
    payload: Vec<Field>,
}

impl Group {
    fn new(arch: &Architecture, group: &str) -> Option<Self> {
        let types = arch.types();
        let unit = arch.manage().get_space_by_name("DATA")?.get_word_size();
        let word = types.get_base(unit as i32, type_metatype::TYPE_INT).ok()?;
        let pair = |suffix: &str| {
            let reg = |prefix: &str| arch.translate().get_register_data(&format!("{prefix}{group}{suffix}")).ok();
            let a = reg("wb")?;
            let b = reg("pending")?;
            // A producer need not dereference its own address. Both functions
            // must still use the same pointer and pointee types.
            let ty = match suffix {
                "A" | "B" => types.get_type_pointer(a.size as i32, Rc::clone(&word), unit).ok()?,
                "N" => types.get_base(a.size as i32, type_metatype::TYPE_UINT).ok()?,
                _ => Rc::clone(&word),
            };
            (a.size == b.size && ty.get_size() == a.size as i32).then_some(Field {
                ty,
                private: Address::new(a.space?, a.offset),
                shared: Address::new(b.space?, b.offset),
                size: a.size as i32,
            })
        };
        Some(Group { count: pair("N")?, payload: vec![pair("A")?, pair("V")?, pair("B")?, pair("W")?] })
    }

    fn pointers(arch: &Architecture, generation: usize) -> Option<Self> {
        let pair = |local: &str, shared: &str| Field::unsigned(arch, local, shared);
        let (local, shared) = if generation == 0 { ("held", "pending") } else { ("prior", "older") };
        let mut payload = POINTERS.iter().map(|name| {
            pair(&format!("{local}{name}"), &format!("{shared}{name}"))
        }).collect::<Option<Vec<_>>>()?;
        if generation == 0 { payload.push(pair("landedNow", "landedSp")?); }
        let count = pair(&format!("d2P{generation}"), &format!("pendingP{generation}"))?;
        Some(Self { count, payload })
    }

    // The marked port of a write to EXT serves as its count.
    fn external(arch: &Architecture, stage: &str) -> Option<Self> {
        let pair = |part: &str| Field::unsigned(arch, &format!("ext{stage}{part}"), &format!("pendingExt{stage}{part}"));
        Some(Self { count: pair("At")?, payload: vec![pair("V")?] })
    }

    // Age bits count clocks, not array positions. The payload is the
    // sequence of writes, newest first, with no holes for empty clocks.
    fn history(arch: &Architecture, head: &str, words: &[&str]) -> Option<Self> {
        let pair = |name: &str| Field::unsigned(arch, name, &format!("next_{name}"));
        Some(Self {
            count: pair(head)?,
            payload: words.iter().map(|name| pair(name)).collect::<Option<_>>()?,
        })
    }

    fn count_location(&self) -> Loc {
        self.count.location()
    }

    fn count(&self, known: &[(Loc, u64)]) -> Option<u64> {
        read_known(self.count_location(), self.count.private.get_space()?.is_big_endian(), known)
    }
}

const POINTERS: [&str; 27] = [
    "R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7",
    "Rn0", "Rn1", "Rn2", "Rn3", "Rn4", "Rn5", "Rn6", "Rn7",
    "Rm0", "Rm2", "Rm4", "Rm6", "Rl0", "Rl2", "Rl4", "Rl6", "Rf0", "Rf4", "Sp",
];

/// The bit behind that of "Sp".
const LANDED: u64 = 1 << POINTERS.len();

// Control registers the compiler spec makes global. Each function reads and
// writes them in place, without a separate copy for the boundary.
const CONTROL: &[&str] = &[
    "rm0", "rm2", "rm4", "rm6", "rl0", "rl2", "rl4", "rl6", "ecfg", "ccfg1", "ccfg2", "ctbl",
    "rf0", "rf4", "minmax", "pstatus", "interruptMask", "insideException", "lc", "lsa", "lea",
    "lc1", "lc2", "lc3", "lc4", "lsa1", "lsa2", "lsa3", "lsa4", "lea1", "lea2", "lea3", "lea4",
    "astatus", "r0s", "r1s", "rn0s", "rn1s", "rm0s", "rl0s", "pacfgs", "ests", "ecfgs", "a2s", "a3s",
    "entryGuard0", "entryGuard1", "entryGuard2", "resultGuard0", "resultGuard1", "resultEst",
];

// The words of est that a move to DATA can still read. Bit 15 marks one, so
// zero says that est did not change lately.
const SNAPSHOTS: [&str; 2] = ["estNow", "estPrior"];

// Global types must survive replacement of free reads by heritage. Give both
// sides of a call the same storage definition, including callers which only
// produce the address and never dereference it.
pub(crate) fn install(arch: &mut Architecture) -> KunaResult<()> {
    use crate::varnode::varnode_flags::{namelock, typelock};
    let Some(scope) = arch.symboltab.get_global_scope() else { return Ok(()) };
    let Some(groups) = groups(arch) else { return Ok(()) };
    let Some(control) = CONTROL.iter().map(|name| Field::unsigned(arch, name, name)).collect::<Option<Vec<_>>>()
    else { return Ok(()) };
    let queued = groups.into_iter().enumerate().filter(|&(i, _)| i != ECFG).map(|(_, group)| group);
    for field in queued.flat_map(|g| std::iter::once(g.count).chain(g.payload)).chain(control) {
        let name = arch.translate().get_register_name(
            field.shared.get_space().unwrap(), field.shared.get_offset(), field.size,
        );
        let mut ty = field.ty;
        if arch.symboltab.get_property(&field.shared) & crate::varnode::varnode_flags::volatil != 0 {
            ty = arch.types().get_qualified_type(ty, crate::kuna_typequal::VOLATILE)?;
        }
        let (id, _) = arch.symboltab.add_symbol_mapped(
            scope, &name, Rc::clone(&ty), &field.shared, &Address::new_invalid(),
        )?;
        arch.symboltab.set_attribute(id, typelock | namelock);
        arch.pipeline_registers.insert(name, ty);
    }
    Ok(())
}

// A captured half that has not been written since the capture is exactly
// its live register. Do not pass a local copy of a callee-saved register:
// in the callee's C it need not even be an argument.
const ALL_LANES: u64 = (1 << 13) - 1;
struct Operands([Loc; 13]);

impl Operands {
    fn new(arch: &Architecture) -> Option<Self> {
        let mut lanes = [Loc(0, 0, 0); 13];
        for (lane, name) in lanes.iter_mut().zip([
            "a0l", "a0h", "a1l", "a1h", "a2l", "a2h", "a3l", "a3h", "a4l", "a4h", "a5l", "a5h", "minmax",
        ]) {
            let reg = arch.translate().get_register_data(name).ok()?;
            *lane = Loc(reg.space?.get_index(), reg.offset, reg.size as i32);
        }
        Some(Self(lanes))
    }

    fn written(&self, out: Loc) -> u64 {
        if out.0 != self.0[0].0 { return 0; }
        let mut mask = 0;
        for (i, reg) in self.0.iter().enumerate() {
            if reg.overlaps(out) { mask |= 1 << i; }
        }
        mask
    }
}

type Counts = [Option<u64>; GROUP_COUNT];

fn intersect(mut a: Counts, b: Counts) -> Counts {
    for (x, y) in a.iter_mut().zip(b) {
        if *x != y { *x = None; }
    }
    a
}

#[derive(Clone)]
struct Facts {
    known: Vec<(Loc, u64)>,
    at: Option<Address>,
    shared: Counts,
    changed: u32,
    of_writes: u64,
}

impl Facts {
    fn merge(&mut self, other: &Facts) -> bool {
        let old = (self.known.len(), self.at.is_some(), self.shared, self.changed, self.of_writes);
        self.known.retain(|fact| other.known.contains(fact));
        if self.at != other.at {
            self.at = None;
        }
        self.shared = intersect(self.shared, other.shared);
        self.changed |= other.changed;
        self.of_writes |= other.of_writes;
        old != (self.known.len(), self.at.is_some(), self.shared, self.changed, self.of_writes)
    }
}

struct Escape {
    id: OpId,
    call: bool,
    count: Counts,
    shared: Counts,
    changed: u32,
    of_writes: u64,
}

struct Plan {
    initial: Counts,
    cuts: Vec<(BlockId, i32)>,
    escapes: Vec<Escape>,
    /// The registers each reachable load or store through an address names,
    /// None for all of them. Missing when nothing was proven.
    indexed: Option<BTreeMap<OpId, Option<Loc>>>,
    /// The counts of the two store queues where a block starts and ends.
    stores: BTreeMap<BlockId, [[Option<u64>; 2]; 2]>,
    /// Each input that names a mode register, by [`MODE_REGISTERS`], and its value if every
    /// path agrees. Only with a contract.
    modes: ModeReads,
}

impl Plan {
    fn nothing() -> Self {
        Self {
            initial: [None; GROUP_COUNT], cuts: Vec::new(), escapes: Vec::new(), indexed: Some(BTreeMap::new()),
            stores: BTreeMap::new(), modes: BTreeMap::new(),
        }
    }
}

type ModeReads = BTreeMap<(OpId, i32), (usize, Option<u64>)>;

/// The registers with a value that a function can expect from its caller.
const MODE_REGISTERS: [usize; 2] = [ECFG, 8];

// When the full proof stops, a clear can still prove a count empty,
// through copies and shifts of an age. Only a constant branch condition
// in the same block can rule out an edge.
// Dropping the clear would export uninitialized local words. Use the low
// bits for the groups before OF and one bit per operand half above them.
// Each block gains each bit at most once, even around a loop.
fn conservative(
    data: &Funcdata, groups: &Groups, operands: &Operands, calls: Option<&BTreeMap<OpId, Leaf>>, given: Option<&Counts>,
) -> Plan {
    let mut initial = if calls.is_some() {
        let prefix = Prefix::at_entry(data, |_| false);
        groups.each_ref().map(|g| g.count(&prefix.known))
    } else { [None; GROUP_COUNT] };
    // Without a contract the operand words count as unknown here.
    let mut empty = initial;
    empty[OF] = None;
    if let Some(given) = given {
        for (count, given) in initial.iter_mut().zip(given) { *count = count.or(*given); }
        empty = initial;
    }
    Plan { initial, ..fallback(data, groups.each_ref().map(Group::count_location), operands, empty, calls) }
}

fn fallback(
    data: &Funcdata, heads: [Loc; GROUP_COUNT], operands: &Operands, initial: Counts,
    calls: Option<&BTreeMap<OpId, Leaf>>,
) -> Plan {
    const LANES: u64 = ALL_LANES << OF;
    const ALL: u64 = LANES | ((1 << OF) - 1);
    enum Effect { Write(u64), Copy(u64, u64), Escape(usize, u64, u64) }
    let mut prefix = Prefix {
        data, known: Vec::new(), previous: None, mode_switch: |_| false, loads: Vec::new(), registers: Some(heads[0].0),
    };
    let mut escapes = Vec::new();
    let mut live = Vec::new();
    let mut flow = BTreeMap::new();
    for i in 0..data.bblocks_get_size() {
        let bb = data.bblocks_get_block(i);
        let block = data.bblocks_ref().block(bb);
        let mut effects = Vec::new();
        let mut last = None;
        let mut taken = None;
        for id in data.bb_ops(bb) {
            let op = data.obank().get(id).unwrap();
            let mut out = op.get_out().and_then(|v| super::location(data, v));
            if matches!(op.code(), OpCode::CPUI_STORE | OpCode::CPUI_CBRANCH) {
                // The D2 history address or the test of the number of empty
                // clocks can be one constant operation before the use.
                prefix.known.clear();
                if let Some(prev) = last { prefix.execute(prev); }
                if op.code() == OpCode::CPUI_CBRANCH && block.size_out() == 2 && data.bb_op_tail(bb) == Some(id) {
                    taken = prefix.input(id, 1).map(|v| i32::from((v != 0) != op.is_boolean_flip()));
                } else if let Some(at) = prefix.indexed(id) {
                    out = at;
                    if at.is_none() { effects.push(Effect::Write(ALL)); }
                }
            }
            last = Some(id);
            if let Some(at) = out.filter(|at| at.0 == heads[0].0) {
                let bits = operands.written(at);
                if bits != 0 { effects.push(Effect::Write(bits << OF)); }
                for (i, &head) in heads.iter().enumerate() {
                    if !head.overlaps(at) { continue; }
                    let to = if i == OF { LANES } else { 1 << i };
                    if i != OF && at == head && op.code() == OpCode::CPUI_INT_LEFT
                        && op.get_in(0).and_then(|v| super::location(data, v)) == Some(head)
                    {
                        // An empty age stays empty as clocks pass.
                        continue;
                    }
                    if at == head && op.code() == OpCode::CPUI_COPY {
                        let src = op.get_in(0).unwrap();
                        let value = data.vbank().get(src).unwrap();
                        // A capture starts with all halves equal to the live
                        // words. A gap invalidates them. Neither needs a copy.
                        if i == OF || (value.is_constant() && value.get_offset() == 0) {
                            effects.push(Effect::Copy(to, 0));
                            continue;
                        }
                        let from = super::location(data, src);
                        if let Some(j) = heads[..OF].iter().position(|&h| Some(h) == from) {
                            effects.push(Effect::Copy(to, 1 << j));
                            continue;
                        }
                    }
                    effects.push(Effect::Write(to));
                }
            }
            let call = match op.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => true,
                OpCode::CPUI_RETURN => false,
                _ => continue,
            };
            let leaf = calls.and_then(|calls| calls.get(&id)).copied().unwrap_or_default();
            let lanes = if leaf.empty & (1 << OF) != 0 { LANES } else { 0 };
            let empty = u64::from(leaf.empty) & ((1 << OF) - 1) | lanes;
            effects.push(Effect::Escape(escapes.len(), u64::from(leaf.quiet), empty));
            live.push(0u64);
            escapes.push(Escape {
                id, call, count: [None; GROUP_COUNT], shared: [None; GROUP_COUNT], changed: u32::MAX, of_writes: 0,
            });
        }
        flow.insert(bb, (effects, taken, None::<u64>));
    }
    let mut queue = VecDeque::new();
    if data.bblocks_get_size() != 0 {
        let mut start = ALL;
        for (i, count) in initial[..OF].iter().enumerate() {
            if *count == Some(0) { start &= !(1 << i); }
        }
        if initial[OF] == Some(0) { start &= !LANES; }
        queue.push_back((data.bblocks_get_block(0), start));
    }
    while let Some((bb, mut bits)) = queue.pop_front() {
        let (effects, taken, incoming) = flow.get_mut(&bb).unwrap();
        if let Some(old) = *incoming {
            bits |= old;
            if bits == old { continue; }
        }
        *incoming = Some(bits);
        for effect in effects.iter() {
            match *effect {
                Effect::Write(mask) => bits |= mask,
                Effect::Copy(to, from) => bits = if bits & from == 0 { bits & !to } else { bits | to },
                // An empty age that the leaf only shifts is still empty.
                Effect::Escape(i, quiet, empty) => { live[i] |= bits; bits = ALL & !(quiet & !bits) & !empty; }
            }
        }
        let block = data.bblocks_ref().block(bb);
        for i in 0..block.size_out() {
            if taken.is_none_or(|edge| edge == i) { queue.push_back((block.get_out(i), bits)); }
        }
    }
    for (exit, bits) in escapes.iter_mut().zip(live) {
        exit.of_writes = bits >> OF;
        for (i, count) in exit.count.iter_mut().enumerate() {
            if bits & (if i == OF { LANES } else { 1 << i }) == 0 { *count = Some(0); }
        }
    }
    Plan { initial, cuts: Vec::new(), escapes, indexed: None, stores: BTreeMap::new(), modes: BTreeMap::new() }
}

// These operations stop the default emulator. Keep them in the IR and
// continue the proof: none changes a tracked field if it returns.
#[derive(Clone, Copy, Default)]
pub(crate) struct Stops([Option<u64>; 4]);

/// The ids of these operations.
pub(crate) fn stops(arch: &Architecture) -> Vec<u32> {
    stop_ids(arch).into_iter().flatten().collect()
}

pub(crate) fn stop_ids(arch: &Architecture) -> [Option<u32>; 4] {
    Stops::new(arch).0.map(|id| id.map(|id| id as u32))
}

impl Stops {
    pub(crate) fn new(arch: &Architecture) -> Self {
        Self(["dataPortError", "loopStateError", "portTrapArmed", "programCopyError"].map(|name| {
            arch.userops.get_op_by_name(name.as_bytes()).map(|op| op.get_index() as u64)
        }))
    }

    pub(crate) fn contains(self, id: Option<u64>) -> bool {
        id.is_some() && self.0.contains(&id)
    }
}

fn proof(
    data: &Funcdata, groups: &Groups, operands: &Operands, calls: Option<&BTreeMap<OpId, Leaf>>, stops: Stops,
    given: Option<&Counts>,
) -> Option<Plan> {
    let n = data.bblocks_get_size() as usize;
    if n == 0 || n > 65536 { return None; }
    let blocks: Vec<_> = (0..n).map(|i| data.bblocks_get_block(i as i32)).collect();
    let indices: BTreeMap<_, _> = blocks.iter().enumerate().map(|(i, &b)| (b, i)).collect();
    // A callee summary must hold for every caller, even when the user has
    // specified tracked values for a standalone entry at that address.
    let mode_switch = |_| false;
    let mut prefix = if calls.is_some() {
        Prefix::at_entry(data, mode_switch)
    } else {
        Prefix { data, known: Vec::new(), previous: None, mode_switch, loads: Vec::new(), registers: None }
    };
    let mut states = vec![None; n];
    let heads = groups.each_ref().map(Group::count_location);
    prefix.registers = Some(heads[0].0);
    let mut indexed = BTreeMap::new();
    for (g, count) in groups.iter().zip(given.into_iter().flatten()) {
        if let Some(n) = count.filter(|_| g.count(&prefix.known).is_none()) { prefix.known.push((g.count_location(), n)); }
    }
    let initial = groups.each_ref().map(|g| g.count(&prefix.known));
    states[0] = Some(Facts {
        known: std::mem::take(&mut prefix.known), at: None, shared: initial, changed: 0, of_writes: ALL_LANES,
    });
    let mut queue = VecDeque::from([0usize]);
    let mut queued = vec![false; n];
    let mut edges = vec![None; n];
    let mut ends = vec![None; n];
    let mut modes = BTreeMap::new();
    let mut escape = BTreeMap::new();
    let mut budget = 1_000_000usize;
    let in_loop = calls.is_some_and(|calls| calls.values().any(|leaf| leaf.quiet != 0));
    let kept: &[Loc] = if given.is_some() { &heads } else if in_loop { &heads[LOOP_AGES] } else { &[] };
    while let Some(i) = queue.pop_front() {
        queued[i] = false;
        let bb = blocks[i];
        let block = data.bblocks_ref().block(bb);
        let mut state = states[i].clone()?;
        prefix.known = std::mem::take(&mut state.known);
        prefix.previous = state.at.take();
        edges[i] = None;
        for id in data.bb_ops(bb) {
            budget = budget.checked_sub(1)?;
            let op = data.obank().get(id)?;
            for slot in (0..op.num_input()).filter(|_| given.is_some()) {
                let Some(at) = op.get_in(slot).and_then(|v| super::location(data, v)) else { continue };
                let Some(&i) = MODE_REGISTERS.iter().find(|&&i| heads[i].overlaps(at)) else { continue };
                let value = read_known(at, false, &prefix.known);
                modes.entry((id, slot)).and_modify(|(_, old)| if *old != value { *old = None; }).or_insert((i, value));
            }
            match op.code() {
                OpCode::CPUI_CBRANCH if block.size_out() == 2 && data.bb_op_tail(bb) == Some(id) => {
                    edges[i] = prefix.input(id, 1).map(|v| i32::from((v != 0) != op.is_boolean_flip()));
                }
                OpCode::CPUI_CALLOTHER if op.get_out().is_none() && stops.contains(prefix.input(id, 0)) => {}
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN => {
                    let call = op.code() != OpCode::CPUI_RETURN;
                    let mut count = groups.each_ref().map(|g| g.count(&prefix.known));
                    count[OF] = count[OF].map(|valid| valid & state.of_writes);
                    escape.insert(id, Escape {
                        id, call, count,
                        shared: state.shared, changed: state.changed, of_writes: state.of_writes,
                    });
                    if !call { continue; }
                    state.changed = 0;
                    state.of_writes = ALL_LANES;
                    // A callee summary never consults another summary. A nested
                    // call invalidates all facts, just like an unknown target.
                    state.shared = calls.and_then(|map| map.get(&id)).copied().unwrap_or_default().outcome(&count);
                    prefix.known.clear();
                    for (g, n) in groups.iter().zip(state.shared) {
                        if let Some(n) = n { prefix.known.push((g.count_location(), n)); }
                    }
                }
                _ => {
                    // Count partial writes too, e.g. either half of a tagged
                    // update. A value only read need not be written back.
                    let access = prefix.indexed(id);
                    if let Some(at) = access {
                        indexed.entry(id).and_modify(|old| if *old != at { *old = None; }).or_insert(at);
                    }
                    if op.code() == OpCode::CPUI_STORE && access == Some(None) {
                        state.changed = u32::MAX;
                        state.of_writes = ALL_LANES;
                    }
                    let stored = access.flatten().filter(|_| op.code() == OpCode::CPUI_STORE);
                    if let Some(out) = op.get_out().and_then(|v| super::location(data, v)).or(stored) {
                        if out.0 == heads[0].0 {
                            // captureOF sets the mask after copying all thirteen words.
                            // Only subsequent writes can make a copy differ at a transfer.
                            if out == heads[OF] && op.code() == OpCode::CPUI_COPY {
                                state.of_writes = 0;
                            } else if out.overlaps(heads[OF]) {
                                state.of_writes = ALL_LANES;
                            } else {
                                state.of_writes |= operands.written(out);
                            }
                            for (i, head) in heads.iter().enumerate() {
                                if head.overlaps(out) { state.changed |= 1 << i; }
                            }
                        }
                    }
                    // A pointer written behind the call goes to its history by
                    // address. That word is no loop age and no other count.
                    let counts: Vec<_> = stored.filter(|_| !kept.is_empty()).map_or_else(Vec::new, |at| {
                        prefix.known.iter().copied().filter(|(loc, _)| kept.contains(loc) && !loc.overlaps(at)).collect()
                    });
                    if !prefix.execute(id) { return None; }
                    prefix.known.extend(counts);
                }
            }
        }
        ends[i] = Some([0, 1].map(|g| groups[g].count(&prefix.known)));
        // Forget facts rather than copying an ever larger input into
        // every successor. Only the counts determine boundary liveness.
        if prefix.known.len() > 64 {
            prefix.known.retain(|(loc, _)| groups.iter().enumerate()
                .any(|(i, g)| g.count_location() == *loc && (i != ECFG || given.is_some())));
        }
        state.known = std::mem::take(&mut prefix.known);
        state.at = prefix.previous.take();
        for edge in 0..block.size_out() {
            if edges[i].is_some_and(|taken| taken != edge) { continue; }
            let next = *indices.get(&block.get_out(edge))?;
            let changed = match &mut states[next] {
                Some(old) => old.merge(&state),
                slot => { *slot = Some(state.clone()); true }
            };
            if changed && !queued[next] {
                queue.push_back(next);
                queued[next] = true;
            }
        }
    }
    let stores = blocks.iter().zip(states.iter().zip(&ends)).filter_map(|(&bb, (state, end))| {
        let known = &state.as_ref()?.known;
        Some((bb, [[0, 1].map(|g| groups[g].count(known)), (*end)?]))
    }).collect();
    let cuts = blocks.into_iter().zip(edges).filter_map(|(bb, edge)| Some((bb, 1 - edge?))).collect();
    Some(Plan { initial, cuts, escapes: escape.into_values().collect(), indexed: Some(indexed), stores, modes })
}

// A returning direct call exports only the facts common to all real exits.
// A nested call erases incoming facts. Later issues can establish new ones.
fn returning(data: &Funcdata, groups: &Groups, operands: &Operands, stops: Stops) -> Option<Counts> {
    if data.obank().iter_alive().any(|id| {
        let op = data.obank().get(id).unwrap();
        op.code() == OpCode::CPUI_BRANCHIND || op.get_halt_type() != 0
    }) { return None; }
    let plan = match proof(data, groups, operands, None, stops, None) {
        Some(plan) => plan,
        None if data.num_calls() == 0 => conservative(data, groups, operands, None, None),
        None => return None,
    };
    common_return(plan.escapes.into_iter().filter(|exit| !exit.call).map(|exit| exit.count))
}

fn returns(data: &Funcdata) -> bool {
    !data.obank().iter_alive().any(|id| {
        let op = data.obank().get(id).unwrap();
        matches!(op.code(), OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND) || op.get_halt_type() != 0
    })
}

/// The ages of loop writes and of a count: `lsaAge` to `countAge`.
const LOOP_AGES: std::ops::Range<usize> = 14..19;
const LEAF_INSTRUCTIONS: u32 = 128;

/// What a function does with a mode register, or the value there if the change does not settle it:
/// it holds for the one that all callers have at the call.
#[derive(Clone, Copy, PartialEq)]
struct ModeEffect { change: kuna_keptregisters::Change, handed: Option<u64> }

/// What a call of a leaf leaves behind.
#[derive(Clone, Copy, Default)]
struct Leaf {
    /// The counts at every return, whatever the caller had.
    exits: Option<Counts>,
    /// The loop ages, a bit for each group, that are empty at every return if
    /// they were at the call. The leaf then only let clocks pass. The same for a mode register
    /// that is zero then.
    quiet: u32,
    /// The groups that are empty behind the call, whatever the leaf does
    /// ([`kuna_carmelqueues`]).
    empty: u32,
    /// What it does with the mode registers.
    modes: Option<[ModeEffect; MODE_REGISTERS.len()]>,
}

impl Leaf {
    fn outcome(&self, before: &Counts) -> Counts {
        let mut after = self.exits.unwrap_or_default();
        for i in LOOP_AGES {
            if self.quiet & (1 << i) != 0 && before[i] == Some(0) { after[i] = Some(0); }
        }
        for (i, count) in after.iter_mut().enumerate() {
            if self.empty & (1 << i) != 0 { *count = Some(0); }
        }
        for (&i, effect) in MODE_REGISTERS.iter().zip(self.modes.iter().flatten()) {
            after[i] = effect.change.apply(before[i]).or(effect.handed.filter(|_| before[i].is_some()));
        }
        after
    }
}

/// The quiet ages of the callee at `at`, whose lift is `body` if there is one.
/// Those of its own direct calls are found the same way. A cycle proves nothing,
/// nor does a body past `left`, which counts every one visited and so bounds the
/// depth too, whatever calls the lifts show.
fn quiet_through_calls(
    at: &Address, body: Option<Funcdata>, lift: &mut dyn FnMut(&Address, u32) -> Option<Funcdata>,
    heads: [Loc; GROUP_COUNT], operands: &Operands, known: &mut BTreeMap<u64, u32>, left: &mut usize,
) -> u32 {
    if let Some(&ages) = known.get(&at.get_offset()) { return ages; }
    let Some(rest) = left.checked_sub(1) else { return 0 };
    *left = rest;
    known.insert(at.get_offset(), 0);
    let Some(body) = body.or_else(|| lift(at, kuna_loopkeep::MAX_INSTRUCTIONS)) else { return 0 };
    let calls = body.call_specs().iter().map(|fc| {
        let quiet = quiet_through_calls(fc.get_entry_address(), None, lift, heads, operands, known, left);
        (fc.get_op(), Leaf { quiet, ..Leaf::default() })
    }).collect();
    let ages = quiet(&body, heads, operands, &calls);
    known.insert(at.get_offset(), ages);
    ages
}

fn quiet(data: &Funcdata, heads: [Loc; GROUP_COUNT], operands: &Operands, calls: &BTreeMap<OpId, Leaf>) -> u32 {
    if !returns(data) { return 0; }
    LOOP_AGES.filter(|&i| {
        // One at a time: another age is not known to be empty at the call.
        let mut initial = [None; GROUP_COUNT];
        initial[i] = Some(0);
        fallback(data, heads, operands, initial, Some(calls)).escapes.iter()
            .all(|exit| exit.call || exit.count[i] == Some(0))
    }).fold(0, |mask, i| mask | 1 << i)
}

fn common_return(exits: impl Iterator<Item = Counts>) -> Option<Counts> {
    let mut result = exits.reduce(intersect)?;
    // The callee was lifted without tracked entry values. They can exclude
    // a guarded write in the callee, so a nonempty mask is only an upper
    // bound. Read the actual mask that the callee stored.
    result[OF] = result[OF].filter(|&mask| mask == 0);
    Some(result)
}

/// Which private registers the function itself writes and reads, a bit for each
/// payload field of each group. One that is never written still equals its
/// shared copy at every transfer, and one that is never read needs no value.
struct Uses { written: [u32; GROUP_COUNT], read: [u32; GROUP_COUNT] }

impl Uses {
    fn new(data: &Funcdata, groups: &Groups, plan: &Plan) -> Self {
        const ALL: [u32; GROUP_COUNT] = [u32::MAX; GROUP_COUNT];
        let Some(indexed) = &plan.indexed else { return Self { written: ALL, read: ALL } };
        let mut uses = Self { written: [0; GROUP_COUNT], read: [0; GROUP_COUNT] };
        let mut places: Vec<(Loc, usize, u32)> = groups.iter().enumerate().flat_map(|(i, g)| {
            g.payload.iter().enumerate().map(move |(bit, field)| (field.location(), i, 1 << bit))
        }).collect();
        places.sort_unstable_by_key(|(at, ..)| (at.0, at.1));
        let mark = |to: &mut [u32; GROUP_COUNT], at: Loc| {
            let first = places.partition_point(|(p, ..)| (p.0, p.1 + p.2 as u64) <= (at.0, at.1));
            for (_, group, bit) in places[first..].iter().take_while(|(p, ..)| p.overlaps(at)) {
                to[*group] |= bit;
            }
        };
        for id in data.obank().iter_alive() {
            let op = data.obank().get(id).unwrap();
            // Those in unreachable blocks are missing, and go with their blocks.
            if let Some(&at) = indexed.get(&id) {
                let to = if op.code() == OpCode::CPUI_STORE { &mut uses.written } else { &mut uses.read };
                match at { Some(at) => mark(to, at), None => *to = ALL }
            }
            if let Some(at) = op.get_out().and_then(|v| super::location(data, v)) { mark(&mut uses.written, at); }
            for slot in 0..op.num_input() {
                if let Some(at) = op.get_in(slot).and_then(|v| super::location(data, v)) { mark(&mut uses.read, at); }
            }
        }
        uses
    }
}

enum Place { Entry(BlockId), Given(BlockId, u64), Before(OpId), Masked(OpId, u64), After(OpId, Option<u64>) }

fn copy(data: &mut Funcdata, field: &Field, place: Place) -> KunaResult<()> {
    let (src, dst, addr) = match place {
        Place::Entry(_) | Place::Given(..) => (&field.shared, &field.private, data.get_address()),
        Place::Before(id) | Place::Masked(id, _) => (&field.private, &field.shared, data.obank().get(id).unwrap().get_addr()),
        Place::After(id, _) => (&field.shared, &field.private, data.obank().get(id).unwrap().get_addr()),
    };
    let mask = match place {
        Place::Masked(_, bits) if bits != 0 && bits != ALL_LANES => Some(bits),
        _ => None,
    };
    let op = data.new_op(if mask.is_some() { 2 } else { 1 }, addr.clone());
    if let Some(bits) = mask {
        data.op_set_opcode_code(op, OpCode::CPUI_INT_AND);
        let select = data.new_constant(field.size, bits);
        data.op_set_input(op, select, 1)?;
    } else {
        data.op_set_opcode_code(op, OpCode::CPUI_COPY);
    }
    let input = match place {
        Place::Masked(_, 0) => data.new_constant(field.size, 0),
        Place::Given(_, value) => data.new_constant(field.size, value),
        Place::After(_, Some(value)) => data.new_constant(field.size, value),
        _ => data.new_varnode(field.size, src, None),
    };
    data.op_set_input(op, input, 0)?;
    data.new_varnode_out(field.size, dst, op)?;
    match place {
        Place::Entry(bb) | Place::Given(bb, _) => data.op_insert_begin(op, bb),
        Place::Before(id) | Place::Masked(id, _) => data.op_insert_before(op, id),
        Place::After(id, _) => data.op_insert_after(op, id),
    }
    Ok(())
}

/// The conditions behind a call that changes none. A mode with bit 13 set keeps
/// its CE bit, any other looks it up in every clock, so that bit is as unknown as
/// the flags. A return takes at least six clocks: each entry of the early history
/// is then of the same bits and modes, whatever the caller did just before. `est`
/// stays killed: its CE bits would carry the word that the caller got on entry into
/// each later use of a flag.
fn keep_conditions(data: &mut Funcdata, arch: &Architecture, call: OpId) -> KunaResult<()> {
    use OpCode::*;
    let Some([est, next, history, first, second]) = ["est", "ceNext", "gateHistory", "ccfg1", "ccfg2"]
        .map(|name| Field::unsigned(arch, name, name)).into_iter().collect::<Option<Vec<_>>>()
        .and_then(|all| <[Field; 5]>::try_from(all).ok()) else { return Ok(()) };
    let at = data.obank().get(call).unwrap().get_addr().clone();
    // The callee reads the modes, so they are not marked as unaffected: a write of the
    // caller would look dead. What they were before the call is what they are behind it.
    let [saved_est, first, second] = {
        let mut save = |field: &Field| {
            let id = data.new_op(1, at.clone());
            data.op_set_opcode_code(id, CPUI_COPY);
            let word = data.new_varnode(2, &field.private, None);
            data.op_set_input(id, word, 0)?;
            let vn = data.new_unique_out(2, id)?;
            data.op_insert_before(id, call);
            KunaResult::Ok(vn)
        };
        [save(&est)?, save(&first)?, save(&second)?]
    };
    let mut last = call;
    let mut op = |data: &mut Funcdata, code, a: VarnodeId, b: Result<VarnodeId, u64>, out: Option<&Field>| {
        let id = data.new_op(2, at.clone());
        data.op_set_opcode_code(id, code);
        let b = b.unwrap_or_else(|value| data.new_constant(2, value));
        data.op_set_input(id, a, 0)?;
        data.op_set_input(id, b, 1)?;
        let vn = match out {
            Some(field) => data.new_varnode_out(2, &field.private, id)?,
            None => data.new_unique_out(2, id)?,
        };
        data.op_insert_after(id, last);
        last = id;
        KunaResult::Ok(vn)
    };
    let held1 = op(data, CPUI_INT_RIGHT, first, Err(1), None)?;
    let held1 = op(data, CPUI_INT_AND, held1, Err(0x1000), None)?;
    let held2 = op(data, CPUI_INT_AND, second, Err(0x2000), None)?;
    let mode1 = op(data, CPUI_INT_RIGHT, first, Err(12), None)?;
    let mode1 = op(data, CPUI_INT_AND, mode1, Err(1), None)?;
    let mode2 = op(data, CPUI_INT_RIGHT, second, Err(11), None)?;
    let mode2 = op(data, CPUI_INT_AND, mode2, Err(2), None)?;
    let held = op(data, CPUI_INT_OR, held1, Ok(held2), None)?;
    let looked_up = op(data, CPUI_INT_XOR, held, Err(0xffff), None)?;
    let word = data.new_varnode(2, &est.private, None);
    let rest = op(data, CPUI_INT_AND, word, Ok(looked_up), None)?;
    let kept = op(data, CPUI_INT_AND, saved_est, Ok(held), None)?;
    let word = op(data, CPUI_INT_OR, rest, Ok(kept), None)?;
    op(data, CPUI_INT_OR, word, Err(0), Some(&next))?;
    // Join each channel with its own mode, and spread the two bits by shifts: a product
    // would hide which channel a guard reads, and keep the other one alive.
    let bit1 = op(data, CPUI_INT_RIGHT, word, Err(12), None)?;
    let bit1 = op(data, CPUI_INT_AND, bit1, Err(1), None)?;
    let pass1 = op(data, CPUI_INT_OR, bit1, Ok(mode1), None)?;
    let bit2 = op(data, CPUI_INT_RIGHT, word, Err(12), None)?;
    let bit2 = op(data, CPUI_INT_AND, bit2, Err(2), None)?;
    let pass2 = op(data, CPUI_INT_OR, bit2, Ok(mode2), None)?;
    let mut pass = op(data, CPUI_INT_OR, pass1, Ok(pass2), None)?;
    for (width, out) in [(2, None), (4, None), (8, Some(&history))] {
        let older = op(data, CPUI_INT_LEFT, pass, Err(width), None)?;
        pass = op(data, CPUI_INT_OR, pass, Ok(older), out)?;
    }
    Ok(())
}

// A pending register needs its last saved value, and one with two writes
// in flight also needs the value before that. Unknown masks may name any bit.
// Behind the pointers comes the word that landed in sp, with the bit of sp.
fn live(index: usize, counts: &Counts, lanes: u64) -> u32 {
    let a = counts[2].unwrap_or(u64::MAX);
    let b = counts[3].unwrap_or(u64::MAX);
    let live = match index {
        2 => { let live = a | b; (live & (LANDED - 1)) | ((live << 1) & LANDED) }
        3 => a & b,
        // At the next issue the ages shift left. Only bits 0..2 can
        // then reach a reader looking at the preceding three clocks.
        14..=16 => {
            let writes = (counts[index].unwrap_or(7) & 7).count_ones();
            (1 << (writes * 2)) - 1 // word and level
        }
        // The loop-end check also looks back six clocks for a status pop.
        17 => (1 << (counts[index].unwrap_or(0x1f) & 0x1f).count_ones()) - 1,
        18 => u64::from(counts[index].unwrap_or(7) & 7 != 0), // prior count
        OF => counts[OF].unwrap_or(lanes),
        _ => match counts[index] { Some(0) => 0, Some(1) => 3, _ => 15 },
    };
    live as u32
}

fn fields(g: &Group, mask: u32) -> impl Iterator<Item = &Field> {
    g.payload.iter().enumerate().filter_map(move |(i, field)| (mask & (1 << i) != 0).then_some(field))
}

pub(crate) fn apply(
    data: &mut Funcdata, arch: &Architecture,
    mut lift: impl FnMut(&Address, u32) -> Option<Funcdata>,
) -> KunaResult<()> {
    if data.bblocks_get_size() == 0 { return Ok(()); }
    // Only the callers of this function ask for the mark, and they read its instructions.
    if let Some(mark) = Field::unsigned(arch, kuna_loopkeep::CONDITION, kuna_loopkeep::CONDITION) {
        let marks: Vec<OpId> = data.obank().iter_alive().filter(|&id| {
            data.obank().get(id).and_then(|op| op.get_out()).and_then(|vn| data.vbank().get(vn))
                .is_some_and(|vn| vn.get_addr() == &mark.private)
        }).collect();
        for id in marks { data.op_destroy(id); }
    }
    let Some(groups) = groups(arch) else { return Ok(()) };
    let Some(operands) = Operands::new(arch) else { return Ok(()) };
    let Some(snapshots) = SNAPSHOTS.iter().map(|name| Field::unsigned(arch, name, name)).collect::<Option<Vec<_>>>()
    else { return Ok(()) };
    let stops = Stops::new(arch);
    let queues = arch.kuna_carmel_queues.clone().filter(|_| data.get_arch().tasking_c);
    data.kuna_assumed_modes = Default::default();
    let given = queues.as_ref().map(|queues| queues.entry(data.get_address().get_offset()));
    let mut calls = queues.as_ref().map(|queues| queues.behind_calls(data)).unwrap_or_default();
    let mut leaves = BTreeMap::new();
    let mut quiet = BTreeMap::new();
    for fc in data.call_specs().iter().filter(|_| queues.is_none()) {
        let id = fc.get_op();
        let Some(at) = kuna_loopkeep::target(data, fc) else { continue };
        if at.is_invalid() || at == data.get_address()
            || at.get_space().map(|s| s.get_index()) != data.get_address().get_space().map(|s| s.get_index())
        { continue; }
        let key = at.get_offset();
        if leaves.len() >= 16 && !leaves.contains_key(&key) { continue; }
        let leaf = *leaves.entry(key).or_insert_with(|| {
            // Beyond the ordinary bound only the loop ages are wanted, and only
            // of a callee already read to its returns.
            let kept = data.kuna_loopkeep.by(at);
            let small = lift(at, LEAF_INSTRUCTIONS);
            let exits = small.as_ref().and_then(|fd| returning(fd, &groups, &operands, stops));
            let quiet = if kept {
                let mut left = kuna_loopkeep::MAX_BODIES;
                quiet_through_calls(
                    at, small, &mut lift, groups.each_ref().map(Group::count_location), &operands, &mut quiet, &mut left,
                )
            } else { 0 };
            Leaf { exits, quiet, ..Leaf::default() }
        });
        if leaf.exits.is_some() || leaf.quiet != 0 { calls.insert(id, leaf); }
    }
    let keeping: Vec<OpId> = data.call_specs().iter().filter(|fc| {
        kuna_loopkeep::target(data, fc).is_some_and(|at| data.kuna_loopkeep.keeps_conditions(at))
    }).map(|fc| fc.get_op()).collect();
    let follow = |data: &Funcdata| {
        proof(data, &groups, &operands, Some(&calls), stops, given.as_ref())
            .unwrap_or_else(|| conservative(data, &groups, &operands, Some(&calls), given.as_ref()))
    };
    if let Some(queues) = &queues {
        if queues.owns_blocks(data.get_address().get_offset()) {
            if let Some(places) = kuna_carmelblocks::Places::new(arch) { places.own(data)?; }
        }
        queues.land_in_place(data, &groups)?;
    }
    let mut plan = follow(data);
    if let Some(queues) = &queues {
        if queues.land_at_joins(data, &groups, &plan)? { plan = follow(data); }
        queues.run_out(data, &groups, &mut plan);
        let own = data.get_address().get_offset();
        let mut unstated = queues.states_modes(own).then(|| {
            let mut given = queues.entry(own);
            for i in MODE_REGISTERS { given[i] = None; }
            proof(data, &groups, &operands, Some(&calls), stops, Some(&given)).map(|plan| (plan.modes, plan.cuts))
        });
        queues.restored(data, &groups, &operands, stops, &mut plan, unstated.as_mut().and_then(|found| found.as_mut()).map(|found| &mut found.0));
        queues.set_modes(data, &mut plan, unstated)?;
    }
    let lands = |at: &Address| queues.as_ref().filter(|_| !at.is_invalid()).map_or([false; 2], |queues| queues.lands(at.get_offset()));
    let held = kuna_keptregisters::find(data, &operands, &groups, &plan, stops, &lands, &mut lift);
    kuna_keptregisters::results(data, &held)?;
    data.kuna_kept_registers = held;
    let uses = Uses::new(data, &groups, &plan);
    if let Some(queues) = &queues {
        // A write that lands can split a block, so the edges go first.
        cut(data, &std::mem::take(&mut plan.cuts))?;
        queues.land(data, &groups, &operands, &mut plan, stops, &mut lift)?;
    }
    let entry = data.bblocks_get_block(0);
    // The count can be zero on entry and differ across a later join. A
    // boundary copy is unconditional, so even the path that skipped the
    // write needs an initialized word. Reload it after calls for the same reason.
    let inputs = |i: usize, counts: &Counts| {
        let used = uses.written[i] | uses.read[i];
        // Each issue captures every OF lane before transferring. Only a
        // reader in that first issue can need an incoming operand word.
        if i == OF { used & live(OF, counts, ALL_LANES) } else { used }
    };
    for (i, g) in groups.iter().enumerate() {
        if i == ECFG { continue; }
        match given.and_then(|given| given[i]) {
            Some(value) => copy(data, &g.count, Place::Given(entry, value))?,
            None if plan.initial[i].is_none() => copy(data, &g.count, Place::Entry(entry))?,
            None => {}
        }
        for field in fields(g, inputs(i, &plan.initial)) {
            // Nothing was queued, so a word that only a join reads can be any word.
            let empty = given.is_some_and(|given| given[i] == Some(0));
            copy(data, field, if empty { Place::Given(entry, 0) } else { Place::Entry(entry) })?;
        }
    }
    for exit in &plan.escapes {
        if keeping.contains(&exit.id) { keep_conditions(data, arch, exit.id)?; }
        // Those of the caller are out of date behind a call: read est itself.
        for field in snapshots.iter().filter(|_| exit.call) {
            copy(data, field, Place::After(exit.id, Some(0)))?;
        }
        for (i, g) in groups.iter().enumerate().filter(|&(i, _)| i != ECFG) {
            let count = exit.count[i];
            for field in fields(g, live(i, &exit.count, exit.of_writes) & uses.written[i]) {
                copy(data, field, Place::Before(exit.id))?;
            }
            if exit.changed & (1 << i) != 0 && (count.is_none() || count != exit.shared[i]) {
                let at = if i == OF { Place::Masked(exit.id, exit.of_writes) } else { Place::Before(exit.id) };
                copy(data, &g.count, at)?;
            }
            if exit.call {
                let outcome = calls.get(&exit.id).copied().unwrap_or_default().outcome(&exit.count);
                copy(data, &g.count, Place::After(exit.id, outcome[i]))?;
                for field in fields(g, inputs(i, &outcome)) {
                    let word = outcome[i].filter(|&n| n == 0 && queues.is_some());
                    copy(data, field, Place::After(exit.id, word))?;
                }
            }
        }
    }
    cut(data, &plan.cuts)?;
    super::kuna_carmelmask::apply(data, arch)?;
    kuna_reclaimedargs::find(data, arch);
    crate::p4_calls::kuna_callguards::insert(data, arch)?;
    Ok(())
}

fn cut(data: &mut Funcdata, cuts: &[(BlockId, i32)]) -> KunaResult<()> {
    for &(bb, edge) in cuts { data.branch_remove_internal(bb, edge)?; }
    if !cuts.is_empty() {
        data.structure_reset();
        data.remove_unreachable_blocks(false, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{emit, function};

    #[test]
    fn a_nested_call_forgets_counts_until_every_return_reestablishes_them() {
        use OpCode::*;
        for (cleared, expected) in [(0, None), (1, None), (2, Some(0))] {
            let mut fd = function();
            let root = fd.bblocks_root_pub();
            let [entry, a, b] = std::array::from_fn(|_| fd.bblocks_mut().new_block_basic(root));
            fd.bblocks_mut().add_edge(entry, a);
            fd.bblocks_mut().add_edge(entry, b);
            let clear = emit(&mut fd, 0x1000, CPUI_COPY, Some((0x100, 2)), &[(true, 0, 2)]);
            fd.op_insert_end(clear, entry);
            let vn = fd.obank().get(clear).unwrap().get_out().unwrap();
            let reg = fd.vbank().get(vn).unwrap();
            let groups = std::array::from_fn(|i| {
                let private = reg.get_addr() + 4 * i as i64;
                let shared = &private + 0x200;
                Group { count: Field { private, shared, size: 2, ty: Rc::clone(reg.get_type()) }, payload: vec![] }
            });
            let operands = Operands(std::array::from_fn(|i| Loc(2, 2 * i as u64, 2)));
            let call = emit(&mut fd, 0x1006, CPUI_CALL, None, &[(true, 0x2000, 8)]);
            fd.op_insert_end(call, entry);
            let branch = emit(&mut fd, 0x100c, CPUI_CBRANCH, None, &[(true, 0x1020, 8), (false, 0x60, 1)]);
            fd.op_insert_end(branch, entry);
            for (i, block) in [a, b].into_iter().enumerate() {
                let pc = 0x1010 + 16 * i as u64;
                if i < cleared {
                    let set = emit(&mut fd, pc, CPUI_COPY, Some((0x100, 2)), &[(true, 0, 2)]);
                    fd.op_insert_end(set, block);
                }
                let ret = emit(&mut fd, pc + 6, CPUI_RETURN, None, &[(false, 0x80, 2)]);
                fd.op_insert_end(ret, block);
            }
            let counts = returning(&fd, &groups, &operands, Stops([None; 4])).unwrap();
            assert_eq!(counts[0], expected, "{cleared} paths cleared");
        }
    }

    #[test]
    fn after_the_proof_stops_a_join_keeps_only_possible_saves() {
        use OpCode::*;
        for case in ["byte", "history", "unknown", "call"] {
            let mut fd = function();
            let root = fd.bblocks_root_pub();
            let bb: Vec<_> = (0..4).map(|_| fd.bblocks_mut().new_block_basic(root)).collect();
            for (a, b) in [(0, 1), (0, 2), (2, 1), (1, 2), (1, 3)] {
                fd.bblocks_mut().add_edge(bb[a], bb[b]);
            }
            let heads = std::array::from_fn(|i| Loc(2, 0x100 + 4 * i as u64, 2));
            let operands = Operands(std::array::from_fn(|i| Loc(2, 2 * i as u64, 2)));
            let mut put = |block: usize, code, out, ins: &[(bool, u64, i32)]| {
                let op = emit(&mut fd, 0x1000, code, out, ins);
                fd.op_insert_end(op, bb[block]);
            };
            // A3l changes before the capture. A byte of A1h may change
            // afterward. A clear shifts from the first D2 mask to the next.
            put(0, CPUI_COPY, Some((12, 2)), &[(true, 9, 2)]);
            put(0, CPUI_COPY, Some((heads[OF].1, 2)), &[(true, ALL_LANES, 2)]);
            put(0, CPUI_COPY, Some((heads[2].1, 2)), &[(true, 0, 2)]);
            put(1, CPUI_COPY, Some((heads[3].1, 2)), &[(false, heads[2].1, 2)]);
            put(2, CPUI_COPY, Some((7, 1)), &[(true, 7, 1)]);
            put(2, CPUI_INT_LEFT, Some((heads[14].1, 2)), &[(false, heads[14].1, 2), (true, 1, 2)]);
            if case == "history" {
                put(2, CPUI_INT_ADD, Some((0x60, 8)), &[(true, 0x300, 8), (true, 4, 8)]);
            }
            if matches!(case, "history" | "unknown") {
                put(2, CPUI_STORE, None, &[(true, 2, 8), (false, 0x60, 8), (true, 4, 2)]);
            }
            if case == "call" { put(3, CPUI_CALL, None, &[(true, 0x2000, 8)]); }
            put(3, CPUI_RETURN, None, &[(false, 0x80, 2)]);
            let mut initial = [None; GROUP_COUNT];
            initial[14] = Some(0);
            let plan = fallback(&fd, heads, &operands, initial, None);
            let exit = plan.escapes.last().unwrap();
            let unknown = matches!(case, "unknown" | "call");
            assert_eq!(exit.of_writes, if unknown { ALL_LANES } else { 1 << 3 }, "{case}");
            assert_eq!(exit.count[3], if unknown { None } else { Some(0) }, "{case}");
            assert_eq!(exit.count[14], if unknown { None } else { Some(0) }, "{case}");
        }
    }

    #[test]
    fn a_constant_test_can_exclude_a_save_after_the_proof_stops() {
        use OpCode::*;
        for value in [0, 1] {
            let mut fd = function();
            let root = fd.bblocks_root_pub();
            let [entry, write, exit] = std::array::from_fn(|_| fd.bblocks_mut().new_block_basic(root));
            fd.bblocks_mut().add_edge(entry, write); // false
            fd.bblocks_mut().add_edge(entry, exit);  // true
            fd.bblocks_mut().add_edge(write, exit);
            let heads = std::array::from_fn(|i| Loc(2, 0x100 + 4 * i as u64, 2));
            let operands = Operands(std::array::from_fn(|i| Loc(2, 2 * i as u64, 2)));
            let test = emit(&mut fd, 0x1000, CPUI_INT_EQUAL, Some((0x60, 1)), &[(true, value, 2), (true, 0, 2)]);
            fd.op_insert_end(test, entry);
            let branch = emit(&mut fd, 0x1000, CPUI_CBRANCH, None, &[(true, 0x1010, 8), (false, 0x60, 1)]);
            fd.op_insert_end(branch, entry);
            let set = emit(&mut fd, 0x1006, CPUI_COPY, Some((heads[17].1, 2)), &[(true, 1, 2)]);
            fd.op_insert_end(set, write);
            let ret = emit(&mut fd, 0x1010, CPUI_RETURN, None, &[(false, 0x80, 2)]);
            fd.op_insert_end(ret, exit);
            let plan = fallback(&fd, heads, &operands, [Some(0); GROUP_COUNT], None);
            assert_eq!(plan.escapes[0].count[17], (value == 0).then_some(0));
        }
    }

    #[test]
    fn only_an_age_empty_at_the_call_stays_empty_across_a_quiet_leaf() {
        use OpCode::*;
        for quiet in [0, 1 << 14 | 1 << 15] {
            let mut fd = function();
            let root = fd.bblocks_root_pub();
            let bb = fd.bblocks_mut().new_block_basic(root);
            let heads = std::array::from_fn(|i| Loc(2, 0x100 + 4 * i as u64, 2));
            let operands = Operands(std::array::from_fn(|i| Loc(2, 2 * i as u64, 2)));
            let mut put = |code, out, ins: &[(bool, u64, i32)]| {
                let op = emit(&mut fd, 0x1000, code, out, ins);
                fd.op_insert_end(op, bb);
                op
            };
            put(CPUI_COPY, Some((heads[14].1, 2)), &[(true, 0, 2)]);
            put(CPUI_COPY, Some((heads[15].1, 2)), &[(true, 1, 2)]);
            put(CPUI_COPY, Some((heads[16].1, 2)), &[(true, 0, 2)]);
            let call = put(CPUI_CALL, None, &[(true, 0x2000, 8)]);
            put(CPUI_RETURN, None, &[(false, 0x80, 2)]);
            let leaf = Leaf { quiet, ..Leaf::default() };
            let calls = BTreeMap::from([(call, leaf)]);
            let plan = fallback(&fd, heads, &operands, [None; GROUP_COUNT], Some(&calls));
            let kept = (quiet != 0).then_some(0);
            assert_eq!(leaf.outcome(&plan.escapes[0].count)[14..17], [kept, None, None]);
            assert_eq!(plan.escapes[1].count[14..17], [kept, None, None]);
        }
    }

    /// Each body calls the next one, `calls` times, and the last one returns.
    #[test]
    fn the_walk_over_nested_ages_stops_at_its_own_bound() {
        use OpCode::*;
        const MAX: usize = kuna_loopkeep::MAX_BODIES;
        let heads = std::array::from_fn(|i| Loc(2, 0x100 + 4 * i as u64, 2));
        let operands = Operands(std::array::from_fn(|i| Loc(2, 2 * i as u64, 2)));
        for (calls, quiet) in [(0, true), (MAX - 1, true), (MAX, false), (100_000, false)] {
            let first = function().get_address() + 0x10000;
            let mut visited = 0;
            let mut lift = |at: &Address, _: u32| {
                visited += 1;
                let mut fd = function();
                let root = fd.bblocks_root_pub();
                let bb = fd.bblocks_mut().new_block_basic(root);
                if at.get_offset() < first.get_offset() + 16 * calls as u64 {
                    let next = at + 16;
                    let call = emit(&mut fd, at.get_offset(), CPUI_CALL, None, &[(true, next.get_offset(), 8)]);
                    fd.op_insert_end(call, bb);
                    fd.push_call_specs(crate::fspec::FuncCallSpecs::new(call, next));
                }
                let ret = emit(&mut fd, at.get_offset() + 6, CPUI_RETURN, None, &[(false, 0x80, 2)]);
                fd.op_insert_end(ret, bb);
                Some(fd)
            };
            let (mut known, mut left) = (BTreeMap::new(), MAX);
            let ages = quiet_through_calls(&first, None, &mut lift, heads, &operands, &mut known, &mut left);
            assert_eq!(ages != 0, quiet, "{calls}");
            assert_eq!(visited, (calls + 1).min(MAX), "{calls}");
        }
    }

    #[test]
    fn a_guarded_write_does_not_force_the_reader_to_use_the_saved_value() {
        let mut empty = [None; GROUP_COUNT];
        empty[OF] = Some(0);
        let mut possible = empty;
        possible[OF] = Some(1);
        assert_eq!(common_return([empty, empty].into_iter()).unwrap()[OF], Some(0));
        assert_eq!(common_return([possible, empty].into_iter()).unwrap()[OF], None);
        assert_eq!(common_return([possible, possible].into_iter()).unwrap()[OF], None);
    }
}
