//! Go `pclntab` function-name recovery — the kuna analog of Ghidra's
//! `GolangSymbolAnalyzer` (the name-recovery half).
//!
//! A Go binary embeds a `pclntab` (the "program-counter → line/name" table) so the
//! runtime can produce stack traces; because the runtime needs it, it survives
//! stripping. Without parsing it, every Go function renders as `sub_<addr>`. This
//! pass locates the table, decodes each function's entry PC and name, and emits a
//! [`SymFact`] `{ addr: func_entry, name, kind: Function }` per function — so
//! `main.main`, `runtime.*`, and package functions render named.
//!
//! Origin (upstream Ghidra, the tree kuna was ported from):
//! - header:   `Ghidra/Features/Base/.../golang/rtti/GoPcHeader.java`
//!   (the four magics `GO_1_2/1_16/1_18/1_20`, `isPcHeader` validation, the
//!   `*Offset`-relative-to-header layout, `readMagic`'s LE-then-BE endian probe).
//! - moduledata: `.../golang/rtti/GoModuledata.java` (the funcnametab/ftab/pclntable
//!   slices; `getText()`, `getFuncDataInstance(off)` = pclntable + funcoff;
//!   `getFunctabEntriesSlice` chops the trailing sentinel entry).
//! - functab:  `.../golang/rtti/GoFunctabEntry.java` (1.18+ `entryoff:u32` relative
//!   to text + `funcoff:u32`; ≤1.17 `entry:uintptr` absolute + `funcoff:uintptr`).
//! - `_func`:  `.../golang/rtti/GoFuncData.java` (`getName` reads the
//!   NUL-terminated UTF-8 string at `funcnametab + nameoff`; for ≤1.15 the name
//!   table is the pclntable blob itself).
//! - analyzer: `.../app/plugin/core/analysis/GolangSymbolAnalyzer.java`
//!   (`markupGoFunctions`: funcAddr → recovered name → `createFunctionIfMissing`).
//!
//! The byte-level layouts here are also cross-checked against the Go runtime
//! source (`runtime/symtab.go` `pcHeader`/`functab`, `runtime/runtime2.go`
//! `_func`) at go1.18.
//!
//! # Faithfulness / scope
//!
//! This is the **name-recovery** half only — the entry-PC→name mapping the
//! decompiler needs. Ghidra's `GolangSymbolAnalyzer` does much more (RTTI types,
//! method definitions, recovered signatures, source-file maps, no-return flags).
//! The Go no-return list is already covered by the (separate) known-no-return pass
//! (its `Compiler::Go` arm). Names that obviously are not functions
//! (`go:buildid` / `go.buildid` sentinels) are skipped, mirroring
//! `GolangSymbolAnalyzer.FUNCNAMES_TO_IGNORE`.
//!
//! Defensive by construction (the [`AnalysisPass`] never-fail contract): an
//! unknown magic that no `moduledata` record makes up for
//! ([`kuna_gomoduledata`]), a malformed header, an out-of-range offset, or a
//! missing table all yield an **empty** output — never a panic, never an error.

use object::read::{Object, ObjectSection, ObjectSymbol};

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase, SymFact, SymKind};

/// The four `pcHeader` magics Ghidra recognizes (`GoPcHeader.java:45-48`), each
/// keyed to the layout family it selects.
const MAGIC_GO_1_2: u32 = 0xffff_fffb;
const MAGIC_GO_1_16: u32 = 0xffff_fffa;
const MAGIC_GO_1_18: u32 = 0xffff_fff0;
const MAGIC_GO_1_20: u32 = 0xffff_fff1;

/// Names the analyzer skips (not real functions) —
/// `GolangSymbolAnalyzer.FUNCNAMES_TO_IGNORE`.
const FUNCNAMES_TO_IGNORE: [&str; 2] = ["go:buildid", "go.buildid"];

/// The decoded pclntab layout family (selected by the header magic). Newer Go
/// minor versions reuse the `1.20` magic (`0xfffffff1`); Ghidra treats them all as
/// the 1.20 family, and so do we (the name-recovery layout is identical to 1.18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GoVer {
    /// go1.2 … go1.15 — the legacy direct-functab layout (no separate
    /// `funcnametab`; names live in the pclntab blob).
    Go12,
    /// go1.16 / go1.17 — `funcnametab`/`pctab`/… offsets, absolute `entry` in the
    /// functab, no `textStart` in the header.
    Go116,
    /// go1.18 / go1.19 (and go1.20+ via the shared magic) — 32-bit PC-relative
    /// `entryoff` from `textStart`, the header carries `textStart`.
    Go118,
}

/// `true` when the layout uses the 1.18+ shape: a `textStart` field in the header
/// and 32-bit PC-relative `entryoff` functab entries.
impl GoVer {
    fn is_118plus(self) -> bool {
        matches!(self, GoVer::Go118)
    }
}

/// The endianness recovered from the magic probe (LE first, then BE — faithful to
/// `GoPcHeader.readMagic`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Little,
    Big,
}

/// A view over the loaded image's bytes addressable by virtual address: the
/// loadable sections, sorted, so a `read(vma, len)` resolves through whichever
/// section covers `[vma, vma+len)`. This is the kuna analog of reading program
/// memory through Ghidra's `BinaryReader`/`MemoryByteProvider`.
pub(crate) struct ImageBytes<'a> {
    /// `(vma, bytes)` for each section with file-backed data, sorted by vma.
    sections: Vec<(u64, &'a [u8])>,
}

impl<'a> ImageBytes<'a> {
    /// Build the address-resolvable byte view from a parsed object. Only sections
    /// with a nonzero address and readable data are included (BSS / `.tbss` carry
    /// no bytes; the pclntab is always in an initialized section).
    pub(crate) fn new(file: &'a object::File<'a>) -> Self {
        let mut sections: Vec<(u64, &[u8])> = Vec::new();
        for sec in file.sections() {
            let addr = sec.address();
            if addr == 0 {
                continue;
            }
            if let Ok(data) = sec.data() {
                if !data.is_empty() {
                    sections.push((addr, data));
                }
            }
        }
        sections.sort_by_key(|&(a, _)| a);
        ImageBytes { sections }
    }

    /// Return the `len` bytes at virtual address `vma`, or `None` if no single
    /// loaded section covers the whole span. (The pclntab and its referenced
    /// tables are contiguous within one section, so a single-section read is
    /// sufficient and avoids stitching across gaps.)
    pub(crate) fn read(&self, vma: u64, len: usize) -> Option<&'a [u8]> {
        for &(base, data) in &self.sections {
            if vma < base {
                continue;
            }
            let off = (vma - base) as usize;
            if let Some(end) = off.checked_add(len) {
                if end <= data.len() {
                    return Some(&data[off..end]);
                }
            }
        }
        None
    }

    /// Build an [`ImageBytes`] from explicit `(vma, bytes)` spans (test-only): lets
    /// the parser primitives be exercised over hand-constructed pclntab layouts
    /// without synthesizing a whole ELF.
    #[cfg(test)]
    pub(crate) fn from_spans(mut sections: Vec<(u64, &'a [u8])>) -> Self {
        sections.sort_by_key(|&(a, _)| a);
        ImageBytes { sections }
    }

    /// Read a NUL-terminated string starting at `vma`, capped at `max` bytes.
    /// Returns the decoded UTF-8 string (lossless — Go names are ASCII/UTF-8) or
    /// `None` if unmapped / no terminator within the cap.
    fn read_cstr(&self, vma: u64, max: usize) -> Option<String> {
        for &(base, data) in &self.sections {
            if vma < base {
                continue;
            }
            let off = (vma - base) as usize;
            if off >= data.len() {
                continue;
            }
            let slice = &data[off..];
            let cap = slice.len().min(max);
            if let Some(nul) = slice[..cap].iter().position(|&b| b == 0) {
                return std::str::from_utf8(&slice[..nul]).ok().map(str::to_string);
            }
            return None;
        }
        None
    }
}

/// Read a little/big-endian `u32` from the front of `b` (caller guarantees
/// `b.len() >= 4`).
fn rd_u32(b: &[u8], end: End) -> u32 {
    let a = [b[0], b[1], b[2], b[3]];
    match end {
        End::Little => u32::from_le_bytes(a),
        End::Big => u32::from_be_bytes(a),
    }
}

/// Read a little/big-endian `u64` from the front of `b` (caller guarantees
/// `b.len() >= 8`).
fn rd_u64(b: &[u8], end: End) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    match end {
        End::Little => u64::from_le_bytes(a),
        End::Big => u64::from_be_bytes(a),
    }
}

/// Read a `ptrSize`-wide unsigned word (uintptr) from the front of `b`.
fn rd_ptr(b: &[u8], ptr_size: u8, end: End) -> u64 {
    if ptr_size == 8 {
        rd_u64(b, end)
    } else {
        rd_u32(b, end) as u64
    }
}

/// Map a 32-bit magic to its [`GoVer`] layout family, or `None` if unknown.
fn magic_to_ver(magic: u32) -> Option<GoVer> {
    match magic {
        MAGIC_GO_1_2 => Some(GoVer::Go12),
        MAGIC_GO_1_16 => Some(GoVer::Go116),
        // 1.18 and 1.20 (and the 1.19/1.21+ that share the 1.20 magic) use the
        // same name-recovery layout.
        MAGIC_GO_1_18 | MAGIC_GO_1_20 => Some(GoVer::Go118),
        _ => None,
    }
}

/// Probe the 8-byte header prefix for a valid `pcHeader`, returning the
/// `(version, endianness, minLC, ptrSize)` on success. Faithful to
/// `GoPcHeader.isPcHeader` + `readMagic`: pad bytes 0, `minLC ∈ {1,2,4}`,
/// `ptrSize ∈ {4,8}`, magic matches a known version read LE-then-BE.
fn probe_header(hdr: &[u8]) -> Option<(GoVer, End, u8, u8)> {
    if hdr.len() < 8 {
        return None;
    }
    // pad1/pad2 must be zero; minLC in {1,2,4}; ptrSize in {4,8}.
    if hdr[4] != 0 || hdr[5] != 0 {
        return None;
    }
    let min_lc = hdr[6];
    let ptr_size = hdr[7];
    if !matches!(min_lc, 1 | 2 | 4) || !matches!(ptr_size, 4 | 8) {
        return None;
    }
    // Magic: try little-endian first, then big-endian (readMagic order).
    if let Some(ver) = magic_to_ver(rd_u32(hdr, End::Little)) {
        return Some((ver, End::Little, min_lc, ptr_size));
    }
    if let Some(ver) = magic_to_ver(rd_u32(hdr, End::Big)) {
        return Some((ver, End::Big, min_lc, ptr_size));
    }
    None
}

/// The located + validated pclntab header: where it is (`header_vma`), what it
/// looks like, and the resolved table bases (all already converted to virtual
/// addresses).
#[derive(Clone, Copy, Debug)]
struct PcHeader {
    ver: GoVer,
    end: End,
    ptr_size: u8,
    /// Base PC for 1.18+ `entryoff` resolution (header `textStart`); 0 / unused on
    /// older layouts (which carry absolute `entry`s).
    text_start: u64,
    /// VMA of the `funcnametab` blob (1.16+); for go1.2 this is the pclntab blob
    /// itself (names are read from the pclntab body).
    funcname_vma: u64,
    /// VMA of the functab (`ftab`/`pcln`) — the array of `(entry, funcoff)` pairs.
    functab_vma: u64,
    /// Number of functions (`nfunc` in the header for 1.16+; for go1.2 it is the
    /// first word after the 8-byte header).
    nfunc: u64,
    /// VMA the `_func` structs are addressed against: `pclntab_base + funcoff`. For
    /// 1.16+ this is `header_vma + pclnOffset`; for go1.2 it is the pclntab blob
    /// base (`header_vma`).
    funcdata_base: u64,
}

impl PcHeader {
    /// Word `i` of a pointer-sized record laid out by this table's target.
    fn word(&self, rec: &[u8], i: usize) -> u64 {
        rd_ptr(&rec[i * self.ptr_size as usize..], self.ptr_size, self.end)
    }
}

/// Parse the header at `header_vma` into a [`PcHeader`], resolving the table
/// bases. `None` on any malformation (the never-fail contract — the caller turns
/// `None` into an empty output).
fn parse_header(img: &ImageBytes, header_vma: u64) -> Option<PcHeader> {
    let hdr8 = img.read(header_vma, 8)?;
    let (ver, end, _min_lc, ptr_size) = probe_header(hdr8)?;
    let ps = ptr_size as usize;

    if ver == GoVer::Go12 {
        // Legacy (go1.2 … go1.15): 8-byte header, then `nfunc` (uintptr) at +8,
        // then the functab `(entry, funcoff)` pairs begin at +8+ptrSize. The name
        // table is the pclntab blob itself, indexed by `nameoff` from each `_func`.
        let nfunc_bytes = img.read(header_vma + 8, ps)?;
        let nfunc = rd_ptr(nfunc_bytes, ptr_size, end);
        let functab_vma = header_vma + 8 + ptr_size as u64;
        return Some(PcHeader {
            ver,
            end,
            ptr_size,
            text_start: 0,
            funcname_vma: header_vma,
            functab_vma,
            nfunc,
            funcdata_base: header_vma,
        });
    }

    // 1.16+ header (GoPcHeader.java field order). After the 8 fixed bytes:
    //   nfunc (intptr), nfiles (intptr),
    //   [textStart (uintptr) — 1.18+ only],
    //   funcnameOffset, cuOffset, filetabOffset, pctabOffset, pclnOffset (uintptr).
    // All `*Offset`s are relative to the header start.
    let mut cur = header_vma + 8;
    let nfunc = rd_ptr(img.read(cur, ps)?, ptr_size, end);
    cur += ptr_size as u64; // nfunc
    cur += ptr_size as u64; // nfiles (skip)

    let text_start = if ver.is_118plus() {
        let t = rd_ptr(img.read(cur, ps)?, ptr_size, end);
        cur += ptr_size as u64; // textStart
        t
    } else {
        0
    };

    let funcname_off = rd_ptr(img.read(cur, ps)?, ptr_size, end);
    cur += ptr_size as u64; // funcnameOffset
    cur += ptr_size as u64; // cuOffset (skip)
    cur += ptr_size as u64; // filetabOffset (skip)
    cur += ptr_size as u64; // pctabOffset (skip)
    let pcln_off = rd_ptr(img.read(cur, ps)?, ptr_size, end); // pclnOffset

    let funcname_vma = header_vma.checked_add(funcname_off)?;
    let functab_vma = header_vma.checked_add(pcln_off)?;
    // The `_func` structs (pointed at by each functab `funcoff`) live in the same
    // pclntab blob the functab is part of: `pclntable.array + funcoff`. The
    // functab IS the head of that blob, so the funcdata base is the functab base.
    let funcdata_base = functab_vma;

    Some(PcHeader {
        ver,
        end,
        ptr_size,
        text_start,
        funcname_vma,
        functab_vma,
        nfunc,
        funcdata_base,
    })
}

/// One recovered Go function: its entry PC and its (already NUL-stripped) name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GoFunc {
    addr: u64,
    name: String,
}

/// Decode the function table into `(entry_pc, name)` pairs. Walks the `nfunc`
/// functab entries (Ghidra drops the trailing sentinel; we bound the loop by
/// `nfunc`, which already excludes it), follows each `funcoff` to its `_func`,
/// reads `nameoff`, and pulls the NUL-terminated name from the name table.
///
/// Caps `nfunc` defensively (a corrupt header could claim millions of functions);
/// a malformed entry is skipped, not fatal.
fn decode_functions(img: &ImageBytes, h: &PcHeader) -> Vec<GoFunc> {
    let mut out = Vec::new();
    // Hard cap: refuse to spin on an absurd nfunc (the real limit is the section
    // size; this bound is generous yet keeps a corrupt value from hanging).
    let nfunc = h.nfunc.min(2_000_000) as usize;

    // Functab entry stride and field widths differ by version:
    //   1.18+: (entryoff: u32, funcoff: u32)   stride 8
    //   ≤1.17: (entry: uintptr, funcoff: uintptr) stride 2*ptrSize
    let (entry_w, stride): (usize, usize) = if h.ver.is_118plus() {
        (4, 8)
    } else {
        (h.ptr_size as usize, 2 * h.ptr_size as usize)
    };

    for i in 0..nfunc {
        let ent_vma = match h.functab_vma.checked_add((i * stride) as u64) {
            Some(v) => v,
            None => break,
        };
        let Some(ent) = img.read(ent_vma, stride) else { break };

        // Field 0: entry (absolute, ≤1.17) or entryoff (relative to textStart, 1.18+).
        let (func_pc, funcoff) = if h.ver.is_118plus() {
            let entryoff = rd_u32(ent, h.end);
            // 0xffffffff marks an inline/sentinel entry — skip (GoFuncData.isInline).
            if entryoff == u32::MAX {
                continue;
            }
            let funcoff = rd_u32(&ent[entry_w..], h.end) as u64;
            (h.text_start.wrapping_add(entryoff as u64), funcoff)
        } else {
            let entry = rd_ptr(ent, h.ptr_size, h.end);
            let funcoff = rd_ptr(&ent[entry_w..], h.ptr_size, h.end);
            (entry, funcoff)
        };

        // Follow funcoff to the `_func`. nameoff is the 2nd field (after the
        // entry field, whose width matches the functab entry field width):
        //   1.18+: entryoff(u32) @0, nameoff(i32) @4
        //   ≤1.17: entry(uintptr) @0, nameoff(i32) @ptrSize
        let func_vma = match h.funcdata_base.checked_add(funcoff) {
            Some(v) => v,
            None => continue,
        };
        let name_field_off = if h.ver.is_118plus() { 4 } else { h.ptr_size as usize };
        let Some(nb) = img.read(func_vma + name_field_off as u64, 4) else { continue };
        // nameoff is i32; a negative value is invalid here (no name).
        let nameoff = rd_u32(nb, h.end);
        if nameoff == u32::MAX {
            continue;
        }

        let name_vma = match h.funcname_vma.checked_add(nameoff as u64) {
            Some(v) => v,
            None => continue,
        };
        // Names are bounded; 4096 is far beyond any real Go symbol.
        let Some(name) = img.read_cstr(name_vma, 4096) else { continue };
        if name.is_empty() || FUNCNAMES_TO_IGNORE.contains(&name.as_str()) {
            continue;
        }
        out.push(GoFunc { addr: func_pc, name });
    }
    out
}

/// Locate the pclntab header VMA. In precedence order (faithful to
/// `GoPcHeader.getPcHeaderAddress` + `GoModuledata.getFirstModuledata`, plus a
/// scan fallback for stripped binaries):
/// 1. the `.gopclntab` (or `gopclntab` / Mach-O `__gopclntab`, the
///    `.data.rel.ro.gopclntab` an internally linked go1.25-or-older ELF PIE uses,
///    or the large read-only data split's `.lrodata_gopclntab` / Mach-O
///    `__lrodata_gopcln`) section start;
/// 2. the `runtime.pclntab` / `runtime.firstmoduledata`-adjacent symbol — kuna
///    resolves the `runtime.pclntab` symbol directly when present;
/// 3. a byte scan of the read-only data sections for the validated header magic
///    whose table also resolves ([`table_plausible`]), preferring the table the
///    image's own `moduledata` points at ([`moduledata_anchored`]) over an
///    earlier one it only carries as data;
/// 4. the header the `moduledata` record names when no magic matched an own
///    table ([`kuna_gomoduledata::locate`]): the magic was overwritten, and the
///    record alone describes the table.
pub(crate) fn locate_header(file: &object::File, img: &ImageBytes) -> Option<u64> {
    if let Some(vma) = named_header(file, img) {
        return Some(vma);
    }

    // (3) Scan the read-only data sections for the header magic + valid prefix
    // (the kuna analog of `findPcHeaderAddress` for stripped binaries). Restrict
    // to the sections Go places the pclntab in to keep the scan bounded — ELF
    // `.rodata`/`.data.rel.ro`/`.noptrdata`/`.data`, PE `.rdata` (the Windows
    // linker has no pclntab section: the table rides inside the one read-only
    // section with every other rodata symbol), Mach-O `__rodata`/`__const`/
    // `__noptrdata`/`__data`. A magic-shaped prefix is only a candidate: the
    // header must also describe a table that resolves, so a coincidental
    // 8-byte match ahead of the real table does not end the scan.
    let mut first = None;
    for name in [
        ".rodata",
        ".rdata",
        ".data.rel.ro",
        ".noptrdata",
        ".data",
        "__rodata",
        "__const",
        "__noptrdata",
        "__data",
    ] {
        if let Some(sec) = file.section_by_name(name) {
            let anchored = scan_section(img, &sec, |vma| {
                first.get_or_insert(vma);
                moduledata_anchored(file, img, vma)
            });
            if anchored.is_some() {
                return anchored;
            }
        }
    }
    kuna_gomoduledata::locate(file, img).map(|(vma, _)| vma).or(first)
}

/// The header a section or symbol names: steps 1 and 2 of [`locate_header`].
fn named_header(file: &object::File, img: &ImageBytes) -> Option<u64> {
    // (1) The named section. Go's ELF uses `.gopclntab` (`.data.rel.ro.gopclntab`
    // in a relro build); some toolchains/PE use `gopclntab` (no dot); Mach-O names
    // it `__gopclntab` (in `__DATA_CONST`).
    for name in [
        ".gopclntab",
        ".data.rel.ro.gopclntab",
        "gopclntab",
        "__gopclntab",
        ".lrodata_gopclntab",
        "__lrodata_gopcln",
    ] {
        if let Some(sec) = file.section_by_name(name) {
            let vma = sec.address();
            if let Some(hdr) = img.read(vma, 8) {
                if probe_header(hdr).is_some() {
                    return Some(vma);
                }
            }
        }
    }

    // (2) The `runtime.pclntab` symbol (the header is at its address). Some
    // binaries carry it even without a `.gopclntab` section.
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        if let Ok(n) = sym.name() {
            if n == "runtime.pclntab" {
                let vma = sym.address();
                if let Some(hdr) = img.read(vma, 8) {
                    if probe_header(hdr).is_some() {
                        return Some(vma);
                    }
                }
            }
        }
    }
    None
}

/// Does the image hold its own Go function table, whatever its sections are
/// called and whether or not it still has its build info?
pub(crate) fn table_present(file: &object::File) -> bool {
    named_header(file, &ImageBytes::new(file)).is_some() || readonly_table_present(file)
}

/// The newest Go release that wrote the pclntab format of the image's named
/// table section, for the two formats older than go1.18: go1.15 for the go1.2
/// layout, go1.17 for the go1.16 one. `None` for a newer format, which says
/// nothing the callers act on, and for an image with no named table.
pub(crate) fn format_last_release(file: &object::File, img: &ImageBytes) -> Option<(u16, u16)> {
    let (ver, ..) = [".gopclntab", ".data.rel.ro.gopclntab", "gopclntab", "__gopclntab"]
        .iter()
        .filter_map(|name| img.read(file.section_by_name(name)?.address(), 8))
        .find_map(probe_header)?;
    match ver {
        GoVer::Go12 => Some((1, 15)),
        GoVer::Go116 => Some((1, 17)),
        GoVer::Go118 => None,
    }
}

/// `true` when a read-only data section of `file` holds a pclntab whose table
/// resolves and whose `moduledata` points back at it — the image's OWN Go
/// metadata, as opposed to Go bytes it merely carries (a dropper's embedded
/// payload, in either data section). A table whose magic was overwritten
/// counts when the `moduledata` record describes it. The PE detection arm pairs
/// this with the build-info blob.
pub(crate) fn readonly_table_present(file: &object::File) -> bool {
    let img = ImageBytes::new(file);
    let readonly = || file.sections().filter(|s| s.kind() == object::SectionKind::ReadOnlyData);
    readonly().any(|s| scan_section(&img, &s, |vma| moduledata_anchored(file, &img, vma)).is_some())
        || kuna_gomoduledata::locate(file, &img)
            .is_some_and(|(_, h)| readonly().any(|s| h.functab_vma.wrapping_sub(s.address()) < s.size()))
}

/// The first validated header in `sec` that `accept` takes, stepping the
/// 8-byte alignment the linker gives the table.
fn scan_section(img: &ImageBytes, sec: &object::Section, mut accept: impl FnMut(u64) -> bool) -> Option<u64> {
    let base = sec.address();
    let data = sec.data().ok()?;
    (0..data.len().saturating_sub(7))
        .step_by(8)
        .map(|off| (off, base + off as u64))
        .find(|&(off, vma)| probe_header(&data[off..off + 8]).is_some() && table_plausible(img, vma) && accept(vma))
        .map(|(_, vma)| vma)
}

/// `true` when a writable data section holds the `moduledata` record of the
/// table at `vma`. The record opens with the header pointer and then the name
/// table's (`pcHeader`, `funcnametab`, go1.16+), or with the table blob and,
/// after its length and capacity, the functab's (`pclntable`, `ftab`, go1.2).
/// The linker always writes it for the module's own table; a copy of another
/// image's table, carried as data, has none pointing at where the copy sits.
fn moduledata_anchored(file: &object::File, img: &ImageBytes, vma: u64) -> bool {
    let Some(h) = parse_header(img, vma) else { return false };
    let (idx, want) = if h.ver == GoVer::Go12 { (3, h.functab_vma) } else { (1, h.funcname_vma) };
    file.sections()
        .filter(|s| s.kind() == object::SectionKind::Data)
        .any(|sec| moduledata_records(&sec, h, vma, idx + 1).any(|rec| h.word(rec, idx) == want))
}

/// The pointer-aligned `words`-word records in `sec` that open with
/// `header_vma`: where a `moduledata` for that table can sit.
fn moduledata_records<'d>(
    sec: &object::Section<'d, '_>,
    h: PcHeader,
    header_vma: u64,
    words: usize,
) -> impl Iterator<Item = &'d [u8]> {
    let ps = h.ptr_size as usize;
    let data = sec.data().unwrap_or_default();
    let lead = (ps - (sec.address() as usize % ps)) % ps;
    (lead..(data.len() + 1).saturating_sub(words * ps))
        .step_by(ps)
        .map(move |off| &data[off..off + words * ps])
        .filter(move |rec| h.word(rec, 0) == header_vma)
}

/// `true` when the header at `vma` describes a table that is really there: a
/// function count in range and a functab plus name table that both resolve
/// inside the image.
fn table_plausible(img: &ImageBytes, vma: u64) -> bool {
    let Some(h) = parse_header(img, vma) else { return false };
    let stride = if h.ver.is_118plus() { 8 } else { 2 * h.ptr_size as u64 };
    (1..=2_000_000).contains(&h.nfunc)
        && img.read(h.functab_vma, (h.nfunc * stride) as usize).is_some()
        && img.read(h.funcname_vma, 1).is_some()
}

/// The end (exclusive) of the executable `(vma, size)` extent holding `addr` —
/// `None` when `addr` is not inside one.
fn exec_end(ranges: &[(u64, u64)], addr: u64) -> Option<u64> {
    ranges
        .iter()
        .find(|&&(vma, size)| addr >= vma && addr - vma < size)
        .map(|&(vma, size)| vma + size)
}

/// Parse a Go binary's pclntab and return the recovered `(entry_pc, name)`
/// functions. Pure and never-failing: any malformation yields an empty vec. This
/// is the hermetically testable core (the [`AnalysisPass`] just wraps it).
#[cfg(test)]
fn recover_go_functions(file: &object::File) -> Vec<GoFunc> {
    recover_go_table(file).0
}

/// [`recover_go_functions`] plus the end of the module's text (the functab's
/// closing `etext` entry), when the table carries one.
fn recover_go_table(file: &object::File) -> (Vec<GoFunc>, Option<u64>) {
    let img = ImageBytes::new(file);
    let Some((h, _)) = recover_go_header(file, &img) else {
        return (Vec::new(), None);
    };
    (decode_functions(&img, &h), functab_end(&img, &h))
}

fn recover_go_header(file: &object::File, img: &ImageBytes) -> Option<(PcHeader, u64)> {
    let header_vma = locate_header(file, img)?;
    let mut h = parse_header(img, header_vma).or_else(|| kuna_gomoduledata::locate(file, img).map(|(_, h)| h))?;
    // Go 1.26 stopped storing the text base here (the runtime uses `moduledata.text`
    // instead), so `entryoff` is resolved against the module's `moduledata.text`,
    // falling back to the lowest code section when no moduledata is found.
    if h.ver.is_118plus() && h.text_start == 0 {
        h.text_start =
            moduledata_text(file, &h, header_vma).unwrap_or_else(|| text_section_start(file));
    }
    Some((h, header_vma))
}

/// Exact Go 1.20-family function entries for the linked method-table reader.
pub(crate) struct MethodEntries<'a> {
    bytes: ImageBytes<'a>,
    header: PcHeader,
    rows: &'a [u8],
}

impl<'a> MethodEntries<'a> {
    pub(crate) fn new(file: &'a object::File<'a>, anchor: u64, text: u64) -> Option<Self> {
        let bytes = ImageBytes::new(file);
        let (header, at) = recover_go_header(file, &bytes)?;
        if at != anchor || header.text_start != text || header.end != End::Little
            || header.ptr_size != 8 || bytes.read(at, 4)? != [0xf1, 0xff, 0xff, 0xff]
            || !(1..=2_000_000).contains(&header.nfunc)
        {
            return None;
        }
        let rows = bytes.read(header.functab_vma, header.nfunc as usize * 8)?;
        if rows.windows(16).step_by(8).any(|pair|
            rd_u32(pair, End::Little) >= rd_u32(&pair[8..], End::Little))
        {
            return None;
        }
        Some(Self { bytes, header, rows })
    }

    pub(crate) fn ordinary_name(&self, entry: u64) -> Option<String> {
        let relative = u32::try_from(entry.checked_sub(self.header.text_start)?).ok()?;
        let row = |i: u64| self.rows.get(i as usize * 8..i as usize * 8 + 8);
        let offset = |bytes: &[u8]| rd_u32(bytes, End::Little);
        let (mut low, mut high) = (0, self.header.nfunc);
        while low < high {
            let mid = low + (high - low) / 2;
            if offset(row(mid)?) < relative { low = mid + 1; } else { high = mid; }
        }
        if low == self.header.nfunc {
            return None;
        }
        let entry = row(low)?;
        if offset(entry) != relative {
            return None;
        }
        let record = self.header.funcdata_base.checked_add(offset(&entry[4..]) as u64)?;
        let record = self.bytes.read(record, 42)?;
        if offset(record) != relative || record[40] != 0 || record[41] != 0 {
            return None;
        }
        let name = i32::from_le_bytes(record[4..8].try_into().ok()?);
        let at = self.header.funcname_vma.checked_add(u64::try_from(name).ok()?)?;
        self.bytes.read_cstr(at, 512)
    }
}

/// The closing functab entry (`ftab[nfunc]`): the PC one past the module's last
/// function.
fn functab_end(img: &ImageBytes, h: &PcHeader) -> Option<u64> {
    if h.ver.is_118plus() {
        let off = h.nfunc.checked_mul(8)?;
        let ent = img.read(h.functab_vma.checked_add(off)?, 4)?;
        Some(h.text_start.wrapping_add(rd_u32(ent, h.end) as u64))
    } else {
        let ps = h.ptr_size as u64;
        let off = h.nfunc.checked_mul(2 * ps)?;
        let ent = img.read(h.functab_vma.checked_add(off)?, ps as usize)?;
        Some(rd_ptr(ent, h.ptr_size, h.end))
    }
}

/// `moduledata.text` of the module whose `pcHeader` is at `header_vma`. The
/// `moduledata` opens with that pointer; word 17 is `len(ftab)` (`nfunc + 1`) and
/// words 20-23 are `minpc, maxpc, text, etext`, which must nest. Searched in the
/// data sections the linker places `runtime.firstmoduledata` in.
fn moduledata_text(file: &object::File, h: &PcHeader, header_vma: u64) -> Option<u64> {
    for name in [".go.module", "__go_module", ".noptrdata", ".data", "__noptrdata", "__data"] {
        let Some(sec) = file.section_by_name(name) else { continue };
        for rec in moduledata_records(&sec, *h, header_vma, 24) {
            if h.word(rec, 17) != h.nfunc.wrapping_add(1) {
                continue;
            }
            let (minpc, maxpc, text, etext) = (h.word(rec, 20), h.word(rec, 21), h.word(rec, 22), h.word(rec, 23));
            if text != 0 && text <= minpc && minpc < maxpc && maxpc <= etext {
                return Some(text);
            }
        }
    }
    None
}

/// Address of the lowest `SectionKind::Text` section — the `moduledata.text` of an
/// internally linked image, used when no `moduledata` record is found.
fn text_section_start(file: &object::File) -> u64 {
    file.sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
        .map(|s| s.address())
        .min()
        .unwrap_or(0)
}

/// The sorted entry PCs of every function the image's pclntab describes; empty
/// when there is no table.
///
/// The fast inventory walk drops these from its roots. The
/// table names each of them and gives its extent, so the inventory already
/// holds them, and on a PE, where every one also has a `.pdata` record, walking
/// them from there decodes the whole Go text only to re-find the same set.
/// Every other root, cgo's C code included, stays a root.
pub(crate) fn function_entries(file: &object::File) -> Vec<u64> {
    let mut entries: Vec<u64> = recover_go_table(file).0.into_iter().map(|f| f.addr).collect();
    entries.sort_unstable();
    entries.dedup();
    entries
}

/// Every function of the table as `(entry, end, resume)`: the extent the
/// functab gives it and, when it defers a call, where its frame resumes once a
/// deferred call recovers a panic, `_func.deferreturn` (an offset from the
/// entry; 0 when the function defers nothing). The field follows `entry`,
/// `nameoff` and `args` in every layout since go1.12; before that the slot held
/// the legacy frame size (go1.2 to go1.10, unused from go1.6) or the `funcID`
/// (go1.11), either of which can only add a root, and those versions resume
/// after `deferproc`'s call, on the normal flow. `None` when there is no table
/// or a record does not read, so no function's recovery point is known.
pub(crate) fn recovery_points(file: &object::File) -> Option<Vec<(u64, u64, Option<u64>)>> {
    let img = ImageBytes::new(file);
    let (h, _) = recover_go_header(file, &img)?;
    let text_end = functab_end(&img, &h)?;
    if !(1..=2_000_000).contains(&h.nfunc) {
        return None;
    }
    let (entry_w, stride, field) = if h.ver.is_118plus() {
        (4usize, 8usize, 12u64)
    } else {
        let ps = h.ptr_size as usize;
        (ps, 2 * ps, ps as u64 + 8)
    };
    let mut rows: Vec<(u64, u32)> = Vec::with_capacity(h.nfunc as usize);
    for i in 0..h.nfunc as usize {
        let ent = img.read(h.functab_vma.checked_add((i * stride) as u64)?, stride)?;
        let (pc, funcoff) = if h.ver.is_118plus() {
            let entryoff = rd_u32(ent, h.end);
            if entryoff == u32::MAX {
                continue;
            }
            (h.text_start.wrapping_add(u64::from(entryoff)), u64::from(rd_u32(&ent[entry_w..], h.end)))
        } else {
            (rd_ptr(ent, h.ptr_size, h.end), rd_ptr(&ent[entry_w..], h.ptr_size, h.end))
        };
        let record = h.funcdata_base.checked_add(funcoff)?.checked_add(field)?;
        rows.push((pc, rd_u32(img.read(record, 4)?, h.end)));
    }
    rows.sort_unstable_by_key(|&(pc, _)| pc);
    let mut out = Vec::with_capacity(rows.len());
    for (i, &(pc, defer)) in rows.iter().enumerate() {
        let end = rows.get(i + 1).map_or(text_end, |&(next, _)| next).max(pc);
        out.push((pc, end, (defer != 0).then(|| pc.wrapping_add(u64::from(defer)))));
    }
    Some(out)
}

/// Go pclntab function-name recovery pass. Gated on the source language being Go
/// (registered only for `Compiler::Go` in `passes_for`); a strict no-op on every
/// other binary. Emits a [`SymFact`] `{ kind: Function }` per recovered function,
/// committed by the existing symbol arm (which no-ops idempotently if a real
/// `.symtab` name already occupies the address — so a non-stripped Go binary's
/// real symbols still win, and only a *stripped* binary's `sub_<addr>` functions
/// get the recovered name).
#[derive(Clone, Copy, Default)]
pub struct GoPclntabPass;

impl AnalysisPass for GoPclntabPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "gopclntab"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        // Format-neutral: the three formats share the `pcHeader`/`functab` layout. An
        // entry is admitted only inside executable bytes, so a corrupt table cannot
        // mint a function over data.
        let exec = ctx.image.expect("load-time analysis image").executable_ranges();
        let img = ImageBytes::new(ctx.file);
        let Some((h, header_vma)) = recover_go_header(ctx.file, &img) else { return out };
        let text_end = functab_end(&img, &h);
        let mut funcs: Vec<GoFunc> = decode_functions(&img, &h)
            .into_iter().filter(|f| exec_end(&exec, f.addr).is_some()).collect();
        funcs.sort_unstable_by_key(|f| f.addr);
        out.models = kuna_goabi0::model_facts(ctx, &funcs, &h, header_vma);
        if ctx.arch.archid == "x86:LE:64:default:golang"
            && ctx.file.format() == object::BinaryFormat::Elf
        {
            let mut receive = funcs.iter().filter(|f| f.name == "runtime.chanrecv2");
            if let Some(first) = receive.next() {
                if receive.next().is_none() && funcs.iter().filter(|f| f.addr == first.addr).count() == 1 {
                    out.go_chanrecv2 = Some(first.addr);
                }
            }
        }
        let addrs: Vec<u64> = funcs.iter().map(|f| f.addr).collect();
        for (i, f) in funcs.into_iter().enumerate() {
            // The next entry (the functab's closing `etext` for the last function) is
            // this function's real end — the extent the symbol model lacks. It never
            // runs past the extent holding it, so a body cannot swallow an entry in
            // another section or the host code an external link places after Go's.
            let next = addrs.get(i + 1).copied().or(text_end.filter(|&e| e > f.addr));
            let end = next.unwrap_or(u64::MAX);
            let end = end.min(exec_end(&exec, f.addr).unwrap_or(u64::MAX));
            if end > f.addr {
                out.fde_bodies.push((f.addr, end));
            }
            out.symbols.push(SymFact { addr: f.addr, name: f.name, kind: SymKind::Function, origin: crate::kuna_namesource::NameOrigin::new(crate::kuna_namesource::NameSource::DebugInfo) });
        }
        out
    }
}

mod kuna_goabi0;
pub(crate) mod kuna_goabi0_leaf;
pub(crate) mod kuna_gomcall;
mod kuna_gomoduledata;
pub mod kuna_gonoreturn;

#[cfg(test)]
mod tests;
