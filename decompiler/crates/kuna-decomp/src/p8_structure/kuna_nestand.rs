//! (kuna `condfold auto`) `if (a) { if (b) S }`, where neither `if` has an
//! `else`, the outer body is nothing but the inner `if` and nothing prints
//! before the inner test, prints as one condition:
//!
//! ```c
//! if (!gid_nobody && !gname_to_gid("nobody", &gid_nobody)) gid_nobody = -2;
//! ```
//!
//! The two spellings compile to the same branches at every optimization
//! level, so the binary does not say which one the source has; sources write
//! the `&&` form about four times as often.  The structurer folds such a pair
//! (`ruleBlockOr`) only when `BlockBasic::isComplex` calls the second test
//! simple, a verdict taken before variables are merged: a test whose call or
//! load ends up inlined into its comparison stays a nested `if`, and `condfold`'s
//! chain relaxation does not reach it because the join after the pair is also
//! entered from the body.  After the tree is final, [`ActionNestAnd`] re-spells
//! each such pair: the outer `if` takes an `&&` condition over its own test and
//! the inner one, and the inner body.  `a && b` evaluates `b` exactly when the
//! outer `if` entered its body and runs `S` exactly when both hold, so the
//! statements, their order and the short-circuit are those of the nest; no
//! p-code moves.  In a function the unoptimized detector flags, a nest whose
//! outer test is itself a `&&`/`||` chain stays: there the sources nest after
//! a compound test about as often as they extend it.
//!
//! Left alone: an inner test that prints a statement first (it would become a
//! comma expression), a label on the inner `if`, an inner `if` that jumps
//! (`if (b) goto L;`), a body holding a `do`-`while` the inner test guards (the
//! printer turns that pair into a `while`), an `if` that starts a `switch` arm
//! (the printer may print it as a `case`), and the `if`s other print passes
//! mark.

use kuna_base::types::{int4, uint4};

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::{block_flags, BlockType};
use crate::context::BlockId;
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_boolret::{F_BOOL_RET, quiet_leaf};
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
        if data.get_arch().cond_fold_chain != ChainFold::Auto
            || data.sblocks_get_size() == 0
            || std::env::var_os("KUNA_NA_OFF").is_some()
        {
            return 0;
        }
        let edits = join_all(data);
        self.base_mut().count += edits as int4;
        0
    }
}

/// Fold every nest under the root, outer pairs first.
fn join_all(data: &mut Funcdata) -> usize {
    let Some(root) = data.sblocks_ref().root else { return 0 };
    let keep_chains = keep_chains(data);
    let mut refs: Option<Vec<BlockId>> = None;
    let mut edits = 0;
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        while let Some((inner, wrappers)) = nest(data, b, keep_chains, &mut refs) {
            data.sblocks_mut().kuna_join_nested_if(b, inner, &wrappers);
            edits += 1;
        }
        stack.extend(data.sblocks_ref().block(b).get_list().iter().copied());
    }
    edits
}

fn keep_chains(data: &Funcdata) -> bool {
    match std::env::var("KUNA_NA_CHAIN").as_deref() {
        Ok("all") => false,
        Ok("none") => true,
        _ => crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data),
    }
}

/// When `outer` prints `if (a) { if (b) S }`, the inner `if` and the
/// one-element lists between the two.
fn nest(
    data: &Funcdata,
    outer: BlockId,
    keep_chains: bool,
    refs: &mut Option<Vec<BlockId>>,
) -> Option<(BlockId, Vec<BlockId>)> {
    let g = data.sblocks_ref();
    if !plain(data, outer) || in_switch_arm(data, outer) {
        return None;
    }
    let mut inner = g.block(outer).get_block(1);
    let mut wrappers = Vec::new();
    while matches!(g.block(inner).get_type(), BlockType::Ls | BlockType::Graph) && g.block(inner).get_size() == 1 {
        wrappers.push(inner);
        inner = g.block(inner).get_block(0);
    }
    if !plain(data, inner) {
        return None;
    }
    let a = g.block(outer).get_block(0);
    let b = g.block(inner).get_block(0);
    let body = g.block(inner).get_block(1);
    if !crate::p8_structure::kuna_switchcond::renders_branch(g, a) || guards_loop(data, body) {
        return None;
    }
    if keep_chains && g.block(crate::p8_structure::kuna_itecondlist::cond_list_tail(data, a)).get_type() == BlockType::Condition {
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
    if held(&inner) || wrappers.iter().any(held) || path.iter().any(held) {
        return None;
    }
    let refs = refs.get_or_insert_with(|| tf::goto_refs(data));
    if refs.contains(&inner) || wrappers.iter().any(|w| refs.contains(w)) || path.iter().any(|p| refs.contains(p)) {
        return None;
    }
    Some((inner, wrappers))
}

/// An `if` with a body and no `else`, not printed by another pass's form.
fn plain(data: &Funcdata, b: BlockId) -> bool {
    tf::plain_if(data, b) && data.sblocks_ref().block(b).get_flags() & F_BOOL_RET == 0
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

/// Whether the body `s` holds a `do`-`while` among its statements, which the
/// printer may print as a `while` guarded by the test before it.
fn guards_loop(data: &Funcdata, s: BlockId) -> bool {
    let g = data.sblocks_ref();
    match g.block(s).get_type() {
        BlockType::DoWhile => true,
        BlockType::Ls | BlockType::Graph => g.block(s).get_list().iter().any(|&c| guards_loop(data, c)),
        _ => false,
    }
}
