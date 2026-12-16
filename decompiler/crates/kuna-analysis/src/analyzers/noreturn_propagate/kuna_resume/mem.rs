//! The image's initialized bytes by address, as the exception tables are read.

use object::read::elf::{FileHeader, ProgramHeader};
use object::{Object, ObjectSection};

/// Spans of initialized bytes, each `(address, bytes)`, sorted by address: the
/// file's sections, or an ELF's loadable segments when it has no section with
/// contents (a section-stripped image).
#[derive(Debug, Default)]
pub(crate) struct Mem<'a> {
    spans: Vec<(u64, &'a [u8])>,
}

impl<'a> Mem<'a> {
    pub(crate) fn new(file: &'a object::File<'a>) -> Self {
        let mut spans: Vec<(u64, &'a [u8])> = Vec::new();
        for section in file.sections() {
            if section.address() == 0 {
                continue;
            }
            if let Ok(data) = section.data() {
                if !data.is_empty() {
                    spans.push((section.address(), data));
                }
            }
        }
        if spans.is_empty() {
            match file {
                object::File::Elf32(elf) => elf_segments(elf, &mut spans),
                object::File::Elf64(elf) => elf_segments(elf, &mut spans),
                _ => {}
            }
        }
        Self::from_spans(spans)
    }

    pub(crate) fn from_spans(mut spans: Vec<(u64, &'a [u8])>) -> Self {
        spans.sort_by_key(|&(at, _)| at);
        Mem { spans }
    }

    /// The bytes from `vma` to the end of the span holding it (the longest such
    /// tail when spans overlap).
    pub(crate) fn tail(&self, vma: u64) -> Option<&'a [u8]> {
        let upto = self.spans.partition_point(|&(at, _)| at <= vma);
        self.spans[..upto]
            .iter()
            .filter_map(|&(at, data)| {
                let off = usize::try_from(vma - at).ok()?;
                data.get(off..).filter(|rest| !rest.is_empty())
            })
            .max_by_key(|rest| rest.len())
    }

    /// Exactly `len` bytes at `vma`, from one span.
    pub(crate) fn read(&self, vma: u64, len: usize) -> Option<&'a [u8]> {
        self.tail(vma)?.get(..len)
    }

    /// The unsigned word of `size` bytes at `vma`.
    pub(crate) fn word(&self, vma: u64, size: usize, little: bool) -> Option<u64> {
        let bytes = self.read(vma, size)?;
        Some(word(bytes, little))
    }
}

/// An unsigned integer of `bytes.len()` (at most 8) bytes.
pub(crate) fn word(bytes: &[u8], little: bool) -> u64 {
    let mut value = 0u64;
    if little {
        for &b in bytes.iter().rev() {
            value = (value << 8) | u64::from(b);
        }
    } else {
        for &b in bytes {
            value = (value << 8) | u64::from(b);
        }
    }
    value
}

fn elf_segments<'a, Elf: FileHeader>(
    elf: &object::read::elf::ElfFile<'a, Elf, &'a [u8]>,
    spans: &mut Vec<(u64, &'a [u8])>,
) {
    let endian = elf.endian();
    for header in elf.elf_program_headers() {
        if header.p_type(endian) != object::elf::PT_LOAD {
            continue;
        }
        if let Ok(data) = header.data(endian, elf.data()) {
            if !data.is_empty() {
                spans.push((header.p_vaddr(endian).into(), data));
            }
        }
    }
}
