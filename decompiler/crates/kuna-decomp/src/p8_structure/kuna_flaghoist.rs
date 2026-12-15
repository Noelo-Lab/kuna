//! (kuna `flaghoist`) An else-if chain whose arms all set one variable to the
//! same constant prints that assignment once, before one `if` of the negated
//! conditions joined by `&&`.
//!
//! `done = 0; if (a && b) { S; done = 1; }` compiles to a test of `a`, a test
//! of `b`, and a join where `done` merges a `0` from each failed test with the
//! `1` after `S`.  Structuring recovers
//! `if (!a) v = 0; else if (!b) v = 0; else { S; v = 1; }`.  After the tree is
//! final, [`ActionFlagHoist`] finds an `if` whose then-arms along its `else if`
//! chain (two or more) are each one leaf printing only `v = K` for the same
//! variable and constant, and whose last `else` ends by assigning `v`.  The
//! first arm's leaf moves in front of the chain, the other arms leave the
//! tree, and the chain becomes `if (!c1 && !c2 ..) { S; v = K2; }`.
//!
//! Sound when nothing between the hoisted assignment and the last `else`'s
//! assignment of `v` can see `v`: the tests read and write no instance of
//! `v`, every test after the first prints only its test, the last `else`
//! reads none and has no goto, break or continue (each would leave it with
//! the value `v` had before the chain), and `v` is not address-tied or
//! persistent (a call cannot observe it).
//! Then every path assigns `v` the value it did (`K` on each path that
//! failed a test, `K2` after `S`) and runs the same statements in the same
//! order; `&&` evaluates the conditions in the chain's order and stops at the
//! first one the chain took.  No op is cloned, moved or removed.

use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::{BlockKind, BlockType, FlowBlock};
use crate::context::{BlockId, HighVariableId, OpId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_tailform as tf;

/// Bound on the rewrites made in one function.
const MAX_EDITS: usize = 64;

pub struct ActionFlagHoist {
    base: ActionBase,
}

impl ActionFlagHoist {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionFlagHoist { base: ActionBase::new(0, "flaghoist", g) })
    }
}

impl Action for ActionFlagHoist {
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
        Some(Box::new(ActionFlagHoist { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().flag_hoist || data.sblocks_get_size() == 0 {
            return 0;
        }
        let mut edits = 0;
        while edits < MAX_EDITS {
            let Some(site) = find(data) else { break };
            rewrite(data, site);
            edits += 1;
        }
        self.base_mut().count += edits as i32;
        0
    }
}

/// A matched chain: the `if`s from the outermost in, their conditions, the
/// constant arms, and the last `else`.
struct Site {
    ifs: Vec<BlockId>,
    conds: Vec<BlockId>,
    arms: Vec<BlockId>,
    last: BlockId,
}

fn find(data: &Funcdata) -> Option<Site> {
    let root = data.sblocks_ref().root?;
    let refs = tf::goto_refs(data);
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        if let Some(site) = matches(data, b, &refs) {
            return Some(site);
        }
        stack.extend(data.sblocks_ref().block(b).get_list().iter().rev().copied());
    }
    None
}

/// An `if` with an `else` and no goto.
fn if_else(data: &Funcdata, b: BlockId) -> bool {
    let blk = data.sblocks_ref().block(b);
    blk.get_type() == BlockType::If && blk.get_size() == 3 && blk.get_if_goto_target().is_none()
}

fn unwrap(data: &Funcdata, mut b: BlockId) -> BlockId {
    let g = data.sblocks_ref();
    while matches!(g.block(b).get_type(), BlockType::Ls | BlockType::Graph) && g.block(b).get_size() == 1 {
        b = g.block(b).get_block(0);
    }
    b
}

fn printing_ops(data: &Funcdata, leaf: BlockId) -> Vec<OpId> {
    let Some(bb) = data.sblocks_ref().block(leaf).get_copy() else { return Vec::new() };
    let mut out = Vec::new();
    let mut cur = data.bb_op_head(bb);
    while let Some(o) = cur {
        cur = data.bb_op_next(o);
        if tf::op_prints(data, o) {
            out.push(o);
        }
    }
    out
}

/// `(high, size, value)` when the leaf `b` prints only `v = K` into a variable
/// no call can observe.
fn const_arm(data: &Funcdata, b: BlockId, refs: &[BlockId]) -> Option<(HighVariableId, i32, u64)> {
    // A leaf has no goto, break or continue of its own; one that ends in a
    // return or a no-return call would lose it with the arm.
    if !tf::is_leaf(data, b) || tf::labelled(data, b) || refs.contains(&b) || !tf::falls_through(data, b) {
        return None;
    }
    let [o] = printing_ops(data, b)[..] else { return None };
    let op = data.obank().get(o)?;
    if op.code() != OpCode::CPUI_COPY {
        return None;
    }
    let src = data.vbank().get(op.get_in(0)?)?;
    let out = data.vbank().get(op.get_out()?)?;
    if !src.is_constant() || out.is_addr_tied() || out.is_persist() {
        return None;
    }
    Some((out.get_high()?, src.get_size(), src.get_offset() as u64))
}

/// The basic blocks under `b`.
fn basics(data: &Funcdata, b: BlockId, out: &mut Vec<BlockId>) {
    let blk = data.sblocks_ref().block(b);
    if let Some(bb) = blk.get_copy() {
        out.push(bb);
    }
    for &c in blk.get_list() {
        basics(data, c, out);
    }
}

/// Whether an op in the basic blocks reads an instance of `h`.
fn reads(data: &Funcdata, bbs: &[BlockId], h: HighVariableId) -> bool {
    bbs.iter().any(|&bb| {
        let mut cur = data.bb_op_head(bb);
        while let Some(o) = cur {
            cur = data.bb_op_next(o);
            let Some(op) = data.obank().get(o) else { continue };
            if (0..op.num_input()).any(|k| op.get_in(k).and_then(|v| data.vbank().get(v)).and_then(|v| v.get_high()) == Some(h)) {
                return true;
            }
        }
        false
    })
}

/// Whether an op in the basic blocks writes an instance of `h`.
fn writes(data: &Funcdata, bbs: &[BlockId], h: HighVariableId) -> bool {
    bbs.iter().any(|&bb| {
        let mut cur = data.bb_op_head(bb);
        while let Some(o) = cur {
            cur = data.bb_op_next(o);
            let out = data.obank().get(o).and_then(|op| op.get_out()).and_then(|v| data.vbank().get(v));
            if out.and_then(|v| v.get_high()) == Some(h) {
                return true;
            }
        }
        false
    })
}

/// A condition that prints only its tests and can be negated in place.
fn plain_cond(data: &Funcdata, c: BlockId) -> bool {
    let mut leaves = Vec::new();
    basics(data, c, &mut leaves);
    tf::negatable(data, c)
        && !leaves.is_empty()
        && leaves.iter().all(|&bb| {
            let mut cur = data.bb_op_head(bb);
            while let Some(o) = cur {
                cur = data.bb_op_next(o);
                if tf::op_prints(data, o) {
                    return false;
                }
            }
            true
        })
}

/// The last statement of `b` assigns an instance of `h`, `b` prints another
/// statement, and nothing in `b` reads an instance of `h`.
fn ends_assigning(data: &Funcdata, b: BlockId, h: HighVariableId) -> bool {
    let g = data.sblocks_ref();
    let mut l = b;
    while matches!(g.block(l).get_type(), BlockType::Ls | BlockType::Graph) {
        let Some(&last) = g.block(l).get_list().last() else { return false };
        l = last;
    }
    if !tf::is_leaf(data, l) || !tf::falls_through(data, l) {
        return false;
    }
    let Some(&o) = printing_ops(data, l).last() else { return false };
    let Some(out) = data.obank().get(o).and_then(|op| op.get_out()).and_then(|v| data.vbank().get(v)) else { return false };
    if out.get_high() != Some(h) || out.is_addr_tied() || out.is_persist() {
        return false;
    }
    let mut bbs = Vec::new();
    basics(data, b, &mut bbs);
    // A last arm that only assigns `v` makes the chain a select of constants
    // (`v = a && b`), which prints as one.
    let other = bbs.iter().any(|&bb| {
        let mut cur = data.bb_op_head(bb);
        while let Some(o) = cur {
            cur = data.bb_op_next(o);
            if tf::op_prints(data, o)
                && data.obank().get(o).and_then(|op| op.get_out()).and_then(|v| data.vbank().get(v)).and_then(|v| v.get_high()) != Some(h)
            {
                return true;
            }
        }
        false
    });
    other && !reads(data, &bbs, h)
}

fn matches(data: &Funcdata, x: BlockId, refs: &[BlockId]) -> Option<Site> {
    if !if_else(data, x) || refs.contains(&x) || data.sblocks_ref().block(x).get_parent().is_none() {
        return None;
    }
    let g = data.sblocks_ref();
    let first = const_arm(data, unwrap(data, g.block(x).get_block(1)), refs)?;
    let mut site = Site { ifs: Vec::new(), conds: Vec::new(), arms: Vec::new(), last: x };
    let mut cur = x;
    loop {
        let arm = unwrap(data, g.block(cur).get_block(1));
        if const_arm(data, arm, refs) != Some(first) {
            break;
        }
        site.ifs.push(cur);
        site.conds.push(g.block(cur).get_block(0));
        site.arms.push(g.block(cur).get_block(1));
        let e = g.block(cur).get_block(2);
        site.last = e;
        if !if_else(data, e) || refs.contains(&e) {
            break;
        }
        cur = e;
    }
    // The first test may follow statements (they print before the hoisted
    // assignment's `if`); a later one joins the `&&` and must print only its test.
    if site.ifs.len() < 2 || !tf::negatable(data, site.conds[0]) || site.conds[1..].iter().any(|&c| !plain_cond(data, c)) {
        return None;
    }
    let mut cbbs = Vec::new();
    for &c in &site.conds {
        basics(data, c, &mut cbbs);
    }
    if reads(data, &cbbs, first.0)
        || writes(data, &cbbs, first.0)
        || !ends_assigning(data, site.last, first.0)
        || refs.contains(&site.last)
        // A goto, break or continue out of the last `else` would carry the
        // value `v` had before the chain past the hoisted `v = K`.
        || !crate::p8_structure::kuna_gotolabel::referenced_goto_targets(data.sblocks_ref(), site.last).is_empty()
    {
        return None;
    }
    Some(site)
}

fn rewrite(data: &mut Funcdata, site: Site) {
    let x = site.ifs[0];
    let parent = data.sblocks_ref().block(x).get_parent();
    for &c in &site.conds {
        tf::negate(data, c, true);
    }
    let mut cond = site.conds[0];
    for &c in &site.conds[1..] {
        let and = data.sblocks_mut().arena.insert(FlowBlock::new_kind(BlockKind::Condition { opc: OpCode::CPUI_BOOL_AND }));
        data.sblocks_mut().kuna_set_components(and, vec![cond, c]);
        cond = and;
    }
    data.sblocks_mut().kuna_set_components(x, vec![cond, site.last]);
    let hoisted = site.arms[0];
    for &a in &site.arms[1..] {
        tf::free_subtree(data, a);
    }
    for &i in &site.ifs[1..] {
        data.sblocks_mut().arena.remove(i);
    }
    let Some(p) = parent else { return };
    let mut list = data.sblocks_ref().block(p).get_list().to_vec();
    let Some(at) = list.iter().position(|&b| b == x) else { return };
    if data.sblocks_ref().block(p).get_type() == BlockType::Ls {
        list.insert(at, hoisted);
        data.sblocks_mut().kuna_set_components(p, list);
    } else {
        list[at] = tf::new_list(data, vec![hoisted, x]);
        data.sblocks_mut().kuna_set_components(p, list);
    }
}
