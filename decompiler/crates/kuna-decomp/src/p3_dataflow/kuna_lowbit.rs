//! Look ahead along one mandatory path of a low-bit trace.

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;

/// A function input always fails `set_replacement` for a sub-byte flag.
/// Follow only edges that `trace_backward` must take with the same mask.
/// Bound work per normal trace step, even on cycles or an early refusal.
pub(super) fn requires_input(data: &Funcdata, cursor: &mut Option<VarnodeId>) -> bool {
    let Some(mut vn) = cursor.take() else { return false };
    for _ in 0..32 {
        let Some(value) = data.vbank().get(vn) else { return false };
        if value.is_constant() {
            return false;
        }
        if value.is_input() {
            return true;
        }
        let Some(op) = value.get_def().and_then(|id| data.obank().get(id)) else { return false };
        if value.get_size() == 1 && op.is_bool_output() {
            return false;
        }
        let Some(first) = op.get_in(0) else { return false };
        match op.code() {
            OpCode::CPUI_COPY
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_MULT => {}
            OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT
                if data.vbank().get(first).is_some_and(|v| v.get_size() > 0) => {}
            OpCode::CPUI_SUBPIECE
                if op.get_in(1).and_then(|id| data.vbank().get(id))
                    .is_some_and(|v| v.is_constant() && v.get_offset() == 0) => {}
            _ => return false,
        }
        vn = first;
    }
    *cursor = Some(vn);
    false
}
