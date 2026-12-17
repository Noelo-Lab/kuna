//! The function-extent generator — the code units the FID hasher fingerprints.
//!
//! Ghidra hashes `func.getBody()`: the address set the FunctionManager recorded as
//! the function's body, iterated as instructions in ascending address order
//! (`FunctionBodyFunctionExtentGenerator`). kuna's program model has function
//! **entries**, not bodies, so this module defines the extent explicitly and both
//! sides of a match use it — the builder that fingerprints a library function and
//! the pass that fingerprints the same function in a stripped image. A single
//! instruction of disagreement makes the hashes differ and the lookup miss
//! silently, so the shared definition is the whole point of this module.
//!
//! Walk direct branches, fall-through and complete jump tables from the entry.
//! This keeps reachable code after an earlier return without absorbing padding
//! or interleaved code. [`ExtentBound`] says where the walk stops. A jump through a
//! pointer at a fixed address, such as an import slot, leaves the function; any
//! other unresolved computed jump makes the whole fingerprint unavailable.
//!
//! # Origin (upstream Ghidra)
//!
//! - `Ghidra/Features/FunctionID/src/main/java/ghidra/feature/fid/hash/FunctionBodyFunctionExtentGenerator.java`
//! - `.../hash/FunctionExtentGenerator.java` — the strategy interface.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::Translate;

use crate::listing::classify::{classify, Classified};
use crate::listing::decode::decode_one;
use crate::listing::model::RawOp;
use crate::listing::BoundedSwitches;

/// One decoded instruction in a function's extent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtentInsn {
    pub addr: u64,
    pub len: u32,
    /// The instruction calls, or jumps to another function's entry (a tail
    /// call, which Ghidra's flow override also counts as a call).
    pub is_call: bool,
    /// The instruction is a return / unconditional branch out (the builder sets
    /// [`FLAG_HAS_TERMINATOR`](crate::fid::db::FLAG_HAS_TERMINATOR) from it).
    pub is_terminal: bool,
}

const MAX_EXTENT_WORK: u32 = 1 << 20;

/// A function's address-ordered instructions, and the addresses it calls or
/// tail-jumps to.
#[derive(Debug, Default)]
pub struct Extent {
    pub insns: Vec<ExtentInsn>,
    pub callees: Vec<u64>,
}

/// Where a body ends.
#[derive(Clone, Copy)]
pub(super) enum ExtentBound<'a> {
    /// Below the next function's entry. A branch to it or past it, or before the
    /// body's own entry, is a tail call.
    Next(Option<u64>),
    /// At any function's entry, as Ghidra's bodies do: code the body branches to past
    /// a function in its middle, such as an exception funclet, is still its own.
    Entries {
        /// Every function's entry, in order.
        all: &'a [u64],
        /// A body of more instructions than this is not fingerprinted.
        limit: u32,
    },
}

impl ExtentBound<'_> {
    /// Whether `target` cannot belong to the body entered at `entry`.
    fn is_outside(self, entry: u64, target: u64) -> bool {
        match self {
            Self::Next(end) => target < entry || end.is_some_and(|n| target >= n),
            Self::Entries { all, .. } => target != entry && all.binary_search(&target).is_ok(),
        }
    }

    /// Whether a function starts between a jump at `from` and its `target`. Such an
    /// unconditional jump is a tail call to a function no one listed, unless a
    /// conditional branch of the body also reaches the target.
    fn is_crossed(self, entry: u64, from: u64, target: u64) -> bool {
        let Self::Entries { all, .. } = self else { return false };
        target < entry || all.get(all.partition_point(|&at| at <= from)).is_some_and(|&next| next <= target)
    }
}

/// True for a jump through a pointer at a fixed address: an import slot or a
/// function-pointer variable. It transfers to another function, never to a case.
fn reads_fixed_slot(op: &RawOp, code_space: &Rc<AddrSpace>) -> bool {
    op.in0.as_ref().and_then(|slot| slot.space.as_ref()).is_some_and(|space| Rc::ptr_eq(space, code_space))
}

/// What the walk reads of one decoded instruction.
pub(super) struct Step {
    pub(super) len: u32,
    pub(super) flow: Classified,
    /// A computed jump whose targets must be proven.
    pub(super) dispatches: bool,
    /// A call or jump whose target is computed, not read from a fixed slot.
    pub(super) computed: bool,
    /// A write to memory, as a `push` is.
    pub(super) stores: bool,
}

impl Step {
    pub(super) fn new(ops: &[RawOp], vma: u64, len: u32, code_space: &Rc<AddrSpace>) -> Self {
        let computed_by = |opcode| ops.iter().any(|op| op.opcode == opcode && !reads_fixed_slot(op, code_space));
        let dispatches = computed_by(OpCode::CPUI_BRANCHIND);
        let computed = dispatches || computed_by(OpCode::CPUI_CALLIND);
        let stores = ops.iter().any(|op| op.opcode == OpCode::CPUI_STORE);
        Self { len, flow: classify(ops, vma, len), dispatches, computed, stores }
    }

    pub(super) fn decode(translate: &dyn Translate, vma: u64, code_space: &Rc<AddrSpace>) -> Option<Self> {
        let dec = decode_one(translate, vma, code_space, false, false).ok()?;
        Some(Self::new(&dec.ops, vma, dec.len, code_space))
    }
}

/// Object walks may reach another executable section; raw walks are bounded
/// by the entry's mapped byte range, including for direct branches.
#[derive(Clone, Copy)]
pub(super) enum ExtentCoverage<'a> {
    Object(&'a [(u64, u64)]),
    Raw((u64, u64)),
}

impl ExtentCoverage<'_> {
    fn range_end(self, addr: u64) -> Option<u64> {
        let ranges = match self {
            Self::Object(ranges) => ranges,
            Self::Raw((lo, hi)) => return (lo <= addr && addr < hi).then_some(hi),
        };
        let index = ranges.partition_point(|&(lo, _)| lo <= addr);
        ranges[..index].iter().rev().find_map(|&(_, hi)| (addr < hi).then_some(hi))
    }

    fn outside_error(self) -> &'static str {
        match self {
            Self::Object(_) => "extent_outside_executable",
            Self::Raw(_) => "extent_outside_image",
        }
    }
}

/// Return the complete, address-ordered instruction body, or a reason it cannot
/// be fingerprinted. `step` decodes one instruction of the walk. Callers can reuse
/// the lazily loaded switch metadata.
pub(super) fn decode_extent(
    arch: &Architecture,
    translate: &dyn Translate,
    step: &mut dyn FnMut(u64) -> Option<Step>,
    entry: u64,
    bound: ExtentBound<'_>,
    coverage: ExtentCoverage<'_>,
    is_function: &dyn Fn(u64) -> bool,
    code_space: &Rc<AddrSpace>,
    switches: &OnceCell<Option<BoundedSwitches>>,
) -> Result<Extent, &'static str> {
    let mut extent = Vec::new();
    let mut callees = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![entry];
    let mut dispatches = Vec::new();
    let mut branch_entries = Vec::new();
    let mut proven_chains = Vec::new();
    let mut deferred = Vec::new();
    let (end, mut work) = match bound {
        ExtentBound::Next(end) => (end, MAX_EXTENT_WORK),
        ExtentBound::Entries { limit, .. } => (None, limit),
    };
    let outside = |target| bound.is_outside(entry, target);
    let mut crossings = Vec::new();
    loop {
        while let Some(vma) = pending.pop() {
            let range_end = coverage.range_end(vma).ok_or_else(|| coverage.outside_error())?;
            if outside(vma) || !seen.insert(vma) {
                continue;
            }
            work = work.checked_sub(1).ok_or("extent_limit")?;
            let Step { len, flow: cls, dispatches: computed, .. } = step(vma).ok_or("extent_decode_failed")?;
            let insn_end = vma.checked_add(u64::from(len)).ok_or("extent_decode_failed")?;
            if insn_end > range_end {
                return Err(coverage.outside_error());
            }
            if len == 0 || end.is_some_and(|n| insn_end > n) {
                return Err("extent_decode_failed");
            }
            let called = callees.len();
            callees.extend(cls.calls().iter().copied());
            if cls.fall_through.is_none() {
                callees.extend(cls.branches().iter().copied().filter(|&to| outside(to) && is_function(to)));
            }
            extent.push(ExtentInsn {
                addr: vma,
                len,
                is_call: cls.flow.is_call || callees.len() > called,
                is_terminal: cls.flow.is_terminal,
            });
            if !cls.flow.is_terminal {
                pending.extend(cls.fall_through);
            }
            branch_entries.extend(cls.branches().iter().copied());
            if let (None, &[target]) = (cls.fall_through, cls.branches()) {
                if !outside(target) && bound.is_crossed(entry, vma, target) {
                    crossings.push((vma, target));
                    continue;
                }
            }
            // A direct branch outside the object's ownership bounds is a tail
            // transfer. Raw input must still be able to account for its target.
            pending.extend(cls.branches().iter().copied().filter(|&target| {
                matches!(coverage, ExtentCoverage::Raw(_)) || !outside(target)
            }));
            if computed {
                dispatches.push(vma);
            }
        }
        if dispatches.is_empty() {
            break;
        }

        // The solver slices through already-decoded predecessors. Finish all
        // direct paths first, and retry a pending dispatch if another switch
        // opens up more of its predecessors.
        let tables = switches.get_or_init(|| BoundedSwitches::from_loader(arch, code_space))
            .as_ref().ok_or("unresolved_computed_jump")?;
        for dispatch in dispatches.drain(..) {
            work = work.checked_sub(1).ok_or("extent_limit")?;
            if let Some((start, targets)) = tables.prove_targets(arch, translate, code_space, &seen, dispatch) {
                if targets.iter().any(|&target| coverage.range_end(target).is_none()) {
                    return Err(coverage.outside_error());
                }
                if targets.iter().any(|&target| outside(target)) {
                    return Err("unresolved_computed_jump");
                }
                proven_chains.push((start, dispatch));
                branch_entries.extend(targets.iter().copied());
                for target in targets.into_iter().filter(|target| !seen.contains(target)) {
                    if pending.len() >= work as usize {
                        return Err("extent_limit");
                    }
                    pending.push(target);
                }
            } else {
                deferred.push(dispatch);
            }
        }
        if pending.is_empty() && !deferred.is_empty() {
            return Err("unresolved_computed_jump");
        }
        std::mem::swap(&mut dispatches, &mut deferred);
    }
    // The compare and dispatch must form one single-entry chain. Case bodies
    // from a switch discovered later can introduce new incoming edges, so
    // validate only after every reachable direct and computed edge is known.
    if !proven_chains.is_empty() {
        branch_entries.push(entry);
        branch_entries.sort_unstable();
        if proven_chains.into_iter().any(|(start, dispatch)| {
            let after_start = branch_entries.partition_point(|&target| target <= start);
            branch_entries.get(after_start).is_some_and(|&target| target <= dispatch)
        }) {
            return Err("unresolved_computed_jump");
        }
    }
    extent.sort_unstable_by_key(|insn| insn.addr);
    for (from, target) in crossings.into_iter().filter(|(_, target)| !seen.contains(target)) {
        callees.push(target);
        if let Ok(at) = extent.binary_search_by_key(&from, |insn| insn.addr) {
            extent[at].is_call = true;
        }
    }
    if extent.windows(2).any(|pair| pair[0].addr + u64::from(pair[0].len) > pair[1].addr) {
        return Err("extent_decode_failed");
    }
    Ok(Extent { insns: extent, callees })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_bounded_by_entries_keeps_the_code_past_a_function_in_its_middle() {
        let next = ExtentBound::Next(Some(0x1040));
        let entries = ExtentBound::Entries { all: &[0x1000, 0x1040, 0x1060], limit: 100 };
        for (target, past_next, past_entries) in
            [(0x1000, false, false), (0x1020, false, false), (0x1040, true, true), (0x1050, true, false), (0xff0, true, false)]
        {
            assert_eq!(next.is_outside(0x1000, target), past_next, "{target:#x}");
            assert_eq!(entries.is_outside(0x1000, target), past_entries, "{target:#x}");
        }
        assert!(!next.is_crossed(0x1000, 0x1010, 0x1050));
        assert!(!entries.is_crossed(0x1000, 0x1010, 0x1020));
        assert!(entries.is_crossed(0x1000, 0x1010, 0x1050));
        assert!(entries.is_crossed(0x1000, 0x1010, 0xff0));
        assert!(!entries.is_crossed(0x1000, 0x1050, 0x1010), "a jump back from past the funclet");
    }

    #[test]
    fn extent_insn_carries_the_facts_the_hasher_and_flags_need() {
        let insn = ExtentInsn { addr: 0x1000, len: 5, is_call: true, is_terminal: false };
        assert_eq!(insn.addr, 0x1000);
        assert_eq!(insn.len, 5);
        assert!(insn.is_call);
        assert!(!insn.is_terminal);
    }
}
