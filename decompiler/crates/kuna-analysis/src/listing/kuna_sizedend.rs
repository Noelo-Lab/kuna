//! (kuna) `sizedend` — a function entry where a sized function symbol ends and
//! the walk ran on into code no symbol names (P1 code/data partition).
//!
//! # The gap
//!
//! The Listing walk follows the fall-through of every call it does not know to be
//! no-return. A function whose last instruction calls a no-return routine kuna has
//! not concluded (a wrapper around `__throw_length_error`, a `[[noreturn]]` helper
//! of the same image) therefore runs on, in the walk, into whatever the linker
//! placed after it. When that is a function nothing calls directly, such as a
//! static routine reached only through a pointer that a `RegisterNatives` table or
//! a callback registration stores, it never becomes an entry. It prints no C, its
//! neighbour's extent (`kuna functions` `size`) runs over it, and the neighbour's C
//! carries its body after the call.
//!
//! The symbol table states where the neighbour ends. An exported function keeps
//! its `.dynsym` `st_size` in a stripped image, which is where the other entry
//! oracles have nothing to say.
//!
//! # The rule
//!
//! For each sized function symbol `[start, end)`, step over fill from `end`: padding
//! and zero words that only the instruction before each reaches, and a short jump
//! over them. The first other instruction `c` is a new entry when the walk decoded
//! it and every guard holds:
//!
//! 1. [`Guard::Known`]: `c` is not already a function entry, the start of a sized
//!    symbol, or inside one.
//! 2. [`Guard::RunIn`]: the symbol's last instruction does not fall through into
//!    `end` unless it is a call. A body whose last instruction continues there
//!    contradicts its own size; a call that falls through is one the compiler knew
//!    does not return, and a `b end` is a tail call.
//! 3. [`Guard::Overrun`]: nothing reaches the fill but the instruction before it,
//!    and no branch or reference of the symbol lands in `c`'s flow other than on
//!    `c` itself. A switch case or a branch into the middle of the code after the
//!    symbol makes that code the symbol's own (a size that is short); a branch to
//!    `c` is a tail call.
//! 4. [`Guard::RunsBack`]: the flow from `c`, stopping at known entries, never
//!    reaches `[start, end)`. Code that returns into the body is the body's
//!    out-of-line block.
//! 5. [`Guard::Epilogue`]: the straight-line code from `c` does not restore a stack
//!    frame before it builds one. A function does not tear down a frame it never
//!    built; code that does is the symbol's own epilogue after a call that returns.
//! 6. [`Guard::Unbounded`]: the flow from `c` closes within [`MAX_REGION_INSNS`].
//! 7. [`Guard::Data`]: the fill holds no zero bytes on x86, whose assemblers pad
//!    code with `nop`s. What follows them is a constant table that hand-written
//!    assembly keeps in `.text`, which the walk decoded because it ran on.
//! 8. [`Guard::Stubs`]: `c` is no AArch64 `b` over a whole number of 4 KiB. GNU ld
//!    opens the stubs of its Cortex-A53 843419 fix with one, padded to 4 KiB.
//!
//! The pass only adds entries and never rebuilds the Listing, so no entry another
//! oracle found can be lost. The decompiler's `funcboundflow` then stops the
//! neighbour's flow at `c`, and `kuna functions` clips its extent there.

use std::collections::BTreeSet;

use super::{FlowKind, Insn, Listing, RefKind};

/// Instruction cap on the flow closure from a candidate.
const MAX_REGION_INSNS: usize = 16_384;

/// The longest jump over fill that is itself fill (an assembler's alignment jump).
const MAX_FILL_JUMP: u64 = 32;

/// The straight-line instructions from a candidate the frame guard reads.
const MAX_FRAME_SCAN: usize = 64;

/// Why the address after a sized symbol is not taken as an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// The walk decoded no instruction there.
    NotDecoded,
    /// It is already an entry, a sized symbol's start, or inside a sized symbol.
    Known,
    /// The symbol's last instruction continues into it other than as a call.
    RunIn,
    /// Something other than the instruction before it reaches the fill, or the
    /// symbol branches or refers into the code that follows other than at its start.
    Overrun,
    /// The code that follows reaches back into the symbol.
    RunsBack,
    /// The code that follows restores a stack frame before it builds one.
    Epilogue,
    /// The code that follows does not close within the instruction cap.
    Unbounded,
    /// The zero bytes an assembler aligns an x86 table with precede it.
    Data,
    /// The jump over a page of linker stubs.
    Stubs,
}

/// The new entries, address-sorted: one after each sized function symbol whose
/// following code the walk reached and every [`Guard`] accepts.
///
/// A no-op on a Listing built without disassembly text or without the reference
/// model, since fill and frames are read from the text and the [`Guard::Overrun`]
/// test needs every reference.
pub fn sized_end_entries(file: &object::File, listing: &Listing) -> Vec<u64> {
    if !listing.has_assembly() || !listing.has_refs() {
        return Vec::new();
    }
    let symbols = crate::entry::sized_function_symbols(file);
    let bodies = crate::entry::sized_function_bodies(file);
    let mut known: BTreeSet<u64> = listing.functions().map(|(&vma, _)| vma).collect();
    known.extend(symbols.iter().map(|&(start, _)| start));
    let wide = object::Object::is_64(file);
    let mut out: BTreeSet<u64> = BTreeSet::new();
    for &(start, end) in &symbols {
        if let Ok(c) = probe(listing, &known, &bodies, start, end, wide) {
            out.insert(c);
        }
    }
    out.into_iter().collect()
}

/// The acceptance predicate for the code after `[start, end)`: the entry, or the
/// [`Guard`] that rejected it.
pub fn probe(
    listing: &Listing,
    known: &BTreeSet<u64>,
    bodies: &[(u64, u64)],
    start: u64,
    end: u64,
    wide: bool,
) -> Result<u64, Guard> {
    let c = past_fill(listing, known, end, wide)?;
    if known.contains(&c) || crate::entry::inside_body(bodies, c) {
        return Err(Guard::Known);
    }
    if listing.instruction_at(c).is_some_and(|i| jumps_linker_stubs(i, wide)) {
        return Err(Guard::Stubs);
    }
    if let Some((at, last)) = listing.instruction_entry_before(end) {
        let falls_in = at.wrapping_add(u64::from(last.len)) == end && last.fall_through == Some(end);
        if falls_in && !last.flow.is_call {
            return Err(Guard::RunIn);
        }
    }
    let region = region(listing, known, start, end, c)?;
    let into = |t: u64| t != c && ((end..c).contains(&t) || region.contains(&t));
    let branches = listing
        .instructions_in_range(start, Some(end))
        .any(|(_, insn)| insn.branches().iter().any(|&t| into(t)));
    let refers = region.iter().any(|&t| {
        into(t) && listing.refs_to(t).iter().any(|r| (start..end).contains(&r.from) && r.kind != RefKind::Call)
    });
    if branches || refers {
        return Err(Guard::Overrun);
    }
    if restores_before_building(listing, c) {
        return Err(Guard::Epilogue);
    }
    Ok(c)
}

/// The first decoded instruction at or after `end` that is not fill: padding or a
/// zero word that nothing but the instruction before it reaches, or a short jump
/// over such fill. A known entry is never fill. [`Guard::Overrun`] when something
/// else reaches the fill, [`Guard::Data`] at zero bytes on x86.
fn past_fill(listing: &Listing, known: &BTreeSet<u64>, end: u64, wide: bool) -> Result<u64, Guard> {
    let mut at = end;
    loop {
        let insn = listing.instruction_at(at).ok_or(Guard::NotDecoded)?;
        if x86_zeros(insn) {
            return Err(Guard::Data);
        }
        let next = if known.contains(&at) {
            None
        } else if filler(insn, wide) {
            at.checked_add(u64::from(insn.len)).filter(|_| insn.len != 0)
        } else {
            fill_jump(listing, insn, wide)
        };
        let Some(next) = next else { return Ok(at) };
        if reached_otherwise(listing, at) {
            return Err(Guard::Overrun);
        }
        at = next;
    }
}

/// True iff something other than the fall-through of the instruction before `at`
/// refers to `at`: the instruction there is code, not fill.
fn reached_otherwise(listing: &Listing, at: u64) -> bool {
    let before = listing
        .instruction_entry_before(at)
        .filter(|(_, i)| i.fall_through == Some(at))
        .map(|(a, _)| a);
    listing.refs_to(at).iter().any(|r| Some(r.from) != before || r.kind != RefKind::Code)
}

/// Two zero bytes as x86 decodes them, `ADD byte ptr [RAX],AL`.
fn x86_zeros(insn: &Insn) -> bool {
    insn.mnemonic.as_str().eq_ignore_ascii_case("add")
        && crate::aif::kuna_aifnoppad::is_zero_fill_text(insn.mnemonic.as_str(), &insn.operands)
}

/// Alignment padding and zero words, over the disassembly text.
fn filler(insn: &Insn, wide: bool) -> bool {
    use crate::aif::kuna_aifnoppad::{is_ori_fill, is_padding_text, is_zero_fill_text};
    let (m, o) = (insn.mnemonic.as_str(), insn.operands.as_str());
    let zero_udf = m.eq_ignore_ascii_case("udf") && matches!(o.trim(), "0x0" | "#0x0" | "#0" | "0");
    is_padding_text(m, o, wide) || is_zero_fill_text(m, o) || is_ori_fill(m, o) || zero_udf
}

/// The target of `insn` when it is an unconditional jump of at most
/// [`MAX_FILL_JUMP`] bytes forward over nothing but fill.
fn fill_jump(listing: &Listing, insn: &Insn, wide: bool) -> Option<u64> {
    if insn.flow.kind != FlowKind::UnconditionalBranch || insn.flow.is_call {
        return None;
    }
    let &[target] = insn.branches() else { return None };
    let after = insn.addr.checked_add(u64::from(insn.len))?;
    let short = target >= after && target - insn.addr <= MAX_FILL_JUMP;
    let over_fill = listing.instructions_in_range(after, Some(target)).all(|(_, i)| filler(i, wide));
    (short && over_fill).then_some(target)
}

/// Whether `insn` is the `b` GNU ld opens its Cortex-A53 843419 stubs with: it
/// jumps over them, and their size is a whole number of 4 KiB pages.
fn jumps_linker_stubs(insn: &Insn, wide: bool) -> bool {
    let &[target] = insn.branches() else { return false };
    let over = target.wrapping_sub(insn.addr);
    wide && insn.mnemonic.as_str() == "b" && target > insn.addr && over % 0x1000 == 0
}

/// The instructions the flow from `c` reaches without entering a callee or
/// stepping onto another known entry.
fn region(
    listing: &Listing,
    known: &BTreeSet<u64>,
    start: u64,
    end: u64,
    c: u64,
) -> Result<BTreeSet<u64>, Guard> {
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    let mut work = vec![c];
    while let Some(at) = work.pop() {
        if (start..end).contains(&at) {
            return Err(Guard::RunsBack);
        }
        if (at != c && known.contains(&at)) || !seen.insert(at) {
            continue;
        }
        if seen.len() > MAX_REGION_INSNS {
            return Err(Guard::Unbounded);
        }
        let Some(insn) = listing.instruction_at(at) else { continue };
        work.extend(insn.fall_through);
        work.extend(insn.branches().iter().copied());
    }
    Ok(seen)
}

/// True iff the straight-line code from `c` restores a stack frame before it
/// builds one.
fn restores_before_building(listing: &Listing, c: u64) -> bool {
    let mut at = c;
    for _ in 0..MAX_FRAME_SCAN {
        let Some(insn) = listing.instruction_at(at) else { return false };
        match frame_effect(insn.mnemonic.as_str(), insn.operands.as_str()) {
            Some(Frame::Build) => return false,
            Some(Frame::Restore) => return true,
            None => {}
        }
        let Some(next) = insn.fall_through else { return false };
        at = next;
    }
    false
}

/// What an instruction does to the stack frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    Build,
    Restore,
}

/// The frame effect of one instruction, over its disassembly text: a push or a
/// stack-pointer decrement builds, a pop, a post-indexed reload from the stack or a
/// stack-pointer increment restores.
fn frame_effect(mnemonic: &str, operands: &str) -> Option<Frame> {
    let m = mnemonic.to_ascii_lowercase();
    let m = m.split('.').next().unwrap_or("");
    let o: String = operands.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_ascii_lowercase()).collect();
    let sp_first = ["sp,", "rsp,", "esp,", "r1,r1,", "$sp,$sp,"].iter().any(|p| o.starts_with(p));
    let negative = o.rsplit(',').next().is_some_and(|imm| imm.trim_start_matches('#').starts_with('-'));
    match m {
        "push" | "vpush" | "enter" | "stwu" | "stdu" | "mflr" => Some(Frame::Build),
        "stmdb" | "stmfd" if o.starts_with("sp!") => Some(Frame::Build),
        "stp" | "str" if o.contains("[sp,#-") && o.ends_with("]!") => Some(Frame::Build),
        "sub" | "subs" if sp_first => Some(Frame::Build),
        "pop" | "vpop" | "leave" | "mtlr" => Some(Frame::Restore),
        "ldmia" | "ldm" | "ldmfd" if o.starts_with("sp!") => Some(Frame::Restore),
        "ldp" | "ldr" if o.contains("[sp],#") => Some(Frame::Restore),
        "add" | "adds" | "addi" | "addiu" | "daddiu" if sp_first => {
            Some(if negative { Frame::Build } else { Frame::Restore })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
