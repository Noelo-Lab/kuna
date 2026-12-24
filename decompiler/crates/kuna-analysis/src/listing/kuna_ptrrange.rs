//! (kuna) `ptrrange` — the functions of a pointer table a call is given both
//! ends of (P1 code/data partition, i386).
//!
//! A C runtime keeps the routines it runs at start and exit in tables of
//! function pointers, and hands the two ends of a table to the routine that
//! walks it. MSVC's startup is the common case:
//!
//! ```text
//!   push offset __xi_z ; push offset __xi_a ; call _initterm_e
//! ```
//!
//! Nothing else names those routines on i386. There is no `.pdata`, no direct
//! call reaches them, and a stored code address on its own is as often a switch
//! label or an exception handler as a function
//! (`aif::kuna_addrtakenentry` is x86-64 only for that reason). Left out of the
//! walk, their bodies and everything only they call are holes, and the gap walk
//! (`aif`) plants starts in the middle of them.
//!
//! The call itself settles what the table holds. [`PointerRanges::entries`]
//! takes a word of `[first, last)` as a function entry when
//!
//! 1. the two instructions before a decoded direct call push the constants
//!    `last` and then `first`, `first < last`, both pointer aligned and in one
//!    read-only section;
//! 2. every word between them is null or an executable address, and one is not
//!    null;
//! 3. the routine called, behind any jump thunk, calls through a pointer, or is
//!    an import; and
//! 4. the word's target is undecoded or starts a decoded instruction.
//!
//! The entries re-seed the walk, since a table's routines reach further tables
//! (the UCRT's own initializers), for at most [`MAX_ROUNDS`] rounds.

use std::collections::BTreeSet;

use super::kuna_poolref::PoolImage;
use super::{FlowKind, Insn, Listing};

/// How many re-walks the entries may trigger.
pub(crate) const MAX_ROUNDS: usize = 4;

/// The most words read as one table.
const MAX_WORDS: u64 = 4096;

/// How many jump thunks may stand between the call and the routine it reaches.
const MAX_THUNKS: usize = 4;

/// How much of the called routine is searched for a call through a pointer.
const MAX_WALKER_INSNS: usize = 512;

/// The image bytes the tables and their calls are read from.
pub(crate) struct PointerRanges<'a> {
    pool: PoolImage<'a>,
    texts: Vec<(u64, u64, Vec<u8>)>,
}

impl<'a> PointerRanges<'a> {
    /// `None` off i386.
    pub(crate) fn new(file: &'a object::File<'a>) -> Option<PointerRanges<'a>> {
        use object::read::Object;
        if file.architecture() != object::Architecture::I386 {
            return None;
        }
        Some(PointerRanges { pool: PoolImage::new(file)?, texts: crate::entry::executable_sections(file) })
    }

    /// The table entries `listing` does not have as functions, address-sorted.
    pub(crate) fn entries(&self, listing: &Listing) -> Vec<u64> {
        let mut out = BTreeSet::new();
        for (&at, insn) in listing.instructions() {
            let [callee] = insn.calls() else { continue };
            let Some((first, last)) = self.range_before(listing, at) else { continue };
            let Some(words) = self.table(first, last) else { continue };
            if calls_through_pointer(listing, *callee) {
                out.extend(words);
            }
        }
        out.retain(|&t| {
            listing.function_at(t).is_none() && (listing.is_undefined(t) || listing.is_instruction_start(t))
        });
        out.into_iter().collect()
    }

    /// The constants the two instructions ending at `call` push, as the
    /// `(first, last)` of the callee's first two stack arguments.
    fn range_before(&self, listing: &Listing, call: u64) -> Option<(u64, u64)> {
        let (at, first) = self.pushed(listing, call)?;
        let (_, last) = self.pushed(listing, at)?;
        (first < last).then_some((first, last))
    }

    /// The `push imm32` that ends at `end`: where it starts and what it pushes.
    fn pushed(&self, listing: &Listing, end: u64) -> Option<(u64, u64)> {
        let at = listing.instruction_at(end.checked_sub(5)?).filter(|i| i.len == 5)?.addr;
        let (lo, _, data) = self.texts.iter().find(|&&(lo, hi, _)| lo <= at && at < hi)?;
        let off = usize::try_from(at - lo).ok()?;
        match data.get(off..off + 5)? {
            [0x68, imm @ ..] => Some((at, u64::from(u32::from_le_bytes(imm.try_into().ok()?)))),
            _ => None,
        }
    }

    /// The non-null words of `[first, last)` when it is a table of null or
    /// executable addresses in one read-only section.
    fn table(&self, first: u64, last: u64) -> Option<Vec<u64>> {
        let bytes = last - first;
        if first % 4 != 0 || bytes % 4 != 0 || bytes / 4 > MAX_WORDS {
            return None;
        }
        let (_, end) = self.pool.section_of(first)?;
        if last > end {
            return None;
        }
        let mut out = Vec::new();
        for at in (first..last).step_by(4) {
            match self.pool.word_at(at)? {
                0 => {}
                word if self.texts.iter().any(|&(lo, hi, _)| lo <= word && word < hi) => out.push(word),
                _ => return None,
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

/// Whether the routine at `callee`, behind any jump thunk, calls through a
/// pointer, or is an import veneer, whose body is in another image.
fn calls_through_pointer(listing: &Listing, callee: u64) -> bool {
    let jump = |insn: &Insn| match insn.flows[..] {
        [target] if insn.flow.kind == FlowKind::UnconditionalBranch && !insn.flow.is_call => Some(target),
        _ => None,
    };
    let mut entry = callee;
    for _ in 0..MAX_THUNKS {
        let Some(insn) = listing.instruction_at(entry) else { return false };
        if insn.flow.kind == FlowKind::ComputedJump {
            return true;
        }
        let Some(target) = jump(insn) else { break };
        entry = target;
    }
    let mut seen = BTreeSet::new();
    let mut work = vec![entry];
    while let Some(at) = work.pop() {
        if seen.len() >= MAX_WALKER_INSNS || !seen.insert(at) {
            continue;
        }
        let Some(insn) = listing.instruction_at(at) else { continue };
        if insn.flow.is_call && insn.flow.is_computed {
            return true;
        }
        work.extend(insn.branches().iter().copied().chain(insn.fall_through));
    }
    false
}
