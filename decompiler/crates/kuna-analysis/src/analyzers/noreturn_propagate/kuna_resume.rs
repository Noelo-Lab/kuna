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
//! resumption points as extra roots, or proves the function has none, or refuses
//! (the call keeps its default: it returns) and says why.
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

/// A code range whose throws resume the function at `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) at: u64,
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

/// Intervals sorted by start, with the running maximum of their ends, so a
/// stabbing query visits only the intervals that can hold the point.
#[derive(Debug)]
struct Spans<T> {
    items: Vec<(u64, u64, T)>,
    reach: Vec<u64>,
}

impl<T> Default for Spans<T> {
    fn default() -> Self {
        Spans { items: Vec::new(), reach: Vec::new() }
    }
}

impl<T> Spans<T> {
    fn new(mut items: Vec<(u64, u64, T)>) -> Self {
        items.retain(|&(start, end, _)| start < end);
        items.sort_by_key(|&(start, end, _)| (start, end));
        let mut reach = Vec::with_capacity(items.len());
        let mut most = 0u64;
        for &(_, end, _) in &items {
            most = most.max(end);
            reach.push(most);
        }
        Spans { items, reach }
    }

    /// Call `f` on every interval holding `addr`; false when none does.
    fn stab(&self, addr: u64, mut f: impl FnMut(&T)) -> bool {
        let mut i = self.items.partition_point(|&(start, _, _)| start <= addr);
        let mut hit = false;
        while i > 0 {
            i -= 1;
            if self.reach[i] <= addr {
                break;
            }
            let (_, end, ref item) = self.items[i];
            if addr < end {
                hit = true;
                f(item);
            }
        }
        hit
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
        let mut sites: Vec<(u64, u64, u64)> = extra.iter().map(|s| (s.start, s.end, s.at)).collect();
        for region in regions {
            if let Cover::Sites(list) = &region.cover {
                sites.extend(list.iter().map(|s| (s.start, s.end, s.at)));
            }
            covers.push((region.start, region.end, region.cover));
        }
        Resumption { regions: Spans::new(covers), sites: Spans::new(sites), uncovered, everywhere: None, seh: None }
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

fn build(ctx: &AnalysisCtx, listing: &Listing) -> Resumption {
    let file = ctx.file;
    let mem = Mem::new(file);
    let names = Names::new(ctx, listing);
    let little = file.is_little_endian();
    let ptr = if file.is_64() { 8 } else { 4 };
    let mut regions = Vec::new();
    let mut uncovered: Option<&'static str> = None;
    let mut everywhere: Option<&'static str> = None;
    let mut seh = None;

    if SJLJ.iter().any(|name| names.has(name)) {
        everywhere = Some("the image unwinds with setjmp/longjmp frames, which kuna does not decode");
    }
    let relocatable = matches!(file.kind(), object::ObjectKind::Relocatable);
    if relocatable && file.sections().any(|s| s.name().is_ok_and(holds_unrelocated_tables)) {
        everywhere = everywhere.or(Some("the object's exception tables are not relocated"));
    }

    let frame = ehframe::EhFrame::find(file, &mem);
    if let Some(frame) = &frame {
        if !frame.regions(&mem, ptr, little, &mut regions) {
            uncovered = Some(ehframe::INCOMPLETE);
        }
    }
    match file.format() {
        object::BinaryFormat::Elf if file.architecture() == object::Architecture::Arm => {
            let exec = ctx.image.map(|image| image.executable_ranges()).unwrap_or_default();
            if let Err(reason) = exidx::read(file, &mem, &exec, &mut regions) {
                uncovered = uncovered.or(Some(reason));
            }
        }
        object::BinaryFormat::MachO => {
            if let Err(reason) = unwindinfo::read(file, &mem, frame.as_ref(), ptr, little, &mut regions) {
                uncovered = uncovered.or(Some(reason));
            }
        }
        object::BinaryFormat::Pe | object::BinaryFormat::Coff => {
            match pdata::read(file, ctx.bytes, &mem, &names, &mut regions) {
                pdata::Outcome::Read => {}
                pdata::Outcome::Incomplete(reason) => uncovered = uncovered.or(Some(reason)),
                pdata::Outcome::FrameBased => {
                    seh = Some(x86seh::Frames::new(listing, &names));
                }
                pdata::Outcome::Undecoded => {
                    if PE_HANDLERS.iter().any(|name| names.has(name)) {
                        everywhere = everywhere.or(Some(pdata::UNDECODED));
                    }
                }
            }
        }
        _ => {}
    }

    // Go's recovery points come from its own table and add to whatever the unwind
    // tables say: Go code has no FDE, so its coverage is the unwind tables' too.
    let mut extra = Vec::new();
    if crate::sourcelang::detect_compiler(file, ctx.bytes) == crate::sourcelang::Compiler::Go {
        match crate::pclntab::recovery_points(file) {
            Some(rows) => extra.extend(rows.into_iter().filter_map(|(start, end, at)| Some(Site { start, end, at: at? }))),
            None => everywhere = everywhere.or(Some("its Go recovery points (_func.deferreturn) are not read")),
        }
    }

    let mut resumption = Resumption::from_regions(regions, extra, uncovered);
    resumption.everywhere = everywhere;
    resumption.seh = seh;
    resumption
}

/// A relocatable object section whose words a resumption point is read from
/// only after relocation.
fn holds_unrelocated_tables(name: &str) -> bool {
    [".gcc_except_table", ".ARM.extab", ".xdata", ".pdata", "__gcc_except_tab", "__compact_unwind"]
        .iter()
        .any(|table| name.starts_with(table))
}

/// The end of the executable `(vma, size)` extent holding `addr`: where the
/// last `.ARM.exidx` entry's code ends.
pub(crate) fn exec_end(exec: &[(u64, u64)], addr: u64) -> Option<u64> {
    exec.iter().find(|&&(vma, size)| addr >= vma && addr - vma < size).map(|&(vma, size)| vma + size)
}
