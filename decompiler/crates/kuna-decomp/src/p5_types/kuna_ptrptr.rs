//! A pointer whose elements are pointers is a pointer to a pointer (kuna `ptrptr`, P5).
//!
//! `TypeOp::propagateToPointer` (typeop.cc:187, ported as
//! `coreaction_infertypes::propagate_to_pointer`) types the address of a LOAD
//! or STORE from the value moved through it, and when that value is itself a
//! pointer it passes back `unknownN *` instead of `T **`.  The loaded `char *`
//! keeps its type, the array it came from does not, and every element read
//! prints through a cast:
//!
//! ```text
//!   void _rl_qsort_string_compare(unsigned long *a0,unsigned long *a1)
//!   {
//!     strcoll((char *)*a0,(char *)*a1);
//!   }
//! ```
//!
//! [`pointer_to_pointer`] builds the one level upstream drops, `T **`, under the
//! depth rule of `TypeFactory::getTypePointerNoDepth` (type.cc:1509): the value
//! must point at a concrete non-pointer, so the lattice can never be asked for
//! a third level and a self-referential node (`p = *p`, an `unknownN *` value)
//! keeps upstream's fixed point.  A record is not an array, so the address
//! family must also read as an array of pointers: every access through it is
//! one pointer wide, and no element is used as an integer -- multiplied,
//! divided, shifted, masked, compared signed or with a non-zero literal,
//! handed to a declared integer parameter, or written with an integer the
//! program computes or a small literal.
//!
//! Gated by [`Architecture::ptr_ptr`](crate::architecture::Architecture)
//! (option `ptrptr on|off`).

use std::rc::Rc;

use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;

/// Uses of the address family the audit visits before it declines.
const MAX_FAMILY_USES: u32 = 256;

/// Copy hops followed from an element value to the ops that read it.
const MAX_VALUE_HOPS: u32 = 4;

/// A non-zero literal stored into an element below this is a number, not an address.
const SMALL_LITERAL: u64 = 0x1000;

/// `T **` for the address `op` moves `value` through, or `None` to keep upstream's answer.
pub fn pointer_to_pointer(
    data: &Funcdata,
    op: OpId,
    value: &Rc<Datatype>,
    ptr_size: int4,
    word_size: u32,
) -> Option<Rc<Datatype>> {
    if !data.get_arch().ptr_ptr || !concrete_pointer(value, ptr_size) {
        return None;
    }
    if !pointer_array(data, op, ptr_size) {
        return None;
    }
    let tlst = data.get_arch().types()?;
    tlst.get_type_pointer(ptr_size, Rc::clone(value), word_size).ok()
}

/// A pointer of `ptr_size` bytes to something that is neither a pointer, nor
/// unknown, nor code.
pub(crate) fn concrete_pointer(value: &Rc<Datatype>, ptr_size: int4) -> bool {
    if value.get_metatype() != type_metatype::TYPE_PTR || value.get_size() != ptr_size {
        return false;
    }
    let Some(pointee) = value.get_ptr_to() else { return false };
    !matches!(
        pointee.get_metatype(),
        type_metatype::TYPE_PTR
            | type_metatype::TYPE_UNKNOWN
            | type_metatype::TYPE_CODE
            | type_metatype::TYPE_PARTIALSTRUCT
            | type_metatype::TYPE_PARTIALUNION
    )
}

/// Does the address family of `op` read as an array of pointers?
fn pointer_array(data: &Funcdata, op: OpId, width: int4) -> bool {
    let Some(addr) = data.obank().get(op).and_then(|o| o.get_in(1)) else { return false };
    let Some((base, _, _)) = crate::kuna_structsynth::peel_base_stride(data, addr) else {
        return false;
    };
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut stack = vec![base];
    let mut steps = 0u32;
    while let Some(vn) = stack.pop() {
        if !seen.insert(vn) {
            continue;
        }
        let Some(v) = data.vbank().get(vn) else { return false };
        for use_id in v.descend_iter() {
            steps += 1;
            if steps > MAX_FAMILY_USES {
                return false;
            }
            let Some(o) = data.obank().get(use_id) else { continue };
            if o.is_dead() {
                continue;
            }
            match o.code() {
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                    if o.get_in(1) != Some(vn) {
                        continue;
                    }
                    let is_store = o.code() == OpCode::CPUI_STORE;
                    let Some(elem) = (if is_store { o.get_in(2) } else { o.get_out() }) else {
                        return false;
                    };
                    if data.vbank().get(elem).map(|e| e.get_size()) != Some(width) {
                        return false;
                    }
                    if is_store && written_integer(data, elem) {
                        return false;
                    }
                    if read_as_integer(data, elem, use_id) {
                        return false;
                    }
                }
                OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_PTRADD => {
                    if o.get_in(0) != Some(vn) {
                        continue;
                    }
                    if let Some(out) = o.get_out() {
                        stack.push(out);
                    }
                }
                _ => {}
            }
        }
    }
    true
}

/// Is the value a STORE writes into an element a number by how it was made?
fn written_integer(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return true };
    if v.is_constant() {
        let off = v.get_offset();
        return off != 0 && off < SMALL_LITERAL;
    }
    let Some(def) = v.get_def() else { return false };
    let Some(o) = data.obank().get(def) else { return false };
    let opc = o.code();
    if integer_result(opc) {
        return true;
    }
    if opc == OpCode::CPUI_CALL || opc == OpCode::CPUI_CALLIND {
        return integer_type(&crate::coreaction_infertypes::output_type_local(data, def));
    }
    false
}

/// Does anything read `vn` (or a copy of it) as an integer?  `skip` is the
/// access that produced or consumed it, which says nothing about its kind.
fn read_as_integer(data: &Funcdata, vn: VarnodeId, skip: OpId) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut work = vec![(vn, 0u32)];
    while let Some((cur, hops)) = work.pop() {
        if !seen.insert(cur) {
            continue;
        }
        let Some(v) = data.vbank().get(cur) else { continue };
        for use_id in v.descend_iter() {
            if use_id == skip {
                continue;
            }
            let Some(o) = data.obank().get(use_id) else { continue };
            if o.is_dead() {
                continue;
            }
            let slot = o.get_slot(cur);
            match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
                    if o.code() == OpCode::CPUI_INDIRECT && slot != 0 {
                        continue;
                    }
                    if hops + 1 < MAX_VALUE_HOPS {
                        if let Some(out) = o.get_out() {
                            work.push((out, hops + 1));
                        }
                    }
                }
                OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL => {
                    let other = o.get_in(if slot == 0 { 1 } else { 0 });
                    let literal = other
                        .and_then(|x| data.vbank().get(x))
                        .map(|x| x.is_constant() && x.get_offset() != 0)
                        .unwrap_or(false);
                    if literal {
                        return true;
                    }
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    if slot > 0
                        && integer_type(&crate::coreaction_infertypes::declared_input_type_local(
                            data, use_id, slot,
                        ))
                    {
                        return true;
                    }
                }
                opc => {
                    if integer_use(opc) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// An op whose result is a number whatever its inputs were.
fn integer_result(opc: OpCode) -> bool {
    integer_use(opc)
        || matches!(
            opc,
            OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_CARRY
                | OpCode::CPUI_INT_SCARRY
                | OpCode::CPUI_INT_SBORROW
                | OpCode::CPUI_BOOL_NEGATE
                | OpCode::CPUI_BOOL_AND
                | OpCode::CPUI_BOOL_OR
                | OpCode::CPUI_BOOL_XOR
                | OpCode::CPUI_POPCOUNT
                | OpCode::CPUI_LZCOUNT
        )
}

/// An op no pointer operand survives.
fn integer_use(opc: OpCode) -> bool {
    matches!(
        opc,
        OpCode::CPUI_INT_MULT
            | OpCode::CPUI_INT_DIV
            | OpCode::CPUI_INT_SDIV
            | OpCode::CPUI_INT_REM
            | OpCode::CPUI_INT_SREM
            | OpCode::CPUI_INT_2COMP
            | OpCode::CPUI_INT_NEGATE
            | OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_AND
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
            | OpCode::CPUI_PIECE
            | OpCode::CPUI_SUBPIECE
    ) || crate::kuna_ptrfromuse::is_float_op(opc)
}

/// A committed scalar: an integer, a boolean or a float.
fn integer_type(ct: &Rc<Datatype>) -> bool {
    matches!(
        ct.get_metatype(),
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL | type_metatype::TYPE_FLOAT
    )
}

#[cfg(test)]
mod tests;
