//! (kuna `errtail`) Split a cross-jumped error tail back into one per guard.
//!
//! A chain of guard clauses that each clean up and fail the same way,
//!
//! ```c
//! if (!write_passwd(list, wf)) { free(wf); return 0; }
//! if (!put_file_in_place(wf, name)) { free(wf); return 0; }
//! free(wf);
//! ```
//!
//! compiles at `-O2` to one `free; return 0` block that every failed test
//! jumps to (gcc `-fcrossjumping`). That block has several entries, so the
//! structurer makes it the follow of a nested `if` and prints the staircase
//! `if (a) { if (b) { ... } free(p); return 0; } free(p); return 0;`.
//!
//! [`ActionErrTail`] runs in the `returnsplit` group, after `returndup`, and
//! gives each guard its own copy of such a block with
//! [`Funcdata::node_split_calls`]; the next structuring then prints the guard
//! clauses. A block qualifies ([`tail_edges`]) when
//!
//! * it ends in a `RETURN` of a constant (or nothing) on every in-edge, holds
//!   one or two direct calls and at most [`MAX_OPS`] ops besides the
//!   `MULTIEQUAL`/`INDIRECT`/`COPY` bookkeeping, and stores nothing (no `STORE`,
//!   no write to a global but the `g = g` copies heritage leaves at a return);
//! * every in-edge leaves a two-way test, directly or through blocks that only
//!   move registers, and none of those tests sits on a cycle (a loop exit keeps
//!   its shared target);
//! * the tests lie on one path with no loop between the first and the last,
//!   so they are a chain of guards and not the arms of an `if` the block
//!   joins; and each test's other arm reaches a return of its own, so the
//!   block is the failure exit rather than the code the surviving paths run.
//!
//! Tests that follow each other directly (`if (a || b)`) stay on the shared
//! block, as does a block the short-circuit fold replay
//! ([`crate::p8_structure::kuna_orchain::shortcircuit_shared_targets`]) needs.
//! The pass applies where `returndup auto`'s optimized-function shapes do
//! ([`crate::p8_structure::kuna_retshape::applies`]).
//!
//! Each in-edge is split onto its own copy of the block, so every path runs
//! exactly the ops it ran before, once: the split prints the same program.

use std::collections::BTreeSet;

use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_volatileshape as vs;

/// Most ops in a split block, not counting MULTIEQUAL, INDIRECT and COPY.
pub const MAX_OPS: usize = 8;
/// Most in-edges of a split block.
pub const MAX_PREDS: int4 = 8;
/// Most splits per function.
pub const MAX_SPLITS: int4 = 16;
/// Most register-move blocks between a test and the block.
const MAX_MOVES: usize = 4;

/// Split a cross-jumped error tail per guard (`option errtail`).
pub struct ActionErrTail {
    base: ActionBase,
}

impl ActionErrTail {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionErrTail { base: ActionBase::new(0, "errtail", g) })
    }
}

fn block_ops(data: &Funcdata, b: BlockId) -> Vec<OpId> {
    let mut ops = Vec::new();
    let mut cur = data.bb_op_head(b);
    while let Some(op) = cur {
        ops.push(op);
        cur = data.obank().get(op).and_then(|o| o.basic_neighbours().1);
    }
    ops
}

/// `g = g`: the COPY heritage leaves at a return for a global; it prints nothing.
fn self_copy(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    if o.code() != OpCode::CPUI_COPY {
        return false;
    }
    let (Some(out), Some(inp)) = (o.get_out().and_then(|v| data.vbank().get(v)), o.get_in(0).and_then(|v| data.vbank().get(v)))
    else {
        return false;
    };
    out.get_addr() == inp.get_addr() && out.get_size() == inp.get_size()
}

/// Does `op` write a global (other than a self copy)?
fn writes_global(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return true };
    !matches!(o.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT)
        && o.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_persist())
        && !self_copy(data, op)
}

/// A block that only moves values: it prints nothing.
fn moves_only(data: &Funcdata, b: BlockId) -> bool {
    block_ops(data, b).iter().all(|&op| {
        data.obank().get(op).is_some_and(|o| {
            matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_BRANCH)
        }) && !writes_global(data, op)
    })
}

/// A two-way block that computes its test and nothing else: no call, store
/// or global write.
fn tests_only(data: &Funcdata, b: BlockId) -> bool {
    block_ops(data, b).iter().all(|&op| {
        data.obank().get(op).is_some_and(|o| !vs::is_call(data, o) && vs::shape_code(data, o) != OpCode::CPUI_STORE)
            && !writes_global(data, op)
    })
}

/// The constant `ret` returns along in-edge `slot` of `b` (`Some(None)` for a
/// void return), or `None` when the value is not a constant.
fn const_return(data: &Funcdata, b: BlockId, ret: OpId, slot: int4) -> Option<Option<u64>> {
    let r = data.obank().get(ret)?;
    if r.num_input() < 2 {
        return Some(None);
    }
    let mut v = r.get_in(1)?;
    for _ in 0..8 {
        let vn = data.vbank().get(v)?;
        if vn.is_constant() {
            return Some(Some(vn.get_offset() as u64));
        }
        let d = data.obank().get(vn.get_def()?)?;
        v = match d.code() {
            OpCode::CPUI_COPY => d.get_in(0)?,
            OpCode::CPUI_MULTIEQUAL if d.get_parent() == Some(b) => d.get_in(slot)?,
            _ => return None,
        };
    }
    None
}

/// Blocks reachable from `from`'s successors without entering `avoid`.
fn reach_set(data: &Funcdata, from: BlockId, avoid: BlockId) -> BTreeSet<BlockId> {
    let g = data.bblocks_ref();
    let mut seen = BTreeSet::new();
    let mut stack: Vec<BlockId> = (0..g.block(from).size_out()).map(|i| g.block(from).get_out(i)).collect();
    while let Some(x) = stack.pop() {
        if x == avoid || !seen.insert(x) {
            continue;
        }
        for i in 0..g.block(x).size_out() {
            stack.push(g.block(x).get_out(i));
        }
    }
    seen
}

/// Does `from` (or a block it reaches without entering `avoid`) return normally?
fn reaches_return(data: &Funcdata, from: BlockId, avoid: BlockId) -> bool {
    let g = data.bblocks_ref();
    let mut set = reach_set(data, from, avoid);
    set.insert(from);
    set.iter().any(|&x| {
        x != avoid
            && g.block(x).size_out() == 0
            && data
                .bb_op_tail(x)
                .and_then(|op| data.obank().get(op))
                .is_some_and(|o| o.code() == OpCode::CPUI_RETURN && o.get_halt_type() == 0)
    })
}

/// Does a block on a path from `first` to `last` (avoiding `avoid`) sit on a cycle?
fn loop_between(data: &Funcdata, first: BlockId, last: BlockId, avoid: BlockId) -> bool {
    let g = data.bblocks_ref();
    let fwd = reach_set(data, first, avoid);
    let mut back = BTreeSet::new();
    let mut stack = vec![last];
    while let Some(x) = stack.pop() {
        if !back.insert(x) {
            continue;
        }
        for i in 0..g.block(x).size_in() {
            stack.push(g.block(x).get_in(i));
        }
    }
    fwd.intersection(&back).any(|&x| reach_set(data, x, avoid).contains(&x))
}

/// The in-edge sources of `b` to split off, if `b` is a cross-jumped error
/// tail of a guard chain (see the module comment).
fn tail_edges(data: &Funcdata, b: BlockId) -> Option<Vec<BlockId>> {
    let g = data.bblocks_ref();
    let blk = g.block(b);
    let size_in = blk.size_in();
    if blk.size_out() != 0 || !(2..=MAX_PREDS).contains(&size_in) {
        return None;
    }
    let preds: Vec<BlockId> = (0..size_in).map(|i| blk.get_in(i)).collect();
    let ops = block_ops(data, b);
    let ret = *ops.last()?;
    if data.obank().get(ret)?.code() != OpCode::CPUI_RETURN {
        return None;
    }
    let (mut calls, mut real) = (0, 0);
    for &op in &ops {
        let o = data.obank().get(op)?;
        if (o.is_branch() && o.code() != OpCode::CPUI_RETURN)
            || o.is_indirect_creation()
            || o.code() == OpCode::CPUI_STORE
            || writes_global(data, op)
        {
            return None;
        }
        if !matches!(o.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_COPY) {
            real += 1;
        }
        if o.is_call() {
            if o.code() != OpCode::CPUI_CALL {
                return None;
            }
            calls += 1;
        }
        let free_input = (0..o.num_input()).any(|s| {
            o.get_in(s)
                .and_then(|v| data.vbank().get(v))
                .is_some_and(|v| v.is_free() && !v.is_constant() && !v.is_annotation())
        });
        if free_input {
            return None;
        }
    }
    if !(1..=2).contains(&calls) || real > MAX_OPS {
        return None;
    }
    if (0..size_in).any(|i| const_return(data, b, ret, i).is_none()) {
        return None;
    }

    // The test each in-edge leaves.
    let mut tests = Vec::with_capacity(preds.len());
    for &p in &preds {
        let mut t = p;
        let mut moves = 0;
        while g.block(t).size_out() == 1 && g.block(t).size_in() == 1 && moves < MAX_MOVES && moves_only(data, t) {
            t = g.block(t).get_in(0);
            moves += 1;
        }
        if g.block(t).size_out() != 2 || tests.contains(&t) {
            return None;
        }
        tests.push(t);
    }
    let n = tests.len();
    let jumps_to = |a: BlockId, c: BlockId| (0..g.block(a).size_out()).any(|k| g.block(a).get_out(k) == c);
    let other_out = |a: BlockId, not: BlockId| (0..g.block(a).size_out()).map(|k| g.block(a).get_out(k)).find(|&s| s != not);
    // `a || (x && c)`: `a` jumps to a block `x` that only tests, whose other
    // arm is where `c` goes when it fails.
    let and_link = |a: BlockId, c: BlockId| {
        (0..g.block(a).size_out()).map(|k| g.block(a).get_out(k)).any(|x| {
            x != b
                && !tests.contains(&x)
                && g.block(x).size_out() == 2
                && tests_only(data, x)
                && jumps_to(x, c)
                && other_out(x, c).is_some()
                && other_out(x, c) == other_out(c, b)
        })
    };

    // Tests that follow each other directly are one short-circuit condition:
    // they keep the shared block.  `group[i]` names the group's lowest member.
    let mut group: Vec<usize> = (0..n).collect();
    loop {
        let mut changed = false;
        for i in 0..n {
            for j in 0..n {
                if i != j && (jumps_to(tests[i], tests[j]) || and_link(tests[i], tests[j])) && group[i] != group[j] {
                    let (lo, hi) = (group[i].min(group[j]), group[i].max(group[j]));
                    group.iter_mut().filter(|x| **x == hi).for_each(|x| *x = lo);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let single: Vec<bool> = (0..n).map(|i| group.iter().filter(|&&x| x == group[i]).count() == 1).collect();
    if !single.iter().any(|&s| s) {
        return None;
    }

    // Neither the tests nor anything between them loops, every test's other
    // arm returns on its own, and the group heads lie on one path.
    for &t in &tests {
        if reach_set(data, t, b).contains(&t) {
            return None;
        }
        let mut other = (0..g.block(t).size_out()).map(|k| g.block(t).get_out(k)).filter(|&s| s != b);
        if !other.any(|s| reaches_return(data, s, b)) {
            return None;
        }
    }
    let heads: Vec<BlockId> = (0..n)
        .filter(|&i| {
            !(0..n).any(|j| j != i && group[j] == group[i] && (jumps_to(tests[j], tests[i]) || and_link(tests[j], tests[i])))
        })
        .map(|i| tests[i])
        .collect();
    let reach: Vec<BTreeSet<BlockId>> = heads.iter().map(|&h| reach_set(data, h, b)).collect();
    let mut order: Vec<usize> = (0..heads.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(heads.iter().filter(|h| reach[i].contains(h)).count()));
    if order.windows(2).any(|w| !reach[w[0]].contains(&heads[w[1]])) {
        return None;
    }
    if let (Some(&first), Some(&last)) = (order.first(), order.last()) {
        if loop_between(data, heads[first], heads[last], b) {
            return None;
        }
    }
    Some((0..n).filter(|&i| single[i]).map(|i| preds[i]).collect())
}

impl Action for ActionErrTail {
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
        Some(Box::new(ActionErrTail { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().ret_shape.err_tail || !crate::p8_structure::kuna_retshape::applies(data) {
            return 0;
        }
        let root = data.bblocks_root_pub();
        let list: Vec<BlockId> = data.bblocks_ref().block(root).get_list().to_vec();
        let mut cands: Vec<(BlockId, Vec<BlockId>)> =
            list.into_iter().filter_map(|b| tail_edges(data, b).map(|srcs| (b, srcs))).collect();
        if cands.is_empty() {
            return 0;
        }
        let shared = crate::p8_structure::kuna_orchain::shortcircuit_shared_targets(data);
        cands.retain(|(b, _)| !shared.contains(b));
        let mut count = 0;
        for (b, srcs) in cands {
            // Split the highest matching in-edge first so the lower indices hold.
            let mut i = data.bblocks_ref().block(b).size_in() - 1;
            while i >= 0 && count < MAX_SPLITS && data.bblocks_ref().block(b).size_in() > 1 {
                if srcs.contains(&data.bblocks_ref().block(b).get_in(i)) {
                    if data.node_split_calls(b, i).is_err() {
                        break;
                    }
                    count += 1;
                }
                i -= 1;
            }
        }
        self.base_mut().count += count;
        0
    }
}

/// The `errtail on|off` option.
pub struct OptionErrTail;

impl OptionErrTail {
    pub const NAME: &'static str = "errtail";

    pub fn apply(&self, p1: &str) -> kuna_base::error::KunaResult<(bool, String)> {
        let val = crate::options::on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, format!("Splitting a shared error tail back into one per guard turned {prop}")))
    }
}
