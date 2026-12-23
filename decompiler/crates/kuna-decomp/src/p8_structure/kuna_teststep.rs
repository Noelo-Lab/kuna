//! Test a loop counter's stepped value where the latch tests it before the step
//! (`option testsink step`).
//!
//! A compiler often tests a loop counter against its bound before the latch steps
//! it: x86 `sub $1, %ebx; jae` reads the borrow of the decrement, and `cmp %rdi,
//! %rcx; lea -1(%rcx), %rcx; jne` compares before the address arithmetic.  The latch
//! then holds `f = x != b; x' = x + k; if (f) goto head`, where `x` is the value the
//! header MULTIEQUAL carries and `x'` the value it carries into the next iteration.
//! Once `x` and `x'` merge into one variable, the test reads the variable before
//! the step and prints as a flag, `v2 = v1 != 0; v1 -= 1; } while (v2);`, which
//! `looptest` cannot move to the top.
//!
//! [`ActionTestStep`] runs just before variable merging and rewrites the test to
//! read the stepped value: `x != b` is `x + k != b + k` in the varnode's width
//! (adding `k` modulo 2^w is a bijection), so the comparison becomes `x' != b + k`,
//! placed just ahead of the branch.  It applies when
//! - the branch ends a block `L` that is a predecessor of a block `H`, whose
//!   MULTIEQUAL writes `x` (directly, or through a COPY, INDIRECT or low SUBPIECE)
//!   and reads from `L` the stepped value `x'` (directly, or through a COPY or an
//!   extension);
//! - `x'` is `x + k` (`INT_ADD` or `INT_SUB` of a constant, or `PTRADD` with
//!   constant index and element size) defined in `L`, and neither is in memory;
//! - the test is `INT_EQUAL` or `INT_NOTEQUAL` of `x` and a bound `b`, read only by
//!   that branch, and `b` is a constant or a value defined outside the loop;
//! - the branch is the loop's only exit: a count tested before its step in a loop
//!   that also breaks or returns is mostly the source's own `t-- == 0` timeout.
//! The loop then prints `v1 -= 1; } while (v1 != -1);` and `looptest` can read its
//! test at the top.  Unoptimized functions are left alone.

use std::collections::BTreeSet;

use kuna_base::address::calc_mask;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// \brief Rewrite a latch test of a carried value to test its stepped value.
pub struct ActionTestStep {
    base: ActionBase,
}

impl ActionTestStep {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionTestStep { base: ActionBase::new(0, "teststep", g) })
    }
}

impl Action for ActionTestStep {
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
        Some(Box::new(ActionTestStep { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if !data.get_arch().test_step || crate::p3_dataflow::kuna_unoptimized::is_unoptimized(data) {
            return 0;
        }
        let blocks: Vec<BlockId> = (0..data.bblocks_get_size()).map(|i| data.bblocks_get_block(i)).collect();
        for l in blocks {
            if let Some(plan) = plan(data, l) {
                execute(data, &plan);
                self.base.count += 1;
            }
        }
        0
    }
}

/// One accepted rewrite: the test `test` reads `stepped` against the bound plus `step`.
struct Plan {
    test: OpId,
    branch: OpId,
    /// Slot of the carried value in the test.
    slot: i32,
    stepped: VarnodeId,
    bound: VarnodeId,
    /// How `stepped` is computed from the carried value.
    step: Step,
}

enum Step {
    /// `x + k` in the varnode's width.
    Add(u64),
    /// `PTRADD(x, index, size)`.
    Ptr(VarnodeId, VarnodeId),
}

fn plan(data: &Funcdata, l: BlockId) -> Option<Plan> {
    let branch = data.bb_op_tail(l)?;
    let bo = data.obank().get(branch)?;
    if bo.code() != OpCode::CPUI_CBRANCH {
        return None;
    }
    let f = bo.get_in(1)?;
    let fv = data.vbank().get(f)?;
    let test = fv.get_def()?;
    let to = data.obank().get(test)?;
    if !matches!(to.code(), OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL)
        || to.get_parent() != Some(l)
        || fv.num_descend() != 1
        || fv.is_addr_tied()
        || fv.is_persist()
    {
        return None;
    }
    let bb = data.bblocks_ref();
    let lb = bb.block(l);
    for slot in 0..2 {
        let x = to.get_in(slot)?;
        let b = to.get_in(1 - slot)?;
        let xv = data.vbank().get(x)?;
        if xv.is_constant() || xv.is_addr_tied() || xv.is_persist() {
            continue;
        }
        // x is a MULTIEQUAL output of a successor H of L (or its low piece), and
        // the MULTIEQUAL reads from L the stepped value x' = x + k (or its extension).
        let Some(phi_out) = carried_from(data, x) else { continue };
        let Some(phi) = data.vbank().get(phi_out).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else { continue };
        let Some(h) = phi.get_parent() else { continue };
        if !(0..lb.size_out()).any(|i| lb.get_out(i) == h) {
            continue;
        }
        let hb = bb.block(h);
        let slots: Vec<i32> = (0..hb.size_in()).filter(|&i| hb.get_in(i) == l).collect();
        if slots.len() != 1 {
            continue;
        }
        let Some(fed) = phi.get_in(slots[0]) else { continue };
        let Some(stepped) = stepped_of(data, fed, x) else { continue };
        let Some(sv) = data.vbank().get(stepped) else { continue };
        if sv.is_addr_tied() || sv.is_persist() {
            continue;
        }
        let Some(so) = sv.get_def().and_then(|d| data.obank().get(d)) else { continue };
        if so.get_parent() != Some(l) {
            continue;
        }
        let konst = |v: Option<VarnodeId>| v.and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant()).map(|v| v.get_offset());
        let size = sv.get_size();
        let step = match (so.code(), konst(so.get_in(1))) {
            (OpCode::CPUI_INT_ADD, Some(k)) => Step::Add(k),
            (OpCode::CPUI_INT_SUB, Some(k)) => Step::Add(k.wrapping_neg() & calc_mask(size)),
            (OpCode::CPUI_PTRADD, Some(_)) if konst(so.get_in(2)).is_some() => {
                let (Some(i), Some(sz)) = (so.get_in(1), so.get_in(2)) else { continue };
                Step::Ptr(i, sz)
            }
            _ => continue,
        };
        let Some(body) = natural_loop(data, l, h) else { continue };
        if !invariant(data, b, &body) {
            continue;
        }
        if !single_exit(data, &body, l) {
            continue;
        }
        return Some(Plan { test, branch, slot, stepped, bound: b, step });
    }
    None
}

/// The MULTIEQUAL output `x` is, directly, through a COPY or as its low piece.
fn carried_from(data: &Funcdata, x: VarnodeId) -> Option<VarnodeId> {
    let mut v = x;
    for _ in 0..4 {
        let d = data.obank().get(data.vbank().get(v)?.get_def()?)?;
        match d.code() {
            OpCode::CPUI_MULTIEQUAL => return Some(v),
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => v = d.get_in(0)?,
            OpCode::CPUI_SUBPIECE if data.vbank().get(d.get_in(1)?)?.get_offset() == 0 => v = d.get_in(0)?,
            _ => return None,
        }
    }
    None
}

/// The value `x + k` that reaches the MULTIEQUAL input `fed`, directly or through a
/// COPY or an extension, computed from `x` itself.
fn stepped_of(data: &Funcdata, fed: VarnodeId, x: VarnodeId) -> Option<VarnodeId> {
    let mut v = fed;
    for _ in 0..3 {
        let d = data.obank().get(data.vbank().get(v)?.get_def()?)?;
        match d.code() {
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD => {
                return (d.get_in(0)? == x).then_some(v);
            }
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => v = d.get_in(0)?,
            _ => return None,
        }
    }
    None
}

/// The natural loop of the back edge `l -> h`: the blocks reaching `l` backwards
/// without passing `h`.
fn natural_loop(data: &Funcdata, l: BlockId, h: BlockId) -> Option<BTreeSet<BlockId>> {
    let bb = data.bblocks_ref();
    let mut body: BTreeSet<BlockId> = [h].into_iter().collect();
    let mut stack = vec![l];
    while let Some(x) = stack.pop() {
        if !body.insert(x) {
            continue;
        }
        if body.len() > 4096 {
            return None;
        }
        let xb = bb.block(x);
        stack.extend((0..xb.size_in()).map(|i| xb.get_in(i)));
    }
    Some(body)
}

/// No block of the loop but `l` leaves it.
fn single_exit(data: &Funcdata, body: &BTreeSet<BlockId>, l: BlockId) -> bool {
    let bb = data.bblocks_ref();
    body.iter().all(|&x| {
        let xb = bb.block(x);
        x == l || (0..xb.size_out()).all(|i| body.contains(&xb.get_out(i)))
    })
}

/// `b` is a constant or a value defined outside the loop `body`.
fn invariant(data: &Funcdata, b: VarnodeId, body: &BTreeSet<BlockId>) -> bool {
    let Some(v) = data.vbank().get(b) else { return false };
    if v.is_constant() {
        return true;
    }
    if !v.is_written() {
        return v.is_input() && !v.is_addr_tied() && !v.is_persist();
    }
    let Some(db) = v.get_def().and_then(|d| data.obank().get(d)).and_then(|d| d.get_parent()) else { return false };
    !body.contains(&db)
}

fn execute(data: &mut Funcdata, plan: &Plan) {
    let size = data.vbank().get(plan.bound).unwrap().get_size();
    let addr = data.obank().get(plan.test).unwrap().get_addr().clone();
    let bv = data.vbank().get(plan.bound).unwrap();
    let new_bound = match (&plan.step, bv.is_constant()) {
        (Step::Add(k), true) => {
            let off = bv.get_offset();
            konst_like(data, size, off.wrapping_add(*k), plan.bound)
        }
        (Step::Add(k), false) => {
            let k = *k;
            let op = data.new_op(2, addr);
            data.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
            let c = konst_like(data, size, k, plan.bound);
            data.op_set_input(op, plan.bound, 0).expect("teststep: input");
            data.op_set_input(op, c, 1).expect("teststep: input");
            let out = data.new_unique_out(size, op).expect("teststep: output");
            data.op_insert_before(op, plan.branch);
            out
        }
        (Step::Ptr(i, s), true) => {
            let vb = data.vbank();
            let k = vb.get(*i).unwrap().get_offset().wrapping_mul(vb.get(*s).unwrap().get_offset());
            let off = bv.get_offset();
            konst_like(data, size, off.wrapping_add(k), plan.bound)
        }
        (Step::Ptr(i, s), false) => {
            let (iv, sz) = {
                let vb = data.vbank();
                (vb.get(*i).unwrap().get_offset(), vb.get(*s).unwrap().get_offset())
            };
            let (isz, ssz) = {
                let vb = data.vbank();
                (vb.get(*i).unwrap().get_size(), vb.get(*s).unwrap().get_size())
            };
            let op = data.new_op(3, addr);
            data.op_set_opcode_code(op, OpCode::CPUI_PTRADD);
            let ci = konst_like(data, isz, iv, *i);
            let cs = konst_like(data, ssz, sz, *s);
            data.op_set_input(op, plan.bound, 0).expect("teststep: input");
            data.op_set_input(op, ci, 1).expect("teststep: input");
            data.op_set_input(op, cs, 2).expect("teststep: input");
            let out = data.new_unique_out(size, op).expect("teststep: output");
            data.op_insert_before(op, plan.branch);
            out
        }
    };
    data.op_set_input(plan.test, plan.stepped, plan.slot).expect("teststep: carried");
    data.op_set_input(plan.test, new_bound, 1 - plan.slot).expect("teststep: bound");
    data.op_uninsert(plan.test);
    data.op_insert_before(plan.test, plan.branch);
}

/// A new constant of `size` bytes holding `val`, typed as `like` is.
fn konst_like(data: &mut Funcdata, size: i32, val: u64, like: VarnodeId) -> VarnodeId {
    let c = data.new_constant(size, val & calc_mask(size));
    let ty = data.vbank().get(like).unwrap().get_type().clone();
    data.vn_update_type(c, ty);
    c
}
