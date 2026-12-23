//! A register argument found after dead-code removal began takes its real
//! reaching write: the function is decompiled again with dead code in the
//! register space held back until the pass that found the read.
//!
//! Upstream's `bumpDeadcodeDelay` handles a read heritaged after removal ran
//! by installing `delay + 1` for the space and restarting, once: every later
//! bump is suppressed. `ActionActiveParam` can fill an argument hole two passes
//! after the move that fed it died. One example is `xmm0` below an unknown
//! callee's `xmm1`, after copy propagation left `movapd %xmm5,%xmm0` or a
//! call's widened result unread. The one bump does not reach that far, so the
//! read is linked past the removed write to whatever wrote the register
//! before it: the caller's own `xmm0`, or an earlier call's result.
//!
//! Here a late read that is an input of a call, in a register space, raises
//! the installed delay to the pass that found it and restarts. The delay only
//! grows and is capped at [`MAX_DELAY`], so the restarts end.
//!
//! Writes that removal would have taken stay in the IR longer under a raised
//! delay. A range revisited in a later pass is sized by its live pieces
//! ([`live_width`]), so a dead write wider than them does not stop the range
//! from being refined and remove the markers an earlier pass placed there.
//!
//! The dead uses kept also stop a call's guard from being narrowed, and a
//! revisited range with no new bytes can then remove a call's guard with
//! nothing to replace it ([`guards_a_call`]). The function is restarted with
//! upstream's one bump and raises no delay again.

use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// The latest heritage pass a raise waits for.
pub(crate) const MAX_DELAY: int4 = 6;

/// The dead-code delay to install for `vn`, a read of `spc` first heritaged at
/// `pass` after dead code was removed under the installed delay `current`.
/// Returns `None` when the read is not a call's argument in a register space,
/// or when the delay cannot grow.
pub(crate) fn raised_delay(fd: &Funcdata, spc: &AddrSpace, vn: VarnodeId, current: int4, pass: int4) -> Option<int4> {
    if spc.get_type() != spacetype::IPTR_PROCESSOR || pass <= current || pass > MAX_DELAY {
        return None;
    }
    let v = fd.vbank().get(vn)?;
    v.descend_iter().any(|op| fd.obank().get(op).is_some_and(|o| o.is_call())).then_some(pass)
}

/// Did [`raised_delay`] install `delay` for `spc`? Upstream's one bump installs
/// the space's default plus one, and a raise only follows that bump.
pub(crate) fn raised(spc: &AddrSpace, delay: int4) -> bool {
    delay > spc.get_deadcode_delay() + 1
}

/// Is one of `markers` an INDIRECT guarding a live call?
pub(crate) fn guards_a_call(fd: &Funcdata, markers: &[VarnodeId]) -> bool {
    markers.iter().any(|&vn| {
        let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            return false;
        };
        let Some(iop) = op.get_in(1).and_then(|i| fd.vbank().get(i)) else { return false };
        if op.code() != OpCode::CPUI_INDIRECT || iop.get_space().get_type() != spacetype::IPTR_IOP {
            return false;
        }
        let target = crate::funcdata_varnode::op_iop_decode(iop.get_addr().get_offset());
        fd.obank().get(target).is_some_and(|t| !t.is_dead() && t.is_call())
    })
}

/// The widest of `read`, `input` and the `write`s something still reads.
///
/// Under a raised delay the writes dead-code removal would already have taken
/// are still present. One wider than the range's live pieces would keep the
/// range from being refined, and the markers a previous pass placed at its
/// pieces, an earlier call's result among them, would be removed with no guard
/// to replace them.
pub(crate) fn live_width(fd: &Funcdata, read: &[VarnodeId], write: &[VarnodeId], input: &[VarnodeId]) -> int4 {
    let dead = |vn: VarnodeId| {
        fd.vbank().get(vn).is_none_or(|v| {
            v.is_written() && v.has_no_descend() && !v.is_addr_force() && !v.is_persist() && !v.is_auto_live()
        })
    };
    read.iter()
        .chain(input)
        .chain(write.iter().filter(|&&vn| !dead(vn)))
        .filter_map(|&vn| fd.vbank().get(vn).map(|v| v.get_size()))
        .max()
        .unwrap_or(0)
}
