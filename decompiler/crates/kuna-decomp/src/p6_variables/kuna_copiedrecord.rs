//! (kuna) A record that is copied whole, changed in one member and filled by a call is one local.
//!
//! ```c
//! int first(const pair *q) { pair p = *q; p.a = 3; fill(&p); return p.a * p.b; }
//! ```
//!
//! The eight bytes of `p` are copied in one piece, and behind the call only their parts are read. Such a value gives
//! the frame layout no hint (C++ `MapState::gatherVarnodes` asks `isReadActive`), so each part became a local and the C
//! read `p.b` as it was before the call. [`fills_parts`] says that the slot is one object.

use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::funcdata_varnode::op_iop_decode;
use crate::kuna_structflow::peel_base;
use crate::op::PcodeOp;

/// How many values a walk visits before it answers yes.
const MAX_VALUES: usize = 64;

/// Does the call behind the effect `op` get the address of a slot with a record in it ([`holds_record`]), and is a part
/// of the slot read after it, behind other calls and joins too? Without such a record the slot may be an array.
pub(super) fn fills_parts(fd: &Funcdata, op: OpId) -> bool {
    let Some(effect) = fd.obank().get(op).filter(|op| op.code() == OpCode::CPUI_INDIRECT) else { return false };
    let (Some(slot), Some(before)) = (effect.get_out(), effect.get_in(0)) else { return false };
    let size = fd.vbank().get(slot).map_or(0, |slot| slot.get_size());
    fills_slot(fd, effect) && holds_record(fd, before, size) && is_read_in_parts(fd, slot)
}

/// Does the call behind `effect` get the address of the stack slot that `effect` writes?
fn fills_slot(fd: &Funcdata, effect: &PcodeOp) -> bool {
    let Some(slot) = effect.get_out().and_then(|out| fd.vbank().get(out)) else { return false };
    let at = crate::p4_calls::kuna_varargstale::signed(slot.get_space(), slot.get_offset());
    let call = effect.get_in(1).and_then(|iop| fd.obank().get(op_iop_decode(fd.vbank().get(iop)?.get_offset())));
    let call = call.filter(|op| matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND));
    let sp = fd.find_spacebase_input(slot.get_space());
    let is_slot = |vn| sp.is_some() && peel_base(fd, vn).is_some_and(|(base, added)| Some(base) == sp && added == at);
    call.is_some_and(|call| (1..call.num_input()).filter_map(|k| call.get_in(k)).any(is_slot))
}

/// Did the function get a value of `size` bytes, as wide as the slot that holds `value`, in one piece, and is a part of
/// it at least still there: `pair p = *q; p.a = 3;`? A constant tells nothing, as `char s[12] = "hello world"` stores
/// one too, nor does a register that is only pushed.
fn holds_record(fd: &Funcdata, value: VarnodeId, size: int4) -> bool {
    let mut values = vec![value];
    let mut next = 0;
    while let Some(v) = values.get(next).and_then(|&vn| fd.vbank().get(vn)) {
        next += 1;
        let is_wide = v.get_size() >= size && !v.is_constant();
        let Some(op) = v.get_def().and_then(|def| fd.obank().get(def)) else {
            if is_wide && is_given(fd, v) {
                return true;
            }
            continue;
        };
        let parts = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE | OpCode::CPUI_INDIRECT => 1,
            OpCode::CPUI_PIECE | OpCode::CPUI_MULTIEQUAL => op.num_input(),
            _ if is_wide => return true,
            _ => 0,
        };
        if values.len() > MAX_VALUES {
            return true;
        }
        let new: Vec<_> = (0..parts).filter_map(|k| op.get_in(k)).filter(|vn| !values.contains(vn)).collect();
        values.extend(new);
    }
    false
}

/// Is the input `value` a register that the function does more with than push it, as it does to make room?
fn is_given(fd: &Funcdata, value: &crate::varnode::Varnode) -> bool {
    let is_slot = value.get_space().get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE;
    !is_slot && !fd.kuna_pushed_registers().is_push_only(value.get_addr(), value.get_size())
}

/// Is a part of `slot` read, behind other calls and joins too?
fn is_read_in_parts(fd: &Funcdata, slot: VarnodeId) -> bool {
    let mut values = vec![slot];
    let mut next = 0;
    while let Some(value) = values.get(next).and_then(|&vn| fd.vbank().get(vn)) {
        next += 1;
        for reader in value.descend_iter().filter_map(|op| fd.obank().get(op)) {
            if reader.code() == OpCode::CPUI_SUBPIECE || values.len() > MAX_VALUES {
                return true;
            }
            if let Some(out) = reader.get_out().filter(|out| reader.is_marker() && !values.contains(out)) {
                values.push(out);
            }
        }
    }
    false
}
