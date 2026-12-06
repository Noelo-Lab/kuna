//! (kuna `callerreads`) Where each direct call returns to.
//!
//! A function decompiled alone may return what its callers read after calling
//! it (`kuna_decomp::kuna_callerreads`). The walk already files every direct
//! call as a [`RefKind::Call`] edge, so this reads the completed Listing and
//! pairs each edge's target with the address the calling instruction falls
//! through to. The decompile step decodes the callers from those addresses only
//! for a function it recovered `void`.

use std::num::NonZeroU32;

use kuna_decomp::kuna_callerreads::RawThumbCallReturns;
use kuna_decomp::kuna_fasthash::{FxHashMap, FxHashSet};

use super::model::RefKind;
use super::Listing;

/// Every direct call of the walk as `(callee entry, return address)`, sorted
/// and de-duplicated.
pub fn call_returns(listing: &Listing) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for from in listing.ref_source_iter() {
        let Some(back) = listing.instruction_at(from).and_then(|i| i.fall_through) else { continue };
        for r in listing.refs_from(from) {
            if r.kind == RefKind::Call {
                out.push((r.to, back));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Direct calls reached by the raw Thumb partition walk. `PARTITION_ONLY`
/// retains control targets and fall-throughs, but does not build references.
/// A conditional call's continuation can also be reached without the call.
/// Shared code cannot establish which caller's byte bound applies.
pub(super) fn raw_call_returns(listing: &Listing) -> RawThumbCallReturns {
    use super::model::FlowKind;

    let mut owners = raw_owners(listing);
    let mut callers = FxHashSet::default();

    let mut sites = Vec::new();
    for (_, insn) in listing.instructions() {
        if insn.flow.kind != FlowKind::Call
            || insn.flow.is_conditional
            || !insn.branches().is_empty()
        {
            continue;
        }
        if let (Some(back), [callee]) = (insn.fall_through, insn.calls()) {
            if listing.function_at(*callee).is_none() {
                continue;
            }
            if let Some(&Some((caller, _))) = owners.get(&insn.addr) {
                if owners.get(&back).is_some_and(|owner| owner.is_some_and(|(entry, _)| entry == caller)) {
                    sites.push((*callee, insn.addr));
                    callers.insert(caller);
                }
            }
        }
    }
    if sites.is_empty() {
        return RawThumbCallReturns::default();
    }
    owners.retain(|_, owner| owner.is_some_and(|(entry, _)| callers.contains(&entry)));
    owners.shrink_to_fit();
    RawThumbCallReturns::new(sites, owners)
}

/// The entry whose flow reaches each instruction, or `None` once a second
/// entry reaches it, which makes its successors ambiguous too: each instruction
/// is visited at most twice.
fn raw_owners(listing: &Listing) -> FxHashMap<u64, Option<(u64, NonZeroU32)>> {
    use std::collections::hash_map::Entry;

    let mut owners = FxHashMap::default();
    let ranges = listing.exec_ranges();
    let mut pending = Vec::new();
    for (&entry, _) in listing.functions() {
        pending.push((entry, Some(entry)));
        while let Some((vma, owner)) = pending.pop() {
            let Some(insn) = listing.instruction_at(vma) else { continue };
            let Some(len) = NonZeroU32::new(insn.len) else { continue };
            let range = ranges.partition_point(|&(lo, _)| lo <= vma);
            if range == 0 || vma.checked_add(u64::from(len.get())).is_none_or(|end| end > ranges[range - 1].1) {
                continue;
            }
            let owner = match owners.entry(vma) {
                Entry::Vacant(slot) => {
                    slot.insert(owner.map(|entry| (entry, len)));
                    owner
                }
                Entry::Occupied(mut slot) => {
                    if slot.get().is_none() || slot.get().map(|(entry, _)| entry) == owner {
                        continue;
                    }
                    slot.insert(None);
                    None
                }
            };
            pending.extend(insn.fall_through.map(|next| (next, owner)));
            pending.extend(insn.branches().iter().map(|&next| (next, owner)));
        }
    }
    owners
}
