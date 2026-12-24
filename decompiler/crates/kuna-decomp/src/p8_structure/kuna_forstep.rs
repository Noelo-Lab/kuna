//! A top-tested loop's induction step as a `for` update (`option forstep`).
//!
//! An optimizing compiler schedules a loop's step `v += k` wherever its register is free,
//! often ahead of the rest of the body, so a loop the source wrote `for (v = a; c; v += k)
//! { A; B; }` prints `while (c) { A; v += k; B; }`.  For a `BlockDoWhile` that `looptest`
//! prints with its test at the top, this module finds the statement that computes the
//! value a header MULTIEQUAL carries into the next iteration and prints it as the `for`
//! update, when running it at the end of every iteration instead computes the same thing:
//!
//! * the step is a pure arithmetic statement `v = v op x` (no load, call or division)
//!   that reads the carried variable itself, whose other operands are constants or
//!   register variables, and whose block runs once per iteration (no inner loop around it);
//! * on every path from the step to the latch nothing reads `v` except the loop test,
//!   nothing writes `v` or an operand of the step, and nothing leaves the loop except the
//!   latch's own exit edge, so the step's value is only ever seen by the test and the
//!   next iteration.
//!
//! `while (c) { A; s; B; }` then runs `A; B; s; c` per iteration in the order that
//! matters: `B` never sees `s`'s result and `s` never sees `B`'s, and a `continue` (a jump
//! to the latch) comes after `s` on every path, so it runs the update exactly once.  The
//! statement assigning the entry value prints as the initializer when it is the last
//! statement in front of the loop, or a register assignment the rest of its block neither
//! reads nor changes.
//!
//! `wide` also takes three shapes: the rest of the body reads the stepped value (those
//! reads print the step's expression, which has that value while the variable still holds
//! the old one); the step computes the next value into a temporary that only a later copy
//! and the loop test read (`t = v + 1; ...; v = t;`); and an exit after the step that
//! nothing reachable from it can tell from an unstepped one.  The plan is print-only
//! (spec chapter 08, `forstep`).

use std::collections::BTreeSet;

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::block::BlockType;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::prettyprint::{Emit, MarkupRef, SyntaxHighlight};
use crate::printc::{op_key, tokens, PrintC};
use crate::printlanguage::modifiers;

/// The `forstep` option value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForStep {
    /// Print every top-tested loop as `while`.
    Off,
    /// Print `for` when the step has statements after it.
    Mid,
    /// `Mid`, and also when the rest of the body reads the stepped value, the step
    /// computes it into a temporary first, or an exit that never reads the variable
    /// follows the step.
    Wide,
    /// `Wide`, and also when the step is already the body's last statement.
    On,
}

impl ForStep {
    /// The option token.
    pub fn as_str(self) -> &'static str {
        match self {
            ForStep::Off => "off",
            ForStep::Mid => "mid",
            ForStep::Wide => "wide",
            ForStep::On => "on",
        }
    }
}

/// Parse `off|mid|wide|on`.
pub fn parse_for_step(value: &str) -> KunaResult<(ForStep, String)> {
    let mode = match value {
        "off" => ForStep::Off,
        "mid" => ForStep::Mid,
        "wide" => ForStep::Wide,
        "on" => ForStep::On,
        other => return Err(KunaError::parse(format!("Unknown forstep value: {other} (expected off|mid|wide|on)"))),
    };
    Ok((mode, format!("For-loop step printing set to {value}")))
}

/// The `for` header parts of one loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// The update statement.
    pub step: OpId,
    /// The initializer statement, when it prints right in front of the loop.
    pub init: Option<OpId>,
    /// The stepped value and the step, when the rest of the body reads that value:
    /// those reads print the step's expression over the variable before the step.
    pub inline: Option<(VarnodeId, OpId)>,
    /// The copy `v = t` that carries the step's value `t` into the variable, when the
    /// step computes the next value into a temporary first.
    pub copy: Option<OpId>,
}

/// The loop's `for` header parts, for a `BlockDoWhile` `dw` printed top-tested.
pub fn plan(fd: &Funcdata, dw: BlockId, mode: ForStep) -> Option<Step> {
    if mode == ForStep::Off {
        return None;
    }
    let f = Frame::find(fd, dw)?;
    let hb = fd.bblocks_ref().block(f.header);
    let latch_slot = (0..hb.size_in()).find(|&i| hb.get_in(i) == f.latch)?;
    let entry_slot = (0..hb.size_in()).find(|&i| hb.get_in(i) != f.latch)?;
    let mut op = fd.bb_op_head(f.header);
    while let Some(o) = op {
        op = fd.bb_op_next(o);
        let Some(p) = fd.obank().get(o) else { continue };
        if p.code() != OpCode::CPUI_MULTIEQUAL {
            continue;
        }
        let (Some(lv), Some(ev), Some(out)) = (p.get_in(latch_slot), p.get_in(entry_slot), p.get_out()) else {
            continue;
        };
        // The refusal reason is for a reader of the code; the loop simply prints `while`.
        if let Ok((step, copy, reads)) = f.step(o, lv, out, mode) {
            return Some(Step { step, init: f.init(ev, out), inline: reads.then_some((lv, step)), copy });
        }
    }
    None
}

/// The temporaries of `steps` whose only varnode is the one the step defines: with the
/// step and its copy printed in the `for` header, nothing reads or writes them.
pub fn dead_temps<'a>(fd: &Funcdata, steps: impl Iterator<Item = &'a Step>) -> Vec<crate::context::HighVariableId> {
    steps
        .filter(|st| st.copy.is_some())
        .filter_map(|st| fd.obank().get(st.step)?.get_out())
        .filter_map(|t| fd.vbank().get(t)?.get_high())
        .filter(|&h| fd.high_bank().get(h).is_some_and(|hv| hv.num_instances() == 1))
        .collect()
}

/// A `BlockDoWhile` read back to its basic blocks.
struct Frame<'a> {
    fd: &'a Funcdata,
    dw: BlockId,
    body: BTreeSet<BlockId>,
    header: BlockId,
    latch: BlockId,
    cbranch: OpId,
    exit: BlockId,
    entry: BlockId,
    /// The ops whose values print inside the loop test.
    cond: BTreeSet<OpId>,
}

impl<'a> Frame<'a> {
    fn find(fd: &'a Funcdata, dw: BlockId) -> Option<Frame<'a>> {
        let sb = fd.sblocks_ref();
        let mut latch_leaf = sb.block(dw).get_block(0);
        while sb.block(latch_leaf).get_type() == BlockType::Ls && sb.block(latch_leaf).get_size() > 0 {
            let b = sb.block(latch_leaf);
            latch_leaf = b.get_block(b.get_size() - 1);
        }
        let header = sb.block(sb.get_front_leaf(dw)?).get_copy()?;
        let latch = sb.block(latch_leaf).get_copy()?;
        let cbranch = fd.bb_op_tail(latch)?;
        if fd.obank().get(cbranch)?.code() != OpCode::CPUI_CBRANCH {
            return None;
        }
        let mut body = BTreeSet::new();
        let mut stack = vec![dw];
        while let Some(id) = stack.pop() {
            let b = sb.block(id);
            if let Some(bb) = b.get_copy().filter(|_| b.get_type() == BlockType::Copy) {
                body.insert(bb);
            }
            stack.extend(b.get_list().iter().copied());
        }
        let bb = fd.bblocks_ref();
        let lb = bb.block(latch);
        if lb.size_out() != 2 {
            return None;
        }
        let exit = (0..2).map(|i| lb.get_out(i)).find(|&t| t != header)?;
        if body.contains(&exit) || (0..2).filter(|&i| lb.get_out(i) == header).count() != 1 {
            return None;
        }
        let hb = bb.block(header);
        let ins: Vec<BlockId> = (0..hb.size_in()).map(|i| hb.get_in(i)).collect();
        let outside: Vec<BlockId> = ins.iter().copied().filter(|p| !body.contains(p)).collect();
        if ins.len() != 2 || outside.len() != 1 || !ins.contains(&latch) {
            return None;
        }
        let mut f = Frame { fd, dw, body, header, latch, cbranch, exit, entry: outside[0], cond: BTreeSet::new() };
        f.cond = f.cond_ops();
        Some(f)
    }

    /// The op defining `lv`, the value MULTIEQUAL `phi` (output `out`) carries in from the
    /// latch, when it prints as the loop's update.
    fn step(&self, phi: OpId, lv: VarnodeId, out: VarnodeId, mode: ForStep) -> Result<(OpId, Option<OpId>, bool), &'static str> {
        let wide = matches!(mode, ForStep::Wide | ForStep::On);
        let mut reads_new = false;
        let fd = self.fd;
        let high = fd.vbank().get(out).and_then(|v| v.get_high()).ok_or("no high")?;
        let lvv = fd.vbank().get(lv).ok_or("stale")?;
        let at = lvv.get_def().ok_or("stale")?;
        let temp = if wide { self.temp_step(at, high) } else { None };
        let temp_high = temp
            .and_then(|_| fd.obank().get(at))
            .and_then(|p| p.get_in(0))
            .and_then(|t| fd.vbank().get(t))
            .and_then(|t| t.get_high());
        // The loop test reads the stepped variable (or the temporary carrying its next value).
        let cond = &self.cond;
        let tested = cond.iter().filter_map(|&o| fd.obank().get(o)).any(|p| {
            (0..p.num_input()).any(|i| {
                p.get_in(i)
                    .and_then(|x| fd.vbank().get(x))
                    .is_some_and(|x| x.get_high() == Some(high) || (temp_high.is_some() && x.get_high() == temp_high))
            })
        });
        if !tested {
            return Err("untested");
        }
        if lvv.get_high() != Some(high) || !lvv.is_written() {
            return Err("latch other high");
        }
        if !lvv.is_explicit() || memory(fd, lv) || memory(fd, out) {
            return Err("latch value");
        }
        // The op that changes the variable: the step itself, or the copy of a
        // temporary the step computed earlier (`t = v + 1; ...; v = t;`).
        let (s, copy) = match temp {
            Some(st) => (st, Some(at)),
            None => (at, None),
        };
        let sp = fd.obank().get(s).ok_or("stale")?;
        let sblk = sp.get_parent().ok_or("stale")?;
        if !self.body.contains(&sblk) || !step_code(sp.code()) || !printed(fd, s) {
            return Err("step op");
        }
        let ablk = fd.obank().get(at).and_then(|p| p.get_parent()).ok_or("stale")?;
        if !self.body.contains(&ablk) || !printed(fd, at) {
            return Err("step op");
        }
        // The step reads the carried variable itself; every other operand is a constant
        // or a register variable the rest of the iteration cannot change.
        let mut reads_out = false;
        let mut operand_highs = Vec::new();
        for i in 0..sp.num_input() {
            let x = sp.get_in(i).ok_or("stale")?;
            if x == out {
                reads_out = true;
                continue;
            }
            let xv = fd.vbank().get(x).ok_or("stale")?;
            if xv.is_constant() {
                continue;
            }
            if memory(fd, x) || (xv.is_written() && !xv.is_explicit()) {
                return Err("operand");
            }
            operand_highs.push(xv.get_high().ok_or("operand")?);
        }
        if !reads_out || operand_highs.contains(&high) {
            return Err("not a step");
        }
        if !self.once_per_iteration(sblk) || !self.once_per_iteration(ablk) {
            return Err("inner loop");
        }
        // Between a temporary step and its copy nothing changes the variable or an
        // operand, so the update at the end of the iteration computes the same value.
        let mut follows = false;
        if copy.is_some() {
            for o in self.between(s, at) {
                let p = fd.obank().get(o).ok_or("stale")?;
                if p.get_out().and_then(|v| fd.vbank().get(v)).and_then(|v| v.get_high()).is_some_and(|h| {
                    h == high || operand_highs.contains(&h)
                }) {
                    return Err("written between");
                }
                if printed(fd, o) && fd.obank().get(o).is_some_and(|p| p.code() != OpCode::CPUI_CBRANCH) {
                    follows = true;
                }
            }
        }
        // Every reader of the step's value: the header MULTIEQUAL, the loop test, or code
        // after the loop (reached through the latch's exit, where the update has run).
        for d in lvv.descend_iter() {
            let dp = fd.obank().get(d).ok_or("stale")?;
            let in_body = dp.get_parent().is_some_and(|b| self.body.contains(&b));
            if d != phi && in_body && !cond.contains(&d) {
                if !wide || matches!(dp.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT) {
                    return Err("value read");
                }
                reads_new = true;
            }
        }
        // The rest of the iteration after the step.
        let region = self.region(ablk, wide.then_some(high)).ok_or("exit after")?;
        let mut after = false;
        for &b in &region {
            let mut op = fd.bb_op_head(b);
            while let Some(o) = op {
                op = fd.bb_op_next(o);
                if b == ablk && !after {
                    after = o == at;
                    continue;
                }
                let p = fd.obank().get(o).ok_or("stale")?;
                if p.get_out().and_then(|v| fd.vbank().get(v)).and_then(|v| v.get_high()).is_some_and(|h| {
                    h == high || operand_highs.contains(&h)
                }) {
                    return Err("written after");
                }
                for i in 0..p.num_input() {
                    let x = p.get_in(i).ok_or("stale")?;
                    if fd.vbank().get(x).ok_or("stale")?.get_high() == Some(high) && !(x == lv && (cond.contains(&o) || wide)) {
                        return Err("read after");
                    }
                }
                if o != self.cbranch && printed(fd, o) {
                    follows = true;
                }
            }
        }
        if follows || mode == ForStep::On { Ok((s, copy, reads_new)) } else { Err("last") }
    }

    /// The step computing the temporary `t` that COPY `at` moves into the variable
    /// `high`, when `t` is a register value nothing else reads.
    fn temp_step(&self, at: OpId, high: crate::context::HighVariableId) -> Option<OpId> {
        let fd = self.fd;
        let ap = fd.obank().get(at)?;
        if ap.code() != OpCode::CPUI_COPY {
            return None;
        }
        let t = ap.get_in(0)?;
        let tv = fd.vbank().get(t)?;
        if !tv.is_written() || !tv.is_explicit() || memory(fd, t) || tv.get_high()? == high {
            return None;
        }
        // The loop test may read the temporary: looptest prints it as the variable,
        // which holds the stepped value wherever the test runs.
        if tv.descend_iter().any(|d| d != at && !self.cond.contains(&d)) {
            return None;
        }
        tv.get_def()
    }

    /// The ops that may run after `s` and before `at` in one iteration, where `s`
    /// dominates `at`: the rest of `s`'s block, the blocks reached from it without
    /// passing `at`'s block or the header, and `at`'s block up to `at`.
    fn between(&self, s: OpId, at: OpId) -> Vec<OpId> {
        let fd = self.fd;
        let bb = fd.bblocks_ref();
        let (Some(sb), Some(ab)) = (fd.obank().get(s).and_then(|p| p.get_parent()), fd.obank().get(at).and_then(|p| p.get_parent())) else {
            return Vec::new();
        };
        let mut ops = Vec::new();
        let take = |b: BlockId, from: Option<OpId>, to: Option<OpId>, ops: &mut Vec<OpId>| {
            let mut on = from.is_none();
            let mut op = fd.bb_op_head(b);
            while let Some(o) = op {
                op = fd.bb_op_next(o);
                if Some(o) == to {
                    break;
                }
                if on {
                    ops.push(o);
                }
                if Some(o) == from {
                    on = true;
                }
            }
        };
        if sb == ab {
            take(sb, Some(s), Some(at), &mut ops);
            return ops;
        }
        take(sb, Some(s), None, &mut ops);
        take(ab, None, Some(at), &mut ops);
        let mut seen = BTreeSet::from([sb, ab, self.header]);
        let blk = bb.block(sb);
        let mut stack: Vec<BlockId> = (0..blk.size_out()).map(|i| blk.get_out(i)).collect();
        while let Some(b) = stack.pop() {
            if !self.body.contains(&b) || !seen.insert(b) {
                continue;
            }
            take(b, None, None, &mut ops);
            let blk = bb.block(b);
            stack.extend((0..blk.size_out()).map(|i| blk.get_out(i)));
        }
        ops
    }

    /// Does basic block `bb` sit in no loop nested inside this one?
    fn once_per_iteration(&self, bb: BlockId) -> bool {
        let sb = self.fd.sblocks_ref();
        let mut stack = vec![self.dw];
        let mut leaf = None;
        while let Some(id) = stack.pop() {
            let b = sb.block(id);
            if b.get_type() == BlockType::Copy && b.get_copy() == Some(bb) {
                leaf = Some(id);
                break;
            }
            stack.extend(b.get_list().iter().copied());
        }
        let mut cur = leaf.and_then(|l| sb.block(l).get_parent());
        while let Some(id) = cur {
            if id == self.dw {
                return true;
            }
            if matches!(sb.block(id).get_type(), BlockType::DoWhile | BlockType::WhileDo | BlockType::InfLoop) {
                return false;
            }
            cur = sb.block(id).get_parent();
        }
        false
    }

    /// The ops whose values print inside the loop test: the CBRANCH and the implied
    /// expressions it reads.
    fn cond_ops(&self) -> BTreeSet<OpId> {
        let fd = self.fd;
        let mut out = BTreeSet::new();
        let mut stack = vec![self.cbranch];
        while let Some(o) = stack.pop() {
            if !out.insert(o) {
                continue;
            }
            let Some(p) = fd.obank().get(o) else { continue };
            for i in 0..p.num_input() {
                let Some(v) = p.get_in(i).and_then(|x| fd.vbank().get(x)) else { continue };
                if v.is_written() && v.is_implied() {
                    if let Some(d) = v.get_def() {
                        stack.push(d);
                    }
                }
            }
        }
        out
    }

    /// The blocks from `start` to the latch, when every edge out of them stays in the
    /// loop except the latch's exit and nothing outside the loop jumps into them.
    fn region(&self, start: BlockId, blind: Option<crate::context::HighVariableId>) -> Option<Vec<BlockId>> {
        let bb = self.fd.bblocks_ref();
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        let mut stack = vec![start];
        while let Some(b) = stack.pop() {
            if !seen.insert(b) {
                continue;
            }
            order.push(b);
            let blk = bb.block(b);
            if blk.size_out() == 0 && blind.is_none() {
                return None;
            }
            if b != self.header && (0..blk.size_in()).any(|i| !self.body.contains(&blk.get_in(i))) {
                return None;
            }
            for i in 0..blk.size_out() {
                let t = blk.get_out(i);
                if t == self.header {
                    if b != self.latch {
                        return None;
                    }
                } else if !self.body.contains(&t) {
                    if (b != self.latch || t != self.exit) && !blind.is_some_and(|h| self.blind_from(t, h)) {
                        return None;
                    }
                } else {
                    stack.push(t);
                }
            }
        }
        seen.contains(&self.latch).then_some(order)
    }

    /// Does nothing reachable from block `start` read the variable `high`?
    fn blind_from(&self, start: BlockId, high: crate::context::HighVariableId) -> bool {
        let fd = self.fd;
        let bb = fd.bblocks_ref();
        let mut seen = BTreeSet::new();
        let mut stack = vec![start];
        while let Some(b) = stack.pop() {
            if !seen.insert(b) {
                continue;
            }
            let mut op = fd.bb_op_head(b);
            while let Some(o) = op {
                op = fd.bb_op_next(o);
                let Some(p) = fd.obank().get(o) else { return false };
                if (0..p.num_input()).any(|i| p.get_in(i).and_then(|x| fd.vbank().get(x)).is_some_and(|x| x.get_high() == Some(high))) {
                    return false;
                }
            }
            let blk = bb.block(b);
            stack.extend((0..blk.size_out()).map(|i| blk.get_out(i)));
        }
        true
    }

    /// The statement assigning the carried variable's entry value `ev`, when it is the
    /// last statement printed in front of the loop.
    fn init(&self, ev: VarnodeId, out: VarnodeId) -> Option<OpId> {
        let fd = self.fd;
        let v = fd.vbank().get(ev)?;
        if !v.is_written() || !v.is_explicit() || v.get_high() != fd.vbank().get(out)?.get_high() {
            return None;
        }
        let i = v.get_def()?;
        let ip = fd.obank().get(i)?;
        if ip.get_parent() != Some(self.entry) || fd.bblocks_ref().block(self.entry).size_out() != 1 {
            return None;
        }
        // A copy within the variable (`v = v`, the printer leaves it out) is no initializer.
        let self_copy = ip.code() == OpCode::CPUI_COPY
            && ip.get_in(0).and_then(|x| fd.vbank().get(x)).and_then(|x| x.get_high()) == v.get_high();
        if self_copy || !printed(fd, i) {
            return None;
        }
        // A pure register assignment may move past the entry block's later statements
        // when they neither read the variable nor write it or the assignment's operands.
        if crate::p8_structure::kuna_iteregion::printed_ops(fd, self.entry).last() != Some(&i) {
            let high = v.get_high()?;
            let mut highs = vec![high];
            if ip.code() != OpCode::CPUI_COPY && !step_code(ip.code()) {
                return None;
            }
            for k in 0..ip.num_input() {
                let x = fd.vbank().get(ip.get_in(k)?)?;
                if x.is_constant() {
                    continue;
                }
                if x.is_addr_tied() || x.is_persist() || (x.is_written() && !x.is_explicit()) {
                    return None;
                }
                highs.push(x.get_high()?);
            }
            let mut op = fd.bb_op_next(i);
            while let Some(o) = op {
                op = fd.bb_op_next(o);
                let p = fd.obank().get(o)?;
                let hi = |x: VarnodeId| fd.vbank().get(x).and_then(|v| v.get_high());
                if p.get_out().and_then(hi).is_some_and(|h| highs.contains(&h))
                    || (0..p.num_input()).any(|k| p.get_in(k).and_then(hi) == Some(high))
                {
                    return None;
                }
            }
        }
        // The entry block's leaf is the statement list entry right in front of the loop.
        let sb = fd.sblocks_ref();
        let parent = sb.block(self.dw).get_parent()?;
        if sb.block(parent).get_type() != BlockType::Ls {
            return None;
        }
        let list = sb.block(parent).get_list();
        let at = list.iter().position(|&c| c == self.dw)?;
        let mut prev = *list.get(at.checked_sub(1)?)?;
        while sb.block(prev).get_type() == BlockType::Ls && sb.block(prev).get_size() > 0 {
            prev = sb.block(prev).get_block(sb.block(prev).get_size() - 1);
        }
        let pb = sb.block(prev);
        (pb.get_type() == BlockType::Copy && pb.get_copy() == Some(self.entry) && !pb.is_unstructured_target()).then_some(i)
    }
}

/// Arithmetic that cannot fault or touch memory.
fn step_code(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_PTRADD
            | OpCode::CPUI_PTRSUB
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_XOR
    )
}

fn memory(fd: &Funcdata, vn: VarnodeId) -> bool {
    fd.vbank().get(vn).is_none_or(|v| v.is_addr_tied() || v.is_persist())
}

/// Does `o` print as a statement of its own?
fn printed(fd: &Funcdata, o: OpId) -> bool {
    let Some(p) = fd.obank().get(o) else { return false };
    if p.not_printed() || p.code() == OpCode::CPUI_BRANCH {
        return false;
    }
    p.get_out().and_then(|v| fd.vbank().get(v)).is_none_or(|v| !v.is_implied())
}

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

impl PrintC {
    /// A planned top-tested `BlockDoWhile` as `for (init; cond; step) { body }`.
    pub(crate) fn emit_block_do_while_for(&mut self, fd: &Funcdata, arch: &Architecture, blk: BlockId, st: Step) {
        self.context.push_mod();
        self.context.unset_mod(modifiers::NO_BRANCH | modifiers::ONLY_BRANCH);
        self.emit_any_label_statement(fd, blk);
        let body = fd.sblocks_ref().block(blk).get_block(0);
        self.emit.tag_line();
        self.emit.tag_op(self.lang().kw_for, SyntaxHighlight::KeywordColor, &MarkupRef::none());
        self.emit.spaces(1, 0);
        let id1 = self.emit.open_paren(crate::printlanguage::OPEN_PAREN, 0);
        self.context.push_mod();
        self.context.set_mod(modifiers::COMMA_SEPARATE);
        if let Some(op) = st.init {
            let id = self.emit.begin_statement(&MarkupRef::none());
            self.emit_expression_ir(fd, arch, op);
            self.emit.end_statement(id);
        }
        self.context.pop_mod();
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.emit.spaces(1, 0);
        self.context.push_mod();
        self.context.set_mod(modifiers::ONLY_BRANCH | modifiers::LOOP_CONDITION | modifiers::COMMA_SEPARATE);
        self.loop_tests.active = self.loop_tests.subst.get(&blk).cloned().unwrap_or_default();
        self.loop_tests.active_respell = self.loop_tests.respell.get(&blk).copied();
        self.emit_block(fd, arch, body);
        self.loop_tests.active.clear();
        self.loop_tests.active_respell = None;
        self.context.pop_mod();
        self.emit.print(self.lang().kw_semicolon, SyntaxHighlight::NoColor);
        self.emit.spaces(1, 0);
        self.context.push_mod();
        self.context.set_mod(modifiers::COMMA_SEPARATE);
        let id = self.emit.begin_statement(&MarkupRef::none());
        match st.copy.and_then(|c| fd.obank().get(c).and_then(|p| p.get_out()).map(|v| (c, v))) {
            // `v = <step expression>`: the copy's variable assigned the temporary's value.
            Some((c, v)) => {
                self.push_op(&tokens::ASSIGNMENT, Some(op_key(c)));
                self.push_vn_explicit_ir(fd, arch, v, c);
                self.op_push_ir(fd, arch, st.step, None);
            }
            None => self.emit_expression_ir(fd, arch, st.step),
        }
        self.emit.end_statement(id);
        self.context.pop_mod();
        self.emit.close_paren(crate::printlanguage::CLOSE_PAREN, id1);
        let id = self.emit.open_brace_indent(self.lang().kw_open_curly, self.output_brace(self.options.brace_loop));
        self.flush_eol_warnings();
        self.context.set_mod(modifiers::NO_BRANCH);
        let id2 = self.emit.begin_block(0);
        self.select_skip.push(st.step);
        self.select_skip.extend(st.copy);
        let base = self.for_inline.len();
        self.for_inline.extend(st.inline);
        self.emit_block(fd, arch, body);
        self.for_inline.truncate(base);
        self.select_skip.truncate(self.select_skip.len() - 1 - usize::from(st.copy.is_some()));
        self.emit.end_block(id2);
        self.emit.close_brace_indent(self.lang().kw_close_curly, id);
        self.flush_eol_warnings();
        self.context.pop_mod();
    }
}
