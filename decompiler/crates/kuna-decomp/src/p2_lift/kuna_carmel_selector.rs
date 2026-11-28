//! Bind separate RA and OF samples of the selector-zero DATA word.

use std::collections::BTreeSet;

use kuna_base::{address::Address, error::KunaResult};
use kuna_num::opcodes::OpCode;

use crate::{context::OpId, flow::VisitedMap, funcdata::Funcdata};

use super::{Mark, PhaseDecode, address_of, contiguous, issue_edges, lower_copy, pcode_constant,
    pcode_size, preceding_op, same_word, sample_error, userop};

#[derive(Clone, Copy)]
pub(super) struct Ops {
    ra: u64,
    of: u64,
    capture: u64,
}

#[derive(Default)]
pub(super) struct Samples {
    reservations: Vec<(OpId, u64)>,
    fetches: Vec<OpId>,
    captures: Vec<(OpId, u64)>,
}

impl Ops {
    pub(super) fn resolve(index: impl Fn(&[u8]) -> Option<u64>) -> Option<Self> {
        Some(Self {
            ra: index(b"carmel_selector_low_at_ra")?,
            of: index(b"carmel_selector_low_at_of")?,
            capture: index(b"carmel_selector_capture_pstatus")?,
        })
    }

    pub(super) fn record(self, samples: &mut Samples, index: u64, op: OpId, offset: u64) -> bool {
        if index == self.ra {
            samples.reservations.push((op, offset));
        } else if index == self.of {
            samples.fetches.push(op);
        } else if index == self.capture {
            samples.captures.push((op, offset));
        } else {
            return false;
        }
        true
    }

    pub(super) fn lower(
        self, phase: &PhaseDecode<'_>, fd: &mut Funcdata, visits: &VisitedMap,
        markers: &[(OpId, u64, Mark)], samples: Samples,
    ) -> KunaResult<()> {
        if samples.fetches.is_empty() && samples.reservations.is_empty() {
            for (op, _) in samples.captures { fd.op_destroy(op); }
            return Ok(());
        }
        let (&[fetch], &[(ra, offset)]) = (samples.fetches.as_slice(), samples.reservations.as_slice()) else {
            let first = samples.fetches.first().copied().or_else(|| samples.reservations.first().map(|r| r.0)).unwrap();
            return Err(sample_error(fd, first, "selector-zero issue window"));
        };
        let address = address_of(fd, fetch);
        let unproved = |what| sample_error(fd, fetch, what);
        let space = phase.arch.manage().get_space_by_name("data")
            .ok_or_else(|| unproved("selector-zero DATA space"))?.get_index() as u64;
        let ra_op = fd.obank().get(ra).unwrap();
        let of_op = fd.obank().get(fetch).unwrap();
        let load = fd.bb_op_next(fetch).and_then(|mark| {
            phase.fixed_load.filter(|&index| userop(fd, fd.obank().get(mark).unwrap()) == Some(index))
                .map(|_| mark)
        }).and_then(|mark| fd.bb_op_next(mark)).and_then(|load| fd.obank().get(load));
        if address.get_offset() != offset || fd.bb_op_next(ra) != Some(fetch)
            || ra_op.num_input() != 1 || of_op.num_input() != 2
            || !same_word(fd, ra_op.get_out(), of_op.get_in(1))
            || !load.is_some_and(|op| op.get_addr() == address && op.code() == OpCode::CPUI_LOAD
                && pcode_constant(fd, op.get_in(0), space) && same_word(fd, of_op.get_out(), op.get_in(1))
                && pcode_size(fd, op.get_out(), 2)) {
            return Err(unproved("selector-zero RA/OF word binding"));
        }

        let entry = fd.get_address();
        let tracked = |name: &[u8]| {
            let reg = phase.translate.get_register_varnode(name).ok()?;
            let space = reg.space?;
            let value = phase.arch.with_context_db(|db| db.get_tracked_set(entry).iter().find(|t|
                t.loc.offset == reg.offset && t.loc.size == reg.size
                    && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())).map(|t| t.val))?;
            Some((Address::new(space, reg.offset), value))
        };
        let empty_entry = phase.arch.with_context_db(|db| {
            matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", entry), Ok(1))
        });
        let (incoming, outgoing) = issue_edges(fd);
        if !empty_entry || incoming.contains_key(&entry.get_offset())
            || tracked(b"CARMEL_ISSUE_SLOT").is_none_or(|(_, slot)| slot != 0) {
            return Err(unproved("selector-zero empty entry and incoming slot"));
        }
        let idle: BTreeSet<_> = markers.iter().filter_map(|&(_, offset, mark)|
            (mark == Mark::Idle).then_some(offset)).collect();
        let previous = |at: &Address| {
            let prior = incoming.get(&at.get_offset()).copied().flatten()?;
            (outgoing.get(&prior.get_offset()) == Some(&Some(at))
                && contiguous(visits, prior, at)).then_some(prior)
        };
        let following = |at: &Address| {
            let next = outgoing.get(&at.get_offset()).copied().flatten()?;
            (incoming.get(&next.get_offset()) == Some(&Some(at))
                && contiguous(visits, at, next) && idle.contains(&next.get_offset())).then_some(next)
        };
        let mut at = address;
        for _ in 0..3 {
            at = following(at).ok_or_else(|| unproved("selector-zero younger result window"))?;
        }

        let mut before = None;
        let storage = if address == entry {
            // No producer can reach either sample at an empty direct entry. The
            // caller supplies the otherwise unbound low word, not a reset value.
            tracked(b"SELECTOR_LOW_AT_ENTRY").ok_or_else(|| unproved("selector-zero incoming low word"))?.0
        } else {
            let mut writer = None;
            let mut at = address;
            for lead in 1..=4 {
                at = previous(at).ok_or_else(|| unproved("selector-zero older address window"))?;
                if idle.contains(&at.get_offset()) { continue; }
                let mut candidates = samples.captures.iter().filter(|&&(_, offset)| offset == at.get_offset());
                let &(capture, _) = candidates.next().ok_or_else(|| unproved("selector-zero PSTATUS producer"))?;
                if candidates.next().is_some() || writer.replace((capture, lead)).is_some()
                    || !preceding_op(fd, capture, ra)
                    || tracked(b"CECFG1").is_none_or(|(_, cfg)| cfg & 0x1000 == 0) {
                    return Err(unproved("selector-zero PSTATUS publication"));
                }
            }
            if at != entry {
                return Err(unproved("selector-zero slot-four prefix"));
            }
            before = writer.and_then(|(capture, lead)| (lead == 1).then_some(capture));
            let reg = phase.translate.get_register_varnode(b"PSTATUS")
                .map_err(|_| unproved("selector-zero PSTATUS storage"))?;
            Address::new(reg.space.ok_or_else(|| unproved("selector-zero PSTATUS space"))?, reg.offset)
        };

        // The window has one consumer word and no competing older WB. The
        // typed RA reservation can therefore retire without a bus check.
        // Keep its reaching value distinct from the address used by OF.
        let reservation = if let Some(capture) = before {
            lower_copy(fd, capture, 1);
            fd.new_unique_out(2, capture)?
        } else {
            fd.new_varnode(2, &storage, None)
        };
        fd.op_set_input(ra, reservation, 0)?;
        fd.op_set_opcode(ra, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        let fetch_address = fd.new_varnode(2, &storage, None);
        fd.op_set_input(fetch, fetch_address, 1)?;
        lower_copy(fd, fetch, 1);
        for (capture, _) in samples.captures {
            if Some(capture) != before { fd.op_destroy(capture); }
        }
        Ok(())
    }
}
