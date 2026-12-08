//! (kuna `framepointee`) A frame object's element type stays on pointers into
//! that object.
//!
//! `propagateAcrossCompare` (typeop.cc) hands a pointer type from one side of
//! a compare to the other, and `propagateAddIn2Out` hands a frame object's
//! element type to any address computed from the object's. Two shapes carry a
//! local's element type to storage it does not describe:
//!
//! - an alias or range check, `&out[n-1] < &ctr[0] || &ctr[n-1] < out`, which
//!   MSVC's vectorizer emits before a loop over a parameter and a local
//!   buffer, so the parameter takes the buffer's element type;
//! - an `alloca` block, `sp - size` rounded, which the frame fold writes as the
//!   address of the frame object at the rounded stack pointer plus the negated
//!   size, so the block takes that object's element type.
//!
//! With the option on, a compare between a value that is surely a frame
//! address and one that never is passes only a bare pointer, as upstream does
//! for a pointer into the middle of a record, and an address a negated offset
//! moves below a frame object is a bare pointer too.

use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;

/// Should the compare edge from `invn` to `outvn` pass a bare pointer for
/// `alttype`? Only a pointer, and only where one side is surely a frame
/// address and the other never is one.
pub(crate) fn compare_crosses_frame(
    data: &Funcdata,
    alttype: &Rc<Datatype>,
    invn: VarnodeId,
    outvn: VarnodeId,
) -> bool {
    if !data.get_arch().frame_pointee || alttype.get_metatype() != type_metatype::TYPE_PTR {
        return false;
    }
    if data.vbank().get(outvn).map_or(true, |v| v.is_constant()) {
        return false;
    }
    let only_one = |a: VarnodeId, b: VarnodeId| frame_address(data, a) && !may_be_frame_address(data, b);
    only_one(invn, outvn) || only_one(outvn, invn)
}

/// Should the add edge from base slot `inslot` of `op` to its output pass a
/// bare pointer for the base's pointer type `alttype`? Where the base is a
/// frame address and the other term is a negated value, the result lies below
/// the object the base names.
pub(crate) fn below_frame_object(
    data: &Funcdata,
    alttype: &Rc<Datatype>,
    op: OpId,
    inslot: int4,
    outslot: int4,
) -> bool {
    if !data.get_arch().frame_pointee || outslot != -1 || alttype.get_metatype() != type_metatype::TYPE_PTR {
        return false;
    }
    let Some(o) = data.obank().get(op) else { return false };
    let other = match o.code() {
        OpCode::CPUI_PTRADD if inslot == 0 => o.get_in(1),
        OpCode::CPUI_INT_ADD if inslot == 0 || inslot == 1 => o.get_in(1 - inslot),
        _ => return false,
    };
    let (Some(base), Some(other)) = (o.get_in(inslot), other) else { return false };
    negated(data, other, 4) && frame_address(data, base)
}

/// Is `vn` surely an address in the frame: the stack pointer moved by copies,
/// casts, offsets and indexes, or a join every input of which is one? At most
/// 64 Varnodes are visited.
pub(crate) fn frame_address(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut path: smallvec::SmallVec<[VarnodeId; 16]> = smallvec::SmallVec::new();
    frame_rec(data, vn, true, &mut path, &mut 64)
}

/// Can `vn` be an address in the frame on some path: a join any input of which
/// is one counts? Past 64 Varnodes the answer is yes.
fn may_be_frame_address(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut path: smallvec::SmallVec<[VarnodeId; 16]> = smallvec::SmallVec::new();
    let mut budget = 64u32;
    frame_rec(data, vn, false, &mut path, &mut budget) || budget == 0
}

/// `every`: a join is a frame address when every input is one, else when any is.
/// A loop back to a join on `path` is decided by the join's other inputs.
fn frame_rec(
    data: &Funcdata,
    vn: VarnodeId,
    every: bool,
    path: &mut smallvec::SmallVec<[VarnodeId; 16]>,
    budget: &mut u32,
) -> bool {
    if path.contains(&vn) {
        return every;
    }
    if *budget == 0 || path.len() >= 16 {
        *budget = 0;
        return false;
    }
    *budget -= 1;
    let Some(node) = data.vbank().get(vn) else { return false };
    if node.is_spacebase() && !node.is_constant() {
        return true;
    }
    let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else { return false };
    path.push(vn);
    let r = match o.code() {
        OpCode::CPUI_COPY
        | OpCode::CPUI_CAST
        | OpCode::CPUI_PTRSUB
        | OpCode::CPUI_PTRADD
        | OpCode::CPUI_INT_SUB
        | OpCode::CPUI_INDIRECT => o.get_in(0).is_some_and(|x| frame_rec(data, x, every, path, budget)),
        OpCode::CPUI_INT_ADD => {
            [o.get_in(0), o.get_in(1)].into_iter().flatten().any(|x| frame_rec(data, x, every, path, budget))
        }
        OpCode::CPUI_MULTIEQUAL => {
            let mut ins = (0..o.num_input()).map(|i| o.get_in(i));
            if every {
                ins.all(|x| x.is_some_and(|x| frame_rec(data, x, every, path, budget)))
            } else {
                ins.any(|x| x.is_some_and(|x| frame_rec(data, x, every, path, budget)))
            }
        }
        _ => false,
    };
    path.pop();
    r
}

/// Is `vn` a negated size: `-x`, `x * -1`, `0 - x`, or a sum of such, where
/// `x` is not an alignment slop?
fn negated(data: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    let Some(o) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
    let konst = |slot: int4| {
        o.get_in(slot).and_then(|k| data.vbank().get(k)).filter(|k| k.is_constant()).map(|k| k.get_offset())
    };
    let full = calc_mask(v.get_size());
    let size = match o.code() {
        OpCode::CPUI_INT_2COMP => o.get_in(0),
        OpCode::CPUI_INT_MULT if konst(1) == Some(full) => o.get_in(0),
        OpCode::CPUI_INT_SUB if konst(0) == Some(0) => o.get_in(1),
        OpCode::CPUI_COPY | OpCode::CPUI_CAST if depth > 0 => {
            return o.get_in(0).is_some_and(|x| negated(data, x, depth - 1));
        }
        OpCode::CPUI_INT_ADD if depth > 0 => {
            return [o.get_in(0), o.get_in(1)].into_iter().all(|x| x.is_some_and(|x| negated(data, x, depth - 1)));
        }
        _ => return false,
    };
    size.is_some_and(|x| !alignment_slop(data, x, 2))
}

/// Is `vn` the low bits of a value, `x & c` with `c` below a page? Rounding an
/// address down to an alignment subtracts those bits, which moves it by less
/// than the alignment, not below the object.
fn alignment_slop(data: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    let Some(o) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
        return false;
    };
    match o.code() {
        OpCode::CPUI_INT_AND => [o.get_in(0), o.get_in(1)]
            .into_iter()
            .flatten()
            .filter_map(|k| data.vbank().get(k))
            .any(|k| k.is_constant() && k.get_offset() < 0x1000),
        OpCode::CPUI_INT_ZEXT | OpCode::CPUI_COPY | OpCode::CPUI_CAST if depth > 0 => {
            o.get_in(0).is_some_and(|x| alignment_slop(data, x, depth - 1))
        }
        _ => false,
    }
}
