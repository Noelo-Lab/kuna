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
//! The callee's body says the list does not end there: it reads a register behind the
//! unset one, whose slot is therefore a parameter it ignores ([`keeps_place`]). The trial
//! is scored inactive, a hole the arguments behind it fill, and marked, so
//! `forceInactiveChain` does not count it as a link of a chain. When it becomes an
//! argument the call passes a fresh value that nothing defines ([`value`]), which prints
//! as a local with no assignment. What the register held is not passed: the earlier call
//! may have overwritten it, and reading it would give the caller a parameter for the path
//! that makes no call.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class::TYPECLASS_GENERAL;
use crate::fspec::{Containment, FuncCallSpecs, ParamEntry};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_hiddenretarg::hidden_return_slot;
use crate::p4_calls::kuna_passthrough::{callee_never_reads, interposable};

/// Is trial `i` of call spec `idx`, whose value is no realistic argument, in a slot the
/// callee ignores in front of one it reads?
///
/// The callee has to be proven never to read the register ([`callee_never_reads`]), and
/// its finished walk to show no read of another register of the slot: a Windows x64
/// callee that takes its first argument in `xmm0` never reads `rcx`. Of a shared slot
/// only the general register is kept. A VFP slot is left to `armfloatargs`, which passes a
/// zero there.
pub fn keeps_place(data: &Funcdata, idx: int4, i: int4) -> bool {
    let call = data.get_call_specs(idx);
    let t = call.active_input().get_trial(i);
    let (addr, size) = (t.get_address(), t.get_size());
    if call.is_input_locked()
        || call.is_dotdotdot()
        || !call.proto().has_model()
        || call.get_entry_address().is_invalid()
        || hidden_return_slot(call, addr, size)
        || crate::kuna_armfloatargs::unread_slot(data, call, addr, size)
    {
        return false;
    }
    let Some(walk) = data.kuna_callee_entry_dead(call.get_entry_address()) else { return false };
    let Some(list) = call.proto().model().input_opt() else { return false };
    let registers = || list.get_entry().iter().filter(|e| e.is_exclusion() && e.get_space().get_name() == "register");
    let Some(slot) = registers().find(|e| e.justified_contain(addr, size) >= 0) else { return false };
    if slot.is_grouped() && slot.get_type() != TYPECLASS_GENERAL {
        return false;
    }
    let reads = |e: &ParamEntry| {
        walk.reads_low_byte(&Address::new(Rc::clone(e.get_space()), e.get_base()), e.get_size(), true, true)
    };
    registers().any(|e| {
        e.get_group() > slot.get_group() && (e.get_type() == slot.get_type() || (e.is_grouped() && slot.is_grouped())) && reads(e)
    }) && !registers().any(|e| e.group_overlap(slot) && reads(e))
        && ignores(data, call, addr, size)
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
pub fn holds_nothing(data: &Funcdata, call: &FuncCallSpecs, i: int4) -> bool {
    let trials = call.active_input();
    let t = trials.get_trial(i);
    t.is_unset()
        || t.is_unref()
            && t.get_address().get_space().is_some_and(|s| s.get_name() == "register")
            && (0..trials.get_num_trials()).any(|k| trials.get_trial(k).is_unset())
            && ignores(data, call, t.get_address(), t.get_size())
}

/// A value of `size` bytes that nothing defines, for `call` at `op` to pass in the
/// register at `addr`: an `INDIRECT` creation in front of the call, the form of a
/// register an earlier call destroyed.
///
/// It lies in the register, whose name it prints with, except where the call may return a
/// value there (AArch64 `x0`, Windows x64 `xmm0`): the call's own result is a creation in
/// front of it too, and one of the two would be taken for the other.
pub fn value(data: &mut Funcdata, call: &FuncCallSpecs, op: OpId, addr: &Address, size: int4) -> Option<VarnodeId> {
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
