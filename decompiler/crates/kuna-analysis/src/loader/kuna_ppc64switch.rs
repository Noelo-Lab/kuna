//! Shared evidence for PowerPC64 jump-table pointers. A rebase
//! identifies a load-relative word, but only protection, placement and
//! the consumer's own dispatch checks make it a switch base.

use object::read::elf::{ProgramHeader, SectionHeader};
use object::{elf, Object, ObjectSection, ObjectSegment};

use super::{elfv1, kuna_dynrelocs};

/// Index the possible writes once per walk.
pub(crate) struct Image {
    pub(crate) relocs: elfv1::WordRelocations,
    relro: Option<(u64, u64)>,
    mask: u64,
    toc: Option<u64>,
}

impl Image {
    pub(crate) fn new(file: &object::File) -> Option<Self> {
        let object::File::Elf64(elf) = file else { return None };
        if !kuna_dynrelocs::unread_tables(file).is_empty() { return None; }
        let mut relocs = elfv1::word_relocations(file, 0, u64::MAX);
        if relocs.has_copy { return None; }
        let (packed, unread) = kuna_dynrelocs::elf_relr_slots(file, 8);
        if unread.is_some() { return None; }
        // On PPC64 a 64 KiB page is possible when all LOAD addresses
        // agree with their file offsets modulo 64 KiB. Count only whole
        // RELRO pages even if a 4 KiB loader would protect more.
        let large = file.segments().all(|s| (s.address() ^ s.file_range().0) & 0xffff == 0);
        let mask = if large { 0xffff } else { 0xfff };
        let relro = kuna_dynrelocs::relro_range(elf.data()).map(|(lo, hi)| (lo, hi & !mask));
        // Never discard an uncertain write. It can veto a switch even
        // when we cannot use it to establish a pointer.
        let verified = verify_tables(file, mask, &mut relocs, &packed).is_some();
        for slot in packed {
            // At zero load bias a packed rebase preserves the file
            // word. A second write makes the result ambiguous.
            let value = if verified { stored_word(file, slot) } else { None };
            relocs.slots.entry(slot).and_modify(|r| *r = (r.0.max(8), None)).or_insert((8, value));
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
        let toc = if verified { switch_toc(file, &relocs, mask) } else { None };
        Some(Self { relocs, relro, mask, toc })
    }

    pub(crate) fn word(&self, file: &object::File, at: u64) -> Option<u64> {
        let section = [".got", ".toc"].iter().filter_map(|s| file.section_by_name(s))
            .find(|s| at >= s.address() && at - s.address() < s.size())?;
        self.word_in(file, &section, at)
    }

    fn word_in<'a>(&self, file: &'a object::File, section: &impl ObjectSection<'a>, at: u64) -> Option<u64> {
        self.toc?;
        if at % 8 != 0 || !kuna_dynrelocs::protected_slot(file, at, self.relro)
            || !unique_pages(file, at, at.checked_add(8)?, self.mask)
        {
            return None;
        }
        if file.kind() == object::ObjectKind::Dynamic && !self.relocs.slots.contains_key(&at) { return None; }
        let bytes = section.data_range(at, 8).ok()??;
        let stored = stored_word(file, at)?;
        if decode(file, bytes)? != stored { return None; }
        elfv1::relocated_word(&self.relocs, at, stored)
    }
}

fn decode(file: &object::File, raw: &[u8]) -> Option<u64> {
    let bytes = raw.try_into().ok()?;
    Some(if file.is_little_endian() { u64::from_le_bytes(bytes) } else { u64::from_be_bytes(bytes) })
}

fn stored_word(file: &object::File, at: u64) -> Option<u64> {
    let bytes = file.segments().find_map(|s| s.data_range(at, 8).ok().flatten())?;
    decode(file, bytes)
}

/// Under ELFv1 the descriptor must establish r2 at runtime too. A
/// plausible link-time TOC word alone will not move with a shared image.
fn switch_toc(file: &object::File, relocs: &elfv1::WordRelocations, mask: u64) -> Option<u64> {
    let toc = super::kuna_ppc64_stubs::single_toc(file)?;
    for d in elfv1::Descriptors::read_every(file, &[]).0 {
        if d.toc.is_some_and(|v| v != toc) { return None; }
        for (at, value) in [(d.address, d.entry), (d.address.checked_add(8)?, toc)] {
            if !unique_pages(file, at, at.checked_add(8)?, mask) { return None; }
            if file.kind() == object::ObjectKind::Dynamic && !relocs.slots.contains_key(&at) { return None; }
            if elfv1::relocated_word(relocs, at, stored_word(file, at)?)? != value { return None; }
        }
    }
    Some(toc)
}

fn unique_pages(file: &object::File, start: u64, end: u64, mask: u64) -> bool {
    let mut pages = file.segments().filter(|s| s.size() != 0 && (s.address() & !mask) < end
        && s.address().saturating_add(s.size()) > (start & !mask));
    pages.next().is_some() && pages.next().is_none()
}

fn mapped(file: &object::File, start: u64, offset: u64, size: u64, mask: u64) -> bool {
    let Some(end) = start.checked_add(size) else { return false };
    unique_pages(file, start, end, mask)
        && kuna_dynrelocs::mapped_flags(file, start, end).is_some_and(|flags| flags & elf::PF_R != 0)
        && file.segments().any(|s| {
            s.data_range(start, size).ok().flatten().is_some()
                && start.checked_sub(s.address()).and_then(|d| s.file_range().0.checked_add(d)) == Some(offset)
        })
}

/// Match the inventory to the arrays the runtime linker actually
/// reads. Adjacent sections may describe one runtime RELA array.
fn verify_tables(
    file: &object::File, mask: u64, relocs: &mut elfv1::WordRelocations, packed: &[u64],
) -> Option<()> {
    use object::read::elf::Rela;
    let object::File::Elf64(elf) = file else { return None };
    // A loader write can change a later record, including one in a
    // different array. Check packed writes before merging the two sets.
    let stable = |writes: &elfv1::WordRelocations, start, end| {
        !elfv1::writes_into(writes, start, end)
            && !packed.iter().any(|&at| at < end && at.saturating_add(8) > start)
    };
    let e = elf.endian();
    let mut segments = elf.elf_program_headers().iter().filter(|p| p.p_type(e) == elf::PT_DYNAMIC);
    let segment = segments.next()?;
    let size = segment.p_filesz(e);
    if segments.next().is_some() || size > segment.p_memsz(e) || size % 16 != 0
        || !stable(relocs, segment.p_vaddr(e), segment.p_vaddr(e).checked_add(size)?)
        || !mapped(file, segment.p_vaddr(e), segment.p_offset(e), size, mask)
    {
        return None;
    }
    let entries = kuna_dynrelocs::dynamic_entries(file);
    let tags = &entries[..entries.iter().position(|&(tag, _)| tag == elf::DT_NULL)?];
    let get = |tag| {
        let mut found = tags.iter().filter(|&&(k, _)| k == tag);
        let value = found.next()?.1;
        found.next().is_none().then_some(value)
    };
    let has = |tag| tags.iter().any(|&(k, _)| k == tag);
    if has(elf::DT_REL) || has(elf::DT_ANDROID_RELR) { return None; }
    let sections = elf.elf_section_table();
    let dynsym = sections.iter().position(|s| s.sh_type(e) == elf::SHT_DYNSYM);
    let mut active = std::collections::BTreeSet::new();
    for (addr, size) in [(elf::DT_RELA, elf::DT_RELASZ), (elf::DT_JMPREL, elf::DT_PLTRELSZ)] {
        if !has(addr) && !has(size) { continue; }
        let start = get(addr)?;
        let len = get(size)?;
        if len == 0 { continue; }
        if start % 8 != 0 || len % 24 != 0 { return None; }
        if addr == elf::DT_RELA {
            if get(elf::DT_RELAENT)? != 24 { return None; }
        } else if get(elf::DT_PLTREL)? != elf::DT_RELA as u64 { return None; }
        let end = start.checked_add(len)?;
        if !stable(relocs, start, end) { return None; }
        let mut spans = Vec::new();
        for s in sections.iter().filter(|s| {
            s.sh_type(e) == elf::SHT_RELA && s.sh_size(e) != 0 && s.sh_flags(e) & u64::from(elf::SHF_ALLOC) != 0
        }) {
            let lo = s.sh_addr(e);
            let hi = lo.checked_add(s.sh_size(e))?;
            if lo >= end || hi <= start { continue; }
            if s.sh_entsize(e) != 24
                || s.sh_link(e) as usize != dynsym? || lo % 8 != 0
                || !mapped(file, lo, s.sh_offset(e), s.sh_size(e), mask)
            {
                return None;
            }
            let (rows, _) = s.rela(e, elf.data()).ok()??;
            let a = lo.max(start) - lo;
            let b = hi.min(end) - lo;
            if a % 24 != 0 || b % 24 != 0 { return None; }
            spans.push((lo + a, lo + b));
            if addr == elf::DT_RELA {
                for r in rows.get((a / 24) as usize..(b / 24) as usize)? {
                    if r.r_type(e, false) == elf::R_PPC64_RELATIVE && r.r_sym(e, false) == 0 {
                        active.insert(r.r_offset(e));
                    }
                }
            }
        }
        spans.sort_unstable();
        let mut at = start;
        for (lo, hi) in spans {
            if lo != at { return None; }
            at = hi;
        }
        if at != end { return None; }
    }
    for (at, (_, value)) in &mut relocs.slots {
        if value.is_some() && !active.contains(at) { *value = None; }
    }
    if packed.is_empty() && !has(elf::DT_RELR) && !has(elf::DT_RELRSZ) { return Some(()); }
    let mut tables = sections.iter().filter(|s| matches!(s.sh_type(e), elf::SHT_RELR | elf::SHT_ANDROID_RELR));
    let t = tables.next()?;
    let start = get(elf::DT_RELR)?;
    let size = get(elf::DT_RELRSZ)?;
    if tables.next().is_some() || t.sh_type(e) != elf::SHT_RELR
        || t.sh_addr(e) != start || t.sh_size(e) != size || t.sh_entsize(e) != 8
        || t.sh_flags(e) & u64::from(elf::SHF_ALLOC) == 0
        || get(elf::DT_RELRENT)? != 8 || size % 8 != 0 || start % 8 != 0
        || !stable(relocs, start, start.checked_add(size)?)
        || !mapped(file, start, t.sh_offset(e), size, mask)
    {
        return None;
    }
    let bytes = t.data(e, elf.data()).ok()?;
    let mut cursor: Option<u64> = None;
    for raw in bytes.chunks_exact(8) {
        let entry = decode(file, raw)?;
        cursor = Some(if entry & 1 == 0 {
            if entry % 8 != 0 { return None; }
            entry.checked_add(8)?
        } else {
            cursor?.checked_add(63 * 8)?
        });
    }
    Some(())
}

/// Keep candidate inline bases following executable bytes. The lifter
/// checks the actual dispatch after byte overlays. Ordinary reads of the
/// slot still return its original contents.
pub(crate) fn inline_bases(file: &object::File) -> Vec<(u64, i16, u64)> {
    let Some(image) = Image::new(file) else { return Vec::new() };
    let Some(toc) = image.toc else { return Vec::new() };
    let mut bases = Vec::new();
    for name in [".got", ".toc"] {
        let Some(s) = file.section_by_name(name) else { continue };
        let begin = s.address().max(toc.saturating_sub(32768));
        let end = s.address().saturating_add(s.size()).min(toc.saturating_add(32768));
        for slot in (begin..end).step_by(8) {
            let Some(table) = image.word_in(file, &s, slot) else { continue };
            let Some(jump) = table.checked_sub(4) else { continue };
            if table % 4 == 0 && file.segments().any(|s| {
                matches!(s.flags(), object::SegmentFlags::Elf { p_flags } if p_flags & elf::PF_X != 0)
                    && s.data_range(jump, 4).ok().flatten().is_some()
            }) {
                bases.push((slot, slot.wrapping_sub(toc) as i16, table));
            }
        }
    }
    bases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_words_need_an_unambiguous_mapping() {
        let mut bytes = include_bytes!("../../tests/fixtures/toc_switch_ppc64_small.so").to_vec();
        let toc = |data: &[u8]| {
            let file = object::File::parse(data).unwrap();
            let relocs = elfv1::word_relocations(&file, 0, u64::MAX);
            switch_toc(&file, &relocs, 0xfff)
        };
        assert_eq!(toc(&bytes), Some(0x9f00));
        // A second LOAD maps the descriptor page from a different
        // file page. Test the descriptor separately from GOT protection.
        for (at, word) in [
            (0xe8, 1u32), (0xec, 6), (0xf4, 0x1100), (0xfc, 0x1100), (0x104, 0x1100),
            (0x10c, 0x30), (0x114, 0x30), (0x11c, 0x1000),
        ] {
            bytes[at..at + 4].copy_from_slice(&word.to_be_bytes());
        }
        assert_eq!(toc(&bytes), None);
    }
}
