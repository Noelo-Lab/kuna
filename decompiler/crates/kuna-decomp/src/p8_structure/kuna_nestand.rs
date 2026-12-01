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
            probe(data, b, inner);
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
    while matches!(g.block(inner).get_type(), BlockType::Ls | BlockType::Graph) {
        let kids = g.block(inner).get_list();
        let mut printing = kids.iter().copied().filter(|&c| !silent(data, c));
        let (Some(only), None) = (printing.next(), printing.next()) else { break };
        wrappers.push(inner);
        wrappers.extend(kids.iter().copied().filter(|&c| c != only));
        inner = only;
    }
    macro_rules! no {
        ($why:expr) => {{
            if let Ok(path) = std::env::var("KUNA_NA_DEBUG") {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                    let _ = writeln!(f, "{}\t{:#x}\t{}", data.get_name(), data.get_address().get_offset(), $why);
                }
            }
            return None;
        }};
    }
    if g.block(inner).get_type() != BlockType::If {
        if std::env::var_os("KUNA_NA_DEBUG").is_some() {
            let kids: Vec<String> = g.block(inner).get_list().iter().map(|&c| format!("{:?}/{:?}/{:#x}", g.block(c).get_type(), g.block(c).get_copy().map(|bb| data.bb_ops(bb).iter().map(|&o| (data.obank().get(o).map(|x| x.code()), tf::op_prints(data, o))).collect::<Vec<_>>()), g.block(c).get_flags())).collect();
            no!(format!("inner {:?} kids {:?}", g.block(inner).get_type(), kids));
        }
        return None;
    }
    if !plain(data, inner) {
        no!("inner not plain");
    }
    let a = g.block(outer).get_block(0);
    let b = g.block(inner).get_block(0);
    let body = g.block(inner).get_block(1);
    if !crate::p8_structure::kuna_switchcond::renders_branch(g, a) {
        no!("a renders no branch");
    }
    if guards_loop(data, body) {
        no!("guards loop");
    }
    if keep_chains && g.block(crate::p8_structure::kuna_itecondlist::cond_list_tail(data, a)).get_type() == BlockType::Condition {
        no!("a chain");
    }
    let mut first = b;
    let mut path = vec![b];
    while g.block(first).get_type() == BlockType::Condition {
        first = g.block(first).get_block(0);
        path.push(first);
    }
    if g.block(first).get_type() != BlockType::Copy {
        no!("first not copy");
    }
    if tf::labelled(data, first) {
        no!("labelled");
    }
    if !quiet_leaf(data, first) {
        no!("not quiet");
    }
    let held = |n: &BlockId| g.block(*n).get_flags() & HELD != 0;
    if held(&inner) || wrappers.iter().any(held) || path.iter().any(held) {
        no!(format!("held {:#x} {:?}", g.block(inner).get_flags(), path.iter().map(|p| g.block(*p).get_flags()).collect::<Vec<_>>()));
    }
    let refs = refs.get_or_insert_with(|| tf::goto_refs(data));
    if refs.contains(&inner) || wrappers.iter().any(|w| refs.contains(w)) || path.iter().any(|p| refs.contains(p)) {
        no!("refs");
    }
    Some((inner, wrappers))
}

/// Whether the leaf `c` prints nothing: no statement, no label, no comment,
/// at most a jump the structure already expresses or a return the printer
/// skips because the function's final return follows (`tailform`).
fn silent(data: &Funcdata, c: BlockId) -> bool {
    let g = data.sblocks_ref();
    let blk = g.block(c);
    let Some(bb) = blk.get_copy() else { return false };
    if blk.get_type() != BlockType::Copy || blk.get_flags() & (HELD | tf::F_RET_ONLY) != 0 || tf::labelled(data, c) {
        return false;
    }
    let skipped = tf::skipped_return(data, c);
    let ops = data.bb_ops(bb);
    let quiet = ops.iter().all(|&o| {
        Some(o) == skipped
            || data.obank().get(o).is_some_and(|op| {
                !tf::op_prints(data, o) && (!op.is_branch() || op.code() == kuna_num::opcodes::OpCode::CPUI_BRANCH)
            })
    });
    quiet && !crate::p8_structure::kuna_condfold::block_carries_comment(data, &ops)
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

// TEMP probe: what kept the structurer from folding this pair.
fn probe(data: &Funcdata, outer: BlockId, inner: BlockId) {
    let Ok(path) = std::env::var("KUNA_NA_PROBE") else { return };
    let g = data.sblocks_ref();
    let mut first = g.block(inner).get_block(0);
    while g.block(first).get_type() == BlockType::Condition {
        first = g.block(first).get_block(0);
    }
    let Some(bb) = g.block(first).get_copy() else { return };
    let bg = data.bblocks_ref();
    let bbb = bg.block(bb);
    let (jpreds, from) = if bbb.size_in() == 1 {
        let pa = bbb.get_in(0);
        let pb = bg.block(pa);
        if pb.size_out() == 2 {
            let j = if pb.get_out(0) == bb { pb.get_out(1) } else { pb.get_out(0) };
            let other = if bbb.get_out(0) == j || bbb.get_out(1) == j { "shared" } else { "noshare" };
            (bg.block(j).size_in() as i64, other)
        } else {
            (-1, "pa1out")
        }
    } else {
        (-2, "bin")
    };
    let falls = tf::falls_through(data, g.block(inner).get_block(1));
    let chained = crate::p8_structure::kuna_fatalchain::chain_tests(data).contains(&bb);
    let achain = g.block(crate::p8_structure::kuna_itecondlist::cond_list_tail(data, g.block(outer).get_block(0))).get_type() == BlockType::Condition;
    let line = format!(
        "{}\t{}\tunopt={}\tfalls={}\tjpreds={}\t{}\tcomplex_now={}\tin_chain={}\tachain={}\n",
        data.get_name(),
        data.get_address().get_offset(),
        crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data),
        falls,
        jpreds,
        from,
        data.bb_is_complex(bb),
        chained,
        achain
    );
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}
