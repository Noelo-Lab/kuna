//! (kuna) `fdeinterior` — never start a function inside another function's
//! `.eh_frame` FDE (P1 code/data partition).
//!
//! kuna's function symbols carry no extent: a `FunctionSymbol` is an entry
//! address, so the commit boundary's "is this candidate already inside a known
//! function?" question has no answer and every discovery oracle is free to plant
//! a `sub_<addr>` in the middle of a body it cannot see. Three of them do it on
//! ordinary compiler output:
//!
//! * `eh_frame_full` promotes every `.gcc_except_table` **landing pad** to a
//!   top-level function. A landing pad is the block the unwinder jumps to
//!   mid-frame; it inherits the parent's live `rbp`, so on its own it decompiles
//!   with an uninitialised frame pointer and every local becomes a garbage
//!   dereference (`g++ -O0`, `probe_try_catch` at `[0x2acf, 0x2ba7)`: `sub_2b0b`,
//!   `sub_2b8a`).
//! * `aif`, the aggressive gap walk, starts a "function" at the first undecoded
//!   byte of a region the walk could not reach — which for an exception region is
//!   in the middle of an instruction (`sub_2b1a`, the second byte of a `je`).
//! * the prologue-pattern oracles match a 16-byte-aligned `push rbp; mov rbp,rsp`
//!   that happens to sit inside a larger body.
//!
//! `.eh_frame` supplies exactly the extent kuna lacks: every FDE records its
//! function's `pcBegin` and `pcRange`, and the FDE is per-function by
//! construction (one `.cfi_startproc`/`.cfi_endproc` pair). So a discovered entry
//! that falls **strictly inside** an FDE body is, on the unwinder's own
//! authority, not a function — it is a point inside one. That is IDA's model:
//! `get_func(0x2b0b).start_ea == 0x2acf`, the landing pad taken from the FDE.
//!
//! ## What makes a range eligible
//!
//! Not every FDE describes one function. The linker emits a SINGLE FDE covering
//! the whole PLT, and every stub inside it is a real function — suppressing
//! interiors there would delete every import. A range is therefore used only when
//! it is a single-function frame:
//!
//! 1. no already-named function start (`.symtab`/`.dynsym` FUNC + PLT stubs) lies
//!    strictly inside it,
//! 2. no other FDE's `pcBegin` lies strictly inside it, and
//! 3. it does not overlap a stub section (`.plt`, `.plt.sec`, `.plt.got`,
//!    `.iplt`, `.MIPS.stubs`).
//!
//! Guard 1 alone rejects the PLT on every binary measured; 2 and 3 are the cheap
//! belt-and-suspenders for a stripped image whose stubs carry no name.
//!
//! ## Scope
//!
//! Only ELF images with `.eh_frame` FDEs suppress interiors. This leaves out
//! essentially the whole bare-metal ARM Cortex-M population (3 of 98 decbench
//! images carry any FDE at all; the rest unwind through `.ARM.exidx`), so the
//! ARM entry-recall work this composes with (`cortexmvectors`, `ptrentry`,
//! `tailcallentry`) is structurally untouched. An entry AT an FDE `pcBegin` is
//! never suppressed, so the `.eh_frame` oracle's own product is preserved.
//! Separately, a sized ELF function on PPC32 can bound a PC read when
//! no frame covers it. This evidence never alters the entry inventory.

use object::read::{Object, ObjectSection};

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};

use super::{
    decode_eh_pointer_ordered, encoded_size, existing_function_addrs, parse_cie_fde_encoding, read_u32,
    read_u64, DW_EH_PE_ABSPTR,
};

/// Section names whose contents are linker-generated stubs sharing one FDE.
pub(crate) const STUB_SECTIONS: &[&str] = &[".plt", ".plt.sec", ".plt.got", ".iplt", ".MIPS.stubs", ".glink"];

/// (kuna) The FDE-interior entry-suppression pass (`fdeinterior`).
///
/// Runs at load like every other analysis pass and reports the eligible FDE
/// bodies in [`AnalysisOutput::fde_bodies`]; the **commit** applies them
/// ([`suppress_interior_entries`]).
pub struct FdeInteriorPass;

impl AnalysisPass for FdeInteriorPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "fdeinterior"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        use object::{Architecture, BinaryFormat, ObjectKind};
        let file = ctx.file;
        let ppc32 = file.format() == BinaryFormat::Elf
            && file.architecture() == Architecture::PowerPc
            && !file.is_64()
            && matches!(file.kind(), ObjectKind::Executable | ObjectKind::Dynamic);
        bodies(file, ctx.bytes, ppc32)
    }
}

/// Drop every discovered entry that falls strictly inside one of `bodies`.
///
/// Entries at a body's first address are kept (that address IS the function), so
/// this can only ever remove an entry no `.eh_frame` FDE endorses as a start.
/// With `bodies` empty (the gate off, a non-ELF image, or no `.eh_frame`) it is a
/// no-op.
pub fn suppress_interior_entries(entries: &mut Vec<u64>, bodies: &[(u64, u64)]) -> Vec<u64> {
    if bodies.is_empty() || entries.is_empty() {
        return Vec::new();
    }
    let mut dropped = Vec::new();
    entries.retain(|&vma| {
        if is_interior(bodies, vma) {
            dropped.push(vma);
            false
        } else {
            true
        }
    });
    dropped
}

/// Is `vma` strictly inside one of `bodies`? The ranges are sorted and disjoint
/// (an overlapping set is rejected wholesale by [`scan_fde_bodies`]), so only the
/// nearest range starting at or below `vma` can contain it.
pub fn is_interior(bodies: &[(u64, u64)], vma: u64) -> bool {
    let idx = bodies.partition_point(|&(start, _)| start <= vma);
    idx > 0 && {
        let (start, end) = bodies[idx - 1];
        start < vma && vma < end
    }
}

/// The `.eh_frame` FDE bodies that describe exactly one function — the ranges
/// whose interior may be used to reject a discovered entry.
pub fn eligible_fde_bodies(file: &object::File, bytes: &[u8]) -> Vec<(u64, u64)> {
    bodies(file, bytes, false).fde_bodies
}

fn bodies(file: &object::File, bytes: &[u8], ppc32: bool) -> AnalysisOutput {
    let mut out = AnalysisOutput::default();
    let frames = frame_ranges(file);
    let mut symbols = if ppc32 {
        pc_read_bodies(file, &frames)
    } else {
        Vec::new()
    };
    if frames.is_empty() && symbols.is_empty() {
        return out;
    }
    let named = existing_function_addrs(file, bytes);
    let stubs = stub_ranges(file);
    symbols.retain(|&(lo, hi)| {
        !contains_strictly(&named, lo, hi) && !stubs.iter().any(|&(start, end)| lo < end && start < hi)
    });
    let stub_starts = crate::loader::kuna_ppc32_imports::stub_starts(file);
    symbols.retain(|&(lo, hi)| stub_starts.binary_search(&lo).is_err() && !contains_strictly(&stub_starts, lo, hi));
    if !symbols.is_empty() {
        // Fast named queries can skip the discovery walk entirely.
        out.ppc32_pc_calls = check_callers(file, &mut symbols);
        out.ppc32_pc_bodies = symbols;
    }
    let all = disjoint(frames);
    let starts: Vec<u64> = all.iter().map(|&(start, _)| start).collect();
    out.fde_bodies = all
        .iter()
        .copied()
        .filter(|&(start, end)| {
            let contains_named = contains_strictly(&named, start, end);
            let contains_start = contains_strictly(&starts, start, end);
            let overlaps_stub = stubs.iter().any(|&(lo, hi)| start < hi && lo < end);
            let shared_stubs = stub_starts.binary_search(&start).is_ok();
            !contains_named && !contains_start && !overlaps_stub && !shared_stubs
        })
        .collect();
    out
}

/// ELF function sizes can bound a local PPC32 PC read where unwind
/// information is absent. They never suppress a discovered entry.
/// Reject overlapping ranges on both sides, including frames that
/// failed the single-function check and symbols of inconsistent size.
fn pc_read_bodies(file: &object::File, frames: &[(u64, u64)]) -> Vec<(u64, u64)> {
    use object::{ObjectSymbol, SectionKind, SymbolKind};
    let executable = u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR);
    let mut ranges = Vec::new();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        if sym.kind() != SymbolKind::Text || sym.is_undefined() {
            continue;
        }
        let start = sym.address();
        let end = start.saturating_add(sym.size());
        let valid = start < end
            && start & 3 == 0
            && end & 3 == 0
            && sym
                .section_index()
                .and_then(|i| file.section_by_index(i).ok())
                .is_some_and(|section| {
                    section.kind() == SectionKind::Text
                        && matches!(section.flags(), object::SectionFlags::Elf { sh_flags }
                        if sh_flags & executable == executable)
                        && start >= section.address()
                        && end - section.address() <= section.size()
                        && section
                            .data()
                            .is_ok_and(|data| end - section.address() <= data.len() as u64)
                });
        ranges.push((start, end, valid));
    }
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges.extend(frames.iter().map(|&(lo, hi)| (lo, hi, false)));
    ranges.sort_unstable();
    ranges.dedup();
    let mut bodies = Vec::new();
    let mut prev_end = 0;
    for (i, &(start, end, valid)) in ranges.iter().enumerate() {
        if valid
            && start >= prev_end
            && (i == 0 || ranges[i - 1].0 != start)
            && ranges.get(i + 1).is_none_or(|r| r.0 >= end)
            && !(start < file.entry() && file.entry() < end)
        {
            bodies.push((start, end));
        }
        prev_end = prev_end.max(end);
    }
    bodies
}

/// The loader executes PT_LOAD bytes, including code outside .text.
/// Only a local canonical branch with no other direct callers may
/// account for an anonymous target. A conflict rejects the extent.
fn check_callers(file: &object::File, symbols: &mut Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    use object::{ObjectSegment, SegmentFlags};
    let data = known_data(file);
    let mut calls = Vec::new();
    let mut code = Vec::new();
    for segment in file.segments() {
        if !matches!(segment.flags(), SegmentFlags::Elf { p_flags } if p_flags & object::elf::PF_X != 0) {
            continue;
        }
        let Ok(bytes) = segment.data() else {
            symbols.clear();
            return Vec::new();
        };
        let start = segment.address();
        code.push((start, start + bytes.len() as u64));
        let pad = (start.wrapping_neg() & 3) as usize;
        let Some(aligned) = bytes.get(pad..) else { continue };
        for (i, chunk) in aligned.chunks_exact(4).enumerate() {
            let raw = chunk.try_into().unwrap();
            let word = if file.is_little_endian() {
                u32::from_le_bytes(raw)
            } else {
                u32::from_be_bytes(raw)
            };
            let at = start + (pad + i * 4) as u64;
            let Some(dest) = linked_target(at, word) else { continue };
            if !is_interior(symbols, dest) {
                continue;
            }
            let n = data.partition_point(|&(lo, _)| lo <= at);
            if n != 0 && at + 4 <= data[n - 1].1 {
                continue;
            }
            calls.push((dest, at, word & 0xffff_0003 == 0x429f_0001));
        }
    }

    let mut sole = Vec::new();
    let mut conflicts = Vec::new();
    calls.sort_unstable();
    calls.dedup();
    for group in calls.chunk_by(|a, b| a.0 == b.0) {
        if let &[(dest, at, true)] = group {
            let owner = symbols.partition_point(|&(lo, _)| lo < dest) - 1;
            if at >= symbols[owner].0 && matches!(dest.wrapping_sub(at), 4 | 8 | 12 | 16) {
                sole.push((dest, at));
                continue;
            }
        }
        conflicts.push(group[0].0);
    }
    symbols.retain(|&(lo, hi)| !contains_strictly(&conflicts, lo, hi) && code.iter().any(|&(a, b)| a <= lo && hi <= b));
    sole
}

/// An executable segment can also contain read-only tables and strings.
/// Only exempt backed data, leaving gaps in the segment subject to the scan.
fn known_data(file: &object::File) -> Vec<(u64, u64)> {
    use object::{elf, ObjectSegment, ObjectSymbol, SectionKind, SymbolKind};
    let mut ranges: Vec<_> = file
        .symbols()
        .chain(file.dynamic_symbols())
        .filter_map(|sym| {
            if sym.kind() != SymbolKind::Data || !sym.is_definition() || sym.size() < 4 {
                return None;
            }
            let section = file.section_by_index(sym.section_index()?).ok()?;
            let end = sym.address().checked_add(sym.size())?;
            (section.kind() == object::SectionKind::Text
                && sym.address() >= section.address()
                && end - section.address() <= section.size())
            .then_some((sym.address(), end))
        })
        .collect();
    for section in file.sections() {
        if !matches!(section.kind(), SectionKind::ReadOnlyData | SectionKind::ReadOnlyString | SectionKind::Metadata)
            || !matches!(section.flags(), object::SectionFlags::Elf { sh_flags }
                if sh_flags & u64::from(elf::SHF_ALLOC | elf::SHF_WRITE | elf::SHF_EXECINSTR) == u64::from(elf::SHF_ALLOC))
        {
            continue;
        }
        let Some((offset, size)) = section.file_range() else { continue };
        let start = section.address();
        if size >= 4 && file.segments().any(|segment| {
            let (base, len) = segment.file_range();
            offset >= base && offset + size <= base + len && start == segment.address() + (offset - base)
        }) {
            ranges.push((start, start + size));
        }
    }
    ranges.sort_unstable();
    // A nested object's end must not hide a longer enclosing object.
    let mut high = 0;
    for (_, end) in &mut ranges {
        high = high.max(*end);
        *end = high;
    }
    ranges
}

/// Static target of a PPC32 I-form or B-form branch with LK set.
fn linked_target(at: u64, word: u32) -> Option<u64> {
    if word & 1 == 0 {
        return None;
    }
    let delta = match word >> 26 {
        18 => ((word & 0x03ff_fffc) << 6) as i32 >> 6,
        16 => (word & 0xfffc) as i16 as i32,
        _ => return None,
    };
    let base = if word & 2 == 0 { at as u32 } else { 0 };
    Some(base.wrapping_add_signed(delta).into())
}

/// Does the sorted `addrs` hold any value strictly between `start` and `end`?
fn contains_strictly(addrs: &[u64], start: u64, end: u64) -> bool {
    addrs.partition_point(|&a| a <= start) < addrs.partition_point(|&a| a < end)
}

/// `[address, address + size)` of every linker-stub section.
fn stub_ranges(file: &object::File) -> Vec<(u64, u64)> {
    file.sections()
        .filter(|s| s.name().map(|n| STUB_SECTIONS.contains(&n)).unwrap_or(false))
        .map(|s| (s.address(), s.address() + s.size()))
        .filter(|&(lo, hi)| hi > lo)
        .collect()
}

/// Every `.eh_frame` FDE's `[pcBegin, pcBegin + pcRange)`, sorted by start.
///
/// The record walk is [`super::scan_eh_frame_starts`]'s, extended by the one
/// field it skips: `pcRange` sits immediately after `pcBegin` in the same CIE
/// `R` encoding, but is a LENGTH — so it is decoded with the encoding's format
/// bits only, never its pc-relative application.
pub fn scan_fde_bodies(file: &object::File) -> Vec<(u64, u64)> {
    disjoint(frame_ranges(file))
}

fn frame_ranges(file: &object::File) -> Vec<(u64, u64)> {
    let ptr_size = if file.is_64() { 8 } else { 4 };
    let mut out: Vec<(u64, u64)> = Vec::new();
    if !matches!(file.format(), object::BinaryFormat::Elf) {
        return out;
    }
    let Some(sec) = file.section_by_name(".eh_frame") else {
        return out;
    };
    let sec_vma = sec.address();
    let Ok(data) = sec.data() else {
        return out;
    };
    if data.is_empty() {
        return out;
    }
    let le = file.is_little_endian();

    let mut cie_enc: Vec<(usize, u8)> = Vec::new();
    let mut o = 0usize;
    while o + 4 <= data.len() {
        let length = read_u32(&data[o..], le) as usize;
        if length == 0 {
            break;
        }
        if length == 0xffff_ffff {
            if o + 12 > data.len() {
                break;
            }
            let ext = read_u64(&data[o + 4..], le) as usize;
            o = match o.checked_add(12).and_then(|v| v.checked_add(ext)) {
                Some(v) => v,
                None => break,
            };
            continue;
        }
        let next = o + 4 + length;
        if next > data.len() || length < 4 {
            break;
        }
        let cie_id = read_u32(&data[o + 4..], le);
        if cie_id == 0 {
            let enc = parse_cie_fde_encoding(&data[o..next], ptr_size).unwrap_or(DW_EH_PE_ABSPTR);
            cie_enc.push((o, enc));
        } else {
            let cie_ptr_field = o + 4;
            if (cie_id as usize) <= cie_ptr_field {
                let cie_off = cie_ptr_field - cie_id as usize;
                if let Some(enc) = cie_enc
                    .iter()
                    .find(|&&(co, _)| co == cie_off)
                    .map(|&(_, e)| e)
                {
                    let pc_begin_off = o + 8;
                    let field_vma = sec_vma + pc_begin_off as u64;
                    let pc_begin = decode_eh_pointer_ordered(
                        enc,
                        field_vma,
                        sec_vma,
                        &data[..next],
                        pc_begin_off,
                        ptr_size,
                        le,
                    );
                    let range_off =
                        pc_begin_off + encoded_size(enc, ptr_size, &data[pc_begin_off..next]);
                    // Length field: the CIE's format, absolute application.
                    let pc_range = decode_eh_pointer_ordered(
                        enc & 0x0f,
                        0,
                        0,
                        &data[..next],
                        range_off,
                        ptr_size,
                        le,
                    );
                    if let (Some(begin), Some(range)) = (pc_begin, pc_range) {
                        if range > 0 {
                            if let Some(end) = begin.checked_add(range) {
                                out.push((begin, end));
                            }
                        }
                    }
                }
            }
        }
        o = next;
    }

    out
}

fn disjoint(mut out: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    // A `pcRange` read is only trusted when the record walk stayed self-consistent;
    // an out-of-order or overlapping set is dropped wholesale rather than guessed at.
    out.sort_unstable();
    out.dedup();
    if out.windows(2).any(|w| w[0].1 > w[1].0) {
        return Vec::new();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_branch_targets_use_signed_aligned_offsets() {
        assert_eq!(linked_target(0x1004, 0x429f_0009), Some(0x100c));
        assert_eq!(linked_target(0x1024, 0x4bff_ffe9), Some(0x100c));
        assert_eq!(linked_target(0x1024, 0x4182_ffe9), Some(0x100c));
        assert_eq!(linked_target(0x1024, 0x4800_100f), Some(0x100c));
        assert_eq!(linked_target(0x1024, 0x4182_100f), Some(0x100c));
        assert_eq!(linked_target(0x1024, 0x4e80_0021), None);
        assert_eq!(linked_target(0x1004, 0x429f_0008), None);
    }

    #[test]
    fn fixed_width_eh_pointers_follow_byte_order() {
        for little in [false, true] {
            for (format, width, signed) in [
                (2, 2, false),
                (3, 4, false),
                (4, 8, false),
                (10, 2, true),
                (11, 4, true),
                (12, 8, true),
                (0, 4, false),
                (0, 8, false),
            ] {
                let value = if signed { u64::MAX - 3 } else { 0x1234 };
                let bytes = if little {
                    value.to_le_bytes()[..width].to_vec()
                } else {
                    value.to_be_bytes()[8 - width..].to_vec()
                };
                let expected = 0x1000u64.wrapping_add(value);
                assert_eq!(
                    decode_eh_pointer_ordered(format | 0x10, 0x1000, 0, &bytes, 0, width, little),
                    Some(expected)
                );
                assert_eq!(
                    decode_eh_pointer_ordered(format, 0, 0, &bytes[..width - 1], 0, width, little),
                    None
                );
            }
            assert_eq!(
                decode_eh_pointer_ordered(1, 0, 0, &[0x81, 1], 0, 4, little),
                Some(129)
            );
            assert_eq!(
                decode_eh_pointer_ordered(9, 0, 0, &[0x7c], 0, 4, little),
                Some(u64::MAX - 3)
            );
        }
    }

    #[test]
    fn interior_is_strict() {
        let bodies = vec![(0x1000, 0x1100), (0x2000, 0x2010)];
        assert!(!is_interior(&bodies, 0x1000), "an FDE start is a function, not an interior");
        assert!(is_interior(&bodies, 0x1080));
        assert!(!is_interior(&bodies, 0x1100), "the open end belongs to the next function");
        assert!(!is_interior(&bodies, 0x1200));
        assert!(is_interior(&bodies, 0x2008));
    }

    #[test]
    fn suppress_keeps_starts_and_gaps() {
        let bodies = vec![(0x1000, 0x1100)];
        let mut entries = vec![0x1000, 0x1010, 0x10f0, 0x1100, 0x2000];
        let dropped = suppress_interior_entries(&mut entries, &bodies);
        assert_eq!(entries, vec![0x1000, 0x1100, 0x2000]);
        assert_eq!(dropped, vec![0x1010, 0x10f0]);
    }

    #[test]
    fn no_bodies_is_a_no_op() {
        let mut entries = vec![0x1010, 0x1020];
        let dropped = suppress_interior_entries(&mut entries, &[]);
        assert_eq!(entries, vec![0x1010, 0x1020]);
        assert!(dropped.is_empty());
    }
}
