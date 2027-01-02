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
use super::kuna_ppc64toc::Toc;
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
    reload_default: Option<u64>,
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

/// With the user's stability guarantee, match lbz, cmplwi, bgt,
/// [addis or nop], lbz. GCC may change the destination register or
/// schedule the high half of the table address before the second load.
/// Return the guard target so we can exclude a branch into the table.
fn byte_reload(pool: &PoolImage, guard: u64, cmp: u32, at: u64, load: u32) -> Option<u64> {
    let original = pool.word32_at(guard.checked_sub(4)?)? as u32;
    let base = ra(load);
    if original >> 26 != 34 || rt(original) != ra(cmp) || rt(original) == 2
        || base == 0 || base == rt(original) || original & 0x1f_ffff != load & 0x1f_ffff
        || cmp & 0x60_0000 != 0 || cmp & 0xffff > 255
    {
        return None;
    }
    let branch = pool.word32_at(guard + 4)? as u32;
    // The caller has already checked the branch and its condition field.
    if branch >> 26 != 16 { return None; }
    match at - guard {
        8 => {}
        12 => {
            let mid = pool.word32_at(guard + 8)? as u32;
            if mid != 0x6000_0000 && (mid >> 26 != 15 || ra(mid) != 2 || rt(mid) == base) { return None; }
        }
        _ => return None,
    }
    (guard + 4).checked_add_signed(branch as i16 as i64)
}

#[derive(Clone, Copy)]
enum Value {
    Other,
    Selector,
    Offset,
    High(u64),
    Base(Reference),
}

impl Dispatch {
    /// Match the register flow of lwax, add, mtctr, bctr. Either input of
    /// the indexed load can be the base, but the add must use it again.
    pub(super) fn at(jump: u64, pool: &PoolImage, toc: &Toc, seeds: &BTreeSet<u64>, stable_byte: bool) -> Option<Self> {
        let word = |back| pool.word32_at(jump.checked_sub(back)?).map(|w| w as u32);
        if word(0)? != 0x4e80_0420 { return None; }
        let (mtctr, add, lwax) = (word(4)?, word(8)?, word(12)?);
        if mtctr & 0xfc1f_ffff != 0x7c09_03a6 || add & 0xfc00_07ff != 0x7c00_0214
            || lwax & 0xfc00_07ff != 0x7c00_02aa || rt(mtctr) != rt(add) || ra(lwax) == 0
            || rt(lwax) == 2 || rt(add) == 2
        {
            return None;
        }
        let base = if ra(add) == rt(lwax) { rb(add) } else if rb(add) == rt(lwax) { ra(add) } else { return None };
        if base == rt(lwax) { return None; }
        let index = if ra(lwax) == base { rb(lwax) } else if rb(lwax) == base { ra(lwax) } else { return None };

        // The nearest unsigned immediate comparison and its branch. Only
        // instructions we can account for may intervene. Never replace r2.
        for back in (24..=60).step_by(4) {
            let cmp = word(back)?;
            if cmp >> 26 != 10 { continue; } // cmplwi / cmpldi
            let guard = jump - back;
            let mut first = guard;
            let mut count = (cmp & 0xffff) as usize + 1;
            let mut regs = [Value::Other; 32];
            regs[ra(cmp)] = Value::Selector;
            let mut checked = false;
            let mut inferred = false;
            let mut reload_default = None;
            for at in (first + 4..jump - 12).step_by(4) {
                let w = word(jump - at)?;
                let (s, a) = (rt(w), ra(w));
                let imm = w as i16 as i64;
                match w >> 26 {
                    // bgt crN,default. Its GT bit must belong to this compare.
                    16 if !checked && w & 0xff83_0003 == 0x4181_0000 && (cmp >> 23 & 7) == (w >> 18 & 7) => checked = true,
                    34 if stable_byte && checked && s != 2 && !seeds.contains(&guard) => {
                        reload_default = Some(byte_reload(pool, guard, cmp, at, w)?);
                        first = guard - 4;
                        regs[s] = Value::Selector;
                    }
                    15 if s != 2 && a == 2 => regs[s] = Value::High(toc.value.wrapping_add_signed(imm << 16)),
                    14 if s != 2 && a != 0 => {
                        let high = match regs[a] {
                            _ if a == 2 => toc.value,
                            Value::High(hi) => hi,
                            _ => return None,
                        };
                        regs[s] = Value::Base((at, high.wrapping_add_signed(imm), XrefKind::Data));
                    }
                    58 if s != 2 && a == 2 && w & 3 == 0 => {
                        regs[s] = Value::Base((at, toc.value.wrapping_add_signed(imm), XrefKind::Read));
                    }
                    31 if a != 2 && w & 0x7ff == 0x378 && s == rb(w) => regs[a] = regs[s], // mr
                    30 if a != 2 && matches!(regs[s], Value::Selector) => {
                        let bits = scaled_bits(w)?;
                        if count as u64 > 1 << bits { return None; }
                        if cmp & (1 << 21) == 0 && bits > 32 {
                            // Extend the straight-run check to the defining load.
                            if let Some((load, entries)) = selector_load(guard, ra(cmp), count, pool)
                                .filter(|_| !seeds.contains(&guard))
                            {
                                first = load;
                                count = entries;
                            } else {
                                // cmplwi does not check the high half. GCC uses
                                // sldi on an incoming unsigned int, extended by
                                // the ABI. Do not assume this of a working GPR.
                                if inferred || !(3..=10).contains(&ra(cmp)) { return None; }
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
                        regs[a] = Value::Offset;
                    }
                    _ if w == 0x6000_0000 => {} // nop
                    _ => return None,
                }
            }
            let Value::Base(source) = regs[base] else { return None };
            return (checked && matches!(regs[index], Value::Offset))
                .then_some(Self { jump, count, first, source, guard, inferred, reload_default });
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
        // Only a complete table can corroborate the reload's extent.
        if self.reload_default.is_some() && self.count > max_entries { return None; }
        let (_, addr, kind) = self.source;
        let table = if kind == XrefKind::Read { image.word(file, addr)? } else { addr };
        let end = table.checked_add(self.count as u64 * 4)?;
        if table % 4 != 0 || self.count < MIN_ENTRIES { return None; }
        if (self.inferred || self.reload_default.is_some()) && (!extent || self.jump.checked_add(4) != Some(table)) {
            return None;
        }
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
        if let Some(default) = self.reload_default {
            // Check the entire inline extent against the first case, allowing
            // up to three alignment nops. Never read past the user's ceiling.
            let start = *cases.iter().min()?;
            if start.checked_sub(end)? > 12 || default < start
                || !exec.iter().any(|&(lo, hi)| lo <= self.jump && self.jump < hi && default < hi)
                || (end..start).step_by(4).any(|at| pool.word32_at(at) != Some(0x6000_0000))
            {
                return None;
            }
        }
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

/// All section-based proofs used for an unnamed entry must describe
/// the loaded image. A stale record can also hide a bypass in .opd or
/// supply a table pointer that the loader never writes.
fn descriptor_layout(file: &object::File, relocs: &elfv1::WordRelocations) -> Option<()> {
    use object::elf;
    use object::read::elf::{ProgramHeader, SectionHeader};
    let object::File::Elf64(image) = file else { return None };
    let e = image.endian();
    let mapped = |start: u64, offset, size| {
        let end = start.checked_add(size)?;
        if kuna_dynrelocs::mapped_flags(file, start, end)? & elf::PF_R == 0 { return None; }
        let load = file.segments().find(|s| s.data_range(start, size).ok().flatten().is_some())?;
        (load.file_range().0.checked_add(start - load.address())? == offset).then_some(())
    };
    let opd = file.section_by_name(".opd")?;
    // An unresolved word is absent from the descriptor inventory.
    // It could name a second entry past the comparison.
    let end = opd.address().checked_add(opd.size())?;
    for (&at, &(width, value)) in relocs.slots.range(opd.address().saturating_sub(23)..end) {
        if at.checked_add(width)? > opd.address() && (at % 8 != 0 || width != 8 || value.is_none()) {
            return None;
        }
    }
    if !matches!(opd.flags(), object::SectionFlags::Elf { sh_flags } if sh_flags & u64::from(elf::SHF_ALLOC) != 0) {
        return None;
    }
    let mut segments = image.elf_program_headers().iter().filter(|p| p.p_type(e) == elf::PT_DYNAMIC);
    let dynamic = segments.next();
    let entries = kuna_dynrelocs::dynamic_entries(file);
    let tags = if let Some(segment) = dynamic {
        let size = segment.p_filesz(e);
        if segments.next().is_some() || size > segment.p_memsz(e) || size % 16 != 0 { return None; }
        mapped(segment.p_vaddr(e), segment.p_offset(e), size)?;
        &entries[..entries.iter().position(|&(t, _)| t == elf::DT_NULL)?]
    } else { &[] };
    let has = |tag| tags.iter().any(|&(t, _)| t == tag);
    let get = |tag| {
        let mut values = tags.iter().filter_map(|&(t, v)| (t == tag).then_some(v));
        let value = values.next()?;
        values.next().is_none().then_some(value)
    };
    if has(elf::DT_REL) || has(elf::DT_RELR) || has(elf::DT_ANDROID_RELR) { return None; }

    // Match the same sections as dynamic_relocations(), in address
    // order. With -z nocombreloc one array spans several sections.
    let mut sections = Vec::new();
    for s in image.elf_section_table().iter() {
        if s.sh_size(e) == 0 { continue; }
        // The walk also reads the call, instructions and case offsets
        // through sections. They must describe the same file bytes.
        if s.sh_flags(e) & u64::from(elf::SHF_ALLOC) != 0 && s.sh_type(e) != elf::SHT_NOBITS {
            mapped(s.sh_addr(e), s.sh_offset(e), s.sh_size(e))?;
        }
        if s.link(e) != image.elf_dynamic_symbol_table().section() { continue; }
        match s.sh_type(e) {
            elf::SHT_REL | elf::SHT_CREL => return None,
            elf::SHT_RELA => sections.push(s),
            _ => {}
        }
    }
    sections.sort_unstable_by_key(|s| s.sh_addr(e));
    let mut sections = sections.into_iter();
    let mut arrays = Vec::new();
    for (addr, len) in [(elf::DT_RELA, elf::DT_RELASZ), (elf::DT_JMPREL, elf::DT_PLTRELSZ)] {
        if !has(addr) && !has(len) { continue; }
        let (start, size) = (get(addr)?, get(len)?);
        if size == 0 { continue; }
        if addr == elf::DT_RELA {
            if get(elf::DT_RELAENT)? != 24 { return None; }
        } else if get(elf::DT_PLTREL)? != elf::DT_RELA as u64 { return None; }
        arrays.push((start, start.checked_add(size)?, addr));
    }
    arrays.sort_unstable();
    let mut previous = 0;
    for (mut at, end, tag) in arrays {
        if at < previous || at % 8 != 0 || elfv1::writes_into(relocs, at, end) { return None; }
        while at < end {
            let s = sections.next()?;
            if s.sh_addr(e) != at || s.sh_entsize(e) != 24 || s.sh_flags(e) & u64::from(elf::SHF_ALLOC) == 0 {
                return None;
            }
            let (rows, _) = s.rela(e, image.data()).ok()??;
            if tag == elf::DT_JMPREL && rows.iter().any(|r| r.r_type(e, false) == elf::R_PPC64_RELATIVE) {
                return None;
            }
            at = at.checked_add(s.sh_size(e))?;
        }
        if at != end { return None; }
        previous = end;
    }
    sections.next().is_none().then_some(())
}

/// Index possible writes once, on the first dispatch or mapped entry offset.
pub(super) struct Image {
    relocs: elfv1::WordRelocations,
    relro: Option<(u64, u64)>,
    descriptor_layout: std::cell::OnceCell<bool>,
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
        Some(Self { relocs, relro, descriptor_layout: Default::default() })
    }

    /// A shared object's descriptor must follow the code and the TOC
    /// when the image moves. Raw file words alone cannot establish this.
    pub(super) fn descriptor(&self, file: &object::File, toc: &Toc, entry: u64) -> bool {
        let Some(aliases) = toc.descriptors.get(&entry) else { return false };
        if !*self.descriptor_layout.get_or_init(|| descriptor_layout(file, &self.relocs).is_some()) { return false; }
        let valid = |slot, value| {
            (file.kind() == object::ObjectKind::Executable || self.relocs.slots.contains_key(&slot))
                && elfv1::relocated_word(&self.relocs, slot, value) == Some(value)
        };
        aliases.iter().all(|address| address.is_some_and(|at| valid(at, entry) && valid(at + 8, toc.value)))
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
}
