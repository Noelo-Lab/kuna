//! (kuna) `(int)a >> 2 != (int)b >> 2` over unsigned `a` and `b` needs no casts.
//!
//! An arithmetic right shift by `n` copies the sign bit into the `n` bits a logical shift
//! clears. Two results of the same width are equal exactly when the bits that are left of
//! `a` and `b` are, and those include the sign bits. So where the results only meet in
//! `==` or `!=`, both shifts can be the logical ones that C gives an unsigned value.

use kuna_num::opcodes::OpCode;

use crate::context::OpId;
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

/// Makes `op` and the shift it is compared with logical, if both shift an unsigned value.
pub(crate) fn rewrite(data: &mut Funcdata, op: OpId) {
    let Some(other) = compared_with(data, op) else { return };
    for shift in [op, other] {
        let Some(value) = data.obank().get(shift).and_then(|o| o.get_in(0)) else { return };
        if data.vn_high_type_read_facing(value, shift).get_metatype() != type_metatype::TYPE_UINT {
            return;
        }
    }
    for shift in [op, other] {
        data.op_set_opcode_code(shift, OpCode::CPUI_INT_RIGHT);
    }
}

/// The other arithmetic shift of the `==` or `!=` that alone reads `op`, if it has the
/// same width and count.
fn compared_with(data: &Funcdata, op: OpId) -> Option<OpId> {
    let shift = |op: OpId| {
        let o = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_INT_SRIGHT)?;
        let result = o.get_out()?;
        let size = data.vbank().get(result).filter(|v| v.is_implied())?.get_size();
        let count = data.vbank().get(o.get_in(1)?).filter(|v| v.is_constant())?;
        Some((result, data.lone_descend(result)?, size, count.get_offset()))
    };
    let (out, reader, size, count) = shift(op)?;
    let compare = data.obank().get(reader).filter(|o| matches!(o.code(), OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL))?;
    let other = compare.get_in(i32::from(compare.get_in(0) == Some(out)))?;
    let def = data.vbank().get(other)?.get_def()?;
    shift(def).filter(|&(_, same, other_size, other_count)| (same, other_size, other_count) == (reader, size, count)).map(|_| def)
}
