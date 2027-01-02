//! A PowerPC64 switch through the module's TOC. The ordinary switch
//! fold knows neither the value of r2 nor which bit of the packed
//! condition register a bgt tests. Match just the checked, signed
//! word-delta dispatch and give its targets to the ordinary walk.
//!
//! The walk can discover new edges into the dispatch or a foreign r2.
//! Keep the exact base reference we relied on. The completed walk must
//! still have that reference and a straight run through the guard to bctr.

use std::collections::BTreeSet;

use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol};

use super::kuna_poolref::PoolImage;
use super::kuna_switchtable::{delta_run, MIN_ENTRIES};
use super::xrefs::XrefKind;
use crate::loader::{elfv1, kuna_dynrelocs};

type Reference = (u64, u64, XrefKind);

pub(super) struct Dispatch {
    pub(super) jump: u64,
    pub(super) count: usize,
    pub(super) first: u64,
    pub(super) source: Reference,
    pub(super) guard: u64,
    pub(super) inferred: bool,
}

fn rt(w: u32) -> usize { (w >> 21 & 31) as usize }
fn ra(w: u32) -> usize { (w >> 16 & 31) as usize }
fn rb(w: u32) -> usize { (w >> 11 & 31) as usize }

/// A word compare can guard a wider shift when the selector came
/// from a zero-extending load. GCC may set the default result with
/// li between them. A second load, even at the same address, gives
/// no proof about the value checked by the compare.
fn selector_load(guard: u64, selector: usize, count: usize, pool: &PoolImage) -> Option<(u64, usize)> {
    let mut at = guard.checked_sub(4)?;
    let mut w = pool.word32_at(at)? as u32;
    if w >> 26 == 14 && ra(w) == 0 && rt(w) != selector && rt(w) != 2 {
        at = at.checked_sub(4)?;
        w = pool.word32_at(at)? as u32;
    }
    if rt(w) != selector || selector == 2 { return None; }
    match w >> 26 {
        32 => Some((at, count)), // lwz
        34 => Some((at, count.min(256))), // lbz
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Value {
    Other,
    Selector,
    // The source of a copy immediately before the compare. The original
    // can supply exactly the bits the copy kept.
    Original(u32),
    Offset { first: u64, count: usize, inferred: bool },
    High(u64),
    Base(Reference),
}

/// Instructions that change neither control flow nor CTR. Allow a
/// record-form XOR only after the guard has consumed the condition.
/// A store cannot change a protected table or its protected slot.
/// A load always kills its destination, even a reload of the same byte.
enum Effect {
    Preserve,
    Write(usize),
}

fn effect(w: u32, after_guard: bool) -> Option<Effect> {
    let dst = match w >> 26 {
        36 | 54 => return Some(Effect::Preserve), // stw, stfd
        62 if w & 3 == 0 => return Some(Effect::Preserve), // std
        62 if w & 3 == 1 && ra(w) != 0 => ra(w), // stdu
        24 if w == 0x6000_0000 => return Some(Effect::Preserve),
        14 | 15 | 32 | 34 | 40 | 42 => rt(w), // addi(s), lwz, lbz, lhz, lha
        58 if w & 3 == 0 => rt(w), // ld
        31 if after_guard && w & 0x7ff == 0x279 => ra(w), // xor.
        31 if w & 0x001f_ffff == 0x0008_02a6 => rt(w), // mflr
        31 if w & 0x7ff == 0x378 && rt(w) == rb(w) => ra(w), // mr
        _ => return None,
    };
    (dst != 2).then_some(Effect::Write(dst))
}

/// A checked copy and its source must agree on the entire index, even
/// for a value rejected by the default branch only because of high bits.
fn copied_selector(w: u32, cmp: u32) -> Option<(usize, u32)> {
    let (src, dst) = (rt(w), ra(w));
    if dst == 2 || dst != ra(cmp) || dst == src { return None; }
    let bits = if w & 0xfc00_f83f == 0x5400_003e { // clrlwi (rlwinm with sh=0, me=31)
        32 - (w >> 6 & 31)
    } else if w & 0xfc00_07ff == 0x7c00_0378 && src == rb(w) { // mr
        if cmp & (1 << 21) == 0 { 32 } else { 64 }
    } else { return None };
    Some((src, bits))
}

impl Dispatch {
    /// Match the register flow of lwax, add, mtctr, bctr. Either input of
    /// the indexed load can be the base, but the add must use it again.
    pub(super) fn at(jump: u64, pool: &PoolImage, toc: u64, seeds: &BTreeSet<u64>) -> Option<Self> {
        let word = |back| pool.word32_at(jump.checked_sub(back)?).map(|w| w as u32);
        if word(0)? != 0x4e80_0420 { return None; }
        // Walk back within the same 16-word window. After mtctr even its
        // source is dead. Before add, both the delta and the base are live.
        let mut distance = 0;
        let mut previous = |live: &[usize]| loop {
            distance += 4;
            if distance > 48 { return None; }
            let w = word(distance)?;
            match effect(w, true) {
                Some(Effect::Write(r)) if live.contains(&r) => return None,
                Some(_) => continue,
                None => return Some(w),
            }
        };
        let mtctr = previous(&[])?;
        if mtctr & 0xfc1f_ffff != 0x7c09_03a6 { return None; }
        let add = previous(&[rt(mtctr)])?;
        if add & 0xfc00_07ff != 0x7c00_0214 || rt(mtctr) != rt(add) { return None; }
        let lwax = previous(&[ra(add), rb(add)])?;
        if lwax & 0xfc00_07ff != 0x7c00_02aa || ra(lwax) == 0
            || rt(lwax) == 2 || rt(add) == 2
        {
            return None;
        }
        let base = if ra(add) == rt(lwax) { rb(add) } else if rb(add) == rt(lwax) { ra(add) } else { return None };
        if base == rt(lwax) { return None; }
        let index = if ra(lwax) == base { rb(lwax) } else if rb(lwax) == base { ra(lwax) } else { return None };

        // The nearest unsigned immediate comparison and its branch. Only
        // instructions we can account for may intervene. Never replace r2.
        for back in (distance + 12..=60).step_by(4) {
            let cmp = word(back)?;
            if cmp >> 26 != 10 { continue; } // cmplwi / cmpldi
            let guard = jump - back;
            let count = (cmp & 0xffff) as usize + 1;
            let mut regs = [Value::Other; 32];
            if let Some((src, bits)) = word(back + 4).and_then(|w| copied_selector(w, cmp)) {
                regs[src] = Value::Original(bits);
            }
            regs[ra(cmp)] = Value::Selector;
            let mut checked = false;
            for at in (guard + 4..jump - distance).step_by(4) {
                let w = word(jump - at)?;
                let (s, a) = (rt(w), ra(w));
                let imm = w as i16 as i64;
                match w >> 26 {
                    // bgt crN,default. Its GT bit must belong to this compare.
                    16 if !checked && w & 0xff83_0003 == 0x4181_0000 && (cmp >> 23 & 7) == (w >> 18 & 7) => checked = true,
                    15 if s != 2 && a == 2 => regs[s] = Value::High(toc.wrapping_add_signed(imm << 16)),
                    14 if s != 2 && a != 0 => {
                        let high = match regs[a] {
                            _ if a == 2 => toc,
                            Value::High(hi) => hi,
                            _ => { regs[s] = Value::Other; continue; }
                        };
                        regs[s] = Value::Base((at, high.wrapping_add_signed(imm), XrefKind::Data));
                    }
                    58 if s != 2 && a == 2 && w & 3 == 0 => {
                        regs[s] = Value::Base((at, toc.wrapping_add_signed(imm), XrefKind::Read));
                    }
                    31 if a != 2 && w & 0x7ff == 0x378 && s == rb(w) => regs[a] = regs[s], // mr
                    30 if a != 2 => {
                        let bits = scaled_bits(w)?;
                        // Carry the proof along with this particular scale. A
                        // dead scale cannot relax another one's entry checks.
                        let mut first = guard;
                        match regs[s] {
                            Value::Selector => {}
                            Value::Original(width) if width == 64 || bits == width => first = guard - 4,
                            _ => return None,
                        }
                        let mut inferred = false;
                        let mut count = count;
                        let wide = cmp & (1 << 21) == 0 && bits > 32;
                        if wide || count as u64 > 1 << bits {
                            // Extend the straight-run check to the defining load.
                            if let Some((load, entries)) = selector_load(guard, ra(cmp), count, pool)
                                .filter(|_| !seeds.contains(&guard))
                            {
                                first = load;
                                count = entries;
                            } else if wide {
                                // cmplwi does not check the high half. GCC uses
                                // sldi on an incoming unsigned int, extended by
                                // the ABI. Do not assume this of a working GPR.
                                if !(3..=10).contains(&ra(cmp)) { return None; }
                                inferred = true;
                                // Prefer the global entry even if a call has
                                // already named the ELFv2 local entry.
                                if let Some(entry) = guard.checked_sub(8).filter(|at| seeds.contains(at))
                                    .filter(|_| matches!(word(back + 8).map(|w| w >> 16), Some(0x3c4c | 0x3c40))
                                        && word(back + 4).map(|w| w >> 16) == Some(0x3842))
                                {
                                    first = entry;
                                } else if !seeds.contains(&guard) { return None; }
                            }
                        }
                        if count as u64 > 1 << bits { return None; }
                        regs[a] = Value::Offset { first, count, inferred };
                    }
                    _ if w == 0x6000_0000 => {} // nop
                    _ => match effect(w, checked)? {
                        Effect::Preserve => {}
                        Effect::Write(r) => regs[r] = Value::Other,
                    },
                }
            }
            let Value::Base(source) = regs[base] else { return None };
            let Value::Offset { first, count, inferred } = regs[index] else { return None };
            return checked.then_some(Self { jump, count, first, source, guard, inferred });
        }
        None
    }

    pub(super) fn cases(
        &self,
        file: &object::File,
        image: &Image,
        pool: &PoolImage,
        exec: &[(u64, u64)],
        max_entries: usize,
        extent: bool,
    ) -> Option<Vec<u64>> {
        let (_, addr, kind) = self.source;
        let table = if kind == XrefKind::Read { image.word(file, addr)? } else { addr };
        let end = table.checked_add(self.count as u64 * 4)?;
        if table % 4 != 0 || self.count < MIN_ENTRIES { return None; }
        // Only an assumed argument width needs an inline table and
        // the extent option.
        if self.inferred && (!extent || self.jump.checked_add(4) != Some(table)) { return None; }
        if !kuna_dynrelocs::protected(file, table, end, None)
            || elfv1::writes_into(&image.relocs, table, end)
        {
            return None;
        }
        let limit = self.count.min(max_entries);
        let mut cases = delta_run(table, table, self.jump, pool, exec, limit);
        if cases.len() != limit || cases.iter().any(|to| {
            to % 4 != 0 || (table..end).contains(to) || (self.first + 4..=self.jump).contains(to)
                || (self.inferred && *to == self.first)
        }) { return None; }
        // A one-word ceiling still needs a valid first target. Keep the
        // stated count, but do not walk a run below the reader's minimum.
        if cases.len() < MIN_ENTRIES { cases.clear(); }
        Some(cases)
    }
}

/// Number of low selector bits retained by sldi rD,rS,2 or rldic rD,rS,2,mb.
fn scaled_bits(w: u32) -> Option<u32> {
    if w & 0xffff == 0x1764 { return Some(62); }
    let mb = (w >> 6 & 31) | (w & 32);
    (w & 0xf81f == 0x1008 && mb < 62).then(|| 62 - mb)
}

/// A local entry can bypass the defining load even without a visible
/// call. Unlike folding a function into its global entry, ruling out
/// the proof must not depend on symbol sizes or competing names.
pub(super) fn local_entries(file: &object::File) -> BTreeSet<u64> {
    file.symbols().chain(file.dynamic_symbols()).filter_map(|sym| {
        if sym.kind() != object::SymbolKind::Text || sym.is_undefined() { return None; }
        let object::SymbolFlags::Elf { st_other, .. } = sym.flags() else { return None };
        sym.address().checked_add(super::kuna_ppclocalentry::local_entry_offset(st_other)?)
    }).collect()
}

/// Index possible writes once, on the first dispatch or mapped entry offset.
pub(super) struct Image {
    relocs: elfv1::WordRelocations,
    relro: Option<(u64, u64)>,
}

impl Image {
    pub(super) fn new(file: &object::File) -> Option<Self> {
        let object::File::Elf64(elf) = file else { return None };
        if !kuna_dynrelocs::unread_tables(file).is_empty() { return None; }
        let mut relocs = elfv1::word_relocations(file, 0, u64::MAX);
        if relocs.has_copy { return None; }
        let (packed, unread) = kuna_dynrelocs::elf_relr_slots(file, 8);
        if unread.is_some() { return None; }
        for slot in packed {
            // A packed rebase cannot supply a signed delta. Decline a
            // pointer with such a write too, including overlapping writes.
            relocs.slots.entry(slot).and_modify(|r| *r = (r.0.max(8), None)).or_insert((8, None));
        }
        // The TOC proof can begin far outside the dispatch. Both passes
        // read file instructions, so neither can vouch for relocated code.
        for segment in file.segments() {
            let object::SegmentFlags::Elf { p_flags } = segment.flags() else { return None };
            let start = segment.address();
            if p_flags & object::elf::PF_X != 0 && elfv1::writes_into(&relocs, start, start.checked_add(segment.size())?) {
                return None;
            }
        }
        // On PPC64 a 64 KiB page is possible when all LOAD addresses
        // agree with their file offsets modulo 64 KiB. Count only whole
        // RELRO pages even if a 4 KiB loader would protect more.
        let large = file.segments().all(|s| (s.address() ^ s.file_range().0) & 0xffff == 0);
        let mask = if large { 0xffff } else { 0xfff };
        let relro = kuna_dynrelocs::relro_range(elf.data()).map(|(lo, hi)| (lo, hi & !mask));
        Some(Self { relocs, relro })
    }

    fn word(&self, file: &object::File, at: u64) -> Option<u64> {
        if at % 8 != 0 || !kuna_dynrelocs::protected_slot(file, at, self.relro) { return None; }
        // A file value alone in a shared object will not move with
        // the image. Require a relocation at this exact word.
        if file.kind() == object::ObjectKind::Dynamic && !self.relocs.slots.contains_key(&at) { return None; }
        let section = [".got", ".toc"].iter().filter_map(|s| file.section_by_name(s))
            .find(|s| at >= s.address() && at - s.address() < s.size())?;
        let bytes = section.data_range(at, 8).ok()??;
        let stored = if file.is_little_endian() { u64::from_le_bytes(bytes.try_into().ok()?) }
            else { u64::from_be_bytes(bytes.try_into().ok()?) };
        elfv1::relocated_word(&self.relocs, at, stored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_selector_cannot_reach_case_256() {
        for (load, entries) in [(0x8923_0000u32, 256), (0x8123_0000, 257)] { // lbz or lwz r9,0(r3)
            let bytes = load.to_be_bytes();
            let pool = PoolImage::from_ranges(vec![(0, 4, &bytes)], 8, false).unwrap();
            assert_eq!(selector_load(4, 9, 257, &pool), Some((0, entries)));
            assert_eq!(selector_load(4, 9, 6, &pool), Some((0, 6)));
        }
    }

    #[test]
    fn bound_each_scale_from_the_load_that_feeds_it() {
        for load in [0x8923_0000u32, 0x8123_0000] { // lbz or lwz r9,0(r3)
            for dead in [0x7925_1764, 0x6000_0000] { // sldi r5,r9,2 or nop
                let words = [
                    load, 0x2809_0100, 0x4181_0028, dead, 0xe942_8008,
                    0x7923_15a8, // rldic r3,r9,2,54 takes only eight bits
                    0x7d2a_1aaa, 0x7d29_5214, 0x7d29_03a6, 0x4e80_0420,
                ];
                let bytes: Vec<_> = words.into_iter().flat_map(u32::to_be_bytes).collect();
                let pool = PoolImage::from_ranges(vec![(0, bytes.len() as u64, &bytes)], 8, false).unwrap();
                let site = Dispatch::at(36, &pool, 0x9f00, &BTreeSet::new());
                if load >> 26 == 34 {
                    let site = site.unwrap();
                    assert_eq!((site.first, site.count, site.inferred), (0, 256, false));
                    assert!(Dispatch::at(36, &pool, 0x9f00, &BTreeSet::from([4])).is_none());
                } else {
                    assert!(site.is_none());
                }
            }
        }
    }
}
