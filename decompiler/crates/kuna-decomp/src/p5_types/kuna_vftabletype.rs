//! (kuna `vftableshape`) The type of an object's first word, where the program
//! shows which vftable it holds.
//!
//! The analysis recovers the vftables of a PE built without RTTI and knows, for
//! each, the functions in its slots and the functions that leave its address in
//! the object they are passed ([`VftableTypes`]). One fact per object follows,
//! and it types the word the object's vftable pointer sits in, so a virtual call
//!
//! ```text
//!   (**(void (**)(long long *))(*a0 + 0x40))(a0);
//! ```
//!
//! prints through the table and the slot: `a0->pVftable->slot_0x40(a0)`.
//!
//! # What ties an object to a table
//!
//! * The object is the `this` of a method, and the table is the only thing in
//!   the image that reaches that method: whenever it runs, the first word of
//!   its first parameter is that table's address. A method several tables hold,
//!   or one some code calls or names directly, may run on an object of any
//!   class that inherits it. Its first parameter still points at a vftable, so
//!   the word is typed with the record every vftable shares, [`ANY_TABLE`],
//!   whose slots are named by offset and which names no table.
//! * The function stores the table's address into the object, or calls a
//!   function that does, before every read of it, and stores nothing else there
//!   in between. Two different tables stored
//!   into one object (a destructor and the base destructor inlined into it)
//!   leave only the shared record true.
//! * The function compares the word with a table's address, as a call a profile
//!   devirtualized does before its inlined target. The object may hold that
//!   table or a derived class's, so its word gets the shared record.
//!
//! An object of a declared structure (debug information, a header) keeps the type
//! its own member has. An object nothing ties to a table keeps its raw call, however much the call
//! looks like a virtual one: a C structure of callbacks dispatches the same way.
//! So does an object some read takes past the end of the table, or at an offset
//! no slot starts at: the evidence and the table disagree.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, intb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{flags, Datatype, TypeFactory, TypeField};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;

/// The record a vftable of no particular class is typed with.
pub const ANY_TABLE: &str = "vftable_t";

/// The name of the vftable pointer at an object's start.
pub const VPTR_FIELD: &str = "pVftable";

/// The deepest chain of copies and constant offsets an address is followed back.
const MAX_PEEL_DEPTH: usize = 12;

/// The most values derived from one loaded pointer whose uses are read.
const MAX_READS: usize = 64;

/// The most values derived from `this` whose uses are read.
const MAX_USES: usize = 4096;

/// The record the table at `base` is typed with.
pub fn table_record(base: u64) -> String {
    format!("vftable_{base:x}_t")
}

/// The name of the slot at `off` in a table's record.
pub fn slot_field(off: u64) -> String {
    format!("slot_0x{off:x}")
}

/// What the analysis knows about the recovered vftables.
#[derive(Debug, Clone, Default)]
pub struct VftableTypes {
    /// Where a method's `this` arrives.
    pub this: Option<(Address, int4)>,
    /// Each table's address and the functions in its slots.
    pub tables: BTreeMap<u64, Vec<u64>>,
    /// Each method in a table's slots: the tables its `this` may hold, and
    /// whether the one table there is nothing else reaches it.
    pub methods: BTreeMap<u64, Method>,
    /// Every address that may be a table's, recovered or not.
    pub addresses: BTreeSet<u64>,
    /// What a function an object may be handed to does to it. One that is not
    /// here may do anything.
    pub effects: BTreeMap<u64, Effect>,
}

/// What a function does to the object its `this` points at, on every path and
/// through the functions it passes the object on to.
#[derive(Debug, Clone, Default)]
pub struct Effect {
    /// The function leaves a table's address in the object's first word on
    /// every path, and the slots of the shortest it may be.
    pub leaves: Option<usize>,
    /// The ranges of offsets it writes.
    pub writes: Vec<(i64, i64)>,
    /// The offsets it stores a table's address at, on some path.
    pub tables: Vec<i64>,
    /// The object's address goes where nothing follows it, so more may happen to
    /// the object.
    pub opaque: bool,
    /// It stores a table's address through another pointer, or passes one to a
    /// function that stores a table there.
    pub builds: bool,
}

/// The tables whose objects one method runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method {
    /// The one table the method is reached through, or `None` when it may run on
    /// objects of more than one class.
    pub table: Option<u64>,
    /// The fewest slots of any table holding it.
    pub slots: usize,
}

/// A vftable pointer's value, as far as the evidence goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Claim {
    table: Option<u64>,
    slots: usize,
}

impl Claim {
    fn join(self, other: Claim) -> Claim {
        Claim {
            table: self.table.filter(|_| self.table == other.table),
            slots: self.slots.min(other.slots),
        }
    }

    /// What is left of it where another table may be there.
    fn shared(self) -> Claim {
        Claim { table: None, ..self }
    }
}

/// What every one of `claims` states, `None` where one of them is missing.
fn all_of(claims: impl Iterator<Item = Option<Claim>>) -> Option<Claim> {
    claims.reduce(|a, b| Some(a?.join(b?))).flatten()
}

/// An object: the value its address is a constant away from, and the constant.
type Object = (VarnodeId, intb);

/// The vftable pointers of one function.
#[derive(Default)]
pub struct Plan {
    /// Each word that holds a table's address or is read as one.
    words: BTreeMap<Object, Word>,
    /// The type of each word loaded and read as a table, where it is known.
    loads: BTreeMap<VarnodeId, Rc<Datatype>>,
}

/// One word of an object: the type of the table it points at, `None` where
/// nothing ties it to one, and the loads read as tables.
struct Word {
    ty: Option<Rc<Datatype>>,
    loads: Vec<VarnodeId>,
    /// This function reads or writes the word, rather than only passing the
    /// object to a function that writes it.
    here: bool,
}

/// An operation that leaves a table's address in an object's word, or something
/// else there (`claim` is `None`).
#[derive(Clone, Copy)]
struct Install {
    at: OpId,
    claim: Option<Claim>,
    /// A store of this function's own, not a call.
    own: bool,
}

/// A store of a value that is no table's address.
struct Overwrite {
    off: intb,
    size: int4,
    at: OpId,
    zero: bool,
}

impl Plan {
    /// Read `data`'s evidence; empty where the analysis recovered no table.
    pub fn of(data: &Funcdata) -> Plan {
        let mut plan = Plan::default();
        let Some(facts) = data.get_arch().vftables.clone() else { return plan };
        let Some(types) = data.get_arch().types_rc() else { return plan };
        let ptr = types.get_size_of_pointer();
        let claim_of = |t: u64| facts.tables.get(&t).map(|s| Claim { table: Some(t), slots: s.len() });
        let table_pointer = |c: Claim| {
            let name = c.table.map_or_else(|| ANY_TABLE.to_string(), table_record);
            let record = types.find_by_name(&name).ok().flatten().filter(|t| is_table_record(t))?;
            types.get_type_pointer(ptr, record, 1).ok()
        };
        let mut installs: BTreeMap<Object, Vec<Install>> = BTreeMap::new();
        let mut overwrites: BTreeMap<VarnodeId, Vec<Overwrite>> = BTreeMap::new();
        let mut loads: BTreeMap<Object, Vec<(OpId, VarnodeId)>> = BTreeMap::new();
        let mut compared: BTreeMap<Object, Claim> = BTreeMap::new();
        // Each call and each store through a pointer.
        let mut acts: Vec<OpId> = Vec::new();
        for id in data.obank().iter_alive() {
            let Some(op) = data.obank().get(id) else { continue };
            match op.code() {
                OpCode::CPUI_LOAD => {
                    let (Some(out), Some(addr)) = (op.get_out(), op.get_in(1)) else { continue };
                    if data.vbank().get(out).is_some_and(|v| v.get_size() == ptr) {
                        loads.entry(peel(data, addr)).or_default().push((id, out));
                    }
                }
                OpCode::CPUI_CALLIND => acts.push(id),
                OpCode::CPUI_STORE => {
                    acts.push(id);
                    let (Some(addr), Some(val)) = (op.get_in(1), op.get_in(2)) else { continue };
                    let (object, value) = (peel(data, addr), constant(data, val));
                    if let Some(claim) = value.and_then(claim_of) {
                        installs.entry(object).or_default().push(Install { at: id, claim: Some(claim), own: true });
                    } else if let Some(v) = data.vbank().get(val) {
                        let write = Overwrite { off: object.1, size: v.get_size(), at: id, zero: value == Some(0) };
                        overwrites.entry(object.0).or_default().push(write);
                    }
                }
                OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => {
                    let (Some(a), Some(b)) = (op.get_in(0), op.get_in(1)) else { continue };
                    for (word, table) in [(a, b), (b, a)] {
                        let claim = constant(data, table).and_then(claim_of);
                        let Some((claim, object)) = claim.zip(loaded_from(data, word)) else { continue };
                        let claim = claim.shared();
                        compared.entry(object).and_modify(|c| *c = c.join(claim)).or_insert(claim);
                    }
                }
                OpCode::CPUI_CALL => {
                    acts.push(id);
                    let Some(call) = data.get_call_specs_index(id).map(|i| data.get_call_specs(i)) else { continue };
                    let Some(arg) = facts.this.as_ref().and_then(|t| op.get_in(1 + passed_in(call, &t.0)?)) else { continue };
                    let left = facts.effects.get(&call.get_entry_address().get_offset()).and_then(|e| e.leaves.as_ref());
                    if let Some(slots) = left {
                        let claim = Claim { table: None, slots: *slots };
                        installs.entry(peel(data, arg)).or_default().push(Install { at: id, claim: Some(claim), own: false });
                    }
                }
                _ => {}
            }
        }
        // `this` of a method, before anything the method itself stores there.
        let this = facts.this.as_ref().filter(|r| r.1 == ptr).and_then(|(reg, size)| data.find_varnode_input(*size, reg));
        let method = facts.methods.get(&data.get_address().get_offset()).map(|m| Claim { table: m.table, slots: m.slots });
        let mut objects: BTreeSet<Object> = installs.keys().copied().collect();
        objects.extend(loads.keys().copied());
        for object in objects.into_iter().filter(|o| !declared(data, o.0)) {
            let mut stored = installs.get(&object).cloned().unwrap_or_default();
            let own = stored.iter().any(|i| i.own);
            let over = |w: &&Overwrite| w.off < object.1 + intb::from(ptr) && object.1 < w.off + intb::from(w.size);
            let over: Vec<&Overwrite> = overwrites.get(&object.0).into_iter().flatten().filter(over).collect();
            stored.extend(over.iter().map(|w| Install { at: w.at, claim: None, own: true }));
            let at_entry = method.filter(|_| this == Some(object.0) && object.1 == 0);
            let reads: Vec<(OpId, VarnodeId, SlotReads)> = loads
                .get(&object)
                .into_iter()
                .flatten()
                .map(|&(at, v)| (at, v, slot_reads(data, v, ptr)))
                .filter(|r| r.2 != SlotReads::None || compared.contains_key(&object))
                .collect();
            let mut claim: Option<Claim> = None;
            let mut tied = true;
            // A read sees the last store or call before it. Which one that is can
            // be wrong, where another scope's object took the storage or a call
            // built another object there, so it says only that a table is there.
            let seen: Vec<Install> = stored.iter().map(|i| Install { claim: i.claim.map(Claim::shared), ..*i }).collect();
            let changed = match at_entry.and_then(|c| c.table).filter(|_| !reads.is_empty()) {
                Some(t) => changes(data, &facts, object.0, t, ptr, &acts),
                None => Vec::new(),
            };
            for (at, ..) in &reads {
                match reaching(data, object.0, *at, &seen, at_entry, &changed) {
                    Some(c) => claim = Some(claim.map_or(c, |k| k.join(c))),
                    None => tied = false,
                }
            }
            if let Some(c) = compared.get(&object).filter(|_| !tied) {
                (claim, tied) = (Some(claim.map_or(*c, |k| k.join(*c))), true);
            }
            let here = !reads.is_empty() || own;
            if reads.is_empty() {
                claim = all_of(stored.iter().filter(|i| i.own == own && i.claim.is_some()).map(|i| i.claim));
                tied = !own || over.iter().all(|w| w.zero || w.size != ptr);
            }
            tied &= claim.is_some_and(|c| reads.iter().all(|(_, _, r)| r.within(c.slots, ptr)));
            let ty = claim.filter(|_| tied).and_then(table_pointer);
            if ty.is_none() && reads.is_empty() {
                continue;
            }
            if let Some(ty) = &ty {
                plan.loads.extend(reads.iter().map(|r| (r.1, Rc::clone(ty))));
            }
            plan.words.insert(object, Word { ty, loads: reads.iter().map(|r| r.1).collect(), here });
        }
        // A pointer that holds one of several objects is one to each of their
        // classes only where they share it.
        for id in data.obank().iter_alive() {
            let Some(op) = data.obank().get(id).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL) else { continue };
            let Some(out) = op.get_out().filter(|&o| !plan.words.contains_key(&(o, 0))) else { continue };
            let claims: Vec<Option<Claim>> = (0..op.num_input())
                .filter_map(|i| op.get_in(i))
                .map(|i| peel(data, i))
                .filter(|o| *o != (out, 0))
                .map(|o| installs.get(&o).and_then(|i| all_of(i.iter().map(|i| i.claim))).map(Claim::shared))
                .collect();
            if claims.iter().all(Option::is_none) {
                continue;
            }
            plan.words.insert((out, 0), Word { ty: all_of(claims.into_iter()).and_then(table_pointer), loads: Vec::new(), here: false });
        }
        // An object in the frame: its first word is a stack variable of its own.
        // Objects of different scopes share a slot, and its loads one variable,
        // so what ties it is what ties every one of them.
        let mut words: BTreeMap<intb, Vec<VarnodeId>> = BTreeMap::new();
        for vn in loads.keys().map(|k| k.0).collect::<BTreeSet<_>>() {
            if let Some(v) = data.vbank().get(vn).filter(|_| in_frame(data, vn, ptr)) {
                words.entry(signed(v.get_offset(), ptr)).or_default().push(vn);
            }
        }
        for (at, held) in words {
            let stored: Vec<Install> = installs
                .iter()
                .filter(|(o, _)| o.1 == at && data.vbank().get(o.0).is_some_and(|b| b.is_spacebase()))
                .flat_map(|(_, i)| i.iter().copied())
                .collect();
            let reads: Vec<SlotReads> = held.iter().map(|&v| slot_reads(data, v, ptr)).collect();
            let read = held.iter().zip(&reads).filter(|(_, r)| **r != SlotReads::None).map(|(&v, _)| v);
            let claim = all_of(read.map(|v| framed(data, v, &stored, &claim_of).map(Claim::shared)));
            let fits = claim.filter(|c| reads.iter().all(|r| r.within(c.slots, ptr)));
            if let Some(ty) = fits.and_then(table_pointer) {
                plan.loads.extend(held.iter().map(|&v| (v, Rc::clone(&ty))));
            }
        }
        plan
    }

    /// The words of the object at `base` that a record another function named,
    /// or propagation, types with a table nothing here ties them to, each with
    /// the type it should have.
    pub fn mistyped(&self, data: &Funcdata, base: VarnodeId) -> Vec<(intb, Option<Rc<Datatype>>)> {
        let of = |vn: VarnodeId| data.vbank().get(vn).map(|v| Rc::clone(v.get_type()));
        let record = of(base).and_then(|t| t.get_ptr_to());
        let given = |off: intb| {
            let r = record.as_ref()?;
            if off == 0 && points_at_table(r) {
                return Some(Rc::clone(r));
            }
            let field = (0..r.num_depend()).filter_map(|i| r.get_field(i)).find(|f| intb::from(f.offset) == off)?;
            Some(Rc::clone(&field.field_type))
        };
        self.words
            .range((base, intb::MIN)..=(base, intb::MAX))
            .filter(|((_, off), word)| {
                let wrong = |t: Rc<Datatype>| {
                    points_at_table(&t) && !word.ty.as_ref().is_some_and(|w| crate::kuna_calleevote::same_type(w, &t))
                };
                given(*off).is_some_and(wrong) || word.loads.iter().any(|&v| of(v).is_some_and(wrong))
            })
            .map(|((_, off), word)| (*off, word.ty.clone()))
            .collect()
    }

    /// The loads typed with a table other than the one found here, each with the
    /// type it should have.
    pub fn misread(&self, data: &Funcdata) -> Vec<(VarnodeId, Option<Rc<Datatype>>)> {
        let wrong = |vn: VarnodeId, ty: &Option<Rc<Datatype>>| {
            data.vbank().get(vn).filter(|v| !v.is_type_lock()).is_some_and(|v| {
                points_at_table(v.get_type()) && !ty.as_ref().is_some_and(|t| crate::kuna_calleevote::same_type(t, v.get_type()))
            })
        };
        let loads = self.words.values().flat_map(|w| w.loads.iter().map(|&l| (l, w.ty.clone())));
        loads.filter(|(l, ty)| wrong(*l, ty)).collect()
    }

    /// Every object's base, and whether this function reads or writes one of
    /// its words.
    pub fn bases(&self) -> BTreeMap<VarnodeId, bool> {
        let mut out = BTreeMap::new();
        for (k, w) in &self.words {
            *out.entry(k.0).or_insert(false) |= w.here;
        }
        out
    }

    /// The type of the vftable pointer `vn` is loaded from, unlocked.
    pub fn vote(&self, data: &Funcdata, vn: VarnodeId) -> Option<Rc<Datatype>> {
        let ty = self.loads.get(&vn)?;
        data.vbank().get(vn).filter(|v| !v.is_type_lock())?;
        Some(Rc::clone(ty))
    }

    /// The type of the vftable pointer `off` bytes into the object at `base`.
    pub fn field(&self, base: VarnodeId, off: intb) -> Option<Rc<Datatype>> {
        self.words.get(&(base, off)).filter(|w| w.here)?.ty.clone()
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

/// Is `vn`, of type `ct`, the constant address of a recovered vftable? Its type
/// stays on it: the word it is stored in, copied to or compared with holds
/// another class's table as well, or another value once the storage is reused,
/// so only a [`Plan`] types that word.
pub fn is_table_address(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    data.get_arch().vftables.is_some() && points_at_table(ct) && constant(data, vn).is_some()
}

/// Is `vn` a register or frame slot that the constant address of a table, typed
/// `ct`, is copied to? See [`is_table_address`].
pub fn is_table_slot(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    data.get_arch().vftables.is_some()
        && points_at_table(ct)
        && data.vbank().get(vn).is_some_and(|v| !v.is_constant())
        && constant(data, vn).is_some()
}

/// Is `ct` a pointer to the record a recovered vftable is typed with?
pub fn points_at_table(ct: &Datatype) -> bool {
    ct.get_ptr_to().is_some_and(|t| is_table_record(&t))
}

/// Is `ct` the record a recovered vftable is typed with?
pub fn is_table_record(ct: &Datatype) -> bool {
    ct.flags & flags::vftable_record != 0
}

/// Is `ct` the record of one table, whose slots each hold one function? A slot of
/// [`ANY_TABLE`] holds another class's in the next object.
pub fn is_one_table(ct: &Datatype) -> bool {
    is_table_record(ct) && ct.get_name() != ANY_TABLE
}

/// Does `base` point at a structure someone declared the members of, which say
/// what the word holds?
fn declared(data: &Funcdata, base: VarnodeId) -> bool {
    use crate::kuna_structsynth::{points_at_named_composite, points_at_synthesized_record};
    data.vbank().get(base).is_some_and(|v| {
        let t = v.get_type();
        let members = t.get_ptr_to().is_some_and(|p| !p.is_incomplete() && p.num_depend() > 0);
        members && points_at_named_composite(t) && !points_at_synthesized_record(t) && !points_at_table(t)
    })
}

/// The object whose word `vn` is a load of.
fn loaded_from(data: &Funcdata, vn: VarnodeId) -> Option<Object> {
    let (root, off) = peel(data, vn);
    let op = data.obank().get(data.vbank().get(root)?.get_def()?)?;
    (off == 0 && op.code() == OpCode::CPUI_LOAD).then(|| op.get_in(1)).flatten().map(|a| peel(data, a))
}

/// The argument a call passes in the register `this` arrives in.
fn passed_in(call: &FuncCallSpecs, this: &Address) -> Option<int4> {
    let found = call.final_input_storage();
    let at = match found.is_empty() {
        false => found.iter().position(|s| s.0 == *this)? as int4,
        true => (0..call.proto().num_params()).find(|&i| call.proto().get_param(i).is_some_and(|p| p.get_address() == *this))?,
    };
    Some(at)
}

/// Follow an address back through copies and constant offsets.
fn peel(data: &Funcdata, mut vn: VarnodeId) -> Object {
    let mut off: intb = 0;
    for _ in 0..MAX_PEEL_DEPTH {
        let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else { break };
        let constant = |slot: int4| {
            let v = data.vbank().get(op.get_in(slot)?)?;
            v.is_constant().then(|| signed(v.get_offset(), v.get_size()))
        };
        let step = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => Some(0),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => constant(1),
            OpCode::CPUI_PTRADD => constant(1).zip(constant(2)).map(|(i, n)| i.wrapping_mul(n)),
            _ => None,
        };
        let (Some(step), Some(next)) = (step, op.get_in(0)) else { break };
        off = off.wrapping_add(step);
        vn = next;
    }
    (vn, off)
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

/// The claim on `root`'s word at the load `at`: the join of what the nearest
/// install on each path to it leaves there, with `at_entry` standing in for a
/// path that has none, and naming no table where one of `changed` comes on such a
/// path. `None` when a path has no install and nothing is known at entry, or when
/// something else was stored over the word.
fn reaching(data: &Funcdata, root: VarnodeId, at: OpId, installs: &[Install], at_entry: Option<Claim>, changed: &[OpId]) -> Option<Claim> {
    let place = |op: OpId| data.obank().get(op).and_then(|o| Some((o.get_parent()?, o.get_seq_num().get_order())));
    let (start, order) = place(at)?;
    let nearest = |block, before: u32| {
        installs
            .iter()
            .filter_map(|i| place(i.at).filter(|p| p.0 == block && p.1 < before).map(|p| (p.1, i.claim)))
            .max_by_key(|p| p.0)
            .map(|p| p.1)
    };
    let born = data.vbank().get(root).and_then(|v| v.get_def()).and_then(|d| place(d)).map(|p| p.0);
    let changed: Vec<_> = changed.iter().filter_map(|&c| place(c)).collect();
    let mut claim: Option<Claim> = None;
    let mut seen = BTreeSet::new();
    let mut work = vec![(start, order, false)];
    while let Some((id, before, held)) = work.pop() {
        let block = data.bblocks_ref().block(id);
        let held = held || changed.iter().any(|p| p.0 == id && p.1 < before);
        let here = match nearest(id, before) {
            Some(c) => c?,
            None if born == Some(id) || block.size_in() == 0 => at_entry.map(|c| if held { c.shared() } else { c })?,
            None => {
                work.extend((0..block.size_in()).map(|i| (block.get_in(i), u32::MAX, held)).filter(|p| seen.insert((p.0, held))));
                continue;
            }
        };
        claim = Some(claim.map_or(here, |c| c.join(here)));
    }
    claim
}

/// The operations each value derived from a pointer goes to, with the slot it
/// is taken in and its distance from the pointer where that is a constant.
type Uses = BTreeMap<OpId, Vec<(int4, Option<intb>)>>;

/// The calls and stores among `acts` known to leave another table in the first
/// word of `this`, which held the table at `table`: a store of a table's address
/// through a pointer made from it, or a call to a function that does that. The
/// type of an object whose method runs does not otherwise change under the
/// pointer: a program that ends the object and builds one of another class in its
/// place may not use the old pointer for it.
fn changes(data: &Funcdata, facts: &VftableTypes, this: VarnodeId, table: u64, ptr: int4, acts: &[OpId]) -> Vec<OpId> {
    let uses = uses(data, this);
    let change = |act: OpId| {
        let Some(op) = data.obank().get(act) else { return true };
        let taken = uses.get(&act).map_or(&[][..], |v| v);
        if op.code() == OpCode::CPUI_STORE {
            let near = |d: Option<intb>| d.is_none_or(|d| d.abs() < intb::from(ptr));
            let hits = match taken.iter().any(|t| t.0 == 1) {
                true => taken.iter().any(|t| t.0 == 1 && near(t.1)),
                false => !op.get_in(1).is_some_and(|a| new_memory(data, &uses, a)),
            };
            return hits && op.get_in(2).is_some_and(|v| stores_table(data, facts, v));
        }
        let call = data.get_call_specs_index(act).map(|i| data.get_call_specs(i));
        let slot = call.zip(facts.this.as_ref()).and_then(|(c, t)| passed_in(c, &t.0)).map(|i| i + 1);
        let given: Vec<(int4, Option<intb>)> = taken.iter().filter(|t| t.0 > 0).copied().collect();
        let run = match op.code() {
            OpCode::CPUI_CALL => call.map(|c| c.get_entry_address().get_offset()),
            _ => own_slot(data, op, this).and_then(|s| facts.tables.get(&table)?.get(usize::try_from(s / intb::from(ptr)).ok()?).copied()),
        };
        let Some(e) = run.and_then(|f| facts.effects.get(&f)) else { return false };
        // The object may reach the function where no argument was recovered: a
        // call that lost its `this`, or a 32-bit function with its own convention.
        let alone = given.iter().all(|g| Some(g.0) == slot && g.1.is_some());
        let lost = given.is_empty() && slot.is_none() && !e.tables.is_empty();
        let followed = !given.is_empty() && alone && !e.opaque;
        lost || e.builds && !followed || given.iter().any(|g| g.1.is_none_or(|d| e.tables.contains(&d.wrapping_neg())))
    };
    acts.iter().copied().filter(|&a| change(a)).collect()
}

/// Is `addr` in the frame, or in memory a call returned that took none of `uses`?
fn new_memory(data: &Funcdata, uses: &Uses, addr: VarnodeId) -> bool {
    let Some(root) = data.vbank().get(peel(data, addr).0) else { return false };
    let made = |d: OpId| data.obank().get(d).is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)) && !uses.contains_key(&d);
    root.is_spacebase() || root.get_def().is_some_and(made)
}

/// May `vn` hold a table's address?
fn stores_table(data: &Funcdata, facts: &VftableTypes, vn: VarnodeId) -> bool {
    let mut work = vec![vn];
    let mut seen = BTreeSet::new();
    while let Some(v) = work.pop().filter(|_| seen.len() < MAX_READS) {
        if constant(data, v).is_some_and(|t| facts.addresses.contains(&t)) {
            return true;
        }
        let Some(op) = data.vbank().get(peel(data, v).0).and_then(|v| data.obank().get(v.get_def()?)) else { continue };
        if op.code() == OpCode::CPUI_MULTIEQUAL {
            work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).filter(|i| seen.insert(*i)));
        }
    }
    false
}

/// The slot offset an indirect call reads its target from, when that is the
/// table in the first word of `this`.
fn own_slot(data: &Funcdata, op: &crate::op::PcodeOp, this: VarnodeId) -> Option<intb> {
    let (word, slot) = loaded_from(data, op.get_in(0)?)?;
    (loaded_from(data, word)? == (this, 0)).then_some(slot)
}

/// Follow every value derived from the pointer `root` to what it is used by.
fn uses(data: &Funcdata, root: VarnodeId) -> Uses {
    let mut out = Uses::new();
    let mut offs: BTreeMap<VarnodeId, Option<intb>> = BTreeMap::from([(root, Some(0))]);
    let mut work = vec![root];
    while let Some(vn) = work.pop() {
        let (Some(node), Some(&off)) = (data.vbank().get(vn), offs.get(&vn)) else { continue };
        for id in node.descend_iter() {
            let Some(op) = data.obank().get(id) else { continue };
            let constant = |slot: int4| {
                let v = data.vbank().get(op.get_in(slot)?)?;
                v.is_constant().then(|| signed(v.get_offset(), v.get_size()))
            };
            let first = op.get_in(0) == Some(vn);
            let to = match op.code() {
                OpCode::CPUI_LOAD => continue,
                OpCode::CPUI_STORE | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    let uses = out.entry(id).or_default();
                    for slot in (0..op.num_input()).filter(|&i| op.get_in(i) == Some(vn)) {
                        uses.retain(|u| u.0 != slot);
                        uses.push((slot, off));
                    }
                    continue;
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL => off,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB if first => off.zip(constant(1)).map(|(o, c)| o.wrapping_add(c)),
                OpCode::CPUI_PTRADD if first => {
                    off.zip(constant(1).zip(constant(2))).map(|(o, (i, n))| o.wrapping_add(i.wrapping_mul(n)))
                }
                _ => None,
            };
            let Some(next) = op.get_out() else { continue };
            if data.vbank().get(next).is_none_or(|v| v.get_size() == 1) || offs.len() > MAX_USES {
                continue;
            }
            let joined = match offs.get(&next) {
                Some(&k) if k == to || k.is_none() => continue,
                Some(_) => None,
                None => to,
            };
            offs.insert(next, joined);
            work.push(next);
        }
    }
    out
}

fn in_frame(data: &Funcdata, vn: VarnodeId, ptr: int4) -> bool {
    data.vbank().get(vn).is_some_and(|v| {
        v.get_size() == ptr && v.get_addr().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)
    })
}

/// The claim on the stack variable `word`: what each definition that reaches it
/// through copies, joins and calls that install nothing leaves there.
fn framed(
    data: &Funcdata,
    word: VarnodeId,
    installs: &[Install],
    claim_of: &dyn Fn(u64) -> Option<Claim>,
) -> Option<Claim> {
    let mut claim: Option<Claim> = None;
    let mut seen = BTreeSet::from([word]);
    let mut work = vec![word];
    while let Some(vn) = work.pop() {
        if seen.len() > MAX_READS {
            return None;
        }
        let v = data.vbank().get(vn)?;
        let op = data.obank().get(v.get_def()?)?;
        let here = match op.code() {
            _ if constant(data, vn).is_some() => Some(constant(data, vn).and_then(claim_of)?),
            OpCode::CPUI_INDIRECT => {
                let by = crate::funcdata_varnode::op_iop_decode(data.vbank().get(op.get_in(1)?)?.get_addr().get_offset());
                installs.iter().find(|i| i.at == by).and_then(|i| i.claim)
            }
            OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL => None,
            _ => return None,
        };
        match here {
            Some(c) => claim = Some(claim.map_or(c, |k| k.join(c))),
            None => {
                let from = if op.code() == OpCode::CPUI_INDIRECT { 1 } else { op.num_input() };
                work.extend((0..from).filter_map(|i| op.get_in(i)).filter(|i| seen.insert(*i)));
            }
        }
    }
    claim
}

/// How a loaded word is read as a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotReads {
    /// No load goes through it at a constant offset.
    None,
    /// Each load reads a whole pointer at a slot, none past this offset.
    Upto(intb),
    /// Something reads part of a slot, at an offset the program computes, or
    /// writes through it.
    Other,
}

impl SlotReads {
    fn within(self, slots: usize, ptr: int4) -> bool {
        match self {
            SlotReads::None => true,
            SlotReads::Upto(off) => off / intb::from(ptr) < slots as intb,
            SlotReads::Other => false,
        }
    }
}

/// How the value `vn`, loaded from an object, is read as a table.
fn slot_reads(data: &Funcdata, vn: VarnodeId, ptr: int4) -> SlotReads {
    let mut work = vec![(vn, 0 as intb)];
    let mut seen = 0;
    let mut out = SlotReads::None;
    while let Some((v, off)) = work.pop() {
        seen += 1;
        if seen > MAX_READS {
            return SlotReads::Other;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for id in node.descend_iter() {
            let Some(op) = data.obank().get(id) else { continue };
            let constant = |slot: int4| {
                let c = data.vbank().get(op.get_in(slot)?)?;
                c.is_constant().then(|| signed(c.get_offset(), c.get_size()))
            };
            let step = match op.code() {
                OpCode::CPUI_LOAD if op.get_in(1) == Some(v) => {
                    let whole = op.get_out().and_then(|o| data.vbank().get(o)).is_some_and(|o| o.get_size() == ptr);
                    if !whole || off < 0 || off % intb::from(ptr) != 0 {
                        return SlotReads::Other;
                    }
                    out = match out {
                        SlotReads::Upto(k) => SlotReads::Upto(k.max(off)),
                        _ => SlotReads::Upto(off),
                    };
                    continue;
                }
                OpCode::CPUI_STORE if op.get_in(1) == Some(v) => return SlotReads::Other,
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => Some(0),
                OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB if op.get_in(0) == Some(v) => constant(1),
                OpCode::CPUI_PTRADD if op.get_in(0) == Some(v) => constant(1).zip(constant(2)).map(|(i, n)| i.wrapping_mul(n)),
                _ => continue,
            };
            let (Some(step), Some(next)) = (step, op.get_out()) else { return SlotReads::Other };
            work.push((next, off.wrapping_add(step)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_join_to_what_both_state() {
        let a = Claim { table: Some(0x8000), slots: 5 };
        let b = Claim { table: Some(0x9000), slots: 3 };
        assert_eq!(a.join(a), a);
        assert_eq!(a.join(b), Claim { table: None, slots: 3 });
        assert_eq!(a.join(b).join(a), Claim { table: None, slots: 3 });
        assert_eq!(all_of([Some(a), Some(b)].into_iter()), Some(a.join(b)));
        assert_eq!(all_of([Some(a), None, Some(a)].into_iter()), None, "something else is stored there too");
    }

    #[test]
    fn reads_stay_inside_the_table() {
        assert!(SlotReads::Upto(0x10).within(3, 8) && !SlotReads::Upto(0x18).within(3, 8));
        assert!(SlotReads::None.within(0, 8) && !SlotReads::Other.within(3, 8));
    }

    #[test]
    fn table_records_are_told_by_their_flag() {
        let mut t = Datatype::new(16, crate::dtype::type_metatype::TYPE_STRUCT);
        t.name = ANY_TABLE.to_string();
        assert!(!is_table_record(&t), "a program's own struct of that name");
        t.flags |= flags::vftable_record;
        assert!(is_table_record(&t) && !is_one_table(&t));
        t.name = table_record(0x140002000);
        assert!(is_one_table(&t));
    }

    #[test]
    fn offsets_are_signed() {
        assert_eq!(signed(0xffff_fff8, 4), -8);
        assert_eq!(signed(0x18, 8), 0x18);
    }
}
