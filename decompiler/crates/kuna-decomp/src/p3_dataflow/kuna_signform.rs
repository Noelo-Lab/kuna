use kuna_base::error::KunaResult;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

pub(crate) fn replace_with_sign(data: &mut Funcdata, op: OpId, value: VarnodeId) -> KunaResult<()> {
    let width = data.vbank().get(value).expect("signform: value").get_size();
    let shift = data.new_constant(4, (8 * width - 1) as u64);
    let original = data.obank().get(op).expect("signform: op");
    let address = original.get_addr().clone();
    let out_width = original
        .get_out()
        .and_then(|out| data.vbank().get(out))
        .map_or(width, |out| out.get_size());
    if out_width == width {
        data.op_set_input(op, value, 0)?;
        data.op_set_input(op, shift, 1)?;
        data.op_set_opcode_code(op, OpCode::CPUI_INT_SRIGHT);
        return Ok(());
    }
    let sign_op = data.new_op(2, address);
    data.op_set_opcode_code(sign_op, OpCode::CPUI_INT_SRIGHT);
    let sign = data.new_unique_out(width, sign_op)?;
    data.op_set_input(sign_op, value, 0)?;
    data.op_set_input(sign_op, shift, 1)?;
    data.op_insert_before(sign_op, op);
    data.op_set_input(op, sign, 0)?;
    if out_width > width {
        data.op_remove_input(op, 1);
        data.op_set_opcode_code(op, OpCode::CPUI_INT_SEXT);
    } else {
        let low = data.new_constant(4, 0);
        data.op_set_input(op, low, 1)?;
    }
    Ok(())
}
