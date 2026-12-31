//! (kuna) One access for a `long` that a modelled pipeline moves as two words.
//!
//! Carmel's lift reads a long as two words and lets each word of a stored long reach DATA
//! through a slot of its own. The recovery of the frame follows these words, so
//! [`super::double`] joins none of them there, and `p->time = q->time` printed as two loads
//! and two stores with casts. Away from the frame the two words are joined again:
//!
//! - two loads that one instruction makes, whose words are used only together ([`joins`]);
//! - two stores of the halves of one long, which may be part of an accumulator, of the two
//!   words that such a pair of loads read, or of two constants ([`RuleLongStore`]).
//!
//! An address of DATA can be a port, where two moves are not one. So two stores join only
//! where the processor made them at once ([`one_issue`]), or where the object is known to
//! be a long ([`is_long`]). Never more than one long: joined longs that are joined again
//! are no access the processor makes.

use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use super::double::{
    insert_load, insert_store, op_code, op_get_addr, op_get_in, op_get_out, read_between, set_opcode_typed,
    test_contiguous_pointers,
    RuleDoubleLoad, RuleDoubleStore,
};
use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// The bytes of a long.
const LONG: int4 = 4;

/// How many ops behind a store its other half is looked for.
const NEAR: usize = 48;

/// How much later than the first slot's STORE that of the second slot is made: the
/// comparison and the branch of `wbRetire` stand between.
const NEXT_SLOT: u32 = 3;

fn size_of(data: &Funcdata, vn: VarnodeId) -> int4 {
    data.vbank().get(vn).map_or(0, |v| v.get_size())
}

/// The value a LOAD reads or a STORE writes.
fn value_of(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    match op_code(data, op) {
        OpCode::CPUI_LOAD => op_get_out(data, op),
        OpCode::CPUI_STORE => Some(op_get_in(data, op, 2)),
        _ => None,
    }
}

/// Is `[first, second]`, two accesses to consecutive addresses of `space`, one long?
pub(super) fn joins(data: &Funcdata, first: OpId, second: OpId, space: &AddrSpace) -> bool {
    let word = space.get_word_size() as int4;
    let is_word = |op| value_of(data, op).is_some_and(|vn| size_of(data, vn) == word);
    if 2 * word != LONG || !is_word(first) || !is_word(second) {
        return false;
    }
    let is_data = data.get_arch().manage().get_default_data_space().is_some_and(|s| s.get_index() == space.get_index());
    if !is_data || !points_past_frame(data, op_get_in(data, first, 1)) {
        return false;
    }
    let alone = |op| {
        op_get_out(data, op).and_then(|vn| data.vbank().get(vn)).is_some_and(|v| v.descend_iter().count() == 1)
    };
    if op_code(data, first) == OpCode::CPUI_STORE {
        return one_issue(data, first, second) || is_long(data, op_get_in(data, first, 1));
    }
    op_get_addr(data, first) == op_get_addr(data, second) && alone(first) && alone(second)
}

/// Does `ptr` point to an object that is no part of the function's own frame, as far as
/// its base tells? The pushes and pops of saved registers are matched word by word.
fn points_past_frame(data: &Funcdata, ptr: VarnodeId) -> bool {
    let mut work = vec![ptr];
    let mut seen: Vec<VarnodeId> = Vec::new();
    while let Some(ptr) = work.pop() {
        let (Some(base), _) = place(data, ptr) else { return false };
        if seen.contains(&base) {
            continue;
        }
        let Some(v) = data.vbank().get(base) else { return false };
        if seen.len() == 16 || v.is_spacebase() || v.get_space().get_type() == spacetype::IPTR_SPACEBASE {
            return false;
        }
        seen.push(base);
        // The stack pointer can come out of a join with a value that is loaded into it.
        if let Some(def) = v.get_def().and_then(|def| data.obank().get(def)) {
            match def.code() {
                OpCode::CPUI_MULTIEQUAL => work.extend((0..def.num_input()).filter_map(|i| def.get_in(i))),
                OpCode::CPUI_INDIRECT => work.extend(def.get_in(0)),
                _ => {}
            }
        }
    }
    true
}

/// The value a pointer is computed from and the constant added to it, through the forms
/// that a pointer to a member takes once its type is known. No base for a constant.
fn place(data: &Funcdata, mut ptr: VarnodeId) -> (Option<VarnodeId>, uintb) {
    let constant = |vn: VarnodeId| data.vbank().get(vn).filter(|v| v.is_constant()).map(|v| v.get_offset());
    let mut offset: uintb = 0;
    for _ in 0..16 {
        if let Some(c) = constant(ptr) {
            return (None, offset.wrapping_add(c));
        }
        let Some(def) = data.vbank().get(ptr).and_then(|v| v.get_def()) else { break };
        let step = match op_code(data, def) {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => Some(0),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => constant(op_get_in(data, def, 1)),
            OpCode::CPUI_PTRADD => constant(op_get_in(data, def, 1))
                .zip(constant(op_get_in(data, def, 2)))
                .map(|(index, size)| index.wrapping_mul(size)),
            _ => None,
        };
        let Some(step) = step else { break };
        offset = offset.wrapping_add(step);
        ptr = op_get_in(data, def, 0);
    }
    (Some(ptr), offset)
}

/// Does `second` point `words` addresses behind `first`, both computed from one value?
pub(super) fn follows(data: &Funcdata, first: VarnodeId, second: VarnodeId, words: uintb) -> bool {
    let ((base, at), (base2, at2)) = (place(data, first), place(data, second));
    let mask = calc_mask(size_of(data, first));
    base.is_some() && base == base2 && at.wrapping_add(words) & mask == at2 & mask
}

/// Did one issue make the stores `first` and `second`? The lift keeps the up to two
/// words an issue stores in two slots. A later instruction writes them to DATA one behind
/// the other, with a test of the count in between. Two issues can retire in one
/// instruction as well, so the first store must not follow another one in the same way.
fn one_issue(data: &Funcdata, first: OpId, second: OpId) -> bool {
    let time = |op: OpId| data.obank().get(op).map_or(0, |o| o.get_time());
    let addr = op_get_addr(data, first);
    if addr != op_get_addr(data, second) || time(second) != time(first).wrapping_add(NEXT_SLOT) {
        return false;
    }
    !data.obank().iter_at(&addr).any(|(_, op)| {
        time(op).wrapping_add(NEXT_SLOT) == time(first) && op_code(data, op) == OpCode::CPUI_STORE
    })
}

/// Is the object at `ptr` one of the size of a long, by the type of the pointer or of the
/// value it is computed from?
fn is_long(data: &Funcdata, ptr: VarnodeId) -> bool {
    let long_at = |vn: VarnodeId, words: uintb| -> Option<bool> {
        let pointer = data.vbank().get(vn)?.get_type().clone();
        let mut at = (words as i64).checked_mul(i64::from(pointer.get_word_size()?))?;
        let mut object = pointer.get_ptr_to()?;
        while let (Some(inner), rest) = object.get_sub_type(at).ok()? {
            (object, at) = (inner, rest);
        }
        Some(object.get_size() == LONG && at == 0)
    };
    let (base, words) = place(data, ptr);
    long_at(ptr, 0) == Some(true) || base.and_then(|base| long_at(base, words)) == Some(true)
}

/// Join two stores of the words of one long: `p->time = q->time`, `p->time = 0` and
/// `p->time += n`. It runs behind the main loop: the types tell what is a long, and the two
/// stores behind a loop have been matched with those inside it.
pub struct RuleLongStore {
    group: String,
}

impl RuleLongStore {
    pub fn new(group: impl Into<String>) -> RuleLongStore {
        RuleLongStore { group: group.into() }
    }
}

impl Rule for RuleLongStore {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        grouplist.contains(&self.group).then(|| Box::new(RuleLongStore::new(self.group.clone())) as Box<dyn Rule>)
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_STORE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if !data.get_arch().private_registers {
            return 0;
        }
        let mut next = data.obank().get(op).and_then(|o| o.basic_neighbours().1);
        for _ in 0..NEAR {
            let Some(other) = next else { return 0 };
            next = data.obank().get(other).and_then(|o| o.basic_neighbours().1);
            if op_code(data, other) == OpCode::CPUI_STORE {
                return int4::from(join(data, op, other) || join(data, other, op));
            }
        }
        0
    }
}

/// Join the stores `lo` and `hi` of the low and the high word of a long.
fn join(data: &mut Funcdata, lo: OpId, hi: OpId) -> bool {
    join_constants(data, lo, hi) || join_copy(data, lo, hi) || join_halves(data, lo, hi)
}

/// The value whose word at some byte the STORE `op` writes, with that byte.
fn part(data: &Funcdata, op: OpId) -> Option<(VarnodeId, uintb)> {
    let def = data.vbank().get(op_get_in(data, op, 2))?.get_def()?;
    let whole = op_get_in(data, def, 0);
    (op_code(data, def) == OpCode::CPUI_SUBPIECE && !data.vbank().get(whole)?.is_free())
        .then(|| (whole, data.vbank().get(op_get_in(data, def, 1)).map_or(0, |v| v.get_offset())))
}

/// Join two stores of adjacent words of one value.
fn join_halves(data: &mut Funcdata, lo: OpId, hi: OpId) -> bool {
    let (Some((whole, at)), Some((whole2, at2))) = (part(data, lo), part(data, hi)) else { return false };
    if whole != whole2 || at + (LONG / 2) as uintb != at2 {
        return false;
    }
    join_stores(data, lo, hi, |data, before| {
        if at == 0 && size_of(data, whole) == LONG {
            return whole;
        }
        let addr = op_get_addr(data, before);
        let part = data.new_op(2, addr);
        let out = data.new_unique_out(LONG, part).expect("join_halves: out");
        set_opcode_typed(data, part, OpCode::CPUI_SUBPIECE);
        let at = data.new_constant(4, at);
        for (slot, input) in [whole, at].into_iter().enumerate() {
            data.op_set_input(part, input, slot as int4).expect("join_halves: input");
        }
        data.op_insert_before(part, before);
        out
    })
}

/// The constant word that the STORE `op` writes.
fn constant_word(data: &Funcdata, op: OpId) -> Option<uintb> {
    data.vbank().get(op_get_in(data, op, 2)).filter(|v| v.is_constant()).map(|v| v.get_offset())
}

/// The LOAD whose output the STORE `op` writes and nothing else uses.
fn loaded(data: &Funcdata, op: OpId) -> Option<OpId> {
    let v = data.vbank().get(op_get_in(data, op, 2))?;
    let load = v.get_def()?;
    (op_code(data, load) == OpCode::CPUI_LOAD && v.descend_iter().count() == 1).then_some(load)
}

/// Join the stores `lo` and `hi` of the words that two loads of one long read.
fn join_copy(data: &mut Funcdata, lo: OpId, hi: OpId) -> bool {
    let (Some(lowload), Some(highload)) = (loaded(data, lo), loaded(data, hi)) else { return false };
    let Some((first, second, space)) = test_contiguous_pointers(data, highload, lowload) else { return false };
    let space = Rc::clone(space);
    let Some(last) = RuleDoubleLoad::no_write_conflict(data, first, second, space.get_index(), None) else {
        return false;
    };
    join_stores(data, lo, hi, |data, _| insert_load(data, last, first, &space, LONG))
}

/// Join two stores of constants where the object is a long. Two members set to 0 at once
/// stay two.
fn join_constants(data: &mut Funcdata, lo: OpId, hi: OpId) -> bool {
    let (Some(low), Some(high)) = (constant_word(data, lo), constant_word(data, hi)) else { return false };
    is_long(data, op_get_in(data, lo, 1))
        && join_stores(data, lo, hi, |data, _| data.new_constant(LONG, (high << (4 * LONG)) | low))
}

/// Replace the stores `lo` and `hi` of the two words of a long by one of what `value` makes
/// in front of the later of them.
fn join_stores(
    data: &mut Funcdata,
    lo: OpId,
    hi: OpId,
    value: impl FnOnce(&mut Funcdata, OpId) -> VarnodeId,
) -> bool {
    let Some((first, second, space)) = test_contiguous_pointers(data, hi, lo) else { return false };
    let space = Rc::clone(space);
    let mut indirects = Vec::new();
    let Some(last) = RuleDoubleLoad::no_write_conflict(data, first, second, space.get_index(), Some(&mut indirects))
    else {
        return false;
    };
    if !RuleDoubleStore::test_indirect_use(data, first, second, &indirects) || read_between(data, first, second, &space) {
        return false;
    }
    let value = value(data, last);
    let store = insert_store(data, last, first, &space, value);
    data.op_destroy(first);
    data.op_destroy(second);
    RuleDoubleStore::reassign_indirects(data, store, &indirects);
    true
}
