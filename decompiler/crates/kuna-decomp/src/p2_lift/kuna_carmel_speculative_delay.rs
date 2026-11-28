//! The mapped RMW may execute as a delay issue; direct odd entry lacks this admission proof.

use kuna_base::error::KunaResult;

use crate::{context::OpId, flow::VisitedMap, funcdata::Funcdata};

use super::{PhaseDecode, address_of, issue_edges, sample_error};

pub(super) fn lower(
    phase: &PhaseDecode<'_>, fd: &mut Funcdata, visits: &VisitedMap, delays: &[OpId], empty_entry: bool,
) -> KunaResult<()> {
    let entry = fd.get_address();
    let [marker] = *delays else {
        return Err(sample_error(fd, delays[0], "speculative delay pair"));
    };
    if address_of(fd, marker) != entry || !empty_entry
        || visits.get(entry).is_none_or(|visit| visit.size != 6)
        || issue_edges(fd).0.contains_key(&entry.get_offset())
    {
        return Err(sample_error(fd, marker, "speculative delay entry window"));
    }
    let tracked = |name: &[u8]| {
        let reg = phase.translate.get_register_varnode(name).ok()?;
        let space = reg.space?;
        phase.arch.with_context_db(|db| db.get_tracked_set(entry).iter().find(|t| {
            t.loc.offset == reg.offset && t.loc.size == reg.size
                && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())
        }).map(|t| t.val))
    };
    // R2 uses linear DATA addressing. AEN admits its early stages, but only
    // the dynamic CE1 table can admit arithmetic and the result write.
    if tracked(b"PACFG").is_none_or(|v| v & 0x30 != 0) || tracked(b"ECFG") != Some(0)
        || tracked(b"CECFG1") != Some(0x1000) || tracked(b"EST_LIVE_IN") != Some(0)
    {
        return Err(sample_error(fd, marker, "speculative delay port mode or early admission"));
    }
    fd.op_destroy(marker);
    Ok(())
}
