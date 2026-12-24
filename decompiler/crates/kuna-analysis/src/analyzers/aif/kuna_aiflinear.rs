//! (kuna) `aiflinear` — no AIF gap entry starts inside an instruction of the
//! linear decode from the hole's last known boundary (P1 code/data partition).
//!
//! # The defect
//!
//! The aligned slide ([`super::kuna_aifstrict`]) probes every 4-byte-aligned
//! address of a hole, and nothing tells it where the instructions in that hole
//! begin. When the real function at the hole's code start fails the fingerprint
//! test, the slide walks on into that function's body, and an aligned address in
//! the middle of one of its instructions decodes as a different pair: the tail of
//! one encoding plus the head of the next. If that synthetic pair is a fingerprint
//! the discovered functions share, the body from there validates, the entry is
//! accepted mid-instruction, and the accept consumes the real function.
//!
//! Witness: a stripped static musl x86-64 executable whose `pthread_create`
//! (0x4043a0, `push r15; pxor xmm0,xmm0; ...`) is called by nothing. Its pair
//! `push, pxor` is rare, so the hole start after the padding is rejected; the
//! slide reaches 0x4043ac, inside `push r14` (`41 56`), where `56 41 55` reads as
//! `push rsi; push r13`, a pair five discovered functions open with. AIF stated a
//! function there and its body ran to the end of `pthread_create`.
//!
//! # The rule
//!
//! [`LinearDecode`] follows the hole the way the processor would if it entered at
//! the hole's last known boundary, one instruction after another, and a candidate
//! whose entry lies strictly inside one of those instructions is refused (a plain
//! reject: it claims no body). The processor goes on to the next instruction only
//! where the one before falls through, so the decode refuses only inside
//! instructions it reached that way from a boundary it knows starts code:
//!
//!  1. the last instruction of a body the walk accepted or consumed: the cursor
//!     resumes after its start, and an entry inside it splits decoded code;
//!  2. the end of a run of literal-pool words ([`super::kuna_aifpoolslide`]):
//!     a pool is data, and the code resumes after it;
//!  3. padding that aligns code: an `int3` or a `nop` of more than one byte.
//!
//! A hole opens after an instruction that does not fall through (a return or a
//! jump), and the bytes there need not be code: MSVC puts an i386 switch's jump
//! table right after the function, and the table's last word, `0x0040xxxx`,
//! ends in `00`, which decodes as `add r/m8, r8` and takes the next function's
//! `55 8b` as its operand. So at a hole's first byte, and after every
//! instruction that does not fall through, the decode refuses nothing until it
//! has passed padding that aligns code. A one-byte `nop` and the `lea` and
//! `mov` self-moves (MSVC's `npad`) also align jump tables, so they are skipped
//! without counting; any other instruction stops the decode until the next
//! boundary. The padding ends where GCC, Clang and MSVC align an x86 function,
//! on a 16-byte boundary ([`CODE_ALIGN`], on every target): a table word can
//! hold an `int3` (a case address whose low byte is `cc`) or a `nop` encoding
//! (`0f 1f 40 00`), and the code after it is then not aligned. And the decode
//! stops at any byte decoded code reads or forms as a value
//! ([`Listing::names_data_in`]), so the words of a jump table the Listing read
//! are never taken for padding or code.
//!
//! The decode only refuses while it has evidence. It stops, refusing nothing until
//! the next boundary, at an undecodable byte, at zero fill (which no code is, and
//! whose end need not be an instruction boundary: x86 decodes `00 00` pairs, so an
//! odd run swallows the next function's first byte), at an instruction that
//! straddles decoded code or a literal word (the decode is out of step with them),
//! and at the edge of the decoder's windows. A section with a declared
//! instruction-slot width has no interior slots to split, and the frame-root walk
//! starts only at prologues, so neither uses the decode.
//!
//! The candidate checked is the entry an accept would state: the code after a
//! padding run or a literal pool when the candidate opens with one, otherwise the
//! candidate itself. Padding decodes as instructions, so the code after it is a
//! boundary of the same decode.
//!
//! An instruction spans its own encoding. `one_instruction` folds a delayed
//! branch's delay slot into the branch's length, but the slot is the decode's next
//! instruction, and an entry there starts one: a SPARC `save` in the delay slot of
//! a `call` that only the gap's bytes suggest keeps its candidate.

use std::collections::VecDeque;

use crate::listing::Listing;

use super::kuna_aifnoppad::{is_padding, is_zero_fill};
use super::kuna_aifpoolslide::LiteralWords;
use super::{GapDecoder, ProbedInsn};

/// Where GCC, Clang and MSVC align an x86 function: the code after padding that
/// aligns code starts on such a boundary, or the padding was a pattern in data.
/// It holds on every target, so where functions are aligned less (GCC aligns ARM
/// and Thumb functions to 4 bytes) the decode stops after padding unless the next
/// function happens to start 16-aligned: it refuses less there, never more.
const CODE_ALIGN: u64 = 16;

/// The linear decode of the current hole from its last known boundary.
#[derive(Default)]
pub(super) struct LinearDecode {
    /// The start of the next instruction to decode; `None` once the decode has
    /// stopped for want of evidence.
    next: Option<u64>,
    /// The decoded instructions `[start, end)` not yet behind the gap cursor,
    /// in address order.
    spans: VecDeque<(u64, u64)>,
    /// The decode is where an instruction that does not fall through ended: the
    /// bytes count as code only after padding that aligns code.
    after_flow_end: bool,
    /// Where the last instruction that does not fall through ends, its delay
    /// slots included: the processor runs a delayed branch's slots first.
    flow_end: Option<u64>,
    /// Inside the padding that ended `after_flow_end`: the code after it must
    /// start aligned, or the padding was a pattern in data.
    in_padding: bool,
}

impl LinearDecode {
    /// Restart the decode at the known boundary `at`, the start of code.
    pub(super) fn restart(&mut self, at: u64) {
        self.next = Some(at);
        self.spans.clear();
        self.after_flow_end = false;
        self.flow_end = None;
        self.in_padding = false;
    }

    /// Restart the decode at the first byte of a hole, which follows an
    /// instruction that does not fall through.
    pub(super) fn restart_at_hole(&mut self, at: u64) {
        self.restart(at);
        self.after_flow_end = true;
    }

    /// Stop refusing until the next known boundary: the decode has lost its evidence.
    fn stop(&mut self) {
        self.next = None;
        self.spans.clear();
    }

    /// Follow the decode up to the gap cursor `cursor` and drop the instructions
    /// that end at or before it. Called before the decoder retires the addresses
    /// below the cursor, so no address the walk has passed is decoded again.
    pub(super) fn reach(
        &mut self,
        decoder: &mut GapDecoder,
        listing: &Listing,
        literals: Option<&LiteralWords>,
        cursor: u64,
    ) {
        self.decode_through(decoder, listing, literals, cursor);
        while self.spans.front().is_some_and(|&(_, end)| end <= cursor) {
            self.spans.pop_front();
        }
    }

    /// Whether `at` lies strictly inside an instruction of the decode.
    pub(super) fn splits(
        &mut self,
        decoder: &mut GapDecoder,
        listing: &Listing,
        literals: Option<&LiteralWords>,
        at: u64,
    ) -> bool {
        self.decode_through(decoder, listing, literals, at);
        let first_after = self.spans.partition_point(|&(_, end)| end <= at);
        self.spans.get(first_after).is_some_and(|&(start, _)| start < at)
    }

    /// Decode until the next instruction starts at or after `at`, or the decode stops.
    fn decode_through(
        &mut self,
        decoder: &mut GapDecoder,
        listing: &Listing,
        literals: Option<&LiteralWords>,
        at: u64,
    ) {
        while let Some(next) = self.next.filter(|&next| next < at) {
            if self.flow_end.is_some_and(|end| end <= next) {
                self.flow_end = None;
                self.after_flow_end = true;
            }
            if let Some(end) = literals.and_then(|words| words.run_end(next)) {
                // A literal pool is data and the code resumes after it: its end
                // is a known boundary, with no padding needed.
                self.next = Some(end);
                self.after_flow_end = false;
                self.in_padding = false;
                self.flow_end = None;
                continue;
            }
            let Some(insn) = decoder.probe(next) else {
                self.stop();
                return;
            };
            let Some(end) = next.checked_add(u64::from(insn.encoded_len)).filter(|&end| end > next) else {
                self.stop();
                return;
            };
            let in_step = (next..end).all(|byte| {
                listing.is_undefined(byte) && literals.is_none_or(|words| words.run_end(byte).is_none())
            });
            // A byte decoded code reads or forms as a value is data, a switch's
            // table among them: never padding, never code.
            if is_zero_fill(&insn) || !in_step || listing.names_data_in(next, end) {
                self.stop();
                return;
            }
            self.next = Some(end);
            if self.after_flow_end {
                if aligns_code(&insn) {
                    self.after_flow_end = false;
                    self.in_padding = true;
                } else if !is_padding(&insn, false) && !is_padding(&insn, true) {
                    self.stop();
                    return;
                }
                continue;
            }
            if self.in_padding && !is_padding(&insn, false) && !is_padding(&insn, true) {
                // Padding that aligns code ends where code starts on a
                // [`CODE_ALIGN`] boundary: a jump table's word can hold an
                // `int3` or a `nop` encoding.
                if next % CODE_ALIGN != 0 {
                    self.stop();
                    return;
                }
                self.in_padding = false;
            }
            self.spans.push_back((next, end));
            if insn.fall_through.is_none() && self.flow_end.is_none() {
                self.flow_end = Some(next.saturating_add(u64::from(insn.len)));
            }
        }
    }
}

/// Padding only code follows: an `int3` (MSVC between functions), or a `nop`
/// of more than one byte (the assemblers' alignment of a function or a loop).
fn aligns_code(insn: &ProbedInsn) -> bool {
    insn.mnemonic.eq_ignore_ascii_case("int3")
        || (insn.len > 1 && ["nop", "nop.w"].iter().any(|nop| insn.mnemonic.eq_ignore_ascii_case(nop)))
}
