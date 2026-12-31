//! Validated PowerPC64 ELFv1 function descriptors and per-entry TOC values.
use object::{Architecture, BinaryFormat, FileFlags, Object, ObjectKind, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget, SectionFlags, SymbolKind};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub address: u64,
    pub entry: u64,
    pub toc: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Descriptors(pub Vec<Descriptor>);

/// Which .opd addresses [`Descriptors::read_candidates`] validates: those symbols and the
/// entry name, or every aligned word, giving up on the first uncertain one or skipping it.
#[derive(Clone, Copy, PartialEq)]
enum Scan { Named, Imports, Every }

impl Descriptors {
    /// Only an ABI-v1/unspecified linked ELF with a file-backed .opd qualifies.
    pub fn read(file: &object::File<'_>) -> Self {
        Self::read_candidates(file, Scan::Named, &[])
    }

    /// Also validate descriptors at `extra` addresses, such as `.dynamic` function pointers.
    pub fn read_at(file: &object::File<'_>, extra: &[u64]) -> Self {
        Self::read_candidates(file, Scan::Named, extra)
    }

    /// Scan aligned .opd words conservatively for import ambiguity, without supplying loader seeds.
    pub(super) fn read_for_imports(file: &object::File<'_>) -> Self {
        Self::read_candidates(file, Scan::Imports, &[])
    }

    /// [`Self::read_at`], and every other descriptor at an aligned .opd word: the TOCs of the
    /// functions that only [`Self::code_words`] names. A named address is validated as
    /// [`Self::read_at`] validates it.
    pub fn read_every(file: &object::File<'_>, extra: &[u64]) -> Self {
        Self::read_candidates(file, Scan::Every, extra)
    }

    /// The code words of every descriptor at an aligned .opd word, named or not, sorted. A word
    /// an uncertain relocation writes is left out, and so is a word only the scan reads that is
    /// zero or the TOC word of the descriptor before it.
    pub fn code_words(file: &object::File<'_>) -> Vec<u64> {
        let mut out: Vec<u64> = Self::read_candidates(file, Scan::Every, &[]).0.into_iter().map(|d| d.entry).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn read_candidates(file: &object::File<'_>, mode: Scan, extra: &[u64]) -> Self {
        let scan = mode != Scan::Named;
        if file.format() != BinaryFormat::Elf || file.architecture() != Architecture::PowerPc64
            || !matches!(file.kind(), ObjectKind::Executable | ObjectKind::Dynamic)
            || !matches!(file.flags(), FileFlags::Elf { e_flags, .. } if e_flags & 3 <= 1)
        { return Self::default(); }
        let Some(opd) = file.section_by_name(".opd") else { return Self::default(); };
        let Ok(bytes) = opd.data() else { return Self::default(); };
        let Some(opd_end) = opd.address().checked_add(bytes.len() as u64) else { return Self::default(); };
        let mut addresses = vec![file.entry()];
        addresses.extend(extra);
        addresses.extend(file.symbols().chain(file.dynamic_symbols())
            .filter(|s| s.kind() == SymbolKind::Text && !s.is_undefined() && s.section_index() == Some(opd.index()))
            .map(|s| s.address()));
        addresses.sort_unstable();addresses.dedup();
        let named = addresses.clone();
        if scan {
            let first = ((8 - opd.address() % 8) % 8) as usize;
            addresses.extend((first..bytes.len()).step_by(8).map(|n| opd.address() + n as u64));
        }
        addresses.sort_unstable();addresses.dedup();
        let relocations = word_relocations(file, opd.address(), opd_end);
        let code: Vec<(u64, usize)> = file.sections()
            .filter(|s| matches!(s.flags(), SectionFlags::Elf { sh_flags } if sh_flags & 6 == 6))
            .filter_map(|s| Some((s.address(), s.data().ok()?.len())))
            .collect();
        let mut out = Vec::new();
        for address in addresses {
            if address & 7 != 0 { continue; }
            let scanned = mode == Scan::Every && named.binary_search(&address).is_err();
            if scanned && out.last().is_some_and(|d: &Descriptor| d.address.checked_add(8) == Some(address)) { continue; }
            let Some(offset) = address.checked_sub(opd.address()).and_then(|n| usize::try_from(n).ok()) else { continue; };
            let Some(record) = bytes.get(offset..) else { continue; };
            if (mode == Scan::Named || (mode == Scan::Every && !scanned)) && record.len() < 24 { continue; }
            let word = |start| {
                let b: [u8;8] = record.get(start..start+8)?.try_into().unwrap();
                let value = if file.is_little_endian() { u64::from_le_bytes(b) } else { u64::from_be_bytes(b) };
                relocated_word(&relocations, address.checked_add(start as u64)?, value)
            };
            let Some(entry) = word(0) else {
                if mode == Scan::Imports { return Self::default(); }
                continue;
            };
            if scanned && entry == 0 { continue; }
            let toc = word(8);
            let mapped_code = entry & 3 == 0 && code.iter().any(|&(start, len)| {
                entry.checked_sub(start).and_then(|n| usize::try_from(n).ok())
                    .is_some_and(|n| n.checked_add(4).is_some_and(|end| end <= len))
            });
            if mapped_code { out.push(Descriptor { address, entry, toc }); }
        }
        Self(out)
    }

    pub fn code_address(&self, address: u64) -> u64 {
        self.0.binary_search_by_key(&address, |d| d.address).ok().map_or(address, |i| self.0[i].entry)
    }

    /// Aliases may share code; conflicting or unresolved TOCs cannot safely seed that entry.
    pub fn entry_tocs(&self) -> BTreeMap<u64,u64> {
        let mut values: HashMap<u64,Option<u64>> = HashMap::new();
        for d in &self.0 {
            values.entry(d.entry).and_modify(|old| { if *old != d.toc { *old = None; } }).or_insert(d.toc);
        }
        values.into_iter().filter_map(|(entry,toc)| toc.map(|toc| (entry,toc))).collect()
    }

    pub fn adjust_vma(&mut self, delta: u64) {
        for d in &mut self.0 {
            d.address = d.address.wrapping_add(delta);
            d.entry = d.entry.wrapping_add(delta);
            d.toc = d.toc.map(|toc| toc.wrapping_add(delta));
        }
        self.0.sort_by_key(|d| d.address);
    }
}

/// The 8-byte words at `begin` as the dynamic linker leaves them at kuna's zero load bias:
/// `None` where a relocation other than one exact RELA relative writes them.
pub(crate) fn relocated_words(file: &object::File<'_>, begin: u64, stored: &[u64]) -> Vec<Option<u64>> {
    let end = begin.saturating_add(8 * stored.len() as u64);
    let relocations = word_relocations(file, begin, end);
    stored.iter().enumerate().map(|(i, &value)| relocated_word(&relocations, begin.checked_add(8 * i as u64)?, value)).collect()
}

#[derive(Default)]
pub(crate) struct WordRelocations {
    pub(crate) slots: BTreeMap<u64, (u64, Option<u64>)>,
    pub(crate) has_copy: bool,
}

/// COPY writes have symbol-dependent length. Otherwise the largest
/// relocation we need to allow for is a three-word descriptor.
pub(crate) fn writes_into(relocations: &WordRelocations, begin: u64, end: u64) -> bool {
    relocations.has_copy || relocations.slots.range(begin.saturating_sub(23)..end)
        .any(|(&slot, &(width, _))| slot.saturating_add(width) > begin)
}

pub(crate) fn relocated_word(relocations: &WordRelocations, begin: u64, mut value: u64) -> Option<u64> {
    let end = begin.checked_add(8)?;
    for (&slot, &(width, resolved)) in relocations.slots.range(begin.saturating_sub(23)..end) {
        if slot.checked_add(width)? <= begin { continue; }
        if slot != begin || width != 8 { return None; }
        value = resolved?;
    }
    Some(value)
}

/// Resolve RELA relative words at kuna's initial zero load bias; uncertain writes invalidate affected words.
pub(crate) fn word_relocations(file: &object::File<'_>, begin: u64, end: u64) -> WordRelocations {
    use object::elf;
    let mut values = WordRelocations::default();
    if let Some(relocations) = file.dynamic_relocations() {
        for (slot, relocation) in relocations {
            let RelocationFlags::Elf { r_type } = relocation.flags() else { continue; };
            if r_type == elf::R_PPC64_NONE { continue; }
            values.has_copy |= r_type == elf::R_PPC64_COPY;
            let width = match r_type {
                elf::R_PPC64_RELATIVE | elf::R_PPC64_ADDR64 | elf::R_PPC64_UADDR64
                | elf::R_PPC64_GLOB_DAT | elf::R_PPC64_TOC => 8,
                _ => match relocation.size() {
                    1..=64 => u64::from(relocation.size()).div_ceil(8),
                    _ => 24,
                },
            };
            if slot >= end || slot.checked_add(width).is_some_and(|stop| stop <= begin) { continue; }
            let value = (r_type == elf::R_PPC64_RELATIVE && !relocation.has_implicit_addend()
                && matches!(relocation.target(), RelocationTarget::Absolute))
                .then_some(relocation.addend() as u64);
            values.slots.entry(slot).and_modify(|old| { old.0 = old.0.max(width); old.1 = None; })
                .or_insert((width, value));
        }
    }
    values
}

#[cfg(test)]
#[path = "elfv1_tests.rs"]
mod tests;
