//! Carmel shifts an accumulator left eight bits and back to discard its guard
//! bits. The intervening limiter can change the value, but not whether it is zero.

use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::universalaction::RuleRow;
use kuna_num::opcodes::OpCode::{self, *};

pub(crate) const RULE: RuleRow = RuleRow {
    name: "carmelzero",
    group: "analysis",
    ctor: || Box::new(Zero),
};

struct Zero;

/// Match the two arms of limitWide. A selected bound is either 0x7fffffff
/// or its complement, both nonzero even after shifting right eight. The mask
/// must be all zeroes or all ones, and may only select the bound for a nonzero
/// raw value. The other input to BOOL_AND (ALIM) can be either true or false.
fn source(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    let bank = data.vbank();
    let def = |v, code| {
        let p = data.obank().get(bank.get(v)?.get_def()?)?;
        (p.code() == code).then_some(p)
    };
    let constant = |v, n| bank.get(v).is_some_and(|x| x.is_constant() && x.get_offset() == n);
    let compare = data.obank().get(op)?;
    let value = compare.get_in(0)?;
    if bank.get(value)?.get_size() != 5 || !constant(compare.get_in(1)?, 0) {
        return None;
    }
    let right = def(value, CPUI_INT_SRIGHT)?;
    if !constant(right.get_in(1)?, 8) {
        return None;
    }
    let select = def(right.get_in(0)?, CPUI_INT_OR)?;
    let keep = def(select.get_in(0)?, CPUI_INT_AND)?;
    let clip = def(select.get_in(1)?, CPUI_INT_AND)?;
    let raw = keep.get_in(0)?;
    let left = def(raw, CPUI_INT_LEFT)?;
    let input = left.get_in(0)?;
    if !constant(left.get_in(1)?, 8) || bank.get(input)?.is_free() {
        return None;
    }
    let mask = def(keep.get_in(1)?, CPUI_INT_NEGATE)?.get_in(0)?;
    let bound = if clip.get_in(1)? == mask {
        clip.get_in(0)?
    } else if clip.get_in(0)? == mask {
        clip.get_in(1)?
    } else {
        return None;
    };
    if !constant(bound, 0x7fff_ffff) {
        let xor = def(bound, CPUI_INT_XOR)?;
        let sign = def(xor.get_in(0)?, CPUI_INT_SRIGHT)?;
        if !constant(xor.get_in(1)?, 0x7fff_ffff) || sign.get_in(0)? != raw || !constant(sign.get_in(1)?, 39) {
            return None;
        }
    }
    // Rule2Comp2Mult canonicalizes -zext(flag) before comparisons run.
    let negative = def(mask, CPUI_INT_MULT)?;
    if !constant(negative.get_in(1)?, 0xff_ffff_ffff) {
        return None;
    }
    let extend = def(negative.get_in(0)?, CPUI_INT_ZEXT)?;
    let enabled = def(extend.get_in(0)?, CPUI_BOOL_AND)?;
    let overflow = def(enabled.get_in(0)?, CPUI_INT_NOTEQUAL)?;
    let a = overflow.get_in(0)?;
    let b = overflow.get_in(1)?;
    // For a shift of a lone sign bit the extension test reduces to raw != 0.
    if a == raw && constant(b, 0) {
        return Some(input);
    }
    let low = def(a, CPUI_INT_SEXT)?.get_in(0)?;
    let cut = def(low, CPUI_SUBPIECE)?;
    (b == raw && bank.get(low)?.get_size() == 4 && cut.get_in(0)? == raw && constant(cut.get_in(1)?, 0))
        .then_some(input)
}

impl Rule for Zero {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![CPUI_INT_EQUAL, CPUI_INT_NOTEQUAL]
    }

    fn clone_rule(&self, groups: &ActionGroupList) -> Option<Box<dyn Rule>> {
        groups.contains(RULE.group).then_some(Box::new(Zero))
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> i32 {
        let Some(input) = source(data, op) else { return 0 };
        // Only redirect this test. Other readers still see the limited result
        // and the flags of both shifts, even if they are used in another block.
        let cut = data.new_op(2, data.obank().get(op).unwrap().get_addr().clone());
        data.op_set_opcode_code(cut, CPUI_SUBPIECE);
        let low = data.new_unique_out(4, cut).unwrap();
        let offset = data.new_constant(4, 0);
        data.op_set_input(cut, input, 0).unwrap();
        data.op_set_input(cut, offset, 1).unwrap();
        data.op_insert_before(cut, op);
        let zero = data.new_constant(4, 0);
        data.op_set_input(op, low, 0).unwrap();
        data.op_set_input(op, zero, 1).unwrap();
        1
    }
}

#[cfg(test)]
mod tests;
