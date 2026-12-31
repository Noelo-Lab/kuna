//! The recursive-descent disassembly driver (design §3).
//!
//! Two-level worklist, mirroring `FlowInfo`'s `VisitStat`/`addrlist` *design*
//! (`flow.rs`) but lightweight (no `Funcdata`, no banks, no blocks): an outer
//! **function worklist** (CALL targets become new function entries) and an inner
//! per-function **instruction worklist** (branch/fall-through successors).
//!
//! The walk is the program-wide extension `FlowInfo` lacks: `FlowInfo` stops at
//! RETURN, treats CALL as fall-through, and never recurses into callees; here a
//! CALL/CALLIND *direct* target seeds a new function entry. Indirect targets
//! (BRANCHIND/CALLIND) are recorded with the computed/indirect predicates but
//! contribute NO static successor (deferred jump-table resolution, design §8).
//!
//! Termination: `visited_funcs` bounds the function worklist and `insns`
//! membership bounds the instruction worklist; both are monotonic over a finite
//! address universe.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::architecture::Architecture;
use kuna_sleigh::translate::Translate;

use super::context::ContextPainter;
use super::model::{DiscoveredFunction, FlowKind, FlowType, Insn, InsnLite, Mnemonic, Reference, RefKind};
use super::ListingDetail;
use super::kuna_insnstore::InstructionStore;

/// The accumulating maps the walk fills. Lifted into [`super::Listing`] by
/// [`super::Listing::build`].
#[derive(Clone)]
pub(super) struct WalkState {
    /// Instruction model, keyed by VMA.
    pub insns: InstructionStore,
    /// Control-flow edges collected once, indexed when the walk finishes.
    pub refs: Vec<Reference>,
    /// Discovered/seeded functions, keyed by entry VMA (ordered).
    pub funcs: BTreeMap<u64, DiscoveredFunction>,
    /// Plausible x86 `PUSH imm` callback evidence, keyed by target and bounded
    /// during the walk. The value is the lowest source address for that target.
    pub stack_callback_refs: BTreeMap<u64, u64>,
    /// Where [`follow_pushed_jumps`] went on, with the push of each address.
    pub pushed_code: BTreeMap<u64, u64>,
    /// The functions only code past those addresses calls.
    pub past_pushes: BTreeSet<u64>,
    /// The `(start, end, mode)` ARM decode-mode runs the commit paints over the
    /// context database (see [`super::kuna_flowmode`]).
    pub mode_runs: Vec<(u64, u64, u32)>,
}

/// Where [`step`] files a decoded instruction, and the visit dedup it asks.
///
/// The serial walk's sink is its global instruction store; a sink that
/// collects [`InsnLite`] records for a later merge is the other shape, which is
/// why the record handed over is the `Send` one and the conversion to [`Insn`]
/// belongs to the sink.
pub(super) trait InsnSink {
    /// Has this address already been decoded?
    fn decoded(&self, vma: u64) -> bool;
    /// Intern text in this serial store or parallel decode lane.
    fn intern_mnemonic(&mut self, text: &str) -> Mnemonic;
    /// File the decoded record.
    fn record(&mut self, insn: InsnLite);
}

impl InsnSink for InstructionStore {
    fn decoded(&self, vma: u64) -> bool {
        // INVARIANT (first-writer-wins): whoever decodes an address first owns
        // the record, and every later arrival at that address is dropped here.
        // That is order-independent only because `decode_one` at a given address
        // is a pure function of (address, image bytes, context values) and the
        // record carries no trace of who paid for the decode -- `Insn` has no
        // owning-function field. A walk that splits this map across workers must
        // preserve exactly that: one decoder per address, and a record that does
        // not depend on which worker produced it.
        self.contains_key(&vma)
    }

    fn intern_mnemonic(&mut self, text: &str) -> Mnemonic {
        InstructionStore::intern_mnemonic(self, text)
    }

    fn record(&mut self, insn: InsnLite) {
        self.insert(insn.addr, Insn::from(insn));
    }
}

/// Where [`step`] claims a function entry discovered at a direct CALL target.
pub(super) trait FuncSink {
    /// Record a function entry at `entry` unless one is already recorded.
    fn claim(&mut self, entry: u64);
}

impl FuncSink for BTreeMap<u64, DiscoveredFunction> {
    fn claim(&mut self, entry: u64) {
        // INVARIANT (first-writer-wins): the seeds are pre-inserted before the
        // walk starts, so this can never overwrite a seed's name/from_symbol,
        // and `discovered(entry)` is a constant function of `entry`. Both halves
        // are what make the claim order-independent: which visit reaches a CALL
        // target first, and how many do, cannot change what is recorded.
        self.entry(entry).or_insert_with(|| discovered(entry));
    }
}

/// Where [`step`] files a cross-reference edge.
pub(super) trait RefSink {
    /// Collect a reference for both query directions.
    fn file(&mut self, from: u64, to: u64, kind: RefKind);
}

/// The walk's edge buffer behind a [`RefSink`].
///
/// A no-op when the caller asked for no reference model, so the walk's edge
/// sites read the same either way and a new one cannot miss the gate.
pub(super) struct RefCollector {
    want: bool,
    edges: Vec<Reference>,
}

impl RefCollector {
    pub(super) fn new(want: bool) -> RefCollector {
        RefCollector { want, edges: Vec::new() }
    }

    pub(super) fn into_edges(self) -> Vec<Reference> {
        self.edges
    }
}

impl RefSink for RefCollector {
    fn file(&mut self, from: u64, to: u64, kind: RefKind) {
        if !self.want {
            return;
        }
        let r = Reference { from, to, kind, op_index: None };
        self.edges.push(r);
    }
}

/// Where [`step`] files evidence that a target address is a stack-passed
/// callback -- an already-proven x86 `PUSH imm` of an in-range address.
pub(super) trait CallbackSink {
    /// Record one `PUSH imm` site.
    fn file(&mut self, source: u64, target: u64);
}

/// The bounded, deduplicated callback-evidence model behind a [`CallbackSink`].
///
/// Keeping the lowest source per target deduplicates before storage. A stable
/// hash rank samples across the address space instead of systematically starving
/// high-address sections, and makes the cap deterministic regardless of the
/// order the walk reached the sites in -- the same property the parallel walk
/// needs, since a schedule that changes which site arrives first must not change
/// which targets survive the cap.
#[derive(Default)]
pub(super) struct CallbackEvidence {
    refs: BTreeMap<u64, u64>,
    /// Stable sampling rank for each retained target.
    ranks: BTreeSet<(u64, u64)>,
}

impl CallbackEvidence {
    /// The retained `(target, lowest source)` map.
    pub(super) fn into_refs(self) -> BTreeMap<u64, u64> {
        self.refs
    }
}

impl CallbackSink for CallbackEvidence {
    fn file(&mut self, source: u64, target: u64) {
        if let Some(prior) = self.refs.get_mut(&target) {
            *prior = (*prior).min(source);
            return;
        }
        let rank = callback_rank(target);
        self.refs.insert(target, source);
        self.ranks.insert((rank, target));
        if self.refs.len() > super::kuna_callbackentry::MAX_CALLBACK_EVIDENCE {
            if let Some(worst) = self.ranks.pop_last() {
                self.refs.remove(&worst.1);
            }
        }
    }
}

/// SplitMix64's finalizer gives every target a stable, inexpensive sampling
/// rank. This is not randomness: the same evidence set always retains the same
/// targets, independent of discovery order.
fn callback_rank(mut target: u64) -> u64 {
    target = (target ^ (target >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    target = (target ^ (target >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    target ^ (target >> 31)
}

/// Where [`step`] offers the successors of the instruction it just decoded.
///
/// The serial walk pushes them onto its two worklists; a walk that partitions
/// the address space routes each one to whoever owns it.
pub(super) trait Successors {
    /// A same-path successor (branch target or fall-through).
    fn insn(&mut self, vma: u64);
    /// A newly claimed function entry.
    fn func(&mut self, entry: u64);
}

/// The per-instruction decisions that come off the [`Architecture`] — captured
/// once, before the walk, so [`step`] reads no engine state but the decoder.
#[derive(Debug, Clone, Copy)]
pub(super) struct WalkPolicy {
    /// Harvest x86 `PUSH imm` callback evidence (see
    /// [`super::kuna_callbackentry`]). Decided by the caller, which alone sees
    /// the parsed object's architecture.
    pub stack_callbacks: bool,
}

impl WalkPolicy {
    /// The one place the walk would read a decision off the [`Architecture`].
    pub(super) fn from_arch(_arch: &Architecture, stack_callbacks: bool) -> WalkPolicy {
        WalkPolicy { stack_callbacks }
    }
}

/// Everything [`step`] reads that does not change from one instruction to the
/// next.
pub(super) struct StepCtx<'a> {
    /// The decoder.
    pub translate: &'a dyn Translate,
    /// The space every `Address` is built in.
    pub code_space: &'a Rc<AddrSpace>,
    /// The executable-range universe (sorted, the out-of-bounds gate).
    pub exec_ranges: &'a [(u64, u64)],
    /// The PPC64 ELFv2 local-entry fold, keyed by local entry VMA.
    pub local_entries: &'a BTreeMap<u64, u64>,
    /// `stubtailcall`: loader-proven lazy-binding resolver calls, keyed by site,
    /// with the stub end their delay slot reaches.
    pub tail_transfers: &'a BTreeMap<u64, u64>,
    /// What tells a read of the PC from a call.
    pub pc_reads: Option<&'a kuna_decomp::kuna_pcread::Facts>,
    /// The entries the walk was given.
    pub seeds: &'a [u64],
    /// The option bits the loop consults.
    pub policy: WalkPolicy,
    /// What the build captures beyond the partition.
    pub detail: ListingDetail,
    /// `thumbswitch`: the table reader for a Thumb `tbb`/`tbh` dispatch.
    pub tables: Option<&'a super::kuna_thumbswitch::HalfwordTables<'a>>,
    /// `armframes`: the table reader for an A32 jump-table dispatch.
    pub a32_tables: Option<&'a super::kuna_a32switch::A32Tables<'a>>,
    /// The table reader for an AArch64 compact jump-table dispatch.
    pub a64_tables: Option<&'a super::kuna_a64switch::A64Tables<'a>>,
    /// `armframes`: the decodes certified by earlier frame-recovery rounds.
    pub memo: Option<&'a super::kuna_decodememo::DecodeMemo>,
}

impl StepCtx<'_> {
    /// The context commits of the last [`step`]'s decode.
    fn last_context_commits(&self) -> Vec<kuna_sleigh::translate::ContextCommitRecord> {
        if self.memo.is_some_and(|memo| memo.reused()) {
            Vec::new()
        } else {
            self.translate.last_context_commits()
        }
    }
}

/// True if `vma` lands inside any executable range `[lo, hi)`.
pub(super) fn in_exec(exec_ranges: &[(u64, u64)], vma: u64) -> bool {
    exec_ranges.iter().any(|&(lo, hi)| vma >= lo && vma < hi)
}

/// Decode `vma`, file its record, and offer its successors to `out`.
///
/// The whole per-instruction body of the walk, and the only copy of it: the
/// serial [`walk`] drives it through a sink that pushes onto its own worklists.
/// Returns `false` when the path stopped here (already decoded, outside every
/// executable range, undecodable, or zero-length) and nothing was recorded.
pub(super) fn step<I, F, R, C, S>(
    ctx: &StepCtx<'_>,
    vma: u64,
    insns: &mut I,
    funcs: &mut F,
    refs: &mut R,
    callbacks: &mut C,
    out: &mut S,
) -> bool
where
    I: InsnSink + ?Sized,
    F: FuncSink + ?Sized,
    R: RefSink + ?Sized,
    C: CallbackSink + ?Sized,
    S: Successors + ?Sized,
{
    if insns.decoded(vma) {
        return false; // the VisitStat dedup (overlap detection free)
    }
    if !in_exec(ctx.exec_ranges, vma) {
        return false; // out-of-bounds gate (flow.rs:891 analog)
    }

    // An undecodable or zero-length decode stops this path (mark gap).
    let Some((decoded, mut c)) = super::kuna_decodememo::decode(ctx, vma, &mut |text| insns.intern_mnemonic(text))
    else {
        return false;
    };
    c.follow_pc_read(ctx.pc_reads, ctx.translate, ctx.code_space, vma, ctx.seeds);
    if ctx.tail_transfers.get(&vma) == Some(&vma.wrapping_add(u64::from(decoded.len))) {
        c.flow = FlowType {
            kind: FlowKind::ComputedJump, is_jump: true, is_computed: true, is_indirect: true,
            ..Default::default()
        };
        c.fall_through = None;
        c.flows.clear();
        c.call_count = 0;
    }

    let fall_through = vma.wrapping_add(u64::from(decoded.len));
    let stack_values: Vec<u64> = if ctx.policy.stack_callbacks {
        decoded
            .stored_scalar_values
            .iter()
            .copied()
            .filter(|&target| target != fall_through && in_exec(ctx.exec_ranges, target))
            .collect()
    } else {
        Vec::new()
    };
    // A constant STORE value is the narrow p-code shape shared by
    // `PUSH imm` and `MOV [mem],imm`. Only that shape earns the on-demand
    // assembly parse; register immediates and absolute LOAD addresses do
    // not trigger a second decode.
    let mnemonic = if !stack_values.is_empty() && decoded.mnemonic.is_empty() {
        let text = super::decode::mnemonic_at(ctx.translate, vma, ctx.code_space);
        insns.intern_mnemonic(&text)
    } else {
        decoded.mnemonic
    };
    let is_stack_callback_push = mnemonic.eq_ignore_ascii_case("PUSH");

    insns.record(InsnLite {
        addr: vma,
        len: decoded.len,
        call_count: u32::try_from(c.call_count).expect("too many direct calls in an instruction"),
        fall_through: c.fall_through,
        flow: c.flow,
        flows: c.flows.clone(),
        mnemonic,
        operands: decoded.operands,
    });

    if is_stack_callback_push {
        for target in stack_values {
            callbacks.file(vma, target);
        }
    }

    // Successor edges.
    for &t in c.calls() {
        if !ctx.local_entries.contains_key(&t)
            && super::kuna_unmappedentry::admits_call_entry(ctx.exec_ranges, t)
        {
            funcs.claim(t);
            out.func(t);
        }
        refs.file(vma, t, RefKind::Call);
    }
    for &t in c.branches() {
        out.insn(t);
        refs.file(vma, t, RefKind::Code);
    }
    if let Some(fall) = c.fall_through {
        out.insn(fall);
        refs.file(vma, fall, RefKind::Code);
    }
    // (kuna) `thumbswitch`: the case bodies of a Thumb `tbb`/`tbh` are this
    // function's own successors. See [`super::kuna_thumbswitch`].
    if let Some(tables) = ctx.tables.filter(|_| c.flow.is_computed && c.flow.is_jump && c.flows.is_empty()) {
        let decoded = |at: u64| insns.decoded(at);
        for target in tables.targets(ctx.translate, ctx.code_space, ctx.exec_ranges, &decoded, vma).0 {
            out.insn(target);
            refs.file(vma, target, RefKind::Code);
        }
    }
    let skip = c.predicated_skip(vma, decoded.len);
    if let Some(tables) = ctx.a32_tables.filter(|_| {
        c.flow.is_computed && c.flow.is_jump && !c.flow.is_call && c.flows.iter().all(|&t| Some(t) == skip)
    }) {
        let decoded = |at: u64| insns.decoded(at);
        let mut read = tables.targets(ctx.translate, ctx.code_space, ctx.exec_ranges, &decoded, vma);
        if read.cases.is_empty() && read.stated.is_none() && read.gap.is_none() {
            read = tables.compact_targets(ctx.translate, ctx.code_space, ctx.exec_ranges, &decoded, vma);
        }
        for target in read.cases {
            out.insn(target);
            refs.file(vma, target, RefKind::Code);
        }
    }
    // The case bodies of an AArch64 compact table are this function's own
    // successors. See [`super::kuna_a64switch`].
    if let Some(tables) = ctx.a64_tables.filter(|_| {
        c.flow.is_computed && c.flow.is_jump && !c.flow.is_call && c.flows.is_empty()
    }) {
        for target in tables.targets(ctx.translate, ctx.code_space, ctx.exec_ranges, vma).cases {
            out.insn(target);
            refs.file(vma, target, RefKind::Code);
        }
    }
    true
}

/// The serial walk's two worklists behind a [`Successors`] sink.
struct Worklists<'a> {
    insns: Vec<u64>,
    funcs: &'a mut Vec<u64>,
}

impl Successors for Worklists<'_> {
    fn insn(&mut self, vma: u64) {
        self.insns.push(vma);
    }
    fn func(&mut self, entry: u64) {
        self.funcs.push(entry);
    }
}

/// Run the two-level recursive-descent walk.
///
/// `seeds` is the function-entry root set the caller supplies (already
/// exec-filtered/deduped — design §3.1). `seed_funcs` carries the
/// [`DiscoveredFunction`] metadata for each seed (name / from_symbol); seeds
/// without an entry there get a generic discovered record. `exec_ranges` bounds
/// every decode (out-of-bounds = stop-this-path). `code_space` is the space the
/// `Address`es are built in. `arch` exposes the engine's `ContextDatabase`, into
/// which `painter` paints the per-address decode mode (ARM `TMode` / MIPS
/// `ISA_MODE`) **before** any [`super::decode::decode_one_listing`] runs
/// (design §4.2 / PR5) — without
/// it a Thumb/MIPS16 function misdecodes as A32/MIPS32. On x86-64 (no decode-mode
/// context) the painter is empty and this is a no-op.
///
/// `flow_mode`, when present, runs [`super::kuna_flowmode::disagreeing_runs`]
/// after the walk, which leaves the walk's own result as it is.
///
/// `arm_walk`, when present, carries the ARM decode mode along the walk's
/// control flow (see [`super::kuna_armwalkmode`]).
///
/// `local_entries` is the PPC64 ELFv2 local-entry fold (`ppclocalentry`), keyed
/// by the local entry VMA: a CALL landing on one of those is a call into the
/// INTERIOR of the function at its value, so no function is claimed there. Empty
/// on every other architecture and whenever the option is off.
///
/// `detail.assembly` is forwarded to [`super::decode::decode_one_listing`]: `false` leaves every
/// [`Insn::mnemonic`]/[`Insn::operands`] empty and skips the second SLEIGH parse
/// that produces them (see [`super::decode::decode_one_listing`] for the cost).
///
/// `detail.refs` selects whether the reference model is filed at all
/// (the reference sink becomes a no-op). Every instruction contributes an
/// edge per successor, a fall-through included, so on a large program this is
/// the same order of magnitude as the instruction model itself; `false` leaves
/// both maps empty for a caller that reads neither.
pub(super) fn walk(
    translate: &dyn Translate,
    arch: &Architecture,
    code_space: &Rc<AddrSpace>,
    exec_ranges: &[(u64, u64)],
    seeds: &[u64],
    seed_funcs: &BTreeMap<u64, DiscoveredFunction>,
    painter: &ContextPainter,
    flow_mode: Option<&super::kuna_flowmode::FlowMode>,
    arm_walk: Option<&super::kuna_armwalkmode::ArmWalkMode>,
    local_entries: &BTreeMap<u64, u64>,
    tail_transfers: &BTreeMap<u64, u64>,
    detail: ListingDetail,
    want_stack_callbacks: bool,
    plan: &super::kuna_pdecode::WalkPlan,
    frames: Option<&mut super::kuna_framemode::FrameModes>,
    resumed: Option<WalkState>,
    tables: Option<&super::kuna_thumbswitch::HalfwordTables<'_>>,
    a32_tables: Option<&super::kuna_a32switch::A32Tables<'_>>,
    a64_tables: Option<&super::kuna_a64switch::A64Tables<'_>>,
    x86_tables: Option<&super::kuna_x86listingswitch::X86Tables<'_>>,
    memo: Option<&super::kuna_decodememo::DecodeMemo>,
) -> WalkState {
    // Paint the decode-mode context (ARM TMode / MIPS ISA_MODE) into the engine's
    // ContextDatabase BEFORE we decode a single instruction — the timing the
    // alternate ISAs require (the same ordering `commit_analysis_output` uses).
    // `set_variable` fills each mode from its marker up to the next change point,
    // so painting once here covers every address the walk visits. A no-op when
    // `painter` is empty (x86-64 / any language with no decode-mode context).
    // It must stay FIRST: a decode lane's context values are copied from this
    // database, and the parallel gate refuses a painted one outright.
    if !painter.is_empty() {
        painter.paint_all(arch, code_space);
    }

    let policy = WalkPolicy::from_arch(arch, want_stack_callbacks);
    let pc_reads = kuna_decomp::kuna_pcread::Facts::new(arch);
    let ctx = StepCtx {
        translate, code_space, exec_ranges, local_entries, tail_transfers, policy, detail, tables,
        pc_reads: pc_reads.as_ref(), seeds,
        a32_tables, a64_tables, memo,
    };

    let followed = resumed.as_ref().map(|prior| (prior.pushed_code.clone(), prior.past_pushes.clone()));
    let mut st = walk_plain(&ctx, arch, seeds, seed_funcs, painter, plan, frames, arm_walk, resumed);
    (st.pushed_code, st.past_pushes) = followed.unwrap_or_default();
    follow_pushed_jumps(&ctx, arch, &mut st);
    if let Some(tables) = x86_tables {
        st = super::kuna_x86listingswitch::reconcile(tables, &ctx, st);
        follow_pushed_jumps(&ctx, arch, &mut st);
    }
    if let Some(mode) = flow_mode {
        st.mode_runs.extend(super::kuna_flowmode::disagreeing_runs(&ctx, arch, mode));
    }
    st
}

/// Extend an isolated i386 candidate from instruction roots without claiming
/// the roots as functions. CALL targets retain the ordinary claim rule.
pub(super) fn extend_x86(
    ctx: &StepCtx<'_>,
    state: &mut WalkState,
    edges: &BTreeMap<u64, Vec<u64>>,
    mut within_budget: impl FnMut(&WalkState) -> bool,
) -> bool {
    let mut refs = RefCollector { want: ctx.detail.refs, edges: std::mem::take(&mut state.refs) };
    let mut callbacks = CallbackEvidence::default();
    for (&target, &source) in &state.stack_callback_refs {
        callbacks.file(source, target);
    }
    let mut pending = Vec::new();
    for (&from, targets) in edges {
        for &target in targets {
            pending.push(target);
            refs.file(from, target, RefKind::Code);
        }
    }
    let mut called = Vec::new();
    let mut checked_at = state.insns.len();
    loop {
        let Some(at) = pending.pop().or_else(|| called.pop()) else { break };
        let mut work = Worklists { insns: pending, funcs: &mut called };
        step(ctx, at, &mut state.insns, &mut state.funcs, &mut refs, &mut callbacks, &mut work);
        pending = work.insns;
        if state.insns.len().saturating_sub(checked_at) >= 256 {
            if !within_budget(state) {
                return false;
            }
            checked_at = state.insns.len();
        }
    }
    state.refs = refs.into_edges();
    state.stack_callback_refs = callbacks.into_refs();
    within_budget(state)
}

/// What the walks of one [`follow_pushed_jumps`] may take together, those from a
/// push and those of a whole function (`kuna_pushedjump.rs (Listed)`). The pushes
/// left at the end of either stay callbacks'.
pub(super) const PUSHED_JUMP_BUDGET: usize = 1 << 18;
pub(super) const PUSHED_FUNCTION_BUDGET: usize = 1 << 22;

/// Walk on at each address a function pushes and then jumps to, the rest of a
/// Delphi function after a `finally` block
/// ([`kuna_pushedjump`](kuna_decomp::kuna_pushedjump)). It is that function's own
/// code, so the push is no callback's. Where that function's own walk reads the
/// push and finds no such jump, its flow would not go on there either, and the
/// push stays a callback's. The proof reads callees before the
/// analysis has stated their names and no-return facts, so its walks are
/// dropped at the end.
fn follow_pushed_jumps(ctx: &StepCtx<'_>, arch: &Architecture, state: &mut WalkState) {
    use kuna_decomp::kuna_pushedjump;
    let mut asked = BTreeSet::new();
    let mut budget = PUSHED_JUMP_BUDGET;
    let mut functions = PUSHED_FUNCTION_BUDGET;
    loop {
        let entries: BTreeSet<u64> = state.funcs.keys().copied().collect();
        let is_entry = |at: u64| entries.contains(&at);
        let mut listed = kuna_pushedjump::Listed::new(arch, &is_entry);
        let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (&target, &push) in &state.stack_callback_refs {
            if state.insns.contains_key(&target) || !asked.insert(target) {
                continue;
            }
            let address = |at: u64| Address::new(Rc::clone(ctx.code_space), at);
            let mut jumps: Vec<u64> = kuna_pushedjump::before_handler(arch, &address(target)).into_iter().collect();
            if jumps.is_empty() {
                jumps = listed.from_push(&address(push), target, &mut budget);
                let function = entries.range(..=push).next_back().filter(|_| !jumps.is_empty());
                if function.is_some_and(|&at| !listed.agrees(&address(at), push, target, &jumps, &mut functions)) {
                    jumps.clear();
                }
            }
            if !jumps.is_empty() {
                state.pushed_code.insert(target, push);
            }
            for jump in jumps {
                edges.entry(jump).or_default().push(target);
            }
        }
        if edges.is_empty() {
            break;
        }
        extend_x86(ctx, state, &edges, |_| true);
        state.past_pushes.extend(state.funcs.keys().filter(|&at| !entries.contains(at)));
    }
    arch.kuna_callee_purge.borrow_mut().forget_walks();
}

/// The serial or parallel walk, as [`walk`] runs it.
#[allow(clippy::too_many_arguments)]
fn walk_plain(
    ctx: &StepCtx<'_>,
    arch: &Architecture,
    seeds: &[u64],
    seed_funcs: &BTreeMap<u64, DiscoveredFunction>,
    painter: &ContextPainter,
    plan: &super::kuna_pdecode::WalkPlan,
    frames: Option<&mut super::kuna_framemode::FrameModes>,
    arm_walk: Option<&super::kuna_armwalkmode::ArmWalkMode>,
    resumed: Option<WalkState>,
) -> WalkState {
    let StepCtx { translate, code_space, exec_ranges, local_entries, tail_transfers, pc_reads, policy, detail, .. } = *ctx;
    if plan.lanes() > 1 && frames.is_none() && arm_walk.is_none() && resumed.is_none() {
        let inputs = super::kuna_pdecode::ParallelInputs {
            arch,
            translate,
            code_space,
            exec_ranges,
            seeds,
            seed_funcs,
            painter,
            local_entries,
            tail_transfers,
            pc_reads,
            policy,
            detail,
        };
        if let Some(parallel) = super::kuna_pdecode::try_parallel(plan, &inputs) {
            let Some(abort) = super::kuna_pdecode::selfcheck() else {
                return parallel;
            };
            let serial = walk_serial(ctx, seeds, seed_funcs, detail, arch, None, None, None);
            let differences = super::kuna_pdecode::compare(&parallel, &serial);
            assert!(
                differences == 0 || !abort,
                "KUNA_DECODE_SELFCHECK=abort: {differences} differences against the serial walk"
            );
            return serial;
        }
    }

    walk_serial(ctx, seeds, seed_funcs, detail, arch, frames, arm_walk, resumed)
}

/// The serial walk: the two-level worklist over [`step`], and the only walk that
/// runs where the parallel gate refuses. `resumed` is a finished walk's state to
/// continue from, taken over rather than copied.
#[allow(clippy::too_many_arguments)]
fn walk_serial(
    ctx: &StepCtx<'_>,
    seeds: &[u64],
    seed_funcs: &BTreeMap<u64, DiscoveredFunction>,
    detail: ListingDetail,
    arch: &Architecture,
    mut frames: Option<&mut super::kuna_framemode::FrameModes>,
    arm_walk: Option<&super::kuna_armwalkmode::ArmWalkMode>,
    resumed: Option<WalkState>,
) -> WalkState {
    let mut walk_context = super::kuna_walkcontext::WalkContext::new(
        frames.is_some(), ctx.translate, arch, ctx.code_space, ctx.exec_ranges,
    );
    let established = frames.as_ref().and_then(|frames| frames.established());
    let mut refs = RefCollector::new(detail.refs);
    let mut callbacks = CallbackEvidence::default();
    let (mut insns, mut funcs, mode_runs) = if let Some(prior) = resumed {
        refs.edges = prior.refs;
        for (target, source) in prior.stack_callback_refs {
            callbacks.file(source, target);
        }
        (prior.insns, prior.funcs, prior.mode_runs)
    } else {
        if let Some(prior) = established {
            refs.edges.extend_from_slice(prior.refs.edges());
            for &(source, target) in &prior.stack_callback_refs {
                callbacks.file(source, target);
            }
        }
        (
            established.map_or_else(InstructionStore::default, |prior| prior.insns.clone()),
            established.map_or_else(BTreeMap::new, |prior| prior.funcs.clone()),
            established.map_or_else(Vec::new, |prior| prior.mode_runs.clone()),
        )
    };

    // Function-entry worklist, seeded from the root set.
    let mut func_worklist: Vec<u64> = seeds.to_vec();
    let mut visited_funcs: BTreeSet<u64> = BTreeSet::new();

    // Pre-populate the function model with the seed metadata so a seeded entry
    // keeps its name/from_symbol even if a later CALL also targets it.
    for &entry in seeds {
        let df = seed_funcs.get(&entry).cloned().unwrap_or_else(|| discovered(entry));
        funcs.entry(entry).or_insert(df);
    }

    if let Some(mode) = arm_walk.filter(|_| walk_context.is_none()) {
        let mut state = WalkSinks { insns: &mut insns, funcs: &mut funcs, refs: &mut refs, callbacks: &mut callbacks };
        walk_carried(ctx, arch, mode, &mut func_worklist, &mut visited_funcs, &mut state);
    }

    while let Some(entry) = func_worklist.pop() {
        if !visited_funcs.insert(entry) {
            continue; // already walked this function
        }

        if walk_context.is_none() {
            let mut work = Worklists { insns: vec![entry], funcs: &mut func_worklist };
            while let Some(vma) = work.insns.pop() {
                step(ctx, vma, &mut insns, &mut funcs, &mut refs, &mut callbacks, &mut work);
            }
            continue;
        }

        // Per-function instruction worklist.
        let entry_mode = walk_context.as_ref().and_then(|context| context.entry(entry));
        let mut pending = vec![(entry, entry_mode)];
        let mut successors = Vec::new();
        while let Some((vma, mode)) = pending.pop() {
            if insns.contains_key(&vma) { continue; }
            let selection = super::kuna_walkcontext::InstructionMode::select(arch, ctx.translate, ctx.code_space, vma, mode);
            let mut work = Worklists { insns: std::mem::take(&mut successors), funcs: &mut func_worklist };
            if step(ctx, vma, &mut insns, &mut funcs, &mut refs, &mut callbacks, &mut work) {
                let insn = insns.get(&vma).unwrap();
                let commits = if walk_context.is_some() { ctx.last_context_commits() }
                    else { Vec::new() };
                if let Some(selection) = &selection { selection.accept(insn.len); }
                if let Some(frames) = &mut frames { frames.record(entry, vma, insn.len, mode); }
                for &target in insn.calls() {
                    let target_mode = walk_context.as_ref()
                        .and_then(|context| context.successor(target, mode, &commits));
                    if let Some(context) = &mut walk_context { context.called(target, target_mode); }
                    if let Some(frames) = &mut frames { frames.called(target, target_mode); }
                }
                for next in work.insns.drain(..) {
                    let next_mode = walk_context.as_ref()
                        .and_then(|context| context.successor(next, mode, &commits));
                    pending.push((next, next_mode));
                }
            }
            successors = work.insns;
        }
    }

    WalkState {
        insns,
        refs: refs.into_edges(),
        funcs,
        stack_callback_refs: callbacks.refs,
        pushed_code: BTreeMap::new(),
        past_pushes: BTreeSet::new(),
        mode_runs,
    }
}

/// The serial walk's stores, as [`walk_carried`] fills them.
struct WalkSinks<'a> {
    insns: &'a mut InstructionStore,
    funcs: &'a mut BTreeMap<u64, DiscoveredFunction>,
    refs: &'a mut RefCollector,
    callbacks: &'a mut CallbackEvidence,
}

/// (kuna `armwalkmode`) The serial walk with each instruction decoded in the
/// mode its control flow carries, or in the database's where none does; it
/// drains `func_worklist`, then resumes the instructions after calls it held.
fn walk_carried(
    ctx: &StepCtx<'_>,
    arch: &Architecture,
    mode: &super::kuna_armwalkmode::ArmWalkMode,
    func_worklist: &mut Vec<u64>,
    visited_funcs: &mut BTreeSet<u64>,
    sinks: &mut WalkSinks<'_>,
) {
    let mut modes = mode.begin();
    let mut resumed = Vec::new();
    loop {
        walk_items(ctx, &mut modes, std::mem::take(&mut resumed), func_worklist, sinks);
        while let Some(entry) = func_worklist.pop() {
            if visited_funcs.insert(entry) {
                let start = vec![(entry, modes.entry(entry))];
                walk_items(ctx, &mut modes, start, func_worklist, sinks);
            }
        }
        resumed = modes.resume(arch, ctx.code_space, sinks.insns);
        if resumed.is_empty() {
            break;
        }
    }
    modes.finish(arch, ctx.code_space);
}

/// Walk from `start`, each item in the mode it carries (`None` reads the
/// database), filing what it decodes as [`step`] does.
fn walk_items(
    ctx: &StepCtx<'_>,
    modes: &mut super::kuna_armwalkmode::WalkModes<'_>,
    start: Vec<(u64, Option<u32>)>,
    func_worklist: &mut Vec<u64>,
    sinks: &mut WalkSinks<'_>,
) {
    let mut pending = start;
    let mut successors = Vec::new();
    let mut reads = modes.read_override(ctx.translate);
    while let Some((vma, mode)) = pending.pop() {
        reads.set(mode);
        let mut work = Worklists { insns: std::mem::take(&mut successors), funcs: func_worklist };
        let mut store = LastRecord { store: sinks.insns, last: None };
        step(ctx, vma, &mut store, sinks.funcs, sinks.refs, sinks.callbacks, &mut work);
        match (store.last, mode) {
            (Some(last), Some(mode)) => {
                let commits = if last.has_targets {
                    ctx.last_context_commits()
                } else {
                    Vec::new()
                };
                modes.decoded(vma, last.len, mode);
                let comes_back = last.flow.is_call || last.flow.kind == FlowKind::CallOther;
                let callee = last.callee;
                if let Some(target) = callee {
                    modes.called(target, modes.successor(target, mode, &commits));
                }
                for next in work.insns.drain(..) {
                    let next_mode = modes.successor(next, mode, &commits);
                    if comes_back && last.fall_through == Some(next) {
                        modes.hold(next, next_mode, callee);
                    } else {
                        pending.push((next, Some(next_mode)));
                    }
                }
            }
            (Some(_), None) => pending.extend(work.insns.drain(..).map(|next| (next, None))),
            (None, _) => {}
        }
        successors = work.insns;
    }
}

/// What [`walk_items`] reads back about the instruction [`step`] just filed.
#[derive(Clone, Copy)]
struct Filed {
    len: u32,
    flow: super::model::FlowType,
    fall_through: Option<u64>,
    has_targets: bool,
    callee: Option<u64>,
}

/// An [`InsnSink`] that keeps [`Filed`] for the last record it files.
struct LastRecord<'a> {
    store: &'a mut InstructionStore,
    last: Option<Filed>,
}

impl InsnSink for LastRecord<'_> {
    fn decoded(&self, vma: u64) -> bool {
        self.store.decoded(vma)
    }

    fn intern_mnemonic(&mut self, text: &str) -> Mnemonic {
        self.store.intern_mnemonic(text)
    }

    fn record(&mut self, insn: InsnLite) {
        self.last = Some(Filed {
            len: insn.len, flow: insn.flow, fall_through: insn.fall_through,
            has_targets: !insn.flows.is_empty(),
            callee: insn.flows[..insn.call_count as usize].first().copied(),
        });
        self.store.record(insn);
    }
}

/// A generic discovered (not symbol-seeded) function record at `entry`.
pub(super) fn discovered(entry: u64) -> DiscoveredFunction {
    DiscoveredFunction {
        entry,
        name: None,
        from_symbol: false,
        has_no_return: false,
        call_fixup: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_evidence_cap_is_deduplicated_and_order_independent() {
        let count = super::super::kuna_callbackentry::MAX_CALLBACK_EVIDENCE + 32;
        let mut forward = CallbackEvidence::default();
        let mut reverse = CallbackEvidence::default();
        for target in 0..count as u64 {
            forward.file(0x2000 + target, 0x1000 + target);
        }
        for target in (0..count as u64).rev() {
            reverse.file(0x3000 + target, 0x1000 + target);
        }
        assert_eq!(
            forward.refs.len(),
            super::super::kuna_callbackentry::MAX_CALLBACK_EVIDENCE
        );
        assert_eq!(
            forward.refs.keys().collect::<Vec<_>>(),
            reverse.refs.keys().collect::<Vec<_>>()
        );

        let retained = *forward.refs.keys().next().unwrap();
        forward.file(1, retained);
        assert_eq!(forward.refs[&retained], 1);
    }
}
