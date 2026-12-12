//! How aligned the stack pointer is at entry, and where a frame realigns it.
//!
//! Upstream gave the stack-pointer input a non-zero mask with its low byte
//! clear, so any rounding of a stack address to 256 bytes or less folded into
//! a frame offset. That is false for a buffer rounded up inside the frame by a
//! runtime size, `(sp - n + 0x3f) & -0x40`, while the stack pointer keeps its
//! own value. The input now has the alignment the call guarantees
//! ([`entry_alignment`]), and a rounding of a stack address folds by
//! [`fold_frame_and`]: exactly where the ABI fixes the bits (x86's
//! [`entry_push`]), as upstream did in a function that realigns its frame
//! ([`record`], [`frame_realigned`]) or for an over-aligned object at a
//! constant offset, and not at all for a runtime-sized buffer. The x86
//! residue holds only where a call enters the function ([`call_entered`]).
//! The realigned reading keeps loads and stores consistent but gives a false
//! constant to the difference of the entry and the realigned stack pointer
//! (`rbp - rsp`), so a function that computes it keeps the mask.

use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::types::{int4, uintb};

use crate::context::{OpId, VarnodeId};
use crate::kuna_fasthash::FxHashSet;
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;

/// The low bits a realigned frame may assume clear in the stack-pointer input.
const FRAME_ALIGN_BITS: uintb = 0xff;

/// The alignment of the stack pointer at entry: the ABI's where the stack slots
/// misstate it ([`abi_stack_align`]), else the widest stack-slot alignment of
/// the default model's inputs (8 on x86-64, 4 on i386 and SuperH, 1 on AVR,
/// none on 6502), then never more than 8 or twice the pointer width.
pub(crate) fn entry_alignment(data: &Funcdata, size: int4) -> uintb {
    let arch = data.get_arch();
    let align = if arch.stack_abi_align != 0 {
        arch.stack_abi_align.min(16)
    } else {
        match (arch.default_fp(), arch.manage().get_stack_space()) {
            (Some(model), Some(stack)) => model.input_opt().map_or(1, |input| {
                input
                    .get_entry()
                    .iter()
                    .filter(|e| Rc::ptr_eq(e.get_space(), stack))
                    .map(|e| e.get_align().max(1) as uintb)
                    .max()
                    .unwrap_or(1)
            }),
            _ => 1,
        }
        .min(8)
        .min(2 * size.max(1) as uintb)
    };
    if align.is_power_of_two() { align } else { 1 << align.ilog2() }
}

/// The stack alignment an ABI keeps at every entry where its 4-byte stack slots
/// misstate it, or 0 to take the slots: 16 on AArch64, PowerPC, RISC-V,
/// LoongArch and 64-bit MIPS, 8 on ARM, 32-bit MIPS and SPARC, whose compilers
/// keep that alignment at every call; 2 on the 68000, whose slots say 4 while
/// its stack is word-aligned.
pub(crate) fn abi_stack_align(archid: &str) -> uintb {
    let mut parts = archid.split(':');
    match (parts.next().unwrap_or(""), parts.nth(1).unwrap_or("")) {
        ("AARCH64" | "PowerPC" | "RISCV" | "Loongarch", _) | ("MIPS", "64") => 16,
        ("ARM" | "MIPS" | "sparc", _) => 8,
        ("68000", _) => 2,
        _ => 0,
    }
}

/// The bytes a call pushes on a target whose ABI keeps the stack pointer
/// 16-aligned at every call ([`CALL_ALIGN`]), so the entry stack pointer plus
/// this is a multiple of 16: 8 on x86-64 (SysV and Win64), 4 on i386 under
/// gcc's model (the Linux psABI since gcc 4.5), 0 elsewhere, such as i386
/// Windows code, whose stack is only 4-aligned, and Go code, whose internal
/// ABI keeps it only pointer-aligned, where [`entry_alignment`] says all that
/// is known.
pub(crate) fn entry_push(archid: &str, lang: crate::kuna_sourcelang::SourceLang) -> uintb {
    if lang.is_go() {
        0
    } else if archid.starts_with("x86:LE:64:") {
        8
    } else if archid == "x86:LE:32:default:gcc" {
        4
    } else {
        0
    }
}

/// The alignment of the stack pointer at a call where [`entry_push`] is not 0.
const CALL_ALIGN: uintb = 16;

/// What the stack pointer's entry value is known to be, as `(A, push)`: a
/// multiple of `A` less `push`. Where [`entry_push`] is 0 that is the entry
/// alignment. On x86 a call enters with `(16, push)`; a block only a jump
/// enters ([`call_entered`]) has the stack of the body around it, which keeps
/// it 16-aligned at its calls, `(16, 0)`, as upstream read it.
fn residue(data: &Funcdata, size: int4) -> (uintb, uintb) {
    let push = data.get_arch().stack_entry_push;
    if push == 0 {
        (entry_alignment(data, size), 0)
    } else if call_entered(data) {
        (CALL_ALIGN, push)
    } else {
        (CALL_ALIGN, 0)
    }
}

/// How far below a multiple of 16 the function's IR reads its entry stack
/// pointer: the `push` of [`residue`] in a function whose frame is not
/// realigned ([`frame_realigned`]), else 0. Every other reading the IR makes
/// holds at a multiple of 256.
pub(crate) fn assumed_entry_push(data: &Funcdata) -> uintb {
    let push = data.get_arch().stack_entry_push;
    if push == 0 || frame_realigned(data) || !call_entered(data) {
        0
    } else {
        push
    }
}

/// The alignment the stack-pointer input's non-zero mask states: the entry
/// alignment, or the body's 16 in an x86 block no call enters ([`residue`]).
pub(crate) fn input_alignment(data: &Funcdata, size: int4) -> uintb {
    match residue(data, size) {
        (align, 0) if data.get_arch().stack_entry_push != 0 => align,
        _ => entry_alignment(data, size),
    }
}

/// Does a call enter the function, leaving the stack as [`entry_push`] says?
/// It does when a direct call in the image's code targets it. Inside a
/// function where the unwind table states the frame address as the stack
/// pointer plus an offset ([`StatedStack`]), the table decides: the stack is
/// a call's where that offset is `push` modulo 16, as after a shrink-wrapped
/// entry's early exit, and the body's at any other offset, as where a body
/// pushes stack arguments or opens a second frame. Elsewhere, and where the
/// table states the frame register or an expression, it does when a symbol
/// of the image's own table
/// starts it, other than the `f.cold` part gcc's hot part jumps into, or it
/// starts by opening a frame ([`opens_frame`]), as a function a tail call or a
/// pointer enters does, and its entry lies inside no other function the symbol
/// table sizes. A block only a jump enters (glibc's lock slow paths, a label
/// given to `--define-function`) has the stack its body keeps, which is
/// 16-aligned at the body's calls, not at its entry. So does one whose stack
/// pointer takes the frame register's entry value ([`inherits_frame`]): it
/// runs in a frame it did not open, whatever reaches it. An image that states
/// neither symbols nor code ranges (an XML test image) says nothing else, and
/// its functions read as called.
fn call_entered(data: &Funcdata) -> bool {
    if data.kuna_frame_inherited {
        return false;
    }
    if let Some(entered) = data.kuna_call_entered.get() {
        return entered;
    }
    let arch = data.get_arch();
    let facts = arch.kuna_call_entries.get_or_init(|| CallEntries::read(arch));
    let entry = data.get_address().get_offset();
    let entered = (facts.symbols.is_empty() && facts.calls.is_none())
        || facts.calls.as_ref().is_some_and(|calls| calls.binary_search(&entry).is_ok())
        || match arch.kuna_stated_stack.as_ref().and_then(|stated| stated(entry)) {
            Some(off) => off.rem_euclid(CALL_ALIGN as i64) == arch.stack_entry_push as i64,
            None => (facts.symbols.binary_search(&entry).is_ok() || opens_frame(data)) && !facts.inside(entry),
        };
    data.kuna_call_entered.set(Some(entered));
    entered
}

/// Does the function's first instruction (after an `endbr`) save a register
/// for a frame: `push rbp; mov rbp,rsp`, or on x86-64 two pushes of registers
/// the callee saves? Only an entry does that, a shrink-wrapped one included,
/// so nothing is pushed below the stack a call left. On i386 a register push
/// is as likely an argument, so only the frame pointer counts.
fn opens_frame(data: &Funcdata) -> bool {
    let arch = data.get_arch();
    let Some(loader) = arch.loader.as_ref() else {
        return false;
    };
    let mut buf = [0u8; 8];
    let Ok(mut image) = loader.try_borrow_mut() else {
        return false;
    };
    if image.load_fill(&mut buf, data.get_address()).is_err() {
        return false;
    }
    drop(image);
    let code = match buf {
        [0xf3, 0x0f, 0x1e, 0xfa | 0xfb, ..] => &buf[4..],
        _ => &buf[..],
    };
    if arch.stack_entry_push != 8 {
        return matches!(code, [0x55, 0x89, 0xe5, ..] | [0x55, 0x8b, 0xec, ..]);
    }
    // One push of rbx, rbp or r12-r15, and its length.
    let saved = |b: &[u8]| match b {
        [0x53 | 0x55, ..] => Some(1),
        [0x41, 0x54..=0x57, ..] => Some(2),
        _ => None,
    };
    matches!(code, [0x55, 0x48, 0x89, 0xe5, ..] | [0x55, 0x48, 0x8b, 0xec, ..])
        || saved(code).is_some_and(|n| saved(&code[n..]).is_some())
}

/// The offset `off` where an image's unwind table states, at an address
/// strictly inside a function it describes, that the canonical frame address
/// (the stack pointer before the call) is the stack pointer plus `off`;
/// `None` where it states nothing so.
pub type StatedStack = Rc<dyn Fn(u64) -> Option<i64>>;

/// The entries an image says a call reaches ([`call_entered`]), read once.
#[derive(Debug, Default)]
pub struct CallEntries {
    /// The starts of the image's own symbols in the code space, without gcc's
    /// `f.cold` parts, sorted.
    symbols: Vec<u64>,
    /// The targets inside the code ranges of the direct calls (`E8 rel32`) in
    /// them, sorted; `None` without code ranges.
    calls: Option<Vec<u64>>,
    /// Each sized function symbol's start and the furthest end of it and those
    /// before it, sorted by start.
    extents: Vec<(u64, u64)>,
}

/// The bytes [`CallEntries::read`] scans at a time.
const SCAN_CHUNK: u64 = 1 << 20;

impl CallEntries {
    fn read(arch: &crate::context::ArchContext) -> CallEntries {
        let (Some(loader), Some(code)) = (arch.loader.as_ref(), arch.manage().get_default_code_space().cloned()) else {
            return CallEntries::default();
        };
        // An image busy elsewhere states nothing, and every function reads as
        // called.
        let Ok(image) = loader.try_borrow() else {
            return CallEntries::default();
        };
        let mut symbols = Vec::new();
        image.open_symbols();
        let mut rec = kuna_sleigh::loadimage::LoadImageFunc::default();
        while image.get_next_symbol(&mut rec) {
            let cold = rec.name.ends_with(b".cold") || rec.name.windows(6).any(|w| w == b".cold.");
            if !cold && rec.address.get_space().is_some_and(|s| Rc::ptr_eq(s, &code)) {
                symbols.push(rec.address.get_offset());
            }
        }
        image.close_symbols();
        drop(image);
        symbols.sort_unstable();
        symbols.dedup();
        let ranges: &[(u64, u64)] = &arch.litpool_const;
        let calls = if ranges.is_empty() {
            None
        } else {
            match direct_calls(loader, &code, ranges) {
                Some(calls) => Some(calls),
                None => return CallEntries::default(),
            }
        };
        CallEntries { symbols, calls, extents: extents(&arch.func_sizes) }
    }

    /// Does `entry` lie inside a sized function symbol that starts before it?
    fn inside(&self, entry: u64) -> bool {
        let before = self.extents.partition_point(|&(start, _)| start < entry);
        before > 0 && self.extents[before - 1].1 > entry
    }
}

/// Each `(start, size)` of `sizes` (sorted by start) as its start and the
/// furthest end of it and those before it.
fn extents(sizes: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut furthest = 0;
    sizes
        .iter()
        .map(|&(start, size)| {
            furthest = start.saturating_add(size).max(furthest);
            (start, furthest)
        })
        .collect()
}

/// The targets inside `ranges` (sorted, inclusive) of the `E8 rel32` calls the
/// bytes of `ranges` hold, sorted, or `None` if the image is busy. A stray
/// `E8` inside another instruction names a target in the code only by chance.
fn direct_calls(
    loader: &Rc<std::cell::RefCell<Box<dyn kuna_sleigh::loadimage::LoadImage>>>,
    code: &Rc<kuna_base::space::AddrSpace>,
    ranges: &[(u64, u64)],
) -> Option<Vec<u64>> {
    let full = calc_mask(code.get_addr_size() as int4);
    let inside = |t: u64| {
        let i = ranges.partition_point(|&(lo, _)| lo <= t);
        i > 0 && ranges[i - 1].1 >= t
    };
    let mut out = Vec::new();
    for &(lo, hi) in ranges {
        let mut at = lo;
        while at <= hi {
            let scan = (hi - at).saturating_add(1).min(SCAN_CHUNK);
            let read = (hi - at).saturating_add(1).min(scan + 4) as usize;
            let mut buf = vec![0u8; read];
            let Ok(mut image) = loader.try_borrow_mut() else {
                return None;
            };
            if image.load_fill(&mut buf, &Address::new(Rc::clone(code), at)).is_err() {
                break;
            }
            drop(image);
            for i in 0..(scan as usize).min(read.saturating_sub(4)) {
                if buf[i] != 0xe8 {
                    continue;
                }
                let rel = i32::from_le_bytes([buf[i + 1], buf[i + 2], buf[i + 3], buf[i + 4]]) as i64 as u64;
                let target = at.wrapping_add(i as u64 + 5).wrapping_add(rel) & full;
                if inside(target) {
                    out.push(target);
                }
            }
            match at.checked_add(scan) {
                Some(next) => at = next,
                None => break,
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

/// How an `INT_AND` that rounds a stack address down folds, from
/// [`fold_frame_and`].
pub(crate) enum FrameAnd {
    /// The rounded value is not the stack-pointer input plus an offset.
    NotFrame,
    /// It is the stack-pointer input plus this offset.
    Fold(uintb),
    /// The rounding depends on bits of the entry stack pointer nothing fixes.
    Keep,
}

/// Fold `(value + c) & mask` where `value` is the stack-pointer input `sp`, or
/// a sum of `sp` and terms the mask keeps whole, or (`whole_term`) where a value
/// the mask keeps whole is added besides, as in `sp - n`, an `n` rounded to
/// the alignment. An AND that realigns the frame ([`record`]) reads `sp` as
/// 256-aligned, as upstream did. A rounding the ABI fixes ([`entry_alignment`],
/// or 16 with [`entry_push`]) folds exactly. Any other rounding of a constant
/// offset places an over-aligned object inside the bytes reserved for it, and
/// folds as upstream did, so the object is a frame variable of its own size
/// wherever the entry stack pointer lies. A runtime-sized one keeps its mask.
pub(crate) fn fold_frame_and(
    data: &Funcdata, value: VarnodeId, c: uintb, mask: uintb, andop: OpId, whole_term: bool,
) -> FrameAnd {
    let is_sp = |vn: VarnodeId| data.vbank().get(vn).is_some_and(|v| v.is_input() && v.is_spacebase());
    let (base, constant) = if is_sp(value) {
        (value, !whole_term)
    } else {
        let mut terms = Vec::new();
        if !sum_terms(data, value, &mut terms) {
            return FrameAnd::NotFrame;
        }
        let whole = |vn: VarnodeId| data.vbank().get(vn).is_some_and(|v| v.get_nz_mask() & mask == v.get_nz_mask());
        let mut sps = terms.iter().filter(|&&t| is_sp(t));
        let (Some(&sp), None) = (sps.next(), sps.next()) else {
            return FrameAnd::NotFrame;
        };
        if !terms.iter().all(|&t| t == sp || whole(t)) {
            return FrameAnd::NotFrame;
        }
        (sp, false)
    };
    let size = data.vbank().get(base).map_or(0, |v| v.get_size());
    let full = calc_mask(size);
    let align = (!mask & full).wrapping_add(1);
    if !align.is_power_of_two() {
        return FrameAnd::Keep;
    }
    let (known, push) = residue(data, size);
    if recorded(data, andop) && data.kuna_frame_bases_subtracted {
        return FrameAnd::Keep;
    }
    if frame_realigned(data) || (constant && align > known && align <= MAX_OBJECT_ALIGN) {
        if align > FRAME_ALIGN_BITS + 1 {
            return FrameAnd::Keep;
        }
        FrameAnd::Fold(c & mask)
    } else if align <= known {
        // sp = -push modulo `align`.
        FrameAnd::Fold((c.wrapping_sub(push) & mask).wrapping_add(push) & full)
    } else {
        FrameAnd::Keep
    }
}

/// The widest alignment [`fold_frame_and`] takes for an object at a constant
/// frame offset; clearing a stack address's low byte sets a byte register.
const MAX_OBJECT_ALIGN: uintb = 128;

/// The pad `-(sp + c) & (A - 1)` that rounds a frame address up to `A`, with
/// `vn` the address's negation and `low` the mask, where the ABI fixes those
/// bits: `A` no wider than the entry alignment, and on x86 `sp` as a call
/// leaves it ([`residue`]). Wider pads, the low bits of the address itself (an
/// alignment test, `x - (x & 0x3f)`, MIPS `swl`/`swr` byte lanes), an x86
/// block no call is known to enter and a frame the function realigns keep
/// their masks, as upstream left them, since nothing fixes those bits.
pub(crate) fn frame_pad(data: &Funcdata, vn: VarnodeId, low: uintb) -> Option<uintb> {
    let align = low.checked_add(1).filter(|a| a.is_power_of_two() && *a > 1)?;
    let (coef, c) = linear_in_sp(data, vn, 8)?;
    if coef > 0 || frame_realigned(data) {
        return None;
    }
    let size = data.vbank().get(vn)?.get_size();
    let (known, push) = residue(data, size);
    if align > known || (push == 0 && data.get_arch().stack_entry_push != 0) {
        return None;
    }
    // vn = c - sp, and sp = -push modulo `known`.
    Some(c.wrapping_add(push) & low)
}

/// `vn` as `coef * sp + c` with `coef` 1 or -1 and `sp` the stack-pointer
/// input, through copies, low parts, constant offsets and negation.
fn linear_in_sp(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<(i8, uintb)> {
    let v = data.vbank().get(vn)?;
    if v.is_input() && v.is_spacebase() {
        return Some((1, 0));
    }
    if depth == 0 {
        return None;
    }
    let op = data.obank().get(v.get_def()?)?;
    let konst = |slot: int4| {
        op.get_in(slot).and_then(|k| data.vbank().get(k)).filter(|k| k.is_constant()).map(|k| k.get_offset())
    };
    let full = calc_mask(v.get_size());
    let neg = |(coef, c): (i8, uintb)| (-coef, c.wrapping_neg() & full);
    match op.code() {
        OpCode::CPUI_COPY => linear_in_sp(data, op.get_in(0)?, depth - 1),
        // The low bytes keep the residue.
        OpCode::CPUI_SUBPIECE if konst(1) == Some(0) => {
            linear_in_sp(data, op.get_in(0)?, depth - 1).map(|(coef, c)| (coef, c & full))
        }
        OpCode::CPUI_INT_2COMP => linear_in_sp(data, op.get_in(0)?, depth - 1).map(neg),
        OpCode::CPUI_INT_MULT if konst(1) == Some(full) => linear_in_sp(data, op.get_in(0)?, depth - 1).map(neg),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
            let (k, x) = match (konst(0), konst(1)) {
                (_, Some(k)) => (k, op.get_in(0)?),
                (Some(k), None) if op.code() == OpCode::CPUI_INT_ADD => (k, op.get_in(1)?),
                _ => return None,
            };
            let (coef, c) = linear_in_sp(data, x, depth - 1)?;
            let k = if op.code() == OpCode::CPUI_INT_SUB { k.wrapping_neg() } else { k };
            Some((coef, c.wrapping_add(k) & full))
        }
        _ => None,
    }
}

/// The most terms [`sum_terms`] splits a sum into.
const MAX_TERMS: usize = 8;

/// Split `vn` into the terms of its `INT_ADD`s, at most [`MAX_TERMS`]; false
/// when there are more.
fn sum_terms(data: &Funcdata, vn: VarnodeId, terms: &mut Vec<VarnodeId>) -> bool {
    let def = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d));
    match def.filter(|op| op.code() == OpCode::CPUI_INT_ADD).and_then(|op| Some((op.get_in(0)?, op.get_in(1)?))) {
        Some((a, b)) => sum_terms(data, a, terms) && sum_terms(data, b, terms),
        None => {
            terms.push(vn);
            terms.len() <= MAX_TERMS
        }
    }
}

/// Does `INT_AND` `andop` with `mask` leave `vn` whole, reading the
/// stack-pointer input as [`and_operand_nz_mask`] does?
pub(crate) fn kept_whole(data: &Funcdata, vn: VarnodeId, mask: uintb, andop: OpId) -> bool {
    let m = and_operand_nz_mask(data, vn, andop);
    m & mask == m
}

/// The register x86 code addresses a realigned frame through while the stack
/// pointer keeps its own value (MSVC's `lea rbp,[rsp+0x40]; and rbp,-0x20`), or
/// `""` where a frame realigns only through the stack pointer.
pub(crate) fn frame_register(archid: &str) -> &'static str {
    let mut parts = archid.split(':');
    match (parts.next().unwrap_or(""), parts.nth(1).unwrap_or("")) {
        ("x86", "64") => "RBP",
        ("x86", "32") => "EBP",
        _ => "",
    }
}

/// The non-zero mask of `vn` as an operand of the `INT_AND` `andop`: the
/// stack-pointer input counts as 256-aligned when `andop` realigns the frame.
pub(crate) fn and_operand_nz_mask(data: &Funcdata, vn: VarnodeId, andop: OpId) -> uintb {
    let Some(v) = data.vbank().get(vn) else {
        return 0;
    };
    let nzm = v.get_nz_mask();
    if v.is_input() && v.is_spacebase() && realigns_frame(data, andop) {
        nzm & !FRAME_ALIGN_BITS
    } else {
        nzm
    }
}

/// Did [`record`] find that the instruction of `andop` realigns the frame?
fn realigns_frame(data: &Funcdata, andop: OpId) -> bool {
    recorded(data, andop) && !data.kuna_frame_bases_subtracted
}

/// Does the function realign its frame ([`record`]) without subtracting one
/// stack pointer from the other? Its frame is then measured from the
/// realigned pointer, and the stack-pointer input reads as 256-aligned
/// throughout, as upstream read it, so every rounding agrees with the
/// realignment's.
pub(crate) fn frame_realigned(data: &Funcdata) -> bool {
    !data.kuna_frame_realigns.is_empty() && !data.kuna_frame_bases_subtracted
}

/// Did [`record`] find `andop`'s instruction among the frame's realignments,
/// whether or not they keep their masks?
fn recorded(data: &Funcdata, andop: OpId) -> bool {
    data.obank()
        .get(andop)
        .is_some_and(|op| data.kuna_frame_realigns.contains(op.get_addr()))
}

/// The most copies and constant offsets [`record`] follows from an AND's result.
const MAX_FORWARD: usize = 16;

/// Right after the first heritage pass, while every register write is still
/// its own Varnode, record the instructions whose `INT_AND` realigns the frame:
/// its result becomes the stack pointer, directly (`and rsp,-0x40`, ARM's
/// `bfc sp,#0,#6`) or through copies and constant offsets (Thumb-2's
/// `mov r4,sp; bfc r4,#0,#6; mov sp,r4`, clang-cl's `mov edi,esp;
/// and edi,-16; mov esp,edi`), or on x86 the frame pointer
/// ([`frame_register`]), through which MSVC addresses an over-aligned frame.
/// Later passes see the copy propagated away, so this is decided once. A
/// function that subtracts one stack pointer from the other
/// ([`subtracts_bases`]) keeps their masks. On x86 it also records whether
/// the function restores a frame it did not open ([`inherits_frame`]).
pub(crate) fn record(data: &mut Funcdata) {
    if data.get_heritage_pass() != 1 {
        return;
    }
    let found = realigning_ands(data);
    data.kuna_frame_bases_subtracted = !found.is_empty() && subtracts_bases(data, &found);
    data.kuna_frame_realigns = found;
    data.kuna_frame_inherited = data.get_arch().stack_entry_push != 0 && inherits_frame(data);
}

/// Does the stack pointer take the frame register's entry value, through
/// copies and constant offsets (`leave`, `lea rsp,[rbp-0x20]`)? Code that
/// does runs inside a frame it did not open.
fn inherits_frame(data: &Funcdata) -> bool {
    let arch = data.get_arch();
    let Some(base) = arch.manage().get_stack_space().and_then(|stack| stack.get_spacebase(0).ok()) else {
        return false;
    };
    let Some(sp_space) = base.space else {
        return false;
    };
    let sp = (Address::new(sp_space, base.offset), base.size as int4);
    let Some(fp) = frame_storage(data) else {
        return false;
    };
    let at = |vn: VarnodeId| data.vbank().get(vn).map(|v| (v.get_addr().clone(), v.get_size()));
    data.obank().iter_alive().any(|id| {
        let Some(op) = data.obank().get(id) else { return false };
        if op.get_out().and_then(at).as_ref() != Some(&sp) {
            return false;
        }
        let mut src = offset_source(data, id);
        for _ in 0..MAX_FORWARD {
            let Some(vn) = src else { return false };
            let Some(v) = data.vbank().get(vn) else { return false };
            if v.is_input() {
                return at(vn).as_ref() == Some(&fp);
            }
            src = v.get_def().and_then(|d| offset_source(data, d));
        }
        false
    })
}

/// The value `op` copies or offsets by a constant, if that is all it does.
fn offset_source(data: &Funcdata, op: OpId) -> Option<VarnodeId> {
    let op = data.obank().get(op)?;
    match op.code() {
        OpCode::CPUI_COPY => op.get_in(0),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB if constant(data, op.get_in(1)) => op.get_in(0),
        OpCode::CPUI_INT_ADD if constant(data, op.get_in(0)) => op.get_in(1),
        _ => None,
    }
}

/// The storage of the frame register ([`frame_register`]), if any.
fn frame_storage(data: &Funcdata) -> Option<(Address, int4)> {
    let name = Some(data.get_arch().stack_frame_register).filter(|name| !name.is_empty())?;
    let reg = data.get_arch().manage().register_lookup()?.probe_register(name)?;
    Some((Address::new(reg.space?, reg.offset), reg.size as int4))
}

/// The stack-pointer input, its storage, and the frame register's, if any.
struct Bases {
    sp_in: VarnodeId,
    sp: (Address, int4),
    fp: Option<(Address, int4)>,
}

impl Bases {
    fn new(data: &Funcdata) -> Option<Bases> {
        let stack = data.get_arch().manage().get_stack_space().cloned()?;
        let sp_in = data.find_spacebase_input(&stack)?;
        let v = data.vbank().get(sp_in)?;
        let sp = (v.get_addr().clone(), v.get_size());
        Some(Bases { sp_in, sp, fp: frame_storage(data) })
    }

    /// Is `vn` held in the stack-pointer or the frame register?
    fn holds(&self, data: &Funcdata, vn: VarnodeId) -> bool {
        data.vbank().get(vn).is_some_and(|v| {
            let at = (v.get_addr().clone(), v.get_size());
            at == self.sp || self.fp.as_ref().is_some_and(|fp| at == *fp)
        })
    }
}

fn realigning_ands(data: &Funcdata) -> Vec<Address> {
    let Some(bases) = Bases::new(data) else {
        return Vec::new();
    };
    let mut found: Vec<Address> = data
        .obank()
        .iter_alive()
        .filter_map(|id| {
            let op = data.obank().get(id)?;
            if op.code() != OpCode::CPUI_INT_AND {
                return None;
            }
            if reaches_frame_base(data, op.get_out()?, &bases) {
                return Some(vec![op.get_addr().clone()]);
            }
            drops_low_bits(data, id, &bases).map(|drop| vec![op.get_addr().clone(), drop])
        })
        .flatten()
        .collect();
    found.sort();
    found.dedup();
    found
}

/// The instruction that takes the low bits the `INT_AND` `and` keeps of the
/// stack pointer or the frame register off it, through constant offsets and
/// negations, when the result becomes the stack pointer or the frame register.
/// PowerPC realigns a frame that way, with no AND into the stack pointer:
/// `clrlwi r0,r1,26; subfic r0,r0,-0xc0; stwux r1,r1,r0`, whose `clrlwi`
/// rotates `r1` by 0 and masks it with a mask computed from its fields.
fn drops_low_bits(data: &Funcdata, and: OpId, bases: &Bases) -> Option<Address> {
    let op = data.obank().get(and)?;
    let (a, b) = (op.get_in(0)?, op.get_in(1)?);
    let (base, low) = match (known(data, a, MAX_KNOWN), known(data, b, MAX_KNOWN)) {
        (None, Some(low)) => (a, low),
        (Some(low), None) => (b, low),
        _ => return None,
    };
    if low < 7 || !low.wrapping_add(1).is_power_of_two() || !bases.holds(data, unrotated(data, base)) {
        return None;
    }
    let mut work = vec![op.get_out()?];
    let mut seen = FxHashSet::default();
    while let Some(vn) = work.pop() {
        let Some(v) = data.vbank().get(vn) else { continue };
        for d in v.descend_iter() {
            let Some(next) = data.obank().get(d) else { continue };
            let Some(out) = next.get_out() else { continue };
            let other = match (next.get_in(0), next.get_in(1)) {
                (Some(a), Some(b)) if a == vn => Some(b),
                (Some(a), Some(_)) => Some(a),
                _ => None,
            };
            let offset = match next.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_INT_2COMP => true,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                    let Some(other) = other else { continue };
                    if !constant(data, Some(other)) {
                        if bases.holds(data, other) && reaches_frame_base(data, out, bases) {
                            return Some(next.get_addr().clone());
                        }
                        continue;
                    }
                    true
                }
                _ => false,
            };
            if offset && seen.len() < MAX_FORWARD && seen.insert(out) {
                work.push(out);
            }
        }
    }
    None
}

/// Does `out` reach the stack-pointer or the frame register through copies and
/// constant offsets?
fn reaches_frame_base(data: &Funcdata, out: VarnodeId, bases: &Bases) -> bool {
    let mut work = vec![out];
    let mut seen = FxHashSet::default();
    seen.insert(out);
    while let Some(vn) = work.pop() {
        if bases.holds(data, vn) {
            return true;
        }
        let Some(v) = data.vbank().get(vn) else { continue };
        for d in v.descend_iter() {
            let Some(op) = data.obank().get(d) else { continue };
            let offset = match op.code() {
                OpCode::CPUI_COPY => true,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
                    op.get_in(0) == Some(vn) && constant(data, op.get_in(1))
                }
                _ => false,
            };
            if let Some(next) = op.get_out().filter(|_| offset) {
                if seen.len() < MAX_FORWARD && seen.insert(next) {
                    work.push(next);
                }
            }
        }
    }
    false
}

/// The most definitions [`known`] follows back from a value.
const MAX_KNOWN: u32 = 4;

/// The value of `vn` when it is a constant, or copies or shifts constants, as
/// the first heritage pass still leaves an instruction's computed fields.
fn known(data: &Funcdata, vn: VarnodeId, depth: u32) -> Option<uintb> {
    let v = data.vbank().get(vn)?;
    if v.is_constant() {
        return Some(v.get_offset());
    }
    let op = data.obank().get(v.get_def()?).filter(|_| depth > 0)?;
    let operand = |i| known(data, op.get_in(i)?, depth - 1);
    let value = match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT => operand(0)?,
        OpCode::CPUI_INT_RIGHT => operand(1).filter(|&n| n < 64).map_or(Some(0), |n| Some(operand(0)? >> n))?,
        OpCode::CPUI_INT_LEFT => operand(1).filter(|&n| n < 64).map_or(Some(0), |n| Some(operand(0)? << n))?,
        OpCode::CPUI_INT_SUB => operand(0)?.wrapping_sub(operand(1)?),
        _ => return None,
    };
    Some(value & calc_mask(v.get_size()))
}

/// The value `vn` rotates by 0 (PowerPC's `(r1 << 0) | (r1 >> 32)`), or `vn`.
fn unrotated(data: &Funcdata, vn: VarnodeId) -> VarnodeId {
    let shifted = |side: Option<VarnodeId>, code: OpCode| {
        let op = data.obank().get(data.vbank().get(side?)?.get_def()?)?;
        (op.code() == code).then(|| (op.get_in(0), op.get_in(1)))
    };
    let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
        return vn;
    };
    if op.code() != OpCode::CPUI_INT_OR {
        return vn;
    }
    for (left, right) in [(op.get_in(0), op.get_in(1)), (op.get_in(1), op.get_in(0))] {
        if let (Some((Some(x), Some(by))), Some((Some(y), _))) =
            (shifted(left, OpCode::CPUI_INT_LEFT), shifted(right, OpCode::CPUI_INT_RIGHT))
        {
            if x == y && known(data, by, MAX_KNOWN) == Some(0) {
                return x;
            }
        }
    }
    vn
}

fn constant(data: &Funcdata, vn: Option<VarnodeId>) -> bool {
    vn.and_then(|vn| data.vbank().get(vn)).is_some_and(|v| v.is_constant())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Entry,
    Realigned,
}

/// The most definitions [`side`] follows back from a value.
const MAX_BACK: u32 = 32;

/// Does an `INT_SUB` take the stack pointer the function entered with and the
/// one a recorded AND realigned, each as the value of the stack-pointer or the
/// frame register (`push rbp; mov rbp,rsp; and rsp,-32; ...; mov rax,rbp;
/// sub rax,rsp`)? Their real difference depends on the entry pointer's low
/// bits, which the realigned reading takes as clear. A difference of two
/// addresses inside the frames, such as `(char *)&arg - local`, prints as one
/// and stays as upstream read it.
fn subtracts_bases(data: &Funcdata, realigns: &[Address]) -> bool {
    let Some(bases) = Bases::new(data) else {
        return false;
    };
    let based = |vn: Option<VarnodeId>| -> Option<Side> {
        let vn = vn?;
        copies(data, vn).iter().any(|&c| bases.holds(data, c)).then_some(())?;
        side(data, vn, bases.sp_in, realigns, MAX_BACK)
    };
    data.obank().iter_alive().any(|id| {
        data.obank().get(id).is_some_and(|op| {
            op.code() == OpCode::CPUI_INT_SUB
                && matches!(
                    (based(op.get_in(0)), based(op.get_in(1))),
                    (Some(Side::Entry), Some(Side::Realigned)) | (Some(Side::Realigned), Some(Side::Entry))
                )
        })
    })
}

/// `vn` and the values it copies, back to the first that is not a copy.
fn copies(data: &Funcdata, mut vn: VarnodeId) -> Vec<VarnodeId> {
    let mut chain = vec![vn];
    while let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) {
        match op.get_in(0) {
            Some(src) if op.code() == OpCode::CPUI_COPY && !chain.contains(&src) => {
                chain.push(src);
                vn = src;
            }
            _ => break,
        }
    }
    chain
}

/// Which stack pointer `vn` is offset from by copies, constant offsets and the
/// stack effect of calls: the entry input `sp_in`, or a recorded realignment.
fn side(data: &Funcdata, vn: VarnodeId, sp_in: VarnodeId, realigns: &[Address], depth: u32) -> Option<Side> {
    if vn == sp_in {
        return Some(Side::Entry);
    }
    if depth == 0 {
        return None;
    }
    let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    match op.code() {
        OpCode::CPUI_INT_AND | OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB if realigns.contains(op.get_addr()) => {
            Some(Side::Realigned)
        }
        OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => side(data, op.get_in(0)?, sp_in, realigns, depth - 1),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB if constant(data, op.get_in(1)) => {
            side(data, op.get_in(0)?, sp_in, realigns, depth - 1)
        }
        OpCode::CPUI_INT_ADD if constant(data, op.get_in(0)) => side(data, op.get_in(1)?, sp_in, realigns, depth - 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_a_sized_symbol_is_strictly_inside() {
        let facts = CallEntries {
            extents: extents(&[(0x100, 0x100), (0x120, 0x10), (0x230, 0x40)]),
            ..CallEntries::default()
        };
        assert!(!facts.inside(0x100));
        assert!(facts.inside(0x110));
        assert!(facts.inside(0x140));
        assert!(!facts.inside(0x200));
        assert!(!facts.inside(0x210));
        assert!(!facts.inside(0x230));
        assert!(facts.inside(0x26f));
        assert!(!facts.inside(0x270));
        assert!(!CallEntries::default().inside(0x110));
    }
}
