//! (kuna) `aifrunin` — an AIF gap candidate the code in front of it runs into is
//! not a function entry (P1 code/data partition, i386).
//!
//! # The defect
//!
//! A hole the recursive-descent walk left often holds one function the walk had
//! no edge to. The gap walk probes the hole's first instruction, finds that too
//! few functions share its prologue, and slides on; the next aligned address
//! that opens with a common pair (`push eax ; call`) is accepted, in the middle
//! of that function. The undecoded exception filters and handlers an MSVC
//! function keeps between its own blocks end the same way.
//!
//! # The rule
//!
//! [`run_in`] decodes the routine that starts where the hole does, past any
//! filler: at the end of the last instruction the walk decoded, or of the last
//! body the gap walk claimed. When that is as valid a subroutine as the candidate
//! itself and one of its instructions falls through into the candidate, the
//! candidate is no entry. The accept goes to the routine's own start
//! ([`RunIn::Function`]), unless that is a block of another function too
//! ([`RunIn::Block`]): it is what a computed jump dispatches to, it uses a stack
//! frame it never built ([`crate::listing::kuna_foreignframe`]), or
//! [`super::kuna_aifbracket`] refuses it. A block is consumed, and nothing is
//! planted.
//!
//! The instruction that falls through must not be a call, which may not return,
//! nor a user operation, padding or zero fill, as `listing::kuna_falseentry`
//! asks of live code.
//!
//! i386 only. Its compilers keep no literal pools between functions, so the bytes
//! after a function's last instruction are the next function or filler; on ARM a
//! pool word decodes as an instruction and runs into the function behind it. A
//! switch table in `.text` is told apart by its first word, which is a code
//! address, and a constant by the instruction that reads it, as Delphi puts a
//! function's floating-point factors behind it. The text in front of MSVC's
//! `_except_handler3` and COM's interface identifiers are known by their bytes.
use std::collections::BTreeSet;

use crate::listing::kuna_foreignframe::{foreign_frame, FrameInsn};
use crate::listing::{FlowKind, Listing};

use super::kuna_aifbracket::{self, BracketEvidence};
use super::kuna_aifnoppad::{is_padding, is_zero_fill};
use super::{check_valid_subroutine_with_policy, GapDecoder};

/// The longest filler run read behind the code that ends in front of the hole.
const MAX_FILLER_INSNS: usize = 64;

/// Where a gap candidate stands to the code in front of it.
pub(super) enum RunIn {
    /// Nothing runs into it.
    No,
    /// A block of another function runs into it.
    Block,
    /// The function that starts at the address runs into it, over the body held.
    Function(u64, BTreeSet<u64>),
}

/// Read the candidate at `entry`, in the hole that ends at `gap_hi`, against the
/// routine at the start of that hole. `consumed` is the end of the last body the
/// gap walk claimed.
pub(super) fn run_in(
    listing: &Listing,
    decoder: &mut GapDecoder,
    evidence: &BracketEvidence,
    consumed: u64,
    entry: u64,
    gap_hi: u64,
) -> RunIn {
    let Some((base, _)) = listing.range_containing_or_after(entry).filter(|&(lo, _)| lo <= entry) else {
        return RunIn::No;
    };
    let before = listing.instruction_before(entry).filter(|i| i.addr >= base);
    let decoded = before.map_or(base, |i| i.addr.saturating_add(u64::from(i.len)));
    let dispatched = before.is_some_and(|i| i.flow.kind == FlowKind::ComputedJump) && decoded > consumed;
    let mut start = decoded.max(consumed);
    let wide = decoder.code_space.get_addr_size() > 4;
    for _ in 0..MAX_FILLER_INSNS {
        if start >= entry {
            return RunIn::No;
        }
        match decoder.probe(start) {
            Some(insn) if is_padding(&insn, wide) || is_zero_fill(&insn) => start += u64::from(insn.len),
            Some(_) => break,
            None => return RunIn::No,
        }
    }
    if evidence.switch_table_at(start) != Some(false) || evidence.constant_at(start) {
        return RunIn::No;
    }
    let Some((body, _)) =
        check_valid_subroutine_with_policy(decoder, listing, start, start, gap_hi, false, Some(entry))
    else {
        return RunIn::No;
    };
    let falls_in = body.range(start..entry).any(|&at| {
        let insn = decoder.recorded(at);
        insn.fall_through == Some(entry) && !insn.is_call && insn.kind != FlowKind::CallOther
            && !is_padding(&insn, wide) && !is_zero_fill(&insn)
    });
    if !falls_in {
        return RunIn::No;
    }
    let block = dispatched
        || foreign_frame(start, |at| {
            let insn = decoder.probe(at)?;
            let next = insn.fall_through.into_iter().chain(insn.branches().iter().copied());
            Some(FrameInsn::new(&insn.mnemonic, &insn.operands, insn.kind, insn.is_call, next))
        })
        || kuna_aifbracket::rejects(listing, decoder, evidence, start, &body);
    if block { RunIn::Block } else { RunIn::Function(start, body) }
}
