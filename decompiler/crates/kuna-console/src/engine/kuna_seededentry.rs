//! (kuna `seededentry`) Function entries a caller declares before the analysis
//! commit, so discovery starts from them, and the removal of a function.
//!
//! A declaration alone ([`ConsoleProgram::declare_function`]) lists a function
//! but starts no discovery: the object walk's roots are the load-time oracles,
//! and a headerless image's call sweep seeds only from the load map's entries.
//! A seeded entry is both, and may carry SLEIGH processor-context overrides
//! (such as `"TMode"` on 32-bit ARM, `"ISA_MODE"` on MIPS16e/microMIPS, or
//! `"vle"` on PowerPC VLE), since the decompiler reads processor context per
//! address and nothing carries it along flow.

use super::*;

use kuna_analysis::listing::{context_runs, entry_context_flow};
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

/// The modes a seeded Listing walk read code in ([`ConsoleProgram::walk_modes`]).
#[derive(Debug, Default)]
pub(super) struct WalkModes {
    /// Over the instructions the walk decoded.
    decoded: Vec<SeededPaint>,
    /// At the entries only a gap scan found.
    entries: Vec<SeededPaint>,
}

/// One entry [`ConsoleProgram::seed_function`] seeded.
#[derive(Debug, Clone)]
pub(super) struct SeededFunction {
    vma: u64,
    /// Explicit SLEIGH processor-context overrides asserted by this seed.
    context: BTreeMap<String, u32>,
    /// Bounded context paints produced by the seed's context walk.
    paints: Vec<SeededPaint>,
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

    fn clear(&mut self) {
        self.vars.clear();
    }
}

impl ConsoleProgram {
    /// Declare a function at `seed`'s address (in the default code space),
    /// preserving any existing declared name or extent, and make it a starting
    /// point of the discovery [`Self::commit_pending_analysis`] runs: a root of
    /// the object walk, and a seed of a headerless image's call sweep.
    ///
    /// Pass an [`Address`] directly (`prog.seed_function(addr)`) to use the
    /// image's existing decode context, or an [`EntrySeed`] with
    /// [`EntrySeed::context`] overrides (such as `"TMode"` on 32-bit ARM,
    /// `"ISA_MODE"` on MIPS16e/microMIPS, or `"vle"` on PowerPC VLE). Every
    /// requested context variable is validated against the active language's
    /// SLEIGH context database before any state changes.
    ///
    /// When context overrides are attached, the code reachable from the entry
    /// by fall-through, direct branches and context-preserving direct calls
    /// (stopping at mode-switching calls such as ARM `blx` and MIPS `jalx`) is
    /// staged before commit so point paints such as ELF `$t` markers apply
    /// cleanly before seeded ranges split them, applied to object and raw
    /// discovery, and replayed onto the persistent context database after
    /// commit's pass and input-ISA paints. Seeded after the commit, the entry
    /// is declared and painted immediately, but starts no discovery.
    pub fn seed_function(&mut self, seed: impl Into<EntrySeed>) -> KunaResult<String> {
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
        // Validate all requested context variables and values before mutating
        // any program state so an invalid override leaves the program unchanged.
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
        let mask = self.isa_mask();
        let has_isa_bit = mask == !1;
        let vma = seed.addr.get_offset() & mask;
        let norm_addr = Address::new(Rc::clone(&code_space), vma);
        let pre_commit = self.analysis_code_space.is_some();
        // Compute the context walk before mutating any state so a failure
        // leaves the program unchanged. When re-seeding after commit, isolate
        // the walk from the prior seed's paints in a temporary ContextScope so
        // dropping a previously painted variable does not leak into the walk.
        let paints = if seed.context.is_empty() {
            Vec::new()
        } else if !pre_commit
            && self.seeded_functions.iter().any(|s| s.vma == vma && !s.paints.is_empty())
        {
            let _scope = self.arch().translate().context_scope();
            if _scope.is_some() {
                if let Some(prior) = self.seeded_functions.iter().find(|s| s.vma == vma) {
                    let restored = self.seeded_base_context.paints_for(&prior.paints);
                    self.paint_seeded(&restored)?;
                    for other in self.seeded_functions.iter().filter(|s| s.vma != vma) {
                        self.paint_seeded(&other.paints)?;
                    }
                }
            }
            self.context_walk(vma, &seed.context)?
        } else {
            self.context_walk(vma, &seed.context)?
        };
        // On architectures with an LSB mode bit where `declare_function` kept
        // an odd key (e.g. MIPS16), carry its name and extent over to the
        // canonical even instruction address and drop the odd duplicate.
        let mut carried_name: Option<String> = None;
        let mut existing_extent = self.declared_extent(vma);
        if has_isa_bit {
            let odd = vma | 1;
            let odd_extent = self.declared_extent(odd);
            if existing_extent == 0 && odd_extent > 0 {
                existing_extent = odd_extent;
            }
            let odd_addr = Address::new(Rc::clone(&code_space), odd);
            if let Some(name) = self.declared_names.remove(&odd) {
                carried_name = Some(name);
            } else if let Some((sid, _)) =
                self.arch().symboltab.find_function_across_scopes(&odd_addr)
            {
                let sym_name = self.arch().symboltab.symbol(sid).get_display_name().to_string();
                if !is_generic_placeholder_name(&sym_name) {
                    carried_name = Some(sym_name);
                }
            }
            if self.declared_entries.remove(&odd)
                | self.declared_extents.remove(&odd).is_some()
                | self.declared_bytes.remove(&odd).is_some()
            {
                while let Some((sid, _)) =
                    self.arch().symboltab.find_function_across_scopes(&odd_addr)
                {
                    self.arch_mut().symboltab.remove_symbol(sid);
                }
                let before = self.symbols.len();
                self.symbols.retain(|s| {
                    !(s.addr.get_space().is_some_and(|sp| Rc::ptr_eq(sp, &code_space))
                        && s.addr.get_offset() == odd)
                });
                if self.symbols.len() != before {
                    self.anonymous_symbols.take();
                }
                self.declared_revision = next_revision();
            }
        }
        let size = if existing_extent > 0 { existing_extent } else { 0 };
        let name = self.declare_function(norm_addr, carried_name.as_deref(), size)?;
        self.unseed(vma)?;
        if !pre_commit && !paints.is_empty() {
            let arch = self.arch.base().expect("Architecture base present after bootstrap");
            self.seeded_base_context.record_missing(&paints, |var, lo, hi| {
                context_runs(arch, &code_space, var.as_bytes(), lo, hi).unwrap_or_default()
            });
            self.paint_seeded(&paints)?;
        }
        self.seeded_functions.push(SeededFunction { vma, context: seed.context, paints });
        self.sync_seeded_arch_state();
        Ok(name)
    }

    /// Remove the function entered at engine VMA `vma`: its symbol, every
    /// inventory name, lazy entry, and pending synthetic or pre-commit analysis
    /// entry at the address, its measured raw flow end and loader size records,
    /// and what [`Self::declare_function`] and [`Self::seed_function`] recorded
    /// for it, so the function before it reaches as far as if `vma` were no
    /// entry. Any seeded processor-context paints are undone, restoring the
    /// committed pre-seed context over bytes no other active seed covers.
    /// Called before [`Self::commit_pending_analysis`], it drops any matching
    /// pending or seeded entry, though discovery from other roots may still
    /// rediscover a called target. Answers whether a function was there.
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
        found |= self.unseed(vma)?;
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

    /// Keep `Architecture::kuna_seeded_entries` and `kuna_seeded_paints`
    /// synchronized with `self.seeded_functions`.
    fn sync_seeded_arch_state(&mut self) {
        let mut entries: Vec<u64> = self.seeded_functions.iter().map(|s| s.vma).collect();
        entries.sort_unstable();
        entries.dedup();
        let paints: Vec<(String, u64, u64, u32)> = self
            .seeded_functions
            .iter()
            .flat_map(|s| s.paints.iter())
            .map(|p| (p.var.clone(), p.addr, p.end, p.value))
            .collect();
        let arch = self.arch_mut();
        arch.kuna_seeded_entries = entries;
        arch.kuna_seeded_paints = paints;
    }

    /// Whether any active seed carries context paints.
    pub(super) fn has_seeded_paints(&self) -> bool {
        self.seeded_functions.iter().any(|seed| !seed.paints.is_empty())
    }

    /// Raw discovery with no seed's context applied, the seeds still roots: it
    /// finds the entries and leaves the context commits the image has without
    /// them, both of which a painted sweep misses where a paint stops a commit
    /// or the paints' scope drops it.
    pub(super) fn unpainted_raw_discovery(
        &mut self,
        code_space: &Rc<AddrSpace>,
        for_fid: bool,
        declared: &[u64],
    ) -> RawDiscovery {
        let roots: Vec<SeededFunction> = self
            .seeded_functions
            .iter()
            .map(|seed| SeededFunction { vma: seed.vma, context: BTreeMap::new(), paints: Vec::new() })
            .collect();
        self.without_seeds(|prog| {
            prog.seeded_functions = roots;
            prog.raw_discovery(code_space, for_fid, BTreeSet::new(), declared)
        })
    }

    /// Run `f` with no function seeded.
    pub(super) fn without_seeds<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let seeded = std::mem::take(&mut self.seeded_functions);
        self.sync_seeded_arch_state();
        let out = f(self);
        self.seeded_functions = seeded;
        self.sync_seeded_arch_state();
        out
    }

    /// The value each seeded context variable holds over the instructions the
    /// seeded walk `decoded`, and at each of the `entries` it did not decode.
    pub(super) fn walk_modes(
        &self,
        code_space: &Rc<AddrSpace>,
        mut decoded: Vec<(u64, u64)>,
        entries: Vec<u64>,
    ) -> WalkModes {
        decoded.sort_unstable();
        let mut spans: Vec<(u64, u64)> = Vec::new();
        for (lo, hi) in decoded {
            match spans.last_mut() {
                Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
                _ => spans.push((lo, hi)),
            }
        }
        let covered = |vma: u64| {
            let after = spans.partition_point(|&(lo, _)| lo <= vma);
            after > 0 && vma < spans[after - 1].1
        };
        let mut modes = WalkModes::default();
        let gaps: Vec<u64> = entries.into_iter().filter(|&vma| !covered(vma)).collect();
        let arch = self.arch();
        let vars: BTreeSet<&str> =
            arch.kuna_seeded_paints.iter().map(|(var, ..)| var.as_str()).collect();
        for var in vars {
            let runs = |lo, hi| {
                context_runs(arch, code_space, var.as_bytes(), lo, hi)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(addr, end, value)| SeededPaint { var: var.to_string(), addr, end, value })
            };
            modes.decoded.extend(spans.iter().flat_map(|&(lo, hi)| runs(lo, hi)));
            modes.entries.extend(gaps.iter().flat_map(|&vma| runs(vma, vma.saturating_add(1))));
        }
        modes
    }

    /// The paints that give the bytes of `modes` the mode the seeded walk read
    /// them in, where the image without the seeds holds another.
    pub(super) fn changed_modes(
        &self,
        code_space: &Rc<AddrSpace>,
        modes: WalkModes,
    ) -> KunaResult<Vec<SeededPaint>> {
        let differing = |paint: &SeededPaint| -> Vec<SeededPaint> {
            context_runs(self.arch(), code_space, paint.var.as_bytes(), paint.addr, paint.end)
                .unwrap_or_default()
                .into_iter()
                .filter(|&(_, _, value)| value != paint.value)
                .map(|(addr, end, _)| SeededPaint { addr, end, ..paint.clone() })
                .collect()
        };
        let mut changed = Vec::new();
        for entry in &modes.entries {
            if !differing(entry).is_empty() {
                let context = BTreeMap::from([(entry.var.clone(), entry.value)]);
                changed.extend(self.context_walk(entry.addr, &context)?);
            }
        }
        changed.extend(modes.decoded.iter().flat_map(differing));
        Ok(changed)
    }

    /// Whether a seed's context walk decoded the byte at `vma`.
    pub(super) fn in_seeded_paint(&self, vma: u64) -> bool {
        self.arch().kuna_seeded_paints.iter().any(|&(_, lo, hi, _)| (lo..hi).contains(&vma))
    }

    /// Add to `found` the entries only the unpainted discovery has, with their
    /// flow ends. One inside code a seed's walk decoded is dropped, since that
    /// walk reads those bytes in the mode the caller stated.
    pub(super) fn add_unpainted_entries(&self, found: &mut RawDiscovery, unseeded: RawDiscovery) {
        let ends = unseeded.flow_ends.unwrap_or_default();
        let known: BTreeSet<u64> = found.entries.iter().copied().collect();
        for vma in unseeded.entries {
            if known.contains(&vma) || self.in_seeded_paint(vma) {
                continue;
            }
            found.entries.push(vma);
            if let Some(&end) = ends.get(&vma) {
                found.flow_ends.get_or_insert_with(BTreeMap::new).entry(vma).or_insert(end);
            }
        }
        found.entries.sort_unstable();
    }

    /// Every seeded entry's context paints, for discovery and commit replay.
    pub(super) fn seeded_paints(&self) -> Vec<SeededPaint> {
        self.seeded_functions.iter().flat_map(|seed| seed.paints.iter().cloned()).collect()
    }

    /// Explicit `(var, vma, value)` context assertions stated by active seeds.
    pub(super) fn seeded_contexts(&self) -> Vec<(&str, u64, u32)> {
        self.seeded_functions
            .iter()
            .flat_map(|seed| {
                seed.context.iter().map(move |(var, &value)| (var.as_str(), seed.vma, value))
            })
            .collect()
    }

    /// Snapshot the committed pre-seed context runs under active seeds.
    pub(super) fn snapshot_seeded_base(&mut self, code_space: &Rc<AddrSpace>) {
        let paints = self.seeded_paints();
        if paints.is_empty() {
            return;
        }
        self.seeded_base_context.clear();
        let arch = self.arch.base().expect("Architecture base present after bootstrap");
        self.seeded_base_context.record_missing(&paints, |var, lo, hi| {
            context_runs(arch, code_space, var.as_bytes(), lo, hi).unwrap_or_default()
        });
    }

    /// Paint every active seed's context spans onto the persistent context
    /// database last.
    pub(super) fn replay_seeded_paints(&mut self) -> KunaResult<()> {
        let paints = self.seeded_paints();
        if paints.is_empty() {
            return Ok(());
        }
        self.paint_seeded(&paints)
    }

    /// Whether `vma` was seeded without an explicit caller-supplied name.
    pub(super) fn is_unnamed_seeded(&self, vma: u64) -> bool {
        let vma = self.isa_bit_cleared(vma);
        self.seeded_functions.iter().any(|seed| seed.vma == vma)
            && !self.declared_names.contains_key(&vma)
    }

    /// Replace an auto-generated placeholder symbol installed by a pre-commit
    /// `seed_function` with `name`, keeping its `SymbolId` in the global scope
    /// and removing the global placeholder when `name` lives in a namespace
    /// scope so it does not shadow the namespaced symbol.
    pub(super) fn replace_seeded_placeholder(
        &mut self,
        addr: &Address,
        name: &str,
    ) -> KunaResult<()> {
        let Some(code_space) = addr.get_space() else {
            return Ok(());
        };
        let mask = self.isa_mask();
        let vma = addr.get_offset() & mask;
        if !self.is_unnamed_seeded(vma) {
            return Ok(());
        }
        let norm = Address::new(Rc::clone(code_space), vma);
        let num_spaces = self.arch().manage().num_spaces() as int4;
        let replaced = {
            let arch = self.arch_mut();
            let Some(global) = arch.symboltab.get_global_scope() else {
                return Ok(());
            };
            let Some(sym) = arch.symboltab.find_function(global, &norm) else {
                return Ok(());
            };
            let existing = arch.symboltab.symbol(sym).name.clone();
            if !is_generic_placeholder_name(&existing) {
                return Ok(());
            }
            let (scope, base) = arch
                .symboltab
                .find_create_scope_from_symbol_name(name, "::", None, num_spaces)?;
            if scope == global {
                arch.symboltab.rename_symbol(sym, &base)?;
            } else {
                arch.symboltab.remove_symbol(sym);
            }
            Some(existing)
        };
        if let Some(old_name) = replaced {
            let before = self.symbols.len();
            self.symbols.retain(|s| {
                !(s.name == old_name
                    && s.addr.get_space().is_some_and(|sp| Rc::ptr_eq(sp, code_space))
                    && (s.addr.get_offset() & mask) == vma)
            });
            if self.symbols.len() != before {
                self.anonymous_symbols.take();
            }
            if let Some(decl) = self.declared_bytes.get_mut(&vma) {
                if decl.name == old_name {
                    decl.name = name.to_string();
                }
            }
        }
        Ok(())
    }

    /// Forget the seed at `vma`, putting back the pre-seed context its paints
    /// covered (when already committed), then the paints of every other active
    /// seed.
    fn unseed(&mut self, vma: u64) -> KunaResult<bool> {
        let Some(at) = self.seeded_functions.iter().position(|seed| seed.vma == vma) else {
            return Ok(false);
        };
        let seed = self.seeded_functions.remove(at);
        self.sync_seeded_arch_state();
        if seed.paints.is_empty() || self.analysis_code_space.is_some() {
            return Ok(true);
        }
        let prior = self.seeded_base_context.paints_for(&seed.paints);
        self.paint_seeded(&prior)?;
        self.seeded_base_context.retain_covered(&self.seeded_functions);
        self.paint_seeded(&self.seeded_paints())?;
        Ok(true)
    }

    /// The context-preserving flow walk from `vma` under `context` over the
    /// image's executable sections (falling back to executable segments on
    /// sectionless images), excluding any declared vector-table spans.
    fn context_walk(
        &self,
        vma: u64,
        context: &BTreeMap<String, u32>,
    ) -> KunaResult<Vec<SeededPaint>> {
        let Some(code_space) = self.arch().manage().get_default_code_space().cloned() else {
            return Ok(Vec::new());
        };
        let mut raw_code: Vec<(u64, u64)> = self
            .sections()
            .into_iter()
            .filter(|(_, _, flags)| {
                flags & section_flags::CODE != 0 && flags & section_flags::NOLOAD == 0
            })
            .map(|(addr, size, _)| (addr, addr.saturating_add(size)))
            .collect();
        if raw_code.is_empty() {
            raw_code = self
                .segments()
                .into_iter()
                .filter(|(_, _, flags)| {
                    flags & section_flags::CODE != 0 && flags & section_flags::NOLOAD == 0
                })
                .map(|(addr, size, _)| (addr, addr.saturating_add(size)))
                .collect();
        }
        let exec = subtract_spans(raw_code, &self.raw_excluded_spans);
        let ranges: Vec<(u64, u64)> =
            exec.into_iter().filter_map(|(lo, hi)| hi.checked_sub(lo).map(|sz| (lo, sz))).collect();
        let mask = self.isa_mask();
        let mut noreturn: Vec<u64> = self
            .pending_analysis
            .iter()
            .filter(|(id, _)| analysis_pass_enabled(self.arch(), id))
            .flat_map(|(_, out)| {
                out.noreturn.iter().filter(|fact| fact.addr != 0).map(|fact| fact.addr & mask)
            })
            .collect();
        noreturn.extend(self.function_entries().filter_map(|(_, addr)| {
            self.arch()
                .symboltab
                .function_is_no_return_across_scopes(addr)
                .then_some(addr.get_offset() & mask)
        }));
        noreturn.sort_unstable();
        noreturn.dedup();
        let overrides: Vec<(&str, u32)> =
            context.iter().map(|(var, &val)| (var.as_str(), val)).collect();
        let flow =
            entry_context_flow(self.arch(), &code_space, &ranges, vma, &overrides, &noreturn)?;
        let mut paints = Vec::with_capacity(flow.spans.len() * context.len());
        for (addr, end) in flow.spans {
            for (var, &value) in context {
                paints.push(SeededPaint { var: var.clone(), addr, end, value });
            }
        }
        Ok(paints)
    }

    /// Write bounded `paints` to the context database.
    pub(super) fn paint_seeded(&self, paints: &[SeededPaint]) -> KunaResult<()> {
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

    /// The seeded entries a headerless image's call sweep also starts from.
    pub(super) fn seeded_vmas(&self) -> impl Iterator<Item = u64> + '_ {
        self.seeded_functions.iter().map(|seed| seed.vma)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(var: &str, addr: u64, end: u64, value: u32) -> SeededPaint {
        SeededPaint { var: var.to_string(), addr, end, value }
    }

    fn seed(vma: u64, paints: Vec<SeededPaint>) -> SeededFunction {
        SeededFunction { vma, context: BTreeMap::new(), paints }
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
