//! (kuna) Where a function resumes after an exception: the roots a no-return
//! proof walks besides the entry.
//!
//! A function that calls `__cxa_throw` on every path can still return. The throw
//! unwinds into the function's own landing pad when the call sits in a `try`
//! block, and the `catch` code there returns normally:
//!
//! ```c++
//! int caught(int x) { try { throw x; } catch (int v) { return v + 1; } }
//! ```
//!
//! The pad is reached by no branch of the function: only the unwinder enters it,
//! at the address the image's exception tables name. A walk from the entry alone
//! sees `call __cxa_throw` (no-return) and nothing after it, and states that
//! `caught` never returns; its callers then lose their own code after the call.
//! So every rule that concludes no-return from a function's code walks these
//! resumption points as extra roots, or proves the function has none. Where the
//! tables do not say, an endless loop is refused (the call keeps its default: it
//! returns) and its C says why; a function whose paths end at a call that does not
//! come back stands (see `closed` in the parent module).
//!
//! This module reads the points from the tables the image's own unwinder reads:
//!
//! - `.eh_frame` (ELF, Mach-O `__eh_frame`, MinGW PE): each FDE's LSDA names the
//!   landing pad of each call-site range ([`lsda`], [`ehframe`]). A function no
//!   FDE covers cannot be unwound into, so it has none.
//! - ARM EHABI `.ARM.exidx`/`.ARM.extab` (32-bit ARM ELF, [`exidx`]): a
//!   `CANTUNWIND` or compact entry has none, a generic entry carries an LSDA.
//! - Mach-O `__unwind_info` ([`unwindinfo`]): an entry whose encoding has
//!   `UNWIND_HAS_LSDA` finds its LSDA in the section's LSDA index; a DWARF-mode
//!   entry names its FDE.
//! - PE `.pdata` (x64, ARM64, ARMNT, [`pdata`]): a function whose unwind data has
//!   no exception handler has none; `__C_specific_handler` scope entries with a
//!   jump target are `__except` blocks; a C++ frame handler whose `FuncInfo`
//!   holds no try block has none.
//! - 32-bit x86 PE ([`x86seh`]): a function that registers an SEH frame through
//!   `fs:[0]`, itself or through an `_SEH_prolog`-style helper, is refused.
//! - Go (`pclntab`): a function that defers a call resumes at its
//!   `_func.deferreturn` when a deferred call recovers a panic.
//!
//! What cannot be decoded is refused: an unknown handler, a C++ try block whose
//! continuation is computed by its catch funclet, setjmp/longjmp exception
//! frames, a record that does not parse. A resumption point here is what the
//! image's tables state; a handler that rewrites a saved context to an arbitrary
//! address is not one any table states.

use std::collections::{BTreeMap, BTreeSet};

use object::{Object, ObjectSection, ObjectSymbol};

use crate::listing::model::Insn;
use crate::listing::Listing;
use crate::pass::AnalysisCtx;

mod ehframe;
mod exidx;
mod lsda;
mod mem;
mod pdata;
mod unwindinfo;
mod x86seh;

#[cfg(test)]
mod tests;

use mem::Mem;
pub(crate) use pdata::TRY_BLOCKS;

/// A code range whose throws resume the function at `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) at: u64,
    /// The pad only cleans up and hands the exception on.
    pub(crate) cleanup: bool,
}

/// What a table says about a throw from inside one of its ranges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Cover {
    /// No throw from the range resumes its function.
    Never,
    /// A throw from inside a site resumes the function at the site's address; a
    /// throw from anywhere else in the range does not resume it.
    Sites(Vec<Site>),
    /// The table does not say, for this reason.
    Unknown(&'static str),
}

/// One table entry: the code range `[start, end)` it describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Region {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) cover: Cover,
}

/// The most intervals one address may lie in. A real table nests a few deep (a
/// `__try` in a `__try`, an FDE beside a compact entry); a crafted one stacks
/// thousands, and its tables are then refused as a whole.
const MAX_DEPTH: u32 = 8;

/// The refusal for tables that put an address in more than [`MAX_DEPTH`] ranges.
const TOO_DEEP: &str = "its exception tables put one address in more ranges than kuna reads";

/// Intervals cut at every start and end into disjoint segments, each naming the
/// intervals that hold it, so a stabbing query is one binary search and visits
/// at most [`MAX_DEPTH`] intervals. `deep` when some segment would hold more;
/// the segments are then left empty.
#[derive(Debug)]
struct Spans<T> {
    items: Vec<(u64, u64, T)>,
    bounds: Vec<u64>,
    offsets: Vec<usize>,
    held: Vec<u32>,
    deep: bool,
}

impl<T> Default for Spans<T> {
    fn default() -> Self {
        Spans { items: Vec::new(), bounds: Vec::new(), offsets: Vec::new(), held: Vec::new(), deep: false }
    }
}

impl<T> Spans<T> {
    fn new(mut items: Vec<(u64, u64, T)>) -> Self {
        items.retain(|&(start, end, _)| start < end);
        items.sort_by_key(|&(start, end, _)| (start, end));
        let mut bounds: Vec<u64> = items.iter().flat_map(|&(start, end, _)| [start, end]).collect();
        bounds.sort_unstable();
        bounds.dedup();
        let cut = |addr: u64| bounds.partition_point(|&b| b < addr);
        let ranges: Vec<(usize, usize)> = items.iter().map(|&(start, end, _)| (cut(start), cut(end))).collect();
        let mut depth = vec![0u32; bounds.len().saturating_sub(1)];
        for &(first, last) in &ranges {
            for d in &mut depth[first..last] {
                if *d == MAX_DEPTH {
                    return Spans { items, deep: true, ..Spans::default() };
                }
                *d += 1;
            }
        }
        let mut offsets = Vec::with_capacity(depth.len() + 1);
        let mut total = 0usize;
        offsets.push(0);
        for &d in &depth {
            total += d as usize;
            offsets.push(total);
        }
        let mut fill = offsets.clone();
        let mut held = vec![0u32; total];
        for (i, &(first, last)) in ranges.iter().enumerate() {
            for segment in first..last {
                held[fill[segment]] = i as u32;
                fill[segment] += 1;
            }
        }
        Spans { items, bounds, offsets, held, deep: false }
    }

    /// Call `f` on every interval holding `addr`; false when none does.
    fn stab(&self, addr: u64, mut f: impl FnMut(&T)) -> bool {
        let Some(segment) = self.bounds.partition_point(|&b| b <= addr).checked_sub(1) else { return false };
        let (Some(&lo), Some(&hi)) = (self.offsets.get(segment), self.offsets.get(segment + 1)) else { return false };
        for &i in &self.held[lo..hi] {
            f(&self.items[i as usize].2);
        }
        lo < hi
    }
}

/// Every resumption point the image's tables state, by code address.
#[derive(Debug, Default)]
pub(crate) struct Resumption {
    regions: Spans<Cover>,
    sites: Spans<u64>,
    /// What an address no region covers gets: `None` is "no resumption point".
    uncovered: Option<&'static str>,
    /// Set over every address, region or not: an image-wide refusal.
    everywhere: Option<&'static str>,
    /// 32-bit x86 PE: the functions that register a frame for their caller.
    seh: Option<x86seh::Frames>,
    catches: bool,
    /// The landing pads the unwind tables say only clean up.
    cleanups: BTreeSet<u64>,
    faults: bool,
}

impl Resumption {
    /// No address has a resumption point (an image without exception frames,
    /// such as a DOS executable).
    pub(crate) fn none() -> Self {
        Self::default()
    }

    /// The points stated by `regions`, `uncovered` being what an address outside
    /// every region gets, plus the `extra` sites a table outside the unwind
    /// tables states (Go's `deferreturn`), which only add points.
    pub(crate) fn from_regions(regions: Vec<Region>, extra: Vec<Site>, uncovered: Option<&'static str>) -> Self {
        let mut covers = Vec::with_capacity(regions.len());
        let mut cleanups = BTreeSet::new();
        let mut catches = uncovered.is_some() || extra.iter().any(|s| !s.cleanup);
        let mut sites: Vec<(u64, u64, u64)> = extra.iter().map(|s| (s.start, s.end, s.at)).collect();
        for region in regions {
            catches |= matches!(region.cover, Cover::Unknown(_));
            if let Cover::Sites(list) = &region.cover {
                catches |= list.iter().any(|s| !s.cleanup);
                cleanups.extend(list.iter().filter(|s| s.cleanup).map(|s| s.at));
                sites.extend(list.iter().map(|s| (s.start, s.end, s.at)));
            }
            covers.push((region.start, region.end, region.cover));
        }
        let (regions, sites) = (Spans::new(covers), Spans::new(sites));
        let everywhere = (regions.deep || sites.deep).then_some(TOO_DEEP);
        Resumption { regions, sites, uncovered, everywhere, seh: None, catches: catches || everywhere.is_some(), cleanups, faults: false }
    }

    /// Read the image's tables (see the module doc).
    pub(crate) fn of_image(ctx: &AnalysisCtx, listing: &Listing) -> Self {
        build(ctx, listing)
    }

    /// Push onto `out` every address a throw from the instruction `insn` at
    /// `vma` resumes its function at. `Err` names why the tables do not tell.
    ///
    /// The unwinder looks a frame up by the address after a call, less one (the
    /// call's last byte), or by a faulting instruction's own address, so both the
    /// first and the last byte of the instruction are looked up.
    pub(crate) fn points(&self, vma: u64, insn: &Insn, out: &mut Vec<u64>) -> Result<(), &'static str> {
        if let Some(reason) = self.everywhere {
            return Err(reason);
        }
        if let Some(seh) = &self.seh {
            if let Some(reason) = seh.registers(insn) {
                return Err(reason);
            }
        }
        let last = vma.saturating_add(u64::from(insn.len.max(1)) - 1);
        self.points_at(vma, out)?;
        if last != vma {
            self.points_at(last, out)?;
        }
        Ok(())
    }

    fn points_at(&self, addr: u64, out: &mut Vec<u64>) -> Result<(), &'static str> {
        let mut unknown = None;
        let covered = self.regions.stab(addr, |cover| {
            if let Cover::Unknown(reason) = cover {
                unknown = unknown.or(Some(*reason));
            }
        });
        if let Some(reason) = unknown {
            return Err(reason);
        }
        if !covered {
            if let Some(reason) = self.uncovered {
                return Err(reason);
            }
        }
        self.sites.stab(addr, |&at| {
            if !out.contains(&at) {
                out.push(at);
            }
        });
        Ok(())
    }

    /// Can some function of the file go on after an exception: a landing pad other
    /// than a cleanup, a recovery point, a registered frame, or a table that does
    /// not say?
    pub(crate) fn catches(&self) -> bool {
        self.catches || self.seh.as_ref().is_some_and(x86seh::Frames::any)
    }

    /// The landing pads that catch only if their code goes on (an Objective-C
    /// `@finally` that returns).
    pub(crate) fn cleanups(&self) -> &BTreeSet<u64> {
        &self.cleanups
    }

    /// Does a fault in plain code raise an exception, as well as a call?
    pub(crate) fn faults(&self) -> bool {
        self.faults
    }

    /// One line for `KUNA_NORETURN_TRACE`: what the image's tables gave.
    pub(crate) fn describe(&self) -> String {
        let (mut never, mut sited) = (0usize, 0usize);
        let mut unknown: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, _, cover) in &self.regions.items {
            match cover {
                Cover::Never => never += 1,
                Cover::Sites(_) => sited += 1,
                Cover::Unknown(reason) => *unknown.entry(reason).or_default() += 1,
            }
        }
        format!(
            "regions {} (none {never}, landing pads {sited}, refused {unknown:?}), points {}, uncovered {:?}, \
             everywhere {:?}, x86 frame helpers {}",
            self.regions.items.len(),
            self.sites.items.len(),
            self.uncovered,
            self.everywhere,
            self.seh.as_ref().map_or(0, x86seh::Frames::helper_count),
        )
    }

    /// Where the table entry that starts at `entry` ends: a function's extent, as
    /// the unwinder sees it. 0 without one.
    pub(crate) fn extent_from(&self, entry: u64) -> u64 {
        let items = &self.regions.items;
        let first = items.partition_point(|&(start, _, _)| start < entry);
        items[first..].iter().take_while(|&&(start, _, _)| start == entry).map(|&(_, end, _)| end).max().unwrap_or(0)
    }

    /// Does the function holding the byte before `addr` end at `addr`, as the
    /// unwinder sees it?
    pub(crate) fn ends_at(&self, addr: u64) -> bool {
        let regions = &self.regions;
        let Some(segment) = regions.bounds.partition_point(|&b| b < addr).checked_sub(1) else { return false };
        let (Some(&lo), Some(&hi)) = (regions.offsets.get(segment), regions.offsets.get(segment + 1)) else { return false };
        regions.held[lo..hi].iter().any(|&i| regions.items[i as usize].1 == addr)
    }

    /// Does any address of `[start, end)` carry a resumption point or a refusal?
    /// The question a rule that walks nothing asks (call-site evidence).
    pub(crate) fn any_in(&self, listing: &Listing, start: u64, end: Option<u64>) -> Option<&'static str> {
        let mut points = Vec::new();
        for (&vma, insn) in listing.instructions_in_range(start, end) {
            match self.points(vma, insn, &mut points) {
                Err(reason) => return Some(reason),
                Ok(()) if !points.is_empty() => return Some(NOT_WALKED),
                Ok(()) => {}
            }
        }
        None
    }
}

/// The refusal once the tables have given [`mem::MAX_RECORDS`] call-site and
/// scope records.
pub(crate) const TOO_MANY: &str = "its exception tables hold more call-site and scope records than kuna reads";

/// The refusal a rule that walks no code gives a function with a resumption point.
pub(crate) const NOT_WALKED: &str = "an exception can resume it inside its body, which this rule does not walk";

/// The refusal for a landing pad the Listing has no instruction at: only the
/// unwinder enters a pad, so no flow the Listing followed may have reached it.
pub(crate) const PAD_NOT_DECODED: &str = "an exception resumes it at a landing pad kuna has not decoded";

/// The names the image gives addresses (imports, their thunks, symbols, the
/// Listing's functions), normalized: leading underscores and a trailing `@N`
/// decoration are dropped.
pub(crate) struct Names {
    by_addr: BTreeMap<u64, Vec<String>>,
    all: BTreeSet<String>,
}

impl Names {
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Names { by_addr: BTreeMap::new(), all: BTreeSet::new() }
    }

    fn new(ctx: &AnalysisCtx, listing: &Listing) -> Self {
        let mut names = Names { by_addr: BTreeMap::new(), all: BTreeSet::new() };
        for sym in crate::loader::format::resolve_imports(ctx.file, ctx.bytes) {
            if let Ok(name) = String::from_utf8(sym.name) {
                names.add(Some(sym.addr), &name);
            }
        }
        for sym in ctx.file.symbols().chain(ctx.file.dynamic_symbols()) {
            if let Ok(name) = sym.name() {
                let addr = (sym.kind() == object::SymbolKind::Text && sym.address() != 0).then(|| sym.address());
                names.add(addr, name);
            }
        }
        for (&entry, function) in listing.functions() {
            if let Some(name) = &function.name {
                names.add(Some(entry), name);
            }
        }
        names
    }

    fn add(&mut self, addr: Option<u64>, raw: &str) {
        let name = normalize(raw);
        if name.is_empty() {
            return;
        }
        if let Some(addr) = addr {
            let list = self.by_addr.entry(addr).or_default();
            if !list.iter().any(|n| n == name) {
                list.push(name.to_string());
            }
        }
        self.all.insert(name.to_string());
    }

    /// The normalized names at `addr`.
    pub(crate) fn at(&self, addr: u64) -> &[String] {
        self.by_addr.get(&addr).map_or(&[], Vec::as_slice)
    }

    /// Does the image name `name` anywhere (normalized)?
    pub(crate) fn has(&self, name: &str) -> bool {
        self.all.contains(name)
    }
}

/// `__imp___C_specific_handler@16` → `C_specific_handler`.
pub(crate) fn normalize(raw: &str) -> &str {
    let name = raw.strip_prefix("__imp_").unwrap_or(raw);
    let name = name.trim_start_matches('_');
    match name.rfind('@') {
        Some(at) if at > 0 && name[at + 1..].bytes().all(|b| b.is_ascii_digit()) && at + 1 < name.len() => &name[..at],
        _ => name,
    }
}

/// The setjmp/longjmp unwinder's entry points: a frame it resumes is reached
/// through a jump buffer, which no table states.
const SJLJ: [&str; 4] = ["Unwind_SjLj_Register", "Unwind_SjLj_Resume", "gxx_personality_sj0", "gcc_personality_sj0"];

/// Handlers whose presence marks frame-based exception handling on a PE
/// machine whose unwind data this module does not decode.
const PE_HANDLERS: [&str; 10] = [
    "C_specific_handler",
    "CxxFrameHandler",
    "CxxFrameHandler2",
    "CxxFrameHandler3",
    "CxxFrameHandler4",
    "except_handler2",
    "except_handler3",
    "except_handler4",
    "except_handler4_common",
    "gxx_personality_seh0",
];

/// Is it a Go image? Its function table says so when the build info is gone.
fn is_go(file: &object::File, bytes: &[u8]) -> bool {
    crate::sourcelang::detect_compiler(file, bytes) == crate::sourcelang::Compiler::Go || crate::pclntab::table_present(file)
}

fn build(ctx: &AnalysisCtx, listing: &Listing) -> Resumption {
    let file = ctx.file;
    let mem = Mem::new(file);
    let names = Names::new(ctx, listing);
    let little = file.is_little_endian();
    let ptr = if file.is_64() { 8 } else { 4 };
    let mut tables = Tables::default();

    if SJLJ.iter().any(|name| names.has(name)) {
        tables.refuse("the image unwinds with setjmp/longjmp frames, which kuna does not decode");
    }
    let relocatable = matches!(file.kind(), object::ObjectKind::Relocatable);
    if relocatable && file.sections().any(|s| s.name().is_ok_and(holds_unrelocated_tables)) {
        tables.refuse("the object's exception tables are not relocated");
    }

    let (frame, eh_uncovered) = eh_frame(file, &mem, ptr, little, &mut tables.regions);
    tables.uncovered = tables.uncovered.or(eh_uncovered);
    let frame_based = platform(file, ctx.bytes, &mem, &names, frame.as_ref(), (ptr, little), &mut tables);
    let seh = frame_based.then(|| x86seh::Frames::new(listing, &names));

    // Go's recovery points come from its own table and add to whatever the unwind
    // tables say: Go code has no FDE, so its coverage is the unwind tables' too.
    let go = is_go(file, ctx.bytes);
    if go {
        match crate::pclntab::recovery_points(file) {
            Some(rows) => {
                tables.extra.extend(rows.into_iter().filter_map(|(start, end, at)| Some(Site { start, end, at: at?, cleanup: false })))
            }
            None => tables.refuse("its Go recovery points (_func.deferreturn) are not read"),
        }
    }

    if let Some(keys) = file.section_by_name("__jump_table") {
        static_keys(file, relocatable, keys.uncompressed_data().as_deref().unwrap_or(&[]), keys.address(), &mut tables);
    }

    let mut resumption = tables.finish(&mem);
    resumption.seh = seh;
    resumption.faults = go || matches!(file.format(), object::BinaryFormat::Pe | object::BinaryFormat::Coff);
    resumption
}

/// The Linux kernel's static keys (`asm goto`). An entry of `__jump_table` names
/// a NOP and the address it jumps to once the key is on, each relative to its own
/// field, so the NOP is one more point the function goes on from. The entry's
/// size varies, and a pair of words that is no entry names no code.
fn static_keys(file: &object::File, relocatable: bool, words: &[u8], base: u64, tables: &mut Tables) {
    if relocatable {
        tables.refuse("the object's static keys are not relocated");
        return;
    }
    let code: Vec<(u64, u64)> = file.sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
        .map(|s| (s.address(), s.address().saturating_add(s.size())))
        .collect();
    let at = |i: usize| {
        let word: [u8; 4] = words.get(i..i + 4)?.try_into().ok()?;
        let offset = if file.is_little_endian() { i32::from_le_bytes(word) } else { i32::from_be_bytes(word) };
        let to = base.wrapping_add(i as u64).wrapping_add_signed(i64::from(offset));
        code.iter().any(|&(start, end)| start <= to && to < end).then_some(to)
    };
    for i in (0..words.len()).step_by(4) {
        if let (Some(start), Some(target)) = (at(i), at(i + 4)) {
            tables.extra.push(Site { start, end: start + 1, at: target, cleanup: true });
        }
    }
}

/// Read the image's platform table into `tables`. A table the reader rejects is
/// the table the unwinder reads, so its rejection refuses every address, one an
/// FDE covers included. True for a 32-bit x86 PE, whose handlers are registered
/// in frames.
fn platform(
    file: &object::File,
    bytes: &[u8],
    mem: &Mem,
    names: &Names,
    frame: Option<&ehframe::EhFrame>,
    (ptr, little): (usize, bool),
    tables: &mut Tables,
) -> bool {
    match file.format() {
        object::BinaryFormat::Elf if file.architecture() == object::Architecture::Arm => {
            if let Err(reason) = exidx::read(file, mem, &mut tables.regions) {
                tables.refuse(reason);
            }
        }
        object::BinaryFormat::MachO => {
            if let Err(reason) = unwindinfo::read(file, mem, frame, ptr, little, &mut tables.regions) {
                tables.refuse(reason);
            }
        }
        object::BinaryFormat::Pe | object::BinaryFormat::Coff => match pdata::read(file, bytes, mem, names, &mut tables.regions) {
            pdata::Outcome::Read => {}
            pdata::Outcome::Incomplete(reason) => tables.refuse(reason),
            pdata::Outcome::FrameBased => return true,
            pdata::Outcome::Undecoded => {
                if PE_HANDLERS.iter().any(|name| names.has(name)) {
                    tables.refuse(pdata::UNDECODED);
                }
            }
        },
        _ => {}
    }
    false
}

/// What the image's readers gave, before it is indexed.
#[derive(Debug, Default)]
struct Tables {
    regions: Vec<Region>,
    extra: Vec<Site>,
    /// The refusal for an address no region covers.
    uncovered: Option<&'static str>,
    /// The refusal for every address of the image.
    everywhere: Option<&'static str>,
}

impl Tables {
    /// Refuse every address of the image, covered by a region or not: a table
    /// the unwinder reads was rejected, or the image unwinds in a way kuna does
    /// not decode.
    fn refuse(&mut self, reason: &'static str) {
        self.everywhere = self.everywhere.or(Some(reason));
    }

    /// The resumption points, and the image-wide refusal: a refusal of the
    /// readers', or the record budget's once the tables spent it. Past the budget
    /// a table that was read whole still stands beside the ones that were not
    /// read, so no region of the image is trusted. A refused image answers every
    /// lookup before any index is read, so none is built.
    fn finish(self, mem: &Mem) -> Resumption {
        let everywhere = self.everywhere.or(mem.exhausted().then_some(TOO_MANY));
        if everywhere.is_some() {
            let mut resumption = Resumption::from_regions(Vec::new(), Vec::new(), self.uncovered);
            resumption.everywhere = everywhere;
            resumption.catches = true;
            return resumption;
        }
        Resumption::from_regions(self.regions, self.extra, self.uncovered)
    }
}

/// Read `.eh_frame` into `regions`, with the refusal for an address no FDE
/// covers: none when the table was read whole, or the image has no `.eh_frame`;
/// a refusal when a record does not parse, or when an ELF image's `.eh_frame`
/// cannot be located (no section table and no `PT_GNU_EH_FRAME`) or its section's
/// bytes cannot be read, since then its FDEs may be there unnamed.
fn eh_frame<'a>(
    file: &'a object::File<'a>,
    mem: &Mem<'a>,
    ptr: usize,
    little: bool,
    regions: &mut Vec<Region>,
) -> (Option<ehframe::EhFrame<'a>>, Option<&'static str>) {
    let frame = ehframe::EhFrame::find(file, mem);
    let uncovered = match &frame {
        Some(frame) if !frame.regions(mem, ptr, little, regions) => Some(ehframe::INCOMPLETE),
        Some(_) => None,
        None if ehframe::unlocated(file) => Some(ehframe::UNLOCATED),
        None if ehframe::unreadable(file) => Some(ehframe::UNREADABLE),
        None => None,
    };
    (frame, uncovered)
}

/// A relocatable object section whose words a resumption point is read from
/// only after relocation.
fn holds_unrelocated_tables(name: &str) -> bool {
    [".gcc_except_table", ".ARM.extab", ".xdata", ".pdata", "__gcc_except_tab", "__compact_unwind"]
        .iter()
        .any(|table| name.starts_with(table))
}

