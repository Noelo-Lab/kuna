//! (kuna `structmerge flow`) The record a function returns, measured on every
//! value it returns at once.
//!
//! A constructor returns the object it allocated, or a null where the
//! allocation failed. Both reach the `RETURN` through a phi, and a base that
//! feeds a phi is no base for `structsynth`: the phi may step through an array,
//! or join the record with a value that is none. Here every value the phis join
//! is known: the results of calls, loaded pointers and the null, and nothing
//! else. They are one variable once merged, so they are measured together.
//!
//! What is measured is only filed ([`Measured`]), for the merge to decide on
//! the whole program's evidence; nothing is typed until the merge hands the
//! function the record it returns ([`Family::typable`]). The same goes for a
//! caller that reads more of a result than the record its callee stated holds
//! ([`note_result`]).

use std::collections::BTreeMap;

use kuna_base::types::{int4, intb};
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::{type_metatype, TypeFactory, TypeField};
use crate::funcdata::Funcdata;
use crate::kuna_structflow::{Measured, Subject};

use super::{
    accepts_record, fields_for, is_call_return, overlapping, points_past, returned_values,
    storage_is_tied, vn_type, Evidence, LONE_FIELD_MIN_WIDTH, MAX_COPIES,
    MAX_FIELD_OFFSET,
};

/// Every value a function returns, when each is the result of a call, a loaded
/// pointer or a null.
pub(super) struct Family {
    /// The call results and loaded pointers, by creation.
    leaves: Vec<VarnodeId>,
    /// The first member with an access of its own.
    pub base: VarnodeId,
    /// The leaves, their copies and the phis that join them, by creation.
    pub members: Vec<VarnodeId>,
    /// What every member's accesses said of the record.
    pub evidence: Evidence,
    /// A member may share its variable with a value that is not one.
    tied: bool,
}

/// The leaves and members of the values `data` returns, or `None` where one of
/// them comes from anything but a call, a load or a null, or a phi joins one
/// with a value the function does not return.
fn returned_group(data: &Funcdata) -> Option<(Vec<VarnodeId>, Vec<VarnodeId>)> {
    let mut members: Vec<VarnodeId> = Vec::new();
    let mut leaves: Vec<VarnodeId> = Vec::new();
    let mut work = returned_values(data);
    while let Some(vn) = work.pop() {
        if members.contains(&vn) || is_null(data, vn) {
            continue;
        }
        if members.len() >= MAX_COPIES {
            return None;
        }
        members.push(vn);
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => work.push(op.get_in(0)?),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i))),
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => work.push(op.get_in(0)?),
            OpCode::CPUI_LOAD => leaves.push(vn),
            _ if is_call_return(data, vn) => leaves.push(vn),
            _ => return None,
        }
    }
    if leaves.is_empty() {
        return None;
    }
    let mut i = 0;
    while i < members.len() {
        for u in data.vbank().get(members[i])?.descend_iter() {
            let Some(op) = data.obank().get(u) else { continue };
            if !matches!(
                op.code(),
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT
            ) {
                continue;
            }
            let Some(out) = op.get_out().filter(|o| !members.contains(o)) else { continue };
            let joins = op.code() == OpCode::CPUI_MULTIEQUAL
                && (0..op.num_input())
                    .filter_map(|s| op.get_in(s))
                    .any(|v| v != out && !members.contains(&v) && !is_null(data, v));
            if joins || members.len() >= MAX_COPIES {
                return None;
            }
            members.push(out);
        }
        i += 1;
    }
    let created = |vn: &VarnodeId| data.vbank().get(*vn).map(|v| v.get_create_index());
    leaves.sort_by_key(created);
    members.sort_by_key(created);
    Some((leaves, members))
}

/// The values `data` returns as one base.
pub(super) fn family(data: &Funcdata, raw: &BTreeMap<VarnodeId, Evidence>) -> Option<Family> {
    let (leaves, members) = returned_group(data)?;
    let base = *members.iter().find(|&m| raw.contains_key(m))?;
    let rets = returned_values(data);
    let tied = members.iter().any(|&m| storage_is_tied(data, m, &rets) && !alone_in_storage(data, m, &members));
    let mut evidence = Evidence::default();
    for e in members.iter().filter_map(|m| raw.get(m)) {
        evidence.absorb(e);
        evidence.nondefault |= e.nondefault;
    }
    // The phis join the family alone.
    evidence.phi_reached = false;
    Some(Family { leaves, base, members, evidence, tied })
}

impl Family {
    /// File what the members' accesses measured; whether they measured a layout.
    pub fn note(&self, data: &mut Funcdata, types: &dyn TypeFactory, e: &Evidence) -> bool {
        if !measures(e) {
            return false;
        }
        let Some((fields, size)) = fields_for(types, e) else { return false };
        // A record on this function's own evidence: what a parameter must show.
        let record = self.leaves.iter().all(|&l| {
            is_call_return(data, l) && vn_type(data, l).is_some_and(|ct| accepts_record(data, &ct, e, false, false))
        }) && !is_vector(&fields)
            && !points_past(data, &self.members, e.extent(), e.unit(), true);
        // One field is what a tag in front of any object looks like.
        if is_text(e) || (!record && e.slots.len() < 2) {
            return false;
        }
        data.kuna_note_structflow_measured(Measured { of: Subject::Returned, fields, size, record });
        true
    }

    /// May every member be typed as the record the merge decided this function
    /// returns?
    pub fn typable(&self, data: &Funcdata, e: &Evidence) -> bool {
        let Some(u) = data.kuna_structflow_unions().and_then(|u| u.returned.as_ref()) else { return false };
        (!self.tied || u.alone)
            && self.members.iter().all(|&m| {
                data.vbank().get(m).is_some_and(|v| !v.is_type_lock() && !v.is_spacebase() && !v.is_persist())
            })
            && !points_past(data, &self.members, e.extent().max(intb::from(u.union.get_size())), e.unit(), true)
    }
}

/// File what the function reads of the call result `base`, which it did not
/// type itself: its callee states a record that says less, or none yet.
pub(super) fn note_result(data: &mut Funcdata, types: &dyn TypeFactory, base: VarnodeId, e: &Evidence) {
    if e.phi_reached || !measures(e) || !is_call_return(data, base) {
        return;
    }
    let Some(op) = data.vbank().get(base).and_then(|v| v.get_def()) else { return };
    let Some((fields, size)) = fields_for(types, e) else { return };
    data.kuna_note_structflow_measured(Measured { of: Subject::Result(op), fields, size, record: false });
}

/// Do these accesses say where a record's fields are? The fields a parameter's
/// record asks for, without its floor on how many: a reader of one may share
/// the record with others. An index beside them is an array's.
fn measures(e: &Evidence) -> bool {
    !e.slots.is_empty()
        && !e.nondefault
        && !e.integer_use
        && !e.mixed_units
        && (!e.text_store || e.other_access)
        && e.slots.keys().all(|off| (0..MAX_FIELD_OFFSET).contains(off))
        && !e.dynamic_offset
}

/// Is every field a pointer to one scalar type, with none between them skipped:
/// the head of a `char **` as much as a record of two names?
fn is_vector(fields: &[TypeField]) -> bool {
    let Some(first) = fields.first().and_then(|f| f.field_type.get_ptr_to()) else { return false };
    first.get_metatype() != type_metatype::TYPE_STRUCT
        && fields.iter().all(|f| {
            f.field_type.get_ptr_to().is_some_and(|p| {
                p.get_metatype() == first.get_metatype() && p.get_name() == first.get_name()
            })
        })
}

/// Are these accesses pieces of a string put together in a buffer (`2024-01-02`
/// two digits at a time), rather than fields: nothing wider than a halfword, or
/// a piece where no field of its width could start?
fn is_text(e: &Evidence) -> bool {
    e.slots.values().all(|s| s.width < LONE_FIELD_MIN_WIDTH)
        || e.unclaimed_ranges().iter().any(|&(off, width)| width > 1 && off % width != 0)
}

/// Does every variable of the finished `data` that holds a returned value hold
/// nothing but returned values and nulls?
pub(crate) fn returned_alone(data: &Funcdata) -> bool {
    let Some((_, members)) = returned_group(data) else { return false };
    members.iter().all(|&m| {
        let Some(h) = data.vbank().get(m).and_then(|v| v.get_high()).and_then(|h| data.high_bank().get(h)) else {
            return true;
        };
        (0..h.num_instances()).map(|i| h.get_instance(i)).all(|v| members.contains(&v) || is_null(data, v))
    })
}

/// Is `vn` the null pointer, or a copy of it?
fn is_null(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(super::copy_root(data, vn)).is_some_and(|v| v.is_constant() && v.get_offset() == 0)
}

/// Is every value written where `vn` lives a member or a null?
fn alone_in_storage(data: &Funcdata, vn: VarnodeId, members: &[VarnodeId]) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    let Some(spc) = v.get_addr().get_space().cloned() else { return false };
    overlapping(data, &spc, v.get_offset(), v.get_size()).all(|id| {
        members.contains(&id)
            || is_null(data, id)
            || data.vbank().get(id).is_some_and(|w| !w.is_addr_tied() && w.has_no_descend())
    })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};

    use super::*;
    use crate::context::{ArchContext, BlockId};

    struct Body {
        data: Funcdata,
        ram: Rc<AddrSpace>,
        block: BlockId,
    }

    impl Body {
        fn new() -> Body {
            let mut manage = AddrSpaceManager::new();
            manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
            manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
            let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, 0, 1, 1));
            manage.insert_space(Rc::clone(&ram)).unwrap();
            let at = Address::new(Rc::clone(&ram), 0x1000);
            let mut data = Funcdata::new("f", "f", Rc::new(ArchContext::new(manage)), at, 0x10000000, 0).unwrap();
            let root = data.bblocks_ref().root.unwrap();
            let block = data.bblocks_mut().new_block_basic(root);
            Body { data, ram, block }
        }

        /// One op over `inputs`; its output, when it has one.
        fn op(&mut self, code: OpCode, inputs: &[VarnodeId]) -> Option<VarnodeId> {
            let op = self.data.new_op(inputs.len() as i32, Address::new(Rc::clone(&self.ram), 0x1000));
            self.data.op_set_opcode_code(op, code);
            for (i, &vn) in inputs.iter().enumerate() {
                self.data.op_set_input(op, vn, i as i32).unwrap();
            }
            let out = (code != OpCode::CPUI_RETURN).then(|| self.data.new_unique_out(8, op).unwrap());
            self.data.op_insert_end(op, self.block);
            out
        }

        fn constant(&mut self, v: u64) -> VarnodeId {
            self.data.new_constant(8, v)
        }

        fn input(&mut self, off: u64) -> VarnodeId {
            let vn = self.data.new_varnode(8, &Address::new(Rc::clone(&self.ram), off), None);
            self.data.set_input_varnode(vn).unwrap()
        }

        fn call(&mut self) -> VarnodeId {
            let target = self.constant(0x2000);
            self.op(OpCode::CPUI_CALL, &[target]).unwrap()
        }

        /// Return the phi of `values`, and answer the returned values' group.
        fn returning(&mut self, values: &[VarnodeId]) -> Option<(Vec<VarnodeId>, Vec<VarnodeId>)> {
            let phi = self.op(OpCode::CPUI_MULTIEQUAL, values).unwrap();
            let zero = self.constant(0);
            self.op(OpCode::CPUI_RETURN, &[zero, phi]);
            returned_group(&self.data)
        }
    }

    /// `p = malloc(n); if (!p) return NULL; ...; return p;`
    #[test]
    fn an_allocation_or_a_null_is_one_returned_object() {
        let mut f = Body::new();
        let p = f.call();
        let null = f.constant(0);
        let (leaves, members) = f.returning(&[p, null]).unwrap();
        assert_eq!(leaves, vec![p]);
        assert_eq!(members.len(), 2, "the allocation and the phi");
        assert!(!members.contains(&null));
    }

    /// An error code, a sentinel, a parameter and `&p->member` are not the
    /// object another path allocated.
    #[test]
    fn a_value_that_is_no_object_beside_the_allocation_declines() {
        for code in [-22i64 as u64, u64::MAX, 0x4000] {
            let mut f = Body::new();
            let (p, c) = (f.call(), f.constant(code));
            assert!(f.returning(&[p, c]).is_none(), "{code:#x}");
        }
        let mut f = Body::new();
        let (p, arg) = (f.call(), f.input(0x3000));
        assert!(f.returning(&[p, arg]).is_none(), "a parameter");
        let mut f = Body::new();
        let (p, null, eight) = (f.call(), f.constant(0), f.constant(8));
        let member = f.op(OpCode::CPUI_INT_ADD, &[p, eight]).unwrap();
        assert!(f.returning(&[member, null]).is_none(), "the address of a member");
    }

    /// The allocation also reaches a variable that holds something else, so a
    /// type for the returned object would reach that too.
    #[test]
    fn a_member_joined_with_a_value_that_is_not_returned_declines() {
        let mut f = Body::new();
        let (p, null, other) = (f.call(), f.constant(0), f.input(0x3000));
        f.op(OpCode::CPUI_MULTIEQUAL, &[p, other]);
        assert!(f.returning(&[p, null]).is_none());
    }

    /// Two words at constant offsets are fields; a word at an index as well is an
    /// array's element (readline's `rl_completion_matches` returns a `char **`).
    #[test]
    fn an_indexed_allocation_measures_no_record() {
        let mut e = Evidence::default();
        e.record(0, 8, None);
        e.record(8, 4, None);
        assert!(measures(&e));
        e.dynamic_offset = true;
        assert!(!measures(&e));
    }

    /// rsyslog's `getNOW` copies a date into a buffer two digits at a time.
    #[test]
    fn digits_copied_into_a_buffer_are_text() {
        let pieces = |ps: &[(intb, int4)]| {
            let mut e = Evidence::default();
            for &(off, width) in ps {
                e.record(off, width, None);
            }
            e
        };
        assert!(is_text(&pieces(&[(0, 2), (2, 2), (4, 1), (7, 1), (8, 2)])));
        assert!(!is_text(&pieces(&[(0, 2), (2, 2), (4, 4), (8, 1)])));
        let mut uuid = pieces(&[(0, 8), (8, 1), (13, 1)]);
        uuid.unclaimed.push((9, 4));
        assert!(is_text(&uuid));
    }
}
