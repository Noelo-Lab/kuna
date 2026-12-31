//! (kuna) Which register of a shared argument slot holds the argument.
//!
//! Windows x64 passes its first argument in `rcx` or in `xmm0`, by its type, and
//! the MIPS 64-bit conventions pair `$4` with `$f12` the same way. The model
//! states such a slot as one group of two registers, and a call takes one of
//! them. Upstream's `ParamListStandard::forceExclusionGroup` chooses by what the
//! caller does with each value: an active trial over an inactive one, and of
//! two inactive ones the value the caller computed over one it was itself
//! entered with (`markBestInactive`). A 16-byte structure copy leaves its last
//! bytes in `xmm0`, so
//!
//! ```text
//!   void struct_copy(Obj *o, Quad *q) { o->q = *q; notify(o, 3); }
//!
//!     movups xmm0,[rdx]
//!     movups [rcx+20h],xmm0
//!     mov    edx,3
//!     call   notify
//! ```
//!
//! printed `notify(v1,3)` with `v1 = *a1`, though nothing writes `rcx`.
//!
//! The callee settles the choice: a slot holds one parameter, so where its body
//! reads exactly one of the two registers before writing it, the value in the other
//! is no argument, however live it looks in the caller.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use crate::dtype::type_class;
use crate::fspec::{FuncCallSpecs, ParamEntry};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_passthrough::touched;

/// The shared slots of `call`'s model: the general register and the float one of each.
fn slots(call: &FuncCallSpecs) -> Vec<(&ParamEntry, &ParamEntry)> {
    let Some(entries) = call.proto().model().input_opt().map(|list| list.get_entry()) else { return Vec::new() };
    let float_of = |general: &ParamEntry| {
        entries.iter().find(|e| {
            e.get_type() == type_class::TYPECLASS_FLOAT && e.is_grouped() && e.get_all_groups() == general.get_all_groups()
        })
    };
    entries.iter().filter(|e| e.get_type() == type_class::TYPECLASS_GENERAL).filter_map(|e| Some((e, float_of(e)?))).collect()
}

/// The entry of the direct callee of `call`, where its body can say which register of a shared
/// slot it takes: an unlocked prototype, not known to be variadic.
fn asked(data: &Funcdata, call: &FuncCallSpecs) -> Option<Address> {
    let entry = call.get_entry_address();
    let open = !call.is_input_locked() && !call.is_dotdotdot() && call.proto().has_model();
    (open && !entry.is_invalid() && data.kuna_protoorder_variadic(entry).is_none()).then(|| entry.clone())
}

/// The general registers of shared slots that call spec `idx` passes on untouched while the
/// calling function has written the float register beside them, each as wide as the callee
/// reads it.
///
/// `passthrough` claims a trial for the registers a callee is known to take, and a callee that
/// reads every argument register makes no such claim: MSVC's `ImageDrawLineV(dst, start, end,
/// color)` computes in `xmm0` and calls `ImageDrawLine(dst, x0, y0, x1, y1, color)` with its
/// own `rcx`.
pub fn untouched(data: &Funcdata, idx: int4) -> Vec<(Address, int4)> {
    let call = data.get_call_specs(idx);
    let Some(entry) = asked(data, call) else { return Vec::new() };
    let saved = saved_tail(data, call, &entry);
    let storage = |e: &ParamEntry| (Address::new(Rc::clone(e.get_space()), e.get_base()), e.get_size());
    slots(call)
        .into_iter()
        .map(|(general, float)| (storage(general), storage(float)))
        .filter(|((a, s), (fa, fs))| {
            !saved.contains(a)
                && call.active_input().which_trial(a, *s) < 0
                && touched(data, fa, *fs)
                && takes(data, &entry, a, *s)
                && !takes(data, &entry, fa, *fs)
        })
        .map(|((a, s), _)| {
            let width = data.kuna_callee_entry_dead(&entry).and_then(|walk| walk.live_input_width(&a, s)).unwrap_or(s);
            (a, width)
        })
        .filter(|(a, width)| data.get_func_proto().possible_input_param(a, *width))
        .collect()
}

/// Before `fillinMap` chooses one trial of each shared slot of `call`, mark no-use the trial in
/// the register the callee does not read, where it reads the other one and the call still has a
/// trial there. A slot an active trial filled stays filled: the other trial is active in its
/// place, so `forceInactiveChain` counts the slots behind it as before. So is a float trial
/// whose value the caller wrote and was refused for using again, which `calleereadarg` answers
/// for the general registers alone, if the callee's list has it ([`states`]).
///
/// Nothing is marked for a locked or variadic prototype, a slot the callee may save for its
/// `va_list` ([`saved_tail`]), or one of which the body reads both registers or neither. A read
/// that only stores the register answers where no other does.
pub fn settle(call: &mut FuncCallSpecs, data: &Funcdata) {
    let Some(entry) = asked(data, call) else { return };
    let saved = saved_tail(data, call, &entry);
    let mut choices: Vec<(int4, int4, bool)> = Vec::new();
    for (general, float) in slots(call) {
        if saved.iter().any(|a| general.justified_contain(a, 1) >= 0) {
            continue;
        }
        let trials = call.active_input();
        let trial = |e: &ParamEntry| {
            (0..trials.get_num_trials()).find(|&i| {
                let t = trials.get_trial(i);
                !t.is_definitely_not_used() && e.justified_contain(t.get_address(), t.get_size()) >= 0
            })
        };
        let (Some(g), Some(f)) = (trial(general), trial(float)) else { continue };
        let by = |reads: &dyn Fn(&Address, int4) -> bool| {
            let of = |i: int4| reads(trials.get_trial(i).get_address(), trials.get_trial(i).get_size());
            match (of(g), of(f)) {
                (true, false) => Some((f, g, false)),
                (false, true) => Some((g, f, true)),
                _ => None,
            }
        };
        let stores = |a: &Address, s: int4| {
            data.kuna_callee_entry_dead(&entry).is_some_and(|walk| walk.reads_low_byte(a, s, true, true))
        };
        let choice = by(&|a, s| takes(data, &entry, a, s)).or_else(|| by(&stores));
        choices.extend(choice.map(|(unread, read, is_float)| {
            let t = trials.get_trial(read);
            (unread, read, is_float && states(data, &entry, t.get_address(), t.get_size()))
        }));
    }
    let settled = !choices.is_empty();
    for (unread, read, sure) in choices {
        let active = call.get_active_input();
        let t = active.get_trial(read);
        let written = t.has_ancestor_realistic() || t.has_ancestor_solid();
        if (sure && written) || active.get_trial(unread).is_active() {
            active.get_trial_mut(read).mark_active();
        }
        active.get_trial_mut(unread).mark_no_use();
    }
    if settled && saved.is_empty() && states_stack_arguments(data, call, &entry) {
        call.get_active_input().confirm_forwarded_stack();
    }
}

/// Does the recovered list of a callee that saves no register for a `va_list` hold every stack
/// argument `call` has an active trial for, and is there one?
///
/// `forceInactiveChain` ends the list at a run of forwarded registers unless the caller is seen
/// storing its first stack argument, and it does not see a store of a register:
/// `noise_seed(x, y, z, wx, wy, wz, seed)` hands on its first four arguments and copies the
/// last three through `eax`, `ecx` and `dl`.
fn states_stack_arguments(data: &Funcdata, call: &FuncCallSpecs, entry: &Address) -> bool {
    let Some(stated) = data.kuna_protoorder_types(entry) else { return false };
    let trials = call.active_input();
    let mut stacked = (0..trials.get_num_trials())
        .map(|i| trials.get_trial(i))
        .filter(|t| t.is_active() && t.get_address().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE))
        .peekable();
    stacked.peek().is_some() && stacked.all(|t| stated.inputs.iter().any(|(a, _, _)| a == t.get_address()))
}

/// The general argument registers the callee of `call` at `entry` may save for a `va_list`: the
/// run its body stores on entry, up to the last one. A caller passes a variadic `double` in
/// both registers of such a slot, and the callee's body reads neither. A callee that spills its
/// last parameter and moves the one before it (`mov [rsp+30h],r9; mov rsi,r8`) saves the last
/// alone. Empty for a callee whose recovered list is a sound claim of arity.
fn saved_tail(data: &Funcdata, call: &FuncCallSpecs, entry: &Address) -> Vec<Address> {
    if data.kuna_protoorder_types(entry).is_some_and(|s| s.arity_sound) {
        return Vec::new();
    }
    let Some(walk) = data.kuna_callee_entry_dead(entry) else { return Vec::new() };
    let registers = crate::p4_calls::kuna_passthrough::general_arg_registers(call.proto().model());
    registers.into_iter().rev().take_while(|(a, s)| walk.saves_low_byte(a, *s)).map(|(a, _)| a).collect()
}

/// Does the callee at `entry` compute with `[addr, addr+size)` as it was entered with, or hand
/// it to a callee of its own that does?
fn computes(data: &Funcdata, entry: &Address, addr: &Address, size: int4) -> bool {
    crate::kuna_entryreads::body_reads(data, entry, addr, size, true)
        || crate::kuna_entryreads::overlaps(&crate::kuna_entryreads::callee_passes(data, entry), addr, size)
}

/// [`computes`], or a read on a path a walk had decoded when it gave up.
fn takes(data: &Funcdata, entry: &Address, addr: &Address, size: int4) -> bool {
    computes(data, entry, addr, size)
        || data
            .kuna_callee_entry_dead(entry)
            .is_some_and(|walk| !walk.is_complete() && walk.prefix_reads_low_byte(addr, size))
}

/// Does the recovered list of the callee at `entry` hold `[addr, addr+size)`, or its body compute
/// with it where it stated none? A body that reads a register its list lacks (MSVC's `powf`
/// shuffles an unset `xmm2`) takes no argument there.
fn states(data: &Funcdata, entry: &Address, addr: &Address, size: int4) -> bool {
    match data.kuna_protoorder_types(entry) {
        Some(stated) => {
            let list: Vec<(Address, int4)> = stated.inputs.iter().map(|(a, s, _)| (a.clone(), *s)).collect();
            crate::kuna_entryreads::overlaps(&list, addr, size)
        }
        None => computes(data, entry, addr, size),
    }
}
