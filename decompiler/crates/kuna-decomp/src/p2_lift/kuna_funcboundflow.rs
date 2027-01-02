//! (kuna) `kuna_funcboundflow` — bound fall-through at a known function entry
//! (S2 flow classification).  Informed by IDA / Ghidra, both of which bound a
//! function's decompilation to its own body and never let ordinary fall-through
//! spill into the next function.
//!
//! ## The structural gap
//!
//! kuna's flow follower ([`FlowInfo`](crate::flow)) runs with `baddr=0,
//! eaddr=~0` (the whole address space is in-bounds) and treats `CALL`/`CALLIND`
//! as fall-through: flow stops only at a `RETURN` or when the callee is *known*
//! no-return (`query_call_no_return`).  A kuna `FunctionSymbol` is an entry
//! address with **no extent**, so nothing else bounds the walk.
//!
//! When a function's last act is a `call` to a no-return routine that kuna
//! cannot prove no-return — in a stripped, statically-linked binary that means
//! the unnamed `exit`/`abort`/`__stack_chk_fail` bodies and every app-level
//! `die()`/`throw` wrapper built on them — the compiler emits the `call` with no
//! trailing `ret` (just inter-function alignment padding) and starts the next
//! function.  kuna follows the padding's fall-through straight into that next
//! function's entry and decodes **its** body into the current one, so the
//! following function is emitted twice: once correctly, and once as a garbage
//! tail of its predecessor.  Measured on a static-pie build, ~36% of the
//! application functions end in such a `call` and are corrupted this way.
//!
//! ## What this module owns
//!
//! [`kuna_should_bound_at_entry`] is the *decision* only: has fall-through
//! reached the entry of another known function (so the walk has run off the end
//! of the current function)?  The flow caller first gives an explicit current
//! extent precedence over a discovered interior entry. One safe case
//! is an unconditional `RETURN` with no other control transfer.
//! Admitting that single instruction cannot consume any following function
//! because it has no successor. This matters for tiny, separately callable
//! `ret` functions which also serve as a preceding function's shared epilogue.
//! A proved PPC32 leaf can also return to a shared one-instruction loop.
//! Every other foreign entry remains a hard bound.
//! The truncation itself — planting a no-return artificial `RETURN` in place of
//! the fall-through edge — is driven by `flow.rs` at the fall-through-push site
//! of `process_instruction`, mirroring the `check_for_flow_modification`
//! no-return-halt idiom.  This is the same hook class as
//! [`kuna_tailcalljump`](crate::kuna_tailcalljump) (a `FlowEnvironment`
//! predicate consulted inside the flow walk, gated by an `Architecture` bool
//! flag).
//!
//! The **gate** `glb->funcbound_flow` (`option funcboundflow`) and the
//! **entry resolution** `query_call(next).is_some()` (is `next` a known function
//! entry?), the **self-entry** check (`next == fd.getAddress()`), and the
//! conservative one-instruction `RETURN` classification are resolved by the
//! caller (`decompile_drive.rs` / `flow.rs`) and passed in.

use kuna_base::address::Address;
use kuna_base::marshal::ElementId;
use kuna_num::opcodes::OpCode;

use crate::funcdata::Funcdata;

/// A flat PPC32 load distinguishes user-supplied starts from call targets
/// that the raw sweep can find even in unreachable code or data.
pub struct RawPpc32 {
    pub image: std::ops::Range<u64>,
    pub explicit: std::collections::BTreeSet<u64>,
}

impl RawPpc32 {
    /// A direct BL/BLA writes the next PC to LR. Admit only a bounded
    /// straight-line leaf of non-trapping GPR operations followed by BLR.
    /// Even if the loop really is separately callable, its only edge stays
    /// at that word. No other instruction of the neighbour can be consumed.
    pub(crate) fn returns_to_loop(
        &self,
        fd: &Funcdata,
        site: &Address,
        next: &Address,
        callee: &Address,
    ) -> bool {
        let word = |addr: &Address| {
            let pc = addr.get_offset();
            if pc & 3 != 0 || !self.image.contains(&pc) || self.image.end - pc < 4 {
                return None;
            }
            super::kuna_ppcpcread::word_at(fd, addr)
        };
        if self.explicit.contains(&next.get_offset())
            || site.get_offset() + 4 != next.get_offset()
            || word(next) != Some(0x4800_0000) // b .
            || !word(site).is_some_and(|w| w & 0xfc00_0001 == 0x4800_0001)
        {
            return false;
        }
        for i in 0..8 {
            match word(&(callee + i * 4)) {
                Some(0x4e80_0020) => return true, // blr
                // addi, addis, ori, oris, xori, xoris cannot write LR.
                Some(w) if matches!(w >> 26, 14 | 15 | 24..=27) => {}
                _ => return false,
            }
        }
        false
    }
}

/// Marshaling element `<funcboundflow>` (kuna).  ElementIds live in the 4000+
/// range (4122; `orchain` raced this id from the same reasoning and has been renumbered.
/// Do not read the previous high-water mark by hand -- `scripts.repipe.counters --check`
/// derives the next free id and fails on a duplicate).
pub const ELEM_FUNCBOUNDFLOW: ElementId = ElementId::new("funcboundflow", 4122);

/// Does one instruction's p-code describe an unconditional return?
///
/// The final op must be `RETURN`, and no earlier control-transfer op is allowed.
/// In particular, SLEIGH can express a conditional return as an intra-instruction
/// `CBRANCH` followed by `RETURN`; that instruction still has a fall-through and
/// is not safe to admit at a foreign function boundary.
pub(crate) fn kuna_is_unconditional_return(ops: impl IntoIterator<Item = OpCode>) -> bool {
    let mut saw_return = false;
    for op in ops {
        if saw_return {
            return false;
        }
        if matches!(
            op,
            OpCode::CPUI_BRANCH
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_CALL
                | OpCode::CPUI_CALLIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN
        ) {
            if op != OpCode::CPUI_RETURN {
                return false;
            }
            saw_return = true;
        }
    }
    saw_return
}

/// (kuna) Has fall-through reached a foreign function entry, so the current
/// function's flow should be truncated here?
///
/// Fires iff:
///   - `gate` is on (`glb->funcbound_flow`);
///   - `next_is_known_function` — the fall-through target is the entry of a
///     known function (resolved via `query_call(next)`; includes PLT thunks);
///   - `!next_is_self` — the target is NOT the current function's own entry.
///   - `!next_is_unconditional_return` — the entry instruction is not itself an
///     unconditional `RETURN`.
///
/// An entry normally bounds the preceding flow. The caller checks a
/// possible PPC32 shared loop separately. The self-entry guard keeps a
/// (pathological) fall-through back to the current entry from truncating the
/// function against itself.  A foreign entry whose complete instruction is an
/// unconditional `CPUI_RETURN` is admitted: flow ends on that instruction, so
/// no byte after the separately callable function can be swallowed.
pub fn kuna_should_bound_at_entry(
    gate: bool,
    next_is_known_function: bool,
    next_is_self: bool,
    next_is_unconditional_return: bool,
) -> bool {
    // gate (opt-in / DIV default)
    if !gate {
        return false;
    }
    // the fall-through target must be another function's entry
    next_is_known_function
        && !next_is_self
        && !next_is_unconditional_return
}

/// The widest alignment padding a compiler puts between a call and the literal
/// pool that follows it: one A32 instruction, or the slack before an 8-byte
/// aligned pool word.
pub const MAX_POOL_PAD: u64 = 4;

/// How far past the fall-through `next` the function's literal pool starts:
/// `Some(0)` when `next` is inside one of the sorted, disjoint `[lo, hi)`
/// `extents` the analysis tier proved, the gap when a pool starts within
/// [`MAX_POOL_PAD`] of it, and `None` otherwise or when `is_pool_slot` denies
/// the word (writable bytes are not the instruction stream).
pub fn kuna_pool_pad(extents: &[(u64, u64)], is_pool_slot: impl Fn(u64) -> bool, next: u64) -> Option<u64> {
    let i = extents.partition_point(|&(_, hi)| hi <= next);
    let &(lo, _) = extents.get(i)?;
    let pad = lo.saturating_sub(next);
    (pad <= MAX_POOL_PAD && is_pool_slot(next.max(lo))).then_some(pad)
}

/// Do `ops`, the p-code of the instructions filling the gap between a call and
/// the pool word after it, do nothing at all: no ops, or only a register copied
/// onto itself (ARM's `nop` is `mov r8,r8`)? Anything that computes, stores or
/// transfers control is live code, not alignment padding.
pub fn kuna_is_padding_run<'a>(
    ops: impl IntoIterator<Item = (OpCode, Option<(i32, u64, u32)>, &'a [(i32, u64, u32)])>,
) -> bool {
    ops.into_iter().all(|(code, out, ins)| match (code, out, ins) {
        (OpCode::CPUI_COPY, Some(out), [input]) => out == *input,
        _ => false,
    })
}

/// Should a call's fall-through be truncated because it leads into the
/// function's own literal pool? A compiler places the PC-relative constants a
/// body loads right after its last instruction, so a call followed by them is a
/// call that does not return, whatever kuna knows of its callee.
///
///   - `pad` — the distance from the fall-through to the pool
///     ([`kuna_pool_pad`]), `None` when no proven pool starts within
///     [`MAX_POOL_PAD`];
///   - `pad_is_padding` — there is no gap, or the bytes in it decode as
///     instructions that do nothing ([`kuna_is_padding_run`]).
///
/// A gap is only ever the compiler's alignment padding: live code never sits
/// between a call and the pool it must jump over. A word anything branches to
/// is never part of a proven pool, so no label test is needed here.
pub fn kuna_should_bound_at_pool(pad: Option<u64>, pad_is_padding: bool) -> bool {
    pad.is_some_and(|pad| pad <= MAX_POOL_PAD) && pad_is_padding
}

#[cfg(test)]
#[path = "kuna_funcboundflow/tests.rs"]
mod tests;
