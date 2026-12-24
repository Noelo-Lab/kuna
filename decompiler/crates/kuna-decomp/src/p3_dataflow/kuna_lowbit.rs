//! Look ahead along one mandatory path of a low-bit trace.

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

/// Only these definitions can be part of a proved path. A mutation of
/// any such operation invalidates the op bank's half of the proof.
pub(crate) fn follows(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_COPY
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_MULT
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_SEXT
            | OpCode::CPUI_SUBPIECE
    )
}

/// Keep only the start of the last long path. Matching allocation identity
/// ties the proof to both banks, even if an entire bank was exchanged.
pub(super) fn remember(data: &mut Funcdata, root: VarnodeId) {
    let path = Rc::new(root);
    data.vbank_mut().low_bit_input = Some(Rc::clone(&path));
    data.obank_mut().low_bit_input = Some(path);
}

fn previous(data: &Funcdata) -> Option<VarnodeId> {
    let root = data.vbank().low_bit_input.as_ref()?;
    Rc::ptr_eq(root, data.obank().low_bit_input.as_ref()?).then_some(**root)
}

/// A function input always fails `set_replacement` for a sub-byte flag.
/// Follow only edges that `trace_backward` must take with the same mask.
/// Bound work per normal trace step, even on cycles or an early refusal.
pub(super) fn requires_input(data: &Funcdata, cursor: &mut Option<VarnodeId>) -> bool {
    let Some(mut vn) = cursor.take() else { return false };
    let known = previous(data);
    for _ in 0..32 {
        if Some(vn) == known {
            // The rest of the known path is not read here.
            data.drop_rule_reads();
            return true;
        }
        let Some(value) = data.read_vn(vn) else { return false };
        if value.is_constant() {
            return false;
        }
        if value.is_input() {
            return true;
        }
        let Some(op) = value.get_def().and_then(|id| data.read_op(id)) else { return false };
        if value.get_size() == 1 && op.is_bool_output() {
            return false;
        }
        let Some(first) = op.get_in(0) else { return false };
        if !follows(op.code()) {
            return false;
        }
        match op.code() {
            OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT
                if !data.read_vn(first).is_some_and(|v| v.get_size() > 0) => return false,
            OpCode::CPUI_SUBPIECE
                if !op.get_in(1).and_then(|id| data.read_vn(id))
                    .is_some_and(|v| v.is_constant() && v.get_offset() == 0) => return false,
            _ => {}
        }
        vn = first;
    }
    *cursor = Some(vn);
    false
}
