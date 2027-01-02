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
//!    assembly keeps in `.text`, which the walk decoded because it ran on. On ARM
//!    and AArch64 `c` is not the function's literal pool, which armcc and
//!    hand-written assembly leave out of the symbol's size: no `$d` mapping symbol
//!    covers it, and no PC-relative load of the symbol reads the fill, `c` or its flow.
//! 8. [`Guard::Stubs`]: `c` is no AArch64 `b` over a whole number of 4 KiB. GNU ld
//!    opens the stubs of its Cortex-A53 843419 fix with one, padded to 4 KiB.
//! 9. [`Guard::Entered`]: no code but `c`'s own enters `c` by a conditional branch,
//!    or by a jump made while the frame of the function that jumps is up. A
//!    compiler places a function's out-of-line block (glibc's MIPS syscall error
//!    jump, a `.cold` piece) after an unrelated function, and such a branch of its
//!    owner leads to it. A jump after the frame is gone is a tail call, but on x86
//!    only to a 16-byte boundary, where compilers put functions and not the `.cold`
//!    pieces they pack. On x86 a branch in bytes the walk did not decode counts too:
//!    no frame is known there.
//! 10. [`Guard::Inherits`]: on x86, the first instruction of `c` to name a register
//!    its caller owns saves it. An exception cleanup placed out of line does, and
//!    only the unwind tables lead to it.
//!
//! The pass only adds entries and never rebuilds the Listing, so no entry another
//! oracle found can be lost. The decompiler's `funcboundflow` then stops the
//! neighbour's flow at `c`, and `kuna functions` clips its extent there.

use std::collections::BTreeSet;
use std::ops::Bound::{Excluded, Included};

use object::{Architecture, ObjectSection};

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
    /// The zero bytes an assembler aligns an x86 table with precede it, or it is
    /// the literal pool of the symbol before it.
    Data,
    /// The jump over a page of linker stubs.
    Stubs,
    /// Another function branches to it: it is that function's out-of-line block.
    Entered,
    /// It reads a register that a function must save first.
    Inherits,
}

/// What [`probe`] knows of the image besides the Listing.
pub struct Image<'a> {
    /// Every function entry and sized symbol start.
    pub known: &'a BTreeSet<u64>,
    /// The merged extents of the sized symbols.
    pub bodies: &'a [(u64, u64)],
    /// A 64-bit image.
    pub wide: bool,
    /// The ARM and AArch64 mapping symbols, address-sorted.
    pub markers: &'a [(u64, u8)],
    /// The word an ARM instruction at an address loads, from its operand text.
    pub literal: &'a dyn Fn(u64, &str) -> Option<u64>,
}

/// The new entries, address-sorted: one after each sized function symbol whose
/// following code the walk reached and every [`Guard`] accepts.
///
/// A no-op on a Listing built without disassembly text or without the reference
/// model, since fill and frames are read from the text and the [`Guard::Overrun`]
/// test needs every reference. `literal` is [`Image::literal`].
pub fn sized_end_entries(
    file: &object::File,
    listing: &Listing,
    literal: &dyn Fn(u64, &str) -> Option<u64>,
) -> Vec<u64> {
    if !listing.has_assembly() || !listing.has_refs() {
        return Vec::new();
    }
    let symbols = crate::entry::sized_function_symbols(file);
    let bodies = crate::entry::sized_function_bodies(file);
    let mut known: BTreeSet<u64> = listing.functions().map(|(&vma, _)| vma).collect();
    known.extend(symbols.iter().map(|&(start, _)| start));
    let architecture = object::Object::architecture(file);
    let marked = matches!(architecture, Architecture::Arm | Architecture::Aarch64 | Architecture::Aarch64_Ilp32);
    let markers = if marked { super::xrefs::code_markers(file) } else { Vec::new() };
    let wide = object::Object::is_64(file);
    let image = Image { known: &known, bodies: &bodies, wide, markers: &markers, literal };
    let mut out: BTreeSet<u64> = BTreeSet::new();
    for &(start, end) in &symbols {
        if let Ok(c) = probe(listing, &image, start, end) {
            out.insert(c);
        }
    }
    if !out.is_empty() && matches!(architecture, Architecture::I386 | Architecture::X86_64) {
        for sec in object::Object::sections(file).filter(|s| s.kind() == object::SectionKind::Text) {
            for t in undecoded_x86_branches(listing, sec.address(), sec.data().unwrap_or(&[]), &out) {
                out.remove(&t);
            }
        }
    }
    out.into_iter().collect()
}

/// The addresses of `starts` that a 32-bit relative `JMP` or `Jcc` in `code`, loaded
/// at `base`, branches to from bytes the walk did not decode.
fn undecoded_x86_branches(listing: &Listing, base: u64, code: &[u8], starts: &BTreeSet<u64>) -> Vec<u64> {
    let decoded = |at: u64| {
        listing.instruction_at(at).is_some()
            || listing.instruction_entry_before(at).is_some_and(|(a, i)| a + u64::from(i.len) > at)
    };
    let mut out = Vec::new();
    for (i, w) in code.windows(5).enumerate() {
        let jcc = w[0] & 0xf0 == 0x80 && i > 0 && code[i - 1] == 0x0f;
        if w[0] != 0xe9 && !jcc {
            continue;
        }
        let at = base + i as u64 - u64::from(jcc);
        let rel = i32::from_le_bytes([w[1], w[2], w[3], w[4]]);
        let target = (base + i as u64 + 5).wrapping_add_signed(i64::from(rel));
        if starts.contains(&target) && !decoded(at) {
            out.push(target);
        }
    }
    out
}

/// The acceptance predicate for the code after `[start, end)`: the entry, or the
/// [`Guard`] that rejected it.
pub fn probe(listing: &Listing, image: &Image, start: u64, end: u64) -> Result<u64, Guard> {
    let &Image { known, bodies, wide, .. } = image;
    let c = past_fill(listing, known, end, wide)?;
    if known.contains(&c) || crate::entry::inside_body(bodies, c) {
        return Err(Guard::Known);
    }
    if listing.instruction_at(c).is_some_and(|i| jumps_linker_stubs(i, wide)) {
        return Err(Guard::Stubs);
    }
    if under_data(image.markers, c) {
        return Err(Guard::Data);
    }
    if let Some((at, last)) = listing.instruction_entry_before(end) {
        let falls_in = at.wrapping_add(u64::from(last.len)) == end && last.fall_through == Some(end);
        if falls_in && !last.flow.is_call {
            return Err(Guard::RunIn);
        }
    }
    let region = region(listing, known, start, end, c)?;
    if reads_as_pool(listing, image, start..end, c, &region) {
        return Err(Guard::Data);
    }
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
    if entered(listing, known, end, c, &region) {
        return Err(Guard::Entered);
    }
    if restores_before_building(listing, c) {
        return Err(Guard::Epilogue);
    }
    if inherits_registers(listing, c, wide) {
        return Err(Guard::Inherits);
    }
    Ok(c)
}

/// Whether the mapping symbol that covers `at` is a `$d`. A code symbol at the
/// address of a `$d` wins: the data run is empty.
fn under_data(markers: &[(u64, u8)], at: u64) -> bool {
    let below = &markers[..markers.partition_point(|&(m, _)| m <= at)];
    below.last().is_some_and(|&(last, _)| below.iter().rev().take_while(|m| m.0 == last).all(|m| m.1 == b'd'))
}

/// True iff a PC-relative load in the symbol's `body` reads the fill after it, `c`,
/// or an instruction of `c`'s flow `region`: the code there is a literal pool.
fn reads_as_pool(
    listing: &Listing,
    image: &Image,
    body: std::ops::Range<u64>,
    c: u64,
    region: &BTreeSet<u64>,
) -> bool {
    let decoded = |word: u64| {
        let at = region.range(..=word).next_back();
        at.and_then(|&at| listing.instruction_at(at)).is_some_and(|i| word - i.addr < u64::from(i.len))
    };
    listing
        .instructions_in_range(body.start, Some(body.end))
        .filter_map(|(_, insn)| literal_word(insn, image.literal))
        .any(|word| (body.end..=c).contains(&word) || decoded(word))
}

/// The address a PC-relative ARM (`ldr r0,[0x1b0]`, `vldr d0,[pc,#8]`) or AArch64
/// (`ldr x0,0x288`) load reads.
fn literal_word(insn: &Insn, arm: &dyn Fn(u64, &str) -> Option<u64>) -> Option<u64> {
    let m = insn.mnemonic.to_ascii_lowercase();
    if !(m.starts_with("ldr") || m.starts_with("vldr")) {
        return None;
    }
    let last = insn.operands.rsplit(',').next().map(str::trim)?;
    let a64 = last.strip_prefix("0x").and_then(|hex| u64::from_str_radix(hex, 16).ok());
    a64.or_else(|| arm(insn.addr, &insn.operands))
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
    let short_nop = m == "c.nop";
    is_padding_text(m, o, wide) || is_zero_fill_text(m, o) || is_ori_fill(m, o) || zero_udf || short_nop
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

/// True iff code other than `c`'s own branches to `c` as to a block of its
/// function: conditionally, by a jump that is no [`tail_jump`], or by an x86 `JMP`
/// to an address no function is aligned to. The jump over the fill `[end, c)` is
/// none.
fn entered(listing: &Listing, known: &BTreeSet<u64>, end: u64, c: u64, region: &BTreeSet<u64>) -> bool {
    let own = |from: u64| from >= c && region.contains(&from) && known.range((Excluded(c), Included(from))).next().is_none();
    listing.refs_to(c).iter().any(|r| {
        let Some(insn) = listing.instruction_at(r.from) else { return false };
        r.kind != RefKind::Call
            && insn.branches().contains(&c)
            && !(end..c).contains(&r.from)
            && !own(r.from)
            && (insn.fall_through.is_some()
                || (insn.mnemonic.as_str() == "JMP" && c % 16 != 0)
                || !tail_jump(listing, known, r.from))
    })
}

/// Whether the function that jumps at `at` has no stack frame there: the
/// straight-line code before the jump restores it, or runs from the function's
/// start without building one, or the function builds none before `at`. A MIPS jump
/// that has just loaded `t9` is a tail call too: position-independent code passes a
/// function its own address there, and the frame goes in the jump's delay slot.
fn tail_jump(listing: &Listing, known: &BTreeSet<u64>, at: u64) -> bool {
    let effect = |i: &Insn| frame_effect(i.mnemonic.as_str(), &i.operands);
    let mut cur = at;
    let mut called = false;
    for _ in 0..MAX_FRAME_SCAN {
        if known.contains(&cur) {
            return true;
        }
        let Some((before, insn)) = listing.instruction_entry_before(cur) else { break };
        if insn.fall_through != Some(cur) {
            break;
        }
        called |= insn.flow.is_call;
        if !called && insn.operands.starts_with("t9,") {
            return true;
        }
        match effect(insn) {
            Some(Frame::Restore) => return true,
            Some(Frame::Build) => return false,
            None => cur = before,
        }
    }
    let Some(&start) = known.range(..=at).next_back() else { return false };
    listing.instructions_in_range(start, Some(at)).all(|(_, i)| effect(i) != Some(Frame::Build))
}

/// True iff the first instruction of the straight-line x86 code from `c` to name a
/// register the System V calling conventions make a function save does not save it,
/// by a push or a store to the stack.
fn inherits_registers(listing: &Listing, c: u64, wide: bool) -> bool {
    const WIDE: [&str; 6] = ["RBX", "RBP", "R12", "R13", "R14", "R15"];
    const NARROW: [&str; 4] = ["EBX", "EBP", "ESI", "EDI"];
    let owned: &[&str] = if wide { &WIDE } else { &NARROW };
    let mut at = c;
    for _ in 0..MAX_FRAME_SCAN {
        let Some(insn) = listing.instruction_at(at) else { return false };
        if insn.operands.split(|ch: char| !ch.is_ascii_alphanumeric()).any(|t| owned.contains(&t)) {
            let to_stack = insn.operands.split(',').next().is_some_and(|d| d.contains("[RSP") || d.contains("[ESP"));
            return !(insn.mnemonic.as_str() == "PUSH" || (insn.mnemonic.as_str() == "MOV" && to_stack));
        }
        let Some(next) = insn.fall_through.filter(|_| !insn.flow.is_call) else { return false };
        at = next;
    }
    false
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
    let m = m.strip_prefix("c.").unwrap_or(&m).split('.').next().unwrap_or("");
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
        "add" | "adds" | "addi" | "addi16sp" | "addiu" | "daddiu" if sp_first => {
            Some(if negative { Frame::Build } else { Frame::Restore })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
