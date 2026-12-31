//! (kuna) A read through a symbol's member keeps the signedness of the value
//! read.
//!
//! A variable that is one element or field of a larger symbol prints as the
//! member (`buf[5]`), and in C the member has the type the symbol declares
//! for it. The casts of the function were set against the variable's own
//! type, which differs when a temporary of the other signedness was merged
//! into it: an unsigned byte kept in a `char` array printed `buf[5] >> 4`
//! for a logical shift, which C evaluates as an arithmetic one. Such a read
//! is cast to the variable's type, as the truncating read of a member
//! already is (`PrintC::pushPartialSymbol`, the `finalcast` of
//! `printc.cc:2094`).
//!
//! A member declared `void *` (`msghdr::msg_control`) that the op
//! dereferences or steps through is cast too: `*message.msg_control` is not C.
//! The cast is to a pointer to what the op reads or writes through it, or to
//! the variable's own pointer type where the op steps through it.

use std::rc::Rc;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;

/// Does a read of a member declared `member` yield the other signedness than
/// the integer type `value` of the variable printed through it?
pub(crate) fn changes_sign(value: &Datatype, member: &Datatype) -> bool {
    use type_metatype::{TYPE_INT, TYPE_UINT};
    let (v, m) = (value.get_metatype(), member.get_metatype());
    value.get_size() == member.get_size() && matches!((v, m), (TYPE_INT, TYPE_UINT) | (TYPE_UINT, TYPE_INT))
}

/// Does the result of `code` in C depend on whether an operand is signed? A sum, a product or a mask
/// has the same bits either way.
pub(crate) fn reads_sign(code: OpCode) -> bool {
    use OpCode::*;
    matches!(
        code,
        CPUI_INT_RIGHT
            | CPUI_INT_SRIGHT
            | CPUI_INT_DIV
            | CPUI_INT_SDIV
            | CPUI_INT_REM
            | CPUI_INT_SREM
            | CPUI_INT_LESS
            | CPUI_INT_LESSEQUAL
            | CPUI_INT_SLESS
            | CPUI_INT_SLESSEQUAL
            | CPUI_INT_ZEXT
            | CPUI_INT_SEXT
            | CPUI_FLOAT_INT2FLOAT
    )
}

/// The pointer type a read of a member declared `member` must be cast to, as
/// input `slot` of `op`: a pointer to the value a LOAD reads or a STORE writes
/// through it, and the variable's own pointer type where a PTRADD or PTRSUB
/// steps through it. `None` unless the member is `void *`, and for every other
/// read, which C converts from `void *` implicitly.
pub(crate) fn void_member_access(
    fd: &Funcdata,
    types: &dyn TypeFactory,
    member: &Datatype,
    vn: VarnodeId,
    op: OpId,
    slot: i32,
) -> Option<Rc<Datatype>> {
    let points_at = |t: &Datatype| (t.get_metatype() == type_metatype::TYPE_PTR).then(|| t.get_ptr_to()).flatten();
    let sized = |t: &Datatype| t.get_metatype() != type_metatype::TYPE_VOID && t.get_size() > 0;
    if !points_at(member).is_some_and(|m| m.get_metatype() == type_metatype::TYPE_VOID) {
        return None;
    }
    let o = fd.obank().get(op)?;
    let type_of = |v: Option<VarnodeId>| v.and_then(|v| fd.vbank().get(v)).map(|v| Rc::clone(v.get_type()));
    let accessed = match (o.code(), slot) {
        (OpCode::CPUI_LOAD, 1) => type_of(o.get_out())?,
        (OpCode::CPUI_STORE, 1) => type_of(o.get_in(2))?,
        (OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB, 0) => {
            let own = type_of(Some(vn))?;
            return (own.get_size() == member.get_size() && points_at(&own).is_some_and(|p| sized(&p))).then_some(own);
        }
        _ => return None,
    };
    if !sized(&accessed) {
        return None;
    }
    types.get_type_pointer(member.get_size(), accessed, member.get_word_size().unwrap_or(1)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_integer_of_the_other_signedness_and_the_same_size_changes_sign() {
        use type_metatype::{TYPE_INT, TYPE_UINT, TYPE_UNKNOWN};
        let (schar, uchar) = (Datatype::new(1, TYPE_INT), Datatype::new(1, TYPE_UINT));
        let (uint, unknown) = (Datatype::new(4, TYPE_UINT), Datatype::new(1, TYPE_UNKNOWN));
        assert!(changes_sign(&uchar, &schar));
        assert!(changes_sign(&schar, &uchar));
        assert!(!changes_sign(&schar, &schar));
        assert!(!changes_sign(&uint, &schar));
        assert!(!changes_sign(&unknown, &schar));
        assert!(!changes_sign(&uchar, &unknown));
    }

    #[test]
    fn a_shift_or_a_comparison_reads_the_sign_and_a_sum_does_not() {
        assert!(reads_sign(OpCode::CPUI_INT_RIGHT) && reads_sign(OpCode::CPUI_INT_SLESS));
        assert!(!reads_sign(OpCode::CPUI_INT_ADD) && !reads_sign(OpCode::CPUI_INT_LEFT));
    }
}
