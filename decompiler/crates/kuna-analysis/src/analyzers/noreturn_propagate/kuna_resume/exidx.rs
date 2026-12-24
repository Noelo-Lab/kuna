//! ARM EHABI (`.ARM.exidx`, `.ARM.extab`): the exception tables a 32-bit ARM
//! ELF's unwinder (libgcc's `unwind-arm`, LLVM libunwind) reads instead of
//! `.eh_frame`.
//!
//! `.ARM.exidx` is a sorted array of 8-byte entries, each a prel31 offset to a
//! function start and a second word that is `EXIDX_CANTUNWIND` (1), an inline
//! compact unwind description (bit 31 set: personality routine 0, which carries
//! no descriptors), or a prel31 offset to the function's `.ARM.extab` entry. An
//! entry covers the code up to the next entry's start; code below the first
//! entry cannot be unwound. In `.ARM.extab` a word with bit 31 set opens a
//! compact model (`__aeabi_unwind_cpp_pr0..2`), whose unwind opcodes are
//! followed by a descriptor list that ends with a zero word (the assembler's
//! empty list when the function has no handler); otherwise the word is a prel31
//! offset to a generic personality routine, whose data is a word counting the
//! extra words of unwind opcodes, those opcodes, then the GCC LSDA
//! (`_Unwind_GetLanguageSpecificData`).

use object::read::elf::{FileHeader, ProgramHeader};
use object::{Object, ObjectSection};

use super::ehframe::lsda_cover;
use super::mem::Mem;
use super::{Cover, Region};

const PT_ARM_EXIDX: u32 = 0x7000_0001;
const EXIDX_CANTUNWIND: u32 = 1;

pub(super) const MALFORMED: &str = "its .ARM.exidx entry does not parse";
const DESCRIPTORS: &str = "its EHABI compact entry carries descriptors, which kuna does not decode";
const PERSONALITY: &str = "its EHABI compact entry names a personality routine kuna does not decode";

/// The address a prel31 word at `at` points to, in the 32-bit address space:
/// libgcc's `selfrel_offset31` adds the offset in `_uw`, so the sum wraps.
fn prel31(word: u32, at: u64) -> u64 {
    let offset = i64::from(((word << 1) as i32) >> 1);
    at.wrapping_add(offset as u64) & 0xffff_ffff
}

/// The `.ARM.exidx` table: its address and bytes. `Ok(None)` when the image
/// names none; `Err` when it names one whose bytes kuna cannot read, since the
/// unwinder finds the table through `PT_ARM_EXIDX`, not the section header.
fn table<'a>(file: &'a object::File<'a>, mem: &Mem<'a>) -> Result<Option<(u64, &'a [u8])>, &'static str> {
    if let Some(section) = file.section_by_name(".ARM.exidx") {
        if section.address() != 0 {
            let data = section.data().map_err(|_| MALFORMED)?;
            return Ok(Some((section.address(), data)));
        }
    }
    let segment = match file {
        object::File::Elf32(elf) => segment(elf),
        object::File::Elf64(elf) => segment(elf),
        _ => None,
    };
    let Some((at, size)) = segment else { return Ok(None) };
    let data = usize::try_from(size).ok().and_then(|size| mem.read(at, size)).ok_or(MALFORMED)?;
    Ok(Some((at, data)))
}

fn segment<'a, Elf: FileHeader>(elf: &object::read::elf::ElfFile<'a, Elf, &'a [u8]>) -> Option<(u64, u64)> {
    let endian = elf.endian();
    elf.elf_program_headers()
        .iter()
        .find(|header| header.p_type(endian) == PT_ARM_EXIDX)
        .map(|header| (header.p_vaddr(endian).into(), header.p_filesz(endian).into()))
}

/// What the entry whose second word is `word` (at `at`) states for the function
/// `[start, end)`.
pub(super) fn cover(mem: &Mem, word: u32, at: u64, (start, end): (u64, u64), little: bool) -> Cover {
    if word == EXIDX_CANTUNWIND {
        return Cover::Never;
    }
    if word & 0x8000_0000 != 0 {
        // Inline: only personality routine 0 fits, and it holds no descriptor.
        return if (word >> 24) & 0x0f == 0 { Cover::Never } else { Cover::Unknown(PERSONALITY) };
    }
    let entry = prel31(word, at);
    let Some(first) = mem.word(entry, 4, little).map(|w| w as u32) else { return Cover::Unknown(MALFORMED) };
    if first & 0x8000_0000 != 0 {
        let descriptors = match (first >> 24) & 0x0f {
            0 => entry + 4,
            1 | 2 => entry + 4 + 4 * u64::from((first >> 16) & 0xff),
            _ => return Cover::Unknown(PERSONALITY),
        };
        return match mem.word(descriptors, 4, little) {
            Some(0) => Cover::Never,
            Some(_) => Cover::Unknown(DESCRIPTORS),
            None => Cover::Unknown(MALFORMED),
        };
    }
    let Some(count) = mem.word(entry + 4, 4, little).map(|w| (w >> 24) & 0xff) else {
        return Cover::Unknown(MALFORMED);
    };
    let lsda = entry + 8 + 4 * count;
    lsda_cover(mem, lsda, (start, end.saturating_sub(start)), 4, little)
}

/// Read the image's `.ARM.exidx` into `regions`.
pub(super) fn read(file: &object::File, mem: &Mem, regions: &mut Vec<Region>) -> Result<(), &'static str> {
    let Some((base, data)) = table(file, mem)? else { return Ok(()) };
    entries(base, data, file.is_little_endian(), mem, regions)
}

/// The regions of the `.ARM.exidx` table `data` at `base`.
fn entries(base: u64, data: &[u8], little: bool, mem: &Mem, regions: &mut Vec<Region>) -> Result<(), &'static str> {
    if data.len() % 8 != 0 {
        return Err(MALFORMED);
    }
    let mut rows: Vec<(u64, u32, u64)> = Vec::with_capacity(data.len() / 8);
    for (i, pair) in data.chunks_exact(8).enumerate() {
        let at = base + 8 * i as u64;
        let first = super::mem::word(&pair[..4], little) as u32;
        let second = super::mem::word(&pair[4..], little) as u32;
        if first & 0x8000_0000 != 0 {
            return Err(MALFORMED);
        }
        rows.push((prel31(first, at) & !1, second, at + 4));
    }
    // The unwinder binary-searches the table as it lies (libgcc's
    // `search_EIT_table`, libunwind's `EHABISectionUpperBound`), so an entry's
    // code runs to the next entry in table order; a table that is not sorted
    // gives it other ranges than sorting would.
    if rows.windows(2).any(|pair| pair[0].0 > pair[1].0) {
        return Err(MALFORMED);
    }
    for (i, &(start, word, at)) in rows.iter().enumerate() {
        let end = match rows.get(i + 1) {
            Some(&(next, _, _)) => next,
            // libgcc and libunwind run the last entry to the top of the address
            // space, across every executable section after it.
            None => 1 << 32,
        };
        if end <= start {
            continue;
        }
        regions.push(Region { start, end, cover: cover(mem, word, at, (start, end), little) });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `.ARM.exidx` at 0x9000 from `(function, second word)` rows.
    fn exidx(rows: &[(u64, u32)]) -> Vec<u8> {
        let mut data = Vec::new();
        for (i, &(function, second)) in rows.iter().enumerate() {
            let at = 0x9000 + 8 * i as u64;
            data.extend_from_slice(&((function.wrapping_sub(at) as u32) & 0x7fff_ffff).to_le_bytes());
            data.extend_from_slice(&second.to_le_bytes());
        }
        data
    }

    /// The unwinder binary-searches the table as it lies, so a table out of
    /// order gives an entry other code than sorting it would.
    #[test]
    fn a_table_out_of_order_is_refused() {
        let data = exidx(&[(0x8000, EXIDX_CANTUNWIND), (0x8080, EXIDX_CANTUNWIND), (0x8040, EXIDX_CANTUNWIND)]);
        let mut regions = Vec::new();
        assert_eq!(entries(0x9000, &data, true, &Mem::default(), &mut regions), Err(MALFORMED));
    }

    /// libgcc and libunwind run the last entry to the top of the address space,
    /// across every executable section after the one it starts in: no extent of
    /// the image enters the reader, so none can clip it. The address 0x2_0000
    /// stands for code in a later executable section.
    #[test]
    fn the_last_entry_runs_to_the_top_of_the_address_space() {
        let data = exidx(&[(0x8000, EXIDX_CANTUNWIND), (0x8040, 0x80b0_b0b0)]);
        let mut regions = Vec::new();
        entries(0x9000, &data, true, &Mem::default(), &mut regions).unwrap();
        let spans: Vec<(u64, u64)> = regions.iter().map(|region| (region.start, region.end)).collect();
        assert_eq!(spans, vec![(0x8000, 0x8040), (0x8040, 1 << 32)]);
        let last = regions.last().unwrap();
        assert!((last.start..last.end).contains(&0x2_0000));
    }

    /// A table the image names but whose bytes lie outside the file is refused,
    /// not read as absent: the unwinder finds it through `PT_ARM_EXIDX`, not the
    /// section header (glibc's `_dl_find_object`, libunwind's phdr callback).
    #[test]
    fn a_table_whose_bytes_cannot_be_read_is_refused() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/armlibcmain_got_le32");
        let mut bytes = std::fs::read(&path).unwrap();
        let file = object::File::parse(&bytes[..]).unwrap();
        assert_eq!(read(&file, &Mem::new(&file), &mut Vec::new()), Ok(()));
        let index = file.section_by_name(".ARM.exidx").unwrap().index().0;
        // ELF32: e_shoff at 0x20, 40-byte section headers, sh_offset at +0x10.
        let at = u32::from_le_bytes(bytes[0x20..0x24].try_into().unwrap()) as usize + 40 * index + 0x10;
        bytes[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let file = object::File::parse(&bytes[..]).unwrap();
        assert_eq!(read(&file, &Mem::new(&file), &mut Vec::new()), Err(MALFORMED));
    }

    /// A table high in the address space names code low in it: the unwinder
    /// adds a prel31 offset in 32 bits, so the sum wraps.
    #[test]
    fn a_prel31_offset_wraps_at_the_top_of_the_address_space() {
        let base = 0xf000_0100u64;
        let mut data = Vec::new();
        for (i, function) in [0x8000u64, 0x8040].into_iter().enumerate() {
            let at = base + 8 * i as u64;
            data.extend_from_slice(&((function.wrapping_sub(at) as u32) & 0x7fff_ffff).to_le_bytes());
            data.extend_from_slice(&EXIDX_CANTUNWIND.to_le_bytes());
        }
        let mut regions = Vec::new();
        entries(base, &data, true, &Mem::default(), &mut regions).unwrap();
        let spans: Vec<(u64, u64)> = regions.iter().map(|region| (region.start, region.end)).collect();
        assert_eq!(spans, vec![(0x8000, 0x8040), (0x8040, 1 << 32)]);
    }

    #[test]
    fn prel31_sign_extends() {
        assert_eq!(prel31(0x7fff_fffc, 0x1000), 0x1000 - 4);
        assert_eq!(prel31(0x10, 0x1000), 0x1010);
    }

    #[test]
    fn cantunwind_and_inline_compact_entries_resume_nothing() {
        let mem = Mem::default();
        assert_eq!(cover(&mem, EXIDX_CANTUNWIND, 0x9004, (0x1000, 0x1040), true), Cover::Never);
        assert_eq!(cover(&mem, 0x80b0_b0b0, 0x9004, (0x1000, 0x1040), true), Cover::Never);
        assert_eq!(cover(&mem, 0x81b0_b0b0, 0x9004, (0x1000, 0x1040), true), Cover::Unknown(PERSONALITY));
    }

    #[test]
    fn an_extab_compact_entry_with_an_empty_descriptor_list_resumes_nothing() {
        // pr1 with one extra opcode word, then the terminating zero word.
        let mut extab = Vec::new();
        extab.extend_from_slice(&0x8101_b0b0u32.to_le_bytes());
        extab.extend_from_slice(&0xb0b0_b0b0u32.to_le_bytes());
        extab.extend_from_slice(&0u32.to_le_bytes());
        let mem = Mem::from_spans(vec![(0xa000, &extab[..])]);
        // The entry word at 0x9004 points 0xa000 - 0x9004 ahead.
        assert_eq!(cover(&mem, 0xa000 - 0x9004, 0x9004, (0x1000, 0x1040), true), Cover::Never);
        let mut with = extab.clone();
        with[8] = 1;
        let mem = Mem::from_spans(vec![(0xa000, &with[..])]);
        assert_eq!(cover(&mem, 0xa000 - 0x9004, 0x9004, (0x1000, 0x1040), true), Cover::Unknown(DESCRIPTORS));
    }

    #[test]
    fn a_generic_entry_reads_the_lsda_after_its_opcodes() {
        // personality prel31 (any), opcode count word (0 extra words), then the LSDA.
        let mut extab = Vec::new();
        extab.extend_from_slice(&0x0000_1000u32.to_le_bytes());
        extab.extend_from_slice(&0x00b0_b0b0u32.to_le_bytes());
        extab.extend_from_slice(&[0xff, 0xff, 0x01, 0x04, 0x08, 0x04, 0x20, 0x01]);
        let mem = Mem::from_spans(vec![(0xa000, &extab[..])]);
        assert_eq!(
            cover(&mem, 0xa000 - 0x9004, 0x9004, (0x1000, 0x1040), true),
            Cover::Sites(vec![super::super::Site { start: 0x1008, end: 0x100c, at: 0x1020, cleanup: false }])
        );
    }
}
