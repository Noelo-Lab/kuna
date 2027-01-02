# 06 — Variables & merge

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p6_variables
```

This phase turns SSA values into *human variables*: it decides which Varnodes
are the same source-level variable (`HighVariable` formation, §6.1), carves the
stack frame into named locals (§6.2), gives storage-less values a durable
identity (§6.3), and — because none of these decisions may be revisited by
simplification — runs its committing half strictly *after* the Band-B fixpoint
(§6.5). Per the schedule (00-overview §0.6) the phase is split in two: the
*preparatory* members run inside `mainloop` and co-evolve with SSA and types
(`ActionRestrictLocal`, `ActionDynamicMapping`, `ActionRestructureVarnode`,
and `stackstall`'s `ActionStackPtrFlow` plus the `stackvars` rules, followed
by `ActionRestrictLocalSavedLanes` after `stackstall`), while the
*committing* merge phalanx (`ActionAssignHigh` through `ActionCopyMarker`) is a
one-shot tail after `fullloop` exits — the exact order is the pass tree in
`decompiler/crates/kuna-decomp/src/infra/universalaction.rs (universal_sched)`.

Option defaults and flip guidance for every option named below live in the
generated catalog ([docs/options.md](../options.md)); the rows are defined in
`decompiler/crates/kuna-decomp/phases.toml` and the intentional
default-divergences are DIV-3/14 in `docs/history.md`.

> Scope note: several actions of this phase live outside the `p6_variables`
> folder for file-lineage reasons — `ActionRestructureVarnode`,
> `ActionMappedLocalSync`, `ActionDynamicMapping`, `ActionDynamicSymbols`, and
> the `ActionStackPtrFlow` wrapper are in
> `decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs`, and
> `ActionRestrictLocal` is in
> `decompiler/crates/kuna-decomp/src/p4_calls/coreaction_protos.rs`. Conversely
> `decompiler/crates/kuna-decomp/src/p6_variables/funcdata_facing.rs` (the
> "facing type" a merged HighVariable presents at each read/write) is consumed
> by the cast placement of chapter [09 — Emission](09-emission.md).

## 6.1 HighVariables & Cover

**The artifact.** A `decompiler/crates/kuna-decomp/src/p6_variables/variable.rs
(HighVariable)` is an ordered list of member Varnodes that will render as one
named variable. Its derived state — boolean properties, data-type, name
representative, cover — is *lazily* recomputed under dirty bits
(`variable.rs (high_flags)`): any merge or membership change marks
`flagsdirty|typedirty|coverdirty|…` and the next accessor re-derives from the
members. This object-grain invalidation is P6's own feedback mechanism — no
pass re-runs when a HighVariable changes, the next reader just pays the
recompute. The type of the whole is the most specialized member type
(`variable.rs (HighVariable::get_type_representative)`, type-locked members
win), and the naming storage is chosen by a fixed preference ladder
(`variable.rs (HighVariable::compare_name)`: name-locked > unaffected >
persistent > input > address-tied > … > earliest-defined). HighVariables live
in a per-function arena (`variable.rs (HighVariableBank)`), created for every
Varnode by `ActionAssignHigh` (`Funcdata::set_high_level`) at the head of the
phalanx. The arena hands out ids in increasing order and never reuses one
within the function, so it stores the HighVariables in a vector indexed by id
(`variable.rs (HighSlots)`): a lookup is one index, not a tree search, and
iteration still runs in id order. Each slot holds its HighVariable boxed, because
merging erases most ids and every Varnode created later takes a new one: an
erased id keeps an empty pointer until the function ends, not a whole
HighVariable. Merging looks both HighVariables of every
pair it tests up several times, which made the tree search most of
`ActionMergeType`'s time on a function with thousands of same-typed variables.
Overlapping storage pieces of one symbol are tied together by the
`variable.rs (VariableGroup)`/`(VariablePiece)` model so a 4-byte read of an
8-byte slot stays a *piece* of the same group rather than a rival variable.

Address-reference HighVariables contain a constant offset rather than the
object's storage. `varmap.rs (ScopeLocal::symbol_storage)` exposes the referenced
Symbol's whole mapped locations for P9 source comments. A declaration shared
by grouped or partial highs reports their combined homes; the diagnostic does
not change the group's type, name, or merge decision.

**Register parameters bind only at the function input.** A parameter Symbol is
created by `varmap.rs (ScopeLocal::add_param_symbol)`. When no Scope owns the
parameter's storage, its map entry is limited to the function's use point (the
entry address minus one), so only the input Varnodes take the parameter's name
and the Symbol is not address-tied. A register is owned by no Scope, and neither
is any join: a 64-bit integer or `double` in a 32-bit register pair, a PowerPC
`float` held in a 64-bit FPR, a small struct split across two registers, or a
struct split between registers and the stack (ARM, MIPS o32, RISC-V). The
per-piece entries `Scope::addMap` adds for a join inherit the same limit. The
join case matters. Without the limit, the whole-function piece entry links any
later write of one of the parameter's registers to a piece of the parameter. An
ARM call that reuses `r3` for the call target, or a big-endian PowerPC call that
loads the next argument into `r5`, then prints as `v._4_4_ = o->wide; ... (v,5)`.
That statement overwrites half of `v`, but the call still reads the original `v`.
A struct in `r2`, `r3` and the stack whose function loads the next call argument
into `r3` printed as `s.y = *k; ... take3(...,s.y)` the same way. The stack piece
of such a parameter is still read through its input, so `d.field_b` keeps the
parameter's name.

A standalone name or type assertion on a parameter must update both its scoped
Symbol and the prototype used on the next decompile. Chapter 00 describes the
replay of those edits by parameter slot and input storage. In particular, a
conditional write to the same register must still test the incoming parameter,
and the signature and body must agree on its edited name and type. The generic
Symbol replay collectors in `database.rs` exclude category-0 parameters, whose
prototype seed recreates their input-scoped entries. Seeding the same parameter
again as a locked local can separate it from its input HighVariable.

Parameter materialization queries storage at the function's entry usepoint.
A later usepoint-scoped register local at the same address is a separate Symbol
and retains its non-parameter category. Once the naming pass selects an entry
by storage and usepoint, it assigns or reads the name through that selected
Symbol; a second storage-only overlap query could bind the other register
lifetime. The printer likewise uses the linked Symbol's category (chapter 09).

The standalone assertion resolver identifies a printed local by its exact
storage width and native definition usepoint, while the parameter keeps
entry-minus-one. Independent locals may reuse a parameter's register at another
width or retain saved copies whose covers overlap. When one native definition
cannot distinguish the selected HighVariable, the resolver requires a unique
dynamic dataflow anchor instead of accepting an ambiguous storage mapping.

**Cover.** A variable can only absorb another if their live ranges do not
collide, and the live range is the
`decompiler/crates/kuna-decomp/src/p6_variables/cover.rs (Cover)`: per basic
block, one interval from a start point to a stop point in the block's op order
(sentinels for block-begin/block-end/function-input). Interval comparison
returns a three-level verdict — 0 no overlap, 1 boundary-touch only, 2 real
interval overlap (`cover.rs (CoverBlock::intersect)`); boundary touches are
*allowed* in a merge (one variable dying exactly where the other is defined is
the normal copy chain). A whole-cover test walks both block maps in order and
reports the strongest per-block verdict (`cover.rs (Cover::intersect)`,
`(Cover::intersect_list)` at level 2 for the candidate blocks).

A HighVariable with fewer than eight members merges their covers directly.
For larger groups the internal cover uses the scratch table when both the
number of block visits and the table size they require fit within four
times the number of runs. Otherwise it sweeps the runs in order of starting
block. Only whole blocks can span several indices. At each block the last
such member still covering it supersedes all earlier members. The sweep
applies the remaining entries in member order, including empty entries,
and emits the intervening whole blocks as runs.

Cover points cache numeric operation positions. When inserting an operation
exhausts an order gap and renumbers its block, the covers of that block's input
and output Varnodes, and their owning HighVariables, must be marked dirty.
The next merge comparison rebuilds those ranges using the new positions.
The renumbering walks the block once and marks each Varnode as it meets it,
skipping one already marked that has no HighVariable, since marking it again
changes nothing (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::bb_set_order_within)`). Heritage inserts one INDIRECT per guarded
range in front of every call, which renumbers a large block about once every
dozen insertions at each call; collecting the block's Varnodes into a set at
every renumbering spent 47 s of `tests/hang-repro/escaped_locals`' 95 s
(1,403 ranges at 700 calls) in renumbering; the function now takes 48 s.

A Cover is keyed by block index; its walk over the CFG resolves an index to its
block through a table built once per walk, the first block in list order with
that index (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(FuncdataCoverCtx::block_id_of_index)`), rather than by rescanning the block list
at every step, which made each Cover quadratic in the function's blocks.

Covers are most of what variable merging holds in memory: every Varnode and
every HighVariable keeps one, and the value of a long-lived variable covers
nearly every block, almost all of them whole. In serde-hkx 0.7.3's `hkxc.exe`,
`0x1406491d0`, 3,658 global entry values each cover up to 2,872 of the
function's 2,878 blocks, because heritage's return COPYs read each global at
every RETURN; with their HighVariables that is 21.6 million block entries, 97%
of them whole blocks. A Cover therefore stores its blocks as runs
(`cover.rs (Cover)`): a run of adjacent whole blocks is one entry, and any other
block is an entry of its own, so a value that is live across the function costs
a few entries rather than one per block. Each block packs its start and stop as
an order index and a one-byte kind (none, begin, end, input, op, MULTIEQUAL),
12 bytes, since those are the only facts the interval tests read. The walks that
add blocks in predecessor order (`cover.rs (Cover::rebuild)`,
`(Cover::add_ref_points_for)`) fill a per-thread table indexed by block and
store the touched blocks once, in order. A run answers every query as the
blocks it stands for would: the two-cover tests compare each overlapping
stretch once, and the per-block merge is computed for each stretch. The stored
blocks are the ones a map with one entry per block would hold, including the
empty block a merge creates for a block only the other Cover has; that
function's peak memory goes from 2.7 GB to 1.4 GB with identical output.

A MULTIEQUAL read contributes one predecessor for each matching input slot,
including repeated inputs, in slot order. `substrate/op.rs
(PcodeOp::visit_input_slots)` checks the two inline inputs and walks the
remaining slice once. `PcodeOp::get_slot` uses the same layout and stops at
the first match, returning the input count on a miss.

A Cover is built from *two* kinds of point and is only correct when both are
supplied. `cover.rs (Cover::add_def_point)` resets it to the single point where
the Varnode is written; `cover.rs (Cover::add_ref_point_for)` then extends it
back from each read through the predecessors until it meets that write
(`cover.rs (Cover::add_ref_recurse)`). A cover built from the def point alone is
a *point*, not a range, and every containment question asked of it answers "no" —
so any caller that means to ask "is anything written between these two program
points" must add the ref point. Two such ranges are built on the fly rather than
from a Varnode's own reads: the single-read cover
`funcdata.rs (Funcdata::build_single_read_cover)` that
`merge.rs (Merge::eliminate_intersect)` uses to decide whether one read crosses
an intervening write at the same address, and the dominance range
`funcdata.rs (Funcdata::build_copy_pair_range)` used by the redundant-COPY test
in the phalanx tail below.

For repeated single-read tests in a block with at least 16 definitions,
`merge.rs (DefinitionWindow)` records the greatest definition point in
each prefix and the least in each suffix. A contiguous cover can skip
prefixes ending before its start and suffixes beginning after its end.
The remaining candidates keep their location order and the usual boundary
checks. Wrapped covers use the full scan. Inserting a trim copy invalidates
the bounds because operation order numbers can change.

The reads a Cover walks are not only the Varnode's own: `cover.rs
(Cover::rebuild)` follows every read whose output is *implied* and keeps walking
that value's reads, transitively. An inlined expression is printed where its
outermost explicit consumer is printed, so an operand of an implied expression is
live all the way to that point, and its Cover must say so. This is why marking a
Varnode implied invalidates its operands' Covers rather than only its own (§ the
explicit/implied pass below), and why a Varnode `coverdirty` is forwarded to the
owning HighVariable — a member whose Cover went stale makes the whole variable's
cover stale, and `variable.rs (HighIntersectTest::update_high)` refuses to
recompute a variable it believes is clean.

That forward is owed on every path that dirties a member, including the one where
the Cover object is *replaced* rather than invalidated. Re-pointing an op's output
drops the old output's Cover entirely
(`funcdata_op.rs (Funcdata::op_unset_output)`), and the next
`funcdata.rs (Funcdata::set_varnode_properties)` allocates a fresh, empty one. A
Varnode that is already a member of a settled variable therefore re-enters that
variable carrying no live range at all, and unless the allocation dirties the
high, the empty range is what the intersection test reads: the member is treated
as live nowhere and an overlapping merge is accepted. This bites the trim COPYs
`merge.rs (Merge::merge_op)` inserts, whose outputs are re-pointed after they have
joined a high — the merged variable then holds two values that are live at the
same instant.

The forward also covers the ordinary data-flow edits. Setting or clearing a
Varnode's definition and adding or removing one of its reads go through the
`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (VarnodeBank)`, which
records the member's HighVariable; `funcdata.rs
(Funcdata::sync_cover_dirty_highs)` marks those variables dirty before every
intersection test (`merge.rs (MergeIntersect::update_high)`), the effect C++ gets
from `Varnode::setFlags` notifying the high directly. A piece of a VariableGroup
is tested with its *extended* Cover, the union of its own members and the members
of every piece it overlaps, so rebuilding a piece first rebuilds the stale member
Covers of those overlapping pieces too (`funcdata_merge.rs
(Funcdata::refresh_high_cover)`), as reading `Varnode::getCover` would upstream.
Without it a piece created late (a split byte copy, a field store) still held the
empty Cover it was allocated with. A copy of a 4-byte slot made to keep its old
value across byte writes into that slot was then merged back into the slot, and
the printed C read the slot after the bytes had replaced it. The opposite error
came from Covers left over from an edited function: a loop pointer kept a stale
range across its own increment and printed through a temporary
(`v1 = &p[1]; … p = v1;`).

`merge.rs (Merge::inflate_test)`, the arm of `ActionMarkImplied` that asks
whether an operand is overwritten while an expression waits to be printed at its
use, reads the Cover of every instance of the operand's variable and of every
piece overlapping it. It rebuilds each stale one first
(`MergeContext::vn_refresh_cover`), as `Varnode::getCover` does upstream. A piece written after
the merge settled still held its old range, so a wider write of a slot between
an expression over two halfwords of that slot and the expression's use went
unseen: the C printed `CONCAT22` of halfwords 3 and 1 after the write that
replaced halfword 1.

Overlapping pieces that hold the same bytes do not collide.
`funcdata.rs (Funcdata::varnode_partial_copy_shadow)` recognizes a piece copied out
of a whole and a whole assembled from its pieces. Its COPY-chain walk treats a
SUBPIECE that keeps every byte of its input as a COPY, and a piece and a whole
whose COPY chains start at the same Varnode are shadows of each other, so a call
result stored to a stack struct and also split into its fields, or a revisited
range rebuilt by `SUB88(CONCAT53(…),0)`, keeps one variable per slot.

The call/store crossing test snapshots operation identities, block indices and
order positions in `PcodeOpSet`. Those positions are valid only for the IR
revision at which they were collected. `MergeIntersect::intersection` checks
`MergeContext::affecting_ops_revision` before consulting cached pairwise results.
A changed revision clears both the saved operation set and the pairwise results;
the next crossing query collects the current positions. Unchanged revisions
reuse both caches. This matters even when a call's identity survives: a block
renumber can move its old cached position inside a range whose end is that very
call. Treating the stale position as an interior crossing can make an
address-forced INDIRECT merge fail and stop required merging before a later
loop PHI, leaving the emitted cursor without its live entering definition.
Refreshing the positions preserves the boundary exclusion and the actual PHI
dataflow. Calls genuinely inside the range still veto the merge.

**What makes two Varnodes mergeable.** The gate is a three-rung test ladder in
`decompiler/crates/kuna-decomp/src/p6_variables/merge.rs`, and the rung used
determines how aggressive the merge may be:

- `merge.rs (Merge::merge_test_basic)` — can this Varnode ever be part of a
  multi-member variable: it must carry a cover (not a constant or annotation),
  and not be implied, a proto-partial (CONCAT-tree piece), or the spacebase.
- `merge.rs (Merge::merge_test_required)` — the tests even a *forced* merge
  must pass: two type-locked highs need the identical type; two address-tied
  highs need the same tied address; an input never merges with a persistent
  (global) or into address-tied storage it doesn't own; proto-partials keep
  out of inputs/tied/persistent highs; two pieces of *separate* overlap groups
  only merge if one represents its whole group; and two highs mapped to
  different Symbols (or different offsets of the same Symbol) never merge —
  this last guard is what keeps a dynamic-hash temporary (§6.3) distinct from
  the storage it copies.
- `merge.rs (Merge::merge_test_adjacent)` — additionally: same data-type, no
  two name-locks, no illegal inputs (unless indirect-only), no speculative
  merging across separate overlap groups, and neither Symbol *isolated* — the
  console `isolate` command sets exactly this bit, the operator's HARD "do not
  fuse this variable" assertion.

  Upstream reads both the Symbol and the isolated bit off a *cached*
  `HighVariable::getSymbol()`; kuna's merged tree does not paint SymbolEntries
  onto Varnodes before the merge group runs, so it re-derives the binding with
  the same `findContainer` containment query `linkSymbol` uses
  (`funcdata_merge.rs (bank_symbol, bank_symbol_isolated)`). Re-deriving it is a
  scan of the high's members, and this ladder is the merge's inner loop, so both
  re-derivations answer from a cheaper fact first when one settles them: the
  Symbol lookup only ever accepts an address-tied member and a high's cached flag
  word is the OR of its members', so a clean `addrtied == false`
  (`variable.rs (kuna_addr_tied_if_clean)`) means no member can carry one; and
  the isolated test can only say yes about a scope that has had a Symbol
  isolated, which `ScopeLocal` records as it happens
  (`varmap.rs (ScopeLocal::has_isolated_symbols)`) because
  `set_symbol_isolated` is the only route the `ISOLATE` dispflag has into a
  function-local scope. Neither shortcut changes an answer.

  An isolation stated on one decompile has to hold in the next, which builds
  its Symbols again. A register local's isolated Symbol is seeded with its
  use point and keeps the flag. A stack local's Symbol is rebuilt by the frame
  layout, and a parameter's Symbol does not exist until after the merges have
  run, so neither can carry a flag to the merge. `kuna_isolated.rs (carried)`
  records the storage and width of each isolated Symbol that is a parameter or
  holds its storage for the whole function, the replay hands the set to the
  next decompile with the previous numbering (`kuna_stablenames.rs (carry)`),
  and `kuna_isolated.rs (holds)` answers the isolated test for a variable that
  holds the function input or the address-tied storage of one. The set is
  empty unless an `isolate` named such a local, and the test then costs one
  emptiness check. With `isolate a0`, a parameter whose register the function
  goes on to reuse (`a0 *= 3;`) keeps its value and the product gets its own
  local (`v2 = a0 * 3;`); `tests/stages/kuna-assert-format-isolate.xml` pins
  both, and that the isolation survives a later rename and decompile.
- `merge.rs (Merge::merge_test_speculative)` — additionally: nothing
  persistent, no inputs, nothing address-tied. Purely cosmetic merges never
  touch storage that has an ABI or memory identity.

Passing the ladder still only earns the *attempt*: the actual merge
(`merge.rs (Merge::merge)`) runs the cover-intersection test and refuses on
collision.

Adjacent merges and required joins within one storage range leave definitions
and uses intact. Each loop remembers its last successful result. When it grows
again and already has at least 16 members, only the incoming members need a
check for stale live ranges. The bank still merges both covers. A dirty result,
a stale incoming member or a variable piece takes the full refresh path
(`merge.rs (Merge::merge_in_run)`). Adjacent merges also reuse the input
check for that result. The merge preserves the order within each member
list, so the first input of the result already passed the check on one
side. Input flags stay fixed throughout this loop.

**The intersection test** (`merge.rs (MergeIntersect::intersection)`). Results
are cached per HighVariable pair (`variable.rs (HighIntersectTest)`). The
cache indexes each row directly by the first id and keeps the second ids
in sorted order. `kuna_intersectionrow.rs` stores the first two neighbors
inline and switches long rows to an ordered tree. Mark callbacks still visit
neighbors in id order. Both directions hold the same verdict. A cover-dirty high
purges its cached edges first
(`variable.rs (HighIntersectTest::purge_high)`), and a successful merge
*translates* the loser's cached tests onto the winner instead of discarding
them (`variable.rs (HighIntersectTest::move_intersect_tests)` — only
still-valid verdicts survive). The test itself has a refinement rung and a
secondary test:

- Blocks where the two covers overlap at level 2 are re-examined per instance
  pair, and an overlap is *forgiven* when the two Varnodes are copy shadows —
  provably the same value (`merge.rs (MergeIntersect::test_block_intersection)`,
  through `decompiler/crates/kuna-decomp/src/p6_variables/funcdata_merge.rs
  (MergeContext for Funcdata)` to `Varnode::copy_shadow`); overlap-group pieces
  are tested at their relative offsets with partial shadows. A partial shadow
  between two constants compares the smaller one with the larger one truncated
  by the relative byte offset; a constant wider than 8 bytes holds zero above
  bit 63, so a truncation of 8 or more bytes compares against 0
  (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
  (Funcdata::find_subpiece_shadow)`).
- If the covers are disjoint but exactly one high is address-tied, the
  *untied-call* test runs (`merge.rs
  (MergeIntersect::test_untied_call_intersection)`): a non-persistent tied
  local that has a possible pointer alias (no `nolocalalias`, §6.2) conflicts
  with an untied candidate whose cover crosses any call or guarded STORE — the
  callee could reach the stack home through the alias while the untied value
  is live in it. The crossing set is every CALL plus the still-guarded STOREs
  (`funcdata_merge.rs (MergeContext::populate_affecting_ops)`), built once and
  cached in the test cache's `cover.rs (PcodeOpSet)`. Upstream's walk
  (`cover.rs (Cover::intersect_op_set)`) steps through the cover's blocks and
  the set's blocks together but keeps the index of the block it just tested,
  so after every block the two share it skips the set's next block, and a
  call or STORE there is never tested. kuna keeps that walk and adds a second
  one that reads each block's index and tests
  the guarded STOREs (`cover.rs (Cover::walk_op_set)`): iproute2 `ip` -O2 builds two netlink
  requests on its frame, zeroing each with a `rep stos` loop before storing
  its fields, and once `stackstoreguard` guards the fields against the loop's
  STORE, the register holding one field's value was merged into the second
  request's variable across that request's zeroing loop, so the C printed the
  field store before the loop that clears it. The second walk tests every
  store-guard STORE also when heritage left the frame unguarded or the drive
  analyzed the function again without `stackstoreguard` (chapter 03): the
  STORE writes the slot either way. Gated on the guard, an unguarded function
  kept the skipping walk alone, so in the stckwzrd crackme (#2193) the
  register holding `ptrace(...) != -1 ? 0x5a : 0` was merged into `v43[1]`
  across the loop that writes all of `v43` through a moving pointer, the
  `ptrace` call's block hiding the loop's STOREs, and the C printed
  `v43[1] = 0x5a` above that loop instead of the byte store after it. In an
  unguarded function the second walk tests every call as well
  (`PcodeOpSetEntry::rewalk`): a register computed before a call that fills
  the array and stored into an element after it was merged into the element
  across that call, the C assigning the element above the call
  (`tests/stages/gh2193-postloop-stackstore.xml`, `h`), and a frame store's
  `COPY` that `RulePropagateCopy` keeps there (chapter 03) needs the same test. A guarded function
  keeps upstream's walk for calls: testing every skipped call there changes
  the variables of some forty more functions in a 38-binary corpus, and one of
  them (openssh `sshd` -O0 `0xd1ee1`) then prints a loop whose increment writes
  another variable.

**Forced merges** (`coreaction_cleanup.rs (ActionMergeRequired)` — all files
in this section under `decompiler/crates/kuna-decomp/src/p6_variables/` unless
pathed). Three passes run in fixed order, and *must* succeed — where the cover
forbids a forced merge, the machinery edits the data flow until it doesn't:

1. `merge.rs (Merge::merge_addr_tied)` — every maximal window of overlapping
   address-tied storage: Varnodes at the same (address, size) are force-merged
   into one high (`merge_range_must`), after `unify_address` /
   `eliminate_intersect` snip genuinely conflicting SSA versions apart.
   The snip (`merge.rs (Merge::snip_reads)`) reroutes the conflicting reads
   through a fresh COPY placed at the value's birth: at the start of the entry
   block for an input Varnode, otherwise directly after the defining op — with
   one carve-out: a value defined by an INDIRECT gets its COPY after the op
   *causing* the effect (the call or store iop-encoded in the INDIRECT's
   input 1; `decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
   (Funcdata::do_snip_reads_insert_point)`), never at the INDIRECT marker
   itself, which sits *before* that op in block order. Without the carve-out
   an out-parameter's post-call copy lands textually above the call that
   fills the slot (upstream `merge.cc:461` "snip must come after OP CAUSING
   EFFECT"; kuna GH-181, where `freecon` then frees the pre-call NULL).
   `Merge::trim_op_output` applies the same INDIRECT rule to its own
   insert-after point. For a call-written stack value whose affected reads
   are all dominated by one single-predecessor successor of the call block,
   the original stack-LOAD ledger must contain positive evidence tied to the
   call, with no overlapping lowered read anywhere in the call block and no removed or
   invalid original read blocks. Reloads after a later write do not feed
   these affected reads and do not prevent the repair. With that positive
   evidence, the trim COPY is placed at the successor's start, before its
   other accesses. It therefore does not
   run on paths through the other successor. Phi inputs are reads on their
   incoming edges. Calls, STOREs, CALLOTHERs and overlapping storage writes
   after the defining call prevent this delay. Missing positive call-bound
   provenance or stale original read blocks,
   pre-branch machine reads, and wrapping frame ranges also keep the existing
   placement. Other shapes retain the defining-op
   placement; the repair does not reschedule through further nested guards.
   `kuna_guardedreadtrim.rs` (always on) applies this scope-aware placement
   to ordinary and volatile locals. Ordinary scalar captures may
   produce equivalent C values, whereas an extra volatile read is observable.
   Windows spanning
   several addresses become
   VariableGroup pieces (`bank_group_with`). *(kuna divergence, documented at
   `merge.rs (Merge::merge_addr_tied)`)*: a forced merge that still intersects
   — a heavily-reused stack slot from compiler stack-coloring — is *skipped*,
   not fatal; upstream's `eliminateIntersect` never fails there, and aborting
   the whole loop would also skip the piece-grouping for every other slot,
   degrading member accesses (`x._4_4_`) into `SUB84/CONCAT44` soup.
2. `merge.rs (Merge::group_partials)` — each registered CONCAT-tree root
   groups its pieces into one VariableGroup so the tree renders as one
   structured value.
3. `merge.rs (Merge::merge_marker)` — every MULTIEQUAL and INDIRECT (except
   indirect-creations) force-merges its output with its inputs
   (`merge.rs (Merge::merge_op)`, INDIRECTs only input 0 via `merge_indirect`).
   When the required tests or the cover forbid a branch, that input is
   *trimmed*: a fresh COPY to a new unique Varnode is inserted just before the
   op (at the end of the corresponding predecessor block for a phi input —
   `merge.rs (Merge::trim_op_input)`), shrinking the input's cover to a point
   so the forced merge goes through. The op itself trims one branch at a time,
   re-testing after each, and as a last resort trims its own output; if the
   required tests *still* fail after all trims, the sweep errors out ("Unable
   to force merge of op"). *(kuna)* A phi input that is the entry stack pointer
   is always trimmed. The stack pointer has no variable of its own. Merging
   the two would print each assignment to the phi's variable as a write to
   the stack pointer's storage, `Register00000020` on x86-64
   (`tests/stages/kuna-reusedargument.xml`).
   *(kuna)* `kuna_tiedphitrim.rs` (§6.4) adds one trim
   upstream never makes: a loop head's direct read of an aliased location
   whose loop values are loaded from memory. *(kuna)* Where upstream lets that error abort the
   whole decompilation, `ActionMergeRequired` swallows it at the action
   boundary and keeps the partially merged state — the failure mode is a
   residual un-fused marker op, not a dead function.

*(kuna decompile-all watchdog)* Each merge pass is one action, and the action
loop probes a budgeted drive's deadline only between actions; on a function
with millions of Varnodes one merge pass runs for minutes (`ActionMergeRequired`
took 470 s of the 804 s serde-hkx's 174 KB deserializer at `0x1406491d0` needed,
and a budget that ran out inside it was overrun by as much). So every merge
step probes (`merge.rs (Merge::budget)`): each address-tied window, each
Varnode `unify_address` snips, each op of `merge_marker`, `merge_opcode` and
`merge_adjacent`, each pair `merge_linear` tests and each `Merge::merge`. Every
64th probe asks the drive's budget (`decompile_drive.rs (deadline_passed)`);
once one has seen it spent, that one names `variable merging` as the budget's
site and every later step of that `Merge` fails at once. The merge actions drop
the error like any other, the next action boundary stops the pipeline, and the
drive reports the budget. Without a budget no probe fails.

The inserted trim COPYs accumulate in the persistent `Merge::copy_trims`
(`funcdata_merge.rs (Funcdata::with_covermerge)` keeps one `Merge` per
function so they survive between actions). Later,
`coreaction_cleanup.rs (ActionDominantCopy)` runs
`merge.rs (Merge::process_copy_trims)`: a high that received two or more trim
COPYs (tracked by the `copy_in1`/`copy_in2` bits) gets them grouped by source
and replaced with a single COPY hoisted to the common dominator block
(`funcdata_merge.rs (MergeContext::build_dominant_copy)`) — one assignment
instead of one per predecessor.

For the interference test, Kuna rebuilds each member's live range on
the current graph, skipping copies of the common source and its shadows.
`cover.rs (Cover::from_rebuilt)` merges these ranges in batches of at
most 256 members, starting a new batch once the inputs reach 16,384
runs. Each partial union comes first in the next batch to preserve
the original merge order at every block.

*(kuna perf)* A merge pass edits ops but never blocks, so while one runs
every Cover walk shares a single block-index table built on first use
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (Funcdata::cover_blocks)`,
set and dropped by `funcdata_merge.rs (Funcdata::with_covermerge)`) instead of
each walk rebuilding it from the block list. The intersection tests read the
highs' and members' covers in place instead of copying them
(`merge.rs (MergeContext::high_get_cover)`), a high's flag word is recomputed
from each member's flags without building the member's whole view
(`variable.rs (HighContext::vn_flags)`), and merging two highs whose instance
lists do not interleave, which is every forced merge of the Varnodes at one
address, appends one list to the other instead of re-merging both
(`variable.rs (HighVariableBank::merge_inst_lists)`). None of this changes
which Varnodes merge.

*(kuna perf)* `merge_op`'s tests repeat themselves on a wide join. Upstream
tests each input's high against the high of every earlier input, and a
repeated high only repeats a test: the op is edited only by a trim, which ends
that input's tests, so `merge_op` tests the distinct earlier highs in
first-input order. The cover tests of one pass over the op's highs
(`merge.rs (Merge::merge_test)`) see no edit between them either. Each high is
listed once, and a repeat is not tested again: every pair would return the
answer its first test cached, and a high is one variable with itself already. While such a pass runs, a high with 64
or more instances is indexed by block
(`variable.rs (HighIntersectTest::begin_instance_blocks)`): each block lists
the instances whose Cover has that block, in instance order. A block test
reads an instance only through that Cover's entry for the block, so upstream's
scan over every instance for every block the two highs share selects the same
instances in the same order. A refreshed high drops its index with its cached
tests (`variable.rs (HighIntersectTest::purge_high)`), and the index ends with
the pass. The required tests' storage lookups over a high's members
(`funcdata_merge.rs (MergeContext::bank_symbol)` and `kuna_stackvalueorder`'s
stack-view test) skip a member at the same storage as the member looked up
before it, which can only repeat that member's miss.

(kuna) A register can hold the old value of a local over a call that may change the
local, because the callee leaves that register alone (GCC's `-fipa-ra`:
`mov 8(%rsp),%rcx; call mark; add %rcx,%rax`). The register's value and the
local's new one then both begin at the call, and the Cover test takes ranges
that only touch for apart. Where nothing reads the local again, it has no new
value to test. `merge.rs (Merge::outlives_its_slot)` trims the input of the
register's INDIRECT at every such call, so the old value is copied out ahead of
the call. A value that waits in the frame itself, such as an argument that is
already pushed, needs no copy.

When the first pass fails, `merge_op` trims one input at a time and re-runs the
whole pass after each trim, so a join whose conflict sits at its 115th input
re-tests every pair 115 times. A trim rewires that input to a fresh COPY. That
changes only the Cover of the trimmed input's Varnode and adds a high. A failed
pass records what refused it (`merge.rs (MergeConflict)`): a high without a
Cover, or a Cover intersection with a high listed earlier. The Cover test
reads its two highs and the highs of the overlap-group pieces that intersect
theirs. If none of those is the trimmed input's high, the next pass would meet
the same refusal or fail before it. That pass is skipped, and the trims go on
as upstream makes them. A refusal from `kuna_tiedphitrim` is never carried
over. On CPython 3.11's `_PyEval_EvalFrameDefault`, a stack slot's
HighVariable grows past 19,000 instances while `merge_marker` merges the
slot's joins of about 187 inputs. A trim that renumbers a block's ops clears
the cached tests, so a re-test pass could scan those instances again for every
input; single joins took 3 to 30 s. None of this changes a test's answer.

A merge takes ownership of the second high's instance list and cover after
checking merge classes (`variable.rs (HighVariableBank::merge_internal)`).
Funcdata holds the consumed list until the read view closes. It then applies
the new high and merge-class offset in one visit per moved Varnode. Grouped
merges retain one list per completed pair, in order, even when a later pair
fails. Such moves have a zero offset. Choosing the type
representative reads the type, size and lock bits directly, without looking
up the defining instruction time or address space. Location ties still
favor the first list, and site locks still undergo the foreign-member check.

During adjacent merges the members keep their types and locks. Once a
union reaches 32 members, `variable.rs (AdjacentMembers)` checks that all
have the same unlocked type by identity and that the type needs no
stripping. A later union can reuse that type and combine the two member
flag words, preserving the high’s own mark. Mixed types, locks and pending
member cover updates retain the full representative search. The pass
drops this information on either success or error.

When a high of up to eight members absorbs at least 64 during this pass,
the members can share their high id and a common merge-class shift
(`varnode.rs (SharedHigh)`). Each stores its own class relative to the shift
when it joined. If the next merge moves this whole set, one update advances
all its back-pointers. Sharing excludes pieces and class counts above 32,767.
A direct assignment detaches a member, and cloning a Varnode takes a snapshot.

**Copy and speculative merges.** After the forced merges and explicit/implied
marking (below), three passes fuse variables to reduce clutter:

- `coreaction_cleanup.rs (ActionMergeCopy)` → `merge.rs (Merge::merge_opcode)`
  over COPY: a COPY's output and input merge whenever the required rung and
  the cover allow — still a non-speculative merge (only the required tests
  gate it), and the assignment then disappears (marked internal below).
- `coreaction_cleanup.rs (ActionMergeAdjacent)` →
  `merge.rs (Merge::merge_adjacent)`: for every non-call op, the output merges
  *speculatively* with any same-size input whose *local* op type matches
  (adjacent rung); a speculative merge lands in its own merge class on the
  HighVariable, keeping it separable from the forced core. Check the current
  membership of each input first. If it already belongs to the output high,
  there is no merge to test and no new merge class to create.
- `coreaction_cleanup.rs (ActionMergeType)` →
  `merge.rs (Merge::merge_by_datatype)` over the whole loc-ordered Varnode
  set: highs of the identical data-type are grouped and fed to
  `merge.rs (Merge::merge_linear)` — sorted by earliest cover
  (`merge.rs (compare_high_by_block)`), then each candidate merges into the
  first already-accepted variable it passes the speculative rung and the
  cover test with; failures just keep it separate. This is the pass that
  turns dozens of same-typed temporaries into a handful of reused `vN`s.
  The pass groups by type handle identity, retaining first-seen group and
  member order. Larger heterogeneous sets use an ordered index. Each group
  still computes its storage relationships after earlier merges have run.
  A persistent, input or address-tied high fails the speculative rung
  whatever it is paired with, and a merge never gives a high one of those
  properties, so `merge_linear` neither tests such a high nor keeps it among
  the accepted ones (`merge.rs (Merge::never_speculative)`). Upstream tests it
  against every accepted variable and every later candidate against it; the
  merges are the same, but a group of thousands of same-typed globals made
  that quadratic: APoseFix.dll's 205 KB `0x1806c5440` and `0x1806f78a0` each
  carry one group of 11,085 same-typed highs, 11,040 of them read-only
  globals and 35 address-tied, and the pass made 61.4 million pair tests in
  25 s for 6 merges.

  The grouping knows only the type and the covers, so it cannot tell a source
  variable reused for two live ranges (one `int i` counting two loops) from
  separate variables that happen to share a type (two block-scoped loop
  counters, a counter and a later sum, two call results): it joins both, and
  the second kind prints as one `vN` holding unrelated values, often as
  `v1 = f(a0, v1);` where the call's argument and its result were different
  variables. Option `typemerge` decides which of the same-type joins run
  (`merge.rs (Merge::merge_by_datatype_as)`). ON is upstream. OFF skips them
  all: each value the required, copy and adjacency merges left alone keeps
  its own `vN`, the partition Hex-Rays prints (it gives each
  disjoint value web its own lvar); the prior-name groups of
  `kuna_stablenames.rs (variable_groups)` still join. EVIDENT, the default,
  splits each same-type group into the sets of values the binary itself
  shows are one variable (`kuna_typemerge.rs (evident_groups)`), and hands
  each such set to `merge_linear` as its own group:

  - In a function `kuna_unoptimized.rs (is_unoptimized)` finds unoptimized,
    values that occupy one stack frame slot of one size, counting the slot a
    value was copied out of before simplification removed the copy
    (`Funcdata::kuna_storage_sources`). At -O0 a source local is one frame
    slot, so a slot split into several locals, as OFF prints it, is one source
    variable shown as several. In optimized code a frame slot is a spill slot
    the register allocator gives to any value, as it gives a register, and
    joining by slot there joins values the source keeps apart: applied to
    every function, the rule loses 160 matched source variables on the corpus
    for 40 gained, so it stays with unoptimized functions.
  - Anywhere, values each loaded through the same address expression,
    compared as printed (constants, the variables read and the implied
    operations between them, six levels deep, no calls), and values each
    copied out of the same global. A reload of one field, one `argv[i]` or one
    global is one value read again; OFF gives every reload its own local
    (`stream = stdout; ... stream_2 = stdout;`).

  What no rule decides is a value that lives only in registers: one register
  holds several source variables and one variable moves between registers,
  and the binary does not say which. A function that reuses one `int i` for
  two loops, or one `r` for two call results, gets two locals under OFF and
  EVIDENT, so no value is right everywhere. The default is EVIDENT: its
  mistakes print one variable as two locals, where ON's print one local
  holding unrelated values, and on the corpus it gives three times as many
  source variables a right-typed match as it takes one from (below).

  EVIDENT is not ON with some joins removed. `merge_linear` is greedy, so the
  joins it makes depend on the set it is given: over the smaller sets EVIDENT
  hands it, it can join two values that ON keeps apart because ON had already
  joined one of them to a third value. In cronie `crond` -O2 `0x5900` the two
  loads of `ptr[1]` print as one `v4` under EVIDENT and as two locals under
  ON; 186 of 13,541 functions in 27 sampled binaries have such a join. None of
  the three values prints anything false: under every value a join still
  needs live ranges that do not intersect.

  On the decbench corpus (87,514 functions, x86-64 and ARM, O0 and O2), each
  against ON: OFF changes 22,952 bodies; 6,838 source variables gain a match
  with the right type and 2,254 lose one, 1,926 left unmatched and 328 matched
  to a local of another type while a right-typed piece of the split value
  prints beside it; casts fall by 1,971, printed lines rise by 4.3% and
  declarations by 128,023 (245 functions gain 50 or more), and same-typed
  locals sharing one frame slot rise by 1,080 at O0. EVIDENT changes 21,152
  bodies; 6,741 gain and 2,149 lose (1,838 unmatched, 311 wrong-typed);
  casts fall by 1,800, lines rise by 3.5% and declarations by 102,447 (162
  functions gain 50 or more, 9 of them at O0: large optimized parsers, state
  machines and unrolled rounds whose temporaries live in registers), and
  same-typed locals sharing a frame slot rise by 24 at O0.

  Both values also move signatures. `decompile-all` hands each function's
  recovered prototype to its callers (`callrettype`, `protoorder`), so one
  function's merges reach its callers' text: OFF changes 34 signatures (13
  return types), EVIDENT 19 (9). Most read better
  (`make_array_variable_value` returns `char *`). Three ARM u-boot functions
  (`ubifs_tnc_remove`, `ubifs_tnc_add`, `autoresize`) instead return a pointer
  where the source returns `int`: their callees' returns are recovered as
  pointers under every value, and only a later redo round under ON happens to
  re-type the callers.

**Explicit vs implied** — which values get a named token at all. Between the
required and speculative groups, `coreaction_cleanup.rs (ActionMarkExplicit)`
decides per Varnode via `coreaction_cleanup.rs (base_explicit)`: explicit
(gets its own statement/declaration) if it is an input or marker/call output
(but see `foldcallret`, §6.4), belongs to a multi-instance high, is
address-tied or mapped or a proto-partial, has no or too many readers —
more than `max_implied_ref` descendants, which ships at 2
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)`; a PTRSUB off the spacebase lifts the cap to
1000000 so stack addresses always fold). A value that Carmel reads from DATA through a
pointer has no expression to repeat either (`reads_data`): the address can be one of a port,
so what is read once prints one read. A multi-reader implied candidate is
then re-examined for *term duplication*
(`coreaction_cleanup.rs (process_multiplier)`, `(multiple_interaction)`):
inlining it would print its whole expression at every use, so if the
duplicated terminal count exceeds `max_term_duplication`, which also ships at 2
(same anchor), or two marked candidates interact through a bool/extension/PTRADD
op, it is forced explicit.

Both bounds are settable per run rather than compiled in
(`kuna_impliedrefs.rs (OptionImpliedRefs)`, `(OptionTermDup)`): `option
impliedrefs <n>` writes the descendant bound and `option termdup <n>` the
terminal-term bound, each taking a decimal count from 0 to 1000000 (the value
`base_explicit` already uses as its never-explicit sentinel). The two are
independent halves of one decision — `impliedrefs` bounds how many places an
expression is copied to, `termdup` how large the copied expression may be — and
the shipped 2/2 is the value upstream's own comments call "best, in specific
cases a higher number might be good" and "2 and 3 (4) are reasonable", so the
defaults are byte-identical to the compiled-in behaviour. Raising either trades
declarations for expression size: on coreutils `fmt` -O2 (`decompile-all`, 151
functions) the emitted C declares 369 locals at 2, 366 at 3 and 363 at 4, and
384 at 1 and 630 at 0 in the other direction, where nothing stays implied.
`max_implied_ref` is a program-wide tunable rather than a private constant of
this pass: `funcdata_block.rs (Funcdata::bb_is_complex)` — upstream
`BlockBasic::isComplex`, the OR-clause absorb test of `blockaction.rs
(CollapseStructure::rule_block_or)` — and `kuna_condfold.rs` read the same field
to bound how many printed statements a condition block may carry, so
`impliedrefs` loosens those two structure tests along with the marking.

`coreaction_cleanup.rs (ActionMarkImplied)` then walks each
remaining Varnode's expression tree depth-first and marks it implied unless
inlining would be *semantically* unsafe
(`coreaction_cleanup.rs (check_implied_cover)`): a LOAD whose cover crosses a
STORE into the same space that may touch the loaded bytes
(`coreaction_cleanup.rs (is_possible_alias)`, recursion depth 2), at
`indexaliasguard global` (the default) a LOAD whose cover crosses a store to a
global in the space it reads
(`kuna_indexaliasguard.rs (load_crosses_global_store)`), a
LOAD or call output whose cover crosses any call, or a defining input whose
high would collide after inflating its cover to the candidate's
(`merge.rs (Merge::inflate_test)`, copy shadows again forgiven). The failure
mode of a wrong "implied" is a value printed at a program point where it no
longer holds — which is why every unsafe case resolves to explicit.

A volatile write is no STORE op, but stores just the same. A LOAD from its space
whose value is used behind it keeps a statement of its own ahead of it
(`coreaction_cleanup.rs (writes_loaded_space)`). A write in another space does not
hold it back.

A ZPULL or SPULL whose input is a non-printing LOAD prints that memory read
as a named bitfield access, and so does one that names its field through the
LOAD's pointer while the LOAD is printed for another reader of the whole word
(`bitfield/pull.rs (printed_load)`). Folding the pull must therefore use its
value's cover and the LOAD's address,
space and full read width for the same store/call checks. Frame and global
write guards, including the merge guard that keeps a saved read apart from
a later global write, recognize this form too. `old = p->wide; p->wide = v;
return old + 1` retains the saved value instead of re-reading the field after
the assignment; non-byte-aligned fields follow the same rule.

Upstream tests every STORE of the function against each LOAD it classifies.
The search for a foldable call walks inputs in order and records visited
values. Large expressions use a hash set. Within one marking pass, an
increasing single-reader chain in one block can reuse its already verified
endpoint. Dirty or unverified descendants, joins and backward reads fall
back to the full cover walk.

Marking changes no op, so the walk lists the function's live STOREs by
block and point once (`coreaction_cleanup.rs (StoreBlocks)`). An ordinary
interval in one block narrows the candidates to its inclusive bounds.
Wrapped and special intervals retain the block scan. The exact cover and
alias checks still decide whether any STORE crosses the LOAD. A separate
per-pass index collects potential global writes in large blocks on first
use, including merged global instances. Each load still checks its own
address space, byte range and lifetime. On APoseFix.dll's 205 KB `0x1806f78a0` the pass
goes from 6.1 s to 0.8 s.

Enabled system-call user ops follow the same memory fence as ordinary calls.
`kuna_syscallregs.rs (memory_calls)` lists only the recognized, uninjected
family user ops under chapter 02's `syscallregs` image policy; these have no
call-spec record, so the ordinary call-site iteration cannot see them. A
pointer LOAD or call result whose cover crosses one stays explicit. Thus
`v = *p; svc; return v * 5 + *p` saves the first read before the system call,
and two system calls cannot collapse their intervening read into the second
one. Unrelated CALLOTHER operations retain their existing behavior. The
`syscall_error()` flag chapter 02 places after a MIPS or PowerPC system call
(`kuna_syscallregs.rs (is_error_flag)`) is fenced the same way as a call
output: crossing a call or another system call keeps it explicit, so the flag of
the first of two system calls prints right after it, never as a
`syscall_error()` after the second.

Recognized x86-64 system calls use the same fence through
`kuna_x64syscall.rs (memory_calls)`. The successful ABI rewrite marks each op,
so it remains recognizable after an unused RAX result is removed. Under the
existing `x64syscall on` or `abi` mode and chapter 02's proven ordinary SysV
target, model and stack domain, a pointer LOAD or call result whose cover
crosses an admitted marked syscall stays explicit. Saved pointer expressions and
a read between two system calls therefore keep their original evaluation
point. Windows/MSABI targets or models, `off`, unrewritten calls, and unrelated
CALLOTHER operations keep their previous behavior; chapter 02 owns the
recognition and writable-memory model. Both the saved-load fence and call-result
span check use this admission, rather than the rewrite mark alone.

These recognized system calls enter the ordinary call-output classification
through their CALLOTHER call flags, but have no ordinary call-spec memory records.
`print_point_is_order_safe` checks the full implied-expression span for these
system calls, including intervening LOADs and reads of memory versions their
INDIRECT guards define. The final consumer is included for an indirect memory
read, even when it also consumes the call result. For example, after reads of
four and two bytes into the same buffer, `a * 17 + b + *p` must save both
returned lengths before reading the final buffer. Folding the second read into
that return allows C to read the buffer too early. Direct wrappers with no
intervening memory access may still return the system-call expression. Ordinary
calls retain their existing folding rules; the system-call mode and image
policies determine which CALLOTHER operations receive these checks.

A store to a global is neither a STORE nor a call: it is a `COPY` (or an
arithmetic op) whose output is the global's own varnode, so the STORE arm never
sees it, and `x = *p; gi = b; return x;` printed `gi = a1; return *a0;`, which
returns `b` when `p` points at `gi`. At `option indexaliasguard global` (the
default; chapter [03](03-ssa-and-simplification.md) §3.1)
`kuna_indexaliasguard.rs (load_crosses_global_store)` adds that arm: a LOAD
stays explicit when the interior of its cover holds a live, non-marker op that
writes a global in the space the LOAD reads, other than heritage's return copy,
a `COPY` of the same storage, or a `COPY` of the global into a temporary of its
own HighVariable (a `MULTIEQUAL` input's copy, which reads the global). An op writes a global when
its output is a persistent varnode, or when its output's HighVariable holds one:
a store on a branch or in a loop reaches the global through a `MULTIEQUAL`, so
the op that makes it defines a temporary that the required merges join with the
global, and `x = *p; if (c) gi = b; return x + c;` printed
`if (a2) gi = a1; return *a0 + a2;`.
When the LOAD's address is a constant, only a global whose bytes overlap the
loaded ones counts. Only the ops inside the cover are visited. The arm matters
more at that level than before it: the STORE guard leaves each store to a global
where the binary makes it, ahead of loads that used to print before the store
only because the store had drifted to the next call, and the LOAD guard keeps a
store whose LOAD input Merge used to join with the global and print at the
load: `x = *p; gj = 0; gi = x;` printed `gi = *a0; gj = 0;`, and with the store
kept and the load implied it would print `gj = 0; gi = *a0;`. At `load` and
`off` the arm does not run.

A LOAD whose value is live across a write of another global also stays out of
a guarded global's HighVariable: `kuna_loadorder.rs (keeps_apart)`, which counts
only a write of a global whose range chapter 03's STORE guard covered
(`kuna_loadorder.rs (crosses_global_write)`, `Heritage::global_store_guarded`),
refuses the
copy merge and the adjacent merge between such a global and a high holding such
a LOAD.
Joined, the LOAD printed as a write of the global where the binary loads it,
ahead of the other global's store, and the binary's own store as an update of
that write:
`dat_e10 = a0[3]; dat_e1c = a0[0xf]; dat_e10 = dat_e10 * 0.017453292;` where
the binary loads `a0[3]` into a register and stores `dat_e10` once, after
`dat_e1c`; kept apart it prints `v1 = a0[3]; dat_e1c = a0[0xf];
dat_e10 = v1 * 0.017453292f;`.

A computed value stored to a guarded global keeps a separate HighVariable
when joining them would move its write ahead of an observation or onto another
path (`kuna_globalorder.rs (keeps_apart)`, `(copy_moves_write)`). At the existing
`indexaliasguard global` default, the copy and adjacent merges inspect the
value's copies into that global. Following at most 64 same-size temporary
COPYs locates an ordinary computation. LOAD, call, user-operation, marker and
plain COPY roots keep their existing handling; a marker is the global state
carried through control flow, not an independently computed value whose
definition can stand in for a write. A store in a different basic block is kept at
its own point, so a value computed before a switch is not written to the global
before the switch when the binary writes it only in selected cases.
Within one block, a call or user operation, another persistent write, or a
LOAD or STORE in the global's space is a barrier. A constant pointer proves a
memory access disjoint only in a byte-addressed space and with non-overlapping,
non-overflowing byte ranges (`kuna_globalorder.rs (write_moves)`). Unknown
pointers remain possible aliases. Chapter 03 preserves the copies that would
otherwise disappear into a forced marker merge before this phase.

For a value that a LOAD, a call or a plain COPY defines, only an operation that may
access the global counts, and it counts in every block between the definition and the
store (`kuna_globalorder.rs (passes_access)`). `v1 = *a0; x = a2; y = v2;` with `v2`
the old `x` used to print `y = x; v1 = *a0; x = a2;`, which loads the new `y` when
`a0` points there.

For `t = gi * 2 + b; x = *p; gi = t; return x + t * 100;`, joining the
computation into the global used to print `gi = a1 + gi * 2; v1 = *a0;`
(issue #871). With `gi = 4`, `p = &gi` and `b = 1`, that returns 909 where the
binary returns 904; kept apart, the load precedes `gi = t`. A first store the
binary makes before the LOAD stays before it, and its later store stays later.
When an earlier value of the global is still read after the store, the existing
`kuna_globalstorekeep.rs (old_value_read_after)` handling is retained, so a
newly explicit old value is not copied out above a pointer store the binary
reads after. Values that are global loads remain under `kuna_loadorder` and the global LOAD
guard's existing rules: `t = a[3]; gi = t; if (c) t = *p * 3; gi = t - 7;`
still prints `gi = a1[3]; if (a2) gi = *a0 * 3; gi -= 7;`. At `off`, `load`
and `full`, the earlier option-specific merge behavior is retained; `full`
uses upstream STORE guards rather than the bounded guarded-global machinery.
The native roundtrip and hardware-watchpoint tests in `globalorder_cli.rs`
check values, final memory, and the actual sequence of volatile accesses.

A value also stays out of an address-tied frame slot that a read through a
computed frame address may still see. A Cover ends at the slot's last direct
read, so once nothing names the slot again the adjacent merge lets the output
of `t = slot & x` take the slot's variable, and the copy merge joins `t` with
the slot of a later `slot = t`; either way the slot prints as written where
`t` is computed. A LOAD through a computed frame address reads the
slot's memory and not its Varnode: chapter 03's LOAD guard keeps the value it
may read alive, but no Cover reaches the LOAD. `kuna_slotloadorder.rs
(keeps_apart)` refuses the copy merge and the adjacent merge between such a
slot and a HighVariable that is not address-tied when `(load_sees_write)`
finds, on some path forward from a write of the value, a guarded LOAD whose
range holds one of the slot's bytes before any write of the slot. A write is a
live operation, not a marker, whose output is an instance; a COPY of the slot
into the value writes what the slot already holds and is not one. A guard on
dynamically allocated stack does not count. Each check groups the guarded
loads and slot writes by block in basic-block order. It starts strictly after
each value definition and considers all events on re-entry, including a load
at the head of a loop. The walk enters a block once and
keeps the two apart when it has entered 1024; a function with no LOAD guard is
not walked. For `st[3] = st[0] & st[1]; x = *(long *)((char *)&st[0] + i * 8);`
in a devirtualized function, joined, the C printed `v2[1] &= v2[0];
v2[3] = v2[1]; v1 = v2[v3];`, and the read took the AND for `i = 1`; kept
apart it prints `v2 = v3[1] & v3[0]; v3[3] = v2; v1 = v3[v4];`.

A call that has the slot's address may write it, and once nothing reads the slot behind the call no
Varnode shows that. `o = x; inc(&x); return o;` printed as `inc(&x); return x;`. Two places now ask
`kuna_slotloadorder.rs (is_shared)`, whether other code can reach the slot. `Merge::eliminateIntersect`
cuts a read of the slot off with a COPY ahead of the call (`(reads_across_call)`), unless the callee's
body shows that it leaves those bytes alone (`kuna_calleememory.rs (preserves)`), and
`ActionMarkImplied` keeps an expression that reads the slot ahead of a later call or memory operation,
as it does a LOAD (`(reads_shared_slot)`). A stack parameter has no Symbol before the pipeline ends, so
nothing marks it as private: `varmap.rs (ScopeLocal::keeps_parameter)` finds it private while the
function hands out no address at or below it.
There is no COPY where a STORE through an index that no Varnode shows may have filled the slot since its
value started (`kuna_stackstoreguard.rs (unseen_store_inside)`), since the COPY goes there. A COPY of a
union whose reads all take one member has the member's type (`Funcdata::union_member_read`), so that
`v1 = v3.u.stream; v1->lpVtbl->Release(v1);` is C.

Such a call also reads the slot. `get(&s); x = s; do x = step(x); while (x < 100); use(&s);` printed
`s = step(s)`, and `use` read the loop's value. `(call_sees_write)`, asked with the test of the crossed
calls and so also before a forced merge, keeps a value apart when a call follows one of its writes
before the slot is written. A COPY of the slot is no such write. A store right after the definition
ends the path, and so does a live MULTIEQUAL or INDIRECT of the slot, whose input's Cover shows the old
value. When the value is an input of a forced merge, the merge trims that input. A value that
holds a COPY of the slot over a call that may write the slot stays apart as well (`(holds_over_call)`):
`o = y; if (a) inc(&y); y = o; see(&y);` lost the store, since the walk of the crossed calls skips the
block of `inc` (`Cover::intersect_op_set`, above) and nothing else reads what `inc` left. A LOAD through one
of several frame addresses, whose guard has its range, counts as such a call for the bytes of that range:
`s = *p; t = *q; x = s; y = t;`, with `p` and `q` each at `x` or `y`, printed `x = *p; y = *q;`, and the
second LOAD read the new `x`.

A LOAD through an index or a chosen address printed behind a write of a slot as well, though the program
made it before: `t = v[i]; v[2] = 9; v[j] = t;` came out as `v[2] = 9; v[j] = v[i];`, which reads the 9
for `i == 2`. The test of an implied LOAD looks for STOREs between it and its use, and the write of a
slot is a COPY. `(crosses_slot_write)` looks for the writes of each slot in the bytes that the LOAD may
read: those of its known addresses, or else the whole local that it indexes. With one in between, the
value gets a statement of its own.

The value that a slot held before a guarded STORE stays ahead of that STORE in the
same way. Once nothing reads the slot after the STORE, the guard's INDIRECT is gone,
and no Cover shows that a read which the program made first prints behind it
(`a = *(float *)&h[4]; h[i & 15] = c; return a + *(float *)&h[8];`).
`kuna_stackstoreguard.rs (store_inside)` asks whether a guarded STORE that may write
the slot lies inside a Cover, and three places ask it. It passes over a STORE at which
heritage gave the slot no INDIRECT (`LoadGuard::slots`), as at one it found only after it had
renamed the slot: the value behind that STORE may be the one it wrote. `Merge::eliminateIntersect`
cuts such a read off with a COPY ahead of the STORE
(`kuna_slotloadorder.rs (reads_across_store)`). The COPY goes where the slot's value starts,
so there is none where a STORE that has no INDIRECT may have filled the slot since
(`kuna_stackstoreguard.rs (unseen_store_inside)`). And `(rereads_slot)` keeps the value a
statement of its own instead of a part of the later expression, and `(keeps_apart)`
keeps a value that is still read after the STORE out of the slot's variable
(`outlives_store`).

The alias test compares the two accesses, not only the two pointers. It proves
a STORE harmless only when both pointers derive from one base through matching
op shapes (a constant step, or the same op on each side down to a common
operand) and the constant distance that leaves between them keeps the store's
bytes, as wide as its value, clear of the load's, as wide as its output. A
distance found between two `PTRADD` indices is scaled by the element size
before it meets the widths, a negation reverses its direction, and a pointer
XORed with a constant is taken to be at least the constant's lowest set bit
away in either direction. Upstream `isPossibleAlias` compares the pointer
values alone, so one base plus two different constants counted as two objects
whatever the widths: a byte store at `p+8` let a 4-byte load at `p+7` print
after it, reading the new byte. kuna corrects that without an option; a store
on an adjacent byte or element still lets the load fold past it
(`tests/stages/kuna-aliasoverlap.xml`). The other place a read used to move past
a store is the per-field split of a typed LOAD, guarded in chapter
[03](03-ssa-and-simplification.md) (§3.3).

Each accepted marking goes through `merge.rs (Merge::mark_implied)`, which sets
the flag *and* dirties the Cover of every operand of the defining op. That
second half is load-bearing, not bookkeeping: it is what makes the transitive
walk of §6.1 re-run, stretching each operand's live range forward to wherever the
inlined expression will actually be printed. The pass is deliberately scheduled
ahead of the speculative merges for exactly this reason — the copy, adjacent and
datatype merges all decide by cover intersection, and they must see the ranges
that inlining created. Skipping the invalidation leaves two values that are both
live at the printed expression looking disjoint, they merge into one variable,
and the emitted C reads the later value where the binary reads the earlier one.

**Phalanx tail.** `coreaction_cleanup.rs (ActionCopyMarker)` →
`merge.rs (Merge::mark_internal_copies)`: COPYs whose input and output landed
in the same high are marked non-printing, as are PIECE/SUBPIECE ops that
merely reassemble or extract pieces of one VariableGroup at their proper
offsets (their operands forced explicit so the group renders through member
notation); a fully-shadowed COPY output with no readers is silenced too, and
highs with multiple surviving COPY-ins get the redundancy resolved
(`process_high_redundant_copy`). "Redundant" there means strictly dominated and
*unshadowed*: `merge.rs (Merge::check_copy_pair)` accepts a later COPY only when
its block is dominated by an earlier COPY from the same source Varnode **and**
nothing writes the shared HighVariable between the two — the dominance range
`funcdata.rs (Funcdata::build_copy_pair_range)` spans the dominant COPY's write
through to the later COPY's read of that source, and any member write landing
inside it vetoes. Getting that range wrong is directly a wrong-value bug: a
`-O0` epilogue reached by several `return param;` paths puts several COPYs of one
parameter in one variable, and if the reload that follows a call clobbering the
same storage is called redundant and silenced, the emitted C returns the call's
result on a path where the binary returns the parameter.

Upstream looks only at the HighVariable's own instances. A variable that is a
piece of a larger symbol shares its storage with the pieces laid over it, and a
write of one of those changes it as well: a two-byte slot copied to, its two
bytes then written one at a time, and the slot copied to again from the same
source had the second COPY, which restores the slot, silenced. The writes of
every variable whose piece intersects the high's piece count as intervening
(`kuna_overlapwrites.rs (overlapping_writes)`), except those of ops already
marked non-printing: a PIECE or SUBPIECE view of storage its inputs occupy
writes nothing.

The copy marker also runs
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_undefinedcopy.rs` for trim
copies whose source is an INDIRECT creation explicitly marked as killed by a
call, rather than a possible return value. Predicated loads can leave such a
source on an unused phi edge: `if (valid) p = load(); if (valid && pending) use(p)`
does not read the old register when `valid` is false. Materializing the phi edge
as an unconditional `p = undefined_register` introduces a C read that the
instructions never perform.

A bounded CFG walk starts at the creation, propagates its value through COPY,
CAST, selected MULTIEQUAL inputs and non-creating INDIRECT operations, and
tracks zero/nonzero facts for copies, extensions, zero comparisons and boolean
operators, using the [p-code boolean domain](https://ghidra.re/ghidra_docs/languages/html/pcoderef.html)
of 0 and 1 for boolean operations. Each phi selects its incoming edge from the
state before the block's phis; branch flips are respected, and definitions replace earlier facts on loop
iterations. At block entry, facts for dominated definitions that must execute
again are discarded, except for the selected phi inputs carrying the preceding
iteration. This closes loops without retaining unrelated dead branch facts.
A reachable non-transfer use rejects suppression, as does any
address-tied or persistent destination. Only when no such use is reachable is
the temporary COPY marked non-printing. The SSA graph, guarded definitions,
memory operations and genuine undefined paths remain intact. Unsupported
control flow, 1,024 distinct states or exhaustion of a shared 16,384-step budget
retain the original copies; the creations are walked in the order their Varnodes
were created, so which of them the budget reaches does not depend on the arena
slots the Varnodes happened to reuse. The authored conditional-register regression checks
unchanged C at O0/O2 with uninitialized diagnostics, 32-bit runtime model checks,
and controls whose undefined values really reach their returns.

The pairs of one group are tested together (`funcdata_merge.rs
(MergeContext::redundant_copies)`): the high's other writes are listed by block
once, the answers of each earlier COPY's dominator walks longer than eight
blocks are kept across the later ones, and each range is walked by `cover.rs
(Cover::add_ref_point_until)`, which stops at the first block holding one of
those writes (`funcdata.rs (Funcdata::copy_pair_crossed)`). A Cover block only
grows while the walk runs, so a write met part way is inside the finished
range, and a walk that meets none has seen every block as it ends: the verdict
is the full range's, and debug builds check it against `check_copy_pair`.
Building each range in full made a function that stores one value to a global
from many places pay the range's length for each of the quadratically many pairs
(issue #818).

Naming (`coreaction_cleanup.rs (ActionNameVars)`) and casts (`ActionSetCasts`) close the phalanx but are
policy of chapter [09](09-emission.md). One scheduled body is still inert in
the live tree: `coreaction_cleanup.rs (ActionMergeMultiEntry)` is wired to the
real engine (`merge.rs (Merge::merge_multi_entry)`) but its multi-entry-symbol
source (`funcdata_merge.rs (MergeContext::multi_entry_symbols)`) returns empty
pending the symbol-scope layer.

**Inputs that are only ever read indirectly** (`kuna_indirectonly.rs
(mark_indirect_only)`, run by `coreaction_cleanup.rs (ActionMarkIndirectOnly)`
one slot ahead of `ActionMergeAdjacent`, option `indirectonly`, default off).
Two of the tests above ask whether a variable's input member is an *illegal*
input — an input Varnode that `ActionDirectWrite` never reached, so no formal
parameter can be responsible for its value: typically the leftover initial
contents of a frame slot the function overwrites before it reads. `merge_test_adjacent`
refuses every speculative merge with such a variable, to keep an uninitialized
value from being printed as a real one, and `variable.rs
(HighVariable::has_name)` will not name an unaffected input whose members are
all of that kind. Both carry an exception for the case where the leftover value
is not really read at all, and the exception needs a Varnode flag that says so.

`kuna_indirectonly.rs (check_indirect_use)` decides it, as a worklist over the
def-set. A reader that is a plain `CPUI_INDIRECT` is the accepting case and the
walk stops there — an INDIRECT is the record that *some other op may have
overwritten this storage*, not a use of the value. An INDIRECT caused by a STORE
is accepted too but the walk continues through its output, because the value
survives that store and where it ends up still matters, and a `CPUI_MULTIEQUAL`
is transparent for the same reason. **Any other reader fails the whole test**,
which is what keeps a slot that is genuinely read out of the flag: one
arithmetic use, one compare, one call argument anywhere in the def-set and the
input stays isolated. `mark_indirect_only` applies that to every illegal input
and sets `indirectonly` on the ones that pass, and the two tests above then take
their exception branch.

The walk borrows each Varnode's descendant sequence directly: the function is
read-only, and neither operation inspection nor worklist growth changes that
sequence. A local membership set deduplicates the ordered worklist without
using set iteration or changing Varnode flags. Input marking still collects
all accepted inputs before setting their flags.

The visible effect is the merge, and its soundness depends on which side of the
copy the illegal input is. When the slot is the copy's **destination** the
machine really does store into it, and the merge only moves where the value is
computed: into the slot instead of into a temporary that is then assigned across
— and the assignment, now a COPY inside one variable, is hidden by
`mark_internal_copies`. That direction also has a wrong-output face on the
refusing side: on coreutils `ls` at `-O2` the two 8-byte loads that fill a
16-byte `struct dev_ino` on the frame are printed into two register locals and
never into the slot, and the `hash_delete(…, &di)` that follows reads a slot the
emitted C never wrote.

When the slot is the copy's **source** the direction reverses and the merge is
unsound. The machine loads the slot into a register once and mutates the
register; after the merge the emitted C mutates the slot, so it claims a store
the machine never performs, and if the slot's address escaped earlier — the
usual case, since an escaped object is why the slot's entry value was
INDIRECT-only in the first place — a later call handed that object reads a value
that never existed. No Cover shows this. A CPUI_INDIRECT
is attached only where the storage is still live in the SSA, so a slot whose
last read happens before the loop carries no INDIRECT at any call after it, its
cover ends at that read, and `merge_test_required`'s cover intersection has
nothing to intersect. `kuna_slotloadorder.rs (call_sees_write)` refuses the merge
where such a call follows. Stock Ghidra emits the fabricated store, so the flag ships
**off** and kuna's default keeps the register local. Turning it on reproduces
Ghidra's partitioning but for those merges; leaving it off restores the inert stub exactly, and
`indirectonly` then has no writer and both readers take their more-variables
branch.

**Shadow copies** (`kuna_hideshadow.rs (hide_shadow_copies)` driving
`merge.rs (Merge::hide_shadows)`, scheduled as `coreaction_cleanup.rs
(ActionHideShadow)` immediately ahead of the copy marker, always on). Two Varnodes reached from one ancestor through COPYs alone
always hold the same value. When the two copy paths are not nested the merges
above leave them as separate assignments of that value into one variable, and
the C repeats the assignment: a `-O0` short-circuit condition that spills a
parameter on both ways into the body prints `(v3 = a2, v4 = a0, v4 = a0, v5 =
a1, ...)`. The pass walks the written def-set, visits each HighVariable once
(deduped through the bank's mark bit, cleared again on a second pass so no mark
survives), and asks `Merge::hide_shadows` to re-point the later copy's input at
the earlier Varnode, turning ancestor → first → second into one chain. The
COPY's input and output are then in the same high, so the copy marker directly
below silences it. Two conditions bound the re-point, and both are about the
value that will be read at the re-pointed input rather than about the text:
`funcdata.rs (Funcdata::varnode_copy_shadow)` must trace both Varnodes to one
common ancestor through COPYs only, and the surviving Varnode's Cover must
contain the other's definition point *strictly interior* (`cover.rs
(Cover::contain_varnode_def)` returning 1, not a boundary hit), so the value is
demonstrably live and unclobbered where the copy is made to read it. Two copies
on exclusive branches fail the second test and are left alone, which is the
common case — over an instrumented sweep of 40 binaries the Cover test accepted
110 candidate pairs and declined 9,138. The first comparison refreshes the high and
its members. A redirected COPY drops out of the candidate list. Its previous
input was outside the high, so only its replacement gained a read there.
At the next comparison, an ungrouped high with at least 16 members can keep
its union when rebuilding that member reproduces every live-range endpoint
(`funcdata.rs (Funcdata::unchanged_shadow_cover)`). The old source still
receives its normal dirty notification. Other changes trigger a full refresh.
Off, the action returns without walking anything, which is what the tree did
while the body was a stub.

**Closing out the undefined names** (`kuna_undefname.rs
(finish_undefined_names)`, the tail of `coreaction_cleanup.rs
(name_local_highs_angr)`). A Symbol created with an empty name is given the
placeholder `$$undef` plus eight hex digits (`p0_knowledge/database.rs
(Database::build_undefined_name)`), and upstream that string is unobservable
for two reasons kuna does not inherit: the naming pass renames every
still-undefined Symbol before it returns, and the printer reads the Symbol's
display name *live* at emit time. kuna instead caches the name on the
HighVariable (chapter [09](09-emission.md), "where names bind vs. where they
render"), and the cache is written by `varmap.rs
(ScopeLocal::resolve_default_name_override)`, which only renames the covering
Symbol for a *whole-symbol* cover — the C++ `namerec` gate — and otherwise
returns whatever the Symbol is called at that moment. Location order visits a
partial cover of a stack slot before its whole-cover sibling, so the partial
froze the placeholder while the sibling went on to rename the shared Symbol to
its `vN`: one slot, two identifiers, and a body that reads a name nothing ever
writes. Separately, a Symbol that *no* high covers wholly was never renamed at
all and kept the placeholder in the Symbol table, from where it leaked into the
JSON `variables` array and the project export's stack-frame comments. The tail
closes both: it runs the ported catch-all
(`ScopeLocal::assign_default_names` → `Database::assign_default_names`, the
final statement of upstream's naming pass) and then re-resolves every
HighVariable still holding a placeholder through the same containment query
that bound it, which is kuna's stand-in for the printer's live read. Both steps
run after every `vN` has been handed out, so neither renumbers an existing
local: a Symbol named here takes the highest index in the function, and the
re-resolve consumes no index at all. No `$$undef` string reaches any surface
(DIV-58); an identifier containing `$$` is not valid C under any naming policy,
so this is unconditional rather than a settable.

**Recommended names stay unique.** A local passed to a callee whose prototype
names that parameter takes the parameter's name instead of a `vN` (upstream
`lookForFuncParamNames`). Upstream the rename goes through the local scope's
`makeNameUnique`, and because every named high already owns a local Symbol by
then, a second argument recommended the same name sees the first and becomes
`name_00`. kuna binds this name on the HighVariable, and a high that reaches the
tail of the naming walk has no Symbol at all, so the scope-only check let two
distinct highs, such as a list element held across an inner loop and the loop's
current element when both are passed to one `consume(Node *object)`, both
become `object`. The walk now carries the set of names it has already bound to
HighVariables, and a callee's parameter name is made unique against that set as
well as the scope (`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(ScopeLocal::make_local_name_unique_among)`), continuing the same `_00`, `_01`,
... sequence. Two highs that denote one object are unaffected: they share a
name through their shared Symbol, never through a recommendation.

**A library call names the locals it meets (`libcnames`, default on;
`option libcnames off` keeps every `vN`).** A prototype a built-in libc or Win32 table parks
carries the library's names for its parameters and result (chapter 01), which the
recommendation above never sees: they are not `innames` and lock nothing. The
library name is a second name for a numbered local, never a replacement for
its number. `decompiler/crates/kuna-decomp/src/p6_variables/kuna_libcnames.rs
(candidates)` reads the evidence before the naming walk, the walk numbers
every local exactly as it does with the option off and records that numbering
for a directive replay, and only then does `kuna_libcnames.rs (apply)` give a
candidate still printed under its number the library's name, recording the
pair on the function (`Funcdata::kuna_library_aliases`). So `v4` is the same
variable whether or not the option is on, and the locals after a named one do
not renumber. The evidence, strongest first: the value a library call returns
(`fd = open(a0,0);`), counted only when every library result the local holds
has the same name; a library argument the local is passed whole as, when the
name says what the value is (`read(fd,...)` names `fd`, `write(a0,a1,n)` names
`n`); and the same for a name that only says which side of one call a value is
on (`dest`/`src`, `s1`/`s2`, `haystack`/`needle`, ...; on Windows
`lpSrcStr`/`lpDestStr`, `lpString1`/`lpString2`, `pvargDest`/`pvargSrc` and
`DuplicateHandle`'s source and target handles), which counts only when
every such name the local receives is the same one, so a pointer that is one
`strcmp`'s `s2` and the next one's `s1` keeps its `vN`. A PE reads the same
way under the SDK's names: `hFile = CreateFileW(a0,...)`, `ReadFile(hFile,...)`,
`hModule = LoadLibraryW(a0)` and `HeapFree(hHeap,0,lpMem)`. Within a kind the
earliest call decides, then the lowest slot, and a name equal to a type the
printed code can mention (`tm`, `FILE`, a DWARF typedef: anything the type
factory knows by that name) or to a C or Rust keyword is passed over for the
next evidence. Evidence follows a value through the implied copies and casts
the printer folds into the statement (`x = (T)call()`, `call((T)x)`) and
through nothing else, so a value used inside an expression (`malloc(len + 1)`)
names nothing. The local must be one the walk numbered: not an input, a
global, a constant or a structure piece, and not a speculative merge of
several classes. (kuna `wintypes`) A `GetProcAddress` result typed as a
pointer to an API (chapter 05) is result evidence under the API's name
(`EnumProcesses = GetProcAddress(h,"EnumProcesses")`), in place of the
result name its own declaration carries, and so may be a frame slot that some
path reads before the call writes it (`kuna_libcnames.rs (pointer_local)`). A clash takes `_2`, `_3`, ... in the order of the evidence
(`fd`, `fd_2` for two `open`s), and no spelling repeats a name any variable of
the function prints, any global the program names (`GlobalQuery::has_symbol_name`,
whether or not the function reads it), the scope holds, a callee or the
function itself has.

A directive reaches such a local by either name.
`decompiler/crates/kuna-console/src/kuna_hightarget.rs (library_number)`
reads a library name as the number it stands for, and the printed-local lookup
answers a number for the local printed under its library name, so a replay
record and the stable numbering above only ever see numbers, and a directive
the web page recorded in one mode reaches the same local after a switch to
another: `name fd src` and `name v1 src` both rename the descriptor, with the
option on or off (off, the library names are still decided, for this lookup
only, whenever a directive may name a local). The one exception is a library
name an earlier directive of the batch gave to another local: that rename took
the name, so it names that local. A name a rename gave or a name-locked
Symbol holds is the caller's or the binary's even when it is shaped like a
number, and no library name is printed over it (`name fd v9` prints `v9`).
Under a carried naming record (`PriorNames::aliases`, by the number the
local's instances had) a local keeps the spelling it printed, also when a
rename took its number; a
spelling a rename took or vacated (`PriorNames::vacated_names`), or that
another local printed, goes to no one else, and a local whose spelling a
rename took prints its number. After `name fd src` the second descriptor is
still `fd_2` and no local becomes `fd`; after `name v5 n`, read's result prints
`v3` and `name v3 got` reaches it.

**The address of a stack object is library evidence too.** A local array,
structure or scalar whose own address is a library argument
(`read(a0,buf,0x100)`, `stat(a0,&buf)`, `waitpid(pid,&stat_loc,0)`,
`ReadFile(hFile,Buffer,0x200,&NumberOfBytesRead,NULL)`) is not a value the
argument evidence above can reach: the argument is a `PTRSUB` of the frame's
spacebase, and the object is the stack Symbol it addresses.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_libcnames.rs
(addressed_object)` reads that Symbol at the address the naming walk links the
reference to (`Funcdata::resolve_spacebase_ref_addr`), and takes it only when
the reference addresses its first byte, its name is still undefined (a DWARF,
user or directive name is defined, so it stays), it is not a parameter, and the
pointer is not to a member of a structure (a typed pointer narrower than the
structure). Its evidence is the argument evidence above, kind for kind and with
the same ranking, under the name of the object the parameter points at
(`kuna_libcnames.rs (pointee_name)`): glibc's name as it is (`buf`,
`stat_loc`, `timer`, `tv`), a Windows SDK name less its pointer prefix (an `lp`
or `p` before a Hungarian name: `lpBuffer` names the buffer `Buffer`,
`lpNumberOfBytesRead` the count `NumberOfBytesRead`, `lpflOldProtect` the
protection `flOldProtect`, `phModule` the handle `hModule`), so no array or
count is named as if it were a pointer, and nothing for a name that says only
that the argument is a pointer (`fread`'s `ptr`, `modf`'s `iptr`, `termios_p`)
unless the object is itself a pointer (`asprintf(&ptr,...)`,
`strtol(a0,&endptr,10)`, `getline(&lineptr,&n,fp)`). An out-parameter and an
in-buffer count alike, since either way the parameter says what the object is.
A call that only fills the object (`memset`, `bzero`, `explicit_bzero` and
their `_`-prefixed and FORTIFY spellings) is no evidence, so
`memset(&sa,0,sizeof sa); sigaction(2,&sa,NULL);` names the structure `act`,
not `s`, and a function of the program (`keep(v1)`) is none either. A scalar
object (not an array or a structure) is one value, so argument names that
disagree on it name it no more than disagreeing role names do (`decide`): an
`int` that `read(fd,&v,4)` fills as its `buf` and `waitpid(v,&v,0)` then as its
`stat_loc`, or a stack slot the compiler gives first to a `socklen_t` passed
to `getsockopt` and later to a length passed to `send`, holds two values in
turn and keeps its number. An array or a structure the calls name differently
is one buffer they all use (`snprintf(s,...)` then `unlink(s)`) and takes the
earliest name. The name is
the same second name as above, printed at every reference to the object (its
declaration, `&buf`, `buf[i]`, `buf.field`): the Symbol keeps its number, which
a replay records and a directive may use (`name v2 chunk` and `name buf chunk`
rename the same buffer; a retype keeps `buf`, and a retype that names the
object by its number (`type v1 unsigned char v1` on a one-byte `read`
buffer) gives it that name, which
`kuna-console/src/kuna_hightarget.rs (apply_local)` locks as a rename although
the Symbol already holds it), and an object competes with the locals for spellings
in the order of its evidence. When a register local and the object hold the
same storage, the earlier of their evidence names both. Over 117 stripped
decbench images (39 programs at O0, O2 and O2-noinline, the four Windows ones
among them), 1,529 stack objects print a library name and every changed
function differs from the previous output only in names. Matched to the DWARF
variable at the same frame offset of the unstripped twin, most carry the
source's own name or a name for the same kind of object (`buf` for a
`struct stat st`, `stat_loc` for `status`, `timer` for `t`, `NumberOfBytesRead`
for `readbytes`, `StartupInfo` for `si`), and some name a member of a DWARF
structure that kuna splits into its own object. The name is the call's, so it
fits only part of an object that is several variables: a slot a compiler
reuses for variables of disjoint scopes, which the variable merge makes one
object (a `struct timeval` that a `struct addrinfo *` later occupies, an
`fd_set` whose slot later holds a format buffer), or a scalar the program also
assigns an unrelated value (`buf_3 = util_strlen(...); send(fd,&buf_3,1,0)`).
In a random sample of 220 named objects checked against DWARF, 5 were such
names; the scalar rule above removes one of them (a `char *` slot that also
holds a `struct vt_stat` and two `int`s, which `strsep` names `stringp` and
`asprintf` names `ptr`), and over the 117 images it leaves 8 objects their
number, 7 of them slots shared by several variables. The names are the same in
a whole-binary `decompile-all`, a `--jobs` run and a single-function
`decompile`, since the evidence is the function's own calls.

**The function's own parameters keep their `aN` names.** Naming a parameter
that flows unchanged into a library call after that call's parameter (`a0` as
`file` for `open(a0,0)`) is deliberately not done. A parameter's name is the
function's interface, printed in the signature every caller, the
`decompile-project` header, `--json` and the Ghidra and web front-ends read,
while the evidence would be one callee's use of it; IDA likewise names locals
after callee parameters but leaves a function's own arguments `a1`, `a2`
unless a declared type names them. Over the
117 images above, 4,099 parameters of 2,820 functions pass straight to a
library call and are never reassigned; 806 of the 3,606 the DWARF twins name
would carry the twin's name, and 69% of all of them would be a name that says
only how one callee uses its argument (`s` 565, `ptr` 385, `size` 375, `n` 307,
`stream` 299, `src` 227, `nmemb` 188), so most of those signatures would trade
`a0` for a callee's generic name.

**A register piece no register name covers is a local.** The `vN` allocator
routes a high with no covering Symbol to `dat_<addr>` when its storage is global
data, and kuna's proxy for global data was "an `IPTR_PROCESSOR` address with no
register name". The register space is `IPTR_PROCESSOR` too, so a high living
only in an unnamed register piece printed as an undeclared global and the C did
not compile: a function returning the 64-bit `rax` after a call that wrote only
`eax` printed `return CONCAT44(dat_4,v1);`, and the upper half of `rcx` a
64-bit product leaves there printed `dat_c`. `coreaction_cleanup.rs
(name_local_highs_angr)` now excludes the register space from that test, so
such a high is a `vN` local declared with its storage (`// register 0x4`). The
local is read but never assigned, as the binary reads the register's
undefined upper half. Only register pieces change; real globals keep
`dat_<addr>` (`tests/stages/kuna-regpiece.xml`).

**A global prints under one spelling per object.** A global Symbol in a
namespace is qualified for the body as upstream's `PrintC::pushSymbolScope`
qualifies it, relative to the function's namespace, so `ns::Foo::f` reads
`ns::counter` as `counter`. `coreaction_cleanup.rs (kuna_global_print_name)`
keeps the Symbol's whole path instead when that shorter spelling is a C or C++
keyword (`ns::restrict`, the Rust static `names::int`), names a type, or is
one another mapped symbol could print under: inside `ns::h`, `ns::counter` reads
`ns::counter` because the global `counter` exists, where it used to read
`counter` beside `counter` for two objects. Any other mapped symbol whose
qualified name ends with the shorter spelling counts, functions included.
The `&` of a global (`funcdata_varnode.rs (link_symbol_reference)`) is
qualified the same way. A global in the global scope prints as before.

**A default name skips one a caller locked.** The `vN` allocator (and the
`<prefix>Var<N>` arm under Ghidra names) used to hand out `v<base++>` without
looking at the scope, so after `name v3 v1` the untouched local that came first
in location order also became `v1`, and the printer's collision suffix then
turned one of the two -- often the caller's -- into `v1_1`: the requested name
landed on a variable nobody named. Every default now comes from
`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(ScopeLocal::next_default_name)`, which advances `base` past any name a
name-locked Symbol of the local scope already holds. A default index is still
consumed per local, so a function with no such Symbol numbers its locals exactly
as before. Without a `name`/`type` directive such a Symbol comes from the binary
or another directive: a DWARF parameter or local, or a declared prototype's
parameter, named like a default (`v1`, or `iVar1` under Ghidra names). It keeps
its name and the untouched locals skip it, where an unrelated local used to take
`v1` as well and push the source's own `v1` to `v1_1`. The skip holds even when
that DWARF local is not bound to a printed variable, so the printed numbering
can start past it. The change is names only; upstream `buildVariableName` bumps
the index past a taken name the same way.

**A directive renames one local and renumbers none.** A `name`/`type` directive
(`--assert`, or the console's `rename`/`retype`) is read against the output of
one decompile and applied by the next, and the next used to number its locals
from scratch: the renamed local now binds its Symbol and takes no number, so
every local after it in location order moved down one. After `name v9 idx` the
old `v10` printed as `v9`, and a later directive naming `v9` (the web page sends
every edit as a directive naming what the first decompile printed) reached a
different variable than the one the caller saw. A retype that splits or merges a
variable shifted the numbers the same way.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stablenames.rs (snapshot)`
now records which name each local got as the naming pass hands it out, when the
caller may replay a directive against the function (the CLI's and the web page's
first pass when a `name`/`type` directive targets it, and every console
`decompile`); `carry` hands it to the next decompile with the numbers the
renamed locals held. The snapshot is taken in the naming pass because the
actions after it insert casts and restructure blocks, which change the operation
an instance comes from. Each instance of a named variable is recorded under
three keys of decreasing precision: its defining operation (instruction and
creation time, which a decompile repeats while its analysis does), the shape of
that operation (instruction, opcode, output and inputs), and its place (storage,
width and instruction). Temporaries, JOIN storage and operation references are
renumbered by every decompile, so only their space is part of a key, and a key
that two variables share names neither: keying a temporary by its storage and
instruction alone handed one variable's number to another, since distinct
variables often hold temporaries of one width at one instruction. The caller
that replays the batch (`kuna-console/src/project.rs`, `IfcDecompile`) hands the
record to the drive through `Architecture::kuna_prior_names`, and the naming
walk takes every default number from it (`varmap.rs
(ScopeLocal::next_default_name)`, which then ignores `base`). Each instance is
matched by its most precise key that names a variable, and the numbers are
assigned over the whole function before the walk (`assign_numbers`), strongest
evidence first: most instances in registers and on the stack, then temporaries,
which merge wherever their copies lead. A local holding a few pieces of another
variable therefore cannot take that variable's number before the variable does
(a retype that merges two locals keeps one of their numbers on the merged local,
not a new one), a structure piece takes no part since it carries its root's
name, and a renamed local's number goes to no one. A local that matches only a
renamed local's number is the part of a merged variable the rename left unbound
and is named last: it takes a new number unless no local printed the rename's
name, in which case the rename bound nothing and it keeps the number. A local
that cannot keep its number (a rename took the name, `name v3 v7`) or that the
first decompile did not have takes the first number past the last, so a freed
number never comes back on a different variable, which the web page would read
as the renamed local. A variable that is gone leaves its number unused. A record
is carried only when a directive touched the function (or the function already
carries one), so every other decompile numbers in sequence exactly as before,
and the output of a run without a `name`/`type` directive is unchanged. This
corrects which variable a directive reaches, so it is unconditional.

**A name-only rename names the whole variable.** A `name` used to map a
type-locked, isolated Symbol over the definition at the variable's name
representative, and a rename of a stack local type-locked its Symbol. On the
next decompile the isolation kept that one definition out of the merge, so a
variable kuna had merged from several registers came back split, the rest of it
under a new `vN`; the merge around it could change; and the lock fixed the
representative's type in place of the declared one. In the
`kuna-analysis/tests/fixtures/stablenames_x86_64` fixture (locations as
`option varhomes all` lists them), `name v5 hash` turned
`long v5; // r9 | rax | rdi | rsi` into `unsigned long hash; // r9 | rdi | rsi`
plus a new `unsigned long v14; // rax`. A `name` that
states no type is now carried as a name, not as a Symbol: the batch still maps
an unlocked Symbol so later directives can find the variable, but
`kuna-console/src/assertions.rs (carried_usepoint_symbols, carried_dynamic_symbols,
carried_symbols)` leaves it out of what the next decompile is seeded with, and
`kuna_stablenames.rs (carry)` records the rename instead: by the instance keys
above for a printed local, and by storage and width for a stack local's Symbol.
The analysis of the next decompile is therefore the analysis of the first. In
its naming pass `kuna_stablenames.rs (rename_targets)` gives the new name to the
local holding most of the renamed variable's instances, through the same paths
a callee's parameter name takes (a Symbol the analysis rebuilt takes it in place
of a number, `varmap.rs (ScopeLocal::default_symbol_name)`), and its number
stays unused. Renaming only names, so this is unconditional.

**A retype that keeps the width types the whole variable.** A `type` directive
mapped the same type-locked, isolated Symbol, so it split a merged variable the
same way, and the lock's type spread through copies into other locals. In the
same fixture `type v5 unsigned long` turned `long v5; // r9 | rax | rdi | rsi`
into `unsigned long v5; // r9 | rdi | rsi` plus a new `unsigned long v14; //
rax`, and `type v8 unsigned long` retyped `v2` as well and moved `v5`'s `rax`
into it. A retype that keeps the printed variable's width and kind
(`kuna_stablenames.rs (retypes_as_unit)`: an integer, `bool` or enumeration to
another of the same width, a float to a float, a pointer to a pointer) now types
the variable as one unit, whether it is a register local or a stack local's
Symbol. `kuna-console/src/kuna_hightarget.rs (apply_local)` records the type on
the batch's directive, which is carried as a name rather than a Symbol,
`kuna_stablenames.rs (carry)` hands the type on under the name the first
decompile printed, and the next decompile's naming pass gives it to
the local holding most of the variable's instances (`retype_targets`), locking
it on every instance after the merge and before the casts are placed
(`coreaction_cleanup.rs (retype_whole_variable)`). Only a local as wide as the
new type can take it: a stack local read whole and by halves is several locals
under one Symbol, all printed by one declaration, and the declaration is the
whole one's. A half that tied with it took the type before, and the variable
kept its old one. For most such retypes
nothing else reaches the analysis, so the merge is the first decompile's, and
only the declaration and the casts at the variable's uses change: `v7 < v5`
becomes `v7 < (long)v5`.

A type that prints the constants the variable meets in its own way (an
enumeration names them, `bool` spells them, a character type quotes them,
`kuna_stablenames.rs (prints_literals)`) gives its type to those constants too:
applied to the instances alone, `type v1 state` on an `int` holding `enum
state` printed `v1 = 3` where the Symbol had printed `v1 = RUN`.
`retype_whole_variable` types each constant copied into the variable, tested
for equality with it or combined with it bit by bit (`v1 |= F_R`;
`kuna_stablenames.rs (met_constants)`), which is where type inference would
have taken the type, and nothing further away: inference would also carry it
into the variable's copies, into arithmetic (`a0[7] + E_ONE`) and across the
frame, which this does not. An ordered comparison keeps its constant a number,
as before.

A local the function only ever passes by address (`read(0,&c,1)`) has no
instance at all, so nothing could carry its type; `kuna_hightarget.rs
(apply_local)` retypes its stack Symbol instead, as before, since the storage
is the variable's whole identity and nothing can split.

A pointer whose pointee the analysis reads through (a structure, union, array
or function, or a relative pointer, `kuna_stablenames.rs (reads_through)`) is
the one unit retype that still reaches type inference (`reaches_inference`),
which turns the offsets read through it into fields, elements and calls.
`kuna_stablenames.rs (lock_retyped)` locks it, at the start of every type
inference (`p5_types/coreaction_infertypes.rs (run_infer_types)`), on each
varnode whose defining operation (instruction and creation time) defined an
instance of the retyped variable in the first decompile. The shape and place
keys are not used here: before the analysis settles they also fit other
varnodes, which the lock would type too (in iproute2 `rtnl_nexthopdump_req` it
reached the loop's other pointer and re-laid the stack frame around it). Every
part of the variable is read through the type, and the parts agree when the
merge compares their types, where a Symbol over the representative typed one
part and left the rest to inference (a part defined by `malloc`'s `void *`
return kept its own type and split off).

A pointer to a structure or union declared without a body (`typedef struct
Opaque;`) still reaches inference, which carries the type to the variable's
copies and the signature, but it states no extent: for a value carrying the
replayed lock whose pointee has no size, the frame layout reads the range off
the pointee the variable was printed with (`UnitRetype::from`,
`kuna_stablenames.rs (printed_pointee)`, asked by `funcdata_spacebase.rs
(gather_open)`), which is what laid the frame out the first time, and adds no
range when that has no size either or the retypes sharing the lock disagree on
it. The default one-byte range it used to add split the stack array the pointer
points into, the scope no longer matched the pointer's frame offset, and the
definition turned into a copy that was propagated away: on ARM32 and PowerPC32
`type v1 struct Opaque *` on a register holding `&frame[1]` printed `int *v3;
// r4` and was refused. Adding no range at all would instead drop the frame
variables a `char *` pointer was the only one to lay out, renumbering them.

A pointer to a sized record can still point at one element of an array.
For example, `probe` holds `&frame[1]` in a saved register. Retyping that
register to `Sized *`, where `Sized` wraps a single `int`, used to split
the `int` array and leave a following rename with no array to name.
For a fixed interior address on an element boundary in a single prior
array, `gather_open` keeps the element as its frame hint when the one
ordinary field fills the record and matches the element after resolving
typedefs. The definition must give that stack address, even if a later
use adds a variable index (`kuna_endptrbound.rs (fixed_stack_address)`).
A subscript through that pointer contributes the same frame hint when
its stride is one element and its base is the same retyped definition.
The pointer keeps the requested type and prints `(Sized *)&frame[1]`.
A record with distinct fields can still change the layout, even at the
same width.

The type also changes which operations the analysis builds, so the first
decompile's keys can miss the retyped variable's instances, and the naming pass
falls back to the lock: an instance no key matches but that carries the locked
type counts for the retyped variable (`kuna_stablenames.rs (matched_name)`), so
the variable keeps its number and the name a directive gave it. It also stays
explicit (`holds_retype`, asked by `coreaction_cleanup.rs (base_explicit)`): it
was printed, and an expression the new type reshapes could otherwise inline it
and leave its name on nothing. For the same reason copy propagation does not
move the value out of a definition the reshaped frame turned into a `COPY`
(`ruleaction_3.rs (RulePropagateCopy)`, chapter 03), which would leave the
variable with no instance at all. The merge follows the first decompile's
variables wherever the keys still identify them: `kuna_stablenames.rs
(same_variable)`, asked by `merge.rs (merge_test_adjacent)` and
`merge_adjacent`, refuses to join highs whose instances belonged to different
locals and lets highs that belonged to one local join whatever their types,
and `kuna_stablenames.rs (variable_groups)` hands `merge_by_datatype` the parts
of each local that its grouping by type kept apart. What does not hold: a high
no key identifies merges by the usual rules, and inference carries the type
into the variable's copies, as it carries any type, which can change their
declarations and the signature, reshape their expressions, absorb a stack slot
into a re-laid frame, or split a copy whose definitions no longer agree. A
retype that changes the width or the kind still maps the locked, isolated
Symbol and may split or merge, since it changes what the analysis reads. A run
without a `type` directive is unchanged, as are the datatests and the stages,
and this corrects what a directive reaches, so it is unconditional.

**A directive that does not reach the output says so.** A `name` or `type`
used to report `applied` once it bound, whatever the next decompile printed: a
retype of a local only passed by address was carried by instances it did not
have and dropped. `kuna-console/src/assertions.rs (expected_locals)` records,
per local a batch touched, the name it must be declared under and the type the
last `type` gave it, and `assertions.rs (check_printed)` finds each in the C the
replay printed by the declaration the printer emitted for it
(`p9_emit/printc.rs (declared_locals)`): the declaration of the HighVariable
the replay gave the directive to (`kuna_stablenames.rs (directive_targets)`),
else one the naming pass gave the expected name and no other directive took; a
parameter is read from the signature. A replay records a local printed under
its library name (`libcnames`, above) by its number, so a declaration under
that library name counts for the number as well: `type fd unsigned int` and
`type v1 unsigned int` both find `unsigned int fd;`. A local declared under a suffixed name
(`score_1`, because the program already has a function `score`) took the
directive: it reports `applied`, with a note saying what it was printed as. A
local not declared at all, or declared with another type than the directive
gave, reports each directive that touched it refused, with the reason
(`verify_printed` on the in-process path; the console prints `Rejected
<command>: <reason>` at the next `print C`). A refused directive leaves the C as it
is without it: the function is decompiled again from the start with the other
directives (`kuna-console/src/kuna_resizecheck.rs (settle)`), as
often as one of them is refused, and the warnings the refused decompile left go with it. A `type` is dropped before a `name` stated for
the same local, which may hold without it. The console undoes an edit the same way
(`kuna-console/src/kuna_localedits.rs (settle)`): the first edit after a `decompile`
keeps what that decompile would carry over, and the next one starts from there
without the refused edit, unless a command that is no edit ran among them. One that
does not parse or finds no local is an edit that failed, and both paths try it again
in that second decompile, as what it clashed with may be gone; the console then
prints `Applied <command>`, or `Rejected` with the last reason, which `kuna decompile`
reads for its text output (`kuna-cli/src/decompile.rs (assertion_outcomes)`). Which edits hold is thus decided by
the same code for the text and for `--json`. Before, the
directive was reported refused over C it had reshaped: `type v1 unsigned char` on
a word whose low byte holds nothing printed three variables and no `v1`. The check also showed the console dropping every rename
of a DWARF local: `kuna-console/src/ifacedecomp.rs (IfcDecompile)` re-seeded the
function's DWARF locals after the Symbols it carried, at the same storage, and
the DWARF name won; it now re-seeds only the DWARF locals the previous decompile
did not map.

**A local is edited by the name it shows.** The printer suffixes a name
another identifier already holds
(`p9_emit/kuna_dedupvardecls.rs (DeclNameUniquifier)`): `name v7 score` prints `score_1` beside a function
`score`, a rename to a parameter's name prints `a0_1`, and of two locals given
one name the later in declaration order prints `dup_1`. No local carries such a
name, so a directive naming it answered `No symbol named: score_1` (and the
shared one `More than one symbol named: dup (2)`), although the output and the
"applied as" note offered exactly that edit. When an identifier resolves to no
local, or to more than one, `kuna-console/src/kuna_hightarget.rs (resolve_shown)` prints the
function with a printer of its own (`printc.rs (declarations_of)`), after
giving each local the batch has renamed so far its new name, so it reads the
names the next decompile shows, and takes the one local declared under the
identifier: a local the batch renamed through the Symbol the earlier directive
recorded, any other as the last decompile printed it. Where that print
declares two locals the batch renamed under one line -- two locals given one
name whose storage overlaps, `eax` within `rax`, which the print collapses
while the next decompile declares them apart -- it cannot say which one is
shown unsuffixed, and the directive is rejected as before rather than applied
to either. A local whose name
another local shares is carried under the suffixed name it was reached by
(`kuna_stablenames.rs (relabel)`), so the next decompile tells the two apart.
An identifier that resolves is read as before, a library name (`fd_2`) still
through its number first; a name the batch start printed for one local and an
earlier directive gave another is still rejected as ambiguous; and the extra
print runs only for an identifier that did not resolve.

**A scalar retype can change a stack local's width.** A register local's
retype to another width is rejected before it applies (`Storage is 4 bytes,
the stated type is 8, and only a stack local with a slot of its own can change
its width`): the bytes beside a register's are another register's. So is one of
a value kept in a slot no local's Symbol owns, such as a stacked argument the
prototype does not declare. A stack local's Symbol takes the frame bytes from
its first one. `type v1 unsigned long long` over the first of
two four-byte locals leaves one variable, whose halves the C reads and writes
as `*(unsigned int *)&v1` and `((unsigned int *)&v1)[1]`; `type v5 unsigned
char` on an eight-byte slot declares the byte and leaves the other seven to the
locals the code uses there. Heritage cuts the values that cross the new end
(chapter [03](03-ssa-and-simplification.md)), so each byte keeps its value: a
store of the whole slot becomes one to each side, a read of it a `CONCAT`.
Every variable that holds bytes of the resized local is declared with the
local's type (`p3_dataflow/kuna_resizedlocal.rs (declared_type)`), not the
width of the access, and the local keeps its number. One printed with a suffix,
as the slot of a parameter `n` is (`n_1`), takes that name for its Symbol, so its
parts do not print as the parameter.

The width a local has is the one the C declares before the batch
(`kuna_resizedlocal.rs (declared_width)`, from a print of the finished function). Its Symbol may
own fewer bytes, as it ends where the next local starts: `long v1; fill(&v1,8);` over a Symbol of
one byte, whose second byte is `v2`. A type narrower than the declaration is thus narrower even
where it is wider than the Symbol, and one wider than the Symbol covers the locals after it even
where it is as wide as the declaration; `type v1 unsigned int` there is both. A refusal names both
widths where they differ ("Storage is 1 bytes, declared as 8, the stated type is 4").

`kuna-console/src/kuna_resizelocal.rs (admit)` rejects the widths the C could
not show:

* a narrower type where the function takes the address of any byte of the
  local, or indexes from it: a pointer would reach bytes its object no longer
  has (`type v4 unsigned char` on `char v4 [32]` printed `format_pair(&v4,...)`);
* a narrower type for a local that is part of an index into a frame buffer,
  whose extent the layout reads from the index's values, or that such an index
  reaches from an object of one element below it (`(&v2)[v4]` over a byte `v2`,
  with `v4` from 1) (`kuna_resizedlocal.rs (indexed)`);
* a wider type that would cover a parameter, a local that a directive, an edit
  before the last decompile or the debug information states, or part of a local, that would leave the bytes a
  local may own (a saved register's slot, the return address, a call's stacked
  arguments), or that runs past the end of the stack;
* a scalar that ends where an array does, where only the array names that address: a pointer
  that steps through the array is compared with it (`v2 != &v4[2]`), or the function forms it
  where no local can start. Without the array it printed as an undeclared `&Stack00000000` or as
  the variable after it (`kuna_resizedlocal.rs (array_end)`). The address of the next local,
  passed to a call, is the same number and no reason to refuse.

A type of the width the C declares is no resize where the Symbol owns that width or a value of the
local has it, whatever the widest access from there is: a halfword that starts a structure cleared
by eight-byte stores is declared `unsigned short`, and `short` retypes it as any local
(`kuna_hightarget.rs (check_stack_width)`).

None of this promises that the rest of the frame comes out as it was. The layout is recovered
again with the resized local in it, and reads what the code does there anew: a compiler folds the
constant of `t[i - 2]` into the stack address, which then lies in the local before `t`, and a
resize of that local can move the index to it; an array can lose the access its extent came from.
So the result is checked. `p6_variables/kuna_framelayout.rs (Layout)` reads from the finished
function the stack objects its values and addresses are in, and the objects each instruction's
stack addresses point into, and `kuna-console/src/kuna_resizecheck.rs (settle)` compares the
decompile before the resize with the one after it (`Layout::change`). A local counts at its declared width. Outside the bytes the local
had or has, every object must have the same start and size; bytes that were part of none, because
the C spelled their value out, may become one. Each instruction must still point into the same
objects, with the resized local standing for those it covers, and into the whole of them. An
address kept in a local that is cut is followed through its parts; an instruction that uses one
in only one of the two decompiles must use an object the other points into as well. A
resize that fails is undone like a directive the output does not show, and the reason says what
it changed, as in "With this width, the stack address used at 0x401151 would point into `v3` at
stack - 0x2c rather than `v2` at stack - 0x28". The whole batch is checked first, which costs no extra decompile. Where that fails, the resizes are tried by
halves, each with those that held before it, so only those that fail are refused; where the batch
holds other edits that can change the frame, the first comparison is with the decompile without any
resize. An edit one of them stood in the way of applies only once it is gone, and
may be a resize itself, so the check runs again after each round of refusals, for the edits not
known to hold. Each try decompiles the function from the start and again with the edits. There are
at most 64, and fewer the larger the function is (200,000 operations in all, but at least 16 tries).
The resizes not decided by then are refused, with "With the widths of this batch, ... would change
..., and 16 tries did not tell which directives do it; state this one alone or with fewer others". It says nothing
about the C without the directive, which an index may already leave its array in.

A later `name`, `type` or `isolate` of a local a wider one now covers is
refused too (`check_covered`), as two declarations would own the same bytes. A
structure, union or array states the extent of the object at that address, so
it applies at any width that stays on the stack, address taken or not: it grows
a buffer the analysis saw only the start of (`type v1 char[16]` over `char v1
[8]`) or narrows one to its declared extent (`unsigned int[10]` over a 48-byte
slot), as a type of the same width (`unsigned char[20]`, `int[5]`) retypes it.
A scalar over an array or a structure of its own width (`unsigned long long`
over `unsigned int v1 [2]`) is declared as a resized local is, as the code uses
its parts. A second type for a resized local, in the same batch or after another
decompile, leaves it a resized local with that type (`is_resized`): a retype of the same
width and kind elsewhere is carried by the printed name (`unit_retype`), which the bytes
the resize took are not declared under. The locals a narrower type leaves exist only in the next decompile, so a
directive of the same batch cannot name one.

**A new name must be one the declaration can print.**
`kuna-console/src/kuna_hightarget.rs (check_local_name)` rejects a `name`, or
the name a `type` states, that is a C keyword or a type the program knows by
that name (`uint4`, an asserted `typedef`): `name v6 int` printed `int int;`.

Two recommendation paths share a name on purpose. A name recommendation
recorded for a storage location names every high at that storage alike, as the
renamed Symbol does upstream; it is only recorded, so a later callee name cannot
reuse it. A struct passed by value and assembled from register pieces
(`coreaction_cleanup.rs (bind_proto_partial_piece)`) is a root whose fields are
pieces bound to its name. Roots built for successive calls share the callee's
parameter name, and chapter 09's composite collapse declares them once: each is
built immediately before the call that consumes it, and suffixing them would add
a declaration per call (ptx's `output_one_dumb_line` would declare
`BLOCK field` six times). A root never shares a name with any other variable,
though. The spelling is made unique against every name held by a high that is
not such a root, so `struct P x = *px; struct P y = {c * 7, d * 11}; take(y);
take(x);` declares `pt` and `pt_00` instead of storing `y`'s fields into `x`.
This is a correctness fix and is unconditional: two distinct variables under
one identifier make the emitted C read and write the wrong object, and make a
`name` assertion ambiguous.

A root whose name representative is a function input is the parameter itself: `if
(c) v = *p;` on a `struct S { short a, b; }` splits the copy into `v.a = p->a;` and
`v.b = p->b;`. The pieces are visited first, since a piece sorts in front of its
root, so the root is looked up at the input's usepoint, where the parameter Symbol is
in scope, as upstream's `linkSymbol` does. With a new `v1` instead, the path without
the copy read a variable that nothing had set. `tests/stages/kuna-splitparam.xml` pins
it.

`kuna_fputruncviews.rs` (always on) separates a numerical `FLOAT_TRUNC` result from an
inferred floating storage view of the same-width bits. After address-tied
recovery, an unlocked, unmapped conversion result that meets a floating view
keeps an explicit integer local. A marked bit-preserving COPY carries the
floating view through required marker merges. COPY and speculative merges keep
the view separate from the logical integer, including when prior variable names
would otherwise reunite them. Speculative merges also never join the logical
integer to another variable: a speculative partner sharing its register would
otherwise take the conversion's signed type. The conversion is evaluated once;
writes to observable storage, intervening clobbers and later genuine floating
operations keep their existing order and storage views. Locked types,
locked names and partial-width storage relationships are not rewritten. Existing
integer signedness is retained, and no synthetic type lock is introduced. Turning
the option off restores existing mixed-variable recovery. This recovery is
independent of the unconditional bit-preserving integer extraction repair in P9.
Marker classification considers the output and other incoming values; eligible
numerical truncations count as integers regardless of traversal order. Actual
call and return prototypes determine floating ABI views. Where the prototype
is unknown, an existing inferred floating view is preserved only for an
argument or return value the model passes in a float-class register
(`kuna_floatreg.rs (passed_in_a_float_register)`); an argument the call takes
in an integer register reads the logical integer, since copy propagation
leaves `vmov r0,s18; bl sinki` reading the floating register. This does not
recover missing ABI information. A mapped or name-locked root is deliberately
left unchanged, so renaming that root can disable this split. Functions with no
inserted bridge bypass the additional speculative-merge scans.

## 6.2 The stack frame

Stack locals do not exist until this phase builds them; before it, the frame
is anonymous memory reached through the stack pointer. The promotion chain has
three links. First `decompiler/crates/kuna-decomp/src/p6_variables/funcdata_spacebase.rs
(Funcdata::spacebase)` (driven by `ActionSpacebase` in `mainloop`) marks every
Varnode holding the stack-pointer value `spacebase` and types the input
register as a pointer into the stack space. Second, the `stackvars` rules in
`mainloop`'s second op pool, `oppool2` (`RuleLoadVarnode`/`RuleStoreVarnode`, registered in
`decompiler/crates/kuna-decomp/src/infra/universalaction.rs (universal_sched)`)
rewrite `LOAD/STORE` through a spacebase-relative pointer into direct
`(stack, offset)` Varnodes. Third, the stack-pointer *flow* itself is kept
affine by `ActionStackPtrFlow` (§6.5). Everything below consumes the
`(stack, offset)` Varnodes those links produce.

A type-locked signed or unsigned integer parameter in the exact stack-pointer
register storage (same address and width) represents the incoming SP value.
`Funcdata::spacebase` leaves it out of stack-frame promotion, so arithmetic on
that value does not become the address of a synthetic local. The whole frame is
then addressed through that value: a function that also pushes, spills or keeps
locals through SP gets no frame locals, and those accesses print as memory
relative to the parameter (`*(int *)(input_sp - 0xc) = 0x2a`). Inferred inputs,
partial-width or offset declarations, and parameters of any other type (a
pointer, a float, an undefined word) still use the ordinary stack model. The
parameter check is limited to the architecture's stack space.

**Keeping non-locals out** (`decompiler/crates/kuna-decomp/src/p4_calls/coreaction_protos.rs
(ActionRestrictLocal)` → `funcdata_spacebase.rs (Funcdata::restrict_local)`,
in `mainloop`). Stack storage that belongs to someone else is marked
*not-mapped* before layout ever runs: the stack homes of locked parameters of
every sub-call (they are the callee's), and saved-register COPYs of unaffected
registers (calling-convention bookkeeping, not a variable). The exclusion
covers the slot for the whole function, so it is skipped when the unaffected
register overlaps one of the function's own declared parameters, directly or
as a piece of joined storage: that COPY is a parameter spill, and the slot may
have its address taken or later hold another value, and an excluded slot loses
both its declaration and its stores. The cost is that a function which
also pushes such a register to save it, and whose frame escapes, can keep the
push slot as a dead local assignment of the parameter. A slot also stays where
the compiler spec makes the word at the entry stack pointer a local and a join
takes the address of the slot (`kuna_framejoin.rs (address_joins)`): the joined
pointer would have no object to name (`tests/stages/kuna-carmel-save-slots.xml`).
The same
mechanism (`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(ScopeLocal::mark_not_mapped)`) later excludes an unaliased return-value
staging slot (`funcdata_spacebase.rs (Funcdata::check_unaliased_return)`).

`kuna_savedregisterspills.rs (ActionRestrictLocalSavedLanes)` handles the
split-lane case the exact-width pass cannot see: SLEIGH may represent a
16-byte unaffected register effect, such as Win64 XMM6, as several smaller
unaffected input Varnodes and lower its stack save to `STORE`s. It enumerates
only fully contained lanes whose own prototype effect is unaffected, then
recognizes only direct lane-to-frame `COPY`/`STORE` saves. A candidate must be a
negative local-frame slot with an exact frame address. Overlap checks compare
wrapped interval starts in constant time, including ranges that cross zero.
A raw `LOAD` or `STORE` counts as a stack access only when
`RuleLoadVarnode::check_spacebase` confirms
that P-code input 0 and pointer input 1 resolve to this same stack space; an
overlapping cross-space or unresolved access keeps the slot mapped. An unknown
pointer can designate saved frame bytes even without deriving from this
function's stack pointer. A raw LOAD or STORE therefore needs a bounded frame
address or a literal global address in the default data space; a pointer input
or a pointer reloaded from memory keeps the candidate mapped. Every
overlapping stack-space Varnode output from every opcode must be the exact
candidate save. Every surviving read of candidate bytes, including a
same-lane-looking LOAD or stack-space COPY, keeps the slot mapped. Every direct
call in the function must have complete `unobserved` and `preserves` body
summaries for every candidate byte. Frame-derived pointers may propagate only
through ordinary register/unique temporaries; returning one, storing one as
data, or copying one into persistent/global or stack storage keeps the slot
mapped. A `LOAD` result is the memory's contents, not the provenance of its
address; ordinary disjoint field values may still be computed and returned.
Indirect calls, user ops, unbounded stack addresses, and other overlapping
writes also keep the slot mapped. The conventional restore need not survive
DCE: the motivating P-code has already
removed it, and any surviving read blocks pruning. The action returns before
scanning when both `stackviews` and `stackalias_deadstore` are off, because
calleememory summaries are populated only with one of those options enabled.
With either option on, missing or incomplete summaries still leave direct calls
as barriers. The pass is additive to the old exact-width path and does not
classify positive caller-owned stack homes as private.

An unresolved call-frame offset defers the attempt rather than consuming its
once-per-function opportunity. The action retries on later main-loop iterations
and stops after the first successful restriction, allowing ordinary dead-code
and alias cleanup to finish on the next iteration.

**Reporting the frame vs. reporting the declarations.**
Because the layout is rebuilt from scratch every pass, a slot is only in the
FINAL layout if a stack Varnode for it was still live at the last pass. At -O0
every local is a spill slot, so `RuleLoadVarnode`/`RuleStoreVarnode` convert the
store/load pair into a sized stack COPY, copy-propagation folds it, and dead-code
removal takes the Varnode with it; the slot is then in an early layout and in no
later one. The emitted C is right to drop it — there is no expression left to
declare — but the *frame* still has the slot, and
`decompile_drive.rs (extract_variables)` describes the recovered frame, not the
printed declarations, which is what IDA's stack view and Binary Ninja's variable
list are the analogues of and what decbench's `type_match` metric reads. So
`restructure_varnode` folds each pass's NO_CATEGORY stack symbols into a
per-`Funcdata` union (`funcdata.rs (Funcdata::record_frame_slots)`, first writer
wins because the earliest pass saw the most dataflow standing), and
`extract_variables` appends every recorded offset no parameter or surviving local already covers. Two spellings are
normalized on the way out: a slot the type system never committed to is carried
internally as `xunknown1[N]` and would render as `char[N]` — an element type the
recovery never established — so it is reported as the width-only `undefined<N>`;
and Ghidra's internal `$$undefNNNNNNNN` placeholder for an unnamed symbol is
renamed to its stack-view form `local_<hex>`. The union is recorded
unconditionally (one map insert per stack symbol per pass) and read only by
`extract_variables`: no p-code, no emitted C, so neither structure nor
recompilation can move.

**Reporting an uncommitted byte.** The same distinction
applies one type at a time, to the parameters and surviving stack locals of
sections 1 and 2. A one-byte value the type system never committed to is carried
as a size-1 `TYPE_UNKNOWN`, and the default `realtypes` rendering spells that
carrier `char` — the only one-byte C type that reads as a value, and therefore
the right choice for the emitted C. On a machine-readable surface it is the wrong
one: it asserts an element type the recovery never established, where the
program's own type may as well be `_Bool`, `unsigned char`, a one-byte enum or one
byte of a struct nobody split.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_bytehonest.rs
(exported_type_name)` reports the width instead — `undefined1`, the spelling
Ghidra uses for the same fact and the analogue of IDA's `_BYTE`. The predicate
(`is_uncommitted_byte`) reads the datatype's own metatype and size, never its
spelling, so it behaves identically with `realtypes` off (where the row would
otherwise export kuna's internal `xunknown1`); it is deliberately narrower than
the frame-slot speller above, which also rewrites an array of unknown: size 1
exactly and never an array, because `char[264]` is a buffer whose array-ness is
the honest part of the answer and `undefined264` would drop it. The exported
`size` is the datatype's size, unchanged.

This is the one place where the two surfaces of the same variable disagree on
purpose: the `.c` text says `char a0` and `variables[]` says `undefined1` for the
same parameter. The divergence is the point — the C text is a *rendering* that
must be legal C, while `variables[]` is a *report* of what the recovery
established — so the option changes no p-code and no emitted C, and a consumer
that wants the printer's spelling on both surfaces flips it off.

**Typing a filler slot from its stores.** The frame-slot
union reports a slot with the type the pass that first saw it recorded, and
that pass ran before type recovery committed anything, so at -O0 almost every
filler slot reads `undefined8` while the C body prints the value that lived in
it as `char *`. The value is still in the final function; only the link from
the slot to it is gone.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_slotptr.rs (record_pass)`
runs beside the union at the tail of every `restructure_varnode` and notes, per
exact `(offset, size)`, every value stored into the frame by its durable
identity: the root op that computed it (walked back through COPY chains; an
indirect-creation stands for the call whose output return recovery later
attaches), the function input it came from, or a null constant. It also notes
every stack range any live Varnode touched. Op identities are SeqNums, so the
record is cleared with the op bank on a restart. `extract_variables` then asks
`kuna_slotptr.rs (slot_pointer_type)` for each filler row, which resolves each
store in the FINAL function and reads the type the stored value is declared
with (its HighVariable's declaration type, following the output CAST when the
producing op writes an implied temporary). The row is re-spelled only when
every non-null store resolves, they all agree, the type is a pointer of the
slot's width whose pointee was committed (`kuna_slotptr.rs (admit)`: `char *`,
`T *`, a named libc record, `struct_N *`, `T **` and `void *` qualify; a pointer
to unknown bytes names nothing, and a pointer to code prints as `void *` and in
every measured case came from a constant mistaken for a code address), no
Varnode touched the slot at another offset or width, and the slot overlaps no
other exported row. Scalars are never taken: a width-only `undefinedN` is the
honest answer for a slot whose scalar type is unsettled, and a guessed scalar
would be scored exactly where the width-only spelling is not. The null store is
neutral because `p = NULL; ... p = strchr(...)` is the ordinary shape of a
pointer local. Pinky -O0 `print_entry` shows the effect: `local_1f0` (`pw`),
`local_1e8` (`comma`) and `local_1e0` (the full name) go from `undefined8` to
`passwd *`, `char *` and `char *`.

The type is the one kuna's own C body gives the value, so where the body is
wrong the slot is wrong the same way. A length computed as a pointer difference
that the body prints as `&p[-(long)q]` reports `char *`, and a register variable
that merges an `lseek` result with an `errno` pointer reports `int *` for the
slot the `lseek` result was spilled to. Like `bytehonest` this changes no p-code
and no emitted C; it moves only `variables[]` and the `; stack:` comments
`decompile-project` writes into its `.asm` files from the same rows.

The JSON use evidence is joined after extraction. A scalar high can be matched by
its exact storage, but an array's emitted uses normally belong to smaller highs for
individual elements or to constants representing the aggregate's base address.
When several highs carry the same printed name, `decompile_drive.rs
(high_matches_stack_variable)` therefore admits a stack Varnode only when its full
byte range is contained by the reported variable, and admits an address constant
only when it names the variable's base. Name plus containment prevents a
fragment from a neighbouring frame object from acquiring the array's lines while
preserving aggregate and element uses. A frame local the C shows only by address
on a line (`waitpid(a0,&stat_loc,0)`) adds that line and, when the reference
sits on the instruction that computes the address, that instruction, as chapter
09 describes for
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_localrefs.rs (LocalReferences)`.

**Reporting the declarations outside the frame.** The
sections above report the parameters and the stack frame. At -O0 that is every
local, but in an optimized function most of the locals the C declares live in a
register, in a temporary, or in no storage at all (`int v1; // eax`), and none of
them had a row: a consumer could not read their types, and decbench's
`type_match`, which pairs a ground-truth variable with a reported row by argument
index, then stack offset, then instruction-address overlap, scored every
register-resident DWARF local as a miss. `extract_variables` appends a fourth
section,
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_reglocals.rs
(register_locals)`: the declarations the printer emitted for the function
(`printc.rs (DeclaredLocal)`), in declaration order, minus every declaration whose
printed name a parameter or frame row already carries and every one that is
stack storage. That is a HighVariable bound to a stack Symbol, with only the
address constants of a frame object, or with a stack instance inside a
reported frame row; and a declaration whose storage locations, all those
`option varhomes all` lists, are stack homes (`kuna_varsources.rs (high_homes)`,
over the declared high and every high declared through it), such as a temporary the
printer declares as the copy of a frame slot (`unsigned long *v3; // stack -
0x18` beside the frame row `local_18`). A declaration whose storage merges a
register with a stack piece no frame row covers (a callee-saved spill, the
return-address slot, the slot `_start` pops `argc` from into `rsi`) is
reported here rather than nowhere, while one whose
storage is only stack slots no frame row reports stays unreported rather than
being called a register, so `register` never labels stack storage. Each row has
`kind: "register"`, a null `stack_offset` and `arg_index`, the printed name, so
a consumer joins the row to its declaration line, and as its type the datatype
the declarator spells (`DeclaredLocal::ty`) through the same
`kuna_bytehonest.rs (exported_type_name)` the parameter and stack rows use. For
a scalar that is the printed declarator (an uncommitted byte is spelled
`undefined1`); for an array it is the array type, `char[16]` as for a frame
row, where the declaration line splits it around the name (`char v1 [16]`).
`size` is that datatype's size. Because the rows are
read off the printer, they exist only when `extract_variables` follows the
`print_c` of the same function: the printer stamps its declarations with the
function's entry (`PrintC::declared_entry`), each declaration keeps the
HighVariable it declares and the name the naming pass gave that high, and a
mismatch on either yields no row rather than one from another function.

The evidence is the same markup provenance the other rows carry, resolved
through the declaration instead of through storage or name:
`kuna_reglocals.rs (DeclarationHighs)` collects the declared HighVariable and
every HighVariable the printer declared through it (`PrintC::declared_through`:
collapsed pieces, Symbol duplicates and group members that print under the same
name), and the row's `line_numbers` and `addresses` are those of the lines that
reference any of their instances. Restricting `addresses` to the ops that define
or read the instances was measured as the alternative and scored slightly worse
(7 fewer perfect functions over the 444 slices below), so a register row's
addresses mean exactly what a stack row's do.

`kind` is not a stored field: a row is `arg` when it is a parameter, `stack` when
it has a frame offset, and `register` otherwise (`decompile_drive.rs
(VarInfo::kind)`), so the batch workers' wire format carries it unchanged. The
option moves no p-code and no emitted C, and the two consumers that read
`variables[]` as the frame keep their output: `decompile-project`'s `.asm`
variable comments list parameters and frame rows only, and the callee-first
redo check (`same_arity`) compares frame rows, so a redo that moves only the
register declarations is accepted or refused exactly as before. Over the
campaign's 444 x86-64 decbench slices (10,748 scored functions) the option moves
4,344 register-resident ground-truth locals from missed to correctly typed and
2,988 to matched with a different type, and 268 stack-located and 5 argument
ground-truth variables that were missed are now matched correctly by address
overlap. 53 previously correct matches are lost to a new row; 205 functions
reach a perfect score, none leave it, 2,207 improve and 10 get worse.

**Typing a frame slot as the local the C declares in it.** A frame-layout
filler row (the third section) is a slot an
earlier restructure pass recovered and the final one no longer binds to a
stack Symbol, so it is spelled by width: `local_c undefined4`. At -O0 the value
in such a slot is usually a printed local that merged a register with its
spill, `char *v1; // r0 | stack - 0xc` under `option varhomes all`. The filler row keeps its frame name, offset and size and takes the
type the C declares there, from
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_slotreport.rs
(covering_type)`. The candidates are the printer's declarations for the
function (the same `DeclaredLocal` list and naming check `reglocals` uses)
whose declared type is as wide as the slot and one of whose storage homes
starts at the slot's offset with that width. The homes are exactly those
`option varhomes all` lists (`kuna_varsources.rs (high_homes)`, through
`high_stack_homes`, which keeps each stack home's width), over the declared
high and every high declared through it, whatever the storage comment prints:
a slot a local only spills to is still that local's storage; `DeclaredSlots` indexes them once per
function. One candidate types the slot. Several type it only when they all
spell the same type, which is one source value the recovery split into
several declarations (`int v1; // eax | stack - 0x38` beside `int v2; // eax |
edx | ram 0x404040 | stack - 0x34 | stack - 0x38`); when they spell different types the slot
keeps `undefinedN`. A declaration that lists the slot at another width is not a
candidate: it neither types the slot nor stops a same-width one from typing
it, since refusing the slot whenever such a declaration also lists it was
measured and lost more matches than it saved. The type is spelled by
`kuna_bytehonest.rs (exported_type_name)`, so an uncommitted byte the printer
renders `char` is still `undefined1`, and a slot whose candidate is a one-byte
integer or `bool` keeps `undefined1` too (`byte_scalar`): the type system's
byte types are its default for any byte it computes with, and the program may
hold the same byte as `_Bool`, `char` or `uint8_t`, which is the reason
`bytehonest` reports a byte by width. A slot typed this way is not re-spelled
by `slotptr`: the declared type takes precedence over the pointer type
`slotptr` reads off the stores into the slot. The rows stay the frame's:
`reglocals` still reports the declaration as its own `register` row when it
did before, and no row is added or removed, so a consumer matching the frame by
offset and the declarations by name sees the same rows as before with one type
filled in. Folding the slot into the declaration's row instead (one row under
the printed name, with the slot's offset) was measured as the alternative and
lost the register row's own matches. The second section follows the same rule
for a frame Symbol whose own type the recovery left uncommitted
(`kuna_slotreport.rs (declared_type)`): when the C declares it under its own
name at a type of its width other than a one-byte integer or `bool`, at the
Symbol's offset, the row reports that type, whatever it is. That includes
`undefinedN` when the C prints the Symbol so: a row that spelled the Symbol's
own uncommitted type as `unsigned int` reads `undefined4`, as its declaration
does. The option changes no p-code and no emitted C. The rows it types reach
the `variables` array of `--json` (`decompile-all` and `decompile`) and the
browser decompiler, and the `; stack:` header lines of `decompile-project`'s
`.asm`; the `.c` and `.h` files are unchanged. The index is built for every
function `decompile-all` decompiles, text mode included, unless `--no-vars`
skips the variables. It costs a few tenths of a percent at most: against
main, -0.08% CPU with `--json` and +0.33% in text mode, where an identical
build of main measured +0.10% and -0.03%. Over the four decbench sets of the type campaign (ARM
firmware, opt96, opt96b and the 444 x86-64 slices) it turns a net 468
stack-local matches from wrong to right, most of them a `float` or a pointer
that `undefinedN` cannot match by width; 10 functions reach a perfect score and
2 leave it, 327 improve and 13 get worse, each of the worse a slot the C
declares a pointer where the source has an integer.

**Splitting a frame row at the locals the C declares inside it.** The frame
layout reports a slot at the width an early pass saw,
and a span that layout merged (several spills side by side, or a buffer and
what follows it) reaches the rows as one `undefinedN`: `local_18 undefined12`
although the C declares `double v1; // stack - 0x18 | ...` at its start. Such
a row is cut at the homes of the printed
declarations lying wholly inside it, from
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_slotsplit.rs
(split_rows)`. The homes are the `DeclaredSlots` index `slotreport` builds
(`kuna_slotreport.rs (homes_within)`): a declaration's stack homes at its
declared width, over its high and the highs declared through it. Each declared
piece takes the type its declarations spell (`kuna_slotreport.rs
(piece_type)`): their common type, `undefined1` for one-byte integers or
`bool` (the `bytehonest` reasoning), `undefinedN` when they disagree. Each gap
between pieces stays `undefinedK` at its own offset and width; the piece at
the row's start keeps the row's name, the others take the frame's name for
their offset. A row of a scalar's width (1, 2, 4 or 8 bytes) may be one value
the type system narrowed, an `int` spilled whole and printed as `unsigned
short`, so it splits only at a pointer or floating-point declaration; a row of
any other width is never one scalar's slot and splits at every declaration
inside. Splitting the scalar-width rows at their narrower integers too was
measured: it turned 159 more matches right and 119 that were right wrong, the
width-only row having matched a source `int` or `long` the C narrowed. A row
is left whole when two of its pieces would overlap. The rows are cut in order,
and the offsets every row starts at, and every piece already cut, are taken: no
piece or gap starts at a taken offset, and a gap ends at the first taken
offset inside it, so two overlapping width-only rows never both report a piece
at one offset and a gap never runs over a row that starts inside it (it can
still run over one that starts before it, such as a `struct stat` Symbol
spanning the filler row). When a gap stops at a taken offset, the bytes past
the row that starts there are no longer reported: dexter -O2 `_entryPoint`
reports 172 bytes of its frame instead of 196. Only rows still
width-only are split: a row `slotreport` or `slotptr` typed keeps its type.
The pieces are ordinary frame rows, so the use evidence of the storage they
now name (`CodeProvenance::apply_to_variables`) attaches to them as it does to
any stack row. Every piece after a row's first is marked `split_piece`. The
callee-vote redo check keeps a redo only when its frame rows match the first
decompile's by count
(`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs (same_arity)`),
and it counts rows without the mark, so the split, which follows the declared
types a redo may change, never decides which C is kept. The option changes no
p-code and no emitted C; the rows reach the same surfaces as `slotreport`'s
(`--json`, the browser decompiler, the `; stack:` lines of
`decompile-project`'s `.asm`). Over the four decbench sets of the type
campaign it turns a net 738 stack-local matches from wrong to right: 503 to a
typed piece and 240 to a width-only gap the metric credits by width, against
5 it turns wrong. 125 functions reach a perfect score and none leave it, 711
improve and 4 get worse. In two of those (`sshsk_load_resident` in ssh and
ssh-add) the matcher pairs a source `long` with an `int *` piece that comes
from a printed declaration's stack home, a claim already wrong without the
split; in u-boot `ubi_resize_volume` it pairs a 4-byte `int` with an 8-byte
width-only gap; in u-boot `fdt_setprop` it pairs a register local, matched
right before, with an `unsigned int *` piece by address overlap. The fifth
wrong match (u-boot `erase_worker`, again an `int` paired with an 8-byte gap)
is in a function that improves overall. Against main, it costs +0.86% CPU and +0.47%
wall time with `--json` and -0.28% wall time in text mode, where a separately
built copy of main measured +1.01%, -0.93% and -1.21%.

**Which offsets are frame.** The local
scope's window is the prototype's local range plus its parameter range, and
`MapState` then clears the parameter range back out, so only the local range
can hold a restructured symbol. Both ranges are the model's, read from the
compiler spec (§4.1); with the option off they fall back to the defaults, under
which the Win64 home area (stack 8..39) and the MIPS o32 backup area (0..15)
are parameter space. There a home slot is never a local: its store and its
escaping address print as two variables, `v1 = …; consume(&Stack0000000000000018)`.
With the spec's ranges the escaping address makes the slot an open range up to
the end of the home area, the `code *local_res18 [2]` the stock decompiler
prints, and a spill there that nothing reads is a dead local store.

**An address-taken slot no parameter claims
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_paramareaslot.rs`, always
on).** Clearing the parameter range out of `MapState` leaves every slot there to
a parameter symbol, so a slot the final prototype does not claim had no symbol
at all. That is an incoming stack slot past the recovered parameters which the
function uses as scratch, typically as an out-parameter it hands a callee: the
`PTRSUB(spacebase, #off)` that takes its address printed as raw storage while
its reads and writes printed as a separate, never-assigned variable,
`fill(a0,0,0x10,&Stack0000000000000038); v1 = *(code **)(*v2 + 8);`. Once
`ActionInputPrototype` has fixed the prototype, `name_local_highs_angr` maps
each such slot as a local, right after `link_proto_params` and before any high
is named. A slot qualifies when a stack `PTRSUB` resolves to it and every use of
every such address hands it on whole, as a call argument or as a stored value
(an address that feeds arithmetic or a comparison indexes an object whose extent
the slot's own accesses do not show, such as an `fd_set` walked a word at a
time). The slot must lie in the parameter range and in the local scope's window,
no symbol (a parameter's included) may overlap it, and some Varnode starting
there must be defined or read by an op other than an `INDIRECT`, so the body
prints it. Every variable holding such a Varnode must take its name from the
slot: its name representative is stored there, so the naming walk binds it to
the new symbol rather than to a register it was merged with. It must also keep
its declared type: a variable with no symbol is declared at its merged type
representative's type, a mapped one at its first address-tied member's, and a
slot whose variable would switch between the two (a register-merged value that
holds a string in one place and a `re_pattern_buffer *` in another) stays
unmapped. And the slot must be one scalar: no Varnode straddles either end of
it, and no other Varnode or other referenced address starts inside it. Two
`int`s initialized by one 8-byte store and passed as `&optval, &optlen`
therefore stay unmapped rather than becoming one 8-byte local with a reference
into its middle. The test sees only the body's own accesses, not the callee's:
a record whose other fields only the callee touches, or that the body writes
one field at a time with each store ending where the next begins, maps as its
first field (a `struct timeval` filled by two 8-byte stores before `select`
maps `tv_sec`, and `tv_usec` keeps its own name). The symbol is as wide as the widest Varnode starting there and
takes the declared type of the one variable stored there when that type has the
same width (otherwise it is an `undefined<N>`), so the reference and the
accesses bind to one name, `&v2` and `*v2`, and `variables` reports the slot. A
variadic prototype maps nothing: its unclaimed slots are the variadic arguments,
and `va_start` takes the address of the first one as the start of the overflow
area (printed from the CFA on System V x86-64), not of a scratch local. The
decision waits for the final prototype because during `mainloop` the parameter
list is not yet known, and mapping the slot then would claim a stack parameter's
storage as a local. A reference to the start of an object whose accesses all lie
past its first byte (the callee fills a record, the body reads only a later
field) maps nothing: there the reference keeps its storage name, as an open
range in the local frame keeps its own.

On Carmel, entry `sp` points to one free local DATA word (stack bytes 0–1),
below the saved return address and arguments. If that word lacks a symbol,
`kuna_carmelstack.rs` requires one address-tied, written, non-input variable
occupying exactly the word, with no other storage or overlapping owner. Every
address of the word must reach a word store through the DATA pointer.
Word loads through the same address are allowed, as are copies, same-width
casts and joins. Indexing, other widths and escaping addresses do not qualify. Before naming, `kuna_paramareaslot.rs` maps the
word with its recovered type: signed, unsigned or unknown of exactly two bytes.
`&slot` and direct accesses then share a symbol even after a rename.

When a joined pointer below entry `sp` accesses a whole DATA word at both
`p` and `p[-1]`, `kuna_framejoin.rs` includes consecutive whole words below
`p` in the same array. The pointer still names the original element. A gap,
a partial word or a different pointer cannot extend the descending run.
A tentative stack argument does not displace the caller's entry-word save
when a later load can reach that word through a pending stack pointer.
The save stays live even if the final call no longer takes the argument.

**RangeHint gathering.** Each `mainloop` pass,
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionRestructureVarnode)` rebuilds the frame layout from scratch:
`funcdata_spacebase.rs (Funcdata::restructure_varnode)` clears the unlocked
auto-recovered stack symbols (a stale early-pass symbol must not outvote the
current Varnodes) and fills a `varmap.rs (MapState)` with typed hints — one
`varmap.rs (RangeHint)` per source:

- `funcdata_spacebase.rs (Funcdata::gather_varnodes)` — a *fixed* hint per
  live stack Varnode, from its current data-type. One that only its own parts are
  read from gives none, so a record that is copied whole and then changed in a
  member became a local for each part. Kuna gives it one where a call gets the
  address of its start and a part is read after the call
  (`kuna_copiedrecord.rs (fills_parts)`): the callee may set the other members, and the
  C read them as they were before the call. It asks for a record that the function got
  in one piece, because a slot that only callees fill may be an array, and so may one
  whose first bytes are a constant;
- `funcdata_spacebase.rs (Funcdata::gather_open)` — an *open* (array-like)
  hint per pointer into the stack found by the alias checker; if the pointer
  arithmetic had an index Varnode, at least indices [0,3] are assumed
  (`min_items` 3). The same routine then walks the heritage LOAD/STORE
  guards (chapter [03](03-ssa-and-simplification.md)):
  `funcdata_spacebase.rs (Funcdata::add_guard)` turns each guard whose range
  the value-set refinement locked into an open hint
  at the guard's minimum with the **real** index bound,
  `highind = ((max - min) + 1) / step - 1` — upstream's only hint source that
  can push an indexed array's extent past the [0,3] fallback (an unrefined or
  step-less guard contributes nothing, and an unlocked-but-stepped one
  contributes the same [0,3] floor; kuna's `arrayextent` below adds two more).
  This is what keeps element 4+ of an indexed stack array inside the array
  instead of splitting off as a separate, never-assigned scalar when
  `RangeHint::attempt_join` compares distance against `highind`;
  An address at the edge of the frame may be typed as a pointer to more bytes than
  the frame has left there, such as `&slot` four bytes below the return address as an
  `int8 *`. No variable of that type fits, and the reference printed as an undeclared
  `&Stack…`. Its type is then left out of the hint (`varmap.rs
  (MapState::sticks_out)`), so the bytes up to the edge become an untyped variable
  (`tests/stages/kuna-edgeofframe.xml`).
- `varmap.rs (MapState::gather_symbols)` — a hint per already-mapped Symbol
  (locked ones carry the `TYPELOCK` flag).

Fixed hints, record flow and symbol synchronization read the stack space's
contiguous run in the location tree. The run matches the space index, covers
both offset zero and the maximum offset, and preserves location order within
each group of Varnodes at the same address and size. Fixed hints compare
marker inputs at their borrowed addresses. The active-read test walks
the Varnode's readers directly and stops at the first active use, skipping
same-storage markers, same-storage PIECE inputs and SUBPIECE operations.

The parameter range from the prototype is subtracted from the analyzed range
up front (`varmap.rs (MapState::new)`), so parameter recovery (chapter 04)
owns that region. **Unused hidden-return slot** (always on, kuna): a
`storage="hiddenret"` stack entry is left out of that range when nothing says
the function takes a hidden return pointer
(`funcdata_spacebase.rs (local_param_range)`): no recorded hidden-return
input, no output in indirect storage, no input Varnode read from the slot,
and no ordinary stack entry sharing it. SPARC V9's 64-bit cspecs place the
entry at stack `0x7ef..0x7f6`, inside every function's own frame, and
upstream's clearing drops the locals there: a buffer at `fp+0x7f5` passed to
a call prints as an undeclared `&Stack…` and its reload reads the value from
before the call.

**The layout decision** (`varmap.rs (ScopeLocal::restructure)`). Hints are
sorted by the *output-determining* comparator — signed start, then size
(small first), then range type (`fixed < open < endpoint`), then flags, then
array-index bound; the data-type is deliberately *not* part of the sort key
(`varmap.rs (RangeHint::compare)`), and equal-(start,size,flags) runs collapse
to the most specific type (`varmap.rs (MapState::reconcile_datatypes)`). A
sentinel `endpoint` hint bounds the walk (`varmap.rs (MapState::initialize)`).
Then a single sweep unions intersecting hints (`varmap.rs (RangeHint::merge)`)
under a fixed conflict policy: can the two types *line up* (one is a
component of the other at the right alignment —
`varmap.rs (RangeHint::reconcile)`)? The walk descends the larger type's
single component path until the align size no longer exceeds the smaller
hint's, and the types line up when the two align sizes then match. A union
has no single component path, so it lines up when any member whose extent
covers the smaller hint does, with the member's array/structure components
followed down to a boundary that starts exactly at the hint's offset (a
float at either element of a union's `float[2]` member lines up; one at a
misaligned interior offset does not). If yes, prefer the type-locked, then the
fixed-over-open, then the larger-fixed, then the more specific type
(`varmap.rs (RangeHint::preferred)`). If no, and neither is locked, the merged
range *concedes*: it becomes a fixed unknown-typed blob of the union size (or
a 1-byte open range if that size isn't 1/2/4/8). Two locked types that cannot
reconcile are the hard failure ("Overlapping forced variable types" — the
user pinned contradictory truths); a lock beaten only by position discards
the other hint entirely. Non-intersecting neighbors may still *join* into one
array when an open hint's element type and alignment continue
(`varmap.rs (RangeHint::attempt_join)`, including absorbing constant-only
COPY ranges). Every surviving range becomes a Symbol in the local scope
(`adjust_fit`/`create_entry`), and `funcdata_spacebase.rs
(Funcdata::sync_varnodes_with_symbols)` paints the resulting
`mapped`/`addrtied`/`addrforce`/`nolocalalias` flags (and, in the final sync
only, data-types) onto the Varnodes. A value that several locals cover (a
4-byte store into one half of an 8-byte slot that `push rax` wrote) gains
`nolocalalias` only where each of them has it and no address handed out lies in
a gap between them (`varmap.rs (ScopeLocal::is_unaliased_throughout)`):
upstream takes the flag of the first, so a call given the address of the upper
half did not touch the value, and the store was removed as dead. Unmapped locations gain `nolocalalias`
only when the caller enables alias checking and the local map proves the
location unaliased. The first restructuring pass disables this check;
later passes and the final sync enable it. After `fullloop` exits,
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionMappedLocalSync)` runs that final data-type-updating sync once; its
failure mode is tolerance, not an abort — the layout keeps the conceded
unknowns (upstream additionally emits a "Could not reconcile some variable
overlaps" warning header; kuna stubs that diagnostic).

**A libc record gives up a slot it shares (`libctypes`).** The line-up test
asks about width and alignment, never kind, and lets a struct take any integer
inside it as a partial view. A fieldless shell has no components, so before
`libctypes glibc` laid records out a shell took nothing that did not line up. A
record the table lays out has a component at almost every word, so a compiler
that reuses one frame slot for two objects of disjoint lifetimes hands the
slot to the record. man2html `scan_request` stored an array of `char *` as
`buf[0].st_ino = ...`, coreutils `dd` read the `struct stat` that `ifstat`
fills as `v103.sa_mask.__val[2]`, and the new prototype slots did the same to
records the image's DWARF defined: kmod `do_modinfo` and e2fsck
`ext2fs_get_device_size2` hand one buffer to `uname` and to `stat` or
`ext2fs_fstat`, and it was declared `utsname`. With `libctypes` on
(`MapState::libc_records`, set from `ArchContext::libctypes` in
`funcdata_spacebase.rs`), `MapState::initialize` calls
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_libcslot.rs
(release_shared)` once, after the sort and before `reconcileDatatypes` settles
the hints at one offset on one type, and never picks between two readings.

A hint of a record the table laid out (the record or an array of it,
`TypeFactory::kuna_libc_layout`), or of any libc record under a name the tables
gained with their layouts (not in `NAMED_BEFORE_LAYOUTS`, whoever defined it),
is released when a hint overlapping it does not sit on its members (`fits_by`), or
when a call takes an address inside it as a struct that is not one of its
members (`claims`, gathered per alias base in `gather_open`: the declared
parameter's pointee, the pointee the callee's own decompile states through
`protoorder`, or the record a parameter that stays `void *` takes as a pair,
`RECORD_PAIR_PARAMS`: `utimensat`'s and `futimens`'s `timespec[2]`, `utimes`'s
`timeval[2]`, so coreutils `install`'s `install_file_in_file` does not store
the times it hands `utimensat` into `buf.st_dev`; when no type of the image has
that record's name, no record laid out there holds one as a member, and the
pair claims the slot all the same, `Claim::Pair`: nothing else in dpkg names
`timeval`, and `tarobject` stored the pair it hands `utimes` and `lutimes`
into `buf_3.st_dev`), or a parameter takes it as a scalar wider than a byte
where no member of that kind and width starts (`takes`), whether declared or
stated by the callee's own decompile: dash's `redirect` hands the `stat64`
buffer to `pipe`, whose `int *` is two descriptors, not `st_dev`, and
gnulib's `make_dir_parents` in coreutils `mkdir` and `install` hands the slot
`stat` fills to `savewd_chdir`, whose decompile states its `int
open_result[2]` as `int *`, and passed the descriptor it filled as
`(unsigned int)buf.st_dev`.

Otherwise the record keeps the slot only on evidence that ties it to a call
that takes it by name (`untied`), and gives it back on anything less. Such a
call claims the record inside the slot, or claims a record that holds it as
the member where the slot starts (`by_name`: `stat` takes the `struct stat`
whose `st_mtim` the function hands a helper). With no such call the slot is
given back. Every other call that takes an address inside the slot must lie
on a path through such a call, before or after it (`path`, searched over the
basic blocks by block index and op order): a hand-off, which is a parameter
nothing types (`Claim::Untyped`: not declared, and the callee's own decompile
states no pointer to a struct there), a declared `void *` or byte pointer
(`Claim::Bytes`: `read`, `memcpy`'s destination), one the callee only reads
(`Claim::Reads`: `write`, `memcpy`'s source, `kuna_arraysize::only_reads`), a
struct of the program's that the callee states, or any claim that overlaps
the slot. A byte pointer where a string or struct member of the record
starts, or inside a string, copies that member and is no hand-off
(`opens_a_member`: `strncpy(ut.ut_line, ...)`, `memcpy(&act.sa_mask, ...)`).
Every escape of an address inside the slot other than as a call's argument
must lie on such a path too: `claims` follows copies, casts and joins of the address
outside memory, and a copy into memory, a store of the address itself, a
return or any op but a load, a store through it, a comparison or an offset
escapes it; an address at a variable index escapes whatever takes it.

A call that takes the record by name either reads it or only fills it. It
reads it where the callee takes the record as input or in and out
(`READS_THE_RECORD`: `mktime`, `sigaction`'s `act`, `setrlimit`, `select`'s
sets, `nanosleep`'s request, `poll`, `strftime`'s `tm`, ...), for a record
every call reads (`READ_BY_EVERY_CALL`: `FILE`, `DIR`, `mbstate_t`, ...), and
for a pair of `RECORD_PAIR_PARAMS` (`Evidence::reads_record`). Any other call
only fills it (the `stat` family, `getrlimit`, `gettimeofday`, `getrusage`,
`uname`, `localtime_r`'s result, `sigaction`'s `oact`): it overwrites what the
slot held, so it ties nothing that reaches it. Then each of the function's own
reads and writes of a frame value that overlaps the slot must be tied to such
a call through the frame's values. Once all frame hints have been gathered,
`MapState::libc_wants_flow` requires both a typed claim and an unlocked
hint for a libc record with members or an array of such records. The check
excludes records that a previous pass released at the same offset, just
as `release_shared` does. Only then does `libc_flow` build the value graph
in `MapState::libc_seen`. Each frame Varnode is a
call's or a store's indirect effect on what the slot held before, a join, a
write with the values it updates, or an input. A value of the function's own that copy propagation
moved into a join is a write on that edge (`libc_join_input`). A read is tied
when the value read came from such a call's effect, filling or reading, past
only calls that take no address of those bytes, or from a tied write; when it
goes on to a call that reads the record (`sscanf` fills members of a `tm` the
function reads and `mktime` takes); or when nothing in the function wrote or
filled it and it is read before a call that reads the record and not in a
loop with it (sysvinit's `parsetm` copies the whole `tm` before `mktime`). A
read is never tied around a loop it is in: a join's value that comes in over
a loop's back edge (`back_edges`, a depth-first walk from the entry block,
recorded per join as `Evidence::carried`) counts only for a read outside that
loop (`components`, the blocks' strongly connected components, so a loop
nested in another counts as the outer one), and a value read reaches no call
in a loop whose back edge it took. `record_carried` checks one join at
a time. Any forward arrival excludes that value from the carried list.
The join retains all inputs in predecessor order for the flow walks.
A write is tied when it updates a tied value (`st.st_mode &= 0777`, a store folded into a call's effect, `s0x58 =
u0x1000005b [] call`, included), when the effect of a call that reads the
record takes it in, or when its value reaches such a call before any other
call that takes an address of those bytes (`sigaction` takes the record a
`memset` cleared before the writes), around a loop included (openssh's
`bandwidth_limit` copies `rm` into `ts` before `nanosleep (&ts, &rm)` runs
again). A load or store through an address inside the slot, which no frame
Varnode shows (`Evidence::through`, from `claims`), is tied the same way: a
load when a call that takes the record reaches it around no loop the load is
in, with no other call taking those bytes between, and a load or store when
it reaches a call that reads the record past no call that fills those bytes
other than as the record's own member (an inlined `memset` before
`sigemptyset (&act.sa_mask)` and `sigaction`, openssh's `ssh_signal`); a load
does not reach the call around a loop the call is in. When an address inside
the slot escapes, any call or store may write it, and no value passes one. A
record a call fills and the function reads, updates or builds for a call that
reads it keeps its members: dpkg's `tarobject` reads the `stat` that `lstat`
fills, and dash's `init` compares the `st_dev` and `st_ino` of two `stat64`
records. Anything else prints at byte offsets as before the layouts: words
that `memcpy`, `read` or a function of the program fill in the slot and the
function then reads, a pair built in it and handed on through a pointer a
branch picks, a struct member or a variable element, a pair read back at a
variable element, a pair written or filled on the turns of a loop that
`fstat` does not take, and a pair written before `fstat` (fixtures
`libctypes_shared_x86_64` and its clang build, where clang printed
`buf.st_dev = v4;` for the loop counter it stored in the pair). Stripped of
debug info, tar's `set_stat` builds the `timespec` pair for gnulib's
`fdutimensat` in the slot `fstat` fills, which printed as `buf.st_dev = ...;
buf.st_ino = ...`, and `dump_file0` builds the key it hands `hash_lookup`
there. The rule costs members where the evidence does not reach: a slot that
holds both the record and another object is given back whole
(`make_dir_parents` reads the `st_mode` that `stat` filled at its offset),
gnulib's `mktime_z` reads members of its `tm` back after handing it to
`save_abbr`, bash's `ulimit_builtin` hands the words of its `rlimit` slot to
its own `get_limit` on paths no `getrlimit` or `setrlimit` is on, and its
`time_command` zeroes the `rusage` and `timeval` that `getrusage` and
`gettimeofday` filled, on its POSIX path, before handing them to
`difftimeval`. A write into a member that no call reading the record takes
cannot be told from another object's: readline's `rl_set_signals` and
`rl_clear_signals` clear the `sa_mask` and `sa_flags` of the record
`sigaction` then fills as `oact`, df's `filter_mount_list` stores
`me_dev` into `buf.st_dev` where it calls no `stat`, setfacl's `restore`
stores the owner it will set into `st_uid` and `st_gid`, and an inlined
`memset` or copy of a whole `struct stat` before `lstat` or `stat` fills it
leaves the record at offsets. A struct of the program's that a callee
states is the record seen through the callee when each of its members sits
on the record's (`lays_on`: gnulib's `mktime_z` hands its `tm` to
`save_abbr`, which the callee's decompile types as a struct of its own), and
claims nothing, though it is a hand-off for the rule above.

Two things the rules above read are not the program's. Where two calls that fill
the record join (`h ? FindNextFileA(h, &fd) : FindFirstFileA(dir, &fd)`) and the
function reads members after the join, the merge copies a member's value out to a
temporary and back into the slot (`u = s0x120; ... s0x120 = u`), and may give a
call's effect the copied-out value as what the slot held. The copy back is no
write of the function's own (`gather_varnodes` skips a COPY that
`libc_copied_back` traces to the same bytes, as `libc_flow` already did), and a
call's effect whose input is the slot's value copied out holds that value
(`Def::Call` names the frame values it came from, through a join when there are
several). And a call that takes the record by its name takes it whole, so another
of its parameters that points inside the record is handed the record, not an
object the function built for it (`VirtualQuery(&mbi, &mbi, sizeof mbi)` after the
members are cleared). Before, the find loop printed `char FindFileData [320]` read
through casts (`FindFileData[0x2c] == '.'`) and `(WIN32_FIND_DATAA *)FindFileData`
at each call, and the cleared region printed as eight scalars; both are now one
record read by member. Both corrections hold for every table's records; the ELF
programs swept print the same. `tests/stages/kuna-sdkrecord.xml`.

A hint sits on the members when it starts where a member starts: a pointer on a pointer member of its own width, a float on a float, a
struct on a struct member of its width whatever the two spellings
(`act.sa_mask`, the table's `sigset_t`, is DWARF's `__sigset_t`). An integer
may start on any member but a pointer, because a copy or a zeroing store
spans several, and on a later element of an array only within that element.
Inside a scalar member only a byte test fits, typed or not (`testb $0x8,
st_mode+1`). Four bytes read at `sysname[0x18]` are no part of the string,
the high half of `st_ino` is no part of a `stat` (e2fsck's
`ext2fs_add_journal_inode3` writes an inode into its `stat`'s slot), and an
`int` read where `gr_name` is is no `char *` (rsyslog's `nvlstGetParams`). A record of an older
name handed to the slot only through a parameter the tables gained with their
layouts (`OLDER_RECORDS_GAINED_WITH_LAYOUTS`: `select`'s `timeval *`,
`pselect`'s and `ppoll`'s `timespec *`, `strptime`'s `tm *`, all `void *`
before) is asked about in the same way, since no slot held it there before:
sysvinit's `segv_handler` hands one frame word pair to `setrlimit` and to
`select`, and keeps the two `unsigned long` words it had. Any other record of
an older name that the image's DWARF or the program defined held its slots
before the layouts and keeps them, and what shares one with it is left to the
upstream merge as before: cp's DWARF `struct stat` keeps `copy_internal`'s
slot, tail's keeps the buffer that `poll` also takes, bash's `timeval` keeps
the one `getrusage` fills, and shadow's `newusers` keeps the `spwd` it shared
with `passwd`.

A released hint, and every such hint overlapping it, takes what its slot had
before the layouts (`release`). A name the tables carried, handed over where
they declared it then, was a fieldless shell, and the hint takes such a shell again
(`TypeFactory::kuna_record_shell`: the record's name, width and alignment, no
members, an id above the ids the name's own types take so a lookup by name
still finds the record). It merges as the shell did, the frame words inside a
symbol of it are typed as partial pieces as before, and it prints under the
record's name: gzip's `treat_file` keeps `sigset_t v51` for the buffer that
`sigprocmask` and `fdutimens` share, where an array of unknown bytes had read
a neighbour's `v50[len_3 - 1]` as `v51[len_3 + 0x7f]`, and coreutils
`pathchk` keeps `stat buf` beside the `mbstate_t` that `mbrlen` takes at its
address. `ActionSetCasts` passes the shell's address uncast where the record's
pointer is asked for (`passes_as_its_record`), since C spells both
`struct stat *`, so the export reads `lstat(arg,&buf)` as before. A slot one
`restructure_varnode` pass gave back stays given back in the passes after it
(`Funcdata::libc_released`, keyed by offset and record name): once the slot
is the shell, the other object's words are mapped as its pieces and no longer
show as hints, and the next pass would lay the record out again (e2fsck's
`ext2fs_add_journal_inode3` wrote its inode into the halves of `st_dev` and
`st_ino`). Any other
was `void *` in the prototype, so an open hint becomes the
unknown byte an untyped address leaves (e2fsck's buffer is the `char name[24]`
and the separate `st_mode` and `st_size` locals it was), and a fixed hint
keeps its width as unknown bytes. A type-locked hint is never touched. With
the option off, or in a slot holding no libc record, nothing changes.

The slot's address keeps the type one call gave it, and the other call reads
it without a cast when its parameter is not locked. Where the callee's own
decompile states a pointer to a record the tables named only once they had
layouts (`stat64`, `utsname`, ...), the callee declared `void *` there before,
which any object pointer converts to; a pointer to another type does not
convert to the record's in C. `ActionSetCasts` asks
`kuna_libcslot::stated_record_cast` for such an argument and casts it to the
stated pointer, so e2fsck prints `ext2fs_fstat(fd,(struct stat64 *)(utsname
*)name)` and the export compiles where it did before.

**A Windows record keeps its slot on a little more (`wintypes`).** A record of the
Windows API table (chapter 01) is held to the rules above, with what C programs do
to such records admitted as theirs. A `memset` or `rep stos` of a constant length
from inside the record is a store of those bytes, not a hand-off of the address
(`kuna_repstring::access_through`). A store is the record's initializer when it
reaches a call that takes the record with nothing reading it on the way, though the
call only fills it (`STARTUPINFOW si = {0}; GetStartupInfoW(&si)`), or when nothing
reads it and no other call takes it before another store replaces it
(`WNDCLASSEXA wc = {0}; wc.hCursor = ...`) (`Flow::initializes`), or when it meets
the filled record at a join (`if (w) GetWindowRect(w, &rc); else rc = work;`)
(`Flow::joins_a_fill`). An address sits on an integer member declared as wide as a
pointer (`ULONG_PTR`, `LPARAM`, a `CONTEXT` register), and an integer of a pointer's
width on a handle. The address of a record kept in a member of another that points at
such a record is that record's by name, as a call's argument is
(`ExceptionInfo.ExceptionRecord = &record`, `kuna_libcslot::kept_in`); one pushed for a
later call is taken as that call declares it (`pushed`); and one XORed into the frame
cookie is no escape. On the other side, an integer as wide as the whole record gives the slot back: a `FILETIME` a 64-bit
program uses as one number stays that number, and the call casts its address.

**One object, not a few (`kuna_arraysize::single`).** An open range runs to the next
hint, so a `RECT` with twelve spare bytes behind it was `RECT [2]`. Where the range's
type is a Windows record or typedef, no index, stated count or access reaches past the
first element, no loop advances its address (`for (p = rcs; ..; p++) GetWindowRect(*h++,
p)` keeps the gap; `gather` traces where a Windows object's address goes even where no
call states a count), and the gap holds fewer than five, the object is one element; and the
zero stored at an address the function takes too (`DWORD64 base = 0, frame = 0;`) is
not the first object's next element (`varmap.rs windows_object_apart`). A
`DWORD [1024]` buffer, whose gap holds many, stays an array. Byte and character
types are left alone. Both rules ask only about types of the Windows table, so no
other output changes. `tests/stages/kuna-wintypes.xml`.

**Mixed-width indexed integer storage.** A fixed integer read can name only
part of an indexed element: a loop may write six eight-byte cells and then
read the two four-byte halves of the last cell. `RangeHint::can_join_piece`
keeps such a hint in the open array when both types are unlocked plain
integers or unknowns, the complete read lies inside the array's existing
minimum byte extent, and it does not cross an element boundary. The same
check in `reconcile` handles a partial read inside the first element instead
of conceding the indexed storage to a scalar blob. Pointers, floating types,
aggregates, locked types, and reads beyond that extent do not gain this
compatibility.

When an overlapping hint selects a different integer element width at the
same base, `RangeHint::absorb` carries the old index bound through bytes:
the new minimum count is
`ceil((old_highind + 1) * old_align / selected_align)`. It never reduces an
existing larger bound. Otherwise selecting four-byte elements for an
eight-byte indexed store can silently halve the covered storage and detach
the tail reads into never-assigned locals.

This preserves a minimum footprint, not the original source declaration's
capacity. The existing frame-window and next-object boundaries still close
the array; padding may remain part of its inferred capacity. Dynamic stack
allocation and source VLA reconstruction are not added by this rule.
`decompiler/crates/kuna-cli/tests/indexed_stack_stores.rs` exercises tail
halves, a narrower prefix view, an interior first-cell read, and an
already-wide predicate control against authored native machine code and
independent arithmetic at both compiler optimization levels.

**Call-escaped integer storage (kuna `callarrayextent`, default `off`).**
A plain frame address passed to a declared integer-pointer parameter can
refer to more storage than its first directly observed slot. If a later slot
is read from an `INDIRECT` caused by that same direct call, the default layout
can split it from the passed array and print an independent uninitialized
scalar. `option callarrayextent on` represents the region as a single array,
using the next address-taken frame base or the local frame end as its capacity,
whichever comes first, and never extending past offset zero. Regions whose
available capacity exceeds 4096 bytes decline the change.
This is an opt-in storage representation: a pointer prototype does not prove
the source array's length. It does not infer a callee's exact write footprint.

Only unindexed addresses whose live uses are direct calls at locked, matching
4- or 8-byte integer-pointer parameters qualify. Undeclared, variadic-format
or overridden prototypes, other pointer uses and conflicting pointees at the
same passed address decline.
A frame address carried through a `MULTIEQUAL` before the call is not a direct
call use and declines as well.
A compatible multi-element parent that crosses the passed address or ends
exactly there keeps its complete minimum extent: an open hint covers at least
`highind + 1` elements, rather than one. The common allocation begins at that
parent's base, so widening an interior or adjacent output pointer cannot
truncate an earlier initialization loop. If its minimum extent already crosses
the capacity bound, the change is declined. A single unindexed open scalar
cannot seed this parent expansion, and a parent reconstructed from contiguous
hints stops at the passed address unless the parent's own indexed extent
already crosses it.

All overlapping hints must be unlocked integer or unknown storage, with a
matching element width and aligned element positions, wholly inside the common
allocation. Integer arrays are allowed; floating-point values, other aggregates,
type locks and hints crossing the allocation veto the change. Independently
defined caller values in the newly extended tail also veto it. Existing parent
storage retains its earlier values and aliases. The qualifying post-call read
is still recognized relative to the original passed address, not the expanded
parent base. Parameters and positive frame offsets are excluded. Explicit local
types remain authoritative. The implementation is
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callarrayextent.rs`.

**Address-taken frame records (kuna `stackstruct`, default `off`, on in
`aggressive`).** A local record whose address is handed to a callee keeps no
type in a stripped binary, so the hints above make one scalar per slot: the
byte and short members inside a slot become partial views of an `unsigned
long` (`v1._4_2_`), and the slots after it become locals of their own. With
the option on, `restructure_varnode` replaces the hints of such an object with
one fixed hint of a synthesized structure, just before `restructure` merges
them. The object is found from evidence about the object itself, never from
adjacency:

- Its start is an alias-checker base with no index term that reaches a `CALL`
  or `CALLIND` as an argument.
- Its extent grows from that start over what single accesses prove: an access
  that begins at the start or inside the current extent and ends past it, the
  contiguous writes one machine instruction made (a 16-byte vector zero store
  that the lane split cut into two 8-byte words), and the byte count a buffer
  call states for that address (`memset`, `memcpy`, `memmove`, `memcmp`,
  `bzero`, `explicit_bzero`, `read`, `write`, `recv`, `send`, `fread`,
  `fwrite`, and the compiler's object size in `__memset_chk`, `__memcpy_chk`,
  `__memmove_chk`, `__read_chk`, `__fread_chk`). A slot next to the object
  that no such access reaches stays an ordinary local, so a header read
  through `read(fd,&h,8)` whose later slots are only reloaded keeps them
  separate. An access that straddles the start of another address reaching a
  call at its own start links nothing: a compiler zeroes or reloads two
  adjacent locals with one access (an AArch64 `stp` of `xzr`, an 8-byte load of
  an `int` and a `{short, short}`), and two addresses handed to calls
  separately are two objects.
- Its members are the accesses wholly inside the extent; an access that
  strictly contains another is an initializer or a copy and claims nothing,
  two claims that overlap or disagree in width at one offset decline, and a
  member's type is the one every access of it carried, else the unknown type
  of its width, or the float of its width when an unknown-typed access of it
  carries a float (a C member of integer type would convert the value).

It is a record only when at least two members of different widths remain, each
naturally aligned and 1, 2, 4 or 8 bytes wide, and the extent is a multiple of
the widest; one width at one offset is a scalar and a run of equal widths is an
element walk, and both keep the default layout. The object also declines when
an access crosses its start (the escaped address is inside a larger object), it
would reach past the local frame, a hint over it is type-locked, shared
storage, indexed or a composite some other evidence typed (a `libctypes`
`stat`, a DWARF record), a write stores the bytes of text (a string built in
place, which the compiler splits into words of whatever widths fit), a wide
access copies a non-constant value over its members, or a read
of the whole object uses the bytes as one value. The last two are the
register-shared slot: a frame word that one path fills with a pointer and
another with a `CONCAT` of bytes is not a record, and declaring it one prints a
cast to a structure. Alignment padding between members becomes unknown members
of the widest width each offset allows, so a zero store over it splits into one
member store, and a longer gap becomes one `undefined1[N]` member. The fields
are named `field_0x<off>` and the structure is minted through the `structsynth`
layout ledger (05-types, `structsynth`), whose answer is used only when it is
exactly the object's size: a frame object cannot grow into the slots after it.
The existing machinery does the rest: `syncVarnodesWithSymbols` maps every
access into the one Symbol, the partial-symbol walk prints `v1.field_0x4`, the
split-copy rules turn an initializer into member stores, and `structdefs`
prints the definition. Because restructuring runs on every `mainloop` pass, the
first layout waits until type propagation has settled, so member types are the
settled ones and the ledger mints one name per object; later passes, the
restart included, keep that structure (`Funcdata::stack_records`) while no
access crosses its bounds, so the layout is measured once and cannot alternate
between passes. An access that becomes a frame access only
after the last restructuring pass (tar's `tar_stat_info` reloads at -O0) lands
in a filler member and prints through the partial-access walk
(`*(unsigned long *)&v2.field_0x7c[0xc]` under `partialaccess`).
Measured over 36 stripped decbench binaries (gzip, bzip2, dash, kmod, crond,
getfacl, ls, sort, stat, grep and diff at -O0 and -O2; tar, crontab, dpkg,
ssh-keygen, useradd, ip, cp, df, du, init, e2fsck, libedit and bash) it lays out
5 records under `--mode aggressive` -- among them a 64-byte object `memcpy`'d
into a local the default declares `char v13[12]`, tar's 440-byte
`tar_stat_info` filled by `memset`, and an e2fsck policy copy the default
printed as seven scalars -- and renumbers the synthesized structures of the
later functions in that run. With the option on
in default mode no datatest assertion and no other stage file's assertion
moves. The implementation is
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackstruct.rs`.


**An indexed array's extent (kuna `arrayextent`, default `on`).** The [0,3]
floor is all upstream knows about an indexed base whose guard the value-set
refinement could not lock, and the refinement fails on ordinary loops: one that
exits on `i != n` with `n` clamped (`n = min(n, 5)`), an index that is only
masked (`v[n & 7]`), or a loop whose bound sits behind `&&`. Element 4 onward
then splits into scalars, the printed loop subscripts past the declared array,
and the C reads the wrong object. `option arrayextent off|bound|on` adds two
sources of extent, both in `funcdata_spacebase.rs (Funcdata::gather_open)`.

At `bound`, an indexed base whose pointer is the stack base plus constants plus
indices that their known bits bound (the same walk `stackstoreguard` uses,
`kuna_storereach.rs (pointer_pieces)`), and which the function only
dereferences or offsets (no call, store, compare or phi takes it),
gets room for every element those LOAD and STORE ops may touch:
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_arrayextent.rs
(bounded_items)` raises the base's open hint to cover `[base, lo + reach +
width)`, stopping at the closest other pointer base above it
(`kuna_arrayextent.rs (next_base)`). Inside that span the binary can address
every slot through the index, so the array has to cover it for the C to be
defined. The stop is there because a known-bits bound is loose (an index loaded
as a byte reaches 256 elements whatever the loop does with it), and a slot whose
address the function takes on its own is a different object: `char u[4], g[4],
o[4]` filled by `u[i++] = 'r'` and passed to `printf` stay three arrays. Short
of that stop, every slot of the element width inside the reach joins the array,
whether the function reads it on its own or not: the reach comes from the index
alone, and no test on the path to the access narrows it, so in `int tab[4]; int
y = x * 5, z = x - 9; int k = i & 7; if (k < 4) return tab[k] * y + z;` the
masked `k` reaches eight elements and the array takes `y`, `z` and `k`. Each
such scalar then prints as an element; the values are the same slots, so what
the C computes does not change.

At `on` (the default) an indexed base with no such bound also grows along the
frame, in `kuna_arrayextent.rs (extend_unbounded)`, which runs after the
symbol hints are gathered. It applies to the open hint of every indexed base
the alias checker found with no bound and of every guard with a step but no
locked range (`Funcdata::add_guard` returns those), unless a locked guard
covers the base. No count limits how far it grows: one pass over the hints in
start order checks every slot, so a local table of 270 string pointers that a
loop walks to its null entry is one `char *[270]`, not 260 elements followed by
ten scalars the loop reads through its subscript. The hint takes the next slot of its element size while that
slot starts exactly where its elements end, below the frame's endpoint; no
fixed hint inside the array runs past it; every hint starting in it is an
unlocked fixed hint exactly one element wide whose type keeps the array's
(`kuna_arrayextent.rs (joinable)`: unknown, an integer beside an integer or
unknown element, or the element type behind the same pointers); no open hint
starts there, so a second array or an escaping address stops it; and the
function cannot observe the slot except through a pointer
(`kuna_arrayextent.rs (observed)`): no op reads a stack Varnode that overlaps it
(`kuna_storereach.rs (is_read)`), and no value copied into it is used by
anything but copies into stack slots outside the array. The second half matters
at `-O0`, where a scalar's reads are propagated to the register it was stored
from (`fmt = f(); if (fmt == 2)` reads the call's result, not the slot), and
where a value is copied into the array's own elements as well (`float t = ...;
float a[3] = {t, t, u};`); a parameter that is spilled to its home slot and
copied into the array still counts as an element, and its home slot, whose value
is also in the array, does not. A slot the function writes and observes only
through a pointer belongs to the array; a scalar it observes on its own stops
the growth. The slots it takes then join the array through the ordinary
`attempt_join`, since they now sit within `highind`. Upstream's constant
absorption (`varmap.rs (RangeHint::is_const_absorbable)`) takes a constant store
at the array's last element and raises `highind` one past it
(`varmap.rs (RangeHint::absorb)`), so the next slot joins whatever reads it, and
each constant-initialised slot joined that way raises it again. Started from the
last slot this rule took (`int flag = 0;` written and never read), that walk
would carry the array over the loop counters and the sum that follow it at
`-O0`. So once `MapState::initialize` has sorted the hints,
`ScopeLocal::restructure` first calls `kuna_arrayextent.rs (settle)`, which
runs the same merge steps
(`merge`, the absorbing-base `absorb`, `attempt_join`) over copies of the
sorted hints with each lengthened array back at its old `highind`
(`kuna_arrayextent.rs (upstream_ends)`). Where that upstream merge ends the
array at or before the end of the last slot taken, the fixed hints in that slot
lose their constant-copy mark (`COPY_CONSTANT`) and the array ends there. Where
it carries the array further on its own, the marks stay and the array is the
one upstream builds, which keeps an element read on its own that the constants
before it reach: `long a[6]` with `a[0]` to `a[4]` constant and `a[5] = x` read
stays `[6]`, also when the compiler writes the first constants as one wider
store (clang `-O1` stores `short a[6] = {1, 2, 3, 4, 5, x}`'s first four
elements with one 8-byte move, whose merge raises `highind` at once). Clearing
the mark there would end the array before that element and print the loop's
index past it. Merging slots never changes what the C computes, only how many
declarations it has. `off` is upstream.

An unindexed escape without a known dereference extent does not establish an
array bound. Adjacent initializations can belong to a larger object, including
a consumer-owned ABI record; the observed prefix alone does not establish its size.

Runtime-stack recovery can suppress a displaced-SP index before lowering the
allocation. While its native values are held, and after materialization,
`Funcdata::restructure_varnode` retains the preceding unlocked byte-array views
only through `kuna_arrayextent.rs (preserve_stackalloc_bytes)`: a view is capped
by its current contiguous one-byte writes, its preceding extent and the mapped
frame. A live non-creation `INDIRECT` carrying a nonconstant byte from different
storage preserves a propagated write, as in `gather_varnodes`; same-slot and
creation markers alone do not. Gaps, wider writes, independent preceding symbols, direct reads,
locked types or guards, and indexed hints stop preservation. Unindexed escaped
addresses inside that already-existing written interval share the same fixed
byte array; no preceding view means no new runtime-slot grouping. The preceding
layout is not evidence of the original source object's size: an inferred
twelve-byte view with six written bytes becomes six bytes, never padded to
eight or twelve. This preservation is confined to active or materialized
runtime-stack recovery and does not change `arrayextent`'s ordinary eligibility.
Views larger than 257 bytes are left unchanged; this is the bounded scope of
this preservation proof, not a claim that larger byte arrays are invalid.
If the first byte without a direct or propagated write still has a live
`INDIRECT` side effect and a compatible fixed-byte hint, the short prefix
does not account for all observed storage. No hints are changed: runtime-stack
recovery is withdrawn and the ordinary analysis restarts without it. This
does not infer a callee-filled tail or assign a new historical extent.

Unindexed escaped frame storage does not grow merely because an adjacent
word is initialized.
With `arrayextent on` on SPARC32, the lifter attributes a call's delay-slot
store to the call address. If that store zeros the second of two adjacent
frame words, both zero stores reach the same direct call, and the call
receives the first word's address, retain the pair as one eight-byte backing
object. Neither word can be read directly, and a separate address within the
pair, a type lock, or a conflicting layout hint vetoes the change. The
backing stops after the second word; a following local (such as a saved
canary) is not absorbed. The two unsigned storage words are not a claim
about the source type, and no callee or import name is used
(`kuna_callarrayextent.rs (coalesce_delay_slot_init)`). Other targets, and
SPARC32 pairs whose second store is outside the delay slot, keep the split.

**A counted pointer walk's extent (kuna `countedwalk`, opt-in, default `off`).** An
indexed base that starts a pointer walk has no index for `arrayextent` to
bound: its one use is the entry input of a loop `MULTIEQUAL`, which the alias
checker treats as an escape, so the base keeps the [0,3] floor and the slots
the walk reads past it split into scalars. ChaCha20 built for AArch64 walks
its 64-byte keystream block with `ldrb w13, [x11], #1` from `sp + 0x40` plus a
masked start, counted down from `min(len, 64)` by `subs x8, x8, #1; b.ne`:
upstream declares `int4 [8]` for the block, eight `int4` scalars for its other
half, and a byte loop that subscripts past the array.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_countedwalk.rs
(walk_items)`, called from `funcdata_spacebase.rs (Funcdata::gather_open)`
where `bounded_items` finds no bound, proves the walk's reach:

- The pointer is a `MULTIEQUAL` in a loop header; the base arrives on an entry
  edge and every back edge carries the pointer plus one positive constant
  `step`. The entry pointer adds no value to the base's constant offset with a
  negative sign, so the walk cannot start below it. Every use of the pointer
  is a dereference at a constant offset at or above it, an additive step
  towards one, the phi or a comparison (`kuna_countedwalk.rs (deref_extent)`).
  Only a dereference whose block dominates the back edges counts: one under a
  condition need not be made.
- A counter in the same header adds one constant `delta` on every back edge,
  `delta` divides `step`, and a loop block that dominates every back edge
  leaves the loop exactly when the counter, or the value its back edges carry,
  equals a loop-invariant value (`kuna_countedwalk.rs (counter)`), and no other
  block leaves the loop. The walk
  then takes `(end - count) / delta` steps, assuming it ends by its count
  rather than wrapping.
- The walk's last byte is the entry pointer plus `step` times the steps plus
  the widest dereference (one step less when the exit tests the stepped
  counter, and one step less for a dereference behind the exit test). The entry pointer, the counter's entry value on the same edge and
  the end value are linear forms over leaf values
  (`kuna_countedwalk.rs (linear)`), so a leaf added to both the pointer and the
  count cancels: `(sp + 0x40 + i) + (n - i)` is `sp + 0x40 + n`.
- Each remaining leaf is bounded from above by a constant or by the maximum of
  the value-set analysis upstream runs for load guards (`rangeutil.rs
  (ValueSetSolver)`), whose branch constraints give `n = max(min(len, 64), 1)`
  the range `[1, 64]`, when the function compares the value, or one it is chosen
  or copied from, against that maximum (`kuna_countedwalk.rs (compared)`); `x & m`
  is at most `m` and at most `x` when `x` has such a bound, and a leaf subtracted
  contributes its lower bound (`kuna_countedwalk.rs (upper, lower)`). A
  width, a mask, a shift (`(bits + 7) >> 3`) or a test for zero is no bound: a
  count held in a byte says 255 of an `int a[8]`.

The base's open hint then reaches the bound, no further than the next pointer
base above it, when the function itself stores every byte up to there
(`kuna_countedwalk.rs (filled)`): ChaCha20 writes all sixteen words of its block,
while `if (n > 64) n = 64` over an `a[8]` limits the input and runs past everything
the function stores. A count clamped to more than the array holds, but within the
locals after it that the function fills too, passes that test and takes those locals
in, so the option is off by default. The bound may stop short of the array, so a
base `bounded_items` cannot bound stays one `arrayextent on` extends, and the room
only adds to that; a bound past 64 KiB is none, before that stop applies (glibc's `_dl_runtime_profile_avx`
copies `framesize` bytes to below its register block with such a walk). The reach is
index evidence only: `RangeHint::attempt_join` joins the following hints of
the array's element width, so the ChaCha20 block becomes `int4 [16]` and the
stores to its second half print as elements, but a hint of another width (a
16-byte vector store split into 8-byte halves past a byte array) still ends
the array. A base with any other use, a walk with no such counter, or a leaf
with no bound keeps upstream's floor.

**Terminator absorption** (`option nulterminator`, **opt-in, default off**). An
open hint that `attempt_join` cannot extend ends where the next hint starts, so
`strncpy(buf, s, sizeof(buf) - 1); buf[sizeof(buf) - 1] = 0;` splits into `char
buf[63]` plus a separate `char` assigned 0 and never read: the terminator's
constant index is folded into a direct frame store, and a NUL-scan loop leaves
the value-set refinement no range to lock. With the option on,
`funcdata_spacebase.rs (Funcdata::gather_varnodes)` records, for every frame
slot a constant COPY writes, whether each such write is a zero that no op reads
directly (`varmap.rs (MapState::note_terminator_store)`), and after
`attempt_join` declines a hint,
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_nulterminator.rs
(close_at_terminator)` closes the open range into a *fixed* range ending one
element after that hint -- when the range is open and unlocked with one- or
two-byte integer elements, the hint is a plain fixed constant-COPY slot of
exactly one element at a whole-element offset whose every write is an unread
zero, the hint after it starts at or past the slot's end, no plain frame
address (an open hint with no index, `varmap.rs
(MapState::swept_address_inside)`) starts strictly inside the array, and
`adjust_fit` keeps the extent. The result is footprint-identical to upstream's
`char[N]` plus the trailing `char`: it merges two adjacent declarations and
never reaches padding or a non-adjacent slot.

**Why it is off by default.** The same frame shape -- an open `char` array
followed by a lone unread zero at the next whole-element offset -- is produced
by the struct-first-member idiom `struct { char name[N]; T field; } u;
strncpy(u.name, s, N); u.field = 0; ...; f(&u);`, where the zero is a sibling
*field* the callee reads through `&u`, not the array's terminator; a spilled
scalar whose value is read from a register is indistinguishable too (its stack
slot is written but never read *from the stack*). There is no sound frame-level
signal that separates a genuine `buf[N-1] = 0` terminator from a following
field, so on by default the pass over-extends a correctly-sized `char name[N]`
to `[N+1]` in ordinary gcc/clang/MSVC output. It is therefore an opt-in tool:
flip it on for a string-heavy target whose stack buffers are known to be
NUL-terminated strings. Off, the layout is upstream's split.

**An escaped buffer's length (kuna `arraysize`, default `on`).** An open range
that `attempt_join` does not extend ends where the next hint starts, and
`adjust_fit` trims it to the mapped range. For a buffer whose address escapes to
a call that gap is the buffer plus the alignment padding after it: a compiler
aligns a buffer of 16 bytes or more to 16, so `char buf[8192]` directly below
the stack-protector guard slot (which the stack-guard strip leaves unmapped, so
no array covers it) prints as `char buf[8200]`, `char buf[1001]` as
`char buf[1016]`, and `char buf[21]` between two other buffers as `char
buf[32]`. The source size is anywhere in the last 16 bytes of the gap, and the
frame alone cannot say where. The call that receives the buffer often can.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_arraysize.rs (gather)`
runs in `restructure_varnode` after the open hints are gathered. For every call
it reads the argument a library buffer function takes the buffer in and the
byte count it states for it (`kuna_arraysize.rs (LENGTH_CALLS)`), and what that
count says (`kuna_arraysize.rs (Says)`): a length the callee may fill up to
(`fgets`, `snprintf`, `read`, `readlink`, `strftime`, `getcwd`, `strncpy`,
`getnameinfo`, the product of `fread`'s size and count), a length the callee
writes exactly (`memset`, a `memcpy` or `memmove` destination) or only reads (a
`memcpy` source, `memcmp`, `write`, `fwrite`), or the destination object size a
`_FORTIFY_SOURCE` call (`__snprintf_chk`, `__memcpy_chk`, `__read_chk`, ...)
passes. A count is read only when the argument is a constant (or the
`PTRSUB(#0, #c)` pointer constant the type pass makes of an integer that happens
to be a mapped address), and it is filed under the escaped base (an
alias-checker base with no index) the buffer argument may hold, through copies,
casts, indirect effects and loop phis (`kuna_arraysize.rs (start_of)`): a
program that passes a call that many bytes at the base on any path needs them
there. A phi input that is no frame address (a callee-saved register's incoming
value) does not stop the walk, but an argument that may hold two different bases
files nothing, and neither does a walk past 64 Varnodes. When the call is one
whose result is the number of bytes it stored (`read`, `readlink`, `recv`,
`fread` with a size of 1, ...) and the function writes exactly one byte through
the buffer's address plus that result (`n = readlink(p, buf, 4096); buf[n] =
0;`: an indexed alias-checker base at the same start whose index is the call's
output on every path through copies, extensions, truncations and phis,
`kuna_arraysize.rs (carries)`, and whose only uses are one-byte loads and
stores, `kuna_arraysize.rs (byte_access_only)`), the count is one more, since
that index reaches the length itself; a result capped on some path
(`if (n == 64) n = 63;`) is not the output on every path. At `calls` every
constant argument of a call outside that table is filed the same way under the
base another of its arguments holds.

`gather` also follows every escaped base (`kuna_arraysize.rs (trace)`) through
copies, casts, indirect effects, phis and constant pointer arithmetic to the
loads, stores and library calls it reaches, and records where they land
(`kuna_arraysize.rs (Reach)`): the bytes a constant-offset access or a library
call with a constant length touches, and whether some access may land anywhere
above or below the base. A pointer that reaches a phi again at another offset
(a loop that advances or walks back through the buffer), a non-constant amount
added or subtracted (other than a one-byte terminator at a byte-count result),
and a library call that takes the address with a length that is neither a
constant nor a byte-count result of a call on the same buffer, all count as
unbounded. Indexed alias-checker bases whose index is not such a terminator are
recorded by offset.

In `ScopeLocal::restructure`, once `adjust_fit` has fixed the gap of an open
range, `kuna_arraysize.rs (fit)` takes the largest count filed under its start
that may decide its size: a fill length, an object size or a `calls` constant;
an exact-write or read-only length only says the buffer is at least that long.
The range keeps its gap when any count, of any kind, comes within one byte of
the gap (a call that states the whole gap proves it; `memset(buf, 0, 16);
fgets(buf, sizeof buf, f)` into `char buf[24]` keeps 24), when the deciding
count is under 16 bytes, not a whole number of elements, more than 15 bytes
short of the gap, or shorter than another count, a hint the range absorbed or
the elements its index bound reaches, when an unproven index base starts
between 16 bytes below the start (a negative constant folded into the base,
`buf[n - 1]`) and the gap's end, when an unbounded access may land in the range
from a base at most 16 bytes below it or a backward walk from a base at most 16
bytes past the gap's end, or when a constant-offset access touches a byte
between the count and the gap's end. A fill length one byte short of a multiple
of 16 that fits the gap and is not already a terminated count
(`readlink(p, buf, sizeof buf - 1)` into `char buf[4096]`) counts as that
multiple; an object size is exact and never moves. The bump applies to every
fill length, also to a function that writes its own terminator within the
length (`fgets`, `snprintf`, `gethostname`), because `sizeof buf - 1` is common
there too (`fgets(line, sizeof line - 1, fp)` into `char line[5120]`,
`gethostname(name, 255)` into `char name[256]`); a full-size fill into a buffer
one short of a multiple of 16 (`char line[255]; fgets(line, sizeof line, f)`)
is therefore declared one byte longer. Limiting the bump to raw-byte writers
(`read`, `readlink`, `recv`, `fread`) breaks those two real buffers and fixes
none on the measured sets. Otherwise the range ends at the count and the bytes
past it keep no symbol, like any alignment padding.

What this guarantees is that every access the function makes through the
buffer's own address at an offset the IR can bound (a constant offset, a
library call with a constant or byte-count length, a terminator at a
byte-count result) lies inside the declared array; an index or pointer walk the
IR cannot bound keeps the whole gap. What the IR does not follow is not bounded
by the frame, as for any array: what a call outside the length tables does with
the address, including library writers that take no length the table reads
(`strcat`, `strcpy`, `sprintf`, `sscanf` with a `%63s` field), `strlen` and the
binary's own functions or a function pointer; an address stored to memory and
loaded back; and a pointer into the buffer that a callee sets (`strtol`'s end
pointer). So `fgets(buf, 0x38, f); strcat(buf, "!!!!!");` declares 56 bytes. The count is still a guess about the source in three known
ways: a function that passes a shorter length than its buffer (`fgets(buf, 20,
f)` into `char buf[24]`) gets the shorter array, since the frame cannot tell it
from `char buf[20]`; at `_FORTIFY_SOURCE=2` the `str*`, `printf`, `fgets`,
`getcwd` and `readlink` families pass `__builtin_object_size` mode 1, the size
of the closest enclosing member, so a stack structure whose first member is a
`char` array filled by them (`struct { char login[32]; unsigned uid, gid; } u;
fill(&u); snprintf(u.login, ..)`) is declared as that member, and a plain
library length into such a member does the same; and a terminator written after
the result was capped by a comparison (`if (n >= sizeof buf) return -1; buf[n]
= 0;`) still adds the byte. An exact-write length never decides, so `int a[9];
memset(a, 0, 34)` keeps its gap, but a fill length into a buffer the range
types as `char` is taken as is (`long a[6]; read(fd, a, 44)` is `char[44]`).
`off` keeps upstream's gap.

A count may also say the buffer reaches past its gap, and then a slot there
is the buffer's whatever the option says: `int a[8]; a[5] = x + 1; memset(a,
0, 32); return a[5];` laid out `a` to the gap below `a[5]` and printed `a[5]`
as a local of its own, so the read after the call took `x + 1`, which the
binary's call cleared. `gather` records, for every count of a call that may
write the buffer (any but a read-only length), the frame ranges inside the
count past the start whose value one of the call's guard INDIRECTs carries to
a later read, directly or through other INDIRECTs and MULTIEQUALs
(`kuna_arraysize.rs (read_through)`). `ScopeLocal::restructure` lets an open
range at that start absorb the hints below the end of the last such range
(`kuna_arraysize.rs (stated_end)`), so the slot is an element and the read
goes through the buffer (`return *(unsigned int *)&v1[0x14];`); hints of
another width make the array one of bytes. The end is asked again after each
hint at the range's own start merges into it, since a byte read at the start
can make the range a fixed hint that only the escaped address beside it opens
(`char name[64]; memset(name, 0, 64); fetch(name); return name[1] == '.';`
printed `name[1]` as a local nothing wrote). One past the count keeps its own
local (`memset(a, 0, 16)` leaves `a[5]`) (`tests/stages/kuna-statedwrite.xml`).
A call that states no count (`memset(a, 0, n)`, `strcpy` without
`_FORTIFY_SOURCE`) extends nothing.

With the option on, the whole length a library function writes or reads
exactly at the start (`memset`, `bzero`, either side of `memcpy` or `memmove`,
`memcmp`, `write`, `send`, `fwrite`) or a `__*_chk` object size ends the range
the same way (`kuna_arraysize.rs (exact_end)`): the call takes that many
bytes of one object, so a slot below its end is part of it even when no read
after the call takes the value. The address must be the start on every path
(`kuna_arraysize.rs (only_start)`); a string's `p = small ? buf : heap` passed
to `memcmp` says nothing about the frame. `char root[260]; memset(root, 0, 260); saved =
root[0]; strcpy(root + 1, ":\\");` printed `char v1; char dest[259];` with
`memset(&v1,0,0x104)`, and a record cleared before its fields are set
(`memset(&h, 0, sizeof h); h.ver = 10; put(&h, sizeof h);`) printed each field
as a local assigned once and never read; they print `char v1 [260];` with
`strcpy(&v1[1],..)` and `*(unsigned short *)&v1[4] = 10;`. A range that took
a hint only the count joins, one that `RangeHint::attempt_join` refuses so
upstream ends the range there, takes no join with a hint at or past the count,
which is another object the constant stores before it only border
(`ScopeLocal::past_count`). An index such a hint carries, or one merged into
the range after it, still reaches past the count: a hint that index joins
(`RangeHint::attempt_join`) joins the buffer as well, since
`RangeHint::absorb` drops an index of another element size (`int t[64];
memset(t, 0, 8); t[3] = 9;` and a loop over `t[i + 1]` print one array). A
hint at which a call states an exact length of its own starts another object
and stays apart (a hash context and the digest behind it, each cleared with
`explicit_bzero`, an index into the context's block reaching one element past
it). A range whose hints all join without the
count keeps upstream's joins past it, since a count is only a lower bound:
`unsigned char pkt[128]; memset(pkt, 0, 8); memcpy(pkt + 8, body, 32);` and a
loop over the first 40 bytes still print one `[128]` array. `off` keeps one
local per slot there, as before (`tests/stages/kuna-arraysize-fill.xml`).

A string initializer of several steps does not split its buffer. `char s[260] =
"text";` compiles to a copy of the literal and a zero fill of the bytes behind
it, and `char s[260] = "";` to a store of the first byte and a fill; the fill
takes an address of its own, so the open ranges gathered from it ended the
buffer there, and `use(s)` printed as `use(&v2)` of a 4-byte `v2`. With the
option on,
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_splitinit.rs (coalesce)`
runs before `gather` and lays the steps out as one array of bytes. The fill
(`memset`, or the fill builtin of an inlined `rep stos`) has a constant length,
and constant stores or copies from a fixed address that run straight into it end
exactly where it starts (`kuna_splitinit.rs (start_of)`). Two facts tell the
buffer from a variable with a zeroed array behind it. The address the steps
start at has another use and the fill's own address has none: a second object
would be used by its address or its slots. An address a call held in an argument
register and its recovered argument list dropped counts as a use
(`kuna_splitinit.rs (note_dropped)`): gcc copies `rsi`, the address of `b` in
`use(a, b)`, to `rdi` for the fill of `b`, and the trial of a register with a
second use is inactive, so `use(a)` is what the frame layout sees
(`tests/stages/kuna-splitinit-regs.xml`). And the steps hold bytes
(`kuna_splitinit.rs (element)`): the start address points to a byte type, or
nothing types it and the steps are printable text with zeros behind it, read
from the load image for a copy, or one zero byte. A word in front of a fill
(`int n = 5;`, a zeroed record) is neither. An inlined fill of 16 bytes or more
at an address that is not a multiple of four may have other uses when they only
subtract or compare it (`kuna_splitinit.rs (starts_inside)`): an inlined
`strlen(s)` subtracts `s + 1`. An array can start at such an address, since
`gcc -Os` packs `char` arrays at any byte and clears one with `rep stosb`, so a
call, a store, a pointer walk or a dropped argument that takes the address keeps
the second array (`tests/stages/kuna-splitinit-apart.xml`). Zeros stored right behind the fill, fewer than 8
bytes and read by nothing, are the bytes a fill by words leaves over
(`kuna_splitinit.rs (end_of_tail)`). *Bounds/failure:* a locked type, a slot
accessed on its own inside the filled bytes, even one byte (unoptimized code
keeps a zeroed array behind a text and reads `b[5]` in place), and a range that
leaves the buffer keep the layout (`kuna_splitinit.rs (is_part)`). A zeroed array
nothing uses, which unoptimized code can leave right behind a text, reads as the
rest of that text. The array has
the bytes the initializer writes, which C says are all of it; a gap up to the
next object is alignment padding (`tests/stages/kuna-splitinit.xml`).

**A pointer walk's buffer and its end bound (kuna `endptrbound`, default on).**
A loop that walks a stack buffer with a pointer stops on the address one past
the buffer's last element, and nothing in the hint sources above says that
address belongs to the buffer. It is a spacebase-relative constant like any
other, so type propagation resolves it to whatever Symbol starts there — the
next local — and the bound renders as that local (`while (p != v2)`). The
comparison then pulls the neighbour's pointer type into the walking pointer,
the open hint the walk contributes takes that type, and the walked bytes are
declared as a scalar of the neighbour's width (`unsigned int v1;` for eight
bytes). The trip count, which is the buffer size, is not recoverable from the
C. (A constant initializer that writes the buffer in wider pieces keeps that
form, `v1._0_4_ = ...`, whichever way the buffer is declared.)

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_endptrbound.rs
(find_pointer_walks)` accepts a walk during `restructure_varnode` only when it
can prove that every dereference through the pointer lands in `[start, end)`.
The candidates are the `MULTIEQUAL`s that some LOAD or STORE reads through,
possibly plus constants. `kuna_endptrbound.rs (walk_loop)` requires the phi to
head a natural loop: every input arriving on an edge from a block the phi's
block dominates (a back edge) is the phi plus one constant `step`,
every other input is one stack address `start`, and the loop body is the header
plus every block that reaches a back-edge source without passing the header.
Casts and copies are looked through; an INDIRECT is not, anywhere, because the
call it stands for may have changed the value. `kuna_endptrbound.rs
(pointer_derefs)` then accounts for every use of the pointer: values at a known
constant offset flow through casts, copies and constant additions; each
dereference must fit inside one element (offset `0 <= off` and
`off + width <= step`) and one must be exactly `step` bytes at offset 0;
comparisons read no memory; a value narrower than a pointer, or the pointer's
difference with a stack address, is an integer and is not followed. A variable
offset that reaches a dereference, or the pointer reaching a call, an INDIRECT,
a store as a value, a return, or any other phi, declines the walk.
Offsets, steps and spans are bytes: where an address names a wider unit,
`kuna_endptrbound.rs (constant_step)` scales the constants it reads, and the rebuilt
bound is written in address units again.
`kuna_endptrbound.rs (controlling_bounds)` looks for the comparison that bounds
the loop: `t == end`, `t != end`, `t < end` or `end <= t`, where `t` is the
pointer itself or the one value every back edge carries, and `end` is a stack
address (followed through a loop-invariant phi to the address that seeds it).
`kuna_endptrbound.rs (exit_branch)` requires the comparison to reach, through
`BOOL_NEGATE` and copies, the condition of a `CBRANCH` in a loop block that
dominates every back-edge source and whose one out-edge leaves the loop — the
edge taken exactly when `t` reaches `end`, with the branch's boolean flip
honoured — while the other stays inside. When `t` is the pointer itself, every
dereference must also sit in a loop block that branch strictly dominates. By
induction over the back edges the pointer is then `start + i * step` with the
element `i` short of `end` at every dereference, whatever other exits the loop
has. A comparison whose branch stays inside the loop (a midpoint test), leaves it
the wrong way, can be bypassed on the way to a back edge, or feeds no branch at
all proves nothing and is ignored. Every comparison that controls an exit this
way must name the same `end`, at least one must keep the dereferences inside the
walk on its own, and `end` must be at least two and a whole number of steps
beyond `start`.

For each walk, `kuna_endptrbound.rs (coalesce_hints)` runs after gathering and
before the layout decision and replaces every hint that starts inside
`[start, end)` with one array hint of `step`-byte elements, typed by the most
specific `step`-wide scalar hint already in the range (so a `char` walk stays
`char` and constant-sequence recovery still sees a character array) or by the
unknown type of that width. The hint is open, with index evidence through the
last element, so it extends exactly as far as the open hints it replaces would
have: to the next frame reference, which a bound written as the frame address
`end` itself provides. The walk never makes the array longer than the frame
would otherwise have made it. The walk contributes nothing when that would
contradict other evidence: a hint that straddles either edge (an open hint
included), a type-locked Symbol, a fixed hint holding a non-constant value that
is typed or is not exactly one element wide (a separately used variable, or the
range also read as one wider value, as a union's scalar member is), typed
open-hint index evidence inside the range whose element width is not the step
(a byte walk that clears an `int` array the function also indexes as ints keeps
`int v1 [4]` and its indexing), open-hint index evidence reaching past either
edge, a range outside the analyzed window, or another walk that overlaps the
range without one of the two containing the other. Nested walks resolve to the
outermost: the array hint the outer walk leaves carries index evidence that
reaches past the inner walk's edge. Once the layout holds an array
Symbol that covers exactly `[start, end)` (`(walked_array)`; in a function with guarded
indexed stores it may start whole elements below, as the layout can join the array below to
the walked one) — this pass's or a locked one from
debug information — `kuna_endptrbound.rs (rebase_bounds)` rebuilds a compared
address written as `sp + end` into `PTRSUB(sp, buf) + (end - buf)`, which
renders `&buf[n]`; the array's slack makes the form stable against
`RulePtrsubUndo`, and a bound already in that form is not rebuilt again. The
rewrite is made at the address's defining op when every use of it ends at that
comparison (through casts, copies and phis), so a source-level `end` variable
reads `end = &buf[8]`; otherwise a fresh expression is spliced in front of the
comparison alone, and an address that also means the neighbour elsewhere — the
same register handed to a call as that object — keeps naming the neighbour
there. The value compared never changes, and a rewrite is counted as a change
of `ActionRestructureVarnode` so the next inference pass types it. The rebuilt
`PTRSUB(sp, buf) + span` is itself an additive stack reference at `end`, so
the alias gather still hands later layouts an open hint there and the rewrite
never changes the layout that justified it. `option endptrbound off` restores
the neighbour-bound layout.

A walk may have no such proof: a circular buffer steps by a run-time amount, or in a
mode only the caller knows. Its end stays the address of the next local, or of the
return address, which the C cannot declare. `kuna_onepastend.rs (rebind)` writes it as
`&buf[n]` too. The address must be exactly the end of an array in the frame, and lead,
through copies, merges and additions, to comparisons only, so that nothing reads, writes
or passes on the object that follows. At least one comparison must be with a pointer that
comes from inside that array and from nowhere else (`kuna_onepastend.rs (Origin)`), and
the others with numbers too narrow for an address. Each use of the address is judged by
itself (`tests/stages/kuna-onepastend.xml`, `kuna-carmel-circular-frame.xml`).

A walk down (`for (p = &buf[n - 1]; p >= buf; p--)`) is held to the same
conditions. The compiler compares with the address one step before the buffer,
which belongs to another local, or to none; `controlling_bounds` takes `t ==
stop`, `t != stop`, `stop < t`, `t <= stop`, and `t < first`. The range is then
from one step above `stop` to one step above `start`. When every dereference
lies one step below the pointer (`*--p`), the walk enters one past the last
element and `stop` is the first element itself. `rebase_bounds` writes such an
entry as `&buf[n]` and a stop before the buffer as `&buf[-1]`; nothing in the
frame marks the end of the buffer here, so an array that starts at the walk's
first element and runs on past its last is enough. In either direction the next
element may also be read in the same round (`x = p[-1]` before `p--`) if the
exit test on the stepped pointer strictly dominates that read
(`tests/stages/kuna-downwalk.xml`).

**An indexed store's slots are one local (kuna `stackstoreguard`).** The
stack STORE guard of chapter 03 (`stackstoreguard`) keeps an
indexed byte store such as `u.b[i & 7] = j` from being folded past: every
constant-initialized or written slot it may write keeps the store's effect, and
the C prints the store through the local at its base address. That is only right
when every byte the store may reach, and every later read of those bytes,
belongs to that one local. A slot mapped as a separate local is a separate C
object, so a read of it never sees the store. Two layout decisions broke that.

The first is the reach. Two four-byte constant slots written by `u.w[0]` and
`u.w[1]` produce two fixed hints, and the store's own open hint only claims the
first few bytes, so the store indexes one local and reads the next one.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_storereach.rs
(prepare_hints)` runs in `restructure_varnode` after the three gathers and
before `endptrbound`. It takes each STORE of a one-byte value that a guard
INDIRECT on the stack names as its effect, and resolves its pointer as the
stack base plus constants plus indices (`kuna_storereach.rs (pointer_pieces)`,
through copies, casts, INDIRECTs, `PTRSUB`, `PTRADD` and `INT_ADD`, and through
a pointer walk's `MULTIEQUAL` whose other inputs agree on the base). The walk
gives up, as unresolved, past twelve steps. It remembers what each Varnode at
each depth gave (`kuna_storereach.rs (Walk)`), so a pointer built through
nested choices is walked once per value rather than once per path, which on
MIPS `ld.so.1` never finished; the answer is the same either way. The two
tests beside it, whether a pointer passes a `MULTIEQUAL`
(`kuna_storereach.rs (through_walk)`) and whether it is a loop's walk
(`kuna_storereach.rs (loop_walk)`), remember the same way and treat a give-up
(past twelve steps, or past the watchdog deadline) as yes. Past the deadline
every walk gives up, and the drive reports the function as over its budget.
When every
index has a known-bits mask that bounds it, the reach is `[base, base + max +
1)`. An index that is an unsigned remainder by a constant, directly or through
a copy, a zero extension, or a sign extension whose input's sign bit the
remainder cannot reach, is also at most the divisor less one
(`kuna_storereach.rs (index_bound)`), so `b[(i >> 4) % 12]` reaches 12 bytes;
an index multiplied or shifted left by a constant is bounded by its operand's
bound times that constant. A right shift (an arithmetic one of an operand below
its sign bit), a mask, a non-wrapping constant addition and a fitting low piece
keep their operand's bound, an `LZCOUNT` is at most its input's bit width, and a counted
loop's counter, counting up or down, is bounded by its loop's exit test
(`kuna_counterbound.rs (counter_bound)`, chapter 03): `nx[i >> 3]` in `for (i = 0; i != 128; i++)`
reaches 16 bytes, so the zeroed `nx` is one array the store indexes rather
than the two 8-byte locals its SSE zero store suggests, and the guard stands
(GH-2192). With the option off, `pointer_pieces` bounds an
index by its known-bits mask alone, as `arrayextent` does on main.
A `MULTIEQUAL` that chooses between different stack addresses (`p = (j &
2) ? &u.b[0] : &u.b[4]; *p ^= 1;`) gives one such piece per address, and the
store reaches from the lowest piece to the end of the highest
(`kuna_storereach.rs (store_reach)`). A walk that starts from such a choice
(`*p++ ^= 1`) gives one piece per address with no bound, and each address is a
base whose open range absorbs (below). A choice input that does not come from
the stack base (`(j & 2) ? &u.b[2] : gbuf`) is not a stack address and is
skipped. Overlapping reaches are united, each one
is widened over every hint that crosses either edge, counting an open hint by
its indexed elements so the array never ends inside an upstream open array
(`v1 = &v2[8]` into a `char v2[8]`), and the hints inside are replaced by one
open array hint at the lowest byte with index evidence through the last. The
element type is
the most specific one-byte integer type a fixed hint inside the reach carries,
so a byte read zero-extended keeps the array unsigned; without one it is the
unknown byte. A reach that holds a type-locked hint, spans more than 256 bytes,
or leaves the analyzed range keeps its hints. Constant initializers and wider
reads then map as pieces of the one array (`v1._0_4_ = 0x1020304; v1[i & 7] =
j; return v1._6_2_;`). A reach that holds a float hint also keeps its hints, and
the bases of the stores inside it are not absorbing (below), so that a value
computed as a float stays one in the C (`double v1[3]; v1[0] = 3.75;
((char *)v1)[i & 7] = j; return (int)(v1[0] + v1[0]);`). Where that layout is
wrong, as for bytes copied in as one integer and read back as a float, the drive
analyzes the function again with the float's bytes in the array too
(`StoreGuard::Bytes`, below). The C then reads the float out of the array
(`*(float *)v1`), which reinterprets its bits as the machine code does. A float cut out
of a word of the array is cut from the type the word prints with, not from the declared
one, so its bits are not converted either; and a word that fills the whole array keeps
its own type, since C has no value of an array type.

For a byte STORE whose value-set guard has a fully locked range and unit step,
`kuna_storereach.rs (locked_byte_ranges)` supplies that proven span even when
no guard INDIRECT survives. A zeroing loop can cover a word header and a
payload whose address is taken at an interior offset; a later header write
must not let the fixed word hint discard the loop's array hint and split the
payload into another C object. Coalescing the proven span keeps the header
write, byte indexing, interior call arguments and whole-frame copy on one
backing array. Dynamic stack, unproven ranges and stores wider than one byte
do not contribute this evidence. The existing locked-type, float, analyzed
frame and 256-byte limits still apply; adjacent storage outside the span is
not included solely because its address is taken. This additional evidence
does not replace a known wider-element indexed hint that already holds the
whole span: bytewise clearing an `int` array accesses its representation,
and its later integer indexing remains evidence for the integer array.

A wider store is not coalesced: its open hint already carries its element type.
But a guard of an `int`, `short` or `long` store keeps slots out to its
pointer's bound (chapter 03), while the upstream layout gives an array whose
window value-set analysis did not lock only four elements, so a kept slot past
them was its own local, which the C store through the array never writes
(`b[5]` after `b[(i >> 4) % 12] = 7` with `int b[12]` printed as a separate
`v2`). `kuna_storereach.rs (widen_open_hints)` raises the open hint at such a
store's base to every element of its bound (`kuna_storereach.rs
(store_window)`) when one of the store's guard INDIRECTs keeps a slot past the
hint's end, and the slot then joins the array (`v1[5]`). The array is measured
from the open hint (`kuna_storereach.rs (open_start)`), not from the low end of
the bound: that end is lower for `base + (i + 4)` than for `(base + 4) + i`, and
which of the two the pointer becomes depends on the layout. A layout that depended
on the form in turn changed in every pass, and the analysis never ended (a 4-byte
store that starts inside an 8-byte slot). The unlocked integer
hints of another width inside the widened array are dropped, since an open
range joins only hints of its element's width: `(int)(b[6] + b[1])` reads the
low word of each `long`, and that word's hint would otherwise end the array
before `b[6]`. A store whose index has no bound keeps the open hint's four
elements, and the same hints inside them are dropped when its guard keeps a
slot there and the C prints it through the local at its base (`b[1] = i;
b[j] = 3; return (short)b[1];` with `int b[8]` would otherwise split the array
at `b[1]` and leave a scalar at its base). With
`stackguard off` the printed canary check reads a slot past the array, and the
constants dropped here are what upstream would have joined the later constant
slots through: gcc -O0 zeroes `int seen[10] = {0}` with five qword stores, of
which an index with no bound reaches only two, so the array printed as
`int v3 [4]` and three `unsigned long` scalars. With that setting only
(`strip_stack_guard` false), the array can run on over the zero stores that
follow a dropped constant (`extend_over_zeros`); by default the pass and the
retry below never act. The run acts only where the layout would end the array
inside it (`joined_end`), and each slot's zero store must come right after the
store of the slot below. A scalar, struct or second array zeroed beside the
array gives the same stores, so the run is taken whole or not at all: no other
constant store may touch its end (`int a[4] = {0}; int b[8] = {0};` with only
`b[6]` used), none of its slots may have another write or a use by name in any
layout pass (`Funcdata::note_touched`: constant propagation later removes the
read of a scalar that is always zero), no index bound may end before it
(`a[p[i] & 7]`), and the code may take no other address between the array's base
and the run. Otherwise the layout stays as it was. A second object that nothing
names and that is zeroed last still cannot be told from the array's own tail.
The run comes after the guard-only slots are taken into the array below them
(`drop_guard_only_hints`), which reads the constant hints it drops as the end of
that array: dropped earlier, a scalar past them (`int a[8] = {0};
int on = get();`) printed as `v1[10] = get()`
(`tests/stages/kuna-storereach-constabsorb.xml`,
`kuna-storereach-constabsorb-a64.xml`). A layout with a run that spoils the
guard is made again without runs before the guard is narrowed or given up
(`tests/stages/kuna-storereach-zerorun.xml`).

Where an analysis with the walks of the stores (chapter 03) spoils the guard,
the next one (`kuna_storereach.rs (StoreWalks)`)
lays out as one array what a wider
store through such a pointer may write: from its lowest start to the end of the
last slot its guard keeps. The code may take the address of an inner element
(gcc computes a wrapped pointer from `&t[3]`), which otherwise ends the array
there (`kuna_storereach.rs (recover_backing)`). A walk down is laid out from the
lowest slot its guard keeps. Only plain integer hints are
joined, a slot read whole in another size
ends the array (the stack protector's slot above an array of words). The guard then holds when every start of the walk lies in an array of
fitting elements, or one past the end of an array another start enters, and
those arrays hold every slot the guard keeps
(`kuna_storereach.rs (walks_arrays)`).

The second is where an open range ends, which matters when the index is not
bounded (`u.b[i]`, or a walk that starts at `&u.b[i]`). `RangeHint::attempt_join`
lets an open range absorb a constant COPY slot even when the slot is wider than
one element, but the range still ends where the next hint starts. A word read
that starts inside the absorbed slot therefore became its own local, the slot's
Varnode straddled both, and the `SUBPIECE` that defines the read was an internal
copy of the same storage that never prints: the read was a declared local that
is never assigned (`unsigned int v2; unsigned short v3; ... return v3 * 5;`).
`prepare_hints` hands the base of every guarded store to
`varmap.rs (MapState::set_absorbing_bases)`, and `varmap.rs
(ScopeLocal::restructure)` tracks the furthest byte any hint merged or joined
into the current range covers. An open range that starts at one of those bases
absorbs every unlocked hint that starts before that byte instead of ending
there, so it still ends at the next hint after it, as every open range does.
Such a range also stays open when merging an overlapping hint concedes it to a
fixed unknown of the union's size: a walk from `&u.b[i % 4]` writes past the
first word, and a fixed word would end the local there. A type-locked hint is
never absorbed this way, an aggregate type does not reopen, and an open range
that starts anywhere else ends as upstream's does: the same split also follows a buffer
that escapes to a call (`g(&u.b[i & 7])`), which no store guard covers and this
option leaves alone.

Neither step runs in a frame where some LOAD or STORE address comes from the
stack base through arithmetic that `pointer_pieces` cannot resolve
(`kuna_storereach.rs (frame_unresolved)`), where a guarded store's own address
does not resolve, or where a choice spans more than eight stack addresses or
more than 256 bytes; a choice between stack addresses resolves, so a pointer to
one of two buffers does not count. clang's ppc32 `-O0` code forms `&u.s.b[i]`
as `(&v1 | 4) + i`, relying on the frame's alignment; that store may write any
slot near a resolved reach, and no layout of the frame is known to keep what it
writes and what is read in one local. Chapter 03's heritage gate leaves such a
frame unguarded, and turns the option off for the function when no earlier pass
guarded it. When dataflow exposes the address only after heritage guarded the
frame, the layout pass marks the function spoiled
(`Funcdata::spoil_stack_store_guard`), `ActionRestructureVarnode` stops the
analysis (`ActionContext::abandon`, which the action containers honour like an
expired deadline), and the function falls back to no guard (below). The partial
copy that jump-table recovery analyzes is never analyzed again, so there such a
pass keeps the upstream layout, unless an earlier pass laid out a reach
(`Funcdata::store_reach_committed`): a later pass that laid out a smaller local
would leave the pointers an earlier pass resolved against the larger one past
its end (`&v19[0x20]` into a `char v19[32]`).

The guard is worse than none wherever the final layout separates what the
store writes from what is read. Each layout pass records what the final layout
must satisfy (`Funcdata::note_store_reach_checks`): each guarded store's reach
(its bounded reach, or everything at or above each unbounded piece's base,
since nothing bounds how far `((u8 *)&s)[i]` or a walk writes), and the guarded
store pieces in a float reach. A wider store heritage guarded a written slot
against (`Funcdata::indexed_guard_stores`) adds its reach when its index is
bounded (`kuna_storereach.rs (wide_reaches)`): from its base to the end of its
bound or of its furthest guarded slot. Without the check a `long b[8]` whose
`b[6]` the layout left as a separate local after a six-element array printed
`v1[a1 & 7] = 3`, which writes past `v1`. Every such wider store, bounded or
not, must also find, at each stack address its pointer may index from (one, or
a choice such as `p = c ? a : b; p[i] = x`, or a frame array chosen against a
pointer from a call or a global), an array whose element is its own width or a
part of it, holding every slot its guard keeps from that address to its reach
(`kuna_storereach.rs (indexes_own_array)`): a scalar there prints the store as
`(&v1)[a1] = 3`, past the scalar, and an array of wider elements indexes with
the wrong stride. A pointer that comes from the stack base along a path
`pointer_pieces` cannot resolve (`p = n >= 16 ? alloca(n * 8) : buf`) fails:
no layout check can see the array it indexes, and the guard left `buf` as
scalars the C indexed past (`v1 = &v3; v1[a1 & 3] = 3`); that holds for a loop
walk too, except one of variable step from one stack address (`p = buf; ... p
+= len;`, `kuna_storereach.rs (variable_walk)`), which the final check follows
from that address. At an address of a choice that has no index of its own and is stored
through as it is (`*p = x` for `p = c ? &a : &b`), one local must hold the
store's bytes (`kuna_storereach.rs (is_choice)`). A loop's pointer walk
(`kuna_storereach.rs (loop_walk)`, such as a zeroing loop over a struct's first
field) prints as `*p = 0`, not through the local; the final check below keeps
the arrays it goes through whole.

Beyond those, the guard must never end early a local that any indexed access
or walk, load or store, goes through. A slot the guard keeps is guard-only
when its values are read only through the guard (`kuna_storereach.rs
(guard_only_ranges)`): no Varnode on it is an input, none from outside the
guard has a use other than the guard's INDIRECTs and the MULTIEQUALs, COPYs,
PIECEs and SUBPIECEs that carry their values, and none at all feeds another
INDIRECT, which would be a call or store observing the slot (`&req` handed to
a call). Without the guard such a slot has no Varnode, since the read after
the store takes the earlier write's value, so it has no hint and no local:
the open range below it runs on over it. A slot stays guard-only once any
layout pass has found it so (`funcdata.rs (Funcdata::note_guard_only)`): a
later pass may no longer see the guard's INDIRECTs live while the COPY and
MULTIEQUAL they left still keep the slot a local of its own, as for the
`short` field of an AArch64 struct array that a walk over another field goes
through. Each layout pass therefore drops a
guard-only integer hint at an element boundary of the open range below it, no
wider than the element, when the element is wider than a byte
(`kuna_storereach.rs (drop_guard_only_hints)`); its read becomes the element or
a cast of it, and an element-wide one gives the range its type when the range
has none (`short b[16]` keeps its sign). Byte hints stay, since the byte reach
checks take the element type from them (`unsigned char b[12]` keeps its sign).
A guard-only hint inside an element, wider than one, a float or a locked type
stays as well, and the final check (`kuna_storereach.rs (guard_shortens)`) withdraws
the guard when the local holding the lowest base of a LOAD or STORE through an
index or a walk is a guard-only non-array, or is followed by guard-only storage
up to and including the start of the next local. The storage need not be a
local of its own: the merge may map a guard-only slot to the register its value
came from (`int v5; // edi | stack - 0x30`), leaving only a gap in the frame.
Without the check, `b[3] = i;` before a stride-2 walk over `long b[8]` that
never reaches `b[3]` left `long v5[3]; long v7;`, and a walk over `struct
{long a; int b; int c;} s[4]` that writes only `.a` left `long v4[3]` below
`s[1].b`, and the walks wrote past the arrays. An index whose known-bits span is 256 bytes or
more counts as unbounded (`u.b[i & 511]`). After the last pass
`decompile_drive.rs (run_pipeline)` calls `kuna_storereach.rs
(withdraw_spoiled_guard)`, which takes the bytes of every guard INDIRECT still
on the stack whose effect is a byte store or one of those wider stores. The layout is spoiled when such a slot whose value some op other
than an INDIRECT or MULTIEQUAL reads overlaps more than one local (the P3 guard
keeps every constant-initialized slot, not only the slots inside a store's
reach), or when any such slot inside a reach, read or not, does not lie in the
local holding the reach's base: the C writes through that local only, so a read
of another local never sees the store, and an index past the base local's end
writes outside it (a constant `struct { u32 a; u8 b[6]; u16 c; u32 d; }`
written by `((u8 *)&s)[i]` and mapped as `int v1; unsigned char v2; ...` with
`((char *)&v1)[a0] = a1`). An unread slot counts too: a call after the store
keeps the zeroed tail of `u8 b[12]` alive as `unsigned int v3` beside an
`unsigned long v1` at the base, and `((char *)&v1)[a0 % 0xc] = a1` then writes
past `v1`, which natively clobbers whatever follows it. The same holds for a
slot past a smaller array (`char v1[8]; unsigned int v2; v1[a0] = a1` for a
16-byte union), and for a separate constant local anywhere above a walked
buffer, which the guard therefore gives up on (`char v1[400]; unsigned int v2;
v1[a0 & 0x1ff] = a1;` for a 512-byte union with a constant word at byte 400).
A slot below that local spoils it too when it is read after the store: an index
into a word below an array can be printed from the array (`v1[a2 - 8] = a3`), and
the word is then read as it was before the store. A store whose own bound ends above the
slot (chapter 03) doesn't count: `g[n & 15] = c` leaves an `h` below `g` alone.
Neither does one whose index is not negative (`kuna_storereach.rs (least)`), as in
`v1[((a & 1) + 1) - 1] = c`.
The local holding a reach's base must also be able to hold it
(`kuna_storereach.rs (holds_reach)`): an array of bytes or of 2-, 4- or 8-byte
integers or unknowns, which ends at the next local and which the store writes by
byte (`v1[i]`, `((char *)v5)[i]` for the `int4 v5[4]` an ARM word read gives), or,
for a bounded reach, a float local; in both cases holding all of a bounded
reach. A 1-, 2-, 4- or 8-byte integer or unknown scalar counts as a one-element
array of its type. It is what the open range at the base becomes when the next
local starts one element above it: an ARM handler that saves its second
argument with `push {r0, r1, r4, lr}` above a 4-byte buffer it zeroes with a
word store maps the buffer as `uint4 v5` below `uint4 v6`, and the walk writes
it by byte (`v2 = &v5; ... *(uint1 *)v2 = *a0;`). An unbounded index can run
past it as past any array that ends at the next local, and the slot check above
withdraws the guard when anything a guard INDIRECT names lies there. Spoiling
such a scalar would print the unguarded analysis, which reads the value stored
before the indexed store in place of the bytes it writes: the zero folds into
the byte read and deletes the test and call after the walk, and an x86-64
`((char *)&v1)[a0] = a1` into an `unsigned short v1 = 0x1234` returns
`0x1234`. Any other local is
spoiled: an array of other elements may not be indexable by byte at all (a
16-byte SSE zero-initializer at the base types the buffer `undefined16 v1[2]`,
printed as `v1[0][a0 % 0x18] = a1`, which does not compile). A float
piece is spoiled when no single local covers it, or when its local is read as
an integer while a member of that variable is typed float
(`kuna_storereach.rs (read_only_as_float)`): such a read prints as a cast,
which converts the value (`(unsigned short)v1` of a `double v1`). Float ops,
copies and PIECEs into the range, and SUBPIECEs above the low end, which print
as the bytes (`v1._6_2_`), do not. `decompile_drive.rs
(decompile_func_full_with_override_dyn_prefollowed)` analyzes a spoiled
function (`Funcdata::spoil_stack_store_guard`) again from a freshly built copy,
not by a restart in place, so nothing the guarded analysis recovered (its
pending comments, its Override entries) seeds the second. When the guard kept a
slot only an unbounded store's whole window reaches, the first such copy keeps
the guard with that window cut to four elements, chapter 03. A function whose
layout ran an array on over the zero stores after it is tried again without such
runs, `Funcdata::withdraw_zero_runs`, before each of those steps. Each step is taken
twice: first with the guard on every slot of the frame, and where that is spoiled, with it
on only the slots that the function also writes by name (`Funcdata::guards_every_slot`,
chapter 03). Fewer slots can spoil that guard, so no step gives it up for the wider one. The
second try is left out where the layout splits or misplaces one of those slots already
(`Funcdata::named_slots_spoiled`).
After these steps
`kuna_storereach.rs (next_guard)` chooses how. Where a float kept the hints of a reach,
the guard stays on and every reach is bytes. Otherwise, or when that analysis is spoiled
as well, the guard is off, and the function prints the unguarded analysis: a read after
the store can print the bytes from before it. Such a function gets the warning
`stackstoreguard`, and so does one whose guard heritage gave up because a stack pointer
did not resolve (chapter 03), and one that guards only the slots written by name while it
reads another slot behind a store that may write it (`kuna_stackstoreguard.rs
(may_print_stale)`). Another example is a buffer written only by a walk through
a pointer kept in memory, which no guard covers, while the guard keeps its initializer
(clang `-O0` `p = (j & 1) ? u.b : v.b; *p++ = j;`).

**An out-parameter takes the callee's declaration (kuna `castobject`, default
on).** When two hints for the same bytes differ only in signedness, the ordering
`RangeHint::preferred` falls back to (`type_order`) ranks `unsigned` ahead of
signed, so a stack local the body reads with bit tests comes back `unsigned int`
even where the callee that fills it declares `int *`: `waitpid`'s status prints
as `unsigned int v5;` and the call as `waitpid(v2,(int *)&v5,0)`, with the
arithmetic shift of `WEXITSTATUS` casting the value back (`(int)v5 >> 8`).
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_castobject.rs
(declare_out_params)` runs in `restructure_varnode` after the three gathers and
before the layout decision. From the alias checker's additive bases
(`kuna_castobject.rs (frame_refs)`) it keeps an offset only when every base that
lands on it has no index and is read by nothing but direct calls, each at a
parameter whose type is locked (a declared or libc signature; a format-string
position and a prototype override do not count) and is a pointer to one plain 4-
or 8-byte integer `T`; a base that also flows into a copy, a store, a comparison
or arithmetic, a base at another offset inside the object, or two calls naming
different pointees decline the offset. Every hint inside `[start, start + sizeof
T)` must start at `start`, be exactly `sizeof T` wide, carry an integer or
unknown type, not be type-locked, and not be an indexed open range, so a byte
read of one half or a wider copy of the slot leaves it alone, and so does a slot
whose open hint the layout would stretch into an array because no hint starts
where the slot ends (the extra elements are bytes no access reads, and the
declaration would re-type them too). The pass runs after the `endptrbound`
coalesce, so a walked buffer is already a single hint there. `kuna_castobject.rs
(readers_agree)` then walks every read of the slot's Varnodes, through copies,
phis and the operators whose C result keeps the operand's type (`& | ^ ~`, a
right shift, a quotient or remainder, and `+ - *` and `<<` of an unsigned slot),
and requires every operator whose C meaning depends on the operand's sign (`<`,
`<=`, `/`, `%`, `>>`, a widening, and a `SUBPIECE` above the lowest byte, which
the printer spells as a shift) to compute with `T`'s sign. One reader that wants
the other sign declines the slot, and so does a reader the walk does not model
(an address, an index, a float conversion). The walk stops at a value stored
into another stack slot, which is that slot's own variable and is read at its
own declaration. A slot re-declared signed is also left alone when `+`, `-`,
`*`, unary `-` or `<<` reads it directly or through the expression it prints
into, because the binary wraps where signed C arithmetic is undefined, and when
a constant with its top bit set meets it in `==`, `!=`, `&`, `|` or `^`, which C
would sign-extend.

The declaration is what moves; a register copy of the value can take `T` with it
and then merge with another `T` variable whose live range it does not overlap,
one declaration fewer. A stack local is declared at the type of its address-tied
storage, which `ActionMappedLocalSync` paints from the Symbol after the main
loop, but the cast pass computes with the merged `HighVariable`'s type, the most
specific type among all its members. A slot stored from a register (`int st =
init;`) gains a member that carries the stored value's own type, so the variable
can keep `unsigned int` there while the declaration says `int`, and a cast the
cast pass would need against `int` is never put in. That is why a single
opposing reader declines: when every sign-dependent reader computes with `T`'s
sign, each cast put in against the old type converts to the declared type and
prints as nothing (`castimplied` sees an identity), and the rest are the
conversions C performs itself on assignment, argument passing and return. A
merge can still bring readers the walk never saw into the variable: a value
stored into the slot joins it through the COPY, and that value's own reads
become the variable's. `kuna_castobject.rs (reconcile)` runs at the head of
`ActionSetCasts`, after every merge: for each slot any pass re-declared whose
variable's type is not `T`, it repeats the walk over every member of the
variable and, when some reader disagrees, types the slot's storage and its
Symbol at the variable's type again, so the declaration and the cast pass agree
and the call casts the address as it did with the option off. The -O2 form of
`WEXITSTATUS`, a logical `v >> 8 & 0xff`, reads the slot unsigned, so the slot
stays as the frame read it.

**Alias blocking.** The `varmap.rs (AliasChecker)` collects every pointer
into the stack by walking additive expressions rooted at the spacebase input
(`funcdata_spacebase.rs (Funcdata::gather_additive_base)`), converts each to a
frame offset, and — the load-bearing heuristic — treats **everything after
the shallowest alias as potentially aliased** (`varmap.rs
(AliasChecker::gather_internal)`: `alias_boundary` is the minimum local-side
offset; `varmap.rs (AliasChecker::has_local_alias)` answers `offset >=
alias_boundary`; offsets below the parameter boundary, default `0x1000000`,
don't count, and on positive-growth stacks the test is disabled entirely —
queued outgoing parameters would always sit "after" the locals). On every
pass but the first (`ActionRestructureVarnode`'s `aliasyes = numpass != 0` —
first-pass aliases are unreliable because the pointer forms haven't
simplified yet), the sorted alias list drives
`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(Database::mark_unaliased)`: every stack Symbol *not* crossed by an alias
(walked in lock-step with the mapped ranges; symbols are visited by increasing
end offset because overlapping entries can appear in a different record-list
order; an alias inside a symbol's mapped range keeps that symbol aliased even
when an overlapping type-locked entry stopped propagation, and an alias more
than `0xffff` bytes back is ignored while aliases do not propagate through
unmapped gaps)
gets the `nolocalalias` flag. That flag is what lets `RuleIndirectCollapse`
delete the per-call INDIRECT effects heritage placed on the local — without
it every call kills every local's value. A type-locked Symbol is there from the
first pass, before a frame that is realigned in several steps (`addi r9,r9,31;
rlwinm r9,r9,27,5,31; rlwinm r29,r9,5,0,26` on PowerPC) shows which address a
call takes, so each pass gives it a fresh verdict and `sync_varnodes_with_symbols`
takes the flag back from its Varnodes: upstream keeps the first one, and a store
to a retyped local that only the call reads was removed as dead
(`tests/stages/kuna-lockedalias-ppc.xml`). This is exactly where **`option
aliasblock`** acts (`alias_block_level` on the architecture, default 2): a
*type-locked* Symbol *stops alias propagation* by dtype class (aliases do not travel through it; the locked symbol itself keeps an alias that already reached it) — level 0
never, level 1 locked structs, level 2 (the default) locked structs and
arrays, level 3 every locked Symbol. The trade is explicit: raising the level
trusts the user's types over the pointer analysis; lowering it keeps
stores-through-pointers alive at the cost of INDIRECT clutter. Two tail
refinements: a return value staged in an unaliased stack slot is unmapped
rather than promoted to a spurious local (`funcdata_spacebase.rs
(Funcdata::check_unaliased_return)`), and a *zero-offset* use of the raw
stack pointer gets a `PTRSUB(sp, #0)` spliced in so the type system renders
`&local` instead of the bare register (`funcdata_spacebase.rs
(Funcdata::annotate_raw_stack_ptr)`).

**A frame address behind a join (kuna `kuna_framejoin.rs (resolve)`).** Where
the compiler spec's local range holds the word at the entry stack pointer, that
pointer can join another value: Carmel can be entered with a load of `sp` in
flight, and a push leaves its store address in a register that a later store
overwrites. A join that takes the entry pointer unchanged gets
`PTRSUB(sp, #0)`, the address of that local, and assigns `&v1` to a variable
of its own. Without it, the entry `sp` shares one variable with every pointer
it joins, and each assignment to that variable prints as a write to the stack
pointer's storage. Joins in a loop count too. Where a later use adds to or
subtracts from the joined pointer, `sp` stays: the sum would step off the local.
The export then reads the stack pointer's storage name, which it declares but
does not define (`tests/stages/kuna-carmel-joined-frame.xml`).

When a copy or join feeds a saved stack pointer back from the loop, its
offset stays on that edge. Acyclic paths through up to 32 joins behind a
saved pointer can still reach a local slot.

A sum of a constant and a join moves ahead of the join only where the join
reads a saved generation of `sp`, not for a choice between local and nonlocal
buffers. The saved pointer can have an offset from a previous join.
`RulePushMulti` leaves the equal offsets on the incoming edges once type
recovery starts (`keeps_offset`). Pulling them out would undo the frame
rewrite on each pass. `join(sp, loaded) - 2` is no frame slot, so the constant moves
ahead of the join, to `join(sp - 2, loaded - 2)`, and the first input is an
ordinary local. The other path keeps the address it was given. In a loop the same offset must
come back on every path. A push of two words around an indirect call and a
matching pop qualify, even if a pending write to `sp` can replace the saved
base. The local path then names each saved word, and the other path still uses
the supplied address (`tests/stages/kuna-carmel-callback-frame.xml`). A loop
with drift, an unrelated base, or more than 32 steps keeps its sums. Outside
loops the limit is 32 joins behind one address, where a join
that several paths reach counts once. For a join that can select entry `sp`
itself, or a load that steps back to it from below, copies and constant sums do
not count as joins (`tests/stages/kuna-carmel-third-save.xml`). A pop can read a saved
word after several joins and constant steps. If those steps cancel and the save
dominates the load, the save stays live. Each word named this way gets an address
of its own. Where arithmetic on the joined pointer goes on from such words, for
example in a loop, consecutive words of compatible types stay one array (`walked`, read by
`Funcdata::gather_open`; `tests/stages/kuna-carmel-frame-walk.xml`). When one address passes through a join, a constant step to a DATA load or
store also gives a minimum extent. For example, storing two return words
through `q[1]` and `q[2]` needs three words at a frame address that reaches
`q`, even if the other two addresses never take part in the join. A pointer
calculation without an access gives no such bound. An address
can also go through memory, `*p = &v1; q = *p; q[2] = x`, as `ccarm` compiles a
local pointer to an array. The last byte of an access through `q`, including
all words of a long load or store, gives the minimum extent at `v1` (`accessed_extent`,
`tests/stages/kuna-carmel-frame-reload.xml`). `q` has to be that address
(`read_back`): the load runs after the store on every path, reads the same word
of the same space, and no other store through `p` always lies between. A shift
of the stored word counts only where it is the mode of the data moves.
Neither array takes the word at the
entry stack pointer: stack offsets wrap around there, so the layout has no object
that goes across, and that word stays a local of its own (`last_index`). A walk
across that boundary is not recovered. A `COPY` or `CAST` between
two joins, or before the constant, does not hide the next join.
A path can also resolve to the return address, for example in a function that
pops more than it pushed. The caller saved that word, and a recompiled caller
saves another one, so no local is declared for it. The address prints as a
distance from the entry stack pointer (chapter 09, `kuna_callerstack.rs
(saved_return)`), and a warning says that the C has no object there
(`tests/stages/kuna-carmel-saved-link.xml`).

**What counts as a pointer escaping (kuna `kuna_cookiescramble.rs`, always on).**
The escape sites `gather_additive_base` records are the *non-additive* uses of
a stack-pointer-derived Varnode: the walk follows `COPY`/`INT_ADD`/`PTRADD`/
`PTRSUB`/`INT_SUB` chains and treats every other use as "this address left our
sight". An `INT_XOR` is not an address computation, and MSVC's `/GS` prologue
mixes the raw stack pointer into the frame cookie with one (`mov rax,
[__security_cookie]; xor rax,rsp; mov [rsp+N],rax`). Read as an escape it
records a site at the *bottom* of the frame — the shallowest offset there is —
so `has_local_alias` answers yes for every stack location in the function.
That answer is consumed by the call-site input recovery
(`funcdata_callsite.rs (check_input_trial_use)`, §4): a stack argument trial
whose slot is locally aliased is scored *no-use*, its CALL input is replaced
with a constant `0`, and the argument's computation is dead-code eliminated.
The result is that every stack-passed argument at every call site in a `/GS`
function is dropped — visibly, the variable tail of a `...` prototype never
appears. An `INT_XOR` no longer records an escape site, and the boundary is decided by the genuine address-forming uses. The
exemption applies **only** to the checker the call-site recovery builds
(`Funcdata::build_alias_checker_deferred` / `Funcdata::alias_gather_access`);
the local-layout gather (`gather_open`, which drives the `RangeHint` open
ranges above) always answers upstream, so stack-variable layout is unchanged
either way. The rule is not conditioned on the XOR's second operand — whether
the cookie is loaded or has been folded to an immediate is a property of the
optimizer, not of the aliasing — and its cost is a deliberately masked pointer
(`p ^ mask`, dereferenced after a second `^ mask`), whose base stops counting
as escaped.

The same call-site checker passes over one more use, and only in a function
whose stack-pointer solution rests on a guessed pop (some call's pop is neither
stated nor proven): a stack address the call hands a register its direct
callee reads (`calleereginputs`, the `this` of `lea ecx,[esp+N]`; chapter 04)
is not an escape site there (`funcdata_spacebase.rs (gather_additive_base)`,
`p4_calls/kuna_calleereginputs.rs (skips_read_operands)`). A pop the solver
guesses short moves every later offset, so such a `this` can land below the
outgoing-argument slots of calls on the other side of the guess and take their
stack arguments with it; before the callee's reads were known the operand was
dead and recorded nothing. Where every pop is settled the operand counts like
any other escape, which is what keeps a constructed local's fields from being
read as the next call's stack arguments.

**Name recommendations.** A namelocked-but-NOT-typelocked local never
survives restructure — `clearUnlockedCategory(-1)` removes every non-typelocked
category-less symbol at the pass head — so its *name* survives separately: C++
harvests such symbols into `ScopeLocal::nameRecommend` records and re-applies
them at naming time (`recoverNameRecommendationsForSymbols`, varmap.cc:1050 —
run at the top of `ActionNameVars::apply`).  The kuna port carries the record
type (`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(NameRecommend)`) with a list on the scope
(`ScopeLocal::add_recommend_name`/`ScopeLocal::name_recommendations`) and
applies it in the `ActionNameVars` port
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(recommended_name_for)`): a high whose name representative matches a record's
storage + size wins the recommended name — the use-address selects the arm
(invalid = address-tied whole, `entry-1` = a function input, else the defining
write's address) — before both the container bind and the `vN` allocator.
The address-tied arm is upstream's at the Symbol level too
(`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(ScopeLocal::recover_addrtied_name_recommendations)`, run at the head of the
naming pass): the address-tied Symbol whose entry starts at the recorded
address is renamed whatever its size, and the per-high arm then defers to it.
Ghidra records its 8-byte `local_res18` for a home slot the restructure maps
as a 16-byte array; renaming only the 8-byte store's high split the store and
the call's argument into two variables.
A record inside a Symbol that starts below it names nothing, as upstream's
`findOverlap` entry must start at the recorded address. Ghidra's analysis
records a local for each slot the code touches, such as a buffer's `short` field
(`local_56` in `struct faillog`) or each 8-byte store that zeroes an `int[10]`.
Naming that slot's high printed the field as a variable of its own beside the
buffer that `fread` fills, or declared unused `undefined8` locals over the
array.
A variable whose storage is a HASH rather than an address needs the parallel
list: C++ keeps `dynRecommend` and re-applies it through
`DynamicHash::findVarnode` (varmap.cc:1557-1573).  kuna ports that too
(`ScopeLocal::add_recommend_dynamic` /
`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::kuna_apply_dynamic_recommendations)`): the recorded hash resolves
back to its Varnode, and when that Varnode's high is still unnamed it takes the
recommended name AND a dynamic Symbol carrying the same hash — so the
re-encoded `<localdb>` hands Java a `<mapsym type="dynamic">` it resolves to
the very variable the user renamed.  The hash is computed with the upstream
budget of 8 because Java hardcodes the same (`DynamicHash.java:440`) and a hash
the two sides disagree on cannot round-trip — deliberately NOT kuna's own
budget of 16, which only has to satisfy kuna's own analysis.

PLACEMENT is a real divergence.  Upstream runs the `dynRecommend` loop AFTER
`linkSymbols`, so every high already carries `getSymbol()` and the loop merely
RENAMES an existing Symbol under three guards (`sym == 0`, wrong scope,
`!isNameUndefined`).  kuna's naming pass fuses linking with the `vN` default
assignment into one location-ordered walk, leaving no "after linking, before
defaults" point; the loop therefore runs FIRST and CREATES the dynamic Symbol.
Because no high is named at that moment, the ported per-high guard is vacuous,
so the equivalent guard is applied against the SCOPE instead: a hash landing on
storage the walk is about to bind to a real Symbol — a `function_parameter`, or
any Symbol that already has a defined name — is skipped.  Without it a stale or
shape-shifted host hash could take a parameter's variable, and that high's
`<high symref>` would stop pointing at the parameter.

The lists' only producer today is ghidra-mode's host-`<localdb>` seeding (the
GUI rename persistence loop, chapter [00](00-overview.md)); the standalone
pipeline never adds a record, so both passes are structurally inert there.
The C++ `collectNameRecs` harvest (standalone symbols → records) remains an
unported follow-up.

**Keep the resolved Symbol identity through naming.** `name_local_highs_angr`
selects the smallest containing entry with `query_container_for_link(addr,
usepoint)`, matching `Funcdata::linkSymbol`. Its undefined-name and parameter-
name overrides must rename that returned `SymbolId` directly
(`ScopeLocal::resolve_default_name_for_link`); re-querying by storage alone can
select another register Symbol with the same address but a different use limit.
The one-usepoint Symbol then names only highs whose definitions resolve to that
entry.

**The scope wire encode.** The whole local scope marshals out for the
ghidra-mode `decompileAt` response as the `<localdb>` element
(`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(ScopeLocal::encode)`, the varmap.cc:462 port): the `main=` stack space and
`lock=` attributes, then the `<scope>` document
(`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(Database::encode_scope)`) — the positional `<parent>` + `<rangelist>` pair
(Java's `LocalSymbolMap.decodeScope` skips its first two scope children
blind, so both are always written; the parentless private database writes its
own id), then the `<symbollist>` of `<mapsym>`s in nametree order.  Each
mapsym is `Symbol::encode` (header: name, the UNCONDITIONAL nonzero id, the
lock/storage flag attributes, `cat` and — for a parameter — the slot `index`;
body: the data-type reference) followed by its storage entries
(`SymbolEntry::encode`: a `<hash>` for a dynamic entry, a plain `<addr>`
otherwise, each with its uselimit `<rangelist>`; piece entries are skipped).
Category-0 symbols with exact parameter storage are what the Java rename path
compares against the database (`checkFullCommit`) — a mismatch would turn
every rename into a whole-signature rewrite.  Symbols with no entry, no id,
or a zero-sized type are skipped defensively (each is a Java-side hard throw
that would discard the entire decompile result); none arises through the kuna
creation paths.

## 6.3 Dynamic hashes

A stack local is addressed by its offset, a register by its storage — but a
decompiler-internal temporary or a constant has no storage that survives
re-decompilation, so an assertion attached to it ("this constant is an
equate", "this union access uses field X") needs a different identity. The
identity is a 64-bit hash of the value's *local data-flow neighborhood*
(`decompiler/crates/kuna-decomp/src/p6_variables/dynamic.rs (DynamicHash)`):
starting from the root Varnode, grow the sub-graph one edge layer at a time
(four methods of increasing reach for Varnodes, methods 0–3; three for op/slot
roots, methods 4–6), fold every edge through CRC32 in a deterministic order,
and pack the 32-bit neighborhood hash with the root's op-code, slot, and
method. Op-codes are hashed through a lumping table
(`dynamic.rs (TRANSTABLE)`) so cosmetic rewrites don't change identity:
NOTEQUAL hashes as EQUAL, SUB as ADD, PTRADD/PTRSUB as INT_ADD, CAST is
skipped entirely.

**Uniqueness under repetition** (`dynamic.rs (DynamicHash::unique_hash)`).
Structurally identical code (an unrolled loop) produces colliding hashes at
one address. The resolver cycles the methods, collecting for each the list of
same-address Varnodes with an equal comparable hash, and keeps the *smallest*
collision list not exceeding the budget; a singleton wins immediately. If no
method reaches uniqueness, the champion list's *position* and *total* are
packed into dedicated bit fields of the hash (bits 49–51 and 52–54), making
"the 3rd of 5 identical values at this address" a stable identity. When even
that fails — every method's list overflows the budget — the hash is 0 and the
consumer errors: `decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::build_dynamic_symbol)` aborts the request with "Unable to find
unique hash for varnode".

*(kuna, Ghidra issue GH-8467)* **The wide collision budget** — upstream
hard-codes the collision budget at 8, which dense unrolled AArch64/Go NEON
loops overflow, turning the whole decompilation into that abort. kuna's own
analysis uses 16
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_dynamichashmax.rs
(MAX_DUPLICATES)`, always on): collision lists of up to 8 still encode exactly in
the 3-bit position/total fields, and a 9–16-entry champion escapes the
"Unable to find unique hash" abort — its overflowing position/total then makes
re-binding fail dormant rather than mis-bind. The budget is passed to
`unique_hash` at the call sites (e.g.
`decompiler/crates/kuna-console/src/ifacedecomp.rs` for the console
`force varnode` path).

**Addressing across re-decompilations.** A dynamic Symbol persists as
(first-use address, hash). On the next run,
`dynamic.rs (DynamicHash::find_varnode)` gathers the Varnodes at that address,
re-computes their hashes with the recorded method, and re-binds on match; an
IR that simplified differently simply fails to match, and the assertion lies
dormant rather than mis-attaching. Two scheduled consumers do the binding:
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionDynamicMapping)` inside `mainloop` — the *early* mapping, which pins
the matched Varnode as mapped storage precisely so copy-propagation cannot
dissolve the value before anyone sees it — and `(ActionDynamicSymbols)` in the
post-fixpoint tail (twice: once inside the merge phalanx, once before naming)
for the final attachment the printer reads. Because kuna's fullloop *does*
collapse the carrier COPY that upstream preserves, `ActionMergeRequired`
re-runs the (idempotent) early mapping right after the forced merges
re-materialize those COPYs (`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(ActionMergeRequired)`), so the Symbol guard of `merge_test_required` (§6.1)
still sees the binding and keeps the dynamic temporary a distinct variable.

## 6.4 kuna extensions

**An integer read from a union.** A copy inserted to shorten a live range
keeps the common integer type of the fields when every redirected reader
copies that type or joins integers of the same width. A join can change the
signedness, not the bits. Mixed field types do not qualify.

Shipped defaults below are the `phases.toml` settable rows (mirrored into
`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)`); module doc-comments in this folder predate the
default flips and may state stale defaults — `phases.toml` is the source of
truth.

**(angr) `option foldcallret` — call-return folding into the use site**
(default **on**, DIV-14). Ghidra forces every call output explicit
(`base_explicit`'s call arm, §6.1), so a call result always spills:
`v5 = timespec_cmp(...); if (v5 <= -1)`. angr folds a single-use call return
into its consumer. The kuna port
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(call_output_foldable)`) relaxes the forced-explicit rule only when the fold
is provably order-safe — marking a call output implied *moves the call's
evaluation* to the use site, so the predicate demands: exactly one descendant
and it is not a phi (no single textual evaluation point); use in the *same
block*, strictly after the call; no op between them that is a call or
touches memory (LOAD/STORE/CALLOTHER — LOAD included because the call may
STORE what the intervening LOAD reads); and no non-marker op between them
that *reads a value the call indirectly writes* — an input defined by an
INDIRECT whose iop input names this call (kuna GH-181: the snipped
out-parameter COPY `Merge::snip_reads` places right after the call would
otherwise have the call text sunk past it, handing it the pre-call value;
marker ops are skipped since a later call's own INDIRECTs chain the earlier
call's versions without any textual evaluation point). Anything else stays
explicit: false negatives over reordering bugs.

Both order checks walk the basic block's intrusive operation links from the call
to the relevant endpoint, without first copying the entire block or searching
for endpoint indices. The first check excludes the consuming operation; the print-point check includes
its endpoint and keeps its existing expression-chain exemptions. Encountering
a barrier or failing to reach the endpoint declines the fold. No operation-order
cache is retained, so IR edits and order renumbering are observed immediately.

A barrier set stated in opcodes is not the whole of "writes something the callee
can read". Heritage promotes a write to a fixed global address into a plain
`CPUI_COPY`, which no opcode test catches, so `int t = f(7); k = 42;
return t + k;` once folded to `k = 0x2a; return f(7) + 0x2a;` — the binary
returns 50, that C reads 91 (kuna GH-657). The barrier set is therefore stated
in storage as well as opcodes
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(op_is_barrier)`): a barrier is a call, a `CPUI_LOAD`/`CPUI_STORE`/
`CPUI_CALLOTHER`, **or** any op whose output varnode is persistent or
address-tied
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(op_writes_tied_storage)`). A global's output is persistent; a frame slot's is
tied to its stack address, and the callee can reach one whenever the frame
address escaped into it — an escaped slot is *not* held back as a `CPUI_STORE`,
heritage promotes it like any other. The cost is declining over a frame slot the
callee could not have reached.

One op with a tied output writes nothing: a `CPUI_COPY` back into the storage
its input already occupies
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(op_is_self_copy)`). `RuleIndirectCollapse` leaves that shape behind — `glob =
COPY glob` — wherever a call turns out not to write a global it carried an
INDIRECT for, and it stores the value that is already there, so it is exempt
(a volatile location is not: there the access itself is the effect).

That span ends at the single use, which is the call's textual home only when the
use op is itself a statement; when the use op's own output is *implied* the
expression keeps travelling and is evaluated wherever that value is finally
consumed. So the call output is re-examined in `ActionMarkImplied`
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(check_implied_cover)`), where the descendants-first walk has already classified
the chain below the use and the landing statement is therefore derivable
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(print_chain)`); a landing statement in another block, or one with a write in
between, keeps the call spilled
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(fold_print_point_is_order_safe)`). The ops of that chain are themselves exempt:
each consumes the previous one's value, so the call is evaluated before them in
the folded text exactly as it is in the binary.

Over that second span the question narrows to **writes**
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(op_is_write_barrier)`): a call, a `CPUI_STORE` or `CPUI_CALLOTHER`, or a write
to persistent or address-tied storage. `CPUI_LOAD` is a barrier only up to the
use. Up to the use the call may `STORE` what a `LOAD` reads, and the folded text
lands behind it. Past the use a read is printed *beside* the folded call, inside
the one statement the chain collapses into, and C evaluates operands in any
order: for `u64 m = mark(&t, 17); return t + m;` the text `t + mark(&t, 17)` lets
a compiler read `t` before the call that changes it. So each statement in the
span, the landing one included, may not read what the call can write: memory
through a `LOAD` that runs after the call, or, behind the call's own INDIRECT, a
global or a local whose address goes anywhere but to the function's own loads,
stores and comparisons and to functions like `memcpy` that keep no pointer
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(statement_reads_effect_of, is_open_to_calls, keeps_no_pointer)`). A register is neither: `*a1 =
sink(1);` stays one statement. A value loaded before the call gets a statement of
its own, because it crosses the call. The old value of a local whose address was
handed on does not: `fill(&t); u64 o = t; return mark(&t, a) + o;` prints `return
mark(&v1,a0) + v1;`. A read through the call's own result (`*f()`) follows the call in any order
and is exempt. So are a direct read of read-only memory, which no call writes (an
indexed read is a `LOAD` and counts), and the C library's functions that write
nothing, its locators and `strlen`, `strcmp` and the like: `__ctype_b_loc()` stays
inlined beside the loads it is printed next to, and `dat_33798 = *__errno_location();`
stays one line.
`foldcallretphi` asks both questions in full over the whole distance, for its own
folds; the `foldcallretphi` entry below has that half. Provenance:
`docs/features/gh657/`.

The second span also keeps ordinary calls ahead of separate printed statements
that read their own INDIRECT effects. A phi-edge COPY can snapshot an updated
out-parameter after the call but before its result's final branch condition;
folding the call into that condition would print the snapshot first and read
the pre-call value. Such explicit snapshots keep the call in its own statement.
The guard follows their implied input expressions through at most 64 varnode
visits, so a CAST or arithmetic expression cannot hide the updated memory read;
an exhausted proof also keeps the call explicit. Already explicit input values
terminate this walk, and the walk allocates no collection for ordinary calls.
COPYs whose input and output already share one high are excluded, matching the
later copy-marker pass that suppresses their redundant statements. A value not
yet classified remains a possible separate statement: the descendants-first
marking walk may later force it explicit, and does not revisit already implied
calls. Pending input expressions are therefore followed too; only an already
explicit input terminates their expression walk.
Implied reads that remain inside the same expression retain the existing span
rule, and reads of unrelated call effects do not add a barrier.

The same chain also decides whether the folded call is evaluated at all
(kuna GH-684). P-code's `BOOL_AND` and `BOOL_OR` evaluate both operands, and
every op of the chain can sit in the call's own block, but the printer emits
them as C's `&&` and `||`, which skip the right-hand operand whenever the
left-hand one decides. So a fold whose value reaches input 1 of a `BOOL_AND` or
`BOOL_OR` anywhere along the chain keeps the call in its own statement
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(chain_reaches_short_circuit_rhs)`). gcc -O0 compiles `int r = tick(a); if ((r
== 0) & (a > 5)) puts("A");` to one block (`call tick; cmpl $0,-4(%rbp); sete
%dl; cmpl $5,-0x14(%rbp); setg %al; and %edx,%eax`), and the fold used to print
`if (a0 <= 5 || tick(a0)) return;`: the binary always calls `tick`, that C
only when `a0 > 5`. It now prints `v1 = tick(a0); if (a0 <= 5 || v1)`. Input 0
is printed on the left and is always evaluated, so clang -O0's `(tick(a0) ||
a0 <= 5)` still folds. The other places the printer evaluates an expression
conditionally are structural and never on this chain: the second block of an
`if (a && b)` built from two blocks, and the arms of an `iteregion` `?:`, are
blocks of their own, which the binary also runs only conditionally, and a fold
never leaves the call's block. Flipping a condition later
(`opFlipInPlaceExecute`) swaps `BOOL_AND` and `BOOL_OR` without swapping their
operands, so the side the call was checked on is the side it is printed on.

The direct call output may have one descendant even though a derived value
later fans out. For example, `u = (ushort)f()` gives the call one `SUBPIECE`
descendant, while `u` can feed a loop comparison and a post-loop store. If the
ordinary multiplier analysis made `u` implied, the printer would recursively
emit `f()` at both sinks. Before multiplier analysis, kuna therefore walks an
implied expression at each multi-use root back through its defining ops. If it
reaches a call that passed the fold predicate, the derived root remains explicit
and becomes the single textual evaluation point. Already-explicit inputs stop
the walk. The traversal follows only operands that the ordinary multiplier
analysis can print as part of the expression: it skips a LOAD's space input, a
PTRADD's multiplier, and SEGMENTOP metadata.

When the predicate passes, the output falls
through to the ordinary implied machinery of §6.1 — the fold itself is just
`if (timespec_cmp(...) <= -1)` emerging from the printer's normal recursion.
`off` restores the upstream always-spill form byte-for-byte; four datatest
files pin that form via per-test opt-outs (DIV-14, `docs/history.md`).
Provenance: `docs/features/call-return-variable-folding-dcde82/record.json`
(ablation: 5 upstream assertions change; measured speed delta −3.2%).

**(angr) `foldcallret` past the merge phalanx**
(default **on**). `foldcallret` relaxes only the first of two gates. A call
output it lets through is re-examined by `ActionMarkImplied` in
`coreaction_cleanup.rs (check_implied_cover)`, whose third arm
(`merge.rs (Merge::inflate_test)`) forces a value explicit when one of its
operands has another live SSA version of the same HighVariable over the
candidate's internal cover — inlining would then print an operand where a
different version of it holds. Upstream never reaches that arm with a call
output, because Ghidra marks every call output explicit one pass earlier, so it
is only with `foldcallret` on that it sees this shape at all. What it finds is
usually self-inflicted: a call may write any global, so the call carries a
`CPUI_INDIRECT` over every global it might touch, and passing one of those
globals as an argument (`v3 = sub_3700(stdin,v7); v1 = 1; v12 &= v3;`) is enough
to put a second version of the operand's high over the call output's cover. The
colliding version is produced by the very call being moved.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_foldcallretphi.rs
(conflict_is_self_call_effect)` discounts exactly that case: the rejection is
ignored only when at least one instance of the operand's high collides and
*every* colliding instance is the output of an INDIRECT whose effect op is this
call. The collision is about versions, not order: the folded text performs the
operand read and the call's own write at one point, exactly as the spilled form
does. Three conditions bound the discount itself. First, a high that belongs to
a `VariableGroup` declines: `inflate_test`'s second loop reasons about
overlapping storage rather than versions, and its rejections are never
discounted. Second, a use op that itself reads an INDIRECT effect of the call
declines, since the folded text would otherwise name the operand's high both as
the call's argument (pre-call) and as an operand of the use (post-call). Third,
the call's output has to carry everything the callee returns
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_foldcallretphi.rs
(call_output_is_full_width)`). A locked output is the callee's declared type and
qualifies. An unlocked one qualifies only when no wider return storage contains
it. An unlocked `eax` read out of `rax` does not qualify: the callee may write
all of `rax`, and its own decompilation prints that width (`sort` O2's
`sub_c5b0` is `unsigned long` and ends in `return 0xffffffff;`), so the spilled
local's `int` declaration is the only place the narrowing is written down.
Folding it away turns `v15 = sub_c5b0(stdin), v15 == -1` into
`sub_c5b0(stdin) == -1`, which against that prototype is never true. The
return registers are one place to look, and the model's answer for a wider
integer is the other: the discount asks where the model would return an `int`
of each power-of-two size above the output's, up to `long long`, and declines
when that storage contains the output. That catches the joined pairs the register entries
do not show: `edx:eax` on i386, which `x86gcc.cspec` declares as a join entry
for 5 to 8 bytes, and `r0:r1` on ARM, which is a model rule and not an entry at
all. On i386, `if (v1 != -1)` after `v1 = big(g)` against a `big` kuna prints as
`unsigned long long` and that returns `0xffffffff` in `eax` and 0 in `edx` would
otherwise fold into `big(g) != -1`, which returns the other branch. So on a
32-bit target an undeclared callee's output never folds under this option.
Pairs wider than `long long` (`rdx:rax`, `x0:x1`) are not asked about. They
carry `__int128` or a two-word struct, and counting them would mark every
64-bit output narrowed.

How far the call travels is the rest of this option's question, and it is asked
here rather than borrowed from `foldcallret`
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_foldcallretphi.rs
(print_point_is_order_safe)`): from the call up to the landing statement nothing
may be a barrier — any opcode in `foldcallret`'s first set, or any op writing
persistent or address-tied storage, the self-copy exemption not applied — and
nothing up to and including that statement may read a value the call writes
indirectly. Nor may the call's value reach a `BOOL_AND` or `BOOL_OR` as its
right-hand operand anywhere along the chain the expression travels through
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_callretfold.rs
(chain_reaches_short_circuit_rhs)`, the rule `foldcallret` asks of its own
folds). Both ops evaluate both operands, and every
op of the chain can sit in the call's own block, but C prints them as `&&` and
`||`, which skip the right-hand operand when the left one decides. gcc -O2
compiles `r = fflush(stdout); gflag = (r == 0) && (a > 5);` to one block
(`call fflush; test eax,eax; sete dl; cmp ebx,5; setg al; and eax,edx`), and
folding the call prints `gflag = 5 < a0 && !fflush(stdout)`: the binary always
calls `fflush`, the C only when `a0 > 5`. The left-hand operand is always
evaluated, and the printer emits input 0 on the left, so a call that reaches
input 0 (`(ferror(stdin) || 5 < a0)`) still folds. A structured `if (a && b)` built from two blocks is
not affected: there the call sits in the second block and the binary skips it
too. `foldcallret` declines the same folds of its own before this option is
consulted, so the two never disagree on an operand. Without the
barrier half `betaflight`'s `sub_8051ac4` emits its
`sub_80515b4(dat_200181a4)` *after* an `if (dat_200019cc & 1)` that the binary
evaluates after the call — a call moved past two global reads it may itself
write; the discount is sometimes the only thing that was holding such a call in
place, which is why the guard has to reach the landing statement rather than the
use. Narrowing the INDIRECT half to the landing statement alone lets `ssh` O2
`sub_4fd30` print `sub_3fa80(v2,v3)` after `v5 = v2`, a copy of an escaped stack
slot the binary reloads at `0x4fe98` — GH-181's shape — and adds one such fold on
`ssh` O2 and one on `tar` O0.

This guard is deliberately wider than the two `foldcallret` runs, and stays as it
shipped: the folds it releases are ones the merge machinery was holding, so what
the self-effect discount renders differently is decided exactly as it was before
GH-657. The only thing the option inherits from that fix is what
the fix changes in the default rendering — measured per function on `ssh` O2,
`dpkg` O2, `bash` O2, `tar` O0 and `grep` O0 in `docs/features/gh657/`.

It is on by default. The effect is a call spill removed and its expression
printed at the use: `v31 &= 0xffffffff; if (strcmp(v98,optarg))` in `sort` O2
`main`. Because marking a value
implied re-dirties its operands' covers, a neighbouring value occasionally fails
its own implied test and gains a statement of its own at the position its
defining op already had (the loads `find` O2 `sub_f400` passes to
`__snprintf_chk` become statements just ahead of it) — the conservative direction, and the reason the declaration count falls
by less than the number of folds. What the default buys and costs was measured
on the flip itself. Over `fmt`, `ls`, `sort` and `du` at O0 and O2 (2,918
functions) 30 functions change and the emitted C declares 14 fewer locals and 7
fewer single-def/single-use temporaries. Over those and 24 more stripped binaries
(11,279 functions) the `--json` `variables[]` surface decbench scores keeps the
same (kind, type, stack offset, size, argument index) multiset in every function,
with only `vN` names and line spans moving; every declaration this removes is a
register local, which `variables[]` had no row for until `kuna_reglocals.rs`. Each hunk is a fold, one of
those operand hoists, a renumbering, or the declaration that went with them. A
folded call is never moved past a call, a load, a store through a pointer, a
global write or a branch, and never into an operand of `&&` or `||`. The most it crosses is an assignment to a local whose
address is never taken: a register (`v31 &= 0xffffffff`, `v1 = 0`), or a stack
slot nothing can reach, such as the phantom return-address slot `ssh-add` O2
`sub_9cb0` writes (`v17 = 0xa04c`).

Two costs remain. The first is positional: removing a declaration renumbers the
remaining `vN` locals, and `--assert type vN` / `--assert name vN` address a
variable by that auto-generated name, so a directive written against the pre-flip
output can name a different variable. The second is signedness at equal width:
the width condition keeps every narrowing of an integer up to `long long`, but a full-width unlocked output is
still typed by this function's own reads, so a callee printed `unsigned long`
whose caller spilled its result into a `long` loses that conversion when folded.
It only matters under a relational comparison, a shift or a division, and over
the 32 binaries no folded call of an undeclared callee feeds one; every such use
is a declared library call or already prints a cast (`(long)lseek(..) < 0`).
`--option foldcallret off` restores the spilled form byte-for-byte, along with
every other call spill.
Provenance and the corpus sweep:
`docs/features/foldcallretphi/`.

**(kuna, GH-8500 and #810) `option stackalias`** (default **off**,
destructive). An address of frame storage can escape into a global and be
reloaded before a later read. That read does not necessarily become a reader of
the frame SSA values, so dead-code elimination can erase the writes that the
physical memory read needs. The general heritage delay fixes GH-8500's original
control but does not cover this escape.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackalias.rs`
(`holds_store`) identifies physical `stack_store` writes in the local frame
space. With `stackalias on`, `deadcode_apply` in
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs` holds them
live before its consumption walk. `ActionVarnodeProps` retains these holds
instead of clearing and re-seeding them on every iteration; clearing them
would report a fresh change forever. The option reaches the per-function
`ArchContext`; refinement pieces retain their physical-write mark through
`splitstorekeep`. Ordinary copy propagation is unchanged. Global writes marked
by store lowering are excluded by the frame-space check.

The same hold is always on, independent of the option, for a function that
publishes a frame address: a live COPY of a frame address into persistent
storage, a STORE of one outside the stack space, or a `write_volatile` user op
whose value is one. Storing the address is the escape, so the frame stores a
later reader can reach through the reloaded pointer stay live. The hold covers
every alias-checked frame byte, since a published pointer can point into the
middle of an object, be indexed below itself, or lead to a lower local through a
published record. `prepare` records the lowest published offset seen in any pass
and keeps it for the rest of the function's analysis. A write held only by the
publication and lying wholly below that offset is still dead once every path
fully overwrites it before a LOAD, call, user op or return: the bounded search
(`kuna_stackalias.rs (stores_transparent)`) steps over STOREs for it, since a
STORE reads no memory. Without that, MSVC's `push ecx`, which allocates a local
below the SEH record it then links into `fs:[0]` and zeroes with
`and [ebp-0x10],0` after the link, kept a dead store of ECX live and made ECX a
parameter. Without it, a frame whose bounded local view admission is refused
(§6, `kuna_localstackviews.rs`) printed reads through `object_pair` of a local
that was never written, and an x86 SEH registration record linked into
`fs:[0]` lost its handler and state fields. Frames whose address only reaches
calls or other frame slots keep the option's default. A STORE counts as a frame
slot when every origin of its destination pointer is the frame base, through
copies, phis and pointer arithmetic with any offset
(`kuna_stackranges.rs (frame_based)`): an `alloca` area that receives
outgoing variadic arguments, or a cursor into a local `iovec` array, is not a
publication.

The policy excludes proved `NoLocalAlias` spills and computes potentially aliased
bytes before each dead-code pass. A bounded control-flow search follows every
successor with the bytes that still belong to the old write. A physical write
removes the bytes it covers. Any call, load, store, return or overlapping frame
read that precedes complete coverage keeps the old hold. Joins and loop entries
are keyed by block, position and remaining-byte mask, so distinct path states are
not collapsed. Exceeding the 4096-step budget keeps the hold conservatively.

An initialization overwritten by every branch, or by a loop that must execute,
can therefore disappear. A branch that leaves its bytes intact, or a loop that
may be skipped, keeps it. Byte masks also let `push rax` used to reserve space
avoid forcing an eight-byte object when only its overwritten upper four bytes
escape; an initialized whole word whose upper half escapes stays live. Unknown
effects remain barriers. This does not repair conflicting layouts by itself. Keep it explicit per function; aggressive
mode no longer implicitly enables this physical-write policy. `escaped_alias` in the authored
`lifetimes_stack_x86_64` fixture loses both writes with the option off; the
option-on body keeps the physical initialization and overwrite.

**(kuna, Ghidra issue GH-9218) The symmetric input-container widening** (always
on). When parameter recovery widens an unjustified input container
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionUnjustifiedParams)`), upstream only absorbs earlier inputs that
overlap the container's *low* end; an input overlapping the *high* end (mc68k
`link`/`unlk` overlapping stack params) survives to
`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
(Funcdata::adjust_input_varnodes)`, which refuses with "Cannot properly
adjust input varnodes" (upstream that throw kills the whole function; kuna's
driver skips the adjustment and leaves the overlapping inputs unrecombined).
The forward scan walks the address-ordered inputs *upward*, widening
the container over any input whose tail extends past the container end, so
the adjustment always sees fully-contained inputs.

**(kuna, decbench) `option paramcopyhoist` — the entry-block anchor for an
unmodified parameter's copy-shadow** (default **off**, opt-in). `gcc -O0` gives
every parameter a stack home, and the source idiom `if (p && !*p) p = NULL;`
leaves a MULTIEQUAL at the guard's join whose incoming slots are the raw input
register. `Merge::mergeOp` cannot merge an input-register HighVariable with the
address-tied stack-slot HighVariable, so `Merge::trimOpInput` snips each
offending slot into a COPY and places it at the *tail of that slot's predecessor
block* — and that COPY is what prints as `vN = aM;`. For the **first** parameter
the guard's join predecessors intersect at the entry block, so
`Merge::buildDominantCopy`'s `findCommonBlock` lands the copy there and it
renders with the other spills; for every later parameter the intersection is the
previous guard's join, so the copy sinks below that guard and splits the
source's single entry block in two. Upstream Ghidra sinks it identically, so the
hoist is a divergence and ships behind an option, not as a fix. Two producing
sub-cases both route here: two-or-more trimmed slots (later collapsed by
`buildDominantCopy`) and exactly one trimmed slot (no dominant-copy pass at all,
so the single `opInsertEnd` is final).

When on, `decompiler/crates/kuna-decomp/src/p6_variables/kuna_paramcopyhoist.rs
(ActionParamCopyHoist)` relocates the COPY to the end of the entry block. It is
the **last** action in `universal_sched`, and that position is load-bearing:
taking the decision inside `Merge::trimOpInput` defeats the trim's own purpose
(the widened Cover fails `mergeOp`'s test, `mergeOp` falls through to
`trimOpOutput`, and `markInternalCopies` then hides both resulting COPYs, so the
assignment disappears from the emitted C), and running the move any earlier than
`ActionFinalStructure` perturbs the P8 duplication/dedup passes. Running last,
the only observable effect is which basic block's statement list holds the COPY.

A candidate must be a printing COPY of a Varnode occupying a **formal
parameter's** storage (`Varnode::isInput` alone also admits globals and
read-before-written stack slots), at least one of whose reads is a MULTIEQUAL
and all of whose reads are MULTIEQUALs or INDIRECTs — the INDIRECT-only case is
`Merge::mergeIndirect`'s call-adjacent snip, a different Cover shape left alone.
Legality is `buildDominantCopy`'s own Cover test re-run against the hypothetical
hoisted placement and the **final** HighVariable: `b_cover` over the high's other
instances (skipping copy-shadows of the same root) versus an `a_cover` whose def
point is taken at the *start* of the entry block, rejecting on
`Cover::intersect > 1`; the def-point choice over-approximates, so the test errs
toward rejecting. Finally, a high with more than one candidate is skipped
entirely — the Cover test compares each move against where the *other*
definitions sit today, so two definitions of one variable can both be admitted
even though, once both have moved, the second kills the first on every path.

**(kuna, issue #767) A pointer stored to a global keeps its own variable**
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_pointeevalue.rs
(keeps_apart)`, a strict fix, no option). `Merge` joins a register value with the
persistent global it is copied to whenever their Covers allow it, and the joined
value prints as a read of the global. When the value is a pointer the binary
dereferences, the dereference then takes the global's pointee type:
`int *q = p + k; gc = (char *)q; return q[1] + q[2];` printed
`gc = &a0[a1]; return gc[2] + gc[1];`, which reads two bytes and returns 0
instead of 9 once `gc` is given its real type `char *`, and a `struct rec *` or
`void *` global made the body add two records or not compile. kuna prints no
declaration for a global, and the type it infers for one comes from these very
uses, so no test on the global's type can tell when the join is harmless. The
join is refused instead, whatever the global's type, in the two optional merges
that make it, the `COPY`'s merge in `merge_opcode` and `merge_adjacent`, when one
side is persistent and the other is a computed value (not persistent, address-tied
or an input) used as an address: its instances, or anything a `COPY`, `INDIRECT`
or `MULTIEQUAL` carries them to or from, reach the address of a `LOAD` or `STORE`
or the base of a `PTRADD` or `PTRSUB`, directly or through the adds that offset
them (chapter 03's `kuna_pointeestorekeep.rs (reads_pointee)` and
`(offsets_address)`; a walk of more than 256 varnodes answers yes). The value
keeps its own variable and the type its own uses give it, and the `COPY` prints as
the store where the binary makes it: `a0 = &a0[a1]; gc = a0; return a0[2] +
a0[1];`. A value that is only the global read back through `COPY`s, `CAST`s and
`MULTIEQUAL`s is still joined. The forced marker merges are upstream's; chapter
03's `kuna_pointeestorekeep` keeps the store's `COPY` out of the global's markers
so they never take such a value, and keeps a load of the global the binary makes
reading the global, so a `-O0` reload, or any load after a pointer store that
may change the global, still prints as the global.

A register copy of such a load (`r = gi` where `gi` holds a stored value, the
input of a `COPY` that `kuna_pointeestorekeep.rs (loads_stored_global)`
recognizes) is a read of memory at the point of the load. When a `STORE`, or a
call with no `INDIRECT` on the global, lies between the copy and one of its
readers (`kuna_pointeestorekeep.rs (written_between)`), the copy's own
copy-shadow join with the global is refused too, and `ActionMarkImplied`'s
`checkImpliedCover` keeps the copy explicit (`kuna_pointeevalue.rs
(load_crosses_write)`): joined, or printed inline at its reader, the read would
move past a write that may change the global, which the Cover tests cannot see
when kuna's SSA puts no `INDIRECT` on a global at a `STORE` (`option
indexaliasguard load`, or a function past the STORE guard's budget). So
`gi = q; *pp = p; r = gi; *pp2 = p + 1; return r[1] + x;` prints
`*a2 = a0; v2 = gi; *a3 = &a0[1]; return v1 + v2[1];` rather than
`return v1 + gi[1];` after the second store.

**(kuna, GH-468) A loop that reads memory does not store what it reads**
(`kuna_tiedphitrim.rs`, always on). A HighVariable that holds an
address-tied instance *is* that location, so every other instance's definition
prints as an assignment to it. `merge.rs (Merge::merge_op)` forces a
MULTIEQUAL's output and inputs into one HighVariable and trims an input only when
the required tests or the Covers forbid the merge. A loop that is entered with a
direct read of an aliased slot and then walks memory has no such conflict: the
entry read is dead once the loop starts, so upstream folds the loop variable into
the slot and every value the loop loads prints as a store into it. MSVC `/O2`
guards `for (i = 0; buf[i]; i++)` by reading `buf[0]` from the frame and latches
through `[RSP+RAX+0x40]`, which prints `while (v10[0]) { ...; v10[0] = v10[v6]; }`;
gcc and clang `-O2` carry the byte in a register and print `v2 = *v1;` into the
buffer's first byte; a walk over a global list prints the global head being
advanced. Upstream Ghidra 12.1 prints the same stores. When the buffer is read
after the loop the C is wrong, not only misleading: an in-place lowercase loop
followed by `strcmp(buf, name)` compares an empty string in the C, because every
iteration stored into `buf[0]`.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_tiedphitrim.rs
(tied_slots)` runs inside `merge_op` after upstream's own trims. It fires on a
MULTIEQUAL whose output is not address-tied when every address-tied input reads
one location a pointer can observe and arrives from outside the loop, and some
input arrives on a back edge and is read by a LOAD. A pointer can observe a
global, or a frame local below the parameter area that is not proven unaliased
(`Varnode::has_no_local_alias`); the function's entry value of either is left
alone. An edge is a back edge when the MULTIEQUAL's block dominates its
predecessor, and the LOAD may be reached through COPYs and MULTIEQUALs. Each
address-tied input then gets upstream's trim COPY on its entering edge, so the
loop reads the location once into its own variable. At an if/else join, and in a
loop whose value is computed rather than loaded, the merged variable is usually
the source's own local (`if (err) result = 0; return result;` after
`get(&result)`), so those keep upstream's merge.

The trim takes the loop-head read out of the location's HighVariable, and that
read is what kept everything live in the loop out of the location. Two rules keep
that exclusion. First, the trim declines when the location is written inside the
loop, or written anywhere with a value that comes from inside it (a backward walk
over the written value's definitions that stops at address-tied values). Without
this, `c = buf[0]; while (c) { x = c + acc + 1; ...; c = buf[n - 1]; } buf[0] = x;`
would let `x` merge into `buf[0]`, printing `buf[0] = x` inside the loop, where the
loop's first `buf[n - 1]` reads it back. The loop blocks are those the head
dominates and that reach the head again. Second, `Merge` records each trimmed loop
variable with its location, also when a test of Covers or calls trimmed the read first, and
`merge.rs (Merge::merge)` and
`merge.rs (Merge::merge_test)` test every merge into that location as if the
location's variable still held the loop variable
(`kuna_tiedphitrim.rs (intersects)`). No address-tied variable merges with the
loop variable, at the trimmed location or any other: upstream's required test
never merges two address-tied variables, and the loop variable used to be one.
Without that, `buf[1] = c;` after a loop over `buf` would fold the loop variable
into `buf[1]` through `merge_opcode`, printing the store before the loop, where
the loop's first reload of `buf[1]` reads it back. Nothing whose Cover intersects
the loop variable merges into its own location either. The location's own values
stay one variable: a global that is live over the loop
(`for (p = head; p; p = p->next) if (p->next == n) { p->next = n->next; break; }`)
would otherwise get a copy behind the loop that prints as a store of its own,
`head = v1;`. Every other merge is the one upstream makes, so the only change from upstream is that the loop variable's
own definitions print as that variable instead of as stores.

The trim never removes an operation and refusing a merge never removes one either,
so a live store into the location keeps its statement. `off` is upstream's merge
exactly.

**(kuna) A value a sign-sensitive operation reads keeps its own variable rather
than merging into a global it is stored to** (`kuna_globalvalue.rs`, a strict
fix, no option). `Merge` joins a register value with the persistent global it is
copied to whenever their Covers allow it. The joined value prints as a read of
the global, and any operation on it takes the global's signedness. For
`else { u = init * 3; sink = u; r = (int)(u >> 4); }` kuna printed
`sink = init * 3; r = sink >> 4;`. The shift is right only while `sink` is
unsigned, which is how kuna types it, but kuna never declares the global, so a
reader who gives `sink` its real type — `volatile int` — turns the logical shift
arithmetic: for `init = 0x80000000` the rebuilt program returns `-134217728`
where the binary returns `134217728`. The mirror case is a signed value stored
to a global kuna types unsigned, which then shifts logically; a widening, a
conversion to `double` and a byte compare go wrong the same way, and so does an
operation that reaches the value through `+` or `^`: `usink = a0 * 3;
v1 = usink + 1 >> 4;` shifts the way `usink` is declared.

Two pieces keep the value apart. Chapter 03's `kuna_globalstorekeep` stops
`RulePropagateCopy` from replacing the store's `COPY` in the global's markers,
so the `COPY` survives at the binary's own store. `Merge` then refuses the join
in the two optional merges that would make it — the `COPY`'s required merge in
`merge_opcode` and the same-type merge in `merge_adjacent` — when one side is
persistent and the other is a value an operation reads sign-sensitively
(`kuna_globalvalue.rs (keeps_apart)`): the shifted operand of `>>`, a divide,
remainder or ordered compare in either signedness, either extension, an
integer-to-float conversion, and, below `int` width where C promotes the operand
first, `==`/`!=` unless the other side is a constant with the operand's top bit
clear. `+`, `-`, `*`, the bitwise operators, `~`, unary `-` and the shifted
operand of `<<` compute the same bits whatever the signedness, but C gives their
result the operand's type, so they are harmless only when that result reaches no
sign-sensitive reader. The test therefore follows an **implied** output of one of
them — an expression printed inline around the value, like `sink + 1` — and
counts its readers as the value's; an explicit output is a variable declared with
its own type and ends the walk, as a cast, a truncation or an extension does
(the extension being itself a sign-sensitive reader). The walk visits at most
256 varnodes and answers yes when it runs out. The value then keeps its own type,
so an operation that reads it directly or through such an expression is right
however the global is declared, and the `COPY` prints as the store where the
binary makes it.

Keeping the value apart is right only for the uses the binary makes of the
register. A load of the global that a rule has already fed the value into must
still print as the global: where kuna's SSA gives a pointer store no effect on
a global (`indexaliasguard load`, or past chapter 03's STORE guard budget), in
`gi = u; *p = k; return gi / 16;` the load after `*p = k` reads
the store's `COPY`, and printing the value there returns `u / 16` where the
binary returns `k / 16` whenever `p` points at `gi`. Chapter 03 leaves such a
load on the global while the value is read sign-sensitively; when it lets one
through, it marks the value and the global's store of it, and `keeps_apart`
refuses the split for a marked value (a marked instance of the value, or a
marked instance of the global whose defining op reads the value), so the join
happens and the load prints as the global as it did before. By the time
`Merge` runs the rules have finished, so a concatenation and the carry
intrinsics (whose names state their signedness) never trigger the split here;
chapter 03 counts them because a later rule can still turn them into an
extension or a compare. A value that is only ever copied back into the global
itself (a phi of the global's own reads) is still joined.

The forced merge of a marker (`merge_op`, `merge_indirect`) is upstream's: it
never refuses, so it never trims. Trimming there would print the store as a new
`COPY` at the end of each predecessor block, after statements the binary runs
later — a pointer store that may alias the global, or a call. Chapter 03 keeps
the store's `COPY` out of the marker whenever the value has a reader that is
sign-sensitive then or that a later rule makes so, so a value this forced merge
joins with a global has no such reader, unless a load of the global already
reads the value; that value prints as the global, as on upstream. The other
exception is a store after which an earlier value of the global is still used:
chapter 03 leaves its `COPY` to upstream, because keeping it would make the
global's forced merge copy that earlier value out where it is defined, possibly
above a pointer store the binary loads the global after. The forced merge then
finds the stored value and the earlier value live together and trims the stored
value to its own variable, as upstream does, so its sign-sensitive readers read
that variable rather than the global. A parameter never merges with a global, so
its stores keep upstream's handling too.

The same join also decides the *pointee* type an access through the value
takes. That is the pointer case above (`kuna_pointeevalue.rs`, issue #767): it
refuses the join for a value used as an address, independently of this test, so
either refusal keeps the value apart.

**(kuna) The wide DynamicHash collision budget** — §6.3.

## 6.5 Cleanup

**What runs after the Band-B fixpoint.** When `fullloop` reports quiescence,
the one-shot tail runs in tree order (`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`): the final symbol sync (`ActionMappedLocalSync`, §6.2),
then `decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs
(ActionStartCleanUp)` — which snapshots the Varnode creation index
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::start_clean_up)`) so later passes can tell cleanup-born values from
analyzed ones — then the 22-rule `cleanup` pool (a repeat-pool: it still runs
to its own local fixpoint, just outside the analysis loop), then structuring
normalization, then the merge phalanx of §6.1, prototype fixation, naming,
casts, and final structure.

**Why the cleanup pool must not run inside the fixpoint.** Its rules trade
analyzability for readability, and several are literal inverses of `oppool1`
normalizations: the main pool canonicalizes `V - W` into `V + W*-1`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_3.rs
(RuleSub2Add)`) so one ADD-shaped matcher set covers all additive flow, and
the cleanup pool converts it back (`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_6.rs
(Rule2Comp2Sub)`, plus `RuleMultNegOne` for the `*-1` residue). Inside one
pool the pair would oscillate and the repeat-group would never quiesce;
outside, each direction fires exactly once per function. The same one-way
logic covers the rest of the pool (registered in `universal_sched`): the
`splitcopy`/`splitpointer` and `bitfields` rules lower whole-value COPYs and
LOAD/STOREs into field accesses the analysis would otherwise have to reason
through, and the `constsequence` string/memset builders collapse instruction
sequences the rule pools deliberately kept elementwise.

**Why the merge phalanx must not run inside the fixpoint.** Every phalanx
action is `rule_onceperfunc` — it commits, it does not iterate. Three facts
force the placement: (1) HighVariables do not exist until `ActionAssignHigh`
turns them on, and downstream surfaces hard-refuse earlier
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::build_dynamic_symbol)` errors "Cannot create dynamic symbols until
decompile has completed"); (2) a Cover is only meaningful over a stable CFG
and stable SSA — any further heritage pass or block edit would silently
invalidate every merge the intersection cache blessed; (3) the trim COPYs the
forced merges insert (§6.1) are exactly the kind of copy `RulePropagateCopy`
exists to delete — inside the loop the pool would collapse them and re-fuse
what the merge just separated (the live tree documents precisely this
interaction at `decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(ActionMergeRequired)`, which has to re-bind dynamic symbols because the
fullloop already collapsed the upstream-preserved carrier COPY once).

**The exception that proves the rule.** One resident of this folder runs
*inside* the fixpoint: `decompiler/crates/kuna-decomp/src/p6_variables/coreaction_stackptr.rs`
(the realized body of `ActionStackPtrFlow`, scheduled in `stackstall`). It is
analysis, not commitment — the stack-variable promotion of §6.2 only works
while the stack pointer remains a tractable affine expression, so this pass
repairs the two flows that break that invariant as soon as they appear:
a *clog* (`coreaction_stackptr.rs (check_clog)`: `SP = SP + *(SP+k)` — an
`alloca`-style adjustment loaded from the stack; when the matching constant
STORE is found the LOAD becomes a COPY), and unresolved stack adjustments
across calls (`coreaction_stackptr.rs (StackSolver)`: a linear system over
every spacebase reference — one variable per reference — whose solution
rewrites the INDIRECT survivors into explicit `INT_ADD SP, #c`; an
underdetermined call contributes the guessed equation `extrapop = 4`). Once the
solve succeeds the action latches (`analysis_finished`) until the next restart
resets it. (kuna) A clog is traced from the entry stack pointer, so one behind a
call of unknown pop is not repairable until the solve has settled that call: an
x86 entry point calls `__security_init_cookie` and then opens an `_SEH_prolog4`
frame, whose size is loaded back from the stack. Upstream's latch leaves the
stack pointer unknown from there on. Where a solve that rewrote something leaves
such a load (`coreaction_stackptr.rs (clog_remains)`), kuna runs the repair and
the solve once more. (kuna) A variable's input may also be a temporary that holds
another variable plus a constant (`coreaction_stackptr.rs
(StackSolver::variable)`). Term collection splits off such a temporary while the
amount is still a load, and an `_EH_prolog3` frame of size 0 leaves it as the stack
pointer. Upstream counts the variable as having no equation and solves nothing
behind it. (kuna) In ghidra mode a call whose pop only the host stated
(`kuna_hostpop`, chapter [04](04-calls-and-prototypes.md)) contributes that pop
as a guess, or the pop a fixed-frame caller re-reserves right after it
(`kuna_calleepopframe`) where the two differ; these go before every other guess,
and again after each one (`coreaction_stackptr.rs
(StackSolver::solve_host_first)`), so a guess read off the caller's pushes
never decides such a call, and an exact equation still overrules it. Its failure mode is honest: an unsolvable system leaves the
INDIRECTs in place, the affected frame offsets never promote, and the function
keeps raw pointer arithmetic where locals should be.

Unsolved is a state of its own in kuna, not a value. Upstream marks an
unsolved variable with the number 65535, but the equations carry each constant
as the stack pointer's unsigned offset, so on a 16-bit stack pointer one
`DEC SP` (`SP + 0xffff`) solves its variable to exactly 65535. Upstream's
propagation then reads that variable back as unsolved and pushes it again from
every neighbour; two such variables joined by a COPY or a MULTIEQUAL push each
other forever, and the work stack grows until the process runs out of memory
(issue #1288: a DOS executable whose packed body decodes as code with stray
`DEC SP` bytes). kuna keeps the solutions as `Option` values, so each variable
is solved, and pushed, at most once, and the propagation is bounded by the
equation count. The solution arithmetic wraps, as the C++ `int4` does.

Upstream only ever writes a variable that reads as unsolved, so the first
solution a variable gets is its last, and kuna keeps exactly that rule: where
no variable solves to 65535 the two solves take identical steps and pick the
same winner between conflicting equations. Where one does and upstream still
finishes, its answer differs, and kuna's is the right one. Upstream lets a
later neighbour overwrite the genuine 65535, lets the guessed-equation loop
replace it with a guess, and skips it in the rewrite, so that producer keeps
its INDIRECT or MULTIEQUAL form, the offsets behind it stay unsolved, and the
function keeps a raw stack-pointer local where a frame slot should be. Only a
2-byte stack pointer reaches the value in practice: it is the stack pointer at
entry - 1, while on 32 or 64 bits it would be 64 KiB above the entry value. The
solve itself only runs under a prototype model whose extrapop is unknown, the
x86-16, M16C/60 and 32-bit Windows, Borland and Delphi x86 specs among them. On
M16C/60 `PUSH.B` lowers the stack pointer by one, so a byte push at a
function's entry is ordinary compiled code, and with a loop after it upstream
never finished.

A runtime-sized reservation has no constant solution, and kuna keeps the solve
from inventing one
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_stackptr.rs
(StackSolver::confirm_dynamic, StackSolver::spread_dynamic)`, always on).
Upstream's MULTIEQUAL equation equates every input of a stack-pointer merge, so
where one path lowers the stack pointer by a register (`sub sp,ax`: Open
Watcom's `alloca`, which reserves only when `stackavail()` says there is room
and returns NULL on the other path) the reservation inherits the other path's
constant, the rewrite turns `sp - ax` into `sp_in + c`, and the allocated
pointer prints as a fixed frame local; two allocations then share one address
and the writes into them overflow it. An adjustment whose amount is neither the stack pointer nor a
value that evaluates to a constant
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (literal_value)`; a
PTRADD's element size is not an amount) is a candidate. A trial solve with the
upstream equations keeps a candidate the solve gives a nonzero move as an
ordinary adjustment, because such a register often holds a constant on that
path (`add sp,si` with `si == 2` popping a pushed argument, in FreeDOS ARJ and
GZIP). A candidate the trial leaves unsolved or moves by zero (the merge erased
it) is runtime-sized. That mark spreads forward through MULTIEQUAL, COPY, CAST,
INDIRECT, INT_ADD/SUB/AND and PTRADD/PTRSUB; every equation joining a marked
value to an unmarked one is dropped, relations among marked values stay but
are never anchored to the entry value, and no marked value is rewritten. The
reservation's pointer keeps its amount (`&local[-(n + 1 & 0xfffe)]`). Stack
traffic addressed from a marked stack pointer stays raw pointer arithmetic: the
pushes of a later call's arguments and the call's own return-address store print
as stores, and an unlocked callee there takes no stack arguments, as on any
runtime reservation that never meets a merge. The trial is evidence, not proof:
a runtime amount the merge equates with a sibling path's nonzero constant
(`alloca(c ? n : 8)` compiled as two reservations), or one whose input the
guessed pop of an earlier call already displaced, keeps upstream's rewrite. A
reservation made inside a helper call is a call effect, not an adjustment, and
is untouched. Constant adjustments get their exact equation: `INT_SUB sp, #c`
is `INT_ADD sp, #-c`, and an amount that evaluates to a constant (`mov ax,8;
sub sp,ax`) is that constant, instead of being left to the merge equalities.

The guessed equation is where kuna diverges (`kuna_calleepop.rs`, always on).
Upstream's constant `extrapop = 4` states that the callee pops none of its
arguments, and under a compiler spec whose `<default_proto>` carries
`extrapop="unknown"` — `x86win.cspec`'s `__stdcall` is the one that matters —
that is wrong for most calls, cumulatively: the solve latches its answer into
`INT_ADD sp, #c` at every reference, so each unpopped argument run displaces
every stack slot after it. A slot whose address is taken before a call and read
after it then splits into two variables, the read half acquires no reaching
definition, and the emitted C computes over a constant where the callee's bytes
should be. The guess is raised for the one family whose
convention the platform fixes — an **imported** callee, which is `__stdcall` by
the Win32 ABI and which kuna can already identify because `peimportcall` paints
`Varnode::externref` over the Import Address Table. An internal callee keeps
upstream's guess, except in a function where every call's pop is stated or
proven by its callee's own returns: there no call reaches the guess at all
(chapter [04](04-calls-and-prototypes.md), `ActionExtraPopSetup`). Nor does a call reach
it in a function whose own returns prove every pop, and the guess for one of them wrong
(chapter 04, `kuna_callerbalance.rs (correct_guesses)`). For an import the argument bytes are counted off the caller's
own push run
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_calleepopslot.rs
(guess_extra_pop)`): back from the return-address slot in pointer-sized steps,
stopping at the first push that stores a register's own input Varnode (a
prologue callee-save) or at a step that is no push at all (a bare `sub esp,n`).
A caller that raises the stack pointer past that whole run afterwards is
performing a `__cdecl` cleanup, and the guess falls back to `4`; the height is
measured as the topmost pushed slot reachable from the call rather than as an
`add esp,#k` op, because the normalization re-bases a following push run onto
the call's own result and leaves the cleanup Varnode dead. The reading stays a
*guess* — it is consulted only where the exact equations leave the variable
free — and a more faithful frame can expose weaknesses further down: an
outgoing-argument slot that lands inside the caller's `localrange` once the
frame is the right size is scored no-use by `checkInputTrialUse` (§4.4) and the
argument is dropped, which is visible on deep-frame MSVC CRT helpers.

The constant itself is measured rather than assumed:
upstream's `4` is the x86-32 return-address size, and the guess's base is now
the bytes the call instruction itself stores
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_calleepop.rs
(return_address_bytes)`), counted over the live STOREs at the call's address and
the COPYs into the stack space that `RuleStoreVarnode` already made of them. An
x86 16-bit near call stores two bytes and a far call four, so a callee that pops
only its return address no longer leaves the modelled stack pointer two bytes
high after every near call (the next push landing on the caller's local and the
local turning into an extra argument). The argument bytes the import refinement
counts are added to that base. A call that stores nothing, such as a call
through a link register, keeps upstream's `4`; every x86-32 call measures `4`,
so the 32-bit specs are unchanged.


Register assertion symbols participate in the merge's required-symbol identity
checks before names are emitted. A usepoint-scoped register entry identifies a
value only at its exact storage range and native definition address. This keeps
an EAX definition separate from an earlier RAX pointer, including saved copies
and CFG joins. Symbol isolation on a narrower register entry does not isolate a
wider sibling merely because both start at the same address. Two different
names or types survive both assertion orders and successive IR rebuilds.
Type seeding prefers an entry containing the entire requested Varnode width. A
narrower entry at the same usepoint must not hide an independently asserted wider
entry and discard its type when extracting the exact piece. A formal stack access
that wraps across zero retains the byte lookup of its precision entry: the whole
JOIN-mapped symbol's type still validates the exact requested piece. Ordinary
lookup misses do not trigger a second containment search.

JOIN storage, renumbered temporaries and ambiguous native definition addresses
use a dynamic-symbol anchor instead of a physical address. The console verifies
that hashing and resolving the selected representative returns the same high and
width; a missing or ambiguous anchor rejects the assertion. Both the CLI's second
pass and later console decompiles carry these symbols and their isolation flags.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_dynamiclocals.rs` applies a
locked dynamic type before propagation and merging, then refreshes the symbol on
a rebuilt high without rebinding another symbol's value. The late mapping follows
CASTs to the explicit value. Analysis-local arena identities are never replay keys.
The native two-register aggregate control checks names, types, both assertion
orders and successive rebuilds without changing the emitted body for execution.

Parameter recovery queries mapped storage at the incoming restricted usepoint.
A later local occupying the same register, including a narrower subregister,
is not the input symbol;
it keeps its local category and the input receives a separate entry-scoped
mapping. Renaming the later dispatch value therefore preserves earlier branches
and returns that read the incoming argument. Exact storage alone is insufficient
to reuse a parameter mapping. The wider-input regression names a later EDX
dispatch value without changing the RDX parameter or its low-word comparisons;
native and emitted C agree for inputs with both zero and nonzero upper words.

The fallback that ties a return register across its marker definitions requires
one connected SSA value family, whether the return contract is declared or
inferred. A non-marker write reading another version of the same storage
already rules out the tie. Otherwise the cycle check follows output-to-reader
edges once across the selected marker definitions, using an iterative
strongly connected component walk. A selected marker must itself be on a
cycle (including a self-read) to rule out the tie. A cycle merely reachable
from it does not count.

The separate family check in
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_registerepochs.rs`
walks same-width COPY, CAST, MULTIEQUAL and non-creating INDIRECT edges in both
directions, excluding constants and the INDIRECT operation annotation. Unrelated
loads or computations occupying the register do not join that family. The walk
has an 8192-work budget shared by initial values, worklist pops (including
duplicates), definition operands, descendant edges and each operand examined
while checking a descendant. Oversized input lists decline before collection;
definition expansion charges all operands before growing the worklist. Repeated
phi inputs therefore cannot bypass the bound through duplicate readers or
quadratic operand scans. Exhaustion conservatively declines the fallback when
connectivity has not been proved.
The architecture register lookup restricts this guard to actual registers;
address-tied memory retains its physical aliasing. A native byte-hash/pointer
fixture checks that independent RAX values remain separately typed, including a
pointer branch join, with and without a declared prototype in both stackviews
modes.

The tie covers only the values as wide as the returned one. `mergeAddrTied`
collects every value that overlaps the register in one window, so the low half of
an argument or of a call's result (`w0` in `x0`, `eax` in `rax`) was grouped with
the tied variable as a piece of it, and `markInternalCopies` hid the `SUBPIECE`
that defines the half as a copy of the variable onto itself. The half is no part of
the variable's symbol, though: it prints under a name of its own, which nothing
assigned, or under the name of a parameter in the same register. A storage range
in which no value is address-tied therefore stays out of the window
(`decompiler/crates/kuna-decomp/src/p6_variables/funcdata_merge.rs
(addr_tied_ranges)`): its value is a separate variable with a printed assignment,
or a cast of the wide one (`!(int)v1`). Pinned by
`tests/stages/kuna-returnreg-lowhalf.xml` and
`tests/stages/kuna-returnreg-lowhalf-x64.xml`.


### Shared stack-object views

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackuses.rs` reads declared
pointer contracts from calls, typed assignments, and volatile writes as well as
declared pointer returns. The same contracts drive backing views and logical
object identities. Global assignments require a locked storage type; unknown
user operations do not supply a contract. Non-call address uses select their
declared member of the shared backing, and assertion replay matches the declared
use and input slot rather than restricting its search to calls. Stores through
declared pointer parameters resolve their field contract by following bounded
copy and pointer-offset chains back to the locked declaration. Inferred pointer
types alone do not create a contract. Interior views retain their displacement
when selecting a backing member.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackvalueviews.rs` selects
scalar members for register instances coalesced with a shared frame symbol.
The selection follows the high variable's symbol and byte offset, and preserves
existing scalar resolutions and declared aggregate views. A generated backing's
wide byte-array edge is replaced with a scalar member when used as a machine
value. Definitions and reads both receive field edges;
a loop counter merged with its stack copy must not lose its scalar member just
because the counter's own storage is a register.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackvaluecopies.rs` prevents
generated frame types from becoming standalone scalar snapshot types. Unlocked,
untied values without a backing symbol retain their one-, two-, four-, or
eight-byte unsigned representation. Locked declarations and physical storage
retain their types. Updating a snapshot also dirties its high variable's type,
so saved values remain independent of later writes to the original frame bytes.
Unused bookkeeping copies do not supply a snapshot type. A detached producer
retains a declared pointer view when every byte at that use comes from its one
native stack store. Conflicting pointer contracts keep the unsigned fallback;
locked source declarations and incoming values remain authoritative.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackvalueorder.rs` prevents
a register value from merging into shared frame storage when that would publish
its bytes before the native store. For an original stack-store COPY into a
generated backing, the defining value must be in the same block and have no
intervening memory access, call or frame store. A reachable later call's
write-effect INDIRECT is also a barrier when it overlaps the same generated
backing and the original COPY writes at most two bytes, shorter than the stack
pointer width. This prevents a callee from observing an omitted byte/word store;
pointer-width writes retain the prior merge policy. Either applicable barrier
refuses the merge, while a bounded reachability scan also keeps the store if it
exhausts its search budget. Required markers use their normal trim copies. The
real store remains explicit on its original branch. This matters when a helper
lets another input alias the frame: reading an object pointer must not overwrite
the object before its kind or key is examined. The guard runs only with
`stackviews`.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackloadcover.rs` keeps a load
explicit when its live cover spans a physical frame write. Such writes can be
COPY or arithmetic operations after lifting, so the ordinary STORE-only alias
check is insufficient. Known frame ranges use byte overlap; unresolved pointers
may observe locally aliased storage, while literal global addresses cannot name
this frame. Marker versions are not writes. The check is enabled by stackviews.
In a recovered body whose policy asks for it (`BodyPolicy::loads_before_frame_writes`,
chapter [10](10-deobfuscation.md)) it is always on and counts every write of an
address-tied frame Varnode: a devirtualized body's frame writes are direct
COPYs, its reads go through computed addresses, and a read with two uses was
printed inside both, the second after a write of the slot it reads.

The bounded local policy (always on) is
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_localstackviews.rs`.
Full `stackviews` takes precedence: the bounded local policy records no evidence
and supplies no preservation, publication or mapping facts while that broader
option is enabled. Its existing view collection remains authoritative.
Combining independently admitted scalar footprints with the full policy could
otherwise seed an unproved union and retype a merged loop counter.
Original lifted persistent COPY and STORE identities are recorded before
optimization. Only a captured STORE may contribute its full physical extent
at `RuleStoreVarnode`; a reconstructed same-address COPY is not native evidence.
The state resets with function analysis. Provenance and operation scans are
limited to 4096 records, footprints and their distinct views to 32; exceeding
any limit invalidates the local candidate rather than admitting a prefix.

A positive footprint has a fixed byte-addressed architectural stack address,
full pointer width, a nonwrapping extent of 1..256 bytes in the prototype's
local range, and no overlap with incoming formals. Its declared evidence is
unavailable when the function has no attached parameter store, so that case
declines local evidence before querying formal storage. Its positive trigger is
one locked persistent pointer receiver, or at least two distinct complete
nominal struct/union pointee contracts of the same size at the same start.
Native writes must intersect that footprint. Pointer declarations imply neither
read-only behavior nor noescape. Relevant fixed-frame aggregate contracts must
have stable ASCII C identifier names. A qualified or otherwise unrepresentable
nominal name declines the entire early collection, preserving the prior layout
rather than introducing mismatched shared-view member names. Admission is decided in the first local native
STORE-lowering heritage window, before preservation can change allocation. Every
live STORE or LOAD must have a contained or disjoint bounded frame extent,
using the stored input width or the actual LOAD output width. A declared
four-byte pointee does not bound a native eight-byte read. Reads only supply
negative admission evidence; they create no native-write identity or backing
extent. A raw saved
receiver read may supply a constant byte displacement only when the original
publication reaches that read in the same basic block without an intervening
call, overlapping receiver write or unresolved STORE. A possible receiver use can
refuse crossing, but cannot alone prove containment. Crossing, unavailable early
evidence and overlapping locked layouts refuse the entire footprint, including
nominal aggregate candidates. Refusal persists for the analysis; later P6 facts
cannot reopen it. A refused footprint gets no typed views, but its native writes
are not dropped: when the frame address was published to memory, the
`stackalias` publication hold keeps them live. The chosen physical component must contain every overlapping
validated declared candidate extent, even when that other candidate was itself
refused; preserving a nested or shifted fragment cannot split the larger
declared object's storage. Candidate contracts are collected once in that window, so a
later scan cannot withdraw preservation after it has changed the IR. Original
STORE extents only grow within the bounded captured-native identity set;
duplicate records do not consume capacity. Live publication queries continue to
revalidate their exact operation and receiver contracts. Jump-table partials use
a fresh function state, and ordinary reflow clears this state before relifting.

The existing byte/observer-aware alias policy retains overlapping native writes
in positive ranges. A captured native publication is kept at its original
operation, including through INDIRECT and MULTIEQUAL readers, only while its
live COPY, receiver storage and width, locked pointee contract and fixed input
still match the record. This prevents memory-SSA merges from replacing the
publication with assignments on other paths or after observers. Unrelated
pointer copies and synthesized operations receive no publication privilege.
A native raw STORE to a literal, full-width default-data-space destination can
record the same locked receiver contract before STORE lowering. The original
operation, storage width and source point must match, and the resulting COPY is
revalidated against that record. A known frame-address publication without an
exact native receiver and complete locked contract refuses early admission;
aggregate views cannot bypass this missing correspondence.

An exact component with two equal-size nominal contracts can receive automatic
shared backing. A published scalar can instead use the existing scalar/byte
mapping for an exact extent or one captured full physical STORE of 1, 2, 4 or 8
bytes containing its declared subrange. Adjacent writes are not coalesced into
that scalar component; wider native writes or crossing/uncertain hazards refuse
it. Existing full-coverage, locked-layout, unresolved-index and view-count gates
remain required. A native scalar publication contained in an admitted aggregate
retains its exact receiver contract even when the smaller standalone footprint
was refused. Existing object-family recovery and typed address binding consume
the same backing, preserving saved and simultaneous aliases. Narrow-formal
eligibility is unchanged.

`stackviews on` collects distinct complete, declared pointee types before
spatial stack hints are reconciled. Direct calls, typed indirect calls and
call-site prototype overrides contribute the same locked parameter types;
undeclared or incomplete pointee types contribute no object extent. A call
without an attached prototype store contributes no declared view and leaves
its memory effects unknown. A later attached,
locked contract can supply its normal view without the earlier query inventing
parameters or weakening the call barrier. Incompatible
views at one frame address use one union backing object, including scalar writes
and a raw byte view. The
normal operation-specific union resolution selects the field used by each call
or access. Members have a canonical order and stable names, so repeated recovery
of the same views reuses the same datatype even when scalar fields are later
rediscovered as root hints. Raw whole-word constant writes explicitly select an
integer member; address-valued writes select a pointer member. They must not be coerced into an
aggregate just because a later call views those same bytes as a struct.

With `stackviews` disabled, type-facing queries skip view lookup and the extra
varnode, operation and input-slot queries it needs, unless the function
recovered the narrow-parameter backing described below.

The backing object preserves physical address identity: passing the address as
two types never creates two independent addresses. An earlier escaped pointer
continues to observe later writes. `stackviews` also retains escaped physical
writes through the dataflow dead-store passes and guards indirect stores, even
when generic `indexaliasguard` is off. `stackalias` remains a separate preservation
option for runs without typed view recovery. Explicit locked user layouts are
not replaced. Intersecting constant ranges form one connected backing extent;
views at interior offsets use a wrapper with the exact byte displacement. Adjacent
ranges remain separate. Limits are 32 distinct views and 64 KiB per extent.

An incoming stack parameter can be narrower than an object later written over
its slot. Parameter-area aliases keep those writes live too. For a fully
defined scalar object with one surviving full-width value, whose known address
uses all consume that full range, `kuna_stackparamviews.rs` binds the call to
the wider local. The input parameter keeps its original name and value; it is
not grouped as a field of the later local. Full-width symbol lookups let ordinary
and logical naming assertions select that local without falling back to the
smaller parameter entry. Escaped addresses, partial or unknown pointee uses,
incoming bytes and multiple surviving value identities decline this shortcut.

With `stackviews off`, a declared boolean or integer stack parameter that has a
wider physical write of two or four bytes also receives shared backing at that
slot. The formal parameter retains its incoming type and initializes the matching backing member;
later writes and escaped addresses use the same wider object. This is storage
reconstruction, not the closed scalar shortcut: unknown pointer aliases do not
disable it. Other frame components require either the bounded local policy above or explicit full-view recovery.

The physical store extent is recorded when a native STORE becomes a stack COPY,
before early removal can discard a register-carried value. Only writes intersecting
that recorded parameter extent receive the existing alias-preservation policy;
unrelated frame stores retain their ordinary policy. A store crossing another
incoming parameter is excluded. A larger native store overlapping the candidate
four-byte extent excludes the slot from default recovery, including mixed narrow
and vector writes. The optional full-view policy retains its existing coverage.
The evidence resets with function analysis and still observes proved non-aliasing
and overwrite checks.

Aggregate, floating-point and pointer views in the parameter area instead use
the same union backing as ordinary frame objects. Scalar views also need this
backing when an address escapes or has observers outside the closed full-width
uses. A persistent address remains an escape when later analysis represents it
as a call-effect INDIRECT rather than its original COPY.
Pointer choices are checked across every incoming arm before separating a
parameter from later writes. A choice between its frame address and a global or
unknown pointer retains shared backing; copying or casting the choice does not
hide the escape. Unresolved pointer arms and an exhausted bounded walk cannot
prove disjointness. Arithmetic with an unresolved byte reach retains a possible
frame alias even when its value has an integer type. The bounded pointer helper
only recovers byte extents for byte-addressed stack spaces, so word-addressed
pointers cannot justify removing an overlapping save.

When a generated frame-union value becomes a detached scalar snapshot,
`kuna_stackvaluecopies.rs` retypes its instances to the scalar type of their
source bytes, else the unsigned word of their width, before emission. P9 reads
the resulting integer C declaration like any other word variable and preserves
bits at native floating uses and floating stores. Integer bit operations and
explicit numeric conversion opcodes retain their original interpretation.

An early layout or required-merge query can precede prototype-store attachment.
Parameter-view recovery then reports no known formal views and declines the
parameter-specific backing shortcut. It does not create a prototype store or
invent inputs. Once the real store is attached, the same query can recover its
declared views normally.

The prototype retains each incoming parameter symbol, including parameters
whose width equals the backing and parameters inside a larger extent. Symbol
lookups distinguish the formal and body-storage categories before selecting a
container, so their coincident geometry cannot select the wrong identity. Each
covered formal initializes the matching backing member in the dominating entry
block, using an offset wrapper for an interior formal. A Pair spanning two
parameters therefore receives both entry values. These emitted initializations
do not become native byte definitions in the logical-object records; bytes not
covered by a formal retain their incoming or unknown origins.

Address-tied merging keeps the incoming parameter apart from later backing
values. Naming and spacebase references select the backing for body accesses,
including narrow writes and addresses that escape before the first typed call.
The cast tail also separates an input already merged with physical writes and
binds the surviving writes to the backing symbol. Logical assertion roots retain
that exact symbol identity; a one-byte lookup must not reselect the overlapping
parameter. The native parameter-view fixture checks complete reuse, partial
initialization, a byte store and observation through an earlier escaped pointer.

Typed uses inside a backing select their declared union member explicitly from
the backing's root symbol. An interior view then applies its recorded byte
displacement, rather than using the interior formal's symbol or an unresolved
partial-field token. Ordinary and named uses share this construction. The
parameter-variants fixture checks scalar escape, equal-width double reuse,
multiple formals, replacement inside their shared extent and a partial read of
an incoming word; logical name/type replay preserves the native results.

`decompiler/crates/kuna-console/src/kuna_paramasserts.rs` synchronizes a named
parameter's scope symbol with its internal prototype. The category slot and
complete storage must agree before a directive applies; a retype preserves the
native width. Rebuilds carry the locked input descriptions, retaining storage,
names, types and parameter attributes, rather than seeding the changed formal
as an ordinary local. All inputs are retained when an input assertion locks the
prototype. The console persists this input seed through subsequent decompiles.
Parameter names therefore also reach the initializers of shared frame backing,
and name swaps preserve the original parameter slots. The console
`kassert P9 naming-policy` directive uses the same local-assertion path as
`rename`, so its parameter edits also survive prototype reconstruction.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackranges.rs` follows
same-width copies, casts and additive pointer expressions back to the input
spacebase. It retains byte scales, constant displacements and bounded index
terms. Native-width scalar additions, subtractions, negations and constant
products can contribute these terms; nonzero masks bound their remaining values.
The interval includes the access width, so a masked word index selecting offsets
zero or four covers eight bytes. Negative scales retain the same physical range.
Pointer walks and scalar walks have separate work budgets, and checked arithmetic
or an unresolved bound declines recovery. Any unresolved indexed reference keeps
the existing frame mapping; a pointee declaration contributes a view, not proof
that a callee cannot escape its argument. No logical object lifetime is inferred
from a finite address range alone.

Body-derived callee summaries let the physical-write worklist cross a direct
call only when its possible reads do not reach the outstanding bytes and no
pointer can escape through storage or the result. All branch reads count, even
when only one path consumes a field. A helper reading only a record's second
word therefore need not keep an overwritten first-word initializer alive.
Unknown calls, aliases and summaries remain observers. Callee writes are not
credited as mandatory overwrites: a possible write is not an all-path kill.


Recovered views have a dedicated RangeHint priority, rather than TYPELOCK:
TYPELOCK describes an existing user symbol and is not materialized during
restructure. Covered ordinary hints are replaced by the backing object's exact
extent. Casts query the selected storage member as the facing type, since an SSA
value can prefer a pointer while its printed lvalue is a raw integer view.

Write edges retain their selected backing view through cast insertion. C cast
spelling consults the same facing type used to request the cast, rather than the
SSA type that originally occupied the register or slot. Global destinations also
keep their declared scalar type when a frame address escapes into them.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackobjects.rs` records
logical object identities at complete, locked pointee uses when `stackviews` is
enabled. Each identity retains its physical range, declared views, native use
points and the reaching definition family of each byte. Equal defined families
at the same range can share an identity across calls; a full or partial overwrite
changes only the affected byte families. Unknown families at different use points
remain distinct. The identities use native code addresses rather than Varnode,
HighVariable or operation allocation numbers.

Queries walk predecessor blocks and follow SSA MULTIEQUALs, including loop
backedges. PIECE and SUBPIECE preserve byte order for both endian conventions.
An INDIRECT belonging to the queried call is its output effect, not an input
definition; earlier uncertain calls or stores contribute possible effects and
retain the earlier origins. Incoming, opaque or budget-limited bytes stay
uncertain. Collection precedes required high-variable merges so the physical
backing does not erase the distinction; the cast tail removes dead use points.
The initial budgets are 256 bytes per object, 4096 requested bytes per function
and 65536 work steps. Only exact byte-addressed frame positions are collected.

Synthetic slices and widened frame values can lose the native store flag.
For a non-marker value, a preceding native store at the same instruction in
the same block restores the origin of each byte inside that store's exact
extent. An intervening memory effect stops the search. Bytes outside the
native extent remain governed by their earlier families; synthetic widening
does not turn untouched padding into initialized storage.

`print stack objects` exposes these families in the console. A family is a basis
for scoping object assertions, not a claim that a C or C++ lifetime ended. It
neither removes memory versions nor allocates separate addresses: an escaped
pointer continues to observe the shared backing.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackobjectasserts.rs`
consumes these identities for `name` and `type` directives. An assertion retains
native call addresses, argument slots, its physical range and byte-definition
families across rebuilds; it contains no operation or high-variable identifiers.
The selected family gains named members of the shared backing union. Equal
layouts at different incarnations can receive separate names and types, while
unchanged contents used more than once retain one name. Several declared layouts
of one family receive type-qualified member names unless an explicit type is
asserted. An asserted type must be complete and match the object's byte size.

At the cast tail, native use anchors select explicit field references rooted in
the same frame storage. Interior objects retain their offset through the placed
view's wrapper. Unique scalar write families select the same named view when
the source representation agrees; ambiguous, packed or reinterpreted writes
retain their raw storage view. The final drive checks the recovered ranges,
families and selected field references at bound native uses, rejecting a stale
or unsupported binding. Duplicate asserted object names are rejected. Seeds
travel through console rebuilds, in-process assertion replay and driver retries.
When stack-store protection requests a fresh unguarded run, assertion validation
checks that final run; the discarded intermediate layout is not a binding result.

Name-only dynamic value assertions preserve naming and identity isolation without
locking the inferred datatype. Their replay specs carry the original name/type
lock flags. Stack-layout cleanup retains an isolated name-locked value, even
without a type lock, so its dynamic entry cannot disappear underneath a bound
varnode. Explicit retypes still lock the datatype. This distinction matters for
wide integer temporaries represented internally by a fallback byte-array type:
naming the operand does not declare that it is an aggregate in memory.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackobjectinfo.rs` exports
logical selectors, asserted names, signed frame ranges, defined/uncertain state
and declared native uses without exposing analysis-local identifiers. CLI results
carry these records through batch workers. `--no-vars` suppresses their extraction;
empty collections do not add a JSON field to ordinary runs.

`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stackobjectalias.rs` binds a
logical assertion through an existing mapped layout when no matching generated
union member is available. Its whole extent must fit both the physical entry and
its complete datatype, with an exact byte displacement. A typed `<name>_view`
pointer is initialized from the entry's spacebase address in the dominating
entry block. Interior views use byte-scaled displacement; an explicit cast carries
the requested pointee type. One pointer serves every native use of a family and
datatype. The mapped object retains its type and address, including explicit locks.
The final drive verifies the name, pointee and exact frame address through call
casts; byte-family and native-use validation remain mandatory. A name collision
with an existing local gains a numeric suffix.

The push run is read wrong when a slot outlives the call it was pushed in
front of. MSVC builds a class returned by value directly in the stack slot
that is then the by-value argument of the next call: `push ecx` reserves the
slot, a `__cdecl` callee writes it through a hidden pointer, the caller's
`add esp,8` removes only that callee's two arguments, and a later `__thiscall`
callee pops the slot together with its own arguments (`ret 8`). The run in
front of the first call reaches the slot and the cleanup covers two of its
three slots, so the bounded veto does not fire and the first callee is
credited with popping all three; for the second call the cleanup and its one
push cancel, so its return-address slot is the first call's result itself and
the guess gives up at `4`. The class size is not in the mangled name, so a
demangled prototype cannot settle the second cleanup either.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_calleepopslot.rs
(guess_extra_pop)` reads the caller's stack depth for consistency instead.
A push through a stack-pointer value strictly above the call's own result —
which only a raise followed by a push produces — vetoes a callee pop: had the
callee popped the run, that push would land above it, on the caller's frame.
The push must come before any other call in the block, since a later call's
own pop (a declared one included) would move it. An epilogue raises the stack
pointer too, so the veto is declined when the run
ended at a saved register, when a slot up to the push is first popped into a
register, and when the store is only a later call's return address. A
return-address slot that is an earlier reference is walked from that
reference, but only when stack activity continues from the call's result, so a
cleanup after the call would be seen, and only when no cleanup is deferred past
the next call: MSVC cleans two `__cdecl` calls with one `add esp,8` after the
second, so a raise after the next call that — taking that call to pop nothing,
which only lowers the reach — lands above this call's result keeps the `4`.
And when the walk reaches a slot that nothing has pushed since the call right
before returned, and the caller never raised the stack pointer to it
afterwards, the walk continues in that call's
frame, provided its pop is *settled* — an exact extrapop, or the
return-address-only guess of a call with nothing pushed for it or whose pushes
the caller cleans up. `StackSolver::build` records each settled pop as it
builds the equations. A slot found there counts only when its push precedes
that call (earlier in its block, or in a dominating block); a guessed callee
pop is never settled, so a wrong guess is not carried into the next call, and
the walk continues past one call only. A push of a register's input value
still ends the run, so a slot reserved with `push ecx` before a function's
first call is still not counted for the call that pops it.

A caller with no push run at all says how much its callee popped in a
different way (consulted for any call whose extrapop the equations leave free,
ahead of both readings above). GCC and Clang on i386 Windows
reserve the outgoing-argument area once in the prologue and write each call's
arguments with `mov [esp+k]`; after a `__stdcall` callee pops them the caller
lowers the stack pointer by the same amount to keep its frame fixed
(`call [RegOpenKeyExA]; sub esp,0x14`). The push-run walk finds nothing to
count, the guess stays at `4`, and the `sub` then lowers the solved stack
pointer by the popped bytes, so an incoming argument read after the call
resolves to a local and a slot whose address an earlier call was handed is
read back from a different one.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_calleepopframe.rs
(guess_extra_pop)` guesses `4 + n` when the first write to the stack pointer
after the call in its block is the call's result lowered by `n` (positive, at
most 256, a multiple of the pointer size) and every pointer-sized slot of
`[esp, esp + n)` at the call instruction has at least one byte stored to it
between the previous call in the block, or the block start, and this one. The
stores are tracked byte by byte over the bounded argument window, so a store
may start anywhere in a slot, span several slots, or reach the window from
below. One written byte is enough for its slot: GCC and Clang write a by-value
aggregate narrower than its slot (`struct { char c; }`, a three-byte or
six-byte struct) with byte and halfword stores and leave the padding
unwritten, and requiring every byte would drop the guess for those callees and
shift the rest of the frame by the popped bytes. A slot with no written byte
leaves the guess unknown. A lowering whose negation or less-the-push
adjustment does not fit the offset width declines instead of overflowing.
When nothing reads the stack
pointer between the `sub` and the next call, the additive normalization folds
the lowering into that call's return-address push, so a first write that is a
call's own push is read less the push; a first write that is a push of the next
call's argument (a STORE through it in the same instruction) is no
re-reservation and leaves the push-run reading in charge. The caller's frame is the evidence, not
the callee's identity, so unlike the push-run reading this one also covers an
internal callee and a call through a register the target was reloaded into
from a stack spill, which is still unresolved when the solver runs. A
`__cdecl` callee in such a frame is followed by no adjustment, one in a
push-style frame by a raise, and a push-style caller that defers a cleanup and
lowers the stack for the next call's alignment fails the store test, since the
alignment slots are never written.

(kuna) The slots are measured from the stack pointer at the call read back
through constant adjustments. A call whose pop its declaration states reaches
the solver as an INDIRECT with an exact equation rather than an `INT_ADD`
(chapter [04](04-calls-and-prototypes.md), `kuna_declaredpop`), so when the
stack pointer at the next call is exactly the one that call left, it is no
offset from anything. It is then measured from itself
(`kuna_calleepopframe.rs (stated_result)`), as the `INT_ADD` form measured it
from the stack pointer before the declared call. A function that defers a
declared pop has no call whose pop the push-run walk above decides: every pop
it guesses is a direct call's into its own image.

A declared struct parameter split across registers and the entry stack can be
spilled contiguously beside its incoming stack tail. The spill then crosses
entry SP=0, so the ordinary local-only range cannot describe the whole object.
`decompiler/crates/kuna-decomp/src/p6_variables/kuna_wrappedstackaggregate.rs`
recovers one local struct only from a nonindexed typed stack reference whose
wrapping extent exactly matches a type-locked joined parameter of the same
struct type. The logical tail must map to stack offset zero, consume the
remaining bytes, and be the join's sole stack piece. Its native JOIN symbol
links both register spills and the stack tail, including writes through the
struct pointer and a field pointer passed to a callback. Indexed references,
different struct types, all-stack parameters, and nonwrapping locals continue
through the ordinary layout path.

A saved-RBP store synthesized by `rustprobestack` belongs to a completed nested
helper call. Its `kuna_rustprobe_spill` provenance survives STORE-to-COPY
conversion. Full-register spill restriction leaves this slot
available to caller locals: the caller can reuse it immediately after the helper
returns. Excising it as a caller callee-save slot would truncate a later buffer
covering those bytes. The store itself retains ordinary dataflow and alias
semantics, including an actual caller read of the saved RBP value.
