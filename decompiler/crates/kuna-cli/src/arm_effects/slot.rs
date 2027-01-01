//! Caller events in execution order. Never order accesses by their numeric PC.
use super::*;
use std::ops::Range;

#[derive(Clone)]
pub(super) enum Event {
    Save(usize),
    Load(usize),
    Call(Call),
}

#[derive(Clone, Serialize)]
pub(super) struct Call {
    pub(super) site: u64,
    pub(super) site_hex: String,
    pub(super) target_hex: Option<String>,
    pub(super) target: Option<u64>,
    pub(super) arguments: Bindings,
    #[serde(skip)]
    pub(super) writes: Range<usize>,
}

#[derive(Default, Serialize)]
pub(super) struct Slot {
    pub(super) origin: &'static str,
    entry_sp: i64,
    same_location: bool,
    sp_restored: bool,
    preserved: bool,
    pub(super) paths: Vec<Proof>,
}

#[derive(Default, Serialize)]
pub(super) struct Proof {
    save: Option<Access>,
    reload: Option<Access>,
    call: Option<Call>,
    slot_from_call_sp: Option<i64>,
    writes: Vec<Access>,
    same_location: bool,
    sp_restored: bool,
    preserved: bool,
    reasons: Vec<&'static str>,
}

impl Slot {
    pub(super) fn new(origin: &'static str) -> Self {
        Self {
            origin,
            ..Self::default()
        }
    }

    pub(super) fn finish(&mut self) {
        let Some(first) = self.paths.first() else {
            return;
        };
        let address = first.save.as_ref().map(|a| a.address);
        self.same_location = self
            .paths
            .iter()
            .all(|p| p.same_location && p.save.as_ref().map(|a| a.address) == address);
        self.sp_restored = self.paths.iter().all(|p| p.sp_restored);
        for path in &mut self.paths {
            if path.save.as_ref().map(|a| a.address) != address {
                path.reasons.push("different slots across paths");
            }
            path.preserved = path.reasons.is_empty();
        }
        self.preserved = self.same_location && self.paths.iter().all(|p| p.preserved);
    }
}

impl Proof {
    pub(super) fn include_cuts(&mut self, open: bool, escaped: bool) {
        if open {
            self.reasons.push("incomplete effects or flow");
        }
        if escaped {
            self.reasons.push("possible pointer escape");
        }
    }
}

pub(super) fn explain(
    origin: &'static str,
    events: &[Event],
    report: &Report,
    restored: bool,
) -> Proof {
    let mut proof = Proof {
        sp_restored: restored,
        ..Proof::default()
    };
    let mut saves = Vec::new();
    let mut loads = Vec::new();
    for (i, event) in events.iter().enumerate() {
        match event {
            Event::Save(n) => {
                let a = &report.observed_writes[*n];
                if a.value == Some(Origin::entry(origin))
                    && a.width == 4
                    && a.region == "local_frame"
                {
                    saves.push((i, a));
                }
            }
            Event::Load(n) => {
                let a = &report.reads[*n];
                if a.width == 4
                    && (a.register == Some(origin) || origin == "lr" && a.register == Some("pc"))
                {
                    loads.push((i, a));
                }
            }
            _ => {}
        }
    }
    let &[(first, save)] = saves.as_slice() else {
        proof.reasons.push("missing or ambiguous four-byte save");
        return proof;
    };
    proof.save = Some(save.clone());
    loads.retain(|(i, a)| *i > first && a.address == save.address);
    let &[(last, load)] = loads.as_slice() else {
        proof.reasons.push("missing or ambiguous four-byte reload");
        return proof;
    };
    proof.reload = Some(load.clone());
    proof.same_location = true;
    let start = save.address.offset;
    for event in &events[first + 1..last] {
        match event {
            Event::Save(n) => proof.writes.push(report.observed_writes[*n].clone()),
            Event::Load(_) => {}
            Event::Call(call) => {
                if proof.call.is_some() {
                    proof.reasons.push("multiple intervening calls");
                    return proof;
                }
                proof.call = Some(call.clone());
                let Some(sp) = call.arguments["sp"].filter(|a| a.base == "sp") else {
                    proof.reasons.push("unresolved live SP");
                    return proof;
                };
                proof.slot_from_call_sp = Some(start - sp.offset);
                if start < sp.offset {
                    proof.reasons.push("slot outside live frame");
                }
                if call.target.is_none() {
                    proof.reasons.push("indirect call");
                }
                proof
                    .writes
                    .extend_from_slice(&report.observed_writes[call.writes.clone()]);
            }
        }
    }
    if proof.call.is_none() {
        proof.reasons.push("no intervening call");
    }
    for write in &proof.writes {
        if write.address.base != "sp" {
            proof.reasons.push("possible alias");
            break;
        }
        let at = write.address.offset;
        if at < start + 4 && start < at + i64::from(write.width) {
            proof.reasons.push("overlapping write");
            break;
        }
    }
    proof
}
