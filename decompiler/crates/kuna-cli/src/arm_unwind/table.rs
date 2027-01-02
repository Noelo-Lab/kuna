//! Validate independent declarations before reading any index entries.
use super::mode::Mode;
use object::read::elf::{FileHeader, ProgramHeader, SectionHeader};
use object::{elf, Endianness};
use serde::Serialize;

pub(super) type Header = elf::FileHeader32<Endianness>;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) struct Span {
    pub address: u64,
    pub file_offset: u64,
    pub size: u64,
}

impl Span {
    pub fn covers(self, at: u64, size: u64) -> bool {
        self.address <= at && at + size <= self.address + self.size
    }

    fn intersects(self, at: u64, size: u64) -> bool {
        self.size != 0 && size != 0 && self.address < at + size && at < self.address + self.size
    }
}

struct Load {
    span: Span,
    backed: u64,
    executable: bool,
}

#[derive(Default)]
pub(super) struct Layout {
    pub section: Option<Span>,
    pub segment: Option<Span>,
    loads: Vec<Load>,
    text: Vec<Span>,
    sectioned: bool,
    pub mode: Option<&'static str>,
}

impl Layout {
    pub fn collect(&mut self, header: &Header, data: &[u8], pc: u64) -> Result<(), &'static str> {
        let len = data.len() as u64;
        let endian = header.endian().map_err(|_| "invalid byte order")?;
        // Resolve extended counts from section zero before any full-table
        // work. Neither section names nor relocations are needed here.
        if header.shnum(endian, data).map_err(|_| "section count")? > 65536
            || header.phnum(endian, data).map_err(|_| "segment count")? > 4096
        {
            return Err("header budget");
        }
        if (header.e_shoff(endian) == 0 && header.e_shnum(endian) != 0)
            || (header.e_phoff(endian) == 0 && header.e_phnum(endian) != 0)
        {
            return Err("missing header table offset");
        }
        let sections = header
            .section_headers(endian, data)
            .map_err(|_| "section headers")?;
        let programs = header
            .program_headers(endian, data)
            .map_err(|_| "program headers")?;
        self.sectioned = !sections.is_empty();
        let mut mode = Mode::default();
        let mut has_dynamic_symbols = false;
        for sh in sections {
            if matches!(sh.sh_type(endian), elf::SHT_SYMTAB | elf::SHT_DYNSYM) {
                has_dynamic_symbols |= sh.sh_type(endian) == elf::SHT_DYNSYM;
                mode.scan(sh, sections, endian, data, pc)?;
            } else if sh.sh_type(endian) == elf::SHT_ARM_ATTRIBUTES {
                mode.attributes(
                    sh.data(endian, data)
                        .map_err(|_| "invalid ARM attributes")?,
                    endian,
                )?;
            }
            let span = Span {
                address: sh.sh_addr(endian).into(),
                file_offset: sh.sh_offset(endian).into(),
                size: sh.sh_size(endian).into(),
            };
            let flags = sh.sh_flags(endian);
            if sh.sh_type(endian) == elf::SHT_ARM_EXIDX {
                if self.section.replace(span).is_some() {
                    return Err("multiple index sections");
                }
                if flags & elf::SHF_ALLOC == 0 || flags & elf::SHF_COMPRESSED != 0 {
                    return Err("unsupported index section flags");
                }
            } else if flags & (elf::SHF_EXECINSTR | elf::SHF_ALLOC)
                == (elf::SHF_EXECINSTR | elf::SHF_ALLOC)
                && sh.sh_type(endian) == elf::SHT_PROGBITS
            {
                self.text.push(span);
            }
        }
        let mut dynamic = None;
        for ph in programs {
            let span = Span {
                address: ph.p_vaddr(endian).into(),
                file_offset: ph.p_offset(endian).into(),
                size: ph.p_memsz(endian).into(),
            };
            let backed = u64::from(ph.p_filesz(endian));
            match ph.p_type(endian) {
                elf::PT_DYNAMIC if !has_dynamic_symbols => {
                    if dynamic.is_some() || backed > 65536 {
                        return Err("multiple or oversized dynamic segments");
                    }
                    dynamic = ph.dynamic(endian, data).map_err(|_| "dynamic segment")?;
                }
                elf::PT_ARM_EXIDX => {
                    if self.segment.replace(span).is_some() {
                        return Err("multiple index segments");
                    }
                    if span.size != backed {
                        return Err("inconsistent index file and memory extents");
                    }
                }
                elf::PT_LOAD => {
                    if span.size < backed
                        || span.address + span.size > 1 << 32
                        || span.file_offset + backed > len
                    {
                        return Err("invalid load extent");
                    }
                    self.loads.push(Load {
                        span,
                        backed,
                        executable: ph.p_flags(endian) & elf::PF_X != 0,
                    });
                }
                _ => {}
            }
        }
        if let Some(tags) = dynamic {
            mode.dynamic(tags, endian, pc, |addr| self.file_tail(data, addr))?;
        }
        self.mode = mode.result();
        Ok(())
    }

    // Dynamic hash tables have no declared extent. Never examine more
    // than 16 MiB, or bytes outside their file-backed load.
    fn file_tail<'a>(&self, data: &'a [u8], at: u64) -> Option<&'a [u8]> {
        let segment = self.loads.iter().find(|p| p.span.covers(at, 1))?;
        let size = (segment.span.address + segment.backed)
            .checked_sub(at)?
            .min(16 << 20);
        let off = self.map(at, size, false)? as usize;
        data.get(off..off + size as usize)
    }

    pub fn table(&self) -> Result<Option<(Span, &'static str)>, &'static str> {
        let (span, source) = match (self.section, self.segment) {
            (None, None) => return Ok(None),
            (Some(s), None) => (s, "section"),
            (None, Some(s)) => (s, "segment"),
            (Some(s), Some(p)) if s == p => (s, "section+segment"),
            _ => return Err("index section and segment disagree"),
        };
        if span.size == 0
            || !span.size.is_multiple_of(8)
            || span.size > 1 << 20
            || !(span.address | span.file_offset).is_multiple_of(4)
        {
            return Err("empty, partial, unaligned or oversized index");
        }
        if self.map(span.address, span.size, false) != Some(span.file_offset) {
            return Err("index lacks a unique file-backed mapping");
        }
        Ok(Some((span, source)))
    }

    pub fn map(&self, at: u64, size: u64, code: bool) -> Option<u64> {
        let mut owners = self.loads.iter().filter(|p| p.span.intersects(at, size));
        let p = owners.next()?;
        if owners.next().is_some()
            || !p.span.covers(at, size)
            || at + size > p.span.address + p.backed
            || code && !p.executable
        {
            return None;
        }
        let offset = p.span.file_offset + (at - p.span.address);
        if code
            && self.sectioned
            && !self
                .text
                .iter()
                .any(|s| s.covers(at, size) && s.file_offset + (at - s.address) == offset)
        {
            return None;
        }
        Some(offset)
    }
}
