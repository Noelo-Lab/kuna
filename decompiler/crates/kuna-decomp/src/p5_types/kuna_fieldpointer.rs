//! (kuna) A pointer loaded from a field keeps the type that the field is stated to have.
//!
//! `int *b = s->busy; total = *b; s->where = all ? b : s->state;` joins an `int *` with a
//! `struct sending *`. Type inference takes the more specific pointer for the join and
//! carries it back into `b`, and the merge gives all of them one variable. The read of
//! `*b` then printed as `b->put`, the first member of a record that `b` does not point to.
//!
//! Debug info or an assertion says what `s->busy` points to, and the join says nothing
//! about that. So the type of a join does not go up into such a load ([`keeps`]), and the
//! join copies the value instead of sharing its variable ([`parts`]): the cast stands
//! where the two types meet.
//!
//! Only a field that points to a number counts. A `void *` or a pointer to bytes is often
//! a record in truth, and the fields of a synthesized record are guesses themselves.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::p6_variables::merge::MergeContext;

/// Does `vn` load a pointer to a number from a field of a record with a stated type?
pub(crate) fn loads_number_pointer(data: &Funcdata, vn: VarnodeId, inferring: bool) -> bool {
    let of = |vn: VarnodeId| -> Option<Rc<Datatype>> {
        let v = data.vbank().get(vn)?;
        v.get_temp_type().filter(|_| inferring).or(Some(v.get_type())).cloned()
    };
    let field = || {
        let load = data.obank().get(data.vbank().get(vn)?.get_def()?).filter(|o| o.code() == OpCode::CPUI_LOAD)?;
        let at = load.get_in(1)?;
        let (base, offset) = match data.vbank().get(at)?.get_def().and_then(|op| data.obank().get(op)) {
            Some(op) if op.code() == OpCode::CPUI_PTRSUB => {
                (op.get_in(0)?, data.vbank().get(op.get_in(1)?)?.get_offset() as i64)
            }
            _ => (at, 0),
        };
        let pointer = of(base)?;
        let record = pointer.get_ptr_to().filter(|to| to.get_metatype() == type_metatype::TYPE_STRUCT)?;
        if crate::kuna_structsynth::points_at_synthesized_record(&pointer) {
            return None;
        }
        let bytes = kuna_base::space::AddrSpace::address_to_byte_int(offset, pointer.get_word_size().unwrap_or(1));
        record.get_sub_type(bytes).ok().filter(|&(_, rest)| rest == 0)?.0
    };
    field().is_some_and(|ty| points_to_number(&ty))
}

fn points_to_number(ty: &Datatype) -> bool {
    use type_metatype::*;
    ty.get_ptr_to().is_some_and(|to| {
        matches!(to.get_metatype(), TYPE_INT | TYPE_UINT | TYPE_FLOAT | TYPE_BOOL) && !to.is_char_print() && to.get_size() > 1
    })
}

fn points_to_record(ty: &Datatype) -> bool {
    ty.get_ptr_to().is_some_and(|to| matches!(to.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION))
}

/// Does input `vn` of `op` keep its type against `ty`, which comes from the other side?
pub(crate) fn keeps(data: &Funcdata, op: OpId, vn: VarnodeId, ty: &Datatype) -> bool {
    points_to_record(ty)
        && data.obank().get(op).is_some_and(|o| matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL))
        && loads_number_pointer(data, vn, true)
}

/// Does the join or copy into the variable `out` leave its input `vn` a variable of its own?
pub(crate) fn parts(ctx: &mut dyn MergeContext, out: HighVariableId, vn: VarnodeId) -> bool {
    ctx.vn_loads_number_pointer(vn) && points_to_record(&ctx.high_get_type(out))
}
