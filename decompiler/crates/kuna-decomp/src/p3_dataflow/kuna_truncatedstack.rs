//! Resolve the synthetic call-stack LOAD without lowering real memory
//! accesses before their aliases are ready for stack heritage.

use crate::context::OpId;
use crate::funcdata::Funcdata;
use kuna_base::address::calc_mask;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

// SUBPIECE truncates the address in words. RuleLoadVarnode scales it to bytes.
fn adjustment_units(space: &AddrSpace, delta: u64) -> u64 {
    delta & calc_mask(space.get_addr_size() as i32)
}

/// The back-chain store and the register write can share the wide add
/// (e.g. e500 stwu). Its low address bits depend only on the logical
/// stack input and the constant, even if other uses need the upper bits.
pub(super) fn placeholder_offset(data: &Funcdata, op: OpId) -> Option<(Rc<AddrSpace>, u64, i32)> {
    let stack = data.get_arch().manage().get_stack_space()?;
    let space = stack.get_contain()?;
    let load = data.obank().get(op)?;
    let id = data.vbank().get(load.get_in(0)?)?;
    if !space.is_truncated() || id.get_offset() != space.get_index() as u64 {
        return None;
    }
    let ptr = data.vbank().get(load.get_in(1)?)?;
    let sub = data.obank().get(ptr.get_def()?)?;
    if ptr.get_size() != space.get_addr_size() as i32 || sub.code() != OpCode::CPUI_SUBPIECE {
        return None;
    }
    let shift = data.vbank().get(sub.get_in(1)?)?;
    if !shift.is_constant() || shift.get_offset() != 0 {
        return None;
    }
    let add = data
        .obank()
        .get(data.vbank().get(sub.get_in(0)?)?.get_def()?)?;
    if add.code() != OpCode::CPUI_INT_ADD {
        return None;
    }
    let base = data.vbank().get(add.get_in(0)?)?;
    let delta = data.vbank().get(add.get_in(1)?)?;
    let piece = data.obank().get(base.get_def()?)?;
    if !delta.is_constant() || piece.code() != OpCode::CPUI_PIECE {
        return None;
    }
    let input = data.vbank().get(piece.get_in(1)?)?;
    let logical = stack.get_spacebase(0).ok()?;
    if !input.is_spacebase()
        || !input.is_input()
        || input.get_addr() != &logical.get_addr()
        || input.get_size() != ptr.get_size()
        || input.get_size() != logical.size as i32
    {
        return None;
    }
    // Look up the call only after proving the address shape.
    // A locked stack parameter can also carry the placeholder flag. Only
    // the synthetic input refers directly to the caller's stack pointer.
    let call = data.lone_descend(load.get_out()?)?;
    let index = data.get_call_specs_index(call)?;
    let fc = data.get_call_specs(index);
    if !fc.is_input_active() || fc.get_spacebase_relative(data)? != load.get_in(1)? {
        return None;
    }
    Some((
        Rc::clone(stack),
        adjustment_units(space, delta.get_offset()),
        index,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::spacetype;

    #[test]
    fn truncate_before_scaling_a_word_address() {
        let space = AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 2, 2, 1, 0, 0, 0);
        let words = adjustment_units(&space, 0x10001);
        assert_eq!(AddrSpace::address_to_byte(words, space.get_word_size()), 2);
    }
}
