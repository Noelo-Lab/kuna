//! S8 region-based (Phoenix/SAILR) structurer — Increment 1 PoC (port of angr's
//! `analyses/decompiler/structuring/{recursive_structurer,phoenix,sailr}.py`).
//!
//! # What this is
//!
//! kuna's default structuring engine is Ghidra's
//! [`CollapseStructure`](crate::blockaction::CollapseStructure) (the verbatim
//! `CollapseStructure`/`TraceDAG` port), which emits an unstructured `goto` for
//! every control-flow edge it cannot fold with one of its schemas.  angr's
//! Phoenix/SAILR structurer recovers far more structure (sequences, if/else,
//! loops, switches) and emits dramatically fewer gotos.  This module is the
//! **foundation** of porting that structurer to kuna, wired behind the master
//! `--option regionstructure` (default **OFF**, parity-safe).
//!
//! # Increment 1 scope (this file)
//!
//! A correctness-over-completeness PoC that proves the whole boundary end-to-end:
//!
//! 1. **Region post-order walk + replace** (angr `recursive_structurer._analyze`):
//!    the [`KunaRegionIdentifier`](crate::p7_regions::kuna_regionid) (the ported
//!    angr `RegionIdentifier`) runs over the real CFG via
//!    [`build_from_block_graph`](crate::p7_regions::kuna_regionid::KunaRegionIdentifier::build_from_block_graph),
//!    proving the W7 adapter on a live function.  The structuring itself then runs
//!    on the seeded `sblocks` graph (a `BlockCopy` mirror of `bblocks`, same
//!    topology) with the region tree as guidance.
//! 2. **Acyclic sequence schema** (angr `phoenix._match_acyclic_sequence`):
//!    collapse a chain of single-predecessor/single-successor blocks into one
//!    [`BlockList`](crate::block::BlockKind::Ls) via
//!    [`BlockGraph::new_block_list`](crate::block::BlockGraph::new_block_list).
//! 3. **Edge virtualization fallback** (angr `phoenix._virtualize_edge` +
//!    `sailr._order_virtualizable_edges`): when no schema matches and more than one
//!    component remains, mark the "best" remaining edge as a `goto` (SAILR H1
//!    sibling-count, H3 return-edge heuristics) and wrap it into a
//!    [`BlockGoto`](crate::block::BlockKind::Goto) /
//!    [`BlockIf`](crate::block::BlockKind::If)-goto / `BlockMultiGoto`, exactly the
//!    flags Ghidra's `set_goto_branch` sets so the renderer
//!    ([`p9_emit::printc`](crate::printc)) and `ActionFinalStructure`'s
//!    `mark_unstructured` are happy.
//!
//! # Increment 4 scope (switch-case recovery)
//!
//! [`match_acyclic_switch_cases`](RegionStructurer::match_acyclic_switch_cases)
//! recovers resolved jump-table switches natively: it matches the `f_switch_out`
//! head (the kuna analog of angr
//! `phoenix._match_acyclic_switch_cases_address_computed` →
//! `_switch_build_cases` → `_make_switch_cases_core`), resolves the recovered
//! [`JumpTable`](crate::jumptable::JumpTable) via the precomputed
//! `switch_blocks`/`switch_case_edges` maps (the same data Ghidra's
//! `CollapseStructure::ruleBlockSwitch` consumes), and folds it into a
//! [`BlockSwitch`](crate::block::BlockKind::Switch) carrying the
//! [`CaseOrder`](crate::block::CaseOrder) descriptors
//! `ActionFinalStructure::finalize_switch_printing` expects.  This is what lets a
//! switch region structure natively instead of forcing the whole function back to
//! `CollapseStructure` — the prerequisite for loop+switch (getopt-style) functions
//! getting the loop win once the cyclic schemas land.
//!
//! Loops (the cyclic schemas) and short-circuit folding are **later increments**;
//! a region the matched schemas cannot fold falls back to virtualized gotos
//! (honest-partial, never a panic).  Because the virtualize fallback always removes
//! one edge, the loop always converges to a single structured root — there is no
//! "stuck" state.
//!
//! # Honest-partial safety
//!
//! If, against expectation, the structurer cannot reduce
//! the graph to a single node (e.g. an un-virtualizable irreducible knot), the
//! caller ([`ActionBlockStructure`](crate::blockaction::ActionBlockStructure))
//! detects the non-collapsed graph and the structurer reports failure so the
//! caller can re-seed and fall back to `CollapseStructure`. Budget exhaustion
//! instead returns to the drive without attempting that fallback. Default-OFF the whole
//! module is dead code and output is byte-identical.

use kuna_base::error::KunaResult;
use kuna_base::types::{int4, uintb};

use crate::block::BlockGraph;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::p8_structure::kuna_compgraph::CompGraph;
use crate::options::on_or_off;
use crate::context::BlockId;

use kuna_base::marshal::ElementId;

/// Marshaling element `<regionstructure>` (kuna).  ElementIds live in the 4000+
/// range (the next free id after `tailcalljump` = 4101).
pub const ELEM_REGIONSTRUCTURE: ElementId = ElementId::new("regionstructure", 4102);

/// Guard cap on structuring rounds: `2*n^2 + 64`, computed in 64-bit (mirrors the
/// [`kuna_guard_cap`](crate::p7_regions::kuna_regionid) caps).  The virtualize
/// fallback removes one edge per round so the real bound is `O(edges)`; the cap is
/// only a hang-guard turning a mis-port into a clean failure instead of a loop.
fn round_cap(num_nodes: int4) -> i64 {
    let n = num_nodes as i64;
    2 * n * n + 64
}

/// SAILR H2 post-dominator cap: skip the (per-edge) post-dominator recomputation
/// when more than this many candidate edges are in the bucket (angr
/// `SAILRStructurer.postdom_max_edges`, default 10).  Bounds the H2 cost so the
/// region structurer never pays O(edges * post-dom) on a wide knot.
const POSTDOM_MAX_EDGES: int4 = 10;

/// SAILR H2 post-dominator cap: skip post-dominator recomputation when the snapshot
/// component graph has more than this many nodes (angr
/// `SAILRStructurer.postdom_max_graph_size`, default 50).  Post-dominator analysis
/// is super-linear, so it is only run on small graphs.
const POSTDOM_MAX_GRAPH_SIZE: int4 = 50;

/// The `--option regionstructure on|off` parser (kuna control surface).
///
/// Mirrors [`OptionGotoReduce`](crate::p8_structure::kuna_gotoreduce::OptionGotoReduce):
/// parse `on`/`off`, returning the bool + a confirmation message.  The flag is
/// stored as `Architecture::region_structure` (and copied to the boundary in
/// `build_arch_handle`).
pub struct OptionRegionStructure;

impl OptionRegionStructure {
    /// The option name.
    pub const NAME: &'static str = "regionstructure";

    /// Parse `on`/`off`, returning the bool value + a confirmation message.
    pub fn apply(&self, p1: &str) -> KunaResult<(bool, String)> {
        let val = on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, format!("Region-based (Phoenix/SAILR) structurer turned {prop}")))
    }
}

/// Run the region-based structurer over a function's seeded `sblocks` graph.
///
/// Pre-conditions (established by [`ActionBlockStructure::apply`](crate::blockaction::ActionBlockStructure)):
/// `data.install_switch_defaults()` and `data.seed_sblocks_copy()` have run, so
/// `sblocks` is a `BlockCopy` mirror of `bblocks` with the same edges.
///
/// 1. Builds the [`KunaRegionIdentifier`](crate::p7_regions::kuna_regionid) over
///    the real CFG; it runs when a loop first needs refining.
/// 2. Collapses the `sblocks` graph to a single structured root using the acyclic
///    sequence schema + the SAILR-ordered virtualize-to-goto fallback, declining
///    at once when [`components_stay_apart`] shows it cannot.
///
/// On success, returns `Ok((true, flips))` where `flips` is the list of `bblocks`
/// `BlockBasic` ids whose trailing CBRANCH must have its `boolean_flip`/
/// `fallthru_true` toggled — the deferred data-flow half of
/// `BlockBasic::negateCondition` (a loop-condition orientation flip), realized by
/// the caller via [`Funcdata::block_basic_negate_lastop`] exactly as the
/// `CollapseStructure` path does.  Returns `Ok((false, _))` if the graph could not
/// be collapsed to a single structured root, or when a fold moved a jump
/// ([`crate::p8_structure::kuna_foldentry`]; a debug build panics there) (the caller
/// re-seeds and falls back to `CollapseStructure` — the flips are then irrelevant
/// and discarded).
pub fn run_region_structurer(
    data: &mut Funcdata,
    deadline: Option<std::time::Instant>,
    loop_cond: Option<crate::p8_structure::kuna_loopcond::Rule>,
) -> KunaResult<(bool, Vec<BlockId>, bool)> {
    // A graph whose components cannot all join is not structured; the attempt
    // matters only for the fold refusals its pre-pass counts for recorded jumps.
    if data.kuna_o0jumps.is_none() && components_stay_apart(data.sblocks_ref(), data.sblocks_root()) {
        return Ok((false, Vec::new(), false));
    }

    // ---- 1b. Precompute the switch/jump-table maps over bblocks (Inc 4) -------
    // The switch-case schema (`match_acyclic_switch_cases`) needs the same two maps
    // `ActionBlockStructure::apply` builds for `CollapseStructure`: `switch_blocks`
    // (the bblocks switch BlockBasic → `Funcdata::jumpvec` slot, C++ `BlockSwitch(ind)`'s
    // `ind->getJumptable()`) and `switch_case_edges` (the per-switch case-edge topology
    // `(switch_bb, target_bb) → (outindex, isdefault)`, C++ `BlockSwitch::addCase`'s
    // `getInIndex`/`isDefaultBranch`).  Built here against `data` (whose switch
    // in/out edges structuring never severs) before the `sblocks_mut` borrow.
    let (switch_blocks, switch_case_edges) = compute_switch_maps(data);

    // ---- 1c. Precompute BlockBasic::isComplex over bblocks (Inc 5) -----------
    // The short-circuit/condition-fold schema (`match_acyclic_short_circuit_conditions`,
    // a port of `CollapseStructure::ruleBlockOr`) gates the fold on the
    // `next_cond`/`orblock` being *non-complex* (a bare CBRANCH, no real
    // statements) — C++ `BlockBasic::isComplex`.  Mirror `ActionBlockStructure`'s
    // precomputation: a bblocks `BlockBasic` is complex when `bb_is_complex`
    // (more than one non-trivial statement); keyed by bblocks id, the same id each
    // `sblocks` `BlockCopy`'s `copy` references.
    let complex_blocks = compute_complex_blocks(data);

    // (kuna, `option condfold`, default-OFF) the condfold-admissible subset of the
    // complex blocks under either admission rule — a bounded, branch-free,
    // comment-free printed-statement prefix in front of the trailing CBRANCH
    // (Rule A) or the statement-shape allowlist (Rule B) — may still be folded into
    // a short-circuit operand, rendered as a C comma expression (angr Phoenix's
    // `MultiStatementExpression`).  Read while we still hold `&Funcdata`; empty
    // (and unbuilt) when the option is off, so OFF is byte-identical.
    let condfold_sets = crate::p8_structure::kuna_condfold::compute_condfold_sets(
        data,
        crate::p8_structure::kuna_condstmts::condfold_budget(
            data.get_arch().cond_fold,
            data.get_arch().cond_stmts,
        ),
    );

    // ---- 1d. Read the cyclic loop-successor refinement gate (regionlooprefine) -
    // Opt-in (default-OFF).  When ON, a multi-exit / multi-latch / mid-entry loop
    // that the base cyclic schemas cannot fold is refined (its secondary exits and
    // latches virtualized to gotos) so it folds into a structured loop instead of
    // falling back to `CollapseStructure`.  OFF ⇒ byte-identical to the base
    // region structurer (the refinement is dead).  Read before the `sblocks_mut`
    // borrow so we still hold `&Funcdata`.
    let loop_refine = data.get_arch().region_loop_refine;
    // SAILR P2 last-resort edge-virtualization ordering gate (`regionedgeorder`,
    // default-OFF opt-in).  Read while we still hold `&Funcdata`.
    let edge_order = data.get_arch().region_edge_order;
    // False-clause if-then arm gate (`regionfalseclause`, default-OFF opt-in).
    let false_clause = data.get_arch().region_false_clause;

    // When refinement is ON, project the region identifier's cyclic (loop) regions
    // onto basic-block start addresses: for each loop the head address, the body
    // block addresses, and the loop-successor (exit) block addresses (the angr
    // `GraphRegion.successors` frontier).  This is the read side of the omitted
    // `_refine_loop_successors_to_guarded_successors` — it gives the structurer the
    // region identifier's *correct* loop body (which absorbs the dominated
    // switch-case successors a structural natural-loop walk on the sblocks graph
    // misses) and exit frontier, so the refinement virtualizes exactly the
    // secondary exits.  Empty (and skipped) when refinement is off.
    // Region identification over the real CFG supplies the loops' bodies and
    // exits (`regionlooprefine`); only its cyclic regions are read, and only
    // once a loop needs refining.  A failure to identify regions is non-fatal:
    // the structurer still runs on the sblocks topology (honest-partial).
    let mut region_id = loop_refine.then(|| {
        let mut ri = crate::p7_regions::kuna_regionid::KunaRegionIdentifier::new();
        let built = ri.build_from_block_graph(data).is_ok();
        (ri, built)
    });

    // The `cyclic_loops` are keyed by basic-block start ADDRESS, but the structuring
    // graph's `BlockCopy` leaves carry only the bblocks `BlockId` they copy (their
    // own `sblocks` cover is empty — `block_get_start` returns invalid through a
    // cross-arena copy).  Precompute the bblocks `BlockId → start offset` map here
    // (while we hold `&Funcdata`) so the structurer can resolve a live component's
    // front-leaf back to its address.  Skipped (empty) when refinement is off.
    let bb_addr: FxHashMap<BlockId, uintb> = if loop_refine {
        let nbb = data.bblocks_get_size();
        let mut m = FxHashMap::default();
        for i in 0..nbb {
            let bb = data.bblocks_get_block(i);
            m.insert(bb, data.bblocks_block_start(bb).get_offset());
        }
        m
    } else {
        FxHashMap::default()
    };

    // (kuna `stackalloc`) Each proved native stack lifetime is structured first,
    // as its own region, with the loops whose heads it holds.
    let regions = crate::blockaction::seed_stack_scope_regions(data)?;
    let mut scoped_flips = Vec::new();
    let mut changed = false;
    let mut outer_loops = None;
    if !regions.is_empty() {
        let mut cyclic_loops = match region_id.take() {
            Some((mut ri, built)) => {
                if built {
                    let _ = ri.compute_cyclic();
                }
                ri.cyclic_loops()
            }
            None => Vec::new(),
        };
        for region in regions {
            let inner_complex = region.complex_blocks(&complex_blocks);
            let inner_condfold = region.condition_sets(&condfold_sets);
            let inner_addresses: FxHashMap<_, _> = bb_addr.iter()
                .filter(|(block, _)| region.contains(block)).map(|(&block, &address)| (block, address)).collect();
            let (inner_loops, remaining): (Vec<_>, Vec<_>) = cyclic_loops.into_iter()
                .partition(|loop_region| inner_addresses.values().any(|&address| address == loop_region.head_addr));
            cyclic_loops = remaining;
            let mut inner = RegionStructurer::new(data.sblocks_mut(), region.graph)
                .with_complex_blocks(inner_complex)
                .with_condfold_sets(inner_condfold)
                .with_switch_maps(switch_blocks.clone(), switch_case_edges.clone())
                .with_cyclic_loops(loop_refine, inner_loops, inner_addresses)
                .with_edge_order(edge_order)
                .with_false_clause(false_clause)
                .with_loop_cond(loop_cond);
            if !inner.structure(deadline)? {
                return Ok((false, Vec::new(), false));
            }
            scoped_flips.extend(inner.take_pending_flips());
            changed |= inner.cond_used.get();
        }
        outer_loops = Some(cyclic_loops);
    }

    // ---- 2. Structure the seeded sblocks graph -------------------------------
    let sroot = data.sblocks_root();
    let graph = data.sblocks_mut();
    let st = RegionStructurer::new(graph, sroot)
        .with_switch_maps(switch_blocks, switch_case_edges)
        .with_complex_blocks(complex_blocks)
        .with_condfold_sets(condfold_sets);
    let st = match outer_loops {
        Some(cyclic_loops) => st.with_cyclic_loops(loop_refine, cyclic_loops, bb_addr),
        None => st.with_loop_refine(loop_refine, region_id, bb_addr),
    };
    let mut st = st
        .with_edge_order(edge_order)
        .with_false_clause(false_clause)
        .with_loop_cond(loop_cond);
    let ok = st.structure(deadline)?;
    let mut flips = if ok { st.take_pending_flips() } else { Vec::new() };
    let changed = changed || st.cond_used.get();
    let ok = ok && crate::p8_structure::kuna_foldentry::kept(data, "the region structurer");
    if !ok {
        flips.clear();
    } else if !scoped_flips.is_empty() {
        if flips.is_empty() {
            flips = scoped_flips;
        } else {
            flips.extend(scoped_flips);
        }
    }
    if std::env::var_os("KUNA_RS_DEBUG").is_some() {
        eprintln!("[rs] structure -> ok={ok} flips={}", flips.len());
    }
    Ok((ok, flips, changed))
}

/// Precompute the bblocks switch-block → jumpvec-slot map and the per-switch
/// case-edge topology map over `data` (Inc 4).
///
/// A mirror of the precomputation in
/// [`ActionBlockStructure::apply`](crate::blockaction::ActionBlockStructure) so the
/// region structurer's switch schema feeds [`BlockGraph::new_block_switch`] exactly
/// the maps Ghidra's `CollapseStructure::ruleBlockSwitch` does.  A bblocks
/// `BlockBasic` is a switch block when it `is_switch_out` and its tail BRANCHIND
/// has a recovered `JumpTable` (`find_jump_table_index`); the case-edge map records
/// each switch's first out-edge to every target as `(outindex, isdefault)` (C++
/// `getInIndex` returns the first matching in-edge).
#[allow(clippy::type_complexity)]
pub(crate) fn compute_switch_maps(
    data: &Funcdata,
) -> (
    std::collections::BTreeMap<BlockId, usize>,
    std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)>,
) {
    let mut switch_blocks: std::collections::BTreeMap<BlockId, usize> =
        std::collections::BTreeMap::new();
    let nbb = data.bblocks_get_size();
    for i in 0..nbb {
        let bb = data.bblocks_get_block(i);
        if data.bblocks_ref().block(bb).is_switch_out() {
            if let Some(indop) = data.bb_op_tail(bb) {
                if let Some(jt_idx) = data.find_jump_table_index(indop) {
                    switch_blocks.insert(bb, jt_idx);
                }
            }
        }
    }
    let mut switch_case_edges: std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)> =
        std::collections::BTreeMap::new();
    for &sbb in switch_blocks.keys() {
        let nout = data.bblocks_ref().block(sbb).size_out();
        for j in 0..nout {
            let target = data.bblocks_ref().block(sbb).get_out(j);
            let isdef = data.bblocks_ref().block(sbb).is_default_branch(j);
            switch_case_edges.entry((sbb, target)).or_insert((j, isdef));
        }
    }
    (switch_blocks, switch_case_edges)
}

/// Precompute the set of bblocks `BlockBasic` ids that are *complex* (Inc 5).
///
/// A mirror of the `complex_blocks` precomputation in
/// [`ActionBlockStructure::apply`](crate::blockaction::ActionBlockStructure): the
/// structuring graph is a `BlockCopy` mirror without op ownership, so
/// `BlockBasic::isComplex` is read here against the live `bblocks` op lists
/// (`Funcdata::bb_is_complex`) and keyed by the bblocks id each `BlockCopy`'s
/// `copy` pointer references.  The short-circuit/condition-fold schema reads it
/// through [`RegionStructurer::is_complex`] (the kuna analog of
/// `CollapseStructure::is_complex`, gating `ruleBlockOr`).
fn compute_complex_blocks(data: &Funcdata) -> std::collections::BTreeSet<BlockId> {
    let mut complex_blocks = crate::p8_structure::kuna_condstmts::complex_blocks(data);
    let nbb = data.bblocks_get_size();
    for i in 0..nbb {
        let bb = data.bblocks_get_block(i);
        if data.bb_is_complex(bb) {
            complex_blocks.insert(bb);
        }
    }
    complex_blocks
}

/// Whether the components of the structuring graph `root` can never all fold
/// into one: none ends in a switch, and two have no out-edge or two have no
/// in-edge.  Without a switch, every fold takes one entry component plus
/// members reached only from inside, gives the result the out-edges of its
/// members (a sequence those of its last), and no fold adds an edge; so a
/// component without in-edges stays one, as does one without out-edges, and
/// two of either kind never join.  Only a switch absorbs cases without
/// successors, and only a pending switch-loop absorb merges by address.
fn components_stay_apart(graph: &BlockGraph, root: BlockId) -> bool {
    let (mut exits, mut entries) = (0, 0);
    let g = graph.block(root);
    for i in 0..g.get_size() {
        let b = graph.block(g.get_block(i));
        if b.is_switch_out() {
            return false;
        }
        exits += (b.size_out() == 0) as int4;
        entries += (b.size_in() == 0) as int4;
    }
    exits > 1 || entries > 1
}

/// All live components sharing a front-leaf address in one refinement round.
type LiveByAddress = FxHashMap<uintb, smallvec::SmallVec<[BlockId; 1]>>;

/// Reuse dense membership marks within one pass over the live heads.
/// Keep the block-id order for choosing between otherwise tied exits.
#[derive(Default)]
struct LoopMembers {
    blocks: Vec<BlockId>,
    present: slotmap::SecondaryMap<BlockId, ()>,
}

impl LoopMembers {
    fn fill(&mut self, head: BlockId, blocks: impl Iterator<Item = BlockId>) {
        for id in self.blocks.drain(..) {
            self.present.remove(id);
        }
        for id in blocks.chain(std::iter::once(head)) {
            if self.present.insert(id, ()).is_none() {
                self.blocks.push(id);
            }
        }
        self.blocks.sort_unstable();
    }

    fn contains(&self, block: BlockId) -> bool {
        self.present.contains_key(block)
    }
}

/// The acyclic sequence + virtualize structuring engine, operating on the
/// seeded `sblocks` [`BlockGraph`] (the `BlockCopy` mirror of `bblocks`).
struct RegionStructurer<'a> {
    /// The structuring graph (the `sblocks` root graph) — same surface
    /// `CollapseStructure` drives.
    graph: &'a mut BlockGraph,
    /// The root BlockGraph node id (its `list` holds the live components).
    graph_id: BlockId,
    /// The bblocks switch BlockBasic → `Funcdata::jumpvec` slot map (Inc 4), keyed
    /// by the bblocks id each `sblocks` `BlockCopy` exit-leaf's `copy` references
    /// (C++ `BlockSwitch(ind)`'s `ind->getJumptable()`).  Empty ⇒ no switch schema.
    switch_blocks: std::collections::BTreeMap<BlockId, usize>,
    /// The per-switch case-edge topology `(switch_bb, target_bb) → (outindex,
    /// isdefault)` over bblocks (Inc 4), fed to [`BlockGraph::new_block_switch`]
    /// (C++ `BlockSwitch::addCase`).
    switch_case_edges: std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)>,
    /// The set of `bblocks` `BlockBasic` ids that are *complex* (C++
    /// `BlockBasic::isComplex` — more than one non-trivial statement), keyed by the
    /// bblocks id each structuring `BlockCopy`'s `copy` references (Inc 5).  Read
    /// through [`RegionStructurer::is_complex`] by the short-circuit/condition-fold
    /// schema (the kuna analog of `CollapseStructure::is_complex`, which gates
    /// `ruleBlockOr`).  Empty ⇒ every block is treated as complex (conservative,
    /// never folds), so an unset map is honest-partial-safe.
    complex_blocks: std::collections::BTreeSet<BlockId>,
    /// (kuna, `option condfold`) the two admission-rule verdicts: bblocks
    /// `BlockBasic` ids that may be folded into a short-circuit condition operand
    /// *despite* being complex, because they are a bounded, branch-free,
    /// comment-free printed-statement prefix in front of the trailing CBRANCH
    /// (Rule A) or pass the statement-shape allowlist (Rule B) — angr Phoenix's
    /// `MultiStatementExpression` relaxation; see
    /// [`crate::p8_structure::kuna_condfold`].  Empty (and dead) when off.
    condfold_sets: crate::p8_structure::kuna_condfold::CondFoldSets,
    /// (kuna, `option condfold`) structuring nodes produced by a condfold-relaxed
    /// [`try_block_or`](Self::try_block_or) fold — reported complex unconditionally
    /// by [`is_complex`](Self::is_complex) so the loop schemas never lift a comma
    /// chain into a `while(...)` header.
    condfolded: std::collections::BTreeSet<BlockId>,
    /// `bblocks` `BlockBasic` ids whose CBRANCH op must have its
    /// `boolean_flip`/`fallthru_true` toggled (the deferred data-flow half of
    /// `BlockBasic::negateCondition`) — mirrors `CollapseStructure::pending_flips`.
    pending_flips: Vec<BlockId>,
    /// Cyclic loop-successor refinement gate (`Architecture::region_loop_refine`,
    /// option `regionlooprefine`, default-OFF).  When set, `match_cyclic_schemas`
    /// refines a multi-exit / multi-latch / mid-entry loop that `try_fold_loop`
    /// rejected — virtualizing its secondary exits and latches to gotos so it
    /// folds into a structured loop.  OFF ⇒ the refinement is never attempted, so
    /// output is byte-identical to the base region structurer.
    loop_refine: bool,
    /// The region identifier's cyclic (loop) regions, keyed by loop-head **block
    /// start address** (the angr refined loop body + successor frontier projected
    /// onto basic-block addresses).  Populated only when `loop_refine` is on; used
    /// by `refine_loop_edges` to pick the loop body / single normal exit grounded
    /// in the region identifier's analysis rather than the narrower structural
    /// natural-loop walk.  Filled from `region_id` on first use.
    cyclic_loops: std::collections::BTreeMap<uintb, crate::p7_regions::kuna_regionid::KunaCyclicLoop>,
    /// The region identifier built over the basic blocks, and whether that
    /// succeeded, until [`cyclic_loops`](Self::cyclic_loops) runs it.
    region_id: Option<(crate::p7_regions::kuna_regionid::KunaRegionIdentifier, bool)>,
    /// bblocks `BlockBasic` id → start offset, so a live `sblocks` component's
    /// front-leaf `BlockCopy` (whose `copy` is a bblocks id) resolves to its
    /// address — the key the `cyclic_loops` body/exit sets use.  Populated only
    /// when `loop_refine` is on.
    bb_addr: FxHashMap<BlockId, uintb>,
    /// Skip the table for the first few scans of the initial graph.
    uncached: std::cell::Cell<usize>,
    /// Folds create fresh parents and leave each existing component's front leaf in place.
    front_addresses: std::cell::RefCell<slotmap::SecondaryMap<BlockId, Option<uintb>>>,
    /// (kuna SAILR P2) Last-resort edge-virtualization ORDERING gate
    /// (`Architecture::region_edge_order`, option `regionedgeorder`, default-OFF).
    /// When set, [`virtualize_one_edge`](Self::virtualize_one_edge) orders the edges
    /// it virtualizes to gotos via the dominance-tiered bucketing
    /// (crossing/secondary/other) + H2 post-dominator heuristic (capped), instead of
    /// the flat H1/H3 + address ordering.  OFF ⇒ byte-identical (the reordering only
    /// changes WHICH goto is chosen when the structurer is already forced to emit one,
    /// which on reducible code never happens).
    edge_order: bool,
    /// False-clause if-then arm gate (`Architecture::region_false_clause`, option
    /// `regionfalseclause`, default-OFF).  When set, `match_acyclic_ite` also tries
    /// the mirror of `try_if_then_true_clause` (Ghidra `ruleBlockIf` `i == 0`),
    /// negating the condition and folding the false-edge clause.  OFF ⇒ the arm is
    /// never attempted and the ITE schema is byte-identical to the base one.
    false_clause: bool,
    /// SAILR P1: front-leaf start addresses of switch-bodied natural loops whose
    /// boundary edges `try_fold_switch_loop` has virtualized to gotos (so the body
    /// is no longer detected as cyclic).  Once such a body collapses to a single
    /// goto-only/sizeout-0 component covering the head address,
    /// `match_pending_inf_loop` wraps it as a `BlockInfLoop` — the kuna analog of
    /// angr's `LoopNode("while", true, seq)` from
    /// `phoenix._match_cyclic_natural_loop`.
    pending_inf_loops: std::collections::BTreeSet<uintb>,
    /// SAILR P1: per pending switch-loop head address, the set of front-leaf
    /// addresses of the loop body members (captured when `try_fold_switch_loop`
    /// virtualizes the break edges).  `match_pending_inf_loop` re-resolves the live
    /// body components through this set and absorbs them into a `BlockInfLoop` once
    /// the switch + conditionals have folded.
    pending_body_addrs: std::collections::BTreeMap<uintb, FxHashSet<uintb>>,
    /// (kuna, `option loopcondhoist`) how this function's loop conditions are found.
    loop_cond: Option<crate::p8_structure::kuna_loopcond::Rule>,
    /// (kuna, `option loopcondhoist`) set when a loop's condition exit was kept.
    cond_used: std::cell::Cell<bool>,
    /// Test only: run every round, as if [`cannot_converge`](Self::cannot_converge) never held.
    #[cfg(test)]
    no_early_stop: bool,
}

impl<'a> RegionStructurer<'a> {
    fn new(graph: &'a mut BlockGraph, graph_id: BlockId) -> RegionStructurer<'a> {
        RegionStructurer {
            graph,
            graph_id,
            switch_blocks: std::collections::BTreeMap::new(),
            switch_case_edges: std::collections::BTreeMap::new(),
            complex_blocks: std::collections::BTreeSet::new(),
            condfold_sets: Default::default(),
            condfolded: std::collections::BTreeSet::new(),
            pending_flips: Vec::new(),
            loop_refine: false,
            cyclic_loops: std::collections::BTreeMap::new(),
            region_id: None,
            bb_addr: FxHashMap::default(),
            uncached: Default::default(),
            front_addresses: Default::default(),
            edge_order: false,
            false_clause: false,
            pending_inf_loops: std::collections::BTreeSet::new(),
            pending_body_addrs: std::collections::BTreeMap::new(),
            loop_cond: None,
            cond_used: std::cell::Cell::new(false),
            #[cfg(test)]
            no_early_stop: false,
        }
    }

    /// Attach the loop-condition rule (`loopcondhoist`).
    fn with_loop_cond(mut self, rule: Option<crate::p8_structure::kuna_loopcond::Rule>) -> Self {
        self.loop_cond = rule;
        self
    }

    /// Attach the last-resort edge-virtualization ordering gate (`regionedgeorder`).
    fn with_edge_order(mut self, edge_order: bool) -> Self {
        self.edge_order = edge_order;
        self
    }

    /// Attach the false-clause if-then arm gate (`regionfalseclause`).
    fn with_false_clause(mut self, false_clause: bool) -> Self {
        self.false_clause = false_clause;
        self
    }

    /// Attach the cyclic loop-successor refinement gate (`regionlooprefine`) plus
    /// the region identifier built over the basic blocks and the bblocks-id →
    /// address map used to resolve live components to addresses.
    fn with_loop_refine(
        mut self,
        loop_refine: bool,
        region_id: Option<(crate::p7_regions::kuna_regionid::KunaRegionIdentifier, bool)>,
        bb_addr: FxHashMap<BlockId, uintb>,
    ) -> Self {
        self.loop_refine = loop_refine;
        self.region_id = region_id;
        self.uncached.set(bb_addr.len().saturating_mul(3));
        self.front_addresses.get_mut().clear();
        self.bb_addr = bb_addr;
        self
    }

    /// Attach the cyclic loop-successor refinement gate with cyclic loops
    /// already computed (a stack lifetime region's share of them).
    fn with_cyclic_loops(
        mut self,
        loop_refine: bool,
        cyclic_loops: Vec<crate::p7_regions::kuna_regionid::KunaCyclicLoop>,
        bb_addr: FxHashMap<BlockId, uintb>,
    ) -> Self {
        self.loop_refine = loop_refine;
        self.cyclic_loops = cyclic_loops.into_iter().map(|l| (l.head_addr, l)).collect();
        self.region_id = None;
        self.uncached.set(bb_addr.len().saturating_mul(3));
        self.front_addresses.get_mut().clear();
        self.bb_addr = bb_addr;
        self
    }

    /// The region identifier's cyclic loops by head address.  The identifier
    /// reads only the basic blocks, which structuring leaves alone, so it runs
    /// on first use.
    fn cyclic_loops(
        &mut self,
    ) -> &std::collections::BTreeMap<uintb, crate::p7_regions::kuna_regionid::KunaCyclicLoop> {
        if let Some((mut ri, built)) = self.region_id.take() {
            if built {
                let _ = ri.compute_cyclic();
            }
            self.cyclic_loops = ri.cyclic_loops().into_iter().map(|l| (l.head_addr, l)).collect();
        }
        &self.cyclic_loops
    }

    /// Resolve a live structuring component to its front-leaf basic-block start
    /// address (the key the `cyclic_loops` body/exit sets use).  A merged component
    /// (e.g. a `BlockList`) resolves through its front leaf; a leaf with no
    /// resolvable `copy` (or an unmapped id) yields `None`.
    fn component_addr(&self, bl: BlockId) -> Option<uintb> {
        if self.bb_addr.is_empty() {
            return None;
        }
        if self.uncached.get() != 0 {
            self.uncached.set(self.uncached.get() - 1);
            return self.resolve_address(bl);
        }
        let mut addresses = self.front_addresses.borrow_mut();
        if let Some(&addr) = addresses.get(bl) {
            return addr;
        }
        let addr = self.resolve_address(bl);
        addresses.insert(bl, addr);
        addr
    }

    fn resolve_address(&self, bl: BlockId) -> Option<uintb> {
        let leaf = self.graph.get_front_leaf(bl)?;
        let bb = self.graph.block(leaf).get_copy()?;
        self.bb_addr.get(&bb).copied()
    }

    /// Attach the precomputed switch/jump-table maps (Inc 4 switch schema).
    fn with_switch_maps(
        mut self,
        switch_blocks: std::collections::BTreeMap<BlockId, usize>,
        switch_case_edges: std::collections::BTreeMap<(BlockId, BlockId), (int4, bool)>,
    ) -> Self {
        self.switch_blocks = switch_blocks;
        self.switch_case_edges = switch_case_edges;
        self
    }

    /// Attach the precomputed `BlockBasic::isComplex` set (Inc 5 short-circuit
    /// schema), keyed by bblocks `BlockBasic` id.  Mirrors
    /// [`CollapseStructure::with_complex_blocks`](crate::blockaction::CollapseStructure).
    fn with_complex_blocks(
        mut self,
        complex_blocks: std::collections::BTreeSet<BlockId>,
    ) -> Self {
        self.complex_blocks = complex_blocks;
        self
    }

    /// (kuna, `option condfold`) attach the precomputed admission-rule verdicts.
    /// Mirrors [`CollapseStructure::with_condfold_sets`](crate::blockaction::CollapseStructure).
    fn with_condfold_sets(
        mut self,
        condfold_sets: crate::p8_structure::kuna_condfold::CondFoldSets,
    ) -> Self {
        self.condfold_sets = condfold_sets;
        self
    }

    /// (kuna, `option condfold`) may the fold of `bl` with the *complex* sibling
    /// `orblock` proceed anyway?  Identical to
    /// [`CollapseStructure::condfold_ok`](crate::blockaction::CollapseStructure): the
    /// union of Rule A (a `BlockCopy` of one bounded-prefix `BlockBasic`, so a
    /// multi-line/braced/labelled operand can never land inside the parentheses) and
    /// Rule B (the statement-shape allowlist plus the expression-size caps, which
    /// additionally permits a nested `BlockCondition` so a guard cascade can fold).
    fn condfold_ok(&self, bl: BlockId, orblock: BlockId) -> bool {
        use crate::block::BlockType;
        if self.condfold_sets.is_empty() {
            return false;
        }
        // Rule A.
        if self.graph.block(orblock).get_type() == BlockType::Copy {
            if let Some(basic) = self.graph.block(orblock).get_copy() {
                if self.condfold_sets.prefix.contains(&basic) {
                    crate::p8_structure::kuna_condfold::trace_admit_fold(
                        "region_structurer",
                        "prefix",
                        bl,
                        orblock,
                    );
                    return true;
                }
            }
        }
        // Rule B.
        self.shape_admits(bl, orblock)
    }

    /// (kuna, `option condfold`, Rule B) Is `bl` safe to absorb into a short-circuit
    /// condition as a **comma-separated multi-statement operand** under the
    /// statement-shape allowlist?  Identical to
    /// [`CollapseStructure::is_shape_foldable`](crate::blockaction::CollapseStructure);
    /// see [`kuna_condfold`](crate::p8_structure::kuna_condfold) for the preconditions
    /// and for why a Rule-A-only leaf is deliberately not admitted here.
    fn is_shape_foldable(&self, bl: BlockId) -> bool {
        use crate::block::BlockType;
        match self.graph.block(bl).get_type() {
            BlockType::Copy => match self.graph.block(bl).get_copy() {
                Some(basic) => {
                    self.condfold_sets.shape.contains_key(&basic)
                        || !self.complex_blocks.contains(&basic)
                }
                None => false,
            },
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                self.is_shape_foldable(b0) && self.is_shape_foldable(b1)
            }
            _ => false,
        }
    }

    /// (kuna, `option condfold`, Rule B) Number of condition leaves under `bl`.
    fn cond_leaf_count(&self, bl: BlockId) -> int4 {
        use crate::block::BlockType;
        match self.graph.block(bl).get_type() {
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                self.cond_leaf_count(b0) + self.cond_leaf_count(b1)
            }
            _ => 1,
        }
    }

    /// (kuna, `option condfold`, Rule B) Conservatively-scored printed statements `bl`
    /// contributes to a comma-separated condition (unscored leaves are charged the
    /// per-block maximum, so the sum is an upper bound).
    fn cond_stmt_count(&self, bl: BlockId) -> int4 {
        use crate::block::BlockType;
        let cap = crate::p8_structure::kuna_condfold::MAX_SHAPE_STMTS;
        match self.graph.block(bl).get_type() {
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                self.cond_stmt_count(b0) + self.cond_stmt_count(b1)
            }
            BlockType::Copy => match self.graph.block(bl).get_copy() {
                Some(basic) => self
                    .condfold_sets
                    .shape
                    .get(&basic)
                    .map(|v| v.scored)
                    .unwrap_or(cap),
                None => cap,
            },
            _ => cap,
        }
    }

    /// (kuna, `option condfold`, Rule B) May the fold of `bl` with the complex
    /// `orblock` proceed under the statement-shape rule?  The expression-size caps;
    /// the per-block allowlist was resolved when `condfold_sets` was precomputed.
    fn shape_admits(&self, bl: BlockId, orblock: BlockId) -> bool {
        if self.condfold_sets.shape.is_empty() {
            return false;
        }
        if !self.is_shape_foldable(orblock) {
            return false;
        }
        if self.cond_leaf_count(bl) + self.cond_leaf_count(orblock)
            > crate::p8_structure::kuna_condfold::MAX_JOIN_LEAVES
        {
            return false;
        }
        if self.cond_stmt_count(bl) + self.cond_stmt_count(orblock)
            > crate::p8_structure::kuna_condfold::MAX_JOIN_TOTAL_STMTS
        {
            return false;
        }
        crate::p8_structure::kuna_condfold::trace_admit_fold(
            "region_structurer",
            "shape",
            bl,
            orblock,
        );
        true
    }

    /// The XOR-reduced set of `bblocks` `BlockBasic` ids whose CBRANCH op flags
    /// must flip (even flips cancel) — identical reduction to
    /// `CollapseStructure::take_pending_flips`.
    fn take_pending_flips(&mut self) -> Vec<BlockId> {
        let mut parity: std::collections::BTreeMap<BlockId, bool> =
            std::collections::BTreeMap::new();
        for &b in &self.pending_flips {
            let e = parity.entry(b).or_insert(false);
            *e = !*e;
        }
        parity.into_iter().filter(|&(_, v)| v).map(|(b, _)| b).collect()
    }

    /// Port of `CollapseStructure::negate_condition_rec` (the data-flow + topology
    /// half of `FlowBlock::negateCondition`): swap `bl`'s edges and record the
    /// leaf CBRANCH flip into `pending_flips`.  Returns `true` if a data-flow
    /// change was recorded.
    fn negate_condition_rec(&mut self, bl: BlockId, toporbottom: bool) -> bool {
        use crate::block::BlockType;
        let bt = self.graph.block(bl).get_type();
        let res = match bt {
            BlockType::Copy => {
                if let Some(copy) = self.graph.block(bl).get_copy() {
                    self.pending_flips.push(copy);
                }
                true
            }
            BlockType::Ls => {
                let sz = self.graph.block(bl).get_size();
                if sz > 0 {
                    let last = self.graph.block(bl).get_block(sz - 1);
                    self.negate_condition_rec(last, false)
                } else {
                    false
                }
            }
            BlockType::Condition => {
                let b0 = self.graph.block(bl).get_block(0);
                let b1 = self.graph.block(bl).get_block(1);
                let r0 = self.negate_condition_rec(b0, false);
                let r1 = self.negate_condition_rec(b1, false);
                self.graph.block_mut(bl).flip_condition_opcode();
                r0 || r1
            }
            _ => false,
        };
        if toporbottom {
            self.graph.swap_edges(bl);
        }
        res
    }

    /// Number of live top-level components in the structuring graph
    /// (C++ `BlockGraph::getSize`).
    fn size(&self) -> int4 {
        self.graph.block(self.graph_id).get_size()
    }

    /// The i-th live top-level component.
    fn component(&self, i: int4) -> BlockId {
        self.graph.block(self.graph_id).get_block(i)
    }

    /// Whether some live component can never join the others: it has no edges
    /// left, it is not the only component, and no pending switch-loop absorb can
    /// pick it up by address.  Every schema except
    /// [`try_absorb_body_region`](Self::try_absorb_body_region) merges along edges
    /// and no step adds an edge, so such a component dooms the run to
    /// non-convergence; reporting it at once skips the remaining rounds.
    fn has_stranded_component(&self) -> bool {
        let n = self.size();
        n >= 2
            && (0..n).any(|i| {
                let bl = self.component(i);
                let b = self.graph.block(bl);
                b.size_in() == 0 && b.size_out() == 0 && !self.absorbable(bl)
            })
    }

    /// Whether the components can never fold to one root: no switch-loop absorb
    /// is pending and [`components_stay_apart`] holds.  With no live switch none
    /// can be queued later.
    fn cannot_converge(&self) -> bool {
        #[cfg(test)]
        if self.no_early_stop {
            return false;
        }
        self.pending_inf_loops.is_empty() && components_stay_apart(self.graph, self.graph_id)
    }

    /// Whether an address-keyed absorb could reach `bl`: its address is in a
    /// pending switch-loop body, or another live component shares it (a later
    /// body set could then name it).
    fn absorbable(&self, bl: BlockId) -> bool {
        let Some(a) = self.component_addr(bl) else {
            return false;
        };
        self.pending_inf_loops.contains(&a)
            || self.pending_body_addrs.values().any(|body| body.contains(&a))
            || (0..self.size()).any(|i| {
                let c = self.component(i);
                c != bl && self.component_addr(c) == Some(a)
            })
    }

    /// Drive the structuring to a single root.  Returns `Ok(true)` on success
    /// (one component remains), `Ok(false)` if it could not converge.
    fn structure(&mut self, deadline: Option<std::time::Instant>) -> KunaResult<bool> {
        // angr phoenix._analyze: iterate until one node remains.
        self.graph.clear_visit_count(self.graph_id);

        let cap = round_cap(self.size());

        // (a1 pre-pass) short-circuit / condition folding (Inc 5).  Ghidra
        // `CollapseStructure::collapseAll` runs `collapseConditions` — which is
        // *only* `ruleBlockOr`, to a fixpoint — BEFORE the if/sequence/loop
        // cascade, so cascading conditions (`if (A) { if (B) … }`) fold to a single
        // compound `A && B` / `A || B` `BlockCondition` first.  We mirror that here:
        // run `match_acyclic_short_circuit_conditions` to a fixpoint up front,
        // before the main schema loop.  Each fold removes one component, so the loop
        // is bounded by `cap`.
        let mut precond_rounds: i64 = 0;
        loop {
            if deadline.is_some_and(crate::decompile_drive::budget_spent) {
                crate::decompile_drive::note_budget_site(|| "region structuring".to_string());
                return Ok(false);
            }
            precond_rounds += 1;
            if precond_rounds > cap {
                break; // hang-guard; main loop's fallback still converges
            }
            if !self.match_acyclic_short_circuit_conditions()? {
                break;
            }
        }

        if self.is_diamond_chain() {
            let result = self.fold_diamond_chain(|| deadline.is_some_and(crate::decompile_drive::budget_spent));
            self.graph.finish_deferred_folds(self.graph_id);
            if !result? {
                crate::decompile_drive::note_budget_site(|| "region structuring".to_string());
                return Ok(false);
            }
        }

        let mut masks = None;
        let mut rounds: i64 = 0;
        let mut pending = Vec::<Edge>::new();
        while self.size() > 1 {
            if deadline.is_some_and(crate::decompile_drive::budget_spent) {
                crate::decompile_drive::note_budget_site(|| "region structuring".to_string());
                return Ok(false);
            }
            rounds += 1;
            if rounds > cap {
                // Hang-guard: report non-convergence so the caller falls back.
                return Ok(false);
            }
            if let Some(edge) = pending.pop() {
                self.graph.set_goto_branch(edge.src, edge.edge)?;
                continue;
            }
            if self.has_stranded_component() || self.cannot_converge() {
                if std::env::var_os("KUNA_RS_DEBUG").is_some() {
                    eprintln!("[rs] STRANDED: {} components remain (round {rounds})", self.size());
                }
                return Ok(false);
            }

            // (a0) acyclic switch-case schema (phoenix._match_acyclic_switch_cases*,
            //      Inc 4).  Must run before the sequence/ITE schemas (which already
            //      refuse `is_switch_out` nodes), mirroring Ghidra's pass order where
            //      a nested switch resolves before its surrounding structure.  Emits
            //      a `BlockSwitch` carrying the `CaseOrder` descriptors
            //      `ActionFinalStructure::finalize_switch_printing` expects, so the
            //      switch-finalization/rendering path is unchanged.
            if self.match_acyclic_switch_cases(false)? {
                continue;
            }
            // (a) acyclic sequence schema (phoenix._match_acyclic_sequence).
            if self.match_acyclic_sequence()? {
                continue;
            }
            // (a2) structural ITE schema (phoenix._match_acyclic_ite): fold a
            //      2-out condition whose true/false clauses reconverge into a
            //      BlockIf.  kuna's structural form (the condition lives on the
            //      block's terminal CBRANCH) needs no claripy — only the
            //      true-edge orientation Ghidra's `negateCondition` would supply,
            //      so the false-clause-only if-then case is left to virtualize
            //      (honest-partial; the full negate path is a later increment).
            if self.match_acyclic_ite()? {
                continue;
            }
            // (a2b) SAILR P1: fold a collapsed switch-bodied loop body back into a
            //      BlockInfLoop (the deferred half of `try_fold_switch_loop`).  Runs
            //      before the cyclic schemas so a body that has finished collapsing
            //      becomes a loop promptly.  No-op unless `try_fold_switch_loop` has
            //      queued a pending head.
            if self.match_pending_inf_loop()? {
                continue;
            }
            // (a3) cyclic loop schemas (Inc 3; phoenix._analyze_cyclic +
            //      _match_cyclic_{while,dowhile,natural_loop}): fold a natural loop
            //      (head with an incoming back-edge) into a
            //      BlockWhileDo/BlockDoWhile/BlockInfLoop, with secondary exits and
            //      secondary latches realized as break/continue gotos (kuna goto
            //      flags).  Lean on the back-edges + dominators already marked on
            //      the seeded sblocks `BlockCopy`s (copied verbatim from `bblocks`
            //      by `build_copy_from`).  Honest-partial: a loop that doesn't match
            //      one of the schemas is left for the virtualize fallback.
            if self.match_cyclic_schemas(&mut masks)? {
                continue;
            }
            // (b) wrap any already-marked goto edges (phoenix: BlockGoto/IfGoto).
            if self.rule_block_goto()? {
                continue;
            }
            // (b2) a switch held back because its continue cases and its exit
            //      lead to different blocks: turn those continues into gotos.
            if self.match_acyclic_switch_cases(true)? {
                continue;
            }
            // (c) last-resort edge virtualization (phoenix._last_resort_refinement
            //     + sailr._order_virtualizable_edges).  Always removes one edge.
            if self.virtualize_one_edge(&mut pending)? {
                continue;
            }
            // Nothing matched and >1 node remains and no edge to virtualize:
            // an un-virtualizable knot.  Report failure (caller falls back).
            if std::env::var_os("KUNA_RS_DEBUG").is_some() {
                let n = self.size();
                eprintln!("[rs] STUCK: {n} components remain (round {rounds})");
                for i in 0..n.min(12) {
                    let c = self.component(i);
                    let b = self.graph.block(c);
                    eprintln!(
                        "[rs]   comp#{} type={:?} sizeout={} sizein={} addr=0x{:x}",
                        b.get_index(),
                        b.get_type(),
                        b.size_out(),
                        b.size_in(),
                        self.component_addr(c).unwrap_or(0),
                    );
                }
            }
            return Ok(false);
        }
        Ok(self.size() == 1
            && crate::kuna_switchcond::misplaced_condition(self.graph, self.graph_id).is_none())
    }

    /// Full if/else diamonds with no intervening blocks, ending in one exit.
    /// Every join has exactly the two arm predecessors, so the walk from the
    /// entry cannot revisit a head. Counting its nodes excludes disconnected
    /// components. Require clear marks as the usual root compaction clears them.
    fn is_diamond_chain(&self) -> bool {
        use crate::block::block_flags::{f_mark, f_mark2};
        let n = self.size();
        if n < 7 || n % 3 != 1 {
            return false;
        }
        let mut entry = None;
        for &id in self.graph.block(self.graph_id).get_list() {
            let node = self.graph.block(id);
            if node.get_parent() != Some(self.graph_id)
                || node.is_switch_out()
                || node.get_flags() & (f_mark | f_mark2) != 0
            {
                return false;
            }
            if node.size_in() == 0 && entry.replace(id).is_some() {
                return false;
            }
        }
        let Some(mut head) = entry else { return false };
        for _ in 0..n / 3 {
            let Some((tc, fc)) = self.if_else_arms(head) else { return false };
            if [tc, fc].iter().any(|&arm| {
                let arm = self.graph.block(arm);
                arm.get_parent() != Some(self.graph_id) || !arm.is_decision_out(0)
            }) {
                return false;
            }
            head = self.graph.block(tc).get_out(0);
            let join = self.graph.block(head);
            if join.get_parent() != Some(self.graph_id) || join.size_in() != 2 {
                return false;
            }
        }
        self.graph.block(head).size_out() == 0
    }

    /// On a chain the first live two-way branch always wins. Its fold enables
    /// exactly one sequence, the folded if followed by the join. That pair is
    /// appended as a new condition (or the exit), restoring the same shape.
    /// Scan the growing list once, skipping ids consumed by earlier folds.
    fn fold_diamond_chain(&mut self, mut expired: impl FnMut() -> bool) -> KunaResult<bool> {
        let root = self.graph_id;
        let mut i = 0;
        while i < self.size() {
            let id = self.component(i);
            i += 1;
            let node = self.graph.block(id);
            if node.get_parent() != Some(root) || node.size_out() != 2 {
                continue;
            }
            if expired() {
                return Ok(false);
            }
            let (tc, fc) = (node.get_true_out(), node.get_false_out());
            let join = self.graph.block(tc).get_out(0);
            let folded = self.graph.new_block_if_else_in_pass(root, id, tc, fc, true);
            if expired() {
                return Ok(false);
            }
            self.graph.new_block_list_in_pass(root, &[folded, join], true)?;
        }
        Ok(true)
    }

    // -----------------------------------------------------------------------
    // (a) acyclic sequence schema — phoenix._match_acyclic_sequence
    // -----------------------------------------------------------------------

    /// Find a chain of single-pred/single-succ components and collapse it into a
    /// [`BlockList`](crate::block::BlockKind::Ls).
    ///
    /// Port of angr `phoenix._match_acyclic_sequence`: a node with a single
    /// successor `end`, where `end` has a single predecessor and the edge is not a
    /// back-edge, merges into a sequence.  The chain-extension mirrors Ghidra's
    /// `ruleBlockCat` (extend while the tail stays single-in/single-out).
    fn match_acyclic_sequence(&mut self) -> KunaResult<bool> {
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            if let Some(nodes) = self.sequence_chain_from(bl) {
                let graph_id = self.graph_id;
                self.graph.new_block_list(graph_id, &nodes)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// If `bl` starts a foldable single-in/single-out sequence chain, return the
    /// chain (≥2 blocks) to concatenate; else `None`.  Mirrors `ruleBlockCat`'s
    /// start-of-chain + extension guards (which encode angr's `out_degree==1 &&
    /// in_degree(end)==1 && not back-edge` test over the working graph).
    fn sequence_chain_from(&self, bl: BlockId) -> Option<Vec<BlockId>> {
        let b = self.graph.block(bl);
        if b.size_out() != 1 || b.is_switch_out() {
            return None;
        }
        // Must be the START of the chain (angr only merges at the head of a run).
        if b.size_in() == 1 && self.graph.block(b.get_in(0)).size_out() == 1 {
            return None;
        }
        let out0 = b.get_out(0);
        if out0 == bl {
            return None; // self-loop / back edge
        }
        if self.graph.block(out0).size_in() != 1 {
            return None; // `end` must have a single predecessor (angr in_degree==1)
        }
        if !b.is_decision_out(0) {
            return None; // not a structured (non-goto, non-back) edge
        }
        if self.graph.block(out0).is_switch_out() {
            return None; // switch resolves first
        }

        let mut nodes = vec![bl, out0];
        let mut outblock = out0;
        // Extend the chain greedily (ruleBlockCat extension).
        loop {
            let ob = self.graph.block(outblock);
            if ob.size_out() != 1 {
                break;
            }
            let nxt = ob.get_out(0);
            if nxt == bl {
                break; // no looping back to head
            }
            if self.graph.block(nxt).size_in() != 1 {
                break;
            }
            if !ob.is_decision_out(0) {
                break;
            }
            if self.graph.block(nxt).is_switch_out() {
                break;
            }
            outblock = nxt;
            nodes.push(outblock);
        }
        Some(nodes)
    }

    // -----------------------------------------------------------------------
    // (a2) structural ITE schema — phoenix._match_acyclic_ite (kuna structural
    //      form: the condition is the block's terminal CBRANCH; no claripy)
    // -----------------------------------------------------------------------

    /// Fold a 2-out condition node whose true/false clauses reconverge into a
    /// [`BlockIf`](crate::block::BlockKind::If).
    ///
    /// Mirrors the structural detection of Ghidra `CollapseStructure::ruleBlockIfElse`
    /// (the full if/else, both clauses present) and `ruleBlockIf` (if-then, one
    /// clause).  This is the kuna analog of angr `phoenix._match_acyclic_ite`,
    /// realized over kuna's `BlockIf` builders — the edge condition lives on the
    /// block's terminal CBRANCH so no claripy/condition-processor is needed.  The
    /// if-then case is only taken when the clause is on the **true** edge (the
    /// false-clause if-then needs Ghidra's `negateCondition` data-flow flip — a
    /// later increment); otherwise the node is left to virtualize (honest-partial).
    fn match_acyclic_ite(&mut self) -> KunaResult<bool> {
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            if self.try_if_else(bl)? {
                return Ok(true);
            }
            if self.try_if_then_true_clause(bl)? {
                return Ok(true);
            }
            if self.false_clause && self.try_if_then_false_clause(bl)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// If/else: a 2-out condition whose true and false clauses each have a single
    /// in-edge and a single out-edge, both exiting to the same `outblock`, with no
    /// goto/switch on any edge.  Mirrors Ghidra `ruleBlockIfElse`.  No condition
    /// negation needed — the true/false clauses go to `new_block_if_else` in
    /// edge-true/edge-false order, exactly as Ghidra passes them.
    fn try_if_else(&mut self, bl: BlockId) -> KunaResult<bool> {
        let Some((tc, fc)) = self.if_else_arms(bl) else { return Ok(false) };
        self.graph.new_block_if_else(self.graph_id, bl, tc, fc);
        Ok(true)
    }

    fn if_else_arms(&self, bl: BlockId) -> Option<(BlockId, BlockId)> {
        let b = self.graph.block(bl);
        if b.size_out() != 2 || b.is_switch_out() || !self.renders_branch(bl) {
            return None;
        }
        if !b.is_decision_out(0) || !b.is_decision_out(1) {
            return None;
        }
        let tc = b.get_true_out();
        let fc = b.get_false_out();
        if tc == bl || fc == bl {
            return None; // no loops
        }
        let tcb = self.graph.block(tc);
        let fcb = self.graph.block(fc);
        if tcb.size_in() != 1 || fcb.size_in() != 1 {
            return None; // nothing else may hit a clause
        }
        if tcb.size_out() != 1 || fcb.size_out() != 1 {
            return None; // single exit from each clause
        }
        if tcb.is_switch_out() || fcb.is_switch_out() {
            return None;
        }
        if tcb.is_goto_out(0) || fcb.is_goto_out(0) {
            return None; // clauses must exit structurally
        }
        let out_t = tcb.get_out(0);
        let out_f = fcb.get_out(0);
        if out_t == bl || out_t != out_f {
            return None; // clauses must reconverge to the same block
        }
        Some((tc, fc))
    }

    /// If-then (true-clause only): a 2-out condition where the **true** clause has
    /// a single in/out edge and exits to the **false** successor (so the false edge
    /// is the after-if path).  Mirrors Ghidra `ruleBlockIf`'s `i == 1` (true-edge)
    /// arm, which needs no `negateCondition`; the mirror `i == 0` arm is
    /// [`Self::try_if_then_false_clause`].
    fn try_if_then_true_clause(&mut self, bl: BlockId) -> KunaResult<bool> {
        let b = self.graph.block(bl);
        if b.size_out() != 2 || b.is_switch_out() || !self.renders_branch(bl) {
            return Ok(false);
        }
        if b.get_out(0) == bl || b.get_out(1) == bl {
            return Ok(false); // no loops
        }
        if b.is_goto_out(0) || b.is_goto_out(1) || !b.is_decision_out(1) {
            return Ok(false);
        }
        // Only the true-edge clause (i == 1): the clause is the true successor,
        // and after the clause control reaches the false successor.
        let clause = b.get_true_out();
        let after = b.get_false_out();
        let cb = self.graph.block(clause);
        if cb.size_in() != 1 || cb.size_out() != 1 {
            return Ok(false);
        }
        if cb.is_switch_out() || cb.is_goto_out(0) {
            return Ok(false);
        }
        if cb.get_out(0) != after {
            return Ok(false); // path after the clause must be the other branch
        }
        let graph_id = self.graph_id;
        self.graph.new_block_if(graph_id, bl, clause);
        Ok(true)
    }

    /// If-then with the clause on the **false** edge (Ghidra `ruleBlockIf`'s
    /// `i == 0` arm): the false successor is a single-in/single-out clause that
    /// exits to the true successor.  [`Self::negate_condition_rec`] swaps the
    /// edges and records the deferred data-flow flip so `new_block_if` folds the
    /// clause as the true arm; the true successor becomes the after-if path.
    fn try_if_then_false_clause(&mut self, bl: BlockId) -> KunaResult<bool> {
        let b = self.graph.block(bl);
        if b.size_out() != 2 || b.is_switch_out() || !self.renders_branch(bl) {
            return Ok(false);
        }
        if b.get_out(0) == bl || b.get_out(1) == bl {
            return Ok(false); // no loops
        }
        if b.is_goto_out(0) || b.is_goto_out(1) || !b.is_decision_out(0) {
            return Ok(false);
        }
        let clause = b.get_false_out();
        let after = b.get_true_out();
        let cb = self.graph.block(clause);
        if cb.size_in() != 1 || cb.size_out() != 1 {
            return Ok(false);
        }
        if cb.is_switch_out() || cb.is_goto_out(0) {
            return Ok(false);
        }
        if cb.get_out(0) != after {
            return Ok(false); // clause must fall through to the true arm
        }
        self.negate_condition_rec(bl, true);
        let graph_id = self.graph_id;
        self.graph.new_block_if(graph_id, bl, clause);
        Ok(true)
    }

    /// Can `bl` sit in a condition slot: does it end in a two-way branch?
    fn renders_branch(&self, bl: BlockId) -> bool {
        crate::kuna_switchcond::renders_branch(self.graph, bl)
    }

    // -----------------------------------------------------------------------
    // (a1) short-circuit / condition-fold schema — phoenix
    //      ._match_acyclic_short_circuit_conditions (types a–d), realized over
    //      kuna's `BlockCondition` builder exactly as Ghidra
    //      `CollapseStructure::ruleBlockOr` (`blockaction.cc:1321`) does.
    // -----------------------------------------------------------------------

    /// Is `bl` too complex to be folded as a *cascading* condition clause (C++
    /// `FlowBlock::isComplex` virtual dispatch)?
    ///
    /// Faithful to the upstream override set (`decompiler/cpp/block.hh`): the
    /// base `FlowBlock::isComplex` (block.hh:254) returns `true` — every graph
    /// subtype without an override (BlockList, BlockIf, ...) is unconditionally
    /// complex; only `BlockCopy` (block.hh:549, delegates to the copied
    /// `BlockBasic`, whose statement-count verdict `BlockBasic::isComplex`
    /// block.cc:2403 is precomputed in `complex_blocks`) and `BlockCondition`
    /// (block.hh:649, delegates to `getBlock(0)`) resolve further.  Identical to
    /// [`CollapseStructure::is_complex`](crate::blockaction::CollapseStructure).
    fn is_complex(&self, bl: BlockId) -> bool {
        use crate::block::BlockType;
        let mut bl = bl;
        loop {
            // (kuna, `option condfold`) a condfold-relaxed fold's right operand
            // carries a comma chain the `BlockCondition` delegation to sub-block 0
            // cannot see; report it complex so no loop schema hoists it into a
            // `while(...)` header.  Empty set (dead) when the option is off.
            if !self.condfolded.is_empty() && self.condfolded.contains(&bl) {
                return true;
            }
            match self.graph.block(bl).get_type() {
                // BlockCopy: the copied BlockBasic's precomputed `complex_blocks` verdict.
                BlockType::Copy => {
                    return match self.graph.block(bl).get_copy() {
                        Some(basic) => self.complex_blocks.contains(&basic),
                        None => true,
                    };
                }
                // BlockCondition: delegate to the first sub-block.
                BlockType::Condition => bl = self.graph.block(bl).get_block(0),
                // Everything else inherits the base FlowBlock::isComplex
                // default `true`.
                _ => return true,
            }
        }
    }

    /// Fold cascading short-circuit conditions (`if (A) { if (B) … }` /
    /// `if (A) goto X; if (B) goto X;` and the `||`/`&&`-with-else shapes) into a
    /// single [`BlockCondition`](crate::block::BlockKind::Condition) carrying a
    /// compound `A && B` / `A || B` condition.
    ///
    /// This is the kuna analog of angr `phoenix._match_acyclic_short_circuit_conditions`
    /// (types a–d), realized as a faithful port of Ghidra
    /// `CollapseStructure::ruleBlockOr` (`blockaction.cc:1321`) over kuna's
    /// `BlockCondition` builder — so the folded condition is byte-identical to the
    /// `CollapseStructure` (default-OFF) form.  `new_block_condition` picks
    /// `CPUI_INT_OR`/`CPUI_INT_AND` from the edge orientation (the false-out of `b1`
    /// being `b2` ⇒ `||`, else `&&`), exactly Ghidra's choice; the renderer
    /// lowers those to `||`/`&&`.
    ///
    /// Mirrors Ghidra's pass order: `CollapseStructure::collapseAll` runs
    /// `collapseConditions` (which is *only* `ruleBlockOr`, to a fixpoint) **before**
    /// the if/sequence/loop cascade.  The region structurer therefore runs this
    /// schema before the sequence/ITE schemas (see [`structure`]).
    ///
    /// Honest-partial: a 2-out node whose successor is not a single-in, non-complex,
    /// 2-out condition reconverging through the shared clause is left untouched and
    /// flows to the sequence/ITE schemas (and ultimately the virtualize fallback).
    fn match_acyclic_short_circuit_conditions(&mut self) -> KunaResult<bool> {
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            if self.try_block_or(bl)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Attempt to fold the cascading condition rooted at `bl` (port of Ghidra
    /// `CollapseStructure::ruleBlockOr`, `blockaction.cc:1321`).
    ///
    /// `bl` and its successor `orblock` are both binary (2-out) conditions; `orblock`
    /// is single-in (nothing else reaches it), non-complex (a bare CBRANCH), and not
    /// a goto/switch target; one of `orblock`'s out-edges (the shared `clauseblock`)
    /// is also a direct out-edge of `bl`.  We orient `orblock` onto `bl`'s false out
    /// (and `clauseblock` onto `orblock`'s true out) via `negate_condition_rec`
    /// (recording the deferred data-flow flips), then fold the pair into a
    /// `BlockCondition`.
    fn try_block_or(&mut self, bl: BlockId) -> KunaResult<bool> {
        if self.graph.block(bl).size_out() != 2 {
            return Ok(false);
        }
        if self.graph.block(bl).is_goto_out(0) {
            return Ok(false);
        }
        if self.graph.block(bl).is_goto_out(1) {
            return Ok(false);
        }
        if self.graph.block(bl).is_switch_out() || !self.renders_branch(bl) {
            return Ok(false);
        }
        for i in 0..2 {
            let orblock = self.graph.block(bl).get_out(i); // False out is other part of OR
            if orblock == bl {
                continue; // orblock cannot be same block
            }
            if self.graph.block(orblock).size_in() != 1 {
                continue; // Nothing else can hit orblock
            }
            if self.graph.block(orblock).size_out() != 2 {
                continue; // orblock must also be binary condition
            }
            if self.graph.block(orblock).is_interior_goto_target() {
                continue; // No unstructured jumps into or
            }
            if self.graph.block(orblock).is_switch_out() || !self.renders_branch(orblock) {
                continue;
            }
            if self.graph.block(bl).is_back_edge_out(i) {
                continue; // Don't use loop branch to get to orblock
            }
            // (kuna, `option condfold`) accept a complex sibling when EITHER
            // admission rule takes it — a bounded, branch-free, comment-free
            // BlockBasic prefix, or the statement-shape allowlist (angr Phoenix's
            // MultiStatementExpression relaxation).  Byte-identical to upstream when
            // the option is off.
            let relaxed = if self.is_complex(orblock) {
                if !self.condfold_ok(bl, orblock) {
                    continue;
                }
                true
            } else {
                false
            };
            let clauseblock = self.graph.block(bl).get_out(1 - i);
            if clauseblock == bl {
                continue; // No looping
            }
            if clauseblock == orblock {
                continue;
            }
            let mut j = 0;
            while j < 2 {
                if clauseblock == self.graph.block(orblock).get_out(j) {
                    break;
                }
                j += 1;
            }
            if j == 2 {
                continue;
            }
            if self.graph.block(orblock).get_out(1 - j) == bl {
                continue; // No looping
            }
            // (kuna `loopcontinue auto`) tests written as different jump statements stay apart.
            if !crate::p8_structure::kuna_o0jumps::may_join(self.graph, bl, 1 - i, orblock, j as int4) {
                continue;
            }

            if i == 1 {
                // orblock needs to be false out of bl
                self.negate_condition_rec(bl, true);
            }
            if j == 0 {
                // clauseblock needs to be true out of orblock
                self.negate_condition_rec(orblock, true);
            }

            let graph_id = self.graph_id;
            let newcond = self.graph.new_block_condition(graph_id, bl, orblock)?;
            if relaxed {
                self.condfolded.insert(newcond);
            }
            return Ok(true);
        }
        Ok(false)
    }

    // -----------------------------------------------------------------------
    // (a0) acyclic switch-case schema — phoenix._match_acyclic_switch_cases*
    //      (Inc 4).  kuna structural form: the switch is a node flagged
    //      `f_switch_out` whose out-edges (case + default + exit) carry the jump
    //      table's edge labels (built by `seed_sblocks_copy`); the recovered
    //      `JumpTable` lives in `Funcdata::jumpvec`, resolved via the precomputed
    //      `switch_blocks`/`switch_case_edges` maps.  No claripy / AIL
    //      condition-processor is needed — the case topology *is* the edge set.
    //      This is the kuna analog of angr
    //      `phoenix._match_acyclic_switch_cases_address_computed` →
    //      `_switch_build_cases` → `_make_switch_cases_core`, realized over kuna's
    //      `BlockSwitch` builder (the same path Ghidra's `ruleBlockSwitch` drives).
    // -----------------------------------------------------------------------

    /// Find a structured switch region and fold it into a
    /// [`BlockSwitch`](crate::block::BlockKind::Switch).
    ///
    /// Port of angr `phoenix._match_acyclic_switch_cases` (the
    /// `*_address_computed` resolved-jump-table arm kuna already has the data for).
    /// The topological match mirrors Ghidra `CollapseStructure::ruleBlockSwitch`:
    /// a `f_switch_out` head whose cases each have a single in-edge from the head
    /// and at most one out-edge to a common exit block.  Returns `Ok(true)` once a
    /// switch is folded (or a skip-edge is virtualized to a goto, which makes
    /// progress); honest-partial: a switch we cannot match falls through to the
    /// virtualize fallback (never a panic, never a whole-function abort).
    /// With `split`, a switch held back only because its continue cases and its
    /// exit lead to different blocks has those continues made gotos instead.
    fn match_acyclic_switch_cases(&mut self, split: bool) -> KunaResult<bool> {
        if self.switch_blocks.is_empty() {
            return Ok(false); // no recovered jump table ⇒ no switch schema
        }
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            if self.try_switch_cases(bl, split)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Attempt to fold the switch rooted at `bl` (port of Ghidra
    /// `CollapseStructure::ruleBlockSwitch`, `blockaction.cc:1649`, realized in the
    /// region structurer).  Mirrors the exact case/exit/skip topology checks; on a
    /// clean match emits `BlockSwitch` via [`BlockGraph::new_block_switch`].
    fn try_switch_cases(&mut self, bl: BlockId, split: bool) -> KunaResult<bool> {
        if !self.graph.block(bl).is_switch_out() {
            return Ok(false);
        }
        // Only proceed if this switch has a recovered jump table (`getJumptable()`
        // ≠ 0); else there is no case-label source and `new_block_switch` would be
        // meaningless — leave it to virtualize (honest partial).
        let jt_index = match self.switch_jt_index(bl) {
            Some(j) => j,
            None => return Ok(false),
        };

        let sizeout = self.graph.block(bl).size_out();
        let mut exitblock: Option<BlockId> = None;

        // SAILR P1: a switch nested in a loop has **continue cases** — a case whose
        // single out-edge is a `f_back_edge` to the loop head (the `continue`).
        // `ruleBlockSwitch` demands a single common fall-through exit, but a continue
        // case has no fall-through: it leaves the switch by looping back, like
        // `case X: …; continue;`.  We treat such a case as TERMINAL — it neither
        // becomes nor constrains the exit — the kuna analog of angr hiding the
        // `cyclic_refinement_outgoing`-marked case→head edge from the switch schema
        // (`_f()`).  The resulting `BlockSwitch` keeps the back-edge (self_identify
        // externalizes it to the loop head), so the enclosing loop still folds.
        // Parity-safe: an acyclic datatest switch has no back-edge case, so this
        // branch is dead off-loop and the 675-assertion corpus is byte-identical.
        // A backedge to this switch itself is internal to the folded region, not
        // a continue: it must be the exit so new_block_switch restores the loop.
        // That restoration needs every other output gone, so beside a case
        // leaving elsewhere or continuing an outer loop the fold declines.
        // A case's backedge to itself (a folded inner dispatch loop) is internal
        // too: folding it as a continue would drop that inner loop.
        // A case entered from outside the switch is not a continue case either:
        // the fold would move that outside jump onto the switch head, so it is
        // left to the exit rule (`ruleBlockSwitch` makes it the exit).
        let is_continue_case = |s: &Self, c: BlockId| -> bool {
            let cb = s.graph.block(c);
            cb.size_out() == 1
                && cb.is_back_edge_out(0)
                && ![bl, c].contains(&cb.get_out(0))
                && (0..cb.size_in()).all(|j| cb.get_in(j) == bl)
        };

        // --- Find the "obvious" exit block (ruleBlockSwitch first loop) ---------
        for i in 0..sizeout {
            let curbl = self.graph.block(bl).get_out(i);
            if is_continue_case(self, curbl) {
                continue; // terminal continue case — never the exit
            }
            if curbl == bl {
                exitblock = Some(curbl); // exit back to top of switch (loop)
                break;
            }
            if self.graph.block(curbl).size_out() > 1 {
                exitblock = Some(curbl);
                break;
            }
            if self.graph.block(curbl).size_in() > 1 {
                exitblock = Some(curbl);
                break;
            }
        }

        if exitblock.is_none() {
            // Every immediate block has sizeIn==1 and sizeOut<=1.
            for i in 0..sizeout {
                let curbl = self.graph.block(bl).get_out(i);
                if is_continue_case(self, curbl) {
                    continue; // terminal continue case
                }
                if self.graph.block(curbl).is_goto_in(0) {
                    return Ok(false); // in cannot be a goto
                }
                if self.graph.block(curbl).is_switch_out() {
                    return Ok(false); // resolve nested switch first
                }
                if self.graph.block(curbl).size_out() == 1 {
                    if self.graph.block(curbl).is_goto_out(0) {
                        return Ok(false); // out cannot be goto
                    }
                    let curout = self.graph.block(curbl).get_out(0);
                    if let Some(e) = exitblock {
                        if e != curout {
                            return Ok(false);
                        }
                    } else {
                        exitblock = Some(curout);
                    }
                }
            }
        } else if let Some(e) = exitblock {
            // A determined exit block: no in/out gotos on it, and every case must
            // fall through only to it.
            for i in 0..self.graph.block(e).size_in() {
                if self.graph.block(e).is_goto_in(i) {
                    return Ok(false);
                }
            }
            for i in 0..self.graph.block(e).size_out() {
                if self.graph.block(e).is_goto_out(i) {
                    return Ok(false);
                }
            }
            for i in 0..sizeout {
                let curbl = self.graph.block(bl).get_out(i);
                if curbl == e {
                    continue; // switch can go straight to the exit
                }
                if is_continue_case(self, curbl) {
                    continue; // terminal continue case (SAILR P1) — not a fallthrough
                }
                if self.graph.block(curbl).size_in() > 1 {
                    return Ok(false); // only the switch may fall into a case
                }
                if self.graph.block(curbl).is_goto_in(0) {
                    return Ok(false);
                }
                if self.graph.block(curbl).size_out() > 1 {
                    return Ok(false); // at most one exit from a case
                }
                if self.graph.block(curbl).size_out() == 1 {
                    if self.graph.block(curbl).is_goto_out(0) {
                        return Ok(false);
                    }
                    if self.graph.block(curbl).get_out(0) != e {
                        return Ok(false); // which must be the exit block
                    }
                }
                if self.graph.block(curbl).is_switch_out() {
                    return Ok(false); // nested switch first
                }
            }
        }
        if exitblock == Some(bl)
            && (0..sizeout).any(|i| is_continue_case(self, self.graph.block(bl).get_out(i)))
        {
            return Ok(false);
        }
        // The folded switch keeps one successor.  A continue case whose loop
        // head is not the exit would leave it a second one, and a block with two
        // successors ending in a switch is taken as a condition by the if and
        // loop folds (`if switch (...)`).  Such a case waits for the exit path
        // to fold into a case of its own; under `split` it becomes a goto.
        let mut kept = exitblock;
        let mut strays: Vec<BlockId> = Vec::new();
        for i in 0..sizeout {
            let c = self.graph.block(bl).get_out(i);
            if Some(c) == exitblock || !is_continue_case(self, c) || strays.contains(&c) {
                continue;
            }
            let target = self.graph.block(c).get_out(0);
            match kept {
                None => kept = Some(target),
                Some(k) if k != target => strays.push(c),
                Some(_) => {}
            }
        }
        if !strays.is_empty() {
            if std::env::var_os("KUNA_RS_DEBUG").is_some() {
                eprintln!(
                    "[rs]   switch #{} {} {} continue case(s) beside exit #{:?}",
                    self.graph.block(bl).get_index(),
                    if split { "splits" } else { "waits on" },
                    strays.len(),
                    kept.map(|k| self.graph.block(k).get_index()),
                );
            }
            if !split {
                return Ok(false);
            }
            let graph_id = self.graph_id;
            for c in strays {
                if !self.graph.block(c).is_goto_out(0) {
                    self.graph.set_goto_branch(c, 0)?;
                }
                self.graph.new_block_goto(graph_id, c);
            }
            return Ok(true);
        }

        // --- Skip-to-exit handling (checkSwitchSkips) ---------------------------
        // If a non-default case edge goes straight to the exit while the default
        // does not, virtualize those skip edges to gotos (progress) and bail this
        // round; the next round re-matches.  Returns Ok(true) (progress made).
        if !self.check_switch_skips(bl, exitblock)? {
            return Ok(true);
        }

        // --- Collect the case components (ruleBlockSwitch tail) ----------------
        let mut cases: Vec<BlockId> = vec![bl];
        for i in 0..sizeout {
            let curbl = self.graph.block(bl).get_out(i);
            if Some(curbl) == exitblock {
                continue; // the exit is not a case
            }
            cases.push(curbl);
        }

        let graph_id = self.graph_id;
        let switch_case_edges = std::mem::take(&mut self.switch_case_edges);
        let res = self.graph.new_block_switch(
            graph_id,
            &cases,
            exitblock.is_some(),
            jt_index,
            &switch_case_edges,
        );
        self.switch_case_edges = switch_case_edges;
        if std::env::var_os("KUNA_RS_DEBUG").is_some() {
            eprintln!("[rs]   SWITCH FOLDED #{} ({} cases, exit={})", self.graph.block(bl).get_index(), cases.len()-1, exitblock.is_some());
        }
        // new_block_switch can fail if the exit-leaf is not a BlockCopy (should not
        // happen for a real switch head, but keep it honest-partial: report no
        // match so the fallback virtualizes rather than aborting the run).
        match res {
            Ok(_) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    /// Resolve this switch head's `Funcdata::jumpvec` slot via its exit-leaf
    /// `BlockCopy`'s `copy` (the bblocks BlockBasic carrying the BRANCHIND) against
    /// the precomputed `switch_blocks` map (C++ `BlockSwitch(ind)`'s
    /// `ind->getJumptable()`).  `None` ⇒ no recovered table for this head.
    fn switch_jt_index(&self, bl: BlockId) -> Option<usize> {
        let leaf = self.graph.get_exit_leaf(bl)?;
        let bb = self.graph.block(leaf).get_copy()?;
        self.switch_blocks.get(&bb).copied()
    }

    /// Convert any non-default switch edge that skips straight to the exit into a
    /// goto (port of Ghidra `CollapseStructure::checkSwitchSkips`,
    /// `blockaction.cc:1607`).  Returns `Ok(false)` (and marks the gotos) when such
    /// skip edges exist alongside a default that does not go to the exit — the
    /// switch then re-matches next round; otherwise `Ok(true)` (clean to fold).
    fn check_switch_skips(
        &mut self,
        switchbl: BlockId,
        exitblock: Option<BlockId>,
    ) -> KunaResult<bool> {
        let exitblock = match exitblock {
            Some(e) => e,
            None => return Ok(true),
        };
        let sizeout = self.graph.block(switchbl).size_out();
        let mut defaultnottoexit = false;
        let mut anyskiptoexit = false;
        for edgenum in 0..sizeout {
            if self.graph.block(switchbl).get_out(edgenum) == exitblock {
                if !self.graph.block(switchbl).is_default_branch(edgenum) {
                    anyskiptoexit = true;
                }
            } else if self.graph.block(switchbl).is_default_branch(edgenum) {
                defaultnottoexit = true;
            }
        }
        if !anyskiptoexit {
            return Ok(true);
        }
        if !defaultnottoexit
            && self.graph.block(switchbl).get_type() == crate::block::BlockType::MultiGoto
        {
            if let crate::block::BlockKind::MultiGoto { defaultswitch, .. } =
                self.graph.block(switchbl).kind()
            {
                if *defaultswitch {
                    defaultnottoexit = true;
                }
            }
        }
        if !defaultnottoexit {
            return Ok(true);
        }
        for edgenum in 0..sizeout {
            if self.graph.block(switchbl).get_out(edgenum) == exitblock
                && !self.graph.block(switchbl).is_default_branch(edgenum)
            {
                self.graph.set_goto_branch(switchbl, edgenum)?;
            }
        }
        Ok(false)
    }

    // -----------------------------------------------------------------------
    // (a3) cyclic loop schemas — Inc 3 (phoenix._analyze_cyclic +
    //      _match_cyclic_{while,dowhile,natural_loop} + the break/continue
    //      rewriters, realized over kuna goto flags)
    // -----------------------------------------------------------------------

    /// Find a natural loop in the live component set and either fold it into a
    /// loop block (`BlockWhileDo`/`BlockDoWhile`/`BlockInfLoop`) or *refine* it
    /// (mark its secondary exits/latches as gotos) so a later round can fold it.
    ///
    /// Port of angr `phoenix._analyze_cyclic` / `_match_cyclic_schemas`, realized
    /// structurally on the seeded `sblocks` graph (the `BlockCopy` mirror of
    /// `bblocks`).  Unlike the `CollapseStructure` `TraceDAG`/`select_goto`
    /// fallback — which virtualizes loop edges by a generic least-structurable
    /// heuristic and therefore emits a goto per non-collapsible latch/exit — this
    /// schema uses the loop's *body and exit* identification (the angr
    /// `RegionIdentifier._refine_loop` view) to pick exactly one normal exit and
    /// one continue target, turning the remaining edges into `break;`/`continue;`
    /// (kuna `f_break_goto` / `f_continue_goto` / `f_goto_edge`).  Returns `true`
    /// if it folded or refined a loop (made progress).
    fn match_cyclic_schemas(
        &mut self,
        masks: &mut Option<super::kuna_loopmasks::LoopMasks>,
    ) -> KunaResult<bool> {
        // Locate the innermost natural-loop head: a live component reached by a
        // back-edge whose own loop body contains no *other* (still-live) loop head
        // (so we structure inside-out, matching CollapseStructure's depth order).
        let heads = self.collect_loop_heads();
        let dbg = std::env::var_os("KUNA_RS_DEBUG").is_some();
        if dbg && self.loop_refine {
            // One-shot dump of the region identifier's cyclic loop projection.
            static DUMPED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !DUMPED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                for (head, l) in self.cyclic_loops().iter() {
                    eprintln!(
                        "[rs] RI loop head=0x{:x} body={} exits=[{}]",
                        head,
                        l.body.len(),
                        l.exits.iter().map(|a| format!("0x{a:x}")).collect::<Vec<_>>().join(",")
                    );
                }
            }
        }
        if heads.is_empty() {
            return Ok(false);
        }
        if dbg {
            eprintln!("[rs] cyclic heads={}", heads.len());
            for &head in heads.iter() {
                let body = self.natural_loop_body(head);
                eprintln!(
                    "[rs]   head#{} sizeout={} sizein={} body={}",
                    self.graph.block(head).get_index(),
                    self.graph.block(head).size_out(),
                    self.graph.block(head).size_in(),
                    body.iter()
                        .map(|&b| format!(
                            "#{}[o{} i{}]",
                            self.graph.block(b).get_index(),
                            self.graph.block(b).size_out(),
                            self.graph.block(b).size_in()
                        ))
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
        }
        for &head in heads.iter() {
            // Try to fold a loop that is already in a foldable structural shape —
            // its body has collapsed (via the acyclic sequence/ITE schemas) to a
            // single block that loops to `head` with at most one structural exit.
            if self.try_fold_loop(head)? {
                if dbg {
                    eprintln!("[rs] folded loop head");
                }
                return Ok(true);
            }
        }

        // SAILR P1: cyclic *natural* loop over a STRUCTURED switch body (the
        // `while ((c = getopt_long(...)) != -1) switch (c) { … }` pattern in every
        // coreutils `main`).  Gated by `regionlooprefine` (the `loop_refine`
        // flag) — only attempted on a loop the base schemas above already
        // declined, so reducible code is byte-identical regardless of the flag.
        //
        // The angr analog is `phoenix._match_cyclic_natural_loop` + the
        // switch-in-loop handling of `_refine_cyclic_core` (case→head edges marked
        // `cyclic_refinement_outgoing` rather than virtualized): mark the loop's
        // EXIT edge (the head's `c != -1` decision out) so the head collapses INTO
        // the switch body, fold the switch with its case→head back-edges as the
        // single (continue) exit, then the body self-loops and `try_fold_loop`'s
        // inf-loop rule folds it.  See `try_fold_switch_loop`.  The heads are
        // ordered once for both passes: a declined fold changes nothing.
        let ordered = if self.loop_refine { self.order_loop_heads_innermost_first(&heads) } else { Vec::new() };
        let switches = self.loop_refine && self.any_live_switch();
        if switches {
            for &head in ordered.iter() {
                if self.try_fold_switch_loop(head)? {
                    if dbg {
                        eprintln!("[rs]   switch-loop refined head#{}", self.graph.block(head).get_index());
                    }
                    return Ok(true);
                }
            }
        }

        // No directly-foldable loop.  WITHOUT the `regionlooprefine` opt-in
        // (default), we stop here: leaving a multi-exit / multi-latch / irreducible
        // loop unfolded lets the structurer fall through to the virtualize fallback
        // and ultimately back to `CollapseStructure` (proven optimal on reducible
        // loops), guaranteeing the region structurer is never worse than the
        // upstream Ghidra path (the DIV-12 default-on parity invariant).
        //
        // WITH `regionlooprefine` ON, refine the loops the base schemas could not
        // fold: virtualize their SECONDARY exits and latches to gotos so the body
        // collapses to the clean single-exit / single-latch shape `try_fold_loop`
        // accepts — the kuna analog of angr's
        // `RegionIdentifier._refine_loop_successors_to_guarded_successors`
        // (`force_loop_single_exit`).  The virtualized loop-exit gotos are then
        // lowered to `break;` by the existing `scopeBreak` pass and the back-edge
        // gotos to `continue;` by loop construction.  Only loops that would
        // otherwise fall back are touched (`try_fold_loop` already had its turn
        // above), so reducible code is byte-identical regardless of the flag.
        if self.loop_refine {
            // Innermost-first: refine the deepest loop head (largest `index`) whose
            // body contains no other live loop head, so the inside-out fold order
            // matches CollapseStructure.  Refining one head per round (returning
            // true) lets the acyclic schemas re-collapse the freed body before the
            // next loop is considered.
            // A declined refinement leaves every component in place. The
            // first change ends this round and drops the shared index.
            let live = std::cell::OnceCell::new();
            let index = (ordered.len() > 1).then_some(&live);
            let mut members = LoopMembers::default();
            let batch = !dbg && ordered.len() >= 8 && self.cyclic_loops.len() >= 8;
            let table = if batch {
                let table = masks.get_or_insert_with(|| super::kuna_loopmasks::LoopMasks::new(&self.cyclic_loops));
                let components = (0..self.size()).map(|i| self.component(i)).map(|b| (b, self.component_addr(b)));
                table.refresh(self.graph, components);
                Some(&*table)
            } else {
                None
            };
            for &head in ordered.iter() {
                // A switch-bodied loop is owned by `try_fold_switch_loop` (above):
                // its case→head **continue** back-edges must stay structural so the
                // switch folds with `exitblock == head`.  The generic refinement
                // would virtualize all-but-one of those latches to gotos, destroying
                // the `is_continue_case` shape and shattering the switch — so we skip
                // such heads here and let the switch-loop path drive them.
                if table.is_some_and(|table| table.settled(head)) {
                    continue;
                }
                if switches && self.is_switch_bodied_loop_head(head) {
                    continue;
                }
                match self.refine_loop_edges(head, index, table, &mut members)? {
                    LoopRefineOutcome::Progressed => {
                        if dbg {
                            eprintln!("[rs]   refined loop head#{}", self.graph.block(head).get_index());
                        }
                        return Ok(true);
                    }
                    LoopRefineOutcome::Irreducible | LoopRefineOutcome::NoChange => {}
                }
            }
        }
        Ok(false)
    }

    /// Whether some live component ends in a switch; without one no loop body
    /// holds a switch.
    fn any_live_switch(&self) -> bool {
        (0..self.size()).any(|i| self.graph.block(self.component(i)).is_switch_out())
    }

    /// A switch case must enter the head directly. A back-edge source
    /// always belongs to the body. An ordinary predecessor may or may
    /// not belong, so leave that case to the full natural-loop walk.
    fn switch_predecessor(&self, head: BlockId) -> Option<bool> {
        let b = self.graph.block(head);
        let mut result = Some(false);
        for i in 0..b.size_in() {
            let pred = b.get_in(i);
            if self.graph.block(pred).is_switch_out() {
                if pred == head || b.is_back_edge_in(i) {
                    return Some(true);
                }
                result = None;
            }
        }
        result
    }

    /// Is `head` the head of a *switch-bodied* natural loop — its structural body
    /// contains a `BlockSwitch`/switch-out component whose case edges loop back to
    /// `head`?  Such loops are driven by [`Self::try_fold_switch_loop`] (which keeps
    /// the case→head continues structural so `ruleBlockSwitch` folds with
    /// `exitblock == head`); the generic [`Self::refine_loop_edges`] must not touch
    /// their latches.
    fn is_switch_bodied_loop_head(&self, head: BlockId) -> bool {
        if let Some(result) = self.switch_predecessor(head) {
            return result;
        }
        let body = self.natural_loop_body(head);
        for &bl in body.iter() {
            let b = self.graph.block(bl);
            if !b.is_switch_out() {
                continue;
            }
            for e in 0..b.size_out() {
                if b.get_out(e) == head {
                    return true;
                }
            }
        }
        false
    }

    /// Order loop heads innermost-first: a head whose natural-loop body contains
    /// *no other* live loop head sorts before an outer head, so refinement (like
    /// `CollapseStructure`'s depth-ordered `loopbody`) reduces the deepest loop
    /// first and its now-collapsed body becomes a single node inside the outer
    /// loop.  Stable within a depth class by `index`.
    fn order_loop_heads_innermost_first(&self, heads: &[BlockId]) -> Vec<BlockId> {
        // For each head, count how many OTHER heads sit inside its body (its
        // "outerness").  Innermost = 0 inner heads; sort ascending by that count,
        // then by descending index (deeper RPO first) as a stable tiebreak.
        let head_set: std::collections::BTreeSet<BlockId> = heads.iter().copied().collect();
        let mut keyed: Vec<(int4, int4, BlockId)> = Vec::with_capacity(heads.len());
        for &head in heads.iter() {
            let body = self.natural_loop_body(head);
            let inner = body
                .iter()
                .filter(|&&b| b != head && head_set.contains(&b))
                .count() as int4;
            // Negated index so a higher index (deeper) sorts earlier within a class.
            keyed.push((inner, -self.graph.block(head).get_index(), head));
        }
        keyed.sort();
        keyed.into_iter().map(|(_, _, h)| h).collect()
    }

    /// Collect every live component that is a natural-loop head: it has at least
    /// one incoming **back-edge** (`f_back_edge`, marked by `structure_loops` on
    /// `bblocks` and copied into the `sblocks` `BlockCopy`s).  Returned in
    /// component order (deterministic).
    fn collect_loop_heads(&self) -> Vec<BlockId> {
        let mut heads = Vec::new();
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            let b = self.graph.block(bl);
            let sizein = b.size_in();
            for j in 0..sizein {
                if b.is_back_edge_in(j) {
                    heads.push(bl);
                    break;
                }
            }
        }
        heads
    }


    /// Compute the natural-loop body of `head`: starting from each latch (a
    /// back-edge source into `head`), walk predecessors that are dominated by
    /// `head`, collecting every node on a path back to `head`.  Classic
    /// natural-loop body, computed over the live `sblocks` graph using the
    /// dominator info (`immed_dom`/`index`) copied from `bblocks`.
    fn natural_loop_body(&self, head: BlockId) -> Vec<BlockId> {
        let mut body: Vec<BlockId> = vec![head];
        let mut in_body = crate::kuna_fasthash::FxHashSet::default();
        in_body.insert(head);
        // Seed with latches (back-edge sources into head).
        let hb = self.graph.block(head);
        let mut stack: Vec<BlockId> = Vec::new();
        for j in 0..hb.size_in() {
            if hb.is_back_edge_in(j) {
                let latch = hb.get_in(j);
                if in_body.insert(latch) {
                    body.push(latch);
                    stack.push(latch);
                }
            }
        }
        // Walk predecessors that are dominated by head (so we stay inside the loop).
        while let Some(cur) = stack.pop() {
            let cb = self.graph.block(cur);
            for j in 0..cb.size_in() {
                let p = cb.get_in(j);
                if in_body.contains(&p) {
                    continue;
                }
                // Only nodes dominated by head belong to the natural loop.
                if self.graph.dominates(head, Some(p)) {
                    in_body.insert(p);
                    body.push(p);
                    stack.push(p);
                }
            }
        }
        body
    }

    /// Try to fold a loop whose body has already collapsed so the loop is a clean
    /// structural shape the kuna loop builders accept.  Three cases, in
    /// `CollapseStructure` precedence:
    ///
    ///   * **while-do** — `head` is a 2-out condition, one out-edge is a *clause*
    ///     (single-in/single-out) that loops back to `head`, the other leaves the
    ///     loop (`BlockWhileDo`).
    ///   * **do-while** — `head` is a 2-out condition with one out-edge a self-loop
    ///     to `head` and the other leaving (`BlockDoWhile`).
    ///   * **inf-loop** — `head` is a 1-out block whose single out-edge self-loops
    ///     to `head` (`BlockInfLoop`).
    ///
    /// These mirror `CollapseStructure::ruleBlockWhileDo/DoWhile/InfLoop` exactly,
    /// but are only attempted on a confirmed loop head; the difference vs. Ghidra
    /// is purely *which edges have been virtualized to gotos first* (`refine_loop_edges`).
    fn try_fold_loop(&mut self, head: BlockId) -> KunaResult<bool> {
        let b = self.graph.block(head);
        let sizeout = b.size_out();

        // inf-loop: single out-edge looping back onto head.
        if sizeout == 1 {
            if b.is_goto_out(0) || b.is_switch_out() {
                return Ok(false);
            }
            if b.get_out(0) != head {
                return Ok(false);
            }
            let graph_id = self.graph_id;
            self.graph.new_block_inf_loop(graph_id, head);
            return Ok(true);
        }
        if sizeout != 2 || b.is_switch_out() || !self.renders_branch(head) {
            return Ok(false);
        }
        if b.is_goto_out(0) || b.is_goto_out(1) {
            return Ok(false);
        }

        // do-while: one of head's out-edges self-loops to head
        // (`CollapseStructure::ruleBlockDoWhile`).  The loop must execute on the
        // TRUE condition; if the self-loop is the FALSE edge (i == 0) we flip the
        // condition (recording the deferred data-flow half) — exactly as
        // `ruleBlockDoWhile` calls `negateCondition`.
        for i in 0..2 {
            if self.graph.block(head).get_out(i) == head {
                if i == 0 {
                    self.negate_condition_rec(head, true);
                }
                let graph_id = self.graph_id;
                self.graph.new_block_do_while(graph_id, head);
                return Ok(true);
            }
        }

        // while-do: one out-edge is a clause (single-in/single-out) that loops
        // back to head; the other leaves the loop
        // (`CollapseStructure::ruleBlockWhileDo`).  The clause must be the TRUE
        // exit of head; if it is the FALSE exit (i == 0) we flip the condition.
        //
        // Crucial guard (`ruleBlockWhileDo` `blockaction.cc:1535`): the head must
        // NOT be an interior-goto target.  If a virtualized continue-goto (or any
        // other goto edge) targets the head, folding it as a top-tested while-do
        // would render the head's condition with a `label:` *inside* the
        // `while (...)` expression — malformed C.  Such a loop is really an
        // infinite loop with the head-condition as an `if (...) break;` in the
        // body; rejecting here lets `refine_loop_edges` virtualize the head's exit
        // edge so the loop folds as a `BlockInfLoop` instead (the OFF/Ghidra form).
        if self.graph.block(head).is_interior_goto_target() {
            return Ok(false);
        }
        // (kuna) Companion malformed-while-head guard for the `regionlooprefine`
        // path.  A refined multi-latch loop can present a head that has absorbed an
        // inner loop / if / switch — i.e. the head is a `BlockList` (or another
        // non-condition graph subtype) rather than a bare condition block.  Folding
        // such a head as a *top-tested* while-do would render those control-flow
        // statements INSIDE the `while (...)` controlling expression — malformed C
        // (a full `while (...) {...}` loop nested in another loop's condition, as
        // seen on libedit `vi_history_word`).  A valid while-do head is always a
        // single condition block: a `BlockCopy` (comma-expression basic block, e.g.
        // `while (v = *p, iswspace(v) != 0)`) or a folded `BlockCondition` (`&&`/`||`
        // of such).  Reject anything else so the loop falls through to the
        // `BlockInfLoop` form (`while(true){ …; if(!cond) break; … }`) — the OFF /
        // Ghidra rendering.  Gated on `loop_refine`: the base structurer (which
        // produces the 675 byte-identical datatests, and to which `regionlooprefine`
        // ON is byte-identical on reducible code) is left completely untouched.
        if self.loop_refine
            && !matches!(
                self.graph.block(head).get_type(),
                crate::block::BlockType::Copy | crate::block::BlockType::Condition
            )
        {
            return Ok(false);
        }
        for i in 0..2 {
            let clause = self.graph.block(head).get_out(i);
            if clause == head {
                continue;
            }
            let cb = self.graph.block(clause);
            if cb.size_in() != 1 || cb.size_out() != 1 {
                continue;
            }
            if cb.is_switch_out() || cb.is_goto_out(0) {
                continue;
            }
            if cb.get_out(0) != head {
                continue; // clause must loop back to head
            }
            // Overflow syntax (`CollapseStructure::ruleBlockWhileDo`,
            // `blockaction.cc:1518`): a top-tested while-do whose condition block
            // (`head`) is *complex* (a BlockList/BlockIf sequence — anything but a
            // single BlockCopy/BlockCondition, per `FlowBlock::isComplex`) cannot be
            // rendered inline as a comma-separated `while (<expr>)` — the emitter
            // would print the region's nested `if`/statements *inside* the loop's
            // condition parentheses (malformed C).  Ghidra flags such a loop with
            // overflow syntax so it renders as
            // `while (true) { <cond-body>; if (<cond>) break; <clause-body> }`, and
            // flips the loop-continue edge accordingly: the clause must be the FALSE
            // out under overflow syntax
            // (the break fires on the TRUE cond), the TRUE out without it.  Mirrors
            // `ruleBlockWhileDo` exactly, so a non-complex head (`overflow == false`)
            // keeps the existing `negate-when-i==0` behavior byte-for-byte.
            let overflow = self.is_complex(head);
            if (i == 0) != overflow {
                self.negate_condition_rec(head, true);
            }
            let graph_id = self.graph_id;
            let newbl = self.graph.new_block_while_do(graph_id, head, clause);
            if overflow {
                self.graph.block_mut(newbl).set_overflow_syntax();
            }
            return Ok(true);
        }

        Ok(false)
    }

    /// SAILR P1 — the cyclic *natural loop over a structured switch body*
    /// (`while ((c = getopt_long(...)) != -1) switch (c) { … }`, the coreutils
    /// `main` pattern).  This is the kuna analog of angr
    /// `phoenix._match_cyclic_natural_loop` + the switch-in-loop edge marking of
    /// `_refine_cyclic_core` (lines ~911-915: a case→head edge is marked
    /// `cyclic_refinement_outgoing` — foldable as `continue` — instead of being
    /// virtualized away).
    ///
    /// # The gap this closes
    ///
    /// `try_fold_loop` rejects a loop whose body is a *switch* (its
    /// `is_switch_out()` guards) and the generic `refine_loop_edges` virtualizes
    /// the case→head latches to gotos one at a time, which **shatters** the switch
    /// (its cases become disconnected `BlockGoto` islands so the acyclic switch
    /// schema can never fold them) — the structurer then STUCKs and the whole
    /// function reverts to `CollapseStructure`.
    ///
    /// # The fold (two halves)
    ///
    /// 1. **Mark + collapse** (this method).  Virtualize every edge that crosses the
    ///    loop boundary to a `goto`: the head's loop-exit (`c != -1`) edge, the
    ///    switch's case→head **continue** back-edges, and any case→outside **break**
    ///    edges.  Each virtualized case becomes a *terminal* `BlockGoto` the
    ///    unmodified `ruleBlockSwitch` (`match_acyclic_switch_cases`) accepts, so the
    ///    switch collapses to a `BlockSwitch` and the body sequence
    ///    `head; …; BlockSwitch` reduces to ONE goto-only component.  The head's
    ///    address is recorded in `pending_inf_loops`.
    /// 2. **Re-wrap** ([`Self::match_pending_inf_loop`]).  Once that component has
    ///    fully collapsed, wrap it into a `BlockInfLoop` (the kuna analog of angr's
    ///    `LoopNode("while", true, seq)`).  The `scopeBreak` pass lowers the
    ///    goto-to-head edges to `continue;` and the goto-to-outside edges to
    ///    `break;`, exactly as for the `CollapseStructure` path.
    ///
    /// This mirrors angr's filtered-view trick (`_f()` hides the
    /// `cyclic_refinement_outgoing`-marked edges so the acyclic schemas collapse the
    /// switch, then `_match_cyclic_natural_loop` folds the body) using kuna's
    /// structural `set_goto_branch` marks instead.
    ///
    /// Returns `true` (made progress) iff it virtualized the boundary edges of a
    /// genuine switch-bodied natural loop.  Honest-partial: a loop that is not this
    /// shape is left untouched for `refine_loop_edges` / the virtualize fallback.
    fn try_fold_switch_loop(&mut self, head: BlockId) -> KunaResult<bool> {
        // The head must be a 2-out decision (the loop test), not already a goto/
        // switch, and not an interior-goto target (a continue-goto already aimed at
        // it would make a head-tested loop malformed; an inf-loop is fine, but we
        // only fold the exit edge here and let the inf-loop rule run later).
        let dbg = std::env::var_os("KUNA_RS_DEBUG").is_some();
        let hb = self.graph.block(head);
        if hb.size_out() != 2 || hb.is_switch_out() {
            if dbg { eprintln!("[rs]   sw-loop head#{} bail: sizeout={} switchout={}", self.graph.block(head).get_index(), hb.size_out(), hb.is_switch_out()); }
            return Ok(false);
        }
        if hb.is_goto_out(0) || hb.is_goto_out(1) {
            if dbg { eprintln!("[rs]   sw-loop head#{} bail: goto out", self.graph.block(head).get_index()); }
            return Ok(false);
        }

        // Resolve the loop body STRUCTURALLY (the natural-loop walk: nodes dominated
        // by `head` that reach a latch of `head`).  We deliberately do NOT use the
        // region identifier's projection here: RI absorbs the whole dominated
        // continuation after the loop (for the getopt loop it projects the entire
        // `main`), so its body is far too broad to tell the head's loop-exit edge
        // from the body.  The structural body is exactly `{head} ∪ {switch + cases
        // that loop back}` — the tight getopt loop.
        if !dbg && self.switch_predecessor(head) == Some(false) {
            return Ok(false);
        }
        let head_addr = self.component_addr(head);
        let body_vec = self.natural_loop_body(head);
        let in_body: std::collections::BTreeSet<BlockId> = body_vec.iter().copied().collect();

        // Single-entry only: an irreducible (multi-entry) head can't fold this way.
        if self.head_extra_entries(head, |id| in_body.contains(&id)) > 0 {
            if dbg { eprintln!("[rs]   sw-loop head#{} bail: multi-entry", self.graph.block(head).get_index()); }
            return Ok(false);
        }

        // Find a switch component in the body whose case edges loop back to `head`
        // (the `continue`s).  Without such a switch this is not the getopt pattern;
        // leave it to `refine_loop_edges`.
        let mut switch_bl: Option<BlockId> = None;
        for &bl in in_body.iter() {
            let b = self.graph.block(bl);
            if !b.is_switch_out() {
                continue;
            }
            for e in 0..b.size_out() {
                if b.get_out(e) == head {
                    switch_bl = Some(bl);
                    break;
                }
            }
            if switch_bl.is_some() {
                break;
            }
        }
        let switch_bl = match switch_bl {
            Some(s) => s,
            None => {
                if dbg { eprintln!("[rs]   sw-loop head#{} bail: no switch->head in body (bodylen={})", self.graph.block(head).get_index(), in_body.len()); }
                return Ok(false);
            }
        };
        if dbg { eprintln!("[rs]   sw-loop head#{} HAS switch->head, bodylen={}", self.graph.block(head).get_index(), in_body.len()); }

        // Identify the head's loop-EXIT out-edge: the decision out whose target is
        // NOT in the structural body (it leaves the loop) and is not a back-edge.
        // The other out-edge flows into the switch body.  If both outs stay in the
        // body (no head exit) or both leave, this isn't the shape we fold.
        let mut exit_edge: Option<int4> = None;
        for e in 0..2 {
            let dst = self.graph.block(head).get_out(e);
            if dst == head {
                continue;
            }
            let in_body_dst = in_body.contains(&dst);
            let is_back = self.graph.block(head).is_back_edge_out(e);
            if !in_body_dst && !is_back {
                if exit_edge.is_some() {
                    if dbg { eprintln!("[rs]   sw-loop head#{} bail: two head exits", self.graph.block(head).get_index()); }
                    return Ok(false); // two exits off the head — not this shape
                }
                exit_edge = Some(e);
            }
        }
        let exit_edge = match exit_edge {
            Some(e) => e,
            None => {
                if dbg { eprintln!("[rs]   sw-loop head#{} bail: no clean head exit edge", self.graph.block(head).get_index()); }
                return Ok(false);
            }
        };

        // Collect EVERY boundary edge of the structural loop body that is not yet a
        // goto: the head's loop-exit edge, the switch's case→head **continue**
        // back-edges, and any case→outside **break** edges.  Virtualizing all of
        // them turns each switch case into a *terminal* `BlockGoto` (sizeout 0) the
        // unmodified `ruleBlockSwitch` accepts, so the switch collapses cleanly; the
        // body sequence `head; …; BlockSwitch` then reduces to ONE goto-only
        // component which `match_pending_inf_loop` wraps as a `BlockInfLoop`.
        //
        // This mirrors angr's filtered-view trick (`_f()` hides the marked
        // `cyclic_refinement_outgoing` edges so the acyclic schemas collapse the
        // switch, then `_match_cyclic_natural_loop` folds the body) using kuna's
        // structural `set_goto_branch` marks.  `scopeBreak` lowers a goto-to-head to
        // `continue;` (set explicitly at the inf-loop wrap) and a goto-to-outside to
        // `break;`.
        // We DELIBERATELY KEEP the head's own loop-exit edge structural (it stays a
        // 2-out decision): that prevents the sequence schema from merging the loop
        // *preheader* into the body (which would move the head off the front leaf and
        // hide it from `match_pending_inf_loop`).  After the switch folds, the head
        // becomes a `BlockIf` whose then-clause is the switch and whose single
        // out-edge is the loop exit — exactly the body `match_pending_inf_loop` wraps
        // as a `BlockInfLoop` with that exit as the loop successor (the break target).
        let _ = exit_edge; // confirmed the single clean head exit above; kept structural
        // Virtualize ONLY the **break** edges: a body out-edge whose target is
        // OUTSIDE the loop body and is NOT the head (e.g. the switch's `default:
        // usage();` case).  We KEEP the case→head **continue** back-edges structural:
        // the extended `try_switch_cases` (`is_continue_case`) treats a switch case
        // whose only out is a back-edge to the loop head as a TERMINAL continue case,
        // so the switch folds with `exitblock == head`; the resulting `BlockSwitch`
        // keeps a single consolidated back-edge to `head`, and `try_fold_loop`'s
        // while-do rule folds `head{BlockSwitch→head}` into a `BlockWhileDo`.  Keeping
        // the head's exit edge structural keeps it a 2-out decision (the loop test).
        let mut boundary_edges: Vec<(BlockId, int4)> = Vec::new();
        for &bl in in_body.iter() {
            if bl == head {
                continue; // keep BOTH head out-edges structural (exit + into-switch)
            }
            let b = self.graph.block(bl);
            for e in 0..b.size_out() {
                let dst = b.get_out(e);
                if dst == head || in_body.contains(&dst) {
                    continue; // continue back-edge or internal edge — KEEP
                }
                if b.is_goto_out(e) || b.is_back_edge_out(e) {
                    continue; // already virtualized / a back-edge
                }
                boundary_edges.push((bl, e));
            }
        }

        if boundary_edges.is_empty() {
            // No break edges to virtualize — the switch's only non-continue exit is
            // already the head.  Leave it to `try_switch_cases` + `try_fold_loop`;
            // making no change here avoids spinning.
            if dbg { eprintln!("[rs]   sw-loop head#{} no break edges (switch already single-exit=head)", self.graph.block(head).get_index()); }
            return Ok(false);
        }

        if dbg {
            eprintln!(
                "[rs]   sw-loop head#{} VIRTUALIZING {} break edges (switch#{}) @0x{:x}",
                self.graph.block(head).get_index(), boundary_edges.len(),
                self.graph.block(switch_bl).get_index(),
                head_addr.unwrap_or(0),
            );
        }

        // Virtualize the break edges to gotos.  The head's exit edge and the
        // case→head continue back-edges stay structural so the switch folds with
        // `exitblock == head` and the loop folds as a `BlockWhileDo`.
        for (src, e) in boundary_edges {
            self.graph.set_goto_branch(src, e)?;
        }

        // The break virtualizations are progress; the surrounding cascade re-runs and
        // (with the loop body protected from `virtualize_one_edge`) folds the switch
        // with `exitblock == head`/`exit=false`.  Once the body has collapsed,
        // `match_pending_inf_loop`/`try_fold_loop` fold the loop.  Recording the body
        // address set lets `match_pending_inf_loop` re-resolve and absorb the body.
        if let Some(a) = head_addr {
            self.pending_inf_loops.insert(a);
            self.pending_body_addrs.insert(a, self.body_addr_set(&in_body));
        }
        Ok(true)
    }

    /// The set of front-leaf start addresses of the live components currently in the
    /// loop body `in_body` — a stable key set the body components can be re-resolved
    /// through after they merge/fold during the atomic drive.
    fn body_addr_set(
        &self,
        in_body: &std::collections::BTreeSet<BlockId>,
    ) -> FxHashSet<uintb> {
        let mut s = FxHashSet::default();
        for &bl in in_body.iter() {
            if let Some(a) = self.component_addr(bl) {
                s.insert(a);
            }
        }
        s
    }

    /// SAILR P1 — absorb the live loop body (the components whose front-leaf address
    /// is in `body_addrs`, rooted at `head_addr`) into one `BlockInfLoop` via
    /// [`BlockGraph::new_block_inf_loop_region`].  The kuna analog of angr
    /// `phoenix._match_cyclic_natural_loop`: collect the whole cycle into one loop
    /// node rather than requiring it to pre-collapse to a single block.
    ///
    /// Preconditions for a clean, valid-C fold (else returns `false`, honest-partial):
    ///   * the head component is live and is the only body member with an external
    ///     (non-body) in-edge — i.e. the region is single-entry (the preheader);
    ///   * every body member's structural out-edges lead to the next member, or from
    ///     the last one to the head; all others are already gotos (continues/breaks).
    fn try_absorb_body_region(&mut self, head_addr: uintb) -> KunaResult<bool> {
        let Some(body_addrs) = self.pending_body_addrs.get(&head_addr) else {
            return Ok(false);
        };
        let Some(head) = self.resolve_head(Some(head_addr)) else {
            return Ok(false);
        };
        let dbg = std::env::var_os("KUNA_RS_DEBUG").is_some();
        let mut members = vec![head];
        let mut member_set = FxHashSet::default();
        member_set.insert(head);
        for i in 0..self.size() {
            let bl = self.component(i);
            if bl == head || !self.component_addr(bl).is_some_and(|a| body_addrs.contains(&a)) {
                continue;
            }
            // A live switch cannot be absorbed. Keep the full diagnostic order.
            if !dbg && self.graph.block(bl).is_switch_out() {
                return Ok(false);
            }
            members.push(bl);
            member_set.insert(bl);
        }
        if members.len() < 2 {
            return Ok(false);
        }

        // Single-entry check: only the head may have an external structural in-edge
        // (the preheader).  Any other body member reached from outside the body by a
        // structural edge means the region is not single-entry → bail.
        for &m in members.iter() {
            if m == head {
                continue;
            }
            let mb = self.graph.block(m);
            for j in 0..mb.size_in() {
                let p = mb.get_in(j);
                if !member_set.contains(&p) && !mb.is_goto_in(j) {
                    if dbg { eprintln!("[rs]   absorb bail: member#{} has external in from #{} (multi-entry)", self.graph.block(m).get_index(), self.graph.block(p).get_index()); }
                    return Ok(false);
                }
            }
        }

        // The loop prints its members one after the other, so a live edge can only
        // lead to the next member, or from the last one back to the head. Any other
        // one, such as a test nothing has folded yet, would print nowhere.
        for (k, &m) in members.iter().enumerate() {
            let next = members.get(k + 1).copied().unwrap_or(head);
            let mb = self.graph.block(m);
            if (0..mb.size_out()).any(|e| !mb.is_goto_out(e) && mb.get_out(e) != next) {
                if dbg { eprintln!("[rs]   absorb bail: member#{} has a live edge out of order", mb.get_index()); }
                return Ok(false);
            }
        }

        // Every member must already be structured enough to render (no live bare
        // switch head — its cases must have folded).
        for &m in members.iter() {
            if self.graph.block(m).is_switch_out() {
                if dbg { eprintln!("[rs]   absorb bail: member#{} still a live switch", self.graph.block(m).get_index()); }
                return Ok(false);
            }
        }
        if dbg { eprintln!("[rs]   absorb OK: wrapping {} members as inf-loop", members.len()); }

        // Mark the interior continue gotos (goto→head) as `continue;` before wrapping.
        for &m in members.iter() {
            self.mark_continue_gotos(m, head_addr);
        }

        let graph_id = self.graph_id;
        self.graph.new_block_inf_loop_region(graph_id, &members);
        Ok(true)
    }

    /// Re-resolve a loop head component by its recorded front-leaf address (used by
    /// the `try_fold_switch_loop` atomic drive, since the head's `BlockId` changes
    /// as it merges).  Returns the live component whose front leaf is `addr`.
    fn resolve_head(&self, addr: Option<uintb>) -> Option<BlockId> {
        let addr = addr?;
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            if self.component_addr(bl) == Some(addr) {
                return Some(bl);
            }
        }
        None
    }

    /// SAILR P1 — wrap a collapsed switch-bodied loop body (whose boundary edges
    /// `try_fold_switch_loop` virtualized to gotos) back into a `BlockInfLoop`.
    ///
    /// After `try_fold_switch_loop` virtualizes a loop's exit + every boundary edge
    /// (continues and breaks) to gotos, the acyclic schemas collapse the body
    /// `head; …; BlockSwitch` into a SINGLE component whose only out-edges (if any)
    /// are gotos — it is no longer cyclic, so `collect_loop_heads` cannot see it.
    /// This schema finds that component by its recorded front-leaf head address and
    /// folds it into a `BlockInfLoop` (the kuna analog of angr's
    /// `LoopNode("while", true, seq)`).  A goto inside the body whose target is the
    /// loop head is marked `f_continue_goto` here so `scopeBreak`/the printer render
    /// it as `continue;`; a goto whose target leaves the loop is lowered to `break;`
    /// by `scopeBreak`.
    ///
    /// Conservative match (honest-partial): the component must (a) cover a pending
    /// head address as its front leaf, (b) not still be a bare switch mid-collapse,
    /// and (c) have no structural (non-goto) out-edge that leaves the loop.  The
    /// switch's continue/break cases inside the body must already be virtualized to
    /// gotos.  Anything else is left for a later
    /// round; if the body never converges the pending entry never fires and the loop
    /// falls back cleanly.
    fn match_pending_inf_loop(&mut self) -> KunaResult<bool> {
        if self.pending_inf_loops.is_empty() {
            return Ok(false);
        }
        // Try to absorb each pending switch-loop body whose members have finished
        // folding (the switch → `BlockSwitch`, the pre-switch conditionals →
        // `BlockIf`).  Iterate over a snapshot since a successful absorb mutates the
        // pending set.
        let pending: Vec<uintb> = self.pending_inf_loops.iter().copied().collect();
        for addr in pending {
            if self.try_absorb_body_region(addr)? {
                self.pending_inf_loops.remove(&addr);
                self.pending_body_addrs.remove(&addr);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Mark every `BlockGoto`/`BlockIf`-goto inside the just-collapsed loop body
    /// `bl` whose goto target is the loop head (front-leaf address `head_addr`) as a
    /// `continue;` (`f_continue_goto`).  kuna's `scopeBreak` only establishes
    /// `break;`; the `continue;` flag must be set at loop construction (per the note
    /// in `kuna_loopbreak_recovery`), which is what this does — turning the getopt
    /// switch's `goto loop-head` cases into `continue;`.
    fn mark_continue_gotos(&mut self, bl: BlockId, head_addr: uintb) {
        use crate::block::{block_flags, BlockKind, BlockType};
        // Walk the component subtree; a Goto/If/MultiGoto whose target's front-leaf
        // address is the loop head becomes a continue.
        let mut stack = vec![bl];
        while let Some(cur) = stack.pop() {
            match self.graph.block(cur).get_type() {
                BlockType::Goto => {
                    if let Some(tgt) = self.graph.block(cur).get_goto_target() {
                        if self.component_addr(tgt) == Some(head_addr) {
                            if let BlockKind::Goto { gototype, .. } =
                                self.graph.block_mut(cur).kind_mut()
                            {
                                *gototype = block_flags::f_continue_goto;
                            }
                        }
                    }
                }
                BlockType::If => {
                    if let Some(tgt) = self.graph.block(cur).get_if_goto_target() {
                        if self.component_addr(tgt) == Some(head_addr) {
                            if let BlockKind::If { gototype, .. } =
                                self.graph.block_mut(cur).kind_mut()
                            {
                                *gototype = block_flags::f_continue_goto;
                            }
                        }
                    }
                }
                _ => {}
            }
            // Recurse into sub-components (BlockList/If/Switch/etc.).
            let sz = self.graph.block(cur).get_size();
            for k in 0..sz {
                stack.push(self.graph.block(cur).get_block(k));
            }
        }
    }

    fn project_loop_body(
        &self,
        head: BlockId,
        body: &std::collections::BTreeSet<uintb>,
        index: Option<&std::cell::OnceCell<LiveByAddress>>,
        members: &mut LoopMembers,
    ) {
        let n = self.size();
        // For one head or a large body, scan the smaller live graph directly.
        let Some(index) = index.filter(|_| body.len() < n as usize) else {
            let live = (0..n)
                .map(|i| self.component(i))
                .filter(|&b| self.component_addr(b).is_some_and(|addr| body.contains(&addr)));
            return members.fill(head, live);
        };
        let live = index.get_or_init(|| {
            let mut live = LiveByAddress::default();
            live.reserve(n as usize);
            for i in 0..n {
                let bl = self.component(i);
                if let Some(addr) = self.component_addr(bl) {
                    live.entry(addr).or_default().push(bl);
                }
            }
            live
        });
        members.fill(head, body.iter().filter_map(|addr| live.get(addr)).flatten().copied());
    }

    /// Refine a not-yet-foldable loop by marking its *secondary* control edges as
    /// gotos, so the body collapses to a single self-loop the fold rules accept.
    ///
    /// This is the kuna analog of angr `_refine_cyclic_core` + the
    /// break/continue rewriters: pick ONE normal exit and ONE continue target
    /// (the back-edge to `head`), and convert
    ///
    ///   * every **secondary back-edge** (a latch edge to `head` that is not the
    ///     single primary latch) into a `continue;` (`f_continue_goto` on the
    ///     block + `f_goto_edge` on the edge);
    ///   * every **secondary exit edge** (a body→non-body edge whose target is not
    ///     the chosen normal exit) into a `break;` (`f_break_goto` + `f_goto_edge`)
    ///     when its target is the normal exit, or a plain `goto` otherwise;
    ///   * a **loop-entry edge into the middle of the body** (an edge from outside
    ///     the loop to a body node other than `head` — the head-in-body /
    ///     irreducible case) into a `goto` so the body becomes single-entry.
    ///
    /// Returns [`LoopRefineOutcome::Progressed`] if it marked at least one edge,
    /// [`LoopRefineOutcome::Irreducible`] if the loop is multi-entry at the head
    /// (cannot be refined — caller falls back), or [`LoopRefineOutcome::NoChange`]
    /// if nothing needed refining (already single-exit / single-latch; the base
    /// `try_fold_loop` will fold it, or it is a not-yet-collapsed body that a later
    /// round handles).  Per angr *without* `force_loop_single_exit`, one secondary
    /// exit may legitimately remain a single goto — that's acceptable and still
    /// strictly fewer gotos than Ghidra's per-latch virtualization.
    ///
    /// Gated by `regionlooprefine` (the `self.loop_refine` flag), and only invoked
    /// on a loop the base cyclic schemas already declined to fold, so a reducible
    /// loop never reaches here and output is byte-identical with the flag off.
    fn refine_loop_edges(
        &mut self,
        head: BlockId,
        index: Option<&std::cell::OnceCell<LiveByAddress>>,
        table: Option<&super::kuna_loopmasks::LoopMasks>,
        members: &mut LoopMembers,
    ) -> KunaResult<LoopRefineOutcome> {
        // Resolve the loop using the region identifier's projection if we have it
        // (the angr refined loop body + successor frontier, which absorbs the
        // dominated switch-case successors a structural natural-loop walk misses).
        // The loop is keyed by its head's basic-block start address.
        let head_addr = self.component_addr(head);
        if head_addr.is_some() {
            self.cyclic_loops();
        }
        let ri_loop = head_addr.and_then(|a| self.cyclic_loops.get(&a));

        // Build the live loop-body component set + exit-address set, either from the
        // RI projection (preferred) or the structural natural-loop walk (fallback,
        // when the head has no RI loop — e.g. a loop only the structural marker
        // sees).  A live component is "in the body" when its front-leaf address is
        // in the RI body set.
        let dbg = std::env::var_os("KUNA_RS_DEBUG").is_some();
        match ri_loop {
            Some(l) => {
                if let Some(live) = table.and_then(|t| t.body(head, l.body.len())) {
                    members.fill(head, live);
                } else {
                    self.project_loop_body(head, &l.body, index, members);
                }
            }
            None => members.fill(head, self.natural_loop_body(head).into_iter()),
        }
        let in_body = |id| members.contains(id);

        // (1) Latch edges: back-edges into `head` from a body component.
        let mut latch_edges: Vec<(BlockId, int4)> = Vec::new();
        {
            let hb = self.graph.block(head);
            for j in 0..hb.size_in() {
                if hb.is_back_edge_in(j) {
                    let latch = hb.get_in(j);
                    let lb = self.graph.block(latch);
                    for e in 0..lb.size_out() {
                        if lb.get_out(e) == head && lb.is_back_edge_out(e) && !lb.is_goto_out(e) {
                            latch_edges.push((latch, e));
                        }
                    }
                }
            }
        }

        // (2) Exit edges (body → non-body) and mid-body entry edges
        //     (non-body → body node ≠ head).  A target is "non-body" when it is not
        //     a body component; with the RI exit set, a body→exit edge is an exit.
        let mut exit_edges: Vec<(BlockId, int4, BlockId)> = Vec::new();
        let mut mid_entry_edges: Vec<(BlockId, int4)> = Vec::new();
        for &bl in &members.blocks {
            let b = self.graph.block(bl);
            for e in 0..b.size_out() {
                let dst = b.get_out(e);
                if dst == bl {
                    continue;
                }
                if !in_body(dst) && !b.is_goto_out(e) && !b.is_back_edge_out(e) {
                    exit_edges.push((bl, e, dst));
                }
            }
            if bl != head {
                let sin = b.size_in();
                for j in 0..sin {
                    let p = b.get_in(j);
                    if in_body(p) {
                        continue;
                    }
                    if dbg {
                        // Keep counting every match for parallel edges in the trace.
                        let pb = self.graph.block(p);
                        for e in 0..pb.size_out() {
                            if pb.get_out(e) == bl && !pb.is_goto_out(e) && !pb.is_back_edge_out(e) {
                                mid_entry_edges.push((p, e));
                            }
                        }
                    } else if !b.is_goto_in(j) && !b.is_back_edge_in(j) {
                        mid_entry_edges.push((p, b.get_in_rev_index(j)));
                    }
                }
            }
        }

        if dbg {
            eprintln!(
                "[rs]     refine head=0x{:x} ri={} body={} latches={} exits={} mid={} head_xin={}",
                head_addr.unwrap_or(0),
                ri_loop.is_some(),
                members.blocks.len(),
                latch_edges.len(),
                exit_edges.len(),
                mid_entry_edges.len(),
                self.head_extra_entries(head, in_body),
            );
        }

        // Irreducible at the head (multi-entry that is not a back-edge): when the
        // head is a real RI loop head, virtualize the *extra* head entries (the
        // abnormal-entry edges that make it multi-entry) to gotos so the loop
        // becomes single-entry — the kuna analog of angr's abnormal-entries
        // handling.  When it is NOT a real RI loop head (a structural false
        // positive, e.g. a high-in-degree continuation merge the natural-loop walk
        // mistakes for a loop), refinement must not touch it — bail so the merge is
        // handled by the acyclic schemas / virtualize fallback instead.
        if self.head_extra_entries(head, in_body) > 0 {
            if ri_loop.is_none() {
                return Ok(LoopRefineOutcome::Irreducible);
            }
            let extra = self.head_extra_entry_edges(head, in_body);
            let mut any = false;
            for (src, e) in extra {
                self.graph.set_goto_branch(src, e)?;
                any = true;
            }
            return Ok(if any {
                LoopRefineOutcome::Progressed
            } else {
                LoopRefineOutcome::Irreducible
            });
        }

        let mut progressed = false;

        // (3a) Mid-body entries → goto (make the loop single-entry at head).
        for (src, e) in mid_entry_edges.iter() {
            self.graph.set_goto_branch(*src, *e)?;
            progressed = true;
        }
        if progressed {
            return Ok(LoopRefineOutcome::Progressed);
        }

        // (3b) Secondary latches → goto (continue).  Keep ONE primary latch
        //      structural (the deepest, highest-index source) so the fold rules
        //      have the single back-edge they need; virtualize the rest.
        if latch_edges.len() > 1 {
            let primary = latch_edges
                .iter()
                .copied()
                .max_by_key(|&(latch, _)| self.graph.block(latch).get_index())
                .unwrap();
            for &(latch, e) in latch_edges.iter() {
                if (latch, e) == primary {
                    continue;
                }
                self.graph.set_goto_branch(latch, e)?;
                progressed = true;
            }
            if progressed {
                return Ok(LoopRefineOutcome::Progressed);
            }
        }

        // (3c) Secondary exits → goto (break).  Keep ONE structural exit (to the
        //      chosen normal-exit target) and virtualize every other exit edge.
        //      The kept exit lets the loop fold (single structural exit + single
        //      back-edge → while/do-while/inf-loop); `scopeBreak` then lowers the
        //      virtualized loop-exit gotos to `break;`.
        if exit_edges.len() > 1 {
            // Resolve the normal exit only when we have a choice to make.
            let normal_exit = self.choose_normal_exit_grounded(&exit_edges, ri_loop.map(|l| &l.exits));
            let upstream = self.choose_structural_exit(head, &exit_edges, normal_exit);
            let keep = match self.condition_exit(head, &exit_edges) {
                Some(k) => {
                    if Some(k) != upstream {
                        self.cond_used.set(true);
                    }
                    Some(k)
                }
                None => upstream,
            };
            for &(src, e, _dst) in exit_edges.iter() {
                if Some((src, e)) == keep {
                    continue;
                }
                self.graph.set_goto_branch(src, e)?;
                progressed = true;
            }
        }

        Ok(if progressed {
            LoopRefineOutcome::Progressed
        } else {
            LoopRefineOutcome::NoChange
        })
    }

    /// (kuna, `option loopcondhoist`) The exit edge of the block whose test is the
    /// loop's condition, see [`crate::p8_structure::kuna_loopcond`].
    fn condition_exit(&self, head: BlockId, exit_edges: &[(BlockId, int4, BlockId)]) -> Option<(BlockId, int4)> {
        use crate::p8_structure::kuna_loopcond::{condition, Cond};
        let rule = self.loop_cond?;
        let exit_of = |bl: BlockId| exit_edges.iter().find(|&&(s, _, _)| s == bl).map(|&(s, e, _)| (s, e));
        let hb = self.graph.block(head);
        let mut latches: Vec<BlockId> = Vec::new();
        for j in 0..hb.size_in() {
            let l = hb.get_in(j);
            if hb.is_back_edge_in(j) && !hb.is_goto_in(j) && l != head && !latches.contains(&l) {
                latches.push(l);
            }
        }
        let info = |bl: BlockId| (self.component_addr(bl), self.graph.block(bl).size_out() == 2 && exit_of(bl).is_some());
        let latch_info: Vec<(Option<u64>, bool)> = latches.iter().map(|&l| info(l)).collect();
        match condition(rule, info(head), &latch_info)? {
            Cond::Head => exit_of(head),
            Cond::Latch(i) => exit_of(latches[i]),
        }
    }

    /// Choose the loop's normal exit target.  With the region identifier's exit
    /// frontier (`exit_addrs`), prefer the live exit edge whose destination address
    /// is the LOWEST in that frontier (a deterministic, region-grounded surrogate
    /// for the angr post-order-earliest normal exit).  Otherwise fall back to
    /// [`Self::choose_normal_exit`] (most-targeted, ties by index).
    fn choose_normal_exit_grounded(
        &self,
        exit_edges: &[(BlockId, int4, BlockId)],
        exit_addrs: Option<&std::collections::BTreeSet<uintb>>,
    ) -> Option<BlockId> {
        if let Some(addrs) = exit_addrs {
            if !addrs.is_empty() {
                // Among the live exit-edge destinations, pick the one whose address
                // is smallest (BTreeSet iterates ascending, so the first matching
                // frontier address that has a live edge wins).
                let mut best: Option<(uintb, BlockId)> = None;
                for &(_, _, dst) in exit_edges.iter() {
                    if let Some(a) = self.component_addr(dst) {
                        if addrs.contains(&a) {
                            match best {
                                None => best = Some((a, dst)),
                                Some((ba, _)) if a < ba => best = Some((a, dst)),
                                _ => {}
                            }
                        }
                    }
                }
                if let Some((_, dst)) = best {
                    return Some(dst);
                }
            }
        }
        self.choose_normal_exit(exit_edges)
    }

    /// Pick the single exit edge to keep structural when refining a multi-exit
    /// loop: prefer an exit whose source is the loop head (so the head's natural
    /// 2-out condition remains the loop test → a clean while/do-while), else the
    /// earliest exit edge by `(src index, dst index)`.  Returns `(src, edge)`.
    fn choose_structural_exit(
        &self,
        head: BlockId,
        exit_edges: &[(BlockId, int4, BlockId)],
        normal_exit: Option<BlockId>,
    ) -> Option<(BlockId, int4)> {
        // 1. An exit straight off the head condition to the normal exit.
        if let Some(ne) = normal_exit {
            for &(src, e, dst) in exit_edges.iter() {
                if src == head && dst == ne {
                    return Some((src, e));
                }
            }
            // 2. Any exit off the head to the normal exit's component.
            for &(src, e, dst) in exit_edges.iter() {
                if src == head && dst == ne {
                    return Some((src, e));
                }
            }
        }
        // 3. Earliest exit edge by (src index, dst index).
        let mut best: Option<(BlockId, int4, BlockId)> = None;
        for &(src, e, dst) in exit_edges.iter() {
            match best {
                None => best = Some((src, e, dst)),
                Some((bs, _, bd)) => {
                    let (si, di) =
                        (self.graph.block(src).get_index(), self.graph.block(dst).get_index());
                    let (bsi, bdi) =
                        (self.graph.block(bs).get_index(), self.graph.block(bd).get_index());
                    if (si, di) < (bsi, bdi) {
                        best = Some((src, e, dst));
                    }
                }
            }
        }
        best.map(|(s, e, _)| (s, e))
    }

    /// Choose the loop's normal exit target from its exit edges: the destination
    /// reached by the most exit edges, ties broken by the EARLIEST node (lowest
    /// reverse-post-order `index`, which the `BlockCopy`s carry verbatim from
    /// `bblocks` — `block_get_start` does not resolve through a cross-arena
    /// `BlockCopy`, so `index` is the reliable deterministic key here).  Mirrors
    /// angr `_refine_cyclic_core`'s successor pick.
    fn choose_normal_exit(&self, exit_edges: &[(BlockId, int4, BlockId)]) -> Option<BlockId> {
        if exit_edges.is_empty() {
            return None;
        }
        let mut counts: std::collections::BTreeMap<BlockId, int4> =
            std::collections::BTreeMap::new();
        for &(_, _, dst) in exit_edges.iter() {
            *counts.entry(dst).or_insert(0) += 1;
        }
        let max = counts.values().copied().max().unwrap_or(0);
        let mut best: Option<BlockId> = None;
        let mut best_idx: int4 = int4::MAX;
        for (&dst, &c) in counts.iter() {
            if c == max {
                let idx = self.graph.block(dst).get_index();
                if idx < best_idx {
                    best_idx = idx;
                    best = Some(dst);
                }
            }
        }
        best
    }

    /// Count the loop head's *extra* entries: in-edges from a node outside the
    /// loop body that are NOT back-edges and NOT already gotos.  A non-zero count
    /// means the loop is multi-entry at the head (irreducible) — these schemas
    /// cannot reduce it and the caller must fall back.  (A normal single-entry
    /// loop has exactly one such edge: the loop preheader; we tolerate up to one.)
    fn head_extra_entries(
        &self,
        head: BlockId,
        in_body: impl Fn(BlockId) -> bool,
    ) -> int4 {
        let hb = self.graph.block(head);
        let mut entries = 0;
        for j in 0..hb.size_in() {
            if hb.is_back_edge_in(j) {
                continue;
            }
            let p = hb.get_in(j);
            if !in_body(p) && !hb.is_goto_in(j) {
                entries += 1;
            }
        }
        // One preheader entry is normal; more than one is multi-entry/irreducible.
        if entries > 1 {
            entries - 1
        } else {
            0
        }
    }

    /// The loop head's *extra* (abnormal) entry edges to virtualize, KEEPING the
    /// single lowest-index (earliest) non-back-edge predecessor as the structural
    /// preheader and returning every other non-back-edge, non-goto in-edge as a
    /// `(src, out-edge-index)` pair.  Used when an RI loop head is multi-entry: the
    /// kuna analog of angr's abnormal-entries → goto handling, making the loop
    /// single-entry so it can fold.
    fn head_extra_entry_edges(
        &self,
        head: BlockId,
        in_body: impl Fn(BlockId) -> bool,
    ) -> Vec<(BlockId, int4)> {
        // Collect every non-back-edge, non-goto predecessor from outside the body.
        let hb = self.graph.block(head);
        let mut extra = Vec::new();
        for j in 0..hb.size_in() {
            if hb.is_back_edge_in(j) || hb.is_goto_in(j) {
                continue;
            }
            let p = hb.get_in(j);
            if !in_body(p) {
                extra.push((p, hb.get_in_rev_index(j)));
            }
        }
        // Keep every parallel edge from the chosen structural preheader.
        if let Some(&(keep, _)) = extra.iter().min_by_key(|&&(p, _)| self.graph.block(p).get_index()) {
            extra.retain(|&(p, _)| p != keep);
        }
        extra
    }

    // Note on break/continue: angr's structurer emits `BreakNode`/`ContinueNode`
    // directly (`_rewrite_conditional_jumps_to_breaks`/`_rewrite_jumps_to_continues`).
    // kuna's renderer instead determines break/continue in a SEPARATE, opt-in pass
    // (`kuna_loopbreak_recovery::kuna_scope_break`, gated by the `recover_loop_break`
    // P0 assertion, default-OFF) that runs in `ActionFinalStructure` AFTER
    // structuring.  Setting `f_break_goto`/`f_continue_goto` on a block here (before
    // that pass, and before the loop scope is finalized) mis-renders the loop, so
    // the region structurer marks every virtualized loop edge as a plain goto
    // (`set_goto_branch`); the gated scope-break pass then lowers the loop-exit /
    // loop-back gotos to `break;`/`continue;` exactly as it does for the
    // CollapseStructure path.  This keeps the win (a structured loop with strictly
    // fewer gotos) parity-safe and renderer-correct.

    // -----------------------------------------------------------------------
    // (b) wrap an already-goto-marked edge — phoenix BlockGoto path
    // -----------------------------------------------------------------------

    /// If any component has an out-edge already flagged `f_goto_edge` (by a prior
    /// virtualization round), wrap it into the matching goto block.  Mirrors
    /// Ghidra `CollapseStructure::ruleBlockGoto`.
    fn rule_block_goto(&mut self) -> KunaResult<bool> {
        let n = self.size();
        for i in 0..n {
            let bl = self.component(i);
            let sizeout = self.graph.block(bl).size_out();
            for e in 0..sizeout {
                if self.graph.block(bl).is_goto_out(e) {
                    let graph_id = self.graph_id;
                    if self.graph.block(bl).is_switch_out() {
                        self.graph.new_block_multi_goto(graph_id, bl, e);
                        return Ok(true);
                    }
                    if sizeout == 2 && self.renders_branch(bl) {
                        // The TRUE (out-edge 1) branch must be the goto for
                        // new_block_if_goto; if the goto is the false branch,
                        // virtualize as a single goto would have flipped it.  For
                        // the PoC, only wrap when the true edge is the goto;
                        // otherwise virtualize the whole 2-out node as a goto by
                        // marking the other edge too is wrong — instead fall through
                        // and let the sequence/virtualize logic handle it.  Here we
                        // require edge 1 to be the goto (matching ruleBlockGoto's
                        // precondition; the SAILR virtualizer marks the true edge).
                        if self.graph.block(bl).is_goto_out(1) {
                            self.graph.new_block_if_goto(graph_id, bl)?;
                            return Ok(true);
                        }
                        // goto is on edge 0 (false): swap which edge is the goto by
                        // re-marking is unsafe; skip and let virtualize pick again.
                        continue;
                    }
                    if sizeout == 1 {
                        self.graph.new_block_goto(graph_id, bl);
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    // -----------------------------------------------------------------------
    // (c) edge virtualization — phoenix._last_resort_refinement +
    //     sailr._order_virtualizable_edges
    // -----------------------------------------------------------------------

    /// Pick the "best" remaining structured edge and mark it a `goto`
    /// (`set_goto_branch`), so the next `rule_block_goto` round wraps it.
    ///
    /// Port of `phoenix._last_resort_refinement` ordered by
    /// `sailr._order_virtualizable_edges` (H1 sibling-count, H3 return-edge), with
    /// the base `_chick_order_edges` tie-break.  Returns `false` only if no
    /// structured (non-goto, non-self) out-edge exists at all.
    fn virtualize_one_edge(&mut self, pending: &mut Vec<Edge>) -> KunaResult<bool> {
        // SAILR P1: when a switch-bodied loop is mid-fold (its head still live and
        // `try_fold_switch_loop` owns it), protect every edge inside that loop body
        // from last-resort virtualization — otherwise the case/continue edges get
        // shattered before the switch and loop can fold, defeating the schema.  The
        // protected set is the union of the structural natural-loop bodies of all
        // live switch-bodied loop heads.  Off-loop and acyclic code is unaffected,
        // so this is parity-safe (the protected set is empty without such a loop).
        let mut protected: std::collections::BTreeSet<BlockId> =
            std::collections::BTreeSet::new();
        if self.loop_refine && self.any_live_switch() {
            for &h in self.collect_loop_heads().iter() {
                if self.is_switch_bodied_loop_head(h) {
                    for bl in self.natural_loop_body(h) {
                        protected.insert(bl);
                    }
                }
            }
        }

        // Collect candidate edges: structured (non-goto) out-edges of components,
        // excluding self-loops and edges to a single-out chain that the sequence
        // schema would otherwise fold (so we never goto a foldable sequence).
        let mut candidates: Vec<Edge> = Vec::new();
        let mut protected_candidates: Vec<Edge> = Vec::new();
        let n = self.size();
        for i in 0..n {
            let src = self.component(i);
            let sb = self.graph.block(src);
            let sout = sb.size_out();
            for e in 0..sout {
                if !sb.is_decision_out(e) {
                    continue; // already a goto / back edge
                }
                let dst = sb.get_out(e);
                if dst == src {
                    continue; // self-loop (back edge handled elsewhere)
                }
                let edge = Edge { src, edge: e, dst };
                // An edge wholly inside a protected switch-loop body is deferred.
                if protected.contains(&src) && protected.contains(&dst) {
                    protected_candidates.push(edge);
                } else {
                    candidates.push(edge);
                }
            }
        }
        // Only virtualize a protected (in-loop) edge as the very last resort, when
        // there is no other structured edge to break — so the switch-loop fold gets
        // every chance to complete first.
        if candidates.is_empty() {
            candidates = protected_candidates;
        }
        if candidates.is_empty() {
            return Ok(false);
        }

        // Pick the best edge.  With `regionedgeorder` ON (SAILR P2), use the
        // dominance-tiered bucketing (crossing/secondary/other via forward
        // immediate-dominators) + the H2 post-dominator heuristic; OFF keeps the
        // flat H1/H3 + address ordering (byte-identical fallback).
        let (best_src, best_edge) = if self.edge_order {
            let best = self.order_virtualizable_edges_sailr(&candidates);
            (best.src, best.edge)
        } else {
            let best = self.order_virtualizable_edges(&candidates);
            (best.src, best.edge)
        };
        // Marking the false edge of an ordinary branch cannot enable a
        // sequence or conditional, and rule_block_goto only wraps its true
        // edge. Without switches or loops no other schema can start. The
        // flat keys and component order survive until a different mark.
        if !self.edge_order
            && candidates.len() >= 16
            && best_edge == 0
            && self.graph.block(best_src).size_out() == 2
            && self.pending_inf_loops.is_empty()
            && !self.any_live_switch()
            && self.collect_loop_heads().is_empty()
        {
            candidates.sort_by_cached_key(|e| self.flat_edge_key(e));
            let count = candidates.iter().take_while(|e| {
                e.edge == 0 && self.graph.block(e.src).size_out() == 2
            }).count();
            candidates.truncate(count);
            candidates.reverse();
            let first = candidates.pop().unwrap();
            debug_assert_eq!((first.src, first.edge), (best_src, best_edge));
            *pending = candidates;
        }

        // Mark the chosen out-edge as an unstructured goto (sets f_goto_edge +
        // f_interior_gotoout/in — exactly Ghidra's set_goto_branch).
        self.graph.set_goto_branch(best_src, best_edge)?;
        Ok(true)
    }

    /// SAILR P2 last-resort edge-virtualization ordering: the dominance-tiered
    /// bucketing of `phoenix._last_resort_refinement` (crossing / secondary / other)
    /// followed by `sailr._order_virtualizable_edges` (H1 sibling-count → H2
    /// post-dominator count [capped] → H3 return-edge → base node-seq) within the
    /// highest-priority non-empty bucket.
    ///
    /// Mirrors angr exactly: classify every candidate edge `src -> dst` by the
    /// FORWARD immediate-dominator relationship over the (acyclic) component graph
    /// rooted at the region head —
    ///   * `crossing`  — neither endpoint dominates the other (the
    ///     `all_edges_wo_dominance` bucket; virtualized first),
    ///   * `secondary` — `dst` dominates `src` (a back/retreating cross-edge:
    ///     `not dominates(src, dst)` but the other direction holds),
    ///   * `other`     — `src` dominates `dst` (a forward tree edge; never chosen
    ///     here, exactly as angr drops `other_edges`).
    /// Virtualize from `crossing` if non-empty, else `secondary`.  Within the chosen
    /// bucket, order by the SAILR heuristic and return the first edge.
    fn order_virtualizable_edges_sailr<'e>(&self, candidates: &'e [Edge]) -> &'e Edge {
        // The snapshot over the live components (angr's `full_graph`) and its
        // forward dominators from the synthetic head.
        let (graph, ix) = self.component_graph();

        // Bucket the candidate edges by the dominance relationship.
        let mut crossing: Vec<&Edge> = Vec::new();
        let mut secondary: Vec<&Edge> = Vec::new();
        for e in candidates {
            let sn = ix[&e.src];
            let dn = ix[&e.dst];
            let s_dom_d = graph.dominates(sn, dn);
            let d_dom_s = graph.dominates(dn, sn);
            if !s_dom_d && !d_dom_s {
                crossing.push(e); // all_edges_wo_dominance
            } else if !s_dom_d {
                secondary.push(e); // d dominates s
            }
            // else: src dominates dst -> `other` bucket, never virtualized here.
        }

        let bucket: &[&Edge] = if !crossing.is_empty() {
            &crossing
        } else if !secondary.is_empty() {
            &secondary
        } else {
            // angr returns False (no crossing/secondary edge); fall back to the flat
            // ordering over all candidates so the structurer still makes progress
            // (kuna is honest-partial — it must always remove one edge to converge).
            return self.order_virtualizable_edges(candidates);
        };

        self.sailr_order_within_bucket(&graph, &ix, bucket)
    }

    /// `sailr._order_virtualizable_edges` over one dominance bucket: H1 sibling
    /// count → H2 post-dominator count (capped) → H3 return-edge → base node-seq
    /// tiebreak.  Returns the single best edge (the first of the final ordering).
    fn sailr_order_within_bucket<'e>(
        &self,
        graph: &CompGraph,
        ix: &FxHashMap<BlockId, u32>,
        edges: &[&'e Edge],
    ) -> &'e Edge {
        if edges.len() == 1 {
            return edges[0];
        }
        // Stable base order (angr sorts by (src.addr, dst.addr) before applying the
        // heuristics so ties resolve deterministically).
        let mut best: Vec<&Edge> = edges.to_vec();
        best.sort_by_key(|e| (self.block_addr(e.src), self.block_addr(e.dst)));

        // H1: minimum sibling count = in_degree(dst) - 1 over the snapshot graph.
        // angr drops edges whose dst has no siblings (sibling_cnt == 0) from the H1
        // map; if every edge has zero siblings the map is empty and H1 is skipped.
        let sib = |e: &Edge| -> int4 { graph.size_in(ix[&e.dst]) - 1 };
        let with_sib: Vec<&Edge> = best.iter().copied().filter(|e| sib(e) > 0).collect();
        if !with_sib.is_empty() {
            let min_sib = with_sib.iter().map(|e| sib(e)).min().unwrap();
            let h1: Vec<&Edge> =
                with_sib.iter().copied().filter(|e| sib(e) == min_sib).collect();
            if h1.len() == 1 {
                return h1[0];
            }
            best = h1;
        }

        // H2: keep the edges whose removal leaves the most post-dominators (angr:
        // "more post-dominators == fewer scopes == more linear"), bounded exactly
        // as angr: `len(edges) <= postdom_max_edges && len(graph) <= postdom_max_graph_size`.
        if best.len() as int4 <= POSTDOM_MAX_EDGES
            && graph.num_nodes() <= POSTDOM_MAX_GRAPH_SIZE
        {
            let counts: Vec<usize> =
                best.iter().map(|e| graph.postdominated_without(ix[&e.src], ix[&e.dst])).collect();
            let most = counts.iter().copied().max().unwrap_or(0);
            let h2: Vec<&Edge> =
                best.iter().zip(counts).filter(|&(_, c)| c == most).map(|(&e, _)| e).collect();
            if h2.len() == 1 {
                return h2[0];
            }
            best = h2;
        }

        // H3: prefer an edge whose destination is a simple return (a graph sink).
        let h3: Vec<&Edge> =
            best.iter().copied().filter(|e| self.is_simple_return(e.dst)).collect();
        if h3.len() == 1 {
            return h3[0];
        }
        if !h3.is_empty() {
            best = h3;
        }

        // Base tiebreak: `_chick_order_edges` keyed by the post-order node_seq of the
        // destination (destinations closer to the head are virtualized first), then
        // dst in-degree, src out-degree, and address.  We sort and take the first.
        best.sort_by_key(|e| {
            let (s, d) = (ix[&e.src], ix[&e.dst]);
            (
                std::cmp::Reverse(graph.node_seq(d)),
                graph.size_in(d),
                graph.size_out(s),
                self.block_addr(e.dst),
                self.block_addr(e.src),
            )
        });
        best[0]
    }

    /// Order virtualizable edges, best first (port of
    /// `sailr._order_virtualizable_edges` → `_chick_order_edges`).
    ///
    /// H1: prefer the edge whose destination has the fewest sibling in-edges
    /// (`in_degree(dst) - 1`).  H3: among ties, prefer an edge whose destination
    /// is a simple `return` block.  Final tie-break: the base `_chick_order_edges`
    /// ordering by destination address then source address (deterministic).
    fn order_virtualizable_edges<'e>(&self, edges: &'e [Edge]) -> &'e Edge {
        // Both min_by_key and the queued stable sort retain the first tie.
        edges.iter().min_by_key(|edge| self.flat_edge_key(edge)).unwrap()
    }

    fn flat_edge_key(&self, edge: &Edge) -> (int4, bool, int4, uintb, uintb) {
        (
            self.graph.block(edge.dst).size_in(),
            !self.is_simple_return(edge.dst),
            self.graph.block(edge.src).size_out(),
            self.block_addr(edge.dst),
            self.block_addr(edge.src),
        )
    }

    /// The live top-level components as a [`CompGraph`] (the angr `full_graph`)
    /// over every out-edge between them — structured, back and already-virtualized
    /// goto edges alike, as the dominator structure must see all live control
    /// flow — with each component's node index.  A node is ordered by its
    /// component's front-leaf start address (matching
    /// [`block_addr`](Self::block_addr)), then by its index.
    fn component_graph(&self) -> (CompGraph, FxHashMap<BlockId, u32>) {
        let comps: Vec<BlockId> = (0..self.size()).map(|i| self.component(i)).collect();
        let ix: FxHashMap<BlockId, u32> =
            comps.iter().enumerate().map(|(i, &c)| (c, i as u32)).collect();
        let mut edges = Vec::new();
        for (i, &c) in comps.iter().enumerate() {
            let b = self.graph.block(c);
            edges.extend((0..b.size_out()).filter_map(|e| ix.get(&b.get_out(e))).map(|&d| (i as u32, d)));
        }
        let addr = comps.iter().map(|&c| self.block_addr(c)).collect();
        (CompGraph::new(addr, edges), ix)
    }

    /// Is `bl` a "simple return" block (angr `structured_node_is_simple_return`)?
    /// Approximated structurally: a leaf with no structured successors (a sink) —
    /// the destination of a return/exit edge.  Used by the H3 heuristic.
    fn is_simple_return(&self, bl: BlockId) -> bool {
        self.graph.block(bl).size_out() == 0
    }

    /// The start address of a component, resolving through its front-leaf
    /// `BlockCopy` to the underlying `bblocks` block range (deterministic key for
    /// edge ordering; falls back to `0` for a node with no resolvable cover).
    fn block_addr(&self, bl: BlockId) -> uintb {
        crate::block::block_get_start(&self.graph.arena, bl).get_offset()
    }
}

/// A candidate edge for virtualization: `src --edge--> dst` (`edge` is the
/// out-edge index on `src`).
struct Edge {
    src: BlockId,
    edge: int4,
    dst: BlockId,
}

/// Outcome of [`RegionStructurer::refine_loop_edges`] on one loop head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopRefineOutcome {
    /// At least one secondary exit / latch / mid-entry edge was virtualized to a
    /// goto — the structurer made progress and should re-run its schema cascade.
    Progressed,
    /// The loop is multi-entry at the head (irreducible); refinement cannot make
    /// it foldable, so the caller leaves it for the virtualize fallback /
    /// `CollapseStructure`.
    Irreducible,
    /// Nothing needed refining for this head (already single-exit/single-latch, or
    /// its body has not yet collapsed enough to expose the secondary edges) — the
    /// caller tries the next head.
    NoChange,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{BlockKind, FlowBlock};

    fn graph(n: usize, edges: &[(usize, usize)]) -> (BlockGraph, BlockId, Vec<BlockId>) {
        let mut g = BlockGraph::new();
        let root = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
        g.root = Some(root);
        let b: Vec<BlockId> = (0..n).map(|_| g.new_block(root)).collect();
        for &(s, d) in edges {
            g.add_edge(b[s], b[d]);
        }
        (g, root, b)
    }

    fn diamonds(n: usize) -> (BlockGraph, BlockId, Vec<BlockId>) {
        let edges: Vec<_> = (0..n).flat_map(|i| {
            let src = 2 * i;
            [(src, src + 1), (src, src + 2), (src + 1, src + 2)]
        }).collect();
        graph(2 * n + 1, &edges)
    }

    fn full_diamonds(n: usize) -> (BlockGraph, BlockId, Vec<BlockId>) {
        let edges: Vec<_> = (0..n).flat_map(|i| {
            let a = 3 * i;
            [(a, a + 1), (a, a + 2), (a + 1, a + 3), (a + 2, a + 3)]
        }).collect();
        graph(3 * n + 1, &edges)
    }

    #[test]
    fn diamond_chain_matches_each_round_in_component_order() {
        // Compare the entire arena, including allocation order, edge labels,
        // reverse indices and parents. Interrupt before every possible fold.
        let run = |n: usize, order: usize, stop: usize, batch: bool| {
            let (mut g, root, b) = full_diamonds(n);
            g.block_mut(root).set_index(-1);
            for (i, &id) in b.iter().enumerate() {
                g.block_mut(id).set_index((b.len() - i) as int4);
                if i < 3 * n {
                    if i % 6 == 0 {
                        g.swap_edges(id);
                    }
                    g.set_out_edge_flag(id, 0, crate::block::edge_flags::f_tree_edge);
                }
            }
            let mut list = b.clone();
            if order == 1 {
                list.reverse();
            } else if order == 2 {
                for i in 0..list.len() {
                    list.swap(i, (i * 13 + 5) % b.len());
                }
            }
            g.kuna_set_components(root, list);
            let mut st = RegionStructurer::new(&mut g, root);
            assert!(st.is_diamond_chain());
            if !batch {
                for _ in 0..stop {
                    assert!(!st.has_stranded_component() && !st.cannot_converge());
                    assert!(st.match_acyclic_sequence().unwrap() || st.match_acyclic_ite().unwrap());
                }
            } else if stop == 2 * n {
                assert!(st.structure(None).unwrap());
            } else {
                let mut rounds = 0;
                let ok = st.fold_diamond_chain(|| {
                    rounds += 1;
                    rounds > stop
                }).unwrap();
                st.graph.finish_deferred_folds(root);
                assert!(!ok);
            }
            assert_eq!(g.side_entries, 0);
            format!("{:?}", g.arena.iter().collect::<Vec<_>>())
        };
        for n in [2, 3, 8, 11] {
            for order in 0..3 {
                for stop in 0..=2 * n {
                    assert_eq!(run(n, order, stop, true), run(n, order, stop, false), "{n} {order} {stop}");
                }
            }
        }
    }

    #[test]
    fn diamond_chain_declines_nonstructural_edges_and_shared_joins() {
        let (mut g, root, b) = full_diamonds(3);
        g.set_out_edge_flag(b[1], 0, crate::block::edge_flags::f_back_edge);
        assert!(!RegionStructurer::new(&mut g, root).is_diamond_chain());
        let (mut g, root, b) = full_diamonds(3);
        g.add_edge(b[9], b[3]);
        assert!(!RegionStructurer::new(&mut g, root).is_diamond_chain());
        let (mut g, root, b) = full_diamonds(3);
        g.block_mut(b[3]).set_flag(crate::block::block_flags::f_switch_out);
        assert!(!RegionStructurer::new(&mut g, root).is_diamond_chain());
    }

    #[test]
    fn queued_false_edges_match_repeated_flat_selection() {
        let (mut g, root, blocks) = diamonds(64);
        let mut st = RegionStructurer::new(&mut g, root);
        let mut pending = Vec::new();
        assert!(st.virtualize_one_edge(&mut pending).unwrap());
        assert_eq!(pending.len(), 63);
        assert!(st.graph.block(blocks[0]).is_goto_out(0));
        for i in 1..64 {
            assert!(!st.match_acyclic_sequence().unwrap());
            assert!(!st.match_acyclic_ite().unwrap());
            assert!(!st.rule_block_goto().unwrap());
            let next = pending.pop().unwrap();
            assert_eq!((next.src, next.edge), (blocks[2 * i], 0));
            assert!(st.virtualize_one_edge(&mut Vec::new()).unwrap());
            assert!(st.graph.block(next.src).is_goto_out(next.edge));
        }
        assert!(pending.is_empty());
        assert!(st.virtualize_one_edge(&mut pending).unwrap());
        assert!(st.rule_block_goto().unwrap());
        assert!(pending.is_empty());
    }

    #[test]
    fn switch_and_loop_state_disable_flat_edge_reuse() {
        for variant in 0..4 {
            let (mut g, root, b) = diamonds(12);
            let mut st = RegionStructurer::new(&mut g, root);
            match variant {
                0 => st.edge_order = true,
                1 => st.graph.block_mut(b[2]).set_flag(crate::block::block_flags::f_switch_out),
                2 => st.graph.set_out_edge_flag(b[2], 0, crate::block::edge_flags::f_back_edge),
                _ => { st.pending_inf_loops.insert(1); }
            }
            let mut pending = Vec::new();
            assert!(st.virtualize_one_edge(&mut pending).unwrap());
            assert!(pending.is_empty());
        }
    }

    fn switch_graph(n: usize, edges: &[(usize, usize)], back: &[usize]) -> (BlockGraph, BlockId, Vec<BlockId>) {
        let (mut g, root, b) = graph(n, edges);
        for &block in &b[2..] {
            let original = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
            *g.block_mut(block).kind_mut() = BlockKind::Copy { copy: Some(original) };
        }
        g.block_mut(b[2]).set_flag(crate::block::block_flags::f_switch_out);
        let flags = crate::block::edge_flags::f_back_edge | crate::block::edge_flags::f_loop_edge;
        for &block in back {
            g.set_out_edge_flag(b[block], 0, flags);
        }
        (g, root, b)
    }

    fn fold_switch(g: &mut BlockGraph, root: BlockId, b: &[BlockId]) -> Option<BlockId> {
        assert!(g.block(b[3]).is_back_edge_out(0));
        fold_switch_split(g, root, b, false)
    }

    fn fold_switch_split(g: &mut BlockGraph, root: BlockId, b: &[BlockId], split: bool) -> Option<BlockId> {
        let copy = |g: &BlockGraph, id: BlockId| match g.block(id).kind() {
            BlockKind::Copy { copy } => copy.unwrap(),
            _ => unreachable!(),
        };
        let head = copy(g, b[2]);
        let maps = (3..b.len()).map(|i| ((head, copy(g, b[i])), (i as int4 - 3, false))).collect();
        let mut st = RegionStructurer::new(g, root).with_switch_maps([(head, 0)].into_iter().collect(), maps);
        if !st.try_switch_cases(b[2], split).unwrap() {
            return None;
        }
        (0..g.block(root).get_size())
            .map(|i| g.block(root).get_block(i))
            .find(|&id| g.block(id).get_type() == crate::block::BlockType::Switch)
    }

    #[test]
    fn switch_case_backedges_keep_their_actual_loop_header() {
        for returns_to_switch in [true, false] {
            let destination = if returns_to_switch { 2 } else { 1 };
            let (mut g, root, b) = switch_graph(5, &[(0, 1), (1, 2), (2, 3), (2, 4), (3, destination)], &[3]);
            let sw = fold_switch(&mut g, root, &b).unwrap();
            assert_eq!(g.block(sw).size_out(), 1, "{returns_to_switch}");
            assert_eq!(g.block(sw).get_out(0), if returns_to_switch { sw } else { b[1] });
        }
    }

    #[test]
    fn a_switch_backedge_beside_another_exit_is_not_folded_away() {
        let edges = [(0, 1), (1, 2), (1, 5), (2, 3), (2, 4), (2, 5), (3, 2)];
        let (mut g, root, b) = switch_graph(6, &edges, &[3]);
        assert!(fold_switch(&mut g, root, &b).is_none());
        assert_eq!(g.block(b[3]).get_out(0), b[2]);
        let enclosing = [(0, 1), (1, 2), (1, 5), (2, 3), (2, 4), (2, 5), (3, 1)];
        let (mut g, root, b) = switch_graph(6, &enclosing, &[3]);
        assert!(fold_switch(&mut g, root, &b).is_none());
        assert_eq!(g.block(b[3]).get_out(0), b[1]);
        assert!(fold_switch_split(&mut g, root, &b, true).is_none());
        let goto = g.block(b[2]).get_out(0);
        assert_eq!(g.block(goto).get_type(), crate::block::BlockType::Goto);
        assert_eq!(g.block(goto).get_goto_target(), Some(b[1]));
        let sw = fold_switch_split(&mut g, root, &b, false).unwrap();
        assert_eq!((g.block(sw).size_out(), g.block(sw).get_out(0)), (1, b[5]));
    }

    #[test]
    fn an_exit_that_continues_is_the_one_successor() {
        let edges = [(0, 1), (1, 2), (1, 6), (2, 3), (2, 4), (2, 5), (3, 5), (4, 5), (5, 1)];
        let (mut g, root, b) = switch_graph(7, &edges, &[5]);
        let sw = fold_switch_split(&mut g, root, &b, false).unwrap();
        assert_eq!((g.block(sw).size_out(), g.block(sw).get_out(0)), (1, b[5]));
    }

    #[test]
    fn continues_to_two_loop_heads_keep_one() {
        let edges = [(0, 1), (1, 2), (2, 3), (2, 4), (3, 0), (4, 1)];
        let (mut g, root, b) = switch_graph(5, &edges, &[3, 4]);
        assert!(fold_switch(&mut g, root, &b).is_none());
        assert!(fold_switch_split(&mut g, root, &b, true).is_none());
        let sw = fold_switch_split(&mut g, root, &b, false).unwrap();
        assert_eq!((g.block(sw).size_out(), g.block(sw).get_out(0)), (1, b[0]));
    }

    #[test]
    fn a_switch_that_is_its_own_exit_declines_beside_an_outer_continue() {
        let edges = [(0, 1), (1, 2), (2, 3), (2, 4), (2, 5), (3, 2), (4, 1)];
        let (mut g, root, b) = switch_graph(6, &edges, &[3, 4]);
        assert!(fold_switch(&mut g, root, &b).is_none());
        assert_eq!((g.block(b[3]).get_out(0), g.block(b[4]).get_out(0)), (b[2], b[1]));
    }

    #[test]
    fn a_direct_switch_self_edge_folds_only_without_an_outer_continue() {
        for outer in [false, true] {
            let edges = [(0, 1), (1, 2), (2, 2), (2, 3), (2, 4), (3, if outer { 1 } else { 2 })];
            let (mut g, root, b) = switch_graph(5, &edges, &[2, 3]);
            let sw = fold_switch(&mut g, root, &b);
            if outer {
                assert!(sw.is_none());
                assert_eq!((g.block(b[2]).get_out(0), g.block(b[3]).get_out(0)), (b[2], b[1]));
            } else {
                let sw = sw.unwrap();
                assert_eq!((g.block(sw).size_out(), g.block(sw).get_out(0)), (1, sw));
            }
        }
    }

    #[test]
    fn a_continue_case_entered_from_outside_is_the_exit() {
        let edges = [(0, 1), (1, 2), (1, 3), (2, 3), (2, 4), (3, 0)];
        let (mut g, root, b) = switch_graph(5, &edges, &[3]);
        let sw = fold_switch(&mut g, root, &b).unwrap();
        assert_eq!((g.block(sw).size_out(), g.block(sw).get_out(0)), (1, b[3]));
        assert_eq!((g.block(b[1]).size_out(), g.side_entries), (2, 0));
    }

    #[test]
    fn switch_predecessors_match_the_natural_body_scan() {
        use crate::block::{block_flags, edge_flags};
        for mask in 0..512 {
            let edges: Vec<_> = (0..9).filter(|i| (mask >> i) & 1 != 0).map(|i| (i / 3, i % 3)).collect();
            let (mut g, root, blocks) = graph(3, &edges);
            for &from in &blocks {
                for i in 0..g.block(from).size_out() {
                    if (mask >> i) & 1 != 0 {
                        g.set_out_edge_flag(from, i, edge_flags::f_back_edge);
                    }
                }
            }
            let st = RegionStructurer::new(&mut g, root);
            for &sw in &blocks {
                st.graph.block_mut(sw).set_flag(block_flags::f_switch_out);
                for &head in &blocks {
                    let expected = st.natural_loop_body(head).contains(&sw)
                        && (0..st.graph.block(sw).size_out()).any(|i| st.graph.block(sw).get_out(i) == head);
                    assert_eq!(st.is_switch_bodied_loop_head(head), expected);
                }
                st.graph.block_mut(sw).clear_flag(block_flags::f_switch_out);
            }
        }
    }

    #[test]
    fn a_case_that_loops_on_itself_is_not_a_continue() {
        let edges = [(0, 1), (1, 2), (2, 3), (2, 4), (3, 3), (4, 5)];
        let (mut g, root, b) = switch_graph(6, &edges, &[3]);
        assert!(fold_switch(&mut g, root, &b).is_none());
        assert_eq!(g.block(b[3]).get_out(0), b[3]);
    }

    #[test]
    fn component_addresses_follow_new_parents_and_replaced_maps() {
        let (mut g, root, b) = graph(4, &[(0, 1), (1, 2)]);
        let mut addresses = FxHashMap::default();
        for (&bl, addr) in b.iter().zip([0, 10, 10]) {
            let bb = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
            *g.block_mut(bl).kind_mut() = BlockKind::Copy { copy: Some(bb) };
            addresses.insert(bb, addr);
        }
        let first = g.block(b[0]).get_copy().unwrap();
        let st = RegionStructurer::new(&mut g, root).with_loop_refine(true, None, addresses);
        for _ in 0..5 {
            assert_eq!(st.component_addr(b[0]), Some(0));
            assert_eq!(st.component_addr(b[1]), Some(10));
            assert_eq!(st.component_addr(b[2]), Some(10));
            assert_eq!(st.component_addr(b[3]), None);
        }
        assert_eq!(st.front_addresses.borrow().len(), 4);
        let pair = st.graph.new_block_list(root, &b[..2]).unwrap();
        assert_eq!(st.component_addr(pair), Some(0));
        let outer = st.graph.new_block_list(root, &[pair, b[2]]).unwrap();
        assert_eq!(st.component_addr(outer), Some(0));
        let mut replacement = FxHashMap::default();
        replacement.insert(first, 30);
        let st = st.with_loop_refine(true, None, replacement);
        assert!(st.front_addresses.borrow().is_empty());
        assert_eq!(st.component_addr(outer), Some(30));
        assert_eq!(st.component_addr(b[1]), None);
    }

    #[test]
    fn stranded_component_declines_before_any_fold() {
        let (mut g, root, _) = graph(3, &[(0, 1)]);
        let mut st = RegionStructurer::new(&mut g, root);
        assert!(st.has_stranded_component());
        assert!(!st.structure(None).unwrap());
        assert_eq!(g.block(root).get_size(), 3);
    }

    #[test]
    fn connected_chain_still_structures() {
        let (mut g, root, _) = graph(3, &[(0, 1), (1, 2)]);
        let mut st = RegionStructurer::new(&mut g, root);
        assert!(!st.has_stranded_component());
        assert!(st.structure(None).unwrap());
        assert_eq!(g.block(root).get_size(), 1);
    }

    #[test]
    fn false_clause_if_then_folds_after_negating_the_condition() {
        // cond(0): out0 (false) -> clause(1) -> after(2); out1 (true) -> after(2).
        // Mirror of the true-clause if-then, Ghidra ruleBlockIf i == 0.
        let (mut g, root, b) = graph(3, &[(0, 1), (0, 2), (1, 2)]);
        let mut st = RegionStructurer::new(&mut g, root);
        assert!(st.try_if_then_false_clause(b[0]).unwrap());
        let is_if = (0..g.block(root).get_size())
            .map(|i| g.block(root).get_block(i))
            .any(|id| g.block(id).get_type() == crate::block::BlockType::If);
        assert!(is_if, "the false-clause diamond must fold into a BlockIf");
    }

    #[test]
    fn false_clause_if_then_declines_a_clause_with_another_predecessor() {
        // clause(1) has a second predecessor (3), so it is not single-in.
        let (mut g, root, b) = graph(4, &[(0, 1), (0, 2), (1, 2), (3, 1)]);
        let mut st = RegionStructurer::new(&mut g, root);
        assert!(!st.try_if_then_false_clause(b[0]).unwrap());
    }

    #[test]
    fn expired_budget_preserves_the_unfolded_graph() {
        let (mut g, root, _) = graph(3, &[(0, 1), (1, 2)]);
        let mut st = RegionStructurer::new(&mut g, root);
        assert!(!st.structure(Some(std::time::Instant::now())).unwrap());
        assert_eq!(g.block(root).get_size(), 3);
    }

    #[test]
    fn components_that_stay_apart_never_structure() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        let back = crate::block::edge_flags::f_back_edge | crate::block::edge_flags::f_loop_edge;
        let (mut apart, mut stopped_later, mut folded) = (0, 0, 0);
        for round in 0..8000 {
            let n = 2 + next(7) as usize;
            let mut edges: Vec<(usize, usize)> = Vec::new();
            let add = |e: (usize, usize), edges: &mut Vec<(usize, usize)>| {
                if !edges.contains(&e) && edges.iter().filter(|x| x.0 == e.0).count() < 2 {
                    edges.push(e);
                }
            };
            for s in 0..n {
                if round % 2 == 0 {
                    for _ in 0..next(3) {
                        add((s, next(n as u64) as usize), &mut edges);
                    }
                } else if s + 1 < n {
                    add((next(s as u64 + 1) as usize, s + 1), &mut edges);
                    if next(3) == 0 {
                        add((s, s + 1 + next((n - s - 1) as u64) as usize), &mut edges);
                    }
                    if next(6) == 0 {
                        add((s, next(s as u64 + 1) as usize), &mut edges);
                    }
                }
            }
            if round % 2 == 1 {
                for s in 0..n - 1 {
                    if !edges.iter().any(|e| e.0 == s) {
                        add((s, n - 1), &mut edges);
                    }
                }
            }
            let refine = next(2) == 1;
            let run = |stop: bool| {
                let (mut g, root, b) = graph(n, &edges);
                for (s, &bl) in b.iter().enumerate() {
                    for j in 0..g.block(bl).size_out() {
                        let d = b.iter().position(|&x| x == g.block(bl).get_out(j)).unwrap();
                        if d <= s {
                            g.set_out_edge_flag(bl, j, back);
                        }
                    }
                }
                let at_start = components_stay_apart(&g, root);
                let mut st = RegionStructurer::new(&mut g, root).with_loop_refine(refine, None, Default::default());
                st.no_early_stop = !stop;
                (at_start, matches!(st.structure(None), Ok(true)))
            };
            let (at_start, with) = run(true);
            let (_, without) = run(false);
            assert_eq!(with, without, "{n} {edges:?} refine={refine}");
            if at_start {
                apart += 1;
                assert!(!without, "{n} {edges:?}");
            } else if !with {
                stopped_later += 1;
            } else {
                folded += 1;
            }
        }
        assert!(apart > 500 && stopped_later > 100 && folded > 500, "{apart} {stopped_later} {folded}");
    }

    #[test]
    fn loop_body_index_matches_live_components_across_folds() {
        let (mut g, root, b) = graph(7, &[(0, 1), (1, 2)]);
        let mut addresses = FxHashMap::default();
        for (&bl, addr) in b.iter().zip([10, 20, 30, 10, 40, 50]) {
            let bb = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
            *g.block_mut(bl).kind_mut() = BlockKind::Copy { copy: Some(bb) };
            addresses.insert(bb, addr);
        }
        let st = RegionStructurer::new(&mut g, root).with_loop_refine(true, None, addresses);
        let test_round = |st: &RegionStructurer<'_>| {
            let live = std::cell::OnceCell::new();
            for mask in 1..64 {
                let body = (1..=6).filter(|i| mask & (1 << (i - 1)) != 0).map(|i| i * 10).collect();
                let head = st.component(0);
                let mut members = LoopMembers::default();
                st.project_loop_body(head, &body, Some(&live), &mut members);
                let mut direct = LoopMembers::default();
                st.project_loop_body(head, &body, None, &mut direct);
                assert_eq!(members.blocks, direct.blocks);
                let expected: std::collections::BTreeSet<_> = (0..st.size())
                    .map(|i| st.component(i))
                    .filter(|&bl| bl == head || st.component_addr(bl).is_some_and(|a| body.contains(&a)))
                    .collect();
                assert!(members.blocks.iter().copied().eq(expected));
            }
            assert!(live.get().is_some());
        };
        test_round(&st);
        let merged = st.graph.new_block_list(root, &b[..2]).unwrap();
        test_round(&st);
        let body = [10].into_iter().collect();
        let live = std::cell::OnceCell::new();
        let mut members = LoopMembers::default();
        st.project_loop_body(merged, &body, Some(&live), &mut members);
        assert_eq!(members.blocks.len(), 2);
        assert!(members.contains(b[3]));
        assert!(members.contains(merged));
        assert!(!members.contains(b[0]));
    }

    #[test]
    fn loop_entries_mark_only_the_live_reverse_edges() {
        let (mut g, root, b) = graph(6, &[
            (0, 2), (0, 2), (1, 5), (1, 2), (1, 3), (1, 2), (1, 3),
            (1, 3), (1, 3), (1, 3), (2, 3), (3, 4), (4, 2),
        ]);
        g.set_back_edge(b[4], 0);
        g.set_back_edge(b[1], 6);
        g.set_goto_branch(b[1], 7).unwrap();
        let mut addresses = FxHashMap::default();
        for (i, &bl) in b.iter().enumerate() {
            let bb = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
            *g.block_mut(bl).kind_mut() = BlockKind::Copy { copy: Some(bb) };
            addresses.insert(bb, i as uintb);
        }
        let mut st = RegionStructurer::new(&mut g, root).with_loop_refine(true, None, addresses);
        st.cyclic_loops.insert(2, crate::p7_regions::kuna_regionid::KunaCyclicLoop {
            head_addr: 2,
            body: [2, 3, 4].into_iter().collect(),
            exits: std::collections::BTreeSet::new(),
        });
        let mut members = LoopMembers::default();
        let step = st.refine_loop_edges(b[2], None, None, &mut members).unwrap();
        assert_eq!(step, LoopRefineOutcome::Progressed);
        let marked = |g: &BlockGraph| (0..8).filter(|&i| g.block(b[1]).is_goto_out(i)).collect::<Vec<_>>();
        assert_eq!(marked(st.graph), [1, 3, 7]);
        assert!(!st.graph.block(b[0]).is_goto_out(0));
        assert!(!st.graph.block(b[0]).is_goto_out(1));

        // Remove one preheader edge so the next round reaches the middle entries.
        st.graph.remove_edge(b[0], b[2]);
        let step = st.refine_loop_edges(b[2], None, None, &mut members).unwrap();
        assert_eq!(step, LoopRefineOutcome::Progressed);
        assert_eq!(marked(st.graph), [1, 2, 3, 4, 5, 7]);
    }

    #[test]
    fn loop_membership_is_local_to_each_head() {
        let (_, _, blocks) = graph(7, &[]);
        let mut members = LoopMembers::default();
        for (i, &head) in blocks.iter().enumerate() {
            let group = blocks[i..].iter().rev().copied();
            members.fill(head, group.clone().chain(group));
            let mut expected = blocks[i..].to_vec();
            expected.sort_unstable();
            assert_eq!(members.blocks, expected);
            for &b in &blocks {
                assert_eq!(members.contains(b), expected.contains(&b));
            }
        }
    }

    #[test]
    fn pending_switch_is_retried_in_component_order() {
        let (mut g, root, b) = graph(4, &[(2, 0), (0, 1), (1, 2), (1, 3)]);
        let mut addresses = FxHashMap::default();
        for (&bl, addr) in b.iter().zip([10, 10, 20, 30]) {
            let bb = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
            *g.block_mut(bl).kind_mut() = BlockKind::Copy { copy: Some(bb) };
            addresses.insert(bb, addr);
        }
        let mut st = RegionStructurer::new(&mut g, root).with_loop_refine(true, None, addresses);
        st.pending_inf_loops.insert(20);
        st.pending_body_addrs.insert(20, [10, 20].into_iter().collect());
        st.graph.block_mut(b[1]).set_flag(crate::block::block_flags::f_switch_out);
        assert!(!st.match_pending_inf_loop().unwrap());
        assert_eq!(st.pending_body_addrs[&20].len(), 2);
        st.graph.block_mut(b[1]).clear_flag(crate::block::block_flags::f_switch_out);
        assert!(!st.match_pending_inf_loop().unwrap(), "the test that leaves the loop is not folded yet");
        st.graph.set_goto_branch(b[1], 1).unwrap();
        assert!(st.match_pending_inf_loop().unwrap());
        assert!(st.pending_body_addrs.is_empty() && st.pending_inf_loops.is_empty());
        assert_eq!(st.size(), 2);
        let wrapped = (0..st.size()).map(|i| st.component(i)).find(|&id| id != b[3]).unwrap();
        let body = st.graph.block(wrapped).get_block(0);
        let order: Vec<_> = (0..3).map(|i| st.graph.block(body).get_block(i)).collect();
        assert_eq!(order, [b[2], b[0], b[1]]);
    }

    #[test]
    fn pending_absorb_keeps_an_isolated_body_member_live() {
        let (mut g, root, _) = graph(2, &[(0, 1)]);
        let bb = g.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
        let leaf = g.new_block(root);
        *g.block_mut(leaf).kind_mut() = BlockKind::Copy { copy: Some(bb) };
        let mut st = RegionStructurer::new(&mut g, root).with_loop_refine(
            true,
            None,
            [(bb, 0x1000)].into_iter().collect(),
        );
        assert!(st.has_stranded_component());
        st.pending_inf_loops.insert(0x2000);
        st.pending_body_addrs.insert(0x2000, [0x1000].into_iter().collect());
        assert!(!st.has_stranded_component());
    }
}
