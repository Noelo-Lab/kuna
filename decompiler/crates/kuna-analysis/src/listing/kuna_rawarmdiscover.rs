//! Raw ARM32 inventory and decode context are different kinds of evidence.
//! Keep the established stateful sweep and descent as candidate-entry evidence,
//! but do not publish the context from guesses made in data. If anything wrote
//! context, walk the explicit roots again from the clean input mode, carrying
//! the mode on each edge rather than inheriting writes from unrelated bytes.
//! Extents and call-result evidence are read from a partition decoded in the
//! modes the decompiler will use.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_callerreads::RawThumbCallReturns;
use kuna_decomp::kuna_fasthash::{FxHashMap, FxHashSet};
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::Translate;
use smallvec::SmallVec;

use super::classify::{Classified, absolute_branch_target, classify};
use super::decode::decode_ops;
use super::kuna_armwalkmode::{ModeField, RETURN_SEARCH_LIMIT, ReturnSearch, return_evidence};
use super::kuna_rawdiscover::{
    RawDiscovery, RawSeedContext, measure_declared_roots, sweep_call_targets,
};
use super::model::RawOp;
use super::walk::in_exec;
use super::{Listing, ListingDetail, kuna_callerreads, kuna_rawextent};
use crate::pass::ContextPaint;

#[allow(clippy::too_many_arguments)]
pub(super) fn discover(
    arch: &Architecture,
    translate: &dyn Translate,
    space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    seeds: &[u64],
    assertion_roots: &mut BTreeSet<u64>,
    declared: &[u64],
    seeded: &RawSeedContext<'_>,
) -> Option<RawDiscovery> {
    if !arch.input_arm_isa_override || !crate::loadimage_object::is_arm32_language(&arch.archid) {
        return None;
    }
    let field = ModeField::from_arch(arch)?;
    let hint = seeded
        .input_context_value("TMode")
        .map(|mode| u32::from(mode != 0))
        .unwrap_or_else(|| field.get(arch, space, seeds[0]));
    let tmode_seed_modes: Vec<(u64, u32)> = seeded
        .seed_contexts
        .iter()
        .filter(|&&(var, _, _)| var == "TMode")
        .map(|&(_, vma, value)| (vma, value))
        .collect();
    let tmode_seed_paints: Vec<ContextPaint> = seeded
        .context_paints
        .iter()
        .filter(|(var, _, _, _)| var == "TMode")
        .map(|&(_, addr, end, value)| ContextPaint { addr, end: Some(end), var: "TMode", value })
        .collect();
    let scratch = translate.context_scope()?;
    for (var, start, end, value) in seeded.context_paints {
        let begin = Address::new(Rc::clone(space), *start);
        let end_addr = Address::new(Rc::clone(space), *end);
        let _ = arch.with_context_db_mut(|db| {
            db.set_variable_region(var.as_bytes(), &begin, &end_addr, *value)
        });
    }
    let mut changed_context = false;
    let mut entries = sweep_call_targets(translate, space, ranges, None, || {
        if !changed_context {
            changed_context = !translate.last_context_commits().is_empty();
        }
    });
    entries.extend_from_slice(seeds);
    entries.sort_unstable();
    entries.dedup();
    let mut walk = Walk {
        translate, space, field, hint,
        ops: Vec::new(), functions: Vec::new(), pending: Vec::new(),
        visited: FxHashSet::default(), visited_functions: FxHashSet::default(), call_modes: Vec::new(),
    };
    walk.enqueue_roots(&entries);
    walk.run(ranges, None, &mut changed_context);
    drop(scratch);
    entries.clear();
    entries.extend(walk.visited_functions.iter().map(|item| item.location.addr));
    let mut mode_paints = Vec::new();
    let mut entry_modes = Vec::new();

    if changed_context {
        // A commit-free compatibility walk already used the input mode
        // throughout. Otherwise even a non-mode write could have hidden a
        // seed-reached edge, so the decision does not depend on spotting BLX.
        let scratch = translate.context_scope()?;
        scratch.protect_variable(b"TMode").ok()?;
        walk.visited_functions.clear();
        let coverage = proof_coverage(ranges);
        let mut proof = Proof::default();
        walk.enqueue_roots_with_modes(seeds, &tmode_seed_modes);
        walk.functions.sort_unstable_by_key(|item| item.location.addr);
        walk.run(&coverage, Some(&mut proof), &mut changed_context);
        entries.extend(walk.visited_functions.iter().map(|item| item.location.addr));
        entries.sort_unstable();
        entries.dedup();
        // A declared function bounds the mode spans as an entry does.
        let starts = if declared.is_empty() {
            Cow::Borrowed(entries.as_slice())
        } else {
            let mut starts = [entries.as_slice(), declared].concat();
            starts.sort_unstable();
            starts.dedup();
            Cow::Owned(starts)
        };
        let mut seed_alt = alternate_spans(&tmode_seed_paints, hint);
        if !seed_alt.is_empty() {
            merge_spans(&mut seed_alt);
        }
        mode_paints = proof.mode_paints(&coverage, hint, &starts, &seed_alt);
        let mut alternate = alternate_spans(&mode_paints, hint);
        if !seed_alt.is_empty() {
            alternate.extend(seed_alt);
            merge_spans(&mut alternate);
        }
        push_entry_stops(&starts, &alternate, &coverage, hint, &mut mode_paints);
        // Only measurement reads a mode the candidate walk's calls committed
        // at an entry, and only where the proof is silent and they agree.
        let proven: FxHashSet<u64> = walk.visited_functions.iter().map(|item| item.location.addr).collect();
        let mut call_modes = std::mem::take(&mut walk.call_modes);
        call_modes.sort_unstable();
        call_modes.dedup();
        for group in call_modes.chunk_by(|a, b| a.0 == b.0) {
            let [(addr, value)] = *group else { continue };
            if value != hint
                && entries.binary_search(&addr).is_ok()
                && !proven.contains(&addr)
                && !painted(&alternate, addr)
            {
                entry_modes.push(ContextPaint { addr, end: None, var: "TMode", value });
            }
        }
    }

    entries.sort_unstable();
    entries.dedup();
    let (flow_ends, call_returns, listing) = listing_evidence(
        arch, translate, space, ranges, &entries, &mode_paints, &entry_modes, seeded.context_paints,
        hint, std::mem::take(assertion_roots),
    );
    Some(RawDiscovery {
        entries,
        dos_exits: Default::default(),
        flow_ends,
        call_returns,
        mode_paints,
        listing,
    })
}

/// The flow ends, Thumb call-result reads and declared-root extents that the
/// ordinary raw path reads from its partition, and the partition unless a
/// declared root's measurement consumed it. Decode that partition with
/// `mode_paints` applied and TMode held, inside a scope that is discarded
/// afterwards. An entry the seeds do not reach is decoded from the mode a
/// `BLX` in the candidate walk committed at it (`entry_modes`), as that caller
/// decompiled first would set it.
#[allow(clippy::too_many_arguments)]
fn listing_evidence(
    arch: &Architecture,
    translate: &dyn Translate,
    space: &Rc<AddrSpace>,
    ranges: &[(u64, u64)],
    entries: &[u64],
    mode_paints: &[ContextPaint],
    entry_modes: &[ContextPaint],
    seed_paints: &[(String, u64, u64, u32)],
    hint: u32,
    assertion_roots: BTreeSet<u64>,
) -> (Option<BTreeMap<u64, u64>>, RawThumbCallReturns, Option<Listing>) {
    let Some(scope) = translate.context_scope() else { return (None, Default::default(), None) };
    for paint in mode_paints.iter().chain(entry_modes) {
        let begin = Address::new(Rc::clone(space), paint.addr);
        let _ = arch.with_context_db_mut(|db| match paint.end {
            Some(end) => {
                let end = Address::new(Rc::clone(space), end);
                db.set_variable_region(paint.var.as_bytes(), &begin, &end, paint.value)
            }
            None => db.set_variable(paint.var.as_bytes(), &begin, paint.value),
        });
    }
    for (var, start, end, value) in seed_paints {
        let begin = Address::new(Rc::clone(space), *start);
        let end_addr = Address::new(Rc::clone(space), *end);
        let _ = arch.with_context_db_mut(|db| {
            db.set_variable_region(var.as_bytes(), &begin, &end_addr, *value)
        });
    }
    if scope.protect_variable(b"TMode").is_err() {
        return (None, Default::default(), None);
    }
    let listing = Listing::build_raw(arch, translate, space, ranges, entries, ListingDetail::PARTITION_ONLY);
    let ends = kuna_rawextent::measure_arm(arch, translate, space, &listing, entries, None);
    let mut flow_ends = (!ends.is_empty()).then_some(ends);
    let call_returns =
        if hint == 1 || seed_paints.iter().any(|(var, _, _, value)| var == "TMode" && *value == 1) {
            kuna_callerreads::raw_call_returns(&listing)
        } else {
            Default::default()
        };
    let mut partition = Some(listing);
    measure_declared_roots(
        arch, translate, space, ranges, &mut partition, entries, entries, assertion_roots, &mut flow_ends,
    );
    (flow_ends, call_returns, partition)
}

struct Walk<'a> {
    translate: &'a dyn Translate,
    space: &'a Rc<AddrSpace>,
    field: ModeField,
    hint: u32,
    ops: Vec<RawOp>,
    functions: Vec<Item>,
    pending: Vec<Item>,
    visited: FxHashSet<u64>,
    visited_functions: FxHashSet<Item>,
    /// The `TMode` each direct call of the candidate walk committed at its target.
    call_modes: Vec<(u64, u32)>,
}

impl Walk<'_> {
    fn enqueue_roots(&mut self, roots: &[u64]) {
        self.functions.extend(roots.iter().map(|&addr| Item {
            location: ModeAddress { addr, mode: self.hint }, called: false,
        }));
    }

    fn enqueue_roots_with_modes(&mut self, roots: &[u64], seed_modes: &[(u64, u32)]) {
        self.functions.extend(roots.iter().map(|&addr| {
            let mode = seed_modes
                .iter()
                .find(|&&(vma, _)| vma == addr)
                .map_or(self.hint, |&(_, mode)| u32::from(mode != 0));
            Item { location: ModeAddress { addr, mode }, called: false }
        }));
    }

    fn next(&mut self) -> Option<Item> {
        self.pending.pop().or_else(|| {
            while let Some(item) = self.functions.pop() {
                if self.visited_functions.insert(item) {
                    return Some(item);
                }
            }
            None
        })
    }

    /// The raw inventory needs only addresses, not a Listing's instruction,
    /// function or reference models. Use the same two-level worklist for both
    /// traversals, and the Listing's classifier and executable admission rule.
    /// With no carried mode this preserves the legacy LIFO decode order.
    fn run(&mut self, coverage: &[(u64, u64)], mut proof: Option<&mut Proof>, changed_context: &mut bool) {
        let mut reads = proof.as_ref().map(|_| self.field.read_override(self.translate));
        let mut return_budget = RETURN_SEARCH_LIMIT;
        loop {
            while let Some(item) = self.next() {
                let ModeAddress { addr, mode } = item.location;
                if !in_exec(coverage, addr) {
                    continue;
                }
                if let Some(proof) = &mut proof {
                    let alignment = if mode == 0 { 4 } else { 2 };
                    if !addr.is_multiple_of(alignment) || proof.revisit(item, &mut self.pending) {
                        continue;
                    }
                } else if !self.visited.insert(addr) {
                    continue;
                }
                if let Some(reads) = &mut reads {
                    reads.set(Some(mode));
                }
                let len = decode_ops(self.translate, addr, self.space, &mut self.ops);
                if proof.is_none() && !*changed_context {
                    *changed_context = !self.translate.last_context_commits().is_empty();
                }
                let Ok(len @ 1..) = len else {
                    if proof.is_none() {
                        self.visited.remove(&addr);
                    }
                    continue;
                };
                if proof.is_some() && !contains_span(coverage, addr, u64::from(len)) {
                    continue;
                }
                let flow = classify(&self.ops, addr, len);
                let mut callee = None;
                if !flow.calls().is_empty() {
                    let commits = self.translate.last_context_commits();
                    for &target in flow.calls() {
                        if !in_exec(coverage, target) {
                            continue;
                        }
                        let target_mode = if proof.is_some() {
                            self.field.successor(target, mode, &commits)
                        } else {
                            if let Some(committed) = self.field.committed(target, &commits) {
                                self.call_modes.push((target, committed));
                            }
                            mode
                        };
                        let location = ModeAddress { addr: target, mode: target_mode };
                        let called = proof.is_some()
                            && (item.called || mode == self.hint || target_mode != mode);
                        self.functions.push(Item { location, called });
                        callee.get_or_insert(location);
                    }
                }
                if let Some(proof) = &mut proof {
                    proof.record(item, len, flow, callee, self.hint, &self.ops, &mut self.pending);
                } else {
                    push_successors(item, &flow, &mut self.pending);
                }
            }
            if !proof.as_mut().is_some_and(|proof| proof.resume(&mut self.pending, &mut return_budget)) {
                break;
            }
        }
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct ModeAddress {
    addr: u64,
    mode: u32,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Item {
    location: ModeAddress,
    called: bool,
}

fn push_successors(item: Item, flow: &Classified, pending: &mut Vec<Item>) {
    push_targets(item, flow.branches().iter().chain(&flow.fall_through), pending);
}

fn push_targets<'a>(item: Item, targets: impl Iterator<Item = &'a u64>, pending: &mut Vec<Item>) {
    pending.extend(targets.map(|&addr| Item {
        location: ModeAddress { addr, ..item.location },
        ..item
    }));
}

struct ProofInsn {
    len: u32,
    called: bool,
    returns: bool,
    branches: SmallVec<[u64; 1]>,
    fall_through: Option<u64>,
}

impl ProofInsn {
    fn successors(&self) -> impl Iterator<Item = &u64> {
        self.branches.iter().chain(&self.fall_through)
    }
}

#[derive(Default)]
struct Proof {
    decoded: FxHashMap<ModeAddress, ProofInsn>,
    held: Vec<(ModeAddress, u64, ModeAddress)>,
    returns: ReturnSearch<ModeAddress>,
    has_alternate: bool,
}

impl Proof {
    fn revisit(&mut self, item: Item, pending: &mut Vec<Item>) -> bool {
        let Some(insn) = self.decoded.get_mut(&item.location) else { return false };
        if item.called && !insn.called {
            insn.called = true;
            push_targets(item, insn.successors(), pending);
        }
        true
    }

    fn record(
        &mut self,
        item: Item,
        len: u32,
        mut flow: Classified,
        callee: Option<ModeAddress>,
        hint: u32,
        ops: &[RawOp],
        pending: &mut Vec<Item>,
    ) {
        // Only a direct call names a callee whose return the walk can check.
        // An operation (`dmb`, `cpsid`) or an indirect call falls through, as
        // in the object walk; dropping it would leave the rest of an
        // alternate-mode body to decode in the input mode.
        if let Some(next) = flow.fall_through.filter(|&next| {
            !flow.calls().is_empty()
                && !ops.iter().any(|op| {
                    op.opcode == OpCode::CPUI_CBRANCH && absolute_branch_target(op) == Some(next)
                })
        }) {
            flow.fall_through = None;
            if let Some(callee) = callee {
                self.held.push((item.location, next, callee));
            }
        }
        push_successors(item, &flow, pending);
        self.has_alternate |= item.location.mode != hint;
        self.decoded.insert(item.location, ProofInsn {
            len,
            called: item.called,
            returns: return_evidence(flow.flow, false),
            branches: SmallVec::from_slice(flow.branches()),
            fall_through: flow.fall_through,
        });
    }

    /// Like the object walk, give callees a chance to establish a return.
    /// Unlike the object walk, an unresolved or budget-exhausted edge supplies
    /// no proof. Charge blocked-edge reconsideration against the same budget.
    fn resume(&mut self, pending: &mut Vec<Item>, budget: &mut usize) -> bool {
        self.held.retain(|&(caller, next, callee)| {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
            if !self.returns.find(callee, budget, false, |at, successors| {
                let Some(insn) = self.decoded.get(&at) else { return false };
                if insn.returns {
                    return true;
                }
                successors.extend(insn.successors().map(|&addr| ModeAddress { addr, ..at }));
                false
            }) {
                return *budget != 0;
            }
            let insn = self.decoded.get_mut(&caller).expect("held caller is decoded");
            insn.fall_through = Some(next);
            pending.push(Item {
                location: ModeAddress { addr: next, ..caller }, called: insn.called,
            });
            false
        });
        !pending.is_empty()
    }

    /// A seed's initial hint is weaker than a direct call's mode. When two
    /// call-backed instruction spans overlap, retain the hint there rather
    /// than treating the opposite-mode decode as the only one with evidence.
    fn mode_paints(
        self,
        coverage: &[(u64, u64)],
        hint: u32,
        entries: &[u64],
        seed_alt: &[(u64, u64)],
    ) -> Vec<ContextPaint> {
        if !self.has_alternate {
            return Vec::new();
        }
        let mut hint_spans = Vec::new();
        let mut alternate = Vec::new();
        for (at, insn) in self.decoded {
            if !insn.called {
                continue;
            }
            let spans = if at.mode == hint { &mut hint_spans } else { &mut alternate };
            spans.push((at.addr, at.addr + u64::from(insn.len)));
        }
        if alternate.is_empty() {
            return Vec::new();
        }
        merge_spans(&mut hint_spans);
        alternate.sort_unstable();
        let mut opposing = hint_spans.iter().copied().peekable();
        alternate.retain(|&(start, end)| {
            while opposing.peek().is_some_and(|&(_, hi)| hi <= start) {
                opposing.next();
            }
            !opposing.peek().is_some_and(|&(lo, _)| lo < end)
        });
        merge_sorted_spans(&mut alternate);
        bridge_gaps(&mut alternate, &hint_spans, entries, coverage);
        let mut paints = Vec::new();
        for (addr, end) in alternate {
            paints.push(ContextPaint { addr, end: Some(end), var: "TMode", value: hint ^ 1 });
            if in_exec(coverage, end) && !painted(seed_alt, end) {
                paints.push(ContextPaint { addr: end, end: Some(end + 1), var: "TMode", value: hint });
            }
        }
        paints
    }
}

/// The walk never decodes code reached only through a computed branch, such
/// as the cases of an A32 `add pc, pc, rN` or a Thumb `tbb` table. Join two
/// opposite-mode spans across a gap that holds no input-mode instruction a
/// call reached and no entry, so such a body keeps the mode of its function.
fn bridge_gaps(spans: &mut Vec<(u64, u64)>, hint_spans: &[(u64, u64)], entries: &[u64], coverage: &[(u64, u64)]) {
    let mut used = 0;
    for i in 0..spans.len() {
        let (start, end) = spans[i];
        if used != 0 {
            let gap = spans[used - 1].1..start;
            let hint = hint_spans.partition_point(|&(_, hi)| hi <= gap.start);
            let entry = entries.partition_point(|&addr| addr < gap.start);
            if hint_spans.get(hint).is_none_or(|&(lo, _)| lo >= gap.end)
                && entries.get(entry).is_none_or(|&addr| addr >= gap.end)
                && contains_span(coverage, gap.start, gap.end - gap.start)
            {
                spans[used - 1].1 = end;
                continue;
            }
        }
        spans[used] = (start, end);
        used += 1;
    }
    spans.truncate(used);
}

/// The private sweep's commits no longer split the program context, so a mode
/// the decompiler later commits at a call target would carry on to the next
/// explicitly set address, across every function after it. Set the input mode
/// explicitly at each entry outside an opposite-mode span, so such a commit
/// stops at the next entry.
fn push_entry_stops(
    entries: &[u64],
    alternate: &[(u64, u64)],
    coverage: &[(u64, u64)],
    hint: u32,
    paints: &mut Vec<ContextPaint>,
) {
    for &entry in entries {
        if !painted(alternate, entry) && in_exec(coverage, entry) {
            paints.push(ContextPaint { addr: entry, end: Some(entry + 1), var: "TMode", value: hint });
        }
    }
}

/// The sorted opposite-mode spans of `paints`.
fn alternate_spans(paints: &[ContextPaint], hint: u32) -> Vec<(u64, u64)> {
    paints
        .iter()
        .filter(|paint| paint.value != hint)
        .filter_map(|paint| Some((paint.addr, paint.end?)))
        .collect()
}

fn painted(alternate: &[(u64, u64)], addr: u64) -> bool {
    let index = alternate.partition_point(|&(lo, _)| lo <= addr);
    index != 0 && addr < alternate[index - 1].1
}

fn contains_span(coverage: &[(u64, u64)], addr: u64, len: u64) -> bool {
    let index = coverage.partition_point(|&(lo, _)| lo <= addr);
    index != 0 && addr.checked_add(len).is_some_and(|end| end <= coverage[index - 1].1)
}

fn proof_coverage(ranges: &[(u64, u64)]) -> Cow<'_, [(u64, u64)]> {
    if ranges.len() <= 1 {
        return Cow::Borrowed(ranges);
    }
    let mut coverage = ranges.to_vec();
    merge_spans(&mut coverage);
    Cow::Owned(coverage)
}

fn merge_spans(spans: &mut Vec<(u64, u64)>) {
    spans.sort_unstable();
    merge_sorted_spans(spans);
}

fn merge_sorted_spans(spans: &mut Vec<(u64, u64)>) {
    let mut used = 0;
    for i in 0..spans.len() {
        let (start, end) = spans[i];
        if used != 0 && start <= spans[used - 1].1 {
            spans[used - 1].1 = spans[used - 1].1.max(end);
        } else {
            spans[used] = (start, end);
            used += 1;
        }
    }
    spans.truncate(used);
}
