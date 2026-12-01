//! (kuna `condfold auto`) `if (a) { if (b) S }`, where neither `if` has an
//! `else`, the outer body is nothing but the inner `if` and nothing prints
//! before the inner test, prints as one condition:
//!
//! ```c
//! if (!gid_nobody && lookup("nobody", &gid_nobody)) gid_nobody = -2;
//! ```
//!
//! The two spellings compile to the same branches at every optimization
//! level, so the binary does not say which one the source has; sources write
//! the `&&` form about four times as often.  The structurer folds such a pair
//! (`ruleBlockOr`) only when `BlockBasic::isComplex` calls the second test
//! simple, a verdict taken before variables are merged, so a test whose call
//! or load ends up inlined into its comparison stays an inner `if`; `condfold`'s
//! chain relaxation does not reach it, because the join after the pair is also
//! entered from the body, and where the two tests leave to different blocks
//! that print the same way there is no pair to fold at all.  After the tree is
//! final, [`ActionNestAnd`] re-spells each such pair, outer pairs first: the
//! outer `if` takes an `&&` condition over its own test and the inner one, and
//! the inner body.  `b` is evaluated exactly when the outer `if` entered its
//! body and `S` runs exactly when both hold, so the statements, their order and
//! the short-circuit are those of the nest; no p-code moves.  In a function the
//! unoptimized detector flags, a nest whose outer test is itself a `&&`/`||`
//! chain stays: there the sources nest after a compound test about as often as
//! they extend it.
//!
//! A leaf in the outer body that prints nothing (a jump the tree already
//! expresses, or a return the printer skips because the function's final
//! return follows) does not count as a second statement and leaves the tree
//! with the inner `if`.  Left alone: an inner test that prints a statement
//! first (it would become a comma expression), a label or goto target on the
//! inner `if`, an inner `if` that jumps (`if (b) goto L;`), a body holding a
//! `do`-`while` the inner test may guard (the printer prints that pair as a
//! `while`), an `if` in a `switch` arm (the printer may print it as a `case`),
//! and an `if` `boolbranch return` prints as a return.

use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::{block_flags, BlockType};
use crate::context::BlockId;
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_boolret::{quiet_leaf, F_BOOL_RET};
use crate::p8_structure::kuna_fatalchain::ChainFold;
use crate::p8_structure::kuna_tailform as tf;

/// Flags of a node that a goto, a label or a hoisted label hangs on.
const HELD: uint4 = block_flags::f_unstructured_targ
    | block_flags::f_interior_gotoout
    | block_flags::f_interior_gotoin
    | block_flags::f_label_bumpup;

/// The print-tree pass.
pub struct ActionNestAnd {
    base: ActionBase,
}

impl ActionNestAnd {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionNestAnd { base: ActionBase::new(0, "nestand", g) })
    }
}

impl Action for ActionNestAnd {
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
        Some(Box::new(ActionNestAnd { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if data.get_arch().cond_fold_chain != ChainFold::Auto || data.sblocks_get_size() == 0 {
            return 0;
        }
        let edits = join_all(data);
        self.base_mut().count += edits as int4;
        0
    }
}

/// What the scan of one function has looked up so far.
#[derive(Default)]
struct Scan {
    refs: Option<Vec<BlockId>>,
    unoptimized: Option<bool>,
}

/// Fold every nest under the root, outer pairs first.
fn join_all(data: &mut Funcdata) -> usize {
    let Some(root) = data.sblocks_ref().root else { return 0 };
    let mut scan = Scan::default();
    let mut edits = 0;
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        while let Some((inner, dropped)) = nest(data, b, &mut scan) {
            data.sblocks_mut().kuna_join_nested_if(b, inner, &dropped);
            edits += 1;
        }
        stack.extend(data.sblocks_ref().block(b).get_list().iter().copied());
    }
    edits
}

/// When `outer` prints `if (a) { if (b) S }`, the inner `if` and the nodes
/// that leave the tree with it: the lists between the two and the leaves
/// beside the inner `if` that print nothing.
fn nest(data: &Funcdata, outer: BlockId, scan: &mut Scan) -> Option<(BlockId, Vec<BlockId>)> {
    let g = data.sblocks_ref();
    if !plain(data, outer) || in_switch_arm(data, outer) {
        return None;
    }
    let mut inner = g.block(outer).get_block(1);
    let mut dropped = Vec::new();
    while matches!(g.block(inner).get_type(), BlockType::Ls | BlockType::Graph) {
        let kids = g.block(inner).get_list();
        let mut printing = kids.iter().copied().filter(|&c| !silent(data, c));
        let (Some(only), None) = (printing.next(), printing.next()) else { break };
        dropped.push(inner);
        dropped.extend(kids.iter().copied().filter(|&c| c != only));
        inner = only;
    }
    if !plain(data, inner) {
        return None;
    }
    let a = g.block(outer).get_block(0);
    let b = g.block(inner).get_block(0);
    if !crate::p8_structure::kuna_switchcond::renders_branch(g, a) || holds_loop(data, g.block(inner).get_block(1)) {
        return None;
    }
    let mut first = b;
    let mut path = vec![b];
    while g.block(first).get_type() == BlockType::Condition {
        first = g.block(first).get_block(0);
        path.push(first);
    }
    if g.block(first).get_type() != BlockType::Copy || tf::labelled(data, first) || !quiet_leaf(data, first) {
        return None;
    }
    let held = |n: &BlockId| g.block(*n).get_flags() & HELD != 0;
    if held(&inner) || dropped.iter().any(held) || path.iter().any(held) {
        return None;
    }
    let refs = scan.refs.get_or_insert_with(|| tf::goto_refs(data));
    if [inner].iter().chain(&dropped).chain(&path).any(|n| refs.contains(n)) {
        return None;
    }
    if g.block(crate::p8_structure::kuna_itecondlist::cond_list_tail(data, a)).get_type() == BlockType::Condition
        && *scan.unoptimized.get_or_insert_with(|| crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data))
    {
        return None;
    }
    Some((inner, dropped))
}

/// An `if` with a body and no `else`, not printed as a return.
fn plain(data: &Funcdata, b: BlockId) -> bool {
    tf::plain_if(data, b) && data.sblocks_ref().block(b).get_flags() & F_BOOL_RET == 0
}

/// Whether the leaf `c` prints nothing: no statement, no label, no comment,
/// at most a jump the tree already expresses or a return the printer skips
/// because the function's final return follows (`tailform`).
fn silent(data: &Funcdata, c: BlockId) -> bool {
    let blk = data.sblocks_ref().block(c);
    let Some(bb) = blk.get_copy() else { return false };
    if blk.get_type() != BlockType::Copy || blk.get_flags() & (HELD | tf::F_RET_ONLY) != 0 || tf::labelled(data, c) {
        return false;
    }
    let skipped = tf::skipped_return(data, c);
    let ops = data.bb_ops(bb);
    ops.iter().all(|&o| {
        Some(o) == skipped
            || data
                .obank()
                .get(o)
                .is_some_and(|op| !tf::op_prints(data, o) && (!op.is_branch() || op.code() == OpCode::CPUI_BRANCH))
    }) && !crate::p8_structure::kuna_condfold::block_carries_comment(data, &ops)
}

/// Whether `b` is a statement of a `switch` arm.
fn in_switch_arm(data: &Funcdata, b: BlockId) -> bool {
    let g = data.sblocks_ref();
    let mut cur = b;
    while let Some(p) = g.block(cur).get_parent() {
        match g.block(p).get_type() {
            BlockType::Switch => return true,
            BlockType::Ls | BlockType::Graph => cur = p,
            _ => return false,
        }
    }
    false
}

/// Whether the body `s` holds a `do`-`while` among its statements.
fn holds_loop(data: &Funcdata, s: BlockId) -> bool {
    let g = data.sblocks_ref();
    match g.block(s).get_type() {
        BlockType::DoWhile => true,
        BlockType::Ls | BlockType::Graph => g.block(s).get_list().iter().any(|&c| holds_loop(data, c)),
        _ => false,
    }
}

#[cfg(test)]
#[path = "kuna_nestand/tests.rs"]
mod tests;
