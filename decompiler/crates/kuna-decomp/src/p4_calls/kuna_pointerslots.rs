//! (kuna) Registers that a convention hands out in order, to DATA pointers only.
//!
//! ccarm passes DATA pointers in `r0`, `r4`, `r1`, `r5`, in that order, whatever
//! other arguments the function takes, and passes nothing else there. A body
//! that reads `r4` alone therefore belongs to a function with two pointer
//! parameters, and the word in `r4` is a pointer even where the body only
//! stores it. Stated otherwise, `f(int *a0)` for that body is compiled to read
//! `r0`, and `f(int *a0, unsigned int a1)` to read `a1` from `a0l`.
//!
//! The compiler spec declares the order with `positional="all"` on
//! `<input>` for every class (see also `kuna_sharedslots`). The
//! pointer entries of the list, in order, are the file. On `<output>` it says
//! which result register carries a DATA pointer: ccarm returns one in `r0`,
//! and an address computed into `a0l` as an integer.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_class, type_metatype, Datatype};
use crate::fspec::{FuncCallSpecs, FuncProto, ParamActive, ParamEntry, ProtoModel};
use crate::funcdata::Funcdata;
use crate::kuna_protoorder::RecoveredTypes;

/// The positional pointer registers of `proto`, with their entry numbers.
fn slots(proto: &FuncProto) -> impl Iterator<Item = (usize, &ParamEntry)> {
    let list = proto.has_model().then(|| proto.model().input_opt()).flatten().filter(|list| list.is_positional());
    list.into_iter()
        .flat_map(|list| list.get_entry().iter().enumerate())
        .filter(|(_, e)| e.get_type() == type_class::TYPECLASS_PTR)
}

fn storage(entry: &ParamEntry) -> Address {
    Address::new(Rc::clone(entry.get_space()), entry.get_base())
}

/// Make every pointer register up to the last one used, or `stated` by the
/// callee, a parameter. The register holds what it holds: a trial keeps its
/// value however the caller came by it, and a register without one is read.
fn fill(proto: &FuncProto, active: &mut ParamActive, stated: impl Fn(&Address, int4) -> bool) {
    let slots: Vec<_> = slots(proto).map(|(entry, e)| (entry, storage(e), e.get_size())).collect();
    let trial = |active: &ParamActive, entry: usize| {
        (0..active.get_num_trials()).find(|&i| active.get_trial(i).get_entry() == Some(entry))
    };
    let Some(last) = slots.iter().rposition(|(entry, addr, size)| {
        stated(addr, *size) || trial(active, *entry).is_some_and(|i| active.get_trial(i).is_used())
    }) else {
        return;
    };
    let mut added = false;
    for (entry, addr, size) in &slots[..=last] {
        let i = trial(active, *entry).unwrap_or_else(|| {
            let i = active.get_num_trials();
            active.register_trial(addr, *size);
            let t = active.get_trial_mut(i);
            t.mark_unref();
            t.set_entry(Some(*entry), 0);
            added = true;
            i
        });
        active.get_trial_mut(i).mark_used();
    }
    if added {
        active.sort_trials(proto.model().input().get_entry());
    }
}

/// Complete the function's own parameters.
pub(crate) fn fill_own(data: &Funcdata, active: &mut ParamActive) {
    fill(data.get_func_proto(), active, |_, _| false);
}

/// Drop the pointer registers past the last one `stated` names that the callee
/// has no use for: the caller keeps a pointer of its own there.
fn drop_left_out(proto: &FuncProto, active: &mut ParamActive, stated: &RecoveredTypes) {
    let slots: Vec<_> = slots(proto).map(|(entry, e)| (entry, storage(e), e.get_size())).collect();
    let named = |addr: &Address| stated.inputs.iter().any(|(a, _, _)| a == addr);
    let past = slots.iter().rposition(|(_, addr, _)| named(addr)).map_or(0, |last| last + 1);
    for i in 0..active.get_num_trials() {
        let trial = active.get_trial_mut(i);
        let Some((_, addr, size)) = slots[past..].iter().find(|(entry, _, _)| trial.get_entry() == Some(*entry)) else {
            continue;
        };
        if trial.is_used() && crate::kuna_cycleargs::left_out(stated, addr, *size) {
            trial.mark_no_use();
        }
    }
}

/// Complete the arguments of a call, up to the last pointer that the caller
/// passes or that the callee's recovered prototype takes. A prototype that
/// binds the call also ends the list ([`drop_left_out`]).
pub(crate) fn fill_call(fc: &mut FuncCallSpecs, data: &Funcdata) {
    if fc.is_input_locked() || slots(fc.proto()).next().is_none() {
        return;
    }
    let stated = data.kuna_protoorder_types(fc.get_entry_address());
    let mut active = std::mem::replace(fc.get_active_input(), ParamActive::new(true));
    if let Some(binding) = data.kuna_binding_statement(fc.get_entry_address()) {
        drop_left_out(fc.proto(), &mut active, binding);
    }
    fill(fc.proto(), &mut active, |addr, size| {
        stated.is_some_and(|s| s.inputs.iter().any(|(a, n, _)| a == addr && *n == size))
    });
    *fc.get_active_input() = active;
}

/// Is `[addr, addr+size)` a positional pointer register of `proto`?
pub(crate) fn is_slot(proto: &FuncProto, addr: &Address, size: int4) -> bool {
    slots(proto).any(|(_, e)| e.get_size() == size && storage(e) == *addr)
}

/// `void *`, for a parameter in a positional pointer register that nothing else
/// makes a pointer.
pub(crate) fn slot_type(data: &Funcdata, addr: &Address, ty: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let size = ty.get_size();
    if ty.get_metatype() == type_metatype::TYPE_PTR || !is_slot(data.get_func_proto(), addr, size) {
        return None;
    }
    void_pointer(data, size)
}

fn void_pointer(data: &Funcdata, size: int4) -> Option<Rc<Datatype>> {
    let types = data.get_arch().types()?;
    let word = data.get_arch().manage().get_default_data_space().map_or(1, |s| s.get_word_size());
    types.get_type_pointer(size, types.get_type_void().ok()?, word).ok()
}

/// [`slot_type`] for the function input `vn`, as a vote for its local type.
pub(crate) fn input_vote(data: &Funcdata, vn: VarnodeId, ty: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let node = data.vbank().get(vn)?;
    if !node.is_input() || node.is_type_lock() || data.get_func_proto().is_input_locked() {
        return None;
    }
    slot_type(data, node.get_addr(), ty)
}

/// `unsigned int`, for the function input `vn` that its uses make the DATA
/// pointer `ty` in a positional register that takes none. The caller put a
/// number there, and the body casts it where it reads memory. Printed as a
/// pointer it would be compiled to arrive in the next pointer register.
pub(crate) fn word_type(data: &Funcdata, vn: VarnodeId, ty: &Datatype) -> Option<Rc<Datatype>> {
    if ty.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    let node = data.vbank().get(vn)?;
    let proto = data.get_func_proto();
    if !node.is_input() || node.is_type_lock() || proto.is_input_locked() || !takes_number(proto, node.get_addr(), ty.get_size()) {
        return None;
    }
    data.get_arch().types()?.get_base(ty.get_size(), type_metatype::TYPE_UINT).ok()
}

/// The type that puts argument `slot` of the call `op`, held as `ty`, in the
/// register the caller passed it in: `unsigned int` for an address in an
/// accumulator, `void *` for a number in a pointer register, or what the callee
/// states there. The compiler picks the register by the type of the argument
/// where the callee declares none.
pub(crate) fn argument_type(data: &Funcdata, op: OpId, slot: int4, ty: &Datatype) -> Option<Rc<Datatype>> {
    let fc = data.get_call_specs(data.get_call_specs_index(op)?);
    let proto = fc.proto();
    if slot < 1 || proto.is_input_locked() || fc.final_input_storage().len() + 1 != data.obank().get(op)?.num_input() as usize {
        return None;
    }
    let (addr, size) = fc.final_input_storage().get(slot as usize - 1)?;
    if *size != ty.get_size() {
        return None;
    }
    use type_metatype::{TYPE_BOOL, TYPE_INT, TYPE_PTR, TYPE_UINT, TYPE_UNKNOWN};
    let pointer = match ty.get_metatype() {
        TYPE_PTR if takes_number(proto, addr, *size) => true,
        TYPE_INT | TYPE_UINT | TYPE_UNKNOWN | TYPE_BOOL if is_slot(proto, addr, *size) => false,
        _ => return None,
    };
    let stated = data.kuna_protoorder_types(fc.get_entry_address()).and_then(|s| {
        let (_, _, t) = s.inputs.iter().find(|(a, n, _)| a == addr && n == size)?;
        let fits = match t.get_metatype() {
            type_metatype::TYPE_PTR => !pointer,
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT => pointer,
            _ => false,
        };
        fits.then(|| Rc::clone(t))
    });
    stated.or_else(|| match pointer {
        true => data.get_arch().types()?.get_base(*size, type_metatype::TYPE_UINT).ok(),
        false => void_pointer(data, *size),
    })
}

/// Is `[addr, addr+size)` a positional register of `proto` that holds a value
/// as wide as a DATA pointer, but never a pointer?
fn takes_number(proto: &FuncProto, addr: &Address, size: int4) -> bool {
    slots(proto).any(|(_, e)| e.get_size() == size)
        && proto.model().input().get_entry().iter().any(|e| {
            e.get_type() != type_class::TYPECLASS_PTR && e.get_size() == size && e.get_join_record().is_none() && storage(e) == *addr
        })
}

fn results(proto: &FuncProto) -> Option<&[ParamEntry]> {
    let list = proto.has_model().then(|| proto.model().output_list()).flatten()?;
    list.is_positional().then(|| list.get_entry())
}

/// `void *`, for a result in a positional register that returns only DATA pointers,
/// where the callee was recovered returning in that register, or the call is indirect. It is declared to
/// return a pointer, so a caller that also computes with the value, or merges it
/// with a number, holds a pointer and converts it at those uses.
pub(crate) fn call_result(data: &Funcdata, op: OpId, fc: &FuncCallSpecs) -> Option<Rc<Datatype>> {
    if !returns_pointer(data, op, fc) {
        return None;
    }
    void_pointer(data, data.vbank().get(data.obank().get(op)?.get_out()?)?.get_size())
}

/// Does the call `op` take a result from the pointer register that its callee returns
/// in? What a callee that returns elsewhere, or nothing, leaves there is no result. A
/// call of the function itself returns what this decompile found, which no record has yet.
/// An indirect call has no callee to ask: a result recovered in that register is one.
pub(crate) fn returns_pointer(data: &Funcdata, op: OpId, fc: &FuncCallSpecs) -> bool {
    let Some(entries) = results(fc.proto()) else { return false };
    let Some(out) = data.obank().get(op).and_then(|o| o.get_out()).and_then(|v| data.vbank().get(v)) else {
        return false;
    };
    if data.obank().get(op).is_some_and(|o| o.code() == kuna_num::opcodes::OpCode::CPUI_CALLIND) {
        return takes_pointer(entries, out.get_addr(), out.get_size());
    }
    let entry = fc.get_entry_address();
    if let Some(own) = data.kuna_result_entry.filter(|_| entry == data.get_address()) {
        return entries.get(own).is_some_and(|e| {
            e.get_type() == type_class::TYPECLASS_PTR && e.get_size() == out.get_size() && storage(e) == *out.get_addr()
        });
    }
    let Some(k) = entry.get_space().map(|s| (s.get_index(), entry.get_offset())) else { return false };
    data.kuna_callee_returns(k) == Some(crate::kuna_voidret::Returns::Other)
        && data.kuna_callee_return_storage(k).is_some_and(|(a, n)| a == out.get_addr() && *n == out.get_size())
        && takes_pointer(entries, out.get_addr(), out.get_size())
}

/// Is `[addr, addr+size)` a result register that `model` keeps for DATA pointers?
pub(crate) fn is_pointer_result(model: &ProtoModel, addr: &Address, size: int4) -> bool {
    model.output_list().filter(|list| list.is_positional()).is_some_and(|list| takes_pointer(list.get_entry(), addr, size))
}

fn takes_pointer(entries: &[ParamEntry], addr: &Address, size: int4) -> bool {
    entries.iter().any(|e| e.get_type() == type_class::TYPECLASS_PTR && e.get_size() == size && storage(e) == *addr)
}

/// The register the return rules chose. A later copy can replace it by a
/// different register, an internal temporary or a literal of the same value.
pub(crate) fn result_entry(proto: &FuncProto, active: &ParamActive) -> Option<usize> {
    let entries = results(proto)?;
    let count = active.get_num_trials();
    if count == 0 || count > 1 && active.get_trial(1).is_used() {
        return None;
    }
    let trial = active.get_trial(0);
    let index = trial.get_entry()?;
    (trial.is_used() && storage(entries.get(index)?) == *trial.get_address()).then_some(index)
}

/// The register and C type for a result of DATA pointer width. The compiler
/// assigns a code pointer the size of a long, outside this class.
pub(crate) fn result(data: &Funcdata, ty: &Rc<Datatype>) -> Option<(Address, Rc<Datatype>)> {
    let index = data.kuna_result_entry?;
    let entries = results(data.get_func_proto())?;
    let size = ty.get_size();
    if !entries.iter().any(|e| e.get_type() == type_class::TYPECLASS_PTR && e.get_size() == size) {
        return None;
    }
    let entry = entries.get(index)?;
    let pointer = entry.get_type() == type_class::TYPECLASS_PTR;
    let ty = match (pointer, ty.get_metatype()) {
        (true, type_metatype::TYPE_PTR) => Rc::clone(ty),
        (true, _) => void_pointer(data, size)?,
        (false, type_metatype::TYPE_PTR) => data.get_arch().types()?.get_base(size, type_metatype::TYPE_UINT).ok()?,
        _ => Rc::clone(ty),
    };
    Some((storage(entry), ty))
}
