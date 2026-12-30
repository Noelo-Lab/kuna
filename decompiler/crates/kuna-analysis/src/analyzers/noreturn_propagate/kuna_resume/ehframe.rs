//! `.eh_frame`: each FDE's code range and, through its LSDA, the landing pad of
//! each of its call sites.
//!
//! Found by its section (`.eh_frame`, Mach-O `__eh_frame`), or, in an ELF image
//! without section headers, through `PT_GNU_EH_FRAME`'s `.eh_frame_hdr`, whose
//! `eh_frame_ptr` the runtime unwinder follows too. Every FDE is parsed on its
//! own, so a record that does not parse costs only the knowledge of what it
//! covers: the addresses no FDE covers are then unknown, not "none".

use gimli::UnwindSection;
use object::read::elf::{FileHeader, ProgramHeader};
use object::{Object, ObjectSection};

use super::mem::Mem;
use super::{lsda, Cover, Region};

/// The refusal for an address outside every FDE when some FDE did not parse.
pub(super) const INCOMPLETE: &str = "an .eh_frame record does not parse, so the unwind data of its code is unknown";

/// The refusal for an ELF image whose `.eh_frame` kuna cannot find.
pub(super) const UNLOCATED: &str = "it has no section table and no readable PT_GNU_EH_FRAME, so kuna cannot find its .eh_frame";

/// The refusal for an `.eh_frame` section whose bytes kuna cannot read.
pub(super) const UNREADABLE: &str = "it names an .eh_frame (a section or PT_GNU_EH_FRAME) whose bytes kuna cannot read, so its FDEs are unknown";

const PT_GNU_EH_FRAME: u32 = 0x6474_e550;

type Slice<'a> = gimli::EndianSlice<'a, gimli::RunTimeEndian>;

/// The `.eh_frame` section. A PE section header holds 8 bytes of a name, and the
/// string table with the rest goes when the image is stripped.
fn section<'a, 'f>(file: &'f object::File<'a>) -> Option<object::Section<'a, 'f>> {
    let cut = || file.section_by_name(".eh_fram").filter(|_| file.format() == object::BinaryFormat::Pe);
    file.section_by_name(".eh_frame").or_else(cut)
}

/// A located `.eh_frame`.
pub(super) struct EhFrame<'a> {
    data: &'a [u8],
    bases: gimli::BaseAddresses,
    endian: gimli::RunTimeEndian,
    address_size: u8,
}

impl<'a> EhFrame<'a> {
    pub(super) fn find(file: &'a object::File<'a>, mem: &Mem<'a>) -> Option<EhFrame<'a>> {
        let endian = if file.is_little_endian() { gimli::RunTimeEndian::Little } else { gimli::RunTimeEndian::Big };
        let address_size = if file.is_64() { 8 } else { 4 };
        let (vma, data) = match section(file) {
            Some(section) if section.address() != 0 => (section.address(), section.data().ok()?),
            _ => {
                let vma = header_frame(file, mem)?;
                (vma, mem.tail(vma)?)
            }
        };
        if data.is_empty() {
            return None;
        }
        let mut bases = gimli::BaseAddresses::default().set_eh_frame(vma);
        if let Some(text) = file.section_by_name(".text") {
            bases = bases.set_text(text.address());
        }
        if let Some(got) = file.section_by_name(".got") {
            bases = bases.set_got(got.address());
        }
        Some(EhFrame { data, bases, endian, address_size })
    }

    fn section(&self) -> gimli::EhFrame<Slice<'a>> {
        let mut section = gimli::EhFrame::new(self.data, self.endian);
        section.set_address_size(self.address_size);
        section
    }

    /// Push a region per FDE onto `out`; false when a record did not parse.
    pub(super) fn regions(&self, mem: &Mem, ptr: usize, little: bool, out: &mut Vec<Region>) -> bool {
        let little_data = matches!(self.endian, gimli::RunTimeEndian::Little);
        let read = |at: usize| -> Option<u32> {
            let b = self.data.get(at..at.checked_add(4)?)?;
            Some(super::mem::word(b, little_data) as u32)
        };
        let mut complete = true;
        let mut at = 0usize;
        while at + 4 <= self.data.len() {
            let Some(length) = read(at) else { break };
            if length == 0 {
                break;
            }
            let (body, length) = if length == u32::MAX {
                let Some(bytes) = self.data.get(at + 4..at + 12) else {
                    complete = false;
                    break;
                };
                (at + 12, super::mem::word(bytes, little_data) as usize)
            } else {
                (at + 4, length as usize)
            };
            let Some(next) = body.checked_add(length).filter(|&end| end <= self.data.len()) else {
                complete = false;
                break;
            };
            match read(body) {
                Some(0) => {}
                Some(_) => match self.region_at(at, mem, ptr, little) {
                    Some(region) => out.push(region),
                    None => complete = false,
                },
                None => complete = false,
            }
            at = next;
        }
        complete
    }

    /// The region the FDE at section offset `offset` states; `None` when it does
    /// not parse. A discarded FDE (no address, no length) states an empty region.
    pub(super) fn region_at(&self, offset: usize, mem: &Mem, ptr: usize, little: bool) -> Option<Region> {
        let section = self.section();
        let fde = section
            .fde_from_offset(&self.bases, gimli::EhFrameOffset(offset), |s, bases, o| s.cie_from_offset(bases, o))
            .ok()?;
        let start = fde.initial_address();
        let end = start.checked_add(fde.len())?;
        let cover = match fde.lsda() {
            None => Cover::Never,
            Some(pointer) => {
                let at = match pointer {
                    gimli::Pointer::Direct(at) => Some(at),
                    gimli::Pointer::Indirect(slot) => mem.word(slot, ptr, little),
                };
                match at {
                    None => Cover::Unknown(lsda::UNDECODED),
                    Some(0) => Cover::Never,
                    Some(at) => lsda_cover(mem, at, (start, fde.len()), ptr, little),
                }
            }
        };
        Some(Region { start, end, cover })
    }
}

/// The cover the LSDA at `at` gives the function `[start, start + len)`.
/// Every record read counts against the image's budget ([`Mem::spend`]), so
/// entries that all name one LSDA cannot multiply the work without bound.
pub(super) fn lsda_cover(mem: &Mem, at: u64, (start, len): (u64, u64), ptr: usize, little: bool) -> Cover {
    if mem.exhausted() {
        return Cover::Unknown(super::TOO_MANY);
    }
    let Some(data) = mem.tail(at) else { return Cover::Unknown(lsda::UNDECODED) };
    // Each record is charged before it is decoded, so a table that fails late
    // has paid for every record it read, and no table reads past the budget.
    match lsda::call_sites_counted(data, at, (start, len), ptr, little, &mut || mem.spend(1)) {
        Ok(sites) if sites.is_empty() => Cover::Never,
        Ok(sites) => Cover::Sites(sites),
        Err(reason) => Cover::Unknown(reason),
    }
}

/// Could this ELF image hold an `.eh_frame` that [`EhFrame::find`] cannot see?
/// Without a section table only `PT_GNU_EH_FRAME` points at it, and `gcc -static`
/// links without `--eh-frame-hdr`: its `crtbeginT.o` hands `.eh_frame` to the
/// unwinder at run time (`__register_frame_info`), so the FDEs are there but
/// unnamed.
pub(super) fn unlocated(file: &object::File) -> bool {
    file.format() == object::BinaryFormat::Elf && !file.sections().any(|section| section.address() != 0)
}

/// Does the image name an `.eh_frame` that kuna cannot read, where
/// [`EhFrame::find`] found none? A section whose bytes lie outside the file, or a
/// `PT_GNU_EH_FRAME` whose header or table does not read: the unwinder finds
/// the table through `PT_GNU_EH_FRAME` or its registration, not the section
/// header, so the FDEs may be there.
pub(super) fn unreadable(file: &object::File) -> bool {
    let section = section(file).is_some_and(|section| section.address() != 0 && section.data().is_err());
    let header = match file {
        object::File::Elf32(elf) => segment(elf, PT_GNU_EH_FRAME).is_some(),
        object::File::Elf64(elf) => segment(elf, PT_GNU_EH_FRAME).is_some(),
        _ => false,
    };
    section || header
}

/// `.eh_frame`'s address as `PT_GNU_EH_FRAME`'s `.eh_frame_hdr` names it.
fn header_frame(file: &object::File, mem: &Mem) -> Option<u64> {
    let hdr = match file {
        object::File::Elf32(elf) => segment(elf, PT_GNU_EH_FRAME),
        object::File::Elf64(elf) => segment(elf, PT_GNU_EH_FRAME),
        _ => None,
    }?;
    let bytes = mem.read(hdr, 4)?;
    if bytes[0] != 1 {
        return None;
    }
    let enc = bytes[1];
    let field = hdr + 4;
    let little = file.is_little_endian();
    let ptr = if file.is_64() { 8 } else { 4 };
    let (size, signed) = match enc & 0x0f {
        0x00 => (ptr, false),
        0x03 => (4, false),
        0x04 => (8, false),
        0x0b => (4, true),
        0x0c => (8, true),
        _ => return None,
    };
    let raw = mem.word(field, size, little)?;
    let value = if signed && size == 4 { raw as u32 as i32 as i64 as u64 } else { raw };
    match enc & 0x70 {
        0x00 => Some(value),
        0x10 => Some(field.wrapping_add(value)),
        0x30 => Some(hdr.wrapping_add(value)),
        _ => None,
    }
}

fn segment<'a, Elf: FileHeader>(elf: &object::read::elf::ElfFile<'a, Elf, &'a [u8]>, kind: u32) -> Option<u64> {
    let endian = elf.endian();
    elf.elf_program_headers()
        .iter()
        .find(|header| header.p_type(endian) == kind)
        .map(|header| header.p_vaddr(endian).into())
}
