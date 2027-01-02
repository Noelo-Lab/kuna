# 07 — Region identification (angr)

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p7_regions
```

This phase computes kuna's S7 artifact: the **region tree** — a nesting of
single-entry subgraphs over a function's basic blocks, with loops found first
and acyclic regions carved out by dominance. Unlike every other phase, its
lineage is angr, not Ghidra: the folder is a line-faithful port of angr's
`RegionIdentifier` (parenthetical provenance: angr
`analyses/decompiler/region_identifier.py`, `graph_region.py`,
`utils/graph.py`, `utils/doms.py`), and its result type is the read-only
subset of angr's `GraphRegion`. Everything in §7.1–§7.2 is **analysis-only**:
the identifier builds a private copy of the CFG and never mutates p-code,
`bblocks`, or any P0 state. It is also *unscheduled* — no node of the pass
tree (00-overview §0.6) runs it; it is computed on demand by its consumers
(the console/CLI surfaces of §7.4 and the chapter-08 region structurer). The
folder's three scheduled passes are the glibc stack-guard transform of §7.3,
the rustc security-check transform of §7.4 and the MSVC `/GS` transform of
§7.5, which the schedule places back to back in fullloop's tail. Option defaults and flip guidance for
every option named below live in the generated catalog
([docs/options.md](../options.md)); the registry rows are in
`decompiler/crates/kuna-decomp/phases.toml` and the default divergences are
DIV-12/DIV-14/DIV-82 in `docs/history.md`.

## 7.1 The region graph (angr)

**Why a second graph exists.** Region identification works by *destructively
collapsing* a graph — merging chains into multi-nodes, replacing whole node
sets with a single region wrapper — and the decompiler's own `BlockGraph` must
never be mutated by an analysis. So the phase carries its own substrate:
`decompiler/crates/kuna-decomp/src/p7_regions/kuna_regiongraph.rs
(KunaRegionGraph)`, a mutable digraph in the image of `networkx.DiGraph`, over
nodes pooled in `kuna_regiongraph.rs (KunaNodePool)`. A node
(`kuna_regiongraph.rs (KunaRegionNode)`) is one of four kinds: a leaf `Block`
(a real basic block, or a synthetic address-only test node), a `Multi` (a
merged single-out→single-in chain, angr's `MultiNode`), a `Region` wrapper
carrying a collapsed region payload, or the `Dummy` end node the acyclic phase
fabricates.

**The determinism contract.** angr's algorithm leans on Python dict insertion
order; kuna replaces that with one global strict weak order — compare
`(address, creation-index)` (`kuna_regiongraph.rs (KunaNodeKey)`, the C++
port's `KunaNodeOrder`). Every container the algorithm *iterates* in an
output-affecting way is keyed on that order; membership-only sets are keyed on
the raw arena id and never drive iteration; per-node predecessor/successor
lists keep edge insertion order (the networkx adjacency analog), with a sorted
accessor (`kuna_regiongraph.rs (KunaRegionGraph::get_sorted_succs)`) where the
algorithm needs the canonical order. A lookup by arena id goes directly to
the adjacency record, which holds up to two neighbors in each direction
inline. Whole-graph walks use the separate ordered node set. The consequence is documented rather than
hidden: on equal-address ties the tree can differ from angr's dict-order tree
while remaining a valid region tree. One arithmetic wrinkle is preserved
exactly: angr sorts edges by the arbitrary-precision sum of endpoint
addresses, so the port compares `(carry, low-64-bits)` lexicographically
(`kuna_regiongraph.rs (kuna_edge_sum_cmp)`) to keep the order right even when
an address sum crosses 2^64.

**The utility layer.** Four algorithms, all deterministic ports:

- *Back edges* — iterative DFS reporting every edge into a node still on the
  DFS stack-path, children visited in node order
  (`kuna_regiongraph.rs (kuna_dfs_back_edges)`).
- *Deterministic DFS postorder* — successors pushed ascending so the
  largest-addressed one is explored first, matching angr's
  `dfs_postorder_nodes_deterministic` exactly
  (`kuna_regiongraph.rs (kuna_dfs_postorder_deterministic)`).
- *Quasi-topological sort* (`kuna_regiongraph.rs (kuna_quasi_topo_sort)`) —
  Tarjan SCC condensation, topological order over the condensation, then each
  non-trivial SCC is expanded after picking its loop head
  (`kuna_regiongraph.rs (kuna_append_scc)`): the head is the unique in-SCC
  successor of the latest already-ordered node, or on a multi-way entry the
  candidate with the smallest total pairwise shortest-path distance (ties
  resolved last-in-address-order, matching angr's dict-inversion semantics).
  A breadth-first walk from each candidate adds the distance to each other
  candidate on first discovery and stops once all are reached. This takes
  one walk per candidate instead of one per ordered pair. An unreachable
  candidate still signals inconsistent SCC membership.
  The condensation uses dense indices in node order and keeps member lists
  only for non-trivial SCCs. DFS sorts and deduplicates each successor list
  locally. Distinct node keys make the initial edge-sum order irrelevant.
  When keys tie, the first edge in sum order still breaks the tie.
  If no edge points to an earlier node, all components are singletons
  and the SCC search can be skipped. Self-edges never exclude a head.
  After the last non-trivial component at each level, the sort defers
  any trailing single nodes and descends iteratively. It releases the
  parent's tables before the next level. If an owned subgraph has one
  non-trivial component containing most of the nodes, removing the other
  nodes preserves successor and predecessor order while reusing storage.
  Sibling components still see their original parent when choosing a head.
  The pathological case has a **panic mode**: an SCC of more than 3000 nodes
  that is denser than 1.4 edges per node would converge one node at a time,
  so back edges are stripped (in edge-sum order) until density falls to 1.4 —
  the order gets coarser but stays valid, and the sort terminates.
  DFS visits each source once and successors are unique. Each removed
  back edge reduces the count by one, so no recount is needed.
- *Slicing* — `kuna_regiongraph.rs (kuna_subgraph_between_nodes)` copies the
  graph, cuts edges into the source, keeps only paths that can still reach the
  frontier (one reverse BFS replaces angr's per-successor `has_path` probes —
  equivalent because the working copy is not mutated), and prunes dangling
  interior nodes to a fixpoint.

Traversal membership uses hash sets without iterating their buckets, and
postorder reuses one sorted successor buffer. Immediate-dominator convergence
uses a reachable-node ordinal map and local parent vector; scratch space
follows the current graph, rather than the historical node pool. The supplied
ordered dominator map is still updated immediately and retains unrelated
entries, preserving the caller-visible contract.

**Dominators, incrementally.** Immediate dominators are Cooper–Harvey–Kennedy
over the deterministic reverse postorder
(`kuna_regiongraph.rs (kuna_immediate_dominators)`). Because the acyclic phase
collapses a region after nearly every test, recomputing dominators each time
would be quadratic in practice; instead
`kuna_regiongraph.rs (KunaIncrementalDominators)` (port of angr
`utils/doms.py`) maintains the (post-)dominator tree and lazily-built
dominance frontiers under exactly one mutation shape — "a node set was
replaced by one new node" (`KunaIncrementalDominators::graph_updated`):
dominatees of replaced nodes are re-pointed at the wrapper, the wrapper
inherits the replaced head's frontier, and frontier sets are patched by
substitution. A from-scratch cross-check exists
(`KunaIncrementalDominators::verify`) and any inconsistency (a broken dom
chain, a dominatee missing from the inverted tree) is an error, not a silent
wrong answer.

## 7.2 The region identifier (angr)

**The artifact.** `decompiler/crates/kuna-decomp/src/p7_regions/kuna_regionid.rs
(KunaRegionIdentifier)` collapses the working graph into a nested
`kuna_regionid.rs (KunaGraphRegion)` tree. A region records its head, its
internal subgraph, its external successor frontier (plus the
subgraph-with-successors view), the cyclic flag, and — for loops — the *full*
graph of every edge among loop nodes including entries and exits. Two inputs
exist: `kuna_regionid.rs (KunaRegionIdentifier::build_from_block_graph)` reads
the decompiled `bblocks` read-only (one leaf node per basic block keyed on its
start address, one edge per CFG out-edge, entry = block 0's start, and a
per-block precomputation of "ends with BRANCHIND/CBRANCH" since the CFG cannot
change mid-analysis), and a synthetic address-only builder mirroring angr's
`RegionIdentifier(None, graph=g)` test mode.

**Preprocessing.** The simple-case rule: keep one weakly connected component
(the one containing the entry address, else the largest), then build the
**supergraph** (`kuna_regionid.rs (KunaRegionIdentifier::make_supergraph)`) by
repeatedly merging every single-out→single-in edge into a `Multi` chain — with
two refusals: never merge *into* the entry node, and never absorb a successor
that itself ends in BRANCHIND or CBRANCH — never form a chain whose *new* tail
would end in one (that branching is structure the later phases need to see). Then the
quasi-topological node order is computed once; collapsed wrappers inherit an
order (a loop wrapper takes its head's, an acyclic wrapper the minimum over
its members) so every later sort stays total without re-sorting the world.

**The cyclic phase** (`kuna_regionid.rs (KunaRegionIdentifier::make_regions)`,
loop half). Loop headers are the back-edge targets in node order; they are
processed in reverse, restarting the header scan after every successful
collapse. For one header, `kuna_regionid.rs
(KunaRegionIdentifier::make_cyclic_region)`:

1. *Initial body*: slice from the head to its latching nodes (with angr's
   self-loop hack — an infinite `x -> x` slices to nothing, so the body is
   restored explicitly), then the **switch-case expansion**: a body node with
   more than two non-self successors is probably a switch head, so successors
   whose predecessors all already sit in the slice are pulled in, to a
   fixpoint.
2. *Nested-header bail*: if the initial body contains another still-unstructured
   loop header, the attempt returns nothing and this header is removed from
   the live list — the inner loop must collapse first; the outer header is
   re-found on a later sweep.

   *(kuna)* Most attempts end here, and the bail is decided before the
   expensive steps. Every collapse restarts the sweep, so an outer header is
   tried again after each inner loop collapses. CPython 3.11's
   `_PyEval_EvalFrameDefault` (2,760 nodes, 75 loops) makes 6,445 attempts,
   and 6,370 of them bail. Steps 1-2 run in this order:
   - *Back edges*. They come from `find_loop_headers`'s depth-first walk of
     the same graph (`KunaRegionIdentifier::back_edges`). No collapse happens
     between that walk and the attempts, so step 1 does not walk the graph
     again for its latching nodes.
   - *Path to a latch*. A depth-first walk from the head stops each path
     at its first latch and ignores edges back to the head. It tracks whether
     the path has crossed another live header at a different address,
     including the latch itself. Finding such a path proves that the slice
     contains that header. Each block can be visited once with each answer.
   - *Forward walk*. After 1,024 distinct states the probe switches to
     the slice's reachability check, which can exclude long paths that
     leave the loop. It tests for another live header without building
     the slice (`decompiler/crates/kuna-decomp/src/p7_regions/kuna_regiongraph.rs
     (kuna_slice_visits)`). It stops at the first other live header it visits.
     Pruning keeps every node that walk visits: each visited node is entered
     from a visited node and has a successor that is visited or on the
     frontier.
   - *Slice*. Only then is the slice built and checked for a header, which
     catches a header among the latching nodes.
   - *Expansion*. The switch-case expansion runs only on a slice with no
     other header. It only adds nodes, so any header the slice holds would
     still be in the body and the attempt would still bail.

   The slice itself (`kuna_regiongraph.rs (kuna_subgraph_between_nodes)`)
   reads the cut of the head's in-edges off the graph. angr cuts them on a
   copy of the whole graph each time; skipping the copy gives the same slice
   (both are compared on random graphs). The regions, and so the output, are
   unchanged: the same 6,445 attempts reach the same answers, and the
   identification of that function drops from 423 s to 4.8 s.
3. *Loop refinement* (`kuna_regionid.rs (KunaRegionIdentifier::refine_loop)`),
   which only runs when there is more than one exit (option
   `refine_loops_with_single_successor`, angr default false, would extend it
   to single-exit loops): stage 1 absorbs exit nodes with in-degree 1 and
   out-degree ≤ 1 into the body (a straight-line tail belongs to the loop);
   stage 2 absorbs dominated exits whose predecessors are all inside — with a
   deliberate staleness quirk kept from angr (each round's veto set of
   "would-be new exits" is computed *before* any candidate is absorbed) and a
   progress guard (if every candidate is itself among the would-be new exits,
   the veto set is cleared rather than spinning); stage 3, gated by
   `largest_successor_tree_outside_loop` (angr default true), fires when
   refinement swallowed *every* exit: the largest successor tree that is
   reached from exactly one initial exit and touched by no other is pulled
   back out and its root becomes the loop's exit — but only when that maximum
   is unique and every node of the tree has a single owner; otherwise the
   loop keeps zero exits.
4. *Exit split*: with several refined exits, the **normal** exit is the first
   in DFS postorder from the head and the rest become abnormal exits. angr
   uses non-deterministic `networkx.dfs_postorder_nodes` here; kuna
   substitutes the deterministic variant — a documented strict improvement,
   not a silent divergence.
5. *Collapse*: `kuna_regionid.rs
   (KunaRegionIdentifier::abstract_cyclic_region)` replaces the body with a
   region wrapper, recording the successor frontier and the full loop graph;
   any in-edge not from a known entry, or out-edge not to a known exit, is an
   inconsistency error.

Two angr steps are deliberately **omitted** because they rewrite statements
and this port is analysis-only: `_ensure_jump_at_loop_exit_ends` (appends AIL
jumps at loop exits) and `_refine_loop_successors_to_guarded_successors` (the
`force_loop_single_exit` path, which edits conditional jumps to force one
exit). They are not lost: chapter 08's structurer re-realizes that refinement
on its own graph by virtualizing secondary exits to gotos, reading this
phase's loop identification through `kuna_regionid.rs
(KunaRegionIdentifier::cyclic_loops)` — per cyclic region, the head, body, and
exit-frontier *block start addresses* (option `regionlooprefine`, default on,
DIV-14).

**The acyclic phase** (`kuna_regionid.rs
(KunaRegionIdentifier::make_acyclic_region)`), run over each collapsed loop's
body and then the residual top-level graph. The simple-case rule: walking the
deterministic postorder, a candidate region is the span from a node to its
immediate post-dominator, accepted when the dominance-frontier predicate
`kuna_regionid.rs (KunaRegionIdentifier::check_region)` proves it single-entry
and single-exit (no frontier edge enters below the start, none leaves except
through the end); an accepted span is sliced out
(`KunaRegionIdentifier::compute_region` — single-node spans are not regions)
and collapsed to a wrapper, and both the dominator and post-dominator trees
are *patched*, not recomputed (§7.1). On rejection the search climbs the
post-dominator chain — but only while the start still dominates the candidate
end — and every failed `(start, end)` pair is memoized in a failed-attempts
set so no pair is ever re-tested across iterations. The machinery for
malformed sinks: when the graph has several end nodes (or one that is not a
predecessor of the head while the head has in-edges), a `Dummy` end node is
fabricated so a single post-dominator root exists; a lone isolated leaf is
wrapped in a trivial region because the root of the hierarchy must be a
region. The third angr option, `complete_successors` (default false), only
widens how a child region's successor view is backpatched from its parent.
None of the three angr options is a kuna `option` — per the `phases.toml`
`loop-refinement` subphase row they are LATENT, settable on the object but not
exposed; the §7.4 surfaces are their observable half.

**Guard caps and failure modes.** Every fixpoint loop of the identifier — the
switch-case expansion, refinement stages 1 and 2, the cyclic outer/inner
sweeps, and the per-subgraph acyclic collapse loop — is bounded by
`kuna_regionid.rs (kuna_guard_cap)`: `2*n² + 64` iterations, computed in
64-bit so the cap is inert for any real graph (a 32-bit `2*n*n` would overflow
at n ≥ 32768 and fire instantly). The caps exist for one reason: to turn a
mis-ported convergence guard into an *error* instead of a hang. The identifier
never panics on malformed input — empty graph, missing start node, unreachable
exit, inconsistent region edges, and cap overruns are all typed errors — and
its consumers degrade rather than die: the console commands print the error,
and the chapter-08 structurer treats a failed identification as non-fatal (it
structures the `sblocks` topology without region guidance, and the
loop-refinement data is simply absent).

*(kuna decompile-all watchdog)* One identification runs inside a single
structuring action, which the action loop cannot interrupt, and on a big
function's CFG it can still run long (before the step-2 ordering above,
CPython 3.11's `_PyEval_EvalFrameDefault`, 62 KB, spent about 440 s in the
cyclic phase). So the cyclic outer sweep,
each loop header's `make_cyclic_region` attempt and each acyclic collapse first
ask whether the drive's budget is spent (`kuna_regionid.rs (budget)`); once it
is, the identification fails with a typed error naming `region
identification` as the budget's site, the structurer stops at its own budget
check, and the drive reports the budget. Without a budget nothing is polled.

## 7.3 kuna passes at the region tier: stackguard (angr)

The folder's one scheduled, output-changing pass:
`decompiler/crates/kuna-decomp/src/p7_regions/kuna_stackguard.rs
(ActionStripStackGuard)`, the port of angr's `StackCanarySimplifier`
(`option stackguard`, [docs/options.md](../options.md); registry row
P7/`edge-virtualization`, `source_decompiler = "angr"`). Scheduled in
fullloop's tail (00-overview §0.6), in the `returnsplit` group immediately
before `ActionReturnSplit`
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`).

**What it matches.** Detection is purely structural — kuna's loader does not
reliably resolve a PLT stub to `__stack_chk_fail`, so the callee *name* is
never consulted. The canary check is pinned by its compare: a basic block with
exactly two out-edges whose tail CBRANCH tests an `INT_EQUAL`/`INT_NOTEQUAL`
where **both** operands derive from a LOAD of `<base> + 0x28` — the glibc
x86-64 TLS canary slot (`fs:0x28`): the saved canary versus a fresh reload.
The derivation walk (`kuna_stackguard.rs (derives_from_canary_load)`) peels
value-preserving ops (COPY/CAST/zext/sext/INDIRECT/zero-offset SUBPIECE) and
follows every MULTIEQUAL input, bounded by depth 32 and a visited set (a
`slotbarrier` guard, chapter 03, does not count: a run of locked instructions
puts two on the slot each); the
pointer probe (`kuna_stackguard.rs (ptr_is_canary_slot)`) runs an 8-step walk
in which peels and the `INT_ADD`-of-`0x28` test share the budget, so at most 7
peeled COPY/CAST layers can precede a match. The
corrupted-canary successor is chosen from the compare sense (NOTEQUAL ⇒ the
true edge fails) corrected for the CBRANCH's boolean-flip flag, and one safety
gate remains: that successor must actually contain a CALL/CALLIND/CALLOTHER —
the no-return handler — or the match is abandoned.

**What it REMOVES.** The pass severs the corrupted-canary edge with the stock
primitive `Funcdata::remove_branch` (CBRANCH → fall-through, MULTIEQUALs
patched) and collects the now-orphaned handler block with
`remove_unreachable_blocks` — the CBRANCH and the handler block (the
`__stack_chk_fail` call) are deleted outright, while the now-dead compare and
canary reload are collected by the following dead-code pass; one canary per
apply (the
fullloop re-invokes it and it self-gates once the compare is gone). The
entry-side canary **init store** (`slot = *(fs:0x28)`) goes with the check —
angr's simplifier pops exactly that statement (`statements.pop(stmt_idx)`),
and kuna realizes the pop as a liveness release: the init writes an addrtied
stack varnode that `directwrite` marking makes address-forced, which is what
kept dead-code from ever collecting it. Before the strip the pass re-walks
the compare's own derivation chains (`kuna_stackguard.rs
(collect_canary_slots)`, the same peel set and bounds as the detector) and
records the storage of every addrtied slot version proven to derive from the
canary LOAD — the saved-canary stack slot itself. When no call separates the
canary store from the check (gcc's shape for a check right before a tail
call, or a call-free epilogue), copy propagation folds the slot reload into
the `fs:0x28` LOAD and the compare's chains name no slot at all (GH-866); the
addrforced INDIRECT heritage places on the slot at the tail CALL then kept the
init alive, printing `v1 = *(fs_offset + 0x28); ... v4 = v1;`. So the walk
also records each canary LOAD its chains end in whose pointer is the
`FS_OFFSET` register plus `0x28` (`kuna_stackguard.rs (ptr_is_fs_canary)`;
the detector's own probe accepts any `<base> + 0x28`, which a struct field at
that offset also satisfies, and a walk rooted at such a LOAD would release the
local the field was copied into), and a forward fixpoint from those LOADs
(`kuna_stackguard.rs (collect_value_slots)`) adds the storage of
every stack-space addrtied varnode that holds the loaded value — through
COPY/CAST, INDIRECT input 0, or a MULTIEQUAL whose inputs all hold it. A copy
of the value into a global is never recorded, so its store stays. After the
strip the pass clears
`addrforce` on every version at that storage and excises the slot range from
the local scope (`kuna_stackguard.rs (release_canary_slots)`, using
`ScopeLocal::markNotMapped` — the `checkUnaliasedReturn` idiom — so the freed
bytes cannot be absorbed into an adjacent open local's extent). Nothing is
deleted by the pass itself: the following dead-code pass collects the store,
the `fs:0x28` LOAD and the TLS-base residue through its ordinary consume
fixpoint — so an init store still feeding a live reader (a second,
not-yet-stripped check in a multi-check function, or a partial match the pass
declined) is provably never removed, and the `fs_offset` input declaration
disappears only when truly unreferenced. The
second-order win is why it sits where it does: the canary check is the single
shared return point that forces every deep `return` through a `goto`; once
stripped, the tail is a bare `return v` that the immediately-following
`ActionReturnSplit` duplicates into each predecessor, deleting the goto and
its label.

**Why tier=transform, destructive, default-on.** It deletes real instructions
the binary executes (`REMOVES CODE` in its catalog row, `destructive = true`)
— exactly the "near-always better on the right shape, wrong on the wrong one"
contract of the toggleable-transform tier (flip guidance: the catalog row).
Default **on** since DIV-14 (`docs/history.md`; live flag
`strip_stack_guard` set in
`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)` and carried to the per-function ArchContext); the
one affected datatest file (`tests/datatests/partialsplit.xml`, whose Partial
splitting #1/#2 would change) opts out with a single `option stackguard off`
line at the top of its script, keeping the 675-assertion corpus
byte-identical with no baseline re-pin. The failure mode when detection is
wrong is asymmetric by design: a missed canary just leaves the check in the
output (the upstream rendering), while a false match would delete live code —
hence the both-operands-derive rule and the handler-call gate.

**The `fold` value (`stackguard on|off|fold`).** `fold` is the IDA/Hex-Rays
view: it performs the same structurally-proven epilogue cut as `on` —
`ActionStripStackGuard` runs under `StackGuardMode::Fold` and
`remove_branch` + `remove_unreachable_blocks` delete the compare and the
`__stack_chk_fail` block — but it does **not** call `release_canary_slots`, so
the prologue cookie init is left anchored. In a realistic frame (an
address-tied/direct-write cookie slot) that init survives as the write-only
line IDA shows, e.g. `v128 = *(unsigned long *)(tpidr_el0 + 0x28);` (AArch64)
or `v = *(... *)(FS_OFFSET + 0x28)` (x86-64); the P9 fold
(`p9_emit/kuna_tlsfold.rs`, §9) inlines the TLS base register into it. A tiny
hand-built frame whose cookie was fully copy-propagated into the compare has
no anchored slot, so after the cut its now-dead init is collected too and the
body comes out clean — the same dead-store elimination `on` performs. The
difference from `on` is that `fold` never releases the slot and keeps the
cookie line whenever the frame anchors it; the difference from `off` is that
the epilogue guard is elided. `fold` is opt-in and does not affect the 675
datatests; `tests/stages/kuna-stackguard-fold-aarch64.xml` and
`kuna-stackguard-fold-x86_64.xml` pin the off-vs-fold epilogue elision.

## 7.4 kuna passes at the region tier: securitycheck (angr)

The folder's second scheduled, output-changing pass:
`decompiler/crates/kuna-decomp/src/p7_regions/kuna_securitycheck.rs
(ActionRemoveSecurityCheck)`, the port of SEFCOM Oxidizer's
`SecurityCheckRemover` (`option securitycheck`,
[docs/options.md](../options.md); registry row P7/`edge-virtualization`,
`source_decompiler = "angr"`). It is scheduled in the same `returnsplit` group
as §7.3, immediately after `ActionStripStackGuard`
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`), because it is the same operation on a different trigger:
sever one CFG edge, collect the orphaned diverging handler, and let the
repeating fullloop re-derive dataflow, types and structure from the reduced
graph.

**The shape it removes.** rustc emits a check in front of every slice index,
every string slice and every non-constant `/` or `%`. Each one lowers to a
conditional branch to a small block that loads the panic `Location`, calls one
of seven helpers that are declared `-> !` in libcore, and diverges. Ghidra has
no notion of them, so the check renders verbatim: a guard plus a
`panic_bounds_check()` call in front of every array access. Those branches
roughly double the CFG of ordinary Rust code and carry no information a reader
wants — Oxidizer reports their removal as the single biggest CFG-size win of
its pass set.

**What it matches.** Unlike §7.3, detection here is by callee **name**, which
is both what the reference implementation does and what keeps the pass inert
outside Rust. `kuna_securitycheck.rs (SECURITY_CHECK_FUNCTIONS)` holds the
seven paths — `core::panicking::panic_bounds_check`,
`core::str::slice_error_fail`,
`core::panicking::panic_const::panic_const_div_by_zero` and its `rem` twin,
and `core::slice::index::slice_{start_index_len,end_index_len,index_order}_fail`.
The recovered name is whatever the demangler produced, so
`kuna_securitycheck.rs (is_security_check_name)` compares the path PREFIX
before the first `<` (a generic-argument list such as
`slice_start_index_len_fail<usize>` is not part of the path) with a legacy
`::h<16 hex>` component trimmed, and accepts either the full path or a
trailing `::`-component suffix of it — down to the bare leaf, which is the
shape kuna's x86-64 ELF symbol path actually produces. A suffix match is
whole-component only, so the sibling `core::str::slice_error_fail_rt` is a
different leaf and never matches. None of the seven names exists in a C
program, which is why the option is structurally inert on a C binary and can
ship default-on with no compiler-detection channel between the loader and the
engine.

**The safety envelope.** A branch removal changes the CFG the structurer sees,
so `kuna_securitycheck.rs (ActionRemoveSecurityCheck::apply)` only fires when
the failure arm can carry nothing else: the guard is a CBRANCH in a basic
block with exactly two out-edges; the arm is a **basic** block that
**diverges** (`size_out() == 0`), which is the load-bearing condition — a
block with no out-edges contributes nothing to the enclosing function's
returns, so deleting it cannot invent or destroy a return value; and the arm
contains **exactly one** call, whose callee is one of the seven
(`kuna_securitycheck.rs (block_is_security_check_handler)`). A second call in
the arm — the shape produced when two panic blocks merge because one helper
was not proven no-return — rejects it. Either out-edge may be the panic arm,
since rustc emits both branch polarities; the arm is identified by what it
contains, never by the branch sense. A block that is also reachable another
way is never orphaned: the edit severs only this edge, and
`remove_unreachable_blocks` collects the block only when no predecessor
remains. One check per apply; the fullloop re-invokes and the pass self-gates.

**The divergence fact.** The `size_out() == 0` guard only fires for a helper
kuna already knows never returns, and its address-keyed no-return discovery
walks only the helper bodies it can reach. The same option therefore asserts
the fact from the name at the flow seam
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs
(ArchFlowEnv::query_call_no_return)`) — the same seam, the same shape and the
same one-list discipline as the known-no-return name match, on a list that exists
nowhere but Rust. Without it roughly half the checks in a Rust binary survive
as *returning* panic blocks the P7 guard correctly declines to remove.

**Why tier=transform, destructive, default-on.** Like §7.3 it deletes real
instructions the binary executes (`REMOVES CODE`, `destructive = true`).
Default **on** since DIV-82 (`docs/history.md`; live flag
`strip_security_check` set in
`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)` and carried to the per-function ArchContext).
Because the trigger is a Rust-only name it changes nothing on the C corpus:
0/675 datatest assertions and zero differing `code` fields over the whole-binary
render of the C regression fixtures, so no baseline re-pin and no per-test
opt-out was needed. The one visible second-order effect is on the recovered
prototype: a length argument whose only reader was the removed compare becomes
genuinely unused, and parameter recovery may then trim it — the same trade the
`stackguard` option makes with the canary slot, and the reason the option
exists. `tests/stages/oxidizer-securitycheck.xml` pins both directions.

## 7.5 kuna passes at the region tier: msvcstackguard (kuna)

The folder's third scheduled, output-changing pass:
`decompiler/crates/kuna-decomp/src/p7_regions/kuna_msvcstackguard.rs
(ActionStripMsvcStackGuard)` — the Windows sibling of §7.3 (`option
msvcstackguard`, [docs/options.md](../options.md); registry row
P7/`edge-virtualization`, `source_decompiler = "kuna"`, GH-468 finding 3).
Registered in the same `returnsplit` group, immediately after
`ActionStripStackGuard`.

**Why §7.3 structurally cannot see this shape.** MSVC's `/GS` protector puts
the compare in a *callee*. The prologue loads a global cookie, scrambles it
with the stack pointer and stores the result in the frame
(`mov rax,[__security_cookie]; xor rax,rsp; mov [rsp+N],rax`); each epilogue
reloads the slot, unscrambles it with the same stack pointer and hands the
result to `__security_check_cookie`
(`mov rcx,[rsp+N]; xor rcx,rsp; call ...`), which does the compare and
diverges through `__fastfail`. The guarded function therefore contains no
CBRANCH, no `fs:0x28` LOAD and no failure edge, and every clause of §7.3's
detector fails on the first test — on a Windows PE `option stackguard on` and
`off` are byte-identical and the `/GS` boilerplate survives in every protected
function.

**What it matches.** The recognizer is the arithmetic, not the callee name: a
stripped PE has no `__security_check_cookie` symbol, so a name trigger of the
§7.4 kind is not available. What survives stripping is that the value handed
to the checker is `(K ^ SP) ^ SP`, and that the two stack-pointer operands are
the *same* stack-pointer value — which is exactly what makes the two XORs
cancel back to the cookie. `kuna_msvcstackguard.rs (cookie_cancel)` requires
an `INT_XOR` feeding a CALL argument whose operands are a stack-pointer-derived
Varnode at frame offset `d` and a value produced by a second `INT_XOR` of a
non-stack, non-constant operand with a stack-pointer-derived Varnode at the
same offset `d`. Both offsets are resolved against the function's entry stack
pointer by `kuna_msvcstackguard.rs (stack_pointer_offset)`, which recognizes
the stack space's base-register storage (or the `spacebase`-flagged input) and
walks the `PTRSUB`/`PTRADD`/`INT_ADD`-of-a-constant chain the stack-pointer
normalization of chapter 06 leaves behind, so an `/Od` frame and an `/O2`
frame agree. The saved value may reach the epilogue through a MULTIEQUAL join
or a loop-carried phi. `kuna_msvcstackguard.rs (cookie_scramble)` uses an
explicit worklist over the finite p-code graph. It follows every MULTIEQUAL
input after peeling value-preserving COPY/CAST/INDIRECT links, rejects unknown
terminals and malformed or cyclic value-preserving chains, and requires all
scramble seeds to share one frame offset. Every visited node must be able to
reach a seed, admitting grounded loops while rejecting seedless cyclic
components. The worklist and peel are iterative, and one call shares a budget
of 1024 varnode visits across all its arguments, transparent links, phi inputs,
and stack-pointer checks. Exhaustion declines the entire call, retaining its
ordinary register effects and the check itself. A phi with more inputs than
the remaining budget declines before allocating its edge vector. The
stack-pointer affine walk also retains its separate 32-step depth bound. These
limits apply to the always-on return-storage preservation path as well as
explicit `msvcstackguard` removal, so repeated long call chains cannot make the matcher
walk the whole function for every argument.
Three further gates keep the edit honest: the victim must be a direct
`CPUI_CALL` (the checker is statically linked into the image, never an import
thunk); the call's output must have no reader (the checker returns `void`, and
destroying a read Varnode is not recoverable); and exactly one argument may be
a cookie cancel — a call that takes the pattern twice is not the one-argument
checker. The destructive arm also strips only a call whose model states its pop
(`kuna_msvcstackguard.rs (pop_is_stated)`): an x86-32 Windows checker's model
leaves extrapop unknown, chapter 06's stack solver accounts for the call with a
guess, and deleting it re-solves the frame without that equation, which moved
the stack arguments of unrelated calls (every argument of a `printf`-like call
in setuptools' `cli-32.exe` launcher was lost). Such a check keeps its call and
its argument, unless `crtnames` ([chapter 01](01-program-prep.md)) has named it and
so stated that it pops its return address alone. An x86-32 check only has an argument to match through
`calleereginputs` (chapter 04, at least `on` by default on x86-32 Windows).

**What it REMOVES.** The check call, with the stock pair
`Funcdata::block_remove_internal` uses for a CALL inside a deleted block and
`cleanupcode` (chapter 02) uses for a Rust drop call. Because this exact
recognition happens after chapter 03 has already guarded the checker call, the
destructive arm records the instruction address of every match whose pop is
stated in the function's P0 override store and requests a full pipeline
restart. A function whose epilogue was duplicated (each return path its own
copy, as a devirtualized body has) holds one check per copy, all reading the
same frame slot; once every one of them is recorded, one application removes
them all and only then releases the slot. Removing them one at a time would
release the slot after the first, and the checks left behind would read an
unmapped slot whose scramble no longer matches, so they would survive with
their argument. When `msvcstackguard`
is off, the recognizer instead collects every
exact checker whose output is locked `void`, records the full set, and requests
one restart; this remains complete beyond the driver's eight-reflow limit. On
replay, `Heritage::guard_calls` preserves only the exact logical ABI output
slice at seeded calls and only when the effect is actually `KILLEDBYCALL`. If
the slice is contained by a wider heritaged XMM range, killed INDIRECT creations
remain on its flanks and a PIECE rejoins them after the call; the wider range is
never globally downgraded. An explicit effect override and every ABI-return
write recovered from the checker body veto preservation, even when an ordinary
nested call makes the summary incomplete. The production probe retains those
positive facts before the unresolved edge. A STORE into a processor space used
by an ABI output entry is a possible return write even when its runtime address
cannot be resolved, and therefore vetoes preservation too; only an absence
conclusion requires completeness. That retains caller definitions without
making a claim about any other call or register. Preservation alone leaves all
calls and cookie algebra intact; it is
caller-side algebraic evidence, not a relaxation of the generic body probe. In
the locked-void preservation arm, return-tail duplication may print the
otherwise correct SSA as adjacent `v = 0|1; checker(); return v;` statements.
The final C driver rewrites only that exact marked-checker triplet to a literal
return. The checker evidence stays keyed by the call p-code `opref` through the
markup presentation seam, so an unmarked occurrence with the same printed name
cannot authorize a fold. The call line must be one complete standalone call
statement; a different local, non-literal assignment, trailing expression or
statement, intervening statement, or unmarked call is a refusal. The blanked
assignment's markup associations move to the visible synthesized return, whose
resolved line provenance combines the literal-producing instruction with the
RET origin. The checker is never deleted. In the destructive arm, P7 then uses
`delete_call_specs` to drop the `FuncCallSpecs` record, then `op_destroy`.
Nothing else is deleted by hand. The epilogue `INT_XOR` loses its last reader
and dies in the following dead-code pass, and the repeating fullloop re-runs
mainloop over the reduced
function before chapter 08 structures it. The entry-side scramble
is released the same way §7.3 releases the glibc canary init:
`kuna_stackguard.rs (collect_value_slots)`, the store-side walk §7.3 also
uses, runs a forward fixpoint from each scramble's output over the
value-preserving readers — COPY/CAST (the store into the frame slot),
INDIRECT (the slot carried across a call), and a MULTIEQUAL only when every
input is already known to hold the scramble — and records the storage of every
stack-space addrtied member; `kuna_stackguard.rs
(release_canary_slots)`, shared verbatim with §7.3, then clears `addrforce`
there and excises the range from the local scope. As in §7.3 nothing is
deleted by that step: a slot version still feeding a live reader survives, and
the store, the cookie read and the scramble die only through the ordinary
consume fixpoint.

**Why tier=transform, destructive, default-on.** Like §7.3 and §7.4 it
deletes real instructions the binary executes (`REMOVES CODE`,
`destructive = true`). It ships **on** because the shape it matches -- the
MSVC `/GS` cookie's `(K ^ SP) ^ SP` -- occurs in no other compiler's output,
so a Windows PE loses its boilerplate by default and nothing else is touched;
`off` is the escape hatch for a reader who wants to audit the protector
itself, the same one `stackguard off` gives — kept as a separate option so
flipping one never silently changes the other. Nothing in the pass consults
the compiler spec:
the shape is the gate, and GCC/Clang read the canary from `%fs:0x28` and never
mix the stack pointer into it, so `(K ^ SP) ^ SP` cannot occur in
`-fstack-protector` output and the option is byte-identical (0/675) on the
datatest corpus. There is one visible second-order effect on a real `/GS`
function: `xor rax,rsp` is the only non-additive use of the raw stack pointer
in most such frames, and deleting it removes the local-alias escape site that
`AliasChecker::gatherAdditiveBase` (chapter 06) had been recording at the
bottom of the frame, so dead stores the aliasing had been keeping alive are
collected too. That is the same defect the `cookiescramble` alias exemption
addresses on the same instruction, from the other side; the two compose.
`tests/stages/kuna-msvcstackguard.xml` pins both directions, with the callee
deliberately unnamed so the shape-only claim is what is tested.
`tests/stages/kuna-msvcstackguard-return.xml` pins the restart handoff with a
two-arm shared epilogue; its checker
failure tail enters a helper with an ordinary returning call before fast-fail,
so generic callee-body inference is deliberately unavailable.
`tests/stages/kuna-declaring-double-score-return.xml` pins the non-destructive
locked-void handoff, including a loop-carried cookie, a double XMM0 return, an
exact-cookie callee that writes XMM0 before an unresolved nested call, and a
16-byte XMM0 overlap whose low ABI-output lane survives while its upper scratch
lane remains killed. Unit coverage adds nine exact checker sites marked before
one restart.

## 7.5b kuna passes at the region tier: the post-SSA write-barrier arm (kuna)

**(kuna) `option gowritebarrier`, post-SSA arm,
`decompiler/crates/kuna-decomp/src/p7_regions/kuna_gowbphi.rs
(ActionGoWriteBarrierPhi)`.** The pre-SSA one-hop fold (chapter 02, §2.10)
takes the textbook write-barrier diamond; real Go binaries carry two shapes it
must refuse — a barrier arm SHARED by several guards, and an arm whose call
result (the GC buffer pointer) and register effects feed the join's
MULTIEQUALs, so the program's own stores after the join read phi outputs
partly defined by the arm. Deleting such an arm is only provable once SSA has
made every read explicit, so this action sits in the fullloop tail beside the
other edge strippers and uses the same `remove_branch` +
`remove_unreachable_blocks` pair.

The matcher (`decompiler/crates/kuna-decomp/src/infra/idiom.rs
(match_guarded_cold_call_phi)`) refuses unless ALL of: every predecessor of
the arm is a CBRANCH-terminated guard whose condition derives from a global
flag (a `ram`-storage read or a LOAD through a constant pointer — the
`runtime.writeBarrier` byte, wherever its symbol went); every op in the arm is
GC bookkeeping (an allowlist of value plumbing, address arithmetic, LOADs,
the one matched `runtime.gcWriteBarrier*` CALL and its INDIRECT effects, and
STOREs only through pointers rooted at that call's own output — a store to
program memory refuses the whole match); and every value the arm defines is
read only inside the arm or by a MULTIEQUAL in the arm's single out-target.
Under those proofs, cutting a guard edge strands nothing:
`branch_remove_internal` drops the matching phi inputs, and when the last
guard edge goes the unreachable sweep removes the arm, its join inputs with
it — each surviving phi collapses to the hot-path value. One guard edge is
cut per apply, so a shared arm converges one guard at a time and every cut
re-validates the shape against the edited graph. The witness is
`tests/stages/kuna-gowbphi.xml` (a double-guarded shared arm whose buffer
stores read the call result), and the kuna-console `verify_go_writebarrier`
family carries the store-preservation oracle over real Go builds.

## 7.6 Observability (kuna)

Three console commands expose the region tree
(`decompiler/crates/kuna-console/src/kuna_console.rs (IfcKunaRegionTree,
IfcKunaRegionBlocks, IfcKunaRegionWalk)`): `region tree` renders the nested
hierarchy (the angr `GraphRegion.dbg_print` analog), `region blocks` the flat
per-region block-address lists (`regions_by_block_addrs`), and `region walk`
the recursive region-order visit of every leaf block. Each invocation builds a
*fresh* identifier over the currently decompiled function's `bblocks`
(`kuna_console.rs (build_region_identifier)`), so the dumps can never disagree
with the current CFG, and writes to the bulk-output stream — assertable from
datatests and capturable via `openfile write`. The dump grammar is a stable
contract, pinned by `tests/stages/kuna-regions.xml`: 2-space indent per
nesting level; `region head=0x<hex> nodes=<N>[ cyclic]` per region; `block
0x<hex>` per leaf (a merged `Multi` chain prints one `block` line per member);
one bracketed `[0x<hex>, ...]` line per flat region; `walk 0x<hex>` per
visited leaf; hex lowercase and unpadded. The rendering itself lives with the
identifier (`kuna_regionid.rs (KunaRegionIdentifier::render_tree)`; the walk
drives the `kuna_regionid.rs (KunaRegionVisitor)` callback trait, which
brackets nested regions and fires once per leaf). In `phases.toml` the three
surfaces are registered at P7/`loop-refinement` — the observable half of that
subphase's LATENT region-shaping assertions. The CLI mirror is
`kuna decompile <bin> <fn> --regions`, which captures `region blocks` +
`region tree` through a second `openfile write` so the region text never
mixes with the C.

**Handoff to chapter 08.** The region tree's consumer is the region
structurer: when `regionstructure` is on (default since DIV-12),
`decompiler/crates/kuna-decomp/src/p8_structure/blockaction.rs
(ActionBlockStructure)` routes S8 through
`decompiler/crates/kuna-decomp/src/p8_structure/region_structurer.rs
(run_region_structurer)`, which builds a fresh `KunaRegionIdentifier` over
the real CFG per structuring attempt and consumes ONE thing from this phase:
when `regionlooprefine` is on, the `cyclic_loops()` projection — the
identifier's refined loop bodies and exit frontiers keyed by block start
address — as the read side of the omitted `force_loop_single_exit`
refinement. With the option off it builds no identifier. With it on it runs
the identifier only when the structurer first refines a loop, and then
only the preprocessing and the cyclic phase
(`kuna_regionid.rs (KunaRegionIdentifier::compute_cyclic)`): the acyclic phase
only wraps nodes that are already there in new acyclic regions, removing each
member from the graph it is processing and keeping it inside the wrapper, so it
leaves every loop's head address, leaf blocks and successor frontier as the
cyclic phase made them; on the decbench `bash` it was about 60% of the
identifier's time. The identifier run is otherwise a non-fatal live-CFG proof
whose result is discarded; the
virtualize-to-goto tie-break is the structurer's own address-keyed order over
`sblocks` (`region_structurer.rs (RegionStructurer::order_virtualizable_edges)`). Nothing is cached in `Funcdata`; region
identification is recomputed by every consumer. How the structurer matches
schemas over this tree, virtualizes edges, and falls back to
`CollapseStructure` is chapter [08 — Structuring](08-structuring.md).

## Go compiler checks (`gobounds`)

`decompiler/crates/kuna-decomp/src/p7_regions/kuna_gobounds.rs
(ActionGoBounds)` runs beside `securitycheck` in the repeating fullloop tail.
The default-on `gobounds` option is additionally gated on the effective Go source
language. It recognizes exact runtime names for compiler-generated bounds, slice,
division, shift, overflow, and unsafe string/slice checks, including the old
per-kind helpers and newer `panicBounds32`/`panicBounds64` dispatchers and ABI
suffixes. These names also supply a Go-only no-return fact at the flow seam.
Explicit `runtime.gopanic`, assertion panics, and merely similar names do not match.

A two-successor conditional loses an edge only when exactly one successor is a
terminal basic block containing one matching direct call. An arm containing a
store, another call, or a user operation is retained. Removing one edge and then
unreachable blocks lets the ordinary dead-code pass remove unused comparison
operands. The success arm and its memory accesses remain; length parameters used
only by the eliminated comparison can disappear from the inferred signature.
Straight-line panic stubs and conditionals with two panic successors are retained.
On AArch64, the pass retains a branch to the exact `runtime.panicdivide`
helper, including its ABI-suffixed names. AArch64 integer division yields
zero for a zero divisor, and its lifted result preserves that case. Removing
the panic edge would turn a Go divide-by-zero into a normal return. The
helper's no-return fact and the other Go check folds still apply.
This is a source-oriented destructive transform: `option gobounds off` preserves
the actual checks for auditing. The Go language gate leaves the C corpus untouched.
