//! Boolean normalization, phi/INDIRECT collapse, constant folding and reassociation.
//! Port of `decompiler/cpp/ruleaction.cc` lines 2819-4292.
//!
//! Registration retains upstream definition order; the action pool owns rule
//! state. Opcode changes use canonical TypeOp metadata, and unique outputs use
//! the Funcdata factory so high-variable bookkeeping follows the function state.

use kuna_base::address::calc_mask;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use smallvec::SmallVec;

use crate::action::{ActionGroupList, Rule, RuleSpec};
use crate::expression::AddExpression;
use crate::funcdata::Funcdata;
use crate::op::pcodeop_flags;
use crate::context::{OpId, VarnodeId};
use crate::kuna_fasthash::FxHashMap;

// =============================================================================
// inst-table resolution: OpCode -> TypeOp (canonical typeop.cc table)
// =============================================================================

/// `data.opSetOpcode(op, opc)` with the inst-table resolution folded in: builds
/// the [`TypeOp`] from the canonical table, then routes through the real
/// [`Funcdata::op_set_opcode`].
fn set_opcode(data: &mut Funcdata, op: OpId, opc: OpCode) {
    data.op_set_opcode(op, crate::typeop::seam_type_op_for(opc));
}

// =============================================================================
// Small Funcdata-mediated read helpers (mirror the C++ Varnode/PcodeOp getters)
// =============================================================================

/// `op->getIn(slot)` (panics on a stale op, as the C++ would deref a dangling
/// pointer — an internal invariant).
fn op_in(data: &Funcdata, op: OpId, slot: int4) -> Option<VarnodeId> {
    data.obank().get(op).expect("op_in: stale op").get_in(slot)
}

/// `op->getOut()`.
fn op_out(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    data.obank().get(op).expect("op_out: stale op").get_out()
}

/// `op->code()`.
fn op_code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).expect("op_code: stale op").code()
}

/// `op->numInput()`.
fn op_num_input(data: &Funcdata, op: OpId) -> int4 {
    data.obank().get(op).expect("op_num_input: stale op").num_input()
}

/// `vn->isConstant()`.
fn vn_is_constant(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("vn_is_constant: stale vn").is_constant()
}

/// `vn->isWritten()`.
fn vn_is_written(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("vn_is_written: stale vn").is_written()
}

/// `vn->isFree()`.
fn vn_is_free(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("vn_is_free: stale vn").is_free()
}

/// `vn->getOffset()`.
fn vn_offset(data: &Funcdata, vn: VarnodeId) -> uintb {
    data.vbank().get(vn).expect("vn_offset: stale vn").get_offset()
}

/// `vn->getSize()`.
fn vn_size(data: &Funcdata, vn: VarnodeId) -> int4 {
    data.vbank().get(vn).expect("vn_size: stale vn").get_size()
}

/// `vn->getDef()`.
fn vn_def(data: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    data.vbank().get(vn).expect("vn_def: stale vn").get_def()
}

/// `vn->constantMatch(val)` (C++ `Varnode::constantMatch`, `varnode.cc`):
/// `isConstant() && getOffset()==val`.
fn constant_match(data: &Funcdata, vn: VarnodeId, val: uintb) -> bool {
    data.vbank().get(vn).expect("constant_match: stale vn").constant_match(val)
}

/// `vn->isBooleanValue(useAnnotation)` (C++ `Varnode::isBooleanValue`,
/// `varnode.cc`).  The written case is `def->isCalculatedBool()`; the
/// [`Varnode::is_boolean_value`](crate::varnode::Varnode::is_boolean_value) hook
/// defers that op-graph branch to "the op-aware caller" — these rules ARE that
/// caller, so the written-varnode branch is resolved here through the def op's
/// `isCalculatedBool()`.  The free/annotation cases stay in the varnode method.
fn vn_is_boolean_value(data: &Funcdata, vn: VarnodeId, use_annotation: bool) -> bool {
    if vn_is_written(data, vn) {
        let def = vn_def(data, vn).expect("vn_is_boolean_value: written vn has no def");
        return data
            .obank()
            .get(def)
            .expect("vn_is_boolean_value: stale def op")
            .is_calculated_bool();
    }
    data.vbank().get(vn).expect("vn_is_boolean_value: stale vn").is_boolean_value(use_annotation)
}

/// `vn->getNZMask()`.
fn vn_nzmask(data: &Funcdata, vn: VarnodeId) -> uintb {
    data.vbank().get(vn).expect("vn_nzmask: stale vn").get_nz_mask()
}

/// `vn->isHeritageKnown()`.
fn vn_is_heritage_known(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).expect("vn_is_heritage_known: stale vn").is_heritage_known()
}

/// `vn->setMark()`.
fn vn_set_mark(data: &mut Funcdata, vn: VarnodeId) {
    data.vbank_mut().get_mut(vn).expect("vn_set_mark: stale vn").set_mark();
}

/// `vn->clearMark()`.
fn vn_clear_mark(data: &mut Funcdata, vn: VarnodeId) {
    data.vbank_mut().get_mut(vn).expect("vn_clear_mark: stale vn").clear_mark();
}

// =============================================================================
// RuleBooleanDedup (ruleaction.cc:2819)
// =============================================================================

/// `RuleBooleanDedup` — deduplicate a boolean subexpression shared between the
/// two sides of a `BOOL_AND`/`BOOL_OR` (C++ `RuleBooleanDedup`).
#[derive(Clone, Default)]
pub struct RuleBooleanDedup;

impl Rule for RuleBooleanDedup {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_BOOL_AND, OpCode::CPUI_BOOL_OR]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleBooleanDedup))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn0 = op_in(data, op, 0).expect("RuleBooleanDedup: null in0");
        if !vn_is_written(data, vn0) {
            return 0;
        }
        let vn1 = op_in(data, op, 1).expect("RuleBooleanDedup: null in1");
        if !vn_is_written(data, vn1) {
            return 0;
        }
        let op0 = vn_def(data, vn0).expect("RuleBooleanDedup: vn0 written but no def");
        let opc0 = op_code(data, op0);
        if opc0 != OpCode::CPUI_BOOL_AND && opc0 != OpCode::CPUI_BOOL_OR {
            return 0;
        }
        let op1 = vn_def(data, vn1).expect("RuleBooleanDedup: vn1 written but no def");
        let opc1 = op_code(data, op1);
        if opc1 != OpCode::CPUI_BOOL_AND && opc1 != OpCode::CPUI_BOOL_OR {
            return 0;
        }
        let ins = [
            op_in(data, op0, 0).expect("RuleBooleanDedup: op0 in0"),
            op_in(data, op0, 1).expect("RuleBooleanDedup: op0 in1"),
            op_in(data, op1, 0).expect("RuleBooleanDedup: op1 in0"),
            op_in(data, op1, 1).expect("RuleBooleanDedup: op1 in1"),
        ];
        if vn_is_free(data, ins[0])
            || vn_is_free(data, ins[1])
            || vn_is_free(data, ins[2])
            || vn_is_free(data, ins[3])
        {
            return 0;
        }
        // `isMatch(left,right,isFlip)` == BooleanMatch::evaluate(left,right,1):
        //   same        => isFlip=false, true
        //   complementary=> isFlip=true,  true
        //   otherwise   => false
        // (C++ RuleBooleanDedup::isMatch, ruleaction.cc:2836-2849, now wired to
        // the fully-ported `expression::BooleanMatch::evaluate`).
        let is_match = |data: &Funcdata, left: VarnodeId, right: VarnodeId| -> Option<bool> {
            let val = crate::expression::BooleanMatch::evaluate(left, right, 1, data.vbank(), data.obank());
            if val == crate::expression::boolean_match::same {
                Some(false)
            } else if val == crate::expression::boolean_match::complementary {
                Some(true)
            } else {
                None
            }
        };

        let (isflipped, left_a, right_a, left_o, right_o) = if let Some(f) = is_match(data, ins[0], ins[2]) {
            (f, ins[0], ins[2], ins[1], ins[3])
        } else if let Some(f) = is_match(data, ins[0], ins[3]) {
            (f, ins[0], ins[3], ins[1], ins[2])
        } else if let Some(f) = is_match(data, ins[1], ins[2]) {
            (f, ins[1], ins[2], ins[0], ins[3])
        } else if let Some(f) = is_match(data, ins[1], ins[3]) {
            (f, ins[1], ins[3], ins[0], ins[2])
        } else {
            return 0;
        };
        let central_opc = op_code(data, op);
        let bc_opc: OpCode;
        let final_opc: OpCode;
        let final_a: VarnodeId;
        if isflipped {
            if central_opc == OpCode::CPUI_BOOL_AND
                && opc0 == OpCode::CPUI_BOOL_AND
                && opc1 == OpCode::CPUI_BOOL_AND
            {
                // (A && B) && (!A && C)  => whole expression is false
                set_opcode(data, op, OpCode::CPUI_COPY);
                data.op_remove_input(op, 1);
                let zero = data.new_constant(1, 0);
                data.op_set_input(op, zero, 0).expect("RuleBooleanDedup: opSetInput");
                return 1;
            }
            if central_opc == OpCode::CPUI_BOOL_OR
                && opc0 == OpCode::CPUI_BOOL_OR
                && opc1 == OpCode::CPUI_BOOL_OR
            {
                // (A || B) || (!A || C)  => whole expression is true
                set_opcode(data, op, OpCode::CPUI_COPY);
                data.op_remove_input(op, 1);
                let one = data.new_constant(1, 1);
                data.op_set_input(op, one, 0).expect("RuleBooleanDedup: opSetInput");
                return 1;
            }
            if central_opc == OpCode::CPUI_BOOL_OR && opc0 != opc1 {
                // (A || B) || (!A && C)
                final_a = if opc0 == OpCode::CPUI_BOOL_OR { left_a } else { right_a };
                final_opc = OpCode::CPUI_BOOL_OR;
                bc_opc = OpCode::CPUI_BOOL_OR;
            } else {
                return 0;
            }
        } else if central_opc == opc0 && central_opc == opc1 {
            // (A && B) && (A && C)    or   (A || B) || (A || C)
            final_a = left_a;
            final_opc = central_opc;
            bc_opc = central_opc;
        } else if opc0 == opc1 && central_opc != opc0 {
            // (A && B) || (A && C)    or   (A || B) && (A || C)
            final_a = left_a;
            final_opc = opc0;
            bc_opc = central_opc;
        } else {
            return 0;
        }
        let opaddr = data.obank().get(op).expect("RuleBooleanDedup: stale op").get_addr().clone();
        let bc_op = data.new_op(2, opaddr);
        let tmp = data.new_unique_out_unlaned(1, bc_op).expect("newUniqueOut");
        set_opcode(data, bc_op, bc_opc);
        data.op_set_input(bc_op, left_o, 0).expect("RuleBooleanDedup: opSetInput");
        data.op_set_input(bc_op, right_o, 1).expect("RuleBooleanDedup: opSetInput");
        data.op_insert_before(bc_op, op);
        set_opcode(data, op, final_opc);
        data.op_set_input(op, final_a, 0).expect("RuleBooleanDedup: opSetInput");
        data.op_set_input(op, tmp, 1).expect("RuleBooleanDedup: opSetInput");
        1
    }
}

// =============================================================================
// RuleBooleanNegate (ruleaction.cc:2956)
// =============================================================================

/// `RuleBooleanNegate` — `V == false => !V`, `V == true => V` (C++
/// `RuleBooleanNegate`).
#[derive(Clone, Default)]
pub struct RuleBooleanNegate;

impl Rule for RuleBooleanNegate {
    fn get_op_list(&self) -> Vec<OpCode> {
        // { CPUI_INT_NOTEQUAL, CPUI_INT_EQUAL }
        vec![OpCode::CPUI_INT_NOTEQUAL, OpCode::CPUI_INT_EQUAL]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleBooleanNegate))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let opc = op_code(data, op);
        let constvn = op_in(data, op, 1).expect("RuleBooleanNegate: null in1");
        let subbool = op_in(data, op, 0).expect("RuleBooleanNegate: null in0");
        if !vn_is_constant(data, constvn) {
            return 0;
        }
        let val = vn_offset(data, constvn);
        if (val != 0) && (val != 1) {
            return 0;
        }
        let mut negate = opc == OpCode::CPUI_INT_NOTEQUAL;
        if val == 0 {
            negate = !negate;
        }

        if !vn_is_boolean_value(data, subbool, data.is_type_recovery_on()) {
            return 0;
        }

        data.op_remove_input(op, 1); // Remove second parameter
        data.op_set_input(op, subbool, 0).expect("RuleBooleanNegate: opSetInput"); // Keep original boolean parameter
        if negate {
            set_opcode(data, op, OpCode::CPUI_BOOL_NEGATE);
        } else {
            set_opcode(data, op, OpCode::CPUI_COPY);
        }
        1
    }
}

// =============================================================================
// RuleBoolZext (ruleaction.cc:3000)
// =============================================================================

/// `RuleBoolZext` — simplify boolean expressions of the form `zext(V) * -1`
/// (C++ `RuleBoolZext`).
#[derive(Clone, Default)]
pub struct RuleBoolZext;

impl Rule for RuleBoolZext {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ZEXT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleBoolZext))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let bool_vn1 = op_in(data, op, 0).expect("RuleBoolZext: null in0");
        if !vn_is_boolean_value(data, bool_vn1, data.is_type_recovery_on()) {
            return 0;
        }

        let out0 = op_out(data, op).expect("RuleBoolZext: ZEXT has no output");
        let multop1 = match data.lone_descend(out0) {
            Some(o) => o,
            None => return 0,
        };
        if op_code(data, multop1) != OpCode::CPUI_INT_MULT {
            return 0;
        }
        let m1in1 = op_in(data, multop1, 1).expect("RuleBoolZext: multop1 in1");
        if !vn_is_constant(data, m1in1) {
            return 0;
        }
        let mut coeff = vn_offset(data, m1in1);
        if coeff != calc_mask(vn_size(data, m1in1)) {
            return 0;
        }
        let m1out = op_out(data, multop1).expect("RuleBoolZext: multop1 has no output");
        let size = vn_size(data, m1out);

        // If we reached here, we are Multiplying extended boolean by -1
        let actionop = match data.lone_descend(m1out) {
            Some(o) => o,
            None => return 0,
        };
        match op_code(data, actionop) {
            OpCode::CPUI_INT_ADD => {
                let aoin1 = op_in(data, actionop, 1).expect("RuleBoolZext: actionop in1");
                if !vn_is_constant(data, aoin1) {
                    return 0;
                }
                if vn_offset(data, aoin1) == 1 {
                    let opaddr = data.obank().get(op).expect("RuleBoolZext: stale op").get_addr().clone();
                    let newop = data.new_op(1, opaddr);
                    set_opcode(data, newop, OpCode::CPUI_BOOL_NEGATE); // Negate the boolean
                    let vn = data.new_unique_out_unlaned(1, newop).expect("newUniqueOut");
                    data.op_set_input(newop, bool_vn1, 0).expect("RuleBoolZext: opSetInput");
                    data.op_insert_before(newop, op);
                    data.op_set_input(op, vn, 0).expect("RuleBoolZext: opSetInput");
                    data.op_remove_input(actionop, 1); // eliminate the INT_ADD operator
                    set_opcode(data, actionop, OpCode::CPUI_COPY);
                    let opout = op_out(data, op).expect("RuleBoolZext: op out");
                    data.op_set_input(actionop, opout, 0).expect("RuleBoolZext: opSetInput"); // propagate past the INT_MULT operator
                    return 1;
                }
                0
            }
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                let aoin1 = op_in(data, actionop, 1).expect("RuleBoolZext: actionop in1");
                let mut val = if vn_is_constant(data, aoin1) {
                    vn_offset(data, aoin1)
                } else {
                    return 0;
                };

                // Change comparison of extended boolean to 0 or -1
                // to comparison of unextended boolean to 0 or 1
                if val == coeff {
                    val = 1;
                } else if val != 0 {
                    return 0; // Not comparing with 0 or -1
                }

                data.op_set_input(actionop, bool_vn1, 0).expect("RuleBoolZext: opSetInput");
                let newc = data.new_constant(1, val);
                data.op_set_input(actionop, newc, 1).expect("RuleBoolZext: opSetInput");
                1
            }
            OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
                let opc = match op_code(data, actionop) {
                    OpCode::CPUI_INT_AND => OpCode::CPUI_BOOL_AND,
                    OpCode::CPUI_INT_OR => OpCode::CPUI_BOOL_OR,
                    OpCode::CPUI_INT_XOR => OpCode::CPUI_BOOL_XOR,
                    _ => unreachable!(),
                };

                // Apparently doing logical ops with extended boolean
                // Check that the other side is also an extended boolean
                let ao0 = op_in(data, actionop, 0).expect("RuleBoolZext: actionop in0");
                let ao1 = op_in(data, actionop, 1).expect("RuleBoolZext: actionop in1");
                let multop2 = if Some(multop1) == vn_def(data, ao0) {
                    vn_def(data, ao1)
                } else {
                    vn_def(data, ao0)
                };
                let multop2 = match multop2 {
                    Some(o) => o,
                    None => return 0,
                };
                if op_code(data, multop2) != OpCode::CPUI_INT_MULT {
                    return 0;
                }
                let m2in1 = op_in(data, multop2, 1).expect("RuleBoolZext: multop2 in1");
                if !vn_is_constant(data, m2in1) {
                    return 0;
                }
                coeff = vn_offset(data, m2in1);
                if coeff != calc_mask(size) {
                    return 0;
                }
                let m2in0 = op_in(data, multop2, 0).expect("RuleBoolZext: multop2 in0");
                let zextop2 = match vn_def(data, m2in0) {
                    Some(o) => o,
                    None => return 0,
                };
                if op_code(data, zextop2) != OpCode::CPUI_INT_ZEXT {
                    return 0;
                }
                let bool_vn2 = op_in(data, zextop2, 0).expect("RuleBoolZext: zextop2 in0");
                if !vn_is_boolean_value(data, bool_vn2, data.is_type_recovery_on()) {
                    return 0;
                }

                // Do the boolean calculation on unextended boolean values
                // and then extend the result
                let aoaddr =
                    data.obank().get(actionop).expect("RuleBoolZext: stale actionop").get_addr().clone();
                let newop = data.new_op(2, aoaddr.clone());
                let newres = data.new_unique_out_unlaned(1, newop).expect("newUniqueOut");
                set_opcode(data, newop, opc);
                data.op_set_input(newop, bool_vn1, 0).expect("RuleBoolZext: opSetInput");
                data.op_set_input(newop, bool_vn2, 1).expect("RuleBoolZext: opSetInput");
                data.op_insert_before(newop, actionop);

                let newzext = data.new_op(1, aoaddr);
                let newzout = data.new_unique_out_unlaned(size, newzext).expect("newUniqueOut");
                set_opcode(data, newzext, OpCode::CPUI_INT_ZEXT);
                data.op_set_input(newzext, newres, 0).expect("RuleBoolZext: opSetInput");
                data.op_insert_before(newzext, actionop);

                set_opcode(data, actionop, OpCode::CPUI_INT_MULT);
                data.op_set_input(actionop, newzout, 0).expect("RuleBoolZext: opSetInput");
                let coeffc = data.new_constant(size, coeff);
                data.op_set_input(actionop, coeffc, 1).expect("RuleBoolZext: opSetInput");
                1
            }
            _ => 0,
        }
    }
}

// =============================================================================
// RuleLogic2Bool (ruleaction.cc:3125)
// =============================================================================

/// `RuleLogic2Bool` — `V & W => V && W`, `V | W => V || W` when both inputs are
/// booleans (C++ `RuleLogic2Bool`).
#[derive(Clone, Default)]
pub struct RuleLogic2Bool;

impl Rule for RuleLogic2Bool {
    fn get_op_list(&self) -> Vec<OpCode> {
        // { CPUI_INT_AND, CPUI_INT_OR, CPUI_INT_XOR }
        vec![OpCode::CPUI_INT_AND, OpCode::CPUI_INT_OR, OpCode::CPUI_INT_XOR]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleLogic2Bool))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let bool_vn = op_in(data, op, 0).expect("RuleLogic2Bool: null in0");
        if !vn_is_boolean_value(data, bool_vn, data.is_type_recovery_on()) {
            return 0;
        }
        let in1 = op_in(data, op, 1).expect("RuleLogic2Bool: null in1");
        if vn_is_constant(data, in1) {
            if vn_offset(data, in1) > 1u64 {
                // If one side is a constant 0 or 1, this is boolean
                return 0;
            }
        } else if !vn_is_boolean_value(data, in1, data.is_type_recovery_on()) {
            return 0;
        }
        match op_code(data, op) {
            OpCode::CPUI_INT_AND => set_opcode(data, op, OpCode::CPUI_BOOL_AND),
            OpCode::CPUI_INT_OR => set_opcode(data, op, OpCode::CPUI_BOOL_OR),
            OpCode::CPUI_INT_XOR => set_opcode(data, op, OpCode::CPUI_BOOL_XOR),
            _ => return 0,
        }
        1
    }
}

// =============================================================================
// RuleIndirectCollapse (ruleaction.cc:3168)
// =============================================================================

/// `RuleIndirectCollapse` — remove a `CPUI_INDIRECT` if its blocking PcodeOp is
/// dead (C++ `RuleIndirectCollapse`).
#[derive(Clone, Default)]
pub struct RuleIndirectCollapse;

impl Rule for RuleIndirectCollapse {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INDIRECT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleIndirectCollapse))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let in1 = op_in(data, op, 1).expect("RuleIndirectCollapse: null in1");
        if data.vbank().get(in1).expect("RuleIndirectCollapse: stale in1").get_space().get_type()
            != spacetype::IPTR_IOP
        {
            return 0;
        }
        let indop = match op_from_iop_const(data, in1) {
            Some(o) => o,
            None => return 0,
        };

        // Is the indirect effect gone?
        let indop_dead = data.obank().get(indop).map(|o| o.is_dead()).unwrap_or(true);
        if !indop_dead {
            if op_code(data, indop) == OpCode::CPUI_COPY {
                // STORE resolved to a COPY
                let vn1 = op_out(data, indop).expect("RuleIndirectCollapse: indop COPY out");
                let vn2 = op_out(data, op).expect("RuleIndirectCollapse: op out");
                let res = {
                    let v1 = data.vbank().get(vn1).expect("RuleIndirectCollapse: stale vn1");
                    let v2 = data.vbank().get(vn2).expect("RuleIndirectCollapse: stale vn2");
                    v1.characterize_overlap(v2)
                };
                if res > 0 {
                    // Copy has an effect of some sort
                    if res == 2 {
                        // vn1 and vn2 are the same storage -> Convert INDIRECT to COPY
                        data.op_uninsert(op);
                        data.op_set_input(op, vn1, 0).expect("RuleIndirectCollapse: opSetInput");
                        data.op_remove_input(op, 1);
                        set_opcode(data, op, OpCode::CPUI_COPY);
                        data.op_insert_after(op, indop);
                        return 1;
                    }
                    let contains0 = {
                        let v1 = data.vbank().get(vn1).expect("RuleIndirectCollapse: stale vn1");
                        let v2 = data.vbank().get(vn2).expect("RuleIndirectCollapse: stale vn2");
                        v1.contains(v2) == 0
                    };
                    if contains0 {
                        // Convert INDIRECT to a SUBPIECE
                        let trunc = {
                            let v1 = data.vbank().get(vn1).expect("RuleIndirectCollapse: stale vn1");
                            let v2 = data.vbank().get(vn2).expect("RuleIndirectCollapse: stale vn2");
                            if v1.get_space().is_big_endian() {
                                (v1.get_offset().wrapping_add(v1.get_size() as uintb))
                                    .wrapping_sub(v2.get_offset().wrapping_add(v2.get_size() as uintb))
                            } else {
                                v2.get_offset().wrapping_sub(v1.get_offset())
                            }
                        };
                        data.op_uninsert(op);
                        data.op_set_input(op, vn1, 0).expect("RuleIndirectCollapse: opSetInput");
                        let tc = data.new_constant(4, trunc);
                        data.op_set_input(op, tc, 1).expect("RuleIndirectCollapse: opSetInput");
                        set_opcode(data, op, OpCode::CPUI_SUBPIECE);
                        data.op_insert_after(op, indop);
                        return 1;
                    }
                    // The C++ keeps the INDIRECT here ("not sure what to do"), so the
                    // bytes the COPY writes never reach the slot's later reads.
                    return super::kuna_mergedframestore::resolve_partial(data, op, indop) as int4;
                }
                if super::kuna_mergedframestore::passes_top(data, vn1) {
                    return 0; // The overlap test does not see the bytes past the top
                }
            } else if data
                .vbank()
                .get(op_out(data, op).expect("RuleIndirectCollapse: op out"))
                .expect("RuleIndirectCollapse: stale op out")
                .has_no_local_alias()
            {
                let o = data.obank().get(op).expect("RuleIndirectCollapse: stale op");
                if o.is_indirect_creation() || o.no_indirect_collapse() {
                    return 0;
                }
                let output = data.vbank().get(op_out(data, op).expect("indirect output"))
                    .expect("live indirect output");
                if crate::kuna_octeoneffects::keeps_unaliased_guard(data, indop, output.get_addr(), output.get_size()) {
                    return 0;
                }
                if super::kuna_stackstoreguard::keeps_walk_guard(data, indop, output.get_addr(), output.get_size()) {
                    return 0;
                }
                if data.get_call_specs_index(indop).is_some_and(|index| {
                    crate::kuna_calleeprotostack::declared_pointer_reaches(
                        data, data.get_call_specs(index), output.get_addr(), output.get_size(),
                    )
                }) {
                    return 0;
                }
            } else if data.obank().get(indop).expect("RuleIndirectCollapse: stale indop").uses_spacebase_ptr()
            {
                if op_code(data, indop) == OpCode::CPUI_STORE {
                    // STUB(W4): const LoadGuard *guard = data.getStoreGuard(indop);
                    // getStoreGuard / LoadGuard are the heritage/W4 store-guard
                    // subsystem (not ported).  The C++ keeps the INDIRECT (returns
                    // 0) when the STORE is guarded for op's address OR when there
                    // is no guard yet; with the hook unported the conservative
                    // outcome is identical (keep the INDIRECT).  Recorded as a loss.
                    return 0;
                }
            } else {
                return 0;
            }
        }

        let out = op_out(data, op).expect("RuleIndirectCollapse: op out");
        let in0 = op_in(data, op, 0).expect("RuleIndirectCollapse: op in0");
        if data.obank().get(op).is_some_and(|o| o.get_addlflags() & crate::op::pcodeop_addlflags::kuna_persist_stale != 0) {
            crate::p3_dataflow::kuna_persistcalls::restart_full(data);
        } else if data.obank().get(op).is_some_and(|o| o.get_addlflags() & crate::op::pcodeop_addlflags::kuna_persist_guard != 0) {
            let (addr, size) = {
                let v = data.vbank().get(out).expect("RuleIndirectCollapse: stale op out");
                (v.get_addr().clone(), v.get_size())
            };
            if !crate::p3_dataflow::kuna_persistcalls::guarded(data, op, &addr, size) {
                crate::p3_dataflow::kuna_persistcalls::restart_full(data);
            }
        }
        data.total_replace(out, in0).expect("RuleIndirectCollapse: totalReplace");
        data.op_destroy(op); // Get rid of the INDIRECT
        1
    }
}

/// `PcodeOp::getOpFromConst(vn->getAddr())` for an iop-space annotation Varnode:
/// decode the offset back to the [`OpId`] it encodes (the inverse of
/// `funcdata_varnode::op_iop_encode`, which packs the slotmap key's FFI form).
///
/// STUB(W3-varnode): `funcdata_op.rs` documents the encode side as established by
/// `newVarnodeIop`; this is the matching decode.  Returns `None` if the decoded
/// key is stale (the op was destroyed).
fn op_from_iop_const(data: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    use slotmap::KeyData;
    let off = vn_offset(data, vn);
    let key = OpId::from(KeyData::from_ffi(off));
    if data.obank().get(key).is_some() {
        Some(key)
    } else {
        // The C++ getOpFromConst always yields a live pointer (the INDIRECT and
        // its source share lifetimes); a stale key means the source already went
        // away, which the dead-path branch below treats as "effect is gone".
        None
    }
}

// =============================================================================
// RuleMultiCollapse (ruleaction.cc:3245)
// =============================================================================

/// `RuleMultiCollapse` — collapse a `MULTIEQUAL` whose inputs all trace to the
/// same value (C++ `RuleMultiCollapse`).
///
/// A failed walk keeps its witness: the input slots from the op down to the
/// non-matching branch it stopped at. While every link of that path is still a
/// `MULTIEQUAL` input the walk would expand and its last input is still a branch
/// that matches nothing, the walk would reach that branch again (it is still in
/// the walk's reach, and an earlier stop is a failure too), so the rule answers
/// "no change" without walking a web it walked before. Both that answer and the
/// heritage test's are "no change", so the witness is tried first.
#[derive(Clone, Default)]
pub struct RuleMultiCollapse {
    witness: FxHashMap<OpId, SmallVec<[(OpId, int4); 4]>>,
}

/// How many witnesses' room [`RuleMultiCollapse`] keeps across a reset.
const WITNESSES_KEPT: usize = 1024;

/// How [`RuleMultiCollapse`]'s walk treats one branch `vn` when its defining
/// branch is `def`: skipped (seen), matching, expanded (the `MULTIEQUAL`
/// writing it), or a branch that ends the walk in failure.
enum MultiBranch {
    Skip,
    Match,
    Expand(OpId),
    Mismatch,
}

fn multi_branch(data: &Funcdata, vn: VarnodeId, out: VarnodeId, def: VarnodeId, nofunc: bool) -> MultiBranch {
    if vn == out {
        return MultiBranch::Skip;
    }
    let branch = data.vbank().get(vn).expect("RuleMultiCollapse: stale branch");
    if branch.is_mark() {
        return MultiBranch::Skip;
    }
    if vn == def {
        return MultiBranch::Match;
    }
    if !nofunc
        && !crate::p3_dataflow::kuna_indexaliasguard::keeps_forced_join(data, out, def, vn)
        && !crate::p3_dataflow::kuna_storecopyeffects::joins_word(data, out)
        && crate::expression::functional_equality(def, vn, data.vbank(), data.obank())
    {
        return MultiBranch::Match;
    }
    match branch.get_def() {
        Some(d) if branch.is_written() && op_code(data, d) == OpCode::CPUI_MULTIEQUAL => MultiBranch::Expand(d),
        _ => MultiBranch::Mismatch,
    }
}

impl RuleMultiCollapse {
    /// Test-only: is a failed walk of `op` recorded?
    #[doc(hidden)]
    pub fn has_witness(&self, op: OpId) -> bool {
        self.witness.contains_key(&op)
    }

    /// Does `op`'s recorded witness still end the walk in failure?
    fn fails_again(&self, op: OpId, data: &Funcdata, out: VarnodeId, def: VarnodeId, nofunc: bool) -> bool {
        let Some(path) = self.witness.get(&op) else {
            return false;
        };
        if path.first().map(|&(o, _)| o) != Some(op) {
            return false;
        }
        for (i, &(from, slot)) in path.iter().enumerate() {
            let Some(phi) = data.obank().get(from) else {
                return false;
            };
            if phi.code() != OpCode::CPUI_MULTIEQUAL || slot >= phi.num_input() {
                return false;
            }
            let Some(vn) = phi.get_in(slot) else {
                return false;
            };
            match (multi_branch(data, vn, out, def, nofunc), path.get(i + 1)) {
                (MultiBranch::Expand(next), Some(&(want, _))) if next == want => {}
                (MultiBranch::Mismatch, None) => return true,
                _ => return false,
            }
        }
        false
    }
}

impl Rule for RuleMultiCollapse {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_MULTIEQUAL]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleMultiCollapse::default()))
    }

    /// A function's witnesses mean nothing to the next one, and the rule lives
    /// as long as the program: the table is cut back to [`WITNESSES_KEPT`] so
    /// the largest function's does not stay allocated for the rest of a batch.
    fn reset(&mut self, _data: &mut Funcdata) {
        self.witness.clear();
        self.witness.shrink_to(WITNESSES_KEPT);
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        // Verbatim port of C++ `RuleMultiCollapse::applyOp` (ruleaction.cc:3253).
        // Collapses a MULTIEQUAL whose inputs are all absolutely or functionally
        // equal (the latter via cseFindInBlock).  This is the keystone for
        // spill/reload folding: two per-branch `COPY(reg)` inputs of a phi are
        // functionally equal and get CSE'd into one copy, emptying the COPY
        // blocks so the CFG can structure into `&&`/`||`.
        if super::kuna_smodpow2::recover(op, data) {
            return 1;
        }

        let phi = data.obank().get(op).expect("RuleMultiCollapse: stale op");
        let numinput = phi.num_input();
        let outvn = phi.get_out().expect("RuleMultiCollapse: MULTIEQUAL has no output");
        let mut func_eq = false;
        let mut defcopyr = None;
        let mut fallback = None;

        // Keep the walk's first unmarked branch in case all inputs are phis.
        for i in 0..numinput {
            let copyr = phi.get_in(i).expect("RuleMultiCollapse: null input");
            let branch = data.vbank().get(copyr).expect("RuleMultiCollapse: stale input");
            if !branch.is_written()
                || op_code(data, branch.get_def().expect("written vn has def")) != OpCode::CPUI_MULTIEQUAL
            {
                defcopyr = Some(copyr);
                break;
            }
            if fallback.is_none() && copyr != outvn && !branch.is_mark() {
                fallback = Some(copyr);
            }
        }
        let nofunc = defcopyr.is_none();
        let defcopyr = defcopyr.or(fallback);
        if defcopyr.is_some_and(|def| self.fails_again(op, data, outvn, def, nofunc)) {
            return 0;
        }
        for i in 0..numinput {
            let vi = phi.get_in(i).expect("RuleMultiCollapse: null input");
            if !vn_is_heritage_known(data, vi) {
                return 0; // Everything must be heritaged before collapse
            }
        }

        let defcopyr = defcopyr.expect("RuleMultiCollapse: missing defining branch");
        let mut success = true;
        vn_set_mark(data, outvn);
        let mut skiplist: SmallVec<[VarnodeId; 8]> = SmallVec::new();
        skiplist.push(outvn);

        // C++ `matchlist` as (op, next slot, input count, parent run, parent
        // slot) runs: nothing writes an input during the walk, so a slot read
        // when reached is the value upstream copied.
        let mut matchlist: SmallVec<[(OpId, int4, int4, usize, int4); 8]> = SmallVec::new();
        if numinput > 0 {
            matchlist.push((op, 0, numinput, 0, 0));
        }
        let mut j = 0usize;
        let mut stop: Option<(usize, int4)> = None;

        while j < matchlist.len() {
            let run = j;
            let (from, slot, end, _, _) = matchlist[j];
            if slot + 1 == end {
                j += 1;
            } else {
                matchlist[j].1 = slot + 1;
            }
            let copyr = op_in(data, from, slot).expect("RuleMultiCollapse: null input");
            match multi_branch(data, copyr, outvn, defcopyr, nofunc) {
                MultiBranch::Skip => {}
                MultiBranch::Match => func_eq |= copyr != defcopyr,
                MultiBranch::Expand(newop) => {
                    // A non-matching MULTIEQUAL branch gets one last chance: its
                    // inputs join the list of things to match.
                    skiplist.push(copyr);
                    vn_set_mark(data, copyr);
                    let newin = op_num_input(data, newop);
                    if newin > 0 {
                        matchlist.push((newop, 0, newin, run, slot));
                    }
                }
                MultiBranch::Mismatch => {
                    success = false;
                    stop = Some((run, slot));
                    break;
                }
            }
        }

        if success {
            // C++ iterates `skiplist` (fixed at this point — the collapse body never
            // pushes to it). These copied IDs do not borrow or alias `data`.
            for copyr in skiplist.iter().copied() {
                vn_clear_mark(data, copyr);
                let cur_op = vn_def(data, copyr).expect("skiplist varnode must be written");
                if func_eq {
                    // We have only functional equality.
                    let parent =
                        data.obank().get(cur_op).expect("stale op").get_parent().expect("op parent");
                    let earliest = data.block_earliest_use(parent, copyr);
                    let newop = vn_def(data, defcopyr).expect("defcopyr must be written");
                    // Has newop already been copied in this block?
                    let mut substitute: Option<OpId> = None;
                    let newin = op_num_input(data, newop);
                    for i in 0..newin {
                        let invn = op_in(data, newop, i).expect("newop null input");
                        if !vn_is_constant(data, invn) {
                            substitute = data.cse_find_in_block(newop, invn, parent, earliest);
                            break;
                        }
                    }
                    if let Some(substitute) = substitute {
                        // Already copied: use the copy's output as substitute.
                        let subout = op_out(data, substitute).expect("substitute has no output");
                        data.join_consume(copyr, subout);
                        data.total_replace(copyr, subout).expect("RuleMultiCollapse: totalReplace");
                        data.op_destroy(cur_op);
                    } else {
                        // Otherwise, rewrite cur_op into a copy of newop.
                        let needsreinsert = op_code(data, cur_op) == OpCode::CPUI_MULTIEQUAL;
                        let mut parms: SmallVec<[VarnodeId; 8]> =
                            SmallVec::with_capacity(newin as usize);
                        for i in 0..newin {
                            parms.push(op_in(data, newop, i).expect("newop null input"));
                        }
                        data.op_set_all_input(cur_op, &parms)
                            .expect("RuleMultiCollapse: opSetAllInput");
                        set_opcode(data, cur_op, op_code(data, newop));
                        if needsreinsert {
                            // If the op is no longer a MULTIEQUAL, re-insert it after
                            // any other MULTIEQUAL at the block head.
                            let bl = data
                                .obank()
                                .get(cur_op)
                                .expect("stale op")
                                .get_parent()
                                .expect("op parent");
                            data.op_uninsert(cur_op);
                            data.op_insert_begin(cur_op, bl);
                        }
                    }
                } else {
                    // We have absolute equality: replace all refs to copyr with
                    // defcopyr and destroy the MULTIEQUAL.
                    data.total_replace(copyr, defcopyr).expect("RuleMultiCollapse: totalReplace");
                    data.op_destroy(cur_op);
                }
            }
            return 1;
        }

        // Failure: clear out any marks we put down.
        for v in skiplist.iter().copied() {
            vn_clear_mark(data, v);
        }
        if let Some((mut run, slot)) = stop {
            let mut path: SmallVec<[(OpId, int4); 4]> = SmallVec::new();
            path.push((matchlist[run].0, slot));
            while run != 0 {
                let (_, _, _, parent, parent_slot) = matchlist[run];
                path.push((matchlist[parent].0, parent_slot));
                run = parent;
            }
            path.reverse();
            self.witness.insert(op, path);
        }
        0
    }
}

// =============================================================================
// RuleSborrow (ruleaction.cc:3364)
// =============================================================================

/// `RuleSborrow` — simplify signed comparisons using `INT_SBORROW` (C++
/// `RuleSborrow`).
#[derive(Clone, Default)]
pub struct RuleSborrow;

impl Rule for RuleSborrow {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_SBORROW]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleSborrow))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let bvn = op_in(data, op, 1).expect("RuleSborrow: null in1");
        // Neither subtracting zero nor subtracting an SSA value from itself can overflow.
        if (vn_is_constant(data, bvn) && vn_offset(data, bvn) == 0) || op_in(data, op, 0) == Some(bvn) {
            set_opcode(data, op, OpCode::CPUI_COPY);
            let z = data.new_constant(1, 0);
            data.op_set_input(op, z, 0).expect("RuleSborrow: opSetInput");
            data.op_remove_input(op, 1);
            return 1;
        }
        let svn = op_out(data, op).expect("RuleSborrow: null out");
        let avn = op_in(data, op, 0).expect("RuleSborrow: null in0");
        let descend: Vec<OpId> = data
            .vbank()
            .get(svn)
            .map(|v| v.descend_iter().collect())
            .unwrap_or_default();
        for compop in descend {
            let compc = op_code(data, compop);
            if compc != OpCode::CPUI_INT_EQUAL && compc != OpCode::CPUI_INT_NOTEQUAL {
                continue;
            }
            let comp_in0 = op_in(data, compop, 0).expect("RuleSborrow: null compop in0");
            let cvn = if comp_in0 == svn {
                op_in(data, compop, 1).expect("RuleSborrow: null compop in1")
            } else {
                comp_in0
            };
            if !vn_is_written(data, cvn) {
                continue;
            }
            let signop = vn_def(data, cvn).expect("RuleSborrow: written cvn has no def");
            if op_code(data, signop) != OpCode::CPUI_INT_SLESS {
                continue;
            }
            let sign_in0 = op_in(data, signop, 0).expect("RuleSborrow: null signop in0");
            let sign_in1 = op_in(data, signop, 1).expect("RuleSborrow: null signop in1");
            let zside: int4 = if !constant_match(data, sign_in0, 0) {
                if !constant_match(data, sign_in1, 0) {
                    continue;
                }
                1
            } else {
                0
            };
            let xvn = op_in(data, signop, 1 - zside).expect("RuleSborrow: null signop xvn");
            if !vn_is_written(data, xvn) {
                continue;
            }
            let mut expr1 = AddExpression::new();
            expr1.gather_two_terms_subtract(avn, bvn, data.vbank(), data.obank());
            let mut expr2 = AddExpression::new();
            expr2.gather_two_terms_root(xvn, data.vbank(), data.obank());
            if !expr1.is_equivalent(&expr2, data.vbank(), data.obank()) {
                continue;
            }
            if compc == OpCode::CPUI_INT_NOTEQUAL {
                // Replace all this with simple less than
                set_opcode(data, compop, OpCode::CPUI_INT_SLESS);
                data.op_set_input(compop, avn, 1 - zside).expect("RuleSborrow: opSetInput");
                data.op_set_input(compop, bvn, zside).expect("RuleSborrow: opSetInput");
            } else {
                set_opcode(data, compop, OpCode::CPUI_INT_SLESSEQUAL);
                data.op_set_input(compop, avn, zside).expect("RuleSborrow: opSetInput");
                data.op_set_input(compop, bvn, 1 - zside).expect("RuleSborrow: opSetInput");
            }
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleScarry (ruleaction.cc:3433)
// =============================================================================

/// `RuleScarry` — simplify signed comparisons using `INT_SCARRY` (C++
/// `RuleScarry`).
#[derive(Clone, Default)]
pub struct RuleScarry;

impl Rule for RuleScarry {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_SCARRY]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleScarry))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        // (svn is dereferenced only in the descend loop below, so read it after
        // the trivial-case early-out — the C++ never touches getOut() there.)
        let mut avn = op_in(data, op, 0).expect("RuleScarry: null in0");
        let mut bvn = op_in(data, op, 1).expect("RuleScarry: null in1");

        // Check for trivial case: scarry(V,0) => false (either operand zero)
        if (vn_is_constant(data, bvn) && vn_offset(data, bvn) == 0)
            || (vn_is_constant(data, avn) && vn_offset(data, avn) == 0)
        {
            set_opcode(data, op, OpCode::CPUI_COPY);
            let z = data.new_constant(1, 0);
            data.op_set_input(op, z, 0).expect("RuleScarry: opSetInput");
            data.op_remove_input(op, 1);
            return 1;
        }
        let svn = op_out(data, op).expect("RuleScarry: null out");
        // One side must be constant.
        if !vn_is_constant(data, bvn) {
            if !vn_is_constant(data, avn) {
                return 0;
            }
            // Swap so bvn is the constant.
            avn = bvn;
            bvn = op_in(data, op, 0).expect("RuleScarry: null in0");
            let mask = calc_mask(vn_size(data, bvn));
            let val = mask ^ (mask >> 1);
            if val == vn_offset(data, bvn) {
                return 0; // Rule does not work if bvn is the integer minimum
            }
        }
        let descend: Vec<OpId> = data
            .vbank()
            .get(svn)
            .map(|v| v.descend_iter().collect())
            .unwrap_or_default();
        for compop in descend {
            let compc = op_code(data, compop);
            if compc != OpCode::CPUI_INT_EQUAL && compc != OpCode::CPUI_INT_NOTEQUAL {
                continue;
            }
            let comp_in0 = op_in(data, compop, 0).expect("RuleScarry: null compop in0");
            let cvn = if comp_in0 == svn {
                op_in(data, compop, 1).expect("RuleScarry: null compop in1")
            } else {
                comp_in0
            };
            if !vn_is_written(data, cvn) {
                continue;
            }
            let signop = vn_def(data, cvn).expect("RuleScarry: written cvn has no def");
            if op_code(data, signop) != OpCode::CPUI_INT_SLESS {
                continue;
            }
            let sign_in0 = op_in(data, signop, 0).expect("RuleScarry: null signop in0");
            let sign_in1 = op_in(data, signop, 1).expect("RuleScarry: null signop in1");
            let zside: int4 = if !constant_match(data, sign_in0, 0) {
                if !constant_match(data, sign_in1, 0) {
                    continue;
                }
                1
            } else {
                0
            };
            let xvn = op_in(data, signop, 1 - zside).expect("RuleScarry: null signop xvn");
            if !vn_is_written(data, xvn) {
                continue;
            }
            let mut expr1 = AddExpression::new();
            expr1.gather_two_terms_add(avn, bvn, data.vbank(), data.obank());
            let mut expr2 = AddExpression::new();
            expr2.gather_two_terms_root(xvn, data.vbank(), data.obank());
            if !expr1.is_equivalent(&expr2, data.vbank(), data.obank()) {
                continue;
            }
            let bsize = vn_size(data, bvn);
            let newval = (0u64.wrapping_sub(vn_offset(data, bvn))) & calc_mask(bsize);
            let new_const = data.new_constant(bsize, newval);

            if compc == OpCode::CPUI_INT_NOTEQUAL {
                set_opcode(data, compop, OpCode::CPUI_INT_SLESS);
                data.op_set_input(compop, avn, 1 - zside).expect("RuleScarry: opSetInput");
                data.op_set_input(compop, new_const, zside).expect("RuleScarry: opSetInput");
            } else {
                set_opcode(data, compop, OpCode::CPUI_INT_SLESSEQUAL);
                data.op_set_input(compop, avn, zside).expect("RuleScarry: opSetInput");
                data.op_set_input(compop, new_const, 1 - zside).expect("RuleScarry: opSetInput");
            }
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleTrivialShift (ruleaction.cc:3515)
// =============================================================================

/// `RuleTrivialShift` — `V << 0 => V`, `V << #64 => 0` (C++ `RuleTrivialShift`).
/// (kuna) `V s>> #64 => V s>> #63`: every bit is the sign bit either way, and C
/// defines no shift by the width of the promoted operand.
///
/// kuna also folds `0 << V => 0`, which holds for every count and direction,
/// unless the shift shows an undeclared prototype ([`crate::kuna_zeroshift`]).
#[derive(Clone, Default)]
pub struct RuleTrivialShift;

impl Rule for RuleTrivialShift {
    fn get_op_list(&self) -> Vec<OpCode> {
        // { CPUI_INT_LEFT, CPUI_INT_RIGHT, CPUI_INT_SRIGHT }
        vec![OpCode::CPUI_INT_LEFT, OpCode::CPUI_INT_RIGHT, OpCode::CPUI_INT_SRIGHT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleTrivialShift))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let in0 = op_in(data, op, 0).expect("RuleTrivialShift: null in0");
        if vn_is_constant(data, in0)
            && vn_offset(data, in0) == 0
            && !crate::kuna_zeroshift::shows_prototype(data, op)
        {
            data.op_remove_input(op, 1);
            set_opcode(data, op, OpCode::CPUI_COPY);
            return 1;
        }
        let constvn = op_in(data, op, 1).expect("RuleTrivialShift: null in1");
        if !vn_is_constant(data, constvn) {
            return 0; // Must shift by a constant
        }
        let val = vn_offset(data, constvn);
        if val != 0 {
            let bits = (8 * vn_size(data, in0)) as uintb;
            if val < bits {
                return 0;
            }
            if op_code(data, op) == OpCode::CPUI_INT_SRIGHT {
                let int = data.get_arch().types().map_or(4, |t| t.get_size_of_int());
                if val < (8 * int) as uintb {
                    return 0;
                }
                let most = data.new_constant(vn_size(data, constvn), bits - 1);
                data.op_set_input(op, most, 1).expect("RuleTrivialShift: opSetInput");
                return 1;
            }
            let replace = data.new_constant(vn_size(data, in0), 0);
            data.op_set_input(op, replace, 0).expect("RuleTrivialShift: opSetInput");
        }
        data.op_remove_input(op, 1);
        set_opcode(data, op, OpCode::CPUI_COPY);
        1
    }
}

// =============================================================================
// RuleSignShift (ruleaction.cc:3543)
// =============================================================================

/// `RuleSignShift` — normalize sign-bit extraction `V >> 0x1f => (V s>> 0x1f) *
/// -1` when it feeds arithmetic/comparison (C++ `RuleSignShift`).
#[derive(Clone, Default)]
pub struct RuleSignShift;

impl Rule for RuleSignShift {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_RIGHT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleSignShift))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let const_vn = op_in(data, op, 1).expect("RuleSignShift: null in1");
        if !vn_is_constant(data, const_vn) {
            return 0;
        }
        let val = vn_offset(data, const_vn);
        let in_vn = op_in(data, op, 0).expect("RuleSignShift: null in0");
        if val != (8 * vn_size(data, in_vn) - 1) as uintb {
            return 0;
        }
        if vn_is_free(data, in_vn) {
            return 0;
        }

        let mut do_conversion = false;
        let out_vn = op_out(data, op).expect("RuleSignShift: op out");
        // while iterating descendants: a re-entrant-safe snapshot (the C++ holds a
        // live const_iterator it pre-increments; we snapshot the descend list).
        for arith_op in data.descend_snapshot(out_vn) {
            match op_code(data, arith_op) {
                OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                    let a1 = op_in(data, arith_op, 1).expect("RuleSignShift: arithOp in1");
                    if vn_is_constant(data, a1) {
                        do_conversion = true;
                    }
                }
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_MULT => {
                    do_conversion = true;
                }
                _ => {}
            }
            if do_conversion {
                break;
            }
        }
        if !do_conversion {
            return 0;
        }
        let opaddr = data.obank().get(op).expect("RuleSignShift: stale op").get_addr().clone();
        let shift_op = data.new_op(2, opaddr);
        set_opcode(data, shift_op, OpCode::CPUI_INT_SRIGHT);
        let unique_vn = data.new_unique_out_unlaned(vn_size(data, in_vn), shift_op).expect("newUniqueOut");
        data.op_set_input(op, unique_vn, 0).expect("RuleSignShift: opSetInput");
        let mask = data.new_constant(vn_size(data, in_vn), calc_mask(vn_size(data, in_vn)));
        data.op_set_input(op, mask, 1).expect("RuleSignShift: opSetInput");
        set_opcode(data, op, OpCode::CPUI_INT_MULT);
        data.op_set_input(shift_op, in_vn, 0).expect("RuleSignShift: opSetInput");
        data.op_set_input(shift_op, const_vn, 1).expect("RuleSignShift: opSetInput");
        data.op_insert_before(shift_op, op);
        1
    }
}

// =============================================================================
// RuleTestSign (ruleaction.cc:3601)
// =============================================================================

/// `RuleTestSign` — convert a sign-bit test to a signed comparison `(V s>> 0x1f)
/// != 0 => V s< 0` (C++ `RuleTestSign`).
#[derive(Clone, Default)]
pub struct RuleTestSign;

impl RuleTestSign {
    /// `RuleTestSign::findComparisons` (ruleaction.cc:3615): trace `vn` to the
    /// `INT_EQUAL`/`INT_NOTEQUAL` ops that compare it to a constant.
    fn find_comparisons(data: &Funcdata, vn: VarnodeId, res: &mut Vec<OpId>) {
        for cmpop in data.descend_snapshot(vn) {
            let opc = op_code(data, cmpop);
            if opc == OpCode::CPUI_INT_EQUAL || opc == OpCode::CPUI_INT_NOTEQUAL {
                let c1 = op_in(data, cmpop, 1).expect("RuleTestSign: cmp in1");
                if vn_is_constant(data, c1) {
                    res.push(cmpop);
                }
            }
        }
    }
}

impl Rule for RuleTestSign {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_SRIGHT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleTestSign))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let const_vn = op_in(data, op, 1).expect("RuleTestSign: null in1");
        if !vn_is_constant(data, const_vn) {
            return 0;
        }
        let val = vn_offset(data, const_vn);
        let in_vn = op_in(data, op, 0).expect("RuleTestSign: null in0");
        if val != (8 * vn_size(data, in_vn) - 1) as uintb {
            return 0;
        }
        let out_vn = op_out(data, op).expect("RuleTestSign: op out");

        if vn_is_free(data, in_vn) {
            return 0;
        }
        let mut compare_ops: Vec<OpId> = Vec::new();
        Self::find_comparisons(data, out_vn, &mut compare_ops);
        let mut result_code = 0;
        for compare_op in compare_ops {
            let comp_vn = op_in(data, compare_op, 0).expect("RuleTestSign: comp in0");
            let comp_size = vn_size(data, comp_vn);

            let offset = vn_offset(data, op_in(data, compare_op, 1).expect("RuleTestSign: comp in1"));
            let mut sgn: int4 = if offset == 0 {
                1
            } else if offset == calc_mask(comp_size) {
                -1
            } else {
                continue;
            };
            if op_code(data, compare_op) == OpCode::CPUI_INT_NOTEQUAL {
                sgn = -sgn; // Complement the domain
            }

            let zero_vn = data.new_constant(vn_size(data, in_vn), 0);
            if sgn == 1 {
                data.op_set_input(compare_op, in_vn, 1).expect("RuleTestSign: opSetInput");
                data.op_set_input(compare_op, zero_vn, 0).expect("RuleTestSign: opSetInput");
                set_opcode(data, compare_op, OpCode::CPUI_INT_SLESSEQUAL);
            } else {
                data.op_set_input(compare_op, in_vn, 0).expect("RuleTestSign: opSetInput");
                data.op_set_input(compare_op, zero_vn, 1).expect("RuleTestSign: opSetInput");
                set_opcode(data, compare_op, OpCode::CPUI_INT_SLESS);
            }
            result_code = 1;
        }
        result_code
    }
}

// =============================================================================
// RuleIdentityEl (ruleaction.cc:3678)
// =============================================================================

/// `RuleIdentityEl` — collapse operations using their identity element `V + 0 =>
/// V`, `V * 1 => V`, etc. (C++ `RuleIdentityEl`).
#[derive(Clone, Default)]
pub struct RuleIdentityEl;

impl Rule for RuleIdentityEl {
    fn get_op_list(&self) -> Vec<OpCode> {
        // { CPUI_INT_ADD, CPUI_INT_XOR, CPUI_INT_OR, CPUI_BOOL_XOR, CPUI_BOOL_OR, CPUI_INT_MULT }
        vec![
            OpCode::CPUI_INT_ADD,
            OpCode::CPUI_INT_XOR,
            OpCode::CPUI_INT_OR,
            OpCode::CPUI_BOOL_XOR,
            OpCode::CPUI_BOOL_OR,
            OpCode::CPUI_INT_MULT,
        ]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleIdentityEl))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let constvn = op_in(data, op, 1).expect("RuleIdentityEl: null in1");
        if !vn_is_constant(data, constvn) {
            return 0;
        }
        let val = vn_offset(data, constvn);
        if (val == 0) && (op_code(data, op) != OpCode::CPUI_INT_MULT) {
            set_opcode(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 1); // Remove identity from operation
            return 1;
        }
        if op_code(data, op) != OpCode::CPUI_INT_MULT {
            return 0;
        }
        if val == 1 {
            set_opcode(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 1);
            return 1;
        }
        if val == 0 {
            // Multiply by zero
            set_opcode(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 0);
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleShift2Mult (ruleaction.cc:3723)
// =============================================================================

/// `RuleShift2Mult` — `V << 2 => V * 4` when the result feeds arithmetic (C++
/// `RuleShift2Mult`).
#[derive(Clone, Default)]
pub struct RuleShift2Mult;

impl Rule for RuleShift2Mult {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_LEFT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleShift2Mult))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let mut flag = 0;
        let vn = op_out(data, op).expect("RuleShift2Mult: op out");
        let constvn = op_in(data, op, 1).expect("RuleShift2Mult: null in1");
        if !vn_is_constant(data, constvn) {
            return 0; // Shift amount must be a constant
        }
        let val = vn_offset(data, constvn) as int4;
        if val >= 32 {
            // FIXME: arbitrary -- this big is probably not an arithmetic multiply
            return 0;
        }
        let in0 = op_in(data, op, 0).expect("RuleShift2Mult: null in0");
        let mut arithop = vn_def(data, in0);
        // C++: the loop probes arithop then steps desc.
        let descend = data.descend_snapshot(vn);
        let mut desc_idx = 0;
        loop {
            if let Some(ao) = arithop {
                let opc = op_code(data, ao);
                if opc == OpCode::CPUI_INT_ADD
                    || opc == OpCode::CPUI_INT_SUB
                    || opc == OpCode::CPUI_INT_MULT
                {
                    flag = 1;
                    break;
                }
            }
            if desc_idx == descend.len() {
                break;
            }
            arithop = Some(descend[desc_idx]);
            desc_idx += 1;
        }

        if flag == 0 {
            return 0;
        }
        let newconst = data.new_constant(vn_size(data, vn), 1u64 << val);
        data.op_set_input(op, newconst, 1).expect("RuleShift2Mult: opSetInput");
        set_opcode(data, op, OpCode::CPUI_INT_MULT);
        1
    }
}

// =============================================================================
// RuleShiftPiece (ruleaction.cc:3772)
// =============================================================================

/// `RuleShiftPiece` — convert "shift and add" to `PIECE`:
/// `(zext(V) << 16) + zext(W) => concat(V,W)` (C++ `RuleShiftPiece`).
#[derive(Clone, Default)]
pub struct RuleShiftPiece;

impl Rule for RuleShiftPiece {
    fn get_op_list(&self) -> Vec<OpCode> {
        // push_back INT_OR, INT_XOR, INT_ADD (in this order)
        vec![OpCode::CPUI_INT_OR, OpCode::CPUI_INT_XOR, OpCode::CPUI_INT_ADD]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleShiftPiece))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let mut vn1 = op_in(data, op, 0).expect("RuleShiftPiece: null in0");
        if !vn_is_written(data, vn1) {
            return 0;
        }
        let mut vn2 = op_in(data, op, 1).expect("RuleShiftPiece: null in1");
        if !vn_is_written(data, vn2) {
            return 0;
        }
        let mut shiftop = vn_def(data, vn1).expect("RuleShiftPiece: vn1 def");
        let mut zextloop = vn_def(data, vn2).expect("RuleShiftPiece: vn2 def");
        if op_code(data, shiftop) != OpCode::CPUI_INT_LEFT {
            if op_code(data, zextloop) != OpCode::CPUI_INT_LEFT {
                return 0;
            }
            std::mem::swap(&mut zextloop, &mut shiftop);
        }
        let shin1 = op_in(data, shiftop, 1).expect("RuleShiftPiece: shiftop in1");
        if !vn_is_constant(data, shin1) {
            return 0;
        }
        vn1 = op_in(data, shiftop, 0).expect("RuleShiftPiece: shiftop in0");
        if !vn_is_written(data, vn1) {
            return 0;
        }
        let zexthiop = vn_def(data, vn1).expect("RuleShiftPiece: vn1 def");
        if op_code(data, zexthiop) != OpCode::CPUI_INT_ZEXT
            && op_code(data, zexthiop) != OpCode::CPUI_INT_SEXT
        {
            return 0;
        }
        vn1 = op_in(data, zexthiop, 0).expect("RuleShiftPiece: zexthiop in0");
        if vn_is_constant(data, vn1) {
            if (vn_size(data, vn1) as usize) < std::mem::size_of::<uintb>() {
                return 0; // Normally we let ZEXT of a constant collapse naturally
            }
            // But if the ZEXTed constant is too big, this won't happen
        } else if vn_is_free(data, vn1) {
            return 0;
        }
        let sa = vn_offset(data, shin1) as int4;
        let concatsize = sa + 8 * vn_size(data, vn1);
        let op_out_size = vn_size(data, op_out(data, op).expect("RuleShiftPiece: op out"));
        if op_out_size * 8 < concatsize {
            return 0;
        }
        if op_code(data, zextloop) != OpCode::CPUI_INT_ZEXT {
            // Special case triggered by CDQ: IDIV (interacts with RuleSubZext)
            if !vn_is_written(data, vn1) {
                return 0;
            }
            let r_shift_op = vn_def(data, vn1).expect("RuleShiftPiece: vn1 def");
            if op_code(data, r_shift_op) != OpCode::CPUI_INT_SRIGHT {
                return 0;
            }
            let rsh1 = op_in(data, r_shift_op, 1).expect("RuleShiftPiece: rShiftOp in1");
            if !vn_is_constant(data, rsh1) {
                return 0;
            }
            vn2 = op_in(data, r_shift_op, 0).expect("RuleShiftPiece: rShiftOp in0");
            if !vn_is_written(data, vn2) {
                return 0;
            }
            let subop = vn_def(data, vn2).expect("RuleShiftPiece: vn2 def");
            if op_code(data, subop) != OpCode::CPUI_SUBPIECE {
                return 0; // SUBPIECE connects high and low parts
            }
            if vn_offset(data, op_in(data, subop, 1).expect("RuleShiftPiece: subop in1")) != 0 {
                return 0; // (must be low part)
            }
            let big_vn = op_out(data, zextloop).expect("RuleShiftPiece: zextloop out");
            if op_in(data, subop, 0) != Some(big_vn) {
                return 0; // Verify we have link thru SUBPIECE with low part
            }
            let rsa = vn_offset(data, rsh1) as int4;
            if rsa != vn_size(data, vn2) * 8 - 1 {
                return 0; // Arithmetic shift must copy sign-bit thru whole high part
            }
            if (vn_nzmask(data, big_vn) >> sa) != 0 {
                return 0; // The original most significant bytes must be zero
            }
            if sa != 8 * vn_size(data, vn2) {
                return 0;
            }
            set_opcode(data, op, OpCode::CPUI_INT_SEXT); // Original op is sign extension of low part
            data.op_set_input(op, vn2, 0).expect("RuleShiftPiece: opSetInput");
            data.op_remove_input(op, 1);
            return 1;
        }
        vn2 = op_in(data, zextloop, 0).expect("RuleShiftPiece: zextloop in0");
        if vn_is_free(data, vn2) {
            return 0;
        }
        if sa != 8 * vn_size(data, vn2) {
            return 0;
        }
        if concatsize == op_out_size * 8 {
            set_opcode(data, op, OpCode::CPUI_PIECE);
            data.op_set_input(op, vn1, 0).expect("RuleShiftPiece: opSetInput");
            data.op_set_input(op, vn2, 1).expect("RuleShiftPiece: opSetInput");
        } else {
            let opaddr = data.obank().get(op).expect("RuleShiftPiece: stale op").get_addr().clone();
            let newop = data.new_op(2, opaddr);
            data.new_unique_out_unlaned(concatsize / 8, newop).expect("newUniqueOut");
            set_opcode(data, newop, OpCode::CPUI_PIECE);
            data.op_set_input(newop, vn1, 0).expect("RuleShiftPiece: opSetInput");
            data.op_set_input(newop, vn2, 1).expect("RuleShiftPiece: opSetInput");
            data.op_insert_before(newop, op);
            let zext_code = op_code(data, zexthiop);
            set_opcode(data, op, zext_code);
            data.op_remove_input(op, 1);
            let newout = op_out(data, newop).expect("RuleShiftPiece: newop out");
            data.op_set_input(op, newout, 0).expect("RuleShiftPiece: opSetInput");
        }
        1
    }
}

// =============================================================================
// RuleCollapseConstants (ruleaction.cc:3871)
// =============================================================================

/// `RuleCollapseConstants` — collapse a constant expression to a `COPY` of the
/// computed constant (C++ `RuleCollapseConstants`).
#[derive(Clone, Default)]
pub struct RuleCollapseConstants;

impl Rule for RuleCollapseConstants {
    // applies to all opcodes (no getOpList override)

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleCollapseConstants))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let collapsible = {
            let o = data.obank().get(op).expect("RuleCollapseConstants: stale op");
            crate::op::is_collapsible(o, data.vbank())
        };
        if !collapsible {
            return 0;
        }
        if op_code(data, op) == OpCode::CPUI_INT_ADD
            && crate::kuna_globalarrayanchor::preserve_array_base(data, op)
        {
            return 0;
        }
        //   op->collapse() drives the OpBehavior emulation (executeSimple) on the
        //   op's constant inputs; getArch()->getConstant wraps the result in a
        //   constant-space Address.  On any evaluation error the C++ catches the
        //   LowlevelError and `opMarkNoCollapse`s the op (latching the failure).
        let (collapsed, marked_input) = match dc_collapse(op, data) {
            Some(v) => v,
            None => {
                // opMarkNoCollapse(op): don't know how / don't want to collapse.
                data.op_mark_no_collapse(op);
                return 0;
            }
        };
        let out_size =
            data.vbank().get(data.obank().get(op).unwrap().get_out().unwrap()).unwrap().get_size();
        let newval = data.get_arch().get_constant(collapsed);
        let vn = data.new_varnode(out_size, &newval, None);
        // collapseConstantSymbol(vn): when a constant input carried a bound
        // (dynamic) SymbolEntry, propagate the markup onto the new collapsed
        // constant (C++ `PcodeOp::collapseConstantSymbol`, op.cc:528).  This is
        // load-bearing for an equate that lands on a constant which is then
        // size-folded (e.g. the convert `L'a'` force_char equate, mapped onto a
        // size-8 char constant that the CALL-arg sizing truncates to size-4):
        // without the propagation the late `findVarnode` cannot re-locate the
        // re-sized constant and the forced display format is dropped.
        if marked_input {
            collapse_constant_symbol(op, vn, data);
        }
        let n = data.obank().get(op).expect("RuleCollapseConstants: stale op").num_input();
        let mut i = n - 1;
        while i > 0 {
            data.op_remove_input(op, i);
            i -= 1;
        }
        data.op_set_input(op, vn, 0).expect("RuleCollapseConstants: opSetInput");
        data.op_set_opcode(op, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        1
    }
}

/// C++ `PcodeOp::collapse(bool &markedInput)` (op.cc:473): assuming every input
/// is constant, evaluate the op to its constant result via the engine's
/// [`OpBehavior`](kuna_num::opbehavior::OpBehavior) table.  Returns
/// `Some((value, markedInput))` on success, `None` if the op cannot be
/// constant-folded (the C++ throws `LowlevelError` -> caught -> opMarkNoCollapse).
///
/// `markedInput` mirrors the C++ "one of the inputs carries symbol info"
/// pass-back: it is set when a constant input has a bound (dynamic) SymbolEntry
/// (`vn->getSymbolEntry() != 0`), so [`RuleCollapseConstants`] knows to propagate
/// the markup onto the collapsed constant.
fn dc_collapse(op: OpId, data: &Funcdata) -> Option<(u64, bool)> {
    let (eval_type, opc, num_input, in0, in1, out_size) = {
        let o = data.obank().get(op).expect("collapse: stale op");
        let out = o.get_out().expect("collapse: collapsible op has no output");
        let out_size = data.vbank().get(out).expect("collapse: stale out").get_size();
        let n = o.num_input();
        // get_in panics on an out-of-range slot, so guard slot 1 by num_input
        // (the C++ `getIn(1)` is only reached in the `binary` arm).
        let in1 = if n > 1 { o.get_in(1) } else { None };
        (o.get_eval_type(), o.code(), n, o.get_in(0), in1, out_size)
    };
    let _ = num_input;
    let behave = data.get_arch().op_behavior(opc)?;
    let in0 = in0?;
    let (in0_size, in0_off) = {
        let v = data.vbank().get(in0).expect("collapse: stale in0");
        (v.get_size(), v.get_offset())
    };
    let mut marked_input =
        data.vbank().get(in0).and_then(|v| v.kuna_symbol_entry()).is_some();
    if (eval_type & pcodeop_flags::unary) != 0 {
        match behave.evaluate_unary(out_size, in0_size, in0_off) {
            Ok(v) => Some((v, marked_input)),
            Err(_) => None, // LowlevelError -> opMarkNoCollapse
        }
    } else if (eval_type & pcodeop_flags::binary) != 0 {
        let in1 = in1?;
        // C++: checked only on the binary path.
        if data.vbank().get(in1).and_then(|v| v.kuna_symbol_entry()).is_some() {
            marked_input = true;
        }
        let in1_off = data.vbank().get(in1).expect("collapse: stale in1").get_offset();
        match behave.evaluate_binary(out_size, in0_size, in0_off, in1_off) {
            Ok(v) => Some((v, marked_input)),
            Err(_) => None,
        }
    } else {
        // default: throw LowlevelError("Invalid constant collapse")
        None
    }
}

/// C++ `PcodeOp::collapseConstantSymbol` (op.cc:528): the op just collapsed its
/// constant inputs (one carrying symbol content); figure out whether the symbol
/// should propagate to the new output constant `new_const`.
///
/// Selects the marked input (`copyVn`) by opcode exactly as the C++, then calls
/// the [`copy_symbol_if_valid`] equate-close check.  Opcodes not listed in the
/// C++ switch leave the new constant unmarked.
fn collapse_constant_symbol(op: OpId, new_const: VarnodeId, data: &mut Funcdata) {
    let (code, in0, in1) = {
        let o = data.obank().get(op).expect("collapseConstantSymbol: stale op");
        (o.code(), o.get_in(0), if o.num_input() > 1 { o.get_in(1) } else { None })
    };
    let has_sym = |v: Option<VarnodeId>| -> bool {
        v.and_then(|x| data.vbank().get(x)).and_then(|x| x.kuna_symbol_entry()).is_some()
    };
    let copy_vn: Option<VarnodeId> = match code {
        OpCode::CPUI_SUBPIECE => {
            // Must be truncating the high bytes: getIn(1)->getOffset() == 0.
            let off1 = in1
                .and_then(|v| data.vbank().get(v))
                .map(|v| v.get_offset())
                .unwrap_or(1);
            if off1 != 0 {
                return; // truncating low bytes -- do not propagate
            }
            in0
        }
        OpCode::CPUI_COPY
        | OpCode::CPUI_INT_ZEXT
        | OpCode::CPUI_INT_NEGATE
        | OpCode::CPUI_INT_2COMP
        | OpCode::CPUI_INT_LEFT
        | OpCode::CPUI_INT_RIGHT
        | OpCode::CPUI_INT_SRIGHT => in0, // marked varnode must be first input
        OpCode::CPUI_INT_ADD
        | OpCode::CPUI_INT_MULT
        | OpCode::CPUI_INT_AND
        | OpCode::CPUI_INT_OR
        | OpCode::CPUI_INT_XOR => {
            if has_sym(in0) {
                in0
            } else {
                in1
            }
        }
        _ => return, // default: not a symbol-propagating collapse
    };
    let copy_vn = match copy_vn {
        Some(v) if has_sym(Some(v)) => v,
        _ => return,
    };
    data.copy_symbol_if_valid(new_const, copy_vn);
}

// =============================================================================
// RuleTransformCpool (ruleaction.cc:3903)
// =============================================================================

/// `RuleTransformCpool` — resolve a `CPOOLREF` against the constant pool (C++
/// `RuleTransformCpool`).
#[derive(Clone, Default)]
pub struct RuleTransformCpool;

impl Rule for RuleTransformCpool {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_CPOOLREF]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleTransformCpool))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if data.obank().get(op).expect("RuleTransformCpool: stale op").is_cpool_transformed() {
            return 0;
        }
        // STUB(W4): data.opMarkCpoolTransformed(op) marks the visit, then the body
        // looks up `data.getArch()->cpool->getRecord(refs)` and rewrites the op
        // (COPY of the primitive, calculated-bool mark, or tag-append).  The
        // constant-pool record store (`glb->cpool`, W4) and the
        // updateType/markCalculatedBool surfaces are unported.  The
        // already-visited guard is ported; the lookup/rewrite is deferred.
        // returning 0 here avoids claiming a change we did not make.)
        0
    }
}

// =============================================================================
// RulePropagateCopy (ruleaction.cc:3943)
// =============================================================================

/// `RulePropagateCopy` — propagate a `COPY`'s input to all readers of its output
/// (C++ `RulePropagateCopy`).
#[derive(Clone, Default)]
pub struct RulePropagateCopy;

impl Rule for RulePropagateCopy {
    // applies to all opcodes (no getOpList override)

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RulePropagateCopy))
    }

    fn replaces_inputs_only(&self) -> bool {
        true
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let (return_copy, machine_read) = {
            let operation = data.obank().get(op).expect("RulePropagateCopy: stale op");
            (operation.is_return_copy(), operation.get_addlflags() & crate::op::pcodeop_addlflags::kuna_stack_read != 0)
        };
        if machine_read { crate::p3_dataflow::kuna_stackreadscope::record_current_read(data, op); }
        if return_copy {
            return 0;
        }
        let n = op_num_input(data, op);
        for i in 0..n {
            let vn = op_in(data, op, i).expect("RulePropagateCopy: null input");
            if !vn_is_written(data, vn) {
                continue; // Varnode must be written to
            }
            let copyop = vn_def(data, vn).expect("RulePropagateCopy: written vn no def");
            if op_code(data, copyop) != OpCode::CPUI_COPY {
                continue; // not a propagating instruction
            }
            let invn = op_in(data, copyop, 0).expect("RulePropagateCopy: copyop in0");
            if !vn_is_heritage_known(data, invn) {
                continue; // Don't propagate free's away from their first use
            }
            // Preserve explicit pointer declarations across integer storage so
            // address recovery also sees dynamically computed pointers.
            if data.vbank().get(vn).is_some_and(|value| {
                value.is_type_lock()
                    && value.get_type().get_metatype() == crate::dtype::type_metatype::TYPE_PTR
                    && data.get_scope_local().is_some_and(|scope| {
                        scope.has_isolated_symbols()
                            && scope.query_container_for_link(value.get_addr(), &data.vn_use_point(vn))
                                .is_some_and(|entry| entry.is_isolated)
                    })
            }) {
                continue;
            }
            if crate::kuna_stablenames::is_retyped_definition(data, vn) {
                continue;
            }
            // (kuna) a store of a value used as an address into a global keeps
            // its COPY; see [`crate::p3_dataflow::kuna_pointeestorekeep`].
            if crate::p3_dataflow::kuna_pointeestorekeep::declines(data, op, vn, invn) {
                continue;
            }
            if crate::kuna_mba::holds_copy(data, copyop, op) {
                continue;
            }
            if invn == vn {
                // throw LowlevelError("Self-defined varnode") -- internal invariant.
                panic!("RulePropagateCopy: Self-defined varnode");
            }
            if crate::p3_dataflow::kuna_globalcallstore::declines(data, op, vn, invn) {
                continue;
            }
            if crate::p3_dataflow::kuna_globalorderkeep::declines(data, op, vn, invn) {
                continue;
            }
            // (kuna) a store of a sign-sensitively read value into a global
            // keeps its COPY; see [`crate::p3_dataflow::kuna_globalstorekeep`].
            if crate::p3_dataflow::kuna_globalstorekeep::declines(data, op, vn, invn) {
                continue;
            }
            let is_marker = data.obank().get(op).expect("RulePropagateCopy: stale op").is_marker();
            if is_marker && crate::p3_dataflow::kuna_globalfieldstore::keeps_store(data, vn, invn) {
                continue;
            }
            if crate::p3_dataflow::kuna_storecopyeffects::carries_word(data, op, vn) {
                continue;
            }
            if !is_marker
                && (crate::p3_dataflow::kuna_indexaliasguard::keeps_store_before_load(data, op, vn)
                    || crate::p3_dataflow::kuna_indexaliasguard::keeps_forced_self_copy(data, op, vn))
            {
                continue;
            }
            if is_marker && (crate::kuna_localstackviews::publication(data, vn)
                || crate::kuna_localstackviews::native_store(data, vn))
            {
                continue;
            }
            if is_marker {
                if vn_is_constant(data, invn) {
                    continue; // Don't propagate constants into markers
                }
                if data.vbank().get(vn).expect("RulePropagateCopy: stale vn").is_addr_force() {
                    continue; // Don't propagate if we are keeping the COPY anyway
                }
                if super::kuna_haltloopguard::crosses_loop(data, copyop, vn, op) {
                    continue;
                }
                if crate::p3_dataflow::kuna_indexaliasguard::keeps_store_guard_input(data, op, vn) {
                    continue;
                }
                // STUB(W3-varnode): the addrtied merge-safety guard reads
                // invn->isAddrTied(), op->getOut()->isAddrTied(), and the two
                // addresses.  isAddrTied is available; the address comparison is a
                // straight Address::!=.  We transcribe it faithfully.
                let invn_addrtied =
                    data.vbank().get(invn).expect("RulePropagateCopy: stale invn").is_addr_tied();
                let out = op_out(data, op).expect("RulePropagateCopy: marker out");
                let out_addrtied =
                    data.vbank().get(out).expect("RulePropagateCopy: stale out").is_addr_tied();
                if invn_addrtied && out_addrtied {
                    let out_addr =
                        data.vbank().get(out).expect("RulePropagateCopy: stale out").get_addr().clone();
                    let invn_addr =
                        data.vbank().get(invn).expect("RulePropagateCopy: stale invn").get_addr().clone();
                    if out_addr != invn_addr {
                        continue; // We must not allow merging of different addrtieds
                    }
                    // (kuna) See [`crate::p3_dataflow::kuna_tiedstorekeep::puts_back`].
                    if crate::p3_dataflow::kuna_tiedstorekeep::puts_back(data, vn, invn) {
                        continue;
                    }
                }
                // (kuna) The address-tied store brake widens the addrforce refusal
                // just above: decline when this marker is the LAST reader of an
                // address-tied COPY output, which would otherwise strand the frame
                // store for dead-code elimination.  See
                // [`crate::p3_dataflow::kuna_tiedstorekeep`].
                if crate::p3_dataflow::kuna_tiedstorekeep::declines(data, op, vn, invn) {
                    continue;
                }
                // (kuna) In an unguarded frame, keep a frame store that a
                // store-guard STORE before this marker may overwrite; see
                // [`crate::p3_dataflow::kuna_stackstoreguard::keeps_unguarded_store`].
                if crate::p3_dataflow::kuna_stackstoreguard::keeps_unguarded_store(data, op, vn, invn) {
                    continue;
                }
                // (kuna) The loop-counter store brake refuses the same
                // propagation for a self-updating address-tied phi, which is how
                // a frame-slot loop counter's write-back is deleted.  See
                // [`crate::p3_dataflow::kuna_loopcounterstore`].
                if crate::p3_dataflow::kuna_loopcounterstore::declines(data, op, vn, invn) {
                    continue;
                }
                if crate::p3_dataflow::kuna_indexaliasguard::keeps_store_before_load(data, op, vn) {
                    continue;
                }
                if op_code(data, op) == OpCode::CPUI_MULTIEQUAL {
                    let op_parent =
                        data.obank().get(op).expect("RulePropagateCopy: stale op").get_parent();
                    let copy_parent =
                        data.obank().get(copyop).expect("RulePropagateCopy: stale copyop").get_parent();
                    if let (Some(op_parent), Some(copy_parent)) = (op_parent, copy_parent) {
                        let in_blk = data.bblocks_ref().block(op_parent).get_in(i);
                        if copy_parent == in_blk {
                            data.op_set_copy_immed(op, i);
                        }
                    }
                }
            }
            crate::p3_dataflow::kuna_stackreadscope::record_propagated_read(data, copyop, invn);
            crate::kuna_wordreturn::note_propagated(data, copyop, op);
            data.kuna_inherit_storage(invn, vn);
            crate::kuna_varhomes::note_read(data, op, vn, invn);
            data.note_wave_input_change(op, vn, invn);
            data.op_set_input(op, invn, i).expect("RulePropagateCopy: opSetInput"); // propagate just a single copy
            return 1;
        }
        0
    }
}

// =============================================================================
// Rule2Comp2Mult (ruleaction.cc:3981)
// =============================================================================

/// `Rule2Comp2Mult` — eliminate `INT_2COMP`: `-V => V * -1` (C++
/// `Rule2Comp2Mult`).
#[derive(Clone, Default)]
pub struct Rule2Comp2Mult;

impl Rule for Rule2Comp2Mult {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_2COMP]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(Rule2Comp2Mult))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        set_opcode(data, op, OpCode::CPUI_INT_MULT);
        let size = vn_size(data, op_in(data, op, 0).expect("Rule2Comp2Mult: null in0"));
        let negone = data.new_constant(size, calc_mask(size));
        data.op_insert_input(op, negone, 1).expect("Rule2Comp2Mult: opInsertInput");
        1
    }
}

// =============================================================================
// RuleCarryElim (ruleaction.cc:3999)
// =============================================================================

/// `RuleCarryElim` — transform `INT_CARRY` with a constant: `carry(V,c) => -c <=
/// V` (C++ `RuleCarryElim`).
#[derive(Clone, Default)]
pub struct RuleCarryElim;

impl Rule for RuleCarryElim {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_CARRY]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleCarryElim))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn2 = op_in(data, op, 1).expect("RuleCarryElim: null in1");
        if !vn_is_constant(data, vn2) {
            return 0;
        }
        let vn1 = op_in(data, op, 0).expect("RuleCarryElim: null in0");
        if vn_is_free(data, vn1) {
            return 0;
        }
        let mut off = vn_offset(data, vn2);
        if off == 0 {
            // Trivial case
            data.op_remove_input(op, 1); // Go down to 1 input
            let z = data.new_constant(1, 0);
            data.op_set_input(op, z, 0).expect("RuleCarryElim: opSetInput"); // boolean "false" as input to COPY
            set_opcode(data, op, OpCode::CPUI_COPY);
            return 1;
        }
        // twos-complement
        off = off.wrapping_neg() & calc_mask(vn_size(data, vn2));

        set_opcode(data, op, OpCode::CPUI_INT_LESSEQUAL);
        data.op_set_input(op, vn1, 1).expect("RuleCarryElim: opSetInput"); // Move other input to second position
        let newc = data.new_constant(vn_size(data, vn1), off);
        data.op_set_input(op, newc, 0).expect("RuleCarryElim: opSetInput"); // new constant in first position
        1
    }
}

// =============================================================================
// RuleSub2Add (ruleaction.cc:4034)
// =============================================================================

/// `RuleSub2Add` — eliminate `INT_SUB`: `V - W => V + W * -1` (C++
/// `RuleSub2Add`).
#[derive(Clone, Default)]
pub struct RuleSub2Add;

impl Rule for RuleSub2Add {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_SUB]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleSub2Add))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn = op_in(data, op, 1).expect("RuleSub2Add: null in1"); // Parameter being subtracted
        let opaddr = data.obank().get(op).expect("RuleSub2Add: stale op").get_addr().clone();
        let newop = data.new_op(2, opaddr);
        set_opcode(data, newop, OpCode::CPUI_INT_MULT);
        let newvn = data.new_unique_out_unlaned(vn_size(data, vn), newop).expect("newUniqueOut");
        data.op_set_input(op, newvn, 1).expect("RuleSub2Add: opSetInput"); // Replace vn's reference first
        data.op_set_input(newop, vn, 0).expect("RuleSub2Add: opSetInput");
        let negone = data.new_constant(vn_size(data, vn), calc_mask(vn_size(data, vn)));
        data.op_set_input(newop, negone, 1).expect("RuleSub2Add: opSetInput");
        set_opcode(data, op, OpCode::CPUI_INT_ADD);
        data.op_insert_before(newop, op);
        1
    }
}

// =============================================================================
// RuleXorCollapse (ruleaction.cc:4060)
// =============================================================================

/// `RuleXorCollapse` — eliminate `INT_XOR` in comparisons: `(V ^ W) == 0 => V ==
/// W`, `(V ^ c) == d => V == (c^d)` (C++ `RuleXorCollapse`).
#[derive(Clone, Default)]
pub struct RuleXorCollapse;

impl Rule for RuleXorCollapse {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_EQUAL, OpCode::CPUI_INT_NOTEQUAL]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleXorCollapse))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let in1 = op_in(data, op, 1).expect("RuleXorCollapse: null in1");
        if !vn_is_constant(data, in1) {
            return 0;
        }
        let in0 = op_in(data, op, 0).expect("RuleXorCollapse: null in0");
        let xorop = match vn_def(data, in0) {
            Some(o) => o,
            None => return 0,
        };
        if op_code(data, xorop) != OpCode::CPUI_INT_XOR {
            return 0;
        }
        if data.lone_descend(in0).is_none() {
            return 0;
        }
        let coeff1 = vn_offset(data, in1);
        let xorvn = op_in(data, xorop, 1).expect("RuleXorCollapse: xorop in1");
        let xor0 = op_in(data, xorop, 0).expect("RuleXorCollapse: xorop in0");
        if vn_is_free(data, xor0) {
            return 0; // This will be propagated
        }
        if !vn_is_constant(data, xorvn) {
            if coeff1 != 0 {
                return 0;
            }
            if vn_is_free(data, xorvn) {
                return 0;
            }
            data.op_set_input(op, xorvn, 1).expect("RuleXorCollapse: opSetInput"); // Move term to other side
            data.op_set_input(op, xor0, 0).expect("RuleXorCollapse: opSetInput");
            return 1;
        }
        let coeff2 = vn_offset(data, xorvn);
        if coeff2 == 0 {
            return 0;
        }
        let constvn = data.new_constant(vn_size(data, in1), coeff1 ^ coeff2);
        // STUB(W6): constvn->copySymbolIfValid(xorvn) -- the symbol-entry copy is
        // the W6 TypeFactory/symbol surface; the constant value (coeff1^coeff2) is
        // ported, the symbol annotation is skipped.  Recorded as a loss.
        data.op_set_input(op, constvn, 1).expect("RuleXorCollapse: opSetInput");
        data.op_set_input(op, xor0, 0).expect("RuleXorCollapse: opSetInput");
        1
    }
}

// =============================================================================
// RuleAddMultCollapse (ruleaction.cc:4101)
// =============================================================================

/// `RuleAddMultCollapse` — collapse nested constants in an additive/
/// multiplicative expression `((V + c) + d) => V + (c+d)` (C++
/// `RuleAddMultCollapse`).
#[derive(Clone, Default)]
pub struct RuleAddMultCollapse;

impl Rule for RuleAddMultCollapse {
    fn get_op_list(&self) -> Vec<OpCode> {
        // { CPUI_INT_ADD, CPUI_INT_MULT }
        vec![OpCode::CPUI_INT_ADD, OpCode::CPUI_INT_MULT]
    }

    fn clone_rule(&self, _grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        // C++ `clone`: returns null iff the rule's group is not in `grouplist`.
        // The rule's group lives in the engine-owned `RuleState` (not in this
        // zero-sized marker), and the pool only holds rules whose group W8
        // enabled, so the clone is unconditional here.  See module docs.
        Some(Box::new(RuleAddMultCollapse))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let opc = op_code(data, op);
        // Constant is in c[0], other is in sub
        let c0 = op_in(data, op, 1).expect("RuleAddMultCollapse: null in1");
        if !vn_is_constant(data, c0) {
            return 0; // Neither input is a constant
        }
        let sub = op_in(data, op, 0).expect("RuleAddMultCollapse: null in0");
        // Find other constant one level down
        if !vn_is_written(data, sub) {
            return 0;
        }
        let subop = vn_def(data, sub).expect("RuleAddMultCollapse: sub def");
        if op_code(data, subop) != opc {
            return 0; // Must be same exact operation
        }
        if opc == OpCode::CPUI_INT_ADD && crate::kuna_globalarrayanchor::preserve_array_base(data, op) {
            return 0;
        }
        let mut c1 = op_in(data, subop, 1).expect("RuleAddMultCollapse: subop in1");
        if !vn_is_constant(data, c1) {
            // a = ((stackbase + c[1]) + othervn) + c[0] => (stackbase + c0 + c1) + othervn
            if opc != OpCode::CPUI_INT_ADD {
                return 0;
            }
            for i in 0..2 {
                let othervn = op_in(data, subop, i).expect("RuleAddMultCollapse: subop in");
                if vn_is_constant(data, othervn) {
                    continue;
                }
                if vn_is_free(data, othervn) {
                    continue;
                }
                let sub2 = op_in(data, subop, 1 - i).expect("RuleAddMultCollapse: subop in 1-i");
                if !vn_is_written(data, sub2) {
                    continue;
                }
                let baseop = vn_def(data, sub2).expect("RuleAddMultCollapse: sub2 def");
                if op_code(data, baseop) != OpCode::CPUI_INT_ADD {
                    continue;
                }
                c1 = op_in(data, baseop, 1).expect("RuleAddMultCollapse: baseop in1");
                if !vn_is_constant(data, c1) {
                    continue;
                }
                let basevn = op_in(data, baseop, 0).expect("RuleAddMultCollapse: baseop in0");
                // Only apply if we are adding to a base pointer (input spacebase)
                if !data.vbank().get(basevn).expect("RuleAddMultCollapse: stale basevn").is_spacebase() {
                    continue;
                }
                if !data.vbank().get(basevn).expect("RuleAddMultCollapse: stale basevn").is_input() {
                    continue; // because this adds a new add operation
                }

                let c0sz = vn_size(data, c0);
                let val = eval_binary(opc, c0sz, vn_offset(data, c0), vn_offset(data, c1));
                let newvn = data.new_constant(c0sz, val);
                // STUB(W6): copySymbolIfValid(c0 or c1) -- symbol-entry copy skipped.
                let opaddr = data.obank().get(op).expect("RuleAddMultCollapse: stale op").get_addr().clone();
                let newop = data.new_op(2, opaddr);
                set_opcode(data, newop, OpCode::CPUI_INT_ADD);
                let newout = data.new_unique_out_unlaned(c0sz, newop).expect("newUniqueOut");
                data.op_set_input(newop, basevn, 0).expect("RuleAddMultCollapse: opSetInput");
                data.op_set_input(newop, newvn, 1).expect("RuleAddMultCollapse: opSetInput");
                data.op_insert_before(newop, op);
                data.op_set_input(op, newout, 0).expect("RuleAddMultCollapse: opSetInput");
                data.op_set_input(op, othervn, 1).expect("RuleAddMultCollapse: opSetInput");
                return 1;
            }
            return 0;
        }
        let sub2 = op_in(data, subop, 0).expect("RuleAddMultCollapse: subop in0");
        if vn_is_free(data, sub2) {
            return 0;
        }

        let c0sz = vn_size(data, c0);
        let val = eval_binary(opc, c0sz, vn_offset(data, c0), vn_offset(data, c1));
        let newvn = data.new_constant(c0sz, val);
        // STUB(W6): copySymbolIfValid(c0 or c1) -- symbol-entry copy skipped.
        data.op_set_input(op, newvn, 1).expect("RuleAddMultCollapse: opSetInput"); // Replace c0 with c0(+|*)c1
        data.op_set_input(op, sub2, 0).expect("RuleAddMultCollapse: opSetInput"); // Replace sub with sub2
        1
    }
}

/// `op->getOpcode()->evaluateBinary(sizeout,sizein,in1,in2)` for the two opcodes
/// RuleAddMultCollapse folds constants for (`INT_ADD`, `INT_MULT`).
///
/// STUB(W6): the real path dispatches through the op's `OpBehavior`.  For these
/// two pure-arithmetic opcodes the behavior is fully determined by the opcode, so
/// the kuna_num `OpBehavior` for that opcode is invoked directly (faithful, no
/// invented behavior — `OpBehaviorIntAdd`/`OpBehaviorIntMult` are the same
/// behaviors `glb->inst[opc]` would carry).
fn eval_binary(opc: OpCode, size: int4, in1: uintb, in2: uintb) -> uintb {
    use kuna_num::opbehavior::{OpBehavior, OpBehaviorIntAdd, OpBehaviorIntMult};
    match opc {
        OpCode::CPUI_INT_ADD => OpBehaviorIntAdd
            .evaluate_binary(size, size, in1, in2)
            .expect("eval_binary: INT_ADD"),
        OpCode::CPUI_INT_MULT => OpBehaviorIntMult
            .evaluate_binary(size, size, in1, in2)
            .expect("eval_binary: INT_MULT"),
        other => panic!("RuleAddMultCollapse::eval_binary: unexpected opcode {other:?}"),
    }
}

// =============================================================================
// Registration (C++ definition order — W8 assembles universalAction from this)
// =============================================================================

/// The [`RuleSpec`] rows for this batch, in C++ definition order.
///
/// `group` is left empty here: the W8 assembly assigns the real stage group when
/// it places each rule into a pool (the C++ constructs every rule as
/// `RuleXxx(group)` with the group supplied by `universalAction`).  The `ctor`
/// builds a fresh zero-sized rule marker.
pub fn specs() -> Vec<RuleSpec> {
    vec![
        RuleSpec { group: "", ctor: || Box::new(RuleBooleanDedup) },
        RuleSpec { group: "", ctor: || Box::new(RuleBooleanNegate) },
        RuleSpec { group: "", ctor: || Box::new(RuleBoolZext) },
        RuleSpec { group: "", ctor: || Box::new(RuleLogic2Bool) },
        RuleSpec { group: "", ctor: || Box::new(RuleIndirectCollapse) },
        RuleSpec { group: "", ctor: || Box::new(RuleMultiCollapse::default()) },
        RuleSpec { group: "", ctor: || Box::new(RuleSborrow) },
        RuleSpec { group: "", ctor: || Box::new(RuleScarry) },
        RuleSpec { group: "", ctor: || Box::new(RuleTrivialShift) },
        RuleSpec { group: "", ctor: || Box::new(RuleSignShift) },
        RuleSpec { group: "", ctor: || Box::new(RuleTestSign) },
        RuleSpec { group: "", ctor: || Box::new(RuleIdentityEl) },
        RuleSpec { group: "", ctor: || Box::new(RuleShift2Mult) },
        RuleSpec { group: "", ctor: || Box::new(RuleShiftPiece) },
        RuleSpec { group: "", ctor: || Box::new(RuleCollapseConstants) },
        RuleSpec { group: "", ctor: || Box::new(RuleTransformCpool) },
        RuleSpec { group: "", ctor: || Box::new(RulePropagateCopy) },
        RuleSpec { group: "", ctor: || Box::new(Rule2Comp2Mult) },
        RuleSpec { group: "", ctor: || Box::new(RuleCarryElim) },
        RuleSpec { group: "", ctor: || Box::new(RuleSub2Add) },
        RuleSpec { group: "", ctor: || Box::new(RuleXorCollapse) },
        RuleSpec { group: "", ctor: || Box::new(RuleAddMultCollapse) },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;
    use kuna_base::error::KunaResult;

    /// Regression: the opcode seam must cover the equality comparisons (a
    /// `markLabelBumpUp`-hoisted loop-head `==`/`!=` guard re-set its opcode
    /// through it and panicked — #150 regression).  The flags match
    /// Ghidra `TypeOpEqual`/`TypeOpNotEqual` (binary | booloutput | commutative).
    #[test]
    fn opcode_seam_covers_int_equality() {
        use pcodeop_flags::*;
        let expect = binary | booloutput | commutative;
        assert_eq!(crate::typeop::seam_type_op_for(OpCode::CPUI_INT_EQUAL).get_flags(), expect);
        assert_eq!(crate::typeop::seam_type_op_for(OpCode::CPUI_INT_NOTEQUAL).get_flags(), expect);
    }

    /// Durability: the seam every `set_opcode` in this batch routes through must
    /// answer for *every* op-code.  The hand-maintained whitelist it replaced
    /// was missing INT_SRIGHT / FLOAT_INT2FLOAT / FLOAT_LESS / FLOAT_ADD, and a
    /// rule that produced one of those panicked the whole function away.
    #[test]
    fn opcode_seam_answers_for_every_opcode() {
        for raw in 1..(OpCode::CPUI_MAX as i32) {
            let opc = match OpCode::from_i32(raw) {
                Some(o) => o,
                None => continue,
            };
            let t = crate::typeop::seam_type_op_for(opc);
            assert_eq!(t.get_opcode(), opc);
            assert_ne!(t.get_flags(), 0, "{opc:?}: seam produced a property-less TypeOp");
        }
    }

    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, FspecSpace,
        IopSpace, UniqueSpace,
    };

    use crate::context::TypeOp;
    use kuna_base::types::int4;
    use kuna_num::opcodes::OpCode;

    use crate::context::ArchContext;

    // --- harness ----------------------------------------------------------

    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(IopSpace::new(2))).unwrap();
        m.insert_space(Rc::new(FspecSpace::new(3))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            4,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    /// A function with one basic block (so ops can be inserted and rules that
    /// call `opInsertBefore`/`opInsertAfter` find a parent).
    struct Fd {
        fd: Funcdata,
        block: crate::context::BlockId,
    }

    impl std::ops::Deref for Fd {
        type Target = Funcdata;
        fn deref(&self) -> &Funcdata {
            &self.fd
        }
    }
    impl std::ops::DerefMut for Fd {
        fn deref_mut(&mut self) -> &mut Funcdata {
            &mut self.fd
        }
    }

    fn build_fd() -> Fd {
        let manage = build_manager();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        let mut fd = Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap();
        let root = fd.bblocks_root_pub();
        let block = fd.bblocks_mut().new_block_basic(root);
        Fd { fd, block }
    }

    fn ram(fd: &Funcdata) -> Rc<AddrSpace> {
        Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
    }

    fn pc(fd: &Funcdata) -> Address {
        Address::new(ram(fd), 0x1000)
    }

    /// Make a free input-register varnode at `(off,size)` in ram and promote it
    /// to a function input (so it is heritage-known and not free).
    fn make_input(fd: &mut Fd, off: u64, size: int4) -> VarnodeId {
        let r = ram(fd);
        let vn = fd.new_varnode(size, &Address::new(r, off), None);
        let mut no_replace = |_: &mut crate::varnode::VarnodeBank,
                              _: VarnodeId,
                              _: VarnodeId|
         -> KunaResult<()> { Ok(()) };
        fd.vbank_mut().set_input(vn, &mut no_replace).unwrap()
    }

    /// Cached `opflags` for the opcodes the test harness builds as *inputs*.
    /// This is the full table the real `glb->inst[opc]` would carry for these
    /// opcodes (transcribed from `typeop.cc`), covering the input shapes the rule
    /// tests construct; the production [`opflags_for`] is intentionally narrow
    /// (rule-produced opcodes only), so the harness needs its own.
    fn test_opflags(opc: OpCode) -> u32 {
        use pcodeop_flags::*;
        match opc {
            OpCode::CPUI_COPY => unary | nocollapse,
            OpCode::CPUI_LOAD => special | nocollapse,
            OpCode::CPUI_BOOL_NEGATE => unary | booloutput,
            OpCode::CPUI_BOOL_AND | OpCode::CPUI_BOOL_OR | OpCode::CPUI_BOOL_XOR => {
                binary | commutative | booloutput
            }
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                binary | booloutput | commutative
            }
            OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL | OpCode::CPUI_INT_LESSEQUAL => {
                binary | booloutput
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_MULT => binary | commutative,
            OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
                binary | commutative
            }
            OpCode::CPUI_INT_SUB
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_SBORROW
            | OpCode::CPUI_INT_SCARRY
            | OpCode::CPUI_INT_CARRY
            | OpCode::CPUI_PIECE
            | OpCode::CPUI_SUBPIECE => binary,
            OpCode::CPUI_INT_2COMP | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => unary,
            OpCode::CPUI_MULTIEQUAL => marker,
            OpCode::CPUI_INDIRECT => marker | special | nocollapse,
            other => panic!("test_opflags: add an entry for {other:?}"),
        }
    }

    /// Create an op of the given opcode at the function's pc with `ninput`
    /// inputs (no output assigned), inserted at the end of the function's single
    /// basic block (so it has a parent for `opInsertBefore`/`After`).
    fn mk_op(fd: &mut Fd, ninput: int4, opc: OpCode) -> OpId {
        let addr = pc(fd);
        let op = fd.new_op(ninput, addr);
        fd.op_set_opcode(op, TypeOp::new(opc, test_opflags(opc), format!("{opc:?}")));
        let bl = fd.block;
        fd.bb_insert_op(op, bl, None);
        op
    }

    /// Wire `vn` into `op`'s slot `slot`.
    fn wire(fd: &mut Fd, op: OpId, vn: VarnodeId, slot: int4) {
        fd.op_set_input(op, vn, slot).unwrap();
    }

    /// Build an op with a fresh unique output of `outsize` and the given inputs.
    /// Returns the op and its output varnode.
    fn def_op(fd: &mut Fd, opc: OpCode, ins: &[VarnodeId], outsize: int4) -> (OpId, VarnodeId) {
        let op = mk_op(fd, ins.len() as int4, opc);
        for (i, &vn) in ins.iter().enumerate() {
            wire(fd, op, vn, i as int4);
        }
        let out = fd.fd.new_unique_out(outsize, op).expect("newUniqueOut");
        (op, out)
    }

    // --- RuleBooleanNegate ------------------------------------------------

    #[test]
    fn boolean_negate_eq_false_becomes_negate() {
        // (bool == 0) with INT_EQUAL, val==0 => negate = !(false) = true => BOOL_NEGATE
        let mut fd = build_fd();
        // A boolean-valued subexpression: make it the output of a BOOL_AND (which
        // is a boolean value by opcode).
        let a = make_input(&mut fd, 0x100, 1);
        let b = make_input(&mut fd, 0x101, 1);
        let (_andop, subbool) = def_op(&mut fd, OpCode::CPUI_BOOL_AND, &[a, b], 1);
        let zero = fd.new_constant(1, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op, subbool, 0);
        wire(&mut fd, op, zero, 1);

        assert_eq!(RuleBooleanNegate.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_BOOL_NEGATE);
        assert_eq!(op_num_input(&fd, op), 1);
        assert_eq!(op_in(&fd, op, 0), Some(subbool));
    }

    #[test]
    fn boolean_negate_eq_true_becomes_copy() {
        // (bool == 1) with INT_EQUAL, val==1 => negate stays false => COPY
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x100, 1);
        let b = make_input(&mut fd, 0x101, 1);
        let (_andop, subbool) = def_op(&mut fd, OpCode::CPUI_BOOL_OR, &[a, b], 1);
        let one = fd.new_constant(1, 1);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op, subbool, 0);
        wire(&mut fd, op, one, 1);

        assert_eq!(RuleBooleanNegate.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
    }

    #[test]
    fn boolean_negate_notequal_true_becomes_negate() {
        // (bool != 1) with INT_NOTEQUAL, val==1 => negate = true => BOOL_NEGATE
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x100, 1);
        let b = make_input(&mut fd, 0x101, 1);
        let (_andop, subbool) = def_op(&mut fd, OpCode::CPUI_BOOL_AND, &[a, b], 1);
        let one = fd.new_constant(1, 1);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, op, subbool, 0);
        wire(&mut fd, op, one, 1);

        assert_eq!(RuleBooleanNegate.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_BOOL_NEGATE);
    }

    #[test]
    fn boolean_negate_guards() {
        let mut fd = build_fd();
        // non-constant second operand -> 0
        let a = make_input(&mut fd, 0x100, 1);
        let b = make_input(&mut fd, 0x101, 1);
        let (_op0, sb) = def_op(&mut fd, OpCode::CPUI_BOOL_AND, &[a, b], 1);
        let nonconst = make_input(&mut fd, 0x200, 1);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op, sb, 0);
        wire(&mut fd, op, nonconst, 1);
        assert_eq!(RuleBooleanNegate.apply_op(op, &mut fd), 0);

        // constant != {0,1} -> 0
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        let c2 = fd.new_constant(1, 2);
        wire(&mut fd, op2, sb, 0);
        wire(&mut fd, op2, c2, 1);
        assert_eq!(RuleBooleanNegate.apply_op(op2, &mut fd), 0);

        // subbool is NOT a boolean value (a plain 4-byte input) -> 0
        let notbool = make_input(&mut fd, 0x300, 4);
        let op3 = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        let z = fd.new_constant(4, 0);
        wire(&mut fd, op3, notbool, 0);
        wire(&mut fd, op3, z, 1);
        assert_eq!(RuleBooleanNegate.apply_op(op3, &mut fd), 0);
    }

    // --- RuleLogic2Bool ---------------------------------------------------

    #[test]
    fn logic2bool_and_both_bool() {
        let mut fd = build_fd();
        // Both inputs boolean: outputs of BOOL_NEGATE (a boolean by opcode).
        let x = make_input(&mut fd, 0x100, 1);
        let y = make_input(&mut fd, 0x101, 1);
        let (_nx, bx) = def_op(&mut fd, OpCode::CPUI_BOOL_NEGATE, &[x], 1);
        let (_ny, by) = def_op(&mut fd, OpCode::CPUI_BOOL_NEGATE, &[y], 1);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_AND);
        wire(&mut fd, op, bx, 0);
        wire(&mut fd, op, by, 1);
        assert_eq!(RuleLogic2Bool.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_BOOL_AND);
    }

    #[test]
    fn logic2bool_const_0_or_1_ok_but_2_rejected() {
        let mut fd = build_fd();
        let x = make_input(&mut fd, 0x100, 1);
        let (_nx, bx) = def_op(&mut fd, OpCode::CPUI_BOOL_NEGATE, &[x], 1);
        // second input constant 1 -> OK, INT_OR => BOOL_OR
        let one = fd.new_constant(1, 1);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_OR);
        wire(&mut fd, op, bx, 0);
        wire(&mut fd, op, one, 1);
        assert_eq!(RuleLogic2Bool.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_BOOL_OR);

        // second input constant 2 -> rejected
        let two = fd.new_constant(1, 2);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_XOR);
        wire(&mut fd, op2, bx, 0);
        wire(&mut fd, op2, two, 1);
        assert_eq!(RuleLogic2Bool.apply_op(op2, &mut fd), 0);
        assert_eq!(op_code(&fd, op2), OpCode::CPUI_INT_XOR);
    }

    #[test]
    fn logic2bool_first_not_bool_rejected() {
        let mut fd = build_fd();
        let nb = make_input(&mut fd, 0x100, 4); // not boolean
        let other = make_input(&mut fd, 0x104, 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_AND);
        wire(&mut fd, op, nb, 0);
        wire(&mut fd, op, other, 1);
        assert_eq!(RuleLogic2Bool.apply_op(op, &mut fd), 0);
    }

    // --- RuleTrivialShift -------------------------------------------------

    #[test]
    fn trivial_shift_by_zero_is_copy() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let z = fd.new_constant(4, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_LEFT);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, z, 1);
        assert_eq!(RuleTrivialShift.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
        assert_eq!(op_in(&fd, op, 0), Some(v));
    }

    #[test]
    fn trivial_shift_oversized_left_yields_zero_copy() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4); // 32 bits
        let big = fd.new_constant(4, 32); // >= 8*4
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_LEFT);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, big, 1);
        assert_eq!(RuleTrivialShift.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
        // input replaced with a zero constant
        let in0 = op_in(&fd, op, 0).unwrap();
        assert!(vn_is_constant(&fd, in0));
        assert_eq!(vn_offset(&fd, in0), 0);
    }

    #[test]
    fn trivial_shift_of_zero_ignores_the_count() {
        for opc in [OpCode::CPUI_INT_LEFT, OpCode::CPUI_INT_RIGHT, OpCode::CPUI_INT_SRIGHT] {
            for (value, folds) in [(0, 1), (1, 0), (0x8000_0000, 0)] {
                let mut fd = build_fd();
                let v = fd.new_constant(4, value);
                let amt = make_input(&mut fd, 0x104, 1);
                let op = mk_op(&mut fd, 2, opc);
                wire(&mut fd, op, v, 0);
                wire(&mut fd, op, amt, 1);
                assert_eq!(RuleTrivialShift.apply_op(op, &mut fd), folds, "{opc:?} {value:#x}");
                assert_eq!(op_in(&fd, op, 0), Some(v));
                if folds == 1 {
                    assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
                    assert_eq!(op_num_input(&fd, op), 1);
                } else {
                    assert_eq!(op_code(&fd, op), opc);
                    assert_eq!(op_in(&fd, op, 1), Some(amt));
                }
            }
        }
    }

    #[test]
    fn trivial_shift_of_zero_stays_when_its_readers_are_too_many() {
        for (readers, folds) in [(200, 1), (300, 0)] {
            let mut fd = build_fd();
            let zero = fd.new_constant(4, 0);
            let amt = make_input(&mut fd, 0x104, 1);
            let (op, out) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[zero, amt], 4);
            let other = make_input(&mut fd, 0x108, 4);
            for _ in 0..readers {
                def_op(&mut fd, OpCode::CPUI_INT_NOTEQUAL, &[out, other], 1);
            }
            assert_eq!(RuleTrivialShift.apply_op(op, &mut fd), folds, "{readers} readers");
        }
    }

    #[test]
    fn trivial_shift_guards() {
        let mut fd = build_fd();
        // non-constant shift amount -> 0
        let v = make_input(&mut fd, 0x100, 4);
        let amt = make_input(&mut fd, 0x104, 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_LEFT);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, amt, 1);
        assert_eq!(RuleTrivialShift.apply_op(op, &mut fd), 0);

        // non-trivial (val < 32) -> 0
        let v2 = make_input(&mut fd, 0x200, 4);
        let small = fd.new_constant(4, 3);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_LEFT);
        wire(&mut fd, op2, v2, 0);
        wire(&mut fd, op2, small, 1);
        assert_eq!(RuleTrivialShift.apply_op(op2, &mut fd), 0);

        // SRIGHT of a short by 16, which C computes as an int -> 0
        let v3 = make_input(&mut fd, 0x300, 2);
        let wide = fd.new_constant(4, 16);
        let op3 = mk_op(&mut fd, 2, OpCode::CPUI_INT_SRIGHT);
        wire(&mut fd, op3, v3, 0);
        wire(&mut fd, op3, wide, 1);
        assert_eq!(RuleTrivialShift.apply_op(op3, &mut fd), 0);
    }

    #[test]
    fn trivial_shift_oversized_sright_keeps_the_sign() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let big = fd.new_constant(4, 40);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_SRIGHT);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, big, 1);
        assert_eq!(RuleTrivialShift.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_INT_SRIGHT);
        assert_eq!(op_in(&fd, op, 0), Some(v));
        assert_eq!(vn_offset(&fd, op_in(&fd, op, 1).unwrap()), 31);
    }

    // --- RuleIdentityEl ---------------------------------------------------

    #[test]
    fn identity_add_zero_is_copy() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let z = fd.new_constant(4, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, z, 1);
        assert_eq!(RuleIdentityEl.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
        assert_eq!(op_in(&fd, op, 0), Some(v));
    }

    #[test]
    fn identity_mult_one_is_copy_and_mult_zero_drops_slot0() {
        let mut fd = build_fd();
        // V * 1 => COPY(V) (removes slot 1)
        let v = make_input(&mut fd, 0x100, 4);
        let one = fd.new_constant(4, 1);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_MULT);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, one, 1);
        assert_eq!(RuleIdentityEl.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_in(&fd, op, 0), Some(v));

        // V * 0 => COPY of the (zero) constant: removes slot 0, leaving the const.
        let v2 = make_input(&mut fd, 0x200, 4);
        let zero = fd.new_constant(4, 0);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_MULT);
        wire(&mut fd, op2, v2, 0);
        wire(&mut fd, op2, zero, 1);
        assert_eq!(RuleIdentityEl.apply_op(op2, &mut fd), 1);
        assert_eq!(op_code(&fd, op2), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op2), 1);
        let rem = op_in(&fd, op2, 0).unwrap();
        assert_eq!(rem, zero);
    }

    #[test]
    fn identity_mult_other_const_rejected() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let c = fd.new_constant(4, 7);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_MULT);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, c, 1);
        assert_eq!(RuleIdentityEl.apply_op(op, &mut fd), 0);
        // non-constant second operand -> 0
        let nc = make_input(&mut fd, 0x200, 4);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
        wire(&mut fd, op2, v, 0);
        wire(&mut fd, op2, nc, 1);
        assert_eq!(RuleIdentityEl.apply_op(op2, &mut fd), 0);
    }

    // --- RuleCarryElim ----------------------------------------------------

    #[test]
    fn carry_elim_zero_constant_is_false_copy() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let z = fd.new_constant(4, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_CARRY);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, z, 1);
        assert_eq!(RuleCarryElim.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
        let in0 = op_in(&fd, op, 0).unwrap();
        assert!(vn_is_constant(&fd, in0));
        assert_eq!(vn_offset(&fd, in0), 0);
    }

    #[test]
    fn carry_elim_nonzero_const_becomes_lessequal() {
        // carry(V, c) with c != 0 => (-c) <= V : INT_LESSEQUAL, slot0 = const(-c),
        // slot1 = V.
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let c = fd.new_constant(4, 5);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_CARRY);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, c, 1);
        assert_eq!(RuleCarryElim.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_INT_LESSEQUAL);
        assert_eq!(op_in(&fd, op, 1), Some(v));
        let in0 = op_in(&fd, op, 0).unwrap();
        assert!(vn_is_constant(&fd, in0));
        // (-5) & mask(4 bytes) == 0xFFFFFFFB
        assert_eq!(vn_offset(&fd, in0), (5u64.wrapping_neg()) & calc_mask(4));
    }

    #[test]
    fn carry_elim_guards() {
        let mut fd = build_fd();
        // non-constant second operand -> 0
        let v = make_input(&mut fd, 0x100, 4);
        let nc = make_input(&mut fd, 0x104, 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_CARRY);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, nc, 1);
        assert_eq!(RuleCarryElim.apply_op(op, &mut fd), 0);
    }

    // --- Rule2Comp2Mult ---------------------------------------------------

    #[test]
    fn two_comp_to_mult() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let op = mk_op(&mut fd, 1, OpCode::CPUI_INT_2COMP);
        wire(&mut fd, op, v, 0);
        assert_eq!(Rule2Comp2Mult.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_INT_MULT);
        assert_eq!(op_num_input(&fd, op), 2);
        assert_eq!(op_in(&fd, op, 0), Some(v));
        let neg = op_in(&fd, op, 1).unwrap();
        assert!(vn_is_constant(&fd, neg));
        assert_eq!(vn_offset(&fd, neg), calc_mask(4)); // -1 == all ones
    }

    // --- RuleSub2Add ------------------------------------------------------

    #[test]
    fn sub_to_add_inserts_mult_neg_one() {
        for high in [false, true] {
            let mut fd = build_fd();
            let a = make_input(&mut fd, 0x100, 4);
            let b = make_input(&mut fd, 0x104, 4);
            let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_SUB);
            wire(&mut fd, op, a, 0);
            wire(&mut fd, op, b, 1);
            if high {
                fd.set_high_level();
            }
            assert_eq!(RuleSub2Add.apply_op(op, &mut fd), 1);
            assert_eq!(op_code(&fd, op), OpCode::CPUI_INT_ADD);
            assert_eq!(op_in(&fd, op, 0), Some(a));
            let newvn = op_in(&fd, op, 1).unwrap();
            assert_eq!(fd.vbank().get(newvn).unwrap().get_high().is_some(), high);
            let multop = vn_def(&fd, newvn).unwrap();
            assert_eq!(op_code(&fd, multop), OpCode::CPUI_INT_MULT);
            assert_eq!(op_in(&fd, multop, 0), Some(b));
            let negone = op_in(&fd, multop, 1).unwrap();
            assert!(vn_is_constant(&fd, negone));
            assert_eq!(vn_offset(&fd, negone), calc_mask(4));
        }
    }

    // --- RuleXorCollapse --------------------------------------------------

    #[test]
    fn xor_collapse_const_const_folds() {
        // (V ^ c) == d  =>  V == (c^d)
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let c = fd.new_constant(4, 0x0f);
        let (_xorop, xorout) = def_op(&mut fd, OpCode::CPUI_INT_XOR, &[v, c], 4);
        let d = fd.new_constant(4, 0x33);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op, xorout, 0);
        wire(&mut fd, op, d, 1);
        assert_eq!(RuleXorCollapse.apply_op(op, &mut fd), 1);
        // slot0 becomes V, slot1 becomes constant 0x0f ^ 0x33.
        assert_eq!(op_in(&fd, op, 0), Some(v));
        let folded = op_in(&fd, op, 1).unwrap();
        assert!(vn_is_constant(&fd, folded));
        assert_eq!(vn_offset(&fd, folded), 0x0f ^ 0x33);
    }

    #[test]
    fn xor_collapse_var_with_zero_moves_term() {
        // (V ^ W) == 0  =>  V == W
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let w = make_input(&mut fd, 0x104, 4);
        let (_xorop, xorout) = def_op(&mut fd, OpCode::CPUI_INT_XOR, &[v, w], 4);
        let zero = fd.new_constant(4, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op, xorout, 0);
        wire(&mut fd, op, zero, 1);
        assert_eq!(RuleXorCollapse.apply_op(op, &mut fd), 1);
        // slot1 := W (the xor's second term), slot0 := V (the xor's first term)
        assert_eq!(op_in(&fd, op, 0), Some(v));
        assert_eq!(op_in(&fd, op, 1), Some(w));
    }

    #[test]
    fn xor_collapse_guards() {
        let mut fd = build_fd();
        // second operand not constant -> 0
        let v = make_input(&mut fd, 0x100, 4);
        let c = fd.new_constant(4, 0x0f);
        let (_xorop, xorout) = def_op(&mut fd, OpCode::CPUI_INT_XOR, &[v, c], 4);
        let dvar = make_input(&mut fd, 0x200, 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op, xorout, 0);
        wire(&mut fd, op, dvar, 1);
        assert_eq!(RuleXorCollapse.apply_op(op, &mut fd), 0);

        // slot0 not defined by an XOR -> 0
        let other = make_input(&mut fd, 0x300, 4);
        let d = fd.new_constant(4, 1);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, op2, other, 0);
        wire(&mut fd, op2, d, 1);
        assert_eq!(RuleXorCollapse.apply_op(op2, &mut fd), 0);
    }

    // --- RuleAddMultCollapse ---------------------------------------------

    #[test]
    fn add_mult_collapse_nested_add_constants() {
        // ((V + c1) + c0) => V + (c0+c1)
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let c1 = fd.new_constant(4, 10);
        let (_inner, innerout) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[v, c1], 4);
        let c0 = fd.new_constant(4, 20);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
        wire(&mut fd, op, innerout, 0);
        wire(&mut fd, op, c0, 1);
        assert_eq!(RuleAddMultCollapse.apply_op(op, &mut fd), 1);
        // slot0 := V (sub2), slot1 := const(30)
        assert_eq!(op_in(&fd, op, 0), Some(v));
        let folded = op_in(&fd, op, 1).unwrap();
        assert!(vn_is_constant(&fd, folded));
        assert_eq!(vn_offset(&fd, folded), 30);
    }

    #[test]
    fn add_mult_collapse_nested_mult_constants() {
        // ((V * c1) * c0) => V * (c0*c1)
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let c1 = fd.new_constant(4, 3);
        let (_inner, innerout) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[v, c1], 4);
        let c0 = fd.new_constant(4, 7);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_MULT);
        wire(&mut fd, op, innerout, 0);
        wire(&mut fd, op, c0, 1);
        assert_eq!(RuleAddMultCollapse.apply_op(op, &mut fd), 1);
        assert_eq!(op_in(&fd, op, 0), Some(v));
        let folded = op_in(&fd, op, 1).unwrap();
        assert_eq!(vn_offset(&fd, folded), 21);
    }

    #[test]
    fn add_mult_collapse_guards() {
        let mut fd = build_fd();
        // second operand not constant -> 0
        let v = make_input(&mut fd, 0x100, 4);
        let nc = make_input(&mut fd, 0x104, 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, nc, 1);
        assert_eq!(RuleAddMultCollapse.apply_op(op, &mut fd), 0);

        // inner op is a different opcode -> 0
        let c1 = fd.new_constant(4, 10);
        let (_inner, innerout) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[v, c1], 4);
        let c0 = fd.new_constant(4, 20);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD); // ADD over a MULT sub
        wire(&mut fd, op2, innerout, 0);
        wire(&mut fd, op2, c0, 1);
        assert_eq!(RuleAddMultCollapse.apply_op(op2, &mut fd), 0);
    }

    // --- RuleShift2Mult ---------------------------------------------------

    #[test]
    fn shift2mult_feeding_arithmetic() {
        // (V << 2) feeding an INT_ADD => V * 4
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let two = fd.new_constant(4, 2);
        let (shiftop, shiftout) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[v, two], 4);
        // descendant arithmetic op that reads shiftout
        let other = make_input(&mut fd, 0x200, 4);
        let _arith = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[shiftout, other], 4);
        assert_eq!(RuleShift2Mult.apply_op(shiftop, &mut fd), 1);
        assert_eq!(op_code(&fd, shiftop), OpCode::CPUI_INT_MULT);
        let c = op_in(&fd, shiftop, 1).unwrap();
        assert!(vn_is_constant(&fd, c));
        assert_eq!(vn_offset(&fd, c), 1u64 << 2); // 4
    }

    #[test]
    fn shift2mult_no_arithmetic_rejected_and_oversized_rejected() {
        let mut fd = build_fd();
        // No arithmetic descendant, def of in0 is none => flag stays 0 => reject.
        let v = make_input(&mut fd, 0x100, 4);
        let two = fd.new_constant(4, 2);
        let (shiftop, _shiftout) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[v, two], 4);
        assert_eq!(RuleShift2Mult.apply_op(shiftop, &mut fd), 0);
        assert_eq!(op_code(&fd, shiftop), OpCode::CPUI_INT_LEFT);

        // val >= 32 -> reject regardless of arithmetic.
        let v2 = make_input(&mut fd, 0x300, 4);
        let big = fd.new_constant(4, 40);
        let (shiftop2, sout2) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[v2, big], 4);
        let o2 = make_input(&mut fd, 0x400, 4);
        let _arith2 = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[sout2, o2], 4);
        assert_eq!(RuleShift2Mult.apply_op(shiftop2, &mut fd), 0);
    }

    // --- RuleSborrow / RuleScarry trivial cases (the ported half) ---------

    #[test]
    fn sborrow_trivial_zero_is_false() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let z = fd.new_constant(4, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_SBORROW);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, z, 1);
        assert_eq!(RuleSborrow.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
        let in0 = op_in(&fd, op, 0).unwrap();
        assert!(vn_is_constant(&fd, in0) && vn_offset(&fd, in0) == 0);
        // non-trivial sborrow(a,b) with no comparison consuming the output ->
        // the descend-walk finds no INT_EQUAL/INT_NOTEQUAL descendant -> 0.
        let a = make_input(&mut fd, 0x200, 4);
        let b = make_input(&mut fd, 0x204, 4);
        let (op2, _sout) = def_op(&mut fd, OpCode::CPUI_INT_SBORROW, &[a, b], 1);
        assert_eq!(RuleSborrow.apply_op(op2, &mut fd), 0);
    }

    #[test]
    fn scarry_trivial_zero_is_false() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let z = fd.new_constant(4, 0);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_SCARRY);
        wire(&mut fd, op, v, 0);
        wire(&mut fd, op, z, 1);
        assert_eq!(RuleScarry.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_COPY);
        assert_eq!(op_num_input(&fd, op), 1);
        // also fires when the *first* operand is the zero constant
        let z2 = fd.new_constant(4, 0);
        let w = make_input(&mut fd, 0x200, 4);
        let op2 = mk_op(&mut fd, 2, OpCode::CPUI_INT_SCARRY);
        wire(&mut fd, op2, z2, 0);
        wire(&mut fd, op2, w, 1);
        assert_eq!(RuleScarry.apply_op(op2, &mut fd), 1);
    }

    #[test]
    fn sborrow_notequal_folds_to_sless() {
        // `sborrow(a,b) != ((a + b*-1) s< 0)  =>  a s< b`  (RuleSborrow, the
        // NOTEQUAL/zside==0 branch).  Builds the canonical lifted form and
        // checks the consuming INT_NOTEQUAL is rewritten in place to INT_SLESS(a,b).
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x200, 4);
        let b = make_input(&mut fd, 0x204, 4);
        // a - b  ==  a + b*(-1)
        let neg1 = fd.new_constant(4, 0xffffffff);
        let (_multop, negb) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[b, neg1], 4);
        let (_addop, sub) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[a, negb], 4);
        // (a - b) s< 0
        let zero = fd.new_constant(4, 0);
        let (_slessop, slessout) = def_op(&mut fd, OpCode::CPUI_INT_SLESS, &[sub, zero], 1);
        // sborrow(a,b)
        let (sbop, sbout) = def_op(&mut fd, OpCode::CPUI_INT_SBORROW, &[a, b], 1);
        // sborrow(a,b) != ((a-b) s< 0)
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, cmp, sbout, 0);
        wire(&mut fd, cmp, slessout, 1);

        assert_eq!(RuleSborrow.apply_op(sbop, &mut fd), 1);
        // The NOTEQUAL was rewritten in place to a simple INT_SLESS(a,b).
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESS);
        assert_eq!(op_in(&fd, cmp, 0).unwrap(), a);
        assert_eq!(op_in(&fd, cmp, 1).unwrap(), b);
    }

    // --- RuleTestSign -----------------------------------------------------

    #[test]
    fn test_sign_srights_to_signed_compare() {
        // (V s>> 31) != 0  =>  V s< 0  (sgn = 1 from offset 0, complemented by
        // NOTEQUAL to -1 => SLESS path).
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let shamt = fd.new_constant(4, 31);
        let (srop, srout) = def_op(&mut fd, OpCode::CPUI_INT_SRIGHT, &[v, shamt], 4);
        // a comparison (srout != 0)
        let zero = fd.new_constant(4, 0);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, cmp, srout, 0);
        wire(&mut fd, cmp, zero, 1);
        assert_eq!(RuleTestSign.apply_op(srop, &mut fd), 1);
        // offset 0 => sgn=1, NOTEQUAL complements to -1 => SLESS: in0=V, in1=0.
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESS);
        assert_eq!(op_in(&fd, cmp, 0), Some(v));
        let in1 = op_in(&fd, cmp, 1).unwrap();
        assert!(vn_is_constant(&fd, in1) && vn_offset(&fd, in1) == 0);
    }

    #[test]
    fn test_sign_wrong_shift_amount_rejected() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let shamt = fd.new_constant(4, 16); // not 8*size-1
        let (srop, srout) = def_op(&mut fd, OpCode::CPUI_INT_SRIGHT, &[v, shamt], 4);
        let zero = fd.new_constant(4, 0);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, cmp, srout, 0);
        wire(&mut fd, cmp, zero, 1);
        assert_eq!(RuleTestSign.apply_op(srop, &mut fd), 0);
    }

    // --- RuleBoolZext (the EQUAL/NOTEQUAL branch is fully portable) --------

    #[test]
    fn bool_zext_compare_extended_bool() {
        // (zext(B) * -1) == -1  =>  B == 1
        let mut fd = build_fd();
        let b_in0 = make_input(&mut fd, 0x100, 1);
        let b_in1 = make_input(&mut fd, 0x101, 1);
        // boolean value: output of a BOOL_AND
        let (_aop, boolvn) = def_op(&mut fd, OpCode::CPUI_BOOL_AND, &[b_in0, b_in1], 1);
        // zext(B) : 4 bytes
        let (_zop, zout) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[boolvn], 4);
        // mult by -1 (mask of 4 bytes)
        let negone = fd.new_constant(4, calc_mask(4));
        let (_mop, mout) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[zout, negone], 4);
        // compare == -1
        let minus1 = fd.new_constant(4, calc_mask(4));
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, cmp, mout, 0);
        wire(&mut fd, cmp, minus1, 1);

        // Apply on the ZEXT op.
        let zop = vn_def(&fd, zout).unwrap();
        assert_eq!(RuleBoolZext.apply_op(zop, &mut fd), 1);
        // comparison's slot0 becomes the unextended boolean, slot1 the constant 1.
        assert_eq!(op_in(&fd, cmp, 0), Some(boolvn));
        let one = op_in(&fd, cmp, 1).unwrap();
        assert!(vn_is_constant(&fd, one));
        assert_eq!(vn_offset(&fd, one), 1);
    }

    // --- RulePropagateCopy ------------------------------------------------

    #[test]
    fn propagate_copy_replaces_input() {
        // op reads X where X = COPY(Y); propagate Y into op.
        let mut fd = build_fd();
        let y = make_input(&mut fd, 0x100, 4); // heritage-known input
        let (_copyop, x) = def_op(&mut fd, OpCode::CPUI_COPY, &[y], 4);
        let other = make_input(&mut fd, 0x200, 4);
        // a non-marker consumer (INT_ADD) reading x in slot 0
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
        wire(&mut fd, op, x, 0);
        wire(&mut fd, op, other, 1);
        assert_eq!(RulePropagateCopy.apply_op(op, &mut fd), 1);
        assert_eq!(op_in(&fd, op, 0), Some(y));
    }

    #[test]
    fn propagate_copy_records_machine_destinations_without_load_address_sources() {
        let mut fd = build_fd();
        let pointer = make_input(&mut fd, 0x100, 8);
        let memory = ram(&fd);
        let space = fd.new_varnode_space(&memory);
        let (_, loaded) = def_op(&mut fd, OpCode::CPUI_LOAD, &[space, pointer], 4);
        for offset in [0x80, 0x84] {
            let copyop = mk_op(&mut fd, 1, OpCode::CPUI_COPY);
            let copied = fd.new_varnode_out(4, &Address::new(memory.clone(), offset), copyop).unwrap();
            wire(&mut fd, copyop, loaded, 0);
            let other = make_input(&mut fd, 0x200 + offset, 4);
            let consumer = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
            wire(&mut fd, consumer, copied, 0);
            wire(&mut fd, consumer, other, 1);
            assert_eq!(RulePropagateCopy.apply_op(consumer, &mut fd), 1);
            assert_eq!(op_in(&fd, consumer, 0), Some(loaded));
        }
        let sources = fd.kuna_storage_sources(loaded);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].address.get_offset(), 0x80);
        assert_eq!(sources[1].address.get_offset(), 0x84);
        assert!(fd.kuna_storage_sources(pointer).is_empty());
    }

    #[test]
    fn propagate_copy_skips_non_written_and_non_copy() {
        let mut fd = build_fd();
        // input not written -> skip; defined-but-not-copy -> skip.
        let a = make_input(&mut fd, 0x100, 4);
        let b = make_input(&mut fd, 0x104, 4);
        let (_addop, addout) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[a, b], 4);
        let c = make_input(&mut fd, 0x200, 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_MULT);
        wire(&mut fd, op, addout, 0); // written by INT_ADD, not COPY
        wire(&mut fd, op, c, 1); // not written
        assert_eq!(RulePropagateCopy.apply_op(op, &mut fd), 0);
        assert!(fd.kuna_storage_sources(addout).is_empty());
        assert!(fd.kuna_storage_sources(a).is_empty());
        assert!(fd.kuna_storage_sources(b).is_empty());
    }

    #[test]
    fn propagate_copy_preserves_partial_global_store_for_markers() {
        use crate::dtype::{type_metatype, Datatype};
        use crate::varnode::varnode_flags;
        for (persistent, meta, marker, expected) in [
            (true, type_metatype::TYPE_PARTIALSTRUCT, true, 0),
            (true, type_metatype::TYPE_ARRAY, true, 0),
            (false, type_metatype::TYPE_PARTIALSTRUCT, true, 1),
            (true, type_metatype::TYPE_UINT, true, 1),
            (true, type_metatype::TYPE_STRUCT, true, 1),
            (true, type_metatype::TYPE_PARTIALSTRUCT, false, 1),
        ] {
            let mut fd = build_fd();
            let input = make_input(&mut fd, 0x100, 8);
            let (_, stored) = def_op(&mut fd, OpCode::CPUI_COPY, &[input], 8);
            let v = fd.vbank_mut().get_mut(stored).unwrap();
            if persistent { v.set_flags_pub(varnode_flags::persist); }
            v.update_type_locked(Rc::new(Datatype::new(8, meta)), true, true);
            let consumer = if marker {
                let iop = fd.new_constant(8, 0);
                let (op, _) = def_op(&mut fd, OpCode::CPUI_INDIRECT, &[stored, iop], 8);
                op
            } else {
                let zero = fd.new_constant(8, 0);
                let (op, _) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[stored, zero], 8);
                op
            };
            assert_eq!(RulePropagateCopy.apply_op(consumer, &mut fd), expected);
            assert_eq!(op_in(&fd, consumer, 0), Some(if expected == 0 { stored } else { input }));
        }
    }

    #[test]
    fn aggregate_load_store_needs_global_alias_ordering() {
        use crate::dtype::{type_metatype, Datatype};
        use crate::varnode::varnode_flags;
        for (level, expected) in [(crate::kuna_indexaliasguard::LEVEL_OFF, false),
            (crate::kuna_indexaliasguard::LEVEL_LOAD, false),
            (crate::kuna_indexaliasguard::LEVEL_FULL, false),
            (crate::kuna_indexaliasguard::LEVEL_GLOBAL, true)] {
            let manage = build_manager();
            let mut glb = ArchContext::new(manage);
            glb.index_alias_guard = level;
            let glb = Rc::new(glb);
            let memory = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
            let mut data = Funcdata::new("f", "f", glb, Address::new(memory.clone(),0x1000), 0x10000000, 0x40).unwrap();
            let load = data.new_op(2, Address::new(memory.clone(),0x1000));
            data.op_set_opcode_code(load, OpCode::CPUI_LOAD);
            let source = data.new_unique_out(8, load).unwrap();
            let copy = data.new_op(1, Address::new(memory.clone(),0x1004));
            data.op_set_opcode_code(copy, OpCode::CPUI_COPY);
            let output = data.new_varnode_out(8, &Address::new(memory,0x2000), copy).unwrap();
            let v = data.vbank_mut().get_mut(output).unwrap();
            v.set_flags_pub(varnode_flags::persist);
            v.update_type_locked(Rc::new(Datatype::new(8,type_metatype::TYPE_PARTIALSTRUCT)),true,true);
            assert_eq!(crate::p3_dataflow::kuna_globalfieldstore::keeps_store(&data,output,source),expected);
        }
    }

    // --- registration ordering -------------------------------------------

    #[test]
    fn specs_are_in_cpp_definition_order() {
        let specs = specs();
        assert_eq!(specs.len(), 22);
        // Spot-check the first, a middle, and the last by exercising the ctor
        // and the rule's getOpList (a cheap structural identity).
        let first = (specs[0].ctor)();
        assert_eq!(first.get_op_list(), vec![OpCode::CPUI_BOOL_AND, OpCode::CPUI_BOOL_OR]);
        let last = (specs[21].ctor)();
        assert_eq!(last.get_op_list(), vec![OpCode::CPUI_INT_ADD, OpCode::CPUI_INT_MULT]);
        // RuleCollapseConstants (index 14) applies to all opcodes (default list).
        let collapse = (specs[14].ctor)();
        assert!(collapse.get_op_list().len() > 2);
    }

    // =====================================================================
    // VERIFIER adversarial tests (item w5-s3-rules-3) — target the fully
    // ported rules whose rewrites are most fragile (slot selection, sgn
    // complement, the 1-i spacebase branch, the PIECE materialization).
    // =====================================================================

    /// RuleBoolZext, the INT_AND logic branch: `(zext(B1)*-1) & (zext(B2)*-1)`
    /// must rewrite to `zext(B1 && B2) * -1`.  This is the most complex
    /// multi-op rewrite in the batch; it exercises the `multop2` slot-selection
    /// (`multop1 == in0.def ? in1 : in0`) and the coeff==calc_mask(size) reuse.
    #[test]
    fn w5_s3_rules_3_bool_zext_and_branch_rewrites_to_zext_booland() {
        let mut fd = build_fd();
        // B1 = BOOL_AND(a,b) ; B2 = BOOL_OR(c,d)  (both boolean-by-opcode)
        let a = make_input(&mut fd, 0x100, 1);
        let b = make_input(&mut fd, 0x101, 1);
        let c = make_input(&mut fd, 0x102, 1);
        let d = make_input(&mut fd, 0x103, 1);
        let (_b1op, b1) = def_op(&mut fd, OpCode::CPUI_BOOL_AND, &[a, b], 1);
        let (_b2op, b2) = def_op(&mut fd, OpCode::CPUI_BOOL_OR, &[c, d], 1);
        // zext(B1), zext(B2) : 4 bytes
        let (_z1op, z1) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[b1], 4);
        let (_z2op, z2) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[b2], 4);
        // m1 = zext(B1) * -1 ; m2 = zext(B2) * -1
        let neg1a = fd.new_constant(4, calc_mask(4));
        let neg1b = fd.new_constant(4, calc_mask(4));
        let (_m1op, m1) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[z1, neg1a], 4);
        let (_m2op, m2) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[z2, neg1b], 4);
        // actionop = m1 & m2 (multop1 = m1's def is in slot0 of the AND here)
        let (andop, _andout) = def_op(&mut fd, OpCode::CPUI_INT_AND, &[m1, m2], 4);

        // apply on the ZEXT(B1) op (the rule's entry opcode is INT_ZEXT)
        let z1op = vn_def(&fd, z1).unwrap();
        assert_eq!(RuleBoolZext.apply_op(z1op, &mut fd), 1);

        // The AND op is now INT_MULT(newzext, -1); newzext = ZEXT(BOOL_AND(B1,B2)).
        assert_eq!(op_code(&fd, andop), OpCode::CPUI_INT_MULT);
        let newzout = op_in(&fd, andop, 0).unwrap();
        let coeff = op_in(&fd, andop, 1).unwrap();
        assert!(vn_is_constant(&fd, coeff));
        assert_eq!(vn_offset(&fd, coeff), calc_mask(4));
        let newzext = vn_def(&fd, newzout).unwrap();
        assert_eq!(op_code(&fd, newzext), OpCode::CPUI_INT_ZEXT);
        let boolres = op_in(&fd, newzext, 0).unwrap();
        let booland = vn_def(&fd, boolres).unwrap();
        // INT_AND maps to BOOL_AND; operands are the *unextended* booleans B1,B2.
        assert_eq!(op_code(&fd, booland), OpCode::CPUI_BOOL_AND);
        assert_eq!(op_in(&fd, booland, 0), Some(b1));
        assert_eq!(op_in(&fd, booland, 1), Some(b2));
    }

    /// RuleTestSign, the sgn == -1 path: `(V s>> 31) == -1` (INT_EQUAL, offset
    /// == calc_mask) gives sgn=-1, not complemented (EQUAL), so the rewrite is
    /// `V s< 0` (SLESS, in0=V, in1=0).  Distinct from the in-file NOTEQUAL/0
    /// case which goes through the complement to the same SLESS — here we reach
    /// SLESS via the raw -1 offset without complement.
    #[test]
    fn w5_s3_rules_3_test_sign_minus_one_equal_to_sless() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let shamt = fd.new_constant(4, 31);
        let (srop, srout) = def_op(&mut fd, OpCode::CPUI_INT_SRIGHT, &[v, shamt], 4);
        // compare: srout == -1  (offset == calc_mask(4))
        let minus1 = fd.new_constant(4, calc_mask(4));
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, cmp, srout, 0);
        wire(&mut fd, cmp, minus1, 1);
        assert_eq!(RuleTestSign.apply_op(srop, &mut fd), 1);
        // sgn = -1 (offset==mask), EQUAL does NOT complement => SLESS: in0=V,in1=0.
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESS);
        assert_eq!(op_in(&fd, cmp, 0), Some(v));
        let in1 = op_in(&fd, cmp, 1).unwrap();
        assert!(vn_is_constant(&fd, in1) && vn_offset(&fd, in1) == 0);
    }

    /// RuleTestSign, sgn == 1 with a NON-complementing EQUAL: `(V s>> 31) == 0`
    /// gives sgn=1, EQUAL keeps it, so SLESSEQUAL with `0 <= V` (in0=0, in1=V).
    /// This is the SLESSEQUAL arm, untouched by the in-file tests.
    #[test]
    fn w5_s3_rules_3_test_sign_zero_equal_to_slessequal() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 4);
        let shamt = fd.new_constant(4, 31);
        let (srop, srout) = def_op(&mut fd, OpCode::CPUI_INT_SRIGHT, &[v, shamt], 4);
        let zero = fd.new_constant(4, 0);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, cmp, srout, 0);
        wire(&mut fd, cmp, zero, 1);
        assert_eq!(RuleTestSign.apply_op(srop, &mut fd), 1);
        // sgn=1, EQUAL keeps sgn => SLESSEQUAL with in0=0, in1=V (0 s<= V).
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESSEQUAL);
        let in0 = op_in(&fd, cmp, 0).unwrap();
        assert!(vn_is_constant(&fd, in0) && vn_offset(&fd, in0) == 0);
        assert_eq!(op_in(&fd, cmp, 1), Some(v));
    }

    /// RuleAddMultCollapse 3-term branch must NOT fire when the base is not an
    /// input spacebase (the `isSpacebase()&&isInput()` guard).  `make_input`
    /// produces an input that is NOT a spacebase, so the `(stackbase + c1) +
    /// other) + c0` shape with a plain base falls through the `for i` loop and
    /// the rule returns 0 (no rewrite).  This pins the conservative side of the
    /// spacebase guard (the fire side needs the spacebase flag, which is not
    /// settable through the public API at W5 — its fire path is covered by the
    /// nested-constant in-file tests and re-derived in the verdict).
    #[test]
    fn w5_s3_rules_3_addmult_three_term_requires_input_spacebase() {
        let mut fd = build_fd();
        let base = make_input(&mut fd, 0x200, 4); // input, but NOT spacebase
        let c1 = fd.new_constant(4, 0x10);
        let (_baseop, baseout) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[base, c1], 4);
        let other = make_input(&mut fd, 0x300, 4);
        // inner ADD: (base+c1) in slot0, other in slot1.  Non-constant c1 path
        // enters the `for i` loop; base is not a spacebase => no rewrite.
        let (_innerop, innerout) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[baseout, other], 4);
        let c0 = fd.new_constant(4, 0x07);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_ADD);
        wire(&mut fd, op, innerout, 0);
        wire(&mut fd, op, c0, 1);
        assert_eq!(RuleAddMultCollapse.apply_op(op, &mut fd), 0);
        // unchanged: still an INT_ADD with the inner sum in slot0 and c0 in slot1.
        assert_eq!(op_code(&fd, op), OpCode::CPUI_INT_ADD);
        assert_eq!(op_in(&fd, op, 0), Some(innerout));
    }

    /// RuleShiftPiece, the zero-extend tail (`concatsize < out*8`): build the
    /// PIECE narrower than the output, so the rule inserts a NEW PIECE op and
    /// rewrites the original op to ZEXT(newpiece).  `(zext(V) << 16) | zext(W)`
    /// with V,W 1-byte each but the OR output 4 bytes: concatsize = 16 + 8 = 24
    /// (since sa must equal 8*size(W) = 8, we use sa=8) < 32 => ZEXT tail.
    #[test]
    fn w5_s3_rules_3_shiftpiece_zext_tail() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 1);
        let w = make_input(&mut fd, 0x102, 1);
        let (_zvop, zv) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[v], 4);
        let sa = fd.new_constant(4, 8); // sa == 8*size(W) == 8
        let (_shop, shout) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[zv, sa], 4);
        let (_zwop, zw) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[w], 4);
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_OR);
        wire(&mut fd, op, shout, 0);
        wire(&mut fd, op, zw, 1);
        let _out = fd.fd.new_unique_out(4, op).expect("newUniqueOut");

        assert_eq!(RuleShiftPiece.apply_op(op, &mut fd), 1);
        // concatsize = 8 + 8 = 16 < 32 => op becomes ZEXT(newpiece), where
        // newpiece = PIECE(V, W) of size 16/8 = 2 bytes.
        assert_eq!(op_code(&fd, op), OpCode::CPUI_INT_ZEXT);
        let pieceout = op_in(&fd, op, 0).unwrap();
        assert_eq!(vn_size(&fd, pieceout), 2);
        let pieceop = vn_def(&fd, pieceout).unwrap();
        assert_eq!(op_code(&fd, pieceop), OpCode::CPUI_PIECE);
        assert_eq!(op_in(&fd, pieceop, 0), Some(v));
        assert_eq!(op_in(&fd, pieceop, 1), Some(w));
    }

    /// RuleShiftPiece, the exact-size PIECE case: `(zext(V) << 16) | zext(W)`
    /// with sizes lined up (sa == 8*size(W), concatsize == 8*out) rewrites the
    /// op in place to `PIECE(V, W)`.  Exercises the swap branch (shiftop chosen
    /// by which input is the INT_LEFT) and the concatsize == out*8 equal path.
    #[test]
    fn w5_s3_rules_3_shiftpiece_exact_piece() {
        let mut fd = build_fd();
        // V (2 bytes), W (2 bytes); out is 4 bytes.
        let v = make_input(&mut fd, 0x100, 2);
        let w = make_input(&mut fd, 0x102, 2);
        // zext(V) -> 4 bytes, then << 16
        let (_zvop, zv) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[v], 4);
        let sa = fd.new_constant(4, 16);
        let (_shop, shout) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[zv, sa], 4);
        // zext(W) -> 4 bytes (the zextloop low piece)
        let (_zwop, zw) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[w], 4);
        // op = shout | zw  (shiftop in slot0, zextloop in slot1)
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_OR);
        wire(&mut fd, op, shout, 0);
        wire(&mut fd, op, zw, 1);
        let out = fd.fd.new_unique_out(4, op).expect("newUniqueOut");
        let _ = out;

        assert_eq!(RuleShiftPiece.apply_op(op, &mut fd), 1);
        // concatsize == 16 + 8*2 == 32 == out*8 => in-place PIECE(V, W).
        assert_eq!(op_code(&fd, op), OpCode::CPUI_PIECE);
        assert_eq!(op_in(&fd, op, 0), Some(v));
        assert_eq!(op_in(&fd, op, 1), Some(w));
    }

    /// RuleShiftPiece swap branch: when the INT_LEFT is in slot1 (not slot0),
    /// the rule swaps `shiftop`/`zextloop` so the shift is still found.  Mirror
    /// of the exact-PIECE test with the operands transposed; result identical.
    #[test]
    fn w5_s3_rules_3_shiftpiece_swap_when_left_in_slot1() {
        let mut fd = build_fd();
        let v = make_input(&mut fd, 0x100, 2);
        let w = make_input(&mut fd, 0x102, 2);
        let (_zvop, zv) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[v], 4);
        let sa = fd.new_constant(4, 16);
        let (_shop, shout) = def_op(&mut fd, OpCode::CPUI_INT_LEFT, &[zv, sa], 4);
        let (_zwop, zw) = def_op(&mut fd, OpCode::CPUI_INT_ZEXT, &[w], 4);
        // op = zw | shout  (zextloop in slot0, shiftop in slot1 -> triggers swap)
        let op = mk_op(&mut fd, 2, OpCode::CPUI_INT_OR);
        wire(&mut fd, op, zw, 0);
        wire(&mut fd, op, shout, 1);
        let _out = fd.fd.new_unique_out(4, op).expect("newUniqueOut");

        assert_eq!(RuleShiftPiece.apply_op(op, &mut fd), 1);
        assert_eq!(op_code(&fd, op), OpCode::CPUI_PIECE);
        assert_eq!(op_in(&fd, op, 0), Some(v));
        assert_eq!(op_in(&fd, op, 1), Some(w));
    }

    // =====================================================================
    // VERIFIER adversarial tests (item w10-sborrow-compare) — cover the
    // branches the porter's single test did NOT: the EQUAL/SLESSEQUAL arm,
    // the zside==0 vs zside==1 operand swaps, RuleScarry's newConstant(-#W)
    // fold, and the AddExpression equivalence gate (false-fold guard).
    // =====================================================================

    /// RuleSborrow EQUAL arm, zside==1: `sborrow(a,b) == ((a + b*-1) s< 0) => b s<= a`.
    /// SLESS(sub, zero): getIn(0)=sub non-const => check getIn(1)=zero matches 0
    /// => zside=1, xvn=getIn(0)=sub.  EQUAL arm => INT_SLESSEQUAL; slot zside(1)=avn,
    /// slot 1-zside(0)=bvn.
    #[test]
    fn w10_sborrow_equal_zside1_folds_to_slessequal() {
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x200, 4);
        let b = make_input(&mut fd, 0x204, 4);
        let neg1 = fd.new_constant(4, 0xffffffff);
        let (_multop, negb) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[b, neg1], 4);
        let (_addop, sub) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[a, negb], 4);
        let zero = fd.new_constant(4, 0);
        let (_slessop, slessout) = def_op(&mut fd, OpCode::CPUI_INT_SLESS, &[sub, zero], 1);
        let (sbop, sbout) = def_op(&mut fd, OpCode::CPUI_INT_SBORROW, &[a, b], 1);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_EQUAL);
        wire(&mut fd, cmp, sbout, 0);
        wire(&mut fd, cmp, slessout, 1);

        assert_eq!(RuleSborrow.apply_op(sbop, &mut fd), 1);
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESSEQUAL);
        // zside==1: slot 1 = avn (a), slot 0 = bvn (b)
        assert_eq!(op_in(&fd, cmp, 1).unwrap(), a);
        assert_eq!(op_in(&fd, cmp, 0).unwrap(), b);
    }

    /// RuleSborrow NOTEQUAL arm, zside==0: SLESS(zero, sub) puts the zero in
    /// slot 0 => zside=0, xvn=getIn(1)=sub.  NOTEQUAL arm => INT_SLESS; slot
    /// 1-zside(1)=avn, slot zside(0)=bvn  => a s< b.
    #[test]
    fn w10_sborrow_notequal_zside0_folds_to_sless() {
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x200, 4);
        let b = make_input(&mut fd, 0x204, 4);
        let neg1 = fd.new_constant(4, 0xffffffff);
        let (_multop, negb) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[b, neg1], 4);
        let (_addop, sub) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[a, negb], 4);
        let zero = fd.new_constant(4, 0);
        let (_slessop, slessout) = def_op(&mut fd, OpCode::CPUI_INT_SLESS, &[zero, sub], 1);
        let (sbop, sbout) = def_op(&mut fd, OpCode::CPUI_INT_SBORROW, &[a, b], 1);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, cmp, sbout, 0);
        wire(&mut fd, cmp, slessout, 1);

        assert_eq!(RuleSborrow.apply_op(sbop, &mut fd), 1);
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESS);
        // zside==0: slot 1 = avn (a), slot 0 = bvn (b)
        assert_eq!(op_in(&fd, cmp, 1).unwrap(), a);
        assert_eq!(op_in(&fd, cmp, 0).unwrap(), b);
    }

    /// RuleSborrow false-fold guard: when the SLESS expression is NOT equivalent
    /// to `a - b` (reads an unrelated `c`), the AddExpression gate rejects and
    /// the rule returns 0 leaving the comparison opcode untouched.
    #[test]
    fn w10_sborrow_nonequivalent_expr_rejected() {
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x200, 4);
        let b = make_input(&mut fd, 0x204, 4);
        let c = make_input(&mut fd, 0x208, 4);
        let neg1 = fd.new_constant(4, 0xffffffff);
        let (_multop, negc) = def_op(&mut fd, OpCode::CPUI_INT_MULT, &[c, neg1], 4);
        let (_addop, sub) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[a, negc], 4);
        let zero = fd.new_constant(4, 0);
        let (_slessop, slessout) = def_op(&mut fd, OpCode::CPUI_INT_SLESS, &[sub, zero], 1);
        let (sbop, sbout) = def_op(&mut fd, OpCode::CPUI_INT_SBORROW, &[a, b], 1);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, cmp, sbout, 0);
        wire(&mut fd, cmp, slessout, 1);

        assert_eq!(RuleSborrow.apply_op(sbop, &mut fd), 0);
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_NOTEQUAL);
    }

    /// RuleScarry constant fold: `scarry(a,#W) != ((a + #W) s< 0) => a s< -#W`.
    /// SLESS(sum, zero): getIn(0)=sum non-const, getIn(1)=zero matches 0 =>
    /// zside==1, xvn=getIn(0)=sum.  #W = 5 (4 bytes) => newConst = -5 & mask =
    /// 0xfffffffb.  NOTEQUAL arm => INT_SLESS, slot 1-zside(0)=avn, slot
    /// zside(1)=newConst  => a s< -#W.  This pins the C++ `newConstant(-#W)`
    /// materialization and the (wrapping) negation mask.
    #[test]
    fn w10_scarry_constant_notequal_folds_to_sless_negconst() {
        let mut fd = build_fd();
        let a = make_input(&mut fd, 0x200, 4);
        let w = fd.new_constant(4, 5);
        let (_addop, sum) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[a, w], 4);
        let zero = fd.new_constant(4, 0);
        let (_slessop, slessout) = def_op(&mut fd, OpCode::CPUI_INT_SLESS, &[sum, zero], 1);
        let (scop, scout) = def_op(&mut fd, OpCode::CPUI_INT_SCARRY, &[a, w], 1);
        let cmp = mk_op(&mut fd, 2, OpCode::CPUI_INT_NOTEQUAL);
        wire(&mut fd, cmp, scout, 0);
        wire(&mut fd, cmp, slessout, 1);

        assert_eq!(RuleScarry.apply_op(scop, &mut fd), 1);
        assert_eq!(op_code(&fd, cmp), OpCode::CPUI_INT_SLESS);
        // zside==1: slot 1-zside(0) = avn (a), slot zside(1) = newConst
        assert_eq!(op_in(&fd, cmp, 0).unwrap(), a);
        let nc = op_in(&fd, cmp, 1).unwrap();
        assert!(vn_is_constant(&fd, nc));
        // newval = -5 & mask(4) = 0xfffffffb
        assert_eq!(vn_offset(&fd, nc), 0xfffffffb);
    }

    // --- W10: Convert #17 equate survives the size-4 fold (DynamicHash re-bind) -

    use crate::database::{symbol_dispflags, SymbolId};
    use crate::dtype::{type_metatype, Datatype};
    use kuna_base::space::SpacebaseSpace;
    use kuna_base::types::{uint4, uintb};

    /// Like [`build_fd`] but with a `stack` spacebase space registered, so
    /// `Funcdata::new` attaches a `ScopeLocal` (`localmap`) — required for the
    /// equate-Symbol lookups the dynamic-mapping re-bind exercises.
    fn build_fd_with_localmap() -> Fd {
        let mut manage = build_manager();
        let ram = Rc::clone(manage.get_space_by_name("ram").unwrap());
        // A spacebase space literally named "stack" is what `insert_space`
        // recognizes as the stack space (space.rs:2507).
        manage
            .insert_space(Rc::new(SpacebaseSpace::new("stack", 5, 8, &ram, 0, true, false)))
            .unwrap();
        let glb = Rc::new(ArchContext::new(manage));
        let r = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(r, 0x1000);
        let mut fd = Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap();
        let root = fd.bblocks_root_pub();
        let block = fd.bblocks_mut().new_block_basic(root);
        Fd { fd, block }
    }

    /// Register an EquateSymbol in the function's local scope with the given
    /// display `format` and `value` (the convert `map ... <fmt> <val>` effect),
    /// returning its Symbol id.  No special-casing: the caller supplies value and
    /// format, exactly as the datatest's `map convert` line does.
    fn add_equate(fd: &mut Fd, format: uint4, value: uintb) -> SymbolId {
        let base1 = Rc::new(Datatype::new(1, type_metatype::TYPE_UNKNOWN));
        let addr = pc(fd);
        fd.fd
            .get_scope_local_mut()
            .expect("build_fd_with_localmap registers a stack space -> localmap is Some")
            .add_equate_symbol("", format, value, &addr, 0, base1)
            .expect("add_equate_symbol")
    }

    /// Adversarial #1: an equate parked on a size-8 constant survives the
    /// constant-fold to a size-4 constant (SUBPIECE truncating high bytes,
    /// op.cc:531) — the new constant re-binds the equate and the forced char
    /// display format is recovered.  This is the convert `L'a'` (#17) mechanism.
    #[test]
    fn w10_equate_survives_size4_fold_via_collapse_subpiece() {
        let mut fd = build_fd_with_localmap();
        let sym = add_equate(&mut fd, symbol_dispflags::FORCE_CHAR, 0x61);

        // Size-8 source constant carrying the equate binding (the early
        // ActionDynamicMapping `setSymbolEntry` effect).
        let src8 = fd.new_constant(8, 0x61);
        fd.vbank_mut().get_mut(src8).unwrap().set_kuna_symbol_entry(sym);
        assert_eq!(fd.vn_high_display_format(src8), symbol_dispflags::FORCE_CHAR);

        // A SUBPIECE(src8, 0) truncating the HIGH bytes — exactly the op shape
        // `RuleCollapseConstants` collapses, with `markedInput` set because src8
        // carries the equate.  The arithmetic fold needs the engine's OpBehavior
        // table (absent in the hand-built test arch), so drive the
        // symbol-propagation half (`collapseConstantSymbol`) directly on the
        // fresh size-4 folded constant the rule would produce.
        let off0 = fd.new_constant(8, 0); // SUBPIECE slot-1 offset == 0 -> high trunc
        let (subop, _subout) = def_op(&mut fd, OpCode::CPUI_SUBPIECE, &[src8, off0], 4);
        let folded = fd.new_constant(4, 0x61);
        collapse_constant_symbol(subop, folded, &mut fd);

        // The equate re-bound onto the folded size-4 constant AND the forced
        // char format is recovered (would render `L'a'`).
        assert_eq!(fd.vbank().get(folded).unwrap().get_size(), 4);
        assert!(fd.vbank().get(folded).unwrap().kuna_symbol_entry().is_some());
        assert_eq!(fd.vn_high_display_format(folded), symbol_dispflags::FORCE_CHAR);

        // Negative control on the opcode selection: a SUBPIECE truncating the LOW
        // bytes (slot-1 offset != 0) must NOT propagate (op.cc:530-532).
        let off1 = fd.new_constant(8, 4);
        let (sublow, _o) = def_op(&mut fd, OpCode::CPUI_SUBPIECE, &[src8, off1], 4);
        let folded_low = fd.new_constant(4, 0x61);
        collapse_constant_symbol(sublow, folded_low, &mut fd);
        assert!(
            fd.vbank().get(folded_low).unwrap().kuna_symbol_entry().is_none(),
            "low-byte SUBPIECE truncation must not carry the equate"
        );
    }

    /// Adversarial #2: a non-folding equate (the constant is NOT size-folded;
    /// the value stays put) keeps working — a same-size COPY collapse re-binds
    /// the equate just like the 16 convert equates that never fold size.
    #[test]
    fn w10_non_folding_equate_still_rebinds_on_copy() {
        let mut fd = build_fd_with_localmap();
        let sym = add_equate(&mut fd, symbol_dispflags::FORCE_HEX, 0x3e8);

        let src4 = fd.new_constant(4, 0x3e8);
        fd.vbank_mut().get_mut(src4).unwrap().set_kuna_symbol_entry(sym);

        // INT_ADD(src4, 0): the marked input is slot 0 (collapseConstantSymbol's
        // INT_ADD arm, op.cc:551).  Same-size, value-identical fold (isValueClose
        // trivially true).  Drive `collapseConstantSymbol` directly on the folded
        // constant (the arithmetic fold needs OpBehavior, absent in the test arch).
        let zero = fd.new_constant(4, 0);
        let (addop, _out) = def_op(&mut fd, OpCode::CPUI_INT_ADD, &[src4, zero], 4);
        let folded = fd.new_constant(4, 0x3e8);
        collapse_constant_symbol(addop, folded, &mut fd);
        assert_eq!(vn_offset(&fd, folded), 0x3e8);
        assert!(fd.vbank().get(folded).unwrap().kuna_symbol_entry().is_some());
        // Format faithfully follows the Symbol (hex here, not char) — no
        // hardcoded value/format anywhere in the path.
        assert_eq!(fd.vn_high_display_format(folded), symbol_dispflags::FORCE_HEX);
    }

    /// Adversarial #3 (no special-casing): the re-bind is purely value-driven by
    /// `EquateSymbol::isValueClose`.  A two's-complement fold (value 0x61 ->
    /// folded constant -0x61) still re-binds (isValueClose accepts negation),
    /// while a genuinely distant constant does NOT — proving the gate keys on the
    /// equate value, not on any hardcoded constant/function name.
    #[test]
    fn w10_value_close_gate_drives_rebind_not_special_case() {
        // Negation transform: copy_symbol_if_valid copies (isValueClose true).
        let mut fd = build_fd_with_localmap();
        let sym = add_equate(&mut fd, symbol_dispflags::FORCE_CHAR, 0x61);
        let src = fd.new_constant(8, 0x61);
        fd.vbank_mut().get_mut(src).unwrap().set_kuna_symbol_entry(sym);
        // -0x61 in size-4 (two's complement) — close to the equate by negation.
        let neg = fd.new_constant(4, 0x61u64.wrapping_neg() & 0xffff_ffff);
        fd.copy_symbol_if_valid(neg, src);
        assert!(
            fd.vbank().get(neg).unwrap().kuna_symbol_entry().is_some(),
            "isValueClose(negation) must re-bind"
        );

        // A distant value (0x12345) is NOT close -> no re-bind (no special-case
        // that blindly copies whenever a binding is present).
        let far = fd.new_constant(4, 0x12345);
        fd.copy_symbol_if_valid(far, src);
        assert!(
            fd.vbank().get(far).unwrap().kuna_symbol_entry().is_none(),
            "a distant constant must NOT inherit the equate"
        );
    }
}
