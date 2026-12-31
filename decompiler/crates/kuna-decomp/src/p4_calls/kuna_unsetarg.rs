//! (kuna) Keep the place of an argument register the caller leaves unset and the callee
//! never reads.
//!
//! A compiler that sees a callee ignore a parameter need not load it:
//!
//! ```text
//!     cmp  dword ptr [flag],0
//!     je   join
//!     lea  rcx,[buf]
//!     call touch
//!   join:
//!     lea  r9,[buf]          ; mix(?, 16, buf + 16, buf)
//!     lea  r8,[buf+16]
//!     mov  edx,10h
//!     call mix               ; reads edx, r8 and r9 only
//! ```
//!
//! `AncestorRealistic` finds that what `rcx` holds went through the earlier call, which
//! may have overwritten it, so its trial is no argument; and
//! `ParamListStandard::forceNoUse` then takes the first unfilled slot for the end of the
//! list, so the call printed `mix()`.
//!
//! The callee's body says the list does not end there: it uses a register behind the
//! unset one, whose slot is therefore a parameter it ignores ([`keeps_place`]). Only a
//! value the callee demonstrably uses says so ([`uses`]): gcc's `push rdx` that aligns
//! the stack in front of `__assert_fail`, a variadic's register save or a spill reads
//! the register too, of a callee that takes one parameter. The trial
//! is scored inactive, a hole the arguments behind it fill, and marked, so
//! `forceInactiveChain` does not count it as a link of a chain. When it becomes an
//! argument the call passes a fresh value that nothing defines ([`value`]), which prints
//! as a local with no assignment. What the register held is not passed: the earlier call
//! may have overwritten it, and reading it would give the caller a parameter for the path
//! that makes no call.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class::TYPECLASS_GENERAL;
use crate::dtype::Datatype;
use crate::fspec::{Containment, FuncCallSpecs, ParamActive, ParamEntry, ParamTrial};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleedeadarg::{is_leftover_call_result, CalleeEntryDead};
use crate::p4_calls::kuna_entryreads::overlaps;
use crate::p4_calls::kuna_hiddenretarg::hidden_return_slot;
use crate::p4_calls::kuna_passthrough::{callee_never_reads, interposable};

/// Is trial `i` of call spec `idx`, whose value is no realistic argument, in a slot the
/// callee ignores in front of one it uses?
///
/// The callee has to be proven never to read the register ([`callee_never_reads`]), and
/// its finished walk to show no read of another register of the slot: a Windows x64
/// callee that takes its first argument in `xmm0` never reads `rcx`. Of a shared slot
/// the general register is kept, and the other only where the call has no trial for that
/// one ([`keep_shared`]). A VFP slot is left to `armfloatargs`, which passes a zero there.
pub fn keeps_place(data: &Funcdata, idx: int4, i: int4) -> bool {
    let call = data.get_call_specs(idx);
    let t = call.active_input().get_trial(i);
    slot(call, t.get_address(), t.get_size()).is_some_and(|e| !shares(e)) && keeps(data, call, t.get_address(), t.get_size())
}

/// Keep the place of a Windows x64 slot the caller leaves unset where the call's only
/// trial for it is the vector register and holds no argument: an earlier call returned
/// its result in `xmm0`, and nothing in the caller names `rcx`.
pub fn keep_shared(data: &mut Funcdata, idx: int4) {
    let call = data.get_call_specs(idx);
    let trials = call.active_input();
    let kept: Vec<int4> = (0..trials.get_num_trials())
        .filter(|&i| {
            let t = trials.get_trial(i);
            let Some(own) = slot(call, t.get_address(), t.get_size()).filter(|e| t.is_definitely_not_used() && shares(e)) else {
                return false;
            };
            let other = |k: int4| {
                let o = trials.get_trial(k);
                k != i && slot(call, o.get_address(), o.get_size()).is_some_and(|e| e.group_overlap(own))
            };
            !(0..trials.get_num_trials()).any(other) && keeps(data, call, t.get_address(), t.get_size())
        })
        .collect();
    for i in kept {
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).set_unset();
    }
}

/// Of the sorted trials `start..stop`, after `forceNoUse` has ended the list, give up the
/// place of each one behind which the call fills no slot: it is no argument, as if the
/// callee had said nothing, and what recovers the arguments of a call that has none
/// (`passthrough`) reads it so.
pub fn release_unfollowed(active: &mut ParamActive, start: int4, stop: int4) {
    for i in (start..stop).rev().take_while(|&i| !active.get_trial(i).is_active()).collect::<Vec<_>>() {
        if active.get_trial(i).is_unset() {
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// The register entry of `call`'s model that holds `[addr, addr+size)`.
fn slot<'a>(call: &'a FuncCallSpecs, addr: &Address, size: int4) -> Option<&'a ParamEntry> {
    if !call.proto().has_model() {
        return None;
    }
    registers(call).find(|e| e.justified_contain(addr, size) >= 0)
}

fn registers(call: &FuncCallSpecs) -> impl Iterator<Item = &ParamEntry> {
    let entries = call.proto().model().input_opt().map_or(&[][..], |list| list.get_entry());
    entries.iter().filter(|e| e.is_exclusion() && e.get_space().get_name() == "register")
}

/// Is `e` the vector register of a slot it shares with a general one?
fn shares(e: &ParamEntry) -> bool {
    e.is_grouped() && e.get_type() != TYPECLASS_GENERAL
}

fn start(e: &ParamEntry) -> Address {
    Address::new(Rc::clone(e.get_space()), e.get_base())
}

/// Is the slot of `[addr, addr+size)` one the callee of `call` ignores, in front of one
/// it uses?
fn keeps(data: &Funcdata, call: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    if call.is_input_locked()
        || call.is_dotdotdot()
        || call.get_entry_address().is_invalid()
        || hidden_return_slot(call, addr, size)
        || crate::kuna_armfloatargs::unread_slot(data, call, addr, size)
    {
        return false;
    }
    let Some(walk) = data.kuna_callee_entry_dead(call.get_entry_address()) else { return false };
    let Some(own) = slot(call, addr, size) else { return false };
    let touches = |e: &ParamEntry| walk.reads_low_byte(&start(e), e.get_size(), true, true);
    let behind = |e: &ParamEntry| {
        e.get_group() > own.get_group() && (e.get_type() == own.get_type() || (e.is_grouped() && own.is_grouped()))
    };
    registers(call).any(|e| behind(e) && uses(data, call, walk, &start(e), e.get_size()))
        && !registers(call).any(|e| e.group_overlap(own) && touches(e))
        && ignores(data, call, addr, size)
}

/// Does the callee of `call` demonstrably use the value it is handed in
/// `[addr, addr+size)`?
///
/// Its body reads the register before writing it, and not only to push it. A callee that
/// stated its list then computes with a parameter of that list once decompiled
/// ([`crate::p4_calls::kuna_protoorder::RecoveredTypes::used`]), which a clang -O0 body that
/// first spills it does. For one that stated none, or only the named parameters of a variadic
/// list, the body itself has to, and store the value nowhere, as a variadic's register save does.
fn uses(data: &Funcdata, call: &FuncCallSpecs, walk: &CalleeEntryDead, addr: &Address, size: int4) -> bool {
    let entry = call.get_entry_address();
    let lists = |inputs: &[(Address, int4, Rc<Datatype>)]| inputs.iter().any(|(a, n, _)| overlaps(&[(a.clone(), *n)], addr, size));
    if let Some(stated) = data.kuna_protoorder_types(entry).filter(|s| s.live.is_some()) {
        return (walk.uses_low_byte(addr, size) || walk.saves_low_byte(addr, size))
            && lists(&stated.inputs)
            && overlaps(&stated.used, addr, size);
    }
    let named = match (data.kuna_protoorder_types(entry), data.kuna_protoorder_variadic(entry)) {
        (Some(stated), _) => lists(&stated.inputs),
        (None, Some(named)) => lists(&named.params),
        (None, None) => true,
    };
    named && walk.uses_low_byte(addr, size) && !walk.saves_low_byte(addr, size)
}

/// Does the callee of `call` never read `[addr, addr+size)`, not counting an instruction
/// that zeroes it from itself (`xor ecx,ecx`)?
fn ignores(data: &Funcdata, call: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let entry = call.get_entry_address();
    callee_never_reads(data, call, addr, size)
        || !interposable(data, call)
            && !data.kuna_protoorder_types(entry).is_some_and(|s| s.cut_short)
            && data
                .kuna_callee_entry_dead(entry)
                .filter(|walk| walk.answers())
                .and_then(|walk| walk.never_takes_but_handed_bound(addr, size, &|_| None))
                .is_some_and(|targets| targets.is_empty())
}

/// Does argument trial `i` of `call` hold no value: a slot [`keeps_place`] kept, or, in a
/// call that has one, a register the calling function never touches and the callee
/// ignores as well? Read as what the function was entered with, that register would be a
/// parameter the function has for nothing else.
///
/// Nor does `xmm0` with an earlier call's result or a value the caller has another use for,
/// for a Windows x64 callee that reads neither register of the slot, if the caller left
/// another slot unset too: a list that reaches past that slot only for what the callee reads
/// says nothing of this one.
pub fn holds_nothing(data: &Funcdata, call: &FuncCallSpecs, i: int4) -> bool {
    let trials = call.active_input();
    let t = trials.get_trial(i);
    if t.is_unset() {
        return true;
    }
    let (addr, size) = (t.get_address(), t.get_size());
    let mut unset = (0..trials.get_num_trials()).map(|k| trials.get_trial(k)).filter(|o| o.is_unset());
    if t.is_unref() {
        return addr.get_space().is_some_and(|s| s.get_name() == "register")
            && unset.next().is_some()
            && ignores(data, call, addr, size);
    }
    let Some(own) = slot(call, addr, size).filter(|e| shares(e)) else { return false };
    let elsewhere = |o: &ParamTrial| slot(call, o.get_address(), o.get_size()).is_some_and(|e| !e.group_overlap(own));
    let held = || data.obank().get(call.get_op())?.get_in(t.get_slot());
    unset.any(elsewhere)
        && held().is_some_and(|vn| is_leftover_call_result(data, vn, 0) || used_elsewhere(data, call, vn))
        && registers(call).filter(|e| e.group_overlap(own)).all(|e| ignores(data, call, &start(e), e.get_size()))
}

/// Does an op other than `call`, or the merge of a path past it, read `vn`?
fn used_elsewhere(data: &Funcdata, call: &FuncCallSpecs, vn: VarnodeId) -> bool {
    let reads = |id: OpId| {
        data.obank().get(id).is_some_and(|op| !op.is_dead() && !matches!(op.code(), OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL))
    };
    data.vbank().get(vn).is_some_and(|v| v.descend_iter().any(|id| id != call.get_op() && reads(id)))
}

/// A value of `size` bytes that nothing defines, for `call` at `op` to pass in the
/// register at `addr`: an `INDIRECT` creation in front of the call, the form of a
/// register an earlier call destroyed.
///
/// A slot the general and the vector registers share gets the general one. The value
/// lies in the register, whose name it prints with, except where the call may return a
/// value there (AArch64 `x0`): the call's own result is a creation in front of it too,
/// and one of the two would be taken for the other.
pub fn value(data: &mut Funcdata, call: &FuncCallSpecs, op: OpId, addr: &Address, size: int4) -> Option<VarnodeId> {
    let general = |own: &ParamEntry| registers(call).find(|e| !shares(e) && e.group_overlap(own)).map(start);
    let addr = &slot(call, addr, size).filter(|e| shares(e)).and_then(general).unwrap_or_else(|| addr.clone());
    let returned = call.proto().characterize_as_output(addr, size) != Containment::NoContainment;
    let at = if returned { data.new_unique(size, None) } else { return created(data, op, addr, size) };
    let temp = data.vbank().get(at)?.get_addr().clone();
    data.delete_varnode(at).ok()?;
    created(data, op, &temp, size)
}

fn created(data: &mut Funcdata, op: OpId, addr: &Address, size: int4) -> Option<VarnodeId> {
    let indirect = data.new_indirect_creation(op, addr, size, false);
    data.obank().get(indirect)?.get_out()
}

#[cfg(test)]
mod tests;
