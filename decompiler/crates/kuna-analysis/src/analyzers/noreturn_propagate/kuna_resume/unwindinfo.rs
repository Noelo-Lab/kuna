//! Mach-O `__TEXT,__unwind_info`: the compact unwind table libunwind consults
//! before `__eh_frame`.
//!
//! The first-level index splits the image's code into pages of second-level
//! entries, each `(function offset, encoding)`; an entry covers the code up to
//! the next one, and the index's last (sentinel) offset ends the table. An
//! encoding with `UNWIND_HAS_LSDA` finds its LSDA in the index's LSDA array by
//! its function offset. A DWARF-mode encoding names its FDE's offset in
//! `__eh_frame`, whose own LSDA then applies. Libunwind takes an address the
//! index covers from this table alone (an encoding of 0 is "no unwind
//! information", so nothing resumes there), and searches `__eh_frame` for one it
//! does not cover.

use object::{Object, ObjectSection, ObjectSegment};

use super::ehframe::{lsda_cover, EhFrame};
use super::mem::Mem;
use super::{Cover, Region};

const UNWIND_SECTION_VERSION: u32 = 1;
const REGULAR: u32 = 2;
const COMPRESSED: u32 = 3;
const UNWIND_HAS_LSDA: u32 = 0x4000_0000;
const MODE_MASK: u32 = 0x0F00_0000;
const DWARF_SECTION_OFFSET: u32 = 0x00FF_FFFF;

pub(super) const MALFORMED: &str = "its __unwind_info entry does not parse";
const NO_LSDA: &str = "its compact unwind encoding has an LSDA that __unwind_info does not index";
const DWARF_UNREAD: &str = "its compact unwind encoding names an FDE that does not parse";

/// One second-level entry: the code it covers and its encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) encoding: u32,
    /// The LSDA the index's array gives the entry's function, when it has one.
    pub(super) lsda: Option<u64>,
}

fn u32_at(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u16_at(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

/// Every second-level entry of the `__unwind_info` bytes `buf`, function
/// offsets resolved against the image base `base`. `Err` when any part of the
/// table does not parse: the addresses it would cover are then unknown.
pub(super) fn entries(buf: &[u8], base: u64) -> Result<Vec<Entry>, &'static str> {
    if u32_at(buf, 0) != Some(UNWIND_SECTION_VERSION) {
        return Err(MALFORMED);
    }
    let field = |i: usize| u32_at(buf, 4 + 4 * i).ok_or(MALFORMED);
    let (common_off, common_count) = (field(0)? as usize, field(1)? as usize);
    let (index_off, index_count) = (field(4)? as usize, field(5)? as usize);
    if index_count == 0 {
        return Ok(Vec::new());
    }
    let common = |i: usize| u32_at(buf, common_off.checked_add(i.checked_mul(4)?)?);
    if common_count > 0 && common(common_count - 1).is_none() {
        return Err(MALFORMED);
    }
    let index = |i: usize, f: usize| u32_at(buf, index_off.checked_add(i.checked_mul(12)?)?.checked_add(4 * f)?);
    let sentinel = index(index_count - 1, 0).ok_or(MALFORMED)?;
    let lsda_lo = index(0, 2).ok_or(MALFORMED)? as usize;
    let lsda_hi = index(index_count - 1, 2).ok_or(MALFORMED)? as usize;
    if lsda_hi < lsda_lo || !(lsda_hi - lsda_lo).is_multiple_of(8) || lsda_hi > buf.len() {
        return Err(MALFORMED);
    }
    let mut lsdas: Vec<(u32, u32)> = (lsda_lo..lsda_hi)
        .step_by(8)
        .map(|o| Some((u32_at(buf, o)?, u32_at(buf, o + 4)?)))
        .collect::<Option<_>>()
        .ok_or(MALFORMED)?;
    lsdas.sort_unstable();

    // (function offset, encoding), then ends from the next start.
    let mut raw: Vec<(u32, u32)> = Vec::new();
    // A real index names each page once; one page named by every index entry
    // would multiply its entries.
    let mut pages = std::collections::BTreeSet::new();
    for i in 0..index_count - 1 {
        let first = index(i, 0).ok_or(MALFORMED)?;
        let page = index(i, 1).ok_or(MALFORMED)? as usize;
        if page == 0 {
            continue;
        }
        if !pages.insert(page) {
            return Err(MALFORMED);
        }
        let kind = u32_at(buf, page).ok_or(MALFORMED)?;
        let entries_off = page.checked_add(u16_at(buf, page + 4).ok_or(MALFORMED)? as usize).ok_or(MALFORMED)?;
        let count = u16_at(buf, page + 6).ok_or(MALFORMED)? as usize;
        // A page's entry array lies inside the section, and the pages together
        // hold no more rows than the section has 4-byte words: distinct page
        // headers can still name overlapping arrays, which would repeat rows
        // without bound before the order check and the dedup see them.
        let width = if kind == REGULAR { 8 } else { 4 };
        let in_section =
            count.checked_mul(width).and_then(|n| entries_off.checked_add(n)).is_some_and(|end| end <= buf.len());
        if !in_section || raw.len().saturating_add(count) > buf.len() / 4 {
            return Err(MALFORMED);
        }
        match kind {
            REGULAR => {
                for e in 0..count {
                    let at = entries_off + 8 * e;
                    raw.push((u32_at(buf, at).ok_or(MALFORMED)?, u32_at(buf, at + 4).ok_or(MALFORMED)?));
                }
            }
            COMPRESSED => {
                let enc_off = page.checked_add(u16_at(buf, page + 8).ok_or(MALFORMED)? as usize).ok_or(MALFORMED)?;
                let enc_count = u16_at(buf, page + 10).ok_or(MALFORMED)? as usize;
                for e in 0..count {
                    let word = u32_at(buf, entries_off + 4 * e).ok_or(MALFORMED)?;
                    let index = (word >> 24) as usize;
                    let encoding = if index < common_count {
                        common(index).ok_or(MALFORMED)?
                    } else if index - common_count < enc_count {
                        u32_at(buf, enc_off + 4 * (index - common_count)).ok_or(MALFORMED)?
                    } else {
                        return Err(MALFORMED);
                    };
                    raw.push((first.checked_add(word & 0x00FF_FFFF).ok_or(MALFORMED)?, encoding));
                }
            }
            _ => return Err(MALFORMED),
        }
    }
    // libunwind binary-searches the index and each page as they lie, so a table
    // out of order gives an entry other ranges than sorting would.
    if raw.windows(2).any(|pair| pair[0].0 > pair[1].0) {
        return Err(MALFORMED);
    }
    raw.dedup_by_key(|&mut (start, _)| start);
    let mut out = Vec::with_capacity(raw.len());
    for (i, &(start, encoding)) in raw.iter().enumerate() {
        let end = raw.get(i + 1).map_or(sentinel, |&(next, _)| next);
        if end <= start {
            continue;
        }
        let lsda = lsdas
            .binary_search_by_key(&start, |&(function, _)| function)
            .ok()
            .map(|at| base.wrapping_add(u64::from(lsdas[at].1)));
        out.push(Entry {
            start: base.wrapping_add(u64::from(start)),
            end: base.wrapping_add(u64::from(end)),
            encoding,
            lsda,
        });
    }
    Ok(out)
}

/// The DWARF-mode value of the encoding's mode field for the image's CPU, when
/// compact unwind has one.
fn dwarf_mode(arch: object::Architecture) -> Option<u32> {
    match arch {
        object::Architecture::X86_64 | object::Architecture::I386 | object::Architecture::Arm => Some(0x0400_0000),
        object::Architecture::Aarch64 => Some(0x0300_0000),
        _ => None,
    }
}

/// The region a compact entry states.
pub(super) fn cover(
    entry: &Entry,
    dwarf: Option<u32>,
    frame: Option<&EhFrame>,
    mem: &Mem,
    ptr: usize,
    little: bool,
) -> Cover {
    if dwarf.is_some_and(|mode| entry.encoding & MODE_MASK == mode) {
        let Some(frame) = frame else { return Cover::Unknown(DWARF_UNREAD) };
        return match frame.region_at((entry.encoding & DWARF_SECTION_OFFSET) as usize, mem, ptr, little) {
            Some(region) => region.cover,
            None => Cover::Unknown(DWARF_UNREAD),
        };
    }
    if entry.encoding & UNWIND_HAS_LSDA == 0 {
        return Cover::Never;
    }
    let Some(at) = entry.lsda else { return Cover::Unknown(NO_LSDA) };
    lsda_cover(mem, at, (entry.start, entry.end.wrapping_sub(entry.start)), ptr, little)
}

/// Read the image's `__unwind_info` into `regions`. `Err` when the section is
/// there and does not parse.
pub(super) fn read(
    file: &object::File,
    mem: &Mem,
    frame: Option<&EhFrame>,
    ptr: usize,
    little: bool,
    regions: &mut Vec<Region>,
) -> Result<(), &'static str> {
    let Some(section) = file
        .sections()
        .find(|s| s.name() == Ok("__unwind_info") && s.segment_name() == Ok(Some("__TEXT")))
    else {
        return Ok(());
    };
    let base = file
        .segments()
        .find(|s| s.name() == Ok(Some("__TEXT")))
        .map(|s| s.address())
        .ok_or(MALFORMED)?;
    let buf = section.data().map_err(|_| MALFORMED)?;
    let dwarf = dwarf_mode(file.architecture());
    for entry in entries(buf, base)? {
        let cover = cover(&entry, dwarf, frame, mem, ptr, little);
        regions.push(Region { start: entry.start, end: entry.end, cover });
    }
    Ok(())
}

/// A test table: header, common encodings, one regular page, LSDA array.
#[cfg(test)]
pub(super) fn table(entries: &[(u32, u32)], lsdas: &[(u32, u32)], end: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    let header_len = 28u32;
    let index_off = header_len;
    let lsda_off = index_off + 24;
    let page_off = lsda_off + 8 * lsdas.len() as u32;
    for v in [UNWIND_SECTION_VERSION, header_len, 0, header_len, 0, index_off, 2] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    let first = entries.first().map_or(0, |e| e.0);
    for v in [first, page_off, lsda_off, end, 0, page_off] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for &(function, at) in lsdas {
        buf.extend_from_slice(&function.to_le_bytes());
        buf.extend_from_slice(&at.to_le_bytes());
    }
    // The sentinel's LSDA offset is the end of the array (patched above as page_off).
    buf.extend_from_slice(&REGULAR.to_le_bytes());
    buf.extend_from_slice(&8u16.to_le_bytes());
    buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for &(function, encoding) in entries {
        buf.extend_from_slice(&function.to_le_bytes());
        buf.extend_from_slice(&encoding.to_le_bytes());
    }
    buf
}

/// An `__unwind_info` whose four page headers name one entry array of 64
/// equal rows: the reader refuses it before it appends the rows.
#[cfg(test)]
pub(super) fn shared_entry_arrays() -> Vec<u8> {
    let (pages, rows) = (4u32, 64u16);
    let header_len = 28u32;
    let index_off = header_len;
    let page_off = index_off + 12 * (pages + 1);
    let array_off = page_off + 8 * pages;
    let mut buf = Vec::new();
    for v in [UNWIND_SECTION_VERSION, header_len, 0, header_len, 0, index_off, pages + 1] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for i in 0..pages {
        for v in [0x1000, page_off + 8 * i, page_off] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }
    for v in [0x1040, 0, page_off] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for i in 0..pages {
        buf.extend_from_slice(&REGULAR.to_le_bytes());
        buf.extend_from_slice(&((array_off - (page_off + 8 * i)) as u16).to_le_bytes());
        buf.extend_from_slice(&rows.to_le_bytes());
    }
    for _ in 0..rows {
        buf.extend_from_slice(&0x1000u32.to_le_bytes());
        buf.extend_from_slice(&0x0200_0000u32.to_le_bytes());
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::super::Site;
    use super::*;

    /// A real index names each second-level page once; one page every index
    /// entry names would multiply its rows.
    #[test]
    fn a_page_the_index_names_twice_is_refused() {
        let header_len = 28u32;
        let index_off = header_len;
        let page_off = index_off + 36;
        let mut buf = Vec::new();
        for v in [UNWIND_SECTION_VERSION, header_len, 0, header_len, 0, index_off, 3] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        for v in [0x1000, page_off, page_off, 0x1020, page_off, page_off, 0x1040, 0, page_off] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        buf.extend_from_slice(&REGULAR.to_le_bytes());
        buf.extend_from_slice(&8u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&0x1000u32.to_le_bytes());
        buf.extend_from_slice(&0x0200_0000u32.to_le_bytes());
        assert_eq!(entries(&buf, 0), Err(MALFORMED));
    }

    /// Distinct page headers that name one entry array repeat its rows: the
    /// rows of all pages are capped at the section's 4-byte words before any
    /// is appended. Here four pages name one array of 64 equal rows, which
    /// sort and dedup to one entry if they are ever appended.
    #[test]
    fn pages_that_share_an_entry_array_are_refused() {
        assert_eq!(entries(&shared_entry_arrays(), 0), Err(MALFORMED));
    }

    /// libunwind binary-searches the index and each page as they lie.
    #[test]
    fn a_page_out_of_order_is_refused() {
        let buf = table(&[(0x1040, 0x0200_0000), (0x1000, 0x0200_0000)], &[], 0x1080);
        assert_eq!(entries(&buf, 0), Err(MALFORMED));
    }

    #[test]
    fn regular_page_entries_run_to_the_next_start_and_find_their_lsda() {
        let buf = table(&[(0x1000, 0x0200_0000), (0x1040, 0x4200_0000), (0x1080, 0)], &[(0x1040, 0x8000)], 0x10c0);
        let got = entries(&buf, 0x1_0000_0000).unwrap();
        assert_eq!(
            got,
            vec![
                Entry { start: 0x1_0000_1000, end: 0x1_0000_1040, encoding: 0x0200_0000, lsda: None },
                Entry { start: 0x1_0000_1040, end: 0x1_0000_1080, encoding: 0x4200_0000, lsda: Some(0x1_0000_8000) },
                Entry { start: 0x1_0000_1080, end: 0x1_0000_10c0, encoding: 0, lsda: None },
            ]
        );
    }

    #[test]
    fn an_entry_without_the_lsda_bit_resumes_nothing() {
        let entry = Entry { start: 0x1000, end: 0x1040, encoding: 0x0200_0000, lsda: None };
        let mem = Mem::default();
        assert_eq!(cover(&entry, Some(0x0400_0000), None, &mem, 8, true), Cover::Never);
    }

    #[test]
    fn an_lsda_entry_yields_its_landing_pads() {
        let lsda = [0xff, 0xff, 0x01, 0x04, 0x04, 0x05, 0x20, 0x01];
        let mem = Mem::from_spans(vec![(0x8000, &lsda[..])]);
        let entry = Entry { start: 0x1000, end: 0x1040, encoding: 0x4200_0000, lsda: Some(0x8000) };
        assert_eq!(
            cover(&entry, Some(0x0400_0000), None, &mem, 8, true),
            Cover::Sites(vec![Site { start: 0x1004, end: 0x1009, at: 0x1020, cleanup: false }])
        );
    }

    #[test]
    fn an_lsda_bit_with_no_indexed_lsda_is_refused() {
        let entry = Entry { start: 0x1000, end: 0x1040, encoding: 0x4200_0000, lsda: None };
        assert_eq!(cover(&entry, None, None, &Mem::default(), 8, true), Cover::Unknown(NO_LSDA));
    }

    #[test]
    fn a_dwarf_mode_entry_without_eh_frame_is_refused() {
        let entry = Entry { start: 0x1000, end: 0x1040, encoding: 0x0400_0010, lsda: None };
        assert_eq!(cover(&entry, Some(0x0400_0000), None, &Mem::default(), 8, true), Cover::Unknown(DWARF_UNREAD));
    }

    #[test]
    fn a_truncated_table_is_refused() {
        let buf = table(&[(0x1000, 0)], &[], 0x1040);
        assert_eq!(entries(&buf[..buf.len() - 3], 0), Err(MALFORMED));
        assert_eq!(entries(&[0u8; 8], 0), Err(MALFORMED));
    }
}
