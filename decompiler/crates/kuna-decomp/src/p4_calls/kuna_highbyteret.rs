use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::fspec::{Containment, FuncCallSpecs};
use crate::funcdata::Funcdata;

const HIGH_BYTE_OFFSET: i64 = 1;
const WITH_LOW_BYTE: i32 = 2;

pub(crate) fn widen_trial(data: &mut Funcdata, call: &mut FuncCallSpecs, trialvn: &mut [Option<VarnodeId>]) {
    let [Some(found)] = trialvn else { return };
    let high = *found;
    let Some((addr, narrowed)) = data
        .vbank()
        .get(high)
        .filter(|v| v.get_size() == 1)
        .and_then(|v| Some((v.get_addr().clone(), v.get_def()?)))
    else {
        return;
    };
    let low = &addr + -HIGH_BYTE_OFFSET;
    if addr.is_big_endian()
        || call.proto().characterize_as_output(&addr, 1) != Containment::ContainsUnjustified
        || call.proto().characterize_as_output(&low, WITH_LOW_BYTE) != Containment::ContainsJustified
    {
        return;
    }
    let op = call.get_op();
    let creation = data.new_indirect_creation(op, &low, WITH_LOW_BYTE, true);
    let whole = data
        .obank()
        .get(creation)
        .and_then(|op| op.get_out())
        .expect("high-byte return creation");
    let orphans = data.obank().get(narrowed).map(|op| (op.get_in(0), op.get_in(1)));
    data.op_unset_output(narrowed);
    data.op_destroy(narrowed);
    if let Some((first, second)) = orphans {
        for orphan in [first, second].into_iter().flatten() {
            let _ = data.delete_varnode(orphan);
        }
    }
    let pc = data.obank().get(op).expect("high-byte return call").get_addr().clone();
    let extract = data.new_op(2, pc);
    data.op_set_opcode_code(extract, OpCode::CPUI_SUBPIECE);
    data.op_set_input(extract, whole, 0).expect("high-byte return whole");
    let dropped = data.new_constant(4, HIGH_BYTE_OFFSET as u64);
    data.op_set_input(extract, dropped, 1).expect("high-byte return offset");
    data.op_set_output(extract, high).expect("high-byte return slice");
    data.op_insert_after(extract, op);
    *found = whole;
    call.get_active_output().get_trial_mut(0).set_address(low, WITH_LOW_BYTE);
}
