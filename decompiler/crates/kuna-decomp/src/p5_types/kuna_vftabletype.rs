//! (kuna `vftableshape`) The type of an object's first word, where the function
//! shows that it points at a table of methods.
//!
//! The analysis recovers the vftables of a PE built without RTTI
//! ([`VftableTypes`]). Here the word an object's vftable pointer sits in gets
//! the one record they share, [`ANY_TABLE`], so a virtual call
//!
//! ```text
//!   (**(void (**)(long long *))(*a0 + 0x40))(a0);
//! ```
//!
//! prints through a slot: `a0->pVftable->slot_0x40(a0)`. Slots are named by
//! offset. No table or class is named: which one is there changes while an
//! object is built, destroyed or replaced, and a function in a table may run on
//! an object of another kind, as a callback does on its context.
//!
//! # What gives an object the type
//!
//! * The function loads the word, loads a slot through it and calls that with
//!   the object itself as the first argument.
//! * The function stores a recovered table's address into the word at offset 0
//!   of what a pointer points at, as a constructor does.
//!
//! Neither counts when something says the word is no such pointer: a slot that
//! is read but neither called nor compared with a function, a read past the
//! longest recovered table or at no slot's offset, a write through the word,
//! arithmetic on it, or an access to part of it. An object of a declared
//! structure (debug information, a header) keeps the type its own member has, and
//! one in the frame has no type: its first word is a stack variable, whose slot
//! another scope's object may take over.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, intb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{flags, type_metatype, Datatype, TypeFactory, TypeField};
use crate::funcdata::Funcdata;

/// The record every vftable pointer is typed with.
pub const ANY_TABLE: &str = "vftable_t";

/// The field name of an object's vftable pointer.
pub const VPTR_FIELD: &str = "pVftable";

/// The deepest chain of copies and constant offsets an address is followed back.
const MAX_PEEL_DEPTH: usize = 12;

/// The most values derived from one loaded pointer whose uses are read.
const MAX_READS: usize = 64;

/// The name of the slot at `off` in the record.
pub fn slot_field(off: u64) -> String {
    format!("slot_0x{off:x}")
}

/// The vftables the analysis recovered.
#[derive(Debug, Clone, Default)]
pub struct VftableTypes {
    pub tables: BTreeSet<u64>,
    /// The slots of the longest, which the record has.
    pub slots: usize,
}

/// An object: the value its address is a constant away from, and the constant.
type Object = (VarnodeId, intb);

/// The vftable pointers of one function.
#[derive(Default)]
pub struct Plan {
    /// Each object's first word that is read or given a table.
    words: BTreeMap<Object, Word>,
    /// The values typed as a vftable pointer: loaded words and their copies.
    loads: BTreeSet<VarnodeId>,
    /// Where each base is loaded from or stored to, and how many bytes.
    accesses: BTreeMap<VarnodeId, BTreeSet<(intb, int4)>>,
    /// The same at a variable index, its step, and whether the word is used as a
    /// vftable pointer; not the words that are one.
    indexed: BTreeMap<VarnodeId, BTreeSet<(intb, int4, intb, bool)>>,
    /// The type of such a pointer.
    pointer: Option<Rc<Datatype>>,
}

struct Word {
    /// It is a vftable pointer.
    typed: bool,
    /// It is read, and only as one.
    fits: bool,
    loads: Vec<VarnodeId>,
}

impl Plan {
    /// Read `data`'s evidence; empty where the analysis recovered no table.
    pub fn of(data: &Funcdata) -> Plan {
        let mut plan = Plan::default();
        let Some(facts) = data.get_arch().vftables.clone() else { return plan };
        let Some(types) = data.get_arch().types_rc() else { return plan };
        let ptr = types.get_size_of_pointer();
        let record = types.find_by_name(ANY_TABLE).ok().flatten().filter(|t| is_table_record(t));
        plan.pointer = record.and_then(|r| types.get_type_pointer(ptr, r, 1).ok());
        if plan.pointer.is_none() {
            return plan;
        }
        let end = facts.slots as intb * intb::from(ptr);
        let mut loads: BTreeMap<Object, Vec<VarnodeId>> = BTreeMap::new();
        let mut stored: BTreeSet<Object> = BTreeSet::new();
        for id in data.obank().iter_alive() {
            let Some(op) = data.obank().get(id) else { continue };
            let value = match op.code() {
                OpCode::CPUI_LOAD => op.get_out(),
                OpCode::CPUI_STORE => op.get_in(2),
                _ => continue,
            };
            let (Some(value), Some(addr)) = (value, op.get_in(1)) else { continue };
            let Some(size) = data.vbank().get(value).map(|v| v.get_size()) else { continue };
            let object = peel(data, addr);
            plan.accesses.entry(object.0).or_default().insert((object.1, size));
            if size != ptr {
                continue;
            }
            if op.code() == OpCode::CPUI_LOAD {
                loads.entry(object).or_default().push(value);
            } else if object.1 == 0 && constant(data, value).is_some_and(|t| facts.tables.contains(&t)) {
                stored.insert(object);
            }
        }
        let objects: BTreeSet<Object> = loads.keys().chain(&stored).copied().collect();
        for object in objects.into_iter().filter(|o| !declared(data, o.0)) {
            let read = loads.remove(&object).unwrap_or_default();
            let part = |&(at, size): &(intb, int4)| size != ptr && at < object.1 + intb::from(ptr) && object.1 < at.wrapping_add(intb::from(size));
            let is_object = |v: VarnodeId| peel(data, v) == object;
            let uses = all_uses(data, &read, ptr, end, &is_object);
            let whole = !plan.accesses.get(&object.0).is_some_and(|a| a.iter().any(part));
            let typed = whole && uses.is_some_and(|dispatched| dispatched || stored.contains(&object));
            let fits = whole && uses.is_some() && !read.is_empty();
            if typed {
                plan.loads.extend(&read);
            }
            plan.words.insert(object, Word { typed, fits, loads: read });
        }
        for (&sum, at) in &plan.accesses {
            let Some((base, step)) = element(data, sum) else { continue };
            let (base, off) = peel(data, base);
            let found = plan.indexed.entry(base).or_default();
            for &(o, width) in at {
                let word = plan.words.get(&(sum, o));
                if !word.is_some_and(|w| w.typed) {
                    found.insert((off.wrapping_add(o), width, step, word.is_some_and(|w| w.fits)));
                }
            }
        }
        plan.spread(data, &facts);
        plan
    }

    /// Add the copies of the typed words, and take the type off a word copied to or
    /// merged with anything else, as the two may print as one variable. A stack
    /// slot is always something else: it may hold a spilled table now and an
    /// object later.
    fn spread(&mut self, data: &Funcdata, facts: &VftableTypes) {
        let moved = |v: VarnodeId| -> Vec<VarnodeId> {
            let uses = data.vbank().get(v).into_iter().flat_map(|n| n.descend_iter());
            uses.filter_map(|id| data.obank().get(id)).filter(|o| moves(o.code())).filter_map(|o| o.get_out()).collect()
        };
        let words = std::mem::take(&mut self.loads);
        let mut all = words.clone();
        let mut work: Vec<VarnodeId> = words.iter().copied().collect();
        while let Some(v) = work.pop() {
            work.extend(moved(v).into_iter().filter(|&o| all.insert(o)));
        }
        loop {
            let table = |v: VarnodeId| constant(data, v).is_some_and(|t| t == 0 || facts.tables.contains(&t));
            let is_word = |v: VarnodeId| all.contains(&v) || table(v);
            let keeps = |&v: &VarnodeId| {
                let Some(vn) = data.vbank().get(v) else { return false };
                let register = vn.get_addr().get_space().is_some_and(|s| {
                    matches!(s.get_type(), spacetype::IPTR_PROCESSOR | spacetype::IPTR_INTERNAL) && !vn.is_addr_tied()
                });
                let from = vn.get_def().and_then(|d| data.obank().get(d));
                let held = from.is_some_and(|o| match o.code() {
                    OpCode::CPUI_MULTIEQUAL => (0..o.num_input()).all(|i| o.get_in(i).is_some_and(is_word)),
                    c => moves(c) && o.get_in(0).is_some_and(is_word),
                });
                register && (held || words.contains(&v)) && moved(v).iter().all(|o| all.contains(o))
            };
            let kept: BTreeSet<VarnodeId> = all.iter().copied().filter(keeps).collect();
            if kept.len() == all.len() {
                break;
            }
            all = kept;
        }
        self.loads = all;
    }

    /// The words of the object at `base` that a record another function named,
    /// or propagation, types as a vftable pointer and nothing here does. Past the
    /// record's end an access prints as a field of `base[1]`, so it counts too.
    pub fn mistyped(&self, data: &Funcdata, base: VarnodeId) -> Vec<intb> {
        let of = |vn: VarnodeId| data.vbank().get(vn).map(|v| Rc::clone(v.get_type()));
        let record = of(base).and_then(|t| t.get_ptr_to());
        let given = |off: intb| {
            record.as_ref().is_some_and(|r| {
                let mut fields = (0..r.num_depend()).filter_map(|i| r.get_field(i));
                off == 0 && points_at_table(r) || fields.any(|f| intb::from(f.offset) == off && points_at_table(&f.field_type))
            })
        };
        let words = self.words.range((base, intb::MIN)..=(base, intb::MAX)).filter(|(_, w)| !w.typed);
        let mut found: Vec<intb> = words
            .filter(|((_, off), w)| given(*off) || w.loads.iter().any(|&v| of(v).is_some_and(|t| points_at_table(&t))))
            .map(|((_, off), _)| *off)
            .collect();
        let Some(record) = record.filter(|r| r.get_metatype() == type_metatype::TYPE_STRUCT && r.get_size() > 0) else { return found };
        let size = intb::from(record.get_size());
        // Does the access at `off` of some `base[i]`, or of a later object, fall on its vftable pointer?
        let on_table = |off: intb, width: int4, element: bool| {
            let at = off.rem_euclid(size);
            (0..record.num_depend()).filter_map(|i| record.get_field(i)).any(|f| {
                let (start, whole) = (intb::from(f.offset), f.field_type.get_size());
                points_at_table(&f.field_type) && at < start + intb::from(whole) && start < at + intb::from(width) && (element || at != off || width != whole)
            })
        };
        let constant = self.accesses.get(&base).into_iter().flatten().filter(|(off, _)| !self.words.get(&(base, *off)).is_some_and(|w| w.typed));
        found.extend(constant.filter(|&&(off, width)| on_table(off, width, false)).map(|(off, _)| *off));
        let indexed = self.indexed.get(&base).into_iter().flatten().filter(|(_, _, step, _)| step % size == 0);
        // In a record of more than the pointer, an element used as one agrees with it.
        let agrees = |fits: bool, width: int4| fits && size > intb::from(width);
        found.extend(indexed.filter(|&&(off, width, _, fits)| on_table(off, width, true) && !agrees(fits, width)).map(|(off, ..)| *off));
        found
    }

    /// Every object's base.
    pub fn bases(&self) -> Vec<VarnodeId> {
        self.accesses.keys().copied().collect()
    }

    /// The type of the vftable pointer `vn` is loaded from, unlocked.
    pub fn vote(&self, data: &Funcdata, vn: VarnodeId) -> Option<Rc<Datatype>> {
        data.vbank().get(vn).filter(|v| self.loads.contains(&vn) && !v.is_type_lock())?;
        self.pointer.clone()
    }

    /// The type of the vftable pointer `off` bytes into the object at `base`.
    pub fn field(&self, base: VarnodeId, off: intb) -> Option<Rc<Datatype>> {
        self.words.get(&(base, off)).filter(|w| w.typed).and_then(|_| self.pointer.clone())
    }
}

/// The name a synthesized record gives the field at `off` of type `ct`.
pub fn field_name(off: int4, ct: &Datatype) -> String {
    match points_at_table(ct) {
        true if off == 0 => VPTR_FIELD.to_string(),
        true => format!("{VPTR_FIELD}_0x{off:x}"),
        false => format!("field_0x{off:x}"),
    }
}

/// Is `f` a field named as [`field_name`] names it?
pub fn is_field(f: &TypeField) -> bool {
    f.name.starts_with("field_0x") || points_at_table(&f.field_type) && f.name == field_name(f.offset, &f.field_type)
}

/// The type inference may give `to` across `op` where it would give `ct`. A
/// vftable pointer has its type by [`Plan::vote`], and a table's address where it
/// is stored. What the pointer is copied to, merged or compared with or passed to
/// may hold anything, and so may the other words of an object, which
/// `vftable_t **` would make an array of: only a record's field has that address,
/// and an object points at a plain word. Nor is a loaded word an object, as the
/// record of one with no other field would have it. And the address just past an
/// object is not that of a second one.
pub fn crossing(data: &Funcdata, op: OpId, to: VarnodeId, ct: Rc<Datatype>) -> Option<Rc<Datatype>> {
    if data.get_arch().vftables.is_none() {
        return Some(ct);
    }
    let code = data.obank().get(op).map(|o| o.code());
    if points_at_table(&ct) {
        return (code == Some(OpCode::CPUI_STORE) && constant(data, to).is_some()).then_some(ct);
    }
    if ct.get_metatype() == type_metatype::TYPE_STRUCT && ct.get_size() == ct.get_field(0).map_or(0, |f| f.field_type.get_size()) {
        return (!ct.get_field(0).is_some_and(|f| points_at_table(&f.field_type))).then_some(ct);
    }
    if code == Some(OpCode::CPUI_INT_ADD) && ct.get_ptr_to().is_some_and(|r| holds_a_table(&r)) {
        let base = data.obank().get(op).and_then(|o| o.get_in(0)).and_then(|v| data.vbank().get(v)?.get_temp_type().cloned());
        let past = data.obank().get(op).and_then(|o| o.get_in(1)).and_then(|v| constant(data, v)).is_some_and(|k| k != 0);
        return (!past || base.is_none_or(|b| !Rc::ptr_eq(&b, &ct))).then_some(ct);
    }
    if !ct.get_ptr_to().is_some_and(|t| points_at_table(&t)) {
        return Some(ct);
    }
    match code? {
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD => Some(ct),
        OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
            let types = data.get_arch().types_rc()?;
            let word = types.get_base(ct.get_size(), type_metatype::TYPE_UINT).ok()?;
            types.get_type_pointer(ct.get_size(), word, 1).ok()
        }
        _ => None,
    }
}

/// Is `vn` the address of a recovered vftable?
pub fn is_table(data: &Funcdata, vn: VarnodeId) -> bool {
    data.get_arch().vftables.as_ref().is_some_and(|f| constant(data, vn).is_some_and(|t| f.tables.contains(&t)))
}

/// Is `ct` a pointer to the record of a recovered vftable?
pub fn points_at_table(ct: &Datatype) -> bool {
    ct.get_ptr_to().is_some_and(|t| is_table_record(&t))
}

/// Is `ct` the record of an object with a vftable pointer?
pub fn holds_a_table(ct: &Datatype) -> bool {
    ct.get_metatype() == type_metatype::TYPE_STRUCT && (0..ct.num_depend()).filter_map(|i| ct.get_field(i)).any(|f| points_at_table(&f.field_type))
}

/// Is `ct` the record of a recovered vftable? A program may have a structure of
/// that name.
pub fn is_table_record(ct: &Datatype) -> bool {
    ct.flags & flags::vftable_record != 0
}

/// Does `base` point at a structure someone declared the members of, which say
/// what the word holds? A union may hold such a pointer among others.
fn declared(data: &Funcdata, base: VarnodeId) -> bool {
    data.vbank().get(base).is_some_and(|v| points_at_declared(v.get_type()))
}

fn points_at_declared(ct: &Datatype) -> bool {
    use crate::kuna_structsynth::{points_at_named_composite, points_at_synthesized_record};
    if ct.get_metatype() == type_metatype::TYPE_PARTIALUNION {
        return ct.get_partial_base().is_some_and(|u| points_at_declared(&u));
    }
    if ct.get_metatype() == type_metatype::TYPE_UNION {
        return (0..ct.num_depend()).filter_map(|i| ct.get_depend(i)).any(|t| t.get_ptr_to().is_some() && points_at_declared(&t));
    }
    let members = ct.get_ptr_to().is_some_and(|p| !p.is_incomplete() && p.num_depend() > 0);
    members && points_at_named_composite(ct) && !points_at_synthesized_record(ct) && !points_at_table(ct)
}

/// Follow an address back through copies and constant offsets.
fn peel(data: &Funcdata, mut vn: VarnodeId) -> Object {
    let mut off: intb = 0;
    for _ in 0..MAX_PEEL_DEPTH {
        let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else { break };
        let (Some(step), Some(next)) = (step(data, op), op.get_in(0)) else { break };
        off = off.wrapping_add(step);
        vn = next;
    }
    (vn, off)
}

/// The object `sum` is an element of, and the bytes its variable index steps by.
fn element(data: &Funcdata, sum: VarnodeId) -> Option<(VarnodeId, intb)> {
    let op = data.obank().get(data.vbank().get(sum)?.get_def()?)?;
    let number = |vn: VarnodeId| data.vbank().get(vn).filter(|v| v.is_constant()).map(|v| signed(v.get_offset(), v.get_size()));
    if op.code() == OpCode::CPUI_PTRADD {
        return Some((op.get_in(0)?, number(op.get_in(2)?)?));
    }
    let by = |slot: int4| {
        let scaled = data.obank().get(data.vbank().get(op.get_in(slot)?)?.get_def()?)?;
        (scaled.code() == OpCode::CPUI_INT_MULT).then(|| number(scaled.get_in(1)?)).flatten()
    };
    (op.code() == OpCode::CPUI_INT_ADD).then(|| op.get_in(0).zip(by(1)).or_else(|| op.get_in(1).zip(by(0)))).flatten()
}

/// Does such an operation only hand a value on?
fn moves(code: OpCode) -> bool {
    matches!(code, OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT)
}

/// The constant `op` adds to its first input, when that is all it does.
fn step(data: &Funcdata, op: &crate::op::PcodeOp) -> Option<intb> {
    let constant = |slot: int4| {
        let v = data.vbank().get(op.get_in(slot)?)?;
        v.is_constant().then(|| signed(v.get_offset(), v.get_size()))
    };
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST => Some(0),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => constant(1),
        OpCode::CPUI_PTRADD => constant(1).zip(constant(2)).map(|(i, n)| i.wrapping_mul(n)),
        _ => None,
    }
}

fn signed(v: u64, size: int4) -> intb {
    match size {
        1..=7 => {
            let shift = 64 - 8 * size as u32;
            ((v << shift) as i64) >> shift
        }
        _ => v as i64,
    }
}

/// The constant address `vn` carries.
fn constant(data: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let (root, off) = peel(data, vn);
    let v = data.vbank().get(root)?;
    v.is_constant().then(|| v.get_offset().wrapping_add(off as u64))
}

/// Are all of `words`, values of one object's first word, used as vftable
/// pointers, and does a call through one take the object? `None` where a use
/// says it is something else.
fn all_uses(data: &Funcdata, words: &[VarnodeId], ptr: int4, end: intb, is_object: &dyn Fn(VarnodeId) -> bool) -> Option<bool> {
    words.iter().try_fold(false, |d, &w| Some(uses(data, w, ptr, end, is_object)? || d))
}

/// [`all_uses`] of one value.
fn uses(data: &Funcdata, word: VarnodeId, ptr: int4, end: intb, is_object: &dyn Fn(VarnodeId) -> bool) -> Option<bool> {
    let mut dispatched = false;
    let mut seen = BTreeSet::from([(word, 0 as intb)]);
    let mut work = vec![(word, 0 as intb)];
    while let Some((v, off)) = work.pop() {
        if seen.len() > MAX_READS {
            return None;
        }
        for id in data.vbank().get(v)?.descend_iter() {
            let op = data.obank().get(id)?;
            let to = match op.code() {
                OpCode::CPUI_LOAD => {
                    let slot = op.get_out()?;
                    let whole = data.vbank().get(slot)?.get_size() == ptr;
                    if !whole || off < 0 || off >= end || off % intb::from(ptr) != 0 {
                        return None;
                    }
                    dispatched |= called(data, slot, is_object)?;
                    continue;
                }
                // The word itself goes somewhere, which says nothing of it.
                OpCode::CPUI_STORE if op.get_in(1) != Some(v) => continue,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if op.get_in(0) != Some(v) => continue,
                OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL | OpCode::CPUI_RETURN => continue,
                OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => off,
                _ if op.get_in(0) == Some(v) => off.wrapping_add(step(data, op)?),
                _ => return None,
            };
            let next = (op.get_out()?, to);
            if seen.insert(next) {
                work.push(next);
            }
        }
    }
    Some(dispatched)
}

/// Is the value `slot`, read from a table, called or compared with a function,
/// and does a call of it take the object first? `None` where it is neither.
fn called(data: &Funcdata, slot: VarnodeId, is_object: &dyn Fn(VarnodeId) -> bool) -> Option<bool> {
    let (mut code, mut used, mut dispatched) = (false, false, false);
    let mut seen = BTreeSet::from([slot]);
    let mut work = vec![slot];
    while let Some(v) = work.pop() {
        if seen.len() > MAX_READS {
            return None;
        }
        for id in data.vbank().get(v)?.descend_iter() {
            let op = data.obank().get(id)?;
            used = true;
            match op.code() {
                OpCode::CPUI_CALLIND if op.get_in(0) == Some(v) => {
                    code = true;
                    dispatched |= op.get_in(1).is_some_and(is_object);
                }
                OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                    let other = op.get_in(if op.get_in(0) == Some(v) { 1 } else { 0 })?;
                    code |= constant(data, other).is_some_and(|f| is_function(data, f));
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT => {
                    work.extend(op.get_out().filter(|&o| seen.insert(o)));
                }
                _ => {}
            }
        }
    }
    (code || !used).then_some(dispatched)
}

/// Does a function start at `at`?
fn is_function(data: &Funcdata, at: u64) -> bool {
    let space = data.get_address().get_space().cloned();
    space.is_some_and(|s| data.get_arch().function_name_at(&Address::new(s, at)).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_records_are_told_by_their_flag() {
        let mut t = Datatype::new(16, type_metatype::TYPE_STRUCT);
        t.name = ANY_TABLE.to_string();
        assert!(!is_table_record(&t), "a program's own struct of that name");
        t.flags |= flags::vftable_record;
        assert!(is_table_record(&t));
    }

    #[test]
    fn offsets_are_signed() {
        assert_eq!(signed(0xffff_fff8, 4), -8);
        assert_eq!(signed(0x18, 8), 0x18);
    }
}
