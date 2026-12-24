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
//! planted, but the Listing walk reads it for the functions it calls.
//!
//! The instruction that falls through must not be a call, which may not return,
//! nor a user operation, padding or zero fill, as `listing::kuna_falseentry`
//! asks of live code.
//!
//! # Data in front of a function
//!
//! Switch tables, strings, floating-point factors and interface identifiers also
//! lie in `.text` in front of a function, and decode as code that runs into it. The
//! candidate is then a real entry, so it stays unless every byte in front of it is
//! shown to be code:
//!
//!  - no address in the hole up to it, past the routine's own start, is named by a
//!    word anywhere in the code or by an aligned word of the data, none belongs to a
//!    constant or a string, and no two neighbouring words there are code addresses
//!    ([`BracketEvidence::holds_data`]);
//!  - the instructions cover those bytes without a break, and each is one a compiler
//!    writes ([`is_compiled`]): data soon decodes to a `sti` or an `outsb`;
//!  - the candidate does not build a frame itself (`push ebp ; mov ebp,esp`), unless
//!    all that is in front is the `mov edi,edi` of a hot-patchable function.
//!
//! i386 only. Its compilers keep no literal pools between functions, so the bytes
//! after a function's last instruction are the next function, such data or filler; on
//! ARM a pool word decodes as an instruction and runs into the function behind it.
use std::collections::BTreeSet;

use crate::listing::kuna_foreignframe::{foreign_frame, FrameInsn};
use crate::listing::{FlowKind, Listing};

use super::kuna_aifbracket::{self, BracketEvidence};
use super::kuna_aifnoppad::{is_padding, is_zero_fill};
use super::{check_valid_subroutine_with_policy, GapDecoder, ProbedInsn};

/// The longest filler run read behind the code that ends in front of the hole.
const MAX_FILLER_INSNS: usize = 64;

/// The instructions a compiler writes, beside the `Jcc`, `SETcc` and `CMOVcc`.
const COMPILED: [&str; 88] = [
    "ADC", "ADD", "AND", "BSF", "BSR", "BT", "BTC", "BTR", "BTS", "CALL", "CBW", "CDQ", "CLD", "CMP", "CMPSB", "CMPSD",
    "CMPSW", "CWD", "CWDE", "DEC", "DIV", "FABS", "FADD", "FADDP", "FCHS", "FCOM", "FCOMP", "FCOMPP", "FDIV", "FDIVP",
    "FDIVR", "FDIVRP", "FIADD", "FILD", "FIMUL", "FISTP", "FLD", "FLD1", "FLDCW", "FLDZ", "FMUL", "FMULP", "FNSTCW",
    "FNSTSW", "FST", "FSTP", "FSUB", "FSUBP", "FSUBR", "FSUBRP", "FXCH", "IDIV", "IMUL", "INC", "LEA", "LEAVE",
    "LODSB", "LODSD", "MOV", "MOVSB", "MOVSD", "MOVSW", "MOVSX", "MOVZX", "MUL", "NEG", "NOP", "NOT", "OR", "POP",
    "PUSH", "RET", "ROL", "ROR", "SAR", "SBB", "SCASB", "SHL", "SHLD", "SHR", "SHRD", "STOSB", "STOSD", "SUB", "TEST",
    "WAIT", "XCHG", "XOR",
];

/// Whether a compiler writes `insn`. `add byte ptr [...],reg` is the encoding zero
/// bytes have.
fn is_compiled(insn: &ProbedInsn) -> bool {
    let mnemonic = insn.mnemonic.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let zeros = mnemonic == "ADD"
        && insn.operands.starts_with("byte ptr")
        && insn.operands.rsplit(',').next().is_some_and(|source| !source.trim().starts_with(['0', '-']));
    !zeros && (["J", "SET", "CMOV"].iter().any(|cc| mnemonic.starts_with(cc)) || COMPILED.contains(&mnemonic.as_str()))
}

fn is_insn(insn: &ProbedInsn, mnemonic: &str, operands: &str) -> bool {
    insn.mnemonic.eq_ignore_ascii_case(mnemonic)
        && insn.operands.chars().filter(|c| !c.is_whitespace()).eq(operands.chars())
}

/// Whether the function at `at` opens with `push ebp ; mov ebp,esp`.
fn builds_frame(decoder: &mut GapDecoder, at: u64) -> bool {
    decoder.probe(at).is_some_and(|insn| is_insn(&insn, "PUSH", "EBP"))
        && decoder.probe(at + 1).is_some_and(|insn| is_insn(&insn, "MOV", "EBP,ESP"))
}

/// Where a gap candidate stands to the code in front of it.
pub(super) enum RunIn {
    /// Nothing runs into it.
    No,
    /// A block of another function, which starts at the address, runs into it.
    Block(u64),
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
    let hole = decoded.max(consumed);
    let mut start = hole;
    let wide = decoder.code_space.get_addr_size() > 4;
    for _ in 0..MAX_FILLER_INSNS {
        if start >= entry {
            return RunIn::No;
        }
        match decoder.probe(start) {
            // `add eax,0` is the five bytes MASM aligns with.
            Some(insn) if is_padding(&insn, wide) || is_zero_fill(&insn) || is_insn(&insn, "ADD", "EAX,0x0") => {
                start += u64::from(insn.len);
            }
            Some(_) => break,
            None => return RunIn::No,
        }
    }
    // `mov edi,edi` opens a hot-patchable function and is filler anywhere else.
    let hot_patch = start + 2 == entry && decoder.probe(start).is_some_and(|insn| is_insn(&insn, "MOV", "EDI,EDI"));
    if hot_patch != builds_frame(decoder, entry) || evidence.holds_data(hole, start, entry) {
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
    let mut next = start;
    let compiled = body.range(start..entry).all(|&at| {
        let insn = decoder.recorded(at);
        let follows = at == next;
        next = at + u64::from(insn.len);
        follows && is_compiled(&insn)
    });
    if !falls_in || !compiled || next != entry {
        return RunIn::No;
    }
    let block = dispatched
        || foreign_frame(start, |at| {
            let insn = decoder.probe(at)?;
            let next = insn.fall_through.into_iter().chain(insn.branches().iter().copied());
            Some(FrameInsn::new(&insn.mnemonic, &insn.operands, insn.kind, insn.is_call, next))
        })
        || kuna_aifbracket::rejects(listing, decoder, evidence, start, &body);
    if block { RunIn::Block(start) } else { RunIn::Function(start, body) }
}
