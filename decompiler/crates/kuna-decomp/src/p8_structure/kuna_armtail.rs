//! (kuna `armtail`) In an optimized function, a block nested in a statement
//! (an `if` arm, a loop body) that ends `if (c) return K; S; return K;` with
//! `K` a constant prints `if (!c) { S } return K;`.
//!
//! Both are the same program: every path through the block returns `K`, and
//! `S` runs exactly when `c` fails.  The binary does not record which one the
//! author wrote; gcc's tail duplication gives the path through `S` an epilogue
//! of its own, while the path that skips `S` jumps to a shared one, so
//! structuring recovers the guard.  `tailform` makes this choice for the
//! function's top-level statements; this pass makes it in nested blocks, where
//! authors wrap the statements (`if (!dirty) { if (verbose) puts(..); return 1;
//! }`).  A print-tree edit, the same as `tailform`'s wrap: the guard's
//! return-only leaf leaves the tree, its condition is negated in place
//! ([`tf::negate`]), the statements after it move into the `if` in order, and
//! a return that shares a basic block with the last statement prints after
//! the `if` from a return-only copy of the leaf.  No op is cloned, reordered or
//! removed.
//!
//! Only the last guard of a block is rewritten (its `S` holds no return), and
//! only when `S` holds no `goto`, `break`, `continue` or label and no guard the
//! `looptest` plan drops.  A void or variable return keeps the guard.

use kuna_base::error::KunaResult;
use kuna_base::types::int4;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::{block_flags, BlockType};
use crate::context::BlockId;
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_tailform::{self as tf, RetKey, F_RET_ONLY, F_RET_SKIP};

/// Bound on the blocks rewritten in one function.
const MAX_EDITS: usize = 64;

pub struct ActionArmTail {
    base: ActionBase,
}

impl ActionArmTail {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionArmTail { base: ActionBase::new(0, "armtail", g) })
    }
}

impl Action for ActionArmTail {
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
        Some(Box::new(ActionArmTail { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if data.sblocks_get_size() == 0
            || !data.get_arch().ret_shape.arm_tail
            || !crate::p8_structure::kuna_retshape::applies(data)
        {
            return 0;
        }
        let edits = run(data);
        self.base_mut().count += edits as int4;
        0
    }
}

/// The site in a block's statements: the guard's index and its value.
fn site(data: &Funcdata, list: &[BlockId], claimed: &[BlockId]) -> Option<usize> {
    let n = list.len();
    if n < 2 {
        return None;
    }
    let key = final_key(data, list[n - 1])?;
    let i = (0..n - 1).rev().find(|&i| tf::guard_key(data, list[i]).is_some())?;
    // A bare final return needs a statement between; a leaf that prints
    // statements before its return is one.
    let bare = tf::bare_return(data, list[n - 1]).is_some();
    if (bare && i + 2 == n) || tf::guard_key(data, list[i]) != Some(key) || claimed.contains(&list[i]) {
        return None;
    }
    let tail = &list[i + 1..n - 1];
    if tail.iter().any(|&t| !movable(data, t, claimed)) {
        return None;
    }
    let last = list[n - 1];
    if tf::labelled(data, last) || tf::truncated(data, last) {
        return None;
    }
    tf::negatable(data, tf::cond_of(data, list[i], &[])).then_some(i)
}

/// The constant the block's last statement returns: a bare `return K;` or a
/// leaf that prints statements and then `return K;`.
fn final_key(data: &Funcdata, last: BlockId) -> Option<RetKey> {
    let key = match tf::bare_return(data, last) {
        Some(k) => k,
        None => {
            let flags = data.sblocks_ref().block(last).get_flags();
            if !tf::is_leaf(data, last) || flags & (F_RET_SKIP | F_RET_ONLY) != 0 {
                return None;
            }
            tf::leaf_return(data, last)?
        }
    };
    matches!(key, RetKey::Const(..)).then_some(key)
}

/// Whether `b` can move into the `if`: no return, no jump out of the
/// structure, no label, no guard the `looptest` plan owns.
fn movable(data: &Funcdata, b: BlockId, claimed: &[BlockId]) -> bool {
    const JUMPS: u32 = block_flags::f_goto_goto
        | block_flags::f_break_goto
        | block_flags::f_continue_goto
        | block_flags::f_interior_gotoout
        | block_flags::f_interior_gotoin;
    let g = data.sblocks_ref();
    let blk = g.block(b);
    if claimed.contains(&b) || blk.get_flags() & JUMPS != 0 || tf::labelled(data, b) || tf::truncated(data, b) {
        return false;
    }
    match blk.get_type() {
        BlockType::Goto | BlockType::MultiGoto => return false,
        BlockType::If if blk.get_if_goto_target().is_some() => return false,
        _ => {}
    }
    if blk.get_copy().is_some() {
        return !tf::has_return(data, b, false);
    }
    blk.get_list().iter().all(|&c| movable(data, c, claimed))
}

fn run(data: &mut Funcdata) -> usize {
    let Some(top) = tf::top_container(data) else { return 0 };
    let none: &[BlockId] = &[];
    let mut claimed: Option<Vec<BlockId>> = None;
    let mut edits = 0;
    for c in crate::p8_structure::kuna_retshape::containers(data) {
        if edits >= MAX_EDITS {
            break;
        }
        if c == top || !data.sblocks_ref().arena.contains_key(c) {
            continue;
        }
        let view = tf::build_view(data, c);
        if site(data, &view.list, none).is_none() {
            continue;
        }
        let loop_test = data.get_arch().ret_shape.loop_test;
        let claimed = claimed.get_or_insert_with(|| tf::claimed_guards(data, loop_test));
        if site(data, &view.list, claimed).is_none() || !tf::materialize(data, c, view) {
            continue;
        }
        let list = data.sblocks_ref().block(c).get_list().to_vec();
        if let Some(i) = site(data, &list, claimed) {
            if wrap(data, c, &list, i) {
                edits += 1;
            }
        }
    }
    edits
}

/// `if (c) return K; S..; return K;` -> `if (!c) { S.. } return K;` in the
/// statements of container `c`.
fn wrap(data: &mut Funcdata, c: BlockId, list: &[BlockId], i: usize) -> bool {
    let n = list.len();
    let g = list[i];
    let cond = data.sblocks_ref().block(g).get_block(0);
    let guard_ret = data.sblocks_ref().block(g).get_block(1);
    let refs = tf::goto_refs(data);
    if refs.contains(&guard_ret) || data.sblocks_ref().block(guard_ret).get_list().iter().any(|b| refs.contains(b)) {
        return false;
    }
    let last = list[n - 1];
    let (body, after) = if tf::bare_return(data, last).is_some() {
        (list[i + 1..n - 1].to_vec(), last)
    } else {
        let Some(bb) = data.sblocks_ref().block(last).get_copy() else { return false };
        data.sblocks_mut().block_mut(last).set_flag(F_RET_SKIP);
        (list[i + 1..n].to_vec(), tf::new_leaf(data, bb, F_RET_ONLY))
    };
    tf::negate(data, cond, true);
    let clause = tf::new_list(data, body);
    data.sblocks_mut().kuna_set_components(g, vec![cond, clause]);
    let mut stmts = list[..=i].to_vec();
    stmts.push(after);
    data.sblocks_mut().kuna_set_components(c, stmts);
    tf::free_subtree(data, guard_ret);
    true
}

/// The `armtail on|off` option.
pub struct OptionArmTail;

impl OptionArmTail {
    pub const NAME: &'static str = "armtail";

    pub fn apply(&self, p1: &str) -> KunaResult<(bool, String)> {
        let val = crate::options::on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, format!("Wrapping the statements after a nested block's last constant guard turned {prop}")))
    }
}
