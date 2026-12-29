//! (kuna) The named registers a variadic function hands on.
//!
//! `int message(int *out, const char *text, ...)` starts a `va_list` and calls
//! `format(out, text, values)`: `rdi` and `rsi` are still its own parameters, and no
//! instruction names them. Heritage offers the call no trial for such a register, and
//! [`crate::p4_calls::kuna_passthrough`] stays away from a variadic function, whose save
//! prologue reads the unnamed ones too. So the call printed as `format()`.
//!
//! The `va_list` says which registers are named: [`crate::p4_calls::kuna_varargsave`] reads
//! the count from the `gp_offset` that `va_start` stores, eight bytes for each. One of
//! them in which the callee's own list states a parameter is that argument, at a call that
//! no other call runs before.

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::context::OpId;
use crate::funcdata::Funcdata;

/// Give each first call of `data` the registers in `named`, the function's own named
/// parameters, that its callee takes.
pub(crate) fn hand_on(data: &mut Funcdata, named: &[Address]) {
    for op in crate::p4_calls::kuna_passthrough::first_calls(data) {
        let Some(idx) = data.get_call_specs_index(op) else { continue };
        let call = data.get_call_specs(idx);
        if call.is_input_locked() || !call.is_input_active() || call.is_dotdotdot() {
            continue;
        }
        let Some(stated) = data.kuna_binding_statement(call.get_entry_address()) else { continue };
        let taken: Vec<(Address, int4)> =
            stated.inputs.iter().filter(|(at, _, _)| named.contains(at)).map(|(at, size, _)| (at.clone(), *size)).collect();
        for (at, size) in taken {
            if !pass_own(data, idx, op, &at, size) {
                break;
            }
        }
    }
}

/// Make the function's own incoming register `[at, at + size)` an argument of the call `op`,
/// whose specs are at `idx`. `false` where the call may be reached with another value in it.
fn pass_own(data: &mut Funcdata, idx: int4, op: OpId, at: &Address, size: int4) -> bool {
    let active = data.get_call_specs(idx).active_input();
    let standing = (0..active.get_num_trials()).find(|&i| active.get_trial(i).get_address() == at);
    if let Some(i) = standing {
        let trial = active.get_trial(i);
        let vn = data.obank().get(op).and_then(|o| o.get_in(trial.get_slot()));
        if trial.get_size() < size || !vn.and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_input()) {
            return false;
        }
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).mark_active();
        return true;
    }
    if crate::p4_calls::kuna_passthrough::touched(data, at, size) {
        return false;
    }
    let slot = data.obank().get(op).map_or(0, |o| o.num_input());
    let vn = data.new_varnode(size, at, None);
    let vn = data.set_input_varnode(vn).unwrap_or(vn);
    if data.op_insert_input(op, vn, slot).is_err() {
        return false;
    }
    let trials = data.get_call_specs_mut(idx).get_active_input();
    trials.register_trial(at, size);
    let trial = trials.get_trial_mut(trials.get_num_trials() - 1);
    trial.set_slot(slot);
    trial.mark_active();
    true
}
