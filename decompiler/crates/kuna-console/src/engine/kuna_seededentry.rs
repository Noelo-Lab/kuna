//! (kuna `seededentry`) Function entries a caller adds to an image's discovery,
//! and the removal of a function.
//!
//! A declaration alone ([`ConsoleProgram::declare_function`]) lists a function
//! but starts no discovery: the object walk's roots are the load-time oracles,
//! and a headerless image's call sweep seeds only from the load map's entries.
//!
//! A seed without a context is one more root of that discovery. A seed that
//! states SLEIGH processor context (such as `"TMode"` on 32-bit ARM, `"ISA_MODE"`
//! on MIPS16e/microMIPS, or `"vle"` on PowerPC VLE) must not change how the rest
//! of the image decodes, so the commit runs without it and what the image's
//! functions decode is final. The seed is then walked in its own context
//! ([`kuna_analysis::listing::kuna_seedflow`]) over the code no function holds,
//! plus the function at the seed itself when the image reads it in another
//! context.

use super::*;

use kuna_analysis::listing::kuna_seedflow::{
    CodeCover, SeedFlow, SeedImage, context_runs, merge_spans, seed_flow,
};
use kuna_analysis::pass::SymKind;

/// A function entry handed to [`ConsoleProgram::seed_function`].
///
/// Build directly from an [`Address`] (`EntrySeed::new(addr)` or
/// `prog.seed_function(addr)`) when the image's own decode context applies, or
/// attach SLEIGH processor-context overrides with [`Self::context`] (for
/// example `"TMode"` on 32-bit ARM, `"ISA_MODE"` on MIPS16e/microMIPS, or
/// `"vle"` on PowerPC VLE).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntrySeed {
    addr: Address,
    context: BTreeMap<String, u32>,
}

impl EntrySeed {
    /// Seed discovery at `addr` using the image's existing decode context.
    pub fn new(addr: Address) -> Self {
        Self { addr, context: BTreeMap::new() }
    }

    /// Assert a SLEIGH processor-context variable value at the entry and across
    /// the same-context flow reachable from it (for example `"TMode"` on 32-bit
    /// ARM, `"ISA_MODE"` on MIPS16e/microMIPS, or `"vle"` on PowerPC VLE).
    /// Setting the same variable more than once keeps the last value.
    pub fn context(mut self, var: impl Into<String>, value: u32) -> Self {
        self.context.insert(var.into(), value);
        self
    }

    /// The entry address.
    pub fn addr(&self) -> &Address {
        &self.addr
    }

    /// The SLEIGH processor-context overrides asserted for this entry.
    pub fn contexts(&self) -> impl Iterator<Item = (&str, u32)> + '_ {
        self.context.iter().map(|(var, &value)| (var.as_str(), value))
    }
}

impl From<Address> for EntrySeed {
    fn from(addr: Address) -> Self {
        Self::new(addr)
    }
}

/// One bounded SLEIGH context paint produced by a seeded entry's context walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeededPaint {
    pub var: String,
    pub addr: u64,
    pub end: u64,
    pub value: u32,
}

/// One entry [`ConsoleProgram::seed_function`] seeded.
#[derive(Debug, Clone, Default)]
pub(super) struct SeededFunction {
    vma: u64,
    /// Explicit SLEIGH processor-context overrides asserted by this seed.
    context: BTreeMap<String, u32>,
    /// Waits for the analysis commit.
    pending: bool,
    /// Bounded context paints produced by the seed's walk.
    paints: Vec<SeededPaint>,
    /// The entries the seed added to the inventory.
    added: BTreeSet<u64>,
}

/// Everything [`ConsoleProgram::seed_function`] keeps.
#[derive(Default)]
pub(super) struct Seeds {
    /// In the order they were seeded.
    list: Vec<SeededFunction>,
    /// The image's own context under the seeds' paints, so seeds removed in any
    /// order restore it.
    base: SeededBaseContext,
    /// The analysis commit has run.
    committed: bool,
    /// The instruction spans the commit's object walk decoded.
    pub(super) walked: Vec<(u64, u64)>,
    /// What the image's own functions decode, by their entries and the protected
    /// variables, kept for the seeds that follow the commit.
    cover: Option<(Vec<u64>, BTreeSet<String>, CodeCover)>,
}

impl Seeds {
    /// Whether a seed that states a context waits for the commit.
    pub(super) fn pending_context(&self) -> bool {
        self.list.iter().any(|seed| seed.pending && !seed.context.is_empty())
    }
}

/// Pre-seed runs for one SLEIGH context variable across the union of bytes
/// currently covered by active seeds, stored as sorted, disjoint
/// `start -> (end, value)` entries.
#[derive(Debug, Default)]
struct SeededBaseVar {
    runs: BTreeMap<u64, (u64, u32)>,
}

impl SeededBaseVar {
    /// Record pre-seed runs for every sub-span of `[start, end)` not already
    /// present in `self.runs`.
    fn record_missing_span<F>(&mut self, start: u64, end: u64, mut read_runs: F)
    where
        F: FnMut(u64, u64) -> Vec<(u64, u64, u32)>,
    {
        if start >= end {
            return;
        }
        for (gap_lo, gap_hi) in self.missing_gaps(start, end) {
            for (lo, hi, value) in read_runs(gap_lo, gap_hi) {
                if lo < hi {
                    self.runs.insert(lo, (hi, value));
                }
            }
        }
    }

    /// Sub-spans of `[start, end)` not covered by any run in `self.runs`.
    fn missing_gaps(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        let mut gaps = Vec::new();
        let mut cur = start;
        if let Some((_, &(r_end, _))) = self.runs.range(..=cur).next_back() {
            if r_end > cur {
                cur = r_end.min(end);
            }
        }
        for (&r_start, &(r_end, _)) in self.runs.range(cur..end) {
            if r_start > cur {
                gaps.push((cur, r_start));
            }
            if r_end > cur {
                cur = r_end.min(end);
            }
            if cur >= end {
                break;
            }
        }
        if cur < end {
            gaps.push((cur, end));
        }
        gaps
    }

    /// Every base run covering `[start, end)`, clipped to `[start, end)`.
    fn runs_for_span(&self, start: u64, end: u64) -> Vec<(u64, u64, u32)> {
        let mut out = Vec::new();
        if start >= end {
            return out;
        }
        if let Some((&r_start, &(r_end, value))) = self.runs.range(..=start).next_back() {
            let lo = r_start.max(start);
            let hi = r_end.min(end);
            if lo < hi {
                out.push((lo, hi, value));
            }
        }
        for (&r_start, &(r_end, value)) in self.runs.range(start.saturating_add(1)..end) {
            let hi = r_end.min(end);
            if r_start < hi {
                out.push((r_start, hi, value));
            }
        }
        out
    }

    /// Drop any sub-spans no longer covered by `spans`.
    fn retain_spans(&mut self, mut spans: Vec<(u64, u64)>) {
        if spans.is_empty() {
            self.runs.clear();
            return;
        }
        spans.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
        for (start, end) in spans {
            if let Some(last) = merged.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            merged.push((start, end));
        }
        let old = std::mem::take(&mut self.runs);
        let mut idx = 0;
        for (r_start, (r_end, value)) in old {
            while idx < merged.len() && merged[idx].1 <= r_start {
                idx += 1;
            }
            let mut j = idx;
            while j < merged.len() && merged[j].0 < r_end {
                let lo = r_start.max(merged[j].0);
                let hi = r_end.min(merged[j].1);
                if lo < hi {
                    self.runs.insert(lo, (hi, value));
                }
                j += 1;
            }
        }
    }
}

/// Pre-seed context runs per SLEIGH context variable across the union of bytes
/// currently covered by active seeds.
///
/// Tracking one shared base layer per variable rather than per-seed snapshots
/// means overlapping seeds (such as two callers sharing a direct callee)
/// removed in any order restore the true pre-seed context instead of another
/// seed's paint.
#[derive(Debug, Default)]
pub(super) struct SeededBaseContext {
    vars: BTreeMap<String, SeededBaseVar>,
}

impl SeededBaseContext {
    /// Record pre-seed runs for every `(var, [addr, end))` in `paints` not
    /// already present in `self.vars`.
    fn record_missing<F>(&mut self, paints: &[SeededPaint], mut read_runs: F)
    where
        F: FnMut(&str, u64, u64) -> Vec<(u64, u64, u32)>,
    {
        for paint in paints {
            let entry = self.vars.entry(paint.var.clone()).or_default();
            entry.record_missing_span(paint.addr, paint.end, |lo, hi| read_runs(&paint.var, lo, hi));
        }
    }

    /// Every base paint covering `paints`, clipped to each paint span.
    fn paints_for(&self, paints: &[SeededPaint]) -> Vec<SeededPaint> {
        let mut out = Vec::new();
        for paint in paints {
            let Some(base) = self.vars.get(&paint.var) else { continue };
            for (lo, hi, value) in base.runs_for_span(paint.addr, paint.end) {
                out.push(SeededPaint { var: paint.var.clone(), addr: lo, end: hi, value });
            }
        }
        out
    }

    /// Drop any sub-spans no longer covered by any active seed.
    fn retain_covered(&mut self, seeds: &[SeededFunction]) {
        let mut by_var: BTreeMap<&str, Vec<(u64, u64)>> = BTreeMap::new();
        for seed in seeds {
            for paint in &seed.paints {
                if paint.addr < paint.end {
                    by_var.entry(paint.var.as_str()).or_default().push((paint.addr, paint.end));
                }
            }
        }
        self.vars.retain(|var, base| match by_var.remove(var.as_str()) {
            Some(spans) => {
                base.retain_spans(spans);
                !base.runs.is_empty()
            }
            None => false,
        });
    }
}

impl ConsoleProgram {
    /// Add the function at `seed`'s address (in the default code space) to the
    /// inventory, keeping any name or extent it has, and to the discovery
    /// [`Self::commit_pending_analysis`] runs. Answers its name so far.
    ///
    /// Pass an [`Address`] directly (`prog.seed_function(addr)`) to read the
    /// entry as the image does: it becomes a root of the object walk or of a
    /// headerless image's call sweep, so its calls can set the mode of other code
    /// as any root's can. Attach [`EntrySeed::context`] overrides to
    /// state its processor context. The commit then runs as if the seed were not
    /// there, and what the image's functions decode stays as it is. The seed is
    /// walked afterwards, along direct calls, branches and fall-through, and adds
    /// only code no function decodes. When the image reads the seed's own address
    /// in another context, the seed takes over that function up to the next
    /// function start. A walk that decodes nothing only lists the entry.
    ///
    /// Seeds with a context make the commit take 1.1 to 1.7 times the instructions
    /// it takes without them (measured on four ARM and MIPS images up to 10 MB),
    /// plus the walk of the code they add. Seeds without one cost no second walk.
    ///
    /// Seeded before the commit, the entry is listed by the commit. Seeded after
    /// it, the entry is listed and its context painted at once, but the
    /// functions it calls are not listed.
    ///
    /// An unknown context variable, a value too wide for it, and an address
    /// outside the code space are errors that change nothing.
    pub fn seed_function(&mut self, seed: impl Into<EntrySeed>) -> KunaResult<String> {
        let _load = self.arch().load_scope();
        let seed = seed.into();
        let Some(code_space) = self.arch().manage().get_default_code_space().cloned() else {
            return Err(KunaError::lowlevel("seed_function: program has no default code space"));
        };
        let Some(addr_space) = seed.addr.get_space() else {
            return Err(KunaError::lowlevel("seed_function: address has no address space"));
        };
        if !Rc::ptr_eq(addr_space, &code_space) {
            return Err(KunaError::lowlevel(
                "seed_function: address is not in the default code space",
            ));
        }
        let vma = self.isa_bit_cleared(seed.addr.get_offset());
        if vma >= code_space.get_highest() {
            return Err(KunaError::lowlevel(format!(
                "seed_function: address {vma:#x} is past the end of the code space",
            )));
        }
        for (var, &value) in &seed.context {
            let bits = self
                .arch()
                .with_context_db(|db| db.get_variable(var.as_bytes()))
                .map_err(|_| {
                    KunaError::lowlevel(format!(
                        "seed_function: context variable {var:?} is not defined for target {}",
                        self.description(),
                    ))
                })?;
            let mask = bits.get_mask();
            if value & !mask != 0 {
                return Err(KunaError::lowlevel(format!(
                    "seed_function: value {value:#x} exceeds width of context variable {var:?} (max {mask:#x})",
                )));
            }
        }
        crate::jump_targets::require_declaration_keeps_cases(
            self,
            PendingFunction { entry: vma, size: None },
        )
        .map_err(|reason| {
            KunaError::lowlevel(format!("seed_function: cannot seed {vma:#x}: {reason}"))
        })?;
        if !self.seeded.committed && self.analysis_code_space.is_some() {
            self.unseed(vma)?;
            self.seeded.list.push(SeededFunction {
                vma,
                context: seed.context,
                pending: true,
                ..SeededFunction::default()
            });
            let addr = Address::new(code_space, vma);
            return Ok(self
                .odd_entry_name(vma)
                .or_else(|| self.function_symbol_name(&addr))
                .unwrap_or_else(|| self.arch().name_function(&addr)));
        }
        let flow = self.walk_seeds(&[(vma, &seed.context)])?.pop().unwrap_or_default();
        let mut added = self.unseed(vma)?.map(|prior| prior.added).unwrap_or_default();
        if !self.listed_entries().contains(&vma) {
            added.insert(vma);
        }
        let name = self.list_seed(vma)?;
        let paints = self.paint_seed(flow.paints)?;
        self.seeded.list.push(SeededFunction {
            vma,
            context: seed.context,
            pending: false,
            paints,
            added,
        });
        Ok(name)
    }

    /// Make every waiting seed that states no context a root of the discovery
    /// the commit is about to run.
    pub(super) fn root_plain_seeds(&mut self) {
        let roots: Vec<u64> = self
            .seeded
            .list
            .iter()
            .filter(|seed| seed.pending && seed.context.is_empty())
            .map(|seed| seed.vma)
            .collect();
        if roots.is_empty() {
            return;
        }
        if self.container == ProgramContainer::Raw {
            let Some(code_space) = self.analysis_code_space.clone() else { return };
            let mask = self.isa_mask();
            for vma in roots {
                if !self.pending_synthetic_entries.iter().any(|at| at.get_offset() & mask == vma) {
                    self.pending_synthetic_entries.push(Address::new(Rc::clone(&code_space), vma));
                }
            }
        } else {
            self.arch_mut().kuna_seeded_entries = roots;
        }
    }

    /// List the seeds the commit left waiting, then walk each one that states a
    /// context over the image as committed.
    pub(super) fn apply_pending_seeds(&mut self) -> KunaResult<()> {
        self.seeded.committed = true;
        if !self.seeded.list.iter().any(|seed| seed.pending) {
            return Ok(());
        }
        let _load = self.arch().load_scope();
        self.arch_mut().kuna_seeded_entries.clear();
        let mut seeds = std::mem::take(&mut self.seeded.list);
        for seed in &mut seeds {
            seed.pending = false;
            if seed.context.is_empty() {
                self.list_seed(seed.vma)?;
            }
        }
        // Every walk reads the image without the seeds, so all of them run
        // before the first one paints or lists anything.
        let listed = self.listed_entries();
        let stated: Vec<usize> = (0..seeds.len()).filter(|&at| !seeds[at].context.is_empty()).collect();
        let walks: Vec<_> = stated.iter().map(|&at| (seeds[at].vma, &seeds[at].context)).collect();
        let flows = self.walk_seeds(&walks)?;
        self.seeded.cover = None;
        let mut called = BTreeSet::new();
        for (at, flow) in stated.into_iter().zip(flows) {
            let seed = &mut seeds[at];
            self.list_seed(seed.vma)?;
            seed.paints = self.paint_seed(flow.paints)?;
            let mut callees = flow.callees;
            callees.retain(|vma| !listed.contains(vma));
            self.drop_discovered_by_boundaries(&mut callees);
            called.extend(callees.iter().copied());
            seed.added = callees.into_iter().collect();
            if !listed.contains(&seed.vma) {
                seed.added.insert(seed.vma);
            }
        }
        for vma in called {
            if !seeds.iter().any(|seed| seed.vma == vma) {
                self.list_callee(vma)?;
            }
        }
        self.seeded.list = seeds;
        self.declared_revision = next_revision();
        self.callwide_changed();
        Ok(())
    }

    /// Remove the function entered at engine VMA `vma`: its symbol, every
    /// inventory name, lazy entry, and pending synthetic or pre-commit analysis
    /// entry at the address, its measured raw flow end and loader size records,
    /// and what [`Self::declare_function`] and [`Self::seed_function`] recorded
    /// for it, so the function before it reaches as far as if `vma` were no
    /// entry. A seed's context is undone where no other seed states one, and the
    /// callees only that seed added go with it. Called before
    /// [`Self::commit_pending_analysis`], it drops any matching pending or seeded
    /// entry, though discovery from other roots may still rediscover a called
    /// target. Answers whether a function was there.
    pub fn remove_function(&mut self, vma: u64) -> KunaResult<bool> {
        let _load = self.arch().load_scope();
        let mask = self.isa_mask();
        let has_isa_bit = mask == !1;
        let vma = vma & mask;
        let Some(space) = self.arch().manage().get_default_code_space().cloned() else {
            return Ok(false);
        };
        let addr = Address::new(Rc::clone(&space), vma);
        let mut found = false;
        // Loader STT_FUNC symbols on ARM Thumb and MIPS16/microMIPS retain bit
        // 0 in `symboltab`, so clear both even and odd addresses when the ISA
        // uses an LSB mode bit.
        let mut remove_symboltab_at = |at: &Address| {
            let mut removed = false;
            while let Some((sid, _)) = self.arch().symboltab.find_function_across_scopes(at) {
                self.arch_mut().symboltab.remove_symbol(sid);
                removed = true;
            }
            removed
        };
        found |= remove_symboltab_at(&addr);
        let odd_addr = has_isa_bit.then(|| Address::new(Rc::clone(&space), vma | 1));
        if let Some(odd) = &odd_addr {
            found |= remove_symboltab_at(odd);
        }
        let before_syms = self.symbols.len();
        self.symbols.retain(|s| {
            !s.addr.get_space().is_some_and(|s_space| {
                Rc::ptr_eq(s_space, &space) && (s.addr.get_offset() & mask) == vma
            })
        });
        if self.symbols.len() != before_syms {
            found = true;
            self.anonymous_symbols.take();
        }
        let before_anon = self.anonymous_entries.len();
        self.anonymous_entries.retain(|&(entry, _)| (entry & mask) != vma);
        if self.anonymous_entries.len() != before_anon {
            found = true;
            self.anonymous_symbols.take();
            self.symbols.revision = next_revision();
        }
        found |= self.arch_mut().remove_lazy_entry_start(vma);
        if has_isa_bit {
            found |= self.arch_mut().remove_lazy_entry_start(vma | 1);
        }
        let before_pending = self.pending_synthetic_entries.len();
        self.pending_synthetic_entries.retain(|a| (a.get_offset() & mask) != vma);
        if self.pending_synthetic_entries.len() != before_pending {
            found = true;
        }
        self.pending_entry_names.retain(|&offset, _| (offset & mask) != vma);
        self.pending_table_names.retain(|&offset, _| (offset & mask) != vma);
        if self
            .pending_entry_thumb
            .as_ref()
            .is_some_and(|pending| (pending.entry & mask) == vma)
        {
            self.pending_entry_thumb = None;
            found = true;
        }
        for (_, out) in &mut self.pending_analysis {
            let before_entries = out.entries.len();
            out.entries.retain(|&entry| (entry & mask) != vma);
            found |= out.entries.len() != before_entries;
            let before_fn_syms = out.symbols.len();
            out.symbols.retain(|sym| !(sym.kind == SymKind::Function && (sym.addr & mask) == vma));
            found |= out.symbols.len() != before_fn_syms;
            let before_cpp_syms = out.cpp_dwarf.symbols.len();
            out.cpp_dwarf
                .symbols
                .retain(|sym| !(sym.kind == SymKind::Function && (sym.addr & mask) == vma));
            found |= out.cpp_dwarf.symbols.len() != before_cpp_syms;
            out.cpp_dwarf.locals.retain(|l| (l.func_addr & mask) != vma);
            out.cpp_dwarf.prototypes.retain(|&(entry, _)| (entry & mask) != vma);
            out.entry_names.retain(|&(entry, _)| (entry & mask) != vma);
            out.fid_names.retain(|m| (m.addr & mask) != vma);
            out.noreturn.retain(|fact| fact.addr == 0 || (fact.addr & mask) != vma);
            out.fde_bodies.retain(|&(lo, _)| (lo & mask) != vma);
            out.fde_interior_entries.retain(|&entry| (entry & mask) != vma);
            out.prototypes_at.retain(|&(entry, _)| (entry & mask) != vma);
            out.main_decl_at.retain(|&(entry, _)| (entry & mask) != vma);
            out.locals.retain(|l| (l.func_addr & mask) != vma);
            out.tracked_regs.retain(|r| (r.func_addr & mask) != vma);
            out.entry_tracks.retain(|r| (r.func_addr & mask) != vma);
        }
        self.dwarf_locals.retain(|(func_addr, ..)| (*func_addr & mask) != vma);
        self.pending_prototype_entries.remove(&addr);
        if let Some(odd) = &odd_addr {
            self.pending_prototype_entries.remove(odd);
        }
        self.loader_aliases.remove(&vma);
        if has_isa_bit {
            self.loader_aliases.remove(&(vma | 1));
        }
        if let Ok(at) = self.loader_function_entries.binary_search(&vma) {
            self.loader_function_entries.remove(at);
        }
        if let Some(ends) = &mut self.flow_ends {
            ends.remove(&vma);
            if has_isa_bit {
                ends.remove(&(vma | 1));
            }
        }
        let mut declared_changed = self.declared_entries.remove(&vma);
        declared_changed |= self.declared_extents.remove(&vma).is_some();
        declared_changed |= self.declared_bytes.remove(&vma).is_some();
        declared_changed |= self.declared_names.remove(&vma).is_some();
        if has_isa_bit {
            let odd = vma | 1;
            declared_changed |= self.declared_entries.remove(&odd);
            declared_changed |= self.declared_extents.remove(&odd).is_some();
            declared_changed |= self.declared_bytes.remove(&odd).is_some();
            declared_changed |= self.declared_names.remove(&odd).is_some();
        }
        found |= declared_changed;
        if let Some(seed) = self.unseed(vma)? {
            found = true;
            for callee in seed.added.into_iter().filter(|&callee| callee != vma) {
                let kept = self.declared_entries.contains(&callee)
                    || self.seeded.list.iter().any(|other| other.added.contains(&callee));
                if !kept {
                    self.remove_function(callee)?;
                }
            }
        }
        let arch = self.arch_mut();
        if arch.func_sizes.iter().any(|&(at, _)| at & mask == vma) {
            Rc::make_mut(&mut arch.func_sizes).retain(|&(at, _)| at & mask != vma);
            found = true;
        }
        let before_bodies = arch.kuna_function_bodies.len();
        arch.kuna_function_bodies.retain(|&(lo, _)| lo & mask != vma);
        found |= arch.kuna_function_bodies.len() != before_bodies;
        if let Some(scan) = arch.kuna_float_scan.as_mut() {
            if scan.seeds.iter().any(|&seed| seed & mask == vma) {
                let mut updated = (**scan).clone();
                updated.seeds.retain(|&seed| seed & mask != vma);
                *scan = Rc::new(updated);
                arch.kuna_float_globals = None;
            }
        }
        if found {
            arch.kuna_call_entries = Rc::default();
            self.declared_revision = next_revision();
            self.callwide_changed();
        }
        Ok(found)
    }

    /// The name the function symbol at `addr` carries.
    fn function_symbol_name(&self, addr: &Address) -> Option<String> {
        let (sym, _) = self.arch().symboltab.find_function_across_scopes(addr)?;
        Some(self.arch().symboltab.symbol(sym).get_display_name().to_string())
    }

    /// The name a function at `vma`'s odd address has, where bit 0 is a mode bit
    /// ([`Self::declare_function`] keeps an odd MIPS address).
    fn odd_entry_name(&self, vma: u64) -> Option<String> {
        if self.isa_mask() != !1 {
            return None;
        }
        let odd = Address::new(self.arch().manage().get_default_code_space().cloned()?, vma | 1);
        self.declared_names.get(&(vma | 1)).cloned().or_else(|| {
            self.function_symbol_name(&odd).filter(|name| !is_generic_placeholder_name(name))
        })
    }

    /// Every entry of the inventory, without its mode bit.
    fn listed_entries(&self) -> BTreeSet<u64> {
        self.function_entries().map(|(_, at)| self.isa_bit_cleared(at.get_offset())).collect()
    }

    /// Declare the seed at `vma`, moving the name and extent of an entry at its
    /// odd address onto it.
    fn list_seed(&mut self, vma: u64) -> KunaResult<String> {
        let Some(space) = self.arch().manage().get_default_code_space().cloned() else {
            return Err(KunaError::lowlevel("seed_function: program has no default code space"));
        };
        let name = self.odd_entry_name(vma);
        let mut extent = self.declared_extent(vma);
        let odd = vma | 1;
        if self.isa_mask() == !1 && self.function_entries().any(|(_, at)| at.get_offset() == odd) {
            if extent == 0 {
                extent = self.declared_extent(odd);
            }
            self.declared_entries.remove(&odd);
            self.declared_extents.remove(&odd);
            self.declared_bytes.remove(&odd);
            self.declared_names.remove(&odd);
            let odd_addr = Address::new(Rc::clone(&space), odd);
            while let Some((sym, _)) = self.arch().symboltab.find_function_across_scopes(&odd_addr) {
                self.arch_mut().symboltab.remove_symbol(sym);
            }
            self.symbols.retain(|s| s.addr != odd_addr);
            self.anonymous_symbols.take();
        }
        self.declare_function(Address::new(space, vma), name.as_deref(), extent)
    }

    /// List the function a seed's walk calls at `vma`, as the commit lists a
    /// discovered one.
    fn list_callee(&mut self, vma: u64) -> KunaResult<()> {
        let Some(space) = self.arch().manage().get_default_code_space().cloned() else {
            return Ok(());
        };
        let addr = Address::new(space, vma);
        let name = match self.function_symbol_name(&addr) {
            Some(name) => name,
            None => {
                let arch = self.arch_mut();
                let name = arch.name_function(&addr);
                let type_code = arch.types().get_type_code()?;
                let min_size = arch.min_funcsymbol_size;
                if let Some(global) = arch.symboltab.get_global_scope() {
                    arch.symboltab.add_function(global, &addr, &name, min_size, type_code)?;
                }
                name
            }
        };
        self.register_symbol(&name, addr);
        Ok(())
    }

    /// What each `(entry, context)` seed adds to the image without any seed.
    fn walk_seeds(&mut self, seeds: &[(u64, &BTreeMap<String, u32>)]) -> KunaResult<Vec<SeedFlow>> {
        let Some(code_space) = self.arch().manage().get_default_code_space().cloned() else {
            return Ok(Vec::new());
        };
        let mut vars: BTreeSet<String> =
            seeds.iter().flat_map(|(_, context)| context.keys().cloned()).collect();
        if vars.is_empty() {
            return Ok(Vec::new());
        }
        vars.extend(self.seeded.list.iter().flat_map(|seed| seed.context.keys().cloned()));
        let ranges = self.seed_code_ranges();
        let mask = self.isa_mask();
        let mut noreturn: Vec<u64> = self
            .function_entries()
            .filter(|(_, addr)| self.arch().symboltab.function_is_no_return_across_scopes(addr))
            .map(|(_, addr)| addr.get_offset() & mask)
            .collect();
        noreturn.sort_unstable();
        noreturn.dedup();
        let added: BTreeSet<u64> =
            self.seeded.list.iter().flat_map(|seed| seed.added.iter().copied()).collect();
        let mut entries: Vec<u64> = self
            .function_entries_executable()
            .iter()
            .map(|entry| entry.addr.get_offset() & mask)
            .filter(|entry| !added.contains(entry))
            .collect();
        entries.sort_unstable();
        entries.dedup();
        let arch = self.arch.base().expect("Architecture base present after bootstrap");
        let _image_context = arch.translate().context_scope();
        for seed in &self.seeded.list {
            self.paint_seeded(&self.seeded.base.paints_for(&seed.paints))?;
        }
        let image =
            SeedImage { arch, code_space: &code_space, ranges: &ranges, noreturn: &noreturn };
        if self.seeded.cover.as_ref().is_none_or(|(at, over, _)| *at != entries || !vars.is_subset(over)) {
            let over: Vec<&str> = vars.iter().map(String::as_str).collect();
            let cover = CodeCover::build(&image, &entries, &over, self.seeded.walked.clone())?;
            self.seeded.cover = Some((entries, vars, cover));
        }
        let (_, _, cover) = self.seeded.cover.as_ref().expect("the cover was just built");
        seeds.iter().map(|&(vma, context)| seed_flow(&image, cover, vma, context)).collect()
    }

    /// The executable sections (or segments, on a sectionless image), ascending
    /// and disjoint, without any declared vector-table span.
    fn seed_code_ranges(&self) -> Vec<(u64, u64)> {
        let code = |parts: Vec<(u64, u64, u32)>| -> Vec<(u64, u64)> {
            parts
                .into_iter()
                .filter(|(_, _, flags)| {
                    flags & section_flags::CODE != 0 && flags & section_flags::NOLOAD == 0
                })
                .map(|(addr, size, _)| (addr, addr.saturating_add(size)))
                .collect()
        };
        let mut ranges = code(self.sections());
        if ranges.is_empty() {
            ranges = code(self.segments());
        }
        let mut ranges = subtract_spans(ranges, &self.raw_excluded_spans);
        merge_spans(&mut ranges);
        ranges
    }

    /// Paint a seed's walk over the image, keeping what the image held there.
    fn paint_seed(&mut self, paints: Vec<(String, u64, u64, u32)>) -> KunaResult<Vec<SeededPaint>> {
        let paints: Vec<SeededPaint> = paints
            .into_iter()
            .map(|(var, addr, end, value)| SeededPaint { var, addr, end, value })
            .collect();
        if let Some(code_space) = self.arch().manage().get_default_code_space().cloned() {
            let arch = self.arch.base().expect("Architecture base present after bootstrap");
            self.seeded.base.record_missing(&paints, |var, lo, hi| {
                context_runs(arch, &code_space, var.as_bytes(), lo, hi).unwrap_or_default()
            });
        }
        self.paint_seeded(&paints)?;
        Ok(paints)
    }

    /// Forget the seed at `vma`, putting back the image's context under its
    /// paints and then the paints of every other seed.
    fn unseed(&mut self, vma: u64) -> KunaResult<Option<SeededFunction>> {
        let Some(at) = self.seeded.list.iter().position(|seed| seed.vma == vma) else {
            return Ok(None);
        };
        let seed = self.seeded.list.remove(at);
        if !seed.paints.is_empty() {
            self.paint_seeded(&self.seeded.base.paints_for(&seed.paints))?;
            self.seeded.base.retain_covered(&self.seeded.list);
            for other in &self.seeded.list {
                self.paint_seeded(&other.paints)?;
            }
        }
        Ok(Some(seed))
    }

    /// Write bounded `paints` to the context database.
    fn paint_seeded(&self, paints: &[SeededPaint]) -> KunaResult<()> {
        let Some(code_space) = self.arch().manage().get_default_code_space().cloned() else {
            return Ok(());
        };
        for paint in paints {
            let begin = Address::new(Rc::clone(&code_space), paint.addr);
            let end = Address::new(Rc::clone(&code_space), paint.end);
            self.arch().with_context_db_mut(|db| {
                db.set_variable_region(paint.var.as_bytes(), &begin, &end, paint.value)
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(var: &str, addr: u64, end: u64, value: u32) -> SeededPaint {
        SeededPaint { var: var.to_string(), addr, end, value }
    }

    fn seed(vma: u64, paints: Vec<SeededPaint>) -> SeededFunction {
        SeededFunction { vma, paints, ..SeededFunction::default() }
    }

    #[test]
    fn base_context_preserves_original_across_overlapping_seeds() {
        let mut base = SeededBaseContext::default();
        let seed_a = vec![paint("TMode", 0x100, 0x110, 1), paint("TMode", 0x200, 0x210, 1)];
        base.record_missing(&seed_a, |_, lo, hi| vec![(lo, hi, 0)]);

        // Second seed shares the callee `[0x200, 0x210)`, where DB now reads 1.
        let seed_b = vec![paint("TMode", 0x120, 0x130, 1), paint("TMode", 0x200, 0x210, 1)];
        base.record_missing(&seed_b, |_, lo, hi| {
            let val = if lo >= 0x200 { 1 } else { 0 };
            vec![(lo, hi, val)]
        });

        let restore_a = base.paints_for(&seed_a);
        assert_eq!(restore_a, vec![paint("TMode", 0x100, 0x110, 0), paint("TMode", 0x200, 0x210, 0)]);

        base.retain_covered(&[seed(0x120, seed_b.clone())]);
        let restore_b = base.paints_for(&seed_b);
        assert_eq!(
            restore_b,
            vec![paint("TMode", 0x120, 0x130, 0), paint("TMode", 0x200, 0x210, 0)],
            "shared callee must still restore original pre-seed value 0, not seed A's 1"
        );

        base.retain_covered(&[]);
        assert!(base.vars.is_empty());
    }

    #[test]
    fn base_context_handles_partial_overlap_and_mixed_runs() {
        let mut base = SeededBaseContext::default();
        let seed_a = vec![paint("TMode", 0x100, 0x110, 1)];
        base.record_missing(&seed_a, |_, lo, hi| vec![(lo, hi, 0)]);

        // Seed B overlaps `[0x108, 0x110)` (already recorded as 0) and extends
        // into `[0x110, 0x120)` whose true pre-seed value is 1.
        let seed_b = vec![paint("TMode", 0x108, 0x120, 0)];
        base.record_missing(&seed_b, |_, lo, hi| {
            assert_eq!((lo, hi), (0x110, 0x120));
            vec![(lo, hi, 1)]
        });

        base.retain_covered(&[seed(0x108, seed_b.clone())]);
        assert_eq!(
            base.paints_for(&seed_b),
            vec![paint("TMode", 0x108, 0x110, 0), paint("TMode", 0x110, 0x120, 1)]
        );
    }

    #[test]
    fn base_context_tracks_multiple_variables_independently() {
        let mut base = SeededBaseContext::default();
        let seed_a = vec![paint("addrsize", 0x100, 0x110, 0), paint("opsize", 0x100, 0x110, 0)];
        base.record_missing(&seed_a, |var, lo, hi| {
            vec![(lo, hi, if var == "addrsize" { 1 } else { 2 })]
        });

        let seed_b = vec![paint("opsize", 0x100, 0x110, 0)];
        base.record_missing(&seed_b, |_, _, _| panic!("opsize already recorded"));

        base.retain_covered(&[seed(0x100, seed_b.clone())]);
        assert!(!base.vars.contains_key("addrsize"));
        assert_eq!(base.paints_for(&seed_b), vec![paint("opsize", 0x100, 0x110, 2)]);
    }
}
