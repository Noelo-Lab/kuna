//! (kuna) retbranch: in unoptimized code, keep a conditional branch whose two
//! edges reach the same exit block by giving one edge its own copy of the exit.
//! An unoptimizing compiler emits a branch for every source `if`, so such a
//! branch is a source `if (c) return x;` that ends where the code after it
//! would. Without this, `ActionRedundBranch` removes the branch.

use crate::funcdata::Funcdata;
use crate::context::{BlockId, OpId, VarnodeId};
use kuna_num::opcodes::OpCode;

/// Most ops (RETURN included) an exit block may hold to be copied.
const MAX_OPS: usize = 8;

/// Whether `a` and `b` are the same value: one varnode or equal constants.
fn same(data: &Funcdata, a: VarnodeId, b: VarnodeId) -> bool {
    if a == b {
        return true;
    }
    match (data.vbank().get(a), data.vbank().get(b)) {
        (Some(x), Some(y)) => {
            x.is_constant() && y.is_constant() && x.get_size() == y.get_size() && x.get_offset() == y.get_offset()
        }
        _ => false,
    }
}

/// Whether `bl`, reached by both out edges of `bb`, is an exit block that only
/// returns a value: no out edges, at most [`MAX_OPS`] ops, each a COPY,
/// MULTIEQUAL or the final RETURN, and each MULTIEQUAL taking the same value
/// along both edges, so the branch has no effect. An exit that computes is
/// left alone: a rule that merges the two arms into one computation at the
/// join empties them for that reason (`RuleConditionalMove` folding a 0/1
/// select into `return x > 0;` under `boolbranch fold`, the two halves of an
/// unsigned 64-bit integer to float conversion), and copying the exit would
/// undo the merge.
fn copyable(data: &Funcdata, bb: BlockId, bl: BlockId) -> bool {
    let slots = [0, 1].map(|i| data.bblocks_ref().block(bb).get_out_rev_index(i));
    if data.bblocks_ref().block(bl).size_out() != 0 {
        return false;
    }
    let mut cur = data.bb_op_head(bl);
    let mut n = 0;
    let mut last = None;
    while let Some(o) = cur {
        let Some(op) = data.obank().get(o) else { return false };
        n += 1;
        if n > MAX_OPS
            || !matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_RETURN)
        {
            return false;
        }
        if op.code() == OpCode::CPUI_MULTIEQUAL {
            match (op.get_in(slots[0]), op.get_in(slots[1])) {
                (Some(x), Some(y)) if same(data, x, y) => {}
                _ => return false,
            }
        }
        for i in 0..op.num_input() {
            let free = |v: &crate::varnode::Varnode| v.is_free() && !v.is_constant() && !v.is_annotation();
            if op.get_in(i).and_then(|v| data.vbank().get(v)).is_none_or(free) {
                return false;
            }
        }
        last = Some(op.code());
        cur = data.bb_op_next(o);
    }
    last == Some(OpCode::CPUI_RETURN)
}

/// Most ops the condition's expression may span.
const MAX_SLICE: usize = 32;

/// Record the address of every CBRANCH whose target is the next instruction:
/// the skip of a conditionally executed instruction (an ARM IT block, an x86
/// cmov), not a source branch. Run once, right after the flow, with its
/// instruction sizes.
pub(crate) fn record(data: &mut Funcdata, visited: &crate::flow::VisitedMap) {
    let mut skips = std::collections::BTreeSet::new();
    for i in 0..data.bblocks_get_size() {
        let bb = data.bblocks_get_block(i);
        let Some(op) = data.bb_op_tail(bb).and_then(|t| data.obank().get(t)) else { continue };
        if op.code() != OpCode::CPUI_CBRANCH {
            continue;
        }
        let at = op.get_addr();
        let Some(stat) = visited.get(at) else { continue };
        let Some(target) = op.get_in(0).and_then(|v| data.vbank().get(v)) else { continue };
        if target.get_offset() == at.get_offset().wrapping_add(stat.size as u64) {
            skips.insert(at.get_offset());
        }
    }
    data.kuna_skip_branches = skips;
}

/// Whether the condition of `cbranch` reads only values the source could
/// have and decides nothing else: every function input it reaches is a
/// possible parameter, so the `test al,al` that guards a variadic prologue's
/// register save is not kept; and no truth value in it is read outside the
/// condition (a select `RuleConditionalMove` folded into the value returned).
fn source_condition(data: &Funcdata, cbranch: OpId) -> bool {
    let Some(cond) = data.obank().get(cbranch).and_then(|o| o.get_in(1)) else { return false };
    let mut work = vec![cond];
    let mut seen = std::collections::BTreeSet::new();
    let mut ops = std::collections::BTreeSet::from([cbranch]);
    let mut tests = Vec::new();
    while let Some(vn) = work.pop() {
        if !seen.insert(vn) {
            continue;
        }
        if seen.len() > MAX_SLICE {
            return false;
        }
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.is_constant() || v.is_annotation() {
            continue;
        }
        if v.is_input() {
            if !data.get_func_proto().possible_input_param(v.get_addr(), v.get_size()) {
                return false;
            }
            continue;
        }
        let Some(d) = v.get_def() else { return false };
        let Some(def) = data.obank().get(d) else { return false };
        ops.insert(d);
        if def.is_call() {
            continue;
        }
        if def.is_bool_output() {
            tests.push(vn);
        }
        for i in 0..def.num_input() {
            if let Some(x) = def.get_in(i) {
                work.push(x);
            }
        }
    }
    tests.iter().all(|&vn| data.vbank().get(vn).is_some_and(|v| v.descend_iter().all(|r| ops.contains(&r))))
}

/// If `on` and `bb` is a two-way branch of an unoptimized function whose
/// edges both reach one copyable exit block, give its second edge a copy of
/// that block and return `true`.
pub(crate) fn split(data: &mut Funcdata, bb: BlockId, on: bool) -> bool {
    if !on || !crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data) {
        return false;
    }
    let b = data.bblocks_ref().block(bb);
    if b.size_out() != 2 || b.get_out(0) != b.get_out(1) {
        return false;
    }
    let bl = b.get_out(0);
    let Some(cbranch) = data.bb_op_tail(bb) else { return false };
    if data.obank().get(cbranch).is_none_or(|o| {
        o.code() != OpCode::CPUI_CBRANCH || data.kuna_skip_branches.contains(&o.get_addr().get_offset())
    })
        || !source_condition(data, cbranch)
    {
        return false;
    }
    copyable(data, bb, bl) && data.node_split_out_edge(bb, 1).is_ok()
}
