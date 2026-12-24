//! (kuna `armwalkmode`) The ARM decode mode the Listing walk carries along the
//! control flow it follows from code whose mode the image states, on an image
//! whose metadata paints no mode.
//!
//! A `blx imm` commits `TMode` at its target, and the context database fills
//! that value up to the next point where the mode was set. A stripped image has
//! no such point, so every address above a Thumb helper read as Thumb, and an
//! A32 function placed there decoded as Thumb even when an A32 `bl` called it.
//!
//! The walk starts carrying a mode at an even `e_entry` and at each even
//! function symbol, which the ELF for the ARM architecture makes A32. From an
//! instruction decoded in a carried mode, a branch target and a fall-through
//! keep the mode, and a direct call target takes the mode the call commits
//! there (`blx imm` switches) or else keeps it (`bl`). Every other function
//! entry, and every byte the walk does not reach, reads the database as before,
//! the walk's own `blx` writes included, so code found only through a pointer
//! or a prologue pattern keeps the mode it had.
//!
//! The instruction after a call, or after a user-defined p-code operation such
//! as `svc` or `bkpt`, is where a carried mode can run into another function:
//! one that never comes back is followed by whatever the linker placed next.
//! The walk holds each such address back until the functions its calls reach
//! are walked, so a call target decodes in its call's mode before a
//! fall-through can claim it. An address still undecoded then carries the mode
//! on where the database agrees with it, or where its callee is shown to reach
//! a return (an operation or an indirect call is assumed to come back); a
//! callee never shown to return leaves the address to the database.
//!
//! When the walk ends, each instruction decoded in a carried mode whose span
//! the database holds in another mode is painted with that mode, and the
//! address after each painted run is marked as set, so the decompiler reads the
//! instructions the walk found and a later `blx` write at a run stops at its end.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_sleigh::translate::{ContextCommitRecord, Translate};
use object::{Object, ObjectKind, ObjectSymbol, SymbolKind};

use super::context::ContextPainter;
use super::kuna_insnstore::InstructionStore;
use super::model::FlowType;

const TMODE: &[u8] = b"TMode";

/// The instruction budget for deciding whether a callee can return.
pub(super) const RETURN_SEARCH_LIMIT: usize = 1 << 16;

/// The `TMode` field of the language and the A32 roots, for an image the pass
/// applies to.
pub(super) struct ArmWalkMode {
    field: ModeField,
    roots: BTreeSet<u64>,
}

/// The SLEIGH `TMode` field shared by the object and raw ARM walks.
pub(super) struct ModeField {
    word: usize,
    shift: u32,
    mask: u32,
}

impl ModeField {
    pub(super) fn from_arch(arch: &Architecture) -> Option<Self> {
        let range = arch.with_context_db(|db| db.get_variable(TMODE)).ok()?;
        Some(Self {
            word: usize::try_from(range.get_word()).ok()?,
            shift: u32::try_from(range.get_shift()).ok()?,
            mask: range.get_mask(),
        })
    }

    fn bits(&self) -> u32 {
        self.mask << self.shift
    }

    /// An edge keeps the decoded mode unless its target has a `TMode` commit.
    pub(super) fn successor(&self, at: u64, mode: u32, commits: &[ContextCommitRecord]) -> u32 {
        self.committed(at, commits).unwrap_or(mode)
    }

    /// The `TMode` value `commits` set at `at`, if any.
    pub(super) fn committed(&self, at: u64, commits: &[ContextCommitRecord]) -> Option<u32> {
        let bits = self.bits();
        commits
            .iter()
            .rev()
            .find(|c| {
                c.addr.get_offset() == at
                    && usize::try_from(c.word).ok() == Some(self.word)
                    && c.mask & bits == bits
            })
            .map(|c| (c.value >> self.shift) & self.mask)
    }

    pub(super) fn read_override<'t>(&self, translate: &'t dyn Translate) -> ModeOverride<'t> {
        let saved = translate.set_context_read_override(self.word, 0, 0);
        translate.set_context_read_override(self.word, saved.0, saved.1);
        ModeOverride {
            translate,
            word: self.word,
            bits: self.bits(),
            shift: self.shift,
            saved,
            current: None,
        }
    }

    pub(super) fn get(&self, arch: &Architecture, space: &Rc<AddrSpace>, at: u64) -> u32 {
        arch.with_context_db(|db| self.unpack(db.get_context(&Address::new(Rc::clone(space), at))))
    }

    fn unpack(&self, words: &[u32]) -> u32 {
        (words.get(self.word).copied().unwrap_or(0) >> self.shift) & self.mask
    }
}

/// The instructions one misread function's flow is followed over.
const MAX_MISREAD_INSNS: usize = 4000;

/// The `entries` the context database reads as A32 although the code around them
/// is Thumb: the entry, or one of the two decoded instructions next to it on
/// either side, is in Thumb mode or on an address A32 code cannot have.
///
/// The gap walk reads an address nothing has painted as A32, so in a stripped
/// Thumb image it can accept a Thumb function, or bytes just before one.
pub(crate) fn misread_entries(
    listing: &super::Listing,
    arch: &Architecture,
    space: &Rc<AddrSpace>,
    entries: impl Iterator<Item = u64>,
) -> Vec<u64> {
    let Some(field) = ModeField::from_arch(arch) else { return Vec::new() };
    let a32 = |at: u64| field.get(arch, space, at) == 0;
    let thumb = |at: u64| at & 2 != 0 || !a32(at);
    let before = |at: u64| listing.instruction_before(at).map(|insn| insn.addr);
    let after = |at: u64| listing.next_instruction_start_after(at);
    let beside = |at: u64| {
        std::iter::successors(before(at), |&at| before(at)).take(2).any(thumb)
            || std::iter::successors(after(at), |&at| after(at)).take(2).any(thumb)
    };
    entries.filter(|&at| a32(at) && (at & 2 != 0 || beside(at))).collect()
}

/// The functions of `listing` that only the calls of `misread` functions name.
/// Thumb code read as A32 spells calls to arbitrary addresses.
pub(crate) fn misread_callees(
    listing: &super::Listing,
    arch: &Architecture,
    space: &Rc<AddrSpace>,
    misread: Vec<u64>,
    seeds: &[u64],
) -> BTreeSet<u64> {
    let mut callees = BTreeSet::new();
    let Some(field) = ModeField::from_arch(arch) else { return callees };
    let mut sites = HashSet::new();
    let mut work = misread;
    while let Some(entry) = work.pop() {
        let mut called = Vec::new();
        let mut flow = vec![entry];
        let mut budget = MAX_MISREAD_INSNS;
        while let Some(insn) = flow.pop().and_then(|at| listing.instruction_at(at)) {
            if budget == 0 {
                break;
            }
            if (insn.addr != entry && listing.function_at(insn.addr).is_some()) || !sites.insert(insn.addr) {
                continue;
            }
            budget -= 1;
            called.extend(insn.calls().iter().copied());
            flow.extend(insn.branches().iter().copied().chain(insn.fall_through).filter(|&to| listing.is_instruction_start(to)));
        }
        for callee in called {
            let discovered = listing.function_at(callee).is_some_and(|f| !f.from_symbol);
            if !discovered || seeds.binary_search(&callee).is_ok() || callees.contains(&callee) {
                continue;
            }
            let mut calls = listing.refs_to(callee).iter().filter(|r| r.kind == super::RefKind::Call);
            if calls.all(|r| sites.contains(&r.from)) {
                callees.insert(callee);
                if callee & 2 != 0 && field.get(arch, space, callee) == 0 {
                    work.push(callee);
                }
            }
        }
    }
    callees
}

impl ArmWalkMode {
    /// `Some` for a linked ARM ELF with an even `e_entry`, build attributes that
    /// allow A32, no metadata `TMode` paint (mapping symbol, Thumb function
    /// symbol, Cortex-M vector table, A32 function extent) and no `--isa`.
    pub(super) fn for_object(
        file: &object::File<'_>,
        arch: &Architecture,
        painter: &ContextPainter,
    ) -> Option<ArmWalkMode> {
        if !arch.analysis_armwalkmode
            || arch.input_arm_isa_override
            || file.format() != object::BinaryFormat::Elf
            || file.architecture() != object::Architecture::Arm
            || file.kind() == ObjectKind::Relocatable
            || file.entry() & 1 != 0
            || painter.paints("TMode")
            || crate::loader::kuna_armfloatabi::thumb_only(file)
        {
            return None;
        }
        let roots: BTreeSet<u64> = file
            .symbols()
            .chain(file.dynamic_symbols())
            .filter(|sym| sym.kind() == SymbolKind::Text && sym.is_definition())
            .map(|sym| sym.address())
            .chain(std::iter::once(file.entry()))
            .filter(|&at| at != 0 && at & 1 == 0)
            .collect();
        Some(ArmWalkMode { field: ModeField::from_arch(arch)?, roots })
    }

    /// The per-walk state.
    pub(super) fn begin(&self) -> WalkModes<'_> {
        WalkModes {
            mode: self,
            calls: HashMap::new(),
            decoded: Vec::new(),
            held: Vec::new(),
            returns: ReturnSearch::default(),
        }
    }
}

/// An instruction after a call or an operation, held back until the walk's
/// other work is done.
struct Held {
    at: u64,
    mode: u32,
    callee: Option<u64>,
}

/// The modes one walk has decoded with and the evidence it has collected.
pub(super) struct WalkModes<'a> {
    mode: &'a ArmWalkMode,
    calls: HashMap<u64, u32>,
    decoded: Vec<(u64, u32, u32)>,
    held: Vec<Held>,
    returns: ReturnSearch<u64>,
}

impl WalkModes<'_> {
    /// The carried mode of a function entry: A32 at a root, else its call's.
    pub fn entry(&self, at: u64) -> Option<u32> {
        if self.mode.roots.contains(&at) {
            return Some(0);
        }
        self.calls.get(&at).copied()
    }

    /// The mode `at`, a successor of an instruction decoded in `mode`, takes.
    pub fn successor(&self, at: u64, mode: u32, commits: &[ContextCommitRecord]) -> u32 {
        self.mode.field.successor(at, mode, commits)
    }

    /// Queue a direct call's mode for its target, the first call winning.
    pub fn called(&mut self, target: u64, mode: u32) {
        self.calls.entry(target).or_insert(mode);
    }

    /// Note that `[at, at + len)` decoded in the carried `mode`.
    pub fn decoded(&mut self, at: u64, len: u32, mode: u32) {
        self.decoded.push((at, len, mode));
    }

    /// Hold the instruction at `at` after a call to `callee` (`None` for an
    /// operation or an indirect call), carried in `mode`.
    pub fn hold(&mut self, at: u64, mode: u32, callee: Option<u64>) {
        self.held.push(Held { at, mode, callee });
    }

    /// The held instructions the walk resumes now, in carried mode: those still
    /// undecoded where the database agrees, after an operation or an indirect
    /// call, or after a callee that reaches a return. When none qualifies, all
    /// of them resume under the database's mode.
    pub fn resume(
        &mut self,
        arch: &Architecture,
        space: &Rc<AddrSpace>,
        insns: &InstructionStore,
    ) -> Vec<(u64, Option<u32>)> {
        let held = std::mem::take(&mut self.held);
        let mut resumed = Vec::new();
        let mut no_return = HashSet::new();
        for item in held {
            if insns.contains_key(&item.at) {
                continue;
            }
            let carried = self.database_mode(arch, space, item.at) == item.mode
                || item.callee.is_none_or(|callee| {
                    !no_return.contains(&callee)
                        && (self.reaches_return(callee, insns) || !no_return.insert(callee))
                });
            if carried {
                resumed.push((item.at, Some(item.mode)));
            } else {
                self.held.push(item);
            }
        }
        if resumed.is_empty() {
            resumed = std::mem::take(&mut self.held)
                .into_iter()
                .map(|item| (item.at, None))
                .collect();
        }
        resumed
    }

    fn database_mode(&self, arch: &Architecture, space: &Rc<AddrSpace>, at: u64) -> u32 {
        self.mode.field.get(arch, space, at)
    }

    /// The object walk treats an indirect jump or exhausting the per-callee
    /// search budget as a possible return.
    fn reaches_return(&mut self, entry: u64, insns: &InstructionStore) -> bool {
        let mut budget = RETURN_SEARCH_LIMIT + 1;
        self.returns.find(entry, &mut budget, true, |at, next| {
            let Some(insn) = insns.get(&at) else { return false };
            if return_evidence(insn.flow, true) {
                return true;
            }
            next.extend(insn.branches().iter().copied());
            next.extend(insn.fall_through);
            false
        })
    }

    /// Whether every carried decode is in `mode` and one stretch of the
    /// database holding `mode` covers them all, so there is nothing to paint.
    fn holds_only(&self, arch: &Architecture, space: &Rc<AddrSpace>, mode: u32) -> bool {
        if self.decoded.iter().any(|&(_, _, decoded)| decoded != mode) {
            return false;
        }
        let low = self.decoded.iter().map(|&(at, _, _)| at).min().unwrap_or(0);
        let high = self
            .decoded
            .iter()
            .map(|&(at, len, _)| at.saturating_add(u64::from(len)))
            .max()
            .unwrap_or(0);
        arch.with_context_db_mut(|db| {
            let (words, _, last) = db.get_context_bounds(&Address::new(Rc::clone(space), low));
            self.mode.field.unpack(words) == mode && high.saturating_sub(1) <= last
        })
    }

    /// The read override that makes decodes read a carried mode, until it drops.
    pub fn read_override<'t>(&self, translate: &'t dyn Translate) -> ModeOverride<'t> {
        self.mode.field.read_override(translate)
    }

    /// Paint every span decoded in a carried mode the database holds otherwise,
    /// and mark the mode after each painted run as set, so a later `blx` write
    /// at the run stops at its end.
    pub fn finish(mut self, arch: &Architecture, space: &Rc<AddrSpace>) {
        if self.holds_only(arch, space, 0) {
            return;
        }
        self.decoded.sort_unstable();
        let mut runs: Vec<(u64, u64, u32)> = Vec::new();
        let mut range: Option<(u64, u64, u32)> = None;
        arch.with_context_db_mut(|db| {
            for &(at, len, mode) in &self.decoded {
                let end = at.saturating_add(u64::from(len));
                let (_, last, value) = match range {
                    Some(bounds) if bounds.0 <= at && at <= bounds.1 => bounds,
                    _ => {
                        let (words, first, last) =
                            db.get_context_bounds(&Address::new(Rc::clone(space), at));
                        let bounds = (first, last, self.mode.field.unpack(words));
                        range = Some(bounds);
                        bounds
                    }
                };
                if value == mode && end.saturating_sub(1) <= last {
                    continue;
                }
                match runs.last_mut() {
                    Some(run) if run.1 == at && run.2 == mode => run.1 = end,
                    _ => runs.push((at, end, mode)),
                }
            }
        });
        let at = |offset: u64| Address::new(Rc::clone(space), offset);
        for (start, end, mode) in runs {
            arch.with_context_db_mut(|db| {
                let _ = db.set_variable_region(TMODE, &at(start), &at(end), mode);
                let (words, _, last) = db.get_context_bounds(&at(end));
                let after = self.mode.field.unpack(words);
                if let Some(next) = last.checked_add(1) {
                    let _ = db.set_variable_region(TMODE, &at(end), &at(next), after);
                }
            });
        }
    }
}

/// An indirect branch may return through its target, but does not prove a return.
pub(super) fn return_evidence(flow: FlowType, allow_indirect: bool) -> bool {
    flow.is_terminal || (allow_indirect && flow.is_computed && !flow.is_call)
}

/// Bounded return reachability over a walk's decoded, followable successors.
pub(super) struct ReturnSearch<K> {
    returns: HashSet<K>,
    seen: HashMap<K, usize>,
    search: usize,
    pending: Vec<K>,
}

impl<K> Default for ReturnSearch<K> {
    fn default() -> Self {
        Self { returns: HashSet::new(), seen: HashMap::new(), search: 0, pending: Vec::new() }
    }
}

impl<K: Copy + Eq + std::hash::Hash> ReturnSearch<K> {
    pub(super) fn find(
        &mut self,
        entry: K,
        budget: &mut usize,
        assume_on_limit: bool,
        mut successors: impl FnMut(K, &mut Vec<K>) -> bool,
    ) -> bool {
        if self.returns.contains(&entry) {
            return true;
        }
        self.search = self.search.wrapping_add(1);
        if self.search == 0 || self.seen.len() > RETURN_SEARCH_LIMIT {
            self.seen.clear();
        }
        self.pending.clear();
        self.pending.push(entry);
        while let Some(at) = self.pending.pop() {
            if *budget == 0 {
                if assume_on_limit {
                    self.returns.insert(entry);
                }
                return assume_on_limit;
            }
            if self.seen.insert(at, self.search) == Some(self.search) {
                continue;
            }
            *budget -= 1;
            if successors(at, &mut self.pending) {
                self.returns.insert(entry);
                return true;
            }
        }
        false
    }
}

/// Decodes read the mode last [`set`](ModeOverride::set), or the database's
/// for `None`; dropping it restores the read override it replaced.
pub(super) struct ModeOverride<'t> {
    translate: &'t dyn Translate,
    word: usize,
    bits: u32,
    shift: u32,
    saved: (u32, u32),
    current: Option<u32>,
}

impl ModeOverride<'_> {
    pub fn set(&mut self, mode: Option<u32>) {
        if mode == self.current {
            return;
        }
        let (mask, value) = match mode {
            Some(mode) => (
                self.saved.0 | self.bits,
                (self.saved.1 & !self.bits) | (mode << self.shift),
            ),
            None => self.saved,
        };
        self.translate
            .set_context_read_override(self.word, mask, value);
        self.current = mode;
    }
}

impl Drop for ModeOverride<'_> {
    fn drop(&mut self) {
        self.translate
            .set_context_read_override(self.word, self.saved.0, self.saved.1);
    }
}
