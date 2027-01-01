//! Function boundaries and ISA evidence from the same bytes the loader used.
use object::{
    Architecture, Object, ObjectKind, ObjectSection, ObjectSegment, ObjectSymbol, SectionKind,
    SymbolKind,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Image {
    // An ambiguous extent has no usable end. Never pick the first definition.
    ends: BTreeMap<u64, Option<u64>>,
    modes: BTreeMap<(usize, u64), bool>,
    sections: BTreeMap<u64, usize>,
}

impl Image {
    pub(super) fn read(data: &[u8], selector: &str) -> Result<(Self, u64), String> {
        let file = object::File::parse(data).map_err(|e| e.to_string())?;
        if !matches!(file, object::File::Elf32(_))
            || file.architecture() != Architecture::Arm
            || file.kind() != ObjectKind::Executable
        {
            return Err("arm-effects requires a linked ARM ELF32 executable".into());
        }
        if matches!(file.flags(), object::FileFlags::Elf {e_flags, ..} if e_flags & 0x0080_0000 != 0)
        {
            return Err("arm-effects does not support BE8 instruction order".into());
        }
        if file.segments().take(65).count() > 64 {
            return Err("too many load segments for arm-effects".into());
        }
        let mut image = Self::default();
        let numeric = selector.starts_with("0x") || selector.starts_with("0X");
        let mut root = if numeric {
            Some(crate::disassemble::parse_addr(selector)?)
        } else {
            None
        };
        let mut limits = BTreeMap::new();
        let mut farthest = BTreeMap::new();
        for section in file.sections().filter(|s| s.kind() == SectionKind::Text) {
            let start = section.address();
            let Some(end) = start
                .checked_add(section.size())
                .filter(|end| *end <= 1 << 32)
            else {
                continue;
            };
            let Some((offset, size)) = section.file_range() else {
                continue;
            };
            if size < section.size() || offset.saturating_add(size) > data.len() as u64 {
                continue;
            }
            // Do not accept zero fill, overlapping load claims, or a section
            // describing different bytes than the executable segment.
            let mut owners = file.segments().filter(|p| {
                p.size() != 0 && p.address() < end && p.address().saturating_add(p.size()) > start
            });
            let Some(p) = owners.next() else { continue };
            let Some(delta) = start.checked_sub(p.address()) else {
                continue;
            };
            if owners.next().is_some()
                || !matches!(p.flags(), object::SegmentFlags::Elf { p_flags } if p_flags & object::elf::PF_X != 0)
                || p.file_range().0.checked_add(delta) != Some(offset)
                || delta.saturating_add(section.size()) > p.size().min(p.file_range().1)
            {
                continue;
            }
            limits.insert(section.index().0, start..end);
        }
        for symbol in file.symbols().chain(file.dynamic_symbols()) {
            let Some(section) = symbol.section_index().map(|s| s.0) else {
                continue;
            };
            let at = symbol.address();
            let name = symbol.name().unwrap_or_default();
            let tag = name.split('.').next().unwrap_or_default();
            if matches!(tag, "$a" | "$t" | "$d") {
                *image.modes.entry((section, at)).or_insert(true) &= tag == "$a";
            }
            if symbol.kind() != SymbolKind::Text {
                continue;
            }
            let start = at & !1;
            if !numeric && name == selector && root.replace(start).is_some_and(|old| old != start) {
                return Err(format!("ambiguous function {selector:?}"));
            }
            let end = start.checked_add(symbol.size()).filter(|end| {
                start == at
                    && start.is_multiple_of(4)
                    && *end > start
                    && end.is_multiple_of(4)
                    && limits
                        .get(&section)
                        .is_some_and(|range| range.contains(&start) && *end <= range.end)
            });
            // An invalid size cannot release the bytes it claims inside the section.
            if let Some(range) = limits.get(&section).filter(|r| r.contains(&start)) {
                let limit = start.saturating_add(symbol.size()).min(range.end);
                farthest
                    .entry(start)
                    .and_modify(|n: &mut u64| *n = (*n).max(limit))
                    .or_insert(limit);
            }
            let other = image.sections.insert(start, section);
            let bound = image.ends.entry(start).or_insert(end);
            if *bound != end || other.is_some_and(|s| s != section) {
                *bound = None;
            }
        }
        let mut prior_end = 0;
        for (&start, end) in &mut image.ends {
            if start < prior_end {
                *end = None;
            }
            if let Some(&limit) = farthest.get(&start) {
                prior_end = prior_end.max(limit);
            }
        }
        let root = root
            .filter(|at| image.ends.contains_key(at))
            .ok_or_else(|| format!("no function symbol for {selector:?}"))?;
        Ok((image, root))
    }

    pub(super) fn end(&self, start: u64) -> Result<u64, &'static str> {
        let end = self
            .ends
            .get(&start)
            .ok_or("missing body")?
            .ok_or("conflicting or unsupported body")?;
        if self.ends.range(start + 1..end).next().is_some() {
            return Err("overlapping bodies");
        }
        let section = self.sections[&start];
        if self
            .modes
            .range((section, 0)..=(section, start))
            .next_back()
            .is_some_and(|(_, arm)| !arm)
            || self
                .modes
                .range((section, start)..(section, end))
                .any(|(_, arm)| !arm)
        {
            return Err("non-A32 mapping");
        }
        Ok(end)
    }
}
