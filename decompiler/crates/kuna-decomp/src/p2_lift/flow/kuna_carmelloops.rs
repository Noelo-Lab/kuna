//! A nested block repeat saves and restores its parent's start and end through
//! one of four register pairs. Which pair depends on the incoming level. After
//! SSA joins the four saves, a restore can appear to read an incoming address.
//! Follow just these registers through the raw p-code, before an unresolved
//! BRANCHIND becomes a call. The lift supplies the slots, stack wrap, short
//! block overwrite, and all conditions; a nearby opener proves nothing.
//! `repeat single` with a count from a register or DATA also ends in a
//! computed jump, to the pair behind its body. The same walk must know that
//! target. `continue` behind a nested block can have more than one: a count of
//! zero leaves the inner level open, with its own start. A single destination becomes a direct branch.
//! Several starts need a table selected by the address in `lsa`.
//!
//! The end check of a block stands at an address, and any opener in the image
//! can put one there. A finished walk that closes the function's own loops and
//! never takes the jump of such a check proves that no pass ends there.
//!
//! A callee can run a block of its own inside a block of the caller. The same
//! walk over the callee, once for each level at a call, says what every return
//! leaves in these registers, and the caller goes on with that ([`Callees`]).
//! A literal count is at least one, so its block closes on every path.
//!
//! Only a whole walk from entry counts. Follow both sides of unknown tests
//! (including count and age), and every discovered backedge, to closure. Any
//! unknown target, more than [`MAX_TARGETS`] of them, missing edge, or exhausted bound loses the whole
//! result. Nothing survives this round of flow recovery.

use super::{FlowEnvironment, FlowInfo};
use crate::context::{OpId, VarnodeId};
use crate::decompile_drive::deadline_passed;
use crate::jumptable::{JumpTable, StatedJump, StatedSelector};
use crate::kuna_fasthash::FxHashMap as Map;
use crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::Stops;
use kuna_base::{address::Address, error::KunaResult, space::spacetype};
use kuna_num::opcodes::OpCode::{self, *};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

const NAMES: [&str; 22] = [
    "pstatus", "lsa", "lea", "lsa1", "lsa2", "lsa3", "lsa4", "lea1", "lea2", "lea3", "lea4",
    "lc", "lc1", "lc2", "lc3", "lc4", "lsaAge", "leaAge", "lcAge", "statusAge", "countAge", "takeBranch",
];
const STATUS: usize = 0;
const START: usize = 1;
const END: usize = 2;
const COUNT: usize = 11;
/// Start, end and count, first of the current level and then of the saved ones.
const BLOCKS: [[usize; 3]; 5] = [[START, END, COUNT], [3, 7, 12], [4, 8, 13], [5, 9, 14], [6, 10, 15]];
/// Pops and a loaded count that have not landed everywhere.
const AGES: Range<usize> = 16..21;
/// The condition of a transfer. An instruction tests it more than once.
const TAKEN: usize = 21;
/// The saved counts and the ages. States may be joined in these only: the start
/// and end of every open block say where its end goes.
const JOINED: Range<usize> = COUNT + 1..AGES.end;
const MAX_CALLEE_INSTRUCTIONS: usize = crate::p4_calls::kuna_loopkeep::MAX_INSTRUCTIONS as usize;
const MAX_BODY_INSTRUCTIONS: usize = 768;
/// An issue with its slots, pipeline and end check can have over 300 ops, so this
/// has to be larger than `MAX_BODY_INSTRUCTIONS` suggests.
const MAX_OPS: usize = 1 << 18;
/// For the function itself, and once more for all its callees together.
const MAX_STEPS: usize = 500000;
const MAX_STATES: usize = 16384;
const MAX_PENDING: usize = 512;
/// Starts that one jump can have.
const MAX_TARGETS: usize = 8;
/// States kept apart that differ only in [`JOINED`]. More are joined ([`Value::join`]).
const MAX_BANKS: usize = 4;
/// Walks of the function itself, each knowing the edges of the ones before.
const MAX_ROUNDS: usize = 16;
const MAX_SCRATCH: usize = 128;
/// For one instruction.
const MAX_DEMAND_BYTES: usize = 4096;

// Keep only known complete values or the low four bits. The upper bits of
// pstatus are unrelated to the active bit and level, and never assumed zero.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Value {
    Exact(u32),
    Low(u32),
    /// Any subset of these bits. A joined age expires when its last possible bit shifts out.
    Within(u32),
    /// A loop count of two or more, and one of at least one. A condition that holds is
    /// `Left` too: all that is known is that it is not zero.
    Many,
    Left,
    /// What the caller had in this register.
    Entry(usize),
    /// The start or end of a block that nothing ahead can tell from another ([`Ahead`]):
    /// some address that no comparison ahead names. It has no value, so a jump to it
    /// loses the result.
    Passed,
    Unknown,
}
use Value::*;

type Bank = [Value; NAMES.len()];

impl Value {
    fn narrow(self, bytes: i32) -> Self {
        match self {
            Exact(x) if (1..=4).contains(&bytes) => Exact(x & (u32::MAX >> (32 - bytes * 8))),
            Passed if bytes < 3 => Unknown,
            Within(x) if (1..=4).contains(&bytes) => Self::within(x & (u32::MAX >> (32 - bytes * 8))),
            _ => self,
        }
    }

    fn within(bits: u32) -> Self {
        if bits == 0 { Exact(0) } else { Within(bits) }
    }

    /// The bits that can be set.
    fn bits(self) -> Option<u32> {
        match self {
            Exact(bits) | Within(bits) => Some(bits),
            _ => None,
        }
    }

    /// Is each value that `other` stands for one of this?
    fn covers(self, other: Self) -> bool {
        self == other || self == Unknown || matches!((self, other.bits()), (Within(a), Some(b)) if b & !a == 0)
    }

    fn join(self, other: Self) -> Self {
        if self == other { return self; }
        self.bits().zip(other.bits()).map_or(Unknown, |(a, b)| Self::within(a | b))
    }

    fn eval(code: OpCode, x: Self, y: Self) -> Self {
        match (code, x, y) {
            (CPUI_INT_ZEXT, Entry(_), _) => Unknown,
            (CPUI_COPY | CPUI_INT_ZEXT, a, _) => a,
            (CPUI_INT_AND, Exact(a), Exact(b)) => Exact(a & b),
            (CPUI_INT_AND, Within(a), Exact(b)) | (CPUI_INT_AND, Exact(a), Within(b)) => Self::within(a & b),
            (CPUI_INT_AND, Low(a), Exact(b)) if b < 16 => Exact(a & b),
            (CPUI_INT_AND, _, Exact(b)) if b & 15 == 0 => Low(0),
            (CPUI_INT_OR, Exact(a), Exact(b)) => Exact(a | b),
            (CPUI_INT_OR, Within(a) | Exact(a), Within(b) | Exact(b)) => Self::within(a | b),
            (CPUI_INT_OR, Low(a) | Exact(a), Low(b) | Exact(b)) => Low((a | b) & 15),
            (CPUI_INT_ADD, Exact(a), Exact(b)) => Exact(a.wrapping_add(b)),
            (CPUI_INT_SUB, Exact(a), Exact(b)) => Exact(a.wrapping_sub(b)),
            // The low bits of a sum depend on the low bits only. `continue` keeps
            // what its slots did to the level as a difference.
            (CPUI_INT_ADD, Low(a) | Exact(a), Low(b) | Exact(b)) => Low(a.wrapping_add(b) & 15),
            (CPUI_INT_SUB, Low(a) | Exact(a), Low(b) | Exact(b)) => Low(a.wrapping_sub(b) & 15),
            (CPUI_INT_SUB, Many, Exact(1)) => Left,
            (CPUI_INT_LESS, Exact(a), Exact(b)) => Exact(u32::from(a < b)),
            (CPUI_INT_LESS, Exact(0 | 1), Many) => Exact(1),
            (CPUI_INT_EQUAL, Passed, Exact(_)) | (CPUI_INT_EQUAL, Exact(_), Passed) => Exact(0),
            (CPUI_INT_NOTEQUAL, Passed, Exact(_)) | (CPUI_INT_NOTEQUAL, Exact(_), Passed) => Exact(1),
            (CPUI_INT_EQUAL, Many, Exact(0 | 1)) | (CPUI_INT_EQUAL, Left, Exact(0)) => Exact(0),
            (CPUI_INT_NOTEQUAL, Many | Left, Exact(0)) => Exact(1),
            (CPUI_BOOL_NEGATE, Many | Left, _) => Exact(0),
            (CPUI_INT_LEFT, Exact(0), _) => Exact(0),
            (CPUI_INT_LEFT, Exact(a), Exact(b)) => Exact(a.checked_shl(b).unwrap_or(0)),
            (CPUI_INT_LEFT, Within(a), Exact(b)) => Self::within(a.checked_shl(b).unwrap_or(0)),
            (CPUI_INT_DIV, Exact(a), Exact(b)) if b != 0 => Exact(a / b),
            (CPUI_INT_NOTEQUAL, Exact(a), Exact(b)) => Exact(u32::from(a != b)),
            (CPUI_INT_EQUAL, Exact(a), Exact(b)) => Exact(u32::from(a == b)),
            (CPUI_BOOL_NEGATE, Exact(a), _) => Exact(u32::from(a == 0)),
            (CPUI_BOOL_OR, Exact(1), _) | (CPUI_BOOL_OR, _, Exact(1)) => Exact(1),
            (CPUI_BOOL_AND, Exact(0), _) | (CPUI_BOOL_AND, _, Exact(0)) => Exact(0),
            (CPUI_BOOL_OR, Exact(0), Exact(0)) => Exact(0),
            (CPUI_BOOL_AND, Exact(1), Exact(1)) => Exact(1),
            _ => Unknown,
        }
    }
}

#[derive(Clone, Copy)]
enum Place {
    Literal(Value),
    Register(usize),
    Temp(u64, i32),
}
use Place::*;

#[derive(Clone, Default, Eq, Hash, PartialEq)]
struct Scratch(Vec<(u64, i32, Value)>);

impl Scratch {
    fn read(&self, regs: &Bank, src: Place) -> Value {
        match src {
            Literal(value) => value,
            Register(i) => regs[i],
            // Little endian: openBody writes a three-byte slice of a four-byte result.
            Temp(a, n) => self.0.iter().rev().find_map(|&(b, k, v)| {
                (a == b && k >= n).then(|| if k > n && matches!(v, Many | Left | Entry(_)) { Unknown } else { v.narrow(n) })
            }).unwrap_or(Unknown),
        }
    }

    fn write(&mut self, a: u64, n: i32, value: Value) -> Option<()> {
        self.0.retain(|&(b, k, _)| a >= b + k as u64 || b >= a + n as u64);
        if value != Unknown {
            if self.0.len() == MAX_SCRATCH { return None; }
            self.0.push((a, n, value));
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
enum Step {
    Skip,
    ShadowStore,
    Call(OpId),
    Stop,
    Jump(OpId, Place),
    Branch(Place, usize),
    Go(usize),
    Write(Place, i32, OpCode, Place, Place),
}

struct Node {
    start: bool,
    next: usize,
    step: Step,
}

// A register STORE that depends on the preceding ADD must have no other
// predecessor, even after flow rewrites. Check actual edges before dropping
// these stores. Entry and computed jumps must land on instruction starts.
fn bypasses_add(graph: &[Node], i: usize) -> bool {
    let store = |target: usize| matches!(graph[target].step, Step::ShadowStore);
    let node = &graph[i];
    match node.step {
        Step::Go(t) => store(t),
        Step::Branch(_, t) if store(t) => true,
        Step::Stop | Step::Jump(..) => false,
        _ => node.next != i + 1 && store(node.next),
    }
}

// Collapse only forward edges. Do not cross instruction starts: they forget
// scratch and are the fixed-point keys. So each instruction is a slice of its
// own, and the cost grows with the function only linearly. Adding a scratch
// dependency may make a previously redundant branch relevant. Iterate until
// every read is covered.
fn project(graph: &[Node]) -> Option<Vec<usize>> {
    if (0..graph.len()).any(|i| bypasses_add(graph, i)) { return None; }
    let mut first: Vec<_> = (0..graph.len()).collect();
    let mut need = BTreeSet::new();
    let mut begin = 0;
    while begin < graph.len() {
        if deadline_passed() { return None; }
        let end = (begin + 1..graph.len()).find(|&i| graph[i].start).unwrap_or(graph.len());
        need.clear();
        slice(graph, begin..end, &mut need, &mut first)?;
        begin = end;
    }
    Some(first)
}

fn slice(graph: &[Node], body: Range<usize>, need: &mut BTreeSet<u64>, first: &mut [usize]) -> Option<()> {
    let within = |to: usize| body.contains(&to) || graph[to].start;
    let demand = |bytes: &mut BTreeSet<u64>, place| {
        if let Temp(a, n) = place { bytes.extend(a..a + n as u64); }
    };
    for _ in 0..10 {
        let before = need.len();
        for i in body.clone().rev() {
            if need.len() > MAX_DEMAND_BYTES || (i % 1024 == 0 && deadline_passed()) { return None; }
            let node = &graph[i];
            let next = node.next;
            if !within(next) || matches!(node.step, Step::Go(t) | Step::Branch(_, t) if !within(t)) { return None; }
            let to = match node.step {
                Step::Write(Temp(a, n), _, _, _, _) if next > i && !node.start && need.range(a..a + n as u64).next().is_none() => first[next],
                Step::Write(_, _, _, x, y) => {
                    demand(need, x);
                    demand(need, y);
                    i
                }
                Step::Skip | Step::ShadowStore if next > i => first[next],
                Step::Go(t) if t > i => first[t],
                Step::Branch(_, t) if !node.start && t > i && next > i && first[t] == first[next] => first[t],
                Step::Branch(s, _) | Step::Jump(_, s) => {
                    demand(need, s);
                    i
                }
                _ => i,
            };
            first[i] = if node.start { i } else { to };
        }
        if need.len() > MAX_DEMAND_BYTES { return None; }
        if need.len() == before { return Some(()); }
    }
    None
}

type Storage = (i32, u64, i32);

/// What a finished walk knows about the computed jumps of a function.
#[derive(Default)]
pub(super) struct Loops {
    pub(super) targets: Map<OpId, StatedJump>,
    pub(super) lsa: Storage,
    /// Block-end jumps never taken, with the address behind their instruction.
    pub(super) dead: Vec<(OpId, Address)>,
    /// Tests before a dead jump that went one way on every path.
    pub(super) decided: Vec<(OpId, bool)>,
}

// Register addresses are 16-bit byte offsets. A partial hit destroys the
// whole fact; never carry a store through the end of the address space.
fn misses_registers(address: Value, size: i32, registers: &[Storage]) -> bool {
    let Exact(offset) = address else { return false };
    if size <= 0 { return false; }
    let first = u64::from(offset);
    let end = first + size as u64;
    end <= 0x10000 && registers.iter().all(|&(_, a, n)| end <= a || a + n as u64 <= first)
}

// D2 stores through an address made by adding two literals immediately
// before the store. Neither a branch nor a new issue may bypass that add.
// Prove the address here, so alternatives that only update the shadow words
// do not need separate walks of the rest of the packet.
fn store_address(address: Place, starts_block: bool, previous: Option<Step>) -> Value {
    match (address, previous) {
        (Literal(value), _) => value,
        (Temp(a, 2), Some(Step::Write(Temp(b, 2), 2, CPUI_INT_ADD, Literal(x), Literal(y)))) if a == b && !starts_block => {
            Value::eval(CPUI_INT_ADD, x, y).narrow(2)
        }
        _ => Unknown,
    }
}

type Literals = Map<(i32, u64), u8>;

fn graph<E: FlowEnvironment>(
    flow: &FlowInfo<E>, stops: Stops, ids: &[OpId], index: &Map<OpId, usize>, registers: &[Storage],
) -> Option<Vec<Node>> {
    let data = &flow.data;
    let place = |id: VarnodeId, write: bool| -> Option<Place> {
        let v = data.vbank().get(id)?;
        let (a, n) = (v.get_offset(), v.get_size());
        if v.is_constant() {
            return Some(Literal(if n <= 4 { Exact(a as u32).narrow(n) } else { Unknown }));
        }
        if !(1..=32).contains(&n) { return None; }
        let end = a.checked_add(n as u64)?;
        if v.get_space().get_type() == spacetype::IPTR_INTERNAL { return Some(Temp(a, n)); }
        for (i, &(space, b, k)) in registers.iter().enumerate() {
            if v.get_space().get_index() == space && a < b + k as u64 && b < end {
                if a == b && n == k { return Some(Register(i)); }
                if write { return None; }
            }
        }
        Some(Literal(Unknown))
    };
    let mut graph: Vec<Node> = Vec::with_capacity(ids.len());
    // Literals in the other registers, up to the next place where ways meet: a start-up writes
    // `pstatus` from an accumulator. By space and offset of each byte.
    let mut literals = Literals::default();
    let contract = data.get_arch().tasking_c;
    // How many jumps go to an operation, and what holds on those seen so far.
    let mut joins: Map<OpId, (usize, Option<Literals>)> = Map::default();
    let jumps = |id: &OpId| contract && data.obank().get(*id).is_some_and(|op| matches!(op.code(), CPUI_BRANCH | CPUI_CBRANCH));
    for to in ids.iter().filter(|id| jumps(id)).filter_map(|&id| flow.branch_target(id).ok()) { joins.entry(to).or_default().0 += 1; }
    let meet = |all: &mut Literals, other: &Literals| all.retain(|at, byte| other.get(at) == Some(byte));
    let overrides = data.get_override();
    for (i, &id) in ids.iter().enumerate() {
        if i % 1024 == 0 && deadline_passed() { return None; }
        let op = data.obank().get(id)?;
        let site = op.get_addr();
        let code = op.code();
        let start = op.is_instruction_start();
        let falls = graph.last().is_none_or(|before: &Node| before.next == i);
        match joins.remove(&id) {
            Some((0, Some(there))) if falls => meet(&mut literals, &there),
            Some((0, Some(there))) => literals = there,
            // A jump from further down.
            Some(_) => literals.clear(),
            None if !falls => literals.clear(),
            None => {}
        }
        // Temporaries end with their instruction.
        if start { literals.retain(|at, _| at.0 == registers[STATUS].0); }
        let arg = |n| {
            let place = op.get_in(n).and_then(|vn| place(vn, false)).unwrap_or(Literal(Unknown));
            if literals.is_empty() || !matches!(place, Literal(Unknown)) { return place; }
            let known = op.get_in(n).and_then(|vn| data.vbank().get(vn)).filter(|v| v.get_size() <= 4).and_then(|v| {
                (0..v.get_size() as u64).try_fold(0, |all, i| { // cast: 1 to 4
                    literals.get(&(v.get_space().get_index(), v.get_offset() + i)).map(|&byte| all | u32::from(byte) << (8 * i))
                })
            });
            Literal(known.map_or(Unknown, Exact))
        };
        if (start || code == CPUI_BRANCHIND) && (flow.env.stated_jump_targets(site).is_some()
            || match overrides.find_indirect_override(site) {
                Some(at) if flow.env.stated_callee_site(data, site) => code == CPUI_BRANCHIND || !(0..data.num_calls()).any(|i| {
                    let call = data.get_call_specs(i);
                    call.get_entry_address() == at && data.obank().get(call.get_op()).is_some_and(|o| o.code() == CPUI_CALL && o.get_addr() == site)
                }),
                Some(_) => true,
                None => flow.env.stated_callee_site(data, site),
            }
            || overrides.query_multistage_jumptable(site) || overrides.find_proto_override(site).is_some()) {
            return None;
        }
        let step = match code {
            CPUI_RETURN if op.get_halt_type() == 0 => Step::Stop,
            // An unknown target can leave anything behind, like a callee that is not
            // followed. `kuna_loopkeep::settle` compares an assumed one on every pass.
            CPUI_CALL | CPUI_CALLIND => Step::Call(id),
            CPUI_RETURN | CPUI_INDIRECT | CPUI_MULTIEQUAL => return None,
            CPUI_CALLOTHER => {
                let v = data.vbank().get(op.get_in(0)?)?;
                if !v.is_constant() || !stops.contains(Some(v.get_offset())) || op.get_out().is_some() { return None; }
                Step::Skip
            }
            CPUI_STORE => {
                let v = data.vbank().get(op.get_in(0)?)?;
                let spaces = data.get_arch().manage();
                let idx = i32::try_from(v.get_offset()).ok()?;
                if !v.is_constant() || idx >= spaces.num_spaces() { return None; }
                match spaces.get_space(idx)?.get_name() {
                    "DATA" | "EXT" | "IO" => Step::Skip,
                    "register" => {
                        let address = store_address(arg(1), start || op.is_block_start(), graph.last().map(|prev| prev.step));
                        let size = data.vbank().get(op.get_in(2)?)?.get_size();
                        if !misses_registers(address, size, registers) { return None; }
                        if matches!(arg(1), Temp(_, _)) { Step::ShadowStore } else { Step::Skip }
                    }
                    _ => return None,
                }
            }
            CPUI_BRANCHIND => {
                let to = arg(0);
                if !matches!(to, Register(START) | Temp(_, 3)) || !flow.tablelist.contains(&id) { return None; }
                Step::Jump(id, to)
            }
            CPUI_BRANCH | CPUI_CBRANCH => {
                let to = *index.get(&flow.branch_target(id).ok()?)?;
                if code == CPUI_BRANCH { Step::Go(to) } else { Step::Branch(arg(1), to) }
            }
            _ => match op.get_out() {
                Some(out) => match place(out, true)? {
                    Literal(_) => Step::Skip,
                    dst => Step::Write(dst, data.vbank().get(out)?.get_size(), code, arg(0), arg(1)),
                },
                None => Step::Skip,
            },
        };
        if contract {
            // The start of a block is a place where ways meet, and none that a jump names yet.
            let to_register = || op.get_in(0).and_then(|vn| data.vbank().get(vn)).and_then(|v| i32::try_from(v.get_offset()).ok()) == registers.first().map(|r| r.0);
            if matches!(step, Step::Call(_) | Step::Write(Register(START), ..)) || code == CPUI_STORE && to_register() { literals.clear(); }
            if let Step::Go(to) | Step::Branch(_, to) = step {
                if let Some((left, there)) = joins.get_mut(&ids[to]) {
                    *left -= 1;
                    match there {
                        Some(there) => meet(there, &literals),
                        None => *there = Some(literals.clone()),
                    }
                }
            }
            if let Some(out) = op.get_out().and_then(|out| data.vbank().get(out)) {
                let from = op.get_in(0).and_then(|vn| data.vbank().get(vn)).filter(|_| matches!(code, CPUI_COPY | CPUI_INT_ZEXT | CPUI_INT_SEXT));
                let byte = |v: &crate::varnode::Varnode, i: u64| {
                    if v.is_constant() { return Some(if i < 8 { (v.get_offset() >> (8 * i)) as u8 } else { 0 }); } // cast: one byte
                    literals.get(&(v.get_space().get_index(), v.get_offset() + i)).copied()
                };
                let bytes: Vec<Option<u8>> = (0..out.get_size() as u64).map(|i| from.and_then(|v| { // cast: a size
                    let size = v.get_size() as u64; // cast: a size
                    if i < size { return byte(v, i); }
                    byte(v, size - 1).map(|top| if code == CPUI_INT_SEXT && top & 0x80 != 0 { 0xff } else { 0 })
                })).collect();
                for (i, byte) in bytes.into_iter().enumerate() {
                    let at = (out.get_space().get_index(), out.get_offset() + i as u64);
                    match byte {
                        Some(byte) => literals.insert(at, byte),
                        None => literals.remove(&at),
                    };
                }
            }
        }
        let next = if matches!(step, Step::Stop | Step::Go(_) | Step::Jump(..)) {
            i // No fall-through.
        } else if i + 1 < ids.len() && !data.obank().get(ids[i + 1])?.is_instruction_start() {
            i + 1
        } else {
            *index.get(&flow.fallthru_op(id)?)?
        };
        graph.push(Node { start, next, step });
    }
    Some(graph)
}

/// The raw p-code of one function, ready to be walked.
struct Body {
    ids: Vec<OpId>,
    index: Map<OpId, usize>,
    graph: Vec<Node>,
    first: Vec<usize>,
    root: usize,
    /// The pairs without an end check, by the address that an end register would hold.
    unchecked: BTreeSet<u32>,
}

fn prepare<E: FlowEnvironment>(flow: &FlowInfo<E>, stops: Stops, registers: &[Storage]) -> Option<Body> {
    let data = &flow.data;
    if flow.has_unimplemented() || flow.has_bad_data() || flow.has_unmapped_target() || flow.has_out_of_bounds()
        || flow.has_too_many_instructions() || flow.has_reinterpreted() || flow.has_inject()
        || !flow.unprocessed.is_empty() || !flow.outofbounds.is_empty() || !flow.addrlist.is_empty()
        || data.get_override().has_flow_override() || !data.jumpvec_slice().is_empty()
        || flow.visited.len() > MAX_BODY_INSTRUCTIONS || data.obank().num_dead() > MAX_OPS || flow.tablelist.len() > 64
        || deadline_passed() {
        return None;
    }
    for &id in &flow.tablelist {
        let op = data.obank().get(id)?;
        let target = data.vbank().get(op.get_in(0)?)?;
        let space = target.get_space();
        if op.code() != CPUI_BRANCHIND || target.get_size() != 3
            || (space.get_name() != "register" && space.get_type() != spacetype::IPTR_INTERNAL) {
            return None;
        }
    }
    let ids: Vec<_> = data.obank().iter_dead().collect();
    let index: Map<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let graph = graph(flow, stops, &ids, &index, registers)?;
    let first = project(&graph)?;
    let root = *index.get(&flow.target(data.get_address()).ok()?)?;
    if !graph[root].start { return None; }
    let unit = u64::from(data.get_address().get_space()?.get_word_size());
    let pair = |id| Some((data.obank().get(id)?.get_addr().get_offset() / unit) as u32 & !1); // cast: a program address has 24 bits
    let mut unchecked: BTreeSet<_> = (0..graph.len()).filter(|&i| graph[i].start).filter_map(|i| pair(ids[i])).collect();
    for node in &graph {
        if let Step::Jump(id, Register(START)) = node.step { unchecked.remove(&pair(id)?); }
    }
    Some(Body { ids, index, graph, first, root, unchecked })
}

/// Forget what the registers of the current level and those above still hold. The
/// next block saves the current one there before anything is read back.
fn forget_unused(regs: &mut Bank) {
    let (Low(status) | Exact(status)) = regs[STATUS] else { return };
    for level in (status as usize & 7).max(1)..=4 { // cast: three bits
        for first in [START + 1, START + 5, COUNT] { regs[first + level] = Unknown; }
    }
}

/// Jumps from an instruction to a start, as the walks so far found them.
type Edges = BTreeSet<(usize, usize)>;

/// What the instructions ahead of each instruction do with the start and end of a block.
///
/// A count of zero leaves its block open. Without this, each combination of the
/// blocks behind the walk would be a state of its own.
struct Ahead {
    /// By instruction, one bit for each reader ahead of it. Bit 0 is any use that
    /// can depend on the address in another way than a comparison with a constant.
    readers: Map<usize, u128>,
    /// The readers that compare a start or end with this address.
    compared: Map<u32, u128>,
}

impl Ahead {
    fn new(graph: &[Node], edges: &Edges) -> Self {
        let starts: Vec<_> = (0..graph.len()).filter(|&i| graph[i].start).collect();
        let mut readers: Map<usize, u128> = Map::default();
        let mut compared: Map<u32, u128> = Map::default();
        let mut next = Vec::with_capacity(starts.len());
        let mut bit = 1u128;
        for (k, &begin) in starts.iter().enumerate() {
            let body = begin..starts.get(k + 1).copied().unwrap_or(graph.len());
            let mut own = 0;
            match comparisons(&graph[body.clone()], begin) {
                Some(with) if with.is_empty() => (),
                // The last bit is left out: without a next one, share bit 0.
                Some(with) if bit << 1 != 0 => {
                    bit <<= 1;
                    own = bit;
                    for at in with { *compared.entry(at).or_default() |= own; }
                }
                _ => own = 1,
            }
            let mut to: Vec<_> = edges.range((begin, 0)..=(begin, usize::MAX)).map(|edge| edge.1).collect();
            for node in &graph[body] {
                match node.step {
                    Step::Stop | Step::Jump(..) => (),
                    Step::Go(t) => to.push(t),
                    Step::Branch(_, t) => to.extend([t, node.next]),
                    _ => to.push(node.next),
                }
            }
            to.retain(|&t| graph[t].start);
            to.sort_unstable();
            to.dedup();
            readers.insert(begin, own);
            next.push(to);
        }
        loop {
            let mut grown = false;
            for (begin, to) in starts.iter().zip(&next).rev() {
                let all = to.iter().fold(readers[begin], |all, t| all | readers[t]);
                grown |= readers.insert(*begin, all) != Some(all);
            }
            if !grown { return Self { readers, compared }; }
        }
    }

    /// Forget which block it was, if no instruction ahead of `pc` can tell.
    fn forget_passed(&self, pc: usize, regs: &mut Bank) {
        let ahead = self.readers[&pc];
        let unread = |value| matches!(value, Exact(at) if (self.compared.get(&at).copied().unwrap_or(0) | 1) & ahead == 0);
        for [start, end, count] in BLOCKS {
            if unread(regs[start]) && unread(regs[end]) {
                (regs[start], regs[end], regs[count]) = (Passed, Passed, Unknown);
            }
        }
    }
}

/// The constants that one instruction, at `begin` in the graph, compares a start or an
/// end with. `None` if it uses one in any way but this, a move between these registers,
/// or as the target of its end check. `continue` takes the start through scratch, and
/// some copies of CODE measure the distance to the end.
fn comparisons(body: &[Node], begin: usize) -> Option<BTreeSet<u32>> {
    let address = |place| matches!(place, Register(i) if BLOCKS.iter().any(|block| block[..2].contains(&i)));
    // Scratch that can hold such an address, on any path.
    let mut held: Vec<(u64, u64)> = Vec::new();
    let holds = |held: &[(u64, u64)], place| match place {
        Temp(a, n) => held.iter().any(|&(b, end)| a < end && b < a + n as u64),
        _ => address(place),
    };
    loop {
        let before = held.len();
        for node in body {
            let Step::Write(Temp(a, n), _, CPUI_COPY | CPUI_INT_ZEXT, x, _) = node.step else { continue };
            let range = (a, a + n as u64);
            if holds(&held, x) && !held.contains(&range) { held.push(range); }
        }
        if held.len() == before { break; }
    }
    // Constants hold up to the next place that another path can enter.
    let mut entered = BTreeSet::new();
    for (i, node) in body.iter().enumerate() {
        if let Step::Go(t) | Step::Branch(_, t) = node.step { entered.insert(t); }
        if node.next != begin + i + 1 { entered.insert(node.next); }
    }
    let (nothing, mut known) = ([Unknown; NAMES.len()], Scratch::default());
    let mut with = BTreeSet::new();
    for (i, node) in body.iter().enumerate() {
        if entered.contains(&(begin + i)) { known.0.clear(); }
        match node.step {
            Step::Write(dst, n, code, x, y) => {
                let mut value = Unknown;
                match (holds(&held, x), holds(&held, y), code) {
                    (false, false, _) if n <= 4 => value = Value::eval(code, known.read(&nothing, x), known.read(&nothing, y)).narrow(n),
                    (false, false, _) => (),
                    (true, false, CPUI_COPY | CPUI_INT_ZEXT) if address(dst) || matches!(dst, Temp(..)) => (),
                    (true, false, CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL) => {
                        let Exact(at) = known.read(&nothing, y) else { return None };
                        with.insert(at);
                    }
                    (false, true, CPUI_INT_EQUAL | CPUI_INT_NOTEQUAL) => {
                        let Exact(at) = known.read(&nothing, x) else { return None };
                        with.insert(at);
                    }
                    _ => return None,
                }
                if let Temp(a, _) = dst { known.write(a, n, value)?; }
            }
            Step::Branch(place, _) if holds(&held, place) => return None,
            Step::Jump(_, place @ Temp(..)) if holds(&held, place) => return None,
            _ => (),
        }
    }
    Some(with)
}

/// Nothing is known but one of the possible levels.
fn any_loops() -> impl Iterator<Item = Bank> {
    (0..16).map(|status| {
        let mut bank = [Unknown; NAMES.len()];
        bank[STATUS] = Low(status);
        bank
    })
}

/// What the callees of a walk leave in the loop registers.
///
/// A callee is lifted alone and walked from entry with the level of the call,
/// each register holding the caller's value. Ages that are known at the call go
/// in as they are, so a callee without a block can show that nothing is on its
/// way at its returns either. The slots of its returns, its end
/// checks and its own calls are part of that p-code. The caller goes on with
/// each state that a return can leave, whether or not it is the one of the
/// call: a count of zero leaves a block of the callee open one level up, a block
/// of one issue can overwrite the outer start, and from the last of the four
/// levels the chip loses the block of the caller.
struct Callees<'e, 'r, E: FlowEnvironment> {
    env: &'e E,
    stops: Stops,
    registers: &'r [Storage],
    /// Empty while a callee is walked, so that a cycle proves nothing, and for
    /// good if it has no usable p-code.
    bodies: Map<u64, Option<(FlowInfo<'e, E>, Body)>>,
    known: Map<(u64, u32, [Value; AGES.end - AGES.start]), Option<Vec<Bank>>>,
    /// The pairs without an end check in all callees, and the ends of all blocks met.
    unchecked: BTreeSet<u32>,
    ends: BTreeSet<u32>,
    left: usize,
    /// Instructions left for all callees together.
    instructions: usize,
    /// Steps left for the function itself and for its callees.
    steps: [usize; 2],
    /// A block was opened in the last level that the chip has.
    lost: bool,
}

impl<'e, E: FlowEnvironment> Callees<'e, '_, E> {
    /// Is the callee of `id` worth reading? It is in a block whose start is known,
    /// here or to the caller of this function, or if another call of it was.
    fn wanted(&self, flow: &FlowInfo<'e, E>, id: OpId, regs: &Bank) -> bool {
        matches!((regs[STATUS], regs[START]), (Low(8..), Exact(_) | Entry(_) | Passed))
            || callee(flow, id).is_some_and(|at| self.bodies.contains_key(&at.get_offset()))
    }

    /// The registers behind the call `id`, for each way it can return.
    fn after(&mut self, flow: &FlowInfo<'e, E>, id: OpId, regs: &Bank) -> Option<Vec<Bank>> {
        let Low(status) = regs[STATUS] else { return None };
        let at = callee(flow, id)?;
        let ages = std::array::from_fn(|i| match regs[AGES.start + i] {
            age @ (Exact(_) | Within(_)) => age,
            _ => Unknown,
        });
        let key = (at.get_offset(), status, ages);
        if !self.known.contains_key(&key) {
            let exits = self.walk(at, status, &ages);
            self.known.insert(key, exits);
        }
        let exits = self.known[&key].as_ref()?;
        // Code shared with a callee can have been read there before the opener of a
        // block marked its end. Then the callee does not show that it closes it.
        if !self.ends.is_disjoint(&self.unchecked) { return None; }
        Some(exits.iter().map(|exit| exit.map(|value| if let Entry(i) = value { regs[i] } else { value })).collect())
    }

    fn walk(&mut self, at: &Address, status: u32, ages: &[Value]) -> Option<Vec<Bank>> {
        let key = at.get_offset();
        let (flow, body) = match self.bodies.get_mut(&key) {
            Some(body) => body.take()?,
            None => {
                self.bodies.insert(key, None);
                self.left = self.left.checked_sub(1)?;
                if self.env.is_import_stub(at) { return None; }
                let flow = self.env.callee_flow(at, self.instructions as u32)?; // cast: at most MAX_CALLEE_INSTRUCTIONS
                self.instructions = self.instructions.checked_sub(flow.visited.len())?;
                let body = prepare(&flow, self.stops, self.registers)?;
                self.unchecked.extend(&body.unchecked);
                (flow, body)
            }
        };
        let mut start: Bank = std::array::from_fn(Entry);
        start[STATUS] = Low(status);
        start[AGES].copy_from_slice(ages);
        let walked = walk(&flow, &body, vec![start], self, None);
        self.bodies.insert(key, Some((flow, body)));
        let exits = walked?.exits;
        (!exits.is_empty()).then(|| exits.into_iter().collect())
    }
}

/// Can a caller go on behind the callee at `at`, called inside a block, with every
/// state that its returns leave ([`Callees`])? A computed call in it can leave any,
/// which is worth no assumption about the call.
pub(crate) fn has_known_exits<E: FlowEnvironment>(env: &E, stops: Stops, at: &Address) -> bool {
    let Some(registers) = storage(env) else { return false };
    let mut callees = Callees {
        env, stops, registers: &registers, bodies: Map::default(), known: Map::default(),
        unchecked: BTreeSet::new(), ends: BTreeSet::new(),
        left: crate::p4_calls::kuna_loopkeep::MAX_BODIES,
        instructions: crate::p4_calls::kuna_loopkeep::MAX_INSTRUCTIONS as usize, steps: [0, MAX_STEPS], lost: false,
    };
    callees.walk(at, 8 | 1, &[Exact(0); AGES.end - AGES.start])
        .is_some_and(|exits| exits.iter().all(|exit| ![STATUS, START, END].iter().any(|&i| exit[i] == Unknown)))
}

/// The entries walked from the function at `at`, called outside any block, if one of
/// them opens a block with all four levels in use. The chip then loses an outer one.
pub(crate) fn too_deep<E: FlowEnvironment>(env: &E, stops: Stops, at: &Address) -> Vec<u64> {
    let Some(registers) = storage(env) else { return Vec::new() };
    let mut callees = Callees {
        env, stops, registers: &registers, bodies: Map::default(), known: Map::default(),
        unchecked: BTreeSet::new(), ends: BTreeSet::new(),
        left: crate::p4_calls::kuna_loopkeep::MAX_BODIES,
        instructions: crate::p4_calls::kuna_loopkeep::MAX_INSTRUCTIONS as usize, steps: [0, MAX_STEPS], lost: false,
    };
    callees.walk(at, 0, &[Exact(0); AGES.end - AGES.start]);
    if callees.lost { callees.bodies.keys().copied().collect() } else { Vec::new() }
}

fn storage<E: FlowEnvironment>(env: &E) -> Option<Vec<Storage>> {
    NAMES.iter().map(|name| {
        let r = env.translate().get_register_data(name).ok()?;
        Some((r.space?.get_index(), r.offset, r.size as i32))
    }).collect()
}

/// Where the call `id` goes, in the space of its caller: a direct call, or a
/// computed one with an assumed target.
fn callee<'a, E: FlowEnvironment>(flow: &'a FlowInfo<E>, id: OpId) -> Option<&'a Address> {
    let call = flow.data.get_call_specs(flow.data.get_call_specs_index(id)?);
    let at = crate::p4_calls::kuna_loopkeep::target(&flow.data, call)?;
    let same = at.get_space()?.get_index() == flow.data.get_address().get_space()?.get_index();
    (!at.is_invalid() && same).then_some(at)
}

struct Walk {
    targets: Map<OpId, StatedJump>,
    sides: Vec<[bool; 2]>,
    /// The registers at the returns.
    // Exit order determines which states meet first at a bounded join.
    exits: BTreeSet<Bank>,
}

/// Walk the function itself. What [`Ahead`] forgets depends on the jumps, so repeat
/// this until a walk takes no jump that it did not know. Only that walk counts. If it
/// fails, or there is none, walk once more and forget nothing.
fn walk_body<'e, E: FlowEnvironment>(
    flow: &FlowInfo<'e, E>, body: &Body, starts: &[Bank], callees: &mut Callees<'e, '_, E>,
) -> Option<Walk> {
    let mut edges = Edges::new();
    for _ in 0..MAX_ROUNDS {
        let known = edges.len();
        let ahead = Ahead::new(&body.graph, &edges);
        callees.steps[0] = MAX_STEPS;
        let walked = walk(flow, body, starts.to_vec(), callees, Some((Some(&ahead), &mut edges)));
        if edges.len() > known { continue; }
        if walked.is_some() { return walked; }
        break;
    }
    if deadline_passed() { return None; }
    callees.steps[0] = MAX_STEPS;
    walk(flow, body, starts.to_vec(), callees, Some((None, &mut edges)))
}

/// Without `own` this is the body of a callee. Its caller can share code with it, so
/// nothing is forgotten for being passed.
fn walk<'e, E: FlowEnvironment>(
    flow: &FlowInfo<'e, E>, body: &Body, starts: Vec<Bank>, callees: &mut Callees<'e, '_, E>,
    mut own: Option<(Option<&Ahead>, &mut Edges)>,
) -> Option<Walk> {
    let is_callee = own.is_none();
    let data = &flow.data;
    let contract = data.get_arch().tasking_c;
    let space = data.get_address().get_space()?;
    let Body { index, graph, first, root, unchecked, .. } = body;
    let mut pending: Vec<_> = starts.into_iter().map(|bank| (*root, bank, Scratch::default())).collect();
    let mut returns = HashSet::new();
    // Calls to look at again once all else is done: until then a callee may
    // turn out to be one that matters. The rest forget everything.
    let mut later: Vec<(usize, Bank)> = Vec::new();
    let mut seen: Map<(usize, Bank), Vec<Bank>> = Map::default();
    let mut states = 0;
    let mut passes = HashSet::new();
    let mut targets: Map<OpId, StatedJump> = Map::default();
    let mut exits = BTreeSet::new();
    let mut sides = vec![[false; 2]; graph.len()];
    loop {
        let (mut pc, mut regs, mut temp, waited) = if let Some((pc, regs, temp)) = pending.pop() {
            (pc, regs, temp, false)
        } else if let Some((pc, regs)) = later.pop() {
            (pc, regs, Scratch::default(), true)
        } else {
            break;
        };
        loop {
            let steps = &mut callees.steps[usize::from(is_callee)];
            *steps = steps.checked_sub(1)?;
            if *steps % 1024 == 0 && deadline_passed() { return None; }
            let node = &graph[pc];
            if node.start {
                // A path into a block can decode its last pair before the opener
                // marks it. That pair would count nothing.
                if let (Low(8..), Exact(end)) = (regs[STATUS], regs[END]) {
                    if unchecked.contains(&end) { return None; }
                    callees.ends.insert(end);
                }
                forget_unused(&mut regs);
                if let Some((Some(ahead), _)) = &own { ahead.forget_passed(pc, &mut regs); }
                regs[TAKEN] = Unknown;
                let mut apart = regs;
                apart[JOINED].fill(Unknown);
                let banks = seen.entry((pc, apart)).or_default();
                if banks.iter().any(|old| old.iter().zip(&regs).all(|(old, new)| old.covers(*new))) { break; }
                if banks.len() == MAX_BANKS {
                    for old in banks.drain(..) {
                        for (new, old) in regs.iter_mut().zip(old) {
                            *new = new.join(old);
                        }
                    }
                }
                banks.push(regs);
                states += 1;
                if states > MAX_STATES { return None; }
                temp.0.clear();
            }
            let mut next = node.next;
            match node.step {
                Step::Skip | Step::ShadowStore => (),
                Step::Stop => {
                    regs[TAKEN] = Unknown;
                    exits.insert(regs);
                    break;
                }
                // No ABI preservation assumption. A returning call that is not
                // followed can change every tracked lane and all scratch, so its
                // continuation needs the full entry set, independent of the
                // calling path.
                Step::Call(id) => {
                    // In TASKING C an unknown target keeps the level and the registers.
                    if contract && callee(flow, id).is_none() {
                        regs[AGES].fill(Exact(0));
                        regs[TAKEN] = Unknown;
                        pending.push((next, regs, Scratch::default()));
                        break;
                    }
                    let wanted = callees.wanted(flow, id, &regs);
                    if !wanted && !waited && later.len() < MAX_PENDING {
                        later.push((pc, regs));
                        break;
                    }
                    let after = if wanted { callees.after(flow, id, &regs) } else { None };
                    let banks = match after {
                        Some(banks) => banks,
                        // So does one that is too large to follow, unless it is known to touch them.
                        None if contract && callee(flow, id).is_some_and(|at| flow.env.keeps_loops(at)) => {
                            regs[AGES].fill(Exact(0));
                            regs[TAKEN] = Unknown;
                            vec![regs]
                        }
                        None if returns.insert(next) => any_loops().collect(),
                        None => break,
                    };
                    if pending.len() + banks.len() > MAX_PENDING { return None; }
                    pending.extend(banks.into_iter().map(|bank| (next, bank, Scratch::default())));
                    break;
                }
                Step::Go(t) => next = t,
                Step::Branch(s, t) => match temp.read(&regs, s) {
                    Exact(0) => sides[pc][0] = true,
                    Exact(_) | Many | Left => {
                        sides[pc][1] = true;
                        next = t;
                    }
                    _ if first[t] != first[next] => {
                        sides[pc] = [true; 2];
                        // A repeat of one issue closes its loop inside the
                        // instruction. With an unknown count only the state
                        // tells that another pass adds nothing.
                        if t > pc || passes.insert((pc, regs, temp.clone())) {
                            if passes.len() > MAX_STATES || pending.len() == MAX_PENDING { return None; }
                            // Both ways know the condition from here on.
                            let mut taken = temp.clone();
                            if let Temp(a, n) = s {
                                taken.write(a, n, Left)?;
                                temp.write(a, n, Exact(0))?;
                            }
                            pending.push((first[t], regs, taken));
                        }
                    }
                    _ => sides[pc] = [true; 2],
                },
                Step::Jump(id, to) => {
                    let Exact(word) = temp.read(&regs, to) else { return None };
                    let offset = u64::from(word) * u64::from(space.get_word_size());
                    let dest = Address::new(space.clone(), offset);
                    if (matches!(to, Register(_)) && dest > *data.obank().get(id)?.get_addr()) || !flow.visited.contains_key(&dest) || flow.env.query_call(&dest).is_some() {
                        return None;
                    }
                    let jump = targets.entry(id).or_insert_with(|| StatedJump { targets: Vec::new(), selector: StatedSelector::Address });
                    if !jump.targets.contains(&dest) {
                        if jump.targets.len() == MAX_TARGETS { return None; }
                        jump.targets.push(dest.clone());
                    }
                    next = *index.get(&flow.target(&dest).ok()?)?;
                    if !graph[next].start { return None; }
                    if let Some((_, edges)) = &mut own {
                        edges.insert(((0..=pc).rev().find(|&i| graph[i].start)?, next));
                    }
                    // Take the last pass apart from the ones before it.
                    if regs[COUNT] == Left {
                        if pending.len() == MAX_PENDING { return None; }
                        regs[COUNT] = Exact(1);
                        pending.push((next, regs, Scratch::default()));
                        regs[COUNT] = Many;
                    }
                }
                Step::Write(dst, n, code, x, y) => {
                    let value = if n <= 4 { Value::eval(code, temp.read(&regs, x), temp.read(&regs, y)).narrow(n) } else { Unknown };
                    match dst {
                        Register(COUNT) if matches!(value, Exact(2..)) => regs[COUNT] = Many,
                        // Follow another pass too. It adds only paths, and proves
                        // where the end would go, so the block is known as one.
                        Register(COUNT) if value == Exact(1) => {
                            if pending.len() == MAX_PENDING { return None; }
                            regs[COUNT] = Many;
                            pending.push((first[next], regs, temp.clone()));
                            regs[COUNT] = value;
                        }
                        // The slots and what follows them have to agree on it.
                        Register(TAKEN) if value == Unknown => {
                            if pending.len() == MAX_PENDING { return None; }
                            regs[TAKEN] = Left;
                            pending.push((first[next], regs, temp.clone()));
                            regs[TAKEN] = Exact(0);
                        }
                        Register(i) => {
                            callees.lost |= i == STATUS && regs[STATUS] == Low(8 | 4) && value == Low(8 | 1);
                            regs[i] = value;
                        }
                        Temp(a, _) => temp.write(a, n, value)?,
                        Literal(_) => return None,
                    }
                }
            }
            pc = first[next];
        }
    }
    for jump in targets.values_mut() { jump.targets.sort_unstable(); }
    Some(Walk { targets, sides, exits })
}

pub(super) fn targets<E: FlowEnvironment>(flow: &FlowInfo<E>, stops: Stops) -> Option<Loops> {
    let data = &flow.data;
    let registers = storage(flow.env)?;
    let body = prepare(flow, stops, &registers)?;
    // A stated value holds at entry only, not behind a call.
    let (bank, offset, size) = registers[STATUS];
    let stated = data.get_arch().get_tracked_set(data.get_address()).iter()
        .find(|t| t.loc.offset == offset && t.loc.size as i32 == size && t.loc.space.as_ref().is_some_and(|s| s.get_index() == bank))
        .map(|t| Low(t.val as u32 & 15));
    let starts = any_loops().filter(|bank| stated.is_none_or(|status| bank[STATUS] == status)).collect::<Vec<_>>();
    let mut callees = Callees {
        env: flow.env, stops, registers: &registers, bodies: Map::default(), known: Map::default(),
        unchecked: BTreeSet::new(), ends: BTreeSet::new(),
        left: crate::p4_calls::kuna_loopkeep::MAX_BODIES,
        instructions: MAX_CALLEE_INSTRUCTIONS, steps: [MAX_STEPS; 2], lost: false,
    };
    let Walk { targets, sides, .. } = walk_body(flow, &body, &starts, &mut callees)?;
    // A walk that closed no loop says nothing about the other jumps.
    if targets.is_empty() { return None; }
    let Body { ids, index, graph, .. } = &body;
    let mut result = Loops { targets, lsa: registers[START], ..Loops::default() };
    if data.get_arch().tasking_c {
        // Such as the test for a count of zero, which a literal count never fails. It would keep
        // the level of the loop open behind it.
        result.decided.extend((0..graph.len()).filter(|&i| matches!(graph[i].step, Step::Branch(..)) && sides[i][0] != sides[i][1])
            .map(|i| (ids[i], sides[i][1])));
    }
    for &id in flow.tablelist.iter().filter(|id| !result.targets.contains_key(id)) {
        let at = *index.get(&id)?;
        if !matches!(graph[at].step, Step::Jump(_, Register(START))) { return None; }
        let behind = flow.relative_continuation(data.obank().get(id)?.get_addr()).ok()?;
        if !flow.visited.contains_key(&behind) { return None; }
        result.dead.push((id, behind));
        let begin = (0..=at).rev().find(|&i| graph[i].start)?;
        let end = (at + 1..graph.len()).find(|&i| graph[i].start).unwrap_or(graph.len());
        result.decided.extend((begin..end).filter(|&i| matches!(graph[i].step, Step::Branch(..)) && sides[i][0] != sides[i][1])
            .map(|i| (ids[i], sides[i][1])));
    }
    Some(result)
}

impl<E: FlowEnvironment> FlowInfo<'_, E> {
    /// Connect the block ends of a callee that is only lifted, not decompiled. All of
    /// its computed jumps are proven, or none gets a table. A jump that is never
    /// taken belongs to another routine's block and leaves them all open.
    pub(crate) fn close_loops(&mut self, stops: Stops) -> KunaResult<()> {
        if self.tablelist.is_empty() { return Ok(()); }
        let Some(Loops { targets, dead, .. }) = targets(self, stops) else { return Ok(()) };
        if !dead.is_empty() { return Ok(()); }
        for id in std::mem::take(&mut self.tablelist) {
            let jump = &targets[&id];
            let site = self.data.obank().get(id).expect("a walked jump").get_addr().clone();
            self.data.jumpvec_mut().push(JumpTable::from_stated_targets(id, site, jump));
            for to in &jump.targets { self.new_address(id, to)?; }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_of_two_or_more_stands_for_each_of_them() {
        for (code, n) in [(CPUI_INT_LESS, 0), (CPUI_INT_LESS, 1), (CPUI_INT_EQUAL, 0), (CPUI_INT_EQUAL, 1)] {
            for count in [2, 3, 0xffff] {
                let of = |count| if code == CPUI_INT_LESS { Value::eval(code, Exact(n), count) } else { Value::eval(code, count, Exact(n)) };
                assert!(of(Many) == of(Exact(count)), "{count} and {n}");
            }
        }
        assert!(Value::eval(CPUI_INT_LESS, Exact(2), Many) == Unknown);
        assert!(Value::eval(CPUI_INT_SUB, Many, Exact(1)) == Left);
        // `Left` can be one or more, which decides only a comparison with zero.
        for value in [Many, Left] {
            assert!(Value::eval(CPUI_INT_EQUAL, value, Exact(0)) == Exact(0));
            assert!(Value::eval(CPUI_INT_NOTEQUAL, value, Exact(0)) == Exact(1));
            assert!(Value::eval(CPUI_BOOL_NEGATE, value, Unknown) == Exact(0));
        }
        assert!(Value::eval(CPUI_INT_EQUAL, Left, Exact(1)) == Unknown);
        assert!(Value::eval(CPUI_INT_LESS, Exact(1), Left) == Unknown);
        // 256 is zero in its low byte, and part of the caller's word is not that word.
        for value in [Many, Left, Entry(COUNT)] {
            let mut tmp = Scratch::default();
            tmp.write(0x80, 2, value).unwrap();
            assert!(tmp.read(&[Unknown; NAMES.len()], Temp(0x80, 2)) == value);
            assert!(tmp.read(&[Unknown; NAMES.len()], Temp(0x80, 1)) == Unknown);
        }
    }

    #[test]
    fn sums_keep_the_low_bits_and_nothing_more() {
        for (a, b) in (0..16u32).flat_map(|a| (0..16).map(move |b| (a, b))) {
            for (code, whole) in [
                (CPUI_INT_ADD, (0xab50 + a).wrapping_add(0x1230 + b)),
                (CPUI_INT_SUB, (0xab50 + a).wrapping_sub(0x1230 + b)),
            ] {
                assert!(Value::eval(code, Low(a), Low(b)) == Low(whole & 15));
                assert!(Value::eval(code, Low(a), Exact(0x1230 + b)) == Low(whole & 15));
                assert!(Value::eval(code, Low(a), Unknown) == Unknown);
            }
        }
        assert!(Value::eval(CPUI_INT_SUB, Exact(5), Exact(3)) == Exact(2));
    }

    #[test]
    fn joined_ages_still_run_out() {
        let shift = |age, n| Value::eval(CPUI_INT_LEFT, age, Exact(n)).narrow(1);
        let age = Exact(0x10).join(Exact(0x40)).join(Exact(0));
        assert!(age == Within(0x50) && age.join(Unknown) == Unknown && age.join(Many) == Unknown);
        assert!(age.covers(Exact(0)) && age.covers(Exact(0x40)) && !age.covers(Exact(0x20)) && !age.covers(Unknown));
        assert!(!Exact(0x40).covers(age) && Unknown.covers(age));
        // The last bit leaves the byte after four issues, not before.
        assert!(shift(age, 3) == Within(0x80) && shift(age, 4) == Exact(0));
        for one in [0, 0x10, 0x40, 0x50] {
            for n in 0..9 { assert!(shift(age, n).covers(shift(Exact(one), n)), "{one:#x} by {n}"); }
            for (code, other) in [(CPUI_INT_AND, 0x3e), (CPUI_INT_AND, 0x40), (CPUI_INT_OR, 2)] {
                assert!(Value::eval(code, age, Exact(other)).covers(Value::eval(code, Exact(one), Exact(other))));
            }
        }
        // It can be zero, so no test of it is decided.
        assert!(Value::eval(CPUI_INT_AND, age, Exact(0x3e)) == Within(0x10));
        assert!(Value::eval(CPUI_INT_NOTEQUAL, age, Exact(0)) == Unknown);
        assert!(Value::eval(CPUI_INT_EQUAL, age, Exact(0)) == Unknown);
    }

    #[test]
    fn only_the_blocks_around_the_current_one_are_remembered() {
        for (status, kept) in [(0, 0), (8 | 1, 0), (8 | 3, 2), (8 | 4, 3)] {
            let mut regs: Bank = std::array::from_fn(|i| Exact(i as u32)); // cast: 22 registers
            regs[STATUS] = Low(status);
            forget_unused(&mut regs);
            for (i, name) in NAMES.iter().enumerate().skip(1) {
                let level = name.strip_prefix("lsa").or(name.strip_prefix("lea")).or(name.strip_prefix("lc"))
                    .and_then(|level| level.parse::<usize>().ok());
                assert_eq!(regs[i] == Unknown, level.is_some_and(|level| level > kept), "{name} at {status}");
            }
        }
    }

    /// The end check of the word `at`, five nodes from `i`: compare, jump or go on.
    fn check(i: usize, at: u32) -> Vec<Node> {
        let node = |k, step| Node { start: k == 0, next: i + k + 1, step };
        vec![
            node(0, Step::Write(Temp(0x80, 4), 4, CPUI_INT_DIV, Literal(Exact(at * 3)), Literal(Exact(3)))),
            node(1, Step::Write(Temp(0x88, 4), 4, CPUI_INT_AND, Temp(0x80, 4), Literal(Exact(0xfffffe)))),
            node(2, Step::Write(Temp(0x90, 4), 4, CPUI_INT_ZEXT, Register(END), Literal(Unknown))),
            node(3, Step::Write(Temp(0x98, 1), 1, CPUI_INT_NOTEQUAL, Temp(0x88, 4), Temp(0x90, 4))),
            node(4, Step::Branch(Temp(0x98, 1), i + 6)),
            Node { start: false, next: i + 5, step: Step::Jump(OpId::default(), Register(START)) },
        ]
    }

    #[test]
    fn a_passed_block_has_no_address() {
        for at in [0, 0x100, 0xffffff, u32::MAX] {
            assert!(Value::eval(CPUI_INT_EQUAL, Passed, Exact(at)) == Exact(0));
            assert!(Value::eval(CPUI_INT_NOTEQUAL, Exact(at), Passed) == Exact(1));
            assert!(!Passed.covers(Exact(at)) && Passed.join(Exact(at)) == Unknown);
        }
        // Two blocks can be passed at once, and only an equality is decided.
        assert!(Value::eval(CPUI_INT_EQUAL, Passed, Passed) == Unknown);
        assert!(Value::eval(CPUI_INT_LESS, Passed, Exact(0x100)) == Unknown);
        assert!(Value::eval(CPUI_INT_SUB, Passed, Exact(4)) == Unknown);
        assert!(Passed.narrow(2) == Unknown && Passed.narrow(3) == Passed);
    }

    #[test]
    fn only_a_block_that_can_still_be_told_apart_is_remembered() {
        // Two checks, at 0x40 and 0x50 in words, and a return.
        let mut graph: Vec<_> = check(0, 0x41).into_iter().chain(check(6, 0x50)).collect();
        graph.push(Node { start: true, next: 12, step: Step::Stop });
        let blocks = [(START, END, 0x38, 0x40), (3, 7, 0x48, 0x50)];
        let kept = |graph: &[Node], edges: &Edges, pc| {
            let mut regs = [Unknown; NAMES.len()];
            for (start, end, from, to) in blocks { (regs[start], regs[end]) = (Exact(from), Exact(to)); }
            // A block with an unknown start stays what it is.
            regs[8] = Exact(0x90);
            Ahead::new(graph, edges).forget_passed(pc, &mut regs);
            assert!(regs[4] == Unknown && regs[8] == Exact(0x90));
            blocks.map(|(start, ..)| regs[start] != Passed)
        };
        let at = |graph: &[Node], edges: &Edges| [0, 6, 12].map(|pc| kept(graph, edges, pc));
        // The end of an odd word is that of its pair.
        assert_eq!(at(&graph, &Edges::new()), [[true, true], [false, true], [false, false]]);
        // Going round the second block passes the first check again.
        assert_eq!(at(&graph, &Edges::from([(6, 0)])), [[true, true], [true, true], [false, false]]);
        // So does a branch back.
        graph[12] = Node { start: true, next: 12, step: Step::Go(6) };
        assert_eq!(at(&graph, &Edges::new()), [[true, true], [false, true], [false, true]]);
        // `continue` behind them goes to the start of any block.
        graph[12] = Node { start: true, next: 13, step: Step::Write(Temp(0x90, 3), 3, CPUI_COPY, Register(START), Literal(Unknown)) };
        graph.push(Node { start: false, next: 13, step: Step::Jump(OpId::default(), Temp(0x90, 3)) });
        assert_eq!(at(&graph, &Edges::new()), [[true, true]; 3]);
        // More checks than bits share one that keeps every block.
        let many: Vec<_> = (0..200).flat_map(|k| check(6 * k, 0x1000 + 2 * k as u32)).chain([Node { start: true, next: 1200, step: Step::Stop }]).collect();
        assert_eq!([0, 1194, 1200].map(|pc| kept(&many, &Edges::new(), pc)), [[true, true], [true, true], [false, false]]);
    }

    #[test]
    fn only_a_comparison_with_a_constant_is_understood() {
        let ends = |body: &[Node]| comparisons(body, 0).map(|with| with.into_iter().collect::<Vec<_>>());
        let node = |i: usize, step| Node { start: i == 0, next: i + 1, step };
        let one = |step| ends(&[node(0, step)]);
        assert_eq!(ends(&check(0, 0x41)), Some(vec![0x40]));
        // Keeping a level and taking it back tell nothing.
        assert_eq!(one(Step::Write(Register(7), 3, CPUI_COPY, Register(END), Literal(Unknown))), Some(vec![]));
        // A distance, an order, a copy elsewhere and an unknown address could.
        for (dst, code, y) in [
            (Temp(0x90, 3), CPUI_INT_SUB, Literal(Exact(4))), (Temp(0x90, 1), CPUI_INT_LESS, Literal(Exact(4))),
            (Temp(0x90, 1), CPUI_INT_EQUAL, Literal(Unknown)), (Temp(0x90, 1), CPUI_INT_EQUAL, Register(3)),
            (Register(COUNT), CPUI_COPY, Literal(Unknown)),
        ] {
            assert_eq!(one(Step::Write(dst, 3, code, Register(END), y)), None, "{code:?}");
        }
        assert_eq!(one(Step::Branch(Register(START), 1)), None);
        // Another path can bring another address to the comparison.
        let mut entered = check(0, 0x41);
        entered.insert(0, node(0, Step::Branch(Temp(0x70, 1), 3)));
        for (i, node) in entered.iter_mut().enumerate().skip(1) { (node.start, node.next) = (false, i + 1); }
        assert_eq!(ends(&entered), None);
    }

    #[test]
    fn a_truncated_slice_is_not_a_proof() {
        let write = |i| Node {
            start: i == 0,
            next: i,
            step: Step::Write(Register(START), 3, CPUI_COPY, Temp((i * 4) as u64, 4), Literal(Unknown)),
        };
        let mut graph: Vec<_> = (0..MAX_DEMAND_BYTES / 4).map(write).collect();
        assert!(project(&graph).is_some());
        graph.push(write(graph.len()));
        assert!(project(&graph).is_none());
        // Two instructions share nothing. Only their starts can be entered.
        graph[1].start = true;
        assert!(project(&graph).is_some());
        graph[0].step = Step::Go(2);
        assert!(project(&graph).is_none());
    }

    #[test]
    fn a_rewritten_edge_into_a_shadow_store_invalidates_the_slice() {
        let mut graph = [
            Node { start: true, next: 1, step: Step::Branch(Literal(Unknown), 3) },
            Node { start: false, next: 2, step: Step::Write(Temp(5, 2), 2, CPUI_INT_ADD, Literal(Exact(0x74)), Literal(Exact(0x14c0))) },
            Node { start: false, next: 3, step: Step::ShadowStore },
            Node { start: false, next: 3, step: Step::Stop },
        ];
        assert!(project(&graph).is_some());
        graph[0].step = Step::Branch(Literal(Unknown), 2);
        assert!(project(&graph).is_none());
        graph[0].step = Step::Skip;
        graph[0].next = 2;
        assert!(project(&graph).is_none());
    }

    #[test]
    fn the_shadow_address_must_reach_the_store() {
        let pointer = Temp(5, 2);
        let add = Some(Step::Write(pointer, 2, CPUI_INT_ADD, Literal(Exact(0x74)), Literal(Exact(0x14c0))));
        assert!(store_address(pointer, false, add) == Exact(0x1534));
        assert!(store_address(pointer, true, add) == Unknown);
        assert!(store_address(Temp(6, 2), false, add) == Unknown);
    }

    #[test]
    fn a_register_store_must_miss_the_entire_start_and_not_wrap() {
        let lanes = [(7, 0xc4, 3), (7, 0xe0, 3)];
        assert!(misses_registers(Exact(0x1534), 2, &lanes));
        assert!(misses_registers(Exact(0xfffe), 2, &lanes));
        assert!(!misses_registers(Exact(0xffff), 2, &lanes));
        assert!(!misses_registers(Exact(0xc3), 2, &lanes));
        assert!(!misses_registers(Exact(0xe2), 1, &lanes));
        assert!(!misses_registers(Low(4), 2, &lanes));
        assert!(!misses_registers(Unknown, 2, &lanes));
    }

    #[test]
    fn a_partial_unknown_write_loses_the_start() {
        let mut tmp = Scratch::default();
        tmp.write(0x80, 4, Exact(0x123456)).unwrap();
        let bank = [Unknown; NAMES.len()];
        assert!(tmp.read(&bank, Temp(0x80, 3)) == Exact(0x123456));
        tmp.write(0x82, 1, Unknown).unwrap();
        assert!(tmp.read(&bank, Temp(0x80, 3)) == Unknown);
    }
}
