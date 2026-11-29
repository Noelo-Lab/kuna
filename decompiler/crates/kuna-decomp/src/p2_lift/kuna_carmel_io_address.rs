//! IO addresses publish at EX, after the same-clock RA postmodify.

use super::{Mark, address_of, contiguous, issue_edges, lower_pending_word, sample_error};
use crate::{context::OpId, flow::VisitedMap, funcdata::Funcdata};
use kuna_base::error::KunaResult;
use std::collections::BTreeMap;

pub(super) fn lower(
    fd: &mut Funcdata, visits: &VisitedMap, publications: &[OpId],
    address_ends: &[(u64, OpId)], markers: &[(OpId, u64, Mark)], empty_entry: bool,
) -> KunaResult<()> {
    if !publications.is_empty() {
        let boundaries = {
            let (incoming, outgoing) = issue_edges(fd);
            let idle: std::collections::BTreeSet<_> = markers.iter().filter_map(|&(_, off, mark)|
                (mark == Mark::Idle).then_some(off)).collect();
            let agu: BTreeMap<_, _> = address_ends.iter().copied().collect();
            let mut boundaries = Vec::with_capacity(publications.len());
            for &publish in publications {
                let root = address_of(fd, publish);
                let mut at = root;
                // No still-resident older effects may reach the IO operand fetch.
                for _ in 0..4 {
                    if empty_entry && at == fd.get_address() && !incoming.contains_key(&at.get_offset()) {
                        break;
                    }
                    let prior = incoming.get(&at.get_offset()).copied().flatten().filter(|prior|
                        outgoing.get(&prior.get_offset()) == Some(&Some(at))
                        && contiguous(visits, prior, at) && idle.contains(&prior.get_offset()))
                        .ok_or_else(|| sample_error(fd, publish, "IO address predecessor window"))?;
                    at = prior;
                }
                let mut before = publish;
                at = root;
                // Both younger RA stages see the old address rails; on the second
                // clock RA precedes the producer's EX publication. Move the update
                // past RA, not past the optional DATA fetch or its result.
                for _ in 0..2 {
                    let next = outgoing.get(&at.get_offset()).copied().flatten().filter(|next|
                        incoming.get(&next.get_offset()) == Some(&Some(at)) && contiguous(visits, at, next))
                        .ok_or_else(|| sample_error(fd, publish, "IO address successor window"))?;
                    if let Some(&end) = agu.get(&next.get_offset()) {
                        if before != publish {
                            return Err(sample_error(fd, publish, "multiple concurrent IO address consumers"));
                        }
                        before = end;
                    } else if !idle.contains(&next.get_offset()) {
                        return Err(sample_error(fd, publish, "IO address generation boundary"));
                    }
                    at = next;
                }
                boundaries.push(before);
            }
            boundaries
        };
        for (&publish, before) in publications.iter().zip(boundaries) {
            lower_pending_word(fd, publish, before)?;
        }
    }
    for &(_, end) in address_ends {
        fd.op_destroy(end);
    }
    Ok(())
}
