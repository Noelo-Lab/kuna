//! (kuna `flowgraph`) The control-flow graph a function's flow followed, at
//! the level of its machine instructions.
//!
//! Flow builds p-code basic blocks. A p-code block starts wherever a p-code
//! branch lands, which can be inside one machine instruction: an x86 `REP`
//! prefix loops back to its own instruction, and a conditionally executed ARM
//! instruction skips its own effect. A caller that reads code by its
//! instructions, a disassembly listing or a comparison with another
//! disassembler, needs the blocks the instructions form instead. [`capture`]
//! projects the flow onto its instructions as soon as the p-code blocks are
//! built, from the same `visited` map [`crate::flow::decoded_ranges`] reads, so
//! the graph is the one the function's decompile went on to analyse.
//!
//! - **Instructions.** An instruction is a `visited` step in the entry's space
//!   whose first op is not an artificial halt, as `decoded_ranges` counts one. A
//!   step with delay slots is one instruction here, and its bytes are the
//!   step's.
//! - **Successors.** An instruction's successors are the instructions its
//!   p-code reaches when control leaves it: the next instruction when its p-code
//!   falls off its end, the target of a branch out of it, every case of a jump
//!   table it dispatches through, and itself when a branch returns to its first
//!   op. A branch that lands on an instruction without p-code (a no-op) lands on
//!   that instruction, not on the first one after it that has p-code, which is
//!   where flow attaches the edge.
//! - **Exits.** Control can also leave the function: through a return, a halt
//!   (a call that does not return, the edge of a function flow stopped at), a
//!   decode that failed, or a computed jump flow did not resolve.
//! - **Blocks.** A block starts at the entry, at every instruction with other
//!   than one predecessor, and after every instruction that does more than fall
//!   into the next one. So calls end no block, and an instruction whose p-code
//!   branches only within itself, or only to the next instruction, does not
//!   either.
//! - **Edge kinds** are named only where the p-code proves them: `True` and
//!   `False` for a conditional branch whose two outcomes are the instruction's
//!   only ways out, `Indirect` for a jump-table case, and `Unconditional` for an
//!   instruction's one way out. Any other edge has no kind, such as the two an
//!   x86 `REP` instruction leaves by, both through conditional branches.
//!
//! A flow the projection cannot read as instructions, such as a branch into the
//! middle of another instruction's p-code or an op outside the entry's space,
//! has no graph: [`capture`] answers `None` rather than a partial one.
//!
//! Building the graph costs about one percent of a decompile, so it is built
//! only on a thread whose caller asked for it ([`keep`]).
//!
//! A decompile can fail after its flow, and its `Funcdata` goes with it. Its
//! instructions were decoded all the same, so a driver that reports the failure
//! asks a [`Watch`] for them.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kuna_num::opcodes::OpCode;

use kuna_base::address::Address;

use crate::flow::VisitedMap;
use crate::funcdata::Funcdata;
use crate::op::pcodeop_flags;

/// A function's instruction-level control-flow graph ([`capture`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowGraph {
    /// Every instruction the flow decoded, as `(address, length in bytes)`, in
    /// address order.
    pub instructions: Vec<(u64, u32)>,
    /// The basic blocks, in address order. One starts at the entry; code the
    /// flow reached below the entry, such as a `.cold` part, comes before it.
    pub blocks: Vec<FlowBlock>,
}

/// One basic block of a [`FlowGraph`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowBlock {
    /// Address of the block's first instruction.
    pub start: u64,
    /// The end of its last instruction, exclusive.
    pub end: u64,
    /// Its successors: the start of each block control reaches from its last
    /// instruction, with the edge's kind where the p-code proves one, in
    /// address order.
    pub edges: Vec<(u64, Option<EdgeKind>)>,
    /// How control can leave the function from its last instruction, if it can.
    pub exit: Option<Exit>,
}

/// The kind of a block edge, named only where the p-code proves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EdgeKind {
    /// The taken edge of the conditional branch that ends the block.
    True,
    /// The edge that conditional branch takes when it is not taken.
    False,
    /// The block's one way out: a jump, or falling into the next block.
    Unconditional,
    /// A case of the jump table the block ends by dispatching through.
    Indirect,
}

impl EdgeKind {
    /// The name the result surfaces spell.
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::True => "true",
            EdgeKind::False => "false",
            EdgeKind::Unconditional => "unconditional",
            EdgeKind::Indirect => "indirect",
        }
    }
}

/// How control can leave the function from an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Exit {
    /// A return.
    Return,
    /// A halt: a call that does not return, or the end of a flow stopped at
    /// another function's entry.
    Halt,
    /// Into bytes the flow could not decode.
    Undecoded,
    /// Through a computed jump flow did not resolve, so the graph may miss the
    /// code it reaches.
    Unresolved,
}

impl Exit {
    /// The name the result surfaces spell.
    pub fn as_str(self) -> &'static str {
        match self {
            Exit::Return => "return",
            Exit::Halt => "halt",
            Exit::Undecoded => "undecoded",
            Exit::Unresolved => "unresolved",
        }
    }
}

/// What the live [`Watch`] is after: a function's entry, and the graph of its
/// flow as last followed.
type Watched = (Address, Option<Arc<FlowGraph>>);

thread_local! {
    static KEEP: Cell<bool> = const { Cell::new(false) };
    static WATCHED: RefCell<Option<Watched>> = const { RefCell::new(None) };
}

/// Keep the graph of each flow this thread follows, or stop. A decompile made
/// while nothing is kept has no graph.
pub fn keep(on: bool) {
    KEEP.with(|keep| keep.set(on));
}

/// Whether this thread keeps its flows' graphs.
#[inline]
pub(crate) fn kept() -> bool {
    KEEP.with(Cell::get)
}

/// Keeps the graph of the flow a function's own decompile follows, on this
/// thread and until it is dropped, for a decompile that fails and drops its
/// [`Funcdata`]. One watch is live at a time: a later one replaces it.
#[derive(Debug)]
pub struct Watch(());

impl Watch {
    /// Watches the function at `entry`, whose decompile is about to start.
    pub fn of(entry: Address) -> Self {
        WATCHED.with(|watched| *watched.borrow_mut() = Some((entry, None)));
        Watch(())
    }

    /// The graph of the flow last followed for the function, or `None` when no
    /// flow of it was built, or the last one has no graph.
    pub fn followed(&self) -> Option<Arc<FlowGraph>> {
        WATCHED.with(|watched| watched.borrow().as_ref().and_then(|(_, graph)| graph.clone()))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCHED.with(|watched| *watched.borrow_mut() = None);
    }
}

/// Tells the live [`Watch`] that the function's own decompile at `entry`
/// followed a flow whose graph is `graph`. A decompile that follows it again,
/// after a restart, has the later flow's.
pub(crate) fn note_followed(entry: &Address, graph: Option<&Arc<FlowGraph>>) {
    WATCHED.with(|watched| {
        if let Some((wanted, kept)) = watched.borrow_mut().as_mut() {
            if *wanted == *entry {
                *kept = graph.cloned();
            }
        }
    });
}

impl FlowGraph {
    /// The graph with each address mapped by `at` and each exclusive end by
    /// `end`, as a result converts engine offsets to the units it reports;
    /// lengths stay bytes.
    pub fn mapped(&self, at: impl Fn(u64) -> u64, end: impl Fn(u64) -> u64) -> FlowGraph {
        FlowGraph {
            instructions: self.instructions.iter().map(|&(a, len)| (at(a), len)).collect(),
            blocks: self
                .blocks
                .iter()
                .map(|b| FlowBlock {
                    start: at(b.start),
                    end: end(b.end),
                    edges: b.edges.iter().map(|&(to, kind)| (at(to), kind)).collect(),
                    exit: b.exit,
                })
                .collect(),
        }
    }
}

/// The instruction-level graph of the flow `fd` holds, read with its `visited`
/// map once its p-code blocks are built, or `None` when the flow cannot be read
/// as instructions (module docs).
#[allow(clippy::mutable_key_type)]
pub fn capture(fd: &Funcdata, visited: &VisitedMap) -> Option<FlowGraph> {
    let space = fd.get_address().get_space()?;
    let same_space = |addr: &kuna_base::address::Address| {
        addr.get_space().is_some_and(|at| std::rc::Rc::ptr_eq(at, space))
    };
    // A dispatch that can also return to its caller has a synthetic RETURN one
    // byte past the jump as its table's last address
    // (`FlowInfo::kuna_return_stub`). No instruction is decoded there: its
    // RETURN is the dispatch's own exit, which `owner` gives the jump.
    let stubs: BTreeSet<u64> = (0..fd.num_jump_tables())
        .filter_map(|i| fd.get_jump_table(i).kuna_return_default())
        .filter(|addr| same_space(addr))
        .map(|addr| addr.get_offset())
        .collect();
    let mut steps = BTreeMap::new();
    let mut halts = BTreeSet::new();
    // Each instruction's first op, by the map and not by its start mark: an
    // injection put in place of a first op (`FlowInfo::do_injection`), such as
    // the Cortex-M `isCurrentModePrivileged` fixup, becomes the map's first op
    // and gets no mark.
    let mut firsts = std::collections::HashSet::new();
    for (addr, stat) in visited {
        if !same_space(addr) || stubs.contains(&addr.get_offset()) {
            continue;
        }
        let Some(len) = u32::try_from(stat.size).ok().filter(|&len| len > 0) else {
            continue;
        };
        let first = if stat.seqnum.get_addr().is_invalid() {
            None
        } else {
            let id = fd.obank().find_op(&stat.seqnum)?;
            Some((id, fd.obank().get(id)?))
        };
        if first.is_some_and(|(_, op)| op.get_halt_type() != 0) {
            halts.insert(addr.get_offset());
            continue;
        }
        firsts.extend(first.map(|(id, _)| id));
        steps.insert(addr.get_offset(), Step { len, pcode: first.is_some() });
    }
    let graph = fd.bblocks_ref();
    let count = fd.bblocks_get_size();
    let ids: Vec<_> = (0..count).map(|i| fd.bblocks_get_block(i)).collect();
    let index: std::collections::HashMap<_, usize> =
        ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut blocks = Vec::with_capacity(ids.len());
    for &id in &ids {
        let mut ops = Vec::new();
        for op_id in fd.bb_ops(id) {
            let op = fd.obank().get(op_id)?;
            let at = op.get_addr();
            if !same_space(at) {
                return None;
            }
            let input = |slot| op.get_in(slot).and_then(|vn| fd.vbank().get(vn));
            let code = match op.code() {
                OpCode::CPUI_BRANCH => Code::Branch,
                OpCode::CPUI_CBRANCH => Code::CBranch,
                OpCode::CPUI_BRANCHIND => Code::BranchInd,
                OpCode::CPUI_RETURN => Code::Return,
                OpCode::CPUI_CALLIND => Code::CallInd,
                _ => Code::Other,
            };
            let target = match code {
                Code::Branch | Code::CBranch => input(0)
                    .map(|vn| vn.get_addr())
                    .filter(|addr| same_space(addr))
                    .map(|addr| addr.get_offset()),
                _ => None,
            };
            let cases = match code {
                Code::BranchInd => fd.find_jump_table_index(op_id).map(|i| {
                    let table = fd.get_jump_table(i as kuna_base::types::int4);
                    (0..table.num_entries())
                        .map(|k| table.get_address_by_index(k))
                        .filter(|addr| same_space(addr) && !stubs.contains(&addr.get_offset()))
                        .map(|addr| addr.get_offset())
                        .collect()
                }),
                _ => None,
            };
            let bad_table = code == Code::CallInd
                && fd
                    .get_call_specs_index(op_id)
                    .is_some_and(|i| fd.get_call_specs(i).is_bad_jump_table());
            ops.push(RawOp {
                at: at.get_offset(),
                start: firsts.contains(&op_id),
                code,
                target,
                cases,
                halt: op.get_halt_type(),
                bad_table,
            });
        }
        let block = graph.block(id);
        let out = (0..block.size_out())
            .map(|e| index.get(&block.get_out(e)).copied())
            .collect::<Option<Vec<usize>>>()?;
        blocks.push(RawBlock { ops, out });
    }
    project(&Raw { entry: fd.get_address().get_offset(), steps, halts, blocks })
}

/// One instruction step of the `visited` map.
#[derive(Debug, Clone, Copy)]
struct Step {
    len: u32,
    /// Whether the instruction generated p-code.
    pcode: bool,
}

/// What [`project`] reads of one p-code op.
#[derive(Debug, Clone)]
struct RawOp {
    /// The address of the instruction the op belongs to.
    at: u64,
    /// Whether the op is its instruction's first.
    start: bool,
    code: Code,
    /// A branch's absolute target in the entry's space; `None` for a branch
    /// relative to its own instruction's p-code.
    target: Option<u64>,
    /// A computed jump's jump-table cases, or `None` when flow recovered no
    /// table for it.
    cases: Option<Vec<u64>>,
    /// [`crate::op::PcodeOp::get_halt_type`].
    halt: u32,
    /// A `CALLIND` flow made of a computed jump it could not resolve.
    bad_table: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Code {
    Branch,
    CBranch,
    BranchInd,
    Return,
    CallInd,
    Other,
}

/// One p-code basic block: its ops in order, and the indices of its successor
/// blocks in the order flow wired them (a `CBRANCH`'s fall-through first).
#[derive(Debug, Clone)]
struct RawBlock {
    ops: Vec<RawOp>,
    out: Vec<usize>,
}

/// The flow as [`project`] reads it.
#[derive(Debug, Clone)]
struct Raw {
    entry: u64,
    /// The instructions, by address.
    steps: BTreeMap<u64, Step>,
    /// Addresses `visited` maps to an artificial halt: bytes flow reached but
    /// did not decode.
    halts: BTreeSet<u64>,
    blocks: Vec<RawBlock>,
}

/// How an edge leaves its instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    /// Falling off the end of the instruction's p-code.
    Fall,
    /// A `BRANCH`.
    Branch,
    /// A `CBRANCH`, named by its block and position, taken or not.
    Cond { op: (usize, usize), taken: bool },
    /// A jump-table case.
    Case,
}

/// What leaves one instruction.
#[derive(Debug, Default)]
struct Out {
    /// Each successor instruction with how the edges to it leave.
    succ: BTreeMap<u64, BTreeSet<Origin>>,
    exit: Option<Exit>,
}

impl Out {
    fn exit(&mut self, exit: Exit) {
        // The most informative exit wins: an unresolved jump says the graph may
        // be incomplete, which a plain return does not.
        self.exit = Some(self.exit.map_or(exit, |old| old.max(exit)));
    }
}

/// The instruction-level graph of `raw` (module docs), or `None` when it cannot
/// be read as instructions.
fn project(raw: &Raw) -> Option<FlowGraph> {
    if !raw.steps.contains_key(&raw.entry) {
        return None;
    }
    let ft = |at: u64| raw.steps.get(&at).map(|s| at.wrapping_add(u64::from(s.len)));
    let mut outs: BTreeMap<u64, Out> = raw.steps.keys().map(|&at| (at, Out::default())).collect();
    // The instruction an op belongs to: the step at its address, or the step
    // whose bytes hold it, as a delay slot's op may name its own address.
    let owner = |at: u64| {
        if raw.steps.contains_key(&at) {
            return Some(at);
        }
        let (&start, step) = raw.steps.range(..at).next_back()?;
        (at < start.wrapping_add(u64::from(step.len))).then_some(start)
    };
    // An edge from instruction `from` towards the instruction whose op `to` it
    // lands on, meant for `intended` (the address the branch named, or `from`'s
    // fall-through). Flow lands a branch to a no-op on the first instruction
    // after it with p-code; the edge goes to the no-op instead, and the no-ops
    // fall through to the landing one.
    let edge = |outs: &mut BTreeMap<u64, Out>, from: u64, to: &RawOp, intended: u64, origin: Origin| {
        if raw.halts.contains(&to.at) {
            outs.get_mut(&from)?.exit(Exit::Undecoded);
            return Some(());
        }
        let landing = owner(to.at)?;
        if landing == from && !(to.start && to.at == from) {
            // A branch within the instruction's own p-code.
            return Some(());
        }
        // Flow cuts a fall-through at the next function's entry with a
        // no-return halt at the instruction that reached it, not marked an
        // instruction start (`kuna funcboundflow`). After padding that
        // instruction is a no-op: the edge goes to the no-ops, and the halt
        // gives the last of them its exit.
        let planted = !to.start
            && to.code == Code::Return
            && to.halt != 0
            && raw.steps.get(&landing).is_some_and(|step| !step.pcode);
        if !planted && (!to.start || to.at != landing) {
            return None;
        }
        let target = if landing == from { from } else { intended };
        let mut at = target;
        let mut hops = 0usize;
        while at != landing {
            let step = raw.steps.get(&at)?;
            if step.pcode || hops > raw.steps.len() {
                return None;
            }
            at = at.wrapping_add(u64::from(step.len));
            hops += 1;
        }
        outs.get_mut(&from)?.succ.entry(target).or_default().insert(origin);
        Some(())
    };
    for (b, block) in raw.blocks.iter().enumerate() {
        for (k, op) in block.ops.iter().enumerate() {
            let Some(from) = owner(op.at) else {
                if raw.halts.contains(&op.at) {
                    // A halt flow planted at bytes it could not decode: the
                    // edge into it records the exit.
                    continue;
                }
                return None;
            };
            let fall = ft(from)?;
            {
                let out = outs.get_mut(&from)?;
                let undecoded = pcodeop_flags::missing
                    | pcodeop_flags::badinstruction
                    | pcodeop_flags::unimplemented;
                match op.code {
                    Code::Return if op.halt & undecoded != 0 => out.exit(Exit::Undecoded),
                    Code::Return if op.halt != 0 => out.exit(Exit::Halt),
                    Code::Return => out.exit(Exit::Return),
                    Code::BranchInd if op.cases.as_ref().is_none_or(Vec::is_empty) => {
                        out.exit(Exit::Unresolved)
                    }
                    Code::CallInd if op.bad_table => out.exit(Exit::Unresolved),
                    _ => {}
                }
            }
            if let Some(next) = block.ops.get(k + 1) {
                edge(&mut outs, from, next, fall, Origin::Fall)?;
                continue;
            }
            let first = |i: usize| raw.blocks.get(i).and_then(|block| block.ops.first());
            match op.code {
                Code::CBranch => {
                    let (Some(&not_taken), Some(&taken)) = (block.out.first(), block.out.get(1)) else {
                        return None;
                    };
                    let id = (b, k);
                    if let Some(to) = first(not_taken) {
                        edge(&mut outs, from, to, fall, Origin::Cond { op: id, taken: false })?;
                    }
                    if let Some(to) = first(taken) {
                        let intended = op.target.unwrap_or(fall);
                        edge(&mut outs, from, to, intended, Origin::Cond { op: id, taken: true })?;
                    }
                }
                Code::Branch => {
                    if let Some(to) = block.out.first().and_then(|&i| first(i)) {
                        edge(&mut outs, from, to, op.target.unwrap_or(fall), Origin::Branch)?;
                    }
                }
                Code::BranchInd => {
                    let out = outs.get_mut(&from)?;
                    for &case in op.cases.iter().flatten() {
                        if raw.steps.contains_key(&case) {
                            out.succ.entry(case).or_default().insert(Origin::Case);
                        } else {
                            // A case flow never decoded.
                            out.exit(Exit::Undecoded);
                        }
                    }
                }
                Code::Return => {}
                Code::CallInd | Code::Other => {
                    if let Some(to) = block.out.first().and_then(|&i| first(i)) {
                        edge(&mut outs, from, to, fall, Origin::Fall)?;
                    }
                }
            }
        }
    }
    // An instruction without p-code falls into the next one.
    for (&at, step) in &raw.steps {
        if step.pcode {
            continue;
        }
        let next = at.wrapping_add(u64::from(step.len));
        let out = outs.get_mut(&at)?;
        if out.exit.is_some() {
            // A halt flow planted at this no-op ends it.
        } else if raw.steps.contains_key(&next) {
            out.succ.entry(next).or_default().insert(Origin::Fall);
        } else if raw.halts.contains(&next) {
            out.exit(Exit::Undecoded);
        } else {
            return None;
        }
    }
    let simple = |at: u64| {
        let out = &outs[&at];
        out.exit.is_none() && out.succ.len() == 1 && out.succ.keys().next().copied() == ft(at)
    };
    let mut preds: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (&from, out) in &outs {
        for &to in out.succ.keys() {
            preds.entry(to).or_default().push(from);
        }
    }
    let leader = |at: u64| {
        at == raw.entry
            || match preds.get(&at).map(Vec::as_slice) {
                Some(&[only]) => !simple(only),
                _ => true,
            }
    };
    let mut blocks = Vec::new();
    let mut placed = 0usize;
    for &start in raw.steps.keys().filter(|&&at| leader(at)) {
        let mut last = start;
        placed += 1;
        while simple(last) {
            let next = ft(last)?;
            if leader(next) {
                break;
            }
            last = next;
            placed += 1;
        }
        let out = &outs[&last];
        let edges = if simple(last) {
            vec![(ft(last)?, Some(EdgeKind::Unconditional))]
        } else {
            edge_kinds(out)
        };
        blocks.push(FlowBlock { start, end: ft(last)?, edges, exit: out.exit });
    }
    // Every instruction lies in exactly one block: a non-leader has one simple
    // predecessor, whose block runs on into it.
    if placed != raw.steps.len() {
        return None;
    }
    Some(FlowGraph {
        instructions: raw.steps.iter().map(|(&at, step)| (at, step.len)).collect(),
        blocks,
    })
}

/// The kinds of the edges leaving a block-ending instruction (module docs).
fn edge_kinds(out: &Out) -> Vec<(u64, Option<EdgeKind>)> {
    let conditional = (|| {
        if out.exit.is_some() || out.succ.len() != 2 {
            return None;
        }
        let taken: Vec<_> = out
            .succ
            .iter()
            .filter(|(_, origins)| {
                origins.len() == 1 && matches!(origins.first(), Some(Origin::Cond { taken: true, .. }))
            })
            .collect();
        let [(&to, origins)] = taken.as_slice() else { return None };
        let Some(&Origin::Cond { op, .. }) = origins.first() else { return None };
        let (&other, rest) = out.succ.iter().find(|&(&at, _)| at != to)?;
        rest.iter()
            .all(|o| *o == Origin::Fall || *o == Origin::Cond { op, taken: false })
            .then_some((to, other))
    })();
    out.succ
        .iter()
        .map(|(&to, origins)| {
            let kind = match conditional {
                Some((taken, _)) if to == taken => Some(EdgeKind::True),
                Some(_) => Some(EdgeKind::False),
                None if origins.iter().all(|o| *o == Origin::Case) => Some(EdgeKind::Indirect),
                None if out.exit.is_none() && out.succ.len() == 1 => Some(EdgeKind::Unconditional),
                None => None,
            };
            (to, kind)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(at: u64, start: bool, code: Code) -> RawOp {
        RawOp { at, start, code, target: None, cases: None, halt: 0, bad_table: false }
    }

    fn to(mut op: RawOp, target: u64) -> RawOp {
        op.target = Some(target);
        op
    }

    fn raw(entry: u64, steps: &[(u64, u32, bool)], blocks: Vec<RawBlock>) -> Raw {
        Raw {
            entry,
            steps: steps.iter().map(|&(at, len, pcode)| (at, Step { len, pcode })).collect(),
            halts: BTreeSet::new(),
            blocks,
        }
    }

    fn block(ops: Vec<RawOp>, out: Vec<usize>) -> RawBlock {
        RawBlock { ops, out }
    }

    fn shape(graph: &FlowGraph) -> Vec<(u64, u64, Vec<(u64, Option<&'static str>)>, Option<&'static str>)> {
        graph
            .blocks
            .iter()
            .map(|b| {
                (b.start, b.end, b.edges.iter().map(|&(t, k)| (t, k.map(EdgeKind::as_str))).collect(), b.exit.map(Exit::as_str))
            })
            .collect()
    }

    /// `0x10: cmp; 0x12: jne 0x18; 0x14: mov; 0x16: ret; 0x18: ret`
    #[test]
    fn a_conditional_branch_ends_its_block_with_true_and_false_edges() {
        let graph = project(&raw(
            0x10,
            &[(0x10, 2, true), (0x12, 2, true), (0x14, 2, true), (0x16, 2, true), (0x18, 2, true)],
            vec![
                block(vec![op(0x10, true, Code::Other), to(op(0x12, true, Code::CBranch), 0x18)], vec![1, 2]),
                block(vec![op(0x14, true, Code::Other), op(0x16, true, Code::Return)], vec![]),
                block(vec![op(0x18, true, Code::Return)], vec![]),
            ],
        ))
        .unwrap();
        assert_eq!(
            shape(&graph),
            vec![
                (0x10, 0x14, vec![(0x14, Some("false")), (0x18, Some("true"))], None),
                (0x14, 0x18, vec![], Some("return")),
                (0x18, 0x1a, vec![], Some("return")),
            ]
        );
        assert_eq!(graph.instructions.len(), 5);
    }

    /// `0x10: rep movsb` (p-code: exit to the next instruction when the count
    /// is zero, the move, loop to its own start while it is not), `0x12: ret`.
    #[test]
    fn a_rep_instruction_is_a_block_that_loops_to_itself_with_unnamed_edges() {
        let graph = project(&raw(
            0x10,
            &[(0x10, 2, true), (0x12, 1, true)],
            vec![
                block(vec![to(op(0x10, true, Code::CBranch), 0x12)], vec![1, 2]),
                block(vec![op(0x10, false, Code::Other), to(op(0x10, false, Code::CBranch), 0x10)], vec![2, 0]),
                block(vec![op(0x12, true, Code::Return)], vec![]),
            ],
        ))
        .unwrap();
        assert_eq!(
            shape(&graph),
            vec![(0x10, 0x12, vec![(0x10, None), (0x12, None)], None), (0x12, 0x13, vec![], Some("return"))]
        );
    }

    /// `0x10: cmovne` whose p-code skips its move by branching to the next
    /// instruction: one block.
    #[test]
    fn an_instruction_that_only_branches_to_the_next_one_ends_no_block() {
        let graph = project(&raw(
            0x10,
            &[(0x10, 3, true), (0x13, 1, true)],
            vec![
                block(vec![to(op(0x10, true, Code::CBranch), 0x13)], vec![1, 2]),
                block(vec![op(0x10, false, Code::Other)], vec![2]),
                block(vec![op(0x13, true, Code::Return)], vec![]),
            ],
        ))
        .unwrap();
        assert_eq!(shape(&graph), vec![(0x10, 0x14, vec![], Some("return"))]);
    }

    /// `0x10: jmp 0x13; 0x12: nop` (no p-code) `0x13: nop; 0x14: ret`, where
    /// the jump names the no-op at 0x13 and flow lands it on 0x14.
    #[test]
    fn a_branch_to_a_no_op_lands_on_the_no_op() {
        let graph = project(&raw(
            0x10,
            &[(0x10, 2, true), (0x13, 1, false), (0x14, 1, true)],
            vec![
                block(vec![to(op(0x10, true, Code::Branch), 0x13)], vec![1]),
                block(vec![op(0x14, true, Code::Return)], vec![]),
            ],
        ))
        .unwrap();
        assert_eq!(
            shape(&graph),
            vec![
                (0x10, 0x12, vec![(0x13, Some("unconditional"))], None),
                (0x13, 0x15, vec![], Some("return")),
            ]
        );
    }

    /// A jump table with two cases, one unresolved computed jump, and a call
    /// flow knows does not return.
    #[test]
    fn exits_and_cases_are_kept_apart() {
        let mut dispatch = op(0x10, true, Code::BranchInd);
        dispatch.cases = Some(vec![0x20, 0x30, 0x20]);
        let mut noreturn = op(0x20, false, Code::Return);
        noreturn.halt = pcodeop_flags::noreturn;
        let graph = project(&raw(
            0x10,
            &[(0x10, 2, true), (0x20, 5, true), (0x30, 2, true)],
            vec![
                block(vec![dispatch], vec![1, 2]),
                block(vec![op(0x20, true, Code::Other), noreturn], vec![]),
                block(vec![op(0x30, true, Code::BranchInd)], vec![]),
            ],
        ))
        .unwrap();
        assert_eq!(
            shape(&graph),
            vec![
                (0x10, 0x12, vec![(0x20, Some("indirect")), (0x30, Some("indirect"))], None),
                (0x20, 0x25, vec![], Some("halt")),
                (0x30, 0x32, vec![], Some("unresolved")),
            ]
        );
    }

    /// A branch into the middle of another instruction's p-code has no
    /// instruction-level reading.
    #[test]
    fn a_branch_into_another_instructions_p_code_refuses_the_graph() {
        assert_eq!(
            project(&raw(
                0x10,
                &[(0x10, 2, true), (0x12, 2, true)],
                vec![
                    block(vec![to(op(0x10, true, Code::Branch), 0x12)], vec![1]),
                    block(vec![op(0x12, false, Code::Return)], vec![]),
                ],
            )),
            None
        );
    }

    /// A loop back to the entry keeps the entry a block start, and the block
    /// before a branch target ends with an unconditional fall into it.
    #[test]
    fn a_branch_target_splits_the_fall_through_before_it() {
        let graph = project(&raw(
            0x10,
            &[(0x10, 1, true), (0x11, 1, true), (0x12, 2, true), (0x14, 1, true)],
            vec![
                block(vec![op(0x10, true, Code::Other)], vec![1]),
                block(vec![op(0x11, true, Code::Other), to(op(0x12, true, Code::CBranch), 0x11)], vec![2, 1]),
                block(vec![op(0x14, true, Code::Return)], vec![]),
            ],
        ))
        .unwrap();
        assert_eq!(
            shape(&graph),
            vec![
                (0x10, 0x11, vec![(0x11, Some("unconditional"))], None),
                (0x11, 0x14, vec![(0x11, Some("true")), (0x14, Some("false"))], None),
                (0x14, 0x15, vec![], Some("return")),
            ]
        );
    }
}
