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
//! multiplied, divided, shifted, masked, extended, compared signed, ordered
//! against an integer, compared with a non-zero literal other than the
//! all-ones sentinel (`t[i] == (char *)-1`), handed to a declared
//! integer parameter, stepped off its pointee's members -- or written with one
//! -- a small literal, a value arithmetic computes, a pointer difference in any
//! spelling, a value some other use reads as a number -- or with the address
//! of a frame object; two or more constant offsets each hold a value already
//! typed `T *`, or the family is also indexed by a computed count of elements
//! (not a multiple of one, `a0[i * 7]`, which steps by a record);
//! a lone constant offset is the first element; and no loaded element flows
//! back into the family, as a list walk `p = *p` does, nor is a stored element
//! read through one, as a linked node's is.
//!
//! The same audit runs on the receiving side ([`received_record`]): where a
//! callee or caller states a `T **` this module introduced ([`introduced`])
//! for a parameter or a return value, a function whose own accesses read the
//! object as a record refuses the statement and keeps the type it has without
//! the option, and a constant address the function also holds at another type
//! is not an array of `T *` either.  A `T **` held for a reason of its own
//! (`main`'s `argv`, a declared prototype) is never audited, so the option
//! cannot leave a receiver worse than it is without it.
//!
//! Gated by [`Architecture::ptr_ptr`](crate::architecture::Architecture)
//! (option `ptrptr on|off`).

use std::rc::Rc;

use kuna_base::address::Address;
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
/// that is itself a join of addresses has each input's family audited as well,
/// and a base loaded from memory brings every other load of the same place.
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
    roots.into_iter().all(|root| {
        let family = crate::kuna_protoorder::with_sibling_loads(data, &[root]);
        family_is_array(data, &family, value, width, false)
    })
}

/// Does what this function does through the pointer `family` read as a record,
/// where a prototype states it is the `T **` `ct`?  The audit
/// [`family_is_array`] makes of a pointer this module builds, with the
/// statement standing for an element at offset 0.
pub(crate) fn received_record(data: &Funcdata, family: &[VarnodeId], ct: &Datatype) -> bool {
    if !data.get_arch().ptr_ptr || ct.get_metatype() != type_metatype::TYPE_PTR {
        return false;
    }
    let Some(value) = ct.get_ptr_to() else { return false };
    let width = value.get_size();
    concrete_pointer(&value, width)
        && (family.first().is_some_and(|&c| held_otherwise(data, c, &value))
            || !family_is_array(data, family, &value, width, true))
}

/// Is the `T **` `ct` this function states for the value `vn` (a parameter, an
/// argument or a returned value) one this module introduced?  It is not when
/// the value, or the base it is derived from, holds a pointer to a pointer for
/// a reason of its own: a declared type (a locked parameter, return or global,
/// or `main`'s runtime `argv`), the address of a local or global (`&v9`), an
/// element pointer `elemptr` gave it, a caller's statement the function took
/// that is not itself introduced, or a call that declares, or states without
/// this module, a pointer to a pointer for the value as its argument or
/// result.  Only an introduced statement is audited where it arrives
/// ([`received_record`]); refusing any other would leave the receiver worse
/// than it is without the option.
pub(crate) fn introduced(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    if !data.get_arch().ptr_ptr || !pointer_to_pointer_type(ct) {
        return false;
    }
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut work = vec![(vn, 0u32)];
    while let Some((at, hops)) = work.pop() {
        for v in crate::kuna_protoorder::value_family(data, at) {
            if !seen.insert(v) {
                continue;
            }
            if seen.len() > MAX_FAMILY_USES as usize || held_for_its_own_reason(data, v) {
                return false;
            }
            let Some(d) = data.vbank().get(v).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d)) else {
                continue;
            };
            if hops + 1 < MAX_VALUE_HOPS
                && matches!(d.code(), OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD)
            {
                let bases = (0..d.num_input()).filter_map(|i| d.get_in(i));
                work.extend(bases.filter(|&b| data.vbank().get(b).is_some_and(|n| !n.is_constant())).map(|b| (b, hops + 1)));
            }
        }
    }
    true
}

pub(crate) fn pointer_to_pointer_type(ct: &Datatype) -> bool {
    ct.get_metatype() == type_metatype::TYPE_PTR
        && ct.get_ptr_to().is_some_and(|p| p.get_metatype() == type_metatype::TYPE_PTR)
}

/// Does `v` hold a pointer to a pointer for a reason [`introduced`] names?
fn held_for_its_own_reason(data: &Funcdata, v: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(v) else { return false };
    if pointer_to_pointer_type(node.get_type()) && (node.is_type_lock() || data.kuna_elemptr_typed(v)) {
        return true;
    }
    if node.is_input() {
        if pointer_to_pointer_type(node.get_type()) && crate::kuna_elfmaindecl::took_runtime_type(data, v, node.get_type()) {
            return true;
        }
        let took = data.kuna_calleevote_inputs().and_then(|s| s.at(node.get_addr(), node.get_size()));
        if took.is_some_and(|t| !t.made && pointer_to_pointer_type(&t.ct)) {
            return true;
        }
    }
    let call_slot = |op: OpId, slot: Option<int4>| {
        let Some(fc) = data.get_call_specs_index(op).map(|i| data.get_call_specs(i)) else { return false };
        let proto = fc.proto();
        match slot {
            None => {
                (proto.is_output_locked() && proto.get_output().get_type().is_some_and(|t| pointer_to_pointer_type(t)))
                    || crate::kuna_callrettype::stated_without_ptrptr(data, fc)
            }
            Some(s) => {
                (proto.is_input_locked()
                    && proto.get_param(s - 1).and_then(|p| p.get_type()).is_some_and(|t| pointer_to_pointer_type(t)))
                    || crate::kuna_protoorder::stated_without_ptrptr(data, fc, s)
            }
        }
    };
    let is_call = |o: &crate::op::PcodeOp| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND);
    if node.get_def().is_some_and(|d| data.obank().get(d).is_some_and(is_call) && call_slot(d, None)) {
        return true;
    }
    let symbol_address = |o: &crate::op::PcodeOp| {
        o.code() == OpCode::CPUI_PTRSUB
            && o.get_in(0).and_then(|b| data.vbank().get(b)).is_some_and(|b| {
                b.is_spacebase()
                    || b.get_type().get_ptr_to().is_some_and(|p| p.get_metatype() == type_metatype::TYPE_SPACEBASE)
            })
    };
    if pointer_to_pointer_type(node.get_type()) && node.get_def().and_then(|d| data.obank().get(d)).is_some_and(symbol_address) {
        return true;
    }
    node.descend_iter().any(|u| {
        data.obank().get(u).is_some_and(|o| {
            is_call(o) && (1..o.num_input()).any(|s| o.get_in(s) == Some(v) && call_slot(u, Some(s)))
        })
    })
}

/// Is `vn` a constant address (not null, not a small literal) this function
/// also holds as something else: the address of a global it reads or writes
/// directly, one element wide, at a type other than `value`, or the same
/// address it uses elsewhere as a pointer to another type?  Naming it as an
/// array of `value` would need a cast at one of the two, and `globalref` names
/// no global used at two types.
fn held_otherwise(data: &Funcdata, vn: VarnodeId, value: &Rc<Datatype>) -> bool {
    let Some(node) = data.vbank().get(vn).filter(|n| n.is_constant()) else { return false };
    if node.get_offset() == 0 || small_literal(node.get_offset(), node.get_size()) {
        return false;
    }
    let glb = data.get_arch();
    let same = |t: &Rc<Datatype>| Rc::ptr_eq(t, value) || t.compare(value, 10).is_ok_and(|c| c == 0);
    let elsewhere = glb.manage().get_constant_space().is_some_and(|cspace| {
        let at = Address::new(Rc::clone(cspace), node.get_offset());
        data.vbank().iter_loc_size_addr(node.get_size(), &at).any(|c| {
            data.vbank().get(c).and_then(|n| n.get_temp_type()).and_then(|t| t.get_ptr_to()).is_some_and(|p| {
                p.get_metatype() != type_metatype::TYPE_VOID && !same(&p)
            })
        })
    });
    elsewhere || glb.infer_ptr_spaces().iter().filter(|spc| spc.get_addr_size() as int4 == node.get_size()).any(|spc| {
        let mut full = 0;
        glb.resolve_constant(spc, node.get_offset(), node.get_size(), &Address::new_invalid(), &mut full)
            .is_ok_and(|ram| {
                data.vbank()
                    .iter_loc_size_addr(value.get_size(), &ram)
                    .any(|g| data.vbank().get(g).and_then(|n| n.get_temp_type()).is_some_and(|t| !same(t)))
            })
    })
}

/// The pointer to a pointer-wide unknown that `propagateToPointer` gives where
/// this module builds the `T **` `ct`: what a callee states without it, and the
/// vote a caller falls back to where [`received_record`] refuses `ct`.
pub(crate) fn word_pointer_for(data: &Funcdata, ct: &Datatype) -> Option<Rc<Datatype>> {
    if !data.get_arch().ptr_ptr || ct.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    let value = ct.get_ptr_to()?;
    if !concrete_pointer(&value, value.get_size()) {
        return None;
    }
    let tlst = data.get_arch().types()?;
    let word = tlst.get_base(value.get_size(), type_metatype::TYPE_UNKNOWN).ok()?;
    tlst.get_type_pointer(ct.get_size(), word, ct.get_word_size().unwrap_or(1)).ok()
}

/// The audit of one pointer's family, reached from `roots`.  Accesses at two or
/// more constant offsets are a record unless every offset holds a value
/// already typed as `value`, or the family is also stepped by a computed count
/// of elements (`a0[i]`) and every offset is a whole element: an array's
/// elements are all one type, a record's fields need not be.  No stored
/// element may be read through a loaded one, a linked node.  A returned
/// member brings every value the function returns, which share its return
/// type, and none of them may be a constant address [`held_otherwise`].  A
/// lone access at a non-zero constant offset is a record's field: an array is
/// reached at its first element or through an index.  `stated` counts a typed
/// element at offset 0 the function need not access itself.
fn family_is_array(data: &Funcdata, roots: &[VarnodeId], value: &Rc<Datatype>, width: int4, stated: bool) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut stack: Vec<(VarnodeId, Option<u64>)> = roots.iter().map(|&r| (r, Some(0))).collect();
    let mut fields: Vec<(u64, bool)> = if stated { vec![(0, true)] } else { Vec::new() };
    let mut indexed = false;
    let mut strided = false;
    let mut loaded: Vec<VarnodeId> = Vec::new();
    let mut moved: Vec<Moved> = Vec::new();
    let mut steps = 0u32;
    let mut returned = false;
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
                    if is_store && foreign_element(data, elem, use_id, value) {
                        return false;
                    }
                    if read_as_integer(data, elem, use_id, value) {
                        return false;
                    }
                    if !is_store {
                        loaded.push(elem);
                    }
                    moved.push(Moved { elem, addr: vn, off, store: is_store });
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
                    strided |= stepped_by(data, o, width);
                    if let Some(out) = o.get_out() {
                        stack.push((out, member_offset(data, o, off)));
                    }
                }
                OpCode::CPUI_MULTIEQUAL => {
                    if let Some(out) = o.get_out() {
                        stack.push((out, None));
                    }
                }
                OpCode::CPUI_RETURN if !returned && o.get_in(1) == Some(vn) => {
                    returned = true;
                    for other in data.obank().iter_code(OpCode::CPUI_RETURN).filter_map(|r| data.obank().get(r)?.get_in(1)) {
                        let other = root_copy(data, other);
                        if held_otherwise(data, other, value) || joined_constant_held_otherwise(data, other, value) {
                            return false;
                        }
                        stack.extend(crate::kuna_protoorder::value_family(data, other).into_iter().map(|x| (x, None)));
                    }
                }
                _ => {}
            }
        }
    }
    if moved.iter().filter(|m| m.store).any(|m| loaded_through(data, m.elem, &loaded)) {
        return false;
    }
    if loaded.into_iter().any(|elem| reaches(data, elem, &seen)) {
        return false;
    }
    if moved.iter().filter(|m| m.store).any(|m| stepped_off_its_pointee(data, m, &moved, value)) {
        return false;
    }
    match fields.as_slice() {
        [(off, _)] => *off == 0 || indexed,
        _ => {
            fields.iter().all(|&(_, typed)| typed)
                || (strided && fields.iter().all(|&(off, _)| off % width as u64 == 0))
        }
    }
}

/// Is `vn` a join one of whose inputs is a constant address [`held_otherwise`]?
fn joined_constant_held_otherwise(data: &Funcdata, vn: VarnodeId, value: &Rc<Datatype>) -> bool {
    data.vbank()
        .get(vn)
        .and_then(|v| v.get_def())
        .and_then(|d| data.obank().get(d))
        .filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL)
        .is_some_and(|o| (0..o.num_input()).filter_map(|i| o.get_in(i)).any(|x| held_otherwise(data, x, value)))
}

/// Does `o` step its address by a variable count of `width`-byte elements
/// (`a0[i]`)?  An index that is itself a multiple (`a0[i * 7]`) steps by a
/// record of several elements.
fn stepped_by(data: &Funcdata, o: &crate::op::PcodeOp, width: int4) -> bool {
    let constant = |vn: Option<VarnodeId>| {
        vn.and_then(|x| data.vbank().get(x)).filter(|x| x.is_constant()).map(|x| x.get_offset())
    };
    match o.code() {
        OpCode::CPUI_PTRADD => {
            constant(o.get_in(1)).is_none()
                && constant(o.get_in(2)) == Some(width as u64)
                && !o.get_in(1).is_some_and(|i| scaled(data, i))
        }
        OpCode::CPUI_INT_ADD => {
            let Some(scale) = o.get_in(1).and_then(|x| data.vbank().get(x)).and_then(|x| x.get_def()) else {
                return false;
            };
            let Some(scale) = data.obank().get(scale) else { return false };
            match scale.code() {
                OpCode::CPUI_INT_MULT => constant(scale.get_in(1)) == Some(width as u64),
                OpCode::CPUI_INT_LEFT => constant(scale.get_in(1)).is_some_and(|s| s < 64 && 1u64 << s == width as u64),
                _ => false,
            }
        }
        _ => false,
    }
}

/// Is the index `vn` a product by a constant other than one, or a shift,
/// through copies and extensions?
fn scaled(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut at = vn;
    for _ in 0..MAX_VALUE_HOPS {
        let Some(o) = data.vbank().get(at).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
            return false;
        };
        match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
                let Some(next) = o.get_in(0) else { return false };
                at = next;
            }
            OpCode::CPUI_INT_MULT => {
                return o
                    .get_in(1)
                    .and_then(|c| data.vbank().get(c))
                    .is_some_and(|c| c.is_constant() && c.get_offset() & size_mask(c.get_size()) != 1);
            }
            OpCode::CPUI_INT_LEFT => {
                return o.get_in(1).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant() && c.get_offset() != 0);
            }
            _ => return false,
        }
    }
    false
}

/// An element moved through the family: the value, the address it moved
/// through, that address's constant offset from the family base, and whether
/// it was stored.
struct Moved {
    elem: VarnodeId,
    addr: VarnodeId,
    off: Option<u64>,
    store: bool,
}

/// Is the stored element `m` the element loaded from the same place, stepped by
/// a distance that is not a whole number of its pointees (`a0[2] = a0[2] + 1`
/// for an `int *`)?  That is a count kept in the slot, not a pointer.
fn stepped_off_its_pointee(data: &Funcdata, m: &Moved, moved: &[Moved], value: &Rc<Datatype>) -> bool {
    let Some(size) = value.get_ptr_to().map(|p| p.get_size() as i64).filter(|&s| s > 1) else {
        return false;
    };
    let Some(step) = copied_from(data, m.elem).and_then(|d| data.obank().get(d)) else { return false };
    if !matches!(step.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB) {
        return false;
    }
    let same_place = |x: VarnodeId| {
        moved.iter().any(|l| {
            !l.store && l.elem == x && (l.addr == m.addr || (l.off.is_some() && l.off == m.off))
        })
    };
    let (Some(a), Some(b)) = (step.get_in(0), step.get_in(1)) else { return false };
    let other = match (same_place(root_copy(data, a)), same_place(root_copy(data, b))) {
        (true, _) => b,
        (false, true) if step.code() == OpCode::CPUI_INT_ADD => a,
        _ => return false,
    };
    !whole_pointees(data, other, size)
}

/// The definition of `vn`, past copies.
fn copied_from(data: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    let mut at = vn;
    for _ in 0..MAX_VALUE_HOPS {
        let def = data.vbank().get(at)?.get_def()?;
        let o = data.obank().get(def)?;
        if o.code() != OpCode::CPUI_COPY {
            return Some(def);
        }
        at = o.get_in(0)?;
    }
    None
}

/// The value `vn` is a copy of.
fn root_copy(data: &Funcdata, vn: VarnodeId) -> VarnodeId {
    let mut at = vn;
    for _ in 0..MAX_VALUE_HOPS {
        let Some(o) = data.vbank().get(at).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
            break;
        };
        if o.code() != OpCode::CPUI_COPY {
            break;
        }
        let Some(x) = o.get_in(0) else { break };
        at = x;
    }
    at
}

/// Is the distance `vn` a whole number of `size`-byte pointees: a constant
/// multiple of it, or a product or shift that scales by one?
fn whole_pointees(data: &Funcdata, vn: VarnodeId, size: i64) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_constant() {
        let bits = 64 - 8 * v.get_size().clamp(1, 8) as u32;
        let c = ((v.get_offset() << bits) as i64) >> bits;
        return c % size == 0;
    }
    let Some(o) = copied_from(data, vn).and_then(|d| data.obank().get(d)) else { return false };
    let scale = o.get_in(1).and_then(|c| data.vbank().get(c)).filter(|c| c.is_constant()).map(|c| c.get_offset());
    match (o.code(), scale) {
        (OpCode::CPUI_INT_MULT, Some(k)) => (k as i64) % size == 0,
        (OpCode::CPUI_INT_LEFT, Some(k)) if k < 63 => (1i64 << k) % size == 0,
        _ => false,
    }
}

/// Is the stored element `vn` read through one of the `loaded` elements
/// (`*a0 = *v1` after `v1 = *a0`)?  The element then points at an element,
/// a linked node, and `T * = T **` has no solution either.
fn loaded_through(data: &Funcdata, vn: VarnodeId, loaded: &[VarnodeId]) -> bool {
    let Some(load) = copied_from(data, vn).and_then(|d| data.obank().get(d)) else { return false };
    if load.code() != OpCode::CPUI_LOAD {
        return false;
    }
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut work: Vec<(VarnodeId, u32)> = load.get_in(1).map(|a| (a, 0)).into_iter().collect();
    while let Some((cur, hops)) = work.pop() {
        if loaded.contains(&cur) {
            return true;
        }
        if hops >= MAX_VALUE_HOPS || !seen.insert(cur) {
            continue;
        }
        let Some(o) = data.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
            continue;
        };
        match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => {
                work.extend(o.get_in(0).map(|x| (x, hops + 1)));
            }
            OpCode::CPUI_MULTIEQUAL => work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)).map(|x| (x, hops + 1))),
            _ => {}
        }
    }
    false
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

/// Is the value a STORE writes into an element a number by how it was made or
/// by how it is read, or the address of a frame object (whose type is the
/// frame's, not the array's)?  A value merged from several definitions is a
/// number when any of them is, and when any of them is read as one.
fn foreign_element(data: &Funcdata, vn: VarnodeId, store: OpId, value: &Rc<Datatype>) -> bool {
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
        if cur != vn && read_as_integer(data, cur, store, value) {
            return true;
        }
        let Some(def) = v.get_def() else { continue };
        let Some(o) = data.obank().get(def) else { continue };
        let opc = o.code();
        // (kuna `gostringargs`) A word split out of a string is that field.
        let integer = match crate::kuna_gostringtypes::moved_word_type(data, def, cur) {
            Some(field) => integer_type(&field),
            None => integer_result(opc),
        };
        if integer || pointer_difference(data, o) {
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

/// `a - b` where `b` is a pointer, in any spelling the IR gives it: a
/// subtraction, an add of a negation (`INT_2COMP`, or a product by -1), or an
/// index of a negation (`&a[-(long)b]`).  The distance between two pointers is
/// a number.
fn pointer_difference(data: &Funcdata, o: &crate::op::PcodeOp) -> bool {
    match o.code() {
        OpCode::CPUI_INT_SUB => o.get_in(1).is_some_and(|b| pointer_like(data, b)),
        OpCode::CPUI_INT_ADD => (0..o.num_input()).filter_map(|i| o.get_in(i)).any(|x| negated_pointer(data, x)),
        OpCode::CPUI_PTRADD => o.get_in(1).is_some_and(|x| negated_pointer(data, x)),
        _ => false,
    }
}

/// Is `x` the negation of a pointer?
fn negated_pointer(data: &Funcdata, x: VarnodeId) -> bool {
    let Some(neg) = data.vbank().get(x).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
        return false;
    };
    let negated = match neg.code() {
        OpCode::CPUI_INT_2COMP => neg.get_in(0),
        OpCode::CPUI_INT_MULT if negation(data, neg) => neg.get_in(0),
        _ => None,
    };
    negated.is_some_and(|b| pointer_like(data, b))
}

/// Is the product `o` a negation, a product by -1?  The subtrahend of a
/// pointer difference is spelled so, and says nothing about its kind.
fn negation(data: &Funcdata, o: &crate::op::PcodeOp) -> bool {
    o.get_in(1)
        .and_then(|c| data.vbank().get(c))
        .is_some_and(|c| c.is_constant() && c.get_offset() & size_mask(c.get_size()) == size_mask(c.get_size()))
}

/// Is `vn`, or a value it is copied or merged from, typed as a pointer or made
/// by pointer arithmetic?
fn pointer_like(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    let mut work = vec![(vn, 0u32)];
    while let Some((cur, hops)) = work.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if temp_pointer(data, cur) {
            return true;
        }
        let Some(o) = data.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
            continue;
        };
        match o.code() {
            OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => return true,
            OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_CAST if hops + 1 < MAX_VALUE_HOPS => {
                work.extend((0..o.num_input()).filter_map(|i| o.get_in(i)).map(|x| (x, hops + 1)));
            }
            OpCode::CPUI_INDIRECT if hops + 1 < MAX_VALUE_HOPS => work.extend(o.get_in(0).map(|x| (x, hops + 1))),
            _ => {}
        }
    }
    false
}

/// Does anything read `vn` (or a copy of it) as an integer?  `skip` is the
/// access that produced or consumed it, which says nothing about its kind.  An
/// ordered comparison with a value typed as an integer is a number's, and so is
/// a step that is neither a whole number of `value`'s pointees nor the start of
/// one of its members (`a0[1] + 1` for a `FILE *`), and so is an extension.
/// Equality with the all-ones sentinel (`(char *)-1`, `MAP_FAILED`) is not.
/// An element stepped by a constant is followed (`a0[1] - 1 <= 1`).  A
/// negation (`-p`, `p * -1`) is how the IR spells the subtrahend of a pointer
/// difference, and says nothing.
fn read_as_integer(data: &Funcdata, vn: VarnodeId, skip: OpId, value: &Rc<Datatype>) -> bool {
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
                        let sentinel = other.get_offset() & size_mask(other.get_size()) == size_mask(other.get_size());
                        if other.get_offset() != 0 && (ordered || !sentinel) {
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
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                    let step = o
                        .get_in(1 - slot)
                        .and_then(|c| data.vbank().get(c))
                        .filter(|c| c.is_constant() && (slot == 0 || o.code() == OpCode::CPUI_INT_ADD));
                    if let (Some(step), Some(pointee)) = (step, value.get_ptr_to()) {
                        let bits = 64 - 8 * step.get_size().clamp(1, 8) as u32;
                        let off = ((step.get_offset() << bits) as i64) >> bits;
                        let off = if o.code() == OpCode::CPUI_INT_SUB { off.wrapping_neg() } else { off };
                        if off_member(&pointee, off) {
                            return true;
                        }
                        if hops + 1 < MAX_VALUE_HOPS {
                            work.extend(o.get_out().map(|out| (out, hops + 1)));
                        }
                    }
                }
                OpCode::CPUI_INT_2COMP => {}
                OpCode::CPUI_INT_MULT if negation(data, o) => {}
                opc => {
                    // (kuna `gostringargs`) A string argument reads its words as its fields.
                    let integer = match crate::kuna_gostringtypes::moved_word_type(data, use_id, cur) {
                        Some(field) => integer_type(&field),
                        None => integer_use(opc) || matches!(opc, OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT),
                    };
                    if integer {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Is a step of `off` bytes from a `pointee *` neither a whole number of
/// pointees nor the start of one of its members?  A character steps anywhere,
/// and a step out of a record can reach the record around it.
fn off_member(pointee: &Rc<Datatype>, off: i64) -> bool {
    let size = pointee.get_size() as i64;
    if off == 0 || size <= 1 || off % size == 0 {
        return false;
    }
    match pointee.get_metatype() {
        type_metatype::TYPE_STRUCT => (1..size).contains(&off) && !matches!(pointee.get_sub_type(off), Ok((Some(_), 0))),
        type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT
        | type_metatype::TYPE_BOOL
        | type_metatype::TYPE_FLOAT
        | type_metatype::TYPE_PTR => true,
        _ => false,
    }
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
