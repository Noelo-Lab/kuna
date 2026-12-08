//! A call's result that heritage widened in an earlier pass, and whose widening
//! dead-code removal has since taken, is a write of its range again for a read
//! of the result's own storage.
//!
//! A declared `double exp(double)` writes `XMM0_Qa`. Where the caller moves
//! `xmm0` whole after the call (`movapd %xmm0,%xmm1`), the first pass heritages
//! the 16-byte register: `normalize_write_size` joins the result and an
//! INDIRECT creation of the upper half into one `PIECE`, and marks the result
//! itself `writemask` so later passes skip it. Once the move is copy-propagated
//! nothing reads the `PIECE`, and dead-code removal takes it. A read of `xmm0`
//! that a later pass finds, such as the argument `ActionActiveParam` fills in
//! below an unknown tail call's `xmm1`, then sees no write of the call at all
//! and is linked past it to the caller's own `xmm0`. When every new read of the
//! range lies inside such a result's storage, the masked results are collected
//! again: `guard` widens each a second time, the read takes the result, and the
//! widening folds away. A read of the upper bytes would keep the `PIECE` alive
//! as a 16-byte local, so such a range is left as upstream leaves it. A move
//! into the register that dead code removed before the read is still lost, as
//! it is after an undeclared call.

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

/// Whether there are reads and `masked` results, and each read lies inside the
/// storage of one of them.
pub(crate) fn reads_within(fd: &Funcdata, reads: &[VarnodeId], masked: &[VarnodeId]) -> bool {
    !reads.is_empty()
        && !masked.is_empty()
        && reads.iter().all(|&r| {
            let Some(r) = fd.vbank().get(r) else { return false };
            masked.iter().filter_map(|&m| fd.vbank().get(m)).any(|m| {
                let at = r.get_addr().overlap(0, m.get_addr(), m.get_size());
                at >= 0 && at + r.get_size() <= m.get_size()
            })
        })
}
