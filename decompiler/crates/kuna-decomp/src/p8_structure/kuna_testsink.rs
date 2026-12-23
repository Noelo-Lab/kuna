//! Run a loop latch's statements ahead of the exit test in front of them
//! (`option testsink`).
//!
//! An optimizing compiler often schedules a bottom-tested loop's exit test before
//! the latch's own work: the block that ends in the test `T` branches out of the
//! loop to `E` or into a latch block `L` that only computes the next iteration's
//! values and jumps back to the header `H`.  Register allocation does the same
//! when the next value of a variable is computed early and copied into place on
//! the back edge.  The structurer then has no bottom test to put in a `do-while`
//! and prints `while( true ) { B; if (C) break; S; }`.
//!
//! [`ActionTestSink`] runs after variable merging, when the latch's statements
//! (its operations and the COPYs the merge put on the back edge) are final, and
//! moves every statement of `L` to the end of `T`, ahead of the branch.  `L` is
//! then empty and [`ActionLateDoNothing`](crate::coreaction_early::ActionLateDoNothing)
//! removes it, so the loop prints `do { B; S; } while (!C);`.  The move is exact:
//! - each moved operation writes a register-held variable, has no other effect and
//!   cannot fault: no load, store, call, user op or division by a non-constant,
//!   and its memory inputs are global variables inside the image;
//! - no moved variable is read on the exit path before it is written again, and
//!   the exit path does not come back to `T` (an inner loop's back edge), so
//!   only the loop path sees the new values, as before, in the same order;
//! - the test reads none of the variables the latch writes, except where the test
//!   reads the very value a latch COPY stores (`if (n <= i + 1) break; i = i + 1;`),
//!   and then it reads the variable the COPY wrote instead (`while (i < n)`);
//! - a test that calls or stores is passed over when a moved statement reads
//!   memory.
//!
//! A loop whose header also exits, or whose header is the test and prints nothing
//! else, is a top-tested `while` and keeps its latch statements; so does every
//! unoptimized function.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, HighVariableId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// \brief Move a loop latch's statements ahead of the exit test that precedes them.
pub struct ActionTestSink {
    base: ActionBase,
}

impl ActionTestSink {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionTestSink { base: ActionBase::new(0, "testsink", g) })
    }
}

impl Action for ActionTestSink {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionTestSink { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().test_sink || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data) {
            return 0;
        }
        let blocks: Vec<BlockId> = (0..data.bblocks_get_size()).map(|i| data.bblocks_get_block(i)).collect();
        let mut sections = Sections::default();
        for l in blocks {
            if let Ok(plan) = plan(data, l, &mut sections) {
                execute(data, &plan);
                self.base.count += 1;
            }
        }
        0
    }
}

/// One accepted move.
struct Plan {
    t: BlockId,
    l: BlockId,
    moved: Vec<OpId>,
    /// `(op, slot, vn)`: the test's op reads `vn` at `slot` instead.
    subst: Vec<(OpId, i32, VarnodeId)>,
}

type Verdict<T> = Result<T, &'static str>;

/// The image's sections, read once per function on first use.
#[derive(Default)]
struct Sections {
    ranges: Option<Vec<(u64, u64)>>,
}

impl Sections {
    /// Whether `[off, off + size)` lies in one allocated section of the load image.
    fn hold(&mut self, data: &Funcdata, off: u64, size: u64) -> bool {
        let ranges = self.ranges.get_or_insert_with(|| {
            let mut out = Vec::new();
            let Some(loader) = data.get_arch().loader.as_ref() else { return out };
            let Ok(loader) = loader.try_borrow() else { return out };
            loader.open_section_info();
            loop {
                let mut s = kuna_sleigh::loadimage::LoadImageSection::default();
                let more = loader.get_next_section(&mut s);
                if s.size > 0 && s.flags & kuna_sleigh::loadimage::section_flags::UNALLOC == 0 {
                    out.push((s.address.get_offset(), s.size));
                }
                if !more {
                    break;
                }
            }
            loader.close_section_info();
            out
        });
        ranges.iter().any(|&(start, len)| off.wrapping_sub(start) < len && off.wrapping_sub(start) + size <= len)
    }
}

fn code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).unwrap().code()
}

fn out(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    data.obank().get(op).unwrap().get_out()
}

fn inputs(data: &Funcdata, op: OpId) -> Vec<VarnodeId> {
    let p = data.obank().get(op).unwrap();
    (0..p.num_input()).filter_map(|s| p.get_in(s)).collect()
}

fn high(data: &Funcdata, vn: VarnodeId) -> Option<HighVariableId> {
    data.vbank().get(vn).unwrap().get_high()
}

fn implied(data: &Funcdata, vn: VarnodeId) -> bool {
    let v = data.vbank().get(vn).unwrap();
    v.is_implied() && v.get_def().is_some()
}

fn order(data: &Funcdata, op: OpId) -> u32 {
    data.obank().get(op).unwrap().get_seq_num().get_order()
}

fn parent(data: &Funcdata, op: OpId) -> BlockId {
    data.obank().get(op).unwrap().get_parent().unwrap()
}

/// Ops with an effect beyond their output.
fn effectful(c: OpCode) -> bool {
    matches!(
        c,
        OpCode::CPUI_STORE
            | OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_NEW
            | OpCode::CPUI_BRANCH
            | OpCode::CPUI_CBRANCH
            | OpCode::CPUI_BRANCHIND
            | OpCode::CPUI_RETURN
    )
}

/// A value held in memory (a global or an address-taken local).
fn in_memory(data: &Funcdata, vn: VarnodeId) -> bool {
    let v = data.vbank().get(vn).unwrap();
    !v.is_constant() && (v.is_persist() || v.is_addr_tied())
}

/// An op that writes only a register-held variable, has no other effect and cannot
/// fault: no load, no division by a non-constant, and memory inputs only from
/// global variables inside the image (or address-taken locals in the frame).
fn movable(data: &Funcdata, op: OpId, sections: &mut Sections) -> Verdict<()> {
    let c = code(data, op);
    if effectful(c)
        || matches!(
            c,
            OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_LOAD
                | OpCode::CPUI_CPOOLREF
                | OpCode::CPUI_SEGMENTOP
        )
    {
        return Err("op kind");
    }
    let ins = inputs(data, op);
    if matches!(c, OpCode::CPUI_INT_DIV | OpCode::CPUI_INT_SDIV | OpCode::CPUI_INT_REM | OpCode::CPUI_INT_SREM) {
        let d = data.vbank().get(ins[1]).unwrap();
        if !d.is_constant() || d.get_offset() == 0 {
            return Err("division");
        }
    }
    let o = out(data, op).ok_or("no output")?;
    let ov = data.vbank().get(o).unwrap();
    let space = ov.get_space();
    let reg_or_temp = space.get_type() == spacetype::IPTR_INTERNAL
        || (space.get_type() == spacetype::IPTR_PROCESSOR && space.get_name() == "register");
    if !reg_or_temp || ov.is_addr_tied() || ov.is_persist() || ov.is_volatile() || ov.get_high().is_none() {
        return Err("output storage");
    }
    for v in ins {
        let vn = data.vbank().get(v).unwrap();
        if vn.is_constant() {
            continue;
        }
        if vn.is_free() || vn.is_volatile() {
            return Err("input storage");
        }
        let space = vn.get_space();
        if space.get_type() == spacetype::IPTR_PROCESSOR
            && space.get_name() != "register"
            && !sections.hold(data, vn.get_offset(), vn.get_size() as u64)
        {
            return Err("memory outside the image");
        }
    }
    Ok(())
}

/// Whether evaluating the statement `op` prints reads memory: a memory-held input,
/// or a load in an expression it prints inline.
fn reads_memory(data: &Funcdata, op: OpId, depth: u32) -> bool {
    if depth > 64 || code(data, op) == OpCode::CPUI_LOAD {
        return true;
    }
    inputs(data, op).into_iter().any(|v| {
        in_memory(data, v) || (implied(data, v) && reads_memory(data, data.vbank().get(v).unwrap().get_def().unwrap(), depth + 1))
    })
}

/// Whether the expression `vn` prints as reads one of `xs`.
fn touches(data: &Funcdata, vn: VarnodeId, xs: &BTreeSet<HighVariableId>, depth: u32) -> bool {
    if depth > 64 {
        return true;
    }
    let v = data.vbank().get(vn).unwrap();
    if v.is_constant() {
        return false;
    }
    if high(data, vn).is_some_and(|h| xs.contains(&h)) {
        return true;
    }
    implied(data, vn)
        && inputs(data, v.get_def().unwrap()).into_iter().any(|i| touches(data, i, xs, depth + 1))
}

/// The test's expression tree: every read of a moved variable must be replaceable
/// by the variable a later-unwritten moved COPY stores the same value in.
struct TreeWalk<'a> {
    data: &'a Funcdata,
    moved: &'a [OpId],
    xs: &'a BTreeSet<HighVariableId>,
    subst: Vec<(OpId, i32, VarnodeId)>,
    effects: bool,
}

impl TreeWalk<'_> {
    fn walk(&mut self, reader: OpId, slot: i32, vn: VarnodeId, sole: bool, depth: u32) -> Verdict<()> {
        let data = self.data;
        if depth > 64 {
            return Err("deep test");
        }
        if data.vbank().get(vn).unwrap().is_constant() {
            return Ok(());
        }
        if touches(data, vn, self.xs, 0) {
            let copy = self.moved.iter().position(|&m| {
                code(data, m) == OpCode::CPUI_COPY && data.obank().get(m).unwrap().get_in(0) == Some(vn)
            });
            if let (Some(k), true) = (copy, sole) {
                let xc = out(data, self.moved[k]).unwrap();
                let hx = high(data, xc);
                let rewritten = self.moved[k + 1..].iter().any(|&m| high(data, out(data, m).unwrap()) == hx);
                if !rewritten && !data.vbank().get(xc).unwrap().is_implied() {
                    self.subst.push((reader, slot, xc));
                    return Ok(());
                }
            }
            if high(data, vn).is_some_and(|h| self.xs.contains(&h)) {
                return Err("test reads a moved variable");
            }
        }
        if implied(data, vn) {
            let def = data.vbank().get(vn).unwrap().get_def().unwrap();
            if effectful(code(data, def)) {
                self.effects = true;
            }
            let lone = data.vbank().get(vn).unwrap().descend_iter().count() == 1;
            let n = data.obank().get(def).unwrap().num_input();
            for s in 0..n {
                let i = data.obank().get(def).unwrap().get_in(s).unwrap();
                self.walk(def, s, i, sole && lone, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn plan(data: &Funcdata, l: BlockId, sections: &mut Sections) -> Verdict<Plan> {
    let g = data.bblocks_ref();
    let lb = g.block(l);
    if lb.size_in() != 1 || lb.size_out() != 1 || !lb.is_back_edge_out(0) || lb.is_irreducible_out(0) {
        return Err("not a latch");
    }
    let (t, h) = (lb.get_in(0), lb.get_out(0));
    if t == l || h == l {
        return Err("self loop");
    }
    let tb = g.block(t);
    if tb.size_out() != 2 {
        return Err("test arity");
    }
    let e = if tb.get_out(0) == l { tb.get_out(1) } else { tb.get_out(0) };
    if e == l || e == h || e == t {
        return Err("exit shape");
    }
    if (t != h && exits_at_header(data, h, l)) || (t == h && !prints_statement(data, t)) {
        return Err("top-tested loop");
    }
    let cbr = data.bb_op_tail(t).ok_or("empty test block")?;
    if code(data, cbr) != OpCode::CPUI_CBRANCH {
        return Err("no cbranch");
    }
    let ops = data.bb_ops(l);
    let mut moved = Vec::new();
    for (i, &op) in ops.iter().enumerate() {
        if i + 1 == ops.len() && code(data, op) == OpCode::CPUI_BRANCH {
            continue;
        }
        movable(data, op, sections)?;
        moved.push(op);
    }
    if moved.is_empty() {
        return Err("empty latch");
    }
    if !data.bb_unblocked_multi(l, 0) {
        return Err("blocked multi");
    }
    let xs: BTreeSet<HighVariableId> = moved.iter().filter_map(|&m| high(data, out(data, m).unwrap())).collect();

    // The test, evaluated after the moved statements.
    let cond = data.obank().get(cbr).unwrap().get_in(1).ok_or("no condition")?;
    let mut tw = TreeWalk { data, moved: &moved, xs: &xs, subst: Vec::new(), effects: false };
    tw.walk(cbr, 1, cond, true, 0)?;
    if tw.effects && moved.iter().any(|&m| reads_memory(data, m, 0)) {
        return Err("test has effects");
    }
    let subst = tw.subst;

    // No moved variable may be read on the exit path before it is written again.
    let moved_set: BTreeSet<OpId> = moved.iter().copied().collect();
    for &x in &xs {
        exit_dead(data, x, t, l, e, cbr, &moved_set)?;
    }
    Ok(Plan { t, l, moved, subst })
}

/// Whether header `h` of the loop closed by latch `l` also leaves the loop: the
/// loop then prints as `while (c) { ...; if (C) break; S; }`, which keeps its
/// latch statements behind the second exit.
fn exits_at_header(data: &Funcdata, h: BlockId, l: BlockId) -> bool {
    let g = data.bblocks_ref();
    let mut body: BTreeSet<BlockId> = BTreeSet::from([h]);
    let mut work = vec![l];
    while let Some(b) = work.pop() {
        if body.insert(b) {
            let blk = g.block(b);
            work.extend((0..blk.size_in()).map(|i| blk.get_in(i)));
        }
    }
    let hb = g.block(h);
    hb.size_out() == 2 && (0..2).any(|i| !body.contains(&hb.get_out(i)))
}

/// Whether block `b` prints a statement besides its branch: a header that only
/// tests is the `while (c)` of a loop whose whole body is the latch.
fn prints_statement(data: &Funcdata, b: BlockId) -> bool {
    data.bb_ops(b).into_iter().any(|op| {
        let p = data.obank().get(op).unwrap();
        if p.not_printed() || p.is_branch() {
            return false;
        }
        match p.get_out() {
            Some(o) => !data.vbank().get(o).unwrap().is_implied(),
            None => true,
        }
    })
}

/// Collect where the reads of `vn` happen in the printed program: at the op that
/// reads it, or, for an expression printed inline, where that expression is read.
fn read_sites(data: &Funcdata, vn: VarnodeId, out: &mut Vec<(OpId, VarnodeId)>, depth: u32) -> Verdict<()> {
    if depth > 64 {
        return Err("deep reads");
    }
    for r in data.vbank().get(vn).unwrap().descend_iter() {
        match data.obank().get(r).unwrap().get_out() {
            Some(o) if implied(data, o) && code(data, r) != OpCode::CPUI_MULTIEQUAL => read_sites(data, o, out, depth + 1)?,
            _ => out.push((r, vn)),
        }
    }
    Ok(())
}

/// Whether high `x`, written at the end of `t` once the latch `l` moves there, is
/// dead on the exit edge `t -> e`.
fn exit_dead(
    data: &Funcdata,
    x: HighVariableId,
    t: BlockId,
    l: BlockId,
    e: BlockId,
    cbr: OpId,
    moved: &BTreeSet<OpId>,
) -> Verdict<()> {
    let hv = data.high_bank().get(x).ok_or("no high")?;
    let members: Vec<VarnodeId> = (0..hv.num_instances()).map(|i| hv.get_instance(i)).collect();
    let mut first_read: BTreeMap<BlockId, u32> = BTreeMap::new();
    let mut first_def: BTreeMap<BlockId, u32> = BTreeMap::new();
    let mut phi_preds: BTreeSet<BlockId> = BTreeSet::new();
    first_def.insert(t, order(data, cbr));
    // A temporary the moved statements write before they read it, and nothing
    // else reads or writes, cannot be seen from the exit path.
    let mut internal = true;
    for &m in &members {
        let def = data.vbank().get(m).unwrap().get_def();
        if !def.is_some_and(|d| moved.contains(&d)) {
            internal = false;
        }
        if let Some(d) = def {
            if !moved.contains(&d) {
                let b = parent(data, d);
                let o = order(data, d);
                first_def.entry(b).and_modify(|v| *v = (*v).min(o)).or_insert(o);
            }
        }
        let mut sites = Vec::new();
        read_sites(data, m, &mut sites, 0)?;
        for (r, v) in sites {
            if moved.contains(&r) {
                continue;
            }
            internal = false;
            if r == cbr {
                continue;
            }
            let b = parent(data, r);
            if code(data, r) == OpCode::CPUI_MULTIEQUAL {
                let p = data.obank().get(r).unwrap();
                for s in 0..p.num_input() {
                    if p.get_in(s) == Some(v) {
                        let pred = data.bblocks_ref().block(b).get_in(s);
                        if pred != l {
                            phi_preds.insert(pred);
                        }
                    }
                }
            } else {
                let o = order(data, r);
                first_read.entry(b).and_modify(|v| *v = (*v).min(o)).or_insert(o);
            }
        }
    }
    if internal {
        return Ok(());
    }
    if phi_preds.contains(&t) {
        return Err("read at the exit edge");
    }
    let mut seen: BTreeSet<BlockId> = BTreeSet::new();
    let mut queue: VecDeque<BlockId> = VecDeque::from([e]);
    while let Some(b) = queue.pop_front() {
        if !seen.insert(b) {
            continue;
        }
        // Back at the test before a write: the moved statements run again and
        // read what they wrote (the exit edge is an inner loop's back edge).
        if b == t || b == l {
            return Err("exit path reaches the test");
        }
        let r = first_read.get(&b);
        let d = first_def.get(&b);
        if let Some(r) = r {
            // An op reads its inputs before it writes: an INDIRECT or `x = x + 1`
            // that defines the variable also reads it.
            if d.is_none_or(|d| r <= d) {
                return Err("read on the exit path");
            }
        }
        if d.is_some() {
            continue;
        }
        if phi_preds.contains(&b) {
            return Err("read on the exit path");
        }
        let blk = data.bblocks_ref().block(b);
        for i in 0..blk.size_out() {
            queue.push_back(blk.get_out(i));
        }
    }
    Ok(())
}

fn execute(data: &mut Funcdata, plan: &Plan) {
    for &op in &plan.moved {
        data.op_uninsert(op);
        data.op_insert_end(op, plan.t);
    }
    for &(op, slot, vn) in &plan.subst {
        data.op_set_input(op, vn, slot).expect("testsink: opSetInput");
    }
    let mut touched: Vec<VarnodeId> = Vec::new();
    for &op in &plan.moved {
        touched.extend(out(data, op));
        touched.extend(inputs(data, op));
    }
    touched.extend(plan.subst.iter().map(|&(_, _, v)| v));
    for v in touched {
        if let Some(vn) = data.vbank_mut().get_mut(v) {
            vn.mark_cover_dirty();
        }
    }
    data.bblocks_mut().block_mut(plan.l).set_delayed_donothing();
}
