//! Bind independently sampled DATA addresses before SSA.

use std::collections::BTreeSet;

use kuna_base::{address::Address, error::KunaResult};
use kuna_num::opcodes::OpCode;

use crate::{context::OpId, flow::VisitedMap, funcdata::Funcdata};

use super::{Mark, PhaseDecode, address_of, contiguous, issue_edges, lower_copy, pcode_constant,
    pcode_size, preceding_op, same_word, sample_error, sample_error_at, userop};

#[derive(Clone, Copy)]
enum Limb {
    Low,
    High,
    PairHigh,
}

impl Limb {
    const ALL: [Self; 3] = [Self::Low, Self::High, Self::PairHigh];
}

#[derive(Clone, Copy)]
pub(super) struct Ops {
    ra: [u64; 3],
    of: [u64; 3],
    capture: u64,
    wide_load: Option<u64>,
    repeat_count: Option<u64>,
    open_alu: Option<u64>,
}

#[derive(Default)]
pub(super) struct Samples {
    reservations: [Option<(OpId, u64)>; 3],
    fetches: [Option<OpId>; 3],
    duplicate: Option<OpId>,
    captures: Vec<(OpId, u64)>,
    wide_loads: Vec<OpId>,
    repeats: Vec<OpId>,
    open_alus: Vec<OpId>,
}

struct Sample {
    limb: Limb,
    ra: OpId,
    of: OpId,
}

impl Sample {
    fn validate(
        &self, phase: &PhaseDecode<'_>, fd: &Funcdata, address: &Address, space: u64,
    ) -> bool {
        let ra = fd.obank().get(self.ra).unwrap();
        let of = fd.obank().get(self.of).unwrap();
        let load = fd.bb_op_next(self.of).and_then(|mark| {
            phase.fixed_load.filter(|&index| userop(fd, fd.obank().get(mark).unwrap()) == Some(index))
                .and_then(|_| fd.bb_op_next(mark))
        }).and_then(|load| fd.obank().get(load));
        ra.get_addr() == address && of.get_addr() == address
            && ra.num_input() == 1 && of.num_input() == 2
            && pcode_size(fd, ra.get_out(), 2) && pcode_size(fd, of.get_out(), 2)
            && same_word(fd, ra.get_out(), of.get_in(1))
            && preceding_op(fd, self.ra, self.of)
            && load.is_some_and(|op| op.get_addr() == address && op.code() == OpCode::CPUI_LOAD
                && pcode_constant(fd, op.get_in(0), space) && same_word(fd, of.get_out(), op.get_in(1))
                && pcode_size(fd, op.get_out(), 2))
    }

    fn bind(self, fd: &mut Funcdata, storage: &Address, before: Option<OpId>) -> KunaResult<()> {
        let reservation = if let Some(capture) = before {
            lower_copy(fd, capture, 1);
            fd.new_unique_out(2, capture)?
        } else {
            fd.new_varnode(2, storage, None)
        };
        fd.op_set_input(self.ra, reservation, 0)?;
        fd.op_set_opcode(self.ra, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        let fetch_address = fd.new_varnode(2, storage, None);
        fd.op_set_input(self.of, fetch_address, 1)?;
        lower_copy(fd, self.of, 1);
        Ok(())
    }
}

impl Ops {
    pub(super) fn resolve(index: impl Fn(&[u8]) -> Option<u64>) -> Option<Self> {
        Some(Self {
            ra: [index(b"carmel_selector_low_at_ra")?, index(b"carmel_selector_high_at_ra")?,
                 index(b"carmel_pair_high_at_ra")?],
            of: [index(b"carmel_selector_low_at_of")?, index(b"carmel_selector_high_at_of")?,
                 index(b"carmel_pair_high_at_of")?],
            capture: index(b"carmel_selector_capture_pstatus")?,
            wide_load: index(b"carmel_require_wide_load_selectors"),
            repeat_count: index(b"carmel_repeat_selector_at_of"),
            open_alu: index(b"carmel_require_open_alu_selectors"),
        })
    }

    pub(super) fn record(self, samples: &mut Samples, index: u64, op: OpId, offset: u64) -> bool {
        let duplicate = if let Some(limb) = self.ra.iter().position(|&id| id == index) {
            samples.reservations[limb].replace((op, offset)).is_some()
        } else if let Some(limb) = self.of.iter().position(|&id| id == index) {
            samples.fetches[limb].replace(op).is_some()
        } else if index == self.capture {
            samples.captures.push((op, offset));
            false
        } else if Some(index) == self.wide_load {
            samples.wide_loads.push(op);
            false
        } else if Some(index) == self.repeat_count {
            samples.repeats.push(op);
            false
        } else if Some(index) == self.open_alu {
            samples.open_alus.push(op);
            false
        } else {
            return false;
        };
        if duplicate {
            samples.duplicate = Some(op);
        }
        true
    }

    pub(super) fn lower(
        self, phase: &PhaseDecode<'_>, fd: &mut Funcdata, visits: &VisitedMap,
        markers: &[(OpId, u64, Mark)], samples: Samples,
    ) -> KunaResult<()> {
        for &marker in &samples.wide_loads {
            let slot = prove_wide_load_ingress(phase, fd, visits, markers, marker)?;
            let index = fd.new_constant(1, slot);
            fd.op_set_input(marker, index, 1)?;
            lower_copy(fd, marker, 1);
        }
        for &marker in &samples.repeats {
            prove_repeat_ingress(phase, fd, marker)?;
            lower_copy(fd, marker, 1);
        }
        for marker in samples.open_alus {
            prove_open_alu_ingress(phase, fd, marker)?;
            fd.op_destroy(marker);
        }
        let first = samples.fetches.iter().flatten().copied().next()
            .or_else(|| samples.reservations.iter().flatten().next().map(|r| r.0));
        let Some(first) = first else {
            for (op, _) in samples.captures { fd.op_destroy(op); }
            return Ok(());
        };
        if let Some(duplicate) = samples.duplicate {
            return Err(sample_error(fd, duplicate, "selector issue window"));
        }
        let address = address_of(fd, first).clone();
        let unproved = |what| sample_error_at(&address, what);
        let space = phase.arch.manage().get_space_by_name("data")
            .ok_or_else(|| unproved("selector DATA space"))?.get_index() as u64;
        let mut bindings = [None, None, None];
        for limb in Limb::ALL {
            let i = limb as usize;
            match (samples.reservations[i], samples.fetches[i]) {
                (None, None) => {}
                (Some((ra, offset)), Some(of)) if offset == address.get_offset() => {
                    let sample = Sample { limb, ra, of };
                    if !sample.validate(phase, fd, &address, space) {
                        return Err(unproved("selector RA/OF word binding"));
                    }
                    bindings[i] = Some(sample);
                }
                _ => return Err(unproved("selector RA/OF site pairing")),
            }
        }

        let entry = fd.get_address().clone();
        let register = |name: &[u8]| {
            let reg = phase.translate.get_register_varnode(name).ok()?;
            Some(Address::new(reg.space?, reg.offset))
        };
        let tracked = |name: &[u8]| {
            let reg = phase.translate.get_register_varnode(name).ok()?;
            let space = reg.space?;
            let value = phase.arch.with_context_db(|db| db.get_tracked_set(&entry).iter().find(|t|
                t.loc.offset == reg.offset && t.loc.size == reg.size
                    && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())).map(|t| t.val))?;
            Some((Address::new(space, reg.offset), value))
        };
        let empty_entry = phase.arch.with_context_db(|db| {
            matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", &entry), Ok(1))
        });
        let (incoming, outgoing) = issue_edges(fd);
        if !empty_entry || incoming.contains_key(&entry.get_offset())
            || tracked(b"CARMEL_ISSUE_SLOT").is_none_or(|(_, slot)| slot != 0) {
            return Err(unproved("selector empty entry and incoming slot"));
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
        let mut at = address.clone();
        for _ in 0..3 {
            at = following(&at).ok_or_else(|| unproved("selector younger result window"))?.clone();
        }

        let mut before = None;
        if address != entry {
            let mut writer = None;
            let mut at = &address;
            for lead in 1..=4 {
                at = previous(at).ok_or_else(|| unproved("selector-zero older address window"))?;
                if idle.contains(&at.get_offset()) { continue; }
                let mut candidates = samples.captures.iter().filter(|&&(_, offset)| offset == at.get_offset());
                let &(capture, _) = candidates.next().ok_or_else(|| unproved("selector PSTATUS producer"))?;
                if candidates.next().is_some() || writer.replace((capture, lead)).is_some()
                    || bindings.iter().flatten().any(|s| !preceding_op(fd, capture, s.ra))
                    || tracked(b"CECFG1").is_none_or(|(_, cfg)| cfg & 0x1000 == 0) {
                    return Err(unproved("selector PSTATUS publication"));
                }
            }
            if at != &entry {
                return Err(unproved("selector slot-four prefix"));
            }
            before = writer.and_then(|(capture, lead)| (lead == 1).then_some(capture));
        }
        for sample in bindings.into_iter().flatten() {
            let storage = match (address == entry, sample.limb) {
                (true, Limb::Low) => Some(tracked(b"SELECTOR_LOW_AT_ENTRY")
                    .ok_or_else(|| unproved("selector-zero incoming low word"))?.0),
                (true, Limb::High) => register(b"A0L"),
                (true, Limb::PairHigh) => tracked(b"SELECTOR_PAIR_HIGH_AT_ENTRY").map(|(loc, _)| loc),
                (false, Limb::Low) => register(b"PSTATUS"),
                (false, Limb::High) => register(b"A1L"),
                (false, Limb::PairHigh) => None,
            }.ok_or_else(|| unproved("selector reaching address"))?;
            let capture = matches!(sample.limb, Limb::Low).then_some(before).flatten();
            sample.bind(fd, &storage, capture)?;
        }
        for (capture, _) in samples.captures {
            if Some(capture) != before { fd.op_destroy(capture); }
        }
        Ok(())
    }
}

fn prove_repeat_ingress(phase: &PhaseDecode<'_>, fd: &Funcdata, marker: OpId) -> KunaResult<()> {
    let entry = fd.get_address();
    let op = fd.obank().get(marker).unwrap();
    let tracked = |name: &[u8]| {
        let reg = phase.translate.get_register_varnode(name).ok()?;
        let space = reg.space?;
        phase.arch.with_context_db(|db| db.get_tracked_set(entry).iter().find(|t|
            t.loc.offset == reg.offset && t.loc.size == reg.size
                && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())).map(|t| t.val))
    };
    let empty = phase.arch.with_context_db(|db| {
        matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", entry), Ok(1))
    });
    if op.get_addr() != entry || !empty
        || tracked(b"CARMEL_ISSUE_SLOT") != Some(0) || tracked(b"SELECTOR_LOW_AT_ENTRY").is_none()
    {
        return Err(sample_error(fd, marker, "repeat OF selector ingress"));
    }
    match op.num_input() {
        2 => {}
        3 if tracked(b"CE_ADMISSION_BEFORE_0").is_some() => {}
        _ => return Err(sample_error(fd, marker, "repeat entry address admission")),
    }
    if issue_edges(fd).0.contains_key(&entry.get_offset()) {
        return Err(sample_error(fd, marker, "repeat OF entry predecessor"));
    }
    Ok(())
}

fn prove_wide_load_ingress(
    phase: &PhaseDecode<'_>, fd: &Funcdata, visits: &VisitedMap,
    markers: &[(OpId, u64, Mark)], marker: OpId,
) -> KunaResult<u64> {
    let failed = |what| sample_error(fd, marker, what);
    let entry = fd.get_address();
    let op = fd.obank().get(marker).unwrap();
    let (incoming, outgoing) = issue_edges(fd);
    if incoming.contains_key(&entry.get_offset())
        || !phase.arch.with_context_db(|db| {
            matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", entry), Ok(1))
        })
    {
        return Err(failed("implicit LOAD empty entry"));
    }
    let root = op.get_addr();
    let after_idle = |previous: &Address| {
        previous == entry && outgoing.get(&entry.get_offset()) == Some(&Some(root))
            && contiguous(visits, entry, root)
            && visits.get(entry).is_some_and(|visit| visit.size == 6)
            && markers.iter().any(|&(_, offset, mark)| offset == entry.get_offset() && mark == Mark::Idle)
    };
    let slot = if root == entry {
        0
    } else if incoming.get(&root.get_offset()).copied().flatten().is_some_and(after_idle) {
        1
    } else {
        return Err(failed("implicit LOAD slot window"));
    };
    let tracked = |name: &[u8]| {
        let reg = phase.translate.get_register_varnode(name).ok()?;
        let space = reg.space?;
        phase.arch.with_context_db(|db| db.get_tracked_set(entry).iter().find(|t|
            t.loc.offset == reg.offset && t.loc.size == reg.size
                && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())).map(|t| t.val))
    };
    if tracked(b"CARMEL_ISSUE_SLOT") != Some(0) {
        return Err(failed("implicit LOAD selector slot zero"));
    }
    let admission = if slot == 0 { b"CE_ADMISSION_BEFORE_0" } else { b"CE_ADMISSION_BEFORE_1" };
    if tracked(admission).is_none() {
        return Err(failed("implicit LOAD incoming address admission"));
    }
    let count = op.get_in(1).and_then(|id| fd.vbank().get(id))
        .filter(|vn| vn.is_constant() && vn.get_offset() < 3)
        .ok_or_else(|| failed("implicit LOAD OF width"))?.get_offset();
    if tracked(b"SELECTOR_WB_LOW_AT_ENTRY").is_none()
        || (count >= 1 && tracked(b"SELECTOR_WIDE_OF_LOW_AT_ENTRY").is_none())
        || (count == 2 && tracked(b"SELECTOR_WIDE_OF_HIGH_AT_ENTRY").is_none())
    {
        return Err(failed("implicit LOAD incoming selector words"));
    }
    Ok(slot)
}

fn prove_open_alu_ingress(phase: &PhaseDecode<'_>, fd: &Funcdata, marker: OpId) -> KunaResult<()> {
    let op = fd.obank().get(marker).unwrap();
    let entry = fd.get_address();
    let failure = |what| sample_error(fd, marker, what);
    let (incoming, _) = issue_edges(fd);
    if op.get_addr() != entry || incoming.contains_key(&entry.get_offset())
        || !phase.arch.with_context_db(|db| {
            matches!(db.get_variable_value(b"carmel_entry_pipeline_empty", entry), Ok(1))
        }) {
        return Err(failure("open ALU selector ingress"));
    }
    let has_input = |name: &[u8]| -> Option<u64> {
        let reg = phase.translate.get_register_varnode(name).ok()?;
        let space = reg.space?;
        phase.arch.with_context_db(|db| db.get_tracked_set(entry).iter().find(|t|
            t.loc.offset == reg.offset && t.loc.size == reg.size
                && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())).map(|t| t.val))
    };
    let selector = op.get_in(1).and_then(|id| fd.vbank().get(id))
        .filter(|vn| vn.is_constant() && vn.get_size() == 1).map(|vn| vn.get_offset());
    if has_input(b"CARMEL_ISSUE_SLOT") != Some(0)
        || !match selector {
            Some(1) => has_input(b"SELECTOR_WIDE_OF_LOW_AT_ENTRY").is_some(),
            Some(2) => has_input(b"SELECTOR_WB_LOW_AT_ENTRY").is_some(),
            _ => false,
        }
    {
        return Err(failure("open ALU selector input"));
    }
    Ok(())
}
