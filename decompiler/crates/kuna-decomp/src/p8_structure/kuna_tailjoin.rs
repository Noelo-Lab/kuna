//! (kuna `tailjoin`) A function tail the compiler copied into an `if` arm that
//! returns prints once, after the `if`.
//!
//! An optimizing compiler gives the path through `if (c) A;` its own copy of
//! the statements after the `if` when they end the function (gcc shrink-wraps
//! `if (p) dispose(p); p = 0;` into a call path with its own store and
//! epilogue).  Structuring prints `if (c) { A; S; return; } S;`.  After the
//! tree is final, [`ActionTailJoin`] finds an `if` without `else` that is the
//! second-to-last statement of the function body, whose arm is straight-line
//! code (leaves only) ending in `S; return R;`, and whose last statement is a
//! leaf that prints exactly `S` and returns `R`.  The arm's last leaf is
//! flagged, and the printer skips that copy of `S` and its `return`, so the
//! arm falls out of the `if` into the one remaining `S`:
//! `if (c) { A; } S;`.
//!
//! Sound because the two copies of `S` (and `R`) print the same C: each pair
//! of statements has the same operation, the same callee, equal constants,
//! the same variables (one high variable), the same global storage, and
//! inline expressions that are the same in the same sense.  On the arm's
//! path no statement runs between `A` and the remaining copy, so it reads
//! the variables and memory the skipped copy read and computes the same
//! values, then returns the same value.  The other path is unchanged.  No op
//! is cloned, moved or removed; only the printing of one copy is skipped.
//! An arm with its own nested control flow is left alone: sources write a
//! separate copy for each early-exit path (`cleanup(); return;` after each
//! failed check).

use kuna_base::types::uint4;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::BlockType;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_tailform as tf;

/// Block flag on the arm leaf whose copy of the tail is skipped.
pub const F_TAIL_JOIN: uint4 = 0x0400_0000;

/// Bound on the statements compared in one tail.
const MAX_TAIL: usize = 8;
/// Bound on the depth of an inline expression compared.
const MAX_DEPTH: usize = 16;

pub struct ActionTailJoin {
    base: ActionBase,
}

impl ActionTailJoin {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionTailJoin { base: ActionBase::new(0, "tailjoin", g) })
    }
}

impl Action for ActionTailJoin {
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
        Some(Box::new(ActionTailJoin { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().tail_join || data.sblocks_get_size() == 0 {
            return 0;
        }
        let Some(top) = tf::top_container(data) else { return 0 };
        let Some(m) = site(data, top) else { return 0 };
        data.sblocks_mut().block_mut(m.leaf).set_flag(F_TAIL_JOIN);
        self.base_mut().count += 1;
        0
    }
}

struct Site {
    /// The arm's last leaf.
    leaf: BlockId,
    /// The arm's copy of the tail statements and its `RETURN`.
    skip: Vec<OpId>,
}

/// The match on the function body `top`: `[.., if (c) { A; S; return R; }, S; return R;]`.
fn site(data: &Funcdata, top: BlockId) -> Option<Site> {
    let g = data.sblocks_ref();
    let list = g.block(top).get_list();
    if !matches!(g.block(top).get_type(), BlockType::Ls | BlockType::Graph) || list.len() < 2 {
        return None;
    }
    let (x, tail) = (list[list.len() - 2], list[list.len() - 1]);
    let blk = g.block(x);
    if blk.get_type() != BlockType::If || blk.get_size() != 2 || blk.get_if_goto_target().is_some() {
        return None;
    }
    let refs = tf::goto_refs(data);
    let arm = blk.get_block(1);
    let leaves: Vec<BlockId> = match g.block(arm).get_type() {
        BlockType::Copy => vec![arm],
        BlockType::Ls if !refs.contains(&arm) && !tf::labelled(data, arm) => g.block(arm).get_list().to_vec(),
        _ => return None,
    };
    if refs.contains(&x)
        || leaves.iter().any(|&l| !tf::is_leaf(data, l) || tf::labelled(data, l) || refs.contains(&l))
        || !tf::is_leaf(data, tail)
    {
        return None;
    }
    let leaf = *leaves.last()?;
    if g.block(leaf).get_flags() & (tf::F_RET_SKIP | tf::F_RET_ONLY) != 0
        || g.block(tail).get_flags() & (tf::F_RET_SKIP | tf::F_RET_ONLY) != 0
    {
        return None;
    }
    let (arm_ops, arm_ret) = statements(data, leaf)?;
    let (tail_ops, tail_ret) = statements(data, tail)?;
    let k = tail_ops.len();
    if k == 0 || k > MAX_TAIL || arm_ops.len() < k {
        return None;
    }
    // The arm must print something besides its copy of the tail.
    let others = arm_ops.len() - k + leaves[..leaves.len() - 1].iter().map(|&l| printed(data, l)).sum::<usize>();
    if others == 0 {
        return None;
    }
    let copy = &arm_ops[arm_ops.len() - k..];
    if !copy.iter().zip(&tail_ops).all(|(&a, &b)| same_op(data, a, b, 0)) || !same_return(data, arm_ret, tail_ret) {
        return None;
    }
    let mut skip = copy.to_vec();
    skip.push(arm_ret);
    Some(Site { leaf, skip })
}

/// The printed statements of a leaf ending in a plain `RETURN`, and that `RETURN`.
fn statements(data: &Funcdata, leaf: BlockId) -> Option<(Vec<OpId>, OpId)> {
    let bb = data.sblocks_ref().block(leaf).get_copy()?;
    let ret = data.bb_op_tail(bb)?;
    let op = data.obank().get(ret)?;
    if op.code() != OpCode::CPUI_RETURN || op.get_halt_type() != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut cur = data.bb_op_head(bb);
    while let Some(o) = cur {
        cur = data.bb_op_next(o);
        if o != ret && tf::op_prints(data, o) {
            out.push(o);
        }
    }
    Some((out, ret))
}

fn printed(data: &Funcdata, leaf: BlockId) -> usize {
    let Some(bb) = data.sblocks_ref().block(leaf).get_copy() else { return 0 };
    let mut n = 0;
    let mut cur = data.bb_op_head(bb);
    while let Some(o) = cur {
        cur = data.bb_op_next(o);
        n += usize::from(tf::op_prints(data, o));
    }
    n
}

fn same_return(data: &Funcdata, a: OpId, b: OpId) -> bool {
    let (Some(x), Some(y)) = (data.obank().get(a), data.obank().get(b)) else { return false };
    match (x.num_input(), y.num_input()) {
        (1, 1) => true,
        (2, 2) => same_vn(data, x.get_in(1), y.get_in(1), 0),
        _ => false,
    }
}

/// Two ops print the same C: same operation, same callee, inputs and output
/// the same in the sense of [`same_vn`].
fn same_op(data: &Funcdata, a: OpId, b: OpId, depth: usize) -> bool {
    let (Some(x), Some(y)) = (data.obank().get(a), data.obank().get(b)) else { return false };
    if x.code() != y.code() || x.num_input() != y.num_input() || depth > MAX_DEPTH {
        return false;
    }
    let mut from = 0;
    if x.code() == OpCode::CPUI_CALL {
        let (Some(i), Some(j)) = (data.get_call_specs_index(a), data.get_call_specs_index(b)) else { return false };
        let (ea, eb) = (data.get_call_specs(i).get_entry_address(), data.get_call_specs(j).get_entry_address());
        if ea.is_invalid() || ea != eb {
            return false;
        }
        from = 1;
    }
    (from..x.num_input()).all(|s| same_vn(data, x.get_in(s), y.get_in(s), depth))
        && match (x.get_out(), y.get_out()) {
            (None, None) => true,
            (Some(u), Some(v)) => same_vn(data, Some(u), Some(v), depth),
            _ => false,
        }
}

/// Two varnodes print the same: equal constants, an inline expression of the
/// same shape, one high variable, or one global's storage.
fn same_vn(data: &Funcdata, a: Option<VarnodeId>, b: Option<VarnodeId>, depth: usize) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return a.is_none() && b.is_none() };
    if a == b {
        return true;
    }
    let (Some(x), Some(y)) = (data.vbank().get(a), data.vbank().get(b)) else { return false };
    if x.get_size() != y.get_size() {
        return false;
    }
    if x.is_constant() || y.is_constant() {
        return x.is_constant() && y.is_constant() && x.get_offset() == y.get_offset();
    }
    if x.is_annotation() || y.is_annotation() {
        return false;
    }
    if x.is_implied() || y.is_implied() {
        return x.is_implied()
            && y.is_implied()
            && match (x.get_def(), y.get_def()) {
                (Some(da), Some(db)) => same_op_inputs(data, da, db, depth + 1),
                _ => false,
            };
    }
    if x.get_high().is_some() && x.get_high() == y.get_high() {
        return true;
    }
    // A global prints as its symbol; two locals at one stack address in
    // different high variables print as two names.
    x.is_persist() && y.is_persist() && x.get_addr() == y.get_addr()
}

/// [`same_op`] for the defining op of an inline expression (its output prints
/// as the expression, so only the inputs are compared).
fn same_op_inputs(data: &Funcdata, a: OpId, b: OpId, depth: usize) -> bool {
    let (Some(x), Some(y)) = (data.obank().get(a), data.obank().get(b)) else { return false };
    if x.code() != y.code() || x.num_input() != y.num_input() || depth > MAX_DEPTH {
        return false;
    }
    if matches!(x.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT) {
        return false;
    }
    (0..x.num_input()).all(|s| same_vn(data, x.get_in(s), y.get_in(s), depth))
}

/// For the printer: the ops of a flagged arm leaf that are not printed (its
/// copy of the tail and its `RETURN`), when the match still holds.
pub fn skipped(data: &Funcdata, leaf: BlockId) -> Option<Vec<OpId>> {
    let g = data.sblocks_ref();
    if g.block(leaf).get_flags() & F_TAIL_JOIN == 0 {
        return None;
    }
    let top = tf::top_container(data)?;
    let m = site(data, top)?;
    (m.leaf == leaf).then_some(m.skip)
}
