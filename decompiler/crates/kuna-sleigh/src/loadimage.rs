//! Byte access and metadata interfaces for loaded executable images.
//!
//! [`LoadImage`] provides reads, symbol/section iteration and address relocation.
//! Architecture and symbol names are byte strings. Iteration takes `&self`, so
//! loaders keep their cursors through interior mutability. Read requests above
//! `i32::MAX` bytes are unsupported, matching the upstream byte-count limit.
//!
//! [`ImageBytes`] exposes mapped bytes for readers with independent windows.
//! [`RawLoadImage`] reads files, reporting seek/read failures as
//! `KunaError::Lowlevel` and unavailable image bytes as `KunaError::DataUnavail`.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::rc::Rc;
use std::sync::Arc;

use kuna_base::address::{Address, RangeList};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;
use kuna_base::types::Wrap;

/// A function symbol's loaded address and byte-string name.
#[derive(Debug, Clone, Default)]
pub struct LoadImageFunc {
    /// Start of function
    pub address: Address,
    /// Name of function (byte string; symbol names arrive over marshal/XML)
    pub name: Vec<u8>,
}

/// Boolean properties a section might have (C++ anonymous `enum` inside
/// `LoadImageSection`).
pub mod section_flags {
    /// Not allocated in memory (debug info)
    pub const UNALLOC: u32 = 1;
    /// uninitialized section
    pub const NOLOAD: u32 = 2;
    /// code only
    pub const CODE: u32 = 4;
    /// data only
    pub const DATA: u32 = 8;
    /// read only section
    pub const READONLY: u32 = 16;
}

/// A loaded section's address, size and properties.
#[derive(Debug, Clone, Default)]
pub struct LoadImageSection {
    /// Starting address of section
    pub address: Address,
    /// Number of bytes in section
    pub size: u64,
    /// Properties of the section ([`section_flags`])
    pub flags: u32,
}

/// (kuna) The number of bytes a [`LoadImage`] read window stages at a time (the
/// C++ `LoadImageBfd::BUFSIZE`).
pub const IMAGE_WINDOW_BYTES: usize = 512;

/// \brief (kuna) The mapped bytes of a load image, readable from any thread.
///
/// A [`LoadImage`] is a single-threaded object: it owns an `Rc<AddrSpace>` and a
/// moving read window behind `RefCell`s. The *bytes* underneath it are neither,
/// so this is the half that can be shared -- one owner of the segment data, N
/// readers, each with its own window and its own space handle
/// ([`crate::kuna_sharedbytes::SharedBytesImage`]).
///
/// The read semantics are `ObjectLoadImage`'s exactly, and deliberately so: a
/// span that runs off the end of a mapped segment is zero-filled, and the ONLY
/// failure reported is a span whose FIRST byte no segment maps.
pub trait ImageBytes: Send + Sync + std::fmt::Debug {
    /// Fill `dst` with the mapped bytes starting at address `start`,
    /// zero-filling any part of the span no segment maps.
    ///
    /// Returns the number of bytes it could not fill: `0` on success, and
    /// `dst.len()` when the very first byte is unmapped.
    fn fill_span(&self, dst: &mut [u8], start: u64) -> usize;

    /// Is every address in `[lo, hi)` mapped by some segment?
    ///
    /// The precondition a reader needs before it may treat [`Self::fill_span`]
    /// as history-free: a fill that starts on a mapped byte never reports a
    /// failure, so with this true of every address a walk visits, the staging
    /// window in front of the bytes cannot change an answer.
    fn mapped_covers(&self, lo: u64, hi: u64) -> bool;

    /// Does the image state the value of every byte in `[lo, hi)`?
    ///
    /// This is [`LoadImage::supplied_bytes`] without an address space, and the
    /// two must agree. Override it when [`Self::mapped_covers`] also accepts
    /// memory the file does not back, such as a `.bss` tail.
    fn supplied_covers(&self, lo: u64, hi: u64) -> bool {
        self.mapped_covers(lo, hi)
    }
}

/// Byte coverage in the address space attached to an image, without staging.
pub(crate) fn supplied_span(
    space: Option<&Rc<AddrSpace>>,
    addr: &Address,
    size: u32,
    covers: impl FnOnce(u64, u64) -> bool,
) -> Option<bool> {
    let start = addr.get_offset();
    Some(space.zip(addr.get_space()).is_some_and(|(own, sp)| {
        Rc::ptr_eq(own, sp) && start.checked_add(u64::from(size)).is_some_and(|end| {
            end.saturating_sub(1) <= sp.get_highest() && covers(start, end)
        })
    }))
}

/// The import a load-time relocation fills a word of the image with.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImportWord {
    pub name: String,
    /// The file ties it to a library that the built-in signatures describe. Without that,
    /// its name alone states nothing.
    pub proven: bool,
}

/// What an image's loader says about the modules it can run with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosedWorld {
    /// The loader's checks passed, as this evidence names them.
    Closed(String),
    /// Not established, for this reason.
    Open(String),
}

/// Which load-time fixups a loader lists, so a reader knows whether the bytes of a
/// word can stand for its run-time value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixupCoverage {
    /// Every fixup the image carries was read. The words listed (`vma -> width`) are
    /// written at load time with a value the image bytes do not hold; every other
    /// word holds its run-time value in the image.
    Complete(std::sync::Arc<std::collections::BTreeMap<u64, u8>>),
    /// Some fixup tables could not be read, for this reason: no word's bytes are proven.
    Partial(String),
    /// The loader does not say, for this reason.
    Unknown(String),
}

/// Read bytes by loaded address and expose initial image metadata.
///
/// Symbols, sections and other metadata populate the decompiler's database
/// during initialization; byte reads continue during analysis.
pub trait LoadImage {
    /// Whether this code entry is exported by the linked ELF dynamic symbol table.
    fn is_elf_exported_function(&self, _entry: &Address) -> bool { false }

    /// (kuna `passthrough`) Whether another module can reach this address by name: an
    /// export of the image (a function or an object), or any address of a relocatable
    /// object, statics included. A caller there is a module this image does not hold.
    /// With `writable` asked about an object a module could write: a library's exports
    /// are, an executable's are not (see [`LoadImage::closed_world`] for when they are
    /// private). A loader that cannot say answers `true`: unknown is reachable.
    fn is_externally_visible(&self, _addr: &Address, _writable: bool) -> bool { true }

    /// (kuna `passthrough`) What the loader's own checks establish about the modules the
    /// image runs with: `Closed(evidence)` says those checks passed (the evidence names
    /// them), `Open(reason)` that they did not or could not be made. The checks are the
    /// loader's; the consumer takes `Closed` as its word that no module outside the image
    /// and the libraries the loader names can write the image's objects. A loader that
    /// reports no image facts is `Open`.
    fn closed_world(&self) -> ClosedWorld { ClosedWorld::Open("the loader reports no image facts".into()) }

    /// (kuna `passthrough`) The undefined symbol a load-time relocation fills the word at
    /// `addr` with exactly (an absolute relocation, addend zero), whatever the symbol's
    /// kind (a function, an object or untyped). Whether it is a function the image can
    /// call is the consumer's check.
    fn kuna_import_word(&self, _addr: u64) -> Option<ImportWord> { None }

    /// (kuna `passthrough`) `(vma, size)` of each range the loader's parsed structure
    /// (program headers and the dynamic section's tables) says is metadata, not program
    /// data. Never taken from section names; empty when the loader parses none, so
    /// nothing is skipped.
    fn kuna_metadata_ranges(&self) -> Vec<(u64, u64)> { Vec::new() }

    /// The load-time fixups the loader lists. A loader that does not list them is
    /// [`FixupCoverage::Unknown`]: its bytes are not a run-time value.
    fn fixup_coverage(&self) -> FixupCoverage { FixupCoverage::Unknown("the loader lists no fixups".into()) }

    /// (kuna `passthrough`) Whether a call that reaches this code entry through the
    /// dynamic linker (a PLT stub, a GOT slot) may run another object's body: a
    /// shared library's function exported with default visibility, which the
    /// first definition in the process's lookup order interposes. A protected or
    /// hidden one, and any function of an executable, binds here. A loader that
    /// cannot say answers `false`, as it has no definition to read either.
    fn is_interposable_function(&self, _entry: &Address) -> bool { false }

    /// Whether a direct call at this address targets a loader-identified ELF import stub.
    fn is_elf_import_entry(&self, _entry: &Address) -> bool { false }

    /// Whether the linked ELF binds this literal slot to an undefined function symbol.
    fn is_elf_import_slot(&self, _entry: &Address) -> bool { false }

    /// (kuna) Whether a load-time fixup fills a word that starts in the `size` bytes
    /// at `addr` with a value this image does not hold, such as an import's address.
    /// The bytes read there are then not the run-time value. `false` also where the
    /// loader lists no fixups.
    fn is_unresolved_fixup(&self, _addr: &Address, _size: u32) -> bool { false }

    /// The container explicitly selects the ARM VFP procedure-call standard.
    fn arm_vfp_args(&self) -> bool { false }

    /// What the container says about floating-point arguments: `Some(true)` they
    /// travel in floating-point registers, `Some(false)` in integer registers
    /// (a soft-float procedure-call standard), `None` it says nothing.
    fn float_arg_registers(&self) -> Option<bool> { None }

    /// Whether the container states floating-point register hardware:
    /// `Some(false)` when it states none, `None` when it says nothing.
    fn float_hardware(&self) -> Option<bool> { None }

    /// Whether the platform's callee extends a return value narrower than 32
    /// bits to 32 bits, so its caller reads that register unextended:
    /// `Some(true)` on Apple arm64, `Some(false)` on another stated arm64
    /// platform, `None` when the container says nothing.
    fn callee_extends_returns(&self) -> Option<bool> { None }

    /// (kuna) Whether the container says clang built the image, whose
    /// unoptimized code keeps a value that crosses a branch in a stack slot.
    fn built_by_clang(&self) -> bool { false }

    /// Get the name of the LoadImage.
    ///
    /// The loadimage is usually associated with a file. This routine
    /// retrieves the name as a string.
    fn get_file_name(&self) -> &str;

    /// Get data from the LoadImage.
    ///
    /// This is the \e core routine of a LoadImage.  Given a particular
    /// address range, this routine retrieves the exact byte values that are
    /// stored at that address when the executable is loaded into RAM.  The
    /// caller must supply a pre-allocated array of bytes where the returned
    /// bytes should be stored.  If the requested address range does not
    /// exist in the image, or otherwise can't be retrieved, this method
    /// returns `Err(KunaError::DataUnavail)` (C++ throws
    /// `DataUnavailError`).
    /// \param ptr points to where the resulting bytes will be stored (its
    ///        length is the C++ `size` parameter)
    /// \param addr is the starting address of the bytes to retrieve
    fn load_fill(&mut self, ptr: &mut [u8], addr: &Address) -> KunaResult<()>;

    /// Read an integer for p-code emulation, not an instruction window.
    /// A final word before a gap needs only its own bytes, and not even
    /// one of them may come from decoder padding.
    fn load_value(&mut self, addr: &Address, size: i32) -> KunaResult<u64> {
        if !(1..=8).contains(&size) {
            return Err(KunaError::lowlevel("invalid load image value size"));
        }
        if self.supplied_bytes(addr, size as u32) == Some(false) {
            return Err(KunaError::data_unavail("load image value is not fully mapped"));
        }
        let mut buf = [0; 8];
        self.load_fill(&mut buf[..size as usize], addr)?;
        Ok(crate::memstate::construct_value(&buf, size, addr.is_big_endian()))
    }

    /// Does the address space contain this span, including zero-filled memory
    /// but not padding returned for decoder lookahead?
    fn mapped_bytes(&self, addr: &Address, size: u32) -> Option<bool> {
        self.supplied_bytes(addr, size)
    }

    /// Are all bytes in this span supplied by the image, excluding decoder padding?
    /// A loader without an authoritative byte map leaves the answer unknown.
    fn supplied_bytes(&self, _addr: &Address, _size: u32) -> Option<bool> {
        None
    }

    /// Permissions of the load segment whose data actually supplies this byte.
    /// Section-only and raw images have no such program-header metadata.
    fn backing_segment_flags(&self, _offset: u64) -> Option<u32> { None }

    /// (kuna) Where the staging window [`Self::load_fill`] reads through
    /// starts, `!0` when nothing is buffered; `None` for an image whose reads
    /// do not depend on the reads before them.
    fn read_window(&self) -> Option<u64> {
        None
    }

    /// (kuna) Put the staging window back where [`Self::read_window`] found
    /// it.  A read whose first byte is unmapped is answered only from inside
    /// the window, so a caller whose reads are speculative restores it to
    /// leave every later answer as it was.
    fn restore_read_window(&self, _offset: u64) {}

    /// Prepare to read symbols.
    ///
    /// This routine should read in and parse any symbol information that
    /// the load image contains about executable.  Once this method is
    /// called, individual symbol records are read out using the
    /// getNextSymbol() method.
    fn open_symbols(&self) {}

    /// Stop reading symbols.
    ///
    /// Once all the symbol information has been read out from the load
    /// image via the openSymbols() and getNextSymbol() calls, the
    /// application should call this method to free up resources used in
    /// parsing the symbol information.
    fn close_symbols(&self) {}

    /// Get the next symbol record.
    ///
    /// This method is used to read out an individual symbol record,
    /// LoadImageFunc, from the load image.  Right now, the only information
    /// that can be read out are function starts and the associated function
    /// name.  This method can be called repeatedly to iterate through all
    /// the symbols, until it returns \b false.  This indicates the end of
    /// the symbols.
    /// \param record is a reference to the symbol record to be filled in
    /// \return \b true if there are more records to read
    fn get_next_symbol(&self, record: &mut LoadImageFunc) -> bool {
        let _ = record;
        false
    }

    /// Prepare to read section info.
    ///
    /// This method initializes iteration over all the sections of bytes
    /// that are mapped by the load image.  Once this is called, information
    /// on individual sections should be read out with the getNextSection()
    /// method.
    fn open_section_info(&self) {}

    /// Stop reading section info.
    ///
    /// Once all the section information is read from the load image using
    /// the getNextSection() method, this method should be called to free up
    /// any resources used in parsing the section info.
    fn close_section_info(&self) {}

    /// Get info on the next section.
    ///
    /// This method is used to read out a record that describes a single
    /// section of bytes mapped by the load image. This method can be called
    /// repeatedly until it returns \b false, to get info on additional
    /// sections.
    /// \param record is a reference to the info record to be filled in
    /// \return \b true if there are more records to read
    fn get_next_section(&self, record: &mut LoadImageSection) -> bool {
        let _ = record;
        false
    }

    /// (kuna) Replace the mapped bytes at `addr` with `data` — the caller
    /// states that the image content there is not what the file holds.
    ///
    /// The one fact a static loader cannot derive.  Code a stage-1 unpacker
    /// writes over itself exists only after that stage has run, so an agent that
    /// has recovered the plaintext has no way to hand it back: the recorded
    /// workaround was Python and a patched copy of the executable
    /// (`docs/re-needs/byte-overlay-assertion-recovered.md`).  The overlay is a
    /// statement about RAM, not about the file, so nothing is written to disk.
    ///
    /// A loader that cannot take one says so rather than accepting it silently.
    fn kuna_overlay_bytes(&mut self, addr: &Address, data: &[u8]) -> KunaResult<()> {
        let _ = (addr, data);
        Err(KunaError::lowlevel("this load image does not support byte overlays"))
    }

    /// (kuna) The mapped **load segments** as `(vma, size, flags)`, `flags` per
    /// [`section_flags`] — the coarser mapping unit underneath the section
    /// table.
    ///
    /// Not a C++ method. BFD builds its `asection` list from an ELF's section
    /// headers, so upstream has no answer at all for an image that carries none,
    /// and every section-keyed reader silently sees an empty world. This reports
    /// what the program headers still say, so a reader can fall back to the
    /// segment that contains an address when no section does. Empty by default:
    /// a loader that does not model segments keeps reporting nothing.
    fn get_segments(&self) -> Vec<(u64, u64, u32)> {
        Vec::new()
    }

    /// (kuna) `(vma, size, name)` of each named section, for a reader that
    /// tells a toolchain's sections (`.plt`, `.text.unlikely`, `__stubs`) from
    /// ones a protector added. Not a C++ method; empty by default, for a
    /// loader whose format names no sections.
    fn kuna_section_names(&self) -> Vec<(u64, u64, String)> {
        Vec::new()
    }

    /// (kuna) `(vma, size)` of each load segment the image declares
    /// inaccessible -- a Mach-O segment with no initial protection, such as
    /// `__PAGEZERO`. The byte map still serves its RAM footprint as zero fill;
    /// this is for a reader asking whether the image holds bytes at an address.
    /// Empty by default.
    fn inaccessible_segments(&self) -> Vec<(u64, u64)> {
        Vec::new()
    }

    /// (kuna) A `Send + Sync` view of this image's mapped bytes, for a decoder
    /// running on another thread.
    ///
    /// `None` -- the default -- means the bytes cannot be shared, which is the
    /// honest answer for an image that reads them from a file handle or an
    /// external process rather than owning them.
    fn shared_bytes(&self) -> Option<Arc<dyn ImageBytes>> {
        None
    }

    /// Return list of \e readonly address ranges.
    ///
    /// This method should read out information about \e all address ranges
    /// within the load image that are known to be \b readonly.  This method
    /// is intended to be called only once, so all information should be
    /// written to the passed RangeList object.
    /// \param list is where readonly info will get put
    fn get_readonly(&self, list: &mut RangeList) {
        let _ = list;
    }

    /// Get a string indicating the architecture type.
    ///
    /// The load image class is intended to be a generic front-end to the
    /// large variety of load formats in use.  This method should return a
    /// string that identifies the particular architecture this particular
    /// image is intended to run on.  It is currently the responsibility of
    /// any derived LoadImage class to establish a format for this string,
    /// but it should generally contain some indication of the operating
    /// system and the processor.
    fn get_arch_type(&self) -> Vec<u8>;

    /// Adjust load addresses with a global offset.
    ///
    /// Most load image formats automatically encode information about the
    /// true loading address(es) for the data in the image.  But if this is
    /// missing or incorrect, this routine can be used to make a global
    /// adjustment to the load address. Only one adjustment is made across
    /// \e all addresses in the image.  The offset passed to this method is
    /// added to the stored or default value for any address queried in the
    /// image.  This is most often used in a \e raw binary file format.  In
    /// this case, the entire executable file is intended to be read
    /// straight into RAM, as one contiguous chunk, in order to be executed.
    /// In the absence of any other info, the first byte of the image file
    /// is loaded at offset 0. This method then would adjust the load
    /// address of the first byte.
    /// \param adjust is the offset amount to be added to default values
    fn adjust_vma(&mut self, adjust: i64);

    /// Load a chunk of image.
    ///
    /// This is a convenience method wrapped around the core loadFill()
    /// routine.  It automatically allocates an array of the desired size,
    /// and then fills it with load image data.  (C++ returns a raw `new[]`
    /// buffer the caller must free; the Rust port returns a `Vec<u8>`.)
    /// \param size is the number of bytes to read from the image
    /// \param addr is the address of the first byte being read
    /// \return the desired bytes
    fn load(&mut self, size: i32, addr: &Address) -> KunaResult<Vec<u8>> {
        // cast: int4 size as the C++ `new uint1[size]` extent; a negative
        // size is UB in C++ (and aborts allocation here)
        let mut buf = vec![0u8; size as usize];
        self.load_fill(&mut buf, addr)?;
        Ok(buf)
    }
}

/// \brief A simple raw binary loadimage
///
/// This is probably the simplest loadimage.  Bytes from the image are read
/// directly from a file stream.  The address associated with each byte is
/// determined by a single value, the vma, which is the address of the first
/// byte in the file. No symbols are supported; the complete mapped file is
/// published as one synthetic code section.
#[derive(Debug)]
pub struct RawLoadImage {
    /// Name of the loadimage (the `LoadImage` base-class member)
    filename: String,
    /// Address of first byte in the file
    vma: u64,
    /// Main file stream for image (C++ `ifstream *`, null until `open`)
    thefile: Option<File>,
    /// (kuna) In-memory image bytes, read instead of `thefile` when present
    bytes: Option<Vec<u8>>,
    /// Total number of bytes in the loadimage/file
    filesize: u64,
    /// Address space that the file bytes are mapped to (C++ raw pointer,
    /// null until `attachToSpace`)
    spaceid: Option<Rc<AddrSpace>>,
    /// Cursor for the synthetic whole-file section record.
    cursection: Cell<bool>,
}

impl RawLoadImage {
    /// RawLoadImage constructor
    pub fn new(f: &str) -> RawLoadImage {
        RawLoadImage {
            filename: f.to_string(),
            vma: 0,
            thefile: None,
            bytes: None,
            filesize: 0,
            spaceid: None,
            cursection: Cell::new(false),
        }
    }

    /// (kuna) An already-open image over bytes built in memory, such as a DOS
    /// load module with its relocations applied.
    pub fn from_bytes(f: &str, bytes: Vec<u8>) -> RawLoadImage {
        let mut image = RawLoadImage::new(f);
        image.filesize = bytes.len() as u64;
        image.bytes = Some(bytes);
        image
    }

    /// Attach the raw image to a particular space
    pub fn attach_to_space(&mut self, id: Rc<AddrSpace>) {
        self.spaceid = Some(id);
    }

    /// Number of bytes mapped by this raw image after [`Self::open`].
    pub fn file_size(&self) -> u64 {
        self.filesize
    }

    /// Byte address assigned to file offset zero.
    pub fn vma(&self) -> u64 {
        self.vma
    }

    /// Open the raw file for reading.
    ///
    /// The file is opened and its size immediately recovered.
    pub fn open(&mut self) -> KunaResult<()> {
        if self.thefile.is_some() || self.bytes.is_some() {
            return Err(KunaError::lowlevel("loadimage is already open"));
        }
        // C++ `new ifstream(filename.c_str())`: default (text) mode, which
        // is identical to binary mode on the platforms kuna targets.
        let mut file = match File::open(&self.filename) {
            Ok(f) => f,
            Err(_) => {
                let errmsg = format!("Unable to open raw image file: {}", self.filename);
                return Err(KunaError::lowlevel(errmsg));
            }
        };
        // (C++ does not check the stream state; a seek failure here is an
        // OS-level error with no oracle behavior, reported as the same
        // open failure.)
        match file.seek(SeekFrom::End(0)) {
            Ok(sz) => self.filesize = sz,
            Err(_) => {
                let errmsg = format!("Unable to open raw image file: {}", self.filename);
                return Err(KunaError::lowlevel(errmsg));
            }
        }
        self.thefile = Some(file);
        Ok(())
    }
}

impl LoadImage for RawLoadImage {
    fn get_file_name(&self) -> &str {
        &self.filename
    }

    fn supplied_bytes(&self, addr: &Address, size: u32) -> Option<bool> {
        supplied_span(self.spaceid.as_ref(), addr, size, |start, end| {
            start >= self.vma && end - self.vma <= self.filesize
        })
    }

    fn load_fill(&mut self, ptr: &mut [u8], addr: &Address) -> KunaResult<()> {
        // cast: the C++ `int4 size` parameter (slice length; see trait docs)
        let mut size: i32 = ptr.len() as i32;
        let mut curaddr: u64 = addr.get_offset();
        let mut offset: u64 = 0;
        let mut readsize: u64;

        curaddr = curaddr.wsub(self.vma); // Get relative offset of first byte
        // C++ dereferences the (possibly null) `thefile` pointer — UB when
        // loadFill is called before open() (ADR 0004: panic)
        let mut file = match self.bytes {
            Some(_) => None,
            None => Some(
                self.thefile
                    .as_mut()
                    .expect("RawLoadImage::loadFill before open() (C++ null ifstream deref)"),
            ),
        };
        while size > 0 {
            if curaddr >= self.filesize {
                if offset == 0 {
                    // Initial address not within file
                    break;
                }
                // fill out the rest of the buffer with 0 (offset+size
                // always equals the slice length)
                for b in &mut ptr[offset as usize..] {
                    // cast: offset < slice length here
                    *b = 0;
                }
                return Ok(());
            }
            readsize = size as u64; // cast: int4 -> uintb, size > 0 here
            if curaddr.wadd(readsize) > self.filesize {
                // Adjust to biggest possible read
                readsize = self.filesize.wsub(curaddr);
            }
            // cast: offset/readsize are within the slice length here
            let dest = &mut ptr[offset as usize..(offset.wadd(readsize)) as usize];
            if let Some(file) = file.as_mut() {
                // C++ ignores the stream state; an OS-level I/O failure (no
                // oracle behavior) surfaces as a LowlevelError here.
                file.seek(SeekFrom::Start(curaddr)).map_err(|e| {
                    KunaError::lowlevel(format!("I/O error reading raw image file: {e}"))
                })?;
                file.read_exact(dest).map_err(|e| {
                    KunaError::lowlevel(format!("I/O error reading raw image file: {e}"))
                })?;
            } else if let Some(bytes) = &self.bytes {
                // cast: curaddr + readsize <= filesize == bytes.len() here
                dest.copy_from_slice(&bytes[curaddr as usize..(curaddr + readsize) as usize]);
            }
            offset = offset.wadd(readsize);
            size -= readsize as i32; // cast: readsize <= size (an int4) here
            curaddr = curaddr.wadd(readsize);
        }
        if size > 0 {
            let mut errmsg = format!("Unable to load {} bytes at {}", size, addr.get_shortcut());
            addr.print_raw(&mut errmsg)?;
            return Err(KunaError::data_unavail(errmsg));
        }
        Ok(())
    }

    fn get_arch_type(&self) -> Vec<u8> {
        b"unknown".to_vec()
    }

    fn open_section_info(&self) {
        self.cursection.set(false);
    }

    fn get_next_section(&self, record: &mut LoadImageSection) -> bool {
        if self.cursection.replace(true) || self.filesize == 0 {
            return false;
        }
        let space = self
            .spaceid
            .as_ref()
            .expect("RawLoadImage::getNextSection before attachToSpace (C++ null space)");
        record.address = Address::new(Rc::clone(space), self.vma);
        record.size = self.filesize;
        record.flags = section_flags::CODE;
        false
    }

    fn adjust_vma(&mut self, adjust: i64) {
        // C++ dereferences the (possibly null) `spaceid` pointer — UB when
        // adjustVma is called before attachToSpace (ADR 0004: panic)
        let spaceid = self
            .spaceid
            .as_ref()
            .expect("RawLoadImage::adjustVma before attachToSpace (C++ null space deref)");
        // addressToByte: the `long` argument converts to uintb
        // (sign-extension), the uintb result converts back to long; vma +=
        // adjust then wraps in uintb.
        let adjust = AddrSpace::address_to_byte(adjust as u64, spaceid.get_word_size());
        self.vma = self.vma.wadd(adjust);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpaceManager, ConstantSpace};

    /// const(0) + ram(1), little endian, 4-byte addresses.
    fn manager(wordsize: u32) -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            4,
            wordsize,
            1,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m.set_default_code_space(1).unwrap();
        m
    }

    /// Write a 16-byte raw file 00 01 02 ... 0f and return its path.
    fn write_raw_file(name: &str) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("kuna_rawloadimage_{}_{}", std::process::id(), name));
        let bytes: Vec<u8> = (0u8..16).collect();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn raw_load_image_exact_reads_and_zero_fill() {
        let m = manager(1);
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let path = write_raw_file("basic");
        let mut img = RawLoadImage::new(path.to_str().unwrap());
        img.attach_to_space(Rc::clone(&ram));
        img.open().unwrap();
        assert_eq!(img.get_arch_type(), b"unknown".to_vec());
        assert_eq!(img.get_file_name(), path.to_str().unwrap());
        assert_eq!(img.file_size(), 16);
        assert_eq!(img.vma(), 0);
        img.open_section_info();
        let mut section = LoadImageSection::default();
        assert!(!img.get_next_section(&mut section));
        assert_eq!(section.address.get_offset(), 0);
        assert_eq!(section.size, 16);
        assert_eq!(section.flags, section_flags::CODE);

        // vma defaults to 0: address == file offset
        let mut buf = [0xaau8; 4];
        img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0)).unwrap();
        assert_eq!(buf, [0, 1, 2, 3]);
        img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 12)).unwrap();
        assert_eq!(buf, [12, 13, 14, 15]);

        // Read straddling EOF: bytes from the file, then zero fill
        let mut buf = [0xaau8; 8];
        img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 12)).unwrap();
        assert_eq!(buf, [12, 13, 14, 15, 0, 0, 0, 0]);

        // load() convenience wrapper
        let loaded = img.load(3, &Address::new(Rc::clone(&ram), 5)).unwrap();
        assert_eq!(loaded, vec![5, 6, 7]);

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn raw_load_image_from_bytes_reads_like_the_file() {
        let m = manager(1);
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = RawLoadImage::from_bytes("module", (0u8..16).collect());
        img.attach_to_space(Rc::clone(&ram));
        img.adjust_vma(0x10000);
        assert!(img.open().is_err(), "an in-memory image is already open");
        assert_eq!(img.file_size(), 16);
        let mut buf = [0xaau8; 8];
        img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0x1000c)).unwrap();
        assert_eq!(buf, [12, 13, 14, 15, 0, 0, 0, 0]);
        let mut buf = [0xaau8; 2];
        assert!(img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0xfffe)).is_err());
    }

    #[test]
    fn raw_load_image_unfilled_error_contract() {
        let m = manager(1);
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let path = write_raw_file("err");
        let mut img = RawLoadImage::new(path.to_str().unwrap());
        img.attach_to_space(Rc::clone(&ram));
        img.open().unwrap();

        // Initial address entirely past EOF: DataUnavailError with the
        // exact C++ message (shortcut 'r' for "ram", 4-byte space printRaw)
        let mut buf = [0u8; 4];
        let err = img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0x20)).unwrap_err();
        match &err {
            KunaError::DataUnavail { explain } => {
                assert_eq!(explain, "Unable to load 4 bytes at r0x00000020");
            }
            other => panic!("expected DataUnavail, got {other:?}"),
        }

        // double open is a LowlevelError
        let err = img.open().unwrap_err();
        match &err {
            KunaError::Lowlevel { explain } => assert_eq!(explain, "loadimage is already open"),
            other => panic!("expected Lowlevel, got {other:?}"),
        }

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn raw_load_image_open_failure_and_vma() {
        let m = manager(1);
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let mut img = RawLoadImage::new("/nonexistent/kuna_raw_image");
        let err = img.open().unwrap_err();
        match &err {
            KunaError::Lowlevel { explain } => {
                assert_eq!(explain, "Unable to open raw image file: /nonexistent/kuna_raw_image");
            }
            other => panic!("expected Lowlevel, got {other:?}"),
        }

        // adjustVma shifts every queried address: with vma = 0x100, file
        // byte 0 lives at address 0x100
        let path = write_raw_file("vma");
        let mut img = RawLoadImage::new(path.to_str().unwrap());
        img.attach_to_space(Rc::clone(&ram));
        img.open().unwrap();
        img.adjust_vma(0x100);
        let mut buf = [0u8; 2];
        img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0x100)).unwrap();
        assert_eq!(buf, [0, 1]);
        // Address below the vma wraps negative in the uintb subtraction and
        // lands past filesize with offset==0: unfilled error
        let err = img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0x80)).unwrap_err();
        assert!(matches!(err, KunaError::DataUnavail { .. }));

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn raw_load_image_adjust_vma_scales_by_wordsize() {
        // addressToByte(adjust, wordsize): wordsize-2 spaces scale the
        // adjustment from addressable words to bytes
        let m = manager(2);
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let path = write_raw_file("ws2");
        let mut img = RawLoadImage::new(path.to_str().unwrap());
        img.attach_to_space(Rc::clone(&ram));
        img.open().unwrap();
        img.adjust_vma(0x10); // 0x10 words -> 0x20 bytes
        let mut buf = [0u8; 2];
        img.load_fill(&mut buf, &Address::new(Rc::clone(&ram), 0x20)).unwrap();
        assert_eq!(buf, [0, 1]);

        std::fs::remove_file(&path).unwrap();
    }
}
