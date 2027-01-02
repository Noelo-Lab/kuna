//! (kuna, rustc) Keep the two-register value a Rust function returns, and connect
//! it at the call.
//!
//! # The symptom
//!
//! A `Result<u32,u32>` producer and the `match` that consumes it, `rustc -C
//! opt-level=2`, x86-64:
//!
//! ```text
//! prod:  xor %eax,%eax; cmp $0xb,%edi; setb %al; lea 0x7(%rdi),%edx; cmovae %ecx,%edx; ret
//! cons:  call prod; test $0x1,%al; lea 0x1(%rdx),%esi; lea 0x64(%rdx),%ecx; cmove %esi,%ecx
//! ```
//!
//! recovered as
//!
//! ```text
//! bool prod(uint4 a0) { return a0 < 0xb; }        // the EDX payload is GONE
//!
//! int4 cons(void) {
//!   uint8 v2; // rax
//!   int4 v3;  // edx                              // declared, read twice, NEVER ASSIGNED
//!   prod();
//!   v1 = v3 + 100;
//!   if (!(v2 & 1)) v1 = v3 + 1;
//!   return v1;
//! }
//! ```
//!
//! The payload the whole function exists to produce is not merely mis-typed: on
//! the producer side it is deleted, and on the consumer side it is a variable
//! with no definition anywhere in the program. Every `Result`/`Option` guard
//! downstream reads a phantom.
//!
//! # What was actually missing
//!
//! Not the ABI decision. rustc's `ScalarPair` return -- discriminant in the first
//! return register, payload in the second -- lands on exactly the storage the
//! x86-64 cspec's `<join_dual_class/>` output rule already describes, and kuna
//! already recovers it: two active output trials in `RAX`/`RDX`, the rule matches,
//! `buildReturnOutput` builds the `join` concatenation. Two *later* seams throw it
//! away, and both of them are invisible to a C corpus because a C function whose
//! first returned register holds a one-bit value is rare and a Rust `Result` is
//! nothing else.
//!
//! **Producer.** `SubvariableFlow::tryReturnPull` truncates a RETURN to the
//! logical width of the value being traced. rustc materializes the discriminant
//! with `xor %eax,%eax; setb %al`, so `RAX` is a one-bit logical value and the
//! subvariable rules truncate the whole RETURN to it -- which silently discards
//! the *other register* in the concatenation. The recovered return goes from a
//! 16-byte pair to `bool`.
//!
//! **Consumer.** `FuncCallSpecs::buildOutputFromTrials` handles one used output
//! trial and returns early on two or more ("STUB(W4 translate-on-handle)"), so a
//! call whose model asks for a register pair gets **no output at all**. The
//! INDIRECT creations that stood for "the callee wrote something here" survive,
//! and every read of the payload register after the call renders as a local the
//! function never assigns. The stub's stated blocker -- no `constructJoinAddress`
//! on the merged arch handle -- is stale: the sibling
//! `ActionReturnRecovery::buildReturnOutput` calls it today.
//!
//! # Two seams, two classifications -- and what each one can prove
//!
//! The two seams ask the same *question* -- is this register pair one logical
//! value? -- but they are not looking at the same thing, so they cannot share an
//! answer. Saying they do would be a false claim about the evidence.
//!
//! ## The producer: [`classify_return_pair`]
//!
//! Here the concatenation's halves are values *this* function computed, so their
//! shape answers the question. Asked of the observed writes at the return sites,
//! never of a size -- rustc's choice is a function of the variant layout, and
//! size does not predict it (`Result<u32,u32>` is 8 bytes and a pair;
//! `Result<Box<u64>,u32>` is 16 bytes and is returned through memory). Three
//! verdicts:
//!
//! * **`ScalarPair`** -- the least-significant half is *discriminant-shaped*: its
//!   value at the RETURN is confined to a byte (a small constant, a `setCC`, a
//!   masked flag, or a phi over those). That is the discriminant, and the other
//!   half is its payload. The recognition is deliberately on the value's known
//!   non-zero bits rather than on "a constant per path", because rustc emits both
//!   forms for the same source -- `mov $0/$1` on the branchy shape and `setb %al`
//!   on the branchless one, and the branchless shape is the common one at
//!   `-C opt-level=2`.
//! * **`Memory`** -- the half traces back to the function's own incoming pointer
//!   argument. That is the `sret` epilogue (`mov %rbx,%rax` where `rbx` came from
//!   `rdi`), where `RAX` carries the hidden return pointer and is not a
//!   discriminant. A veto, not an action: the pair must not form.
//! * **`Scalar`** -- anything else. Today's answer, unchanged.
//!
//! ## The consumer: [`classify_call_output_pair`]
//!
//! At a call there are **no callee values in the IR at all**. Both halves are
//! INDIRECT creations standing for "the callee may have written this", so their
//! shape says nothing and `classify_return_pair` has nothing to read. Running it
//! here would be reading the caller's tea leaves and calling it a classification.
//!
//! What the seam has instead is three pieces of real evidence, and
//! [`classify_call_output_pair`] is the whole list:
//!
//! 1. **The prototype model.** The `join_dual_class` output rule already matched
//!    a justified, consecutive, first-in-class register pair -- that is what put
//!    two used trials here rather than one.
//! 2. **The caller's reads.** Both halves are read out of the call (an unread
//!    trial is not active), they are distinct non-overlapping registers, and the
//!    payload half has a descendant.
//! 3. **The callee's body.** [`probe_callee_return_writes`] decodes the direct
//!    callee, bounded, and reports the processor-space writes it can *prove*. If
//!    that proof covers every path to a `RETURN` or a known terminal direct call
//!    and never touches the payload register, the caller's read is a clobber and
//!    **the pair is vetoed**.
//!
//! The third is the only one that looks at the callee, and it is one-sided: it
//! can refute a pair, never confirm one. A callee containing an unknown or
//! returning call, an indirect branch, an undecodable byte, or more instructions
//! than the budget yields no proof, and the seam falls back on 1 and 2.
//!
//! **So `ScalarPair` at the consumer means "no counter-example", not "the callee
//! returns a pair".** That positive fact is not derivable at this point in the
//! pipeline: the recovered prototype of a local callee is never written back to
//! the symbol table, so a caller has no recovered callee signature to consult,
//! and the residual evidence is the same evidence upstream Ghidra ships this
//! branch on unguarded. The honest reading of the consumer half is *complete the
//! stubbed multi-trial branch, and refuse it where the callee refutes it*.
//!
//! # What this does NOT do
//!
//! It does not name anything `Result` or `Option`, does not synthesize a union,
//! struct or enum type, and does not touch emission. Its entire deliverable is
//! that the payload **exists as a variable and is connected to its producer**;
//! spelling that value as a Rust enum is a later, separate decision that cannot
//! be made until the value survives to be spelled.
//!
//! # The gate
//!
//! `option rustabi off|auto|always`. `auto` acts only when the loader's
//! source-language detection reported rustc (`Compiler::Rustc`, from the
//! `.comment` `rustc version` record, a `.rodata` signature, or a Rust-mangled
//! symbol), which the XML datatest bootstrap never runs -- so the C corpus is
//! untouched by construction, not by luck. `always` drops the language test and
//! is what the stage testcase uses, since a `<bytechunk>` carries no
//! `.comment`.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, VarnodeStorage};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// How far back the discriminant/sret walks chase move-only operations. The
/// shapes that matter are one or two copies deep; the bound only stops a cycle.
const MAX_DEPTH: u32 = 16;

/// The widest non-zero mask a *discriminant* half may carry. A tag is an index
/// into a variant list, so one byte is already generous; a payload register that
/// happens to be byte-wide is indistinguishable from a tag and is left alone.
const DISCRIMINANT_MASK: u64 = 0xff;

/// The three values of `option rustabi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RustAbiMode {
    /// Never act: byte-identical to the pre-fix engine.
    Off,
    /// Act only when the loader detected a rustc-produced image (the shipped
    /// default).
    Auto,
    /// Act regardless of the detected source language.
    Always,
}

impl RustAbiMode {
    /// The `option rustabi <p1>` token for this mode.
    pub fn as_str(self) -> &'static str {
        match self {
            RustAbiMode::Off => "off",
            RustAbiMode::Auto => "auto",
            RustAbiMode::Always => "always",
        }
    }

    /// The wire encoding carried on `Architecture`/`ArchContext` (0/1/2).
    pub fn as_u8(self) -> u8 {
        match self {
            RustAbiMode::Off => 0,
            RustAbiMode::Auto => 1,
            RustAbiMode::Always => 2,
        }
    }

    /// Decode the wire encoding; anything unrecognized is [`RustAbiMode::Off`].
    pub fn from_u8(v: u8) -> RustAbiMode {
        match v {
            1 => RustAbiMode::Auto,
            2 => RustAbiMode::Always,
            _ => RustAbiMode::Off,
        }
    }
}

/// Parse `option rustabi off|auto|always`, returning the mode and the
/// confirmation message.
pub fn parse_rust_abi_mode(p1: &str) -> KunaResult<(RustAbiMode, String)> {
    let mode = match p1.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "false" => RustAbiMode::Off,
        "auto" | "on" | "1" | "true" => RustAbiMode::Auto,
        "always" => RustAbiMode::Always,
        _ => return Err(KunaError::parse("Must specify off, auto or always")),
    };
    Ok((mode, format!("Rust return-ABI pair recovery set to {} form", mode.as_str())))
}

/// Is the Rust return-ABI rule live for this function?
pub fn live(data: &Funcdata) -> bool {
    match RustAbiMode::from_u8(data.get_arch().rust_abi) {
        RustAbiMode::Off => false,
        RustAbiMode::Auto => data.get_arch().source_lang.is_rust(),
        RustAbiMode::Always => true,
    }
}

/// What one recovered register pair represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReturnRepr {
    /// Discriminant + payload: two registers holding one logical value.
    ScalarPair,
    /// A hidden return pointer handed back in the first return register.
    Memory,
    /// Neither shape applies; keep today's answer.
    Scalar,
}

/// Classify a recovered two-register return concatenation from its halves.
///
/// `first` is the first return register, where rustc puts the tag, and
/// `second` the one the pair adds. Three conditions, in the order they can be
/// decided: the first half is not the sret pointer, the first half is a tag,
/// and the second half is a value this function put there rather than leftover.
pub fn classify_return_pair(data: &Funcdata, second: VarnodeId, first: VarnodeId) -> ReturnRepr {
    if traces_to_incoming_pointer(data, first, 0) {
        return ReturnRepr::Memory;
    }
    if is_discriminant_shaped(data, first) && carries_a_payload(data, second) {
        return ReturnRepr::ScalarPair;
    }
    ReturnRepr::Scalar
}

/// Is `vn` a value the function put in the payload register?
///
/// The narrow half alone does not make a pair: the same shape appears when a
/// function returns a boolean and the second return register merely still holds
/// whatever it held. Two terminals say leftover — a Varnode the function never
/// wrote, and a callee's INDIRECT creation — and they are the same two
/// [`crate::kuna_returnuncomputed`] exists to drop. Asking here as well keeps
/// this rule from holding a pair alive for the phantom-killer to have to undo.
fn carries_a_payload(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_constant() {
        return true;
    }
    let Some(def) = v.get_def() else { return false };
    match data.obank().get(def) {
        Some(op) => !(op.code() == OpCode::CPUI_INDIRECT && op.is_indirect_creation()),
        None => false,
    }
}

/// Is `vn` confined to the bits a variant tag occupies?
///
/// A constant that fits in a byte, or a value whose dataflow-computed non-zero
/// mask fits in a byte. The second arm is what catches `xor %eax,%eax; setb %al`
/// and `and $0x1,%eax`, which is how rustc materializes a two-variant tag at
/// `-C opt-level=2`; the first catches the branchy `mov $0` / `mov $1` form.
fn is_discriminant_shaped(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_constant() {
        return v.get_offset() <= DISCRIMINANT_MASK;
    }
    // A zero non-zero-mask means "provably zero", which is a tag value too, but
    // it is also what an unanalyzed Varnode reports before dataflow has run; the
    // rule only ever runs after heritage, where zero is a real answer.
    v.get_nz_mask() <= DISCRIMINANT_MASK
}

/// Does `vn` trace back, through move-only operations, to an incoming pointer
/// argument of this function?
///
/// The `sret` shape: the callee is handed the result buffer in the first
/// argument register and returns that same pointer, so the first return register
/// carries an address, not a tag.
fn traces_to_incoming_pointer(data: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    if depth >= MAX_DEPTH {
        return false;
    }
    let Some(v) = data.vbank().get(vn) else { return false };
    let Some(def) = v.get_def() else {
        // An unwritten Varnode in input-parameter storage, pointer-sized.
        if !v.is_input() {
            return false;
        }
        let (addr, size) = (v.get_addr().clone(), v.get_size());
        if Some(size) != pointer_size(data) {
            return false;
        }
        return data.get_func_proto().possible_input_param(&addr, size);
    };
    let Some(op) = data.obank().get(def) else { return false };
    let inputs: Vec<VarnodeId> = match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => op.get_in(0).into_iter().collect(),
        OpCode::CPUI_MULTIEQUAL => (0..op.num_input()).filter_map(|i| op.get_in(i)).collect(),
        _ => return false,
    };
    inputs.into_iter().any(|i| traces_to_incoming_pointer(data, i, depth + 1))
}

/// Does `vn` hold a recovered register pair that must survive intact?
///
/// The predicate `SubvariableFlow::tryReturnPull` consults before truncating a
/// RETURN. `vn` is the RETURN's value; the pair shape is the `join`-space
/// concatenation that `ActionReturnRecovery::buildReturnOutput` builds, and
/// nothing else in the engine produces one. Truncating it would keep one half's
/// logical bits and drop the other register entirely -- which is not a narrower
/// rendering of the same value, it is a different value.
///
/// The later uncomputed-half repair ([`crate::kuna_returnuncomputed`]) still runs
/// on the pair this keeps alive, so a half that is genuine leftover is still
/// dropped -- just by the rule that can tell, instead of by a width heuristic.
pub fn holds_scalar_pair(data: &Funcdata, vn: VarnodeId) -> bool {
    if !live(data) {
        return false;
    }
    let Some(v) = data.vbank().get(vn) else { return false };
    if !v.get_addr().is_join() {
        return false;
    }
    let Some((hi, lo)) = pair_pieces(data, vn, 0) else { return false };
    let high_first = crate::kuna_bejoin::first_register_holds_high(data, vn);
    let (second, first) = if high_first { (lo, hi) } else { (hi, lo) };
    classify_return_pair(data, second, first) == ReturnRepr::ScalarPair
}

/// The two halves of the concatenation behind `vn`, looking through the
/// width-reshaping the rule pool applies to it.
///
/// `buildReturnOutput` leaves a bare `PIECE(hi, lo)`, but the pool rewrites that
/// shape as soon as a half is itself an extension: `RuleConcatZext` turns
/// `PIECE(ZEXT(V), W)` into `ZEXT(PIECE(V, W))`, which is exactly what happens
/// when the payload register is written 32-bit (`lea 0x7(%rdi),%edx`) -- the
/// overwhelmingly common rustc case. Matching only the bare PIECE would miss it.
fn pair_pieces(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<(VarnodeId, VarnodeId)> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let def = data.vbank().get(vn)?.get_def()?;
    let op = data.obank().get(def)?;
    match op.code() {
        OpCode::CPUI_PIECE if op.num_input() == 2 => Some((op.get_in(0)?, op.get_in(1)?)),
        OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
            pair_pieces(data, op.get_in(0)?, depth + 1)
        }
        _ => None,
    }
}

// =============================================================================
// The consumer seam: what a CALL site can and cannot establish
// =============================================================================

/// The register writes a bounded decode of one callee body proves.
///
/// Completeness is the load-bearing property: it says the walk
/// reached a `RETURN` or a known no-return direct call on every path it followed,
/// inside the instruction budget, without meeting an unknown or returning nested
/// call, an unresolved indirect branch, or an undecodable byte. Only then does an
/// *absent* write mean the callee never performs it. An incomplete walk still
/// retains positive writes and STORE spaces recovered before the unresolved
/// edge; those facts remain valid even though absence no longer proves
/// anything.
#[derive(Clone, Debug, Default)]
pub struct CalleeReturnWrites {
    /// Processor-space ranges the decoded body writes, as `(space index,
    /// offset, size)`.
    writes: Vec<(int4, u64, int4)>,
    /// Space indices the decoded body STOREs into. A STORE's address is a
    /// runtime value, so it stands for "any location in that space" -- which
    /// matters only on a processor that puts its registers behind an indexed
    /// register file, and is free to record either way.
    store_spaces: Vec<int4>,
    /// Did the walk cover every path to a `RETURN` with nothing unresolved?
    complete: bool,
    /// How many machine instructions the walk decoded.  One is a bare `ret`.
    instructions: u32,
    call_facts: Vec<(Address, bool)>,
    /// The registers a decoded return instruction wrote and then transferred
    /// through, as `(space index, offset, size)`: the program counter.
    return_targets: Vec<(int4, u64, int4)>,
    /// Did the walk read through a `setISAMode` user op?  See
    /// [`Self::proves_untouched_for`].
    through_mode_switch: bool,
    reads_nonreturn_memory: bool,
    /// Did the body read memory not addressed from the stack pointer: a
    /// `LOAD` through another pointer, or a direct operand (x86's
    /// `mov eax,[rip+X]` lifts to a `ram` varnode)?
    reads_offstack_memory: bool,
    writes_stack_outside_return: bool,
    /// Did an incomplete walk stop at a returning direct call or at its bounds, with
    /// nothing else unresolved up to that point?
    stopped_short: bool,
}

impl CalleeReturnWrites {
    /// Does this summary *prove* the callee never writes any byte of
    /// `[addr, addr+size)`?
    ///
    /// Answers `false` for every incomplete summary, so a callee the probe
    /// could not fully cover never vetoes anything.
    pub fn proves_untouched(&self, addr: &Address, size: int4) -> bool {
        if !self.complete {
            return false;
        }
        let Some(sp) = addr.get_space() else { return false };
        // (kuna) A range that passes the top of its space -- a stack slot's
        // offset sits just below it -- is no range this summary measures: it
        // proves nothing, where `offset + size` overflowed (a debug build's
        // panic, a release build's wrapped range). A recorded write whose end
        // would pass the top counts as reaching everything above its start.
        let (idx, off) = (sp.get_index(), addr.get_offset());
        let Some(end) = u64::try_from(size).ok().filter(|&n| n > 0).and_then(|n| off.checked_add(n)) else {
            return false;
        };
        if self.store_spaces.contains(&idx) {
            return false;
        }
        !self.writes.iter().any(|&(widx, woff, wsz)| {
            widx == idx && woff < end && u64::try_from(wsz).ok().and_then(|n| woff.checked_add(n)).is_none_or(|wend| off < wend)
        })
    }

    /// [`Self::proves_untouched`] for a call whose convention is `model`.
    ///
    /// A walk that completed only by reading through an ARM or MIPS `setISAMode`
    /// does not answer for a register `model` passes arguments in. Every ARM
    /// return switches the instruction set, so on ARM such a walk is the only
    /// kind there is, and there the return and argument registers are the same
    /// ones: a value an earlier call's argument left in `r1` that survives a
    /// leaf reaches the next call as a value the caller wrote, and the caller-side
    /// argument recovery reads it as one more argument than the callee takes.
    pub fn proves_untouched_for(&self, model: Option<&crate::fspec::ProtoModel>, addr: &Address, size: int4) -> bool {
        self.proves_untouched(addr, size) && !(self.through_mode_switch && passes_arguments_in(model, addr, size))
    }

    /// The processor-space ranges the walk recorded before it stopped, as
    /// `(space index, offset, size)`. An incomplete summary cannot prove an
    /// absent write, but its positive write records remain authoritative.
    pub fn written_ranges(&self) -> &[(int4, u64, int4)] {
        &self.writes
    }

    /// The space indices the walk saw a `STORE` into before it stopped. Empty
    /// for a body that writes no memory at all -- which is what every stub,
    /// placeholder and wrong-address decode looks like.
    pub fn store_spaces(&self) -> &[int4] {
        &self.store_spaces
    }

    pub fn reads_nonreturn_memory(&self) -> bool {
        self.reads_nonreturn_memory
    }

    /// Did the body read memory other than its own stack frame and incoming
    /// stack arguments, through a `LOAD` or a direct memory operand?
    pub fn reads_offstack_memory(&self) -> bool {
        self.reads_offstack_memory
    }

    pub fn stack_pointer_preserved_until_return(&self) -> bool {
        !self.writes_stack_outside_return
    }

    /// Did the walk complete? (Diagnostics and tests.)
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Did an incomplete walk stop where [`probe_body_through_calls`] reads on: at a
    /// returning direct call or at its bounds, with nothing else unresolved on the
    /// paths it had read?
    pub fn stopped_short(&self) -> bool {
        self.stopped_short
    }

    /// The direct call targets the walk met, each with whether it was read as
    /// a no-return call.
    pub(crate) fn call_facts(&self) -> &[(Address, bool)] {
        &self.call_facts
    }

    /// A complete, empty summary to fold bodies into with [`Self::absorb`].
    pub(crate) fn empty_union() -> Self {
        CalleeReturnWrites { complete: true, ..Default::default() }
    }

    /// Fold `other` into this summary, as one walk that read both bodies would
    /// record them: the union of their facts, complete only if both are.
    pub(crate) fn absorb(&mut self, other: &CalleeReturnWrites) {
        // Sixteen bodies of 512 writes each: a search per write is 30 million comparisons.
        self.writes.extend_from_slice(&other.writes);
        self.writes.sort_unstable();
        self.writes.dedup();
        for s in &other.store_spaces {
            if !self.store_spaces.contains(s) {
                self.store_spaces.push(*s);
            }
        }
        for t in &other.return_targets {
            if !self.return_targets.contains(t) {
                self.return_targets.push(*t);
            }
        }
        for f in &other.call_facts {
            if !self.call_facts.contains(f) {
                self.call_facts.push(f.clone());
            }
        }
        self.complete &= other.complete;
        self.instructions += other.instructions;
        self.through_mode_switch |= other.through_mode_switch;
        self.reads_nonreturn_memory |= other.reads_nonreturn_memory;
        self.reads_offstack_memory |= other.reads_offstack_memory;
        self.writes_stack_outside_return |= other.writes_stack_outside_return;
    }

    /// Mark this summary as proving nothing by absence.
    pub(crate) fn set_incomplete(&mut self) {
        self.complete = false;
    }

    /// How many machine instructions the walk decoded.  A body of one is a bare
    /// `ret`, which is what a stub, a placeholder and an entry decoded at the
    /// wrong address all look like.
    pub fn instruction_count(&self) -> u32 {
        self.instructions
    }

    /// Does `[off, off+sz)` in space `idx` overlap a register a decoded return
    /// instruction wrote and transferred through?  That is the program counter
    /// (ARM's `pc`, x86's `RIP`), which every return writes, so a write to it
    /// says nothing about the body, even where a compiler spec lists it as
    /// preserved.
    pub fn is_return_target(&self, idx: int4, off: u64, sz: int4) -> bool {
        self.return_targets
            .iter()
            .any(|&(ridx, roff, rsz)| ridx == idx && roff < off + sz as u64 && off < roff + rsz as u64)
    }

    /// Assemble a summary from its parts, for tests that pin a seam's reading of
    /// one rather than the walk that produced it.
    #[cfg(test)]
    pub fn from_parts(
        writes: Vec<(int4, u64, int4)>,
        store_spaces: Vec<int4>,
        complete: bool,
    ) -> Self {
        CalleeReturnWrites {
            writes,
            store_spaces,
            complete,
            instructions: 2,
            call_facts: Vec::new(),
            return_targets: Vec::new(),
            through_mode_switch: false,
            reads_nonreturn_memory: false,
            reads_offstack_memory: false,
            writes_stack_outside_return: false,
            stopped_short: false,
        }
    }

    #[cfg(test)]
    pub fn reading_memory(mut self) -> Self {
        self.reads_nonreturn_memory = true;
        self
    }

    /// This summary, as a walk that loaded through a pointer other than the
    /// stack pointer would leave it.
    #[cfg(test)]
    pub fn reading_offstack_memory(mut self) -> Self {
        self.reads_offstack_memory = true;
        self
    }

    /// This summary, as a walk that read through a `setISAMode` would leave it.
    #[cfg(test)]
    pub fn through_a_mode_switch(mut self) -> Self {
        self.through_mode_switch = true;
        self
    }

    /// This summary, with a return instruction that wrote `(idx, off, size)` and
    /// transferred through it.
    #[cfg(test)]
    pub fn returning_through(mut self, idx: int4, off: u64, size: int4) -> Self {
        self.return_targets.push((idx, off, size));
        self
    }

    /// As [`from_parts`](Self::from_parts), with the decoded instruction count
    /// stated (the bodies the return-register rule declines to read).
    #[cfg(test)]
    pub fn from_parts_sized(
        writes: Vec<(int4, u64, int4)>,
        store_spaces: Vec<int4>,
        complete: bool,
        instructions: u32,
    ) -> Self {
        CalleeReturnWrites {
            writes,
            store_spaces,
            complete,
            instructions,
            call_facts: Vec::new(),
            return_targets: Vec::new(),
            through_mode_switch: false,
            reads_nonreturn_memory: false,
            reads_offstack_memory: false,
            writes_stack_outside_return: false,
            stopped_short: false,
        }
    }
}

/// Does the convention `model` pass an argument in any byte of
/// `[addr, addr+size)`?  Asked of the model, not of one prototype: the reader
/// at risk is the NEXT call, whose own prototype is not known here.  No model,
/// or one with no input list, answers yes.
pub fn passes_arguments_in(model: Option<&crate::fspec::ProtoModel>, addr: &Address, size: int4) -> bool {
    match model.and_then(|m| m.input_opt()) {
        Some(input) => input.characterize_as_param(addr, size) != crate::fspec::Containment::NoContainment,
        None => true,
    }
}

/// The convention `proto` was built from, when it has one.
pub fn call_model(proto: &crate::fspec::FuncProto) -> Option<&crate::fspec::ProtoModel> {
    proto.has_model().then(|| proto.model().as_ref())
}

/// How many machine instructions the callee probe decodes before giving up.
///
/// The walk exists to recognize a *leaf* callee that provably leaves a return
/// register alone; anything longer than this is a function whose answer would be
/// "may write" almost surely, and the bound is what keeps the probe off the
/// critical path.
const MAX_PROBE_INSTRUCTIONS: u32 = 192;

/// The same for a walk that stops at the first write to the registers it is about
/// ([`probe_body_through_calls`], [`probe_long_body`]), so reading further costs little:
/// zlib's `send_tree` leaves `x0` alone in all of its 343 instructions.
const MAX_STOPPING_WALK_INSTRUCTIONS: u32 = 1024;

/// How many write records one summary keeps before it declares itself
/// incomplete. A body that writes this many distinct locations is not the leaf
/// shape the probe is looking for.
const MAX_PROBE_WRITES: usize = 512;

// Most leaves never reach the cap. Only compact a walk about to exceed it.
fn within_write_budget(writes: &mut Vec<(int4, u64, int4)>) -> bool {
    if writes.len() > MAX_PROBE_WRITES {
        writes.sort_unstable();
        writes.dedup();
    }
    writes.len() <= MAX_PROBE_WRITES
}

/// The user-op ids [`probe_callee_return_writes`] reads through rather than
/// stopping at.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProbeUserOps {
    /// The `swi` user-op id, when a Windows `int 0x29` ends the path.
    pub fastfail_swi: Option<u32>,
    /// The `setISAMode` user-op id, when the language defines one.
    pub mode_switch: Option<u32>,
    /// User ops that write nothing if they return.
    pub inert: [Option<u32>; 4],
}

/// Recording sink for [`probe_callee_return_writes`] (the probe's `PcodeEmit`).
#[derive(Default)]
struct ProbeEmit {
    register: Option<(int4, u64)>,
    ordinal: i64,
    address_sum: Option<(u64, int4, u64)>,
    indexed: Vec<(i64, int4, u64, int4)>,
    entries: Vec<i64>,
    writes: Vec<(int4, u64, int4)>,
    return_targets: Vec<(int4, u64, int4)>,
    store_spaces: Vec<int4>,
    loads: Vec<(kuna_num::pcoderaw::VarnodeData, kuna_num::pcoderaw::VarnodeData)>,
    /// The stack-pointer registers, and the temporaries this instruction
    /// computed from them.
    stack: Vec<kuna_num::pcoderaw::VarnodeData>,
    offstack_read: bool,
    return_inputs: Vec<kuna_num::pcoderaw::VarnodeData>,
    targets: Vec<Address>,
    ends_flow: bool,
    calls: Vec<Address>,
    returning_calls: Vec<Address>,
    internal_branch: bool,
    /// How many ops the instruction has emitted, and the furthest op a branch inside it
    /// jumps to: what lies before that op may be skipped.
    ops: u64,
    skipped_to: u64,
    unresolved: bool,
    /// The `swi` user-op id, when a Windows `int 0x29` is known to end the path
    /// (the gate the flow builder already applies).
    fastfail_swi: Option<u32>,
    /// The `setISAMode` user-op id (ARM, MIPS), which writes nothing.
    mode_switch: Option<u32>,
    mode_switched: bool,
    /// Constants a `COPY` placed into an internal temp inside this instruction,
    /// as `(offset, size, value)`.  `INT imm8` lifts the vector through one.
    temp_consts: Vec<(u64, int4, u64)>,
    /// What [`probe_leaves_alone`] also needs: the processor ranges read, and
    /// each load through an address, whose range is None unless it is fixed.
    reads: Option<Vec<(int4, u64, int4)>>,
    loaded: Vec<(i64, int4, Option<(u64, int4)>)>,
    /// User ops that write nothing if they return.
    inert: Vec<u32>,
    /// Computed calls keep the watched ranges.
    balanced: bool,
    /// The `intloc` temp a matched `swi(0x29)` wrote, as `(offset, size)`.
    fastfail_intloc: Option<(u64, int4)>,
}

impl ProbeEmit {
    /// A register array element can be written through the sum of two
    /// literals. Only trust the immediately preceding op, and defer the
    /// decision until we have seen even the backward local branches.
    fn note_register_address(&mut self, opc: OpCode, out: Option<&kuna_num::pcoderaw::VarnodeData>, inputs: &[kuna_num::pcoderaw::VarnodeData]) {
        self.ordinal += 1;
        if self.register.is_none() {
            self.register = out.into_iter().chain(inputs).filter_map(|v| v.space.as_ref())
                .find(|s| s.get_type() == spacetype::IPTR_PROCESSOR && s.get_name() == "register" && s.get_word_size() == 1)
                .map(|s| (s.get_index(), s.get_highest()));
        }
        if opc == OpCode::CPUI_STORE || (opc == OpCode::CPUI_LOAD && self.reads.is_some()) {
            return;
        }
        self.address_sum = None;
        if opc != OpCode::CPUI_INT_ADD { return; }
        let (Some(o), [a, b]) = (out, inputs) else { return };
        if (1..=8).contains(&o.size) && o.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL)
            && inputs.iter().all(|v| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT))
        {
            let value = a.offset.wrapping_add(b.offset) & (u64::MAX >> (64 - 8 * o.size));
            self.address_sum = Some((o.offset, o.size as int4, value));
        }
    }

    fn store(&mut self, inputs: &[kuna_num::pcoderaw::VarnodeData]) {
        let (sum, [space, ptr, value]) = (self.address_sum.take(), inputs) else {
            self.unresolved = true;
            return;
        };
        let idx = space.offset as int4;
        if let Some(off) = self.fixed_register(sum, idx, ptr, value.size) {
            self.indexed.push((self.ordinal, idx, off, value.size as int4));
            return;
        }
        self.store_spaces.push(idx);
    }

    /// The register offset that `ptr` holds by the sum just before it.
    fn fixed_register(&self, sum: Option<(u64, int4, u64)>, idx: int4, ptr: &kuna_num::pcoderaw::VarnodeData, width: u32) -> Option<u64> {
        let (tmp, size, off) = sum?;
        (ptr.offset == tmp && ptr.size as int4 == size
            && ptr.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL)
            && self.register.is_some_and(|(id, max)| {
                id == idx && off <= max && width > 0 && width as u64 - 1 <= max - off
            })).then_some(off)
    }

    fn note_reads(&mut self, opc: OpCode, out: Option<&kuna_num::pcoderaw::VarnodeData>, inputs: &[kuna_num::pcoderaw::VarnodeData]) {
        if self.reads.is_none() { return; }
        let inputs = match opc {
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL => inputs.get(1..).unwrap_or_default(),
            _ => inputs,
        };
        if opc == OpCode::CPUI_LOAD {
            let sum = self.address_sum.take();
            let (Some(out), [space, ptr]) = (out, inputs) else {
                self.unresolved = true;
                return;
            };
            let idx = space.offset as int4;
            let at = self.fixed_register(sum, idx, ptr, out.size).map(|off| (off, out.size as int4));
            self.loaded.push((self.ordinal, idx, at));
        }
        if let Some(reads) = &mut self.reads {
            reads.extend(inputs.iter().filter_map(|v| {
                let space = v.space.as_ref().filter(|s| s.get_type() == spacetype::IPTR_PROCESSOR)?;
                Some((space.get_index(), v.offset, v.size as int4))
            }));
        }
    }

    /// Can the instruction read or write a byte of `ranges`?
    fn touches(&self, ranges: &[(int4, u64, int4)]) -> bool {
        ranges.iter().any(|&(idx, first, len)| {
            let meets = |id: int4, off: u64, size: int4| {
                id == idx && off < first + len as u64 && first < off.saturating_add(size as u64)
            };
            self.store_spaces.contains(&idx)
                || self.writes.iter().chain(self.reads.iter().flatten()).any(|&(id, off, size)| meets(id, off, size))
                // A branch to the load itself can bring another address.
                || self.loaded.iter().any(|&(at, id, place)| id == idx && match place {
                    Some((off, size)) if !self.entries.contains(&at) => meets(id, off, size),
                    _ => true,
                })
        })
    }

    fn finish_stores(&mut self) {
        for &(at, idx, off, size) in &self.indexed {
            if self.entries.contains(&at) {
                self.store_spaces.push(idx);
            } else {
                self.writes.push((idx, off, size));
            }
        }
    }

    fn same_storage(a: &kuna_num::pcoderaw::VarnodeData, b: &kuna_num::pcoderaw::VarnodeData) -> bool {
        a.offset == b.offset && a.size == b.size
            && a.space.as_ref().zip(b.space.as_ref()).is_some_and(|(a,b)| a.get_index() == b.get_index())
    }

    fn return_only_memory_reads(&self, stack: &[kuna_num::pcoderaw::VarnodeData]) -> bool {
        self.loads.len() == 1 && self.loads.first().is_some_and(|(out,ptr)| {
            self.return_inputs.iter().any(|target| Self::same_storage(out,target))
                && stack.iter().any(|sp| Self::same_storage(ptr,sp) && out.size == sp.size)
        })
    }

    fn changes_stack_outside_return(&self, stack: &[kuna_num::pcoderaw::VarnodeData]) -> bool {
        self.return_inputs.is_empty() && self.writes.iter().any(|&(idx,off,size)| {
            stack.iter().any(|sp| sp.space.as_ref().is_some_and(|s| s.get_index() == idx)
                && off < sp.offset.saturating_add(u64::from(sp.size))
                && sp.offset < off.saturating_add(size as u64))
        })
    }

    fn resolve_calls(&mut self, no_return: &impl Fn(&Address) -> bool) -> Vec<(Address, bool)> {
        let mut facts = Vec::new();
        // A branch in the instruction can skip the call. [`probe_leaves_alone`]
        // reads all of the instruction and of the callee, so either way will do.
        let guarded = self.internal_branch && self.reads.is_none();
        for target in self.calls.drain(..) {
            let terminal = no_return(&target);
            if terminal && !self.internal_branch {
                self.ends_flow = true;
            } else if terminal || guarded {
                self.unresolved = true;
            } else {
                self.returning_calls.push(target.clone());
            }
            facts.push((target, terminal));
        }
        facts
    }

    /// The constant `v` holds: itself when it is one, or the value a `COPY`
    /// earlier in this instruction placed in it.
    fn const_value(&self, v: &kuna_num::pcoderaw::VarnodeData) -> Option<u64> {
        match v.space.as_ref().map(|sp| sp.get_type()) {
            Some(kuna_base::space::spacetype::IPTR_CONSTANT) => Some(v.offset),
            Some(kuna_base::space::spacetype::IPTR_INTERNAL) => self
                .temp_consts
                .iter()
                .find(|&&(off, sz, _)| off == v.offset && sz == v.size as int4)
                .map(|&(_, _, val)| val),
            _ => None,
        }
    }

    /// Is this `CALLOTHER` the `swi(0x29)` half of a Windows `__fastfail`?  When
    /// it is, remember the `intloc` it wrote so the `CALLIND` that reads it can
    /// be recognized as the end of the path rather than a call to anywhere.
    fn note_fastfail_swi(
        &mut self,
        outvar: Option<&kuna_num::pcoderaw::VarnodeData>,
        vars: &[kuna_num::pcoderaw::VarnodeData],
    ) -> bool {
        let Some(swi) = self.fastfail_swi else { return false };
        if vars.len() != 2 || self.const_value(&vars[0]) != Some(swi as u64) {
            return false;
        }
        if self.const_value(&vars[1]) != Some(crate::kuna_fastfailnoreturn::FASTFAIL_VECTOR) {
            return false;
        }
        let Some(o) = outvar else { return false };
        match o.space.as_ref().map(|sp| sp.get_type()) {
            Some(kuna_base::space::spacetype::IPTR_INTERNAL) => {
                self.fastfail_intloc = Some((o.offset, o.size as int4));
                true
            }
            _ => false,
        }
    }
}

impl kuna_sleigh::translate::PcodeEmit for ProbeEmit {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&kuna_num::pcoderaw::VarnodeData>,
        vars: &[kuna_num::pcoderaw::VarnodeData],
    ) {
        self.note_register_address(opc, outvar, vars);
        self.note_reads(opc, outvar, vars);

        let index = self.ops;
        self.ops += 1;
        if let Some(o) = outvar {
            if let Some(sp) = &o.space {
                if sp.get_type() == kuna_base::space::spacetype::IPTR_PROCESSOR {
                    self.writes.push((sp.get_index(), o.offset, o.size as int4));
                }
            }
        }
        if !matches!(opc, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL) {
            self.offstack_read |= vars.iter().any(|v| {
                v.space.as_ref().is_some_and(|sp| sp.get_type() == spacetype::IPTR_PROCESSOR && sp.get_name() != "register")
            });
        }
        let from_stack = match opc {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_SUB => &vars[..vars.len().min(1)],
            OpCode::CPUI_INT_ADD => vars,
            _ => &[],
        };
        if let Some(o) = outvar.filter(|o| o.space.as_ref().is_some_and(|sp| sp.get_type() == spacetype::IPTR_INTERNAL)) {
            if from_stack.iter().any(|v| self.stack.iter().any(|sp| Self::same_storage(sp, v))) {
                self.stack.push(o.clone());
            }
        }
        match opc {
            // The vector of an `INT imm8` reaches the `swi` user-op through an
            // internal temp, so the constant has to be carried that far.
            OpCode::CPUI_COPY => {
                if let (Some(o), Some(v)) = (outvar, vars.first()) {
                    let internal_out = o.space.as_ref().map(|sp| sp.get_type())
                        == Some(kuna_base::space::spacetype::IPTR_INTERNAL);
                    if internal_out {
                        if let Some(val) = self.const_value(v) {
                            self.temp_consts.push((o.offset, o.size as int4, val));
                        }
                    }
                }
            }
            // A Windows `int 0x29` is `__fastfail`: the path ends there, so the
            // `swi` CALLOTHER and the CALLIND reading its `intloc` are the end of
            // the walk rather than a transfer to code it cannot read.  Same gate
            // and same shape as the flow builder's
            // [`kuna_fastfailnoreturn`](crate::kuna_fastfailnoreturn).  ARM's and
            // MIPS's `setISAMode` only marks the mode bit of a PC write the same
            // instruction then transfers through (`bx lr`, `pop {..,pc}`, `jr ra`).
            OpCode::CPUI_CALLOTHER => {
                let mode_switch = outvar.is_none()
                    && self.mode_switch.is_some()
                    && vars.first().map(|v| v.offset) == self.mode_switch.map(u64::from);
                let inert = outvar.is_none()
                    && vars.first().is_some_and(|v| self.inert.iter().any(|&id| u64::from(id) == v.offset));
                if mode_switch {
                    self.mode_switched = true;
                } else if inert {
                } else if !self.note_fastfail_swi(outvar, vars) {
                    self.unresolved = true;
                }
            }
            OpCode::CPUI_CALLIND => {
                let is_fastfail = self.fastfail_intloc.is_some()
                    && vars
                        .first()
                        .map(|v| {
                            self.fastfail_intloc == Some((v.offset, v.size as int4))
                                && v.space.as_ref().map(|sp| sp.get_type())
                                    == Some(kuna_base::space::spacetype::IPTR_INTERNAL)
                        })
                        .unwrap_or(false);
                if is_fastfail {
                    self.ends_flow = true;
                } else if !self.balanced {
                    self.unresolved = true;
                }
            }
            OpCode::CPUI_CALL => {
                match vars.first().and_then(|v| v.space.as_ref()) {
                    Some(sp) if sp.get_type() == spacetype::IPTR_PROCESSOR => {
                        self.calls.push(Address::new(Rc::clone(sp), vars[0].offset));
                    }
                    _ => self.unresolved = true,
                }
            }
            OpCode::CPUI_BRANCHIND => self.unresolved = true,
            OpCode::CPUI_RETURN => {
                self.ends_flow |= index >= self.skipped_to;
                if let Some(v) = vars.first() { self.return_inputs.push(v.clone()); }
                if let Some(v) = vars.first() {
                    if let Some(sp) = v.space.as_ref().filter(|sp| sp.get_type() == spacetype::IPTR_PROCESSOR) {
                        let target = (sp.get_index(), v.offset, v.size as int4);
                        if self.writes.contains(&target) {
                            self.return_targets.push(target);
                        }
                    }
                }
            }
            // The `<spaceid>` operand's offset IS the space-manager index
            // (`Varnode::getSpaceFromConst`).
            OpCode::CPUI_LOAD => {
                if let (Some(out), Some(ptr)) = (outvar, vars.get(1)) {
                    self.offstack_read |= !self.stack.iter().any(|sp| Self::same_storage(sp, ptr));
                    self.loads.push((out.clone(), ptr.clone()));
                } else { self.unresolved = true; }
            }
            OpCode::CPUI_STORE => self.store(vars),
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                match vars.first().and_then(|v| v.space.as_ref()) {
                    // A p-code-relative branch stays inside this instruction.
                    // The walk reads every op of the instruction regardless, so
                    // ignoring it over-approximates the writes -- the safe
                    // direction -- and must NOT end the machine-level flow.
                    // A jump or return that such a branch skips leaves the next
                    // instruction reachable.
                    Some(sp) if sp.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT => {
                        self.entries.push(self.ordinal + vars[0].offset as i32 as i64);
                        self.internal_branch = true;
                        self.skipped_to = self.skipped_to.max(internal_target(index, &vars[0]));
                    }
                    Some(sp) => {
                        self.targets.push(Address::new(Rc::clone(sp), vars[0].offset));
                        if opc == OpCode::CPUI_BRANCH {
                            self.ends_flow |= index >= self.skipped_to;
                        }
                    }
                    None => self.unresolved = true,
                }
            }
            _ => {}
        }
    }
}

/// The op that a branch inside one instruction jumps to, `index` being the branch and
/// `destination` its relative operand. A jump or return before that op may be skipped, so it
/// does not end the path.
pub(crate) fn internal_target(index: u64, destination: &kuna_num::pcoderaw::VarnodeData) -> u64 {
    let distance = kuna_base::address::sign_extend(destination.offset as i64, destination.size as int4 * 8 - 1);
    index.saturating_add_signed(distance)
}

/// Decode a callee body and report the processor-space writes it is *proven* to
/// make (C++ has no analogue; this is the evidence the call-output seam needs
/// and the IR at that seam cannot supply).
///
/// The walk starts at `entry`, follows fall-through and resolved machine branch
/// targets, and stops a path at a `RETURN` or a known unconditional no-return
/// direct call. It declares itself **incomplete** -- proving nothing -- on an
/// unknown or returning nested call, an unresolved indirect branch, an
/// undecodable instruction, or the instruction budget, because past any of those
/// the callee could write any register. Positive register writes and STORE
/// spaces recovered before that point are retained; only conclusions from their
/// absence require completeness. A `CALLOTHER` is such an edge too, except the
/// two user ops `userops` names: `__fastfail`'s `swi`, which ends the path, and
/// the `setISAMode` an ARM or MIPS return switches the instruction set with,
/// which writes nothing.
pub fn probe_callee_return_writes<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    userops: ProbeUserOps,
    no_return: impl Fn(&Address) -> bool,
) -> CalleeReturnWrites {
    walk_body(tr, entry, userops, no_return, &[], false, None).0
}

/// [`probe_callee_return_writes`] for a body that ended it at its bounds: it reads
/// further, and stops, incomplete, at the first write to `result`.
fn probe_long_body<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    userops: ProbeUserOps,
    no_return: impl Fn(&Address) -> bool,
    result: (int4, u64, int4),
) -> CalleeReturnWrites {
    walk_body(tr, entry, userops, no_return, &[result], false, None).0
}

/// The direct calls of the body at `entry`, if it is read to its returns, within
/// `budget` instructions, without a read or write of any of `ranges`.
///
/// The walk of [`probe_body_through_calls`] stops at the first access. The caller
/// has to ask the same of the calls. A summary of writes alone cannot answer: a
/// callee that only reads a register still needs the word its caller put there.
/// `inert` names the user ops that change nothing if they return. With `balanced`
/// a computed call is one of those: the caller answers for its target.
pub(crate) fn probe_leaves_alone<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    userops: ProbeUserOps,
    inert: &[u32],
    balanced: bool,
    ranges: &[(int4, u64, int4)],
    budget: u32,
) -> Option<Vec<Address>> {
    let (body, calls) = walk_body(tr, entry, userops, |_| false, &[], true, Some(Watch { ranges, inert, balanced, budget }));
    body.complete.then_some(calls)
}

#[derive(Clone, Copy)]
struct Watch<'a> {
    ranges: &'a [(int4, u64, int4)],
    inert: &'a [u32],
    balanced: bool,
    budget: u32,
}

/// [`probe_callee_return_writes`] that reads past a returning direct call
/// instead of stopping there, and lists the call targets it read past.
///
/// The summary covers only this body's own instructions: it is complete when
/// every path reached a `RETURN` or a no-return call and nothing but returning
/// direct calls was left unresolved, so what the listed callees write is
/// still unknown. [`crate::p4_calls::kuna_callkeep`] answers for them. The
/// walk stops, incomplete, at the first write to a `stop` range or `STORE`
/// into its space: the caller asks only whether those stay untouched.
pub(crate) fn probe_body_through_calls<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    userops: ProbeUserOps,
    no_return: impl Fn(&Address) -> bool,
    stop: &[(int4, u64, int4)],
) -> (CalleeReturnWrites, Vec<Address>) {
    walk_body(tr, entry, userops, no_return, stop, true, None)
}

/// Move the elements of `from` that `to` does not hold into it.
fn add_new<T: PartialEq>(to: &mut Vec<T>, from: &mut Vec<T>) {
    for item in from.drain(..) {
        if !to.contains(&item) {
            to.push(item);
        }
    }
}

fn walk_body<T: kuna_sleigh::translate::Translate + ?Sized>(
    tr: &T,
    entry: &Address,
    userops: ProbeUserOps,
    no_return: impl Fn(&Address) -> bool,
    stop: &[(int4, u64, int4)],
    through_calls: bool,
    watch: Option<Watch<'_>>,
) -> (CalleeReturnWrites, Vec<Address>) {
    let mut nested: Vec<Address> = Vec::new();
    let mut res = CalleeReturnWrites {
        writes: Vec::new(),
        store_spaces: Vec::new(),
        complete: true,
        instructions: 0,
        call_facts: Vec::new(),
        return_targets: Vec::new(),
        through_mode_switch: false,
        reads_nonreturn_memory: false,
        reads_offstack_memory: false,
        writes_stack_outside_return: false,
        stopped_short: false,
    };
    let Some(entry_space) = entry.get_space() else {
        res.complete = false;
        return (res, nested);
    };
    if entry_space.get_type() != kuna_base::space::spacetype::IPTR_PROCESSOR {
        res.complete = false;
        return (res, nested);
    }
    let return_stack: Vec<_> = ["ESP", "RSP"].iter()
        .filter_map(|name| tr.probe_register(name))
        .map(|storage| kuna_sleigh::translate::varnode_data_from_storage(&storage))
        .collect();
    let mut seen: std::collections::HashSet<(int4, u64)> = std::collections::HashSet::new();
    let mut todo: Vec<Address> = vec![entry.clone()];
    let mut register = None;
    let bound = if stop.is_empty() { MAX_PROBE_INSTRUCTIONS } else { MAX_STOPPING_WALK_INSTRUCTIONS };
    let mut budget = watch.map_or(bound, |w| w.budget);
    while let Some(at) = todo.pop() {
        let Some(sp) = at.get_space() else {
            res.complete = false;
            break;
        };
        if !seen.insert((sp.get_index(), at.get_offset())) {
            continue;
        }
        if budget == 0 {
            res.complete = false;
            res.stopped_short = true;
            break;
        }
        budget -= 1;
        let mut emit = ProbeEmit {
            register,
            stack: return_stack.clone(),
            fastfail_swi: userops.fastfail_swi,
            mode_switch: userops.mode_switch,
            reads: watch.map(|_| Vec::new()),
            inert: watch.map_or_else(|| userops.inert.into_iter().flatten().collect(), |w| w.inert.to_vec()),
            balanced: watch.is_some_and(|w| w.balanced),
            ..ProbeEmit::default()
        };
        let len = match tr.one_instruction(&mut emit, &at) {
            Ok(n) if n > 0 => n,
            _ => {
                res.complete = false;
                break;
            }
        };
        register = emit.register;
        emit.finish_stores();
        if let Some(watch) = watch {
            if emit.touches(watch.ranges) {
                res.complete = false;
                break;
            }
            // Only the answer is kept, so the write budget does not apply.
            emit.writes.clear();
        }
        res.reads_nonreturn_memory |= !emit.loads.is_empty() && !emit.return_only_memory_reads(&return_stack);
        res.reads_offstack_memory |= emit.offstack_read;
        res.writes_stack_outside_return |= emit.changes_stack_outside_return(&return_stack);
        res.call_facts.extend(emit.resolve_calls(&no_return));
        res.instructions += 1;
        let hits_stop = stop.iter().any(|&(sidx, soff, ssz)| {
            emit.store_spaces.contains(&sidx)
                || emit.writes.iter().any(|&(idx, off, sz)| idx == sidx && off < soff + ssz as u64 && soff < off + sz as u64)
        });
        add_new(&mut res.writes, &mut emit.writes);
        res.through_mode_switch |= emit.mode_switched;
        add_new(&mut res.return_targets, &mut emit.return_targets);
        add_new(&mut res.store_spaces, &mut emit.store_spaces);
        if emit.unresolved || hits_stop || (!through_calls && !emit.returning_calls.is_empty())
            || !within_write_budget(&mut res.writes)
        {
            res.complete = false;
            res.stopped_short = !emit.unresolved && !hits_stop;
            break;
        }
        add_new(&mut nested, &mut emit.returning_calls);
        todo.append(&mut emit.targets);
        if !emit.ends_flow {
            todo.push(&at + len as i64);
        }
    }
    (res, nested)
}

/// What a CALL site can conclude about a two-register call output.
///
/// This is the consumer seam's classifier, and it is deliberately *not*
/// [`classify_return_pair`]: the two seams see different things. At the producer
/// the concatenation's halves are values the function computed, so their shape
/// answers the question. At a call there are no callee values in the IR at all
/// -- both halves are INDIRECT creations standing for "the callee may have
/// written this" -- so the shape of the halves says nothing, and the evidence
/// has to come from the prototype model, from the caller's reads, and from the
/// callee body itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallPairRepr {
    /// The model's output rule matched a justified two-register pair, the caller
    /// reads both halves out of the call, and nothing known about the callee
    /// contradicts it.
    ScalarPair,
    /// A bounded decode of the callee proves it never writes the payload half,
    /// so the caller's read of that register is a clobber, not a return value.
    CalleeScalar,
    /// Not a plain two-register call output; keep today's answer.
    Scalar,
}

/// Classify the CALL output the model's `join_dual_class` rule asked for.
///
/// `finalvn` are the used output trials in trial (storage) order: the first is
/// the model's primary return register, the second the one a pair adds.
/// `callee_entry` is the direct-call target when the flow build resolved one.
///
/// **What this can prove, and what it cannot.** The vetoes below are the whole
/// list, and they are one-sided: `ScalarPair` is the *absence* of a
/// counter-example, not a positive finding that the callee returns a pair. That
/// positive finding is not available at this seam — see the pass's module
/// header.
pub fn classify_call_output_pair(
    data: &Funcdata,
    model: Option<&crate::fspec::ProtoModel>,
    finalvn: &[VarnodeId],
    callee_entry: Option<&Address>,
) -> CallPairRepr {
    if finalvn.len() != 2 {
        return CallPairRepr::Scalar;
    }
    let (Some((first_addr, first_size)), Some((second_addr, second_size))) =
        (register_piece(data, finalvn[0]), register_piece(data, finalvn[1]))
    else {
        return CallPairRepr::Scalar;
    };
    // Two halves of one value are two DIFFERENT, non-overlapping registers.
    let same_space = match (first_addr.get_space(), second_addr.get_space()) {
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    };
    if same_space
        && first_addr.get_offset() < second_addr.get_offset() + second_size as u64
        && second_addr.get_offset() < first_addr.get_offset() + first_size as u64
    {
        return CallPairRepr::Scalar;
    }
    // The second register's half has to be read; a pair nothing consumes is not
    // worth forming and its INDIRECT creation would simply be replaced by a dead
    // one.
    if data.vbank().get(finalvn[1]).map(|v| v.num_descend()).unwrap_or(0) == 0 {
        return CallPairRepr::Scalar;
    }
    // The one piece of callee evidence this seam can obtain: a bounded decode of
    // the callee body that proves the second register is never written.
    if let Some(entry) = callee_entry {
        if let Some(w) = data.kuna_callee_ret_writes(entry) {
            if w.proves_untouched_for(model, &second_addr, second_size) {
                return CallPairRepr::CalleeScalar;
            }
        }
    }
    CallPairRepr::ScalarPair
}

/// Is `[addr, addr+size)` in a register the convention returns a value in by itself, as
/// `RAX` and `XMM0` on x86-64, and not `RDX`? Hexagon lists the pair `R1:R0`, and of its
/// halves only `R0` counts. Without an output list, every register is.
pub fn returned_alone(model: Option<&crate::fspec::ProtoModel>, addr: &Address, size: int4) -> bool {
    model.and_then(|m| m.output_list()).is_none_or(|list| {
        list.get_entry()
            .iter()
            .any(|e| e.get_join_record().is_none() && e.is_first_in_class() && e.justified_contain(addr, size) == 0)
    })
}

/// Do the two used output trials `finalvn` hold the return value of a callee that
/// returns only the first? Its decoded body leaves the second register alone, and does
/// not leave the first one alone as well. The first must be the one the convention
/// returns a value in by itself.
pub fn returns_first_alone(
    data: &Funcdata,
    model: Option<&crate::fspec::ProtoModel>,
    finalvn: &[VarnodeId],
    callee_entry: &Address,
) -> bool {
    classify_call_output_pair(data, model, finalvn, Some(callee_entry)) == CallPairRepr::CalleeScalar
        && register_piece(data, finalvn[0]).is_some_and(|(addr, size)| {
            returned_alone(model, &addr, size)
                && data
                    .kuna_callee_ret_writes(callee_entry)
                    .is_some_and(|w| !w.proves_untouched_for(model, &addr, size))
        })
}

/// Take the callee-body probe for every direct call in `data`, before the action
/// pipeline reaches the call-output seam that needs it.
///
/// Called from the driver, which is the last point where the disassembly engine
/// is still reachable: the per-function `ArchContext` handle the pipeline runs
/// against carries the load image but no translator, so the probe cannot be
/// taken lazily at the seam itself. Results are cached on the `Architecture`, so
/// each distinct callee body is decoded once per run rather than once per
/// caller. A no-op unless the rule is live for this image.
pub fn seed_callee_return_writes(
    arch: &mut crate::architecture::Architecture,
    data: &mut Funcdata,
) {
    seed_callee_write_probe(arch, data);
}

/// Take (or reuse) the callee-body write probe for every direct call in `data`,
/// without asking whether any particular rule wants it.
///
/// The gate belongs to the caller: this is shared by
/// [`seed_callee_return_writes`] and
/// [`crate::p4_calls::kuna_calleepreserves::seed_callee_preserves`], and the
/// per-image cache means whichever runs first pays for the decode.
pub fn seed_callee_write_probe(
    arch: &mut crate::architecture::Architecture,
    data: &mut Funcdata,
) {
    let userops = probe_user_ops(arch);
    let mut entries: Vec<(Address, int4)> = Vec::new();
    for i in 0..data.num_calls() {
        let e = data.get_call_specs(i).get_entry_address().clone();
        if e.is_invalid() {
            continue;
        }
        entries.push((e, i));
    }
    for (e, i) in entries {
        let Some(sp) = e.get_space() else { continue };
        let key = (sp.get_index(), e.get_offset());
        let no_return = |target: &Address| crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, target);
        let reusable = arch.kuna_callee_write_cache.get(&key)
            .is_some_and(|w| w.call_facts.iter().all(|(target, terminal)| no_return(target) == *terminal));
        if !reusable {
            // An import's address slot holds data: it writes nothing anyone can know.
            let probed = if arch.kuna_is_import_slot(&e) {
                CalleeReturnWrites::default()
            } else {
                let short = probe_callee_return_writes(arch.translate(), &e, userops, no_return);
                // A body too long for that walk, read whole, answers as a short one does.
                let result = first_result_register(data, data.get_call_specs(i).proto())
                    .filter(|_| short.stopped_short && short.call_facts.iter().all(|&(_, terminal)| terminal));
                result
                    .map(|reg| probe_long_body(arch.translate(), &e, userops, no_return, reg))
                    .filter(CalleeReturnWrites::is_complete)
                    .unwrap_or(short)
            };
            arch.kuna_callee_write_cache.insert(key, Rc::new(probed));
        }
        if let Some(w) = arch.kuna_callee_write_cache.get(&key).map(Rc::clone) {
            data.kuna_set_callee_ret_writes(&e, Rc::clone(&w));
            if w.stopped_short {
                let storage = crate::p4_calls::kuna_callkeep::return_storage(data, data.get_call_specs(i).proto());
                crate::p4_calls::kuna_callkeep::seed(arch, data, &e, userops, &w, &storage);
            }
        }
    }
}

/// The register the convention of a call `proto` returns an integer in: x86-64's `RAX`.
fn first_result_register(data: &Funcdata, proto: &crate::fspec::FuncProto) -> Option<(int4, u64, int4)> {
    let model = call_model(proto).or_else(|| data.get_arch().eval_fp_current().map(|m| m.as_ref()))?;
    model
        .output()
        .get_entry()
        .iter()
        .find(|e| e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL && e.get_join_record().is_none())
        .map(|e| (e.get_space().get_index(), e.get_base(), e.get_size()))
}

/// The user ops the callee-body walks read through on `arch`.
pub(crate) fn probe_user_ops(arch: &crate::architecture::Architecture) -> ProbeUserOps {
    ProbeUserOps {
        fastfail_swi: fastfail_swi_userop(arch),
        mode_switch: arch
            .userops
            .get_op_by_name(MODE_SWITCH_USEROP.as_bytes())
            .map(|uo| uo.get_index() as u32),
        inert: [None; 4],
    }
}

/// The user op ARM's and MIPS's SLEIGH call inside every interworking PC write.
const MODE_SWITCH_USEROP: &str = "setISAMode";

/// The `swi` user-op id, when a Windows `int 0x29` in a probed callee body is
/// known to end the path rather than to call somewhere the walk cannot read.
///
/// The gate is the flow builder's own (`decompile_drive`'s
/// `is_fastfail_callind`): the compiler-spec component of the resolved language
/// id, because `int 0x29` is `__fastfail` by Windows convention alone.
fn fastfail_swi_userop(arch: &crate::architecture::Architecture) -> Option<u32> {
    if !crate::kuna_fastfailnoreturn::archid_is_windows(arch.get_description()) {
        return None;
    }
    arch.userops
        .get_op_by_name(crate::kuna_fastfailnoreturn::SWI_USEROP.as_bytes())
        .map(|uo| uo.get_index() as u32)
}

/// Build the call's two-piece output the model asked for (C++
/// `FuncCallSpecs::buildOutputFromTrials`, the `numTrials > 1` arm kuna shipped
/// as a stub).
///
/// `finalvn` are the trial Varnodes in trial (storage) order, each currently
/// the output of an INDIRECT creation sitting just before the CALL;
/// `callee_entry` is the direct-call target the flow build resolved, when there
/// is one; `order` is [`ParamActive::join_pair_order`], which of the two holds
/// the low half. The verdict comes from [`classify_call_output_pair`]. On
/// `ScalarPair` the CALL gains a `join`-space output covering both registers,
/// each half becomes a SUBPIECE of it inserted after the CALL, and the INDIRECT
/// creations are destroyed. Returns `false` (changing nothing) when the
/// classification declines or the join address cannot be constructed.
///
/// [`ParamActive::join_pair_order`]: crate::fspec::ParamActive::join_pair_order
///
/// The arm is open on every image ([`crate::p4_calls::kuna_callretpair`]);
/// `option rustabi auto|always` also governs the producer-side pair.
pub fn build_call_output_pair(
    callop: OpId,
    data: &mut Funcdata,
    model: Option<&crate::fspec::ProtoModel>,
    finalvn: &[VarnodeId],
    callee_entry: Option<&Address>,
    order: (int4, int4),
) -> bool {
    if classify_call_output_pair(data, model, finalvn, callee_entry) != CallPairRepr::ScalarPair {
        return false;
    }
    let (lo, hi) = (finalvn[order.0 as usize], finalvn[order.1 as usize]);
    let Some((lo_addr, lo_size)) = register_piece(data, lo) else { return false };
    let Some((hi_addr, hi_size)) = register_piece(data, hi) else { return false };
    let Some(call_addr) = data.obank().get(callop).map(|o| o.get_addr().clone()) else {
        return false;
    };
    let Some(joinaddr) = pair_join_address(data, &hi_addr, hi_size, &lo_addr, lo_size, &call_addr) else {
        return false;
    };
    let Ok(whole) = data.new_varnode_out(hi_size + lo_size, &joinaddr, callop) else {
        return false;
    };
    // The concatenation is a rendering of storage the CALL already wrote; it must
    // not become a heritage root of its own (same reason `buildReturnOutput` masks
    // the whole it builds).
    if let Some(v) = data.vbank_mut().get_mut(whole) {
        v.set_write_mask();
    }
    for (piece, off) in [(lo, 0), (hi, lo_size)] {
        let indop = data.vbank().get(piece).and_then(|v| v.get_def());
        let sub = data.new_op(2, call_addr.clone());
        data.op_set_opcode_code(sub, OpCode::CPUI_SUBPIECE);
        let c = data.new_constant(4, off as u64);
        let _ = data.op_set_input(sub, whole, 0);
        let _ = data.op_set_input(sub, c, 1);
        // Steals `piece` from the INDIRECT creation that defined it.
        let _ = data.op_set_output(sub, piece);
        data.op_insert_after(sub, callop);
        if let Some(indop) = indop {
            data.op_destroy(indop);
        }
    }
    true
}

/// Where a value held in the register pair `hi`:`lo` is built: the address
/// `constructJoinAddress` picks (the parent register when the two are
/// contiguous, a `join` record otherwise), except when that parent register is
/// global memory. AVR maps its register file into data memory, so `R25R24` is
/// a global variable whose bytes are the pieces themselves; a value built
/// there merges with them and prints as a read of a register nothing assigns.
/// A `join` record over the same two registers keeps it a value.
pub fn pair_join_address(
    data: &Funcdata,
    hi: &Address,
    hi_size: int4,
    lo: &Address,
    lo_size: int4,
    usepoint: &Address,
) -> Option<Address> {
    let manage = data.get_arch().manage.clone();
    let rl = manage.register_lookup()?;
    let addr = manage.construct_join_address(rl.as_ref(), hi, hi_size, lo, lo_size).ok()?;
    if addr.is_join() || !crate::kuna_bejoin::live(data) {
        return Some(addr);
    }
    let persist = crate::varnode::varnode_flags::persist;
    if data.get_arch().query_global_properties(&addr, hi_size + lo_size, usepoint) & persist == 0 {
        return Some(addr);
    }
    let pieces = [
        VarnodeStorage { space: hi.get_space().cloned(), offset: hi.get_offset(), size: hi_size as u32 },
        VarnodeStorage { space: lo.get_space().cloned(), offset: lo.get_offset(), size: lo_size as u32 },
    ];
    manage.find_add_join(&pieces, 0).ok().map(|j| j.get_unified().get_addr())
}

/// The pointer width of this architecture (the default code space's address
/// size), or `None` when the manager has no default code space.
fn pointer_size(data: &Funcdata) -> Option<int4> {
    data.get_arch().manage.get_default_code_space().map(|s| s.get_addr_size() as int4)
}

/// The (address, size) of a Varnode that is a plain register piece defined by an
/// INDIRECT creation at a call, or `None` for any other shape.
fn register_piece(data: &Funcdata, vn: VarnodeId) -> Option<(Address, int4)> {
    let v = data.vbank().get(vn)?;
    if v.get_addr().get_space()?.get_type() != kuna_base::space::spacetype::IPTR_PROCESSOR {
        return None;
    }
    let def = v.get_def()?;
    let op = data.obank().get(def)?;
    if op.code() != OpCode::CPUI_INDIRECT || !op.is_indirect_creation() {
        return None;
    }
    Some((v.get_addr().clone(), v.get_size()))
}

#[cfg(test)]
#[path = "kuna_rustabi/tests.rs"]
mod tests;
