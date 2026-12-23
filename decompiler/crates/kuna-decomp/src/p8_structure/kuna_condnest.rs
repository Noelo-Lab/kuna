//! (kuna `condstmts nest`) An `&&` operand that prints a call as a statement
//! before its test, in the condition of an `if` without `else`, splits the
//! condition into a nested `if`:
//!
//! ```c
//! if (a[i] == 3 && (r = pick(a + i), r == 1 || r == 0)) return r;
//! // prints as
//! if (a[i] == 3) {
//!   r = pick(a + i);
//!   if (r == 1 || r == 0) return r;
//! }
//! ```
//!
//! `ruleBlockOr` folds such a test block because `BlockBasic::isComplex`
//! counts a call and the branch as two statements, which it allows; once
//! variables are merged the call's result is explicit and prints as a comma
//! statement inside the condition.  Sources write that shape as a nested `if`
//! with the call as a statement of the outer body.  After the tree is final,
//! [`ActionCondNest`] re-spells each such `if (t1 && .. && tn) S` as
//! `if (t1 && .. && t(k-1)) { if (tk && .. && tn) S }`, where tk is the first
//! term whose first leaf prints a call before its test (a term that is an
//! `||` counts by its first operand, whose statements run before the `||`).
//! `tk..tn` run exactly when `t1..t(k-1)` all hold and `S` runs exactly when
//! all hold, in the same order, so no p-code moves: the inverse of
//! [`crate::p8_structure::kuna_nestand`], which joins only tests that print
//! nothing before their comparison and so never undoes this.
//!
//! Kept folded: a call writing the variable the previous test read (the error
//! chain `r == 0 && (r = f()) == 0`), and a single call whose result the test
//! reads (`(v = f()) != 0`), unless it is the first operand of an `||` whose
//! later operands or body read the same variable (`v == 1 || v == 0`, the
//! example above): sources keep the others inside the condition.  Left alone like
//! `nestand` leaves them: an `if` with `else`, an `if` that jumps, one in a
//! `switch` arm or printed as a return, and a chain carrying a label or goto
//! target.  The pass is off under `condfold on|wide`, which asks for the fold.

use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::{block_flags, BlockType};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p8_structure::kuna_boolret::F_BOOL_RET;
use crate::p8_structure::kuna_tailform as tf;

/// Flags of a node that a goto, a label or a hoisted label hangs on.
const HELD: uint4 = block_flags::f_unstructured_targ
    | block_flags::f_interior_gotoout
    | block_flags::f_interior_gotoin
    | block_flags::f_label_bumpup;

/// The print-tree pass.
pub struct ActionCondNest {
    base: ActionBase,
}

impl ActionCondNest {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionCondNest { base: ActionBase::new(0, "condnest", g) })
    }
}

impl Action for ActionCondNest {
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
        Some(Box::new(ActionCondNest { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // `condfold on|wide` asks for these folds, so it keeps them.
        let arch = data.get_arch();
        if !arch.cond_stmts_nest || arch.cond_fold > 0 || data.sblocks_get_size() == 0 {
            return 0;
        }
        let edits = split_all(data);
        self.base_mut().count += edits as int4;
        0
    }
}

/// One planned split of an `if`'s `&&` chain.
struct Split {
    holder: BlockId,
    terms: Vec<BlockId>,
    ands: Vec<BlockId>,
    at: usize,
}

/// Split every such `if` under the root, outer ones first.
fn split_all(data: &mut Funcdata) -> usize {
    let Some(root) = data.sblocks_ref().root else { return 0 };
    let mut refs: Option<Vec<BlockId>> = None;
    let mut edits = 0;
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        while let Some(s) = plan(data, b, &mut refs) {
            data.sblocks_mut().kuna_split_nested_if(b, s.holder, &s.terms, &s.ands, s.at);
            edits += 1;
        }
        stack.extend(data.sblocks_ref().block(b).get_list().iter().copied());
    }
    edits
}

/// The split of `outer`, when it is an `if` without `else` whose `&&` chain
/// has a later term that prints a call before its test.
fn plan(data: &Funcdata, outer: BlockId, refs: &mut Option<Vec<BlockId>>) -> Option<Split> {
    let g = data.sblocks_ref();
    if !tf::plain_if(data, outer) || g.block(outer).get_flags() & F_BOOL_RET != 0 || in_switch_arm(data, outer) {
        return None;
    }
    // A list condition prints its leading members as statements; the test is its last.
    let mut holder = outer;
    let mut chain = g.block(outer).get_block(0);
    while g.block(chain).get_type() == BlockType::Ls && g.block(chain).get_size() > 0 {
        holder = chain;
        chain = g.block(chain).get_block(g.block(chain).get_size() - 1);
    }
    let mut terms = Vec::new();
    let mut ands = Vec::new();
    flatten(data, chain, &mut terms, &mut ands);
    if terms.len() < 2 {
        return None;
    }
    let body = g.block(outer).get_block(1);
    let at = (1..terms.len()).find(|&k| calls_first(data, terms[k], body))?;
    let held = |n: &BlockId| g.block(*n).get_flags() & HELD != 0;
    if held(&outer) || ands.iter().any(held) {
        return None;
    }
    let refs = refs.get_or_insert_with(|| tf::goto_refs(data));
    if ands.iter().any(|n| refs.contains(n)) {
        return None;
    }
    Some(Split { holder, terms, ands, at })
}

/// The terms of the `&&` chain `b`, in order, and its `&&` nodes.
fn flatten(data: &Funcdata, b: BlockId, terms: &mut Vec<BlockId>, ands: &mut Vec<BlockId>) {
    let g = data.sblocks_ref();
    if g.block(b).get_type() == BlockType::Condition && g.block(b).get_condition_opcode() == Some(OpCode::CPUI_BOOL_AND) {
        ands.push(b);
        flatten(data, g.block(b).get_block(0), terms, ands);
        flatten(data, g.block(b).get_block(1), terms, ands);
    } else {
        terms.push(b);
    }
}

/// Whether the first leaf of `term` prints a call as a statement before its
/// test, outside the two shapes kept folded.
fn calls_first(data: &Funcdata, term: BlockId, body: BlockId) -> bool {
    let g = data.sblocks_ref();
    let mut leaf = term;
    while g.block(leaf).get_type() == BlockType::Condition {
        leaf = g.block(leaf).get_block(0);
    }
    if g.block(leaf).get_type() != BlockType::Copy || tf::labelled(data, leaf) || g.block(leaf).get_flags() & HELD != 0 {
        return false;
    }
    let Some(bb) = g.block(leaf).get_copy() else { return false };
    let ops = data.bb_ops(bb);
    let Some(shape) = crate::p8_structure::kuna_condfold::printed_shape(data, &ops) else { return false };
    if shape.stmts < 2 || shape.root_calls == 0 || crate::p8_structure::kuna_condfold::block_carries_comment(data, &ops) {
        return false;
    }
    if reassigns_tested(data, bb, &ops) {
        return false;
    }
    // `(v = f()) == k` stays, unless it leads an `||` whose later operands or
    // body read `v` again.
    !(shape.root_calls == 1
        && tests_call_result(data, &ops)
        && (leaf == term || !(retested(data, term, leaf, &ops) || body_reads(data, body, &ops))))
}

/// Whether an op under `body` reads the variable a call statement of `ops` writes.
fn body_reads(data: &Funcdata, body: BlockId, ops: &[OpId]) -> bool {
    let g = data.sblocks_ref();
    let high = |v: VarnodeId| data.vbank().get(v).and_then(|x| x.get_high());
    let written: Vec<_> = call_stmts(data, ops).into_iter().filter_map(high).collect();
    let mut stack = vec![body];
    while let Some(b) = stack.pop() {
        let blk = g.block(b);
        if blk.get_type() == BlockType::Copy {
            let Some(bb) = blk.get_copy() else { continue };
            for o in data.bb_ops(bb) {
                let Some(op) = data.obank().get(o) else { continue };
                if (0..op.num_input()).filter_map(|i| op.get_in(i)).filter_map(high).any(|h| written.contains(&h)) {
                    return true;
                }
            }
        } else {
            stack.extend(blk.get_list().iter().copied());
        }
    }
    false
}

/// Whether a leaf of the `||` term other than `first` tests the variable
/// `first`'s call statement writes.
fn retested(data: &Funcdata, term: BlockId, first: BlockId, ops: &[OpId]) -> bool {
    let g = data.sblocks_ref();
    let high = |v: VarnodeId| data.vbank().get(v).and_then(|x| x.get_high());
    let written: Vec<_> = call_stmts(data, ops).into_iter().filter_map(high).collect();
    let mut stack = vec![term];
    while let Some(b) = stack.pop() {
        match g.block(b).get_type() {
            BlockType::Condition => stack.extend([g.block(b).get_block(0), g.block(b).get_block(1)]),
            BlockType::Copy if b != first => {
                let Some(tail) = g.block(b).get_copy().and_then(|bb| data.bb_op_tail(bb)) else { return true };
                if test_reads(data, tail).into_iter().filter_map(high).any(|h| written.contains(&h)) {
                    return true;
                }
            }
            BlockType::Copy => {}
            _ => return true,
        }
    }
    false
}

/// The varnodes the condition of CBRANCH `tail` reads, through the implied
/// expressions it prints inline.
fn test_reads(data: &Funcdata, tail: OpId) -> Vec<VarnodeId> {
    let mut out = Vec::new();
    let Some(cond) = data.obank().get(tail).and_then(|t| t.get_in(1)) else { return out };
    let mut work = vec![cond];
    while let Some(v) = work.pop() {
        if out.len() >= 32 {
            break;
        }
        out.push(v);
        let Some(vn) = data.vbank().get(v) else { continue };
        if !vn.is_implied() {
            continue;
        }
        let Some(def) = vn.get_def().and_then(|d| data.obank().get(d)) else { continue };
        work.extend((0..def.num_input()).filter_map(|i| def.get_in(i)));
    }
    out
}

/// The outputs of the calls `ops` prints as statements before its test.
fn call_stmts(data: &Funcdata, ops: &[OpId]) -> Vec<VarnodeId> {
    let Some((_, lead)) = ops.split_last() else { return Vec::new() };
    lead.iter()
        .filter_map(|&o| data.obank().get(o))
        .filter(|op| !op.not_printed() && crate::p8_structure::kuna_volatileshape::is_call(data, op))
        .filter_map(|op| op.get_out())
        .filter(|&out| data.vbank().get(out).is_some_and(|v| !v.is_implied()))
        .collect()
}

/// Whether a call before `bb`'s test writes the variable the test of `bb`'s
/// only predecessor read: an error chain `r == 0 && (r = f(..)) == 0`.
fn reassigns_tested(data: &Funcdata, bb: BlockId, ops: &[OpId]) -> bool {
    let g = data.bblocks_ref();
    if g.block(bb).size_in() != 1 {
        return false;
    }
    let Some(ptail) = data.bb_op_tail(g.block(bb).get_in(0)) else { return false };
    if data.obank().get(ptail).map(|o| o.code()) != Some(OpCode::CPUI_CBRANCH) {
        return false;
    }
    let high = |v: VarnodeId| data.vbank().get(v).and_then(|x| x.get_high());
    let tested: Vec<_> = test_reads(data, ptail).into_iter().filter_map(high).collect();
    call_stmts(data, ops).into_iter().filter_map(high).any(|h| tested.contains(&h))
}

/// Whether `ops`' test reads the result of its one call statement: the source
/// idiom `(v = f(..)) == k`.
fn tests_call_result(data: &Funcdata, ops: &[OpId]) -> bool {
    let calls = call_stmts(data, ops);
    let (Some(&tail), [out]) = (ops.last(), calls.as_slice()) else { return false };
    test_reads(data, tail).contains(out)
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
