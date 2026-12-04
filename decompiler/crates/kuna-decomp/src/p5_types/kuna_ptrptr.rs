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
//! must point at a concrete type that is not a pointer or `void`, so the
//! lattice can never be asked for a third level and a self-referential node
//! (`p = *p`, an `unknownN *` value) keeps upstream's fixed point.  A stored
//! zero carries a neighbour's type and gives none.  A record is not an array,
//! so the address family must also read as an array of `T *`: every access
//! through it is one pointer wide; no element is used as an integer --
//! multiplied, divided, shifted, masked, compared signed, ordered against an
//! integer, compared with a non-zero literal, handed to a declared integer
//! parameter -- or written with one -- a small literal, a value arithmetic
//! computes, a pointer difference -- or with the address of a frame object;
//! two or more constant offsets each hold a value already typed `T *`, and a
//! lone constant offset is the first element; and no loaded element flows back
//! into the family, as a list walk `p = *p` does.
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

/// Inputs of a joined base whose families the audit will visit.
const MAX_JOIN_INPUTS: int4 = 8;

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
    if stored_zero(data, op) || !pointer_array(data, op, value, ptr_size) {
        return None;
    }
    let tlst = data.get_arch().types()?;
    tlst.get_type_pointer(ptr_size, Rc::clone(value), word_size).ok()
}

/// A pointer of `ptr_size` bytes to something that is neither a pointer, nor
/// unknown, nor code, nor `void`.  A `void *` element names no pointee (it is
/// what `free` and `memcpy` declare), and `void **` would shut out the precise
/// `T **` a caller or callee supplies to a word pointer later.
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
            | type_metatype::TYPE_VOID
            | type_metatype::TYPE_PARTIALSTRUCT
            | type_metatype::TYPE_PARTIALUNION
    )
}

/// Is `op` a STORE of zero, directly or through copies?  One zero register is
/// often stored to two unrelated out-parameters, so its type is a neighbour's.
fn stored_zero(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    if o.code() != OpCode::CPUI_STORE {
        return false;
    }
    let mut at = o.get_in(2);
    for _ in 0..MAX_VALUE_HOPS {
        let Some(v) = at.and_then(|x| data.vbank().get(x)) else { return false };
        if v.is_constant() {
            return v.get_offset() == 0;
        }
        let Some(d) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        if d.code() != OpCode::CPUI_COPY {
            return false;
        }
        at = d.get_in(0);
    }
    false
}

/// Does the address family of `op` read as an array of pointers?  The family is
/// the base and every address reached from it by copies, offsets, indexes and
/// joins (a loop cursor), so an element the loop reads is audited too; a base
/// that is itself a join of addresses has each input's family audited as well.
fn pointer_array(data: &Funcdata, op: OpId, value: &Rc<Datatype>, width: int4) -> bool {
    let Some(addr) = data.obank().get(op).and_then(|o| o.get_in(1)) else { return false };
    let Some((base, _, _)) = crate::kuna_structsynth::peel_base_stride(data, addr) else {
        return false;
    };
    let mut roots = vec![base];
    let join = data.vbank().get(base).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d));
    if let Some(join) = join.filter(|j| j.code() == OpCode::CPUI_MULTIEQUAL) {
        if join.num_input() > MAX_JOIN_INPUTS {
            return false;
        }
        for input in (0..join.num_input()).filter_map(|i| join.get_in(i)) {
            let Some((root, _, _)) = crate::kuna_structsynth::peel_base_stride(data, input) else {
                return false;
            };
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots.into_iter().all(|root| family_is_array(data, root, value, width))
}

/// The audit of one base's family.  Accesses at two or more constant offsets
/// are a record unless every offset holds a value already typed as `value`: an
/// array's elements are all one type, a record's fields need not be.  A lone
/// access at a non-zero constant offset is a record's field: an array is
/// reached at its first element or through an index.
fn family_is_array(data: &Funcdata, base: VarnodeId, value: &Rc<Datatype>, width: int4) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut stack: Vec<(VarnodeId, Option<u64>)> = vec![(base, Some(0))];
    let mut fields: Vec<(u64, bool)> = Vec::new();
    let mut indexed = false;
    let mut loaded: Vec<VarnodeId> = Vec::new();
    let mut steps = 0u32;
    while let Some((vn, off)) = stack.pop() {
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
                    if is_store && foreign_element(data, elem) {
                        return false;
                    }
                    if read_as_integer(data, elem, use_id) {
                        return false;
                    }
                    if !is_store {
                        loaded.push(elem);
                    }
                    match off {
                        Some(off) => {
                            let typed = typed_as(data, elem, value);
                            match fields.iter_mut().find(|(o, _)| *o == off) {
                                Some(field) => field.1 |= typed,
                                None => fields.push((off, typed)),
                            }
                        }
                        None => indexed = true,
                    }
                }
                OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_INDIRECT => {
                    if o.get_in(0) != Some(vn) {
                        continue;
                    }
                    if let Some(out) = o.get_out() {
                        stack.push((out, member_offset(data, o, off)));
                    }
                }
                OpCode::CPUI_MULTIEQUAL => {
                    if let Some(out) = o.get_out() {
                        stack.push((out, None));
                    }
                }
                _ => {}
            }
        }
    }
    if loaded.into_iter().any(|elem| reaches(data, elem, &seen)) {
        return false;
    }
    match fields.as_slice() {
        [(off, _)] => *off == 0 || indexed,
        _ => fields.iter().all(|&(_, typed)| typed),
    }
}

/// Does `vn` flow through copies and joins into one of `family`?  A walk
/// `p = *p` loads the next address from the current one: the element and the
/// array are one variable, and `T = T *` has no solution.
fn reaches(data: &Funcdata, vn: VarnodeId, family: &crate::kuna_fasthash::FxHashSet<VarnodeId>) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut work = vec![(vn, 0u32)];
    while let Some((cur, hops)) = work.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if family.contains(&cur) {
            return true;
        }
        let Some(v) = data.vbank().get(cur) else { continue };
        for use_id in v.descend_iter() {
            let Some(o) = data.obank().get(use_id) else { continue };
            let carries = match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_CAST => true,
                OpCode::CPUI_INDIRECT => o.get_slot(cur) == 0,
                _ => false,
            };
            if carries && hops < MAX_VALUE_HOPS {
                if let Some(out) = o.get_out() {
                    work.push((out, hops + 1));
                }
            }
        }
    }
    false
}

/// The constant byte offset of an address op's output from the family base,
/// or `None` once an index the program computes enters it.
fn member_offset(data: &Funcdata, o: &crate::op::PcodeOp, off: Option<u64>) -> Option<u64> {
    let off = off?;
    let constant = |slot: int4| {
        o.get_in(slot).and_then(|x| data.vbank().get(x)).filter(|x| x.is_constant()).map(|x| x.get_offset())
    };
    match o.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => Some(off),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => Some(off.wrapping_add(constant(1)?)),
        OpCode::CPUI_PTRADD => Some(off.wrapping_add(constant(1)?.wrapping_mul(constant(2)?))),
        _ => None,
    }
}

/// Is `vn` already typed as `value`?
fn typed_as(data: &Funcdata, vn: VarnodeId, value: &Rc<Datatype>) -> bool {
    data.vbank()
        .get(vn)
        .and_then(|v| v.get_temp_type())
        .is_some_and(|t| Rc::ptr_eq(t, value) || t.compare(value, 10).is_ok_and(|c| c == 0))
}

/// Is `vn` already typed as a pointer?
fn temp_pointer(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank()
        .get(vn)
        .and_then(|v| v.get_temp_type())
        .is_some_and(|t| t.get_metatype() == type_metatype::TYPE_PTR)
}

/// Is the value a STORE writes into an element a number by how it was made, or
/// the address of a frame object (whose type is the frame's, not the array's)?
/// A value merged from several definitions is a number when any of them is.
fn foreign_element(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut work = vec![(vn, 0u32)];
    while let Some((cur, hops)) = work.pop() {
        if !seen.insert(cur) {
            continue;
        }
        let Some(v) = data.vbank().get(cur) else { return true };
        if v.is_constant() {
            if small_literal(v.get_offset(), v.get_size()) {
                return true;
            }
            continue;
        }
        if cur == vn && crate::kuna_callerptr::frame_address(data, cur) {
            return true;
        }
        let Some(def) = v.get_def() else { continue };
        let Some(o) = data.obank().get(def) else { continue };
        let opc = o.code();
        if integer_result(opc) || pointer_difference(data, o) {
            return true;
        }
        match opc {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                if integer_type(&crate::coreaction_infertypes::output_type_local(data, def)) {
                    return true;
                }
            }
            OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL if hops + 1 < MAX_VALUE_HOPS => {
                work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)).map(|x| (x, hops + 1)));
            }
            _ => {}
        }
    }
    false
}

/// A non-zero literal within `SMALL_LITERAL` of zero, either sign.
fn small_literal(off: u64, size: int4) -> bool {
    let mask = size_mask(size);
    let off = off & mask;
    off != 0 && (off < SMALL_LITERAL || off > mask - SMALL_LITERAL)
}

fn size_mask(size: int4) -> u64 {
    let bits = (size.clamp(1, 8) * 8) as u32;
    if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 }
}

/// `a - b` (an add of a negated operand) where `b` is typed as a pointer: the
/// distance between two pointers is a number.
fn pointer_difference(data: &Funcdata, o: &crate::op::PcodeOp) -> bool {
    match o.code() {
        OpCode::CPUI_INT_SUB => o.get_in(1).is_some_and(|b| temp_pointer(data, b)),
        OpCode::CPUI_INT_ADD => (0..o.num_input()).filter_map(|i| o.get_in(i)).any(|x| {
            let Some(neg) = data.vbank().get(x).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
                return false;
            };
            let minus_one = neg
                .get_in(1)
                .and_then(|c| data.vbank().get(c))
                .is_some_and(|c| c.is_constant() && c.get_offset() & size_mask(c.get_size()) == size_mask(c.get_size()));
            let negated = match neg.code() {
                OpCode::CPUI_INT_2COMP => neg.get_in(0),
                OpCode::CPUI_INT_MULT if minus_one => neg.get_in(0),
                _ => None,
            };
            negated.is_some_and(|b| temp_pointer(data, b))
        }),
        _ => false,
    }
}

/// Does anything read `vn` (or a copy of it) as an integer?  `skip` is the
/// access that produced or consumed it, which says nothing about its kind.  An
/// ordered comparison with a value typed as an integer is a number's.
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
                    let Some(other) = o.get_in(if slot == 0 { 1 } else { 0 }).and_then(|x| data.vbank().get(x)) else {
                        continue;
                    };
                    let ordered = matches!(o.code(), OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL);
                    if other.is_constant() {
                        if other.get_offset() != 0 {
                            return true;
                        }
                    } else if ordered && other.get_temp_type().is_some_and(|t| integer_type(t)) {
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
