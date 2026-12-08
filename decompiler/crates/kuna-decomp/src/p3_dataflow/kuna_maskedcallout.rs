//! A call's result that heritage widened in an earlier pass, and whose widening
//! dead-code removal has since taken, is a write of its range again.
//!
//! A declared `double exp(double)` writes `XMM0_Qa`. Where the caller moves
//! `xmm0` whole after the call (`movapd %xmm0,%xmm1`), the first pass heritages
//! the 16-byte register: `normalize_write_size` joins the result and an
//! INDIRECT creation of the upper half into one `PIECE`, and marks the result
//! itself `writemask` so later passes skip it. Once the move is copy-propagated
//! nothing reads the `PIECE`, and dead-code removal takes it. A read of `xmm0`
//! that a later pass finds, such as the argument `ActionActiveParam` fills in
//! below an unknown tail call's `xmm1`, then sees no write of the call at all
//! and is linked past it to the caller's own `xmm0`. The masked result is
//! collected again when no op it feeds writes its storage any more, so `guard`
//! widens it a second time and the read takes the result.

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// Whether `vn` is a call's output that heritage marked `writemask` and that
/// no longer feeds an op writing over its own storage.
pub(crate) fn lost_widening(fd: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    let Some(def) = v.get_def() else { return false };
    if !fd.obank().get(def).is_some_and(|op| op.is_call()) {
        return false;
    }
    let (addr, size) = (v.get_addr().clone(), v.get_size());
    !v.descend_iter().any(|op| {
        fd.obank()
            .get(op)
            .and_then(|o| o.get_out())
            .and_then(|out| fd.vbank().get(out))
            .is_some_and(|out| out.get_addr().overlap(0, &addr, size) >= 0
                || addr.overlap(0, out.get_addr(), out.get_size()) >= 0)
    })
}
