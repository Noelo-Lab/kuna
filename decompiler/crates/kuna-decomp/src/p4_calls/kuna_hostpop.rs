//! (kuna) In Ghidra mode a callee's `extrapop` on the wire is a fallback, not
//! a fact.
//!
//! Java sends each function's stack purge plus the model's return-address
//! shift. Ghidra's purge analysis reads the first `ret` it reaches (a Delphi
//! `push <continuation>; ret` inside a try/finally reads as `ret 0`), an
//! applied library signature can pad a by-value argument
//! (`SetFilePointerEx` pops 20, the signature 24), and a callee whose purge
//! is unknown is sent its model's fixed pop (`__cdecl`'s 4).
//!
//! So kuna checks the host's pop twice before it takes it:
//!
//! * Against the callee: where [`crate::p4_calls::kuna_calleepurge`] proves
//!   the callee's pop or reads the same `ret N` on every return it reaches,
//!   that pop wins, exact where every pop in the caller is settled and
//!   otherwise the call's first guess ([`settle_all`]). Where the callee's
//!   walk reaches a `ret` after the callee pushed an address in its own code,
//!   or the callee moves its caller's stack, the host read its purge off such
//!   a `ret`: the call keeps the pop its prototype had without the host's, or
//!   else the one its parameter list implies.
//! * Against the caller: otherwise the pop is the stack solver's first guess
//!   for the call, tried before any guess read off the caller's pushes, and an
//!   exact equation of the caller's own stack (two paths that meet, a loop
//!   that comes back) overrules it.

use kuna_base::types::int4;

use crate::fspec::{FuncCallSpecs, EXTRAPOP_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleepurge::PopEvidence;

/// Settle every call's host pop in `data` ([`settle`]). A pop the callee's
/// returns confirm is exact only where every pop in the function is then
/// settled ([`crate::p4_calls::kuna_calleepurge::every_pop_settled`]), as
/// with a proven pop standalone: next to a guessed call it stays the call's
/// first guess, so the guesses stay coherent with each other.
pub fn settle_all(data: &mut Funcdata) {
    let confirmed: Vec<(int4, int4)> =
        (0..data.num_calls()).filter_map(|i| settle(data.get_call_specs_mut(i)).map(|ep| (i, ep))).collect();
    if confirmed.is_empty() || crate::p4_calls::kuna_calleepurge::every_pop_settled(data) {
        return;
    }
    for (i, ep) in confirmed {
        data.get_call_specs_mut(i).proto_mut().set_host_guess(ep);
    }
}

/// Settle call spec `fc`'s host pop against its callee's own returns: take
/// the pop they confirm ([`confirmed`]), and return it.
pub fn settle(fc: &mut FuncCallSpecs) -> Option<int4> {
    if !fc.proto().is_host_pop() || fc.get_model_extra_pop() != EXTRAPOP_UNKNOWN {
        return None;
    }
    // A callee that leaves the caller's stack moved, or reaches a `ret` after
    // pushing an address in its own code (a `ret` that jumps on), with no pop
    // proven: the host read its purge off such a `ret`, so the call keeps the
    // pop it had without the host's, or else its parameter list's.
    if fc.callee_moves_stack() || (fc.callee_continues() && fc.callee_purge().is_none()) {
        fc.proto_mut().drop_host_pop();
        return None;
    }
    let ep = confirmed(fc)?;
    fc.proto_mut().set_extra_pop(ep);
    fc.proto_mut().clear_host_pop();
    Some(ep)
}

/// The pop call spec `fc`'s callee confirms for its host pop: one its walk
/// proves, or the `ret N` every return it reaches takes.
fn confirmed(fc: &FuncCallSpecs) -> Option<int4> {
    PopEvidence::of_declared(fc).extra_pop()
}

/// Is call spec `fc`'s pop the host's and only a guess: unconfirmed
/// ([`settle`]), or confirmed next to a guessed call ([`settle_all`])?
pub fn unconfirmed(fc: &FuncCallSpecs) -> bool {
    fc.proto().is_host_pop()
        && fc.get_model_extra_pop() == EXTRAPOP_UNKNOWN
        && (fc.proto().is_host_guess() || confirmed(fc).is_none())
}

/// The host pop call spec `fc` leaves to the stack solver as a guess, if any.
pub fn guess(fc: &FuncCallSpecs) -> Option<int4> {
    unconfirmed(fc).then(|| fc.get_extra_pop())
}
