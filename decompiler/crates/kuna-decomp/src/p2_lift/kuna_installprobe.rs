//! (kuna `loweredswitch auto`) Decide a bit-test switch's install before
//! restarting the function for it.
//!
//! Detection records a bit-test switch ([`kuna_bitswitch`](crate::p2_lift::kuna_bitswitch))
//! on the simplified graph and restarts the function, so that the install can
//! rewire the raw p-code before heritage. When the install declines, the
//! restarted pass computes what the first pass already had, and the restart
//! doubled the function's cost.
//!
//! The install's raw value check reads every call of the raw p-code, and takes
//! a call the detection graph no longer has as one that may read every
//! parameter register. Such a call exists when simplification dropped one, and
//! then the register holding the shift amount typically reaches it (gnulib's
//! `__strftime_internal`, behind every `date`, `ls` and `tar`). For a pass that
//! dropped a call, records the function's only switch and requests no restart
//! for any other reason, the driver lifts the function again on the side, runs
//! the pass up to the install and installs the record there ([`declines`]).
//! When that install declines, the function keeps the pass it has; otherwise it
//! restarts as before.
//!
//! The pass's part of this is two flag bits of the function and the records
//! offered beside it in a thread-local, so `Funcdata` keeps its size: its
//! by-value moves sit at a `memcpy` size threshold.

use std::cell::RefCell;

use kuna_base::error::KunaResult;

use crate::action::{breakflags, ActionContext};
use crate::architecture::Architecture;
use crate::funcdata::Funcdata;
use crate::p2_lift::kuna_loweredswitch::{install_records, key_for_func, KunaLoweredSwitchRecord, KunaLsKey};

thread_local! {
    /// The records detection last restarted a function for, by function.
    static OFFERED: RefCell<Option<(KunaLsKey, Vec<KunaLoweredSwitchRecord>)>> = const { RefCell::new(None) };
}

/// Offer `recs` for a probe right after detection requested the restart for
/// them, when no restart was pending before: a lone bit-test record on a pass
/// that dropped a call. A later restart request disarms it.
pub(crate) fn offer(fd: &mut Funcdata, recs: &[KunaLoweredSwitchRecord]) {
    if fd.kuna_dropped_call() && recs.len() == 1 && recs[0].bits {
        fd.kuna_arm_install_probe();
        OFFERED.with(|o| *o.borrow_mut() = Some((key_for_func(fd), recs.to_vec())));
    }
}

/// The records offered for `fd`, when nothing requested a restart since.
pub(crate) fn take_sole(fd: &mut Funcdata) -> Option<Vec<KunaLoweredSwitchRecord>> {
    let armed = fd.kuna_take_install_probe();
    match OFFERED.with(|o| o.borrow_mut().take()) {
        Some((key, recs)) if armed && key == key_for_func(fd) => Some(recs),
        _ => None,
    }
}

/// True when installing `recs` on a fresh lift of `fd`'s function, at the slot
/// the restarted pass would install them, installs none of them.
///
/// The lift is built as the restart builds it: on `fd`'s override (lent for the
/// lift and handed back), with its prototype cleared as `Funcdata::clear` clears
/// it, the same seeds, and the decompile root run up to a start break on the
/// install. It runs as a nested drive, so it publishes nothing. A lift that
/// fails fails as the restart's would, with the override lost to `fd`, so the
/// error is the function's; one that does not reach the install decides nothing.
pub(crate) fn declines(
    arch: &mut Architecture,
    fd: &mut Funcdata,
    mut recs: Vec<KunaLoweredSwitchRecord>,
    seeded_store: bool,
) -> KunaResult<bool> {
    let _scope = arch.kuna_drive_scope();
    let mut shell = arch.new_funcdata(fd.get_name(), fd.get_address().clone(), fd.get_size())?;
    // The restart keeps the values stated for this entry, which a nested handle omits.
    if !fd.get_arch().entry_registers.is_empty() {
        shell.kuna_set_arch(fd.get_arch().clone());
    }
    shell.get_func_proto_mut().copy(fd.get_func_proto());
    shell.clear();
    if !seeded_store {
        shell.get_func_proto_mut().detach_store();
    }
    shell.kuna_set_callee_contract_armed(fd.kuna_callee_contract_armed());
    std::mem::swap(shell.get_override_mut(), fd.get_override_mut());
    let mut lift = crate::decompile_drive::follow_flow_on_fd(arch, shell)?;
    crate::decompile_drive::seed_after_reflow(arch, &mut lift);
    let reached = at_install(arch, &mut lift);
    let declined = reached && install_records(&mut lift, &mut recs) == 0;
    std::mem::swap(lift.get_override_mut(), fd.get_override_mut());
    Ok(declined)
}

/// Run the decompile root on `lift` up to the start of the install; false when
/// it does not stop there.
fn at_install(arch: &mut Architecture, lift: &mut Funcdata) -> bool {
    let Ok(Some(mut root)) = arch.allacts.derive_fresh("decompile") else { return false };
    if !root.set_break_point(breakflags::break_start, "lowerswitchinstall") {
        return false;
    }
    root.reset(lift);
    let mut ctx = ActionContext::new();
    ctx.deadline = arch.kuna_fn_deadline;
    root.perform(lift, &mut ctx) < 0 && ctx.error.is_none() && lift.get_heritage_pass() == 0
}


#[cfg(test)]
#[path = "kuna_installprobe/tests.rs"]
mod tests;
