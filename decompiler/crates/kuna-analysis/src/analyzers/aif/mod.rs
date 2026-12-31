//! Aggressive Instruction Finder gap-walk — the kuna analog of Ghidra's
//! `AggressiveInstructionFinderAnalyzer` ("Aggressive Instruction Finder"), a
//! Listing/xref consumer.
//!
//! # What this is (the speculative gap-filler)
//!
//! Entry discovery ([`crate::entry`]) + funcsyms find functions that are
//! *named*, *unwind-described* (`.eh_frame` FDE), or reached by a static CALL (the
//! recursive-descent Listing walk follows every direct call edge). But a function
//! reachable ONLY through an **indirect / data path** — its address stored in a
//! `.rodata` function-pointer table and called via `call *reg`, with the index
//! opaque to static analysis — is invisible to all of those: it is in no symbol
//! table, has no FDE, and no static CALL edge points at it. It sits in the
//! executable image as an **undefined gap** between two discovered functions.
//!
//! AIF speculatively fills those gaps. Over the [`CodeUnit`](crate::listing::CodeUnit)
//! partition the Listing walk left behind, it finds each UNDEFINED gap between
//! discovered functions ([`Listing::first_undefined_after`]), speculatively decodes
//! the gap (the Listing decoded only *reachable* code; AIF probes the gaps with the
//! same SLEIGH decoder), and accepts a gap start as a NEW function entry when it
//! BOTH:
//!
//!  1. **disassembles into a valid subroutine** ([`check_valid_subroutine`] — the
//!     kuna analog of `PseudoDisassembler.checkValidSubroutine` /
//!     `followSubFlows`: follow fall-through + intra-function branches from the gap
//!     start, reaching a clean RET without hitting a bad/undecodable byte, an
//!     out-of-range flow, or a too-short routine; > 2 instructions); and
//!  2. **matches a function-start fingerprint seen elsewhere** (Ghidra's
//!     mask-histogram: a candidate's prologue must match a fingerprint that ≥ the
//!     acceptance threshold of the *already-discovered* functions share). This is
//!     what keeps AIF from "creating a lot of bad code" — a gap only becomes a
//!     function if its prologue looks like the prologues the binary already uses.
//!
//! Accepted gap starts are emitted as [`AnalysisOutput::entries`] — the SAME
//! `entries` fact the entry-discovery pass emits, applied by the SAME commit arm
//! (`engine.rs` `commit_analysis_output`: `name_function` + `add_function` +
//! `register_symbol`), so a discovered gap function becomes `sub_<addr>`,
//! decompilable by name. The flow-repair half ("schedule myself to run again,
//! disassemble the body") is the caller's: `passes::run_listing_consumers`
//! resumes the Listing walk from the accepted entries, so the functions they
//! call directly become functions too. It walks the blocks [`kuna_aifrunin`]
//! refuses as well, for their callees alone.
//!
//! # Origin (upstream Ghidra, the tree kuna was ported from)
//!
//! - `Ghidra/Features/Base/src/main/java/ghidra/app/plugin/prototype/analysis/AggressiveInstructionFinderAnalyzer.java`
//!   — `AnalyzerType.BYTE_ANALYZER`, **`setDefaultEnablement(false)`** with the
//!   DESCRIPTION warning *"IT MAY CREATE A LOT OF BAD CODE!"*. The decompiler
//!   -relevant logic ported here:
//!   - the `funcStartMap` fingerprint histogram over every discovered function's
//!     prologue (upstream uses `SleighDebugLogger(MASKS_ONLY)` + `getInstructionMask`
//!     to mask operand bits; see the LOSS note below);
//!   - the `funcCount >= MINIMUM_FUNCTION_COUNT` (20) + `getNumInstructions() > 0`
//!     bail (too few functions ⇒ no reliable fingerprint corpus);
//!   - the gap walk over undefined data (`getFirstUndefinedData` →
//!     [`Listing::first_undefined_after`]), the fingerprint match
//!     (`startCount >= 4`), and `checkValidSubroutine` acceptance;
//!   - the `numInstr <= 2` "don't allow two-instruction routines" reject.
//! - `Ghidra/Framework/SoftwareModeling/src/main/java/ghidra/app/util/PseudoDisassembler.java`
//!   — `checkValidSubroutine` / `followSubFlows` (the valid-subroutine predicate).
//!
//! # Why AIF is not a pure [`AnalysisPass`] over `ctx.listing`
//!
//! The two no-return consumers ([`crate::noreturn_disc`] /
//! [`crate::noreturn_propagate`]) read ONLY the built Listing, so they are pure
//! `AnalysisPass`es over `ctx.listing`. AIF additionally needs to **speculatively
//! decode the gap bytes** — bytes the Listing walk left undecoded — which requires
//! the live SLEIGH decoder (the upstream constructs its own `PseudoDisassembler`).
//! The decoder is not in `AnalysisCtx`, so AIF is driven by [`run_aif`], invoked
//! from `passes::run_listing_consumers` with the same `translate`/`code_space` the
//! Listing build held. It is gated before invocation by its own `aif` `--option`
//! (and the `listing` flag), exactly like the other consumers; the downstream
//! `engine.rs::analysis_pass_enabled` check remains as a defensive commit gate.
//! Its output is the same additive `entries` fact stream.
//!
//! # Faithful scope / LOSS
//!
//! - **The fingerprint is the decoded *mnemonic* sequence of the first
//!   [`FINGERPRINT_INSNS`] instructions, not Ghidra's masked instruction bytes.**
//!   Ghidra builds the fingerprint from `getInstructionMask` (the per-constructor
//!   bit-mask that separates opcode bits from operand bits) — a SLEIGH capability
//!   kuna's decoder does not surface (`docs/history/listing-tier-design.md` §8: the mask
//!   accessor "is the same one FID would need; build it independently only if FID
//!   is taken"). The mnemonic sequence is the operand-insensitive opcode projection
//!   the kuna decoder *does* expose (`print_assembly` splits mnemonic from operand
//!   body), so two functions with the same prologue opcodes but different operand
//!   immediates (e.g. `add $0xb,%eax` vs `add $0x40,%eax`) hash to the SAME
//!   fingerprint — exactly the masked-bytes equivalence class. This is a faithful
//!   *substitute* for, not a bit-exact reproduction of, Ghidra's mask histogram.
//! - **Acceptance threshold = [`FINGERPRINT_THRESHOLD`] (4)**, matching Ghidra's
//!   `startCount < 4 ⇒ continue`.
//! - **Minimum function count = [`MINIMUM_FUNCTION_COUNT`] (20)**, matching
//!   `MINIMUM_FUNCTION_COUNT`. A real ELF (crt + libc glue + the program's own
//!   functions) clears this easily.
//! - **Context-mode (ARM Thumb / MIPS16) gap probing is NOT handled** (the upstream
//!   ARM variant `ArmAggressiveInstructionFinderAnalyzer` adds per-gap `TMode`
//!   context). kuna's AIF probes gaps in the Listing's already-resolved decode
//!   context; x86-64 (the gated target) needs no decode-mode context. Documented LOSS.
//! - **DISABLED by default** (Ghidra `setDefaultEnablement(false)`): a speculative
//!   gap-filler can create false-positive functions, so it ships behind its own
//!   `aif` flag *and* requires `--option listing on`. The buildplan's verdict
//!   (`docs/history/analysis-port-buildplan.md` §1.3) is "build the sound substitute" — this
//!   is that substitute, kept off by default.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_sleigh::translate::Translate;

use crate::listing::{decode::{decode_one_with_assembly, Decoded}, FlowKind, Listing};

pub(crate) mod kuna_addrtakenentry;
pub(crate) mod kuna_casecode;
pub mod kuna_aifbracket;
pub mod kuna_aifcorroborate;
mod kuna_aiflinear;
pub mod kuna_aifnoppad;
mod kuna_aifpoolslide;
mod kuna_aifrunin;
pub mod kuna_aifstrict;
pub mod kuna_poolentry;
pub(crate) mod kuna_entrychecks;
pub(crate) mod kuna_frameretain;
mod kuna_armprologue;
mod kuna_framecalls;
mod kuna_framecache;
mod kuna_framepool;
pub(crate) mod kuna_frameflow;
pub mod kuna_framereplay;
mod kuna_thumbframes;
mod kuna_sparcprologue;
mod kuna_packetstart;
mod kuna_callresume;
pub(crate) use kuna_framecache::ArmFrames;
pub mod kuna_ptrentry;
use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};

/// Ghidra's `MINIMUM_FUNCTION_COUNT`: AIF does nothing on a program with fewer
/// discovered functions than this (too small a corpus to fingerprint reliably).
const MINIMUM_FUNCTION_COUNT: usize = 20;

/// Ghidra's `startCount < 4 ⇒ continue`: a gap prologue must match a fingerprint
/// shared by at least this many discovered functions to be accepted.
const FINGERPRINT_THRESHOLD: usize = 4;

/// Number of leading instructions whose mnemonic sequence forms a function-start
/// fingerprint. Ghidra hashes the masked bytes of the first **two** instructions
/// (the entry instruction + the one after, concatenated); we mirror that depth.
const FINGERPRINT_INSNS: usize = 2;

/// Ghidra's `numInstr <= 2 ⇒ continue`: a candidate must disassemble into more
/// than two instructions ("don't allow two-instruction routines").
const MIN_SUBROUTINE_INSNS: usize = 3;

/// `followSubFlows` instruction cap (Ghidra passes `4000`): bound the validity
/// walk so a pathological gap cannot loop unbounded.
const MAX_FOLLOW_INSNS: usize = 4000;

/// The Aggressive Instruction Finder gap-walk consumer pass — used only for the
/// `AnalysisPass` IDENTITY (the `aif` gate name + the `S1` stage). The real work is
/// in [`run_aif`] (it needs the live decoder, not just
/// `ctx.listing` — see the module docs). The pass's [`AnalysisPass::run`] is a
/// deliberate no-op: it carries no decoder, so it cannot probe gaps; registering it
/// only fixes the gate name/stage for the option machinery.
#[derive(Default)]
pub struct AggressiveInstructionFinderPass;

impl AnalysisPass for AggressiveInstructionFinderPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "aif"
    }

    /// No-op: AIF cannot run from the pure-`ctx` loop (it needs the SLEIGH decoder
    /// to probe undecoded gap bytes). The live path is [`run_aif`], invoked from
    /// `run_listing_consumers` with the decoder. Returns an empty output here so a
    /// stray registration in the pure loop is inert.
    fn run(&self, _ctx: &AnalysisCtx) -> AnalysisOutput {
        AnalysisOutput::default()
    }
}

/// One function-start fingerprint: the mnemonic sequence of the first
/// [`FINGERPRINT_INSNS`] instructions of a function, plus the total byte length of
/// those instructions (the upstream concatenates the masked bytes, so the prefix
/// length is part of the identity).
///
/// The mnemonic-sequence projection is the kuna substitute for Ghidra's masked
/// instruction bytes (see the module LOSS note): operand-insensitive, so functions
/// with the same prologue opcodes but different operand immediates share a
/// fingerprint, the same equivalence class the mask histogram forms.
type Fingerprint = ([Rc<str>; FINGERPRINT_INSNS], u64);
type ProbedBody = BTreeMap<u64, Rc<ProbedInsn>>;

/// A speculative decoder over the loadimage bytes, used to probe undefined gaps.
///
/// It wraps the live SLEIGH decoder ([`Translate::one_instruction`] via
/// [`decode_one_with_assembly`]) plus the code space + executable-range universe, and decodes one
/// candidate instruction at a time — the kuna analog of the upstream
/// `PseudoDisassembler` that re-decodes gap bytes without persisting them. It caches
/// each speculative decode so a re-probe of the same VMA is free.
struct GapDecoder<'a> {
    translate: &'a dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &'a [(u64, u64)],
    prior_partition: Option<&'a Listing>,
    measure_encoded_len: bool,
    /// `vma -> Some(insn)` on a good decode, `vma -> None` on an undecodable byte
    /// (so a re-probe is cached too).
    cache: BTreeMap<u64, Option<Rc<ProbedInsn>>>,
    spare: Option<Rc<ProbedInsn>>,
    frame_instructions: Option<Rc<BTreeMap<u64, Rc<ProbedInsn>>>>,
    /// Context-certified decodes shared across one frame recovery; used only
    /// while `keep_ops` is off.
    memo: Option<Rc<crate::listing::kuna_decodememo::DecodeMemo>>,
    full_capture: Option<crate::listing::xrefs::FullCapture>,
    /// Keep each certified decode's p-code for a later replay.
    keep_ops: bool,
    /// Frame probes follow the not-taken path of a conditional return. Code
    /// reached only through a call's fall-through is speculative there: the call
    /// may not return, so an invalid speculative path ends instead of rejecting
    /// the candidate, and a speculative path also ends at another prologue
    /// candidate in `prologue_starts` rather than absorbing that function.
    /// Every other validator stops at a terminal and rejects any invalid flow.
    frame_probe: bool,
    prologue_starts: Option<Rc<BTreeSet<u64>>>,
    /// When collected, every address an accepted AIF body runs into by
    /// fall-through or a conditional branch, and every address of a refused body.
    straight_line: Option<BTreeSet<u64>>,
    /// (kuna, `aifrunin`) The starts of the blocks of other functions found in gaps.
    blocks: Vec<u64>,
    scratch: Decoded,
    mnemonics: Vec<Rc<str>>,
    visited: HashSet<u64>,
    worklist: Vec<u64>,
    linear_run: Option<LinearRun>,
    linear_events: VecDeque<RunEvent>,
    #[cfg(test)]
    peak_cache_len: usize,
    #[cfg(test)]
    decoded_addresses: Vec<u64>,
    #[cfg(test)]
    validation_steps: usize,
}

/// An already-decoded, fixed-stride fall-through prefix. Its deferred branches
/// and information flags are replayed in their original order.
#[derive(Clone, Copy)]
struct LinearRun {
    start: u64,
    end: u64,
    stride: u64,
    strict: bool,
}

struct RunEvent {
    addr: u64,
    branches: Vec<u64>,
    adds_info: bool,
    corroborated: bool,
}

impl LinearRun {
    fn contains(self, addr: u64) -> bool {
        self.start <= addr && addr < self.end && (addr - self.start) % self.stride == 0
    }

    fn count(self) -> usize {
        ((self.end - self.start) / self.stride) as usize
    }

    fn addresses(self) -> impl Iterator<Item = u64> {
        (0..self.count()).map(move |i| self.start + i as u64 * self.stride)
    }
}

/// A speculatively-decoded instruction (the gap-probe analog of [`crate::listing::Insn`]).
#[derive(Clone, PartialEq, Eq)]
struct ProbedInsn {
    /// Traversal and occupied bytes, including executed delay slots.
    len: u32,
    /// Width of the first encoding, without the delay slots `len` folds in:
    /// section-slot admission and the linear decode ([`kuna_aiflinear`]).
    encoded_len: u32,
    kind: FlowKind,
    is_call: bool,
    is_terminal: bool,
    /// All outgoing branch edges require resumption from this instruction's call.
    post_call_branches: bool,
    fall_through: Option<u64>,
    flows: Vec<u64>,
    call_count: usize,
    mnemonic: Rc<str>,
    operands: String,
    reusable: Option<Rc<crate::listing::kuna_decodereuse::ReusableDecode>>,
}

impl ProbedInsn {
    fn calls(&self) -> &[u64] {
        &self.flows[..self.call_count]
    }

    fn branches(&self) -> &[u64] {
        &self.flows[self.call_count..]
    }
}

impl<'a> GapDecoder<'a> {
    fn new(
        translate: &'a dyn Translate,
        code_space: Rc<AddrSpace>,
        exec_ranges: &'a [(u64, u64)],
    ) -> Self {
        GapDecoder {
            translate, code_space, exec_ranges, prior_partition: None, cache: BTreeMap::new(),
            measure_encoded_len: translate.may_have_delay_slots(),
            spare: None, frame_instructions: None, memo: None, full_capture: None, keep_ops: true,
            frame_probe: false, prologue_starts: None, straight_line: None, blocks: Vec::new(), scratch: Decoded::default(), mnemonics: Vec::new(),
            visited: HashSet::new(), worklist: Vec::new(), linear_run: None, linear_events: VecDeque::new(),
            #[cfg(test)]
            peak_cache_len: 0,
            #[cfg(test)]
            decoded_addresses: Vec::new(),
            #[cfg(test)]
            validation_steps: 0,
        }
    }

    /// Decode through `memo`, certifying the context of each new decode.
    fn share(&mut self, memo: Option<&Rc<crate::listing::kuna_decodememo::DecodeMemo>>) {
        if let Some(memo) = memo {
            self.full_capture.get_or_insert_with(Default::default);
            self.keep_ops = false;
            self.memo = Some(Rc::clone(memo));
        }
    }

    fn in_exec(&self, vma: u64) -> bool {
        self.exec_ranges.iter().any(|&(lo, hi)| vma >= lo && vma < hi)
    }

    /// Speculatively decode the instruction at `vma`. `None` if out of range or
    /// undecodable. Caches the result (good or bad).
    fn probe(&mut self, vma: u64) -> Option<Rc<ProbedInsn>> {
        let current = |insn: &Rc<ProbedInsn>| insn.reusable.as_ref().is_some_and(|reusable|
            reusable.matches(self.translate, &kuna_base::address::Address::new(Rc::clone(&self.code_space), vma)));
        if let Some(cached) = self.cache.get(&vma) {
            if self.frame_instructions.is_none() || cached.as_ref().is_some_and(current) {
                return cached.clone();
            }
        }
        if let Some(insn) = self.frame_instructions.as_ref().and_then(|insns| insns.get(&vma)) {
            if current(insn) {
                let insn = Rc::clone(insn);
                self.cache.insert(vma, Some(Rc::clone(&insn)));
                return Some(insn);
            }
        }
        if let Some(insn) = self.remembered(vma) {
            self.cache.insert(vma, Some(Rc::clone(&insn)));
            return Some(insn);
        }
        let result = self.decode_uncached(vma);
        self.cache.insert(vma, result.clone());
        #[cfg(test)]
        {
            self.peak_cache_len = self.peak_cache_len.max(self.cache.len());
            self.decoded_addresses.push(vma);
        }
        result
    }

    /// Only the monotonically advancing gap walk may retire results. Validation
    /// never decodes below its candidate; forward results must keep their first
    /// decode even when a later instruction changes processor context.
    fn retire_before(&mut self, cursor: u64) {
        if let Some(run) = &mut self.linear_run {
            if cursor >= run.end {
                self.linear_run = None;
            } else if cursor > run.start {
                run.start += (cursor - run.start).div_ceil(run.stride) * run.stride;
            }
        }
        while self.linear_events.front().is_some_and(|event| event.addr < cursor) {
            self.linear_events.pop_front();
        }
        while self.cache.first_key_value().is_some_and(|(&addr, _)| addr < cursor) {
            if let Some((_, Some(mut retired))) = self.cache.pop_first() {
                if Rc::get_mut(&mut retired).is_some() { self.spare = Some(retired); }
            }
        }
    }

    fn recorded_instruction(&self, at: u64) -> Option<&Rc<ProbedInsn>> {
        self.cache.get(&at).and_then(Option::as_ref)
            .or_else(|| self.frame_instructions.as_ref().and_then(|insns| insns.get(&at)))
    }

    fn recorded(&self, at: u64) -> Rc<ProbedInsn> {
        self.recorded_instruction(at).cloned().expect("validated instruction has a decode record")
    }

    /// The shared memo's record for `vma`, in this decoder's form.
    fn remembered(&mut self, vma: u64) -> Option<Rc<ProbedInsn>> {
        let memo = Rc::clone(self.memo.as_ref().filter(|_| !self.keep_ops)?);
        let (translate, space) = (self.translate, Rc::clone(&self.code_space));
        memo.recall(translate, &space, vma, |m| {
            if !self.frame_probe && kuna_callresume::candidate(m.flow, m.fall_through, m.flows.len() > m.call_count) {
                return None;
            }
            Some(Rc::new(ProbedInsn {
                // The memo only certifies lifts confined to this instruction.
                len: m.len, encoded_len: m.len, kind: m.flow.kind, is_call: m.flow.is_call, is_terminal: m.flow.is_terminal,
                post_call_branches: false,
                fall_through: m.fall_through, flows: m.flows.to_vec(), mnemonic: self.intern_mnemonic(m.mnemonic),
                call_count: m.call_count,
                operands: m.operands.to_string(), reusable: Some(Rc::clone(m.reusable)),
            }))
        }).flatten()
    }

    fn intern_mnemonic(&mut self, text: &str) -> Rc<str> {
        if let Some(existing) = self.mnemonics.iter().find(|m| m.as_ref() == text) {
            Rc::clone(existing)
        } else {
            let value: Rc<str> = Rc::from(text);
            if self.mnemonics.len() == 16 { self.mnemonics.remove(0); }
            self.mnemonics.push(Rc::clone(&value));
            value
        }
    }

    fn decode_uncached(&mut self, vma: u64) -> Option<Rc<ProbedInsn>> {
        if !self.in_exec(vma) { return None; }
        // Measure in the incoming context, before the lift applies any commits.
        // Without delay slots the lift already returns the encoded length.
        let encoded_len = if self.measure_encoded_len {
            let addr = kuna_base::address::Address::new(Rc::clone(&self.code_space), vma);
            self.translate.instruction_length(&addr).ok().and_then(|len| u32::try_from(len).ok()).filter(|&len| len != 0)
        } else { None };
        let mut reusable = if let Some(capture) = &mut self.full_capture {
            crate::listing::kuna_decodereuse::capture(self.translate, vma, &self.code_space,
                &mut self.scratch, capture, self.keep_ops).ok()?
        } else {
            decode_one_with_assembly(self.translate, vma, &self.code_space, &mut self.scratch).ok()?;
            None
        };
        if self.scratch.len == 0 { return None; }
        let c = crate::listing::classify::classify(&self.scratch.ops, vma, self.scratch.len);
        let call_count = c.calls().len();
        let post_call_branches = !self.frame_probe
            && kuna_callresume::candidate(c.flow, c.fall_through, !c.branches().is_empty())
            && kuna_callresume::all_branches_after_call(&self.scratch.ops);
        if let (Some(memo), Some(certified)) = (self.memo.as_ref().filter(|_| !self.keep_ops), &reusable) {
            let decoded = &self.scratch;
            if let Some(shared) = memo.keep(vma, certified.context(), decoded.len, c.flow, c.fall_through,
                &c.flows, call_count, &decoded.mnemonic, &decoded.operands) {
                reusable = Some(shared);
            }
        }
        let text = std::mem::take(&mut self.scratch.mnemonic);
        let mnemonic = self.intern_mnemonic(&text);
        self.scratch.mnemonic = text;
        let decoded = &self.scratch;
        // The traversal extent is a conservative upper bound if a separate
        // length could not be obtained.
        let encoded_len = encoded_len.unwrap_or(decoded.len);
        if let Some(mut spare) = self.spare.take() {
            let record = Rc::get_mut(&mut spare).expect("retired record is exclusively owned");
            record.len = decoded.len;
            record.encoded_len = encoded_len;
            record.kind = c.flow.kind;
            record.is_call = c.flow.is_call;
            record.is_terminal = c.flow.is_terminal;
            record.post_call_branches = post_call_branches;
            record.fall_through = c.fall_through;
            record.flows.clone_from(&c.flows);
            record.call_count = call_count;
            record.mnemonic = mnemonic;
            record.operands.clone_from(&decoded.operands);
            record.reusable = reusable;
            Some(spare)
        } else {
            Some(Rc::new(ProbedInsn {
                len: decoded.len, encoded_len, kind: c.flow.kind, is_call: c.flow.is_call,
                is_terminal: c.flow.is_terminal, fall_through: c.fall_through,
                post_call_branches,
                flows: c.flows, call_count, mnemonic, operands: decoded.operands.clone(), reusable,
            }))
        }
    }

    /// The fingerprint of the candidate prologue at `entry` (the first
    /// [`FINGERPRINT_INSNS`] speculatively-decoded instructions). `None` if the
    /// prologue does not decode contiguously or carries an empty mnemonic.
    fn fingerprint(&mut self, entry: u64) -> Option<Fingerprint> {
        let mut mnems: [Option<Rc<str>>; FINGERPRINT_INSNS] = std::array::from_fn(|_| None);
        let mut total_len: u64 = 0;
        let mut vma = entry;
        for mnemonic in &mut mnems {
            let insn = self.probe(vma)?;
            if insn.mnemonic.is_empty() {
                return None;
            }
            *mnemonic = Some(Rc::clone(&insn.mnemonic));
            total_len += insn.len as u64;
            vma = vma.checked_add(insn.len as u64)?;
        }
        Some((mnems.map(Option::unwrap), total_len))
    }
}

/// Compute the function-start fingerprint at `entry` over the BUILT Listing (a
/// discovered function whose prologue is already decoded). Membership and lengths
/// come from the Listing's instruction model — these are reachable functions, so
/// each of the [`FINGERPRINT_INSNS`] steps must be a decoded instruction START
/// there, exactly as before.
///
/// The mnemonic TEXT comes from the Listing when it carries any, and otherwise is
/// re-decoded one address at a time through `decoder`. The Listing captures
/// disassembly text only when a text-reading consumer asked for it (see
/// `listing::decode::decode_one`), and this fingerprint needs just the first
/// `FINGERPRINT_INSNS` instructions of each function — re-decoding those is ~2 per
/// function instead of text for every instruction in the image.
///
/// That re-decode is equivalent only if it saw the SAME instruction the walk
/// recorded, which is not free: `Sleigh::one_instruction` commits `globalset`
/// context writes, and both the ARM (`TMode`) and MIPS (`ISA_MODE`) specs globalset
/// a decode mode at a branch target, so a later decode can leave an address in a
/// different mode than the walk read it in. The instruction length is the
/// observable of that — an alternate-ISA re-decode is a different width — so a
/// length disagreement declines the fingerprint outright rather than pairing one
/// instruction's mnemonic with another's stride.
fn fingerprint_in_listing(
    listing: &Listing,
    decoder: &mut GapDecoder,
    entry: u64,
) -> Option<Fingerprint> {
    fingerprint_over_listing(listing, entry, |vma| {
        decoder.probe(vma).map(|p| (p.mnemonic.to_string(), p.len))
    })
}

/// [`fingerprint_in_listing`] with the lazy re-decode as a parameter, so the
/// length-agreement guard is testable without a live SLEIGH decoder.
fn fingerprint_over_listing(
    listing: &Listing,
    entry: u64,
    mut redecode: impl FnMut(u64) -> Option<(String, u32)>,
) -> Option<Fingerprint> {
    let mut mnems: [Option<Rc<str>>; FINGERPRINT_INSNS] = std::array::from_fn(|_| None);
    let mut total_len: u64 = 0;
    let mut vma = entry;
    for slot in &mut mnems {
        let insn = listing.instruction_at(vma)?;
        let len = insn.len;
        let mnemonic = if listing.has_assembly() {
            insn.mnemonic.to_string()
        } else {
            let (mnemonic, probed_len) = redecode(vma)?;
            if probed_len != len {
                return None;
            }
            mnemonic
        };
        if mnemonic.is_empty() {
            return None;
        }
        *slot = Some(mnemonic.into());
        total_len += len as u64;
        vma = vma.checked_add(len as u64)?;
    }
    Some((mnems.map(Option::unwrap), total_len))
}

/// Build the function-start fingerprint histogram over every DISCOVERED function
/// (Ghidra's `funcStartMap`): map each prologue fingerprint to the number of
/// discovered functions that share it. The code after a `finally` block opens as
/// the compiler writes code too, and counts with them
/// (`kuna_callbackentry.rs (followed_pushes)`).
fn build_fingerprint_histogram(
    listing: &Listing,
    decoder: &mut GapDecoder,
) -> BTreeMap<Fingerprint, usize> {
    let mut hist: BTreeMap<Fingerprint, usize> = BTreeMap::new();
    let entries = listing.functions().map(|(&entry, _)| entry);
    let entries = entries.filter(|entry| !listing.past_pushes().contains(entry));
    for entry in entries.chain(crate::listing::kuna_callbackentry::followed_pushes(listing)) {
        if let Some(fp) = fingerprint_in_listing(listing, decoder, entry) {
            *hist.entry(fp).or_insert(0) += 1;
        }
    }
    hist
}

/// The kuna analog of `PseudoDisassembler.checkValidSubroutine` /
/// `followSubFlows`: starting at `entry`, follow the speculatively-decoded control
/// flow (fall-through + intra-function branches) and decide whether it is a valid
/// subroutine.
///
/// Faithful to the upstream predicate, scoped to the speculative decode:
///  - decode each reached instruction; an undecodable byte inside the gap, or an
///    out-of-range flow target, is a hard reject (`checkValidSubroutine` returns
///    false on a bad instruction / `!memory.contains`);
///  - a `RETURN` (terminal) reached on a path is a valid termination
///    (`didTerminate`); a computed/indirect jump is also a terminate signal
///    (`flowType.isComputed() ⇒ didTerminate = true`);
///  - a `CALL` or `JUMP` into already-discovered code "adds info"
///    (`didCallValidSubroutine`);
///  - reject a two-instruction-or-shorter routine ([`MIN_SUBROUTINE_INSNS`] —
///    `numInstr <= 2`);
///  - bound the walk at [`MAX_FOLLOW_INSNS`].
///
/// Returns `Some(body_insns)` (the VMAs the valid routine covers) on acceptance,
/// `None` on rejection. The body set lets the caller skip re-probing addresses
/// already inside an accepted routine.
fn check_valid_subroutine(
    decoder: &mut GapDecoder,
    listing: &Listing,
    entry: u64,
    gap_lo: u64,
    gap_hi: u64,
) -> Option<BTreeSet<u64>> {
    check_valid_subroutine_with_policy(decoder, listing, entry, gap_lo, gap_hi, false, None)
        .map(|(body, _adds_info)| body)
}

fn check_valid_subroutine_strict(
    decoder: &mut GapDecoder,
    listing: &Listing,
    entry: u64,
    gap_lo: u64,
    gap_hi: u64,
) -> Option<BTreeSet<u64>> {
    check_valid_subroutine_with_policy(decoder, listing, entry, gap_lo, gap_hi, true, None)
        .map(|(body, _adds_info)| body)
}

/// A strict speculative instruction must fit wholly before the next known
/// instruction start. Checking only `vma < gap_hi` lets a multi-byte decode
/// overlap bytes the Listing already assigned to another instruction.
fn strict_instruction_fits_gap(vma: u64, len: u32, gap_hi: u64) -> bool {
    vma.checked_add(u64::from(len)).is_some_and(|end| end <= gap_hi)
}

pub(crate) fn validate_referenced_targets(
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    candidates: impl IntoIterator<Item = u64>,
) -> Vec<u64> {
    let mut decoder = GapDecoder::new(translate, code_space, exec_ranges);
    let mut accepted = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    for target in candidates {
        if !listing.is_undefined(target) || claimed.contains(&target) {
            continue;
        }
        let gap_hi = listing.next_instruction_start_after(target).unwrap_or(u64::MAX);
        if let Some(body) =
            check_valid_subroutine_strict(&mut decoder, listing, target, target, gap_hi)
        {
            accepted.insert(target);
            claimed.extend(body);
        }
    }
    accepted.into_iter().collect()
}

/// Returns `Some((body, corroborated))`. `corroborated` is Ghidra's `addsInfo`
/// computed the upstream way — set by a CALL, or by a jump whose target is already a
/// decoded instruction, and by nothing else. It is deliberately NOT the local
/// `adds_info` that feeds the `didTerminate || didCallValidSubroutine` gate below:
/// that one also fires on a plain fall-through out of the gap into decoded code,
/// which is the signature of a mid-body phantom rather than evidence against one
/// (see [`kuna_aifcorroborate`]). Only the gap-walk accept ([`probe_gap_start`])
/// reads it; the two wrappers above drop it, because their callers carry their own
/// corroboration.
fn check_valid_subroutine_with_policy(
    decoder: &mut GapDecoder,
    listing: &Listing,
    entry: u64,
    gap_lo: u64,
    gap_hi: u64,
    strict: bool,
    required_entry: Option<u64>,
) -> Option<(BTreeSet<u64>, bool)> {
    let mut body = std::mem::take(&mut decoder.visited);
    let mut worklist = std::mem::take(&mut decoder.worklist);
    body.clear();
    worklist.clear();
    let mut prefix = LinearRun { start: entry, end: entry, stride: 1, strict };
    if let Some(run) = decoder.linear_run.filter(|run| run.strict == strict && run.contains(entry)) {
        if entry >= gap_lo && entry < gap_hi {
            let count = ((run.end.min(gap_hi) - entry) / run.stride)
                .min(MAX_FOLLOW_INSNS as u64);
            prefix.end = entry + count * run.stride;
            prefix.stride = run.stride;
        }
    }
    while decoder.linear_events.front().is_some_and(|event| event.addr < prefix.start) {
        decoder.linear_events.pop_front();
    }
    while decoder.linear_events.back().is_some_and(|event| event.addr >= prefix.end) {
        decoder.linear_events.pop_back();
    }
    let mut flags = (false, false);
    for event in &decoder.linear_events {
        worklist.extend_from_slice(&event.branches);
        flags.0 |= event.adds_info;
        flags.1 |= event.corroborated;
    }
    decoder.linear_run = (prefix.count() != 0).then_some(prefix);
    worklist.push(prefix.end);
    let accepted = follow_subroutine(
        decoder, listing, gap_lo, gap_hi, strict, prefix, flags, &mut body, &mut worklist);
    // A padding run can terminate before reaching the classified destination.
    // Check the actual instruction starts before materializing a rejected suffix.
    let accepted = accepted.filter(|_| required_entry.is_none_or(|at| prefix.contains(at) || body.contains(&at)));
    let result = accepted.map(|corroborated| (
        prefix.addresses().chain(body.iter().copied()).collect(), corroborated));
    decoder.visited = body;
    decoder.worklist = worklist;
    result
}

fn follow_subroutine(
    decoder: &mut GapDecoder,
    listing: &Listing,
    gap_lo: u64,
    gap_hi: u64,
    strict: bool,
    prefix: LinearRun,
    flags: (bool, bool),
    body: &mut HashSet<u64>,
    worklist: &mut Vec<u64>,
) -> Option<bool> {
    let validation_hi = decoder.prior_partition
        .map(|prior| prior.next_instruction_start_after(gap_lo).unwrap_or(u64::MAX))
        .unwrap_or(gap_hi);
    let mut did_terminate = false;
    let (mut adds_info, mut corroborated) = flags;
    let mut steps = prefix.count();
    let mut linear = prefix;
    let mut extend_linear = true;
    let mut speculative: HashSet<u64> = HashSet::new();
    let thumb_walk = prefix.start & 3 == 2
        || decoder.probe(prefix.start).is_some_and(|insn| insn.len == 2);

    'follow: while let Some(vma) = worklist.pop() {
        if prefix.contains(vma) || body.contains(&vma) {
            continue; // already followed (the VisitStat dedup)
        }
        #[cfg(test)]
        { decoder.validation_steps += 1; }
        steps += 1;
        if steps > MAX_FOLLOW_INSNS {
            if strict && !(decoder.frame_probe && did_terminate) {
                return None;
            }
            break;
        }

        // A flow target that has ALREADY been decoded by the Listing (i.e. it lands
        // in already-discovered code) is a legitimate flow into existing code, not a
        // byte we must re-decode. Only bytes INSIDE the gap are "must-decode-here".
        if vma < gap_lo || vma >= gap_hi {
            extend_linear = false;
            // Outside the gap: if it is decoded code, "adds info"; otherwise (data /
            // undecoded outside the gap) it is a bad flow target → reject.
            if listing.is_instruction_start(vma) {
                // (kuna) A Thumb walk cannot reach code the
                // function symbols state is A32 without an exchange.
                if thumb_walk && listing.in_a32_symbol_extent(vma) {
                    return None;
                }
                adds_info = true;
                continue;
            }
            if speculative.contains(&vma) {
                continue;
            }
            if !decoder.in_exec(vma) {
                return None;
            }
            // Recovered frames must not cut off a previously valid branch body.
            // Keep the original AIF limits and the strict validator's boundary.
            if strict {
                return None;
            }
            if vma < gap_lo || vma >= validation_hi {
                continue;
            }
            if !listing.is_undefined(vma) {
                return None;
            }
        }

        // Inside the gap: speculatively decode. An undecodable byte invalidates.
        if speculative.contains(&vma)
            && decoder.prologue_starts.as_ref().is_some_and(|starts| starts.contains(&vma))
        {
            continue;
        }
        let Some(insn) = decoder.probe(vma) else {
            if speculative.contains(&vma) {
                continue;
            }
            return None;
        };
        if strict && !strict_instruction_fits_gap(vma, insn.len, gap_hi) {
            if speculative.contains(&vma) {
                continue;
            }
            return None;
        }
        body.insert(vma);

        if insn.is_terminal {
            extend_linear = false;
            did_terminate = true;
            if !decoder.frame_probe && (!insn.is_call || insn.branches().is_empty()) {
                continue;
            }
        }
        if matches!(insn.kind, FlowKind::ComputedJump) {
            extend_linear = false;            // A computed/indirect jump with no static target is a terminate signal.
            did_terminate = true;
            if !decoder.frame_probe {
                continue;
            }
        }

        let mut event = RunEvent {
            addr: vma, branches: Vec::new(), adds_info: false, corroborated: false,
        };
        for &target in insn.calls() {
            if !decoder.in_exec(target) {
                if speculative.contains(&vma) {
                    continue 'follow;
                }
                return None; // flow leaves the executable image (`!memory.contains`)
            }
            // Upstream: "calls always add info".
            corroborated = true;
            event.corroborated = true;
            if !strict || listing.is_instruction_start(target) {
                adds_info = true;
                event.adds_info = true;
            }
        }
        if insn.post_call_branches {
            continue;
        }
        for &target in insn.branches() {
            if !decoder.in_exec(target) {
                if speculative.contains(&vma) {
                    continue 'follow;
                }
                return None; // flow leaves the executable image (`!memory.contains`)
            }
            // Upstream: "jumps must jump to existing code".
            if listing.is_instruction_start(target) {
                corroborated = true;
                event.corroborated = true;
            }
            if extend_linear { event.branches.push(target); }
            if speculative.contains(&vma) {
                speculative.insert(target);
            } else {
                speculative.remove(&target);
            }
            worklist.push(target); // branch target → intra-routine successor
        }
        if extend_linear {
            let fall = vma.checked_add(u64::from(insn.len));
            if vma == linear.end && fall.is_some() && insn.fall_through == fall
                && (linear.count() == 0 || linear.stride == u64::from(insn.len))
            {
                linear.stride = u64::from(insn.len);
                linear.end = fall.unwrap();
                decoder.linear_run = Some(linear);
                if event.adds_info || event.corroborated || !event.branches.is_empty() {
                    decoder.linear_events.push_back(event);
                }
            } else {
                extend_linear = false;
            }
        }
        if let Some(fall) = insn.fall_through {
            if decoder.frame_probe && (insn.is_call || speculative.contains(&vma)) {
                speculative.insert(fall);
            } else {
                speculative.remove(&fall);
            }
            worklist.push(fall);
        }
    }

    if prefix.count() + body.len() < MIN_SUBROUTINE_INSNS {
        return None; // `numInstr <= 2`
    }
    if !did_terminate && !adds_info {
        return None; // `didTerminate || didCallValidSubroutine`
    }
    Some(corroborated)
}

/// Run the AIF gap-walk (Ghidra's `added`) and return the accepted gap-start
/// entries.
///
/// `listing` is the built Listing (fingerprint corpus + the undefined-gap
/// partition + the function/instruction-count gate); `translate`/`code_space`/
/// `exec_ranges` drive the speculative gap decode. The result is the accepted gap
/// starts, address-sorted and deduped, ready to emit as [`AnalysisOutput::entries`].
///
/// Bails (returns empty) unless there are ≥ [`MINIMUM_FUNCTION_COUNT`] discovered
/// functions AND ≥ 1 decoded instruction (Ghidra's `funcCount` /
/// `getNumInstructions()` gate), or if no fingerprint reaches the threshold.
/// `aif strict` (GH-299) adds the structural rejects in [`kuna_aifstrict`]: the gap
/// cursor slides to the next 4-byte boundary instead of the next byte, probing only
/// an aligned address or a hole's first byte. `aif precise` (GH-313) also restores
/// upstream's second fingerprint test in [`kuna_aifcorroborate`]: an accept must
/// either add information or match a prologue 50 discovered functions share.
/// [`kuna_aifnoppad`] (GH-299) keeps every entry off padding and zero fill, and
/// `aifpoolslide` (GH-299) keeps it off literal-pool words in [`kuna_aifpoolslide`].
#[allow(clippy::too_many_arguments)]
pub fn run_aif(
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    aifstrict: bool,
    aifcorroborate: bool,
    aifbracket: Option<&kuna_aifbracket::BracketEvidence>,
    aifpoolslide: Option<&kuna_decomp::architecture::Architecture>,
) -> Vec<u64> {
    run_aif_sharing(listing, translate, code_space, exec_ranges, aifstrict, aifcorroborate, aifbracket,
        aifpoolslide, None, &mut Vec::new())
}

/// [`run_aif`] over decodes shared through `memo`. `blocks` receives the starts of
/// the code found in gaps that is a block of another function.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_aif_sharing(
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    aifstrict: bool,
    aifcorroborate: bool,
    aifbracket: Option<&kuna_aifbracket::BracketEvidence>,
    aifpoolslide: Option<&kuna_decomp::architecture::Architecture>,
    memo: Option<&Rc<crate::listing::kuna_decodememo::DecodeMemo>>,
    blocks: &mut Vec<u64>,
) -> Vec<u64> {
    let _probe = arm_gap_probe_scope(translate);
    let poolslide = aifpoolslide.map(|arch| (arch, Rc::clone(&code_space)));
    let mut decoder = GapDecoder::new(translate, code_space, exec_ranges);
    decoder.share(memo);
    let policy = GapWalk {
        strict: aifstrict, corroborate: aifcorroborate, bracket: aifbracket, noppad: true,
        poolslide,
    };
    let entries = aif_candidates(listing, listing, &mut decoder, policy, &BTreeMap::new(), None, None);
    blocks.append(&mut decoder.blocks);
    entries
}

/// Retain pre-frame validation extents while admitting starts only in current gaps.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_aif_after_frames(
    listing: &Listing,
    prior: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    aifstrict: bool,
    aifcorroborate: bool,
    aifbracket: Option<&kuna_aifbracket::BracketEvidence>,
    aifpoolslide: Option<&kuna_decomp::architecture::Architecture>,
    mut straight_line: Option<&mut BTreeSet<u64>>,
    memo: Option<&Rc<crate::listing::kuna_decodememo::DecodeMemo>>,
) -> Vec<u64> {
    let _probe = arm_gap_probe_scope(translate);
    let poolslide = aifpoolslide.map(|arch| (arch, Rc::clone(&code_space)));
    let mut decoder = GapDecoder::new(translate, code_space, listing.exec_ranges());
    decoder.share(memo);
    decoder.prior_partition = Some(prior);
    decoder.straight_line = straight_line.is_some().then(BTreeSet::new);
    let policy = GapWalk {
        strict: aifstrict, corroborate: aifcorroborate, bracket: aifbracket, noppad: true,
        poolslide,
    };
    let entries = aif_candidates(listing, listing, &mut decoder, policy, &BTreeMap::new(), None, None);
    if let (Some(out), Some(reached)) = (straight_line.as_deref_mut(), decoder.straight_line.take()) {
        out.extend(reached);
    }
    entries
}

/// Probe ARM gaps without publishing their modes; local IT state remains active.
pub(crate) fn arm_gap_probe_scope(
    translate: &dyn Translate,
) -> Option<kuna_sleigh::kuna_contextscope::ContextScope<'_>> {
    let scope = translate.context_scope()?;
    scope.protect_variable(b"TMode").ok()?;
    Some(scope)
}

#[cfg(test)]
fn run_aif_with_decoder(
    listing: &Listing,
    decoder: &mut GapDecoder,
    aifstrict: bool,
    aifcorroborate: bool,
    aifbracket: Option<&kuna_aifbracket::BracketEvidence>,
) -> Vec<u64> {
    let gap_walk = GapWalk {
        strict: aifstrict, corroborate: aifcorroborate, bracket: aifbracket, noppad: false,
        poolslide: None,
    };
    aif_candidates(listing, listing, decoder, gap_walk, &BTreeMap::new(), None, None)
}

/// The per-run AIF gap-walk policy flags.
#[derive(Clone)]
struct GapWalk<'e> {
    strict: bool,
    corroborate: bool,
    bracket: Option<&'e kuna_aifbracket::BracketEvidence>,
    noppad: bool,
    poolslide: Option<(&'e kuna_decomp::architecture::Architecture, Rc<AddrSpace>)>,
}

/// Disjoint inclusive byte ranges, keyed by their last byte. A candidate slot may
/// start inside an old instruction or contain the start of one.
#[derive(Default)]
struct ClaimedCode(BTreeMap<u64, u64>);

impl ClaimedCode {
    fn overlaps(&self, first: u64, last: u64) -> bool {
        self.0.range(first..).next().is_some_and(|(_, &start)| start <= last)
    }

    fn insert(&mut self, mut first: u64, mut last: u64) {
        while let Some((&end, &start)) = self.0.range(first.saturating_sub(1)..).next() {
            if start > last.saturating_add(1) { break; }
            self.0.remove(&end);
            first = first.min(start);
            last = last.max(end);
        }
        self.0.insert(last, first);
    }
}

/// Frame-prefix probes skip claimed spans and gaps containing no frame roots.
/// Only `listing` establishes code coverage; `corpus` may include provisional callees.
fn aif_candidates(
    listing: &Listing,
    corpus: &Listing,
    decoder: &mut GapDecoder,
    policy: GapWalk<'_>,
    frames: &BTreeMap<u64, u32>,
    roots: Option<&BTreeSet<u64>>,
    mut bodies: Option<&mut BTreeMap<u64, ProbedBody>>,
) -> Vec<u64> {
    let GapWalk { strict: aifstrict, corroborate: aifcorroborate, bracket, noppad, poolslide } = policy;
    let bracket = bracket.filter(|_| roots.is_none());
    let mut padding = (noppad && roots.is_none()).then(|| kuna_aifnoppad::PaddingRuns::new(decoder));
    let mut literals = if roots.is_some() {
        kuna_framepool::literals(listing, decoder, frames, poolslide)
    } else {
        poolslide.map(|(arch, code_space)| {
            kuna_aifpoolslide::LiteralWords::from_listing(listing, kuna_poolentry::DecodeMode { arch, code_space })
        })
    };
    if corpus.function_count() < MINIMUM_FUNCTION_COUNT || corpus.num_instructions() == 0 {
        return Vec::new();
    }

    let hist = build_fingerprint_histogram(corpus, decoder);
    if !hist.values().any(|&c| c >= FINGERPRINT_THRESHOLD) {
        return Vec::new();
    }
    let sparc_v9 = roots.is_none() && kuna_sparcprologue::is_v9(decoder);

    let mut accepted: BTreeSet<u64> = BTreeSet::new();
    let mut claimed = ClaimedCode::default();

    // Walk every undefined gap: `first_undefined_after(start)` returns the next
    // undefined executable VMA. Probe it, then advance past whatever we resolved
    // (the accepted body, or one byte on a reject) and continue.
    let mut frame_spans = frames.iter().peekable();
    let stride = decoder.translate.translate_base().section_instruction_stride
        .filter(|_| listing.has_section_origins());
    if stride.is_some() {
        // Multiple direct targets may decode overlapping instructions. A short
        // inner instruction cannot release bytes of an enclosing instruction,
        // even across a section boundary.
        for (&at, insn) in listing.instructions() {
            if insn.len > 0 {
                claimed.insert(at, at.saturating_add(u64::from(insn.len - 1)));
            }
        }
    }
    let mut cursor = if stride.is_some() {
        listing.first_undefined_at_or_after(0)
    } else {
        listing.first_undefined_after(0)
    };
    // Touching or overlapping decoder windows describe one set of available
    // bytes. Only an actual section boundary restarts the grid.
    let restricted = (decoder.exec_ranges != listing.exec_ranges()).then(|| {
        crate::listing::xrefs::range_union(decoder.exec_ranges.iter().copied()
            .filter(|&(lo, hi)| lo < hi).collect())
    });
    let windows = restricted.as_deref();
    let mut section_start = 0;
    let mut scan_end = 0;
    let mut gap_hi = u64::MAX;
    // (kuna, `aiflinear`) A declared slot grid has no interior slots to split, and
    // the frame-root walk starts only at prologues.
    let mut linear = (stride.is_none() && roots.is_none() && frames.is_empty())
        .then(kuna_aiflinear::LinearDecode::default);
    // (kuna, `aifrunin`) The end of the last body claimed.
    let mut consumed = 0;
    while let Some(gap_start) = cursor {
        // Follow the linear decode up to the cursor before the decoder retires the
        // addresses below it. A hole opens where the decoded code stopped falling
        // through.
        if let Some(chain) = &mut linear {
            if kuna_aifstrict::is_hole_start(listing, gap_start) {
                chain.restart_at_hole(gap_start);
            }
            chain.reach(decoder, listing, literals.as_ref(), gap_start);
        }
        decoder.retire_before(gap_start);
        while frame_spans.peek().is_some_and(|&(&start, &len)| {
            start.saturating_add(u64::from(len)) <= gap_start
        }) {
            frame_spans.next();
        }
        if let Some(&(&start, &len)) = frame_spans.peek() {
            if start <= gap_start {
                cursor = listing.first_undefined_after(start.saturating_add(u64::from(len) - 1));
                continue;
            }
        }
        // The extent of THIS contiguous undefined gap: from `gap_start` up to the
        // next decoded instruction start (or, if none, an open upper bound). Only
        // this interior is "must-decode-here"; flows past it into discovered code
        // are legitimate.
        if gap_start >= scan_end {
            gap_hi = listing.next_instruction_start_after(gap_start).unwrap_or(u64::MAX);
            // The listing owns the section boundaries. A caller may restrict
            // speculative decoding to disjoint windows within that listing.
            let Some((base, section_end)) = listing.range_containing_or_after(gap_start) else { break };
            let mut end = section_end;
            if let Some(windows) = windows {
                let Some((lo, hi)) = next_window(windows, gap_start) else { break };
                if gap_start < lo {
                    cursor = listing.first_undefined_at_or_after(lo);
                    continue;
                }
                end = end.min(hi);
            }
            section_start = base;
            scan_end = gap_hi.min(end);
        }
        if roots.is_some_and(|roots| roots.range(gap_start..gap_hi).next().is_none()) {
            cursor = if gap_hi == u64::MAX { None } else { listing.first_undefined_after(gap_hi) };
            continue;
        }

        // (kuna, `aif strict`) The cursor slides to the next instruction-alignment
        // boundary rather than the next byte, and only an aligned address or a
        // hole's first byte is a candidate at all.
        let (allowed, mut advanced) = if let Some(width) = stride {
            section_probe(section_start, gap_start, scan_end, width)
        } else if aifstrict {
            (kuna_aifstrict::probe_allowed(listing, gap_start),
             kuna_aifstrict::next_probe_after(gap_start, gap_hi))
        } else {
            (true, gap_start.saturating_add(1))
        };
        let last = stride.map_or(gap_start, |width| gap_start.saturating_add(u64::from(width.get() - 1)));
        // A trained fingerprint can have the right total length while its first
        // instruction exceeds the slot. Check before classifying or walking the body.
        let probe_here = allowed && listing.is_undefined(gap_start) && !claimed.overlaps(gap_start, last)
            && stride.is_none_or(|width| decoder.probe(gap_start).is_some_and(|insn| insn.encoded_len <= width.get()))
            && !bracket.is_some_and(|evidence| evidence.in_switch_table(listing, gap_start));
        // (kuna, `aifnoppad`) No entry starts on filler: filler in front of a known
        // function or zero fill is not probed, and an accept moves past padding.
        let filler = match &mut padding {
            Some(runs) if probe_here => runs.classify(listing, decoder, gap_start, stride.is_some()),
            _ => kuna_aifnoppad::Filler::No,
        };
        if probe_here && filler != kuna_aifnoppad::Filler::Refuse {
            let entry_allowed = |decoder: &GapDecoder, at| stride.is_none_or(|width| {
                let slot_available = if (gap_start..scan_end).contains(&at) {
                    section_probe(section_start, at, scan_end, width).0
                } else {
                    at < gap_hi && entry_fits_slot(listing, at, width, windows)
                };
                slot_available && !claimed.overlaps(at, at.saturating_add(u64::from(width.get() - 1)))
                    && decoder.recorded_instruction(at).is_some_and(|insn| insn.encoded_len <= width.get())
            });
            let pool_end = literals.as_ref().and_then(|lits| lits.run_end(gap_start));
            // A padding suffix has the same destination as the whole run. Check it
            // before constructing its body, unless a literal pool supplies the entry.
            let padding_entry = match (pool_end, filler) {
                (None, kuna_aifnoppad::Filler::Before(at)) => Some(at),
                _ => None,
            };
            // (kuna, `aiflinear`) The entry an accept would state may not split an
            // instruction of the linear decode; refusing it claims no body.
            let planned = pool_end.or(padding_entry).unwrap_or(gap_start);
            let splits = linear.as_mut()
                .is_some_and(|chain| chain.splits(decoder, listing, literals.as_ref(), planned));
            let probe = if splits || (pool_end.is_none() && filler == kuna_aifnoppad::Filler::Blocked)
                || padding_entry.is_some_and(|at| !entry_allowed(decoder, at)) {
                Probe::Reject
            } else {
                let trained = probe_gap_start(decoder, listing, &hist, gap_start, gap_hi, aifcorroborate, padding_entry);
                if matches!(trained, Probe::Reject) && sparc_v9 && padding_entry.is_none()
                    && kuna_sparcprologue::v9_entry(decoder, gap_start, scan_end)
                    && !claimed.overlaps(gap_start, gap_start + 11)
                {
                    match check_valid_subroutine_with_policy(decoder, listing, gap_start, gap_start, gap_hi, false, None) {
                        Some((body, true)) => Probe::Accept(body),
                        _ => trained,
                    }
                } else {
                    trained
                }
            };
            // (kuna, `aifbracket`) A fragment of the enclosing known function is
            // refused but, like an `aif precise` refusal, consumes its body.
            let probe = match probe {
                Probe::Accept(body) if bracket.is_some_and(|evidence| {
                    kuna_aifbracket::rejects(listing, decoder, evidence, gap_start, &body)
                }) => Probe::Uncorroborated(body),
                other => other,
            };
            // (kuna, `aifrunin`) So is a candidate the code in front of it, in the
            // same hole, falls through into.
            let mut run_in = None;
            let probe = match (probe, bracket) {
                (Probe::Accept(body), Some(evidence)) => {
                    let at = padding_entry.unwrap_or(gap_start);
                    match kuna_aifrunin::run_in(listing, decoder, evidence, consumed, at, gap_hi) {
                        kuna_aifrunin::RunIn::No => Probe::Accept(body),
                        kuna_aifrunin::RunIn::Block(start) => {
                            decoder.blocks.push(start);
                            Probe::Uncorroborated(body)
                        }
                        kuna_aifrunin::RunIn::Function(start, whole) => {
                            run_in = Some(start);
                            Probe::Accept(whole)
                        }
                    }
                }
                (other, _) => other,
            };
            // (kuna, `aifpoolslide`) A candidate on a literal-pool word plants its
            // accept on the code after the pool; it is refused, consuming its body,
            // when that is data, and rejected when its body never decoded there.
            let mut probe = match (probe, pool_end) {
                (Probe::Accept(body), Some(end))
                    if !literals.as_ref().is_some_and(|l| l.may_plant(end)) =>
                {
                    Probe::Uncorroborated(body)
                }
                (Probe::Accept(body), Some(end)) if body.contains(&end) => Probe::Accept(body),
                (Probe::Uncorroborated(body), Some(_)) => Probe::Uncorroborated(body),
                (_, Some(_)) => Probe::Reject,
                (probe, None) => probe,
            };
            let mut entry = pool_end.or(run_in).or(padding_entry).unwrap_or(gap_start);
            if let Probe::Accept(body) = &mut probe {
                if roots.is_none() && entry == gap_start {
                    if let Some(prefix) = kuna_sparcprologue::prefix(decoder, listing, &claimed, entry) {
                        body.extend([prefix, prefix + 4]);
                        entry = prefix;
                    }
                }
            }
            if matches!(probe, Probe::Accept(_)) {
                match kuna_packetstart::start(decoder, listing, &claimed, entry) {
                    kuna_packetstart::Start::Here => {}
                    kuna_packetstart::Start::At(first) => {
                        if let Probe::Accept(body) = &mut probe {
                            body.extend((first..entry).step_by(4));
                        }
                        entry = first;
                    }
                    kuna_packetstart::Start::Claimed => probe = Probe::Reject,
                }
            }
            // A pool, padding run or reconstructed prologue can move the entry.
            // Check that new slot before either outcome claims the body.
            if entry != gap_start && !matches!(probe, Probe::Reject) && !entry_allowed(decoder, entry) {
                probe = Probe::Reject;
            }
            if let Probe::Accept(body) | Probe::Uncorroborated(body) = &probe {
                if let Some(lits) = &mut literals {
                    lits.add_body(listing, decoder, body);
                }
                for &at in body {
                    // Without a declared slot width retain the ordinary start-only policy.
                    let last = stride.map_or(at, |_| at.saturating_add(u64::from(decoder.recorded(at).len - 1)));
                    claimed.insert(at, last);
                }
                advanced = body.last().copied().unwrap_or(gap_start).saturating_add(1);
                // (kuna, `aiflinear`) The cursor resumes after the start of the
                // body's last instruction, which is decoded code.
                if let (Some(chain), Some(&last)) = (&mut linear, body.last()) {
                    chain.restart(last);
                }
                consumed = body.last().map_or(consumed, |&at| at.saturating_add(u64::from(decoder.recorded(at).len)));
            }
            match probe
            {
                Probe::Accept(body) => {
                    if let Some(bodies) = &mut bodies {
                        bodies.insert(entry, body.iter().copied().filter(|&at| at >= entry)
                            .map(|at| (at, decoder.recorded(at))).collect());
                    }
                    if let Some(mut reached) = decoder.straight_line.take() {
                        for insn in body.iter().filter_map(|&at| decoder.probe(at)) {
                            reached.extend(insn.fall_through);
                            if insn.kind == FlowKind::ConditionalBranch {
                                reached.extend(insn.branches());
                            }
                        }
                        decoder.straight_line = Some(reached);
                    }
                    accepted.insert(entry);
                }
                // (kuna, `aif precise`) An uncorroborated candidate is refused
                // as an ENTRY but still consumes its body. Without that, refusing
                // an accept hands the cursor back to the interior of the same hole
                // and it accepts a worse candidate deeper inside — measured on the
                // 3.4 MB PE witness as mid-body entries RISING by 222 while 1,100
                // real entries were lost. See `kuna_aifcorroborate`.
                Probe::Uncorroborated(body) => {
                    if let Some(refused) = &mut decoder.straight_line {
                        refused.extend(body.iter().copied());
                    }
                }
                Probe::Reject => {}
            }
        }

        // Advance to the next undefined gap strictly after the address we consumed.
        cursor = if advanced > gap_start && advanced < scan_end {
            Some(advanced)
        } else {
            listing.first_undefined_at_or_after(advanced)
                .filter(|&next| next > gap_start)
        };
    }

    accepted.into_iter().collect()
}

/// First sorted, disjoint decoder window containing or following `at`.
fn next_window(windows: &[(u64, u64)], at: u64) -> Option<(u64, u64)> {
    windows.get(windows.partition_point(|&(_, hi)| hi <= at)).copied()
}

fn entry_fits_slot(
    listing: &Listing,
    at: u64,
    width: core::num::NonZeroU32,
    windows: Option<&[(u64, u64)]>,
) -> bool {
    let Some((base, mut end)) = listing.range_containing_or_after(at) else { return false };
    if let Some(windows) = windows {
        let Some((lo, hi)) = next_window(windows, at) else { return false };
        if at < lo { return false; }
        end = end.min(hi);
    }
    // A backward prologue can be in a different undefined gap.
    let gap_end = listing.next_instruction_start_after(at).unwrap_or(u64::MAX);
    at >= base && listing.is_undefined(at) && section_probe(base, at, end.min(gap_end), width).0
}

/// Membership and next probe, bounded so adjacent sections restart at their own origin.
fn section_probe(base: u64, at: u64, end: u64, stride: core::num::NonZeroU32) -> (bool, u64) {
    let width = u64::from(stride.get());
    let offset = (at - base) % width;
    (offset == 0 && end - at >= width, at.saturating_add(width - offset).min(end))
}

/// The outcome of one gap-start probe. `Uncorroborated` is `aif precise`'s
/// refusal and exists as its own variant because it is not a plain `Reject`: the
/// candidate DID disassemble into a valid subroutine, so the cursor must still
/// consume its body rather than fall back into it.
enum Probe {
    Accept(BTreeSet<u64>),
    Uncorroborated(BTreeSet<u64>),
    Reject,
}

/// Probe a single gap start: speculatively decode its prologue, require its
/// fingerprint to match a ≥-threshold histogram entry, and run the valid-subroutine
/// check.
///
/// `aif precise` (GH-313) additionally applies upstream's SECOND fingerprint
/// test here, which is the only frame where both of its inputs exist: the
/// `startCount` histogram hit computed just above, and the corroboration flag the
/// validity walk returns. See [`kuna_aifcorroborate`].
fn probe_gap_start(
    decoder: &mut GapDecoder,
    listing: &Listing,
    hist: &BTreeMap<Fingerprint, usize>,
    gap_start: u64,
    gap_hi: u64,
    aifcorroborate: bool,
    required_entry: Option<u64>,
) -> Probe {
    let Some(fp) = decoder.fingerprint(gap_start) else { return Probe::Reject };
    let count = hist.get(&fp).copied().unwrap_or(0);
    if count < FINGERPRINT_THRESHOLD {
        return Probe::Reject;
    }
    let Some((body, corroborated)) =
        check_valid_subroutine_with_policy(decoder, listing, gap_start, gap_start, gap_hi, false, required_entry)
    else {
        return Probe::Reject;
    };
    if aifcorroborate && !kuna_aifcorroborate::accepts(corroborated, count) {
        return Probe::Uncorroborated(body);
    }
    Probe::Accept(body)
}

pub(crate) fn validate_pointer_targets(
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    candidates: impl IntoIterator<Item = u64>,
) -> Vec<u64> {
    let candidates: Vec<u64> =
        candidates.into_iter().filter(|&target| listing.is_undefined(target)).collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut decoder = GapDecoder::new(translate, code_space, exec_ranges);
    let hist = build_fingerprint_histogram(listing, &mut decoder);
    if !hist.values().any(|&count| count >= FINGERPRINT_THRESHOLD) {
        return Vec::new();
    }

    let mut accepted = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    for target in candidates {
        if claimed.contains(&target) {
            continue;
        }
        let Some(fp) = decoder.fingerprint(target) else { continue };
        if hist.get(&fp).copied().unwrap_or(0) < FINGERPRINT_THRESHOLD {
            continue;
        }
        let gap_hi = listing.next_instruction_start_after(target).unwrap_or(u64::MAX);
        if let Some(body) =
            check_valid_subroutine_strict(&mut decoder, listing, target, target, gap_hi)
        {
            accepted.insert(target);
            claimed.extend(body);
        }
    }
    accepted.into_iter().collect()
}

// ===========================================================================
// Stage 2: raw, mode-aware LR-saving ARM prologue gap seeding
// ===========================================================================

/// Recover LR-saving frame prologues in undefined ARM code. The bytes, address
/// alignment and live TMode must agree; ARM and Thumb encodings are distinct.
/// Validate the complete reachable body before admitting a root, reject overlap
/// with known instructions or an unclaimed escape, and suppress body interiors.
/// Preserve AIF-supported prefixes that reach a frame before installing roots.
/// Both Listing and reference walks use this under `funcstart_patterns`.
pub fn raw_arm_prologue_seeds(
    file: &object::File, listing: &Listing,
    arch: &kuna_decomp::architecture::Architecture, translate: &dyn Translate,
    code_space: Rc<AddrSpace>, exec_ranges: &[(u64, u64)],
) -> Vec<u64> {
    raw_arm_frames(&crate::kuna_imageview::ObjectView::new(file), listing, arch, translate, code_space, exec_ranges, false, None).roots
}

pub fn raw_thumb_prologue_seeds(
    file: &object::File,
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
) -> Vec<u64> {
    kuna_thumbframes::seeds(file, listing, translate, code_space, exec_ranges)
}

/// `memo`, for the inventory's recovery, shares every decode with the rest of
/// that recovery; reference walks (`capture_xrefs`) keep replayable p-code.
#[allow(clippy::too_many_arguments)]
pub(crate) fn raw_arm_frames(
    view: &dyn crate::kuna_imageview::ImageView,
    listing: &Listing,
    arch: &kuna_decomp::architecture::Architecture,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    capture_xrefs: bool,
    memo: Option<&Rc<crate::listing::kuna_decodememo::DecodeMemo>>,
) -> ArmFrames {
    if view.architecture() != object::Architecture::Arm {
        return ArmFrames::default();
    }

    let context = translate.context_scope();
    if let Some(scope) = &context {
        let _ = scope.protect_variable(b"TMode");
    }
    let little = !translate.is_big_endian();
    let mut decoder = GapDecoder::new(translate, code_space, exec_ranges);
    decoder.frame_probe = true;
    decoder.full_capture = capture_xrefs.then(Default::default);
    let mut frames = ArmFrames::default();
    if let Some(memo) = memo.filter(|_| !capture_xrefs) {
        decoder.share(Some(memo));
        frames = ArmFrames::sharing(memo);
    }
    let mut accepted: BTreeSet<u64> = BTreeSet::new();
    let mut claimed: BTreeMap<u64, u32> = BTreeMap::new();

    // Address-ordered scan (executable_sections is address-sorted upstream), so the
    // `claimed` body-dedup sees a real function's entry before any prologue-shaped
    // byte-pair in its interior.
    let mut candidates: BTreeSet<u64> = BTreeSet::new();
    let mut scan = |sec_addr: u64, data: &[u8]| {
        // Snap to the first even (2-byte-aligned) VMA in the section, then stride
        // by two; the mode-aware matcher additionally requires ARM word alignment.
        let mut off = (sec_addr as usize) & 1;
        while off + 1 < data.len() {
            let vma = sec_addr + off as u64;
            if listing.is_undefined(vma)
                && kuna_armprologue::matches(little, arch, &decoder.code_space, vma, data, off)
            {
                candidates.insert(vma);
            }
            off += 2;
        }
    };
    match view.object() {
        Some(file) => {
            for (sec_addr, _sec_hi, data) in crate::entry::executable_sections(file) {
                scan(sec_addr, &data);
            }
        }
        None => {
            for region in view.regions().into_iter().filter(|r| r.code) {
                let data = region.byte_slice();
                if !data.is_empty() {
                    scan(region.address, data);
                }
            }
        }
    }
    decoder.prologue_starts = Some(Rc::new(candidates.clone()));
    // Address order, so an accepted routine claims its body before a
    // prologue-shaped halfword in its interior is considered.
    for vma in candidates {
        if claimed.range(..=vma).next_back()
            .is_some_and(|(&start, &len)| vma - start < u64::from(len))
        {
            continue;
        }
        let gap_hi = listing.next_instruction_start_after(vma).unwrap_or(u64::MAX);
        let Some(body) = check_valid_subroutine_strict(&mut decoder, listing, vma, vma, gap_hi)
        else {
            continue;
        };
        accepted.insert(vma);
        let spans: Vec<_> = body.into_iter().map(|start| {
            (start, decoder.probe(start).unwrap().len)
        }).collect();
        claimed.extend(spans.iter().copied());
        if arch.analysis_aif.enabled() || capture_xrefs {
            frames.validated(vma, spans, &mut decoder);
        } else {
            frames.validated_body(vma, spans);
        }
    }

    if arch.analysis_aif.enabled() && !accepted.is_empty() && listing.function_count() >= MINIMUM_FUNCTION_COUNT {
        let policy = kuna_framepool::policy(arch, Rc::clone(&decoder.code_space));
        let replacements = frames.reconcile(listing, listing, &mut decoder, &accepted, &[], policy);
        accepted.retain(|root| !replacements.contains_key(root));
        accepted.extend(replacements.values().copied());
        frames.replaced = replacements;
    }
    frames.roots = accepted.into_iter().collect();
    frames
}

/// Reconsider provisional frame entries using the expanded fingerprint corpus,
/// while validating prefixes against the partition and context from before frame discovery.
#[allow(clippy::too_many_arguments)]
pub(crate) fn arm_frame_prefixes(
    frames: &mut ArmFrames,
    listing: &Listing,
    corpus: &Listing,
    roots: &BTreeSet<u64>,
    focused: &[u64],
    frame_context: Option<&kuna_sleigh::kuna_contextscope::ContextScope<'_>>,
    arch: &kuna_decomp::architecture::Architecture,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
) -> BTreeMap<u64, u64> {
    if !arch.analysis_aif.enabled() || roots.is_empty() || corpus.function_count() < MINIMUM_FUNCTION_COUNT {
        return BTreeMap::new();
    }
    let context = frame_context.map(|scope| scope.probe_original())
        .or_else(|| translate.context_scope());
    if let Some(scope) = &context {
        let _ = scope.protect_variable(b"TMode");
    }
    let mut decoder = GapDecoder::new(translate, code_space, listing.exec_ranges());
    decoder.frame_probe = true;
    decoder.prologue_starts = Some(Rc::new(roots.clone()));
    let policy = kuna_framepool::policy(arch, Rc::clone(&decoder.code_space));
    frames.reconcile(listing, corpus, &mut decoder, roots, focused, policy)
}

fn reconcile_frame_prefixes(
    listing: &Listing,
    corpus: &Listing,
    decoder: &mut GapDecoder,
    roots: &BTreeSet<u64>,
    mut claimed: BTreeMap<u64, u32>,
    policy: GapWalk<'_>,
    bodies: &mut BTreeMap<u64, ProbedBody>,
) -> BTreeMap<u64, u64> {
    let mut accepted = roots.clone();
    let mut replacements = BTreeMap::new();
    let prefixes = aif_candidates(listing, corpus, decoder, policy, &claimed, Some(roots), Some(bodies));
    for prefix in prefixes {
        if !listing.is_undefined(prefix) || roots.contains(&prefix) {
            continue;
        }
        if claimed.range(..=prefix).next_back()
            .is_some_and(|(&start, &len)| prefix - start < u64::from(len))
        {
            continue;
        }
        let gap_hi = listing.next_instruction_start_after(prefix).unwrap_or(u64::MAX);
        if accepted.range(prefix..gap_hi).next().is_none() {
            continue;
        }
        let spans: Vec<_> = bodies[&prefix].iter().map(|(&start, insn)| (start, insn.len)).collect();
        let interior: Vec<_> = spans.iter().filter(|(start, _)| *start >= prefix)
            .flat_map(|&(start, len)| {
                accepted.range(start..start.saturating_add(u64::from(len))).copied()
            }).collect();
        if !interior.is_empty() {
            for root in interior {
                accepted.remove(&root);
                replacements.insert(root, prefix);
            }
            accepted.insert(prefix);
            claimed.extend(spans);
        }
    }
    replacements
}

/// True iff the 2 (or 4) bytes at `data[off..]` are a canonical **LR-saving Thumb
/// prologue** — `PUSH {..,lr}` (16-bit `0xB5xx`) or `PUSH.W {..,lr}` (32-bit
/// `0xE92D..` with the LR bit). Little-endian (Cortex-M).
///
/// - `PUSH {registers, lr}` T1: `1011 0101 <register_list:8>` = halfword `0xB5xx`,
///   stored little-endian as bytes `[xx, 0xB5]` — so `data[off+1] == 0xB5`
///   (angr's `rb"[\x00-\xff]\xb5"`).
/// - `PUSH.W {registers, lr}` T2 (`STMDB SP!`): first halfword `0xE92D` stored as
///   `[0x2D, 0xE9]`; the second halfword's bit 14 is `M` (LR). Requiring the LR bit
///   (`data[off+3] & 0x40`, bit 14 lives in the high byte of the 2nd halfword)
///   keeps a non-LR `STMDB SP!` (a mid-function register spill, not a prologue) out
///   — the precision refinement over angr's unconditional
///   `rb"\x2d\xe9[\x00-\xff][\x00-\xff]"`.
fn is_thumb_lr_prologue(data: &[u8], off: usize) -> bool {
    if off + 1 >= data.len() {
        return false;
    }
    // PUSH {..,lr} — 16-bit.
    if data[off + 1] == 0xB5 {
        return true;
    }
    // PUSH.W {..,lr} — 32-bit, require the second halfword's LR bit.
    data[off] == 0x2D
        && data[off + 1] == 0xE9
        && off + 3 < data.len()
        && (data[off + 3] & 0x40) != 0
}

// ===========================================================================
// Stage 3: code-pointer-table (vtable / callback / ISR-handler) gap seeding
// ===========================================================================

/// (kuna, Stage-3 ARM discovery) The **code-pointer-table seed** scan — the kuna
/// analog of Ghidra's reference-based function discovery (`ArmThumbFunctionTableScript`
/// / the loader's data-pointer markup) and angr's `_seg_list` pointer scanning over
/// `.data`/`.rodata`/`.text`.
///
/// # Why this exists (the frameless-callback residual after Stages 1-2)
///
/// Stages 1-2 seed the recursive-descent walk from `<patternpairs>` epilogue-paired
/// starts and from canonical LR-saving Thumb prologues (`PUSH {..,lr}` /
/// `PUSH.W {..,lr}`), and the walk follows every *direct* `BL`/`BLX <imm>`. That
/// covers the whole statically-reachable + canonical-prologue population. The residual
/// is functions reachable ONLY through an indirect / data path — their address is
/// stored (Thumb-bit set) in a function-pointer **table** (an RTOS command/vtable, a
/// driver op-struct, a Cortex-M exception vector) and reached via `BLX <reg>` /
/// `LDR pc,[..]`, so no static CALL edge and no epilogue-pair points at them, and
/// their prologue may be a bare `SUB SP,#imm` / `PUSH {..}` (no LR) / `VPUSH` that
/// the LR-only Stage-2 matcher structurally skips.
///
/// # Mechanism (measured across cf2 / usart-stdio / betaflight: +12 real, 0 false)
///
/// Scan every allocated section at 4-byte alignment for a word whose value, with the
/// Thumb bit cleared, points into an executable range (a code pointer). For each such
/// target that survives the precision guards, seed it as a function. The corroborating
/// **code-pointer reference** is what lets this safely admit a non-LR-push prologue
/// that Stage-2 conservatively rejects.
///
/// # Precision — the triple signal (why this stays at ~100% and never chases the
/// angr-over-discovery trap, e.g. crazyflie's descriptor table @0x8075xxx that
/// force-complete-scan misreads as functions)
///
///  1. **gap-only** ([`Listing::is_undefined`]) + **body-claim dedup** — a target
///     already covered by the walk, or inside an already-accepted Stage-3 body, is
///     skipped (never split a discovered function). Same guards as Stages 1-2.
///  2. **stack-frame prologue** ([`is_thumb_function_prologue`]) — the target's first
///     bytes must be a frame-establishing Thumb prologue (`PUSH`/`PUSH.W`/`SUB SP`/
///     `SUB.W SP`/`VPUSH`/`STMDB SP!`). A data word that coincidentally points into a
///     code gap almost never lands on a prologue; the pointed-to bytes of a real
///     function entry (nearly) always do.
///  3. **`check_valid_subroutine`** — the SAME validity predicate Stages 1-2 use: the
///     candidate must speculatively decode (in the painted Thumb `TMode`) into a valid
///     subroutine (> 2 instructions, reaches a clean RET / computed jump / adds-info
///     call, no undecodable byte, no out-of-image flow).
///
/// ARM-gated (Thumb code pointers): a strict no-op on every non-ARM object. The result
/// is the accepted target VMAs, address-sorted, fed to the recursive-descent walk as
/// ADDITIONAL seeds (parallel to Stages 1-2), so the walk expands each into a full
/// function and discovers its callees. Gated end-to-end by the same
/// `funcstart_patterns` discovery flag its caller checks — no new stage-model option —
/// so x86-64 / console / datatest are byte-identical.
pub fn code_pointer_table_seeds(
    file: &object::File,
    listing: &Listing,
    translate: &dyn Translate,
    code_space: Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
) -> Vec<u64> {
    use object::read::Object;
    use object::read::ObjectSection;
    // Thumb code pointers are an ARM-only notion; a strict no-op elsewhere.
    if file.architecture() != object::Architecture::Arm {
        return Vec::new();
    }
    let little = file.is_little_endian();

    // Executable section bytes, for the prologue byte-check of a pointer target.
    let execs = crate::entry::executable_sections(file);
    let exec_bytes_at = |vma: u64, n: usize| -> Option<Vec<u8>> {
        for &(lo, hi, ref data) in &execs {
            if vma >= lo && vma < hi {
                let off = (vma - lo) as usize;
                if off + n <= data.len() {
                    return Some(data[off..off + n].to_vec());
                }
                return None;
            }
        }
        None
    };
    let in_exec = |vma: u64| exec_ranges.iter().any(|&(lo, hi)| vma >= lo && vma < hi);

    // Collect candidate targets: 4-byte-aligned code pointers (Thumb bit set) in any
    // allocated section, address-sorted + deduped. Address order lets the `claimed`
    // body-dedup see a real entry before a pointer into its interior.
    let mut candidates: BTreeSet<u64> = BTreeSet::new();
    for sec in file.sections() {
        let sec_addr = sec.address();
        if sec_addr == 0 {
            continue;
        }
        let Ok(data) = sec.data() else { continue };
        // Snap to the first 4-aligned VMA in the section, then stride by four.
        let mut off = (4 - (sec_addr as usize & 3)) & 3;
        while off + 4 <= data.len() {
            let w = if little {
                u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
            } else {
                u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
            } as u64;
            // A Thumb function pointer has bit 0 set and points into executable memory.
            if (w & 1) != 0 && in_exec(w & !1) {
                candidates.insert(w & !1);
            }
            off += 4;
        }
    }

    let mut decoder = GapDecoder::new(translate, code_space, exec_ranges);
    let mut accepted: BTreeSet<u64> = BTreeSet::new();
    let mut claimed: BTreeSet<u64> = BTreeSet::new();

    for target in candidates {
        // gap-only + not already inside an accepted Stage-3 routine.
        if !listing.is_undefined(target) || claimed.contains(&target) {
            continue;
        }
        // The pointed-to entry must begin with a stack-frame prologue (the precision
        // signal that separates a real function pointer from a coincidental code
        // pointer / mid-function label / misread data descriptor).
        let Some(bytes) = exec_bytes_at(target, 4) else { continue };
        if !is_thumb_function_prologue(&bytes) {
            continue;
        }
        let gap_hi = listing.next_instruction_start_after(target).unwrap_or(u64::MAX);
        if let Some(body) = check_valid_subroutine(&mut decoder, listing, target, target, gap_hi) {
            accepted.insert(target);
            claimed.extend(body);
        }
    }

    accepted.into_iter().collect()
}

/// True iff the bytes at `data[0..]` are a canonical **stack-frame-establishing Thumb
/// prologue** — a broader set than [`is_thumb_lr_prologue`] (which requires the LR
/// bit), admissible here only because a corroborating code-pointer reference already
/// vouches for the target (see [`code_pointer_table_seeds`]). Little-endian (Cortex-M);
/// big-endian ARM would byte-swap, but Cortex-M is LE and this is the gated target.
///
/// Recognized entry prologues (first halfword):
///  - `PUSH {registers}` T1: `0xB4xx`/`0xB5xx` (with or without LR) — stored LE as
///    `[xx, 0xB4|0xB5]`, so `data[1] ∈ {0xB4, 0xB5}`.
///  - `SUB SP, SP, #imm` T1: `1011 0000 1 imm7` = `0xB0(0x80|imm7)` — `data[1]==0xB0`
///    with `data[0]` bit 7 set (the frame-allocation form, not `ADD SP`).
///  - `PUSH.W {registers}` / `STMDB SP!` T2: `0xE92D..` — LE `[0x2D, 0xE9, ..]`.
///  - `VPUSH {..}` T2: `0xED2D..` — LE `[0x2D, 0xED, ..]`.
///  - `SUB.W SP, SP, #imm` T2/T3: `0xF1AD..`/`0xF2AD..` — LE `[0xAD, 0xF1|0xF2, ..]`.
fn is_thumb_function_prologue(data: &[u8]) -> bool {
    if data.len() < 2 {
        return false;
    }
    // PUSH {..} (16-bit): 0xB4xx / 0xB5xx.
    if data[1] == 0xB4 || data[1] == 0xB5 {
        return true;
    }
    // SUB SP, SP, #imm (16-bit): 0xB0 with the imm7 form bit (bit 7 of the low byte).
    if data[1] == 0xB0 && (data[0] & 0x80) != 0 {
        return true;
    }
    if data.len() < 4 {
        return false;
    }
    // PUSH.W {..} / STMDB SP! (32-bit): first halfword 0xE92D.
    if data[0] == 0x2D && data[1] == 0xE9 {
        return true;
    }
    // VPUSH {..} (32-bit): first halfword 0xED2D.
    if data[0] == 0x2D && data[1] == 0xED {
        return true;
    }
    // SUB.W SP, SP, #imm (32-bit): first halfword 0xF1AD / 0xF2AD.
    if data[0] == 0xAD && (data[1] == 0xF1 || data[1] == 0xF2) {
        return true;
    }
    false
}

#[cfg(test)]
mod gap_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::Insn;

    // The fingerprint + gap-walk + valid-subroutine logic is exercised end-to-end
    // by the cross-crate `verify_aif.rs` gate (a stripped x86-64 fixture with a
    // function reachable only through a function-pointer table). The constants and
    // the pass identity are pinned here; the predicate helpers stay small.

    #[test]
    fn thresholds_match_ghidra() {
        assert_eq!(MINIMUM_FUNCTION_COUNT, 20);
        assert_eq!(FINGERPRINT_THRESHOLD, 4);
        assert_eq!(MIN_SUBROUTINE_INSNS, 3);
        assert_eq!(FINGERPRINT_INSNS, 2);
    }

    #[test]
    fn strict_candidate_instruction_cannot_cross_into_known_code() {
        assert!(strict_instruction_fits_gap(0x1000, 5, 0x1005));
        assert!(!strict_instruction_fits_gap(0x1000, 6, 0x1005));
        assert!(!strict_instruction_fits_gap(u64::MAX - 1, 4, u64::MAX));
    }

    #[test]
    fn section_grid_restarts_at_each_executable_section() {
        let stride = core::num::NonZeroU32::new(6).unwrap();
        assert_eq!(section_probe(0x1000, 0x1000, 0x100b, stride), (true, 0x1006));
        assert_eq!(section_probe(0x1000, 0x1002, 0x100b, stride), (false, 0x1006));
        assert_eq!(section_probe(0x1000, 0x1006, 0x100b, stride), (false, 0x100b));
        assert_eq!(section_probe(0x1000, 0x1006, 0x100c, stride), (true, 0x100c));
        assert_eq!(section_probe(0x100b, 0x100b, 0x1020, stride), (true, 0x1011));
        assert_eq!(section_probe(0x100b, 0x1011, 0x1020, stride), (true, 0x1017));
        assert_eq!(section_probe(u64::MAX - 5, u64::MAX - 5, u64::MAX, stride), (false, u64::MAX));
        assert_eq!(section_probe(u64::MAX - 6, u64::MAX - 6, u64::MAX, stride), (true, u64::MAX));
        assert_eq!(section_probe(u64::MAX - 2, u64::MAX - 1, u64::MAX, stride), (false, u64::MAX));
    }

    #[test]
    fn pass_identity_wiring() {
        let p = AggressiveInstructionFinderPass;
        assert_eq!(p.id(), "aif");
        assert_eq!(p.phase(), Phase::P1);
    }

    #[test]
    fn thumb_lr_prologue_matcher() {
        // PUSH {r4,lr} = 0xB510 -> LE bytes [0x10, 0xB5]; the second byte 0xB5 is
        // the discriminant (angr's `[\x00-\xff]\xb5`).
        assert!(is_thumb_lr_prologue(&[0x10, 0xB5], 0));
        assert!(is_thumb_lr_prologue(&[0xF0, 0xB5], 0)); // PUSH {r4-r7,lr}
        assert!(is_thumb_lr_prologue(&[0x00, 0xB5], 0)); // PUSH {lr}
        // PUSH.W {..,lr} = 0xE92D 0x4???  -> LE bytes [0x2D,0xE9, lo, hi] with the
        // LR bit (bit 14) set in `hi` (0x40).  0xE92D4800 = PUSH.W {r11,lr}.
        assert!(is_thumb_lr_prologue(&[0x2D, 0xE9, 0x00, 0x48], 0));
        assert!(is_thumb_lr_prologue(&[0x2D, 0xE9, 0xF0, 0x4F], 0)); // {r4-r11,lr}
        // A non-LR STMDB SP! (0xE92D 0x0???) is NOT a prologue — no LR bit.
        assert!(!is_thumb_lr_prologue(&[0x2D, 0xE9, 0x00, 0x0F], 0));
        // Random bytes / not-a-prologue.
        assert!(!is_thumb_lr_prologue(&[0x00, 0x00], 0));
        assert!(!is_thumb_lr_prologue(&[0xB5, 0x10], 0)); // 0xB5 in the wrong (low) byte
        // Bounds: too short for a 32-bit check falls back to the 16-bit test.
        assert!(!is_thumb_lr_prologue(&[0x2D, 0xE9], 0)); // no 2nd halfword => reject
        assert!(!is_thumb_lr_prologue(&[0x2D], 0));
    }

    #[test]
    fn thumb_function_prologue_matcher() {
        // PUSH {r4,lr} = 0xB510 -> LE [0x10,0xB5]; PUSH {r4} (no LR) = 0xB410.
        assert!(is_thumb_function_prologue(&[0x10, 0xB5]));
        assert!(is_thumb_function_prologue(&[0x10, 0xB4])); // push without LR (Stage-2 skips this)
        // SUB SP,SP,#8 = 0xB082 -> LE [0x82,0xB0]; the imm7-form bit (0x80) is set.
        assert!(is_thumb_function_prologue(&[0x82, 0xB0]));
        assert!(is_thumb_function_prologue(&[0x84, 0xB0])); // SUB SP,#0x10
        // ADD SP,SP,#imm = 0xB0(0x00|imm7) has bit7 CLEAR -> not a frame prologue.
        assert!(!is_thumb_function_prologue(&[0x02, 0xB0]));
        // PUSH.W {..} = 0xE92D.. ; VPUSH = 0xED2D.. ; SUB.W SP = 0xF1AD/0xF2AD.
        assert!(is_thumb_function_prologue(&[0x2D, 0xE9, 0x00, 0x48]));
        assert!(is_thumb_function_prologue(&[0x2D, 0xED, 0x04, 0x8B])); // vpush {d8}
        assert!(is_thumb_function_prologue(&[0xAD, 0xF1, 0x08, 0x0D])); // sub.w sp,sp,#8
        assert!(is_thumb_function_prologue(&[0xAD, 0xF2, 0x08, 0x0D]));
        // Non-prologues.
        assert!(!is_thumb_function_prologue(&[0x00, 0x00]));
        assert!(!is_thumb_function_prologue(&[0xB5, 0x10])); // 0xB5 in the wrong byte
        assert!(!is_thumb_function_prologue(&[0x2D, 0xE9])); // truncated 32-bit -> reject
        assert!(!is_thumb_function_prologue(&[0x2D]));
    }

    /// A text-free Listing builds a HYBRID fingerprint record — mnemonic from the
    /// re-decode, stride and total length from the Listing — and the re-decode is
    /// not guaranteed to see the instruction the walk saw: `Sleigh::one_instruction`
    /// commits `globalset` context writes, and both the ARM (`TMode`) and MIPS
    /// (`ISA_MODE`) specs globalset a decode mode at a branch target, so a later
    /// decode can change the mode a given address decodes in. The lengths are the
    /// observable, so a disagreement must decline the fingerprint rather than pair
    /// one instruction's mnemonic with another's stride.
    #[test]
    fn a_relaxed_redecode_declines_rather_than_mixing_two_instructions() {
        // Two 4-byte instructions the walk decoded, with no captured text — the
        // Listing a `--mode fast` load produces.
        let insn = |addr: u64, mnemonic: &str| Insn {
            addr,
            len: 4,
            fall_through: Some(addr + 4),
            flow: Default::default(),
            flows: Vec::new(),
            call_count: 0,
            mnemonic: mnemonic.to_string().into(),
            operands: String::new(),
            pcode: None,
        };
        let textless =
            Listing::from_insns_for_test(vec![insn(0x1000, ""), insn(0x1004, "")], false);

        // Agreement: the re-decode read the same two 4-byte instructions, so the
        // fingerprint is exactly what a text-carrying Listing would have produced.
        let agreeing = |vma: u64| Some((if vma == 0x1000 { "PUSH" } else { "MOV" }.to_string(), 4));
        assert_eq!(
            fingerprint_over_listing(&textless, 0x1000, agreeing),
            Some((["PUSH".into(), "MOV".into()], 8))
        );

        // Disagreement on the FIRST instruction (a 2-byte Thumb/MIPS16 re-decode of
        // what the walk read as a 4-byte A32/MIPS32 word) — decline.
        let alt_isa = |vma: u64| Some((if vma == 0x1000 { "push" } else { "MOV" }.to_string(), 2));
        assert_eq!(fingerprint_over_listing(&textless, 0x1000, alt_isa), None);

        // ...and on the SECOND, where the first step already contributed a mnemonic.
        let alt_isa_second = |vma: u64| {
            if vma == 0x1000 {
                Some(("PUSH".to_string(), 4))
            } else {
                Some(("movs".to_string(), 2))
            }
        };
        assert_eq!(fingerprint_over_listing(&textless, 0x1000, alt_isa_second), None);

        // An undecodable re-decode and an empty mnemonic still reject, as before.
        assert_eq!(fingerprint_over_listing(&textless, 0x1000, |_| None), None);
        assert_eq!(
            fingerprint_over_listing(&textless, 0x1000, |_| Some((String::new(), 4))),
            None
        );

        // A Listing that DOES carry text never consults the re-decode at all, so a
        // hostile probe cannot change the answer.
        let with_text =
            Listing::from_insns_for_test(vec![insn(0x1000, "PUSH"), insn(0x1004, "MOV")], true);
        assert_eq!(
            fingerprint_over_listing(&with_text, 0x1000, |_| panic!("must not re-decode")),
            Some((["PUSH".into(), "MOV".into()], 8))
        );
    }

    #[test]
    fn fingerprint_is_operand_insensitive_by_construction() {
        // Two prologues with the same mnemonic sequence + total length collide
        // (the masked-bytes equivalence class). Differing only by operand text (not
        // captured in the mnemonic) keeps them in the same bucket.
        let a: Fingerprint = (["PUSH".into(), "MOV".into()], 4);
        let b: Fingerprint = (["PUSH".into(), "MOV".into()], 4);
        let c: Fingerprint = (["PUSH".into(), "SUB".into()], 4);
        let mut hist: BTreeMap<Fingerprint, usize> = BTreeMap::new();
        *hist.entry(a.clone()).or_insert(0) += 1;
        *hist.entry(b).or_insert(0) += 1; // same key → count 2
        *hist.entry(c.clone()).or_insert(0) += 1;
        assert_eq!(hist.get(&a).copied(), Some(2));
        assert_eq!(hist.get(&c).copied(), Some(1));
    }
}
