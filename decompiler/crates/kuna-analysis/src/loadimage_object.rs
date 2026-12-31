//! Real-ELF [`LoadImage`] backend (W11, item `w11-elf-loader`) — the kuna
//! analog of `decompiler/cpp/loadimage_bfd.{cc,hh}` (`LoadImageBfd`, the GNU
//! BFD-backed loader used by the C++ console for real binaries).
//!
//! ## Why a substitution, not a transcription
//!
//! `LoadImageBfd` links the GNU BFD library (GPL-3, *excluded from the upstream
//! build* — see the `loadimage_bfd.cc` header note).  The kuna Rust port cannot
//! carry a GPL-3 link dependency into an Apache-2.0 tree, so per the plan's
//! dependency-substitution LOSS the BFD object model is replaced by the
//! permissively-licensed [`object`] crate (read-only ELF parsing).  The
//! *semantics* of the C++ `LoadImage` interface are preserved exactly; only the
//! object-file backend differs.  See `docs/rust-port/losses.md`.
//!
//! ## Faithful semantics (vs `loadimage_bfd.cc`)
//!
//! - `loadFill(ptr,size,addr)` reproduces the BFD loader byte-for-byte: a
//!   512-byte read buffer (`bufoffset`/`bufsize`/`buffer`), the same
//!   `findSection`-style "containing segment, else closest-greater segment"
//!   walk, the same gap zero-fill (`memset` to the next segment), the same
//!   "initial address not mapped -> `break` -> DataUnavailError" contract, and
//!   the same final `memcpy` of the requested window out of the buffer.  The
//!   *unit* of mapping is the ELF **loadable segment** (`PT_LOAD`, the bytes
//!   actually present in RAM at run time) rather than a BFD `asection`; this is
//!   the faithful choice for a real process image (BFD's section vmas and the
//!   `PT_LOAD` vmas coincide for the code/data a decompiler reads, and segments
//!   are what the loader maps).
//! - `getArchType()` returns the SLEIGH **language id** for the ELF machine
//!   (e.g. `x86:LE:64:default:gcc`).  C++ `LoadImageBfd::getArchType` returns a
//!   BFD-internal `"<printable>:<target>"` string that the Ghidra Java side
//!   re-maps; kuna has no such map, so the loader resolves the language id
//!   directly off the ELF header (machine + endianness + class), which is
//!   exactly what `SleighArchitecture::resolveArchitecture` consumes.  The
//!   compiler field (`:gcc`) is the System V/Linux default (the only ABI a bare
//!   ELF identifies); other ABIs are a hook.
//! - `adjustVma(adjust)` shifts every segment/section/symbol vma by
//!   `addressToByte(adjust,wordsize)`, exactly as `LoadImageBfd::adjustVma`
//!   walks `thebfd->sections` adding the byte-scaled adjustment.
//! - `openSymbols`/`getNextSymbol` iterate function symbols (BFD `BSF_FUNCTION`
//!   with a non-null name -> [`object::SymbolKind::Text`] with a non-empty
//!   name), reporting `(name, address)` in symbol-table order.
//! - `openSectionInfo`/`getNextSection` and `getReadonly` walk the ELF sections
//!   with the BFD flag translation (`SEC_ALLOC`/`SEC_LOAD`/`SEC_READONLY`/
//!   `SEC_CODE`/`SEC_DATA` -> [`section_flags`]).
//!
//! ## Scope (PARTIAL)
//!
//! Machine -> language-id mapping is wired for the common Linux/SysV ELF
//! machines kuna ships a `.sla` for (x86 32/64, ARM/AArch64, MIPS, PPC, SPARC,
//! RISC-V).  An unmapped machine surfaces a `LowlevelError` naming the machine
//! (the caller falls back to an explicit `--target`).  Non-ELF object formats
//! (PE/Mach-O) are a hook — this loader is ELF-only, matching the W11 task.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use object::read::{Object, ObjectSection, ObjectSegment, ObjectSymbol};
use object::{Architecture, SegmentFlags, SymbolKind};

use kuna_base::address::{Address, RangeList};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;
use kuna_base::types::Wrap;

use kuna_sleigh::kuna_sharedbytes::{restore_window, windowed_load_fill};
use kuna_sleigh::loadimage::{
    section_flags, ImageBytes, LoadImage, LoadImageFunc, LoadImageSection, IMAGE_WINDOW_BYTES,
};

use kuna_decomp::kuna_symbolnamechars::{sanitize_symbol_name_bytes, symbolnamechars_mode, NameChars};

use crate::kuna_namesource::{NameOrigin, NameSource};

/// Default read-buffer size (C++ `LoadImageBfd::bufsize`, `loadimage_bfd.cc:36`).
const BUFSIZE: usize = IMAGE_WINDOW_BYTES;

/// The `(addr, name)` pairs of `aliases` that neither `primary` nor an earlier
/// alias already carries.
fn distinct_aliases(primary: &[FuncSym], aliases: Vec<FuncSym>) -> Vec<FuncSym> {
    let mut known: HashSet<(u64, Vec<u8>)> =
        primary.iter().map(|s| (s.addr, s.name.clone())).collect();
    aliases.into_iter().filter(|s| known.insert((s.addr, s.name.clone()))).collect()
}

/// The symbols of `aliases` whose `(addr, spelling)` neither `primary` nor an
/// earlier alias already carries, the spelling being the table's own
/// ([`FuncSym::spelling`]). [`distinct_aliases`] keeps one symbol per name,
/// and identical-code folding puts one generic function's instances at one
/// address under spellings the loader names alike: Rust's
/// `RawVec<T,A>::grow_one` instances differ only in their hash.
fn distinct_alias_spellings<'a>(primary: &[FuncSym], aliases: impl IntoIterator<Item = &'a FuncSym>) -> Vec<FuncSym> {
    let mut known: std::collections::BTreeSet<(u64, &[u8])> =
        primary.iter().map(|s| (s.addr, s.spelling())).collect();
    aliases.into_iter().filter(|s| known.insert((s.addr, s.spelling()))).cloned().collect()
}

/// Demangle a loader funcsym name (the kuna analog of Ghidra's
/// `GnuDemanglerAnalyzer`; see [`crate::demangle`]).  Applied to every
/// `.symtab` / PLT / `.dynsym` name *after* `@VERSION` stripping and *before* it
/// is installed as a `FunctionSymbol`, so `_ZN3foo3barEv` -> `foo::bar` and
/// kuna's `::`-namespace splitter nests the call.  Operates on the byte-string
/// name: a non-UTF-8 name (or one that is not a recognized mangled symbol) is
/// returned unchanged.  Reduces to the qualified name only (no signature /
/// template args), which is a hard requirement of the scope splitter.
///
/// (kuna `symbolnamechars`, GH-340) The character sanitizer runs LAST, on the
/// reduced name: before it, `safe`'s byte pass would be looking at the mangled
/// `_ZN…` envelope rather than at what actually reaches emitted C, and `ident`
/// would fold the demangler's own output twice.  It still runs before
/// `find_create_scope_from_symbol_name`, so the sanitizer and `symbolnamerepair`
/// never contend over the same empty component.
/// The raw name of the function that GCC or LLVM hot/cold splitting cut the
/// part `raw` from: `f` for `f.cold` or `f.cold.1`, `_ZN1n1fEv` for
/// `_ZN1n1fEv.cold`.
pub fn split_part_parent(raw: &[u8]) -> Option<&[u8]> {
    let numbered = raw.windows(6).rposition(|w| w == b".cold.").filter(|&at| {
        let digits = &raw[at + 6..];
        !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
    });
    let at = numbered.or_else(|| raw.ends_with(b".cold").then(|| raw.len() - 5))?;
    (at > 0).then(|| &raw[..at])
}

/// Pair each split part with the defined function symbols named as its
/// parent, reading the symbol table again only when a part exists.
fn resolve_split_parts(
    file: &object::File,
    parts: Vec<(u64, Vec<u8>)>,
    code_address: impl Fn(u64) -> u64,
) -> Vec<(u64, u64)> {
    if parts.is_empty() {
        return Vec::new();
    }
    let mut parents: kuna_decomp::kuna_fasthash::FxHashMap<&[u8], Vec<u64>> =
        parts.iter().map(|(_, parent)| (parent.as_slice(), Vec::new())).collect();
    for sym in file.symbols() {
        if sym.kind() != SymbolKind::Text || sym.is_undefined() {
            continue;
        }
        let Ok(name) = sym.name_bytes() else { continue };
        let name = match name.iter().position(|&b| b == b'@') {
            Some(at) if name.first() != Some(&b'?') => &name[..at],
            _ => name,
        };
        if let Some(entries) = parents.get_mut(name) {
            entries.push(code_address(sym.address()));
        }
    }
    let mut out: Vec<(u64, u64)> = parts
        .iter()
        .flat_map(|(part, parent)| parents[parent.as_slice()].iter().map(move |&entry| (*part, entry)))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn demangle_funcsym_name(name: Vec<u8>, mode: NameChars) -> Vec<u8> {
    demangled_symbol_name(name, mode, crate::demangle::demangle_name)
}

/// `name` as `demangle` spells it, or its raw bytes when it is not a textual or
/// recognized mangled name, through the `symbolnamechars` byte pass.
fn demangled_symbol_name(name: Vec<u8>, mode: NameChars, demangle: fn(&str) -> Option<String>) -> Vec<u8> {
    let name = match std::str::from_utf8(&name) {
        Ok(s) => match demangle(s) {
            Some(d) => d.into_bytes(),
            None => name,
        },
        Err(_) => name, // not a textual symbol; leave the raw bytes
    };
    match sanitize_symbol_name_bytes(&name, mode) {
        std::borrow::Cow::Borrowed(_) => name,
        std::borrow::Cow::Owned(v) => v,
    }
}

/// One loadable region of the image (the analog of a BFD `asection` for the
/// purpose of [`SegmentBytes::find_section`]/`loadFill`): a vma, the bytes
/// that live there, and BFD-style section flags.
#[derive(Debug)]
enum SegmentData {
    Owned(Vec<u8>),
    Shared { image: crate::image_bytes::ImageBytes, start: usize, end: usize },
}

impl SegmentData {
    fn from_slice(data: &[u8], image: Option<&crate::image_bytes::ImageBytes>) -> Self {
        if let Some(image) = image {
            let start = (data.as_ptr() as usize).checked_sub(image.as_ptr() as usize);
            if let Some(start) = start.filter(|&start| {
                start <= image.len() && data.len() <= image.len() - start
            }) {
                return Self::Shared {
                    image: image.clone(),
                    start,
                    end: start + data.len(),
                };
            }
        }
        Self::Owned(data.to_vec())
    }

    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(data) => data,
            Self::Shared { image, start, end } => &image[*start..*end],
        }
    }

    fn make_owned(&mut self) -> &mut Vec<u8> {
        if let Self::Shared { .. } = self {
            *self = Self::Owned(self.as_slice().to_vec());
        }
        let Self::Owned(data) = self else { unreachable!() };
        data
    }

    fn len(&self) -> usize {
        self.as_slice().len()
    }
}

impl From<Vec<u8>> for SegmentData {
    fn from(data: Vec<u8>) -> Self {
        Self::Owned(data)
    }
}

#[derive(Debug)]
struct Segment {
    /// Permissions from the program header that supplied the file data.
    flags: Option<u32>,
    /// Virtual address the bytes map to (C++ `asection::vma`).
    vma: u64,
    /// The bytes present at `vma`, shared from the input image until a relocation
    /// or assertion writes this segment (the C++ `secsize` is `data.len()`).
    data: SegmentData,
    /// (kuna, `pe-zero-filled-data`) The segment's RAM footprint — ELF
    /// `p_memsz`, PE `VirtualSize`, Mach-O `vmsize` — which may exceed the file
    /// extent in [`Self::data`]. The excess is the `.bss`-style zero-filled
    /// tail: mapped memory the file does not back, which the loader must still
    /// hand out as zeroes rather than as a hole. Recorded only for a segment the
    /// image marks as data, and clamped at construction so a tail never reaches
    /// into the next segment.
    memsz: u64,
}

impl Segment {
    /// A segment whose file data is its whole RAM footprint.
    fn file_backed(vma: u64, data: Vec<u8>) -> Segment {
        let memsz = data.len() as u64; // cast: segment byte count
        Segment { vma, data: data.into(), memsz, flags: None }
    }

    /// The mapped extent at [`Self::vma`] — the file data plus any zero-filled
    /// RAM tail. Never shorter than the file extent.
    fn mapped_size(&self) -> u64 {
        self.memsz.max(self.data.len() as u64) // cast: segment byte count
    }
}

/// Trim every segment's zero-filled tail so it stops at the next segment's vma.
///
/// `segments` must already be vma-sorted. Only the tail is trimmed: a segment's
/// own file extent is left alone, so a layout that stacks several segments at
/// one address (a COFF object read through the linked path) maps exactly what it
/// mapped before.
fn clamp_virtual_tails(segments: &mut [Segment]) {
    for i in 0..segments.len() {
        let Some(next) = segments.get(i + 1).map(|s| s.vma) else {
            continue;
        };
        let seg = &mut segments[i];
        let room = next.saturating_sub(seg.vma);
        seg.memsz = seg.memsz.min(room).max(seg.data.len() as u64); // cast: byte count
    }
}

/// (kuna) The image's mapped bytes: the vma-sorted segment list and the
/// byte-serving routines over it.
///
/// Split out of [`ObjectLoadImage`] so the bytes can outlive one reader and be
/// read from another thread ([`ImageBytes`]). Every read of image bytes -- the
/// loader's own `load_fill` included -- goes through this one implementation, so
/// a second reader cannot drift from the first.
///
/// Written only at load time, before any share exists; [`ObjectLoadImage`] holds
/// it behind an `Arc` and requires sole ownership at each write site.
#[derive(Debug)]
struct SegmentBytes {
    segments: Vec<Segment>,
}

impl SegmentBytes {
    /// Find the segment containing `offset`, or the closest segment above it
    /// (C++ `LoadImageBfd::findSection`, `loadimage_bfd.cc:99`).  Returns the
    /// index into [`Self::segments`] and the segment size, or `None` for "no
    /// segment at or above `offset`" (the C++ null `champ`).
    ///
    /// The size is the segment's *mapped* extent ([`Segment::mapped_size`]), so
    /// an address in a zero-filled RAM tail resolves to the segment that maps
    /// it instead of falling through to the "closest above" scan.
    fn find_section(&self, offset: u64) -> Option<(usize, u64)> {
        // First pass: the segment that actually contains `offset`.
        for (i, s) in self.segments.iter().enumerate() {
            let start = s.vma;
            let secsize = s.mapped_size();
            let stop = start.wadd(secsize);
            // C++ uses raw `<`/`>=`; a
            // wrapped stop (segment at the top of the space) cannot occur for a
            // real ELF, matching the BFD assumption.
            if offset >= start && offset < stop {
                return Some((i, secsize));
            }
        }
        // Second pass: the closest segment strictly above `offset` (segments are
        // vma-sorted, so the first such is the closest — the C++ `champ` scan).
        for (i, s) in self.segments.iter().enumerate() {
            if s.vma > offset {
                return Some((i, s.mapped_size()));
            }
        }
        None
    }

    /// Copy `len` bytes out of segment `idx` starting at file-relative
    /// `seg_off` into `dst` (the C++ `bfd_get_section_contents`).  A read past
    /// the segment's file data zero-fills the remainder (a `.bss`-style RAM tail
    /// whose bytes BFD would report as zero).
    fn copy_segment(&self, idx: usize, seg_off: u64, dst: &mut [u8]) {
        let data = self.segments[idx].data.as_slice();
        for (i, b) in dst.iter_mut().enumerate() {
            let pos = seg_off.wadd(i as u64); // cast: small loop index
            *b = data.get(pos as usize).copied().unwrap_or(0); // cast: pos within data here
        }
    }
}

impl ImageBytes for SegmentBytes {
    /// Fill `dst` with the image bytes starting at address `start`, zero-filling
    /// any part of the span no segment maps (a `.bss`-style RAM tail, or a hole
    /// between two segments).  This is the body of the C++
    /// `LoadImageBfd::loadFill` read loop, lifted out so it can fill either the
    /// staging buffer or the caller's slice directly.
    ///
    /// Returns the number of bytes it could not fill: `0` on success, and
    /// `dst.len()` when the very first byte is unmapped (the C++ `offset == 0`
    /// break, which is the only failure the loop reports).  The loop counter is
    /// a `usize` rather than the C++ `int4`, so a span longer than 2 GiB is
    /// still counted correctly instead of wrapping negative.
    fn fill_span(&self, dst: &mut [u8], start: u64) -> usize {
        let mut offset: usize = 0;
        let mut cursize: usize = dst.len();
        let mut curaddr = start;

        while cursize > 0 {
            let Some((idx, secsize)) = self.find_section(curaddr) else {
                if offset == 0 {
                    break; // Initial address not mapped
                }
                // Fill the rest with zero.
                dst[offset..].fill(0);
                return 0;
            };
            let seg_vma = self.segments[idx].vma;
            let readsize: usize;
            if seg_vma > curaddr {
                // No section matches at curaddr: zeroes to the next section.
                if offset == 0 {
                    break; // Initial address not mapped
                }
                readsize = (seg_vma - curaddr).min(cursize as u64) as usize;
                dst[offset..offset + readsize].fill(0);
            } else {
                let avail = seg_vma.wadd(secsize).wsub(curaddr);
                readsize = avail.min(cursize as u64) as usize;
                let seg_off = curaddr - seg_vma; // file-relative read offset
                self.copy_segment(idx, seg_off, &mut dst[offset..offset + readsize]);
            }
            offset += readsize;
            cursize -= readsize;
            curaddr = curaddr.wadd(readsize as u64);
        }
        cursize
    }


    fn mapped_covers(&self, lo: u64, hi: u64) -> bool {
        let mut cur = lo;
        while cur < hi {
            // The furthest mapped extent of every segment that contains `cur`:
            // segments may stack at one vma (a COFF object read through the
            // linked path), so the first hit is not necessarily the best.
            let mut reach: Option<u64> = None;
            for s in &self.segments {
                let stop = s.vma.wadd(s.mapped_size());
                if cur >= s.vma && cur < stop {
                    reach = Some(match reach {
                        Some(r) => r.max(stop),
                        None => stop,
                    });
                }
            }
            match reach {
                Some(stop) if stop > cur => cur = stop,
                _ => return false,
            }
        }
        true
    }

    /// The file data only: a zero-filled tail is mapped but not supplied.
    fn supplied_covers(&self, lo: u64, hi: u64) -> bool {
        let mut at = lo;
        while at < hi {
            let Some((index, _)) = self.find_section(at) else { return false };
            let segment = &self.segments[index];
            let size = segment.data.len() as u64; // cast: segment byte count
            if at.checked_sub(segment.vma).is_none_or(|offset| offset >= size) {
                return false;
            }
            at = segment.vma + size;
        }
        true
    }
}

/// (kuna) The access a load segment's format states for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SegmentAccess {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl SegmentAccess {
    /// What the PE loader maps the header page with where the image is
    /// page-aligned ([`pe_access_unstated`]): read-only. No permission word
    /// describes the page.
    const PE_HEADER: Self = Self { read: true, write: false, execute: false };
}

/// (kuna) One load segment as [`ObjectLoadImage::segment_records`] lists it:
/// its whole RAM footprint, and the access its format states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentRecord {
    pub vma: u64,
    pub size: u64,
    /// `None` for a permission word in a format [`segment_access`] does not
    /// model, and for every region of a PE image whose alignment leaves its
    /// access unstated ([`pe_access_unstated`]).
    pub access: Option<SegmentAccess>,
}

/// A load segment's access, from the format's own permission word: ELF
/// `p_flags`, Mach-O `initprot`, a PE section's `Characteristics`. `None` for
/// a word in a format this does not model.
fn segment_access(flags: SegmentFlags) -> Option<SegmentAccess> {
    let (read, write, execute) = match flags {
        SegmentFlags::Elf { p_flags, .. } => {
            (p_flags & object::elf::PF_R != 0, p_flags & object::elf::PF_W != 0, p_flags & object::elf::PF_X != 0)
        }
        SegmentFlags::MachO { initprot, .. } => (
            initprot & object::macho::VM_PROT_READ != 0,
            initprot & object::macho::VM_PROT_WRITE != 0,
            initprot & object::macho::VM_PROT_EXECUTE != 0,
        ),
        SegmentFlags::Coff { characteristics } => (
            characteristics & object::pe::IMAGE_SCN_MEM_READ != 0,
            characteristics & object::pe::IMAGE_SCN_MEM_WRITE != 0,
            characteristics & object::pe::IMAGE_SCN_MEM_EXECUTE != 0,
        ),
        _ => return None,
    };
    Some(SegmentAccess { read, write, execute })
}

/// (kuna) Whether no region of the PE image in `bytes` has a stated access.
/// When SectionAlignment is below 0x1000 or not a multiple of it, loaders map
/// a PE image with one protection or merge sections that share a page, so no
/// region's access is stated: the header's and every section's access is
/// unknown. Wine maps such an image flat, read, write and execute
/// (`IMAGE_FLAGS_ImageMappedFlat`), and ReactOS ORs the protections of the
/// sections that share a page (`MmspPageAlignSegments`), so neither the
/// Characteristics nor any one access is what the image runs with. `false` for
/// any other format.
fn pe_access_unstated(bytes: &[u8]) -> bool {
    use object::read::pe::{ImageNtHeaders, ImageOptionalHeader, PeFile32, PeFile64};
    let alignment = match object::FileKind::parse(bytes) {
        Ok(object::FileKind::Pe32) => {
            PeFile32::parse(bytes).ok().map(|pe| pe.nt_headers().optional_header().section_alignment())
        }
        Ok(object::FileKind::Pe64) => {
            PeFile64::parse(bytes).ok().map(|pe| pe.nt_headers().optional_header().section_alignment())
        }
        _ => return false,
    };
    alignment.is_none_or(|alignment| alignment < 0x1000 || alignment % 0x1000 != 0)
}

/// A load segment's [`section_flags`] bits, from its [`segment_access`] — the
/// segment-level counterpart of the per-format `section_bits`.
///
/// Execute permission is what the CODE bit means here; everything else mapped
/// is DATA, and a segment that cannot be written is READONLY. A permission word
/// in a format this does not model yields no bits, so a reader that keys on
/// CODE ignores the segment rather than guessing.
fn segment_bits(access: Option<SegmentAccess>) -> u32 {
    let Some(access) = access else { return 0 };
    let mut bits = if access.execute { section_flags::CODE } else { section_flags::DATA };
    if !access.write {
        bits |= section_flags::READONLY;
    }
    bits
}

/// One named section as format-neutral export metadata: the project README's
/// section table. `kind` is the parsed object's `SectionKind` rendered with
/// `Debug`, which is what the README printed from its own re-parse before the
/// loader carried the names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectSectionMetadata {
    pub name: String,
    pub vma: u64,
    pub size: u64,
    pub kind: String,
    /// Where the section's bytes start in the input file; `None` for a section
    /// with no file bytes (`.bss`) or a format that does not say.
    pub file_offset: Option<u64>,
    /// How many of the section's bytes the file holds from `file_offset` (a PE
    /// section's virtual size can exceed its raw data).
    pub file_size: Option<u64>,
    /// The loader's [`section_flags`] bits for the section.
    pub flags: u32,
}

impl ObjectSectionMetadata {
    /// The one place the `SectionKind` is rendered for export.
    pub fn new(
        name: &str,
        vma: u64,
        size: u64,
        kind: object::SectionKind,
        file_range: Option<(u64, u64)>,
        flags: u32,
    ) -> Self {
        Self {
            name: name.to_string(),
            vma,
            size,
            kind: format!("{kind:?}"),
            file_offset: file_range.map(|(offset, _)| offset),
            file_size: file_range.map(|(_, size)| size),
            flags,
        }
    }
}

/// One ELF section, for the `getNextSection`/`getReadonly` info walks (the BFD
/// `asection` list).
#[derive(Debug, Clone)]
struct SectionInfo {
    /// Section vma (C++ `asection::vma`).
    vma: u64,
    /// Section size (C++ `asection::size`).
    size: u64,
    /// kuna [`section_flags`] (the translated BFD `SEC_*` flags).
    flags: u32,
    /// (kuna) A load segment's access as its format states it
    /// ([`segment_access`]); `None` for a section, for a segment whose
    /// format's permission word is not modeled, and for every region of a PE
    /// image whose alignment leaves its access unstated ([`pe_access_unstated`]).
    access: Option<SegmentAccess>,
}

/// One function symbol (the BFD `BSF_FUNCTION` entries the loader iterates).
#[derive(Debug, Clone)]
struct FuncSym {
    /// Symbol vma (C++ `bfd_asymbol_value`).
    addr: u64,
    /// Symbol name (byte string, per the workspace marshal convention).
    name: Vec<u8>,
    /// The byte size the symbol table states (`st_size`); 0 when it states
    /// none or the symbol is synthetic (a PLT stub, an extern call target).
    size: u64,
    /// The table's own spelling when `name` is not it (demangled, sanitized,
    /// or a Mach-O name without its leading `_`); an ELF `@VERSION` suffix is
    /// never part of it.
    raw: Option<Vec<u8>>,
    /// What states the name.
    source: NameSource,
    /// The binding the symbol table states (`global`, `weak`, `local`,
    /// `unknown`); `None` where the entry is not a symbol-table symbol, or its
    /// table states none the loader reads.
    binding: Option<&'static str>,
}

impl FuncSym {
    /// A symbol-table function the table spells `spelling` (version stripped),
    /// named as the loader names functions ([`demangle_funcsym_name`]).
    fn read(addr: u64, spelling: Vec<u8>, size: u64, binding: Option<&'static str>, mode: NameChars) -> Self {
        let name = demangle_funcsym_name(spelling.clone(), mode);
        let raw = (name != spelling).then_some(spelling);
        FuncSym { addr, name, size, raw, source: NameSource::SymbolTable, binding }
    }

    /// The table's own spelling of the name.
    fn spelling(&self) -> &[u8] {
        self.raw.as_deref().unwrap_or(&self.name)
    }

    /// The loader's record of this symbol.
    fn record(&self) -> LoaderSymbol {
        let name = String::from_utf8_lossy(&self.name).into_owned();
        let raw = self.raw.as_ref().map(|raw| String::from_utf8_lossy(raw).into_owned());
        LoaderSymbol {
            addr: self.addr,
            size: self.size,
            origin: NameOrigin::spelled(self.source, &name, raw.unwrap_or_default()),
            name,
            binding: self.binding,
        }
    }
}

/// (kuna) One symbol the loader read, as [`ObjectLoadImage::func_symbol_records`]
/// and [`ObjectLoadImage::data_symbol_records`] list them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderSymbol {
    /// The symbol's address, rebased as [`ObjectLoadImage::func_symbols`] is.
    pub addr: u64,
    /// The name the loader installs.
    pub name: String,
    /// The byte size the table states; 0 when it states none.
    pub size: u64,
    /// What states the name, and the table's own spelling of it.
    pub origin: NameOrigin,
    /// The binding the table states (`global`, `weak`, `local`, `unknown`);
    /// `None` where the loader reads none.
    pub binding: Option<&'static str>,
}

/// (kuna) One import slot: the pointer word the loader binds to an import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSlotRecord {
    /// The slot's first byte.
    pub addr: u64,
    /// The slot's byte width.
    pub size: u64,
    /// The import the loader names the slot with, and what states that name;
    /// `None` for a slot whose import the loader does not name. The name is
    /// the one kuna installs (a Mach-O name without its leading `_`, an ELF
    /// name without its `@VERSION`), which [`ObjectLoadImage::import_stubs`]
    /// names a stub's import with too, so a stub joins its slot by it. The
    /// origin's [`NameOrigin::raw_name`] is the import table's own spelling
    /// (`_printf`).
    pub import: Option<(String, NameOrigin)>,
    /// The binding of the undefined symbol the import is (`global`, `weak`;
    /// an ELF dynamic symbol, a Mach-O `nlist`); `None` where the loader reads
    /// none (a PE import, a dyld shared cache image), where the image has no
    /// undefined symbol of that spelling (adb's `__Znwm` slot binds the
    /// image's own weak definition), or where two undefined symbols of that
    /// spelling state different ones.
    pub binding: Option<&'static str>,
}

/// (kuna) An import slot the loader names for its import.
#[derive(Debug, Clone)]
struct NamedSlot {
    addr: u64,
    width: u64,
    name: Vec<u8>,
    /// The table's spelling, when `name` is not it.
    raw: Option<Vec<u8>>,
    source: NameSource,
    binding: Option<&'static str>,
}

/// The binding of each undefined symbol an ELF image's dynamic symbol table or
/// a Mach-O image's symbol table holds, by the table's spelling (an ELF
/// `@VERSION` suffix dropped). A spelling undefined symbols of different
/// bindings share maps to `None`.
fn undefined_bindings(file: &object::File) -> HashMap<Vec<u8>, Option<&'static str>> {
    let mut out = HashMap::new();
    let (symbols, elf) = match file.format() {
        object::BinaryFormat::Elf => (file.dynamic_symbols(), true),
        object::BinaryFormat::MachO => (file.symbols(), false),
        _ => return out,
    };
    for sym in symbols.filter(|s| s.is_undefined()) {
        let Ok(name) = sym.name_bytes() else { continue };
        let name = if elf { crate::loader::elf_plt::strip_version(name) } else { name.to_vec() };
        if name.is_empty() {
            continue;
        }
        let binding = crate::kuna_namesource::symbol_binding(&sym);
        out.entry(name)
            .and_modify(|seen: &mut Option<&'static str>| {
                if *seen != Some(binding) {
                    *seen = None;
                }
            })
            .or_insert(Some(binding));
    }
    out
}

/// The binding each defined symbol of `file`'s symbol table states, by
/// `(address, spelling)`.
fn defined_bindings(file: &object::File) -> HashMap<(u64, Vec<u8>), &'static str> {
    file.symbols()
        .filter(|sym| !sym.is_undefined())
        .filter_map(|sym| {
            let name = sym.name_bytes().ok()?.to_vec();
            Some(((sym.address(), name), crate::kuna_namesource::symbol_binding(&sym)))
        })
        .collect()
}

/// Linked ELF definitions and import stubs at normalized code addresses, before
/// call naming combines them into the same function inventory.
#[derive(Debug, Clone, Default)]
pub struct ElfFunctionProvenance {
    pub definitions: HashSet<u64>,
    pub imports: HashSet<u64>,
    /// Defined functions visible to callers outside the linked image.
    exports: HashSet<u64>,
    /// The part of [`Self::exports`] a shared library exports with default
    /// visibility, which another object can interpose ([`elf_shared_library`]).
    interposable: HashSet<u64>,
    bound_import_stubs: HashSet<u64>,
    bound_import_slots: HashSet<u64>,
    /// Import stubs whose GOT destinations do not identify a single function.
    pub ambiguous_mips_stubs: HashSet<u64>,
    /// The MIPS imports whose symbol version binds them to glibc, by name.
    pub glibc_imports: std::collections::HashMap<u64, String>,
    /// The Thumb entry in front of an ARM PLT stub, to the stub.
    pub stub_entries: std::collections::HashMap<u64, u64>,
    /// The import stubs and slots whose import the file ties to no library that the
    /// built-in signatures describe ([`crate::loader::elf_plt::unproven_imports`]).
    pub unproven_imports: HashSet<u64>,
}

/// One **data** symbol: a defined `.symtab`/`.dynsym` `STT_OBJECT` entry (the BFD
/// `BSF_OBJECT` twin of [`FuncSym`]).
///
/// The function half of the symbol table has always been read (the `funcsyms`
/// stream that names `main`/`fmt`); the data half was dropped, so an imported
/// libc global — `optind`, `stdin`, `stdout`, `optarg` — rendered `dat_20a098`
/// where IDA Pro and Ghidra show its name. Both of those name data objects from
/// the symbol table independently of any debug info, which is what reaches a
/// copy-relocated (`R_X86_64_COPY`) extern: it has a real defined address in the
/// importing binary's `.bss` and a `STT_OBJECT` `.dynsym` entry, but never
/// appears in the program's own `.debug_info`.
///
/// `size` is the symbol's `st_size`, carried so the commit can map a covering
/// `SymbolEntry` of the right extent — a size-1 entry does not contain a 4-/8-byte
/// access, which is exactly the bug the DWARF data globals hit (see
/// [`crate::pass::DataObjectFact`]).
#[derive(Debug, Clone)]
struct DataSym {
    /// Symbol vma.
    addr: u64,
    /// Symbol name, `@VERSION` suffix already stripped.
    name: Vec<u8>,
    /// `st_size` (bytes); `0` when the object declares no size.
    size: u64,
    /// The symbol table's own spelling when `name` is its demangled form, kept
    /// so a lookup by the mangled name still finds the object.
    raw: Option<Vec<u8>>,
    /// The table's spelling, unsanitized, version stripped.
    spelling: Vec<u8>,
    /// What states the name: the symbol table, or the loader's composed name
    /// for a pointer word.
    source: NameSource,
    /// The binding the symbol table states; `None` where the loader reads none.
    binding: Option<&'static str>,
    /// Whether the table states `size` (an ELF `st_size`); a Mach-O `nlist`
    /// states none, and the loader's own guess stands in.
    size_stated: bool,
}

impl DataSym {
    /// The loader's record of this symbol.
    fn record(&self) -> LoaderSymbol {
        let name = String::from_utf8_lossy(&self.name).into_owned();
        let spelling = String::from_utf8_lossy(&self.spelling).into_owned();
        LoaderSymbol {
            addr: self.addr,
            size: if self.size_stated { self.size } else { 0 },
            origin: NameOrigin::spelled(self.source, &name, spelling),
            name,
            binding: self.binding,
        }
    }
}

/// \brief A [`LoadImage`] over a real ELF executable, backed by the [`object`]
/// crate (the kuna substitution for C++ `LoadImageBfd`).
///
/// The ELF is parsed once at construction into the in-memory model (segments,
/// sections, function symbols, the resolved language id) so the struct owns no
/// borrow of the file buffer — `loadFill` reads from the owned segment bytes,
/// exactly as `LoadImageBfd` reads from BFD's section contents.
#[derive(Debug)]
pub struct ObjectLoadImage {
    /// The mapped code addresses may move before execution.
    pub runtime_code_relocation: bool,
    /// Name of the loadimage (the `LoadImage` base-class `filename` member).
    filename: String,
    /// (kuna) The ARM container states the VFP procedure-call standard
    /// ([`crate::loader::kuna_armfloatabi::vfp_args`]).
    arm_vfp_args: bool,
    /// (kuna) The container's floating-point argument convention
    /// ([`crate::loader::kuna_floatabi::float_arg_registers`]).
    float_arg_registers: Option<bool>,
    /// (kuna) clang built the image
    /// ([`crate::loader::kuna_spillselects::built_by_clang`]).
    built_by_clang: bool,
    /// (kuna) Whether the container states floating-point register hardware
    /// ([`crate::loader::kuna_armfloatabi::fp_hardware`]).
    float_hardware: Option<bool>,
    /// (kuna) Whether the callee extends a narrow return value
    /// ([`crate::loader::kuna_returnext::callee_extends_returns`]).
    callee_extends_returns: Option<bool>,
    /// The resolved SLEIGH language id (the `getArchType` payload).
    archtype: Vec<u8>,
    /// The per-arch *default-model* fallback language id (design §2.2): the same
    /// arch/endian stem with the compiler model forced to the arch default
    /// (`gcc`/`default`). Used by the engine when [`Self::archtype`] (which may
    /// carry a format-specific model like `:windows`) does not resolve in the
    /// vendored SLEIGH DB — wrong calling-convention details beat no decompile.
    /// `None` when the fallback equals the primary (the common ELF case).
    fallback_archtype: Option<Vec<u8>>,
    /// Loadable regions, in *ascending vma order* (the BFD section list, used by
    /// `find_section`/`loadFill`), behind an `Arc` so a decoder on another thread
    /// can read the same bytes. Every write site requires sole ownership: the
    /// image is fully built -- relocations patched, overlays applied, vmas
    /// adjusted -- before anything shares it.
    bytes: Arc<SegmentBytes>,
    /// ELF sections, in file order (the BFD `asection` list for the info walks).
    sections: Vec<SectionInfo>,
    /// The named sections as export metadata, in file order; see
    /// [`ObjectSectionMetadata`].
    section_metadata: Vec<ObjectSectionMetadata>,
    /// The container's declared entry as a code address (the Thumb bit folded
    /// on ARM), `None` for a relocatable object or an image that declares none.
    image_entry: Option<u64>,
    /// (kuna, issue #1971) The static image base ([`static_image_base`]).
    image_base: Option<u64>,
    /// (kuna) The loadable segments as mapping *metadata*, ascending by vma —
    /// the same `(vma, size, flags)` shape as [`Self::sections`], reported by
    /// `getSegments` so a section-keyed reader has a container to fall back on
    /// when the image carries no usable section table. Distinct from
    /// [`Self::bytes`], which owns the bytes and covers only what the file
    /// backs; this records each segment's whole RAM footprint. Empty for an
    /// `ET_REL` load, which has no program headers.
    segment_info: Vec<SectionInfo>,
    /// Executable ELF segment extents, used when section headers are absent.
    executable_segments: Vec<(u64, u64)>,
    /// `(vma, size)` of each segment the image declares inaccessible; see
    /// [`LoadImage::inaccessible_segments`].
    inaccessible_segments: Vec<(u64, u64)>,
    /// Function symbols, in symbol-table order.
    funcsyms: Vec<FuncSym>,
    /// ELF function names that share an address with an earlier name in
    /// [`Self::funcsyms`]; see [`ObjectLoadImage::func_symbol_aliases`].
    funcsym_aliases: Vec<FuncSym>,
    /// Every spelling the symbol table gives a function at an address an
    /// earlier symbol holds; see
    /// [`ObjectLoadImage::func_symbol_spelling_records`]. For records only:
    /// lookups read [`Self::funcsym_aliases`].
    funcsym_alias_spellings: Vec<FuncSym>,
    /// `(part, parent)` entries of split function parts; see
    /// [`ObjectLoadImage::func_split_parts`].
    func_split_parts: Vec<(u64, u64)>,
    /// Relocatable-object section coordinates. Empty for linked images.
    reloc_sections: Vec<crate::loader::reloc_object::RelocSectionInfo>,
    /// Relocatable-object function provenance. Empty for linked images.
    reloc_symbols: Vec<crate::loader::reloc_object::RelocSymbolInfo>,
    /// Defined data symbols (`STT_OBJECT`), in symbol-table order. See
    /// [`DataSym`]; surfaced through [`ObjectLoadImage::data_symbols`].
    datasyms: Vec<DataSym>,
    /// Every further name the symbol table gives a data object at an address
    /// [`Self::datasyms`] holds; see
    /// [`ObjectLoadImage::data_symbol_spelling_records`]. Only the records read
    /// this list: the engine installs and looks up [`Self::datasyms`], and
    /// looks up [`Self::data_exports`] too.
    datasym_spellings: Vec<DataSym>,
    /// A PE or Mach-O image's data exports as `(vma, name)`; see [`ObjectLoadImage::data_exports`].
    data_exports: Vec<(u64, String)>,
    /// (kuna `passthrough`) The addresses other modules can reach by name: the image's
    /// exports, functions and data; `None` for a relocatable object, whose every address links.
    externally_visible: Option<HashSet<u64>>,
    /// (kuna `passthrough`) A shared library, whose exported objects other modules write.
    library: bool,
    /// (kuna `passthrough`) The executable's closed world is proven; see [`proven_closed_world`].
    closed_world: kuna_sleigh::loadimage::ClosedWorld,
    /// (kuna `passthrough`) Each word an absolute load-time relocation fills with an
    /// undefined dynamic symbol plus zero, `vma -> symbol name`.
    import_words: std::collections::BTreeMap<u64, String>,
    /// A PE image's named data exports that no data symbol spells at their
    /// address, each with whether an earlier name already names it; see
    /// [`ObjectLoadImage::data_export_records`]. Only the records read this list.
    datasym_exports: Vec<(DataSym, bool)>,
    /// An ELF image's data markers ([`data_markers`]), each with whether a
    /// data symbol or an earlier marker already names its address; see
    /// [`ObjectLoadImage::data_marker_records`]. Only the records read this
    /// list.
    datasym_markers: Vec<(DataSym, bool)>,
    /// (kuna `globalref`) Sorted, merged `[start, stop]` ranges of the sections
    /// the program's own data objects live in; see
    /// [`crate::loader::kuna_globalref`].
    data_objects: Vec<(u64, u64)>,
    /// (kuna `globalref views`) Sorted, merged `[start, stop]` ranges of the
    /// executable sections of an image that runs only Thumb code, where the
    /// linker places constant data among the code; see
    /// [`crate::loader::kuna_globalref::flash_object_ranges`].
    flash_objects: Vec<(u64, u64)>,
    /// (kuna) Extra `[start, stop]` (inclusive) byte ranges to treat as *constant*
    /// (read-only) beyond the section-flag scan — the MIPS GOT external slots,
    /// whose static contents (the `.MIPS.stubs` stub addresses) the engine folds
    /// so a `lw $t9, off($gp); jalr $t9` indirect call resolves to the import name.
    /// Empty off-MIPS.  See [`crate::loader::elf_plt::mips_got_const_ranges`].
    const_ranges: Vec<(u64, u64)>,
    /// (kuna) `[start, stop]` (inclusive) byte ranges whose contents the engine
    /// may fold to a constant **without** the program-wide `option readonly` —
    /// values that are known by construction rather than by policy. Reported
    /// through `get_readonly` (so the varnodes carry `Varnode::readonly`) *and*
    /// through [`ObjectLoadImage::dynreloc_const_ranges`] (so the fold is enabled
    /// for exactly these ranges without turning on global read-only propagation).
    /// Two producers, each on its own path and never both:
    ///
    /// * `dynrelocs` (linked image): the dynamic-relocation slots this loader
    ///   filled in that `PT_GNU_RELRO` freezes — the GOT entries whose relocated
    ///   value turns `(*dat_e0dc8)(…)` back into a named call. See
    ///   [`crate::loader::kuna_dynrelocs`].
    /// * `msvcfpconst` (relocatable object): the MSVC `__real@` floating-point
    ///   COMDATs, whose value is spelled in the symbol name. See
    ///   [`crate::loader::kuna_msvcfpconst`].
    ///
    /// Empty for a non-ELF linked image, and with both gates off.
    dynreloc_const: Vec<(u64, u64)>,
    /// (kuna) The slots of a linked image that a load-time fixup fills with a value
    /// the image does not hold ([`crate::loader::kuna_dynrelocs::DynRelocs::unresolved`]).
    unresolved_fixups: std::collections::BTreeSet<u64>,
    /// (kuna) The image's **import pointer slots** as half-open `[lo, hi)` VMA
    /// ranges — the PE Import Address Table words a run-time loader fills with a
    /// resolved import address. [`Self::funcsyms`] carries a `FunctionSymbol` at
    /// each of them so a `call [slot]` renders the import name; this records that
    /// those addresses hold a POINTER rather than a function body, which is what
    /// a whole-binary enumeration needs to keep them out of the decompile set.
    /// Empty for every non-PE image and for a relocatable object.
    import_slots: Vec<(u64, u64)>,
    /// (kuna) Each import stub the loader binds, `(entry, import)`: an ELF PLT
    /// entry whose slot an import's relocation fills, a PE `jmp [slot]` thunk
    /// through an Import Address Table slot, a Mach-O stub through its symbol
    /// pointer. The import is named as the slot that holds it is.
    import_stubs: Vec<(u64, Vec<u8>)>,
    /// (kuna) The import each named import slot holds.
    import_slot_names: Vec<NamedSlot>,
    nullable_relocations: Vec<kuna_decomp::kuna_nullable_reloc::NullableRelocation>,
    function_address_aliases: Vec<(u64, u64)>,
    /// (kuna `pltlocal`) `(stub, definition)` for each PLT stub the image's own
    /// dynamic relocations bind to a function it defines, ascending by stub. See
    /// [`crate::loader::kuna_pltlocal`].
    plt_local: Vec<(u64, u64)>,
    /// MIPS ELF lazy-binding stubs and GOT-proven imports, found once at load.
    mips_linkage: Option<crate::loader::kuna_mipsstubs::MipsLinkage>,
    /// Each code import's `GLOB_DAT` GOT slot, listed once at load
    /// ([`crate::loader::kuna_elfgotimports::function_slots`]).
    got_function_slots: Vec<(u64, Vec<u8>)>,
    /// The load-time fixups this loader read: the words it did not apply when the
    /// list is complete, else why the bytes are no run-time value.
    fixups: kuna_sleigh::loadimage::FixupCoverage,
    /// (kuna `passthrough`) `(vma, size)` of the ranges the ELF's program headers and
    /// dynamic section name as metadata.
    metadata: Vec<(u64, u64)>,
    elfv1: crate::loader::elfv1::Descriptors,
    elf_functions: ElfFunctionProvenance,
    /// The address space the file bytes map to (C++ `spaceid`, null until
    /// `attachToSpace`).
    spaceid: Option<Rc<AddrSpace>>,
    /// Read buffer (C++ `buffer`); reused across `loadFill` calls.
    buffer: RefCell<Vec<u8>>,
    /// Starting offset of the buffered bytes (C++ `bufoffset`; `!0` = "nothing
    /// buffered", the C++ sentinel).
    bufoffset: RefCell<u64>,
    /// `openSymbols`/`getNextSymbol` cursor (C++ `mutable cursymbol`).
    cursymbol: RefCell<usize>,
    /// `openSectionInfo`/`getNextSection` cursor (C++ `mutable secinfoptr`).
    cursection: RefCell<usize>,
}

/// Admit one defined `STT_OBJECT` symbol into the data-symbol stream, deduped by
/// address (first table wins, so `.symtab` beats `.dynsym` exactly as the funcsym
/// walk orders them).
///
/// The filters mirror the funcsym walk: an *undefined* entry is an import
/// placeholder with no address of its own, an empty name carries no information,
/// and an `@VERSION` suffix is stripped so a versioned glibc export
/// (`optind@@GLIBC_2.2.5`) installs as `optind`.  A **zero `st_size`** entry is
/// dropped as well — with no extent there is nothing to size a covering
/// `SymbolEntry` against, and the linker's section-boundary markers
/// (`__bss_start`, `_edata`, `_end`) are exactly the zero-size entries that would
/// otherwise plant a spurious name on the first byte of an unrelated object.
/// [`data_markers`] lists those for the records, and installs none.
///
/// A symbol at an address an earlier one holds goes to `further` instead, a
/// list only the records read ([`distinct_data_spellings`]): glibc names one
/// object `_environ`, `__environ` and `environ`.
fn collect_data_sym<'a>(
    sym: &impl object::ObjectSymbol<'a>,
    addr: u64,
    out: &mut Vec<DataSym>,
    further: &mut Vec<DataSym>,
    seen: &mut HashSet<u64>,
    mode: NameChars,
) {
    if sym.is_undefined() {
        return;
    }
    let size = sym.size();
    if size == 0 {
        return;
    }
    let Some((name, raw)) = data_symbol_names(sym, mode) else { return };
    let spelling = crate::loader::elf_plt::strip_version(sym.name_bytes().unwrap_or_default());
    let binding = Some(crate::kuna_namesource::symbol_binding(sym));
    let symbol = DataSym { addr, name, size, raw, spelling, source: NameSource::SymbolTable, binding, size_stated: true };
    if seen.insert(addr) {
        out.push(symbol);
    } else {
        further.push(symbol);
    }
}

/// A PE image's named data exports as data symbols, where no symbol of
/// `primary` or `further` spells one at its address: a PE's COFF symbols state
/// no size, so the loader reads no data symbol from them, and the export table
/// is what names its exported data. Each has no size and no binding, which the
/// table states neither of, and is flagged when a data symbol or an earlier
/// export already names its address. Empty for a non-PE image.
fn pe_data_exports(file: &object::File, primary: &[DataSym], further: &[DataSym], mode: NameChars) -> Vec<(DataSym, bool)> {
    let mut known: std::collections::BTreeSet<(u64, Vec<u8>)> =
        primary.iter().chain(further).map(|s| (s.addr, s.spelling.clone())).collect();
    let mut held: std::collections::BTreeSet<u64> = primary.iter().map(|s| s.addr).collect();
    let mut out = Vec::new();
    for (addr, spelling) in crate::loader::pe_iat::data_exports(file) {
        if !known.insert((addr, spelling.clone())) {
            continue;
        }
        let (name, raw) = data_names(spelling.clone(), mode);
        if name.is_empty() {
            continue;
        }
        let later = !held.insert(addr);
        let symbol =
            DataSym { addr, name, size: 0, raw, spelling, source: NameSource::SymbolTable, binding: None, size_stated: false };
        out.push((symbol, later));
    }
    out
}

/// The symbols of `further` whose `(addr, spelling)` neither `primary` nor an
/// earlier one already carries: every name the symbol table gives a data
/// object after the first it gives the address, the only one the engine may
/// install there, which a second table repeating a symbol does not add to.
fn distinct_data_spellings(primary: &[DataSym], further: Vec<DataSym>) -> Vec<DataSym> {
    let mut known: std::collections::BTreeSet<(u64, Vec<u8>)> =
        primary.iter().map(|s| (s.addr, s.spelling.clone())).collect();
    further.into_iter().filter(|s| known.insert((s.addr, s.spelling.clone()))).collect()
}

/// (kuna) An ELF image's data markers: each symbol its tables define in an
/// allocated section that holds no code and is not thread-local, at an
/// address a load segment maps,
/// that has no type (`STT_NOTYPE`: `_DYNAMIC`, `__GNU_EH_FRAME_HDR`,
/// `data_start`, `_edata`) or is a data object of no size (`STT_OBJECT` with
/// `st_size` 0: `__dso_handle`, `_GLOBAL_OFFSET_TABLE_`), as Binary Ninja lists
/// each as data. [`collect_data_sym`] installs none of them: a marker has no
/// extent, and one may sit on the first byte of an unrelated object (`_end`).
/// In table order (`.symtab`, then `.dynsym`), once per address and spelling,
/// none whose spelling a data symbol already has at its address, each with the
/// size its table states and its binding, and with whether a data symbol or an
/// earlier marker already names its address. None is a mapping symbol of
/// 32-bit ARM or AArch64 ([`is_mapping_symbol`]), which marks a run as code or
/// data and names nothing, nor a thread-local, section, file, common or
/// undefined symbol. An absolute symbol states a value, not a place, and the
/// value may be a constant that only equals an address (`__foo_size`), so none
/// is a marker unless the file itself states that place for its name
/// ([`StatedPlaces::confirm`]): GNU ld writes `_DYNAMIC` and
/// `_GLOBAL_OFFSET_TABLE_` as absolute on AArch64 (`gotimports_a64.so`), as
/// this tree's 32-bit ARM, MIPS and RISC-V images hold them too, where an
/// x86-64 build defines them in `.dynamic` and `.got.plt`, and an older GNU
/// ld writes `_edata` and `__bss_start` so (`fauxware`), where a current one
/// defines them in `.data` and `.bss`. Empty for any
/// other format: a Mach-O `nlist` states
/// neither a type nor a size, and the loader reads each of its data symbols
/// already ([`crate::loader::macho_stubs::data_symbols`]); a COFF symbol states
/// no size, so the loader reads no data symbol from it, and a PE image's export
/// table names its data ([`pe_data_exports`]).
fn data_markers(file: &object::File, primary: &[DataSym], further: &[DataSym], mode: NameChars) -> Vec<(DataSym, bool)> {
    if file.format() != object::BinaryFormat::Elf {
        return Vec::new();
    }
    let arm = matches!(file.architecture(), Architecture::Arm | Architecture::Aarch64 | Architecture::Aarch64_Ilp32);
    let mapped = Spans::new(file.segments().map(|segment| (segment.address(), segment.size())).collect());
    let mut known: std::collections::BTreeSet<(u64, Vec<u8>)> =
        primary.iter().chain(further).map(|s| (s.addr, s.spelling.clone())).collect();
    let mut held: std::collections::BTreeSet<u64> = primary.iter().map(|s| s.addr).collect();
    let places = stated_places(file);
    let mut out = Vec::new();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        let object::SymbolFlags::Elf { st_info, .. } = sym.flags() else { continue };
        let marker = match st_info & 0xf {
            object::elf::STT_NOTYPE => true,
            object::elf::STT_OBJECT => sym.size() == 0,
            _ => false,
        };
        if !marker || sym.is_undefined() {
            continue;
        }
        let Ok(bytes) = sym.name_bytes() else { continue };
        let spelling = crate::loader::elf_plt::strip_version(bytes);
        let addr = sym.address();
        let placed = match sym.section() {
            // Allocated, no code, and not thread-local: a `.tbss` address is
            // another section's.
            object::SymbolSection::Section(index) => match file.section_by_index(index).map(|section| section.flags()) {
                Ok(object::SectionFlags::Elf { sh_flags }) => {
                    sh_flags & u64::from(object::elf::SHF_ALLOC) != 0
                        && sh_flags & u64::from(object::elf::SHF_EXECINSTR | object::elf::SHF_TLS) == 0
                }
                _ => false,
            },
            object::SymbolSection::Absolute => places.confirm(&spelling, addr),
            _ => false,
        };
        if !placed || !mapped.contains(addr) {
            continue;
        }
        if arm && is_mapping_symbol(bytes) {
            continue;
        }
        let Some((name, raw)) = data_symbol_names(&sym, mode) else { continue };
        if !known.insert((addr, spelling.clone())) {
            continue;
        }
        let binding = Some(crate::kuna_namesource::symbol_binding(&sym));
        let later = !held.insert(addr);
        let symbol =
            DataSym { addr, name, size: sym.size(), raw, spelling, source: NameSource::SymbolTable, binding, size_stated: true };
        out.push((symbol, later));
    }
    out
}

/// (kuna) Where an ELF image's headers state its dynamic table, its global
/// offset table, its zeroed data and the end of its initialised data, which
/// confirms an absolute `_DYNAMIC`, `_GLOBAL_OFFSET_TABLE_`, `__bss_start` or
/// `_edata` as a place in the image ([`data_markers`]).
#[derive(Default)]
struct StatedPlaces {
    /// Each `PT_DYNAMIC` segment's address and each `SHT_DYNAMIC` section's.
    dynamic: std::collections::BTreeSet<u64>,
    /// The sections named `.got` or `.got.plt`.
    got: Spans,
    /// Each `DT_PLTGOT` value of the first of those dynamic tables: a file has
    /// one, which both headers name, and reading every header's would cost
    /// headers times entries on a file that points them all at one table.
    pltgot: std::collections::BTreeSet<u64>,
    /// The address of each allocated `SHT_NOBITS` section that is not
    /// thread-local.
    bss: std::collections::BTreeSet<u64>,
    /// Where the file bytes of each writable `PT_LOAD` end.
    data_end: std::collections::BTreeSet<u64>,
}

/// Address ranges, joined where they overlap, for a lookup that does not grow
/// with their number: a file sets both its headers and its symbols.
#[derive(Default)]
struct Spans(Vec<(u64, u64)>);

impl Spans {
    /// The addresses of `ranges`, each `(start, size)`, kept as
    /// `(first, last)` in order.
    fn new(ranges: Vec<(u64, u64)>) -> Spans {
        let mut spans: Vec<(u64, u64)> =
            ranges.into_iter().filter(|r| r.1 > 0).map(|(start, size)| (start, start.saturating_add(size - 1))).collect();
        spans.sort_unstable();
        spans.dedup_by(|next, kept| {
            let joined = next.0 <= kept.1;
            if joined {
                kept.1 = kept.1.max(next.1);
            }
            joined
        });
        Spans(spans)
    }

    fn contains(&self, addr: u64) -> bool {
        let below = self.0.partition_point(|&(first, _)| first <= addr);
        below.checked_sub(1).is_some_and(|i| addr <= self.0[i].1)
    }
}

impl StatedPlaces {
    /// Whether the image states `value` as the place its absolute symbol
    /// spelled `spelling` names: `_DYNAMIC` at a dynamic table's address,
    /// `_GLOBAL_OFFSET_TABLE_` inside `.got` or `.got.plt` or at `DT_PLTGOT`,
    /// `__bss_start` at a zeroed section's address, and `_edata` where a
    /// writable load segment's file bytes end. No other name, nor any of these
    /// at another value.
    fn confirm(&self, spelling: &[u8], value: u64) -> bool {
        match spelling {
            b"_DYNAMIC" => self.dynamic.contains(&value),
            b"_GLOBAL_OFFSET_TABLE_" => self.pltgot.contains(&value) || self.got.contains(value),
            b"__bss_start" => self.bss.contains(&value),
            b"_edata" => self.data_end.contains(&value),
            _ => false,
        }
    }
}

/// `file`'s [`StatedPlaces`]; none for a format other than ELF.
fn stated_places(file: &object::File) -> StatedPlaces {
    match file {
        object::File::Elf32(elf) => stated_places_of(elf),
        object::File::Elf64(elf) => stated_places_of(elf),
        _ => StatedPlaces::default(),
    }
}

fn stated_places_of<'data, Elf, R>(elf: &object::read::elf::ElfFile<'data, Elf, R>) -> StatedPlaces
where
    Elf: object::read::elf::FileHeader,
    R: object::ReadRef<'data>,
{
    use object::read::elf::{Dyn, ProgramHeader, SectionHeader};
    let endian = elf.endian();
    let mut places = StatedPlaces::default();
    let mut table: Option<&[Elf::Dyn]> = None;
    let mut got = Vec::new();
    for header in elf.elf_program_headers() {
        if let Ok(Some(entries)) = header.dynamic(endian, elf.data()) {
            table.get_or_insert(entries);
            places.dynamic.insert(header.p_vaddr(endian).into());
        }
        if header.p_type(endian) == object::elf::PT_LOAD && header.p_flags(endian) & object::elf::PF_W != 0 {
            let start: u64 = header.p_vaddr(endian).into();
            places.data_end.extend(start.checked_add(header.p_filesz(endian).into()));
        }
    }
    let sections = elf.elf_section_table();
    for section in sections.iter() {
        if let Ok(Some((entries, _))) = section.dynamic(endian, elf.data()) {
            table.get_or_insert(entries);
            places.dynamic.insert(section.sh_addr(endian).into());
        }
        if matches!(sections.section_name(endian, section), Ok(b".got" | b".got.plt")) {
            got.push((section.sh_addr(endian).into(), section.sh_size(endian).into()));
        }
        let flags: u64 = section.sh_flags(endian).into();
        if section.sh_type(endian) == object::elf::SHT_NOBITS
            && flags & u64::from(object::elf::SHF_ALLOC) != 0
            && flags & u64::from(object::elf::SHF_TLS) == 0
        {
            places.bss.insert(section.sh_addr(endian).into());
        }
    }
    places.got = Spans::new(got);
    places.pltgot = table
        .unwrap_or_default()
        .iter()
        .take_while(|entry| entry.tag(endian) != object::elf::DT_NULL)
        .filter(|entry| entry.tag(endian) == object::elf::DT_PLTGOT)
        .map(|entry| entry.val(endian))
        .collect();
    places
}

/// Whether `name` is a mapping symbol of 32-bit ARM or AArch64: `$a`, `$t`,
/// `$d` or `$x` (and `$b` and `$f`, which Binary Ninja's ELF view reads as
/// such too), alone or before a `.`.
fn is_mapping_symbol(name: &[u8]) -> bool {
    matches!(name, [b'$', b'a' | b't' | b'd' | b'x' | b'b' | b'f', rest @ ..] if rest.first().is_none_or(|&c| c == b'.'))
}

fn data_symbol_name<'a>(sym: &impl object::ObjectSymbol<'a>, mode: NameChars) -> Option<Vec<u8>> {
    data_symbol_names(sym, mode).map(|(name, _)| name)
}

/// A data symbol's name ([`data_names`]), `@VERSION` stripped.
fn data_symbol_names<'a>(sym: &impl object::ObjectSymbol<'a>, mode: NameChars) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let name = crate::loader::elf_plt::strip_version(sym.name_bytes().ok()?);
    if name.is_empty() {
        return None;
    }
    Some(data_names(name, mode))
}

/// The name a data symbol spelled `raw` is installed under
/// ([`crate::demangle::demangle_data_name`], then the `symbolnamechars` byte
/// pass), and `raw` itself when that differs, for lookups. Identifier folding
/// waits until all data names can be reserved together.
fn data_names(raw: Vec<u8>, mode: NameChars) -> (Vec<u8>, Option<Vec<u8>>) {
    let data_mode = if mode == NameChars::Ident { NameChars::Safe } else { mode };
    let name = demangled_symbol_name(raw.clone(), data_mode, crate::demangle::demangle_data_name);
    let raw = sanitize_symbol_name_bytes(&raw, data_mode).into_owned();
    let raw = (name != raw).then_some(raw);
    (name, raw)
}

/// `datasyms` with the raw spelling back on each demangled name that objects
/// of different raw names share (`main::x` for both `_ZZ4mainE1x` and
/// `_ZZ4mainE1x_0`), or that a function in `functions` has (`f::n`), so
/// distinct objects keep distinct names.
fn distinct_data_names(mut datasyms: Vec<DataSym>, functions: &[&[FuncSym]]) -> Vec<DataSym> {
    let mut spellings: std::collections::HashMap<Vec<u8>, HashSet<Vec<u8>>> = std::collections::HashMap::new();
    for s in &datasyms {
        spellings.entry(s.name.clone()).or_default().insert(s.raw.clone().unwrap_or_else(|| s.name.clone()));
    }
    let mut function_names: std::collections::HashMap<&[u8], Vec<u64>> = std::collections::HashMap::new();
    for f in functions.iter().flat_map(|f| f.iter()) {
        function_names.entry(f.name.as_slice()).or_default().push(f.addr);
    }
    for s in &mut datasyms {
        let function = function_names.get(s.name.as_slice()).is_some_and(|at| at.iter().any(|&a| a != s.addr));
        if function || spellings.get(&s.name).is_some_and(|raw| raw.len() > 1) {
            if let Some(raw) = s.raw.take() {
                s.name = raw;
            }
        }
    }
    datasyms
}

/// Split the imports the function-symbol stream names into the stubs that
/// forward to them and the slots that hold them.
///
/// An ELF stub is an entry in `elf_bound_stubs` (a PLT entry whose slot an
/// import's relocation fills); on every other format an import named at an
/// address outside the import slots is a stub (a PE `jmp [slot]` thunk, a
/// Mach-O stub), unless a section that holds no code holds the address
/// (`in_data`): a Mach-O `S_THREAD_LOCAL_VARIABLE_POINTERS` or
/// `S_LAZY_DYLIB_SYMBOL_POINTERS` word is neither. The slots are the named
/// addresses inside `import_slots`, and each ELF PLT slot with its import.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn import_bindings(
    named: Vec<(u64, Vec<u8>, Option<Vec<u8>>, NameSource)>,
    elf_stub_slots: Vec<(u64, Vec<u8>)>,
    import_slots: &[(u64, u64)],
    elf_bound_stubs: Option<&HashSet<u64>>,
    in_data: &dyn Fn(u64) -> bool,
    arm32: bool,
    width: u64,
    bindings: &HashMap<Vec<u8>, Option<&'static str>>,
) -> (Vec<(u64, Vec<u8>)>, Vec<NamedSlot>) {
    let mut ranges = import_slots.to_vec();
    ranges.sort_unstable();
    let in_slot = |addr: u64| {
        let below = ranges.partition_point(|&(lo, _)| lo <= addr);
        below.checked_sub(1).is_some_and(|i| addr < ranges[i].1)
    };
    let mut stubs = Vec::new();
    let mut slots = Vec::new();
    for (addr, name, raw, source) in named {
        match elf_bound_stubs {
            Some(bound) => {
                if bound.contains(&if arm32 { addr & !1 } else { addr }) {
                    stubs.push((addr, name));
                }
            }
            None if in_slot(addr) => {
                let binding = bindings.get(raw.as_ref().unwrap_or(&name)).copied().flatten();
                slots.push(NamedSlot { addr, width, name, raw, source, binding });
            }
            None if in_data(addr) => {}
            None => stubs.push((addr, name)),
        }
    }
    slots.extend(elf_stub_slots.into_iter().map(|(addr, name)| NamedSlot {
        addr,
        width,
        binding: bindings.get(&name).copied().flatten(),
        name,
        raw: None,
        source: NameSource::SymbolTable,
    }));
    stubs.sort_unstable();
    stubs.dedup_by_key(|stub| stub.0);
    slots.sort_by_key(|slot| slot.addr);
    slots.dedup_by_key(|slot| slot.addr);
    (stubs, slots)
}

/// The name of the pointer word that holds the address of data named `name`:
/// `ptr_` before its last `::` component (`ns::ptr_counter`).
fn pointer_slot_name(name: &[u8]) -> Vec<u8> {
    let at = name.windows(2).rposition(|w| w == b"::").map_or(0, |at| at + 2);
    [&name[..at], b"ptr_".as_slice(), &name[at..]].concat()
}

/// (kuna `dynrelocs`) Store `value` into the `width`-byte slot at `vma`, in the
/// image's own byte order (`le`), if a loaded segment actually backs it.
///
/// Returns whether the write landed: a slot in a `.bss`-style RAM tail past the
/// segment's file extent has no bytes to patch and is skipped rather than
/// synthesized, so the loader's zero-fill contract is untouched.
fn patch_segments(segments: &mut [Segment], vma: u64, value: u64, width: usize, le: bool) -> bool {
    for seg in segments.iter_mut() {
        if vma < seg.vma {
            continue;
        }
        let off = (vma - seg.vma) as usize;
        let Some(end) = off.checked_add(width) else {
            continue;
        };
        let data = seg.data.make_owned();
        if end > data.len() {
            continue;
        }
        let raw = value.to_le_bytes();
        if le {
            data[off..end].copy_from_slice(&raw[..width]);
        } else {
            for (i, b) in raw[..width].iter().rev().enumerate() {
                data[off + i] = *b;
            }
        }
        return true;
    }
    false
}

/// The fixup words whose run-time value the image bytes do not hold, as
/// [`kuna_sleigh::loadimage::FixupCoverage`]: `Complete` only when every relocation
/// table was read, or an ELF has no `PT_DYNAMIC`, so no loader applies any. `written` is
/// the words the loader already applied.
fn fixup_coverage_of(file: &object::File, bytes: &[u8], written: &HashSet<u64>) -> kuna_sleigh::loadimage::FixupCoverage {
    use crate::loader::kuna_dataptrs::Coverage;
    use crate::loader::kuna_dynrelocs::FixupKind;
    use kuna_sleigh::loadimage::FixupCoverage;
    let sites = crate::loader::kuna_dynrelocs::fixup_sites(file, bytes);
    match sites.coverage {
        Coverage::Complete(_) => FixupCoverage::Complete(std::sync::Arc::new(
            sites
                .sites
                .iter()
                .filter(|f| match f.kind {
                    // A rebase with a known target holds it (written, or an SHT_RELR / REL addend in place).
                    FixupKind::Rebase => f.target.is_none() && !written.contains(&f.vma),
                    // A bind to an import holds 0 (a Mach-O bind is written as 0); an IFUNC bind is skipped.
                    FixupKind::Bind => f.target.is_none() || !written.contains(&f.vma),
                    FixupKind::Relocation => true,
                })
                .map(|f| (f.vma, f.width))
                .collect::<std::collections::BTreeMap<u64, u8>>(),
        )),
        Coverage::Partial(_) => {
            FixupCoverage::Partial(sites.reason.unwrap_or_else(|| "some relocation tables were not read".into()))
        }
        Coverage::None | Coverage::Unsupported => {
            let no_dynamic = file.format() == object::BinaryFormat::Elf
                && file.kind() != object::ObjectKind::Relocatable
                && elf_headers(file).is_some_and(|h| matches!(h.dynamic, DynamicSegment::Absent));
            if no_dynamic {
                FixupCoverage::Complete(Default::default())
            } else {
                FixupCoverage::Unknown("the image keeps no relocation metadata kuna reads".into())
            }
        }
    }
}

fn runtime_code_relocation(file: &object::File<'_>) -> bool {
    let pe_directories = match file {
        object::File::Pe32(pe) => Some(pe.data_directories()),
        object::File::Pe64(pe) => Some(pe.data_directories()),
        _ => None,
    };
    if let Some(directories) = pe_directories {
        return directories.get(object::pe::IMAGE_DIRECTORY_ENTRY_BASERELOC)
            .is_some_and(|dir| dir.size.get(object::LittleEndian) != 0);
    }
    matches!(file.kind(), object::ObjectKind::Dynamic | object::ObjectKind::Relocatable)
        || matches!(file.flags(), object::FileFlags::MachO { flags } if flags & object::macho::MH_PIE != 0)
}

impl ObjectLoadImage {
    pub fn elf_function_provenance(&self) -> &ElfFunctionProvenance {
        &self.elf_functions
    }
    fn in_code_space(&self, entry: &Address) -> bool {
        self.spaceid.as_ref().zip(entry.get_space())
            .is_some_and(|(image, space)| image.get_index() == space.get_index())
    }

    /// Open an ELF file as a [`LoadImage`] (the analog of
    /// `LoadImageBfd::LoadImageBfd` + `open()`).
    ///
    /// Reads the whole file, parses the ELF, resolves the SLEIGH language id off
    /// the machine/endianness, and snapshots the loadable segments, sections,
    /// and function symbols.  Errors (the C++ `open()` `LowlevelError`s) on an
    /// unreadable file, an unrecognized object format, a non-ELF object, or a
    /// machine with no kuna `.sla`.
    pub fn open(filename: &str) -> KunaResult<ObjectLoadImage> {
        // Read the image file.
        let bytes = std::fs::read(filename).map_err(|e| {
            KunaError::lowlevel(format!("Unable to open image file: {filename}: {e}"))
        })?;
        Self::from_bytes(filename, &bytes)
    }

    /// Open from an in-memory image (the testable core of [`Self::open`]).
    pub fn from_bytes(filename: &str, bytes: &[u8]) -> KunaResult<ObjectLoadImage> {
        Self::from_bytes_with_diagnostics(filename, bytes, true, None, None)
    }

    /// Open an object while letting an explicit SLEIGH language select the
    /// decoder. The recognized container still supplies all image mappings.
    pub fn from_bytes_with_target(
        filename: &str,
        bytes: &[u8],
        target: &str,
    ) -> KunaResult<ObjectLoadImage> {
        Self::from_bytes_with_diagnostics(filename, bytes, true, Some(target), None)
    }

    /// Reconstruct a load image for an internal analysis consumer without
    /// repeating diagnostics already emitted by the primary load.
    pub fn from_bytes_silent(filename: &str, bytes: &[u8]) -> KunaResult<ObjectLoadImage> {
        Self::from_bytes_with_diagnostics(filename, bytes, false, None, None)
    }

    /// Silent counterpart of [`Self::from_bytes_with_target`] for an internal
    /// analysis-side reconstruction of the primary load.
    pub fn from_bytes_silent_with_target(
        filename: &str,
        bytes: &[u8],
        target: &str,
    ) -> KunaResult<ObjectLoadImage> {
        Self::from_bytes_with_diagnostics(filename, bytes, false, Some(target), None)
    }

    pub fn from_shared_bytes_with_target(
        filename: &str,
        bytes: Arc<[u8]>,
        target: &str,
    ) -> KunaResult<ObjectLoadImage> {
        Self::from_image_bytes_with_target(filename, bytes.into(), target)
    }

    pub fn from_image_bytes_with_target(
        filename: &str,
        bytes: crate::image_bytes::ImageBytes,
        target: &str,
    ) -> KunaResult<ObjectLoadImage> {
        Self::from_bytes_with_diagnostics(
            filename,
            &bytes,
            true,
            Some(target),
            Some(bytes.clone()),
        )
    }

    fn from_bytes_with_diagnostics(
        filename: &str,
        bytes: &[u8],
        emit_diagnostics: bool,
        target: Option<&str>,
        shared_image: Option<crate::image_bytes::ImageBytes>,
    ) -> KunaResult<ObjectLoadImage> {
        // Parse the object file.
        let file = parse_object(bytes).map_err(|e| {
            KunaError::lowlevel(format!(
                "File: {filename} : not in recognized object file format: {e}"
            ))
        })?;
        // (B) Select the per-format `ObjectFormat` behind the boundary. Today only ELF
        // is constructible (`detect` rejects everything else, and the engine
        // dispatch only routes `\x7fELF` here), so this is the verbatim ELF path;
        // PE/Mach-O/COFF impls land behind this same call in later PRs. The error
        // text differs from the old "not an ELF object" string, but the rejected
        // arm is unreachable on the live path (the engine never hands a non-ELF
        // here), so no behavior changes.
        let fmt = crate::loader::format::detect(&file)?;

        let target = target.and_then(explicit_language_target);
        if emit_diagnostics {
            if let Some(note) = target.and_then(|t| target_endian_note(&file, t)) {
                kuna_base::notes::say_once(filename, &format!("[kuna target] {filename}: {note}"));
            }
        }
        let effective_arch = effective_architecture(&file, bytes);
        let archtype = language_id_for(
            &file,
            fmt.as_ref(),
            bytes,
            filename,
            effective_arch,
            target,
        )?;
        if emit_diagnostics {
            for note in crate::loader::kuna_ppcaputarget::notes(
                &file, &String::from_utf8_lossy(&archtype), target.is_some(),
            ) {
                kuna_base::notes::say_once(filename, &format!("[kuna target] {filename}: {note}"));
            }
        }
        if emit_diagnostics {
            for note in crate::loader::kuna_mipstarget::notes(
                &file, &String::from_utf8_lossy(&archtype), target.is_some(),
            )
            .into_iter()
            .chain(crate::loader::kuna_mipsocteon::notes(
                &file, &String::from_utf8_lossy(&archtype), target.is_some(),
            )) {
                kuna_base::notes::say_once(filename, &format!("[kuna target] {filename}: {note}"));
            }
        }
        // (kuna §2.2) The default-model fallback id: the same arch/endian stem
        // with the model dropped to the per-arch default. If the format's chosen
        // model (e.g. PE's `:windows`) isn't vendored for this arch, the engine
        // retries with this before erroring.
        let fallback_archtype = target
            .is_none()
            .then(|| fallback_language_id(&file, effective_arch, &archtype))
            .flatten();

        // (kuna) Relocatable-object (`.o` / `.obj`) path: a pre-link object does
        // not say where its bytes live.  An ELF `ET_REL` has no `PT_LOAD` program
        // headers, so `file.segments()` is empty and the linked path below would
        // map zero bytes (every function failing with "Unable to load N bytes"); a
        // COFF object *does* present segments, but stacks every one of them at VMA
        // 0, so the linked path maps only whichever section sorts first and drops
        // every function of the other twelve into a single address-0 collision.
        // Both need the same answer: synthesize a section layout, apply the
        // relocations, and rebase symbols — the angr CLE relocatable backend's job.
        // Gated on the per-format predicate (a linked image of any format is
        // byte-identical — it keeps the mapped path).  See
        // [`crate::loader::reloc_object`].
        if fmt.relocatable_layout(&file) {
            return Self::from_relocatable(
                filename,
                &file,
                fmt.as_ref(),
                archtype,
                fallback_archtype,
                emit_diagnostics,
            );
        }

        // Snapshot the loadable segments (PT_LOAD), sharing their file bytes when
        // the caller owns the complete image and copying only on a later write.
        // `data()` returns only the file-backed bytes; a segment's `size()`
        // (its RAM footprint) may exceed that for `.bss`-style tails, so both
        // are kept: `data` is the file extent and `memsz` the mapped extent,
        // and a read past the file extent zero-fills to `memsz` the way BFD
        // reports a `SEC_LOAD`-less section.
        let mut segments: Vec<Segment> = Vec::new();
        let mut segment_info: Vec<SectionInfo> = Vec::new();
        let mut executable_segments = Vec::new();
        let mut inaccessible_segments = Vec::new();
        let access_unstated = pe_access_unstated(bytes);
        for seg in file.segments() {
            let vma = seg.address();
            if matches!(seg.flags(), SegmentFlags::MachO { initprot: 0, .. }) && seg.size() != 0 {
                inaccessible_segments.push((vma, seg.size()));
            }
            if matches!(seg.flags(), object::SegmentFlags::Elf { p_flags }
                if p_flags & object::elf::PF_X != 0)
            {
                executable_segments.push((vma, seg.size()));
            }
            let data = seg.data().map_err(|e| {
                KunaError::lowlevel(format!("File: {filename} : unreadable segment data: {e}"))
            })?;
            // The metadata records the RAM footprint whether or not the file
            // backs it, so a `.bss` tail still reads as mapped. The flags come
            // from the stated word even where the record states no access.
            let stated = segment_access(seg.flags());
            let bits = segment_bits(stated);
            let access = if access_unstated { None } else { stated };
            if seg.size() != 0 {
                segment_info.push(SectionInfo { vma, size: seg.size(), flags: bits, access });
            }
            // (kuna, `pe-zero-filled-data`) The RAM footprint is what the tail
            // is zero-filled to — but only where the image says the region holds
            // data. An *executable* uninitialized region is a packer's staging
            // area (`UPX0`: `VirtualSize` 0x9000 over `SizeOfRawData` 0), and
            // its file-time contents are not its run-time contents, so handing
            // out zeroes there would put 36 KB of `add [eax],al` into the
            // instruction stream in place of the honest "unpack first".
            let memsz = if bits & section_flags::CODE != 0 { 0 } else { seg.size() };
            if data.is_empty() && memsz == 0 {
                continue;
            }
            segments.push(Segment {
                flags: Some(bits),
                vma,
                data: SegmentData::from_slice(data, shared_image.as_ref()),
                memsz,
            });
        }
        // (kuna, `pe-header-entry-mapped`) The header page a format maps ahead
        // of its first section. `file.segments()` enumerates sections, so a PE's
        // `SizeOfHeaders` bytes at `ImageBase` were mapped nowhere and an entry
        // declared inside them read back "not mapped" even with an explicit
        // `--define-function`. Read-only, as Windows maps it, and DATA unless
        // the image declares its own entry point inside it (a packer stub in the
        // slack after the section table), so the code scans stay out of every
        // PE's MZ/PE bytes without also hiding the one address the image itself
        // calls code.
        // `None` for every other format; see [`crate::loader::pe_headers`].
        let header = fmt.header_region(&file, bytes).map(|region| SectionInfo {
            vma: region.vma,
            size: region.len as u64, // cast: clamped to the file length
            flags: if region.code { section_flags::CODE } else { section_flags::DATA }
                | section_flags::READONLY,
            access: (!access_unstated).then_some(SegmentAccess::PE_HEADER),
        });
        if let Some(region) = &header {
            segments.push(Segment::file_backed(
                region.vma,
                bytes[..region.size as usize].to_vec(), // cast: ditto
            ));
            segment_info.push(region.clone());
        }
        segment_info.sort_by_key(|s| s.vma);
        // Ascending vma order so find_section's "closest greater" walk is a
        // simple scan (the BFD list is already address-ordered for ELF).
        segments.sort_by_key(|s| s.vma);
        clamp_virtual_tails(&mut segments);

        // Snapshot the sections for the info walks (the BFD `asection` list).
        // (C) The per-format section-flag translation goes through the boundary; for
        // ELF this is the old `section_kind_flags` body, lifted verbatim into
        // `ElfFormat::section_bits`.
        let mut sections: Vec<SectionInfo> = Vec::new();
        let mut section_metadata: Vec<ObjectSectionMetadata> = Vec::new();
        let mut data_object_rows: Vec<(u64, u64)> = Vec::new();
        for sec in file.sections() {
            let flags = fmt.section_bits(sec.name().unwrap_or(""), sec.kind(), sec.flags());
            sections.push(SectionInfo { vma: sec.address(), size: sec.size(), flags, access: None });
            if flags & section_flags::UNALLOC == 0
                && crate::loader::kuna_globalref::holds_program_objects(
                    sec.name().unwrap_or(""),
                    sec.kind(),
                )
            {
                data_object_rows.push((sec.address(), sec.size()));
            }
            if let Ok(name) = sec.name() {
                section_metadata.push(ObjectSectionMetadata::new(
                    name,
                    sec.address(),
                    sec.size(),
                    sec.kind(),
                    sec.file_range(),
                    flags,
                ));
            }
        }
        sections.extend(header);
        let arm32_decoder = is_arm32_language(&String::from_utf8_lossy(&archtype));
        let dynamic_pointers = if file.architecture() == object::Architecture::PowerPc64 {
            crate::analyzers::entry::dynamic_function_pointers(&file)
        } else { Vec::new() };
        let elfv1 = crate::loader::elfv1::Descriptors::read_every(&file, &dynamic_pointers);
        let image_entry = crate::analyzers::entry::image_entry_vma(&file, bytes)
            .map(|vma| elfv1.code_address(vma))
            .map(|vma| if arm32_decoder { vma & !1 } else { vma });

        // Snapshot the function symbols.  Three sources, deduped by address so an
        // import that appears in several tables is registered exactly once:
        //   1. `.symtab` defined functions (BFD BSF_FUNCTION with a name),
        //   2. PLT stubs → imported library names (the kuna analog of Ghidra's
        //      `ElfDefaultGotPltMarkup`; see [`crate::loader::elf_plt`]),
        //   3. `.dynsym` defined functions, for stripped-but-dynamic binaries
        //      whose `.symtab` is gone.
        // A name the address dedup drops is kept in `aliases` instead.
        // (kuna `symbolnamechars`, GH-340) Read the gate ONCE for the whole walk:
        // a large image carries a few hundred thousand names and the mode is a
        // process env var.
        let namechars = symbolnamechars_mode();
        let mut funcsyms: Vec<FuncSym> = Vec::new();
        let mut aliases: Vec<FuncSym> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let mut elf_functions = ElfFunctionProvenance::default();
        elf_functions.ambiguous_mips_stubs = crate::loader::kuna_mipsabi::ambiguous_imports(&file).destinations;
        let mut split_candidates: Vec<(u64, Vec<u8>)> = Vec::new();
        let is_elf = file.format() == object::BinaryFormat::Elf;
        let library = is_elf && elf_shared_library(&file);
        let is_macho = file.format() == object::BinaryFormat::MachO;
        // The data half of the same two symbol tables (`STT_OBJECT`), collected in
        // the same walks and deduped on its own address set.  See [`DataSym`].
        let mut datasyms: Vec<DataSym> = Vec::new();
        let mut seen_data: HashSet<u64> = HashSet::new();
        // Each further data name at an address the stream holds, for the
        // records ([`distinct_data_spellings`]).
        let mut further_data: Vec<DataSym> = Vec::new();
        // A Mach-O `N_SECT` symbol's kind comes from its section's name, so the
        // Mach header symbol (`__mh_execute_header`, numbered into `__text` but
        // addressed at the image base) reads as text. An entry must lie inside a
        // section the loader classifies as code.
        let macho_code = (file.format() == object::BinaryFormat::MachO)
            .then(|| crate::loader::macho_stubs::code_ranges(&file));
        let outside_code = |addr: u64| {
            macho_code
                .as_ref()
                .is_some_and(|code| !crate::loader::macho_stubs::in_ranges(code, addr))
        };

        // 1. `.symtab` defined functions.  Skip *undefined* (import-placeholder)
        //    entries — e.g. the ELF UND `puts@@GLIBC_2.2.5` (`st_value == 0`),
        //    whose real address comes from the §3 import resolver, not the symbol
        //    table — and strip any `@VERSION` suffix.
        //
        //    The skip keys off `is_undefined()`, *not* `addr == 0`: a relocatable
        //    COFF object (PR-5) places its first defined function at section-
        //    relative VMA 0 (`compute @ .text+0`), so an `addr == 0` skip would
        //    silently drop it.  `is_undefined()` is the format-faithful predicate —
        //    for every ELF the two agree (UND syms are exactly the `addr == 0`
        //    ones, and no defined ELF/relocatable-ELF symbol sits at VMA 0), so
        //    this is behavior-identical on the ELF arm and additionally admits a
        //    COFF object's defined-at-0 function (design §3.6 object-vs-image).
        for sym in file.symbols() {
            if sym.kind() == SymbolKind::Data {
                collect_data_sym(&sym, sym.address(), &mut datasyms, &mut further_data, &mut seen_data, namechars);
                continue;
            }
            if sym.kind() != SymbolKind::Text {
                continue;
            }
            if sym.is_undefined() {
                continue; // UND / import placeholder, not a real code address
            }
            let addr = elfv1.code_address(sym.address());
            if outside_code(addr) {
                continue;
            }
            if is_elf { elf_functions.definitions.insert(if arm32_decoder { addr & !1 } else { addr }); }
            let name = match sym.name_bytes() {
                Ok(n) if !n.is_empty() => crate::loader::elf_plt::strip_version(n),
                _ => continue,
            };
            if name.is_empty() {
                continue;
            }
            if let Some(parent) = split_part_parent(&name) {
                split_candidates.push((addr, parent.to_vec()));
            }
            let symbol = FuncSym::read(addr, name, sym.size(), Some(crate::kuna_namesource::symbol_binding(&sym)), namechars);
            if seen.insert(addr) || !elfv1.0.is_empty() {
                funcsyms.push(symbol);
            } else {
                aliases.push(symbol);
            }
        }
        let func_split_parts = resolve_split_parts(&file, split_candidates, |addr| elfv1.code_address(addr));

        // A Mach-O export-trie name in code the symbol table lacks (a dylib
        // after `strip -N`), spelled as the symbol table spells its names; at an
        // entry another name holds, it is an alias.
        for (addr, name) in crate::loader::macho_stubs::trie_functions(&file) {
            let symbol = FuncSym::read(addr, name, 0, None, namechars);
            if seen.insert(addr) {
                funcsyms.push(symbol);
            } else {
                aliases.push(symbol);
            }
        }

        // A Mach-O `nlist` records no size; `data_symbols` guesses one from
        // the next symbol of its section, capped at 8 bytes. Demangled as the
        // ELF data names are ([`data_names`]). A name only the export trie
        // gives states no binding.
        let macho_data = crate::loader::macho_stubs::data_symbols(&file);
        let bindings = if macho_data.is_empty() { HashMap::new() } else { defined_bindings(&file) };
        for (addr, name, size) in macho_data {
            let binding = bindings.get(&(addr, name.clone())).copied();
            let spelling = name.clone();
            let (name, raw) = data_names(name, namechars);
            if name.is_empty() {
                continue;
            }
            let symbol = DataSym { addr, name, size, raw, spelling, source: NameSource::SymbolTable, binding, size_stated: false };
            if seen_data.insert(addr) {
                datasyms.push(symbol);
            } else {
                further_data.push(symbol);
            }
        }

        // 2. PLT stubs → imported library names.
        // (F) Per-format import resolution goes through the boundary; for ELF
        // `ElfFormat::resolve_imports` just calls the unchanged
        // `elf_plt::resolve_plt_imports`.
        let import_names: std::collections::HashMap<_, _> = funcsyms.iter().enumerate()
            .filter(|(_, s)| is_elf && (file.architecture() == Architecture::PowerPc
                || (crate::loader::kuna_mipsabi::is_mips(file.architecture())
                    && s.name == b"_MIPS_STUBS_")))
            .map(|(i, s)| (s.addr, i)).collect();
        // A Mach-O export the symbol table already named is that name in its C
        // spelling (`audit_export_a` for `_audit_export_a`), which lookup accepts
        // anyway; it is a second name only where this stream named the address.
        let mut named_by_imports: HashSet<u64> = HashSet::new();
        let glibc_names = if is_elf { crate::loader::elf_plt::mips_glibc_import_names(&file) } else { HashSet::new() };
        let mips_linkage = crate::loader::kuna_mipsstubs::linkage(&file);
        let mut segment_stubs = false;
        // Every import the stream names, `(address, name, spelling, source)`,
        // and each ELF PLT entry's slot with its import's name.
        let mut named_imports: Vec<(u64, Vec<u8>, Option<Vec<u8>>, NameSource)> = Vec::new();
        let mut elf_stub_slots: Vec<(u64, Vec<u8>)> = Vec::new();
        let names = if is_elf {
            let x86 = matches!(file.architecture(), Architecture::X86_64 | Architecture::X86_64_X32);
            let bindings = (mips_linkage.is_none() && file.dynamic_symbol_table().is_none()
                && (x86 || file.sections().next().is_none()))
                .then(|| crate::loader::elf_dynseg::bindings(&file, bytes));
            let (stubs, from_segments) = crate::loader::elf_plt::resolve_with_source(&file, bytes, bindings.as_ref());
            segment_stubs = from_segments;
            elf_functions.unproven_imports = crate::loader::elf_plt::unproven_imports(&file, &stubs).into_iter()
                .map(|addr| if arm32_decoder { addr & !1 } else { addr }).collect();
            if let Some(linkage) = &mips_linkage {
                elf_functions.bound_import_stubs.extend(linkage.stub_entries());
            } else {
                if let Some(bindings) = bindings {
                    for sym in bindings.functions {
                        let Some(raw_name) = sym.name else { continue };
                        let name = crate::loader::elf_plt::strip_version(raw_name);
                        if name.is_empty() { continue; }
                        let symbol = FuncSym::read(sym.addr, name, sym.size, None, namechars);
                        if seen.insert(sym.addr) {
                            funcsyms.push(symbol);
                        } else {
                            aliases.push(symbol);
                        }
                    }
                    elf_functions.bound_import_slots = bindings.slots;
                    elf_functions.exports = bindings.exports;
                    elf_functions.definitions.extend(bindings.definitions);
                } else {
                    elf_functions.bound_import_slots = crate::loader::elf_plt::undefined::slots(&file);
                }
                if file.architecture() == Architecture::Arm {
                    elf_functions.stub_entries.extend(crate::loader::elf_plt::arm_thumb_pairs(&stubs));
                }
                for stub in &stubs {
                    if let Some(slot) = stub.slot.filter(|slot| elf_functions.bound_import_slots.contains(slot)) {
                        elf_stub_slots.push((slot, stub.name.clone()));
                    }
                    if stub.slot.is_some_and(|slot| elf_functions.bound_import_slots.contains(&slot)) {
                        elf_functions.bound_import_stubs.insert(if arm32_decoder {stub.addr & !1} else {stub.addr});
                    }
                }
            }
            stubs.into_iter().map(Into::into).collect()
        } else {
            fmt.resolve_imports(&file, bytes)
        };
        for p in names {
            if is_elf { elf_functions.imports.insert(if arm32_decoder { p.addr & !1 } else { p.addr }); }
            if glibc_names.contains(&p.name) {
                elf_functions.glibc_imports.insert(p.addr, String::from_utf8_lossy(&p.name).into_owned());
            }
            let stated = |p: &crate::loader::format::ImportSym, size: u64| {
                let mut symbol = FuncSym::read(p.addr, p.name.clone(), size, None, namechars);
                symbol.source = p.source;
                if p.raw.is_some() {
                    symbol.raw = p.raw.clone();
                }
                symbol
            };
            if p.kind == crate::loader::format::ImportSymKind::Import {
                named_imports.push((p.addr, p.name.clone(), p.raw.clone(), p.source));
            }
            if seen.insert(p.addr) {
                if is_macho {
                    named_by_imports.insert(p.addr);
                }
                funcsyms.push(stated(&p, 0));
            } else if let Some(&i) = import_names.get(&p.addr) {
                let replacement = stated(&p, funcsyms[i].size);
                let previous = std::mem::replace(&mut funcsyms[i], replacement);
                aliases.push(FuncSym { size: 0, ..previous });
            } else if !is_macho
                || p.kind != crate::loader::format::ImportSymKind::Export
                || named_by_imports.contains(&p.addr)
            {
                aliases.push(stated(&p, 0));
            }
        }
        // A Mach-O symbol pointer whose import is a data object stays out of the
        // import stream (`machodataslots`), so it is no stub and no function
        // entry; its import still names the slot's record, with its spelling.
        if is_macho {
            named_imports.extend(
                crate::loader::macho_stubs::resolve_macho_data_import_slot_spellings(&file, bytes)
                    .into_iter()
                    .map(|(addr, name, raw)| (addr, name, Some(raw), NameSource::SymbolTable)),
            );
        }

        // 3. `.dynsym` defined functions (stripped-but-dynamic fallback): a
        //    dynamic binary stripped of `.symtab` still exports its defined
        //    functions in `.dynsym`.
        for sym in file.dynamic_symbols() {
            if sym.kind() == SymbolKind::Data {
                collect_data_sym(&sym, sym.address(), &mut datasyms, &mut further_data, &mut seen_data, namechars);
                continue;
            }
            if sym.kind() != SymbolKind::Text {
                continue;
            }
            if sym.is_undefined() {
                continue; // UND import placeholder (mirrors source #1)
            }
            let addr = elfv1.code_address(sym.address());
            let code = if arm32_decoder { addr & !1 } else { addr };
            if is_elf { elf_functions.definitions.insert(code); }
            let name = match sym.name_bytes() {
                Ok(n) if !n.is_empty() => crate::loader::elf_plt::strip_version(n),
                _ => continue,
            };
            if name.is_empty() {
                continue;
            }
            if let object::SymbolFlags::Elf { st_info, st_other } = sym.flags() {
                if crate::loader::elf_plt::undefined::exported_function(st_info, st_other) {
                    elf_functions.exports.insert(code);
                    if library && st_other & 3 == object::elf::STV_DEFAULT {
                        elf_functions.interposable.insert(code);
                    }
                }
            }
            let symbol = FuncSym::read(addr, name, sym.size(), Some(crate::kuna_namesource::symbol_binding(&sym)), namechars);
            if seen.insert(addr) || !elfv1.0.is_empty() {
                funcsyms.push(symbol);
            } else if is_elf {
                aliases.push(symbol);
            }
        }

        // A spelling the ELFv1 dedup drops (one name, another spelling) is
        // still a record's.
        let mut folded = Vec::new();
        if !elfv1.0.is_empty() {
            let mut aliases = HashSet::new();
            (funcsyms, folded) = std::mem::take(&mut funcsyms)
                .into_iter()
                .partition(|s| aliases.insert((s.addr, s.name.clone())));
        }
        let funcsym_alias_spellings = distinct_alias_spellings(&funcsyms, aliases.iter().chain(&folded));
        let funcsym_aliases = distinct_aliases(&funcsyms, aliases);

        // (kuna) MIPS GOT external slots → constant ranges, so the engine folds the
        // `lw $t9, off($gp)` indirect-call load to the stub address and resolves the
        // call to the import name (the analog of Ghidra's `setConstant` on the GOT
        // pointer entries in `MIPS_ElfExtension.fixupGot`).  Empty off-MIPS.
        // Through the boundary: `ElfFormat::const_ranges` is `mips_got_const_ranges`.
        let const_ranges = fmt.const_ranges(&file, bytes);

        let plt_local = fmt.local_import_targets(&file, bytes);

        // (kuna) The import pointer slots the funcsym walk above just registered
        // names at — recorded as addresses so the enumeration can tell a pointer
        // word from a function entry. Empty off-PE.
        if segment_stubs {
            // The segment scanner can also decode a defined wrapper's GOT jump.
            elf_functions.bound_import_stubs.retain(|stub| !elf_functions.definitions.contains(stub));
        }
        let import_slots = fmt.import_slots(&file, bytes);
        if is_elf {
            elf_stub_slots.extend(crate::loader::kuna_elfgotimports::resolve(&file));
            elf_stub_slots.extend(crate::loader::elf_plt::mips_import_slots(&file));
        }
        let data_spans = Spans::new(
            sections.iter().filter(|s| s.flags & section_flags::CODE == 0).map(|s| (s.vma, s.size)).collect(),
        );
        let in_data = |addr: u64| data_spans.contains(addr);
        let (mut import_stubs, mut import_slot_names) = import_bindings(
            named_imports,
            elf_stub_slots,
            &import_slots,
            is_elf.then_some(&elf_functions.bound_import_stubs),
            &in_data,
            arm32_decoder,
            if file.is_64() { 8 } else { 4 },
            &undefined_bindings(&file),
        );
        // A stripped Mach-O stub whose indirect-symbol entry `strip` overwrote is
        // named from its slot's chained bind (`stubbinds`): the stub and the slot
        // it jumps through state the bind's import together, with the binding
        // the chained import states.
        if is_macho {
            let mut named_slots: HashSet<u64> = import_slot_names.iter().map(|slot| slot.addr).collect();
            for bind in crate::loader::kuna_stubbinds::stub_binds(&file, bytes) {
                let spelling = bind.spelling.into_bytes();
                let import = spelling.strip_prefix(b"_").unwrap_or(&spelling).to_vec();
                import_stubs.push((bind.stub, import.clone()));
                if named_slots.insert(bind.slot) {
                    import_slot_names.push(NamedSlot {
                        addr: bind.slot,
                        width: 8,
                        name: import,
                        raw: Some(spelling),
                        source: NameSource::SymbolTable,
                        binding: Some(if bind.weak { "weak" } else { "global" }),
                    });
                }
            }
            import_stubs.sort_unstable();
            import_stubs.dedup_by_key(|stub| stub.0);
            import_slot_names.sort_by_key(|slot| slot.addr);
        }

        // (kuna `dynrelocs`) A linked image's `PT_LOAD` bytes are the LINKER's,
        // not the run-time loader's: every slot a dynamic relocation fills reads
        // back as 0. Fill them in here, on the owned segment copies, before
        // anything reads them; the RELRO-frozen subset that actually landed is
        // carried separately so the engine can fold those loads.
        let le_image = file.is_little_endian();
        let dynrelocs = crate::loader::kuna_dynrelocs::resolve(&file, bytes);
        let mut applied: HashSet<u64> = HashSet::new();
        let track = !dynrelocs.const_ranges.is_empty();
        for w in &dynrelocs.writes {
            if patch_segments(&mut segments, w.vma, w.value, w.width as usize, le_image) && track {
                applied.insert(w.vma);
            }
        }
        let dynreloc_const: Vec<(u64, u64)> =
            dynrelocs.const_ranges.into_iter().filter(|(lo, _)| applied.contains(lo)).collect();
        let fixups = fixup_coverage_of(&file, bytes, &dynrelocs.writes.iter().map(|w| w.vma).collect());

        let headers = elf_headers(&file);
        let library = library || !is_elf && file.kind() == object::ObjectKind::Dynamic;
        let closed_world = if library {
            kuna_sleigh::loadimage::ClosedWorld::Open("a shared library's exports are written by its loaders".into())
        } else {
            proven_closed_world(&file)
        };
        let metadata = headers.as_ref().map(metadata_ranges).unwrap_or_default();
        let flash_objects = crate::loader::kuna_globalref::flash_object_ranges(
            &file,
            sections.iter().map(|s| (s.vma, s.size, s.flags)),
        );
        Ok(ObjectLoadImage {
            runtime_code_relocation: runtime_code_relocation(&file),
            fixups,
            filename: filename.to_string(),
            arm_vfp_args: crate::loader::kuna_armfloatabi::vfp_args(&file),
            float_arg_registers: crate::loader::kuna_floatabi::float_arg_registers(&file),
            built_by_clang: crate::loader::kuna_spillselects::built_by_clang(&file),
            float_hardware: crate::loader::kuna_armfloatabi::fp_hardware(&file),
            callee_extends_returns: crate::loader::kuna_returnext::callee_extends_returns(&file),
            got_function_slots: crate::loader::kuna_elfgotimports::function_slots(&file),
            metadata,
            archtype,
            fallback_archtype,
            bytes: Arc::new(SegmentBytes { segments }),
            sections,
            section_metadata,
            image_entry,
            image_base: static_image_base(&file),
            segment_info,
            executable_segments,
            inaccessible_segments,
            datasym_exports: pe_data_exports(&file, &datasyms, &further_data, namechars),
            datasym_markers: data_markers(&file, &datasyms, &further_data, namechars),
            datasym_spellings: distinct_data_spellings(&datasyms, further_data),
            datasyms: distinct_data_names(datasyms, &[&funcsyms, &funcsym_aliases]),
            funcsyms,
            funcsym_aliases,
            funcsym_alias_spellings,
            func_split_parts,
            reloc_sections: Vec::new(),
            reloc_symbols: Vec::new(),
            data_exports: crate::loader::pe_iat::data_exports(&file)
                .into_iter()
                .chain(crate::loader::macho_stubs::data_exports(&file))
                .map(|(addr, name)| (addr, String::from_utf8_lossy(&name).into_owned()))
                .collect(),
            library,
            closed_world,
            import_words: import_words(&file),
            externally_visible: Some(
                file.exports()
                    .into_iter()
                    .flatten()
                    .flat_map(|e| [e.address(), e.address() & !1])
                    .collect(),
            ),
            data_objects: crate::loader::kuna_globalref::merged_ranges(data_object_rows),
            flash_objects,
            const_ranges,
            dynreloc_const,
            unresolved_fixups: dynrelocs.unresolved,
            import_slots,
            import_stubs,
            import_slot_names,
            nullable_relocations: Vec::new(),
            function_address_aliases: Vec::new(),
            plt_local,
            mips_linkage,
            elfv1,
            elf_functions,
            spaceid: None,
            buffer: RefCell::new(vec![0u8; BUFSIZE]),
            bufoffset: RefCell::new(!0u64), // ~((uintb)0)
            cursymbol: RefCell::new(0),
            cursection: RefCell::new(0),
        })
    }

    /// (kuna) Build the image from a **relocatable object** (`ET_REL`): lay the
    /// `SHF_ALLOC` sections out above
    /// [`RELOC_BASE`](crate::loader::reloc_object::RELOC_BASE), apply the `.rela.*`
    /// relocations, and rebase / extern-bind the symbols — producing
    /// the same `(segments, sections, funcsyms)` triple the linked `PT_LOAD` path
    /// produces.  Funcsym names are demangled + deduped exactly as on the linked
    /// path.  See [`crate::loader::reloc_object`].
    fn from_relocatable(
        filename: &str,
        file: &object::File,
        fmt: &dyn crate::loader::format::ObjectFormat,
        archtype: Vec<u8>,
        fallback_archtype: Option<Vec<u8>>,
        emit_diagnostics: bool,
    ) -> KunaResult<ObjectLoadImage> {
        use crate::loader::reloc_object;

        let layout = reloc_object::layout_relocatable(file, fmt);
        let got_range = layout.got_range;
        let import_slots = layout.import_slots.clone();
        let nullable_relocations = layout.nullable_relocations.clone();
        let function_address_aliases = layout.function_address_aliases.clone();
        let elfv1 = crate::loader::elfv1::Descriptors(
            layout
                .opd
                .iter()
                .map(|&(address, entry, toc)| crate::loader::elfv1::Descriptor { address, entry, toc })
                .collect(),
        );
        let reloc_sections = layout.section_info.clone();
        let reloc_symbols = layout.symbol_info.clone();

        // (kuna `msvcfpconst`) MSVC spells each floating-point literal in the name
        // of the COMDAT that holds it, and COMDAT folding leaves that symbol
        // undefined in every object but one. Decode the name back into the datum:
        // the undefined half gets bytes at its synthetic extern slot (which has no
        // backing at all otherwise), and both halves get a foldable range.
        let fpconst = crate::loader::kuna_msvcfpconst::plan(file, &layout);
        for w in &fpconst.warnings {
            kuna_base::notes::say_once(
                filename,
                &format!("[kuna msvcfpconst] {filename}: {w}"),
            );
        }

        // One bounded report per loader construction. Analysis-side consumers
        // may construct another layout for address rebasing, but never print it.
        if emit_diagnostics {
            for line in layout.diagnostics.report_lines() {
                kuna_base::notes::say_once(
                    filename,
                    &format!("[kuna ET_REL loader] {filename}: {line}"),
                );
            }
        }

        let mut segments: Vec<Segment> = layout
            .segments
            .into_iter()
            .map(|(vma, data)| Segment::file_backed(vma, data))
            .collect();
        segments.extend(
            fpconst.writes.into_iter().map(|(vma, data)| Segment::file_backed(vma, data)),
        );
        segments.sort_by_key(|s| s.vma);

        let sections: Vec<SectionInfo> = layout
            .sections
            .into_iter()
            .map(|(vma, size, flags)| SectionInfo { vma, size, flags, access: None })
            .collect();
        // The laid-out sections at their synthetic load VMAs, so the export
        // metadata names the addresses the rest of the export uses.
        let section_metadata: Vec<ObjectSectionMetadata> = file
            .sections()
            .filter_map(|sec| {
                let vma = *layout.section_vma.get(&sec.index())?;
                let name = sec.name().ok()?;
                Some(ObjectSectionMetadata::new(
                    name,
                    vma,
                    sec.size(),
                    sec.kind(),
                    sec.file_range(),
                    fmt.section_bits(name, sec.kind(), sec.flags()),
                ))
            })
            .collect();
        // Common symbols have allocated storage but no input section. Include
        // that storage without treating unresolved external slots as objects.
        let common_objects = layout.common_range.map(|(lo, hi)| (lo, hi - lo));
        let data_objects = crate::loader::kuna_globalref::merged_ranges(file.sections().filter_map(|sec| {
            let vma = *layout.section_vma.get(&sec.index())?;
            crate::loader::kuna_globalref::holds_program_objects(sec.name().ok()?, sec.kind())
                .then_some((vma, sec.size()))
        }).chain(common_objects));

        // Defined functions (rebased) + extern call targets, demangled + deduped
        // by address — the same `seen`/`demangle_funcsym_name` discipline the
        // linked path's `.symtab` loop uses, including its alias list.
        let namechars = symbolnamechars_mode();
        let mut funcsyms: Vec<FuncSym> = Vec::new();
        let mut aliases: Vec<FuncSym> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        let sizes: std::collections::HashMap<u64, u64> = layout.funcsizes.iter().copied().collect();
        for (addr, name) in layout.funcsyms {
            let size = sizes.get(&addr).copied().unwrap_or(0);
            if addr == 0 {
                continue;
            }
            let name = crate::loader::elf_plt::strip_version(&name);
            if name.is_empty() {
                continue;
            }
            let symbol = FuncSym::read(addr, name, size, None, namechars);
            if seen.insert(addr) {
                funcsyms.push(symbol);
            } else {
                aliases.push(symbol);
            }
        }
        let funcsym_alias_spellings = distinct_alias_spellings(&funcsyms, &aliases);
        let funcsym_aliases = distinct_aliases(&funcsyms, aliases);

        let mut datasyms = Vec::new();
        let mut seen_data = HashSet::new();
        let mut further_data = Vec::new();
        for sym in file.symbols().filter(|sym| sym.kind() == SymbolKind::Data) {
            let addr = match sym.section() {
                object::SymbolSection::Section(section) => layout
                    .section_vma
                    .get(&section)
                    .and_then(|base| base.checked_add(sym.address())),
                object::SymbolSection::Common => layout.extern_addr.get(&sym.index()).copied(),
                _ => None,
            };
            if let Some(addr) = addr {
                collect_data_sym(&sym, addr, &mut datasyms, &mut further_data, &mut seen_data, namechars);
            }
        }

        // Name the pointer word, whose size follows the ELF class even for N32.
        // Mapping the referent's name here would lose a dereference. Any symbol
        // of the object, defined or not, keeps the proposed spelling if it has it.
        if !layout.data_slots.is_empty() {
            let mut names: HashSet<Vec<u8>> = funcsyms.iter().chain(&funcsym_aliases)
                .map(|s| s.name.clone())
                .chain(file.symbols().filter_map(|s| data_symbol_name(&s, namechars)))
                .collect();
            let size = if file.is_64() { 8 } else { 4 };
            for (idx, addr) in layout.data_slots {
                let Ok(sym) = file.symbol_by_index(idx) else { continue };
                let Some((symbol, raw)) = data_symbol_names(&sym, namechars) else { continue };
                let name = pointer_slot_name(&symbol);
                let raw = raw.map(|raw| pointer_slot_name(&raw));
                if names.insert(name.clone()) {
                    let spelling = name.clone();
                    datasyms.push(DataSym { addr, name, size, raw, spelling, source: NameSource::Composed, binding: None, size_stated: false });
                }
            }
        }

        Ok(ObjectLoadImage {
            runtime_code_relocation: true,
            fixups: kuna_sleigh::loadimage::FixupCoverage::Unknown("a relocatable object links into other modules".into()),
            filename: filename.to_string(),
            arm_vfp_args: crate::loader::kuna_armfloatabi::vfp_args(&file),
            float_arg_registers: crate::loader::kuna_floatabi::float_arg_registers(&file),
            built_by_clang: crate::loader::kuna_spillselects::built_by_clang(&file),
            float_hardware: crate::loader::kuna_armfloatabi::fp_hardware(&file),
            callee_extends_returns: crate::loader::kuna_returnext::callee_extends_returns(&file),
            got_function_slots: crate::loader::kuna_elfgotimports::function_slots(&file),
            metadata: Vec::new(),
            archtype,
            fallback_archtype,
            bytes: Arc::new(SegmentBytes { segments }),
            sections,
            section_metadata,
            // A pre-link object declares no entry, and has no static base.
            image_entry: None,
            image_base: None,
            // No program headers on a relocatable object: the section table is
            // the only mapping story it has, and it always has one.
            segment_info: Vec::new(),
            executable_segments: Vec::new(),
            inaccessible_segments: Vec::new(),
            datasym_exports: pe_data_exports(file, &datasyms, &further_data, namechars),
            // A relocatable object's symbols name offsets in sections the
            // loader places itself; it lists no marker.
            datasym_markers: Vec::new(),
            datasym_spellings: distinct_data_spellings(&datasyms, further_data),
            datasyms: distinct_data_names(datasyms, &[&funcsyms, &funcsym_aliases]),
            funcsyms,
            funcsym_aliases,
            funcsym_alias_spellings,
            func_split_parts: Vec::new(),
            reloc_sections,
            reloc_symbols,
            data_exports: Vec::new(),
            externally_visible: None,
            library: true,
            closed_world: kuna_sleigh::loadimage::ClosedWorld::Open("a relocatable object links into other modules".into()),
            import_words: std::collections::BTreeMap::new(),
            data_objects,
            flash_objects: Vec::new(),
            const_ranges: Vec::new(),
            // (kuna) The foldable-range exception list. `dynrelocs` itself is
            // linked-image only (a relocatable object's relocations are already
            // applied by the layout pass); on this path the entries come from
            // `msvcfpconst`, whose ranges qualify for exactly the same reason —
            // a datum that is known by construction, not by policy — and from
            // a MIPS object's synthetic GOT.
            dynreloc_const: fpconst
                .const_ranges
                .into_iter()
                .chain(got_range.into_iter().flat_map(|range| outside(range, &import_slots)))
                .collect(),
            // The layout pass gives an undefined symbol an address of its own.
            unresolved_fixups: Default::default(),
            // A pre-link object has no Import Address Table: its external calls
            // are relocations, resolved by the layout pass. A MIPS object's
            // undefined weak symbols keep GOT entries the run-time loader fills.
            import_slots,
            import_stubs: Vec::new(),
            import_slot_names: Vec::new(),
            nullable_relocations,
            function_address_aliases,
            plt_local: Vec::new(),
            mips_linkage: crate::loader::kuna_mipsstubs::class_linkage(&file),
            elfv1,
            elf_functions: ElfFunctionProvenance::default(),
            spaceid: None,
            buffer: RefCell::new(vec![0u8; BUFSIZE]),
            bufoffset: RefCell::new(!0u64),
            cursymbol: RefCell::new(0),
            cursection: RefCell::new(0),
        })
    }

    /// Attach the image to a particular space (C++
    /// `LoadImageBfd::attachToSpace`).
    pub fn attach_to_space(&mut self, id: Rc<AddrSpace>) {
        self.spaceid = Some(id);
    }

    /// The resolved SLEIGH language id (also returned by [`LoadImage::get_arch_type`]).
    pub fn arch_id(&self) -> &[u8] {
        &self.archtype
    }

    /// The per-arch default-model fallback language id (design §2.2), if it
    /// differs from [`Self::arch_id`]. The engine tries this when the primary id
    /// — which may carry a format-specific compiler model (e.g. PE `:windows`) —
    /// does not resolve in the vendored SLEIGH DB.
    pub fn fallback_arch_id(&self) -> Option<&[u8]> {
        self.fallback_archtype.as_deref()
    }

    /// The mapped sections as `(vma, size, section_flags)` triples (the snapshot
    /// the `get_readonly`/`getNextSection` info walks ride). Exposed so a
    /// cross-crate gate can assert the per-format `section_bits` produced the
    /// right exec (`CODE`) / `READONLY` / `NOLOAD` bits on a real PE/Mach-O/ELF
    /// without re-parsing the object. The flags are
    /// `kuna_sleigh::loadimage::section_flags::*`.
    pub fn section_snapshot(&self) -> Vec<(u64, u64, u32)> {
        self.sections.iter().map(|s| (s.vma, s.size, s.flags)).collect()
    }

    /// (kuna) The load segments [`LoadImage::get_segments`] reports, each with
    /// the access its format states: read, write and execute from ELF
    /// `p_flags`, Mach-O `initprot` or a PE section's `Characteristics`, and
    /// read-only for a PE's header page, as the PE loader maps it. When
    /// SectionAlignment is below 0x1000 or not a multiple of it, loaders map a
    /// PE image with one protection or merge sections that share a page, so no
    /// region's access is stated: the header's and every section's access is
    /// unknown ([`pe_access_unstated`]). The segment flags keep only execute
    /// (CODE) and write (READONLY). Ascending by vma; empty for an ELF or COFF
    /// relocatable object, which is laid out by section. A Mach-O `MH_OBJECT`
    /// keeps its one segment.
    pub fn segment_records(&self) -> Vec<SegmentRecord> {
        self.segment_info.iter().map(|s| SegmentRecord { vma: s.vma, size: s.size, access: s.access }).collect()
    }

    /// The named sections as export metadata (see [`ObjectSectionMetadata`]).
    pub fn section_metadata(&self) -> &[ObjectSectionMetadata] {
        &self.section_metadata
    }

    /// The container's declared entry as a code address, if it declares one.
    pub fn image_entry(&self) -> Option<u64> {
        self.image_entry
    }

    /// The static image base ([`static_image_base`]), if the image has one.
    pub fn image_base(&self) -> Option<u64> {
        self.image_base
    }

    /// The validated PowerPC64 ELFv1 function descriptors; empty for every other image.
    pub fn elfv1_descriptors(&self) -> &crate::loader::elfv1::Descriptors {
        &self.elfv1
    }

    /// Executable `(vma, size)` extents. Sectionless ELF images use PF_X
    /// PT_LOAD ranges, including their in-memory tails.
    pub fn executable_ranges(&self) -> Vec<(u64, u64)> {
        if self.sections.is_empty() {
            return self.executable_segments.clone();
        }
        self.sections
            .iter()
            .filter(|s| s.flags & section_flags::CODE != 0)
            .map(|s| (s.vma, s.size))
            .collect()
    }

    /// (kuna) The `[start, stop]` (inclusive) ranges whose contents fold to a
    /// constant with the program-wide `option readonly` still off — the
    /// `PT_GNU_RELRO`-frozen dynamic-relocation slots (`dynrelocs`) on a linked
    /// image, the MSVC `__real@` FP-constant COMDATs (`msvcfpconst`) on a
    /// relocatable object.
    ///
    /// `get_readonly` already reports them, which paints `Varnode::readonly` — but
    /// the constant FOLD of a read-only global is gated globally by `option
    /// readonly` (`Architecture::readonlypropagate`, default off, and turning it on
    /// would fold every `.rodata` read in the program). These ranges are the
    /// narrow exception: values the LINKER computed, in memory the loader
    /// `mprotect`s read-only before `main`. The engine carries them on
    /// `Architecture::dynreloc_const` and `ActionVarnodeProps` folds a read-only
    /// varnode inside one even when global propagation is off.
    pub fn dynreloc_const_ranges(&self) -> &[(u64, u64)] {
        &self.dynreloc_const
    }

    /// (kuna `pltlocal`) `(stub, definition)` for each PLT stub the image's own
    /// relocations bind to a function it defines, ascending by stub.
    pub fn plt_local_targets(&self) -> &[(u64, u64)] {
        &self.plt_local
    }

    /// The MIPS ELF lazy-binding stubs and GOT-proven imports; `None` for any
    /// other image.
    pub fn mips_linkage(&self) -> Option<&crate::loader::kuna_mipsstubs::MipsLinkage> {
        self.mips_linkage.as_ref()
    }

    /// (kuna `globalref`) Sorted, merged `[start, stop]` ranges of the sections
    /// a program's own data objects live in ([`crate::loader::kuna_globalref`]).
    pub fn data_object_ranges(&self) -> &[(u64, u64)] {
        &self.data_objects
    }

    /// (kuna `globalref views`) Sorted, merged `[start, stop]` ranges of the
    /// executable sections of a Thumb-only image, which hold its constant data
    /// too ([`crate::loader::kuna_globalref::flash_object_ranges`]).
    pub fn flash_object_ranges(&self) -> &[(u64, u64)] {
        &self.flash_objects
    }

    /// (kuna) The image's import pointer slots as half-open `[lo, hi)` VMA
    /// ranges — the PE Import Address Table words.
    ///
    /// The loader registers a `FunctionSymbol` at each slot so a
    /// `call dword ptr [slot]` renders the import name, and that registration is
    /// what a name-keyed lookup and an explicit `--addr` selection resolve
    /// through. It is not a claim that a function BODY starts there: the slot
    /// holds a pointer the run-time loader writes. The engine reports these
    /// ranges so its whole-binary enumeration can decompile the image's code
    /// without inventing a body for every import.
    pub fn nullable_relocations(&self) -> &[kuna_decomp::kuna_nullable_reloc::NullableRelocation] {
        &self.nullable_relocations
    }

    pub fn import_slot_ranges(&self) -> &[(u64, u64)] {
        &self.import_slots
    }

    /// (kuna) `(alias, canonical)` VMA pairs for one function the image names
    /// at two addresses, such as a weak import's direct address and its slot.
    pub fn function_address_aliases(&self) -> &[(u64, u64)] {
        &self.function_address_aliases
    }

    /// The loader's function symbols as `(load_vma, name)` pairs — the SAME list
    /// `getNextSymbol` yields, but already **rebased** to the load VMA (for an
    /// `ET_REL` `.o` the raw `object` symbol address is section-relative; the
    /// loader's layout pass rebases each `SHF_ALLOC` section above
    /// [`RELOC_BASE`](crate::loader::reloc_object::RELOC_BASE) and rebases the
    /// symbols with it). Exposed for the FID generator
    /// ([`crate::fid::build`]), which needs the rebased `(addr, name)` to seed
    /// the Listing and label the hashed functions — the raw `object::File`
    /// addresses would point into the unrebased `.o` and miss every instruction.
    /// Names are lossy-UTF-8 decoded (the marshal convention stores them as bytes).
    pub fn func_symbols(&self) -> Vec<(u64, String)> {
        self.funcsyms
            .iter()
            .map(|s| (s.addr, String::from_utf8_lossy(&s.name).into_owned()))
            .collect()
    }

    /// The `(address, size)` of each function symbol whose symbol table states
    /// a size, sorted by address, the largest when names share one; raw
    /// addresses, Thumb bit included, rebased as [`Self::func_symbols`] is.
    pub fn func_symbol_sizes(&self) -> Vec<(u64, u64)> {
        let mut out: Vec<(u64, u64)> = self
            .funcsyms
            .iter()
            .chain(&self.funcsym_aliases)
            .filter(|s| s.size > 0)
            .map(|s| (s.addr, s.size))
            .collect();
        out.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        out.dedup_by_key(|s| s.0);
        out
    }

    /// The function names [`Self::func_symbols`] leaves out because an earlier
    /// name holds the same address (a local veneer ahead of its global, a weak
    /// alias beside its strong symbol, a second Mach-O `nlist` label at one entry,
    /// a MinGW `_fpreset` beside `fpreset`). Lookup-only aliases, never the
    /// reported name; raw addresses, Thumb bit included. A Mach-O export's C
    /// spelling (`audit_export_a` for `_audit_export_a`) is not a second name:
    /// lookup already accepts it.
    pub fn func_symbol_aliases(&self) -> Vec<(u64, String)> {
        self.funcsym_aliases
            .iter()
            .map(|s| (s.addr, String::from_utf8_lossy(&s.name).into_owned()))
            .collect()
    }

    /// The `(part, parent)` entries of each function part a compiler split
    /// off another function (`f.cold`, `f.cold.1`), matched on the raw
    /// symbol names, which demangling can make equal. Raw addresses, ISA
    /// bit included, rebased as [`Self::func_symbols`] is.
    pub fn func_split_parts(&self) -> &[(u64, u64)] {
        &self.func_split_parts
    }

    /// The original section coordinates retained for a relocatable object.
    /// Empty for a linked image.
    pub fn reloc_sections(&self) -> &[crate::loader::reloc_object::RelocSectionInfo] {
        &self.reloc_sections
    }

    /// Function-symbol provenance retained for a relocatable object. Defined
    /// records carry section coordinates; undefined records carry their
    /// synthetic extern VMA and no object location.
    /// These records contain functions only: undefined symbols require either
    /// a function symbol kind or external call/branch relocation evidence.
    /// Data-only external references have allocated VMAs but no record here.
    pub fn reloc_symbols(&self) -> &[crate::loader::reloc_object::RelocSymbolInfo] {
        &self.reloc_symbols
    }

    /// Each code import's `GLOB_DAT` GOT slot and import name
    /// ([`crate::loader::kuna_elfgotimports::function_slots`]).
    pub fn got_function_slots(&self) -> &[(u64, Vec<u8>)] {
        &self.got_function_slots
    }

    /// The loader's **data** symbols as `(vma, name, size)` triples — the
    /// `STT_OBJECT` half of the same `.symtab`/`.dynsym` walks [`Self::func_symbols`]
    /// reads, filtered to defined, named, non-zero-size entries (see [`DataSym`]).
    ///
    /// The engine installs each as a named, `undefined<size>`-typed global so a
    /// memory access of the object renders the symbol name (`optind`) rather than
    /// `dat_<addr>`, matching IDA Pro and Ghidra. A relocatable object's entries
    /// carry their section's synthetic load VMA. On MIPS the collection also
    /// names the pointer-sized words allocated for weak data references.
    pub fn data_symbols(&self) -> Vec<(u64, String, u64)> {
        self.datasyms
            .iter()
            .map(|s| (s.addr, String::from_utf8_lossy(&s.name).into_owned(), s.size))
            .collect()
    }

    /// (kuna) Each function symbol the loader read, in the order
    /// [`Self::func_symbols`] lists them (the order `getNextSymbol` yields),
    /// with the table's spelling, what states the name, and its binding.
    pub fn func_symbol_records(&self) -> Vec<LoaderSymbol> {
        self.funcsyms.iter().map(FuncSym::record).collect()
    }

    /// (kuna) [`Self::func_symbol_aliases`] as [`LoaderSymbol`] records.
    pub fn func_symbol_alias_records(&self) -> Vec<LoaderSymbol> {
        self.funcsym_aliases.iter().map(FuncSym::record).collect()
    }

    /// (kuna) Each function symbol at an address an earlier one holds, one
    /// record per spelling the table gives it there, where
    /// [`Self::func_symbol_alias_records`] keeps one per name: identical-code
    /// folding puts one generic function's instances at one address, under
    /// spellings the loader names alike. For records only; lookups read
    /// [`Self::func_symbol_aliases`].
    pub fn func_symbol_spelling_records(&self) -> Vec<LoaderSymbol> {
        self.funcsym_alias_spellings.iter().map(FuncSym::record).collect()
    }

    /// (kuna) Each [`Self::data_symbols`] entry with the table's spelling
    /// (unsanitized, `@VERSION` stripped), what states the name (the symbol
    /// table, or the loader's composed name for a relocatable object's pointer
    /// word), and the binding the table states: one per address, the first
    /// name the table gives there and the only one the engine may install
    /// ([`Self::data_symbol_spelling_records`] lists the table's further names
    /// there).
    pub fn data_symbol_records(&self) -> Vec<LoaderSymbol> {
        self.datasyms.iter().map(DataSym::record).collect()
    }

    /// (kuna) Each further name the symbol table gives a data object at an
    /// address a [`Self::data_symbols`] entry holds, one record per spelling,
    /// each with its own size and binding: glibc names one object `_environ`,
    /// `__environ` and `environ`, and two folded switch tables share one
    /// (`CSWTCH.102`, `CSWTCH.103`). The engine installs none of them and
    /// reads this list for the records only, though a lookup still resolves
    /// each one a Mach-O image exports ([`Self::data_exports`]).
    pub fn data_symbol_spelling_records(&self) -> Vec<LoaderSymbol> {
        self.datasym_spellings.iter().map(DataSym::record).collect()
    }

    /// (kuna) Each named PE data export that no data symbol spells at its
    /// address, with whether a data symbol or an earlier export already names
    /// that address: the export table's name and spelling, what states it (the
    /// symbol table, which covers the export table), and no size or binding,
    /// which the table states neither of. A DLL with no COFF symbol table names
    /// its exported data only here. The engine installs none of them; a lookup
    /// resolves each ([`Self::data_exports`]).
    pub fn data_export_records(&self) -> Vec<(LoaderSymbol, bool)> {
        self.datasym_exports.iter().map(|(sym, later)| (sym.record(), *later)).collect()
    }

    /// (kuna) Each data marker of an ELF image ([`data_markers`]): a symbol of
    /// no type, or a data object of no size, that the table defines in a
    /// section holding no code, or as absolute where the file states its place
    /// (`_DYNAMIC` and `_GLOBAL_OFFSET_TABLE_` on AArch64), with the size the
    /// table states (0 where it
    /// states none) and its binding, and with whether a data symbol or an
    /// earlier marker already names its address (`_end` on the first byte of
    /// another object). The engine installs none of them and looks none up;
    /// only the records read this list.
    pub fn data_marker_records(&self) -> Vec<(LoaderSymbol, bool)> {
        self.datasym_markers.iter().map(|(sym, later)| (sym.record(), *later)).collect()
    }

    /// (kuna) Each import stub the loader binds, as `(entry, import)`: an ELF
    /// PLT entry whose slot an import's relocation fills, a PE `jmp [slot]`
    /// thunk through an Import Address Table slot, or a Mach-O stub through its
    /// symbol pointer. The import is named as [`Self::import_slot_records`]
    /// names the slot that holds it: the import table's spelling, without a
    /// Mach-O name's leading `_` (the slot's record keeps that spelling), and a
    /// PE import by ordinal as the loader names it. Raw addresses, rebased as
    /// [`Self::func_symbols`] is.
    pub fn import_stubs(&self) -> Vec<(u64, String)> {
        self.import_stubs
            .iter()
            .map(|(addr, name)| (*addr, String::from_utf8_lossy(name).into_owned()))
            .collect()
    }

    /// (kuna) Each import slot: every [`Self::import_slot_ranges`] range, and
    /// each slot outside them the loader names an import for: an ELF slot an
    /// import's relocation fills, a MIPS global GOT entry of an undefined
    /// function, and a stripped Mach-O stub's slot, whose indirect-symbol entry
    /// `strip` overwrote, named from its chained bind. Each with the import the
    /// loader names it for. Ascending by address.
    pub fn import_slot_records(&self) -> Vec<ImportSlotRecord> {
        let by_addr: HashMap<u64, &NamedSlot> = self.import_slot_names.iter().map(|s| (s.addr, s)).collect();
        let named = |addr: u64| {
            let slot = by_addr.get(&addr)?;
            let name = String::from_utf8_lossy(&slot.name).into_owned();
            let raw = slot.raw.as_ref().map(|raw| String::from_utf8_lossy(raw).into_owned());
            let origin = NameOrigin::spelled(slot.source, &name, raw.unwrap_or_default());
            Some(((name, origin), slot.binding))
        };
        let record = |addr: u64, size: u64| {
            let (import, binding) = named(addr).map_or((None, None), |(import, binding)| (Some(import), binding));
            ImportSlotRecord { addr, size, import, binding }
        };
        let mut out: Vec<ImportSlotRecord> =
            self.import_slots.iter().map(|&(lo, hi)| record(lo, hi.wrapping_sub(lo))).collect();
        out.sort_by_key(|s| s.addr);
        let covered = |addr: u64| {
            let below = out.partition_point(|s| s.addr <= addr);
            below.checked_sub(1).is_some_and(|i| addr - out[i].addr < out[i].size)
        };
        let rest: Vec<ImportSlotRecord> = self
            .import_slot_names
            .iter()
            .filter(|slot| !covered(slot.addr))
            .map(|slot| record(slot.addr, slot.width))
            .collect();
        out.extend(rest);
        out.sort_by_key(|s| s.addr);
        out
    }

    /// The symbol table's own spelling of each [`Self::data_symbols`] entry whose
    /// name is demangled, as `(vma, name, raw name)`: `_ZN2ns7counterE` for
    /// `ns::counter`.
    pub fn data_symbol_raw_names(&self) -> Vec<(u64, String, String)> {
        self.datasyms
            .iter()
            .filter_map(|s| {
                let raw = String::from_utf8_lossy(s.raw.as_ref()?).into_owned();
                Some((s.addr, String::from_utf8_lossy(&s.name).into_owned(), raw))
            })
            .collect()
    }

    /// A PE or Mach-O image's data exports as `(vma, name)`: the named exports outside
    /// every code section. They carry no extent, so they name addresses for
    /// lookup only and never become globals.
    pub fn data_exports(&self) -> &[(u64, String)] {
        &self.data_exports
    }

    /// Write `data` over the mapped bytes at `vma` (the write twin of
    /// [`SegmentBytes::fill_span`], and the loader half of `--assert bytes`).
    ///
    /// Resolved through [`SegmentBytes::find_section`] so an overlay lands in
    /// exactly the segment a read at the same address would come from, and
    /// refused unless that segment maps the whole span: a partial write would
    /// leave half a stated instruction stream in place, which is worse than not
    /// taking the statement at all.  A span reaching into the segment's
    /// zero-filled RAM tail materialises that tail first — the caller is stating
    /// what the running program put there, which is precisely a `.bss`-style
    /// region's content.
    fn overlay_span(&mut self, vma: u64, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Err("an overlay needs at least one byte".into());
        }
        let end = vma
            .checked_add(data.len() as u64) // cast: overlay byte count
            .ok_or_else(|| "the overlay wraps past the end of the address space".to_string())?;
        let bytes = Arc::get_mut(&mut self.bytes).ok_or_else(|| {
            "cannot overlay image bytes while a shared decode view is active".to_string()
        })?;
        let idx = bytes
            .find_section(vma)
            .filter(|(idx, secsize)| {
                let seg_vma = bytes.segments[*idx].vma;
                vma >= seg_vma && end <= seg_vma.wadd(*secsize)
            })
            .map(|(idx, _)| idx)
            .ok_or_else(|| format!("no loaded segment maps {vma:#x}-{end:#x}"))?;
        let seg = &mut bytes.segments[idx];
        let off = (vma - seg.vma) as usize; // cast: offset within a mapped segment
        let stop = off + data.len();
        let segment = seg.data.make_owned();
        if stop > segment.len() {
            segment.resize(stop, 0);
        }
        segment[off..stop].copy_from_slice(data);
        // The 512-byte read window may straddle what just moved; drop it.
        *self.bufoffset.borrow_mut() = !0u64;
        Ok(())
    }

}

impl LoadImage for ObjectLoadImage {
    fn is_elf_exported_function(&self, entry: &Address) -> bool {
        self.in_code_space(entry) && self.elf_functions.exports.contains(&entry.get_offset())
    }

    fn is_externally_visible(&self, addr: &Address, writable: bool) -> bool {
        self.in_code_space(addr)
            && (self.library || !writable)
            && self.externally_visible.as_ref().map_or(true, |set| {
                set.contains(&addr.get_offset()) || self.elf_functions.exports.contains(&addr.get_offset())
            })
    }

    fn closed_world(&self) -> kuna_sleigh::loadimage::ClosedWorld {
        self.closed_world.clone()
    }

    fn kuna_metadata_ranges(&self) -> Vec<(u64, u64)> {
        self.metadata.clone()
    }

    fn kuna_import_word(&self, addr: u64) -> Option<kuna_sleigh::loadimage::ImportWord> {
        let name = self.import_words.get(&addr)?.clone();
        let proven = !self.elf_functions.unproven_imports.contains(&addr);
        Some(kuna_sleigh::loadimage::ImportWord { name, proven })
    }

    fn is_interposable_function(&self, entry: &Address) -> bool {
        self.in_code_space(entry) && self.elf_functions.interposable.contains(&entry.get_offset())
    }

    fn is_elf_import_entry(&self, entry: &Address) -> bool {
        self.in_code_space(entry) && self.elf_functions.bound_import_stubs.contains(&entry.get_offset())
    }

    fn is_elf_import_slot(&self, entry: &Address) -> bool {
        self.in_code_space(entry) && self.elf_functions.bound_import_slots.contains(&entry.get_offset())
    }

    fn fixup_coverage(&self) -> kuna_sleigh::loadimage::FixupCoverage {
        self.fixups.clone()
    }

    fn is_unresolved_fixup(&self, addr: &Address, size: u32) -> bool {
        let start = addr.get_offset();
        self.in_code_space(addr)
            && self.unresolved_fixups.range(start..start.saturating_add(u64::from(size))).next().is_some()
    }

    fn arm_vfp_args(&self) -> bool { self.arm_vfp_args }

    fn float_arg_registers(&self) -> Option<bool> { self.float_arg_registers }

    fn built_by_clang(&self) -> bool { self.built_by_clang }

    fn float_hardware(&self) -> Option<bool> { self.float_hardware }

    fn callee_extends_returns(&self) -> Option<bool> { self.callee_extends_returns }

    fn get_file_name(&self) -> &str {
        &self.filename
    }

    fn load_fill(&mut self, ptr: &mut [u8], addr: &Address) -> KunaResult<()> {
        let space = addr
            .get_space()
            .expect("ObjectLoadImage::loadFill: address with null space (C++ UB)");
        match &self.spaceid {
            Some(sp) if Rc::ptr_eq(sp, space) => {}
            _ => {
                return Err(KunaError::data_unavail(format!(
                    "Trying to get loadimage bytes from space: {}",
                    space.get_name()
                )));
            }
        }
        windowed_load_fill(&*self.bytes, &self.buffer, &self.bufoffset, ptr, addr)
    }

    fn mapped_bytes(&self, addr: &Address, size: u32) -> Option<bool> {
        let start = addr.get_offset();
        Some(self.in_code_space(addr) && start.checked_add(u64::from(size))
            .is_some_and(|end| self.bytes.mapped_covers(start, end)))
    }

    fn supplied_bytes(&self, addr: &Address, size: u32) -> Option<bool> {
        let start = addr.get_offset();
        Some(self.in_code_space(addr) && start.checked_add(u64::from(size))
            .is_some_and(|end| self.bytes.supplied_covers(start, end)))
    }

    fn backing_segment_flags(&self, offset: u64) -> Option<u32> {
        let (index, _) = self.bytes.find_section(offset)?;
        let segment = &self.bytes.segments[index];
        (offset.checked_sub(segment.vma)? < segment.data.len() as u64)
            .then_some(segment.flags).flatten()
    }

    fn shared_bytes(&self) -> Option<Arc<dyn ImageBytes>> {
        Some(Arc::clone(&self.bytes) as Arc<dyn ImageBytes>)
    }

    fn read_window(&self) -> Option<u64> {
        Some(*self.bufoffset.borrow())
    }

    fn restore_read_window(&self, offset: u64) {
        restore_window(&*self.bytes, &self.buffer, &self.bufoffset, offset);
    }

    fn open_symbols(&self) {
        *self.cursymbol.borrow_mut() = 0;
    }

    fn get_next_symbol(&self, record: &mut LoadImageFunc) -> bool {
        let mut cur = self.cursymbol.borrow_mut();
        if *cur >= self.funcsyms.len() {
            return false;
        }
        let sym = &self.funcsyms[*cur];
        *cur += 1;
        record.name = sym.name.clone();
        let space = self
            .spaceid
            .as_ref()
            .expect("ObjectLoadImage::getNextSymbol before attachToSpace (C++ null space)");
        record.address = Address::new(Rc::clone(space), sym.addr);
        true
    }

    fn open_section_info(&self) {
        *self.cursection.borrow_mut() = 0;
    }

    fn get_next_section(&self, record: &mut LoadImageSection) -> bool {
        let mut cur = self.cursection.borrow_mut();
        if *cur >= self.sections.len() {
            return false;
        }
        let sec = &self.sections[*cur];
        let space = self
            .spaceid
            .as_ref()
            .expect("ObjectLoadImage::getNextSection before attachToSpace (C++ null space)");
        record.address = Address::new(Rc::clone(space), sec.vma);
        record.size = sec.size;
        record.flags = sec.flags;
        *cur += 1;
        // C++ returns whether *another* section follows.
        *cur < self.sections.len()
    }

    fn get_segments(&self) -> Vec<(u64, u64, u32)> {
        self.segment_info.iter().map(|s| (s.vma, s.size, s.flags)).collect()
    }

    fn kuna_section_names(&self) -> Vec<(u64, u64, String)> {
        self.section_metadata().iter().map(|s| (s.vma, s.size, s.name.clone())).collect()
    }

    fn inaccessible_segments(&self) -> Vec<(u64, u64)> {
        self.inaccessible_segments.clone()
    }

    fn kuna_overlay_bytes(&mut self, addr: &Address, data: &[u8]) -> KunaResult<()> {
        let space = addr
            .get_space()
            .expect("ObjectLoadImage::kuna_overlay_bytes: address with null space");
        match &self.spaceid {
            Some(sp) if Rc::ptr_eq(sp, space) => {}
            _ => {
                return Err(KunaError::data_unavail(format!(
                    "Trying to overlay loadimage bytes in space: {}",
                    space.get_name()
                )));
            }
        }
        self.overlay_span(addr.get_offset(), data).map_err(KunaError::data_unavail)
    }

    fn get_readonly(&self, list: &mut RangeList) {
        // List all ranges that are read only (C++ `LoadImageBfd::getReadonly`).
        let Some(space) = self.spaceid.as_ref() else {
            return;
        };
        // (kuna) The MIPS GOT external slots, marked constant so the engine folds
        // the `lw $t9, off($gp)` indirect-call load to the stub address (the analog
        // of Ghidra's `setConstant` on the GOT pointer entries).  Empty off-MIPS.
        for &(start, stop) in &self.const_ranges {
            list.insert_range(Rc::clone(space), start, stop);
        }
        // (kuna) The constant-by-construction ranges: the dynamic-relocation slots
        // `PT_GNU_RELRO` freezes (read-only in the run-time image, so their
        // relocated contents are trustworthy) and the MSVC `__real@` FP-constant
        // COMDATs (whose value is spelled in the symbol name).
        for &(start, stop) in &self.dynreloc_const {
            list.insert_range(Rc::clone(space), start, stop);
        }
        for sec in &self.sections {
            if sec.flags & section_flags::READONLY != 0 {
                if sec.size == 0 {
                    continue;
                }
                let start = sec.vma;
                let stop = start.wadd(sec.size).wsub(1);
                list.insert_range(Rc::clone(space), start, stop);
            }
        }
    }

    fn get_arch_type(&self) -> Vec<u8> {
        self.archtype.clone()
    }

    fn adjust_vma(&mut self, adjust: i64) {
        // C++ `LoadImageBfd::adjustVma` (`loadimage_bfd.cc:67`): scale the shift by wordsize.
        let spaceid = self
            .spaceid
            .as_ref()
            .expect("ObjectLoadImage::adjustVma before attachToSpace (C++ null space deref)");
        let badjust = AddrSpace::address_to_byte(adjust as u64, spaceid.get_word_size());
        let bytes = Arc::get_mut(&mut self.bytes).expect("image bytes already shared");
        for s in &mut bytes.segments {
            s.vma = s.vma.wadd(badjust);
        }
        for s in &mut self.sections {
            s.vma = s.vma.wadd(badjust);
        }
        for s in &mut self.segment_info {
            s.vma = s.vma.wadd(badjust);
        }
        for (vma, _) in self.executable_segments.iter_mut().chain(&mut self.inaccessible_segments) {
            *vma = vma.wadd(badjust);
        }
        self.elfv1.adjust_vma(badjust);
        self.elf_functions.definitions = self.elf_functions.definitions.drain()
            .map(|addr| addr.wadd(badjust)).collect();
        self.elf_functions.exports = self.elf_functions.exports.drain()
            .map(|addr| addr.wadd(badjust)).collect();
        self.elf_functions.imports = self.elf_functions.imports.drain()
            .map(|addr| addr.wadd(badjust)).collect();
        for set in [
            &mut self.elf_functions.bound_import_stubs,
            &mut self.elf_functions.bound_import_slots,
            &mut self.elf_functions.unproven_imports,
        ] {
            *set = set.drain().map(|addr| addr.wadd(badjust)).collect();
        }
        self.elf_functions.ambiguous_mips_stubs = self.elf_functions.ambiguous_mips_stubs.drain()
            .map(|addr| addr.wadd(badjust)).collect();
        self.elf_functions.glibc_imports = self.elf_functions.glibc_imports.drain()
            .map(|(addr, name)| (addr.wadd(badjust), name)).collect();
        for s in self.funcsyms.iter_mut().chain(&mut self.funcsym_aliases).chain(&mut self.funcsym_alias_spellings) {
            s.addr = s.addr.wadd(badjust);
        }
        for (addr, _) in &mut self.import_stubs {
            *addr = addr.wadd(badjust);
        }
        for slot in &mut self.import_slot_names {
            slot.addr = slot.addr.wadd(badjust);
        }
        for sym in self
            .datasyms
            .iter_mut()
            .chain(&mut self.datasym_spellings)
            .chain(self.datasym_exports.iter_mut().map(|(sym, _)| sym))
            .chain(self.datasym_markers.iter_mut().map(|(sym, _)| sym))
        {
            sym.addr = sym.addr.wadd(badjust);
        }
        for (part, parent) in &mut self.func_split_parts {
            *part = part.wadd(badjust);
            *parent = parent.wadd(badjust);
        }
        for s in &mut self.section_metadata {
            s.vma = s.vma.wadd(badjust);
        }
        if let Some(entry) = &mut self.image_entry {
            *entry = entry.wadd(badjust);
        }
        for r in &mut self.const_ranges {
            r.0 = r.0.wadd(badjust);
            r.1 = r.1.wadd(badjust);
        }
        for r in &mut self.dynreloc_const {
            r.0 = r.0.wadd(badjust);
            r.1 = r.1.wadd(badjust);
        }
        self.unresolved_fixups = self.unresolved_fixups.iter().map(|slot| slot.wadd(badjust)).collect();
        for r in &mut self.nullable_relocations {
            r.field = r.field.wadd(badjust);
            r.symbol = r.symbol.wadd(badjust);
            if r.slot != 0 { r.slot = r.slot.wadd(badjust); }
        }
        for r in self.function_address_aliases.iter_mut().chain(&mut self.import_slots) {
            r.0 = r.0.wadd(badjust);
            r.1 = r.1.wadd(badjust);
        }
        for r in &mut self.plt_local {
            r.0 = r.0.wadd(badjust);
            r.1 = r.1.wadd(badjust);
        }
        self.elf_functions.stub_entries =
            self.elf_functions.stub_entries.drain().map(|(entry, stub)| (entry.wadd(badjust), stub.wadd(badjust))).collect();
        if let Some(linkage) = &mut self.mips_linkage {
            for r in &mut linkage.transfers {
                r.0 = r.0.wadd(badjust);
                r.1 = r.1.wadd(badjust);
            }
        }
        for r in self.data_objects.iter_mut().chain(self.flash_objects.iter_mut()) {
            r.0 = r.0.wadd(badjust);
            r.1 = r.1.wadd(badjust);
        }
        for r in &mut self.metadata {
            r.0 = r.0.wadd(badjust);
        }
        self.import_words = std::mem::take(&mut self.import_words).into_iter()
            .map(|(addr, name)| (addr.wadd(badjust), name)).collect();
        if let Some(set) = &mut self.externally_visible {
            *set = set.drain().map(|addr| addr.wadd(badjust)).collect();
        }
        if let kuna_sleigh::loadimage::FixupCoverage::Complete(words) = &mut self.fixups {
            *words = Arc::new(words.iter().map(|(addr, width)| (addr.wadd(badjust), *width)).collect());
        }
        // A shifted segment set may no longer be vma-sorted only if `badjust`
        // wraps a subset past the top of the space; for a real ELF every vma
        // shifts by the same amount so the order is preserved (matching BFD,
        // which never re-sorts).
    }
}

/// The compiler id of `x86delphi.cspec`: Delphi's own functions pass their first
/// arguments in EAX, EDX and ECX.
const DELPHI: &str = "borlanddelphi";

/// Resolve the SLEIGH **language id** for an object (the `getArchType` payload).
/// This is the kuna substitution for the Ghidra Java-side BFD-name -> language
/// map: it reads the machine + endianness + class directly and returns the id
/// `SleighArchitecture::resolveArchitecture` consumes (e.g.
/// `x86:LE:64:default:gcc`).
///
/// The arch -> language-stem match is format-independent (`object` collapses
/// `e_machine`/`IMAGE_FILE_MACHINE_*`/Mach-O `cputype` into one
/// [`Architecture`]). The compiler-model field comes from
/// [`ObjectFormat::compiler_model`](crate::loader::format::ObjectFormat::compiler_model),
/// falling back to the per-architecture default (`gcc`/`default`) when the
/// format has no model for that architecture.
///
/// PARTIAL: covers the common machines kuna ships a `.sla` for.  An unmapped
/// machine is a `LowlevelError` naming it (the caller falls back to an explicit
/// `--target` language id).
fn language_id_for(
    file: &object::File,
    fmt: &dyn crate::loader::format::ObjectFormat,
    bytes: &[u8],
    filename: &str,
    arch: Architecture,
    target: Option<&str>,
) -> KunaResult<Vec<u8>> {
    if let Some(target) = target {
        return Ok(target.as_bytes().to_vec());
    }
    let (octeon, mips_detail) = crate::loader::kuna_mipsocteon::probe(file);
    let target_error = |reason: &str| KunaError::lowlevel(format!("File: {filename}: {reason}; pass an explicit --target"));
    if let Some(id) = octeon.map_err(|reason| target_error(mips_detail.as_deref().unwrap_or(reason)))? {
        return Ok(id.into_bytes());
    }
    if let Some(id) = crate::loader::kuna_ppcaputarget::language_id(file) {
        return Ok(id.into_bytes());
    }
    if let Some(id) = crate::loader::kuna_ppc64elfv2target::language_id(file) {
        return Ok(id.into_bytes());
    }
    if let Some(id) = crate::loader::kuna_tricoretarget::language_id(file) {
        return Ok(id.into_bytes());
    }
    if let Some(id) = crate::loader::kuna_mipstarget::language_id(file)? {
        return Ok(id.into_bytes());
    }
    if let Some(id) = crate::loader::kuna_riscvzc::language_id(file)
        .map_err(|error| KunaError::lowlevel(format!("File: {filename}: {error}; pass an explicit --target")))?
    {
        return Ok(id.into_bytes());
    }
    let little = file.is_little_endian();
    let endian = if little { "LE" } else { "BE" };
    // (PR-8 §3.7) Pointer-auth arm64e spec selection, GATED + opt-in: an arm64e
    // Mach-O (`cpusubtype` CPU_SUBTYPE_ARM64E) selects the Apple-Silicon SLEIGH
    // spec (`AARCH64:LE:64:AppleSilicon`) instead of the generic v8A. This is the
    // ONLY thing arm64e changes (import naming / symbols are unaffected). On by
    // default (the `macho-arm64e` gate); unless it is off, on an arm64e Mach-O
    // the AppleSilicon id wins over the composed `v8A` id below.
    if let Some(apple_id) = crate::loader::format::macho::apple_silicon_id(fmt, arch, bytes) {
        return Ok(apple_id.into_bytes());
    }
    // The format's default-ABI compiler model for this arch.  For ELF this is
    // `gcc` (x86/RISCV) / `default` (everything else), reproducing the old
    // hard-coded id strings exactly.
    let model = if arch == Architecture::I386 && crate::loader::kuna_delphiprogram::is_delphi_program(file) {
        Some(DELPHI)
    } else {
        fmt.compiler_model(arch)
    };
    // (kuna `goabi`) A Go image takes the vendored golang compiler spec on the
    // three architectures that ship one: Go's register ABI is not the platform
    // C ABI (RAX/RBX/… carry arguments and multiple returns on x86-64), so
    // under the default model every Go function's parameters are invisible and
    // a second return value is dead-coded away with the statements feeding it.
    // Cheap gates first: the env toggle (`option goabi off` clears it), the
    // arch allowlist, then language detection (which honours the
    // `KUNA_SOURCELANG` force). Everything else keeps `model` untouched, and
    // the engine's default-model retry covers a spec that fails to load.
    let model = if kuna_decomp::kuna_goabi::goabi_env_enabled()
        && little
        && matches!(arch, Architecture::X86_64 | Architecture::I386 | Architecture::Aarch64)
        && crate::sourcelang::effective_compiler(file, bytes).is_golang()
    {
        Some("golang")
    } else {
        model
    };
    let id: String = match compose_language_id(arch, endian, model) {
        Some(id) => id,
        None => {
            if let Some(detail) = mips_detail {
                return Err(target_error(&detail));
            }
            return Err(KunaError::lowlevel(format!(
                "File: {filename} : unsupported machine {arch:?} \
                 (no kuna SLEIGH language; pass an explicit --target language id)"
            )));
        }
    };
    Ok(id.into_bytes())
}

/// The per-arch *default-model* fallback language id (design §2.2): the same
/// arch/endian stem as `primary`, but with the compiler model dropped to the
/// per-arch default (`compose_language_id(arch, endian, None)` — `gcc` for
/// x86/RISCV, `default` elsewhere). Returns `Some` only when it differs from
/// `primary` (so an ELF, whose primary already uses the default model, gets
/// `None` — no behavior change on the established path).
///
/// The engine uses this as a one-step retry: if a format's chosen model (e.g.
/// PE's `:windows`) is not vendored for this arch, falling back to the arch
/// default beats erroring out — wrong calling-convention details still yield a
/// decompile.
fn fallback_language_id(
    file: &object::File,
    arch: Architecture,
    primary: &[u8],
) -> Option<Vec<u8>> {
    if file.format() == object::BinaryFormat::Elf && arch == Architecture::PowerPc {
        return None;
    }
    if file.format() == object::BinaryFormat::Elf
        && matches!(arch, Architecture::Mips | Architecture::Mips64 | Architecture::Mips64_N32)
    {
        return None;
    }
    let endian = if file.is_little_endian() { "LE" } else { "BE" };
    let fallback = compose_language_id(arch, endian, None)?;
    if fallback.as_bytes() == primary {
        None
    } else {
        Some(fallback.into_bytes())
    }
}

use object::pe::{IMAGE_FILE_MACHINE_ARM, IMAGE_FILE_MACHINE_ARMNT, IMAGE_FILE_MACHINE_THUMB};

/// Parse an object, including bare THUMB COFF omitted by `object`'s magic dispatch.
pub fn parse_object(bytes: &[u8]) -> object::read::Result<object::File<'_>> {
    if bytes.starts_with(&IMAGE_FILE_MACHINE_THUMB.to_le_bytes()) {
        object::read::coff::CoffFile::parse(bytes).map(object::File::Coff)
    } else {
        object::File::parse(bytes)
    }
}

/// (kuna, issue #1971) The static image base of a linked image, in the address
/// space its functions are listed in: a PE's optional-header `ImageBase`, else
/// the lowest address of a segment the file backs (an ELF's first `PT_LOAD`, a
/// Mach-O's `__TEXT`). `None` for a relocatable object, which is laid out at
/// synthetic addresses, and for an image that maps no file bytes.
pub fn static_image_base(file: &object::File) -> Option<u64> {
    if file.kind() == object::ObjectKind::Relocatable {
        return None;
    }
    if file.format() == object::BinaryFormat::Pe {
        return Some(file.relative_address_base());
    }
    file.segments()
        .filter(|segment| segment.file_range().1 != 0)
        .map(|segment| segment.address())
        .min()
}

/// Architecture used for language selection when the neutral parser does not
/// recognize a container's machine value. PE/COFF machines `0x01c0` (`ARM`)
/// and `0x01c2` (`THUMB`) are both documented 32-bit little-endian ARM code
/// values the parser leaves `Unknown`; what each says about the decode mode is
/// [`pe_arm_mode_policy`]'s question, not this one's.
pub fn effective_architecture(file: &object::File, bytes: &[u8]) -> Architecture {
    let parsed = file.architecture();
    if parsed != Architecture::Unknown {
        return parsed;
    }
    match container_machine(file, bytes) {
        Some(IMAGE_FILE_MACHINE_ARM | IMAGE_FILE_MACHINE_THUMB) => Architecture::Arm,
        _ => parsed,
    }
}

/// The PE-family machine words kuna ships a SLEIGH language for. One list,
/// read by the bare-COFF dispatcher, the TE probe, and both loaders' machine
/// tables, so a machine added to one is added to all.
pub const PE_MACHINES: [u16; 6] = [
    object::pe::IMAGE_FILE_MACHINE_I386,
    object::pe::IMAGE_FILE_MACHINE_AMD64,
    IMAGE_FILE_MACHINE_ARM,
    IMAGE_FILE_MACHINE_THUMB,
    IMAGE_FILE_MACHINE_ARMNT,
    object::pe::IMAGE_FILE_MACHINE_ARM64,
];

/// The `object` architecture a PE-family machine word names, for
/// [`PE_MACHINES`]. The three ARM words share one architecture; what each says
/// about the decode mode is [`pe_arm_mode_policy`]'s question.
pub fn pe_machine_architecture(machine: u16) -> Option<Architecture> {
    Some(match machine {
        object::pe::IMAGE_FILE_MACHINE_I386 => Architecture::I386,
        object::pe::IMAGE_FILE_MACHINE_AMD64 => Architecture::X86_64,
        IMAGE_FILE_MACHINE_ARM | IMAGE_FILE_MACHINE_THUMB | IMAGE_FILE_MACHINE_ARMNT => {
            Architecture::Arm
        }
        object::pe::IMAGE_FILE_MACHINE_ARM64 => Architecture::Aarch64,
        _ => return None,
    })
}

/// Whether a SLEIGH language id decodes as 32-bit ARM (processor `ARM`, width
/// `32`) — the property every Thumb-bit rule keys on.
pub fn is_arm32_language(arch_id: &str) -> bool {
    let mut fields = arch_id.split(':');
    fields.next() == Some("ARM") && fields.nth(1) == Some("32")
}

/// What a PE-family machine word says about the ARM decode mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmModePolicy {
    /// The whole instruction stream is Thumb.
    WholeImageThumb,
    /// Only the entry's low bit is evidence; the `entrythumbflow` walk carries
    /// it along the reachable flow.
    EntryBit,
}

/// The one table both PE-family loaders read. `ARMNT` is Thumb-only by
/// definition on every container and `ARM` may interwork on every container;
/// `THUMB` (`0x1c2`) is the word the two families read differently. Windows
/// names it Thumb and a PE carrying it is painted as such; the UEFI bindings
/// name the same value `ARMTHUMB_MIXED` and its modules interwork, so a TE
/// carrying it relies on the entry bit. That is a container-family decision,
/// and it is made here once rather than in each loader.
pub fn pe_arm_mode_policy(machine: u16, uefi_te: bool) -> Option<ArmModePolicy> {
    match machine {
        IMAGE_FILE_MACHINE_ARMNT => Some(ArmModePolicy::WholeImageThumb),
        IMAGE_FILE_MACHINE_THUMB if !uefi_te => Some(ArmModePolicy::WholeImageThumb),
        IMAGE_FILE_MACHINE_THUMB | IMAGE_FILE_MACHINE_ARM => Some(ArmModePolicy::EntryBit),
        _ => None,
    }
}

/// Container-level whole-image ARM decode-mode evidence for a PE/COFF image:
/// `Some(true)` when [`pe_arm_mode_policy`] says the whole stream is Thumb.
/// Other formats and machines provide no whole-image hint.
pub fn arm_isa_hint(file: &object::File, bytes: &[u8]) -> Option<bool> {
    match pe_arm_mode_policy(container_machine(file, bytes)?, false)? {
        ArmModePolicy::WholeImageThumb => Some(true),
        ArmModePolicy::EntryBit => None,
    }
}

/// The normalized entry of a PE image whose machine word leaves the mode to the
/// entry bit and whose `AddressOfEntryPoint` carries it, or of a bare ELF
/// ([`elf_bare_thumb_entry`]): the seed for the `entrythumbflow` walk. `None`
/// for every other image.
pub fn arm_entry_thumb_hint(file: &object::File, bytes: &[u8]) -> Option<u64> {
    if file.format() == object::BinaryFormat::Elf {
        return elf_bare_thumb_entry(file);
    }
    if pe_arm_mode_policy(container_machine(file, bytes)?, false)? != ArmModePolicy::EntryBit {
        return None;
    }
    let (entry, thumb) = crate::analyzers::entry::image_code_entry(file, bytes)?;
    thumb.then_some(entry)
}

/// The even entry of a linked 32-bit ARM ELF whose `e_entry` has bit 0 set,
/// which states a Thumb entry (AAELF32, "ELF Header"), where no function or
/// mapping symbol states an instruction set, as in a stripped image. An image
/// that is Thumb throughout (its build attributes, or a Cortex-M vector table)
/// is left to its own paints, which the walk's seed would split, and so is one
/// whose Thumb `main` lies before the entry: the paint from `main` on already
/// covers the entry and the code after it.
fn elf_bare_thumb_entry(file: &object::File) -> Option<u64> {
    let entry = file.entry();
    let bare = |sym: object::Symbol| {
        !(sym.kind() == SymbolKind::Text && sym.is_definition())
            && !sym.name().is_ok_and(|name| matches!(name.get(..2), Some("$a" | "$t" | "$d")))
    };
    (file.architecture() == Architecture::Arm
        && entry & 1 == 1
        && file.symbols().chain(file.dynamic_symbols()).all(bare)
        && !crate::loader::kuna_armfloatabi::thumb_only(file)
        && crate::analyzers::entry::cortexm_vector_table(file, true).is_none()
        && crate::analyzers::entry::thumb_entry_paints(file).iter().all(|paint| paint.addr > entry))
    .then_some(entry & !1)
}

fn container_machine(file: &object::File, bytes: &[u8]) -> Option<u16> {
    match file.format() {
        object::BinaryFormat::Pe => pe_machine(bytes),
        object::BinaryFormat::Coff => bytes
            .get(..2)
            .map(|raw| u16::from_le_bytes([raw[0], raw[1]])),
        _ => None,
    }
}

fn pe_machine(bytes: &[u8]) -> Option<u16> {
    let pe_offset = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if bytes.get(pe_offset..pe_offset.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let machine = bytes.get(pe_offset.checked_add(4)?..pe_offset.checked_add(6)?)?;
    Some(u16::from_le_bytes([machine[0], machine[1]]))
}

/// Empty input and the `default` sentinel request container-derived selection,
/// including the normal compiler-model fallback.
pub fn explicit_language_target(target: &str) -> Option<&str> {
    match target.trim() {
        "" | "default" => None,
        target => Some(target),
    }
}

/// An explicit target whose endian field contradicts the container's. Reported,
/// not refused: `--target` overrides what the container declares, and forcing a
/// byte-swapped decode of a mislabeled image is a legitimate use of it.
fn target_endian_note(file: &object::File, target: &str) -> Option<String> {
    let endian = target
        .split(':')
        .nth(1)
        .filter(|value| matches!(*value, "LE" | "BE"))?;
    let container = if file.is_little_endian() { "LE" } else { "BE" };
    (endian != container).then(|| {
        format!("target {target:?} is {endian}-endian but the container is {container}-endian")
    })
}

/// Compose the SLEIGH language id from the format-neutral `arch` + `endian`
/// stem and the per-format compiler `model`. `None` for an arch kuna has no
/// `.sla` stem for. The single source of truth for the id string shape, shared
/// by [`language_id_for`] and [`elf_language_ids`] so the resolves-in-the-DB
/// test cannot drift from the producer.
pub(crate) fn compose_language_id(arch: Architecture, endian: &str, model: Option<&str>) -> Option<String> {
    Some(match arch {
        Architecture::X86_64 => format!("x86:LE:64:default:{}", model.unwrap_or("gcc")),
        Architecture::I386 => format!("x86:LE:32:default:{}", model.unwrap_or("gcc")),
        Architecture::Aarch64 => format!("AARCH64:{endian}:64:v8A:{}", model.unwrap_or("default")),
        Architecture::Arm => format!("ARM:{endian}:32:v8:{}", model.unwrap_or("default")),
        Architecture::Mips => format!("MIPS:{endian}:32:default:{}", model.unwrap_or("default")),
        Architecture::PowerPc => {
            format!("PowerPC:{endian}:32:default:{}", model.unwrap_or("default"))
        }
        Architecture::PowerPc64 => {
            format!("PowerPC:{endian}:64:default:{}", model.unwrap_or("default"))
        }
        Architecture::Riscv64 => format!("RISCV:{endian}:64:RV64GC:{}", model.unwrap_or("gcc")),
        Architecture::Riscv32 => format!("RISCV:{endian}:32:RV32GC:{}", model.unwrap_or("gcc")),
        Architecture::Sparc | Architecture::Sparc32Plus => {
            format!("sparc:{endian}:32:default:{}", model.unwrap_or("default"))
        }
        Architecture::Sparc64 => format!("sparc:{endian}:64:default:{}", model.unwrap_or("default")),
        Architecture::Bpf => format!("eBPF:{endian}:64:default:{}", model.unwrap_or("default")),
        Architecture::Hexagon if endian == "LE" => format!("Hexagon:LE:32:default:{}", model.unwrap_or("default")),
        _ => return None,
    })
}

/// The inclusive pieces of the half-open `range` that none of the half-open
/// `holes` covers.
fn outside((lo, hi): (u64, u64), holes: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut holes: Vec<_> = holes.iter().copied().filter(|&(a, b)| a < hi && b > lo).collect();
    holes.sort_unstable();
    let mut out = Vec::new();
    let mut at = lo;
    for (a, b) in holes {
        if a > at {
            out.push((at, a - 1));
        }
        at = at.max(b);
    }
    if at < hi {
        out.push((at, hi - 1));
    }
    out
}

/// Every SLEIGH language id the **ELF** loader (`ElfFormat` + [`language_id_for`])
/// can produce, for both endiannesses, over the supported ELF machines. This is
/// the exact set a real ELF resolves to today — exposed so the cross-crate
/// console gate (`verify_elf_language_ids`) can assert every one of them resolves
/// in the SLEIGH language database (`scan_language_database`), proving the §2.2
/// `compiler_model` refactor still yields only valid, vendored ids. Derived from
/// the same [`compose_language_id`] + [`crate::loader::format::elf::ElfFormat`]
/// the loader uses, so it cannot drift from the producer.
pub fn elf_language_ids() -> Vec<String> {
    use crate::loader::format::elf::ElfFormat;
    use crate::loader::format::ObjectFormat;
    let fmt = ElfFormat;
    // Per arch, the endiannesses a real ELF actually carries *and* the vendored
    // `.ldefs` declare a stem for (so each enumerated id is one a real binary
    // resolves to): x86 is LE-only; RISC-V is LE-only; SPARC is BE-only; the
    // bi-endian arches (ARM/AArch64/MIPS/PowerPC) ship both. `language_id_for`
    // composes the id from the binary's real endianness, so this is exactly the
    // reachable id set, not a cartesian over-generation.
    let arches: &[(Architecture, &[&str])] = &[
        (Architecture::X86_64, &["LE"]),
        (Architecture::I386, &["LE"]),
        (Architecture::Aarch64, &["LE", "BE"]),
        (Architecture::Arm, &["LE", "BE"]),
        (Architecture::Mips, &["LE", "BE"]),
        (Architecture::PowerPc, &["LE", "BE"]),
        (Architecture::PowerPc64, &["LE", "BE"]),
        (Architecture::Riscv64, &["LE"]),
        (Architecture::Riscv32, &["LE"]),
        (Architecture::Sparc, &["BE"]),
        (Architecture::Sparc64, &["BE"]),
        (Architecture::Bpf, &["LE", "BE"]),
        (Architecture::Hexagon, &["LE"]),
    ];
    let mut out = Vec::new();
    for &(arch, endians) in arches {
        for &endian in endians {
            if let Some(id) = compose_language_id(arch, endian, fmt.compiler_model(arch)) {
                out.push(id);
            }
        }
    }
    // (kuna `goabi`) The golang-model ids a Go ELF composes on the three
    // architectures that vendor a golang cspec (LE only — Go has no big-endian
    // target among them), so the resolves-in-the-DB gate proves them too.
    for arch in [Architecture::X86_64, Architecture::I386, Architecture::Aarch64] {
        if let Some(id) = compose_language_id(arch, "LE", Some("golang")) {
            out.push(id);
        }
    }
    out.extend(crate::loader::kuna_ppcaputarget::language_ids());
    out.extend(crate::loader::kuna_ppc64elfv2target::language_ids());
    out.extend(crate::loader::kuna_mipstarget::language_ids());
    out.extend(crate::loader::kuna_tricoretarget::language_ids());
    out.extend(crate::loader::kuna_mipsocteon::language_ids());
    out.extend(crate::loader::kuna_riscvzc::language_ids());
    out.sort();
    out.dedup();
    out
}

/// Every SLEIGH language id a given [`crate::loader::format::ObjectFormat`]
/// produces over `arches`, paired with the *fallback* id [`fallback_language_id`]
/// would compute for the same arch/endian (design §2.2). The console gate
/// (`verify_object_language_ids`) asserts that for every entry **either the
/// primary or the fallback resolves** in the SLEIGH DB — proving the per-format
/// `compiler_model` tokens are real, vendored ids (or that the fallback rule
/// saves a non-vendored model from erroring). Derived from the same
/// [`compose_language_id`] the loader uses, so it cannot drift from the producer.
///
/// `arches` is `(arch, endians, machine-is-LE/BE-on-disk)`; the third flag is
/// what `is_little_endian()` would report (it drives the fallback's endian), so
/// the enumerated pair is exactly what a real binary of that arch produces.
pub fn format_language_ids(
    fmt: &dyn crate::loader::format::ObjectFormat,
    arches: &[(Architecture, &[&str])],
) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for &(arch, endians) in arches {
        for &endian in endians {
            if let Some(primary) = compose_language_id(arch, endian, fmt.compiler_model(arch)) {
                // The §2.2 fallback for the same stem: the default-model id, if it
                // differs from the primary.
                let fallback = compose_language_id(arch, endian, None)
                    .filter(|fb| *fb != primary);
                out.push((primary, fallback));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The arch/endian set a **PE** image realistically carries (the Windows arches
/// kuna ships a `.sla` for): x86 (LE only), ARM/AArch64 (LE only on Windows).
pub fn pe_language_ids() -> Vec<(String, Option<String>)> {
    use crate::loader::format::pe::PeFormat;
    let mut ids = format_language_ids(
        &PeFormat,
        &[
            (Architecture::X86_64, &["LE"]),
            (Architecture::I386, &["LE"]),
            (Architecture::Aarch64, &["LE"]),
            (Architecture::Arm, &["LE"]),
        ],
    );
    // (kuna) The id of a Delphi program, with the same fallback.
    let delphi = compose_language_id(Architecture::I386, "LE", Some(DELPHI));
    ids.extend(delphi.map(|id| (id, compose_language_id(Architecture::I386, "LE", None))));
    ids
}

/// The arch/endian set a **Mach-O** image realistically carries: x86-64 (LE) and
/// arm64 (LE) — the two macOS arches.
pub fn macho_language_ids() -> Vec<(String, Option<String>)> {
    use crate::loader::format::macho::MachOFormat;
    format_language_ids(
        &MachOFormat,
        &[
            (Architecture::X86_64, &["LE"]),
            (Architecture::I386, &["LE"]),
            (Architecture::Aarch64, &["LE"]),
        ],
    )
}

/// The arch/endian set a **COFF object** realistically carries (the MSVC/clang
/// Windows-object arches): x86 (LE), ARM/AArch64 (LE).
pub fn coff_language_ids() -> Vec<(String, Option<String>)> {
    use crate::loader::format::coff::CoffFormat;
    format_language_ids(
        &CoffFormat,
        &[
            (Architecture::X86_64, &["LE"]),
            (Architecture::I386, &["LE"]),
            (Architecture::Aarch64, &["LE"]),
            (Architecture::Arm, &["LE"]),
        ],
    )
}

/// (kuna `passthrough`) Is `file` a shared library: an ELF `ET_DYN` image with no
/// `PT_INTERP` and no `DF_1_PIE`? A position-independent executable is `ET_DYN`
/// too, but the dynamic linker looks a symbol up in the executable first, so no
/// other object interposes its functions.
fn elf_shared_library(file: &object::File) -> bool {
    fn interp<'data, Elf, R>(elf: &object::read::elf::ElfFile<'data, Elf, R>) -> bool
    where
        Elf: object::read::elf::FileHeader,
        R: object::ReadRef<'data>,
    {
        use object::read::elf::ProgramHeader;
        let endian = elf.endian();
        elf.elf_program_headers().iter().any(|ph| ph.p_type(endian) == object::elf::PT_INTERP)
    }
    let has_interp = match file {
        object::File::Elf32(elf) => interp(elf),
        object::File::Elf64(elf) => interp(elf),
        _ => return false,
    };
    file.kind() == object::ObjectKind::Dynamic
        && !has_interp
        && !crate::loader::kuna_dynrelocs::dynamic_entries(file)
            .iter()
            .any(|&(tag, val)| tag == 0x6fff_fffb && val & 0x0800_0000 != 0)
}

#[cfg(test)]
#[path = "../tests/fixtures/arm_aliases.rs"]
mod alias_test_fixture;

#[cfg(test)]
#[path = "loadimage_object/alias_tests.rs"]
mod alias_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpaceManager, ConstantSpace};

    #[test]
    fn split_parts_pair_with_their_raw_parent_names() {
        for (raw, parent) in [
            ("f.cold", Some("f")),
            ("f.cold.1", Some("f")),
            ("_ZN1n1fEv.cold", Some("_ZN1n1fEv")),
            ("f.constprop.0.cold", Some("f.constprop.0")),
            ("f.cold.", None),
            ("f.cold.x", None),
            ("f.colder", None),
            (".cold", None),
            ("f.part.0", None),
        ] {
            assert_eq!(split_part_parent(raw.as_bytes()), parent.map(str::as_bytes), "{raw}");
        }
        let mut obj = object::write::Object::new(
            object::BinaryFormat::Elf,
            object::Architecture::X86_64,
            object::Endianness::Little,
        );
        let text = obj.add_section(vec![], b".text".to_vec(), object::SectionKind::Text);
        obj.append_section_data(text, &[0xc3; 0x60], 1);
        for (name, value) in [("f.cold", 0x0), ("f", 0x10), ("_ZN1n1fEv", 0x30), ("_ZN1n1fEv.cold.2", 0x40)] {
            obj.add_symbol(object::write::Symbol {
                name: name.as_bytes().to_vec(),
                value,
                size: 1,
                kind: SymbolKind::Text,
                scope: object::SymbolScope::Linkage,
                weak: false,
                section: object::write::SymbolSection::Section(text),
                flags: object::SymbolFlags::None,
            });
        }
        let bytes = obj.write().expect("write synthetic ELF");
        let file = object::File::parse(bytes.as_slice()).expect("parse");
        let parts = vec![(0x0, b"f".to_vec()), (0x40, b"_ZN1n1fEv".to_vec()), (0x50, b"missing".to_vec())];
        assert_eq!(resolve_split_parts(&file, parts, |addr| addr), [(0x0, 0x10), (0x40, 0x30)]);
    }

    /// (kuna `goabi`) A Go-marked image composes the `:golang` compiler field;
    /// the same image without the marker keeps the platform model; a Go image
    /// on an architecture with no vendored golang cspec keeps its default.
    #[test]
    fn go_image_composes_the_golang_language_id() {
        use object::write::Object as WObject;
        let build = |arch: object::Architecture, go: bool| -> Vec<u8> {
            let mut obj = WObject::new(
                object::BinaryFormat::Elf,
                arch,
                object::Endianness::Little,
            );
            let text = obj.add_section(vec![], b".text".to_vec(), object::SectionKind::Text);
            obj.append_section_data(text, &[0xc3], 1);
            if go {
                let s = obj.add_section(
                    vec![],
                    b".go.buildinfo".to_vec(),
                    object::SectionKind::ReadOnlyData,
                );
                obj.append_section_data(s, b"\xff Go buildinf:", 1);
            }
            obj.write().expect("write synthetic ELF")
        };
        let fmt = crate::loader::format::elf::ElfFormat;
        let id = |arch: object::Architecture, go: bool, karch: Architecture| -> String {
            let bytes = build(arch, go);
            let file = object::File::parse(bytes.as_slice()).expect("parse");
            String::from_utf8(
                language_id_for(&file, &fmt, &bytes, "synthetic", karch, None).expect("id"),
            )
            .expect("utf8")
        };
        assert_eq!(
            id(object::Architecture::X86_64, true, Architecture::X86_64),
            "x86:LE:64:default:golang"
        );
        assert_eq!(
            id(object::Architecture::X86_64, false, Architecture::X86_64),
            "x86:LE:64:default:gcc"
        );
        assert_eq!(
            id(object::Architecture::Aarch64, true, Architecture::Aarch64),
            "AARCH64:LE:64:v8A:golang"
        );
        // No vendored golang cspec for RISC-V: a Go image keeps the default.
        assert_eq!(
            id(object::Architecture::Riscv64, true, Architecture::Riscv64),
            "RISCV:LE:64:RV64GC:gcc"
        );
    }

    /// An EM_BPF object resolves to the eBPF language of its byte order.
    #[test]
    fn bpf_object_composes_the_ebpf_language_id() {
        let fmt = crate::loader::format::elf::ElfFormat;
        for (endian, expected) in [
            (object::Endianness::Little, "eBPF:LE:64:default:default"),
            (object::Endianness::Big, "eBPF:BE:64:default:default"),
        ] {
            let mut obj = object::write::Object::new(
                object::BinaryFormat::Elf,
                object::Architecture::Bpf,
                endian,
            );
            let text = obj.add_section(vec![], b".text".to_vec(), object::SectionKind::Text);
            obj.append_section_data(text, &[0x95, 0, 0, 0, 0, 0, 0, 0], 8);
            let bytes = obj.write().expect("write synthetic ELF");
            let file = object::File::parse(bytes.as_slice()).expect("parse");
            let id = language_id_for(&file, &fmt, &bytes, "synthetic", Architecture::Bpf, None)
                .expect("id");
            assert_eq!(String::from_utf8(id).expect("utf8"), expected);
        }
        assert!(elf_language_ids().iter().any(|id| id == "eBPF:LE:64:default:default"));
    }

    #[test]
    fn executable_ranges_use_sectionless_load_segments_and_rebase() {
        let mut bytes = build_elf64(0x1000, &[0x90, 0xc3], None);
        bytes[40..48].fill(0); // e_shoff
        bytes[58..64].fill(0); // e_shentsize, e_shnum, e_shstrndx
        bytes[104..112].copy_from_slice(&16u64.to_le_bytes()); // p_memsz, including zero-fill
        let mut image = ObjectLoadImage::from_bytes("synthetic", &bytes).unwrap();
        assert!(image.section_snapshot().is_empty());
        assert_eq!(image.executable_ranges(), vec![(0x1000, 16)]);
        image.attach_to_space(Rc::clone(manager().get_default_code_space().unwrap()));
        image.adjust_vma(0x2000);
        assert_eq!(image.executable_ranges(), vec![(0x3000, 16)]);

        bytes[68..72].copy_from_slice(&object::elf::PF_R.to_le_bytes());
        let image = ObjectLoadImage::from_bytes("synthetic", &bytes).unwrap();
        assert!(
            image.executable_ranges().is_empty(),
            "non-executable PT_LOAD was included"
        );

        bytes[68..72].copy_from_slice(&(object::elf::PF_R | object::elf::PF_X).to_le_bytes());
        bytes[64..68].copy_from_slice(&object::elf::PT_NOTE.to_le_bytes());
        let image = ObjectLoadImage::from_bytes("synthetic", &bytes).unwrap();
        assert!(
            image.executable_ranges().is_empty(),
            "non-loadable segment was included"
        );
    }

    #[test]
    fn executable_ranges_prefer_sections_to_broader_segments() {
        let mut bytes = build_elf64(0x1000, &[0x90, 0xc3], None);
        bytes[104..112].copy_from_slice(&16u64.to_le_bytes());
        let image = ObjectLoadImage::from_bytes("synthetic", &bytes).unwrap();
        assert_eq!(image.executable_ranges(), vec![(0x1000, 2)]);
    }

    /// const(0) + ram(1) processor space (little endian, 8-byte addresses).
    pub(super) fn manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            1,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m.set_default_code_space(1).unwrap();
        m
    }

    #[test]
    fn shared_reader_matches_owner_and_blocks_late_overlays() {
        let payload: Vec<u8> = (0..700).map(|i| (i % 251) as u8).collect();
        let mut object = build_elf64(0x1000, &payload, None);
        object[68..72].copy_from_slice(&(object::elf::PF_R | object::elf::PF_W).to_le_bytes());
        object[104..112].copy_from_slice(&800u64.to_le_bytes()); // p_memsz: 100 zero-filled bytes
        let mut owner = ObjectLoadImage::from_bytes("synthetic", &object).unwrap();
        let ram = Rc::clone(manager().get_default_code_space().unwrap());
        owner.attach_to_space(Rc::clone(&ram));

        let shared = owner
            .shared_bytes()
            .expect("object images publish immutable bytes");
        assert!(shared.mapped_covers(0x1000, 0x1000 + payload.len() as u64));
        assert!(!shared.mapped_covers(0x0fff, 0x1001));
        let mut reader = kuna_sleigh::kuna_sharedbytes::SharedBytesImage::new("synthetic", Arc::clone(&shared));
        reader.attach_to_space(Rc::clone(&ram));

        // [0x1000, 0x12bc) is file data, [0x12bc, 0x1320) the zero-filled tail.
        for (off, len, mapped, supplied) in [
            (0x1000, 700, true, true),
            (0x12bb, 1, true, true),
            (0x12bb, 2, true, false),
            (0x12bc, 4, true, false),
            (0x131f, 2, false, false),
            (0x0fff, 2, false, false),
        ] {
            let addr = Address::new(Rc::clone(&ram), off);
            let end = off + u64::from(len);
            assert_eq!(shared.mapped_covers(off, end), mapped, "{off:#x}+{len}");
            assert_eq!(shared.supplied_covers(off, end), supplied, "{off:#x}+{len}");
            assert_eq!(owner.mapped_bytes(&addr, len), Some(mapped), "{off:#x}+{len}");
            assert_eq!(reader.mapped_bytes(&addr, len), Some(mapped), "{off:#x}+{len}");
            assert_eq!(owner.supplied_bytes(&addr, len), Some(supplied), "{off:#x}+{len}");
            assert_eq!(reader.supplied_bytes(&addr, len), Some(supplied), "{off:#x}+{len}");
        }

        for (off, len) in [(0x1000, 8), (0x1004, 17), (0x11f8, 40), (0x1000, 600)] {
            let addr = Address::new(Rc::clone(&ram), off);
            let mut want = vec![0; len];
            let mut got = vec![0; len];
            owner.load_fill(&mut want, &addr).unwrap();
            reader.load_fill(&mut got, &addr).unwrap();
            assert_eq!(
                got, want,
                "shared read differs at {off:#x} for {len} bytes"
            );
        }

        let err = owner
            .overlay_span(0x1000, &[0xcc])
            .expect_err("published bytes must stay immutable");
        assert!(err.contains("shared decode view"));
    }

    #[test]
    fn shared_input_segments_copy_only_when_written() {
        let object: Arc<[u8]> = build_elf64(0x1000, &[0x90, 0xc3], None).into();
        let original = object.to_vec();
        let mut image = ObjectLoadImage::from_shared_bytes_with_target(
            "synthetic",
            Arc::clone(&object),
            "",
        )
        .unwrap();
        assert!(matches!(image.bytes.segments[0].data, SegmentData::Shared { .. }));
        let ram = Rc::clone(manager().get_default_code_space().unwrap());
        image.attach_to_space(Rc::clone(&ram));
        image.overlay_span(0x1000, &[0xcc]).unwrap();
        assert!(matches!(image.bytes.segments[0].data, SegmentData::Owned(_)));
        let mut got = [0];
        image.load_fill(&mut got, &Address::new(ram, 0x1000)).unwrap();
        assert_eq!(got, [0xcc]);
        assert_eq!(&*object, original, "copy-on-write changed the shared input");
    }

    #[test]
    fn mapped_input_segments_copy_only_when_written() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/macho_imports_arm64");
        let original = std::fs::read(&path).unwrap();
        let input = crate::image_bytes::ImageBytes::map_thin_macho(path.to_str().unwrap())
            .unwrap().unwrap();
        assert!(matches!(input, crate::image_bytes::ImageBytes::Mapped(_)));
        let file = parse_object(&input).unwrap();
        let text = file.sections().find(|section| section.name() == Ok("__text")).unwrap();
        let address = text.address();
        let byte = text.data().unwrap()[0] ^ 0xff;
        let mut image = ObjectLoadImage::from_image_bytes_with_target("mapped", input.clone(), "").unwrap();
        let ram = Rc::clone(manager().get_default_code_space().unwrap());
        image.attach_to_space(Rc::clone(&ram));
        image.overlay_span(address, &[byte]).unwrap();
        let mut got = [0];
        image.load_fill(&mut got, &Address::new(ram, address)).unwrap();
        assert_eq!(got, [byte]);
        assert_eq!(&*input, original.as_slice());
        assert_eq!(std::fs::read(path).unwrap(), original);
    }

    /// Build a minimal little-endian ELF64 x86-64 image with one PT_LOAD
    /// segment of `seg_bytes` at vma `seg_vma`, and an optional FUNC symbol.
    /// Hand-assembled so the test needs no external toolchain.
    fn build_elf64(seg_vma: u64, seg_bytes: &[u8], func: Option<(&str, u64)>) -> Vec<u8> {
        // Layout: [Ehdr 64][Phdr 56][segment data][shstrtab][.symtab][.strtab]
        //         [Shdr * n].  Kept deliberately small and explicit.
        let mut buf: Vec<u8> = Vec::new();
        let ehdr_size = 64usize;
        let phdr_size = 56usize;
        let seg_off = (ehdr_size + phdr_size) as u64;

        // --- string tables -------------------------------------------------
        // shstrtab: "\0.shstrtab\0.symtab\0.strtab\0.text\0"
        let mut shstr = vec![0u8];
        let name_off = |s: &mut Vec<u8>, n: &str| {
            let off = s.len() as u32;
            s.extend_from_slice(n.as_bytes());
            s.push(0);
            off
        };
        let off_shstrtab = name_off(&mut shstr, ".shstrtab");
        let off_symtab = name_off(&mut shstr, ".symtab");
        let off_strtab = name_off(&mut shstr, ".strtab");
        let off_text = name_off(&mut shstr, ".text");

        // strtab (symbol names): "\0<func>\0"
        let mut strtab = vec![0u8];
        let func_name_off = match func {
            Some((nm, _)) => {
                let off = strtab.len() as u32;
                strtab.extend_from_slice(nm.as_bytes());
                strtab.push(0);
                off
            }
            None => 0,
        };

        // symtab: [null sym][func sym?]  (Elf64_Sym = 24 bytes)
        let mut symtab: Vec<u8> = vec![0u8; 24];
        if let Some((_, addr)) = func {
            let mut sym = Vec::new();
            sym.extend_from_slice(&func_name_off.to_le_bytes()); // st_name u32
            sym.push(0x02); // st_info: STB_LOCAL<<4 | STT_FUNC(2)
            sym.push(0); // st_other
            sym.extend_from_slice(&1u16.to_le_bytes()); // st_shndx (.text idx=1)
            sym.extend_from_slice(&addr.to_le_bytes()); // st_value u64
            sym.extend_from_slice(&0u64.to_le_bytes()); // st_size u64
            symtab.extend_from_slice(&sym);
        }

        // --- file body offsets --------------------------------------------
        let shstr_off = seg_off + seg_bytes.len() as u64;
        let symtab_off = shstr_off + shstr.len() as u64;
        let strtab_off = symtab_off + symtab.len() as u64;
        let sh_off = strtab_off + strtab.len() as u64;
        // 5 section headers: null, .text, .shstrtab, .symtab, .strtab
        let shnum = 5u16;
        let shstrndx = 2u16;

        // --- Ehdr (Elf64) --------------------------------------------------
        buf.extend_from_slice(&[0x7f, b'E', b'L', b'F']);
        buf.push(2); // EI_CLASS = ELFCLASS64
        buf.push(1); // EI_DATA = ELFDATA2LSB
        buf.push(1); // EI_VERSION
        buf.push(0); // EI_OSABI
        buf.extend_from_slice(&[0u8; 8]); // EI_PAD
        buf.extend_from_slice(&2u16.to_le_bytes()); // e_type = ET_EXEC
        buf.extend_from_slice(&62u16.to_le_bytes()); // e_machine = EM_X86_64
        buf.extend_from_slice(&1u32.to_le_bytes()); // e_version
        buf.extend_from_slice(&seg_vma.to_le_bytes()); // e_entry
        buf.extend_from_slice(&(ehdr_size as u64).to_le_bytes()); // e_phoff
        buf.extend_from_slice(&sh_off.to_le_bytes()); // e_shoff
        buf.extend_from_slice(&0u32.to_le_bytes()); // e_flags
        buf.extend_from_slice(&(ehdr_size as u16).to_le_bytes()); // e_ehsize
        buf.extend_from_slice(&(phdr_size as u16).to_le_bytes()); // e_phentsize
        buf.extend_from_slice(&1u16.to_le_bytes()); // e_phnum
        buf.extend_from_slice(&64u16.to_le_bytes()); // e_shentsize
        buf.extend_from_slice(&shnum.to_le_bytes()); // e_shnum
        buf.extend_from_slice(&shstrndx.to_le_bytes()); // e_shstrndx

        // --- Phdr (one PT_LOAD, R+X) --------------------------------------
        buf.extend_from_slice(&1u32.to_le_bytes()); // p_type = PT_LOAD
        buf.extend_from_slice(&5u32.to_le_bytes()); // p_flags = PF_R|PF_X
        buf.extend_from_slice(&seg_off.to_le_bytes()); // p_offset
        buf.extend_from_slice(&seg_vma.to_le_bytes()); // p_vaddr
        buf.extend_from_slice(&seg_vma.to_le_bytes()); // p_paddr
        buf.extend_from_slice(&(seg_bytes.len() as u64).to_le_bytes()); // p_filesz
        buf.extend_from_slice(&(seg_bytes.len() as u64).to_le_bytes()); // p_memsz
        buf.extend_from_slice(&0x1000u64.to_le_bytes()); // p_align

        // --- bodies --------------------------------------------------------
        debug_assert_eq!(buf.len() as u64, seg_off);
        buf.extend_from_slice(seg_bytes);
        buf.extend_from_slice(&shstr);
        buf.extend_from_slice(&symtab);
        buf.extend_from_slice(&strtab);

        // --- section headers (Elf64_Shdr = 64 bytes each) -----------------
        let push_shdr = |b: &mut Vec<u8>,
                         name: u32,
                         sh_type: u32,
                         sh_flags: u64,
                         addr: u64,
                         offset: u64,
                         size: u64,
                         link: u32,
                         info: u32,
                         entsize: u64| {
            b.extend_from_slice(&name.to_le_bytes());
            b.extend_from_slice(&sh_type.to_le_bytes());
            b.extend_from_slice(&sh_flags.to_le_bytes());
            b.extend_from_slice(&addr.to_le_bytes());
            b.extend_from_slice(&offset.to_le_bytes());
            b.extend_from_slice(&size.to_le_bytes());
            b.extend_from_slice(&link.to_le_bytes());
            b.extend_from_slice(&info.to_le_bytes());
            b.extend_from_slice(&0u64.to_le_bytes()); // sh_addralign
            b.extend_from_slice(&entsize.to_le_bytes());
        };
        debug_assert_eq!(buf.len() as u64, sh_off);
        // 0: null
        push_shdr(&mut buf, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        // 1: .text  (SHT_PROGBITS, ALLOC|EXECINSTR)
        push_shdr(
            &mut buf,
            off_text,
            1,
            0x2 | 0x4,
            seg_vma,
            seg_off,
            seg_bytes.len() as u64,
            0,
            0,
            0,
        );
        // 2: .shstrtab (SHT_STRTAB)
        push_shdr(&mut buf, off_shstrtab, 3, 0, 0, shstr_off, shstr.len() as u64, 0, 0, 0);
        // 3: .symtab (SHT_SYMTAB, link=.strtab(4), entsize=24)
        push_shdr(&mut buf, off_symtab, 2, 0, 0, symtab_off, symtab.len() as u64, 4, 1, 24);
        // 4: .strtab (SHT_STRTAB)
        push_shdr(&mut buf, off_strtab, 3, 0, 0, strtab_off, strtab.len() as u64, 0, 0, 0);

        buf
    }

    #[test]
    fn elf_arch_type_is_x86_64_language_id() {
        let elf = build_elf64(0x401000, &[0x90, 0xc3], None);
        let img = ObjectLoadImage::from_bytes("t.elf", &elf).unwrap();
        assert_eq!(img.get_arch_type(), b"x86:LE:64:default:gcc".to_vec());
        assert_eq!(img.get_file_name(), "t.elf");
    }

    #[test]
    fn elf_load_fill_exact_and_gap_fill() {
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        // A 4-byte code segment at 0x401000.
        let elf = build_elf64(0x401000, &[0x55, 0x48, 0x89, 0xe5], None);
        let mut img = ObjectLoadImage::from_bytes("t.elf", &elf).unwrap();
        img.attach_to_space(Rc::clone(&ram));

        // Exact read of the mapped bytes.
        let got = img.load(4, &Address::new(Rc::clone(&ram), 0x401000)).unwrap();
        assert_eq!(got, vec![0x55, 0x48, 0x89, 0xe5]);

        // Read straddling the segment tail: mapped bytes, then zero fill.
        let got = img.load(8, &Address::new(Rc::clone(&ram), 0x401000)).unwrap();
        assert_eq!(got, vec![0x55, 0x48, 0x89, 0xe5, 0, 0, 0, 0]);

        // Initial address entirely unmapped -> DataUnavailError (BFD contract).
        let err = img.load(4, &Address::new(Rc::clone(&ram), 0x1000)).unwrap_err();
        match &err {
            KunaError::DataUnavail { explain } => {
                assert!(explain.starts_with("Unable to load"), "got {explain}");
            }
            other => panic!("expected DataUnavail, got {other:?}"),
        }
    }

    /// (kuna `--assert bytes`) The overlay is a statement about RAM: every later
    /// read serves it, the file on disk is untouched, and an address no segment
    /// maps is refused rather than invented.
    #[test]
    fn an_overlay_replaces_what_every_later_read_returns() {
        use kuna_sleigh::loadimage::LoadImage;
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let elf = build_elf64(0x401000, &[0x55, 0x48, 0x89, 0xe5], None);
        let mut img = ObjectLoadImage::from_bytes("t.elf", &elf).unwrap();
        img.attach_to_space(Rc::clone(&ram));

        // Warm the 512-byte read window first: an overlay that did not drop it
        // would be invisible to exactly the reads most likely to follow one.
        assert_eq!(
            img.load(4, &Address::new(Rc::clone(&ram), 0x401000)).unwrap(),
            vec![0x55, 0x48, 0x89, 0xe5]
        );
        img.kuna_overlay_bytes(&Address::new(Rc::clone(&ram), 0x401001), &[0x31, 0xc0])
            .expect("inside the segment");
        assert_eq!(
            img.load(4, &Address::new(Rc::clone(&ram), 0x401000)).unwrap(),
            vec![0x55, 0x31, 0xc0, 0xe5]
        );

        // Unmapped, and straddling the end of the only segment: both refused,
        // naming the span, because a half-applied overlay is worse than none.
        for (vma, len) in [(0x1000u64, 1usize), (0x401002, 4)] {
            let err = img
                .kuna_overlay_bytes(&Address::new(Rc::clone(&ram), vma), &vec![0x90; len])
                .unwrap_err();
            match &err {
                KunaError::DataUnavail { explain } => {
                    assert!(explain.contains("no loaded segment maps"), "got {explain}");
                }
                other => panic!("expected DataUnavail, got {other:?}"),
            }
        }
        // A wrong-space overlay is the loadFill contract, not a panic.
        let other = Rc::clone(m.get_space_by_name("const").unwrap());
        assert!(img.kuna_overlay_bytes(&Address::new(other, 0), &[0x90]).is_err());
    }

    /// A writable segment's zero-filled RAM tail is real mapped memory, so an
    /// overlay reaching into it materialises the tail rather than refusing: what
    /// the running program left there is exactly what a caller is stating.
    #[test]
    fn an_overlay_may_reach_into_a_zero_filled_tail() {
        use kuna_sleigh::loadimage::LoadImage;
        let mut bytes = build_elf64(0x401000, &[0x55, 0x48, 0x89, 0xe5], None);
        bytes[104..112].copy_from_slice(&64u64.to_le_bytes()); // p_memsz: 4 backed + 60 zero
        bytes[68..72].copy_from_slice(&(object::elf::PF_R | object::elf::PF_W).to_le_bytes());
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes("t.elf", &bytes).unwrap();
        img.attach_to_space(Rc::clone(&ram));

        img.kuna_overlay_bytes(&Address::new(Rc::clone(&ram), 0x401020), &[0xde, 0xad])
            .expect("inside the p_memsz tail");
        assert_eq!(
            img.load(4, &Address::new(Rc::clone(&ram), 0x40101f)).unwrap(),
            vec![0x00, 0xde, 0xad, 0x00]
        );
        // Past p_memsz is not mapped at all.
        assert!(img
            .kuna_overlay_bytes(&Address::new(Rc::clone(&ram), 0x401040), &[0x90])
            .is_err());
    }

    #[test]
    fn elf_symbols_iterate() {
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let elf = build_elf64(0x401000, &[0x90, 0xc3], Some(("add", 0x401000)));
        let mut img = ObjectLoadImage::from_bytes("t.elf", &elf).unwrap();
        img.attach_to_space(Rc::clone(&ram));

        img.open_symbols();
        let mut rec = LoadImageFunc::default();
        assert!(img.get_next_symbol(&mut rec));
        assert_eq!(rec.name, b"add".to_vec());
        assert_eq!(rec.address, Address::new(Rc::clone(&ram), 0x401000));
        assert!(!img.get_next_symbol(&mut rec));
    }

    #[test]
    fn elf_wrong_space_is_data_unavail() {
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let other = Rc::clone(m.get_space_by_name("const").unwrap());
        let elf = build_elf64(0x401000, &[0x90, 0xc3], None);
        let mut img = ObjectLoadImage::from_bytes("t.elf", &elf).unwrap();
        img.attach_to_space(Rc::clone(&ram));
        let err = img.load(2, &Address::new(other, 0)).unwrap_err();
        assert!(matches!(err, KunaError::DataUnavail { .. }));
    }

    #[test]
    fn elf_adjust_vma_shifts_segments_and_symbols() {
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let elf = build_elf64(0x401000, &[0x11, 0x22, 0x33, 0x44], Some(("f", 0x401000)));
        let mut img = ObjectLoadImage::from_bytes("t.elf", &elf).unwrap();
        img.attach_to_space(Rc::clone(&ram));
        img.adjust_vma(0x1000);
        // The bytes now live at 0x402000.
        let got = img.load(4, &Address::new(Rc::clone(&ram), 0x402000)).unwrap();
        assert_eq!(got, vec![0x11, 0x22, 0x33, 0x44]);
        // And the symbol moved too.
        img.open_symbols();
        let mut rec = LoadImageFunc::default();
        assert!(img.get_next_symbol(&mut rec));
        assert_eq!(rec.address, Address::new(Rc::clone(&ram), 0x402000));
        assert_eq!(img.elf_function_provenance().definitions, HashSet::from([0x402000]));
    }

    /// The word at 0x3770 of the fixture holds `free`, by a relocation.
    #[test]
    fn adjust_vma_shifts_the_words_a_load_time_fixup_writes() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/passthrough_setterhook_x86_64.so");
        let mut img = ObjectLoadImage::from_bytes("hooks.so", &std::fs::read(path).unwrap()).unwrap();
        img.attach_to_space(Rc::clone(manager().get_default_code_space().unwrap()));
        img.adjust_vma(0x1000);
        assert_eq!(img.kuna_import_word(0x3770), None);
        let free = kuna_sleigh::loadimage::ImportWord { name: "free".into(), proven: true };
        assert_eq!(img.kuna_import_word(0x4770), Some(free));
        let kuna_sleigh::loadimage::FixupCoverage::Complete(words) = img.fixup_coverage() else {
            panic!("every relocation table is read")
        };
        assert!(words.contains_key(&0x4770) && !words.contains_key(&0x3770));
    }

    #[test]
    fn non_elf_is_rejected() {
        let err = ObjectLoadImage::from_bytes("x", b"not an object file").unwrap_err();
        assert!(matches!(err, KunaError::Lowlevel { .. }));
    }

    /// The one ARM mode table both PE-family loaders read: the container
    /// family decides how machine `0x1c2` is named, and nothing else differs.
    #[test]
    fn the_arm_mode_policy_is_one_table_read_per_container_family() {
        use object::pe::{IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARMNT};
        for uefi_te in [false, true] {
            assert_eq!(
                pe_arm_mode_policy(IMAGE_FILE_MACHINE_ARMNT, uefi_te),
                Some(ArmModePolicy::WholeImageThumb)
            );
            assert_eq!(pe_arm_mode_policy(IMAGE_FILE_MACHINE_ARM, uefi_te), Some(ArmModePolicy::EntryBit));
            assert_eq!(pe_arm_mode_policy(IMAGE_FILE_MACHINE_AMD64, uefi_te), None);
        }
        assert_eq!(
            pe_arm_mode_policy(IMAGE_FILE_MACHINE_THUMB, false),
            Some(ArmModePolicy::WholeImageThumb),
            "Windows names 0x1c2 THUMB"
        );
        assert_eq!(
            pe_arm_mode_policy(IMAGE_FILE_MACHINE_THUMB, true),
            Some(ArmModePolicy::EntryBit),
            "the UEFI bindings name 0x1c2 ARMTHUMB_MIXED"
        );

        // A PE whose machine word is ARM loads as 32-bit ARM with no whole-image
        // claim, and its odd entry is the walk's seed.
        let path = format!("{}/tests/fixtures/armv4t_thumb_pe.exe", env!("CARGO_MANIFEST_DIR"));
        let mut bytes = std::fs::read(&path).expect("read synthetic ARM PE fixture");
        let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
        bytes[pe + 4..pe + 6].copy_from_slice(&IMAGE_FILE_MACHINE_ARM.to_le_bytes());
        let file = object::File::parse(bytes.as_slice()).expect("parse the ARM-machine PE");
        assert_eq!(effective_architecture(&file, &bytes), Architecture::Arm);
        assert_eq!(arm_isa_hint(&file, &bytes), None);
        assert_eq!(arm_entry_thumb_hint(&file, &bytes), Some(0x401000));
        let image = ObjectLoadImage::from_bytes("arm-machine.exe", &bytes).expect("loads without a target");
        assert_eq!(image.arch_id(), b"ARM:LE:32:v8:windows");
        assert_eq!(image.image_entry(), Some(0x401000), "the retained entry is a code address");
    }

    /// Makes the `.symtab` header of the little-endian ELF32 `bytes` an unused one.
    fn hide_symtab(bytes: &mut [u8]) {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let count = word(48) & 0xffff;
        let header = (0..count).map(|i| word(32) + 40 * i).find(|&at| word(at + 4) == 2).expect("a .symtab");
        bytes[header + 4..header + 8].fill(0);
    }

    /// An ELF's odd `e_entry` seeds the walk only where nothing else states an
    /// instruction set: `entrymain_arm` holds no function or mapping symbol,
    /// `arm_thumb_linked_le32` holds both, the entry of `armpoolgrid_le32` is
    /// even, and `cortexm_ccm_vectors_le32` holds a Cortex-M vector table. The
    /// Thumb `main` of `armfloat_libm_hard` lies before its entry, so a copy
    /// without the symbol table takes no seed either.
    #[test]
    fn a_bare_elf_s_thumb_entry_seeds_the_entry_walk() {
        for (name, seed) in [
            ("entrymain_arm", Some(0x3dc)),
            ("arm_thumb_linked_le32", None),
            ("armpoolgrid_le32", None),
            ("cortexm_ccm_vectors_le32", None),
        ] {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            let bytes = std::fs::read(&path).expect("read the fixture");
            let file = object::File::parse(bytes.as_slice()).expect("parse the fixture");
            assert_eq!(arm_entry_thumb_hint(&file, &bytes), seed, "{name}");
        }

        let path = format!("{}/tests/fixtures/armfloat_libm_hard", env!("CARGO_MANIFEST_DIR"));
        let mut bytes = std::fs::read(&path).expect("read the fixture");
        hide_symtab(&mut bytes);
        let file = object::File::parse(bytes.as_slice()).expect("parse the fixture");
        assert!(file.symbols().next().is_none() && file.entry() & 1 == 1);
        assert_eq!(arm_entry_thumb_hint(&file, &bytes), None);
    }

    #[test]
    fn thumb_machine_pe_maps_with_explicit_language() {
        let path = format!(
            "{}/tests/fixtures/armv4t_thumb_pe.exe",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(&path).expect("read synthetic ARM PE fixture");
        let file = object::File::parse(bytes.as_slice()).expect("parse synthetic ARM PE");
        assert_eq!(file.architecture(), Architecture::Unknown);
        assert_eq!(effective_architecture(&file, &bytes), Architecture::Arm);
        assert_eq!(arm_isa_hint(&file, &bytes), Some(true));

        let mut image = ObjectLoadImage::from_bytes_with_target(
            &path,
            &bytes,
            "ARM:LE:32:v4t:default",
        )
        .expect("explicit language must not discard PE mappings");
        assert_eq!(image.get_arch_type(), b"ARM:LE:32:v4t:default");
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        image.attach_to_space(Rc::clone(&ram));
        assert_eq!(
            image.load(4, &Address::new(ram, 0x401000)).unwrap(),
            [0x07, 0x20, 0x70, 0x47]
        );
    }

    #[test]
    fn default_target_preserves_detected_language_and_fallback() {
        let elf = build_elf64(0x1000, &[0xb8, 0x07, 0x00, 0xc3], None);
        let pe = std::fs::read(format!(
            "{}/tests/fixtures/armv4t_thumb_pe.exe",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        for bytes in [&elf, &pe] {
            let automatic = ObjectLoadImage::from_bytes("synthetic", bytes).unwrap();
            for target in ["", "default", " default ", " \t"] {
                for load in [
                    ObjectLoadImage::from_bytes_with_target,
                    ObjectLoadImage::from_bytes_silent_with_target,
                ] {
                    let image = load("synthetic", bytes, target).unwrap();
                    assert_eq!(image.arch_id(), automatic.arch_id());
                    assert_eq!(image.fallback_arch_id(), automatic.fallback_arch_id());
                    assert_eq!(image.section_snapshot(), automatic.section_snapshot());
                }
            }
        }
    }

    #[test]
    fn explicit_decoder_width_preserves_elf_container_mapping() {
        let code = [0xb8, 0x07, 0x00, 0xc3];
        let bytes = build_elf64(0x1000, &code, None);
        let automatic = ObjectLoadImage::from_bytes("synthetic", &bytes).unwrap();
        for target in ["x86:LE:16:Real Mode:default", "x86:LE:32:default:gcc"] {
            let mut image =
                ObjectLoadImage::from_bytes_with_target("synthetic", &bytes, target).unwrap();
            assert_eq!(image.arch_id(), target.as_bytes());
            assert_eq!(image.section_snapshot(), automatic.section_snapshot());
            let ram = Rc::clone(manager().get_default_code_space().unwrap());
            image.attach_to_space(Rc::clone(&ram));
            assert_eq!(
                image
                    .load(code.len() as i32, &Address::new(ram, 0x1000))
                    .unwrap(),
                code
            );
        }
    }

    #[test]
    fn explicit_target_keeps_pe_mapping_across_an_endian_conflict() {
        let path = format!(
            "{}/tests/fixtures/armv4t_thumb_pe.exe",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(&path).expect("read synthetic ARM PE fixture");
        let automatic = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
        let mut image =
            ObjectLoadImage::from_bytes_with_target(&path, &bytes, "ARM:BE:32:v4t:default")
                .expect("an endian-conflicting target is reported, not refused");
        assert_eq!(image.get_arch_type(), b"ARM:BE:32:v4t:default");
        assert_eq!(image.section_snapshot(), automatic.section_snapshot());
        let ram = Rc::clone(manager().get_default_code_space().unwrap());
        image.attach_to_space(Rc::clone(&ram));
        assert_eq!(
            image.load(4, &Address::new(ram, 0x401000)).unwrap(),
            [0x07, 0x20, 0x70, 0x47]
        );
    }

    #[test]
    fn target_endian_note_fires_only_on_a_real_conflict() {
        let path = format!(
            "{}/tests/fixtures/armv4t_thumb_pe.exe",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(&path).expect("read synthetic ARM PE fixture");
        let file = object::File::parse(bytes.as_slice()).unwrap();
        assert!(target_endian_note(&file, "ARM:BE:32:v4t:default")
            .is_some_and(|note| note.contains("BE-endian") && note.contains("LE-endian")));
        assert!(target_endian_note(&file, "ARM:LE:32:v4t:default").is_none());
        assert!(target_endian_note(&file, "ARM").is_none());
    }

    #[test]
    fn thumb_coff_typed_parser_preserves_machine_and_mapping() {
        use object::{BinaryFormat, Endianness, SectionKind};
        let mut obj = object::write::Object::new(BinaryFormat::Coff, Architecture::Arm, Endianness::Little);
        let text = obj.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
        obj.append_section_data(text, &[0x07, 0x20, 0x70, 0x47], 4);
        let mut bytes = obj.write().unwrap();
        bytes[..2].copy_from_slice(&IMAGE_FILE_MACHINE_THUMB.to_le_bytes());
        let file = parse_object(&bytes).unwrap();
        assert_eq!(file.format(), BinaryFormat::Coff);
        assert_eq!(container_machine(&file, &bytes), Some(IMAGE_FILE_MACHINE_THUMB));
        assert_eq!(effective_architecture(&file, &bytes), Architecture::Arm);
        assert_eq!(arm_isa_hint(&file, &bytes), Some(true));
        let mut image = ObjectLoadImage::from_bytes("thumb.obj", &bytes).unwrap();
        assert!(image.get_arch_type().starts_with(b"ARM:LE:32:"));
        let start = image.section_snapshot().iter().find(|(_, _, flags)| flags & section_flags::CODE != 0).unwrap().0;
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        image.attach_to_space(Rc::clone(&ram));
        assert_eq!(image.load(4, &Address::new(ram, start)).unwrap(), [0x07, 0x20, 0x70, 0x47]);
    }

    #[test]
    fn thumb_coff_typed_parser_rejects_truncated_headers_and_sections() {
        assert!(parse_object(&[0xc2, 0x01]).is_err());
        let mut header = [0u8; 20];
        header[..2].copy_from_slice(&IMAGE_FILE_MACHINE_THUMB.to_le_bytes());
        header[2..4].copy_from_slice(&1u16.to_le_bytes());
        assert!(parse_object(&header).is_err());
        assert!(parse_object(b"unrecognized object").is_err());
    }

    // ---- Real-ELF PLT/GOT import-name resolution (elf_plt) -----------------
    //
    // These load vendored fixture binaries (tests/fixtures/) and check the
    // resolved `addr -> name` function-symbol stream — the exact stream the
    // engine feeds the decompiler via `read_loader_symbols_generic`.  The XML
    // datatest corpus cannot exercise this (it embeds bytechunks + explicit
    // <symbol> defs and never constructs an `ObjectLoadImage`), so the gate lives
    // here in the cargo workspace suite.

    /// Load a vendored fixture ELF and collect its resolved `addr -> name` map.
    fn fixture_funcsyms(name: &str) -> std::collections::HashMap<u64, String> {
        let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
        img.attach_to_space(Rc::clone(&ram));
        let mut out = std::collections::HashMap::new();
        img.open_symbols();
        loop {
            let mut rec = LoadImageFunc::default();
            if !img.get_next_symbol(&mut rec) {
                break;
            }
            out.insert(rec.address.get_offset(), String::from_utf8_lossy(&rec.name).into_owned());
        }
        out
    }

    /// (kuna, `zero-function-sizes-make`) `getSegments` reports the program
    /// headers with their permissions translated into section flags — the only
    /// mapping story a sectionless image has left.
    #[test]
    fn segments_carry_the_load_permissions_of_a_sectionless_image() {
        use kuna_sleigh::loadimage::LoadImage;
        let path = format!("{}/tests/fixtures/noshdr_x86_64", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load sectionless PIE");
        assert!(img.section_snapshot().is_empty(), "e_shoff is zero — no section table");
        assert_eq!(
            img.get_segments(),
            vec![
                (0x0, 0xe8, section_flags::DATA | section_flags::READONLY),
                (0x100, 0x16, section_flags::CODE | section_flags::READONLY),
                (0x120, 0x10, section_flags::DATA),
            ],
            "PF_X is the CODE bit, PF_W clears READONLY, and the order is ascending vma"
        );
    }

    /// A linked image with a section table still reports both, independently:
    /// the segments are a second, coarser view, not a replacement.
    #[test]
    fn a_sectioned_image_reports_segments_as_well() {
        use kuna_sleigh::loadimage::LoadImage;
        let path = format!("{}/tests/fixtures/fauxware", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load fauxware");
        let segments = img.get_segments();
        assert!(!img.section_snapshot().is_empty(), "fauxware has sections");
        assert!(
            segments.iter().any(|&(_, _, flags)| flags & section_flags::CODE != 0),
            "one PT_LOAD is executable; got {segments:?}"
        );
        assert!(
            segments.iter().all(|&(vma, size, _)| size > 0 && vma > 0),
            "zero-size records are dropped; got {segments:?}"
        );
    }

    /// (kuna, `pe-header-entry-mapped`) The PE header page reaches the map: an
    /// entry declared inside it has readable bytes. This fixture declares one,
    /// so the region is read-only CODE — the image itself named those bytes
    /// (`whole-binary-decompilation-treats`). The header page of an image that
    /// declares no such entry stays DATA, which is
    /// `the_header_page_never_overlaps_a_section` below.
    #[test]
    fn a_pe_maps_its_header_page_read_only() {
        use kuna_sleigh::loadimage::LoadImage;
        let path = format!(
            "{}/tests/fixtures/pe_headerentry_i386.exe",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(&path).expect("fixture");
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the PE");
        img.attach_to_space(Rc::clone(&ram));

        let header = (0x40_0000u64, 0x200u64, section_flags::CODE | section_flags::READONLY);
        assert!(
            img.get_segments().contains(&header),
            "SizeOfHeaders bytes are mapped at ImageBase; got {:?}",
            img.get_segments()
        );
        assert!(
            img.section_snapshot().contains(&header),
            "and are published to the section walk, so the address resolves as mapped"
        );

        // The declared entry sits at RVA 0x154, one byte past the section table.
        let mut code = [0u8; 3];
        img.load_fill(&mut code, &Address::new(Rc::clone(&ram), 0x40_0154)).expect("entry is mapped");
        assert_eq!(code, [0x55, 0x89, 0xe5], "push ebp; mov ebp,esp");
    }

    /// The clamp in practice: the header page stops where the first section
    /// starts, so nothing it publishes can shadow real content.
    #[test]
    fn the_header_page_never_overlaps_a_section() {
        let path = format!("{}/tests/fixtures/pe_imports.exe", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the PE");
        let sections = img.section_snapshot();
        let &(hvma, hsize, hflags) = sections
            .iter()
            .min_by_key(|&&(vma, _, _)| vma)
            .expect("a PE has sections");
        assert_eq!(hflags, section_flags::DATA | section_flags::READONLY, "the header page sorts first");
        for &(vma, size, _) in &sections {
            if vma == hvma {
                continue;
            }
            assert!(vma >= hvma + hsize, "section 0x{vma:x}+0x{size:x} overlaps the header page");
        }
    }

    #[test]
    fn adjusting_a_weak_import_moves_its_slots_and_all_function_addresses() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join("tests/fixtures/mips-weak-imports/identity-64-be-mixed.o");
        let mut image = ObjectLoadImage::open(path.to_str().unwrap()).unwrap();
        let slots = image.import_slot_ranges().to_vec();
        let aliases = image.function_address_aliases().to_vec();
        assert_eq!(slots.len(), 1);
        assert_eq!(aliases.len(), 1);
        image.attach_to_space(Rc::clone(manager().get_default_code_space().unwrap()));
        image.adjust_vma(0x2000);
        assert_eq!(image.import_slot_ranges(), slots.iter().map(|&(lo, hi)| (lo + 0x2000, hi + 0x2000)).collect::<Vec<_>>());
        assert_eq!(image.function_address_aliases(), aliases.iter().map(|&(a, c)| (a + 0x2000, c + 0x2000)).collect::<Vec<_>>());
    }

    #[test]
    fn mips_weak_data_names_follow_the_pointer_words() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/mips-weak-data");
        for (abi, width) in [("o32", 4), ("n32", 4), ("64", 8)] {
            for endian in ["be", "le"] {
                let path = dir.join(format!("slots-{abi}-{endian}.o"));
                let mut image = ObjectLoadImage::open(path.to_str().unwrap()).unwrap();
                image.attach_to_space(Rc::clone(manager().get_default_code_space().unwrap()));
                let data = image.data_symbols();
                let slots = image.import_slot_ranges();
                let mut names = Vec::new();
                for (addr, name, size) in &data {
                    if slots.contains(&(*addr, addr + size)) {
                        assert_eq!(*size, width);
                        assert!(!image.func_symbols().iter().any(|(entry, _)| entry == addr));
                        names.push(name.as_str());
                    }
                }
                names.sort_unstable();
                assert_eq!(names, ["ptr_optional_address", "ptr_optional_bytes", "ptr_optional_word"]);
                assert!(data.iter().any(|(_, name, _)| name == "ptr_shadow"));
                assert!(image.func_symbols().iter().any(|(_, name)| name == "optional_function"));
                image.adjust_vma(0x2000);
                assert_eq!(image.data_symbols(), data.into_iter()
                    .map(|(addr, name, size)| (addr + 0x2000, name, size)).collect::<Vec<_>>());
            }
        }
    }

    /// C++ and Rust data names are demangled; the symbol-table spelling stays a
    /// lookup name, and objects that reduce to one name keep their own.
    #[test]
    fn data_symbol_names_are_demangled() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/data-symbol-names");
        let image = ObjectLoadImage::open(dir.join("names-cxx").to_str().unwrap()).unwrap();
        let names: std::collections::HashMap<String, u64> =
            image.data_symbols().into_iter().map(|(addr, name, _)| (name, addr)).collect();
        let raw: std::collections::HashMap<String, u64> =
            image.data_symbol_raw_names().into_iter().map(|(addr, _, raw)| (raw, addr)).collect();
        for (name, mangled) in [
            ("ns::counter", "_ZN2ns7counterE"),
            ("ns::Foo::sval", "_ZN2ns3Foo4svalE"),
            ("anonymous_namespace::hidden", "_ZN12_GLOBAL__N_16hiddenE"),
            ("get_static::guarded", "_ZZ10get_staticiE7guarded"),
            ("get_static::guarded_guard_variable", "_ZGVZ10get_staticiE7guarded"),
        ] {
            assert!(names.contains_key(name), "{name}: {names:?}");
            assert_eq!(names.get(name), raw.get(mangled), "{name}");
        }
        assert!(names.contains_key("_ZZ4pickiE1n") && names.contains_key("_ZZ4pickiE1n_0"), "{names:?}");
        assert!(!names.contains_key("pick::n"));
        assert!(names.contains_key("completed.0") && !raw.values().any(|addr| names.get("completed.0") == Some(addr)));
        for object in ["names-legacy.o", "names-v0.o"] {
            let image = ObjectLoadImage::open(dir.join(object).to_str().unwrap()).unwrap();
            let mut names: Vec<_> = image.data_symbols().into_iter().map(|(_, name, _)| name).collect();
            names.sort_unstable();
            assert_eq!(names, ["names::TABLE", "names::startup::allocator::ALLOCATOR"], "{object}");
            assert_eq!(image.data_symbol_raw_names().len(), 2, "{object}");
        }
        assert_eq!(pointer_slot_name(b"ns::counter"), b"ns::ptr_counter");
        assert_eq!(pointer_slot_name(b"counter"), b"ptr_counter");
    }

    #[test]
    fn mips_weak_data_name_yields_to_an_undefined_symbol() {
        use object::write::{Object, Relocation, Symbol, SymbolSection};
        let mut obj = Object::new(object::BinaryFormat::Elf, object::Architecture::Mips64, object::Endianness::Big);
        let refs = obj.add_section(Vec::new(), b".rodata".to_vec(), object::SectionKind::ReadOnlyData);
        obj.append_section_data(refs, &[0; 16], 8);
        let mut add = |name: &[u8], weak| obj.add_symbol(Symbol {
            name: name.to_vec(), value: 0, size: 0, kind: object::SymbolKind::Unknown,
            scope: object::SymbolScope::Linkage, weak, section: SymbolSection::Undefined,
            flags: object::SymbolFlags::None,
        });
        let (x, y) = (add(b"x", true), add(b"y", true));
        add(b"ptr_x", false);
        for (offset, symbol) in [(0, x), (8, y)] {
            obj.add_relocation(refs, Relocation {
                offset, symbol, addend: 0, flags: object::write::RelocationFlags::Elf { r_type: object::elf::R_MIPS_64 },
            }).unwrap();
        }
        let image = ObjectLoadImage::from_bytes("synthetic", &obj.write().unwrap()).unwrap();
        let names: Vec<_> = image.data_symbols().into_iter().map(|(_, name, _)| name).collect();
        assert_eq!(names, ["ptr_y"]);
    }

    /// A MIPS object's foldable GOT pieces exclude its import slots, which
    /// may sit at either end or in the middle.
    #[test]
    fn got_ranges_leave_out_import_slots() {
        assert_eq!(outside((0x100, 0x120), &[]), [(0x100, 0x11f)]);
        assert_eq!(outside((0x100, 0x120), &[(0x108, 0x10c)]), [(0x100, 0x107), (0x10c, 0x11f)]);
        assert_eq!(outside((0x100, 0x120), &[(0x11c, 0x120), (0x100, 0x104)]), [(0x104, 0x11b)]);
        assert_eq!(outside((0x100, 0x108), &[(0x100, 0x104), (0x104, 0x108)]), []);
        assert_eq!(outside((0x100, 0x108), &[(0x200, 0x208)]), [(0x100, 0x107)]);
    }

    /// (kuna) Each load segment keeps the read, write and execute its format
    /// states, a segment that may not be read included: the read-provenance
    /// fixtures' flagless ELF `PT_LOAD` and PE section without `MEM_READ`, and
    /// a Mach-O executable's `__PAGEZERO`. A PE's header page is read-only.
    #[test]
    fn segment_records_keep_each_segments_stated_access() {
        let access = |read, write, execute| Some(SegmentAccess { read, write, execute });
        let records = |fixture: &str| {
            let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
            let bytes = std::fs::read(&path).expect("fixture");
            ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image").segment_records()
        };
        let at = |records: &[SegmentRecord], vma: u64| {
            let record = records.iter().find(|s| s.vma == vma);
            record.map(|s| (s.size, s.access)).unwrap_or_else(|| panic!("no segment at {vma:#x}"))
        };

        let elf = records("readprov_elf_x86_64");
        assert_eq!(at(&elf, 0x40_0000), (0xef, access(true, false, true)));
        assert_eq!(at(&elf, 0x40_1000), (8, access(false, false, false)));
        assert_eq!(at(&elf, 0x40_2000), (0x48, access(true, true, false)));

        let pe = records("readprov_pe_x86_64.exe");
        assert_eq!(at(&pe, 0x1_4000_0000).1, access(true, false, false), "the header page");
        assert_eq!(at(&pe, 0x1_4000_1000).1, access(true, false, true), ".text");
        assert_eq!(at(&pe, 0x1_4000_2000).1, access(true, false, false), ".rdata");
        assert_eq!(at(&pe, 0x1_4000_3000).1, access(true, true, false), ".data");
        assert_eq!(at(&pe, 0x1_4000_6000).1, access(false, false, false), ".sealed");

        let macho = records("macho_imports");
        assert_eq!(at(&macho, 0), (0x1_0000_0000, access(false, false, false)), "__PAGEZERO");
        assert_eq!(at(&macho, 0x1_0000_0000).1, access(true, false, true), "__TEXT");
        assert_eq!(at(&macho, 0x1_0000_3000).1, access(true, true, false), "__DATA");
        assert_eq!(at(&macho, 0x1_0000_4000).1, access(true, false, false), "__LINKEDIT");
    }

    /// (kuna) An image base that ends an import slot at the top of the address
    /// space gives that slot its own size, not a wrapped one: the header states
    /// the base, and any 8 bytes are one.
    #[test]
    fn a_slot_at_the_top_of_the_address_space_keeps_its_size() {
        let path = format!("{}/tests/fixtures/crtnames_pe_x64.exe", env!("CARGO_MANIFEST_DIR"));
        let mut bytes = std::fs::read(&path).expect("fixture");
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
        let base_at = word(&bytes, 0x3c) + 24 + 24;
        let base = u64::from_le_bytes(bytes[base_at..base_at + 8].try_into().unwrap());
        let slot = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image").import_slot_records()[0].addr;
        bytes[base_at..base_at + 8].copy_from_slice(&(slot - base + 8).wrapping_neg().to_le_bytes());
        let records = ObjectLoadImage::from_bytes_silent(&path, &bytes).expect("load the image").import_slot_records();
        assert!(records.iter().any(|slot| (slot.addr, slot.size) == (u64::MAX - 7, 8)), "{records:?}");
    }

    /// (kuna) The loader composes an IFUNC stub's `ifunc_<resolver>`; no symbol
    /// table names it. `ifunc_plt_x86_64.so`'s `g` and `h` call the hidden
    /// IFUNC `f` through the `.iplt` stub at 0x1450, whose slot 0x2528 an
    /// `R_X86_64_IRELATIVE` fills with resolver 0x1400.
    #[test]
    fn an_ifunc_stubs_name_is_composed() {
        let path = format!("{}/tests/fixtures/ifunc_plt_x86_64.so", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let image = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image");
        let records = image.func_symbol_records();
        let at = |addr: u64| records.iter().find(|s| s.addr == addr).unwrap_or_else(|| panic!("no symbol at {addr:#x}"));
        assert_eq!((at(0x1450).name.as_str(), at(0x1450).origin.source), ("ifunc_1400", NameSource::Composed));
        assert_eq!((at(0x1410).name.as_str(), at(0x1410).origin.source), ("g", NameSource::SymbolTable));
        assert!(image.import_stubs().iter().all(|stub| stub.0 != 0x1450), "the stub binds no import");
    }

    /// (kuna) A MIPS `.MIPS.stubs` stub joins its slot by name: each global
    /// GOT entry of an undefined function is an import slot, as
    /// `llvm-readelf -A mipsstubs_noreturn_el.so` lists them; the defined
    /// object `sink` at 0x10608 is none.
    #[test]
    fn a_mips_stub_joins_its_global_got_slot() {
        let path = format!("{}/tests/fixtures/mipsstubs_noreturn_el.so", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let image = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image");
        let slots: Vec<(u64, u64, String)> = image
            .import_slot_records()
            .into_iter()
            .map(|slot| (slot.addr, slot.size, slot.import.map(|(name, _)| name).unwrap_or_default()))
            .collect();
        let expected = [
            (0x10600, "fputs"),
            (0x10604, "exit"),
            (0x1060c, "strcmp"),
            (0x10610, "fclose"),
            (0x10614, "fopen"),
            (0x10618, "abort"),
            (0x1061c, "puts"),
            (0x10620, "memcpy"),
        ];
        assert_eq!(slots, expected.map(|(addr, name)| (addr, 4, name.to_string())));
        let stubs = image.import_stubs();
        assert_eq!(stubs.len(), expected.len(), "{stubs:?}");
        assert!(stubs.iter().all(|(_, name)| expected.iter().any(|(_, slot)| slot == name)), "{stubs:?}");
    }

    /// (kuna) A name the loader reads at an address inside a section that
    /// holds no code, such as a Mach-O `__thread_ptrs` word, is neither a stub
    /// nor a slot. Slots are classified first, so a slot in a data section
    /// stays a slot, and a name in code is a stub.
    #[test]
    fn a_name_in_a_section_without_code_is_neither_a_stub_nor_a_slot() {
        let named = vec![
            (0x1000, b"in_code".to_vec(), None, NameSource::SymbolTable),
            (0x2000, b"in_slot".to_vec(), None, NameSource::SymbolTable),
            (0x3008, b"thread_ptr".to_vec(), None, NameSource::SymbolTable),
        ];
        let in_data = |addr: u64| (0x2000..0x4000).contains(&addr);
        let (stubs, slots) =
            import_bindings(named, Vec::new(), &[(0x2000, 0x2008)], None, &in_data, false, 8, &HashMap::new());
        assert_eq!(stubs, [(0x1000, b"in_code".to_vec())]);
        assert_eq!(slots.iter().map(|slot| (slot.addr, slot.name.clone())).collect::<Vec<_>>(), [(0x2000, b"in_slot".to_vec())]);
    }

    /// (kuna) An undefined Mach-O symbol is `weak` only with `N_WEAK_REF`
    /// (0x40). With 0x80 alone, `N_REF_TO_WEAK` (a strong reference to a weak
    /// definition, as ld64 marks `operator new`), it is `global`.
    /// `macho_imports`' `_printf` is patched to each.
    #[test]
    fn an_undefined_mach_o_symbol_is_weak_only_with_n_weak_ref() {
        let path = format!("{}/tests/fixtures/macho_imports", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        // `_printf`'s `n_desc`: LC_SYMTAB's table of 16-byte `nlist_64`s.
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("word")) as usize;
        let mut command = 32;
        let (symoff, nsyms, stroff) = loop {
            if word(command) == 0x2 {
                break (word(command + 8), word(command + 12), word(command + 16));
            }
            command += word(command + 4);
        };
        let n_desc = (0..nsyms)
            .map(|i| symoff + 16 * i)
            .find(|&nlist| bytes[stroff + word(nlist)..].starts_with(b"_printf\0"))
            .expect("_printf")
            + 6;
        let binding = |desc: u16| {
            let mut patched = bytes.clone();
            patched[n_desc..n_desc + 2].copy_from_slice(&desc.to_le_bytes());
            let image = ObjectLoadImage::from_bytes(&path, &patched).expect("load the image");
            let records = image.import_slot_records();
            let slot = records
                .iter()
                .find(|slot| slot.import.as_ref().is_some_and(|(name, _)| name == "printf"))
                .expect("the printf slot");
            slot.binding
        };
        let ordinal = u16::from_le_bytes(bytes[n_desc..n_desc + 2].try_into().expect("n_desc")) & 0xff00;
        assert_eq!(binding(ordinal), Some("global"));
        assert_eq!(binding(ordinal | 0x80), Some("global"), "N_REF_TO_WEAK");
        assert_eq!(binding(ordinal | 0x40), Some("weak"), "N_WEAK_REF");
    }

    /// (kuna) When SectionAlignment is below 0x1000 or not a multiple of it,
    /// loaders map a PE image with one protection or merge sections that share
    /// a page, so no region's access is stated: the header's and every
    /// section's access is unknown. `lowalign_pe_x86_64.dll` is linked with
    /// 0x200 alignments; `readprov_pe_x86_64.exe` with its SectionAlignment
    /// set to 0x1800, which no linker writes, is the other branch. The
    /// segment flags still come from the Characteristics.
    #[test]
    fn a_pe_off_page_alignment_states_no_access() {
        let fixture = |name: &str| {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            let bytes = std::fs::read(&path).expect("fixture");
            (path, bytes)
        };
        let (path, bytes) = fixture("lowalign_pe_x86_64.dll");
        let image = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image");
        let records = image.segment_records();
        let base = 0x1_8000_0000;
        assert_eq!(
            records.iter().map(|s| s.vma - base).collect::<Vec<_>>(),
            [0, 0x400, 0x600, 0x800, 0xa00],
            "the header and .text, .rdata, .data and .pdata"
        );
        assert!(records.iter().all(|s| s.access.is_none()), "{records:?}");
        let flags = |vma: u64| image.segment_info.iter().find(|s| s.vma == vma).map(|s| s.flags);
        assert_eq!(flags(base + 0x400), Some(section_flags::CODE | section_flags::READONLY), ".text");
        assert_eq!(flags(base + 0x800), Some(section_flags::DATA), ".data");

        let (path, mut bytes) = fixture("readprov_pe_x86_64.exe");
        let stated = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image").segment_records();
        assert!(stated.iter().all(|s| s.access.is_some()), "{stated:?}");
        // SectionAlignment, 32 bytes into the optional header in PE32 and PE32+.
        let e_lfanew = u32::from_le_bytes(bytes[0x3c..0x40].try_into().expect("e_lfanew")) as usize;
        let at = e_lfanew + 4 + 20 + 32;
        assert_eq!(u32::from_le_bytes(bytes[at..at + 4].try_into().expect("alignment")), 0x1000);
        bytes[at..at + 4].copy_from_slice(&0x1800u32.to_le_bytes());
        let records = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image").segment_records();
        assert_eq!(records.len(), stated.len());
        assert!(records.iter().all(|s| s.access.is_none()), "{records:?}");
    }

    /// PE import slots retain their loader identity independently of section
    /// permissions. The side table, not CODE versus DATA, is what body
    /// selection can rely on while keeping the slot's function symbol.
    #[test]
    fn pe_import_slots_are_reported_in_code_and_data_sections() {
        for (fixture, slot, name, executable) in [
            ("pe_imports.exe", 0x1_4000_d1ecu64, "GetLastError", false),
            ("pe_iatincode_i386.exe", 0x40_1000u64, "VirtualAlloc", true),
        ] {
            let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
            let bytes = std::fs::read(&path).expect("fixture");
            let img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the PE");
            assert!(
                img.import_slot_ranges().iter().any(|&(lo, hi)| slot >= lo && slot < hi),
                "{fixture}: missing import slot at {slot:#x}"
            );
            assert!(
                img.func_symbols().iter().any(|(addr, found)| *addr == slot && found == name),
                "{fixture}: the slot FunctionSymbol must remain installed"
            );
            let section_is_code = img
                .section_snapshot()
                .iter()
                .find(|&&(start, size, _)| slot >= start && slot - start < size)
                .is_some_and(|&(_, _, flags)| flags & section_flags::CODE != 0);
            assert_eq!(section_is_code, executable, "{fixture}: wrong section control");
        }
    }

    /// (kuna, `pe-zero-filled-data`) A PE section that declares more RAM than
    /// the file backs maps its whole `VirtualSize`: the file extent reads back
    /// its own bytes, the tail past `SizeOfRawData` reads back zeroes, and the
    /// first byte past `VirtualSize` is still unmapped.
    #[test]
    fn a_pe_maps_the_zero_filled_tail_of_a_section() {
        use kuna_sleigh::loadimage::LoadImage;
        let path = format!(
            "{}/tests/fixtures/pe_bsstail_x86_64.exe",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(&path).expect("fixture");
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the PE");
        img.attach_to_space(Rc::clone(&ram));

        // .data: RVA 0x2000, VirtualSize 0x7a8, SizeOfRawData 0x200. The bound
        // is probed first, on a cold image: `loadFill` reads a 512-byte window
        // at a time and zero-pads the end of one, so a later read inside a
        // window that started in .data is answered from the buffer.
        let at = |vma: u64| Address::new(Rc::clone(&ram), vma);
        let mut past = [0u8; 1];
        let err = img.load_fill(&mut past, &at(0x1_4000_27a8)).unwrap_err();
        assert!(
            matches!(err, KunaError::DataUnavail { .. }),
            "VirtualSize is still the bound; got {err:?}"
        );

        let mut buf = [0u8; 8];
        img.load_fill(&mut buf, &at(0x1_4000_21f8)).expect("the file extent is mapped");
        assert_eq!(buf, [0xaa; 8], "the last eight bytes SizeOfRawData backs");

        let mut tail = [0xffu8; 64];
        img.load_fill(&mut tail, &at(0x1_4000_2740)).expect("the virtual tail is mapped");
        assert_eq!(tail, [0u8; 64], "past SizeOfRawData the tail reads as zeroes");
    }

    /// The same for an ELF `.bss`: `p_memsz` past `p_filesz` is mapped memory,
    /// not a hole, so a read there answers zeroes instead of DataUnavail — and
    /// the tail of an *executable* segment stays a hole, because there its
    /// file-time zeroes are not what runs.
    #[test]
    fn an_elf_bss_tail_reads_as_zeroes() {
        use kuna_sleigh::loadimage::LoadImage;
        let mut bytes = build_elf64(0x401000, &[0x55, 0x48, 0x89, 0xe5], None);
        bytes[104..112].copy_from_slice(&64u64.to_le_bytes()); // p_memsz, 4 backed + 60 zero
        bytes[68..72].copy_from_slice(&(object::elf::PF_R | object::elf::PF_W).to_le_bytes());
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes("t.elf", &bytes).expect("load the ELF");
        img.attach_to_space(Rc::clone(&ram));

        // Cold, so the 512-byte read window cannot answer it (see the PE case).
        let err = img.load(4, &Address::new(Rc::clone(&ram), 0x401040)).unwrap_err();
        assert!(matches!(err, KunaError::DataUnavail { .. }), "p_memsz bounds it: {err:?}");
        let got = img.load(8, &Address::new(Rc::clone(&ram), 0x401000)).expect("mapped");
        assert_eq!(got, vec![0x55, 0x48, 0x89, 0xe5, 0, 0, 0, 0]);
        let got = img.load(4, &Address::new(Rc::clone(&ram), 0x401030)).expect("bss tail");
        assert_eq!(got, vec![0, 0, 0, 0], "wholly inside the .bss tail");

        bytes[68..72].copy_from_slice(&(object::elf::PF_R | object::elf::PF_X).to_le_bytes());
        let mut img = ObjectLoadImage::from_bytes("t.elf", &bytes).expect("load the ELF");
        img.attach_to_space(Rc::clone(&ram));
        let err = img.load(4, &Address::new(Rc::clone(&ram), 0x401030)).unwrap_err();
        assert!(
            matches!(err, KunaError::DataUnavail { .. }),
            "an executable segment's tail is not materialised as code; got {err:?}"
        );
    }

    /// (kuna) A read past the end of a mapped segment is answered only from
    /// inside the staging window, so restoring the window a read found brings
    /// back the answer it gave, and restoring an empty one brings back the
    /// failure of a cold read.
    #[test]
    fn restoring_the_read_window_restores_what_a_read_answers() {
        use kuna_sleigh::loadimage::LoadImage;
        let mut bytes = build_elf64(0x401000, &[0x55, 0x48, 0x89, 0xe5], None);
        bytes[68..72].copy_from_slice(&(object::elf::PF_R | object::elf::PF_X).to_le_bytes());
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes("t.elf", &bytes).expect("load the ELF");
        img.attach_to_space(Rc::clone(&ram));
        let past = Address::new(Rc::clone(&ram), 0x401040);
        let cold = img.read_window().expect("a windowed image");
        assert!(img.load(4, &past).is_err(), "a cold read past the segment fails");
        img.load(4, &Address::new(Rc::clone(&ram), 0x401000)).expect("mapped");
        let warm = img.read_window().expect("a windowed image");
        assert_eq!(warm, 0x401000);
        assert_eq!(img.load(4, &past).expect("inside the window"), vec![0, 0, 0, 0]);
        img.restore_read_window(cold);
        assert!(img.load(4, &past).is_err(), "the empty window is back");
        img.restore_read_window(warm);
        assert_eq!(img.load(4, &past).expect("the window is back"), vec![0, 0, 0, 0]);
    }

    /// (kuna) A read longer than the 512-byte staging buffer is served straight
    /// into the caller's slice.  Upstream copies its answer back with
    /// `memcpy(ptr,buffer,size)` and over-reads the buffer for any such
    /// request; the same copy spelled as a Rust slice panicked ("range end
    /// index 667 out of range for slice of length 512"), which took a whole
    /// `decompile-project` export down at the first global whose declared
    /// datatype was bigger than the buffer.
    #[test]
    fn a_read_larger_than_the_staging_buffer_is_served_whole() {
        use kuna_sleigh::loadimage::LoadImage;
        let payload: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
        let bytes = build_elf64(0x401000, &payload, None);
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes("t.elf", &bytes).expect("load the ELF");
        img.attach_to_space(Rc::clone(&ram));
        let at = |o: u64| Address::new(Rc::clone(&ram), o);

        // The size out of the crash report, then the buffer seam either side of
        // it, then spans that start and end off the buffer's own boundaries.
        for (off, len) in [(0usize, 667usize), (0, 512), (0, 513), (3, 1021), (500, 524)] {
            let got = img.load(len as i32, &at(0x401000 + off as u64)).expect("mapped");
            assert_eq!(got, payload[off..off + len], "{len} bytes at +{off}");
        }

        // A big read is not cached, so it must leave the window a neighbouring
        // small read is being served from exactly as it found it.
        let warm = img.load(8, &at(0x401000)).expect("mapped");
        img.load(667, &at(0x401100)).expect("mapped");
        assert_eq!(img.load(8, &at(0x401000)).expect("mapped"), warm, "window poisoned");
    }

    /// A big read gets the same answers at the edges of mapped memory that the
    /// buffered path gives: run off the end and the tail reads as zeroes, start
    /// where nothing is mapped and it is `DataUnavail` — not a panic.
    #[test]
    fn a_big_read_off_the_end_zero_fills_and_an_unmapped_one_raises() {
        use kuna_sleigh::loadimage::LoadImage;
        let payload: Vec<u8> = (0..600u32).map(|i| (i % 251) as u8).collect();
        let bytes = build_elf64(0x401000, &payload, None);
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes("t.elf", &bytes).expect("load the ELF");
        img.attach_to_space(Rc::clone(&ram));
        let at = |o: u64| Address::new(Rc::clone(&ram), o);

        let got = img.load(700, &at(0x401000)).expect("the first byte is mapped");
        assert_eq!(got[..600], payload[..], "the mapped bytes come back verbatim");
        assert!(got[600..].iter().all(|&b| b == 0), "the unmapped tail reads as zeroes");

        let err = img.load(667, &at(0x900000)).unwrap_err();
        assert!(matches!(err, KunaError::DataUnavail { .. }), "unmapped start: {err:?}");
        let err = img.load(667, &at(0x401000 - 8)).unwrap_err();
        assert!(matches!(err, KunaError::DataUnavail { .. }), "starts below the map: {err:?}");
    }

    /// A zero-filled tail is trimmed at the next segment, and only the tail is:
    /// segments stacked at one vma (a COFF object read through the linked path)
    /// keep every byte the file backs.
    #[test]
    fn a_virtual_tail_stops_at_the_next_segment() {
        let mut segs = vec![
            Segment { flags: None, vma: 0x1000, data: vec![1, 2, 3, 4].into(), memsz: 0x4000 },
            Segment { flags: None, vma: 0x2000, data: vec![9].into(), memsz: 0x10 },
        ];
        clamp_virtual_tails(&mut segs);
        assert_eq!(segs[0].mapped_size(), 0x1000, "trimmed to where the next segment starts");
        assert_eq!(segs[1].mapped_size(), 0x10, "the last segment keeps its whole tail");

        let mut stacked = vec![
            Segment::file_backed(0, vec![1, 2, 3, 4]),
            Segment::file_backed(0, vec![5, 6]),
        ];
        clamp_virtual_tails(&mut stacked);
        assert_eq!(stacked[0].mapped_size(), 4, "a file extent is never trimmed away");
    }

    #[test]
    fn fauxware_plt_imports_resolve_to_named_functions() {
        let syms = fixture_funcsyms("fauxware");
        // PLT stubs → imported libc names at their stub entry addresses (classic
        // non-PIE x86-64, no CET: stub start == the `FF 25` jmp).
        for (addr, want) in [
            (0x400510u64, "puts"),
            (0x400520, "printf"),
            (0x400530, "read"),
            (0x400540, "__libc_start_main"),
            (0x400550, "strcmp"),
            (0x400560, "open"),
            (0x400570, "exit"),
        ] {
            assert_eq!(syms.get(&addr).map(String::as_str), Some(want), "PLT import at {addr:#x}");
        }
        // The pre-existing `.symtab` defined-function path still works.
        for (addr, want) in [
            (0x400664u64, "authenticate"),
            (0x4006ed, "accepted"),
            (0x4006fd, "rejected"),
            (0x40071d, "main"),
        ] {
            assert_eq!(syms.get(&addr).map(String::as_str), Some(want), "defined fn at {addr:#x}");
        }
        // No symbol at address 0 (the old UND-import-at-0x0 bug) and no
        // `@VERSION` suffix leaks through.
        assert!(!syms.contains_key(&0), "no function should be registered at 0x0");
        assert!(syms.values().all(|n| !n.contains('@')), "no @VERSION in names");
    }

    /// (kuna `dynrelocs`) A real PIE: the three `R_X86_64_RELATIVE` slots are
    /// filled in with `B + A`, the five `GLOB_DAT` / nine `JUMP_SLOT` entries all
    /// name *undefined* imports and must be left alone, and only the two RELATIVE
    /// slots that `PT_GNU_RELRO` (`0x3d78 + 0x288`) covers are reported constant —
    /// `0x4008` sits in writable `.data` past the RELRO end and must not be.
    #[test]
    fn pie_dynamic_relocations_are_applied_and_relro_slots_are_constant() {
        use kuna_sleigh::loadimage::LoadImage;
        let path = format!("{}/tests/fixtures/cet_pie_x86_64", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let mut img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load PIE");
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        img.attach_to_space(Rc::clone(&ram));

        let read_u64 = |img: &mut ObjectLoadImage, vma: u64| -> u64 {
            let mut buf = [0u8; 8];
            img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), vma)).expect("mapped");
            u64::from_le_bytes(buf)
        };
        assert_eq!(read_u64(&mut img, 0x3d78), 0x1240, ".init_array RELATIVE slot");
        assert_eq!(read_u64(&mut img, 0x3d80), 0x1200, ".fini_array RELATIVE slot");
        assert_eq!(read_u64(&mut img, 0x4008), 0x4008, ".data RELATIVE slot");
        // The undefined GLOB_DAT / JUMP_SLOT imports keep the linker's bytes.
        assert_eq!(read_u64(&mut img, 0x3fd8), 0, "__libc_start_main GLOB_DAT untouched");
        let unresolved = |vma: u64| img.is_unresolved_fixup(&Address::new(Rc::clone(&ram), vma), 8);
        assert!(unresolved(0x3fd8), "the import's address is not in the image");
        assert!(!unresolved(0x3d78) && !unresolved(0x4008), "an applied RELATIVE slot holds its value");

        assert_eq!(
            img.dynreloc_const_ranges(),
            &[(0x3d78u64, 0x3d7fu64), (0x3d80, 0x3d87)],
            "only the RELRO-covered slots are constant"
        );
    }

    /// (GH #1333) A chained-fixup Mach-O maps its pointer slots as the pointers
    /// dyld writes, not the chain words on disk: both rebases resolve and the
    /// import slot reads zero, in `ld64.lld`'s layout and in Apple `ld64`'s.
    #[test]
    fn macho_chained_fixups_are_applied_to_the_image() {
        for name in ["macho_ptrslots_arm64", "macho_ptrslots_offset_arm64"] {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let m = manager();
            let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
            let mut img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
            img.attach_to_space(Rc::clone(&ram));
            let words = img.load(24, &Address::new(Rc::clone(&ram), 0x100004000)).unwrap();
            let read = |i: usize| u64::from_le_bytes(words[i * 8..i * 8 + 8].try_into().unwrap());
            assert_eq!((read(0), read(1), read(2)), (0x100000440, 0x1000003c8, 0), "{name}");
        }
    }

    #[test]
    fn cet_plt_sec_imports_resolve_at_call_targets() {
        // PIE + CET: calls target `.plt.sec` (`endbr64; FF 25`).  The stub entry
        // (the call target) is the endbr64, so names must land there, not at the
        // `FF 25` four bytes in.
        let syms = fixture_funcsyms("cet_pie_x86_64");
        assert_eq!(syms.get(&0x10d0).map(String::as_str), Some("free"));
        assert_eq!(syms.get(&0x10e0).map(String::as_str), Some("fread"));
        assert!(syms.values().any(|n| n == "fclose"), "fclose import");
        assert!(syms.values().any(|n| n == "memcmp"), "memcmp import");
        assert!(!syms.contains_key(&0));
        assert!(syms.values().all(|n| !n.contains('@')));
    }

    #[test]
    fn stripped_dynamic_plt_imports_resolve_without_symtab() {
        // No `.symtab`: PLT resolution must work off `.dynsym`/`.rela.plt` alone.
        let syms = fixture_funcsyms("stripped_dynamic_x86_64");
        for want in ["free", "fread", "fclose", "memcmp", "fprintf", "malloc"] {
            assert!(syms.values().any(|n| n == want), "missing import {want}");
        }
        assert!(!syms.contains_key(&0));
    }

    #[test]
    fn mips_stub_imports_resolve_to_named_functions() {
        // MIPS o32 (`plt_mips32`, big-endian, `-O0`): no `.plt`/`R_MIPS_JUMP_SLOT`.
        // The import stub→name correspondence comes from the dynamic-symbol GOT
        // layout (`DT_MIPS_LOCAL_GOTNO`/`DT_MIPS_GOTSYM`); `resolve_mips_imports`
        // names each import's `.MIPS.stubs` stub address (= the dynsym `st_value`).
        let syms = fixture_funcsyms("plt_mips32");
        // The linker label at the section start is an alias of the first import.
        for (addr, want) in [(0x400800u64, "puts"), (0x4007f0, "printf"), (0x4007e0, "__libc_start_main")] {
            assert_eq!(
                syms.get(&addr).map(String::as_str),
                Some(want),
                "MIPS import at {addr:#x}"
            );
        }
        // The defined `.symtab`/`.dynsym` `main` still resolves.
        assert_eq!(syms.get(&0x400700u64).map(String::as_str), Some("main"));
        // No symbol at 0x0 and no `@VERSION` leakage.
        assert!(!syms.contains_key(&0), "no function should be registered at 0x0");
        assert!(syms.values().all(|n| !n.contains('@')), "no @VERSION in names");
    }

    #[test]
    fn mips_got_const_ranges_cover_external_slots() {
        // The GOT external slots that hold the stub addresses must be reported as
        // constant ranges (so the engine folds the `lw $t9, off($gp)` indirect
        // load).  Layout: PLTGOT=0x411020, LOCAL_GOTNO=6, GOTSYM=5, ptr=4 →
        // got_index(i)=6+(i-5); puts(dynidx7)→slot 0x411040, printf(dynidx8)→0x411044.
        let path = format!("{}/tests/fixtures/plt_mips32", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        let ranges = crate::loader::elf_plt::mips_got_const_ranges(&file);
        // Each range is a single 4-byte pointer slot.
        assert!(ranges.iter().all(|&(a, b)| b == a + 3), "4-byte slot ranges: {ranges:?}");
        let starts: std::collections::HashSet<u64> = ranges.iter().map(|&(a, _)| a).collect();
        assert!(starts.contains(&0x411040), "puts GOT slot 0x411040 in {ranges:?}");
        assert!(starts.contains(&0x411044), "printf GOT slot 0x411044 in {ranges:?}");
        assert!(!starts.contains(&0x41103c), "__gmon_start__ has no stub: {ranges:?}");
    }

    #[test]
    fn et_rel_ptx_fix_output_parameters_loads_and_rebases() {
        // (kuna) The ET_REL relocatable-object path on the real testcase binary
        // (angr `test_decompiling_ptx_fix_output_parameters`). Before this
        // feature, `ptx.o` (a `.o` with no PT_LOAD segments) mapped zero bytes
        // and every function failed with "Unable to load N bytes". Now the
        // SHF_ALLOC sections are laid out above RELOC_BASE (0x400000) and the
        // symbols rebased.
        let syms = fixture_funcsyms("ptx.o");
        // `fix_output_parameters` is a LOCAL FUNC at .text+0x660; .text is the
        // first SHF_ALLOC section -> RELOC_BASE, so it rebases to 0x400660
        // (matching angr's CLE default layout).
        assert_eq!(
            syms.get(&0x400660).map(String::as_str),
            Some("fix_output_parameters"),
            "fix_output_parameters must rebase to 0x400660"
        );
        // Undefined externals referenced by the `.rela.text` calls are bound to
        // synthetic call targets and named, so calls render by name.
        for want in ["strlen", "dcgettext", "error"] {
            assert!(syms.values().any(|n| n == want), "missing extern {want}");
        }
        // The bytes at `fix_output_parameters` actually load now (the original
        // bug was the DataUnavailError out of `load_fill`).
        let path = format!("{}/tests/fixtures/ptx.o", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap();
        let m = manager();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
        img.attach_to_space(Rc::clone(&ram));
        let got = img.load(4, &Address::new(Rc::clone(&ram), 0x400660));
        assert!(got.is_ok(), "fix_output_parameters bytes must load: {got:?}");
    }

    /// (GH #1339) A Mach-O export outside every code section names data: the
    /// `__DATA,__data` globals of `macho_datasyms_arm64` are data symbols and
    /// lookup names, not function entries, and neither is the Mach header
    /// symbol at the image base. `_audit_global` extends to `_audit_message`
    /// eight bytes on, which runs to the end of `__data`.
    #[test]
    fn macho_data_exports_are_not_function_entries() {
        let syms = fixture_funcsyms("macho_datasyms_arm64");
        let mut entries: Vec<(u64, &str)> =
            syms.iter().map(|(addr, name)| (*addr, name.as_str())).collect();
        entries.sort_unstable();
        assert_eq!(entries, vec![(0x1000003c8, "_audit_read"), (0x1000003d4, "_main")]);

        let path =
            format!("{}/tests/fixtures/macho_datasyms_arm64", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
        let data = img.data_symbols();
        for want in [(0x100004000u64, "_audit_global", 8), (0x100004008, "_audit_message", 8)] {
            assert!(
                data.contains(&(want.0, want.1.to_string(), want.2)),
                "{want:?} must be a data symbol of that extent: {data:?}"
            );
        }
        for (addr, name) in [
            (0x100004000u64, "audit_global"),
            (0x100004000, "_audit_global"),
            (0x100004008, "audit_message"),
            (0x100004008, "_audit_message"),
            (0x100000000, "__mh_execute_header"),
        ] {
            assert!(
                img.data_exports().contains(&(addr, name.to_string())),
                "{name} @ {addr:#x} must be a data lookup name: {:?}",
                img.data_exports()
            );
        }
    }

    /// (GH #1349) A dylib whose `nlist` keeps one of three exports: the trie
    /// names the unnamed entry, and its second name at the named entry is an
    /// alias.
    #[test]
    fn macho_trie_names_fill_a_partial_symbol_table() {
        let path =
            format!("{}/tests/fixtures/macho_trie_partial_arm64", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
        let mut primary = img.func_symbols();
        primary.sort_unstable();
        assert_eq!(primary, vec![(0x240, "_audit_export_a".into()), (0x248, "_audit_caller".into())]);
        assert_eq!(img.func_symbol_aliases(), vec![(0x240, "_audit_export_b".to_string())]);
    }

    /// (GH #1349) A dylib stripped of every `nlist` entry still exports its
    /// names through the export trie: its two functions are entries under the
    /// symbol-table spelling, in either trie layout, and its data export is a
    /// data symbol and a lookup name, as in the unstripped dylib.
    #[test]
    fn macho_trie_names_survive_a_stripped_symbol_table() {
        for fixture in ["macho_trie_exports_arm64", "macho_trie_exports_info_arm64"] {
            let mut entries: Vec<(u64, String)> = fixture_funcsyms(fixture).into_iter().collect();
            entries.sort_unstable();
            assert_eq!(
                entries,
                vec![(0x328, "_audit_exported_function".into()), (0x340, "_audit_caller".into())],
                "{fixture}"
            );
            let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), fixture);
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
            assert_eq!(img.data_symbols(), vec![(0x4000, "_audit_exported_data".to_string(), 4)], "{fixture}");
            for name in ["audit_exported_data", "_audit_exported_data"] {
                assert!(
                    img.data_exports().contains(&(0x4000, name.to_string())),
                    "{fixture}: {name} must be a data lookup name: {:?}",
                    img.data_exports()
                );
            }
        }
    }

    #[test]
    fn faillog_data_symbols_carry_the_copy_reloc_externs() {
        // (GH-184) The stripped shadow `faillog` (identical bytes to
        // `tests/bug-repro/faillog`, md5 3bab801d856c5fdb175fecf069c2b4f5) defines
        // exactly four `STT_OBJECT` entries in `.dynsym` — the copy-relocated
        // (`R_X86_64_COPY`) libc externs. Before the data half of the symbol
        // walks was read, all four rendered `dat_<addr>`
        // (`__fprintf_chk(dat_61a0,...)` where every other decompiler prints
        // `stderr`). The `st_size` is load-bearing: an 8-byte load's
        // `queryContainer(addr, 8)` misses a size-1 install.
        let path =
            format!("{}/tests/fixtures/datasyms_faillog_x86_64", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let img = ObjectLoadImage::from_bytes(&path, &bytes).unwrap();
        let syms = img.data_symbols();
        let by_addr: std::collections::HashMap<u64, (String, u64)> =
            syms.iter().map(|(a, n, s)| (*a, (n.clone(), *s))).collect();
        for (addr, name, size) in [
            (0x6160u64, "stdout", 8u64),
            (0x61a0, "stderr", 8),
            (0x6168, "optind", 4),
            (0x6180, "optarg", 8),
        ] {
            assert_eq!(
                by_addr.get(&addr),
                Some(&(name.to_string(), size)),
                "expected {name} @ {addr:#x} size {size}; got {syms:?}"
            );
        }
        // Exactly the four defined OBJECT entries — no zero-size linker markers
        // (`__bss_start`, `_edata`, `_end` are sizeless and must be dropped), no
        // UND import placeholders, no `@VERSION` leakage (`stderr@GLIBC_2.2.5`
        // strips to `stderr`).
        assert_eq!(syms.len(), 4, "exactly the four copy-reloc externs: {syms:?}");
        assert!(syms.iter().all(|(_, n, _)| !n.contains('@')), "no @VERSION in names");
        assert!(syms.iter().all(|(_, _, s)| *s > 0), "no zero-size entries");
    }

    /// One symbol of [`marker_image`]: its name, `st_info`, section index,
    /// value and size.
    type MarkerSym<'a> = (&'a str, u8, u16, u64, u64);

    /// `st_info` for `binding` and `kind`.
    fn st_info(binding: u8, kind: u8) -> u8 {
        (binding << 4) | kind
    }

    fn push_name(table: &mut Vec<u8>, text: &str) -> u32 {
        let at = u32::try_from(table.len()).unwrap();
        table.extend_from_slice(text.as_bytes());
        table.push(0);
        at
    }

    /// A linked little-endian ELF64 executable for `machine` whose one
    /// `PT_LOAD` maps `.text` (section 1, `AX`, 0x400100..0x400110), `.data`
    /// (2, `WA`, ..0x400130) and `.tdata` (3, `WAT`, ..0x400138), and nothing
    /// from 0x400138 on, with `symbols` in `.symtab` after its null symbol.
    /// Hand-assembled, so the test needs no toolchain.
    fn marker_image(machine: u16, symbols: &[MarkerSym<'_>]) -> Vec<u8> {
        marker_image_with(machine, symbols, None)
    }

    /// Where [`marker_image_with`] places its dynamic table: 0x20 bytes, of
    /// `DT_PLTGOT` ([`TABLE_PLTGOT`]) and `DT_NULL`, with the GOT section's
    /// 0x10 bytes after them.
    const TABLE: u64 = 0x40_1138;
    /// The GOT section's address in [`marker_image_with`].
    const TABLE_GOT: u64 = TABLE + 0x20;
    /// `DT_PLTGOT` in [`marker_image_with`]: the GOT section's second word.
    const TABLE_PLTGOT: u64 = TABLE_GOT + 8;

    /// [`marker_image`], and with `got` named a second `PT_LOAD` (0x401138..
    /// 0x401168) that maps a dynamic table (section 7, `SHT_DYNAMIC`, at
    /// [`TABLE`]), which a `PT_DYNAMIC` names too, and a GOT section named
    /// `got` (8, at [`TABLE_GOT`]).
    fn marker_image_with(machine: u16, symbols: &[MarkerSym<'_>], got: Option<&str>) -> Vec<u8> {
        const BASE: u64 = 0x40_0100;
        const BODY_AT: u64 = 0x100;
        const BODY: u64 = 0x38;
        // The dynamic table and the GOT, at the same offset in the page as in
        // the file.
        let tables: u64 = if got.is_some() { 0x30 } else { 0 };
        let mut shstr = vec![0u8];
        let mut names: Vec<u32> = [".text", ".data", ".tdata", ".shstrtab", ".symtab", ".strtab"]
            .iter()
            .map(|name| push_name(&mut shstr, name))
            .collect();
        if let Some(got) = got {
            names.push(push_name(&mut shstr, ".dynamic"));
            names.push(push_name(&mut shstr, got));
        }
        let mut strtab = vec![0u8];
        let mut symtab = vec![0u8; 24];
        for &(name, info, shndx, value, size) in symbols {
            symtab.extend_from_slice(&push_name(&mut strtab, name).to_le_bytes());
            symtab.push(info);
            symtab.push(0);
            symtab.extend_from_slice(&shndx.to_le_bytes());
            symtab.extend_from_slice(&value.to_le_bytes());
            symtab.extend_from_slice(&size.to_le_bytes());
        }
        let first_global = 1 + symbols.iter().take_while(|s| s.1 >> 4 == object::elf::STB_LOCAL).count();
        let shstr_at = BODY_AT + BODY + tables;
        let symtab_at = (shstr_at + shstr.len() as u64).next_multiple_of(8);
        let strtab_at = symtab_at + symtab.len() as u64;
        let sh_at = (strtab_at + strtab.len() as u64).next_multiple_of(8);

        let mut out = Vec::new();
        out.extend_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0]);
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&object::elf::ET_EXEC.to_le_bytes());
        out.extend_from_slice(&machine.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&BASE.to_le_bytes()); // e_entry
        out.extend_from_slice(&64u64.to_le_bytes()); // e_phoff
        out.extend_from_slice(&sh_at.to_le_bytes()); // e_shoff
        out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
        let (phnum, shnum) = if got.is_some() { (3u16, 9u16) } else { (1, 7) };
        for half in [64u16, 56, phnum, 64, shnum, 4] {
            // e_ehsize, e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx
            out.extend_from_slice(&half.to_le_bytes());
        }
        let mut segments = vec![(object::elf::PT_LOAD, object::elf::PF_R | object::elf::PF_W | object::elf::PF_X, BODY_AT, BASE, BODY)];
        if got.is_some() {
            let rw = object::elf::PF_R | object::elf::PF_W;
            segments.push((object::elf::PT_LOAD, rw, BODY_AT + BODY, TABLE, tables));
            segments.push((object::elf::PT_DYNAMIC, rw, BODY_AT + BODY, TABLE, 0x20));
        }
        for (kind, flags, offset, vaddr, size) in segments {
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            let align = if kind == object::elf::PT_LOAD { 0x1000 } else { 8 };
            for word in [offset, vaddr, vaddr, size, size, align] {
                // p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_align
                out.extend_from_slice(&word.to_le_bytes());
            }
        }
        out.resize(BODY_AT as usize, 0);
        out.resize((BODY_AT + BODY) as usize, 0);
        if got.is_some() {
            for word in [object::elf::DT_PLTGOT.unsigned_abs(), TABLE_PLTGOT, object::elf::DT_NULL.unsigned_abs(), 0] {
                out.extend_from_slice(&word.to_le_bytes());
            }
            out.resize((BODY_AT + BODY + tables) as usize, 0);
        }
        out.extend_from_slice(&shstr);
        out.resize(symtab_at as usize, 0);
        out.extend_from_slice(&symtab);
        out.extend_from_slice(&strtab);
        out.resize(sh_at as usize, 0);
        let alloc = u64::from(object::elf::SHF_ALLOC);
        let mut headers: Vec<(u32, u32, u64, u64, u64, u64, u32, u32, u64, u64)> = vec![
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
            (names[0], object::elf::SHT_PROGBITS, alloc | u64::from(object::elf::SHF_EXECINSTR), BASE, BODY_AT, 0x10, 0, 0, 16, 0),
            (names[1], object::elf::SHT_PROGBITS, alloc | u64::from(object::elf::SHF_WRITE), BASE + 0x10, BODY_AT + 0x10, 0x20, 0, 0, 8, 0),
            (
                names[2],
                object::elf::SHT_PROGBITS,
                alloc | u64::from(object::elf::SHF_WRITE | object::elf::SHF_TLS),
                BASE + 0x30,
                BODY_AT + 0x30,
                8,
                0,
                0,
                8,
                0,
            ),
            (names[3], object::elf::SHT_STRTAB, 0, 0, shstr_at, shstr.len() as u64, 0, 0, 1, 0),
            (names[4], object::elf::SHT_SYMTAB, 0, 0, symtab_at, symtab.len() as u64, 6, first_global as u32, 8, 24),
            (names[5], object::elf::SHT_STRTAB, 0, 0, strtab_at, strtab.len() as u64, 0, 0, 1, 0),
        ];
        if got.is_some() {
            let rw = alloc | u64::from(object::elf::SHF_WRITE);
            let table_at = BODY_AT + BODY;
            headers.push((names[6], object::elf::SHT_DYNAMIC, rw, TABLE, table_at, 0x20, 6, 0, 8, 16));
            headers.push((names[7], object::elf::SHT_PROGBITS, rw, TABLE_GOT, table_at + 0x20, 0x10, 0, 0, 8, 8));
        }
        for (name, kind, flags, addr, offset, size, link, info, align, entsize) in headers {
            out.extend_from_slice(&name.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            for word in [flags, addr, offset, size] {
                out.extend_from_slice(&word.to_le_bytes());
            }
            out.extend_from_slice(&link.to_le_bytes());
            out.extend_from_slice(&info.to_le_bytes());
            out.extend_from_slice(&align.to_le_bytes());
            out.extend_from_slice(&entsize.to_le_bytes());
        }
        out
    }

    /// The data markers of the image `marker_image` builds for `machine` and
    /// `symbols`, as `(address, table spelling, size, binding, later)`, with
    /// the image's installed data symbols and the names its data records list.
    #[allow(clippy::type_complexity)]
    fn markers_of(
        machine: u16,
        symbols: &[MarkerSym<'_>],
    ) -> (Vec<(u64, String, u64, Option<&'static str>, bool)>, Vec<(u64, String, u64)>, Vec<String>) {
        let bytes = marker_image(machine, symbols);
        let img = ObjectLoadImage::from_bytes("markers", &bytes).expect("load the image");
        let records = img.data_symbol_records().into_iter().map(|record| record.name).collect();
        (marker_rows(&img), img.data_symbols(), records)
    }

    /// `img`'s data markers, as `(address, table spelling, size, binding,
    /// later)`.
    fn marker_rows(img: &ObjectLoadImage) -> Vec<(u64, String, u64, Option<&'static str>, bool)> {
        img.data_marker_records()
            .into_iter()
            .map(|(record, later)| {
                assert_eq!(record.origin.source, NameSource::SymbolTable, "{record:?}");
                (record.addr, record.origin.raw_name(&record.name).to_owned(), record.size, record.binding, later)
            })
            .collect()
    }

    /// The data markers of [`marker_image_with`]'s image with a GOT section
    /// named `got`.
    fn table_markers_of(got: &str, symbols: &[MarkerSym<'_>]) -> Vec<(u64, String, u64, Option<&'static str>, bool)> {
        let bytes = marker_image_with(object::elf::EM_AARCH64, symbols, Some(got));
        let img = ObjectLoadImage::from_bytes("tables", &bytes).expect("load the image");
        marker_rows(&img)
    }

    /// (kuna) GNU ld writes `_DYNAMIC` and `_GLOBAL_OFFSET_TABLE_` as
    /// absolute data objects of no size on AArch64 (`gotimports_a64.so`,
    /// binutils 2.40). The file states both places: `_DYNAMIC` is the
    /// `PT_DYNAMIC` and `.dynamic` address 0x1ed0, and
    /// `_GLOBAL_OFFSET_TABLE_` is `.got`'s first byte, 0x1fc0. So both are
    /// data markers, as on x86-64, where ld writes them in those sections.
    #[test]
    fn an_aarch64_images_absolute_table_symbols_are_markers() {
        let path = format!("{}/tests/fixtures/gotimports_a64.so", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image");
        assert_eq!(
            marker_rows(&img),
            [
                (0x1ed0, "_DYNAMIC".to_owned(), 0, Some("local"), false),
                (0x1fc0, "_GLOBAL_OFFSET_TABLE_".to_owned(), 0, Some("local"), false),
            ]
        );
    }

    /// (kuna) An absolute `_DYNAMIC` is a marker only at a dynamic table's
    /// address, and an absolute `_GLOBAL_OFFSET_TABLE_` only inside `.got`
    /// or `.got.plt`: the first image places both. In the second, `_DYNAMIC`
    /// inside the table but not at it, `_GLOBAL_OFFSET_TABLE_` in `.data`, and
    /// an absolute constant that equals the GOT's address (`__got_start`)
    /// are none, mapped as each is.
    #[test]
    fn an_absolute_table_symbol_elsewhere_is_no_marker() {
        use object::elf::{SHN_ABS, STB_GLOBAL, STB_LOCAL, STT_NOTYPE, STT_OBJECT};
        let placed = table_markers_of(
            ".got",
            &[
                ("_DYNAMIC", st_info(STB_LOCAL, STT_OBJECT), SHN_ABS, TABLE, 0),
                ("_GLOBAL_OFFSET_TABLE_", st_info(STB_LOCAL, STT_OBJECT), SHN_ABS, TABLE_GOT, 0),
            ],
        );
        assert_eq!(
            placed,
            [
                (TABLE, "_DYNAMIC".to_owned(), 0, Some("local"), false),
                (TABLE_GOT, "_GLOBAL_OFFSET_TABLE_".to_owned(), 0, Some("local"), false),
            ]
        );
        let elsewhere = table_markers_of(
            ".got",
            &[
                ("_DYNAMIC", st_info(STB_LOCAL, STT_OBJECT), SHN_ABS, TABLE + 0x10, 0),
                ("_GLOBAL_OFFSET_TABLE_", st_info(STB_LOCAL, STT_OBJECT), SHN_ABS, 0x40_0118, 0),
                ("__got_start", st_info(STB_GLOBAL, STT_NOTYPE), SHN_ABS, TABLE_GOT, 0),
            ],
        );
        assert!(elsewhere.is_empty(), "{elsewhere:?}");
    }

    /// (kuna) An older GNU ld (`fauxware`, GCC 4.6.3) writes `_edata` and
    /// `__bss_start` as absolute symbols of no type. The headers state both
    /// places, 0x601050: the writable segment's file bytes end there
    /// (0x600e28 + 0x228), and `.bss` starts there. So both are data markers,
    /// as in a current build, each a later name of `completed.6531`, the byte
    /// there, and `_end`, past the segment, is none.
    #[test]
    fn an_old_linkers_absolute_section_markers_are_markers() {
        let path = format!("{}/tests/fixtures/fauxware", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).expect("fixture");
        let img = ObjectLoadImage::from_bytes(&path, &bytes).expect("load the image");
        let rows = marker_rows(&img);
        let at_end: Vec<_> = rows.iter().filter(|row| row.0 >= 0x60_1050).cloned().collect();
        assert_eq!(
            at_end,
            [
                (0x60_1050, "_edata".to_owned(), 0, Some("global"), true),
                (0x60_1050, "__bss_start".to_owned(), 0, Some("global"), true),
            ],
            "{rows:x?}"
        );
    }

    /// (kuna) An absolute `_edata` or `__bss_start` at a mapped address that
    /// neither a writable segment's file bytes end at nor a zeroed section
    /// starts at is a number, not a place: no marker. Here each names
    /// `.data`'s second word, and `_edata` the end of the first segment's
    /// bytes, which no segment maps.
    #[test]
    fn an_absolute_section_marker_elsewhere_is_no_marker() {
        use object::elf::{EM_X86_64, SHN_ABS, STB_GLOBAL, STT_NOTYPE};
        let global = st_info(STB_GLOBAL, STT_NOTYPE);
        let (markers, _, _) = markers_of(
            EM_X86_64,
            &[
                ("_edata", global, SHN_ABS, 0x40_0118, 0),
                ("__bss_start", global, SHN_ABS, 0x40_0118, 0),
                ("_edata", global, SHN_ABS, 0x40_0138, 0),
            ],
        );
        assert!(markers.is_empty(), "{markers:x?}");
    }

    /// (kuna) A file has one dynamic table, which its `PT_DYNAMIC` and its
    /// `SHT_DYNAMIC` header both name. Where the section names another, only
    /// the segment's `DT_PLTGOT` places `_GLOBAL_OFFSET_TABLE_`: reading each
    /// header's table would let a small file of many headers over one long
    /// table use memory without bound.
    #[test]
    fn only_the_first_dynamic_table_states_the_got() {
        use object::elf::{EM_AARCH64, SHN_ABS, STB_LOCAL, STT_OBJECT};
        let local = st_info(STB_LOCAL, STT_OBJECT);
        let symbols = [
            ("_GLOBAL_OFFSET_TABLE_", local, SHN_ABS, TABLE_PLTGOT, 0),
            ("_GLOBAL_OFFSET_TABLE_", local, SHN_ABS, TABLE_GOT, 0),
        ];
        let mut bytes = marker_image_with(EM_AARCH64, &symbols, Some("gotdata"));
        // A second table past the image's end, whose `DT_PLTGOT` is the GOT
        // section's first byte, named by section 7's `sh_offset`.
        let second = bytes.len().next_multiple_of(8);
        bytes.resize(second, 0);
        for word in [object::elf::DT_PLTGOT.unsigned_abs(), TABLE_GOT, object::elf::DT_NULL.unsigned_abs(), 0] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        let sections = u64::from_le_bytes(bytes[0x28..0x30].try_into().unwrap()) as usize;
        let offset = sections + 7 * 64 + 0x18;
        bytes[offset..offset + 8].copy_from_slice(&(second as u64).to_le_bytes());
        let img = ObjectLoadImage::from_bytes("two tables", &bytes).expect("load the image");
        assert_eq!(
            marker_rows(&img),
            [(TABLE_PLTGOT, "_GLOBAL_OFFSET_TABLE_".to_owned(), 0, Some("local"), false)]
        );
    }

    /// (kuna) Address ranges joined for a lookup hold exactly the addresses
    /// their ranges do: overlapping, nested, touching, apart and empty ones,
    /// and one that runs to the end of the address space.
    #[test]
    fn joined_ranges_hold_the_addresses_their_ranges_do() {
        let ranges = vec![(0x40, 0x10), (0x10, 0x20), (0x18, 4), (0x28, 0x10), (0x50, 8), (0x70, 0), (u64::MAX - 1, 9)];
        let spans = Spans::new(ranges.clone());
        for addr in (0..0x90).chain([u64::MAX - 2, u64::MAX - 1, u64::MAX]) {
            let held = ranges.iter().any(|&(start, size)| addr >= start && addr - start < size);
            assert_eq!(spans.contains(addr), held, "{addr:#x}");
        }
        assert!(!Spans::default().contains(0));
    }

    /// (kuna) Where no section is named `.got` or `.got.plt`, `DT_PLTGOT`
    /// alone places an absolute `_GLOBAL_OFFSET_TABLE_`, and only at its value.
    #[test]
    fn dt_pltgot_places_an_absolute_global_offset_table() {
        use object::elf::{SHN_ABS, STB_LOCAL, STT_OBJECT};
        let at = |value: u64| {
            table_markers_of("gotdata", &[("_GLOBAL_OFFSET_TABLE_", st_info(STB_LOCAL, STT_OBJECT), SHN_ABS, value, 0)])
        };
        assert_eq!(at(TABLE_PLTGOT), [(TABLE_PLTGOT, "_GLOBAL_OFFSET_TABLE_".to_owned(), 0, Some("local"), false)]);
        assert!(at(TABLE_GOT).is_empty(), "the section's first byte is no GOT's here");
    }

    /// (kuna) A data object of no size in a data section (`__dso_handle`)
    /// is a data marker: its record states no size and its binding, and the
    /// loader installs it nowhere, as it installs a sized object
    /// (`collect_data_sym`).
    #[test]
    fn a_data_object_of_no_size_is_a_marker_the_loader_does_not_install() {
        use object::elf::{EM_X86_64, STB_GLOBAL, STB_LOCAL, STT_OBJECT};
        let (markers, installed, records) = markers_of(
            EM_X86_64,
            &[
                ("__dso_handle", st_info(STB_LOCAL, STT_OBJECT), 2, 0x40_0118, 0),
                ("counter", st_info(STB_GLOBAL, STT_OBJECT), 2, 0x40_0110, 4),
            ],
        );
        assert_eq!(markers, [(0x40_0118, "__dso_handle".to_owned(), 0, Some("local"), false)]);
        assert_eq!(installed, [(0x40_0110, "counter".to_owned(), 4)]);
        assert_eq!(records, ["counter"], "the data symbol records list only what the loader installs");
    }

    /// (kuna) A symbol of no type in a data section at a mapped address is a
    /// data marker (`_DYNAMIC`, `data_start`), with the size its table states,
    /// and a later one at an address an earlier marker names is marked
    /// (`__data_start`). A symbol of no type in code, in a thread-local
    /// section, past the load segment (`_end`), absolute or undefined is none,
    /// nor is a thread-local, section or file symbol.
    #[test]
    fn a_symbol_of_no_type_in_a_data_section_is_a_marker() {
        use object::elf::{
            EM_X86_64, SHN_ABS, SHN_UNDEF, STB_GLOBAL, STB_LOCAL, STB_WEAK, STT_FILE, STT_NOTYPE, STT_SECTION,
            STT_TLS,
        };
        let (markers, installed, records) = markers_of(
            EM_X86_64,
            &[
                ("marker.c", st_info(STB_LOCAL, STT_FILE), SHN_ABS, 0, 0),
                ("data_section", st_info(STB_LOCAL, STT_SECTION), 2, 0x40_0110, 0),
                ("_DYNAMIC", st_info(STB_LOCAL, STT_NOTYPE), 2, 0x40_0120, 0),
                ("data_start", st_info(STB_WEAK, STT_NOTYPE), 2, 0x40_0128, 0),
                ("__data_start", st_info(STB_GLOBAL, STT_NOTYPE), 2, 0x40_0128, 0),
                ("sized_label", st_info(STB_GLOBAL, STT_NOTYPE), 2, 0x40_012c, 4),
                ("in_code", st_info(STB_GLOBAL, STT_NOTYPE), 1, 0x40_0104, 0),
                ("tls_object", st_info(STB_GLOBAL, STT_TLS), 3, 0, 8),
                ("in_tdata", st_info(STB_GLOBAL, STT_NOTYPE), 3, 0x40_0130, 0),
                ("absolute", st_info(STB_GLOBAL, STT_NOTYPE), SHN_ABS, 0x40_0118, 0),
                ("undefined", st_info(STB_GLOBAL, STT_NOTYPE), SHN_UNDEF, 0, 0),
                ("_end", st_info(STB_GLOBAL, STT_NOTYPE), 2, 0x40_0138, 0),
            ],
        );
        assert_eq!(
            markers,
            [
                (0x40_0120, "_DYNAMIC".to_owned(), 0, Some("local"), false),
                (0x40_0128, "data_start".to_owned(), 0, Some("weak"), false),
                (0x40_0128, "__data_start".to_owned(), 0, Some("global"), true),
                (0x40_012c, "sized_label".to_owned(), 4, Some("global"), false),
            ]
        );
        assert!(installed.is_empty(), "{installed:?}");
        assert!(records.is_empty(), "{records:?}");
    }

    /// (kuna) A mapping symbol of AArch64 or 32-bit ARM marks a run as code
    /// or data and names nothing, so it is no data marker (`$d`, `$d.1`,
    /// `$x`), where a symbol that only opens with `$` is one.
    #[test]
    fn a_mapping_symbol_is_no_marker() {
        use object::elf::{EM_AARCH64, STB_GLOBAL, STB_LOCAL, STT_NOTYPE};
        let (markers, _, _) = markers_of(
            EM_AARCH64,
            &[
                ("$d", st_info(STB_LOCAL, STT_NOTYPE), 2, 0x40_0110, 0),
                ("$d.1", st_info(STB_LOCAL, STT_NOTYPE), 2, 0x40_0118, 0),
                ("$x", st_info(STB_LOCAL, STT_NOTYPE), 2, 0x40_0120, 0),
                ("$data", st_info(STB_GLOBAL, STT_NOTYPE), 2, 0x40_0128, 0),
            ],
        );
        assert_eq!(markers, [(0x40_0128, "$data".to_owned(), 0, Some("global"), false)]);
    }

    /// (kuna) `_end` on the first byte of another object, here before it in
    /// the table: the object keeps its address as the installed data symbol,
    /// and the marker is marked, so it names the address only in the
    /// records. A marker no other symbol shares (`_edata`) is not.
    #[test]
    fn end_on_another_objects_first_byte_is_a_later_marker() {
        use object::elf::{EM_X86_64, STB_GLOBAL, STT_NOTYPE, STT_OBJECT};
        let (markers, installed, records) = markers_of(
            EM_X86_64,
            &[
                ("_end", st_info(STB_GLOBAL, STT_NOTYPE), 2, 0x40_0120, 0),
                ("buffer", st_info(STB_GLOBAL, STT_OBJECT), 2, 0x40_0120, 8),
                ("_edata", st_info(STB_GLOBAL, STT_NOTYPE), 2, 0x40_0128, 0),
            ],
        );
        assert_eq!(installed, [(0x40_0120, "buffer".to_owned(), 8)]);
        assert_eq!(records, ["buffer"]);
        assert_eq!(
            markers,
            [
                (0x40_0120, "_end".to_owned(), 0, Some("global"), true),
                (0x40_0128, "_edata".to_owned(), 0, Some("global"), false),
            ]
        );
    }

    #[test]
    fn cpp_mangled_symbol_is_demangled_name_only() {
        // The kuna `GnuDemanglerAnalyzer` analog (`demangle`): a defined C++
        // method `_ZN3foo3Bar3bazEi` must surface in the funcsym stream as the
        // demangled NAME-ONLY form `foo::Bar::baz` — not the raw mangled symbol,
        // and not the full c++filt signature `foo::Bar::baz(int)` (the trailing
        // `(int)` would corrupt kuna's `::` scope splitter).
        let syms = fixture_funcsyms("cpp_mangled_x86_64");
        assert!(
            syms.values().any(|n| n == "foo::Bar::baz"),
            "demangled name-only `foo::Bar::baz` expected; got {syms:?}"
        );
        // The raw mangled symbol must NOT survive into the stream...
        assert!(
            !syms.values().any(|n| n.starts_with("_ZN3foo3Bar3baz")),
            "raw mangled symbol must be demangled"
        );
        // ...and no signature tail leaked through the name-only reduction.
        assert!(
            !syms.values().any(|n| n.contains('(') || n.contains('<')),
            "no signature / template leakage in funcsym names"
        );
        // `main` is a plain C-ABI name: not mangled, passes through unchanged.
        assert!(syms.values().any(|n| n == "main"), "main passes through");
    }

    #[test]
    fn msvc_mangled_coff_symbols_are_demangled_name_only() {
        // Multi-format loader PR-9: the loader's `demangle_funcsym_name` now feeds
        // the MSVC arm, so a `?`-prefixed `cl.exe` symbol from a COFF object
        // surfaces in the funcsym stream as the demangled NAME-ONLY form — not the
        // raw `?foo@Bar@@QEAAHH@Z`, and not the full `Bar::foo(int)` signature.
        // (`msvc_mangled.obj`: clang `-target x86_64-pc-windows-msvc`; cl.exe is
        // unavailable on Linux but the windows-msvc target emits real MSVC
        // mangling — see tests/fixtures/msvc_mangled.cpp.)
        let syms = fixture_funcsyms("msvc_mangled.obj");
        assert!(
            syms.values().any(|n| n == "Bar::foo"),
            "demangled name-only `Bar::foo` (from ?foo@Bar@@QEAAHH@Z) expected; got {syms:?}"
        );
        assert!(
            syms.values().any(|n| n == "ns::g"),
            "demangled name-only `ns::g` (from ?g@ns@@YAHHH@Z) expected; got {syms:?}"
        );
        assert!(
            syms.values().any(|n| n == "freefunc"),
            "demangled name-only `freefunc` (from ?freefunc@@YAHH@Z) expected; got {syms:?}"
        );
        // No raw `?`-mangled symbol survives, and no signature/template tail leaks
        // through the name-only reduction (it would corrupt the `::` scope splitter).
        assert!(
            !syms.values().any(|n| n.starts_with('?')),
            "raw MSVC-mangled symbol must be demangled, not passed through: {syms:?}"
        );
        assert!(
            !syms.values().any(|n| n.contains('(') || n.contains('@')),
            "no signature / raw-`@` leakage in funcsym names: {syms:?}"
        );
    }

    /// §2.2 fallback composition: a PE id (`...:windows`) pairs with the
    /// default-model fallback (`...:gcc`/`...:default`), and a Mach-O x86-64 id
    /// (`...:gcc`, already the arch default) pairs with `None` (primary == the
    /// default, so no fallback is needed).
    #[test]
    fn format_language_ids_pair_with_default_model_fallback() {
        let pe = pe_language_ids();
        // x86-64 PE: primary windows, fallback gcc.
        let x64 = pe
            .iter()
            .find(|(p, _)| p == "x86:LE:64:default:windows")
            .expect("PE x86-64 windows id present");
        assert_eq!(
            x64.1.as_deref(),
            Some("x86:LE:64:default:gcc"),
            "PE windows must fall back to the gcc default model"
        );

        let macho = macho_language_ids();
        // x86-64 Mach-O: primary gcc IS the default → no fallback.
        let mx64 = macho
            .iter()
            .find(|(p, _)| p == "x86:LE:64:default:gcc")
            .expect("Mach-O x86-64 gcc id present");
        assert_eq!(
            mx64.1, None,
            "Mach-O x86-64 gcc is already the default model — no fallback"
        );
    }
}

/// The dynamic-loading entry points: an executable that imports one can load a
/// module this analysis never sees.
const LOADER_ENTRIES: &[&[u8]] = &[
    b"dlopen", b"dlmopen", b"__libc_dlopen_mode", b"android_dlopen_ext",
    b"LoadLibraryA", b"LoadLibraryW", b"LoadLibraryExA", b"LoadLibraryExW", b"LdrLoadDll",
    b"NSAddImage",
];

/// The sonames an executable may need without opening its world, compared whole: an
/// entry is accepted only when it equals one of these exactly. A name that merely starts
/// with one (`libc.so.example`) is another library.
const SYSTEM_SONAMES: &[&str] = &[
    "libc.so.6", "libm.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1", "libutil.so.1",
    "libresolv.so.2", "libgcc_s.so.1", "libstdc++.so.6", "libc++.so.1", "libc++abi.so.1",
    "libc.musl-x86_64.so.1", "libc.musl-aarch64.so.1", "libc.musl-armhf.so.1", "libc.musl-i386.so.1",
    "ld-linux.so.2", "ld-linux-x86-64.so.2", "ld-linux-aarch64.so.1", "ld-linux-armhf.so.3",
    "ld-linux-riscv64-lp64d.so.1", "ld-musl-x86_64.so.1", "ld-musl-aarch64.so.1", "ld-musl-armhf.so.1",
    "ld-musl-i386.so.1",
];

/// What an ELF's `PT_DYNAMIC` program header holds.
enum DynamicSegment {
    /// No `PT_DYNAMIC` header.
    Absent,
    /// A `PT_DYNAMIC` header whose entries cannot be read, or more than one.
    Unreadable,
    /// The `(d_tag, d_val)` entries.
    Present(Vec<(i64, u64)>),
}

/// What an ELF's program headers say, read without its section headers.
struct ElfHeaders {
    interp: bool,
    dynamic: DynamicSegment,
    /// The `PT_NOTE`, `PT_INTERP`, `PT_GNU_EH_FRAME` and `PT_GNU_PROPERTY` ranges, `(vaddr, size)`.
    segments: Vec<(u64, u64)>,
    /// The `PT_LOAD` mappings `(vaddr, file offset, file size)`.
    loads: Vec<(u64, u64, u64)>,
    /// The `DT_NEEDED` names, `None` for one that cannot be read.
    needed: Vec<Option<String>>,
    /// The dynamic section's own tables `(vaddr, size)`: string and symbol tables and the
    /// relocation tables, whose words name addresses of the image.
    tables: Vec<(u64, u64)>,
}

fn elf_headers(file: &object::File) -> Option<ElfHeaders> {
    match file {
        object::File::Elf32(elf) => Some(elf_headers_of(elf, 16)),
        object::File::Elf64(elf) => Some(elf_headers_of(elf, 24)),
        _ => None,
    }
}

fn elf_headers_of<'data, Elf, R>(elf: &object::read::elf::ElfFile<'data, Elf, R>, sym_entry: u64) -> ElfHeaders
where
    Elf: object::read::elf::FileHeader,
    R: object::ReadRef<'data>,
{
    use object::elf::{PT_DYNAMIC, PT_GNU_EH_FRAME, PT_GNU_PROPERTY, PT_INTERP, PT_LOAD, PT_NOTE};
    use object::read::elf::{Dyn, ProgramHeader};
    use object::Object;
    let endian = elf.endian();
    let mut out = ElfHeaders {
        interp: false,
        dynamic: DynamicSegment::Absent,
        segments: Vec::new(),
        loads: Vec::new(),
        needed: Vec::new(),
        tables: Vec::new(),
    };
    let mut dynamics = 0;
    for ph in elf.elf_program_headers() {
        let (vaddr, filesz, memsz): (u64, u64, u64) = (
            ph.p_vaddr(endian).into(),
            ph.p_filesz(endian).into(),
            ph.p_memsz(endian).into(),
        );
        match ph.p_type(endian) {
            PT_INTERP => {
                out.interp = true;
                out.segments.push((vaddr, memsz));
            }
            PT_NOTE | PT_GNU_EH_FRAME | PT_GNU_PROPERTY => out.segments.push((vaddr, memsz)),
            PT_LOAD => out.loads.push((vaddr, ph.p_offset(endian).into(), filesz)),
            PT_DYNAMIC => {
                dynamics += 1;
                out.segments.push((vaddr, memsz));
                if dynamics == 1 {
                    out.dynamic = match ph.dynamic(endian, elf.data()) {
                        Ok(Some(entries)) => {
                            DynamicSegment::Present(entries.iter().map(|d| (d.tag(endian), d.val(endian))).collect())
                        }
                        _ => DynamicSegment::Unreadable,
                    };
                }
            }
            _ => {}
        }
    }
    if dynamics > 1 {
        out.dynamic = DynamicSegment::Unreadable;
    }
    let DynamicSegment::Present(entries) = &out.dynamic else { return out };
    let tag = |t: i64| entries.iter().find(|&&(k, _)| k == t).map(|&(_, v)| v);
    let strtab = tag(object::elf::DT_STRTAB).zip(tag(object::elf::DT_STRSZ));
    let table = strtab.and_then(|(addr, size)| {
        let (va, off, fsz) = *out.loads.iter().find(|&&(va, _, fsz)| addr >= va && addr - va < fsz)?;
        let start = off.checked_add(addr - va)?;
        let size = size.min(fsz - (addr - va));
        elf.data().read_bytes_at(start, size).ok()
    });
    out.needed = entries
        .iter()
        .filter(|&&(k, _)| k == i64::from(object::elf::DT_NEEDED))
        .map(|&(_, idx)| {
            let bytes = table?.get(usize::try_from(idx).ok()?..)?;
            let end = bytes.iter().position(|&b| b == 0)?;
            std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned)
        })
        .collect();
    use object::elf::*;
    for (addr, size) in [
        (DT_STRTAB, DT_STRSZ),
        (DT_RELA, DT_RELASZ),
        (DT_REL, DT_RELSZ),
        (DT_JMPREL, DT_PLTRELSZ),
        (DT_RELR, DT_RELRSZ),
    ] {
        if let (Some(a), Some(n)) = (tag(addr), tag(size)) {
            out.tables.push((a, n));
        }
    }
    if let Some(a) = tag(DT_SYMTAB) {
        let entry = tag(DT_SYMENT).filter(|&n| n != 0).unwrap_or(sym_entry);
        let count = elf.dynamic_symbols().count() as u64 + 1;
        out.tables.push((a, count.saturating_mul(entry)));
    }
    out
}

/// (kuna `passthrough`) The ranges `(vaddr, size)` of an ELF's metadata, which the
/// program's data words are read around: the segments that hold no program data and the
/// dynamic section's own tables, all named by the program headers and the dynamic
/// section. A section's name never excludes a range.
fn metadata_ranges(headers: &ElfHeaders) -> Vec<(u64, u64)> {
    headers.segments.iter().chain(headers.tables.iter()).copied().filter(|&(_, n)| n != 0).collect()
}

/// (kuna `passthrough`) What the loader's checks say about an ELF's modules, read from
/// the program headers and the symbol tables. `Closed` when the image is static (no
/// `PT_INTERP` and no `PT_DYNAMIC`), or when each of its `DT_NEEDED` entries is exactly
/// one of [`SYSTEM_SONAMES`] and its symbol tables name no dynamic-loading entry point;
/// else `Open` with the reason. A `PT_DYNAMIC` that cannot be read is `Open`. This does not
/// show that a listed library never loads another module, and `LD_PRELOAD`-style
/// interposition by the environment is outside any static analysis.
fn proven_closed_world(file: &object::File) -> kuna_sleigh::loadimage::ClosedWorld {
    use kuna_sleigh::loadimage::ClosedWorld::{Closed, Open};
    use object::{Object, ObjectSymbol};
    if file.format() != object::BinaryFormat::Elf
        || !matches!(file.kind(), object::ObjectKind::Executable | object::ObjectKind::Dynamic)
    {
        return Open("only an ELF executable is checked: the soname list is an ELF one".into());
    }
    let loads = |name: &[u8]| {
        let bare = name.split(|&b| b == b'@').next().unwrap_or(name);
        LOADER_ENTRIES.contains(&bare)
    };
    if let Some(name) = file
        .dynamic_symbols()
        .chain(file.symbols())
        .filter_map(|s| s.name_bytes().ok())
        .find(|n| loads(n))
    {
        return Open(format!("it names the dynamic-loading entry point {}", String::from_utf8_lossy(name)));
    }
    let Some(headers) = elf_headers(file) else { return Open("its program headers cannot be read".into()) };
    match &headers.dynamic {
        DynamicSegment::Unreadable => Open("its PT_DYNAMIC cannot be read".into()),
        DynamicSegment::Absent if headers.interp => Open("it has a PT_INTERP and no PT_DYNAMIC".into()),
        DynamicSegment::Absent => Closed("static: no PT_INTERP and no PT_DYNAMIC; no dynamic-loading entry point in its symbol tables".into()),
        DynamicSegment::Present(_) => {
            if headers.needed.is_empty() && headers.interp {
                return Open("it has a PT_INTERP and no DT_NEEDED entry".into());
            }
            let mut names = Vec::new();
            for name in &headers.needed {
                match name.as_deref() {
                    Some(n) if SYSTEM_SONAMES.contains(&n) => names.push(n),
                    Some(n) => return Open(format!("it needs {n}, which is not a known system soname")),
                    None => return Open("a DT_NEEDED name cannot be read".into()),
                }
            }
            Closed(format!(
                "no dynamic-loading entry point in its symbol tables; every DT_NEEDED entry is a known system soname: {}",
                names.join(", ")
            ))
        }
    }
}

/// (kuna `passthrough`) The words an absolute relocation with a zero addend fills with an
/// undefined, non-weak dynamic symbol (`R_X86_64_64 free`): the value the loader stores
/// is that import's address exactly.
fn import_words(file: &object::File) -> std::collections::BTreeMap<u64, String> {
    use object::{Object, ObjectSymbol, ObjectSymbolTable, RelocationKind, RelocationTarget};
    let mut out = std::collections::BTreeMap::new();
    let Some(symbols) = file.dynamic_symbol_table() else { return out };
    let width = if file.is_64() { 64 } else { 32 };
    for (offset, reloc) in file.dynamic_relocations().into_iter().flatten() {
        let RelocationTarget::Symbol(idx) = reloc.target() else { continue };
        if reloc.kind() != RelocationKind::Absolute
            || reloc.size() != width
            || reloc.has_implicit_addend()
            || reloc.addend() != 0
        {
            continue;
        }
        if let Ok(sym) = symbols.symbol_by_index(idx) {
            if sym.is_undefined() && !sym.is_weak() {
                if let Ok(name) = sym.name() {
                    out.insert(offset, name.to_string());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod passthrough_tests {
    use super::*;
    use kuna_sleigh::loadimage::{ClosedWorld, FixupCoverage};

    const BASE: u64 = 0x400000;

    /// A hand-built x86-64 `ET_EXEC` with no section headers: a `PT_INTERP` when
    /// `interp`, and a `PT_DYNAMIC` (`dynamic`) whose `DT_NEEDED` entries are `needed`,
    /// with `extra` dynamic entries; `unreadable` points the `PT_DYNAMIC` outside the file.
    fn elf(interp: bool, dynamic: bool, unreadable: bool, needed: &[&str], extra: &[(i64, u64)]) -> Vec<u8> {
        let phnum = 1 + usize::from(interp) + usize::from(dynamic);
        let mut body: Vec<u8> = Vec::new();
        let body_at = 64 + 56 * phnum as u64;
        let interp_at = body_at;
        body.extend_from_slice(b"/lib/ld.so\0");
        let strtab_at = body_at + body.len() as u64;
        let mut strtab = vec![0u8];
        let mut idx = Vec::new();
        for n in needed {
            idx.push(strtab.len() as u64);
            strtab.extend_from_slice(n.as_bytes());
            strtab.push(0);
        }
        body.extend_from_slice(&strtab);
        while body.len() % 8 != 0 {
            body.push(0);
        }
        let dynamic_at = body_at + body.len() as u64;
        let mut entries: Vec<(i64, u64)> = idx.iter().map(|&i| (1, i)).collect();
        entries.push((5, BASE + strtab_at));
        entries.push((10, strtab.len() as u64));
        entries.extend_from_slice(extra);
        entries.push((0, 0));
        for (t, v) in &entries {
            body.extend_from_slice(&t.to_le_bytes());
            body.extend_from_slice(&v.to_le_bytes());
        }
        let total = body_at + body.len() as u64;
        let mut out = Vec::new();
        out.extend_from_slice(b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&62u16.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&BASE.to_le_bytes());
        out.extend_from_slice(&64u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&64u16.to_le_bytes());
        out.extend_from_slice(&56u16.to_le_bytes());
        out.extend_from_slice(&(phnum as u16).to_le_bytes());
        out.extend_from_slice(&64u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        let ph = |out: &mut Vec<u8>, kind: u32, offset: u64, size: u64| {
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&7u32.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&(BASE + offset).to_le_bytes());
            out.extend_from_slice(&(BASE + offset).to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&8u64.to_le_bytes());
        };
        if interp {
            ph(&mut out, object::elf::PT_INTERP, interp_at, 11);
        }
        ph(&mut out, object::elf::PT_LOAD, 0, total);
        if dynamic {
            let at = if unreadable { total + 0x10000 } else { dynamic_at };
            ph(&mut out, object::elf::PT_DYNAMIC, at, 16 * entries.len() as u64);
        }
        out.extend_from_slice(&body);
        out
    }

    fn world(bytes: &[u8]) -> ClosedWorld {
        proven_closed_world(&object::File::parse(bytes).expect("parse"))
    }

    fn is_closed(w: &ClosedWorld) -> bool {
        matches!(w, ClosedWorld::Closed(_))
    }

    #[test]
    fn an_image_needing_only_exact_system_sonames_is_closed() {
        let bytes = elf(true, true, false, &["libc.so.6", "libm.so.6", "ld-linux-x86-64.so.2"], &[]);
        let w = world(&bytes);
        assert!(is_closed(&w), "{w:?}");
    }

    #[test]
    fn a_soname_that_only_starts_like_a_system_one_opens_the_world() {
        for extra in ["libc.so.example", "libm.so.plugin", "libc.so.6.evil", "libc-corpus-hooks.so"] {
            let bytes = elf(true, true, false, &["libc.so.6", extra], &[]);
            match world(&bytes) {
                ClosedWorld::Open(why) => assert!(why.contains(extra), "{why}"),
                w => panic!("{extra} must open the world, got {w:?}"),
            }
        }
    }

    #[test]
    fn a_static_image_is_decided_from_its_program_headers() {
        assert!(is_closed(&world(&elf(false, false, false, &[], &[]))), "no PT_INTERP, no PT_DYNAMIC");
        assert!(!is_closed(&world(&elf(true, false, false, &[], &[]))), "an interpreter without PT_DYNAMIC");
        assert!(!is_closed(&world(&elf(false, true, true, &[], &[]))), "an unreadable PT_DYNAMIC is not absent");
        assert!(!is_closed(&world(&elf(true, true, false, &[], &[]))), "an interpreter and no DT_NEEDED");
    }

    #[test]
    fn metadata_ranges_come_from_the_headers_and_the_dynamic_tables() {
        let bytes = elf(true, true, false, &["libc.so.6"], &[(7, 0x403000), (8, 0x30)]);
        let file = object::File::parse(&bytes[..]).expect("parse");
        let headers = elf_headers(&file).expect("ELF");
        let ranges = metadata_ranges(&headers);
        assert!(ranges.iter().any(|&(a, n)| a == BASE + 64 + 56 * 3 && n == 11), "{ranges:x?}");
        assert!(ranges.iter().any(|&(a, _)| a == headers.tables[0].0), "the string table: {ranges:x?}");
        assert!(ranges.contains(&(0x403000, 0x30)), "the DT_RELA table: {ranges:x?}");
        assert!(!ranges.iter().any(|&(a, _)| a == 0x405000), "an address no header names is data");
    }

    #[test]
    fn coverage_is_complete_for_a_static_image_and_not_for_an_unread_table() {
        let stat = elf(false, false, false, &[], &[]);
        let file = object::File::parse(&stat[..]).expect("parse");
        assert_eq!(fixup_coverage_of(&file, &stat, &HashSet::new()), FixupCoverage::Complete(Default::default()));
        // A DT_RELA table that no section covers.
        let cut = elf(true, true, false, &["libc.so.6"], &[(7, BASE + 0x100), (8, 24), (9, 24)]);
        let file = object::File::parse(&cut[..]).expect("parse");
        let coverage = fixup_coverage_of(&file, &cut, &HashSet::new());
        assert!(!matches!(coverage, FixupCoverage::Complete(_)), "{coverage:?}");
    }
}
