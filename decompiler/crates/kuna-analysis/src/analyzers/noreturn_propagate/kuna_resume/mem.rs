//! The image's initialized bytes by address, as the exception tables are read.

use std::cell::Cell;

use object::read::elf::{FileHeader, ProgramHeader};
use object::{Object, ObjectSection};

/// The most call-site and scope records kuna reads from one image's tables,
/// counting each time a record is read. A real table is read once per function
/// that names it, and its records are the image's call sites; a crafted image
/// that names one LSDA or scope table from every entry multiplies the work and
/// the sites instead.
pub(crate) const MAX_RECORDS: usize = 1 << 22;

/// Spans of initialized bytes, each `(address, bytes)`, sorted by address: the
/// file's sections, or an ELF's loadable segments when it has no section with
/// contents (a section-stripped image).
#[derive(Debug, Default)]
pub(crate) struct Mem<'a> {
    spans: Vec<(u64, &'a [u8])>,
    /// For each `i`, the span of `spans[..=i]` that ends last: the longest tail
    /// at an address is that span's, so [`Mem::tail`] is one binary search however
    /// many sections the image declares.
    furthest: Vec<usize>,
    /// Records read so far ([`MAX_RECORDS`]).
    spent: Cell<usize>,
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
        let mut furthest = Vec::with_capacity(spans.len());
        let mut best: Option<(u128, usize)> = None;
        for (i, &(at, data)) in spans.iter().enumerate() {
            let end = u128::from(at) + data.len() as u128;
            if best.is_none_or(|(last, _)| end >= last) {
                best = Some((end, i));
            }
            furthest.push(best.map_or(i, |(_, span)| span));
        }
        Mem { spans, furthest, spent: Cell::new(0) }
    }

    /// Count `records` more records read; false once the image has given more
    /// than [`MAX_RECORDS`].
    pub(crate) fn spend(&self, records: usize) -> bool {
        let spent = self.spent.get().saturating_add(records);
        self.spent.set(spent);
        spent <= MAX_RECORDS
    }

    /// Whether the image has given more than [`MAX_RECORDS`] records: no more
    /// table is read.
    pub(crate) fn exhausted(&self) -> bool {
        self.spent.get() > MAX_RECORDS
    }

    /// The bytes from `vma` to the end of the span holding it (the longest such
    /// tail when spans overlap).
    pub(crate) fn tail(&self, vma: u64) -> Option<&'a [u8]> {
        let upto = self.spans.partition_point(|&(at, _)| at <= vma);
        let (at, data) = self.spans[*self.furthest.get(upto.checked_sub(1)?)?];
        let off = usize::try_from(vma - at).ok()?;
        data.get(off..).filter(|rest| !rest.is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The longest tail among the spans holding an address, overlapping ones
    /// included (a guard for the binary search; the scan it replaces gave the same).
    #[test]
    fn a_tail_is_the_longest_among_overlapping_spans() {
        let (a, b, c) = ([1u8; 0x40], [2u8; 0x10], [3u8; 0x80]);
        let mem = Mem::from_spans(vec![(0x2000, &c[..]), (0x1010, &b[..]), (0x1000, &a[..])]);
        let tail = |vma| mem.tail(vma).map(|rest| (rest.len(), rest[0]));
        assert_eq!(tail(0x1018), Some((0x28, 1)));
        assert_eq!(tail(0x103f), Some((1, 1)));
        assert_eq!(tail(0x1040), None);
        assert_eq!(tail(0x0fff), None);
        assert_eq!(tail(0x2010), Some((0x70, 3)));
    }
}
