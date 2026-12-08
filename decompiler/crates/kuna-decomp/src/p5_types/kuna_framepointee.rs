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
//! for a pointer into the middle of a record, when the frame object's element
//! does not fit the other side's own loads and stores. An address a negated
//! offset moves below a frame object is a bare pointer too when its own loads
//! and stores of computed values are not the object's elements.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;
use smallvec::SmallVec;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;

/// The walks' answers for one `ActionInferTypes` run. They read only the
/// data-flow graph, which a run does not change.
#[derive(Default)]
struct Memo {
    sure: HashMap<VarnodeId, bool>,
    never: HashMap<VarnodeId, Option<SmallVec<[VarnodeId; 8]>>>,
    misfit: HashMap<(VarnodeId, int4, bool), bool>,
}

thread_local! {
    static MEMO: RefCell<Option<Memo>> = const { RefCell::new(None) };
}

/// Start (`true`) or end (`false`) the memo of one `ActionInferTypes` run.
/// Outside a run every answer is computed afresh.
pub(crate) fn memo_run(on: bool) {
    MEMO.with(|m| *m.borrow_mut() = on.then(Memo::default));
}

fn memo_get<K, V: Clone>(pick: impl Fn(&Memo) -> &HashMap<K, V>, key: &K) -> Option<V>
where
    K: std::hash::Hash + Eq,
{
    MEMO.with(|m| m.borrow().as_ref().and_then(|m| pick(m).get(key).cloned()))
}

fn memo_put(put: impl FnOnce(&mut Memo)) {
    MEMO.with(|m| {
        if let Some(m) = m.borrow_mut().as_mut() {
            put(m);
        }
    });
}

/// Should the compare edge from `invn` to `outvn` pass a bare pointer for
/// `alttype`? Only a pointer, only where one side is surely a frame address
/// and the other never is one, and only where the frame object's element
/// does not fit the other side's own accesses.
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
    let sides = |frame: VarnodeId, other: VarnodeId| {
        if frame_address(data, frame) { never_frame_address(data, other) } else { None }
    };
    let (frame, other, mut roots) = if let Some(r) = sides(invn, outvn) {
        (invn, outvn, r)
    } else if let Some(r) = sides(outvn, invn) {
        (outvn, invn, r)
    } else {
        return false;
    };
    let frametype = if frame == invn {
        Some(Rc::clone(alttype))
    } else {
        data.vbank().get(frame).and_then(|v| v.get_temp_type()).cloned()
    };
    let Some(unit) = frametype.and_then(|t| element_size(&t)) else { return false };
    roots.push(other);
    accesses_misfit(data, other, &roots, unit, false)
}

/// The size of the element a pointer type `t` walks: its pointee, or the
/// pointee's element when that is an array. None for a structure or anything
/// else without one element size.
fn element_size(t: &Rc<Datatype>) -> Option<int4> {
    if t.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    let mut to = t.get_ptr_to()?;
    if to.get_metatype() == type_metatype::TYPE_ARRAY {
        to = to.get_array_base()?;
    }
    match to.get_metatype() {
        type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT
        | type_metatype::TYPE_UNKNOWN
        | type_metatype::TYPE_BOOL
        | type_metatype::TYPE_FLOAT
        | type_metatype::TYPE_PTR
        | type_metatype::TYPE_ENUM_INT
        | type_metatype::TYPE_ENUM_UINT => Some(to.get_size()).filter(|&n| n > 0),
        _ => None,
    }
}

/// Is some load or store whose address is computed from `roots` (through
/// copies, joins, offsets, indexes and byte indexes) not a whole number of
/// `unit`-byte elements? With `exact`, is some load, or store of a value that
/// is not a constant, not one element? The nearest accesses are found first;
/// false when none is found within 1024 Varnodes.
/// `key` names `roots` in the memo.
fn accesses_misfit(data: &Funcdata, key: VarnodeId, roots: &[VarnodeId], unit: int4, exact: bool) -> bool {
    if let Some(r) = memo_get(|m| &m.misfit, &(key, unit, exact)) {
        return r;
    }
    let r = accesses_misfit_walk(data, roots, unit, exact);
    memo_put(|m| {
        m.misfit.insert((key, unit, exact), r);
    });
    r
}

fn accesses_misfit_walk(data: &Funcdata, roots: &[VarnodeId], unit: int4, exact: bool) -> bool {
    let mut work: std::collections::VecDeque<VarnodeId> = roots.iter().copied().collect();
    let mut seen: std::collections::HashSet<VarnodeId> = std::collections::HashSet::new();
    let mut misfit = false;
    while let Some(v) = work.pop_front() {
        if misfit || seen.len() >= 1024 {
            break;
        }
        if !seen.insert(v) {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for opid in node.descend_iter() {
            let Some(o) = data.obank().get(opid) else { continue };
            let slot = o.get_slot(v);
            let size = match o.code() {
                OpCode::CPUI_LOAD if slot == 1 => o.get_out().and_then(|x| data.vbank().get(x)).map(|x| x.get_size()),
                OpCode::CPUI_STORE if slot == 1 => o
                    .get_in(2)
                    .and_then(|x| data.vbank().get(x))
                    .filter(|x| !(exact && x.is_constant()))
                    .map(|x| x.get_size()),
                OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INT_ADD => {
                    work.extend(o.get_out());
                    None
                }
                OpCode::CPUI_INDIRECT | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_SUB
                    if slot == 0 =>
                {
                    work.extend(o.get_out());
                    None
                }
                // A byte index, such as `p - base` re-added to a cursor in `base`.
                OpCode::CPUI_PTRADD
                    if slot == 1
                        && o.get_in(2).and_then(|k| data.vbank().get(k)).is_some_and(|k| k.is_constant() && k.get_offset() == 1) =>
                {
                    work.extend(o.get_out());
                    None
                }
                _ => None,
            };
            if let Some(n) = size {
                if if exact { n != unit } else { n % unit != 0 } {
                    misfit = true;
                    break;
                }
            }
        }
    }
    misfit
}

/// Should the add edge from base slot `inslot` of `op` to its output pass a
/// bare pointer instead of the base's pointer type `alttype`? Where the base is a
/// frame address and the other term is a negated value, the result lies below
/// the object the base names, and it does when a load or a store of a
/// computed value through the result is not one of the object's elements.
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
    let (Some(base), Some(other), Some(out)) = (o.get_in(inslot), other, o.get_out()) else { return false };
    if !negated(data, other, 4) || !frame_address(data, base) {
        return false;
    }
    let Some(unit) = element_size(alttype) else { return false };
    accesses_misfit(data, out, &[out], unit, true)
}

/// Is `vn` surely an address in the frame: the stack pointer moved by copies,
/// casts, constant offsets, indexes and alignment masks, or a join every input
/// of which is one? A difference of two addresses is not one. At most 64
/// Varnodes are visited.
pub(crate) fn frame_address(data: &Funcdata, vn: VarnodeId) -> bool {
    if let Some(r) = memo_get(|m| &m.sure, &vn) {
        return r;
    }
    let mut path: SmallVec<[VarnodeId; 16]> = SmallVec::new();
    let r = sure_rec(data, vn, &mut path, &mut 64);
    memo_put(|m| {
        m.sure.insert(vn, r);
    });
    r
}

fn sure_rec(data: &Funcdata, vn: VarnodeId, path: &mut SmallVec<[VarnodeId; 16]>, budget: &mut u32) -> bool {
    if path.contains(&vn) {
        return true; // a loop back to a join on the path: decided by its other inputs
    }
    if *budget == 0 || path.len() >= 16 {
        return false;
    }
    *budget -= 1;
    let Some(node) = data.vbank().get(vn) else { return false };
    if node.is_spacebase() && !node.is_constant() {
        return true;
    }
    let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else { return false };
    let is_const = |x: Option<VarnodeId>| x.and_then(|x| data.vbank().get(x)).is_some_and(|x| x.is_constant());
    let high_mask = |x: Option<VarnodeId>| {
        x.and_then(|x| data.vbank().get(x))
            .is_some_and(|x| x.is_constant() && x.get_offset() & (1u64 << (x.get_size() * 8 - 1).min(63)) != 0)
    };
    path.push(vn);
    let r = match o.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD | OpCode::CPUI_INDIRECT => {
            o.get_in(0).is_some_and(|x| sure_rec(data, x, path, budget))
        }
        OpCode::CPUI_INT_SUB if is_const(o.get_in(1)) => o.get_in(0).is_some_and(|x| sure_rec(data, x, path, budget)),
        // Rounding down to an alignment: the mask keeps the high bits.
        OpCode::CPUI_INT_AND if high_mask(o.get_in(1)) => o.get_in(0).is_some_and(|x| sure_rec(data, x, path, budget)),
        OpCode::CPUI_INT_ADD => {
            let (a, b) = (o.get_in(0), o.get_in(1));
            let base = |p: Option<VarnodeId>, q: Option<VarnodeId>, path: &mut SmallVec<[VarnodeId; 16]>, budget: &mut u32| {
                q.is_some_and(|q| !negation(data, q)) && p.is_some_and(|p| sure_rec(data, p, path, budget))
            };
            base(a, b, path, budget) || base(b, a, path, budget)
        }
        OpCode::CPUI_MULTIEQUAL => {
            (0..o.num_input()).all(|i| o.get_in(i).is_some_and(|x| sure_rec(data, x, path, budget)))
        }
        _ => false,
    };
    path.pop();
    r
}

/// Is `vn` `-x`, `x * -1` or `0 - x` for a non-constant `x`?
fn negation(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    let Some(o) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
    let konst = |slot: int4| {
        o.get_in(slot).and_then(|k| data.vbank().get(k)).filter(|k| k.is_constant()).map(|k| k.get_offset())
    };
    match o.code() {
        OpCode::CPUI_INT_2COMP => true,
        OpCode::CPUI_INT_MULT => konst(1) == Some(calc_mask(v.get_size())),
        OpCode::CPUI_INT_SUB => konst(0) == Some(0),
        _ => false,
    }
}

/// Can `vn` never be an address in the frame? Every value it is computed from
/// must be a constant, a function input other than the stack pointer, a load
/// from such an address, or what a call given only such values returns. The
/// answer is the inputs reached without passing a load or a call, or None
/// when `vn` may be a frame address. Past 64 Varnodes the answer is None.
fn never_frame_address(data: &Funcdata, vn: VarnodeId) -> Option<SmallVec<[VarnodeId; 8]>> {
    if let Some(r) = memo_get(|m| &m.never, &vn) {
        return r;
    }
    let r = never_walk(data, vn);
    memo_put(|m| {
        m.never.insert(vn, r.clone());
    });
    r
}

fn never_walk(data: &Funcdata, vn: VarnodeId) -> Option<SmallVec<[VarnodeId; 8]>> {
    let mut roots: SmallVec<[VarnodeId; 8]> = SmallVec::new();
    let mut work: SmallVec<[(VarnodeId, bool); 16]> = smallvec::smallvec![(vn, true)];
    let mut seen: SmallVec<[VarnodeId; 64]> = SmallVec::new();
    while let Some((v, own)) = work.pop() {
        if seen.contains(&v) {
            continue;
        }
        if seen.len() >= 64 {
            return None;
        }
        seen.push(v);
        let node = data.vbank().get(v)?;
        if node.is_constant() {
            continue;
        }
        if node.is_spacebase() {
            return None;
        }
        let Some(o) = node.get_def().and_then(|d| data.obank().get(d)) else {
            if node.is_input() {
                if own {
                    roots.push(v);
                }
                continue;
            }
            return None;
        };
        match o.code() {
            OpCode::CPUI_CALLOTHER | OpCode::CPUI_NEW => return None,
            OpCode::CPUI_LOAD => work.extend(o.get_in(1).map(|x| (x, false))),
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                work.extend((1..o.num_input()).filter_map(|i| o.get_in(i)).map(|x| (x, false)))
            }
            OpCode::CPUI_INDIRECT => work.extend(o.get_in(0).map(|x| (x, own))),
            _ => work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)).map(|x| (x, own))),
        }
    }
    Some(roots)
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
