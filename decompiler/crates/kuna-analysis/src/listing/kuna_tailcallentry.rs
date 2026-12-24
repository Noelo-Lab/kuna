//! Tail-call function-entry recovery (`tailcallentry`) — the Listing walk's
//! missing notion of a tail call.
//!
//! # The gap
//!
//! [`super::walk`] makes a new function entry at a CALL target and treats every
//! other flow target as a *same-function successor* (`walk.rs` "Branch target →
//! same-function successor"). A routine reached only by a tail `B` is therefore
//! absorbed into whichever function branched to it and never becomes a function
//! of its own: on the ARM Cortex-M corpus that is 513 missed entries, 17.4% of
//! the whole ARM entry-recall gap (`docs/features/arm-entry-granularity/`).
//!
//! # Why this is a post-walk pass and not a change to the walk
//!
//! Splitting at a tail call **cannot change which instructions the walk
//! decodes**. Write the walk as its closure: `I` is the decoded-instruction set,
//! `F` the function-entry set; every `e ∈ F` is decoded, every non-call flow
//! target of an `i ∈ I` joins `I`, every call target joins `F`. Moving a
//! tail-call target from `I` to `F` leaves the closure fixed, because `F ⊆ I` —
//! a function entry is walked, so it is decoded either way. The split is
//! therefore purely additive on `F`, and computing it *after* the walk gives the
//! model complete predecessor and region information instead of whatever the
//! worklist order happened to expose.
//!
//! That is what makes "this option can never remove an entry" a property of the
//! wiring rather than of a heuristic: `passes.rs` never rebuilds the Listing, so
//! `funcdisc_recursive`, `aif` and every other consumer see byte-identical
//! input.
//!
//! # The precision model: region containment
//!
//! The naive rule — split at every unconditional-branch target whose predecessor
//! ends the flow — measures 39% precision and splits 55% of the time, because it
//! cannot tell a tail call from a rotated loop head. Four guards, each measured
//! on the corpus (`docs/features/tailcallentry/`), take that to 94.6% with zero
//! split bodies:
//!
//! 1. [`Guard::ImpurePredecessor`] — every predecessor of the target must be an
//!    unconditional branch. A fall-through or conditional-branch predecessor
//!    means the caller's straight-line code runs into the target, which is
//!    ordinary intra-function flow.
//! 2. [`Guard::InCallerRegion`] — the branch must leave the caller's
//!    entry-ordered region ([`Listing::function_containing`]), i.e. at least one
//!    *other* discovered function entry lies between the branch and its target.
//!    This is the containment fact, and the ablation says it is the load-bearing
//!    one: dropping it costs 43 points of precision (94.6% → 51.5%) and splits
//!    514 real bodies.
//! 3. [`Guard::NotTerminating`] — the target's flow region must reach a `RETURN`
//!    or a computed jump. Terminating-routine validity, without the length floor
//!    a one-instruction `bx lr` handler cannot pass.
//! 4. [`Guard::EpilogueStart`] — the target must not open with a stack restore.
//!    A function does not begin by tearing down a frame it never built; such a
//!    target is the caller's shared epilogue.
//!
//! # i386
//!
//! MSVC's startup is the plain case: the entry point is `call
//! __security_init_cookie ; jmp __scrt_common_main_seh`, and nothing else names
//! that function. But MSVC also keeps blocks of one function apart from its
//! straight line and jumps between them, and protectors jump anywhere, so four
//! things are read more strictly:
//!
//! - an entry bounds a region only where something vouches for it, a symbol,
//!   another oracle or a direct call, and not where the walk was merely seeded
//!   by a prologue pattern or by the gap walk's guess, even one that another
//!   guess calls. Nor does a `__finally` body the function calls and
//!   jumps over ([`jumped_over_funclet`]);
//! - the target must not use or tear down a stack frame it never built
//!   ([`super::kuna_foreignframe`]);
//! - the target must not be code behind a call of the very routine that jumps to
//!   it ([`reenters_caller`]), nor go back into the middle of the function that
//!   jumps to it ([`rejoins_caller`]), as a block laid out behind other functions
//!   does.
//!
//! 32-bit ARM and i386 only. The other architectures are a strict no-op: the
//! mechanism is architecture-neutral, the evidence is not.

use std::collections::{BTreeMap, BTreeSet};

use super::kuna_foreignframe::FrameInsn;
use super::{FlowKind, Insn, Listing, RefKind};

/// Instruction cap on a speculative region closure (`followSubFlows`' 4000).
const MAX_REGION_INSNS: usize = 4000;

/// The longest x86 instruction.
const MAX_X86_INSN: u64 = 15;

/// Why a candidate tail-call target was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// Some predecessor of the target is not an unconditional branch.
    ImpurePredecessor,
    /// Some branch site does not leave its own entry-ordered function region.
    InCallerRegion,
    /// The target's flow region never reaches a `RETURN` / computed jump.
    NotTerminating,
    /// The target opens with a stack restore (the caller's shared epilogue).
    EpilogueStart,
}

/// The accepted tail-call function entries, address-sorted.
///
/// `guessed` holds the functions only the gap walk proposed. One it planted inside
/// a body would make that body's loop branches cross a boundary, so on ARM such an
/// entry bounds a region only when a call reaches it, or for a branch that shows it
/// is a tail call ([`opens_frame`], [`closed_frame`]).
///
/// `vouched` holds the starts another oracle gives, which bound a region on i386. A
/// guess bounds none there ([`accepted_i386`]).
///
/// 32-bit ARM and i386; a strict no-op on every other architecture, and on a
/// Listing built without the reference model or the disassembly text —
/// [`predecessors_are_branches`] and [`restores_frame`] are satisfied by an absent
/// model rather than by evidence, so the precondition is structural and not left to
/// the caller's gate.
pub fn tail_call_entries(
    file: &object::File,
    listing: &Listing,
    guessed: &BTreeSet<u64>,
    vouched: &BTreeSet<u64>,
) -> Vec<u64> {
    use object::read::Object;
    if !listing.has_refs() || !listing.has_assembly() {
        return Vec::new();
    }
    match file.architecture() {
        object::Architecture::Arm => accepted(listing, guessed),
        object::Architecture::I386 => accepted_i386(listing, guessed, vouched),
        _ => Vec::new(),
    }
}

fn accepted(listing: &Listing, guessed: &BTreeSet<u64>) -> Vec<u64> {
    let entries: Vec<u64> = listing.functions().map(|(&a, _)| a).collect();
    let bounds = listing.attested_functions(guessed);
    branch_targets(listing, &entries)
        .into_iter()
        .filter(|(target, srcs)| {
            let call = opens_frame(listing, *target) || srcs.iter().all(|&src| closed_frame(listing, src));
            probe(listing, if call { &entries } else { &bounds }, *target, srcs).is_ok()
        })
        .map(|(target, _)| target)
        .collect()
}

/// [`accepted`] on i386, where neither a guess nor a function nothing vouches for
/// bounds a region. A guess is no owner of the code behind it either: a routine that
/// is read for its calls or its blocks is one the program names.
fn accepted_i386(listing: &Listing, guessed: &BTreeSet<u64>, vouched: &BTreeSet<u64>) -> Vec<u64> {
    let all: Vec<u64> = listing.functions().map(|(&a, _)| a).collect();
    let entries: Vec<u64> = all.iter().copied().filter(|e| !guessed.contains(e)).collect();
    let bounds: Vec<u64> = entries
        .iter()
        .copied()
        .filter(|&e| is_vouched_for(listing, vouched, e) && !jumped_over_funclet(listing, &entries, e))
        .collect();
    branch_targets(listing, &all)
        .into_iter()
        .filter(|(target, srcs)| probe(listing, &bounds, *target, srcs).is_ok())
        .filter(|(target, srcs)| {
            !(foreign_frame(listing, *target)
                || reenters_caller(listing, &entries, *target, srcs)
                || rejoins_caller(listing, &bounds, *target, srcs))
        })
        .map(|(target, _)| target)
        .collect()
}

/// True iff a symbol, another oracle or a direct call says a function starts at
/// `entry`.
fn is_vouched_for(listing: &Listing, vouched: &BTreeSet<u64>, entry: u64) -> bool {
    vouched.contains(&entry)
        || listing.function_at(entry).is_some_and(|f| f.from_symbol)
        || listing.is_called(entry)
}

/// Every unconditional-branch target that is a decoded instruction and not
/// already a function entry, keyed by target with all of its branch sites.
fn branch_targets(listing: &Listing, entries: &[u64]) -> BTreeMap<u64, Vec<u64>> {
    let known: BTreeSet<u64> = entries.iter().copied().collect();
    let mut out: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (&vma, insn) in listing.instructions() {
        if insn.flow.kind != FlowKind::UnconditionalBranch || insn.flow.is_call {
            continue;
        }
        for &t in insn.branches() {
            if t != vma && !known.contains(&t) && listing.is_instruction_start(t) {
                out.entry(t).or_default().push(vma);
            }
        }
    }
    out
}

/// The whole acceptance predicate, returning the [`Guard`] that rejected.
fn probe(
    listing: &Listing,
    entries: &[u64],
    target: u64,
    srcs: &[u64],
) -> Result<(), Guard> {
    if !predecessors_are_branches(listing, target) {
        return Err(Guard::ImpurePredecessor);
    }
    if srcs.iter().any(|&src| in_caller_region(entries, src, target)) {
        return Err(Guard::InCallerRegion);
    }
    if listing.instruction_at(target).is_some_and(|i| restores_frame(i)) {
        return Err(Guard::EpilogueStart);
    }
    if !terminates(listing, target) {
        return Err(Guard::NotTerminating);
    }
    Ok(())
}

/// True iff every reference into `target` is an unconditional branch — no
/// fall-through and no conditional-branch predecessor.
fn predecessors_are_branches(listing: &Listing, target: u64) -> bool {
    listing.refs_to(target).iter().all(|r| {
        r.kind == RefKind::Code
            && listing.instruction_at(r.from).is_some_and(|i| {
                i.fall_through != Some(target)
                    && (!i.branches().contains(&target)
                        || (i.flow.kind == FlowKind::UnconditionalBranch && !i.flow.is_call))
            })
    })
}

/// True iff `target` lies inside the entry-ordered region of the function
/// containing `src` — the branch crosses no discovered function boundary.
fn in_caller_region(entries: &[u64], src: u64, target: u64) -> bool {
    let Some(caller) = region_of(entries, src) else { return true };
    target > caller && next_entry(entries, caller).is_none_or(|hi| target < hi)
}

/// The greatest function entry `<= vma` (the entry-ordered region key, the same
/// granularity [`Listing::function_containing`] reads).
fn region_of(entries: &[u64], vma: u64) -> Option<u64> {
    match entries.binary_search(&vma) {
        Ok(i) => Some(entries[i]),
        Err(0) => None,
        Err(i) => Some(entries[i - 1]),
    }
}

fn next_entry(entries: &[u64], entry: u64) -> Option<u64> {
    match entries.binary_search(&entry) {
        Ok(i) => entries.get(i + 1).copied(),
        Err(i) => entries.get(i).copied(),
    }
}

/// True iff the flow region reachable from `target` reaches a `RETURN` or a
/// computed jump — terminating-routine validity, with no length floor.
fn terminates(listing: &Listing, target: u64) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![target];
    while let Some(vma) = work.pop() {
        if !seen.insert(vma) || seen.len() >= MAX_REGION_INSNS {
            continue;
        }
        let Some(i) = listing.instruction_at(vma) else { continue };
        if matches!(i.flow.kind, FlowKind::Return | FlowKind::ComputedJump) {
            return true;
        }
        work.extend(i.branches().iter().copied());
        work.extend(i.fall_through);
    }
    false
}

/// True iff the instruction restores the stack frame (`POP` / `VPOP` /
/// `LDM SP!` / `ADD SP`) — an epilogue, never a function start.
fn restores_frame(i: &Insn) -> bool {
    let m = i.mnemonic.to_ascii_lowercase();
    let o = i.operands.to_ascii_lowercase();
    match m.split('.').next().unwrap_or("") {
        "pop" | "vpop" => true,
        "ldmia" | "ldm" | "ldmfd" => o.starts_with("sp!"),
        "add" | "adds" => o.starts_with("sp"),
        _ => false,
    }
}

/// True iff the function entry `entry` is a block its neighbour jumps over and
/// calls, the form MSVC gives a `__finally` body: `call L ; jmp end ; L: ... ;
/// ret ; end:`. The jump does not leave the function.
fn jumped_over_funclet(listing: &Listing, entries: &[u64], entry: u64) -> bool {
    let Some(owner) = entry.checked_sub(1).and_then(|before| region_of(entries, before)) else { return false };
    listing.instruction_before(entry).is_some_and(|i| {
        i.addr + u64::from(i.len) == entry && i.flow.kind == FlowKind::UnconditionalBranch && !i.flow.is_call
    }) && listing.refs_to(entry).iter().any(|r| r.kind == RefKind::Call && owner <= r.from && r.from < entry)
}

/// True iff a routine that branches to `target` returns that way: it drops its
/// return address and jumps behind a call of it, over a few bytes nothing executes
/// (`call L ; db 0x39 ; target:`). `target` is then the middle of the function that
/// makes the call.
fn reenters_caller(listing: &Listing, entries: &[u64], target: u64, srcs: &[u64]) -> bool {
    let behind = |call: u64| {
        let len = listing.instruction_at(call).map_or(0, |i| u64::from(i.len));
        target.checked_sub(call + len).is_some_and(|over| over < MAX_X86_INSN)
    };
    srcs.iter().filter_map(|&src| region_of(entries, src)).any(|routine| {
        listing.refs_to(routine).iter().any(|r| r.kind == RefKind::Call && behind(r.from))
    })
}

/// True iff the code at `target` goes on, past its calls and short of any other
/// function's start, to the middle of a function that branched to it.
fn rejoins_caller(listing: &Listing, entries: &[u64], target: u64, srcs: &[u64]) -> bool {
    let callers: BTreeSet<u64> = srcs.iter().filter_map(|&src| region_of(entries, src)).collect();
    let mut seen = BTreeSet::new();
    let mut work = vec![target];
    while let Some(vma) = work.pop() {
        if entries.binary_search(&vma).is_ok() || seen.len() >= MAX_REGION_INSNS || !seen.insert(vma) {
            continue;
        }
        if region_of(entries, vma).is_some_and(|owner| callers.contains(&owner)) {
            return true;
        }
        let Some(i) = listing.instruction_at(vma) else { continue };
        work.extend(i.branches().iter().copied());
        work.extend(i.fall_through);
    }
    false
}

/// True iff the i386 code at `target` uses or tears down a frame it never built
/// ([`super::kuna_foreignframe`]): a block of the function that branched to it.
fn foreign_frame(listing: &Listing, target: u64) -> bool {
    super::kuna_foreignframe::foreign_frame(target, |at| {
        let i = listing.instruction_at(at)?;
        let next = i.fall_through.into_iter().chain(i.branches().iter().copied());
        Some(FrameInsn::new(&i.mnemonic, &i.operands, i.flow.kind, i.flow.is_call, next))
    })
}

/// How many instructions at a function's start may come before its frame push.
const FRAME_PUSH_WINDOW: usize = 4;

/// Whether the straight-line code at `target` pushes registers, as a function's
/// first instructions do and a loop head's do not.
fn opens_frame(listing: &Listing, target: u64) -> bool {
    std::iter::successors(listing.instruction_at(target), |i| {
        (i.flow.kind == FlowKind::Fallthrough).then(|| listing.instruction_at(i.fall_through?)).flatten()
    })
    .take(FRAME_PUSH_WINDOW)
    .any(|i| match i.mnemonic.split('.').next().unwrap_or("") {
        "push" => true,
        "stmdb" | "stmfd" => i.operands.starts_with("sp!"),
        _ => false,
    })
}

/// Whether the instruction before the branch at `src` restores the return address
/// into `lr`, which only a tail call or a `bx lr` follows.
fn closed_frame(listing: &Listing, src: u64) -> bool {
    listing.instruction_before(src).is_some_and(|i| {
        i.fall_through == Some(src) && restores_frame(i) && i.operands.trim_end_matches('}').ends_with("lr")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<u64> {
        vec![0x100, 0x200, 0x300]
    }

    #[test]
    fn region_lookup_is_entry_ordered() {
        let e = entries();
        assert_eq!(region_of(&e, 0x0ff), None);
        assert_eq!(region_of(&e, 0x100), Some(0x100));
        assert_eq!(region_of(&e, 0x1ff), Some(0x100));
        assert_eq!(region_of(&e, 0x300), Some(0x300));
        assert_eq!(next_entry(&e, 0x100), Some(0x200));
        assert_eq!(next_entry(&e, 0x300), None);
    }

    /// The containment guard: a branch that stays inside its own region is
    /// intra-function flow; one that crosses a discovered entry is a tail call.
    #[test]
    fn containment_is_the_region_crossing() {
        let e = entries();
        assert!(in_caller_region(&e, 0x110, 0x180), "same region ⇒ not a tail call");
        assert!(!in_caller_region(&e, 0x110, 0x280), "crosses 0x200 ⇒ tail call");
        assert!(!in_caller_region(&e, 0x310, 0x180), "backward across entries");
        assert!(in_caller_region(&e, 0x310, 0x380), "last region has no upper bound");
        assert!(in_caller_region(&e, 0x010, 0x080), "no containing entry ⇒ reject");
    }

    fn insn(mnemonic: &str, operands: &str) -> Insn {
        Insn {
            addr: 0,
            len: 2,
            call_count: 0,
            fall_through: None,
            flow: Default::default(),
            flows: Vec::new(),
            mnemonic: mnemonic.into(),
            operands: operands.into(),
            pcode: None,
        }
    }

    /// `worker` at 0x100 loops from 0x120 back to 0x108. The gap walk's guess at
    /// 0x118, a block of that loop, is no function boundary the loop crosses; a
    /// function the walk found there is one.
    #[test]
    fn a_guessed_entry_is_no_boundary() {
        use super::super::{DiscoveredFunction, FlowType};
        let flow = |kind| FlowType { kind, ..Default::default() };
        let at = |addr, kind, flows: &[u64]| {
            let falls = kind == FlowKind::Fallthrough;
            let i = insn("", "");
            (addr, Insn { addr, len: 8, fall_through: falls.then_some(addr + 8), flow: flow(kind), flows: flows.to_vec(), ..i })
        };
        let insns = [
            at(0x100, FlowKind::Fallthrough, &[]),
            at(0x108, FlowKind::Fallthrough, &[]),
            at(0x110, FlowKind::Return, &[]),
            at(0x118, FlowKind::Fallthrough, &[]),
            at(0x120, FlowKind::UnconditionalBranch, &[0x108]),
        ];
        let func = |entry| {
            (entry, DiscoveredFunction { entry, name: None, from_symbol: false, has_no_return: false, call_fixup: None })
        };
        let l = Listing::from_partition(insns.into_iter().collect(), [0x100, 0x118].map(func).into(), vec![(0, u64::MAX)]);
        assert_eq!(accepted(&l, &BTreeSet::new()), vec![0x108]);
        assert!(accepted(&l, &BTreeSet::from([0x118])).is_empty());
    }

    /// `_vfprintf_r` at 0x100 tail-calls `__sbprintf` at 0x118, past a guess at
    /// 0x110. Either the callee's frame push or the caller's restored `lr` says
    /// the branch leaves the function.
    #[test]
    fn a_tail_call_crosses_a_guessed_entry() {
        use super::super::{DiscoveredFunction, FlowType};
        let flow = |kind| FlowType { kind, ..Default::default() };
        let l = |before: (&str, &str), first: (&str, &str)| {
            let at = |addr, text: (&str, &str), kind, flows: &[u64]| {
                let falls = kind == FlowKind::Fallthrough;
                let i = insn(text.0, text.1);
                (addr, Insn { addr, len: 8, fall_through: falls.then_some(addr + 8), flow: flow(kind), flows: flows.to_vec(), ..i })
            };
            let insns = [
                at(0x100, before, FlowKind::Fallthrough, &[]),
                at(0x108, ("b.w", "0x118"), FlowKind::UnconditionalBranch, &[0x118]),
                at(0x110, ("bx", "lr"), FlowKind::Return, &[]),
                at(0x118, first, FlowKind::Fallthrough, &[]),
                at(0x120, ("bx", "lr"), FlowKind::Return, &[]),
            ];
            let func = |entry| {
                (entry, DiscoveredFunction { entry, name: None, from_symbol: false, has_no_return: false, call_fixup: None })
            };
            Listing::from_partition(insns.into_iter().collect(), [0x100, 0x110].map(func).into(), vec![(0, u64::MAX)])
        };
        let guessed = BTreeSet::from([0x110]);
        let (nop, push) = (("movs", "r0,#0x0"), ("push", "{r4,r5,r6,lr}"));
        assert_eq!(accepted(&l(nop, push), &guessed), vec![0x118]);
        assert_eq!(accepted(&l(("pop.w", "{r4,r5,lr}"), nop), &guessed), vec![0x118]);
        assert!(accepted(&l(("pop.w", "{r4,r5}"), nop), &guessed).is_empty());
        assert!(accepted(&l(nop, nop), &guessed).is_empty());
    }

    /// i386: `f` at 0x100 jumps from 0x108 over 0x118 to 0x120. The jump leaves `f`
    /// where a symbol, an oracle or a call names 0x118; the gap walk's guess there
    /// bounds nothing, even with a call of it at 0x130.
    #[test]
    fn a_guess_bounds_no_i386_region() {
        use super::super::{DiscoveredFunction, FlowType, Reference};
        let at = |addr, kind, is_call, flows: &[u64]| {
            let falls = matches!(kind, FlowKind::Fallthrough) || is_call;
            let i = insn("mov", "eax,ecx");
            let flow = FlowType { kind, is_call, ..Default::default() };
            let call_count = usize::from(is_call) as _;
            (addr, Insn { addr, len: 8, call_count, fall_through: falls.then_some(addr + 8), flow, flows: flows.to_vec(), ..i })
        };
        let listing = |called: bool| {
            let last = if called { at(0x130, FlowKind::Call, true, &[0x118]) } else { at(0x130, FlowKind::Fallthrough, false, &[]) };
            let insns = [
                at(0x100, FlowKind::Fallthrough, false, &[]),
                at(0x108, FlowKind::UnconditionalBranch, false, &[0x120]),
                at(0x118, FlowKind::Return, false, &[]),
                at(0x120, FlowKind::Return, false, &[]),
                last,
                at(0x138, FlowKind::Return, false, &[]),
            ];
            let edge = |from, to, kind| Reference { from, to, kind, op_index: None };
            let mut refs = vec![edge(0x108, 0x120, RefKind::Code)];
            if called {
                refs.push(edge(0x130, 0x118, RefKind::Call));
            }
            let func = |entry| {
                (entry, DiscoveredFunction { entry, name: None, from_symbol: false, has_no_return: false, call_fixup: None })
            };
            Listing::from_partition(insns.into_iter().collect(), [0x100, 0x118, 0x130].map(func).into(), vec![(0, u64::MAX)])
                .with_refs_for_test(refs)
        };
        let set = |entries: &[u64]| entries.iter().copied().collect::<BTreeSet<u64>>();
        assert!(accepted_i386(&listing(false), &set(&[]), &set(&[0x100])).is_empty(), "nothing vouches for 0x118");
        assert_eq!(accepted_i386(&listing(false), &set(&[]), &set(&[0x100, 0x118])), vec![0x120]);
        assert_eq!(accepted_i386(&listing(true), &set(&[]), &set(&[0x100])), vec![0x120]);
        assert!(accepted_i386(&listing(true), &set(&[0x118, 0x130]), &set(&[0x100])).is_empty());
    }

    #[test]
    fn epilogue_starts_are_recognised() {
        assert!(restores_frame(&insn("pop", "{r4,pc}")));
        assert!(restores_frame(&insn("pop.w", "{r4,r5,lr}")));
        assert!(restores_frame(&insn("ldmia.w", "sp!,{r4,pc}")));
        assert!(restores_frame(&insn("add", "sp,#0x14")));
        assert!(!restores_frame(&insn("push", "{r4,lr}")));
        assert!(!restores_frame(&insn("add", "r0,r1")));
        assert!(!restores_frame(&insn("ldr", "r0,[sp,#4]")));
        assert!(!restores_frame(&insn("ldmia", "r3!,{r0,r1}")));
    }
}
