# 03 — SSA & simplification

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p3_dataflow
```

With `stackalloc on`, runtime-sized 16-, 32- and 64-bit stack allocation is materialized just
after heritage, before stack arithmetic is copied into individual accesses.
Candidate discovery follows definitions that feed the physical stack pointer,
including copies, casts, alignment, indirect call effects, and PHIs.
Before any allocation is recovered or native definitions are held, the stack
alias gather requires a physical-SP reservation witness for reservation-specific
boundaries. Ordinary fixed-frame indexing alone cannot trigger recovery's retry.
The recovery pass waits for the entry stack-pointer SSA input before acquiring
its first native holds. This avoids restarting ordinary analysis when entry SP
cannot be recovered. Already-acquired holds still follow the normal cleanup path.
Under the explicit ordinary-allocation model, the base may itself have been restored
through memory; a complete provenance chain to entry SP is not required.
Paired pointer/counter PHIs with equal constant
steps preserve their difference, including through zero-iteration exit PHIs;
this recovers a stack probe's original requested size without assuming a bound
on the loop or deleting its control flow. Each allocation receives independent
storage, including allocations inside branches and loops. An SSA fixed point
bounds both address directions required by stack adjustments, memory accesses,
and outgoing arguments; fresh allocation roots cut successive lifetimes.
Pointer induction bounds still changing after 64 sweeps are widened to unknown and
the fixed point is resumed, at most eight times; a function that still has not
converged is declined, keeping this fixed-point search bounded. Unknown
stack effects and decreasing stack-pointer cycles without a finite bound are declined,
including a base carried around a loop by a nonzero constant step, as in a
stack-clash probe that lowers SP one page at a time before subtracting the
residual: that residual is not the whole buffer. Another address formed as the
same base and amount displaced by a constant (`base + 8 - n` beside `SP = base - n`)
and dominated by the allocation is rewritten from the allocated buffer.
A bounded evaluator follows copies and pure integer constant expressions before
normal simplification, including alignment masks in either operand position. A zero
mask erases the address and is not an alignment proof; only masks applied to a
recovered allocation contribute reservation slack. The abstract spacebase's
coordinate alignment remains unchanged, including for explicitly realigned
static frames and their restore/header proofs. Before ordinary simplification
can erase a native address mask, allocation recovery retains its output as an
alignment witness using the existing native-definition holds. Only masks related
to a witnessed allocation's base or interior addresses are retained. A native SP
formed as `SP - (SP & (A - 1)) + C` also witnesses alignment `A` only when the
full-width terms cancel for the same SP, `A` is a power of two, and `C` is divisible
by `A` in native-width arithmetic. For this witness only, a raw zero rotate
`(SP << 0) | (SP >> wordbits)` (or the reversed arms) retains SP's identity:
both logical shifts must use the same full-width source and exact zero/word-width
counts. Narrow, different-source, arithmetic, and nonzero rotates are not accepted.
At planning, validated frame equations transfer
each surviving affine witness to its allocation's address congruence; unconnected
integer masks contribute nothing.
A rounded count alone does not align its address. A masked native base combines
with the count's proved divisibility (including its native scale). Displaced bases
and nonaligned backing headroom retain that congruence, reserving at most one
alignment unit minus one extra bytes. Lower
and upper SSA bounds reserve storage below and above the adopted SP. Memory access
widths contribute to the upper reservation. The selected SPARC V9 register-window
prototype's biased local range supplies its 2047-byte SP bias, which is retained in
the allocated address so subsequent ABI-relative accesses remain aligned. The
reserved space and alignment rounding are included in the compiler allocation,
whose result is explicitly converted to an address-sized integer before subsequent
stack arithmetic. The default is off; this is not an arbitrary stack-switch model.
The native count is evaluated at native width; compiler-only padding is added
at a wider width when one is available. Recovered storage describes C object
accesses, not a reproduction of the binary's exact stack high-water mark.
Recompiling it requires that the padded request fit the compiler's allocation
size type and that the new frame fit the available stack. Padded 16-bit
reservations carry this limitation in their allocation annotation.


A LOAD through a pointer with an explicitly volatile pointee is treated as a
volatile read by early removal and consume-based dead-code elimination, even
when its value is unused. This type fact supplements the existing volatile
address-range lookup; qualification of the pointer object alone does not mark
its pointee volatile. The lookup follows typedef qualification without marking
unqualified pointers.
Before inference has typed an address temporary, a bounded walk through copies,
casts, pointer arithmetic, and pointer loads can recover its declared pointer
type. That walk is enabled only after the type factory has seen an explicit
volatile type. Repeated SLEIGH loads of the same SSA pointer at one instruction
are still one read; distinct instructions remain separate reads.

This phase owns the **definition web**: the SSA linkage over the op-graph
(heritage — phi placement, renaming, call/return/load/store guards, the
dead-definition gate) and the **simplification fixpoint** that runs over it (the
rule pools, sub-variable flow, conditional-execution collapse, conditional
constants, and the kuna peephole rewrites). Nothing here runs as a standalone
stage: every pass in this chapter is a member of `mainloop`/`stackstall` or the
post-fullloop cleanup, scheduled and repeated exactly as §0.6 describes — SSA is
rebuilt incrementally each mainloop iteration and the pools re-fire between
rebuilds, until Band B reaches mutual quiescence.

Option metadata (defaults, tiers, symptoms, flip guidance) for every option
named below lives in the generated catalog ([docs/options.md](../options.md));
the rows are defined in `decompiler/crates/kuna-decomp/phases.toml` and the
default-divergence measurements are DIV-2/DIV-3 in `docs/history.md`.

## 3.1 Heritage

`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs (Heritage)` is the
SSA construction engine — the port of the upstream `heritage.cc`. It is owned by
the function (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::op_heritage_with_deadline)`) and driven once per mainloop iteration
by `decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs
(ActionHeritage)`. SSA is therefore built over **multiple passes**, not once: a
*free* Varnode (a value not yet linked to a defining op) becomes *heritaged*
when some pass collects its address range, and each pass increments the engine's
`pass` counter that everything else in this section keys on.

**Per-space staging.** Each address space carries a
`heritage.rs (HeritageInfo)`: a `delay` (how many passes to wait before
heritaging the space at all) and a `deadcodedelay` (how many passes to wait
before dead code may be removed there), both seeded from the processor spec's
per-space values. The registers heritage on pass 0; the stack space is typically
delayed one pass so that indirect references through the not-yet-renamed stack
pointer have a chance to materialize as located varnodes first (the
`heritage-staging` row in `decompiler/crates/kuna-decomp/phases.toml` — latent,
no user assertion). A space whose `delay` has not elapsed is skipped for the
round.

A spacebase space additionally carries `has_call_placeholders`, and reaching it
for the first time is the moment the call sites' stack-pointer placeholders come
back off (`heritage.rs (Heritage::clear_stack_placeholders)`, which strips every
call spec's placeholder input through
`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(FuncCallSpecs::abort_spacebase_relative)`). The placeholder exists only to let a
call's stack offset be read out of the data flow before the stack is in SSA
(§4.3); once the space is being heritaged it has either been resolved or never
will be, and leaving it on the op would put a spurious stack read in the CALL's
argument list.

**Join-space varnodes (kuna: split at the first piece's pass).** A varnode whose
storage is several pieces lives in the join space and is split into its pieces
before the ranges are collected (`heritage.rs (Heritage::process_joins)`): a free
join read becomes a PIECE of its pieces, and a written or input join defines each
piece with a SUBPIECE. Upstream splits a written join on the pass of its first
(most significant) piece's space. For a struct parameter split between registers
and the stack on a little-endian target, that piece is the stack word, so the
split waited for the stack's pass, after the registers were already heritaged:
every read of the register pieces had become a bare input register that no
parameter accounts for. A copy of those pieces to memory was then dead to
`ActionDeadCode`, and `use3(&s)` printed as `use3(&v1)` with only `v1.z = s.z`
stored. kuna splits the join on the first pass that heritages any of its pieces.

With `gostringargs`, a free join that a call reads as a validated Go string
argument (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_gostringpiece.rs
(string_argument)`) is split for the read only: the PIECE reads the two
registers and no SUBPIECE writes them back. The write-back of a read changes no
value, but it gave each register a fresh definition after the PIECE, so a later
reader of the register no longer saw that the call consumed it. A return trial
then accepted the length word a loop passed to `RuneCountInString` and left
live to its exit, and `identListSize` returned `[16]byte` instead of `int64`.

An ABI join can contain zero constant pieces for logical padding that has no
physical storage. Reading the join supplies those zeros; splitting a written
join discards those pieces and writes only its physical fields. Padding must
not acquire a register input or become a destination for a SUBPIECE. Structured
PIECE recovery reads a padding leaf as a logical constant input and gives a
padding assignment temporary storage rather than writing to the constant space;
real member locations still receive their values, including zero-valued fields. These padding rules are not optional: a constant piece
has no storage to write. Any output created at a renormalized address that lies
wholly in padding receives a temporary instead
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs (varnode_out)`);
padding renormalizes to constant zero, and any other constant output address is
still refused. Attaching a constant as an operation's output is refused before
the operation changes. A struct- or array-typed concatenation with low zero
bytes stays a PIECE for field recovery rather than becoming an integer shift
(`RuleConcatZero`'s upstream rewrite applies to every other concatenation).
Join addresses use the join space's target byte order, including a partial join
whose first piece is a constant. Byte positions within padding stay separate
from its zero value, so slicing that padding neither invents nonzero constants
nor shifts the adjacent physical fields.

Cleanup splitting can extract fields from an already truncated aggregate. Its
new SUBPIECEs immediately collapse nested truncations through the existing
double-subpiece rule, preserving their total byte offset. The main
simplification pool has already finished at this point; leaving the intermediate
partial aggregate would prevent the emitter from naming the original fields.
After replacing the original copy or store, the splitter removes unused
truncations through the normal dead-code rule, retaining live and protected
values. Off leaves both the nested truncations and the unused ones, as upstream
does.

The double-subpiece rule also joins two cuts of a constant (kuna). Upstream declines every
value that has no definition, so a part of a zeroed vector register stayed a variable of 14
bytes, `v5 = SUB1614(0,2)`, and a sign was `v4 < SUB142(v5,10)`. It does so only after `ActionLaneDivide`
(`Funcdata::lanes_divided`): before that, the cuts of `vmov.i32 q8,#1` still say that the
constant has four lanes.

**Preferred register splits.** Heritage pass 0 also runs the compiler spec's
`<prefersplit>` table (`PreferSplitManager`, ported from `prefersplit.cc`): each
listed whole register is rewritten into two independent pieces, and a free or
input register read only through one of them becomes that scalar input on the
next pass. AArch64 states `inhalf` for `q0`..`q30`, so a callee reading only `d0`
recovers an 8-byte parameter instead of a 16-byte aggregate; the undefined upper
half never becomes a value. The records are decoded from the cspec once
(`Architecture::decode_split_records`) and delivered to every function's handle.
The split pass keeps its record table in place while walking, because each
candidate is matched against that table.
When a constant is split above the 64 bits carried by its literal, the upper
piece is zero; splitting a 128-bit register must neither shift a 64-bit literal
by 64 nor repeat the lower piece into the upper one.

**Address-range worklists.** The unit of work is an address range, not a
varnode. Two disjoint-cover maps drive each pass
(`heritage.rs (LocationMap::add)`): `globaldisjoint` accumulates every range
ever heritaged (with the pass number it first appeared in), and `disjoint` holds
this pass's todo list. Adding a range returns an intersect code — `0` all-new,
`1` partially overlapping an older range, `2` wholly contained in one — and the
driver (`heritage.rs (Heritage::heritage)`) files the range under
`new_addresses`/`old_addresses` flags accordingly. That classification is
load-bearing twice over: only ranges with new addresses get call/return guards
(below), and an *old* overlap is the trigger for the dead-code-delay machinery.
`add` also hands back the size of the element the range ended up inside, which is
the other half of the C++ iterator its callers read, so classifying a range costs
one lookup rather than an add followed by a second search for the same entry; and
the walk that finds the candidate element asks for the *predecessor* of the range
first, which answers both the "step back from `lower_bound`" and the "already at
`begin()`" cases in one descent. Every varnode of every heritaged space is
re-offered to this map on every pass, so it is the most-called map in the phase.
Nearly every range offered is already held whole by an element, so `add` first
asks two elements before any walk: the one it returned last (varnodes arrive in
address order, so a run of versions of one register lands in it), and the one
that starts exactly at the range's address. An element holds the range when the
range starts at or after the element's start and ends inside it; the walk would
find that element first and return it unchanged, so the answer is the same. The
remembered element is forgotten whenever an element is erased (refinement) or
the map is cleared, the only other changes to the map.

**The simple case.** For each disjoint range, `heritage.rs (Heritage::collect)`
partitions the range's varnodes into reads (free), writes (defined), and
inputs. It walks the loc-tree's bounded half-open `[start,end)` slice in
location order (a wrapped end runs to the current space's end), rather than
scanning every varnode. Writes smaller than the range are widened through a
PIECE concatenation (`normalize_write_size`), reads smaller than the range are
served by a SUBPIECE (`normalize_read_size`), and input holes are filled and
concatenated (`guard_input`). Phi placement then runs the Bilardi–Pingali
augmented-dominator-tree algorithm (`heritage.rs (Heritage::build_adt)`,
`heritage.rs (Heritage::calc_multiequals)`) with a depth-keyed, LIFO-within-depth
priority queue (`heritage.rs (PriorityQueue)`) — the queue order decides
MULTIEQUAL placement order and is therefore observable output — and
`heritage.rs (Heritage::place_multiequals)` inserts a MULTIEQUAL with one free
input per in-edge at the head of every merge block. Renaming is the classic
Cytron et al. dominator-tree stack walk
(`heritage.rs (Heritage::rename_recurse)`): reads take the top of the
per-address `VariableStack`, writes push, and the walk pops on exit. The stacks
are only ever looked up by address, never visited in order, so they live in a
hash map rather than upstream's ordered map. The walk
keeps an explicit stack of open blocks instead of recursing, since the dominator
tree of a large function can be tens of thousands of blocks deep. Each frame
indexes its child list and the start of its writes in a shared vector. On
exit it pops just those writes, preserving the definitions of its ancestors.
Reads and load guards get both the top and its depth from one lookup. A read
whose stack is *empty* has no reaching definition — it is materialized as a
formal **input varnode** of the function; this is how registers read before
being written become parameters-in-waiting for phase 04. One carve-out: an
INDIRECT and the op it wraps happen "at the same time", so an op whose renamed
read would resolve to its *own* INDIRECT output takes the next value down the
stack (or a fresh input) instead (`heritage.rs (op_from_const)`). After a block's
own ops are renamed the walk fills the in-edge slots of each successor's leading
MULTIEQUALs; it reads only that leading run (phi ops are always at the head of a
block and the walk stops at the first op that is not one). Both walks follow
the block's intrusive list directly. Entry assembly inserts before ordinary
reads, and the guard COPYs are placed before loads already reached.

**Heritage's own reads.** Upstream gives each input slot of a new MULTIEQUAL,
the input of each call or store guard INDIRECT, and the input of each persist
RETURN COPY a free placeholder Varnode at the op's own storage, which renaming
replaces with the top of that storage's stack and deletes. kuna builds none of
them (`kuna_renamereads.rs`): the slot is left empty and the op marked, and
renaming reads the marked op's output storage where upstream reads the
placeholder's, which is the same address and size, so the slot is linked to the
Varnode upstream links (`heritage.rs (Heritage::rename_recurse)`). Each empty
slot still takes the creation index its placeholder would have taken
(`varnode.rs (VarnodeBank::reserve_create_index)`), so every later Varnode is
numbered as upstream numbers it: creation indices reach the output through the
CSE hash (`op.rs (get_cse_hash)`) and the location order of free Varnodes. A slot
renaming does not reach (an edge from a block the dominator walk never enters,
or a pass stopped by its deadline) gets the placeholder upstream would have left
there, with its reserved index, when the pass finishes
(`kuna_renamereads.rs (finish)`). Every placeholder of a pass is alive between
placement and renaming, so they set the Varnode arena's high-water mark, which
the arena keeps for the rest of the function: 5.4 million of the 10.8 million
Varnodes of serde-hkx hkxc.exe 0x1406198f0's first full pass, 11.2 million of
the 26.5 million of libpython3.11 0x3b72c0's.

**Shared guard annotations.** Upstream's `newIndirectOp` gives every guard
INDIRECT its own iop-space annotation Varnode naming the call or store it
guards, so a call guarded on N ranges carries N identical annotations. Within a
heritage pass kuna's guards of one call or store share one
(`kuna_renamereads.rs (new_indirect)`): readers only decode the guarded op from
the annotation's offset, and annotations get no cover or HighVariable. An iop
annotation is the one free Varnode that may have several descendants
(`varnode.rs (Varnode::add_descend)`). A rule-pool wave does not count the
other readers of a removed guard's annotation as its neighbours
(`action.rs (add_wave_ops)`), so it offers the rules the ops it offered when
every guard had its own. A guard that reuses the annotation still
takes the creation index its own would have taken, so later Varnodes are
numbered as before. libpython3.11 0x3b72c0 guards 1,725 writable globals at each
of 4,060 calls, and its 7 million annotations were 7 million of the 15.3 million
Varnodes alive at the first full pass.

**Pruned joins.** Phi placement is
pruned by liveness for a range that is neither persistent nor address-tied,
in the unique and stack spaces (`kuna_prunedssa.rs (prune_merges)`). After
`guard` the range's free reads and writes are all in the IR; a backward walk
over the CFG from the blocks whose first access is a read, stopped by blocks
that write the whole range, gives the blocks where the range is live on
entry. A merge block where it is not live gets no MULTIEQUAL. An INDIRECT is
neither a read nor a write for this walk: its input read is the chain, not a
use. Minimal SSA would place those MULTIEQUALs and `ActionDeadCode` would
delete them before anything reads them, so the IR after dead-code removal is
the same up to op and varnode numbering; what changes is that the joins are
never built. This matters where
one unique location is written in many blocks and read only next to each
write, as the loop temporaries of REP-prefixed string instructions are (the
`prunedssa` fixture's 64 `rep movsb` loops share them): its iterated dominance
frontier is nearly every join of the function, and an 11 KB serde-hkx
function placed 675,234 unique-space MULTIEQUALs for 630 such ranges. Register ranges keep every
join: the prototype passes that run between heritage and dead-code removal
read a register's joins even where no read follows (a clobber on one path of
an argument register's join). The pruning runs only on a pass whose dead-code
removal may already remove from the space (pass at least the space's
dead-code delay), and it records dead code for the space, so a read of the
range that a later pass finds takes the same deadcode-delay restart a
dead-code removal would have caused. Because the numbering differs, a later
pass that breaks a tie by varnode order can still choose the other way: the
lowered-switch detector takes the first of two equally long compare cascades
on one variable, so bash's `do_redirection_internal` at -O0 recovers its
four-case `switch (ri)` with the option on and keeps the compare tree with it
off. The reduced `firstpass` and `register` pipelines run no `ActionDeadCode`,
so there the pruned markers are absent rather than deleted later.

An invalid entry-input range, such as one that straddles an input piece no
heritage range holds, or one crossing the end of its address space (heritage
splits those first, below), returns a recoverable error from any of the three
input-creation paths
(ordinary read, same-time INDIRECT, or successor phi). The error propagates
through recursive renaming and the heritage action to the function driver.
Analysis stops before later passes can consume partial SSA; batch decompilation
reports that function as failed and continues with the remaining functions.

**Op properties on a heritage-created op.** The three op-codes heritage installs
(the phi, the read-size SUBPIECE, the write-size PIECE) take their property flags
from the same op-code table every other producer of p-code resolves through
(`decompiler/crates/kuna-decomp/src/p5_types/typeop.rs (seam_type_op_for)`), so a
heritage-created op is indistinguishable from the same op-code installed by a
simplification rule. The phi's entry carries `special`, `marker` and `nocollapse`
together, and each of the three is load-bearing somewhere: `marker` is what
`is_marker` reads, `nocollapse` keeps the constant folder off a phi whose inputs
happen to all be constants, and `special` — read as `get_eval_type() == special` —
is the test every pass that splices an op into a block, moves an op within one,
or gathers an expression uses to recognise that a MULTIEQUAL is not an ordinary
computation. `ScopeLocal::annotate_raw_stack_ptr` (chapter 06) is the sharpest
case: it splices a zero-offset `PTRSUB` placeholder in front of each op that
reads the raw input stack pointer, and skips `special` readers precisely so the
placeholder cannot land inside a block's leading phi run. A phi that fails that
test takes a `PTRSUB` in front of it, and both consumers of the leading run — the
renaming walk above, and `ConditionalJoin::cut_down_multiequals` (chapter 08),
which drops one in-edge slot from every phi of a joined exit block — stop at the
placeholder, leaving the phis behind it with one input more than their block has
in-edges. Skipping the phi is the only correct choice — a phi's input must be
defined on the incoming edge, so there is nowhere in the phi's own block the
placeholder could legally go. The entry stack pointer has no variable of its own
(`HighVariable::has_name`, chapter 06), so the read can still print as a bare
register or `Unique<hex>` rather than `&Stack00000000`. The forced merge copies
that value on the incoming edge so the phi itself has a variable (chapter 06).

**Materializing an input over existing pieces (kuna, DIV-50).** The input a
stack-empty read materializes may land on storage that already holds input
varnodes. Upstream refuses that outright — `Funcdata::set_input_varnode` raises
`Overlapping input varnodes` and the function is abandoned with no body at all.
The reachable case is `guard_input`'s own residue: it tiles a partially-input
range with input pieces, marks each piece *write-masked* so `collect` stops
seeing them, and represents the range by the PIECE concatenation instead. When
the rule pools later fold that PIECE away and a new free read of the full range
arrives on a subsequent pass, the read is asking for exactly the value those
pieces still hold. `kuna_inputtile.rs (new_tiled_input)` therefore
completes the tiling (creating an input for any gap, as `guard_input` does) and
folds it into one full-size input with
`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs (Funcdata::combine_input_varnodes)`, which
destroys the pieces, rewrites each concatenating PIECE into a COPY, and repoints
every other reader at a SUBPIECE of the new whole. Only write-masked pieces
fully contained in the request are folded — a write-masked varnode is never
pushed onto a `VariableStack`, so no stack can be left holding a destroyed id —
and any other overlap still raises the upstream error.

**Phi-range granularity (refinement).** When a range is bigger than 4 bytes and
no single write covers it (`size > 4 && maxwritesize < size`), the range is
split at every varnode boundary observed inside it before phis are placed
(`heritage.rs (Heritage::refinement)`): ranges over 1024 bytes are never
refined, and a 1-byte/3-byte adjacent split is normally healed back to a
four-byte piece (`Heritage::remove13Refinement`, implemented through
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_inputrefinement.rs`). The
join is skipped when that four-byte piece would partially overlap a known
input: an input starts or ends at the junction and extends beyond the joined
piece. Inputs contained wholly within the piece retain the ordinary join.
This prevents inconsistent refinements from constructing a range that spans
two known input varnodes. Refinement rewrites the disjoint covers (local and
global) in place and re-enters the walk at the first partition. Its inverse
exists too: when a *larger* range arrives over addresses already heritaged at a
smaller size, the stale MULTIEQUAL/INDIRECT/return-COPY markers from the earlier
pass are deleted and the old outputs re-derived as SUBPIECEs of the new full
range (`heritage.rs (Heritage::remove_revisited_markers)`).

**The join of a refined read stays in front of a guard run (kuna).** A read of
a refined range becomes the PIECE of its pieces, inserted in front of the op
that reads it (`heritage.rs (Heritage::concat_pieces)`). Upstream inserts it
directly before that op. When the op is a CALL, the INDIRECTs that guard the
call already stand there, so the PIECE landed between them and the CALL: it
read the pieces after the call's own INDIRECTs, its creation of the return slot
among them, and the walk that collects the call's output trials, which runs
back from the CALL over INDIRECTs only (chapter 04, `ActionActiveReturn`),
stopped at it, so the call kept no output and its creation was left as a
variable nothing assigns. A pass that reads the 8-byte `XMM0_Qa` as a tail
call's argument after the function wrote the low lane apart from the rest
splits that range: gcc -O2's glibc-shaped `acoshf` (`addss %xmm1,%xmm0; jmp
lg`) printed `lg(CONCAT44((int)(a0 >> 0x20),v2),..); return v2;` with `v2`
never assigned. The PIECEs now go in front of the guard run, as
`op_insert_before` places any other op, and the call returns its result
(`tests/stages/kuna-guardrunjoin.xml`). Its argument is still the input there,
not the sum the binary passes.

**Refining a revisited range (kuna, #1034).** The two meet when a later pass's
access joins ranges an earlier pass heritaged apart: an 8-byte read at
`rsp+0x13`, seen only once a spilled pointer resolves, joins the slots at
`rsp+0x10` and `rsp+0x18`. `collect` sets the earlier MULTIEQUAL/INDIRECT
markers aside, and the refinement is computed from the reads, writes and inputs
alone, so it can cut through a marker (here at `+3` and `+11`). Upstream then
collects each partition on its own, and the marker arrives in the partition it
starts in as a write wider than that range. Renaming links that partition's
reads to the whole marker (the read's 3-byte piece became the 8-byte phi, so
the sum printed `CONCAT85`), and a partition that also takes a frame byte copy
is refined again and indexes past its refinement array. Upstream's refinement
and renaming assume every Varnode of a range lies inside it.
`Heritage::refinement` keeps that true. Once the partition is final, each
marker it would cut
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_revisitrefine.rs (Partitions::cut_span)`)
is retired first, as a revisited marker always is, against the partitions it
spans, and the read of those partitions that replaces it is refined with the
other reads. Each partition a retired marker spans is flagged
(`memrange_flags::retired_markers`) and guarded again even when nothing in it
is read: a retired return-form COPY leaves no read behind, and skipping such a
partition as an old range would leave a global's bytes with no return COPY, so
the store of those bytes would die. A marker that one partition holds is left
to that partition's own revisit, as before, so a refinement that cuts no marker
is unchanged.

**A revisited range keeps its calls' effects (kuna).** A range revisited for
old addresses alone runs none of the guards (heritage.cc:1157, "we don't add
guards if we've added them before"); its full-size markers from the earlier
pass stay as writes. A marker narrower than the range is retired all the
same: `removeRevisitedMarkers` turns an INDIRECT into a SUBPIECE of the range
read just after its call and leaves the call's effect to a full-size INDIRECT
of the earlier pass. Nothing keeps that INDIRECT alive. This is routine after
AVX code: every VEX instruction writes all of `zmm0`, so the first pass guards
each call over 64 bytes; a `vmovss %xmm0,sink` after a call reads four of
them, so `RulePullsubIndirect` narrows the call's creation to those four and
dead code removes the wide one; and an argument read of the eight-byte
`XMM0_Qa` that a later pass adds at another call revisits those eight bytes.
The SUBPIECE then read the value from before a call that killed those bytes
or returned its result in them: gcc -O2 -mavx2 `sink = i2f_div(n, 5); sink =
twice(f[1]) + sink;` printed `i2f_div(..,5); sink = v8;` with `v8` the result
of the call before it; under `calloverlap off` the value carried across every call
made the `main` of a gcc -O2 program take the `xmm0` it never reads
(`unsigned long main(unsigned long a0,int a1)`, `kuna-earlyrestart.xml`). A
PIECE that `guardOutputOverlap` built after the call from its narrow
creations read the same stale value, since the SUBPIECEs go in front of it.
Now a live call that has no full-size write of the range keeps its narrower
INDIRECT creations out of the retired markers
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_revisitcalls.rs
(keep_call_effects)`), and they are joined into one write of the range after
the call, as `normalizeWriteSize` (heritage.cc:417) joins a call's narrow
output. The call creates the bytes no creation covers where its prototype
kills them, at the far end of its guard run, so the output-trial walk meets
the kept creations first, and passes the rest through as a SUBPIECE of the
range read before it, so a byte the call may leave alone keeps the value a
store gave it. A gap is split byte by byte: after a VEX `float` call the gap
is bytes 4..64 of `zmm0`, the x86-64 cspec kills `XMM0`, and bytes 4..16 are
created while 16..64 pass through. A call whose creations a PIECE of the range already joins
keeps them as they are, and a call that holds a full-size INDIRECT or an
output of the range retires them as upstream does, as does every INDIRECT
that is not a creation. No guard runs and no
trial is registered, so a call keeps the arguments, output trial and width
the first pass gave it (`kuna-revisitcalls.xml`).

**Accesses that wrap past the top of a space (kuna, #1034).** Address arithmetic
is modular in the size of the space, so an access can name bytes at both ends
of it: an 8-byte load from ram `0xfffffffffffffffb` reads five bytes below the
top and three from offset 0, and a stack access that starts below the entry
stack pointer and ends above it does the same in the stack space. Upstream's
cover is linear. `LocationMap::add` merges a range only with its neighbours in
offset order, `TaskList::add` only with the last range, and `collect` stops a
wrapping range at the top of the space, while `Address::overlap` reports a low
address as inside a range that wraps onto it. A wrapping range therefore never
merges with the ranges at offset 0. A refinement of it can cut a partition that
starts at offset 0 and lies over a range heritaged separately; the partition
collects that range's Varnodes, which run past its end, and `build_refinement`
indexes past its array. Renaming can also ask for an input that overlaps
another (`Overlapping input varnodes`), and where neither fails a write through
the wrapping range never reaches a read of the low bytes. Before heritage walks
a space, every read, write and input in it that runs past the top is split at
the top (`heritage.rs (Heritage::split_wrapped)`,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_wrapsplit.rs (wrap_cut)`),
with the refinement helpers: a read becomes the `PIECE` of the bytes below the
top and the bytes from offset 0, and a write or an input is carved into the two
by `SUBPIECE`s. `split_pieces` reduces each piece's byte offset modulo the space,
so the piece at offset 0 of a 32-bit space is the right `SUBPIECE` in both byte
orders. This keeps the value byte for byte, and no Varnode heritage sees wraps,
so its cover stays linear. Code with no wrapping access is unchanged.

**A pushed slot cut at the locals in it**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_pushedroom.rs (cuts)`,
always on). clang makes an eight-byte frame with `push rax`. The push covers the
slot, so the size test above does not refine it, and a four-byte local in it is
joined to the pushed value through a `PIECE`: one value over two locals. Where all
writes that cover a stack range copy a register that neither passes an argument
nor is kept for the caller, narrower writes stand beside them (beside a push, a
narrower read is enough) and nothing reads the whole, the range is cut at each end of
a narrower access that no other narrower access crosses. It is not cut at all where that
would cut an object: a part belongs to the last address at or below it that goes somewhere
(`taken`) and that is a multiple of the part's width, as the start of an object with such a
member is. So in `p.a = n; p.b = m; use(&p);` the two halves stay one value, and a callee
can read the second. Two `int`s whose addresses both go to calls are cut, and so is an
`int` above a `short` in the middle of the slot. An array that the function indexes may be cut
where the store over the whole slot is a push: chapter 06 joins its elements again. Kept whole,
the slot starts below the array, and the array's own stores seemed to write the pushed value.
The push itself is dropped (`forget`): its halves would print as first values of the
locals, `v2 = v1 >> 0x20`, which no register gave them. A store that is no `push`
instruction (`is_push`) made no room, so it stays, cut: 32-bit x86 stores a double with
`movsd [esp], xmm0`, GCC a parameter it got in `eax` with `mov [esp+4], eax`, and a callee
may be all that reads it. A register passes an argument where the stated prototype has it
or the model of an unstated function could: DWARF puts the parameters of an i386 `regparm`
or `fastcall` function on the stack.

**A stack range cut at a resized local**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_resizedlocal.rs (cuts)`,
only under a `type` directive that gave a stack local a scalar of another width,
chapter [06](06-variables-and-merge.md)). An access that covers a stack range
keeps it one value, so a local narrowed to its first byte would stay part of the
eight-byte value stored over it. A range that a resized local starts or ends in is
refined there. Past the end of a narrowed local it is also cut at each end of a
narrower access that no other access crosses, and what is then left without a
machine width at its aligned powers of two, so the seven bytes after a one-byte
local become a byte, two bytes and four. An access that crosses the end from inside the
local (two bytes at offset 1 of a two-byte local) is cut at that end alone: a cut at its
start would leave the local in pieces, so its piece runs from there to the end
(`heritage.rs (split_by_refinement)` measures it to the next cut, where upstream reads
the width recorded at a cut) and `guard` widens it to the whole local with the bytes the
access leaves alone (`tests/stages/kuna-resizelocal-crossing-*.xml`). The double-precision rules (`p5_types/double.rs`)
do not join the two sides of such an end again (`separates`).

**Register pairs refined at their midpoint**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_pairrefine.rs (split_pair)`,
always on). The size test above never refines a range that some access
covers whole, so a SPARC32 even/odd integer register pair that an `ldd` or `std`
moves as one 8-byte value is heritaged as an 8-byte range even where its two
registers also hold unrelated 32-bit values (a loop index in `%l4`, a counter in
`%l5`). Every 4-byte access is joined to the pair through `PIECE`/`SUBPIECE`,
the phis are placed on the whole pair, and variable merging fuses the two
registers into one 64-bit variable updated by `CONCAT44`. A
range is refined at its midpoint only when it is a named 8-byte pair register
whose halves are named 4-byte registers, at least one whole-pair load writes it,
it is accessed whole only by memory
moves (written by a `LOAD` or the `COPY` of a memory varnode a frame load
becomes, read by a `STORE` or a `COPY` into memory), one of its halves is written
as a 4-byte value, no access feeds or is produced by a floating-point op, and
every access that crosses the midpoint covers the whole pair. Only those
whole-pair moves are cut in two; the 4-byte accesses keep their varnodes, so
each register is heritaged on its own, and the input-join healing of ordinary
refinement is not applied. A pair that a call takes or returns whole, or that
an 8-byte op reads or writes, keeps the whole-range heritage. SPARC32 64-bit
arithmetic runs on the two registers (`addcc`/`addx`, `subcc`/`subx`), so a
`long long` that `ldd` loads and that is added half by half is refined like any
other selected pair; the double-precision rules rebuild the 64-bit value from
the halves where they can. A pair in a floating-point register file is never
selected, whatever ops touch it: the file is the run of contiguous, equally
sized named registers that holds a float-class entry of the function's or the
default prototype model (ARM `s0`..`s31` and `d0`..`d31` from the `s0`/`d0`
entries, SPARC `fs`/`fd`, MIPS32 `f0_1`, an x86-64 `XMM0_Qa` lane), so a
callee-saved ARM `d8` that `vpush` saves and `vpop` restores, with `s16` and
`s17` written by `vmov.f32` copies, stays whole. Neither is an 8-byte register
read through a half that is not a register of its own (x86-64 `rax`/`eax`).
A pair assembled only from half-register writes and stored whole is not
selected.

**Refinement pieces keep the store mark**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_splitstorekeep.rs
(keep_store_mark)`, always on). A frame store reaches this phase as a
direct `stackvn = COPY(value)` whose output `RuleStoreVarnode` marked
`stack_store` — "originally came from a CPUI_STORE". That mark is what keeps the
store printed: `ActionDirectWrite` calls a COPY into the frame a *direct write*
only when its output is a stack store, and dead-code elimination opens by
dropping the `addrforce` mark of anything that is not a direct write, after
which nothing consumes the store and the COPY is swept (§3.9, §9.2). The pieces
`refine_write` cuts a store into are fresh varnodes, so upstream they carry no
mark and every one of them is deleted — which is visible exactly where two
stack accesses overlap, since that is the only thing that makes refinement
split. The shape is the compiler's own idiom for copying an object whose size is
not a multiple of the word: a 31-byte copy done as four 8-byte moves at offsets
0, 8, 15 and 23 overlaps on byte 15, so the two middle stores are refined away
and the emitted C copies the first eight bytes and the last eight and nothing
between them. The mark is carried onto each partition cell,
which claims nothing new — a piece of a store is a store — and the copy prints
in full.

**A marker that takes its value from another place is a store as well**
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(stores_marker)`, always on). `fill(&x); o = x; if (a) inc(&x); y = b ? x : o;
see(&y);` merges both values of `x` in a register. `RulePropagateCopy` gives the
result to the `INDIRECT` of `see` or to the slot's own `MULTIEQUAL`, and the store
goes without a reader. Nothing then marked the slot as written, so dead-code
elimination took the marker too, and `see` got a local that nothing sets.

**A store that puts an older value back stays** (`kuna_tiedstorekeep.rs (puts_back)`, always on).
`fill(&y); o = y; inc(&y); y = o; see(&y);` stores the value that `y` had before `inc`. A marker may
read an older value of its own slot in place of the store, so the `INDIRECT` of `see` read what `fill`
left, and the store had no reader. It stays now unless no other code can have the slot's address.
The marker can also be offered the register that carried the old value, which has no slot to compare.
`(declines)` keeps a store of a call's value there, and it follows that value through copies.

**Call and return guards.** For ranges with new addresses, data-flow across
call sites is made explicit before renaming
(`heritage.rs (Heritage::guard_calls)`). Each call spec is asked what effect the
call has on the (callee-translated) range (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(FuncProto::has_effect)`):

- *unknown effect* or *return address* → an INDIRECT op re-defines the range
  across the call, so its lifetime honestly spans the call site; if the range
  is address-tied the INDIRECT output is `addrforce`d (kept alive against
  dead-code) — the alias guard a call casts over memory it might touch through
  a pointer;
- *killed by call* → an INDIRECT *creation* (a definition from nothing) whose
  output is the potential return value, registered as an output trial when the
  call's output recovery is active;
- (kuna) the lookup takes one record, so a range that spans two registers needs a record of
  its own: `tricore.cspec` lists E8, E10, E12 and E14 after D8 to D15, which `CALL` saves.
  `FCALL` saves none of them. Its separate call model does not preserve those pairs;
- input-active call → a fresh varnode at the range is appended to the CALL as a
  tentative argument and an input trial registered — this is where register and
  stack arguments physically join the call op (chapter 04 judges the trials);
- a callee returning a struct into locked stack storage materializes the
  delayed CALL output and SUBPIECEs/PIECEs it into the range
  (`heritage.rs (Heritage::try_output_stack_guard)`).

(kuna) For a register the user declared as data of the whole program (`data [register,...]` or
`map address`;
`kuna_registerdata.rs`), reading and changing are judged apart. What the convention alone
assumes, preserved or killed, gives way to the declaration: the call is an *unknown effect*,
as on any other global. An effect stated for the callee, a decoded body that proves the
register untouched, and the output handling below still decide the value after the call; the
value before it is then read by an `addrforce`d COPY in front of the call, since none of
them says that the callee does not read it. In `state = 0; f(); state = 1;` the first
assignment stays in every case. This holds for a range wholly inside the declared
register. A wider range, a volatile register, another processor space, and a register that is
global by the compiler spec or the engine alone, such as a small-data base or Go's `g`, are
left as they were.

A persistent RAM range needs no
call guard when the callee's complete memory-effect summary proves every read
and write disjoint from it. The bounded `kuna_calleememory` walker and its cache
are shared with frame analysis, but the global proof excludes absolute memory
accesses, direct memory input or output varnodes in any processor space,
nonreturn frame accesses and any opaque or incomplete path. Exact self-XOR zeroing and constant zero extension preserve
known scalar values in constructor summaries. Every memory-effect root must
match a full-width register parameter or a backed active-input trial, whose
recorded CALL slot resolves to a definite constant address. Partial storage,
unreferenced trials, unknown actuals, explicit effect overrides, overlapping
reads or writes, and wrapping intervals retain the guard. A summary that reads
the return address also requires a solved caller stack offset and the matching
architectural return slot, excluding visible stack pivots. Types and presumed
noalias properties provide no evidence.

`kuna_globalcallranges.rs (Calls)` resolves each call once per heritage pass and
keeps its intervals in a generation-aware op side table; pass changes and
analysis reset discard them. Only functions with at least 16 calls and 64 direct
RAM writes seed the additional summaries. Existing frame-effect consumers still
require their own frame options even when global summaries are present. This
avoids the global-range by call-site IR cross product in large initializers:
small constructors affect their explicit destination objects, while unrelated
global stores keep their original statements and ordering. Turning the option
off restores the previous guards without changing the function's time or memory
budgets.

Under `option readonlycalls N` (default 65536), a heritage pass that would
guard at least N read-only-range and call pairs (its calls times its new, read,
read-only ranges in the default data space,
`heritage.rs (Heritage::readonly_cross_product)`) gives a range the image maps
without write permission, which this function never writes, no INDIRECT at a
call with an unknown effect on it: a callee cannot change it, so every read
sees the entry value and the range needs no definition per call
(`heritage.rs (Heritage::guard_calls)`). The x86-64 syscall memory guard
already skips read-only ranges the same way. A read-only range with an
explicit write in the function keeps its guards. Upstream guards every such
range at every call, and on a persistent range those INDIRECTs survive
dead-code removal; a function reading thousands of constants through
thousands of calls (APoseFix's and serde-hkx's 200 KB deserializers: 2,876
read-only globals at 1,316 calls in one jump-table partial) builds millions of
INDIRECTs and the MULTIEQUALs their writes force. Below the threshold every
call keeps the guard, because the printer reads the chain as a barrier: with
the reads linked to the entry value, `SplitDatatype::splitCopy` declines a
copy of a read-only literal into a local (its input is an input varnode) and
prints one cast whole-word copy instead of one per element, and an expression
over a constant global may be printed again after a call instead of being kept
in a variable. So the same function prints differently on either side of N,
which is why N is the option's value: `on` leaves read-only ranges unguarded
in every pass with a call, so every function prints the way one above the
threshold does, and `off` keeps every guard, upstream's placement.

Under `option persistcalls N` (default 65536), a heritage pass that would
guard at least N persistent-range and call pairs (its calls times its new
ranges in the default data space,
`heritage.rs (Heritage::persist_cross_product)`) gives a writable persistent
global an unknown-effect INDIRECT only at the calls that need one
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_persistcalls.rs (keep)`).
Upstream guards every persistent global at every call with an unknown effect
on it (`Heritage::guardCalls`), and since the range is address-tied and its
INDIRECT outputs are direct writes, `ActionDeadCode` keeps all of them: a
function touching thousands of globals across thousands of calls builds one
INDIRECT per pair. libpython3.11's 83 KB finalizer at 0x3b72c0 guards 1,725
globals at 4,060 calls, 7.0 million INDIRECTs, and needed 9.5 GB and eight
minutes.

A guard reads the value before the call and defines the value after it. A
skipped call therefore leaves the value from before it standing for the value
after it, which is safe only where nothing that can print or fold that value
sees it. The walks over the CFG that decide which calls keep their guard
follow from that. The reads are the range's free reads, its partial writes
(which read the bytes they keep), every return (its persist COPY), and every
LOAD and STORE in the range's space not made through the stack pointer, since
a pointer that later folds to a constant turns a LOAD into a read and a STORE
into a write of part of the range. A system call that guards memory
(`syscallregs`, `x64syscall`) reads and writes the range through its own
INDIRECT and counts as a STORE. A call keeps its guard when a write reaches
it with no call in between (a forward walk from the writes, stopped by calls),
so the call can still read that write; when a read follows it with no call or
full write in between (the backward walk), so the read sees the call's effect;
and when a read reaches it the same way, so a value read before the call and
still live after it stays apart from the global (`ActionMarkImplied`'s cover
check) instead of being printed as a read after the call. Merging tests the
global's cover, so the global must stay live wherever upstream's chain of
guards keeps it live: a last backward walk keeps each call from which some
path meets a full write, a STORE or the end of the path before a read or a
kept guard, deciding at each call as it is met, so a run of calls before a
full write keeps only its last and a loop of calls before one keeps a guard
in the loop. It asks for every path, not some, because a later pass can fold
away the branch whose reader a call relied on. Finally, a MULTIEQUAL is a
definition merging may copy out where it is made, so no join may take, on an
edge in, the value from before a skipped call: the joins the kept guards and
writes need are computed, the last skipped call on each such edge keeps its
guard, and the joins are computed again until none does
(`kuna_persistcalls.rs (stale_calls)`). What is left crosses a skipped call
only into a kept guard's input. Nothing prints that input until merging
cannot give it the variable of the guard's output and copies it to the global
in front of the call (`Merge::mergeIndirect`'s snip), or the guard collapses
into it. With every guard built the input is the value just before the call,
so the copy stores what the global already holds; across a skipped call it
stores the value from before that call and undoes it (`sg = v1;` printed
after `f2();`). The kept guards whose input crosses a skipped call are marked
`kuna_persist_stale` (`kuna_persistcalls.rs (stale_inputs)`), and a merge copy
of such a guard's input or its collapse restarts the function, below. Read-only ranges are
`readonlycalls`' (above), volatile ones keep every guard, and so does a range
an earlier pass already heritaged in part (a revisit), whose old markers are
rebuilt from the new range's reads. The finalizer keeps 11,700 of its 7.0
million guards and prints the same C in eight seconds and 220 MB. The skipped
guards take the op and Varnode numbers they would have had
(`kuna_persistcalls.rs (skip_guard)`), and so do the MULTIEQUALs only they would
have needed: `Heritage::place_multiequals` computes the joins for every guard,
walks them in that order, and builds only those the kept writes need
(`kuna_persistcalls.rs (skip_join)` for the rest), so later ops and Varnodes
are numbered as if every guard had been built.

Later events can still make a skipped guard matter, and each restarts the
function with every guard built (`kuna_persistcalls.rs (restart_full)`, an
`Override` flag that survives the re-flow). Before a later pass links a new
Varnode into a range whose calls were left unguarded, heritage checks it
(`kuna_persistcalls.rs (crosses_skipped)`): a read must have every path into it
meet a guard of the range, another definition or the function entry before a
call with no guard, and every path out meet a definition or its end first
(`kuna_persistcalls.rs (guarded)`); a partial write, which reads the bytes it
keeps, must meet such a definition first; and a Varnode reaching past the
range always restarts, because refining or revisiting the range rebuilds its
value from the skipped calls' inputs. Once every guard is built, the joins
are checked again with every definition the range got, its STORE and syscall
guards included, and one taking a stale value restarts too. And
`RuleIndirectCollapse` can remove a guard whose call died or became a COPY;
for a guard kept for a read on such a range (marked `kuna_persist_guard`), the
same check runs from the guard before it is removed; a guard marked
`kuna_persist_stale` restarts whenever it collapses or merging copies its
input (`funcdata_merge.rs (persist_trim)`, from `Merge::allocateCopyTrim`). A
restart from merging leaves merge state behind, so `Funcdata::clear` clears
it, as upstream's `covermerge.clear()` does. The pass a function runs once its
re-flow budget is spent cannot restart, so it keeps every guard
(`decompile_drive.rs (run_pipeline)`). Jump-table recovery
partials cannot restart and always keep every guard, and below the threshold
every call keeps upstream's guard; `persistcalls on` places the sparse guards
in every pass with a call and `off` restores upstream's placement.

A stack range that is neither persistent
nor address-tied gets the unknown-effect INDIRECT only at a call after which a
read of the range can follow (`kuna_prunedssa.rs (live_calls)`), the same
liveness walk as the pruned joins, computed before the guards exist. The reads
the guard pass adds itself count as reads at their op: a call where the range
is an input trial, overlaps the call's output or a locked stack output, and
every return when it is a function output trial. A guard no read can follow is
one `ActionDeadCode` deletes after the pass; skipping it records dead code for
the stack space as above. An address-tied range keeps every guard, since its
INDIRECT outputs are `addrforce`d and survive dead-code removal once a direct
write reaches them. In practice this prunes the stack ranges of a jump-table
partial, which has no local scope yet and so no address-tied slots: one
APoseFix-sized partial placed 953,360 stack INDIRECTs and keeps 20,419.

**A range the call returns in.** Upstream skips a call whose output varnode
covers the heritaged range exactly: the call defines the range itself, so no
INDIRECT is needed. The skip also drops the input trial, which loses an
argument the call reads from the register it returns in. A declared
`double vr(int n, ...)` called as `vr(k, k + 1, 0.5)` gets its `0.5` in `xmm0`
on x86-64 (`d0` on AArch64, `f1` on 32-bit PowerPC), and the call printed as
`vr(k,k + 1)`. kuna still registers the input trial for such a range when the
call is variadic and its model passes a variadic argument there (chapter 04,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargretreg.rs
(argument_in_own_output)`); the range still gets no INDIRECT. It also registers
the trial for a non-variadic call whose output is locked while its inputs are
still recovered, as an output-only `return f::<storage>` declaration leaves them
(chapter 04, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_lockedreturnarg.rs
(argument_in_locked_output)`). Without the declaration the output is recovered,
so the range is no exact output when the trial is planted; the declaration made
upstream's skip drop it. On AArch64, 32-bit ARM and PowerPC the return register
is also the first argument register, so nothing at the call read the copy into it
(`mov w0,w20; bl f`). That copy was dead, and the trial added later read the
register's earlier value: `f(a1,a0)` printed as `f(0,a0)`, where `0` was a
preceding call's null result, and a real `f(0,a0)` printed as `f(a0,a0)`. The
trial is registered only where the model takes the range as an input, the same
range the undeclared call has a trial for, so a register that is no input
register (x86-64 `RAX`) is unchanged. A variadic call is decided by
`argument_in_own_output` alone, whose refusals (`al` or CR bit 6 counting no
floating-point argument, the PowerPC64 shadow register, the model's variadic
slot) keep applying.

**A counted floating-point register whose range is not the register.** On
x86-64 SysV a variadic caller puts the number of vector registers it filled in
`al` (chapter 04), and each of those carries an 8-byte `double`. The heritaged
range is often not that 8-byte `xmmN_Qa`. SLEIGH models `pxor`, `movq` from a
general register and `movdqa` as a write of the whole 16-byte register, so gcc
-O2's `pxor %xmm0,%xmm0; cvtsi2sd %edi,%xmm0` and gcc -O0's `movq %rax,%xmm0`
leave a 16-byte range: the input guard finds no entry that contains it, and the
argument was dropped (`printf("%f\n")`, `vr(k)`). SLEIGH models `movaps` as
four 4-byte lane copies, so clang's `movaps` swap of two doubles refines the
range into 4-byte lanes: the low lane is a justified piece of the entry, and the
argument was registered at 4 bytes (`vr(k,y,SUB84(x,0))`).
`heritage.rs (Heritage::guard_counted_float_input)` handles both for a register
that `decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargretreg.rs
(counted_float_entry)` names: one of the first `al` floating-point entries of a
variadic call's model that the range overlaps without being it. A range that
contains the register passes its low 8 bytes through a SUBPIECE, as
`Heritage::guard_call_overlapping_input` does under `calloverlap`. A range that
starts the register and is narrower than it passes the PIECE of a read of
itself and of the ranges of this pass that cover the rest of the register (the
PIECE and any SUBPIECE that trims the last range write temporaries, so no new
register write enters the heritage), and the 4-byte trial is not registered.
When the rest is not covered by ranges of this pass, or a trial already overlaps
the register, the ordinary guard runs. Either way the trial is 8 bytes at a
counted register, so chapter 04 marks it active. A register past the count, or
a call whose block states no count, is unchanged.

**Narrowing the killed set to the callee's own writes.** A `<killedbycall>`
block in a compiler spec is a statement about the *convention*, not about any
particular callee, and there are callees the convention does not describe. The
one that costs a reader most is the i386 get-PC thunk gcc emits for every PIE
that reaches a global: `mov ebx,[esp]; ret`, four bytes that write `EBX` and
nothing else, called in place of a convention-abiding call precisely because it
is cheaper. `x86gcc.cspec` puts `ECX` and `EDX` in `<killedbycall>`, so a value
the caller loaded into `EDX` before that call becomes an INDIRECT creation and
every later read of it prints as a local the function never assigns.

The call guard consults the callee's own
instructions instead. The evidence is the bounded body walk chapter 04 already
takes for the call-output seam (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_rustabi.rs
(probe_callee_return_writes)`): from the callee's entry it follows fall-through
and resolved machine branch targets, ends a path at a `RETURN` or an
unconditional direct call with the same known no-return contract used by flow
construction, and declares itself *incomplete* — proving nothing — at a
returning or unknown nested call, an unresolved `BRANCHIND`, a user op (`CALLOTHER`),
an undecodable instruction, or its instruction budget. A complete
walk that records no write to the range downgrades *killed by call* to
*unaffected* for that one call, so no INDIRECT is planted and the caller's value
flows across (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepreserves.rs
(callee_preserves_range)`). The output-active arm is skipped for the same range:
a register the callee provably never writes cannot be carrying its return value
either, so registering an output trial for it would put the clobber straight
back. Where the walk ends early, at a call through a pointer for one, a `keeps`
directive can state the registers instead (`kuna_calleepreserves.rs
(is_stated)`); every byte of the range has to be in one of them, and no other
condition is asked (`tests/stages/kuna-keeps.xml`).
For an indirect call, `keeps @0x1003 rdx` supplies the same evidence at the
instruction address instead of a callee entry. It does not resolve the pointer
or apply at any other call that reads it.

Absence of a recorded write is not on its own enough to act on, and the second
half of the test is what keeps the rule off a body that is not really a body. A
summary with no writes at all is the maximal claim — *every* register survives
this call — drawn from the weakest possible reading, and a one-byte `ret` is
what a stub, a placeholder and a misidentified entry all decode to. So the
callee must also have written a register the model itself marks `<unaffected>`
(or the default model does, where `calleereginputs` gave the call one that takes
EBX, ESI or EDI as an argument),
excluding the stack pointer, which every `RET` writes, and the program counter a
return instruction writes and then transfers through, which `ARM.cspec` lists as
`<unaffected>` and every `bx lr` writes
(`kuna_calleepreserves.rs (body_departs_from_convention)`). That is the
signature of the hand-rolled helper the rule exists for — the get-PC thunk's
`EBX` is callee-saved, so the convention is already not a description of it —
and it is a positive finding rather than an absence. This register-preservation
arm answers only processor-space ranges, because a callee's memory writes are `STORE`s through an
address the walk cannot follow; only *killed by call* is downgraded, never
promoted; and a prototype carrying its own effect-record override has had a
deliberate statement made about it and is left alone. A call built past a PLT stub at the
definition the stub is bound to (`kuna_pltlocal.rs`, chapter 04) takes no proof either:
the compiler that emitted `bl name@plt` could not rely on what one definition
leaves alone, since the lazy resolver runs first and another may win.

The call guard also reuses the same cached body summary to preserve caller stack
unaliased slots across a direct helper that performs no memory writes
(`p3_dataflow/kuna_leafmemory.rs (preserves)`). This arm requires a complete walk
of at least two instructions, no STORE into any space, direct writes confined to
the register space, and a write beyond the stack pointer and return target.
Non-return memory reads disqualify the helper; only a direct ESP/RSP return-
address fetch into the returned program counter is exempted. Any stack-pointer
write outside a return instruction invalidates that return-fetch exemption. Both endpoints
of the caller range must pass the alias checker, independently of stack-view
options. Exposed objects and read-only observers retain call guards. It
requires a known call stack offset and a pointer-width return address at stack
offset zero; only caller ranges wholly above that return slot qualify. Explicit
effect overrides, unresolved calls, memory-writing helpers and return-only
stubs retain their existing effects. The rule follows `calleepreserves`, adds no
callee scan, and preserves the call instruction's own return-address store.
A saved frame pointer therefore survives a register-only helper, allowing later
frame-relative reads to remain associated with earlier conditional stores.

**A well-behaved helper is invisible to that test.** Requiring a write the
model marks `<unaffected>` is a positive finding, but only for a callee that
breaks its convention. MSVC's out-of-line stack probe does not: it writes `RSP`,
`R10` and `R11`, and `x86-64-win.cspec` names none of them in either
`<unaffected>` or `<killedbycall>`. They are scratch, and clobbering scratch is
what the convention permits. So every large-frame prologue — `mov eax,SIZE; call
__chkstk; sub rsp,rax`, which MSVC emits for every frame over a page — lost the
size the caller loaded even though the probe *reads* `RAX` and never writes it,
and `sub rsp,rax` became `v1 = -v2` off an unassigned local with every frame
slot then indexed by it. That is the whole frame destroyed by one INDIRECT
creation, not one expression.

The scratch-body clause adds a second, independent way for a summary to count
as a body, and requires both of its marks
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleescratchbody.rs
(scratch_body_is_a_body)`). The body must have **touched memory**: either
written it — a register-preserving helper's own save slot is why it can use a
register at all, and `__chkstk` spills `R10`/`R11` into its frame before it
touches them and reloads them before it returns — or read it somewhere other
than its own stack: a `LOAD` whose address is not the stack pointer plus a
constant, or a direct memory operand (x86's `mov eax,[rip+X]` lifts to a `ram`
varnode, not a `LOAD`; `CalleeReturnWrites::reads_offstack_memory`). Reading
its own stack arguments does not count: every i386 leaf does
(`mov eax,[esp+4]`), and an `EDX` such a leaf leaves alone reaches its
caller's return, where a byte written to `dl` after the call would make the
untouched upper bytes look like a returned high word. A leaf that loads
through its argument or a global and returns the result (`mov rax,rsi; add
rax,[rdi]; ret`, `mov eax,[rip+X]; add eax,edi; ret`) stores nothing, yet gcc's
interprocedural register allocation relies on it leaving every other register
alone: at `-O2` it sets `EDX` once and passes it to two successive calls of
such a leaf, although `x86-64-gcc.cspec` lists `RDX` as killed. Without the
read arm the second call read an `EDX` with no definition. `ret`, `endbr64;
ret`, a placeholder and an entry decoded at the wrong address neither store nor
read memory. The read arm admits the body only for a register the call's
convention passes an argument in (`ParamListStandard::possible_param` of the
call's model): `RAX` and i386 cdecl's `EAX`/`ECX`/`EDX` carry no argument, and a
value one of them kept across a leaf only reaches the caller's return.
persistcalls's `void snipsys` ends `syscall; jmp f1`, where `f1` only increments
globals, and read the syscall's `RAX` as its return value (`unsigned long
snipsys`); i386 stdcall wrappers that load `EDX` and then call a leaf that
dereferences its stack argument returned `CONCAT44(edx, eax)` as an
`unsigned long long`. A leaf that touches no memory at all — `lea eax,[rdi+rsi]; ret` —
is still refused: its decode is indistinguishable from a constant-returning
stub. And it must have
written a register other than the stack pointer, which every `RET` writes, so
the vacuous summary is still refused. Nothing the paragraphs above establish
moves: the walk must still be complete, the range must still be a register the
walk proves untouched, an explicit effect override still wins, and only *killed
by call* is ever downgraded.

**The return register is a different question.** That positive finding — a write
to a register the model marks `<unaffected>` — is the signature of a hand-rolled
helper, and a helper that clobbers only what its convention already allows never
produces it. MSVC's frame-cookie checker is the case: `x86-64-win.cspec` lists
`RAX` in `<killedbycall>`, `__security_check_cookie` writes `RCX` and the flags
and returns, and a `/GS` epilogue therefore prints `return
__security_check_cookie(v12);` — a return value the machine never computes,
although the caller set `EAX` to zero *before* the call precisely because the
checker leaves it alone. Declaring the callee void does not help; it turns the
invented call result into an uninitialised local.

For the call's return storage the evidence available is sharper than for a
scratch register, and the return-storage arm asks for that instead: a callee
that returns a value in `RAX` must *write* `RAX`, so a complete walk that records
no write to the return storage proves the call has no return value at all
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeretpreserves.rs
(callee_preserves_return_storage)`). For an exact range the effect is downgraded
to *unaffected*, the output-active arm is skipped, and the caller's own
definition flows across the call. A call built past a PLT stub (`kuna_pltlocal.rs`) takes no such proof,
for the reason given above for `calleepreserves`.

Three conditions bound it. The range must characterize as the call's *output*.
For a locked `void` declaration, which intentionally has no concrete output
entry, `kuna_calleeretpreserves.rs (characterize_preserved_output)` consults the
prototype model's ABI output list solely to identify eligible return storage;
a locked non-void output remains authoritative, and scratch XMM registers never
become eligible through this fallback. Eligibility is exact even when heritage
tracks a wider register: Win64's 8-byte `XMM0_Qa` output inside a 16-byte `XMM0`
range is extracted from the reaching pre-call value, while killed INDIRECT
creations supply the flanking bytes before a post-call PIECE rejoins the range.
The upper `XMM0_Qb` scratch lane is therefore not preserved by a whole-range
`unaffected` downgrade. Every other killed range stays where the paragraph above
left it. A body that writes part of the return storage returns a value there,
and it answers only for a return register it never writes, one register at a
time: gcc's `-fipa-ra` keeps a caller's pointer in MIPS `$v1` across a callee
it knows writes only `$v0` (`move v1,a0; jal hk; ...; lw a0,0(v1)`), and
killing `$v1` at that call made the read the high word of a 64-bit result and
lost the parameter it came from (GH-878). That answer needs a recorded write to
the call's return storage, not a possible `STORE` into its space, and it is
given only for a register the model never passes an argument in
(`kuna_rustabi.rs (passes_arguments_in)`): MIPS `$v1`, or x86-64's `RAX` across
a callee that returns only in `XMM0`, but not ARM's `r1` or
x86-64's `RDX`, where a value kept across one call reaches the
next as a value the caller wrote, which the caller-side argument recovery reads
as one more argument than that callee takes. A locked non-void declaration, such
as DWARF's `int hk(int)`, names only `$v0` as the call's output; `$v1`, a register
the model returns values in that the declaration leaves out, gets the same
per-register answer (`kuna_calleeretpreserves.rs (undeclared_model_output)`) and
never the void helper's. A body that writes no return
storage at all is the void helper above,
and the body must be a body — more than one decoded instruction, and a write to a
register the convention itself names, either an argument register or one its
`<unaffected>`/`<killedbycall>` lists mention (`kuna_calleeretpreserves.rs
(body_is_a_body)`). `ret` and `endbr64; ret` are what a stub, a placeholder and
an entry decoded at the wrong address all decode to, and they write nothing but
the stack pointer and the program counter; reading one as a promise about `RAX`
deletes the call results the rest of a function is built on.

**A void helper that writes only memory, or calls others.** gcc at `-O2`
allocates registers across calls to local functions whose clobbers it knows
(`-fipa-ra`), so a caller keeps a live sum in `EAX` across a call to
`void work(int v) { sink += v; }`, which is `endbr64; add [rip+sink],edi;
ret`. That body writes memory and the flags and no register the convention
names, so the body-is-a-body test declined, `RAX` stayed killed, and the read
after the call printed as `work`'s result: `v1 = work(1) * 2;` where the
program computes `(v1 + 1) * 2`. A write to memory is work no stub does --
`ret`, `endbr64; ret` and a placeholder write none -- so it is body evidence
too: a `STORE`, or a direct memory operand, which x86 lifts to a `ram`
varnode and not to a `STORE`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callkeep.rs (wrote_memory)`).

A callee that itself makes a call had no complete walk at all, since the walk
stops at a returning call. When its walk stopped there or at its bounds, and nowhere else, the
callee's call tree answers instead, read as one walk over the union of its
bodies (`kuna_callkeep.rs (read_tree)`): each body is read past its returning
direct calls, and their targets join the tree, at most four calls deep and
sixteen bodies in all. The tree proves nothing when any body in it is
incomplete for any other reason (an indirect call or jump, so a PLT stub or an
import, a user op, an undecodable byte, the per-body instruction budget), or
when any body did no work of its own: two instructions, and a `STORE` or a
write to something other than the stack pointer and the register its return
transfers through. A stub inside a hand-built image stands for a callee whose
writes are unknown. A call back into a body already in the tree, direct or
mutual recursion, adds no instruction to the union, so that body is read once:
every execution from the callee's entry to its return runs only instructions
of the union, however deep the recursion. gcc reads a self-recursive call the
same way and keeps a caller's `EAX` across such a callee. Only the void-helper
arm reads the tree: the union must write none of the call's return storage,
and the union is what the body-is-a-body test then reads. On the gcc x86-64
model that storage is `RAX`, `RDX` (the high half of a pair) and the low
halves of `XMM0` and `XMM1`, so a pointer kept in `RDX` across the same
callee survives with the sum in `EAX`.

The value-returning arm's refusal of an argument register is lifted where the
reader it guards against is shown
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_argkeep.rs (keeps_for_reader)`):
a killed argument register (x86-64 gcc's `RDX`) is kept across a call when a
path carries it, unwritten, from that call to a later direct call whose callee
reads it, and the callee of the call never writes it, read whole as a leaf or
as its call tree. `mov edx,9; call tally; call take3` then hands `take3` the
`9`, where the killed register printed as a value nothing defines. Chapter 04
describes the evidence.

A value such a callee preserves can reach the caller's own return as well.
readline's `xor eax,eax; call _rl_reset_argument; ret` now returns 0, as its
source does. That `call; ret` is the tell: a compiler turns a call into a tail
call only where the caller returns the callee's result or nothing (gcc's
sibcall rule), so `r = g(); f(); return r;` is never `jmp f`, and keeping `r`
in `EAX` across `f` is exactly why gcc did not jump. At a tail call -- a jump
the flow turned into a call followed by the return it planted at the jump's
own address (`kuna_callkeep.rs (is_tail_call)`) -- the return storage holds the
callee's result, and a callee that writes none of it returns nothing, so no
value is kept across it: `persistcalls_sem_x86_64`'s void `snipsys`, which ends
`syscall; jmp f1` where `f1` only increments globals, does not return its
syscall's result. The exact-cookie arm is separate evidence and does not ask.

Every ARM return and every MIPS `jr ra` runs the `setISAMode` user op, the
marker of the instruction-set bit of the PC write the same instruction then
transfers through (`bx lr`, `pop {...,pc}`, `jr ra`), and the walk used to stop
at it like any other user op, so it completed no ARM or MIPS body at all. It now
reads through that user op, which has no output and writes nothing
(`kuna_rustabi.rs (ProbeEmit)`); the compiler specs replace it with a no-op for
the decompiler itself. A walk that only completed that way answers for no
register the call's model passes arguments in
(`kuna_rustabi.rs (CalleeReturnWrites::proves_untouched_for)`), in every rule
that reads it. On ARM those are the scratch registers `r0`-`r3`, and keeping
them across every leaf that leaves them alone put an extra argument at 101
calls over gcc-built ARM firmware (decbench chibios, crazyflie, nuttx,
betaflight, u-boot), each beyond what the callee's own recovered prototype
takes (`strlen(s,a1)` after a `strlcpy` that never writes `r1`). A register no
argument travels in is still answered: ARM's `r12` survives a leaf that never
writes it. Walks that needed no mode switch keep their answer for every
register, as before.

The walk itself gained one fact to reach this callee at all. The checker's
failure path leaves by a direct `JMP` into a `__fastfail` stub, and x86 SLEIGH
lifts `INT imm8` to `intloc = swi(imm8); call [intloc]` (`ia.sinc:3671`), whose
`CALLIND` would make the walk incomplete and prove nothing. Under the gate
`fastfailnoreturn` already applies — a Windows compiler-spec id — a Windows
`int 0x29` ends the path instead
(`kuna_rustabi.rs (ProbeEmit::note_fastfail_swi)`), which is the same statement
the flow builder makes about the same two ops.

`msvcstackguard` has a narrower algebraic answer for the late P7 cookie shape.
In its destructive arm the first exact direct, unread-output,
one-cookie-cancel match records that instruction address and requests a restart.
Independently, the preservation arm collects every exact locked-`void` match,
records the full set, and requests one restart; marking the whole set at once
keeps duplicated epilogues from exhausting the outer eight-reflow limit. On
replay `Heritage::guard_calls` downgrades only an actual `KILLEDBYCALL` effect on
ABI output storage at a seeded site. An explicit prototype effect and every ABI
return-storage write recovered from the callee body veto the downgrade, even
when an ordinary nested call leaves that summary incomplete. The write probe
retains positive register writes and STORE spaces recovered before that
unresolved edge. A STORE into a processor space used by an ABI output entry is
a possible write to every output in that space and vetoes the downgrade even
when no direct written range was recovered; incompleteness disables only
conclusions from an absent write.
With
`msvcstackguard on`, replay is followed by deletion as before; preservation
alone leaves every call and all cookie algebra in the output. This caller-side
proof is deliberately narrower than relaxing the body walk. All unseeded calls
and all non-output scratch registers remain unchanged. The production stage
control makes the checker write XMM0 before its nested call, and separately
consumes the upper half of a 16-byte XMM0 range after an exact cookie call, so
both the positive-write veto and the killed scratch flank are observable. A
focused predicate control supplies the other retained production-summary
shape: incomplete, no direct ranges, and an output-processor-space STORE.

Heritage can also refine the logical 8-byte floating output itself into two
adjacent 4-byte cells. The low cell characterizes as `ContainsJustified`, while
the high cell characterizes as `ContainsUnjustified` even though both bytes are
inside the same ABI `float8` output. At an exact seeded cookie site only, the
second cell may use the same caller-side proof when the *caller* has a locked
output whose storage contains that cell. This is not added to the generic body
proof: an inferred caller output cannot gain the cell, the XMM bytes above the
locked output still characterize as scratch and remain killed, and every
direct-write, output-space STORE, and explicit-effect veto above still wins.
Thus a declared `double score(...)` keeps both halves of its division across
the checker without treating an entire XMM register as preserved.

**Partial-range call overlap.** A heritaged range can be strictly *larger* than
the ABI storage it contains — the characterization is `ContainedBy` rather than
`ContainsJustified`, so none of the whole-range arms above apply. This is
routine on x86-64: SLEIGH models `PXOR`, `POR`, `PAND`, `MOVDQA`, `MOVDQU`,
`MOVQ`-to-xmm and `ORPD` as a single 128-bit write to the whole XMM register, so
the range is never partitioned by refinement (whose gate is `size > 4 && maxw <
size`) and the 8-byte parameter and return entries inside it are invisible.
Under `option calloverlap` two dedicated guards recover them. Its default
`auto` mode applies both guards to a named eight-byte register containing the
named low four-byte general ABI slot, only when the default data space is
truncated to four-byte addresses. For e500, this retains scalar arguments
produced by arithmetic as well as moves, and makes the call define its scalar
result. Argument trials still pass through normal use scoring. The output
guard kills the surrounding bytes independently; it does not preserve unknown
upper bits across a call or narrow other uses of the physical register.
Floating-point slots, ambiguous contained entries, unnamed ranges, other
address widths and memory ranges are excluded, with one exception on each
side. On the input side, a range that holds exactly one model input slot, a float slot at its low end, gets that
slot's trial where the direct callee stated nothing and its body reads the slot
(`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs
(guard_call_read_float_input)`, chapter 04 *Callee-read float argument*). The
trial is as wide as the callee reads, never less than the slot's minimum: an
`xmm0` the caller wrote whole with `pxor` and then `cvtsi2ss` passes the four
bytes a `movss %xmm0,g` callee reads, which simplify to the converted float.
The output side has the mirror exception
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_calloverlap.rs
(auto_float_output)`): a call whose output is not locked gets the output guard
when the only model return slot inside the range is the model's first float
return slot and sits at the range's low end, and the callee is one of three
kinds: nothing in the run states or has recovered a returned value for it, it
is an ELF import, or the run states or has recovered it returning a float in
that slot (`stated_float_output`). gcc -O2 findutils `pred_newer`
moves the `double` result of an unprototyped `difftime` with `movapd
%xmm0,%xmm1`, a 16-byte read, and before this rule printed the sum of a
variable nothing assigns after a bare `difftime();`. The guard proposes the
return slot only; the output trial becomes the call's result where a read after
the call reaches it, and dead-code elimination removes it everywhere else, so a
call whose `xmm0` the caller overwrites first gains no result. A range holding
several return slots, a later float slot (x86-64 `XMM1_Qa`, the second half of
a two-double return) and general slots keep the legacy behavior. So does a
callee the run states or has recovered returning anything else: the slot then
holds what the caller left there, not the callee's value. gcc's `-fipa-ra`
keeps a `double` argument in `xmm0` across a call to `int setg(int x)`, which
never touches it, and `double keep_global(double x, int *p) { int k =
setg(*p); *p = k; return x * x; }` printed `return v3 * v3;` with `v3` the slot
after the call once every stated callee took the guard. A `_Float128` callee
returns sixteen bytes in `xmm0`, so a caller that hands its own argument on
(`__float128 wrap(__float128 x) { __float128 r = fin(x); ... }`) printed
`wrap(void)` and `fin()`, and libopenal's `sub_302a0` gained an `xmm0`
parameter that it stored where `sub_58140`'s sixteen-byte result belongs. A callee recovered `void` takes
the guard; the read it files is the evidence `voidret` redoes the callee with.
Its callers are then decompiled again against the recovered return, which they
state. A `floatbits` helper whose float is only the bits of its float-register
input (chapter 05) does not take it as a float callee: its readers keep those
bits as integers (`fbits(fb_negf(a))`), and the read the guard connected would
make `voidret` withdraw the float the helper's own body proves, printing `int
fb_negf(int a0)` for a function the convention calls with a float. Nor does a
callee whose decoded body proves it never writes the slot (chapter 04
`calleepreserves`, the same evidence that keeps a killed register): the
caller's own value is still there after the call. `keep_void`, whose callee
returns nothing and leaves `xmm0` alone, no longer prints `v1 =
(double)flip(a0);`. A callee stated or recovered returning a float there was
left out for fear that a caller dropping the output trial would carry the
pre-call `xmm0` across the call; the carry was the revisit gap above, now
closed for every call, and leaving such callees out only left their callers
reading a variable nothing assigns: SLib `ScrollBar::vfunc_54` printed
`sub_14006d0b0(a1); v14 = v15;` with `v15` never assigned once
`sub_14006d0b0` stated its `float` return, and a caller whose AVX code
heritages all of `zmm0` lost every stated float result the same way. They now
read the result (`v14 = sub_14006d0b0(a1);`).
A read the guard connects for such a callee, or for an ELF import whose PLT
stub `decompile-all` already recovered or states a return for
(`import_float_output`), is noted on the caller
(`Funcdata::kuna_note_known_float_read`), and `voidret` never files it as a
reader that refuses the callee's float (chapter 04). The callee returned that
float before the read connected: lua 5.3's `str_pack` stores
`luaL_checknumber`'s `double` into a union and copies its bytes out, and its
refusal withdrew the `double` and printed `(double)luaL_checknumber(L,1)` in
every caller. An import's stub is one jump through the GOT, so its prototype
says nothing about the import's result: SQLite's `ieee754func_to_blob` keeps
the double's bits as an integer (`movq %xmm0,%rax; bswap %rax`), and its
refusal would withdraw the stub's `double` and leave every caller of
`sqlite3_value_double` reading a `void` function. Such a caller prints the bits
through a union, `((union { double from; unsigned long long to; }){ .from =
sqlite3_value_double(*a2) }).to`, as a caller that reads the slot alone does.
A call to a callee the run recovered or states returning a float narrower
than the slot, at the slot's base, takes the guard at that width
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_calloverlap.rs
(float_lane_output)`): an x86-64 `float` is the low lane of `XMM0_Qa`
(chapter 04 *A float returned in the low lane of `xmm0`*), so the call's
result is those four bytes and the twelve above them are undefined. A tail
call always takes it, and a caller that clears or moves `xmm0` whole
elsewhere returns the float its tail call returns: libm's `exp10f` prints
`return sub_70b30(0);` for its tail call to the `__math_oflowf` helper, not
`sub_70b30(0); return v3;` with `v3` never assigned. A call with code after it
takes it wherever the rule above gives the call the slot. There a caller that
keeps `xmm0` whole after the call (a 16-byte spill, a `movq` of the low half)
read eight bytes the callee never wrote, and that read was evidence for an
8-byte return: glibc's `logf` and `cosf` ifunc trampolines (`jmp *slot`) were
recovered returning `double` or nothing, and their callers converted the
`double` to `float` (`v25 = (float)ifunc_4d250();`). A later heritage pass
over the 8-byte slot alone (a later call's argument read of `XMM0_Qa`)
revisits the 4-byte result as an older marker, and the call keeps it (the
revisit rule above): the result is not rewritten into the slot's value from
before the call, it stays the four bytes, and the four above it are a value of
their own. Where the reading argument is the 8-byte slot a call's recovery
filled by position below a later float argument, it shows the undefined bytes
above the result (`cc(SUB168(*(unsigned __int128 *)v8,0),v1 + dat_200c)`, the
bytes from `v18`, never assigned); the argument is not the one the binary
passes, which reloads `x` into `xmm0` with a `movss` that dead code removed
before the argument read was added.
`off` disables the partial-range guards; `in` and `full` retain their broader
opt-in behavior.

Trial scoring for this shape has one companion rule, `kuna_exclusivecallret.rs`
(chapter 04, `ActionActiveParam`), which lets a call and a return on mutually
exclusive arms keep each other's narrow scalar trial.

A physical register range
completely covered by two or more general ABI input slots receives separate
call trials before dead-code elimination, at every `calloverlap` level
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_multiregargs.rs
(input_partition)`). A wide return can coalesce these slots even after the
caller overwrites each component. The trials keep those current component
values live; ordinary trial scoring still decides whether they are used.

The same partition keeps an unlocked function's entry inputs in independently
recoverable ABI slots when their whole range cannot be a single input
parameter. The whole entry value is a PIECE of those slot inputs, so a later
wide read cannot hide the function's real arguments. Declared inputs and legal
wide ABI parameters retain their representation. Existing unprotected illegal
wide inputs are replaced in place by slot concatenations; complete holes in
partially input ranges are filled directly with those slots. Partially locked
parameters and protected input storage decline the rewrite. Existing write-masked
wide tiles also retain their representation. In-place conversion is a backstop
for input creation outside renaming or before a model was resolved. Non-general entries,
overlapping or joined entries, gaps, partial coverage, protected input
storage, and memory or stack ranges decline this partition. Complete
partitions are bounded to eight slots and 64 bytes.

The slot trials of one call all truncate the same PIECE of the range, so
upstream `onlyOpUse` would see a value written into one slot reach the call
again through a sibling slot and reject the trial as a double use. That drops
a single argument the caller just wrote whenever the other half of the range
still holds a stale or clobbered pair half, as in `ldd [p],%o0; call f;
mov 3,%o0; call g`. The walk skips a SUBPIECE whose kept
bytes lie wholly outside the PIECE input it reached the PIECE through
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_multiregargs.rs
(subpiece_drops_reached_piece)`); that SUBPIECE cannot carry the value.

On the input side (`heritage.rs (Heritage::guard_call_overlapping_input)`), the
biggest input entry contained in the range is located, its address translated
from the callee's to the caller's perspective, and a SUBPIECE inserted before
the CALL that truncates a fresh whole-range varnode down to that entry; the
truncated varnode is registered as an input trial and appended to the CALL.
Chapter 04's trial machinery then judges it exactly as it judges a whole-register
trial — the guard *proposes* storage, it does not assert an argument.

On the output side (`heritage.rs (Heritage::try_output_overlap_guard)` and
`Heritage::guard_output_overlap`), the biggest contained return entry becomes an
INDIRECT *creation* at the call, and the bytes of the range on either side of it
become further INDIRECT creations that are PIECEd back around it, so the range
as a whole still has a definition at the call while the return entry alone
carries the output trial. When that succeeds the range's effect is downgraded to
*unaffected* so no second guard fires over the same bytes. Note this is not the
same construction as the locked-stack-output case above: the register form makes
every piece an indirect creation, where the stack form pulls the flanking pieces
off a value that already existed before the call.

The level selects how much of that runs: at `off` both branches are inert and a
partial-range slice of an argument or return register at a call gets no guard,
which is what kuna shipped before the option — the observable symptom is a call
rendered with missing arguments and a return value read from a stale pre-call
definition. At `in` only the input guard runs, which recovers the argument but
leaves the return value stale; at `full` both run, which is upstream Ghidra's
behavior.

An explicit ABI slot-to-register extension supplies stronger evidence than this
overlap heuristic. When a return slot declares that extension and heritage reads
its whole physical register, `p4_calls/kuna_registerslots.rs (guard_output)`
creates the logical slot trial and extends it to the register. This applies
without enabling `calloverlap full`, retains four-byte O32 return slots, and
leaves a call's preserved ranges alone. Likewise, when heritage reaches a call
with the whole physical register of an argument slot that declares the
extension, `p4_calls/kuna_registerslots.rs (input_slot)` passes the slot, a
truncation of the register, as the argument trial without enabling
`calloverlap in`. Competing entries that overlap the
physical register cannot supply this unconditional extension.

`heritage.rs
(Heritage::guard_returns)` symmetrically appends output-trial varnodes to every
live RETURN when the range overlaps the recovered return storage (truncating
via SUBPIECE when the range is bigger, `guard_returns_overlapping`), and — for
*persist* ranges (globals) — inserts an `addrforce` COPY of the range before
each RETURN (`return_copy`), which is precisely what keeps a global store's
def-chain alive through dead-code elimination so `glob = ...` survives to the
output.

**Loops the function never leaves** (always on). A
function that ends in a cycle of basic blocks with no edge out of it (`b .`,
`for (;;) __WFI();`, a firmware super-loop) has no RETURN, so upstream gives a
global it stores before or inside that cycle no reader, and dead-code
elimination deletes the store; a Cortex-M `NVIC_SystemReset` prints as its two
barriers and an empty `while (true) {}` without the AIRCR write between them.
Memory written there stays observable to interrupt handlers, DMA and other
cores while the loop runs, and upstream already reads globals at halt RETURNs
(no-return calls). Once per heritage pass, the first time a range needs it,
`kuna_haltloopguard.rs (exitless_loops)` finds each strongly connected
component of the block graph reachable from the start block that holds a cycle
and has no out edge, and takes the block through which the depth-first walk
entered it. For each new persistent range that the function stores to (a write
whose definition is neither a marker nor a return copy),
`kuna_haltloopguard.rs (guard)` records that block, and renaming records the
range's current definition at the block's entry, after its MULTIEQUALs. A read
of the range inside the loop does not exempt it: the read may only feed the
loop's own stores (`for (;;) *odr ^= 0x2000;` is a cycle nothing else reads), or
fold into a constant once the store before the loop reaches it. Once renaming
has filled every MULTIEQUAL, `kuna_haltloopguard.rs (mark)` follows each
recorded definition through the MULTIEQUALs it reaches and makes every other
definition behind it `addrforce`, as the RETURN guard's COPY output is: the
store before the loop, the INDIRECT of a call before it with the store in front
of that call, and the loop's own stores. Marking the INDIRECT alone is not enough:
copy propagation gives it the stored value itself, and the store has no reader
left. A store that copies another global stays unmarked there: no marker takes
another global, so it is not lost, and marked it would take the value past the
register that holds it, which moves the read out of its branch. A MULTIEQUAL is not marked itself: once dead code is gone its block may
do nothing, and removing that block drops it with the mark (an irreducible loop
of two such blocks lost every store that way), and an `addrforce` join merged a
register and two globals into one variable. `ActionDeadCode` then keeps the
marked writes and everything they read. No operation is added, so nothing new
prints and no block changes. When a later constant branch removes the last
exit, the loop loses the RETURN that kept those stores live. After pruning,
`kuna_haltloopguard.rs (after_pruning)` checks the affected cycles and marks
the global values reaching their heads through joins and dominating writes.
When the only reader is a call's INDIRECT beyond a loop header, it must
keep reading the global rather than the register it was copied from.
Otherwise early removal can discard the store before pruning removes
the call. A loop that still has an exit keeps the usual RETURN guards.

**LOAD/STORE guards.** Ranges in the stack space can be aliased by indexed
LOADs/STOREs (`stack[i]`). Once per space per function
(`heritage.rs (Heritage::discover_indexed_stack_pointers)`), the engine walks
the stack-pointer input's descendant tree — accumulating constant `INT_ADD`
offsets, passing through COPY/INDIRECT/SEGMENTOP, and flagging any traversal of
a *non-constant* add or a MULTIEQUAL — and records a guard
(`heritage.rs (LoadGuard)`) for every LOAD/STORE reached on a flagged path,
marking the op `spacebase_ptr`. **OR-masked pointers** (always on, kuna): an
`INT_OR` of the path with a constant below `0x1000` (the window an unrefined
guard covers) is flagged the same way. GCC reads a spilled `int`'s low byte
through `(fp+0x7fb)|3` on SPARC64; which byte depends on the pointer's
runtime low bits, so it is an indexed access at the pointer's offset.
Upstream stops at the OR: the LOAD gets no guard, the spill
looks dead and is deleted, and the result reads a slot nothing wrote.
**Spilled stack pointers** (always on, kuna): a path value written to a slot
of the space that has no reader yet continues from every unlinked read of that
slot (same offset and size), with the offset and traversal flag it had when it
was written. gcc -O0 keeps `p = &a[0]` in a local and reloads it for each
`p[i]`, and reads a `va_arg` through the `reg_save_area` pointer `va_start`
stores in the `va_list`; Tigress pushes `&locals[k]` on its virtual stack and
pops it for every access. On the space's first pass those reads are not yet linked to the write,
so upstream stops at the spill and the LOAD through the reloaded pointer gets no
guard. A slot written directly and read only through that pointer then has no
reader, so the store is deleted, and so is any branch that guarded only such
stores: the `if (a > 5) st[1] |= 0x78;` before an indexed loop over `st`, or
the prologue's register saves a `va_arg` loop reads.
A LOAD reached through a spill gets a guard marked `LoadGuard::through_spill`;
a STORE does not, because the rerun after renaming finds it through the linked
slot, as upstream does. In the pass that found it, a spill guard the value-set
analysis left unbounded forces writes only below the lowest slot above its
base that a stack pointer was spilled to
(`heritage.rs (Heritage::spill_guard_maximum)`). That slot is another local, and
forcing it would keep the spilled pointers alive as variables (the
intermediate pointers of the `dupptr` datatest). In a devirtualized body only a
slot written by a path that did not itself pass through a spill bounds the
window (`Heritage::direct_spills`, `BodyPolicy::direct_spills`, chapter [10](10-deobfuscation.md)): its
interpreter's operand-stack slots hold pointers and values in turn, the walk
takes every read of such a slot for the pointer, and so every slot the
program's values are copied into would count as a spill. Later passes force the guard's
whole window (`heritage.rs (Heritage::end_spill_guards)`), as for the guard
upstream's rerun records.

The walk runs before the stack is in SSA form, so it cannot tell which write a
read of a spill slot sees and walks every read of the slot with one pointer
state. A slot may be written in more than one: an interpreter's operand-stack
slot holds the address of a variable at one instruction and that address plus
an index at another, and a compiler reuses a spill slot the same way. Walked
with the state of whichever write the walk met first, the reads behind an
indexed pointer could pass for reads of a plain one, their LOADs got no guard
before the pass placed its guards, and the rerun after renaming found them too
late for the ranges already renamed: a direct write that only such a LOAD reads
was removed as dead. The states written to a slot are therefore joined, to the
lowest offset and the union of the traversal flags
(`kuna_spillstate.rs (SpillStates)`), and the walk is repeated, its guards and
spill records taken back, while a slot was walked with less than its join. A
slot written in one state is walked once, as before. Of 999 Tigress
`Virtualize` samples this accounts for 63 of the 83 whose printed C computed
something else, 57 of them with `--VirtualizeDispatch=direct`.

A phi joins its paths in the same way (`Meeting::Phi`). The walk goes through a phi
once, so after `if (a) p++; if (b) p++; p[i & 7] = c;` the STORE had the base of the
path taken first, which may be `buf + 1`. Its window then began behind `buf[0]`, and a
later `buf[0]` printed the value from before the STORE. A path that comes back to the
phi through the phi itself is the step of a loop and is left out. The walk is repeated
at most eight times, which is enough for seven such choices in a row.

A guard is born covering the **entire space**
(`LoadGuard::set`: minimum 0, maximum the space's highest offset). A STORE
whose pointer is still a free varnode cannot be classified yet: it is
conservatively marked and queued (`heritage.rs (Heritage::protect_free_stores)`),
and after the pass completes the discovery re-runs and strips the spurious
INDIRECTs from any STORE that turned out not to need a guard
(`heritage.rs (Heritage::reprocess_free_stores)`).

After renaming completes each pass, the value-set analysis narrows every newly
discovered guard to a real `[min,max,step]` window
(`heritage.rs (Heritage::analyze_new_load_guards)`, always on): the guards'
pointer Varnodes become the
sinks of a `ValueSetSolver` system (the solver itself — constraint
generation, weak topological ordering, widening — is chapter
[05](05-types.md)'s machinery in
`decompiler/crates/kuna-decomp/src/p5_types/rangeutil.rs (ValueSetSolver)`),
one cheap `WidenerNone` solve seeds each guard
(`heritage.rs (LoadGuard::establish_range)`: minimum from the stable range
bound or the pointer base, step recorded only when the partial analysis shows
consistent iteration), and if any guard is still unresolved a full
`WidenerFull` solve finalizes it (`heritage.rs (LoadGuard::finalize_range)`:
a converged range of size in `(1, 0xffffff)` locks the guard —
`analysis_state == 2` — with `highind`-grade min/max/step; a range that wraps
past the stack parameters falls back to the whole space). A range-locked
store guard is what chapter [06](06-variables-and-merge.md)'s
`MapState::addGuard` loops turn into a real array index bound, and the
narrowed windows also shrink the merge tier's untied-call intersection test
to the addresses the op can actually touch. With the option off, guards keep
the maximally conservative whole-space window and are never range-locked —
the pre-port behavior. The guards' consumers are `option indexaliasguard`
below, the merge tier's untied-call intersection test (chapter 06), and
`RuleIndirectCollapse`'s store-guard branch.

**Index-alias guards.** The last arm of `heritage.rs (Heritage::guard)` runs
only where a pointer can reach the range being heritaged — upstream's
`Architecture::highPtrPossible`, which is every space but the internal *unique*
one save for the ranges a compiler spec names in `<nohighptr>` (only the PIC
families do, and kuna does not read that element). `option indexaliasguard`
selects how much of that arm runs.

At `load`, `heritage.rs (Heritage::guard_loads)` walks the guard
list built above and, for every still-live LOAD guard whose `[min,max]` window
covers the range's address, inserts an `addrforce` `CPUI_COPY` of the range
immediately before that LOAD and records the COPY as a load-copy sink. The
point is liveness, not value: a frame slot written by a direct store and read
only through a pointer derived from it has, before this, no reader at all in
the SSA, so `ActionDeadCode` deletes the store and the emitted C declares a
stack array, walks it with a pointer loop and never initialises it. The COPY
gives the slot a reader exactly where the pointer is dereferenced. It is
artificial and does not survive: once the pass finishes,
`heritage.rs (Heritage::handle_new_load_copies)` traces each sink to the
address-forcing boundary ops, marks those outputs `addrforce` when they fall
inside a guarded window, and propagates every load-guard COPY away again —
so what reaches the output is the mark the COPY earned, not the COPY.

The pass does not build those
COPYs while it places guards. A guard discovered in this pass still covers the
whole stack, because the value-set analysis that narrows it runs after
renaming, so upstream's pass builds a COPY and two Varnodes for every indexed
LOAD times every address-tied stack range, and propagates them all away again
(40,442 LOADs times about 212 ranges, 8.58 million COPYs, in one pass of a
194 KB function). `guard_loads` and `guard_global_loads` record each
LOAD-range pair instead (`kuna_loadguardreads.rs (Reads)`); renaming reads the
top of each pair's range stack at its LOAD, creating an input when nothing
reaches it, exactly as it would read the COPY's input
(`heritage.rs (Heritage::rename_load_guards)`). After renaming, each distinct
Varnode those reads reached gets one `addrforce` COPY in front of the first
LOAD that reached it (`heritage.rs (Heritage::place_load_guard_reads)`). The
later steps of the pass see it as a reader of that Varnode, as they see
upstream's COPYs: a store-guard INDIRECT they delete moves it to the
INDIRECT's input, and `handle_new_load_copies` walks back from it to the same
writes and propagates it away. Upstream's COPY for any other pair reads
either another guard COPY's output or a Varnode an earlier COPY already reads,
so its walk marks nothing new. A read that upstream links to a guard COPY's
output, because the COPY stands between the read and the value it reached,
still reads a COPY: the first time renaming meets such a read of a pair, it
builds that pair's COPY in front of its LOAD, reading the Varnode the guard
reached, and links the read to the COPY's output
(`heritage.rs (Heritage::load_guard_copy)`,
`kuna_loadguardreads.rs (Reads::behind)`). The steps between renaming and
propagation therefore see upstream's reader lists (a store-guard INDIRECT they
delete hands its readers to that COPY, as it does upstream), and propagating
those COPYs in the order upstream built them leaves every Varnode's readers in
upstream's order. Only the pairs a later read sees build their COPY, and each
reads the reached Varnode directly where upstream's chains the guard COPYs of
consecutive LOADs. The read
locations that branch-scope trimming (chapter 06, `kuna_guardedreadtrim.rs`)
records for the stack guard COPYs are recorded once per block and range
(`kuna_stackreadscope.rs (mark_guarded_read)`).

At `global`, the default, the LOAD guard runs and so does the global half of
upstream's STORE guard (`heritage.rs (Heritage::guard_global_stores)`): every
live STORE into the range's own space (`kuna_indexaliasguard.rs (stores_into)`)
gets an `indirect_store` `CPUI_INDIRECT` of the range in front of it, unless the
range is read-only or the STORE's address is the stack pointer plus a constant
(a push, a call's return address, a spill: frame memory, not a global). The
STOREs are gathered once per heritage pass and space. On Carmel, whose lift
writes some registers through a computed register address, a register that no
other function can see is not forced, so its write is dead without a reader.
Every other `INDIRECT`'s output is `addrforce`, as `guard_calls`
makes an address-tied range's, so it is not dead code when the global is stored
again right after the pointer store: `x = gi + 1; *p = k; gi = x;` keeps the
version it defines, and the read of `gi` from before the store conflicts with
it, which is what makes that read print as its own variable
(`v1 = gi; *a0 = a1; gi = v1 + 1;`, where `gi += 1;` after the store read `gi`
again). Without the guard a pointer STORE has no effect on a global in the
SSA, so three things go wrong whenever the pointer may point at the global. A
load of the global after the store reads the version from before it, and copy
propagation prints whatever was stored there: `gi = a; *p = k; return gi / 16;`
printed `a0` for the load, `gi = 5;` folded the load to `return 0;`, and a value
the function computed printed again. A value read before the store and used
after it prints as a read of the global after the store
(`int a = gi; *p = k; return a;` printed `*a0 = a1; return gi;`), and three
reads around two stores collapsed into one (`return gi * 0x6f;`). And a store to
the global whose value a later call's `INDIRECT` took drifted to that call,
behind the pointer store (`*a1 = a2; gi = a0; touch();`). With the `INDIRECT`,
the load reads a new version, the earlier value conflicts with it in chapter
06's Cover tests and keeps a variable of its own, and the store stays where the
binary makes it because `RulePropagateCopy` does not move a stored value into
one of these `INDIRECT`s
(`kuna_indexaliasguard.rs (keeps_store_guard_input)`): taking it would kill
the global's `COPY`, and `Merge` would rebuild the store in front of the effect
op or join the value with the global, whose type it would then take. Nor does
it move a stored value into a `MULTIEQUAL` or `INDIRECT` when a LOAD that may
read the global (one from its space; at a constant address, one that overlaps
it) follows the store before the next write of the global, a `MULTIEQUAL` on
the global not counting as a write
(`kuna_indexaliasguard.rs (keeps_store_before_load)`). With the `COPY` dead the
store would print where chapter 06's merge puts the value: where it is
computed, at the end of the loop body, or at the next call, so
`for (...) { gi += b; s += *p; }` would print the store after the load, and
`gi = a; x = *p; touch();` printed `v1 = *a1; gi = a0; touch();`. The same
holds for a `COPY` of the global into its own storage, which is what splitting
a return block that two paths share makes of the global's `MULTIEQUAL`: in
`if (c) { gi = v; return *p; } return 0;` at `-O0` the store's value moved to
that `COPY`, after the load, and printed `v1 = *a1; gi = a2; return v1;`. Each guard
is a varnode of the global's HighVariable that every later pass visits, and a
run of data decoded as code, with hundreds of stores and of addresses it reads,
reached a hundred thousand of them and tripled the time of a whole firmware
decompile, so a function stops guarding further ranges once it holds
`GLOBAL_STORE_BUDGET` (1024) of them. Heritage records each global range it
saw and whether it guarded it (`heritage.rs (Heritage::global_store_guarded)`),
and the refusals above and chapter 06's `keeps_apart` act only on a global
whose range it guarded.
At 2048 the guards still cost crazyflie's `cf2.elf` 6% of its whole-binary
time, at 1024 about 1%, and 23 of 15,942 functions over 20 binaries print
differently at the lower budget, 12 of them in that firmware. Chapter 06 adds the mirror image at this level: a value loaded through a
pointer stays ahead of a store to a global
(`kuna_indexaliasguard.rs (load_crosses_global_store)`, `kuna_loadorder.rs`).
The crossing check rejects operations outside the loaded value's current cover
before inspecting their HighVariable members for global storage. This uses the
same cover boundary policy as the final crossing decision, preserving which
stores qualify while avoiding repeated member scans for unrelated operations.
For a bitfield pull printed as its LOAD's read, these crossing checks use the
underlying LOAD's pointer and full byte footprint with the pull's value cover
(`bitfield/pull.rs (printed_load)`). Folding the LOAD into a field expression
therefore does not erase its dependency on an intervening global write.


At `global` heritage also gives a global the LOAD guard
(`heritage.rs (Heritage::guard_global_loads)`). Upstream builds load guards only for indexed stack
accesses, so a pointer LOAD reads no global at all in the SSA: in
`gi = gi + 1; s += *p; gi = gi - 1;` inside a loop, or `gi = b; if (c) { t = *p
+ 1; gi = t; }`, nothing reads the first store's COPY, `ActionDeadCode` deletes
it, and with `p` aimed at `gi` the printed C loads the value from before the
store. For a persistent, writable range, the guard puts an `addrforce` COPY of
the range in front of every live LOAD from the range's space that may read it
(`kuna_indexaliasguard.rs (loads_from)`): the LOAD's address is not a constant
outside the range, and it is not the stack pointer or an x86 segment base
(`FS_OFFSET`, `GS_OFFSET`, through which the stack canary is read) plus a
constant, through COPYs and constant offsets. These COPYs are load-copy sinks
like the stack ones: `handle_new_load_copies` marks the stores that reach them
`addrforce` within the guarded range and propagates the COPYs away, so each
store that a LOAD may read is kept where the binary makes it. A range is
guarded only when it has at least two writes other than `INDIRECT`s, since a
single write already reaches the return guard. A range written in smaller
pieces instead marks its original real writes `addrforce`
(`kuna_partialglobalload.rs (apply)`), preserving each write's
address and width. The synthetic full-width PIECEs created by width
normalization are not forced: doing so would add a write of the whole range
beside the original partial write. This keeps both halves in
`gs.a = b; gs.b = c; x = *p; gs = 0`, so a pointer aimed at `gs` reads the
new halves. This partial-range correction covers LOADs whose pointer derives
from a nonpersistent function data input through SSA operations, including
register and stack-passed pointer arguments. Architectural spacebase inputs
such as the stack pointer do not supply data-input provenance. Definite frame
addresses through copies, offsets, indexed addressing and frame-only phis
also stop the walk, so a local array's scalar index cannot establish pointer
provenance. A frame-address cycle requires a witnessed spacebase; a phi with
an incoming pointer arm remains eligible through that arm. Memory-fetched
and call-created pointers retain their existing behavior pending separate
alias provenance recovery. Input provenance requires a reachable input in a
bounded SSA graph walk; a cycle alone supplies no input provenance, and a
walk exceeding 1024 varnodes leaves the existing behavior. Partial guards
resolve pointer bounds after SSA
renaming and skip a LOAD proven disjoint from the global: unsigned intervals through
copies, extensions, byte concatenations, bounded carry bits and arithmetic
without wrap expose constant pointer prefixes. Unknown operations, cycles,
wrap and the bounded walk conservatively keep the stores. A word-addressed
space or a pointer width different from its space's address width also keeps
the stores, without attempting a byte-interval disjointness proof. This avoids
retaining zero-page pointer construction when that pointer can only read a
disjoint table. The same load selection and budget apply to partial ranges; one
heritage pass stops guarding further ranges at `GLOBAL_LOAD_BUDGET` (4096)
reads. Two rules respect the marks so that a kept
store prints once. `RulePropagateCopy` does not move a forced store's value
into a COPY of the global into its own storage, which is what a `MULTIEQUAL`
becomes when a shared return block is split
(`kuna_indexaliasguard.rs (keeps_forced_self_copy)`), and `RuleMultiCollapse`
does not match a forced store by functional equality when it collapses a
global's `MULTIEQUAL` (`kuna_indexaliasguard.rs (keeps_forced_join)`); either
would rewrite the join into another store of the same value. A kept store
stays where the binary makes it, so a LOAD whose value is live across a store
to a global prints as its own statement ahead of it (chapter
[06](06-variables-and-merge.md), `check_implied_cover`).

At `full`, `heritage.rs (Heritage::guard_stores)` runs instead: every STORE
whose space is the range's space, or is the range's container while the STORE
is marked `spacebase_ptr`, gets an `indirect_store` `CPUI_INDIRECT` of the
range in front of it, frame slots included, with no budget and with
`RulePropagateCopy` free to move a stored value into the `INDIRECT`. That is
what upstream always does; it is not kuna's default because on a frame slot the
INDIRECT chain survives into the emitted C as write-backs of values a slot
already holds. The global LOAD guard runs at `full` too.

A devirtualized body's stack ranges get this guard at every level, in place of
the indexed and spilled-pointer store windows below
(`decompiler/crates/kuna-decomp/src/deobf/kuna_body.rs (guards_every_store)`,
`BodyPolicy::guard_stack_stores`, chapter [10](10-deobfuscation.md)): its frame is rebuilt from the
emulated interpreter, which stores into it through stack addresses it reloads
from its own operand stack.

At `off` none of them runs, which is what kuna shipped before the option.

The stack store guard (always on) also enables STORE guards at
`indexaliasguard load` and `global` for constant-initialized stack slots. Before normalizing
partial reads, it checks for a constant write (through COPY, SUBPIECE or
integer extension) and the processor's stack space. For this family only byte
STOREs already recorded by indexed stack-pointer discovery qualify; globals and
unknown pointers retain the explicit `full` policy. The gate lives in
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_stackstoreguard.rs`.

On a word-addressed stack, pointer displacements, index steps and value-set
bounds count words. The guard and the local array layout compare them in bytes
with each stack slot. An indexed write to the second of two words can therefore
change the value returned by a later pop (`kuna-word-frame-guard.xml`).
On Carmel the same calculation keeps a local counter live across an indexed
write, so the loop can reach its final DATA copy (`kuna-carmel-indexed-frame.xml`).

Before heritage, `kuna_stackbytecopy.rs` expands a short frame byte-copy loop
whose control flow and scalar setup prove that it exits after two to four
iterations. The loop must consist of one basic block with one byte LOAD and
one byte STORE, a single outside predecessor, a self edge, and a conditional
exit. Calls, other special operations, writes to the stack-pointer register,
and accesses outside the stack's containing memory space reject the rewrite.
The proof evaluates only known scalar values and stack-relative pointer
arithmetic; memory reads remain unknown. It bounds the setup to 128 operations,
the loop to 64 operations, and the simulation to four iterations. A larger or
data-dependent trip count keeps the existing guard policy.

If every destination byte is already known to hold a constant from the setup,
the loop keeps the existing indexed-store guard path. The setup proof tracks
constant frame writes of up to eight bytes, removes facts overwritten by a
nonconstant frame write, and clears them at an unknown STORE. This leaves the
constant-initialized buffer family unchanged while recovering pushed words
and fresh scratch whose contents that guard cannot establish.

Expansion copies every operation in its original order, including each load
before its corresponding store. It introduces neither a bulk copy nor a new
alias assumption, so overlapping copies retain their sequential byte semantics.
Ordinary heritage then sees the concrete frame accesses: pushed scratch bytes
no longer inherit a stale saved-register value after a complete overwrite, a
partial overwrite retains the untouched bytes, and an earlier snapshot remains
independent. No physical store is deleted by the rewrite. Each expanded loop
increments the action's change count so the enclosing scheduler observes the
control-flow rewrite. It is disabled by
`indexaliasguard off`; `stackviews` is not required.

The expanded memory operations retain a function-local identity until analysis
is cleared. Heritage refines a stack range containing one of these writes into
individual bytes, including ranges of four bytes or less. It does not apply the
ordinary one-plus-three coalescing policy to those ranges. This keeps a saved
word, later byte writes, and partial reads in the same SSA memory state without
normalizing each byte write into a replacement whole word. Register ranges and
unrelated frame ranges retain the ordinary refinement policy. Wide reads are
reconstructed from these bytes; chapter 05 describes why their source LOADs
retain byte widths.

A heritage pass also leaves the whole frame unguarded when one of those byte
STOREs, or any other LOAD or STORE whose address comes from the stack pointer,
has an address that does not resolve to the stack base plus constants plus
indices, or chooses between more than eight stack addresses or ones more than
256 bytes apart (`kuna_stackstoreguard.rs (frame_unresolved)`, decided once per
pass): the stack layout of chapter 06 cannot keep such a frame's guarded slots
in the one local the store writes through. Typical cases are an OR-formed
address (`(&v1 | 4) + i`) and a pointer walk with a variable step. When no
earlier pass guarded the frame, the guard is withdrawn for the whole function
(`heritage.rs (store_frame_resolves)`), which then decompiles unguarded.

An unguarded function has no `INDIRECT` for a frame slot at a STORE that may
write it, so the slot's next marker (its `INDIRECT` at a later call) reads the
value stored before a loop holding such a STORE as if the loop left it alone.
`RulePropagateCopy` keeps that marker on the slot when the STORE of a
still-valid store guard whose range covers the slot lies on a path from the
store to the marker that passes neither of them again
(`kuna_stackstoreguard.rs (keeps_unguarded_store)`, called from
`ruleaction_3.rs (RulePropagateCopy)`): a STORE that reaches the marker only
around a loop through the marker or the store does not count. Feeding the
marker the stored register instead kills the store's `COPY`, and the merge
(chapter 06) then prints the store where the register is computed or, when it
keeps the register apart from the slot, at the marker: in
`tests/stages/gh2193-postloop-stackstore.xml`, `g` stores `buf[1]` before a
loop that may overwrite it, and the C printed that store after the loop. A
store with no such STORE before its marker still gives the marker its
register, so the store prints where it did.

Right after the first heritage pass, which links the registers but not yet the
stack, `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_repframecopy.rs
(expand_all)` expands a `rep movs` that builds a by-value argument block
(called from `ActionHeritage`). It runs on x86-32 only, where the stack pointer
is 4 bytes: on x86-64 the copy leaves `RCX` zero and `RSI` at the source's end,
and the System V register trials of the call that follows would read both as
arguments. SLEIGH lifts the instruction as a head that
leaves when the count register is zero and a body that steps the count down by
one, moves one element through `ESI`/`EDI` and branches back. A move into the
outgoing area (`sub esp,0x20; mov edi,esp; rep movsd; call fill`) walks a
pointer that starts at the stack pointer, so heritage sees none of the slots it
writes: the call it feeds is left with placeholder slots in front of the
argument the code pushed directly, the parameter chain rule turns every trial
after them inactive, and the call prints with no arguments; the slots the move
overwrites keep an earlier call's arguments and pushed return address; and the
pointer to the bottom of the frame puts every frame slot above the alias
boundary, so the local-alias test refuses an earlier call's pushes. The
expansion applies when the head's count phi enters as the same constant on
every path into the loop, the body holds one LOAD, one STORE of the same width
and otherwise only pure operations of the one instruction, the move copies at
most 16 elements and 64 bytes, and the STORE's pointer enters the loop as the
stack pointer register itself and steps upward (the direction flag is known
clear; `rep_move`). The block must also be the outgoing arguments of the first
call that follows it along straight-line code (`argument_block`): its address
reaches nothing but frame loads and stores, the stack pointer and the move's
own pointers (`block_escapes`, so a local handed to a call in `ECX` or `EDX`
is not one), and that call's direct callee reads into the block as its own
code shows (chapter 04's `calleeargs` measure), or the pop its prototype
states or its returns prove releases all of it. A callee whose prototype is
locked, not variadic, and names no parameter in the block
(`locked_inputs_read`; Ghidra sends
an unanalyzed callee as a locked `(void)`) leaves the copy a loop: expanded,
every store would be dead and the copy would vanish from the output. When the walk cannot settle
the callee's stack effect (a call it cannot read, such as a string helper
handed the argument's address), what the callee's own reached returns pop
(`ret 0x20`) counts as that pop, but only when every return the walk reaches
pops the same, the walk followed every path (no indirect jump, undecodable
instruction or budget overrun), and no path ran into a software interrupt
(`int3` padding) or fell through into another function the symbol table or
the lazy entry set knows. A path that ends in a call the walk cannot read,
which does not return, otherwise runs on into the next function, whose `ret
0x20` would be stated as a `__cdecl` callee's pop. What the caller removes
after the call (the rest of the call's `calleeargs` window) does not: a
`__cdecl` callee pops only its return address, and the scan that reads the
cleanup also credits an `add esp` that releases the caller's own locals
before its epilogue, so it would place a bottom-of-frame local, or the block of
a later call (`f(g(0), t)` copies `t` before calling `g`), in the next call's
arguments, and stating that cleanup as the call's pop would move every stack
slot after the call. MSVC
builds such a block partly from an earlier `__cdecl` call's pushes whose
cleanup it deferred (`push 0x20; push eax; push ecx; call memcpy; sub
esp,0x14; mov edi,esp; rep movsd`), so the 32-byte struct sits 12 bytes above
where the `sub` leaves the stack. An expansion that relies on the returns' pop
states that pop on the call, and states that the earlier call whose pushes
the block reuses (found by walking the copy's stack pointer back to that
call's INDIRECT) pops only its return address, when its prototype states no
pop and any purge its returns prove agrees. The solver
applies proven purges only when every call in the function has one, and
otherwise guesses that such a call pops its pushes, which places the whole
block, and the copy's reads, 12 bytes too high. Such an expansion is made
only when the stated pops leave every call in the function with a pop its
prototype states or its returns prove, and the proven pops of the other calls
are then stated too: they were held back only while some call's pop was a
guess, and left to the solver an earlier `__thiscall` call that pops its one
argument (`ret 4`) can be guessed to pop nothing, which moves every slot after
it, so the block is read from the wrong slot and a local whose address the
block's call takes (an out parameter MSVC keeps in a dead parameter slot) is
named wrongly and folds to the constant stored before the call. An earlier
`__stdcall` callee that calls through a pointer has its pop stated by its
returns' constants under `option retpop on` (chapter 04), and then counts as
settled. An earlier call whose pop nothing proves or states (a call through a
pointer, an import, or such a callee with `retpop` off) would keep the
solver's guess, the block would be read through the return address and the
caller's parameters shifted by a slot, so then the block stays a loop, as it
does without the returns' pop. Under a model whose pop is
stated (gcc's cdecl), a release of the whole block by the caller before the
next call or branch counts too, when nothing reads the block between the copy
and that release. A record copied into a local at the bottom of the frame
before a register-argument or virtual call (Delphi's `lea edi,[esp]; rep
movsd; call [edx+0x58]`) fails every one of these and stays a loop; expanded,
its slots would read as that call's stack arguments. When such a move reads the frame,
every other qualifying move that writes the frame (the copy that built the
struct) is expanded with it, so its reads see their writes, one whose
destination is the stack pointer itself only when its next call is the one
the argument block feeds; it is declined
while any other STORE reaches the frame through a pointer that is not the stack
pointer plus a constant (`walks_frame`: a `rep stosd` walk or an indexed loop),
because that STORE's guards may not cover the slots a direct read would then
see unwritten. A stack pointer adjusted by a call whose purge is not yet solved
counts as the stack pointer plus a constant there. The rewrite removes the
back edge and the count test, appends that many copies of the body to the head
in order, each reading the previous copy's values, and gives every use after
the loop the last copy's values; the copies are exact, overlapping moves
included, and their frame accesses become stack slots in the same rule pass as
the pushes, before the stack's first heritage. `fill(r, b)` then prints its
nine argument slots, as a cdecl struct push does, and `indexaliasguard off`
turns the expansion off with the other stack guards. A larger move, a move
whose destination is not the stack pointer, one whose count is not a constant,
and one no call takes as its arguments stay loops.

On x86-64, `kuna_repframecopy/by_value.rs (copy_all)` rewrites only a move into a
structure passed by value on the stack: the next call's prototype is locked, and one of
its stack parameters holds every byte the move writes, up to 1024. A locked call has no
register trials that could take `RCX` or `RSI`. The loop becomes one load and one store
of all the bytes, so `sub rsp,0x180; mov rdi,rsp; rep movsq; call print_record` prints
`print_record(r)`. Before, heritage did not see what the loop wrote: the call took a
variable no statement writes, with an earlier call's return address among its bytes, and
the copy went to an undeclared `&Stackfffffffffffffcf8`, since `ActionRestrictLocal`
maps no local over a locked call's stack parameters. One wide copy equals the loop
unless the source starts below the destination and overlaps it; the destination is the
stack pointer, and a move from a frame address below it (the red zone) keeps the loop.
The rule about other stores that reach the frame (`walks_frame`) holds here too; a stack
pointer a loop moves and moves back (`sub rsp,0x180` … `add rsp,0x180`) is placed there
(`frame_offset`). A call whose callee has no locked prototype keeps the loop.

Two calls can take their structures from the same bytes. gcc then loads the count and the
pointers of the second move before the first call, whose code it knows to leave them alone.
Where the callee's body proves the same (`kuna_argkeep.rs (leaves_alone)`), the value
crosses the call (`cross_calls`), and both moves are rewritten. A `rep movs` or `rep stos`
that stays a loop writes through a pointer nothing connects with the structure in the C.
So a call that takes a structure slot such a loop may reach (`lowest_write`, the lowest
address its pointer starts from) gets the warning `A loop may write a structure
argument of this call`, unless a rewritten move fills the slot on
every way to the call (`fills`). No move into the slot of such a call is rewritten. Before, `leaf(p[1]) + leaf(p[2])` could print the second call with
the first call's structure.

Right after the first heritage pass, `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs
(detect)` decides once per decompile whether the function's code is
unoptimized and caches the verdict on the function for the later phases
(chapter 08's `guardarm auto` reads it). An unoptimizing compiler gives every
parameter a home in the frame, sets up a frame pointer, and keeps a value in a
callee-saved register only for the length of one expression; an optimizing
one computes with the argument registers and keeps values live across calls
in callee-saved registers. The evidence
(`kuna_unoptimized.rs (evidence)`) comes from the raw frame accesses, which
the stack's heritage has not yet turned into variables: an address is followed
back through copies and constant additions (a constant may itself sit in a
copied temporary, as ARM's `sub sp,#8` leaves it) to the entry stack pointer.
An incoming register the prototype model could pass a parameter in is *live*
when something computes with it, meaning any use but a move, a call argument, a
merge, the preserved high part of a partial write or a store; it is *spilled*
when its only uses are stores to slots of the function's own frame in the
entry block and some frame load reads such a slot into a different register. An
exclusive or of the value with itself in a block that ends in a return is not
a use: it is the epilogue zeroing the registers the function used, as
`-fzero-call-used-regs` makes gcc emit even at -O0 (openssh builds with it).
Anywhere else it stays a use, since it is how an optimizing compiler loads a
zero (`xor esi, esi` before a call), and gcc -O0 writes `mov esi, 0` instead. A
store to the caller's side of the entry stack pointer (a register parameter's
home or save area, as PowerPC64 ELFv1 and Windows x64 provide) is neither:
optimized code uses those slots too. A push and pop of the same
register is a save and restore, not a reload, and a load made at a call
instruction is the callee's stack argument. A callee-saved register is
*reused* when its incoming value is stored to the frame and the body writes it
with something other than a frame address, a reload from the frame or the
return address a call sets. A frame pointer is *set up* when the entry block
points a callee-saved register at the very slot its own incoming value was
saved to (`push rbp; mov rbp, rsp`, i386 `push ebp; mov ebp, esp`; gcc's
Thumb frame pointer is set after the frame is allocated and is not one); a
register pointed at a local buffer (`mov rbp, rsp` after the frame is allocated, as
optimized code does to keep `&buf` across calls) is not one. The function is
unoptimized when no parameter register is live and either some is spilled
while at most one callee-saved register is reused (an unoptimizing compiler
uses one, at most, for a temporary that spans a call), or none is spilled, no
callee-saved register is reused, and the function sets up a frame pointer or
addresses its frame through one (a callee-saved register holding a frame
address) without storing a parameter it never loads back. The setup covers
the -O0 functions with no frame access to count (`push rbp; mov rbp, rsp`
around calls only) and those that store a parameter they never read; an
optimizing compiler sets one up only for a frame of variable size. AArch64 is
the exception: its optimized code keeps the frame record (`stp x29,x30,[sp,#-N]!;
mov x29,sp`) in every function that calls another, so there a function with no
spilled parameter needs more than a frame pointer, set up or addressed through:
a value *homed* in the frame (`kuna_unoptimized.rs (homed)`). A value is homed
when a slot of the function's own frame is loaded back while the register it
was stored from still holds it: on every path into the load a store of the
load's bytes filled the slot, with no call, no store through a pointer that is
not a frame address and no other write to any of those bytes after it. The
slots held at the end of each block, a bit set over the slots some block
stores, are followed forward through the blocks to a fixed point, and a block
with several predecessors holds what all of them hold; a function of more than
4,096 blocks, or one not settled after 64 rounds, counts only a reload in the
store's own block. A load whose value is
only stored on is a copy from memory to memory (`ldp x2,x3,[sp,#64]; stp
x2,x3,[sp,#32]`, a `va_list` copied through general registers), not a reload.
The analysis runs only when the verdict depends on it. Unoptimized code homes
every local and reloads it
for each use (`str x0,[sp,#24]; ldr x0,[sp,#24]`); optimized code reloads a
slot only once a call has clobbered the register, as GCC does to keep a value
or a parameter across calls without a callee-saved register, or a store may
have changed the slot (a local whose address escaped, the stack protector's
canary on the path that skipped the call). The save of a callee-saved register
or of the return address is no such store. So `sample`, GCC -O2 for `void *p =
alloc(64); if (p) ext_fill4(p, 64, 0, 64); return p;`, is optimized, and
`copiedconst` and `returndup auto` treat it so. A -O0 function shows no homed
value when it touches no frame slot but the record, or reloads what it stored
only after a call; nothing in it tells -O0 from optimized code, and it prints as
optimized code does (`tests/stages/kuna-framerecord.xml`). An optimized function
that reads back a `volatile` local does home a value and is still called
unoptimized. The same evidence stays off `kuna_unoptimized.rs
(frame_pointer)`, which chapter 08's `returndup auto` reads: on AArch64 a frame
addressed through x29 says nothing, since Clang does so at -O2. Measured on GCC 15.2,
GCC 7.5 and Clang 21 builds of BusyBox 1.37.0 and of generated C: the detector
called 5.3% of the GCC 15.2 -O2 BusyBox functions and 14.6% of the generated
ones unoptimized and now calls 0.6% and 1.6%, each by a spilled parameter (a
homed value decides none of some 214,000 optimized functions); of the -O0
functions it called unoptimized, it still calls 89% (BusyBox) and 70%
(generated) so. Anything
else, including a function with no parameters and no frame pointer, is not.
gcc -O0 does reuse two or more callee-saved registers for the results of calls
nested in one expression (`error (0, errno, _("..."), quote (name))`) and for
`register` variables, and those functions are still not called unoptimized:
under the -O0 treatment they gain a `goto` their source does not have, mostly
because `condfold auto` folds a chain into an ordinary block freely only in
optimized code. The detector reads no symbol and no type. Measured against the
O0 and O2 builds of the decbench projects (x86-64 gcc, ARM Thumb gcc and i386
mingw; three ARM projects whose O0 builds are themselves optimized left out),
it calls 89% of the O0 functions unoptimized (82% without the epilogue zeroing
and frame pointer setup) and 24 of 27,627 O2 functions, the same 24 as
before; it calls none of the optimized ARM firmware functions unoptimized
that it did not before.

Code built without optimization and with `-fomit-frame-pointer`, as ARM
firmware is, has no frame pointer to count, and gcc reloads a parameter into
the register it arrived in (`push {lr}; sub sp,#20; str r0,[sp,#4]; ...;
ldr r0,[sp,#4]; bl probe`), which is a store, not a spill. Such a function
printed as optimized code: `returndup auto` recorded none of its `return`
statements, so `if (probe(dev, n) != 0) return;` came out as
`if (!probe(dev, n)) { ... }`. With `option framelesshome` (default on) a
function that neither sets up nor addresses its frame through a frame pointer,
keeps no parameter live, spills none and reuses no callee-saved register is
unoptimized when a value is homed in its frame, by the same analysis the
AArch64 frame record needs (`kuna_unoptimized.rs (homed)`). Two frame accesses
an optimizing compiler also makes are left out of it there. A store of a
value loaded from memory is only a kill: the stack protector's canary is
stored and loaded back for the check on a path that made no call. A load
whose value nothing reads is no reload: the epilogue `pop {r3,pc}` of an
argument register pushed only to keep the stack 8-byte aligned
(`push {r3,lr}`), on an early exit before any call. An optimized function
that reads back a `volatile` local (CMSIS `SystemInit`'s `__IO` counters) is
still called unoptimized, as on AArch64. Measured on the decbench corpus,
125 functions print differently: 117 -O0 functions (crazyflie, sysvinit,
nuttx, cleanflight, betaflight) and 8 optimized ones, the volatile-local
functions above; 35 more match their source's control flow and 1 fewer,
67 move closer and 12 further (`tests/stages/kuna-framelesshome.xml`).

A pass over a switch that `loweredswitch` re-rolled from the compiler's
compare tree (chapter 02) does not decide again. The record of the switch
keeps the verdict of the pass that read the tree, and the install hands it on
before heritage (`kuna_unoptimized.rs (keep)`, from `kuna_loweredswitch.rs
(ActionLowerSwitchInstall::install)`). The evidence of that pass describes
kuna's rewrite, not the compiler's code: the installed `BRANCHIND` reads the
selector wherever the tree's value reached its head, the incoming register when
the tree reloaded it from the frame, and the tree's own reloads are swept with
its blocks. Deciding again could call a function unoptimized on one pass and
optimized on the other, so `returndup auto` gave an unoptimized function's
switch arms a return each, and `loweredswitchkeep`, which compares what the two
passes print, withdrew a switch whenever a rule the verdict gates printed a call
differently on them.

Both families need a write of the slot that has already resolved. A STORE
through `phi(&slot, p)` becomes a write of `slot` only when its merge loses the
other arms, which can be a pass after the slot's reads were linked: the read then
kept the function's input value and the STORE, read by nothing, was deleted. So
each pass collects the STOREs whose pointer may be a frame address through
copies, merges and constant steps (`kuna_mergedframestore.rs (store_reach)`),
and `heritage.rs (Heritage::guard_merged_frame_stores)` puts an `indirect_store`
`INDIRECT` on a stack range at each of them that reaches one of its bytes,
whether or not the range has another write. A store through a saved
stack pointer that the function reloads and restores writes a frame link and is left
to the stack-allocation recovery. Arms that lead outside the frame add
nothing, and a STORE whose addresses are all elsewhere gets no guard. A pointer
stepped by a loop, seen by one value recurring at more than 16 offsets, is left to the
indexed families. A spilled pointer leads where every pointer written to its slot
does, also while the load of it is unresolved. Each pointer on the way is followed once
(`kuna_mergedframestore.rs (Pointers)`). A
pointer arm this same pass has yet to link guards every range provisionally, within the
budget of `kuna_spillstoreguard.rs (within_budget)`; past it the pointer is left
to the other families. After every pass, `kuna_mergedframestore.rs
(MergedFrameStores::prune)` removes a guard whose STORE cannot reach its range: a
provisional one when the linked arms show no such frame address or turn out to
be stepped by a loop, any other only when every arm is known to lead elsewhere. A loaded or computed arm, an unlinked
one and the output of a call are not known, so they keep it.

Once the STORE is a plain write, `RuleIndirectCollapse` replaces the guard by the
written value. Where the write covers only some of the guarded bytes, upstream
keeps the `INDIRECT` ("not sure what to do"), which loses the written bytes. On
the stack kuna builds the slot's value from the written bytes and the bytes it
already held (`kuna_mergedframestore.rs (resolve_partial)`). In other spaces,
where that would print a wider write than the program makes, and for a write that
passes the top of the space, the `INDIRECT` stays.

The stack store guard's second family guards a slot of the function's own frame, against
indexed STOREs of any width. So a read of `y[1]` behind the loop that fills `y` is a
read of what the loop wrote, though nothing else writes the slot. A range above the
frame (a stack parameter) is guarded only where its writes include one that is not an
`INDIRECT` or `MULTIEQUAL`, and so is every range once no layout held the guard on all
of them (`Funcdata::guards_every_slot`, chapter 06). A guarded range (`kuna_stackstoreguard.rs
(indexed_enabled)`) gets an `indirect_store` `INDIRECT` at each STORE that
indexed stack-pointer discovery recorded, is not already guarded, and may
write a byte of the range (`kuna_stackstoreguard.rs (indexed_stores)`, called
from `heritage.rs (Heritage::guard_indexed_stores)`). Whether it may is read
from the STORE's guard window (`kuna_stackstoreguard.rs (window_overlaps)`):
an unanalyzed STORE may write anywhere, one whose value-set range is locked
writes from its first pointer to the end of what it stores at its last. The range
itself ends a whole step after that pointer (`last_pointer`), at the slot behind an
array that a loop fills, which may be the loop's counter. Without a locked window or an
independent pointer bound, the fallback covers the provisional window from the
greater of the pointer's base and the provisional minimum to the provisional
maximum plus the store width. If that entire byte range precedes the base,
the fallback retains its inferred minimum so it remains nonempty. A signed
index can put that window's minimum far below the base; using that minimum as
the start of the fallback would exclude the array itself and let its
initializer replace a later read. The fallback ends below the first stack slot
above its start that the store's pointer is computed from
(`kuna_stackstoreguard.rs (index_slots)`, through copies, integer arithmetic,
extensions, pieces, pointer arithmetic, `MULTIEQUAL`s and LOADs from a constant
frame address): an unoptimized loop counter `i` of `a[i]` is not an element of
the array it indexes. The cut never ends the window before four elements from
its start, since an index read from an element (`a[a[2]]`) does not bound the
array. Within any of these windows, the STORE writes no byte outside its pointer's own bound
(`kuna_storereach.rs (store_window)`, taken once before a pass renames and once after,
since an index that `-O0` code keeps in the frame has its value only then): the stack
base plus constants plus indices bounded by their known-bits masks, by the divisor of an
unsigned remainder, and by any constant they are multiplied or shifted by (`b[(i >> 4) %
12]` with `int b[12]` writes 48 bytes).
A bound that passes the entry stack pointer wraps to offset 0 of the space and is compared in two
parts: in the first pass `h[i & 3]` in two-byte elements at `sp - 8` can count as eight
bytes and one more, and taken as one range from there to 0 it held no slot at all.
Code without optimization adds a constant to the index first: `h[n + 4] = c` at `-O0` stores at
`sp + ((n & 3) - 12)`. That constant belongs to the address, negative or not, both for this bound
(`pieces_step`) and for the base of the guard (`store_base`); read as a part of the index, it left the
store without a bound at offset 0, and no slot of `h` got an `INDIRECT`. A right shift
by a constant (an arithmetic one only while the index stays below its sign bit),
a mask by a constant, the addition of a constant that cannot wrap, and the low
piece of an index that fits it keep its bound, and a counted loop's counter is
bounded by its loop's exit test (`kuna_counterbound.rs (counter_bound)`). A loop
header `MULTIEQUAL` whose entry inputs are constants and whose every back edge
adds one constant step, up or down, is a counter: at the header's m-th visit
since the loop was entered it holds its entry constant plus m steps, modulo its
size. A comparison of one of the header's counters, or of the stepped value its
back edges carry, with a constant (`==`, `!=`, `<` or `<=`, unsigned or signed)
by a branch that leaves the loop from a block that dominates every back edge
ends the loop by the first visit at which it fails, counted with wrapping: `!=`
fails where the counter meets the limit after a whole number of steps, `<` where
a rising counter reaches the limit before it wraps or a falling one wraps past
zero to a value at or above it, and a test that may never fail gives no bound.
Every counter of the header that does not wrap by that visit is bounded by it, a
rising one by its value there and a falling one by its entry constant. An access
in a block that only the branch staying in the loop reaches (the branch's target
has no other predecessor and dominates the access) is at an earlier visit, so
`a[i + 4]` in the body of `for (i = 0; i <= 13; i++)` reaches `a[17]`, not the
buffer after `a`. clang -O2 runs `for (i = 127; i >= 0; i--) b[i >> 3] |= ...`
as two counters, `i` from 127 and `i - 1` from 126, stepping by -2 while the
stepped second differs from -2: the test ends the loop at the 64th visit, so
both indices stay at or below 15.
Without that bound, `for (i = 0; i != 128; i++) nx[i >> 3] |= ...` into a
zeroed `char nx[16]` (clang's 32-bit `i >> 3`, whose known bits reach
`0x1fffffff`) had no reach, the layout split `nx` at the 8-byte halves of its
SSE zero store, chapter 06 withdrew the guard as spoiled, and the copy of `nx`
after the loop printed as two stores of 0 (GH-2192). The element store of an
x86 `rep stos`/`rep movs` whose count enters as a constant `n` and whose
destination enters as the stack pointer plus a constant `d` writes exactly
`[d, d + n * w)` (`kuna_repstring.rs (rep_store_window)`, the fallback of
`kuna_stackstoreguard.rs (store_bound)` when the pointer has no bound of its
own; §3.5 `repstring`). A STORE with
neither a locked window nor such a bound may write any slot of that fallback
up to sixteen elements of the store's width from its start
(`kuna_stackstoreguard.rs (WIDE_ELEMENTS)`): an index with no bound may reach
any element of the array, and the array may be longer than anything heritage
can see. The provisional window of such an index runs 0x1000 bytes from the
base, so without the cap it reached locals far past any array (bash's `yyparse`
reads slots some 400 elements above its parser stack's index base), and the
guard on them spoiled the layout of most functions that had one and cost each
a second analysis. The fallback used to stop at four
elements of the store's width, the extent of an open stack-array hint (upstream
`MapState::gatherOpen` and `MapState::addGuard`), so a slot past them read after
the store was linked to the value stored before it: gcc's `a[7] = x + 1;
a[k] = 7; return a[7];` printed `return a0 + 1;`, as did the slot 6 read after
`for (i = 0; i < n; i++) a[i] = i;` at -O0 and -O2
(`tests/stages/kuna-guardwin.xml`). When a guard keeps a slot only the whole
window reaches (`Funcdata::note_stack_store_guard_widened`) and the layout of
chapter 06 then spoils the guard, the drive analyzes the function a second time
with the fallback cut back to those four elements
(`Funcdata::narrow_stack_store_guard`) before it falls back to no guard, so a
function the four-element window guarded keeps that guard: the second
analysis is the one the four-element window alone gives, so it spoils exactly
when that window's analysis does. Once the whole window spoiled, the drive's
later analyses of the same function (its latch, chain-fold and `main`
declaration retries) start from the four-element window. For a wider STORE
whose guard keeps a slot past four elements, the layout makes the array as long as
the bound (chapter 06, `kuna_storereach.rs (widen_open_hints)`). A STORE whose pointer
comes from the stack pointer after the function moved it by a non-constant
amount (`LoadGuard::dynamic_stack`, an `alloca`) writes dynamically allocated
stack, not the frame, and is skipped. One whose pointer may be either, by path,
keeps its guard here; chapter 06 withdraws it when the final layout still has a
pointer the checks cannot follow (`kuna_storereach.rs (indexes_own_array)`). Once the pass is renamed and the new
windows are analyzed, `kuna_stackstoreguard.rs (prune_indexed)` removes each
such `INDIRECT` whose STORE's analyzed window turned out not to reach its
range. The frame resolution check above applies to this family too.

All of this reads the pointer as one base plus an index. A pointer that moves
by a choice of steps or by a run-time amount, as in a circular buffer (`q = p +
1; if (q == t + 4) q -= n + 1; *p = x; p = q;`), has no such base: the window
starts at the address on the one path discovery took, and chapter 06 finds no
array it surely indexes. The guard went, and the elements read after the loop
printed as their initial values. So when a guard is given up, or an `INDIRECT`
is removed that such a store may still reach
(`kuna_stackstoreguard.rs (walk_reaches)`), and
`kuna_storereach.rs (unfollowed_walk)` finds a pointer of that kind, the drive
analyzes the function once more with the walks of its stores
(`Funcdata::follow_stack_store_walks`) and the four-element window. A walk
(`kuna_storereach.rs (pointer_walk)`) is every stack address the pointer may
start from, found through copies, merges and additions, and the greatest common
divisor of its steps; there is none when the pointer may also start anywhere
else, or is the stack pointer itself. A constant on the way is part of the
address. It is a step only as the difference between two ways to one value, as
around a loop. Each start then opens a window that counts steps of the walk
(`PointerWalk::may_write`), and a slot that no multiple of the stride
reaches keeps no `INDIRECT` (`PointerWalk::touches`). It replaces the range of the
value sets, which may end after two steps of a loop and still be called final. A
pointer that is a choice of fixed addresses, with no step or index, may write
only those: its guards need no second analysis
(`kuna_stackstoreguard.rs (StoreReach)`). If the layout of that
analysis does not hold the array the walk stays in, one more analysis lays it
out (chapter 06, `recover_backing`). If that spoils the guard too, its result is
dropped and the function goes on as if neither had been made. A pointer with one window (`kuna_storereach.rs
(has_one_window)`), which a plain index and a walk by one constant have and a walk that
starts from several addresses (`q = &t[3]; ... *q = x; q = p++;`) has not, does not ask
for the second analysis by itself
(`tests/stages/kuna-walkstoreguard.xml`), with two exceptions: one that steps
over more than the store writes (a field of each structure of an array), and one
that steps down, unless it stores bytes. It is made only for a slot whose value
is read after the store (`kuna_storereach.rs (is_read)`). The first window has only the four elements, or the sixteen,
above the start. Its constant steps say whether a walk goes down: it only steps
back, or steps back no farther than forward. A longer step back, or a step by a
run-time amount, is that of a circular buffer, which returns to a start.
Its window has as many steps below each start. Where the loop has one step and its end is known, the
window is exactly what it writes (`kuna_storereach.rs (walk_extent)`): by the
address the loop stops at (`endptrbound`, chapter 06), or by how often an exit
test on a counter lets it go round (`kuna_counterbound.rs (loop_visits)`). The
counter may be another pointer of the loop, tested for inequality with an address a
constant away from where it starts. An
address handed out reaches only the bytes above it, so `RuleIndirectCollapse`
would drop the `INDIRECT`s below the start again;
`kuna_stackstoreguard.rs (keeps_walk_guard)` keeps those such a walk may write
(`tests/stages/kuna-downwalk.xml`).

A slot may have no direct write at all: its one initializer is a STORE through a pointer
that still merges other addresses. The merged-frame guard then stands for that write, and
the slot gets the guards of the indexed STOREs as well, since the initializer becomes its
direct write in a later pass (`tests/stages/kuna-carmel-circular-frame.xml`).

Without it, the value written to a slot before an indexed store was forwarded
to a read after it: `b[0] = i; b[(i >> 4) % 12] = j; if (b[0]) ...` printed
`if ((char)a0)`, which tests `i` where the binary re-reads `b[0]` and sees `j`
when the index is 0. The same held for `int`, `long`, `short` and struct
arrays, and for a slot past the first four elements of a store whose window is
not locked and whose index has no bound heritage can read (`b[4]` after
`b[i % 6] = 3` with `long b[6]` from gcc -O2, whose remainder is still a
multiply and shift when the frame is guarded), until the fallback covered the
whole provisional window.

This bounded policy prevents an initializer from flowing unchanged across a
byte-fill loop into a later direct byte or word read. Otherwise constant
folding can delete a reachable condition and side-effecting call. Guards
conservatively describe a possible write; they do not invent its value or
prove its range. General store-alias recovery remains outside this policy:
guarding every slot at every store changes parameter and aggregate recovery
in existing cases, so the option guards only stack slots an indexed stack
STORE may reach.

`indexaliasguard off` suppresses both families, including the narrow
stack-store guard.

Spilled pointers to fixed stack offsets also need a temporary STORE guard: the
stack read can acquire its initializer during renaming, while the pointer
reload resolves only in the following rule pool.
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_spillstoreguard.rs` guards
STOREs rooted in a free stack-slot read identified by `protect_free_stores`.
After renaming, it follows only COPYs and constant additions to the input stack
base with the stack pointer's full width on byte-addressed stacks, and retains
only guards overlapping that proven destination. Wrapping pointer arithmetic
uses the stack mask, but a memory access crossing the address-space boundary
is left to the existing policy. It removes
guards on other slots, and all guards for pointers whose destination remains
unresolved, including MULTIEQUALs and call effects. Removal repeats until no
more destinations resolve, so an unrelated provisional guard cannot prevent
a later spilled pointer from resolving. Closed frames with at least sixteen
spills can prefilter ranges using a whole-function proof: every located write
to each pointer slot supplies the same exact affine address, all remaining
STORE destinations are exact and disjoint from these slots, and no call,
partial slot write, INDIRECT, or unresolved pointer can change the proof. The
postrename proof still decides every retained guard. Other frames admit the
entire new guard set only when the conservative product of distinct stack
ranges and spilled STOREs is at most 4096; larger frames retain the previous
default policy, with broad guarding available through `indexaliasguard full`.
The retained guards keep later reads
linked to the write through its conversion to a located COPY; they do not
change the general indexed-store policy. Like the other pointer guards, this
repair is disabled by `indexaliasguard off`.

**Seeding dead-code elimination.** `ActionDeadCode` records whether any
value stays automatically live after applying stack holds and clearing
unenforced addresses. If none do, ordinary assignments cannot seed the
worklist. Calls, branches, returns and other operations with side effects
still seed it as usual. This step walks the live operation list in place
and in order. It only changes flags and consumption masks. The later sweep
can unlink operations.

**The dead-code delay machinery and the dead-definition gate.** Dead-code
removal is only *allowed* in a space once heritage there is past the space's
dead-code delay: `heritage.rs (Heritage::dead_removal_allowed)` is the gate
(`pass > deadcodedelay`), consumed by
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs (ActionDeadCode)`
and by `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_1.rs
(RuleEarlyRemoval)` — the checked variant (`dead_removal_allowed_seen`) also
records that removal has now *happened* (`deadremoved`). The reason the gate
exists: a free varnode can surface in pass N+1 at an address already heritaged
in pass N — most commonly a stack location whose aliasing access only became
visible after the stack pointer renamed — and if dead code was already removed
there, its defining stores may be gone. When the driver detects exactly that
(an old-range overlap, `deadremoved > 0`), it fires
`heritage.rs (Heritage::bump_deadcode_delay)`: install `deadcodedelay + 1` for
the space as a **persistent Override**
(`decompiler/crates/kuna-decomp/src/p0_knowledge/overrides.rs
(Override::insert_deadcode_delay)` — it survives `Funcdata::clear`), set the
restart-pending flag, and let the outer drive re-flow the function (§0.6); the
restarted run re-applies the persisted delay to the fresh per-space info before
its first pass (`funcdata.rs (Funcdata::op_heritage_with_deadline)`), so dead
code now waits one pass longer and the aliased store survives. The bump is
self-limiting: if the Override already carries a delay for the space, the bump
is suppressed rather than re-requested — that suppression is what makes the
restart converge instead of looping. The bump machinery records both events into a
throwaway per-call `RestartLog`
(`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_restartlog.rs
(RestartLog)`) that is dropped on return — diagnostic plumbing not yet wired to
the Architecture-owned log — and neither fires during a jump-table
sub-decompilation (the `is_jumptable_recovery_on` guards at the call sites —
the sub-query must not mutate P0, §0.7). The console `deadcode delay <space> <n>` command
(`kuna-console/src/ifacedecomp.rs (IfcDeadcodedelay)`) sets a space's delay for
all functions when no function is loaded; the per-function form is refused
because the console rebuilds the Funcdata (and its Override) on `decompile`, so
the only live writers of the Override are `Heritage::bump_deadcode_delay` and
the late-read raise and its decline below.

(kuna late argument read) The one bump does not reach an argument that
`ActionActiveParam` fills in two passes after the move feeding it died. In
`r = tan(a); use2(b, r)` built by gcc -O1, `tan`'s result is moved into
`xmm1` and `b` is moved back into `xmm0` from a callee-saved register. Until
`use2`'s `xmm0` slot is filled in below its `xmm1`, nothing reads that move,
and dead-code removal takes it. The late read then finds no write between
the call to `tan` and its own, and is linked to `tan`'s result. The same
happens to any value moved into a register that only a slot found later reads:
the caller's own argument reloaded after a call, a spilled value, or a call's
result that was widened and copied whole. When such a read reaches the driver
after upstream's bump is already installed, `heritage.rs
(Heritage::raise_late_read_delay)` raises the delay to the pass that found it
and restarts. The read must be in a register space, consumed by a call, and
first heritaged in a pass past the installed delay
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_latereaddelay.rs
(raised_delay)`). The delay only grows and stops at pass 6, so the restarts
end. In the restarted run the register's writes live until the read is
linked, and the read takes its real reaching write. That write is the
preceding call's result when that call defines the register, and otherwise
the caller's value. Writes that removal would already have taken stay in the
IR meanwhile. A range revisited under a raised delay is therefore sized by its
live pieces (`kuna_latereaddelay.rs (live_width)`), so that a dead 16-byte
write of `xmm0` does not stop the range from being refined. Without this, the
8-byte markers an earlier pass placed at each half of `xmm0` would be removed
with no guard to replace them. That includes the result of an undeclared call,
so `v = fetch(s); use2(x, v)` would lose `v`. The dead uses kept also stop
`RulePullsubIndirect` from narrowing a call's 8-byte guard to the 4 bytes read,
and a range refined into 4-byte pieces can cut that guard. When the markers a
revisited range with no new bytes would remove include an INDIRECT guarding a
live call, no guard replaces it: a float tail call `return lg(t + s)` would
return its own argument. `heritage.rs (Heritage::decline_late_read_delay)` then
restores upstream's one bump, marks the function
(`overrides.rs (Override::decline_late_reads)`, which survives the restart), and
restarts. That function raises no delay again and keeps upstream's argument.

A late read of a slot in the function's own stack frame raises the delay of the
stack space in the same way (`kuna_latereaddelay.rs (raised_delay)`). It does so only
when dead-code removal took a write of those bytes in this run, which every removal
notes (`Funcdata::note_frame_write_removal`): otherwise nothing was lost, and a restart
would only change the order of the rules. A slot on the
caller's side of the incoming stack pointer raises nothing, since its value needs no
write here, and neither does another space with a base register.

(kuna frame load wait) A load through a pointer that is itself loaded from the
frame resolves one pass after that pointer. In unoptimized code
`int *p = &x, **q = &p; return **q;` the read of `x` appeared after its write was
removed, and every further pointer costs one more pass, so no fixed delay is enough.
After each pass `heritage.rs (Heritage::note_frame_loads)` looks for LOADs whose
pointer is the stack pointer plus constants, through copies
(`kuna_latereaddelay.rs (pending_frame_loads)`). The next rule pass turns each into a
read of its slot, so while the last pass left one that no earlier pass of this run did, no dead code is removed in
the stack space (`heritage.rs (Heritage::dead_removal_allowed)`). It does not wait for a load whose slot has only writes that removal keeps
anyway, unless a STORE in the frame is unresolved or the loaded value addresses a
further LOAD (`kuna_latereaddelay.rs (may_lose_write)`, `(is_load_address)`). Only a function
restarted by upstream's one bump waits, since a late read is what the wait is for
and dead writes kept longer in any other function can end up printed. A load that does
not resolve is waited for once per run, so removal is never put off for good. Loads through
merged or indexed pointers are not waited for: they have guards instead.

(kuna early restart) Upstream finishes the pass that asked for
the restart: every later mainloop iteration, the merges and the structuring of
IR known to be missing data flow, all of which the restart throws away. A bump
also marks the function (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::kuna_set_restart_now)`, cleared by `Funcdata::clear`), and when the
outer drive will re-follow flow (fewer than its eight re-flows so far) the
action group that ran the bumping heritage stops right after it
(`decompiler/crates/kuna-decomp/src/infra/action.rs (ActionGroup::apply)`): the
context abandons the pass as on an expired deadline and requests the re-flow,
and the drive skips the stack-store-guard layout check for the stopped pass
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (run_pipeline)`).
The restarted run is the one that is printed in both orders, but it is not
independent of the first. Like upstream's `Funcdata::clear`, kuna's
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (Funcdata::clear)`)
drops the local scope's unlocked symbols (`Database::clear_unlocked`), resets
the local window and clears the prototype's unlocked output and inputs. The
pending comments the first run recovered still seed the restarted one (upstream's
`clearAnalysis` drops them), as does any Override. A stopped pass has recovered fewer of them: a duplicated
`// return-dupe` tag is gone, and the restarted run can merge and type some
variables differently. Over 29,103 functions (decbench O0/O2/O2-noinline
binaries, three ARM firmware images, CrashLogger.dll, python314.dll) 31 take a
dead-code restart and 5 print differently: two lose the duplicated tag and
three fold a temporary into its use; with the unlocked symbols and prototype
inputs cleared on a restart, both orders print the same there but for the
duplicated tag. hkxc.exe's 0x1406198f0 renumbers its locals, folds some
temporaries, prints 289 eight-byte constant stores through a `char (*)[16]`
result as eight byte stores each (the form it already prints at 136 other such
stores, and the one the off order prints too once the unlocked output is
cleared as well) and swaps base and index in 12 pointer additions. An Override a later pass would have recorded is
recorded by the restarted run itself, at the cost of another restart. A
jump-table sub-decompilation never restarts.

**Free-varnode failure mode.** After `remove_revisited_markers`, a free read
being guarded must have exactly one reader; a free varnode with multiple reads
is an IR invariant violation and `heritage.rs (Heritage::guard)` deliberately
panics carrying the upstream error text ("kuna heritage: Free varnode with
multiple reads") — the
drive catches it at the per-function boundary and degrades to that function's
error record, exactly the route the C++ `LowlevelError` takes. (The port
history briefly downgraded this throw to a skip; with call-argument def-chains
kept alive by dead-code marking it fires zero times across the corpus, and the
faithful throw is restored.)

Two kuna extensions ride on the pass boundary: the per-function watchdog
deadline is probed at each address-space iteration and before each range
guard placement visits, and a pass whose deadline passed during placement
returns before renaming (§0.6 — a stripped-binary non-convergence spends its
time inside heritage, and a function that hands the addresses of thousands of
stack locals to thousands of calls gets one INDIRECT per range per call, so
the pass bails here rather than at the next action boundary; the abandoned
partial pass is never rendered), and after every pass `ActionHeritage` runs the lowered-switch input
repair (`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::kuna_repair_lowered_switch_inputs)`), which re-points a synthetic
lowered-switch BRANCHIND whose input heritage normalized away (chapter 02). The
repair accepts written, input, *or heritage-known* varnodes as healthy — the
last category is what ended the condconst-vs-repair tug-of-war that once kept
mainloop reporting one change forever on certain stripped binaries
(`tests/hang-repro/README.md`).

## 3.2 The rule pools

Explicit isolated register declarations are applied to matching values already
created during flow before simplification starts. Matching uses the storage,
size, and defining instruction address, so a declaration does not type another
write to the same register. A COPY with an isolated declared pointer output keeps
that output when propagated into integer storage: the declared address remains
available for named-global recovery instead of becoming an image-address integer.
This also applies to computed interior addresses: losing the declaration before pointer recovery can leave a base address embedded in integer arithmetic. Without a pointer declaration, integer expressions retain their ordinary meaning.

A `decompiler/crates/kuna-decomp/src/infra/action.rs (Rule)` is a
pattern→rewrite unit with no state of its own beyond what its `reset` clears: `get_op_list` declares the opcodes it can fire on
(defaulting to *all* opcodes), and `apply_op(op, data)` either returns 0 (no
match — every guard along the way simply declines) or performs its whole
rewrite and returns 1. Rules are owned by an
`decompiler/crates/kuna-decomp/src/infra/action.rs (ActionPool)`, which indexes
them at registration into a flat per-opcode table (`perop`, insertion order
preserved). One pool sweep visits every op in the function in sequence-number
order through a resumable cursor that survives op deletion (§0.3) — it is
recorded as the last *consumed* `SeqNum`, so the next op is the first optree key
strictly greater than it, which stays valid when the op it named is destroyed.
Resolving that key is an optree search, and the sweep is the decompiler's
innermost loop, so the advance resolves the successor's id and the cursor read
returns it rather than searching a second time for the op the advance already
found; the memo is dropped on every `apply` exit, so a resumed or interleaved
sweep re-searches. For each op the sweep walks its opcode's rule list in
registration order
(`action.rs (ActionPool::process_op)`): disabled rules are skipped (the
upstream `option togglerule` surface writes that per-rule flag), a rule that
fires bumps the pool's change count, a rule that kills the op ends the walk,
and a rule that *changes the op's opcode* rewinds the walk to index 0 of the
new opcode's list — rules see each other's effects mid-op, and that rewind
order is part of the observable output (§0.6). A rule that mutates without
returning 1 is an invariant violation the pool reports as an engine error
message rather than silently absorbing. The **local fixpoint** comes from the
scheduler, not the pool: every pool node carries the repeat flag, so
`action.rs (Action::perform)` re-sweeps the whole function until a sweep makes
no change. There is no bound on the number of sweeps — quiescence is the
contract, and the only backstop against a rule pair that feeds itself forever
is the (kuna) cooperative deadline probed every 1024 op-visits
(`action.rs (POOL_DEADLINE_STRIDE)`, §0.6); exactly one such oscillation has
occurred in kuna's history (the lowered-switch repair, §3.1), and it presented
as mainloop reporting one change per iteration for good.

(kuna) `RuleSignForm` rewrites `SUBPIECE(SEXT(a), c)`, with `c` at or beyond the
size of `a`, into the sign bits of `a`. The shift is as wide as `a`; where the
output is wider or narrower than `a`, the op becomes an `INT_SEXT` or a `SUBPIECE`
of the shift (`p3_dataflow/kuna_signform.rs (replace_with_sign)`). One
`INT_SRIGHT` on the matched op, whatever its output size, is not valid p-code: the
mask of an `INT_SRIGHT` tests the sign bit at the width of the output, so it claimed
that only the low bits could be set. `(u32)((u64)(s64)(s8)a >> 8 | b) >> 4` printed
as `b >> 4`, and `(u8)((u64)(s64)(s16)(x & 0xff00) >> 32) >> 3` as 0. Pinned by
`tests/stages/kuna-signform-width.xml`.

(kuna dead-removal waves) Dead-op removal (`RuleEarlyRemoval`, first in
every opcode's list) takes out an op only when the cursor reaches it, and the
op that defined what it read usually sits earlier in sequence order, so a chain
of values nothing reads dies one link per sweep: the call-guard `INDIRECT` and
join `MULTIEQUAL` chain of a vector register across a thousand calls costs a
thousand sweeps over every op of the function. A sweep whose only changes were
such removals leaves those ops dead in the tree and changes nothing else but
the readers of the Varnodes they read, so a test the next sweep makes fails
again unless it reads what a removal changed. That next pass is therefore a
wave: it walks the ops in the same order with the same cursor but offers the
rules only the ops
`decompiler/crates/kuna-decomp/src/infra/action.rs (ActionPool::wave_wants)`
names: the dead ops (destroyed, as the sweep destroys them), the definition and
readers of each Varnode a removed op read, every op of an opcode a far-walking
rule fires on (the sub-variable and split flows, which walk a whole data-flow
web, and `RuleIgnoreNan`, which follows a NaN test through three levels of
boolean readers; `action.rs (Rule::walks_far)`), and the same neighbourhood of each op the
wave itself removes. Removals are recorded as they happen
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::note_dead_removal)`). The first application other than a removal
turns the rest of the pass back into the ordinary sweep, and a pool with a
breakpoint set always sweeps. A rule whose test reads two or more ops away from
the op it fires on without walking a web can see a removal the wave does not
offer it; that rule then fires at the next full sweep instead.

(kuna copy-propagation waves) `RulePropagateCopy` replaces one input of an op
with the input of the COPY defining it and stops (upstream's "propagate just a
single copy"), and a rule applies at most once per op per pass, so a join with
hundreds of copied inputs takes hundreds of passes. serde-hkx's hkxc.exe
0x1406198f0 has one: the stack pointer at its shared exit block reads the COPY
each path's last call left, 626 to 674 of them. Each of those passes also
removes the COPY the pass before freed, and every one swept the whole
function. An input replacement is a change a wave can follow:
the rule records the op and the Varnodes it touches before and after
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::note_wave_input_change)`; `action.rs (Rule::replaces_inputs_only)`
marks the rule), so a pass whose only changes were removals and such
replacements is followed by a wave over the op, its output's readers, and the
definition and readers of every Varnode it read before and after, and an
input replacement inside a wave widens the wave instead of ending it. The
second change makes each wave cheaper: an op the wave reaches only because a
far-walking rule fires on its opcode is offered just the far-walking rules
(`action.rs (ActionPool::wave_wants)`), since the others test only what lies
next to the op and the previous pass changed nothing there; once a rule
applies to it the rest of its rules are tested as usual. The same limit as
for dead-removal waves applies: a rule reading two or more ops away without walking a web
can see a change the wave does not offer it, and `RulePropagateCopy`'s own
`kuna_globalstorekeep` refusal is one, since it reads the readers of the COPY's
input and walks the blocks after the store
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_globalstorekeep.rs
(declines)`). Neither mechanism ends a pool run with a full sweep: the run stops
at its first pass that changes nothing, which can be a wave. Such a rule is
caught by the schedule around oppool1, the only pool holding `RuleEarlyRemoval`
and `RulePropagateCopy`: the `stackstall` group repeats oppool1 while it
changed anything, and the first pass of every pool run is a full sweep (a wave
needs an earlier change in the same run), so the rule fires one stackstall
iteration later.

(kuna `deadcascade`, default 32) A wave is cheaper than a sweep but still
walks the whole function, and the far-walking rules still run on every op of
their opcodes, so a chain of a thousand links still costs a thousand passes.
Once one run of a pool has made N passes (`action.rs (ActionPool::apply)`
counts the passes since the run began and sets
`Funcdata::set_dead_cascade_now`), when
`RuleEarlyRemoval` removes a join (`MULTIEQUAL`) or a guard (`INDIRECT`), it
also removes the joins and guards behind the cursor that defined what that op
read and that nothing reads any more, and theirs in turn
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_deadcascade.rs`). They go
in the order the following passes would have removed them: one batch per
pass, each batch in sequence order; a definition that dies behind the op
removing it joins the next batch and one ahead of it the same batch. A
definition at or ahead of the cursor is left to the running pass, which
removes it when it gets there. Each removal is recorded for the waves like
any other, and the checks are `RuleEarlyRemoval`'s own
(`ruleaction_1.rs (RuleEarlyRemoval::removable)`). What changes is when a
removal happens relative to the other rules' tests: a rule that counts a
value's readers sees a dead reader gone passes earlier, and the Varnodes the
removals free are reused in another order. Cascading from the first pass of
every run (`deadcascade on`) changed the variable assignment of 346 of
68,488 corpus functions, and, through every kind of dead op, folded the two
paths' `v + 1` and `v + 100` of `cons` in the `rustabi` stage test into one
add after the join. So the cascade is held to joins and guards, whose chains
are the long ones (a guard per call, a join per merge point), and waits for a
run that has gone N passes, which is nearly always taking such chains apart;
the runs of ordinary functions end long before. With `deadcascade off` every
chain dies one link per pass, as upstream's does.

Three pools exist in the `decompile` tree
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`): **oppool1**, 141 registered rules, sits inside the
`stackstall` repeat-group in mainloop — the main simplification bag;
**oppool2**, 5 rules (`RulePushPtr`, `RuleStructOffset0`, `RulePtrArith`,
`RuleLoadVarnode`, `RuleStoreVarnode`), runs after block structuring in
mainloop's tail — the pointer-arithmetic and stack-variable forms that need
type recovery started and a stable block structure; and the **cleanup** pool,
22 rules, runs once-per-drive after fullloop exits — presentation-form
rewrites that must not perturb the analysis fixpoint. The architecture may
append CPU-specific rules to oppool1 (`universalaction.rs (build_universal_action)`
takes `extra_pool_rules`); the engine currently always passes an empty list
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(Architecture::build_action)`).

**Elements and address units.** (kuna) A `PTRADD` counts elements in address
units. In a space with words of 3 bytes an element of 4 aligned bytes is no
whole number of units, so `RulePtrArith` leaves the `INT_ADD`
(`decompiler/crates/kuna-decomp/src/substrate/addtreestate.rs (calc_subtype)`).
A rounded step would be undone by `RulePtraddUndo` and made again in each pass
of the main loop, without end. A member must also start at an addressable
byte. If the address points into a field that begins in the middle of a
word, keep the word offset after any valid array index, rather than making
and undoing a `PTRSUB` to the wrong byte.

`SplitDatatype` checks the pointer path on each side of a word-addressed
load, store or copy before splitting it. Every access, field displacement
and index step must be representable in whole words. If the step used by
the split would omit tail padding, the access stays whole. On CP1600,
splitting a word across two byte fields would read the first byte twice,
or write it twice.

**Binary64 sign-word operations.** (kuna) Before its commute logic,
`RuleConcatCommute` recognizes the exact binary64 sign-word idioms in
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_floatnegpiece.rs`.
`PIECE(FLOAT_NEG(SUBPIECE(x,4)), SUBPIECE(x,0))` becomes `FLOAT_NEG(x)`;
the corresponding `FLOAT_ABS` pattern becomes `FLOAT_ABS(x)`. Negating or
clearing the binary32 high word's sign bit changes exactly the binary64 sign
bit, without numerically converting the word. Both slices must be four bytes
at significant-value offsets four and zero, independent of memory byte order,
and must share the same eight-byte source typed as an eight-byte float.
Different sources, changed low slices, wider floats, incompatible types and
other unary operations decline. These are strict value-correctness repairs
with no inference option; they add no floating-status or exception model.

**One-destination switches.** `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_4.rs
(RuleSwitchSingle)` rewrites a BRANCHIND whose block has one out-edge and
whose recovered jump table is labelled into a BRANCH to the table's first
address, then drops the table and the structured-block graph so no `switch`
is emitted. `substrate/funcdata_block.rs (remove_jump_table)` also takes the
switch mark off the block, or the structurer would fold it as a switch with no
case and lose the conditions around it. A header warning (`Switch with 1 destination removed at <addr>`,
plus `: N cases all go to same destination` when every entry matches) is
added unless the table has one entry and the switch value is a constant
(`tests/stages/kuna-switchsingle.xml`). Unlike upstream, a one-entry table
over a computed value is left alone: kuna's table recovery can keep only the
entries its guards prove reachable, so a single kept entry is not proof that
the dispatch has one destination. This is a strict fix with no option: a
`switch` with one `default:` arm states a selection the code does not make.

**Carmel accumulator tests and delayed stores.**
On Carmel, `kuna_carmelzero.rs` tests the low 32 bits directly when a
40-bit accumulator shifts left eight places, passes through the signed
limiter and shifts arithmetically right eight places before a zero test.
Zero cannot overflow, and both limits remain nonzero after the right
shift. This changes only the comparison, not a saved result or flags.

Carmel can retire a DATA write at the start of the next iteration and
retire the final write after the loop. When the first iteration skips
retirement and every path out of the producing iteration reaches the
same word or ordered pair of writes before any other memory access or
call, `kuna_carmelstores.rs` prints the writes once, inside the loop.
The test uses the actual entry and back-edge values. An incoming write
or intervening load is not a license to assume an empty pipeline.

**Ordered floating-point condition negation.** The shared
`decompiler/crates/kuna-num/src/opcodes.rs (get_booleanflip)` table returns no
single-opcode complement for `FLOAT_LESS` or `FLOAT_LESSEQUAL`: when either
operand is NaN, both `a < b` and `b <= a` are false. Consequently
`Funcdata::op_normalize_flip` leaves the branch flip in place and
`RuleCondNegate` inserts an explicit `BOOL_NEGATE`; `RuleBoolNegate` cannot
fold it back into a swapped ordered comparison. This preserves SSE MINSS's
source selection on unordered and equal operands, including signed zero.
Floating equality and inequality remain complements. This correctness rule
applies regardless of `nanignore`, whose separate policy can still discard
explicit NaN tests; `nanignore none` preserves their semantics.

`kuna_floatnegation.rs (fold_guarded_negate)` preserves the compact ordered
form when the expression itself excludes unordered inputs:
`!(NAN(a) || NAN(b) || a <= b)` is exactly `b < a`. It requires a matching
NaN guard for each operand, or a constant the processor's float format proves
is not NaN. Same-width copies are followed when matching operands and proving
constants. A less-than plus matching equality can supply the `<=` term.
Missing or unrelated guards and extra boolean terms decline the fold. Only
the consumer changes, so shared comparisons retain their meaning. A CBRANCH
consuming the guarded expression receives a new complementary comparison and
flips its condition flag, preserving both branch destinations.
`RuleBoolNegate` applies this exact fold; `RuleIgnoreNan` also checks the
bounded boolean fan-out first, before dropping guards could hide the proof.
Thus ordinary UCOMISS conditions keep their ordered forms without granting
an unguarded MINSS comparison a false complement.

A guard matches an operand when both are the same value, or when both are
reads of one location by one instruction: two LOADs through one pointer, or
two not-yet-heritaged reads of one memory varnode, provided no op of that
instruction stores, calls, or writes the location. This is how
`comiss one(%rip),%xmm0` qualifies, since the SLEIGH `fucompe` macro reads its
memory operand once for each flag. A complement built from such an operand
is issued directly after the guarded comparison, so its fresh read sits at
the same instruction, and a free memory varnode never gains a second reader.

`RuleIgnoreNan` visits the guarded roots reachable from a NaN test outermost
first, so `CF || ZF` folds before the `CF` it reads. A root whose live readers
all consume it directly (a `setb`/`setbe` copy, a zero extension, an `sbb`
borrow, a multiply) is rewritten in place to the negated complement:
`NAN(a) || NAN(b) || a < b` becomes `!(b <= a)`, and with the matching
equality `!(b < a)`, true for unordered inputs exactly as the flag is.
Without this, the `nanignore compare` policy strips the guards and a `seta`
after `comiss` prints as `!(x < c) && x != c`, which is true for a NaN. A root
whose live readers combine it with other booleans (`&&`, `||`, `&`, `|`, `^`,
or a copy) is not rewritten in place here; the negated and branch folds above
still apply to it once those combinations are normalized. A root packed into a status word
(`zext(flag) << n`, the x87 `fnstsw` path) is also left alone; those bits are
only reassembled into a condition after the guards are gone, so x87
status-word compares keep the upstream approximation.

ARM `vcmp` with `vmrs` and AArch64 `fcmp` report the unordered case
differently. N is less-than, Z is equal, C is not-less-than, and V is
unordered (NZCV=0011). So `gt` (`!Z && N == V`) and `ge` are false for a NaN,
while `le` (`Z || N != V`), `lt` and `hi` are true for it. A NaN test there
enters through `==` or `!=` against N, not through an OR, so the guarded root
above never matches. When none of those folds applies,
`kuna_floatnegation.rs (fold_exact_conditions)` takes each outermost
one-byte boolean expression the NaN test feeds. Such an expression is built
from copies, `!`, `&&`, `||`, `^` and one-byte `&`, `|`, `^`, `==`, `!=`. The
fold names the two operands of the expression's first float comparison. Every
other comparison and NaN test in the expression must read those two values,
matched as above. It evaluates the expression for less, equal and greater,
and for each unordered case: either operand NaN, or both. An operand proved
to be a non-NaN constant is never NaN. All the unordered cases must agree. If
the four-row truth table is one comparison or its negation (`a < b`,
`a <= b`, `a == b`, `a != b` in either order, or `!` of an ordered one), the
expression's defining op becomes a copy or a negation of that comparison. The
comparison is issued after the leaf as above and marked exact. `b.le` then
prints `!(b < a)`, and `cset gt` prints `b < a`, never
`a != b && !(a < b)`, which a NaN makes true. The walk also follows the
flags through a status word: ARM32 packs them into FPSCR
(`zext(flag) << n`) and reads them back with shifts, masks and `SUBPIECE`,
and `nanignore` can strip the V test before Z is unpacked. So evaluation runs
over bit values, and `ZEXT`, `SUBPIECE`, `INT_NEGATE` and constant shifts are
followed too. The fold declines an expression that reads any other value or
contains no comparison. It also declines one whose readers pack it into a
status word, or combine it with other values, such as a flag byte built by
`|= 2`. A part folded alone there could disagree with a sibling NaN test that
`nanignore` still approximates. It also declines a table no single comparison
spells, such as an ordered not-equal or a bare unordered test. `nanignore`
keeps deciding those as before.

Every comparison these folds issue or rewrite carries the `kuna_exactfloat`
addlflag (`decompiler/crates/kuna-decomp/src/substrate/op.rs`). It already
decides the unordered case, so `RuleIgnoreNan`'s
`ignorenan_check_back_for_compare` refuses to treat it as a comparison that
protects a NaN test: an explicit `isnan(x) || x > c` or the `setnp`/`jp` of a
separate compare keeps its `NAN(x)` term beside the exact comparison instead
of being dropped against it. The mark survives op cloning (`CloneBlockOps::build_op_clone`, used when
`RuleConditionalMove` hoists a branch's comparison or a block is duplicated,
and `Funcdata::clone_op`). Dropping it was harmless while both sides were
approximated, because the two approximations cancelled; beside an exact
comparison it changes the value for a NaN.

On MIPS the comparison arm of `RuleIgnoreNan` does not run
(`ArchContext::nan_test_explicit`, `decompiler/crates/kuna-decomp/src/substrate/context.rs`).
The arm hides the parity test an x86 compiler adds to every `==`. A MIPS compare
decides the unordered case by itself, so a `c.un` comes from the source:
`isnan(x)`, `isfinite(x)` or `fpclassify`. Dropping it before
`c.ule x,max` sent a NaN down the finite path. The guarded folds above still
run, and `nanignore all` still removes every test.
The upstream rule set is ported across eight files in C++ definition order —
`ruleaction.cc` split at class boundaries. The map, by dominant theme (named
rules are representative, not exhaustive; a rule's registration row in
`universalaction.rs (universal_sched)` is the authority for its pool and
group):

| File | Theme | Representative rules |
|---|---|---|
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_1.rs` | dead-op pruning, term ordering, bit-mask algebra, SUBPIECE motion through phis/INDIRECTs | `RuleEarlyRemoval` (the all-opcode dead-op reaper, gated by §3.1's dead-definition gate), `RuleCollectTerms`, `RuleAndMask`/`RuleShiftBitops`, `RulePullsubMulti`/`RulePushMulti`, `RuleIntLessEqual` (§3.5 compareform), `RuleRangeMeld`, `RulePiece2Zext` |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_2.rs` | logical ops through extensions/pieces, double-op fusion, zext elimination | `RuleAndCommute`, `RuleAndCompare`, `RuleDoubleShift`, `RuleConcatShift`, `RuleLeftRight`, `RuleZextEliminate`, `RuleBooleanUndistribute`, `RuleFloatRange` |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_3.rs` | boolean normalization, phi/INDIRECT collapse, constant folding, reassociation | `RuleMultiCollapse`, `RuleIndirectCollapse`, `RuleCollapseConstants` (the OpBehavior constant evaluator), `RulePropagateCopy`, `RuleAddMultCollapse`, `RuleSborrow`, `RuleShift2Mult`, `RuleTrivialShift` (a zero count, a count past the width, and in kuna a zero operand with any count unless `kuna_zeroshift.rs (shows_prototype)` finds that the count may be an undeclared parameter or the result reaches an undeclared return) |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_4.rs` | the SUBPIECE/ZEXT/CONCAT commuting family, piece reassembly, stack-var promotion | `RuleSubCommute`, `RuleConcatZext`, `RuleSubCancel`, `RuleHumptyDumpty`/`RuleDumptyHump`, `RuleLoadVarnode`/`RuleStoreVarnode` (oppool2, group `stackvars`), `RuleSwitchSingle`, `RuleCondNegate` |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_5.rs` | comparisons against extremal constants, equation solving, the pointer-recovery trio | `RuleLess2Zero`, `RuleSLess2Zero`, `RuleEqual2Constant`, and oppool2's `RulePtrArith`/`RuleStructOffset0`/`RulePushPtr` (all no-ops until `ActionStartTypes` flips `has_type_recovery_started` — chapter 05 owns what they build) |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_6.rs` | pointer-op undo, division strength-reduction inversion, cleanup arithmetic | `RulePtraddUndo`/`RulePtrsubUndo`, `RuleDivOpt`/`RuleDivTermAdd`/`RuleSubNormal` (recover `/`, `%` from magic-number multiplies), cleanup-pool `RuleMultNegOne`/`RuleAddUnsigned`/`RuleSubRight`/`RulePieceStructure` |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_7.rs` | signed div/mod idioms, segments, pointer flow, predication, float compares | `RuleSignDiv2`, `RuleSignMod2nOpt`, `RuleModOpt`, `RuleSegment`, `RulePtrFlow`, `RuleConditionalMove` (group `conditionalexe`), `RuleFloatCast`, `RuleIgnoreNan` |
| `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_8.rs` | int↔float conversion recovery, bit-counting booleans, float sign ops, compare splitting | `RuleUnsigned2Float`, `RuleThreeWayCompare`, `RulePopcountBoolXor`, `RuleLzcountShiftBool`, `RuleFloatSign`, `RuleOrCompare`, `RuleFuncPtrEncoding`, `RulePiecePathology` (group `protorecovery`), cleanup-pool `RuleExpandLoad` |

`RuleSborrow` always folds the signed overflow bit of `x - x` to false
when both inputs are the same SSA value. Two reads of the same register
separated by a write need not be the same value.

`RulePiecePathology` keeps a function from returning bits a call left
undefined. A call whose prototype declares an output narrower than its register
writes only that output; the convention's `killedbycall` clobber of the rest
of the register is an INDIRECT creation. A RETURN reading the whole register
then reads `PIECE(clobber, call output)`, which ancestor realism accepts as a
solid value, so return recovery took the whole register: `int next_byte(FILE
*f) { return getc_unlocked(f); }` printed as returning `unsigned long`
because its refill path returns `int __uflow(FILE *)` in eax. The rule matches
a PIECE whose high input is an INDIRECT creation and whose low input is the
output of a CALL with a locked output, contiguous with it in the register. It
follows the concatenation forward through COPY, INDIRECT and MULTIEQUAL and
records the low input's size as the bytes consumed of every unlocked RETURN it
reaches (`FuncProto::set_return_bytes_consumed`), and of each argument slot of
an unlocked call whose inputs are settled (`set_input_bytes_consumed`). Dead
code then consumes only those bytes and sub-variable flow trims the RETURN to
the call's value, so the function returns `int`-width on every path. A path
that returns another call's result is narrowed with it: the RETURN pull traces
back into that call and narrows its output (`try_call_return_push`, below), so
a function that tail-calls a declared `int` on one path and an unlocked call on
another (readline's `rl_forward_char`, beside `int rl_forward_byte` and its
partner `rl_backward_char`) returns `int`, not `unsigned long` with
`return (unsigned int)rl_forward_byte(..)`. The partner narrows only if one of
its own paths returns a declared `int`: `rl_backward_char` tail-calls
`rl_backward_byte`, whose prototype nothing declares, so it keeps `unsigned
long`. Where
another path returns all of the register, which a function returning the
call's `int` unextended does only when it returns nothing (gnulib's `void
version_etc_arn` leaves an unrelated 8-byte value in rax on one path), the return
keeps its width and the call's path prints as the zero-extended `int`. Upstream
Ghidra also fires on a low input computed by any unary or binary op, and on a
high input that is a SUBPIECE of the function's own input or of a clobber.
Those arms are not ported: the upper half of an input register is a value the
function hands back (`mov eax,edi; rol ax,8; ret` keeps edi's high word), and a
copied pair, such as a big-endian `r3:r4` a function keeps across another
call, is concatenated while its output is still being recovered.

`RuleAndDistribute` (`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_1.rs`)
applies the distributive law to an `INT_AND` with an `INT_OR` input:
`(a | b) & c` becomes `(a & c) | (b & c)`, via two new `INT_AND` ops with fresh
unique outputs and the original op rewritten to the `INT_OR`. The guards are
the upstream ones (both OR inputs and the shared operand heritage-known, a
non-zero/non-full NZ mask, and the constant-operand triviality checks); the
rewrite body was previously a W3 `newUniqueOut` stub that returned 0 and now
runs. Completing it closes the PPC32 computed-LR case the pre-pass proves
internally but does not rewrite: `(a0 | 3) & 3` distributes to `(a0 & 3) | 3`,
which `RuleOrCollapse` folds to 3, so the computed transfer specializes to
`return 7` rather than remaining a single-case switch with no fall-through
return; `ppc32_computed_lr` compiles the emitted C with
`-Werror=return-type`. A distribution that only regrouped a frame rounding
(`(x | 0x40) & 0xfffffffffffffe40` to `(x & mask) | 0x40`, equal because
`0x40` is a subset of the mask) keeps the value and the frame reference; the
`kuna-stackalignbuf` `part_test` pin records that distributed form. Where a
compiler keeps one mask over an OR of bit fields, the mask is dropped from the
fields it does not change and joins the mask of the one it does
(`tests/stages/kuna-anddistribute.xml`).

`RuleAndMask` and `RuleHighOrderAnd` drop an `INT_AND` whose mask clears
only bits its input already has clear, and fold `(V + c) & mask` into
`V + (c & mask)` when `V` is aligned; the OR rules fold `(V + c) | k` into an
add the same way. Upstream gave the stack pointer at entry a non-zero mask
with its low byte clear, so any stack address rounded to 256 bytes or less
folded into a frame offset. The stack pointer at entry is instead aligned to
what the target guarantees
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_framealign.rs
(entry_alignment)`): the widest stack-slot alignment of the default
prototype model's inputs (8 on x86-64, 4 on i386 and SuperH, 1 on AVR and on
targets with no stack slots, such as the 6502 and 6809), never more than 8 or
twice the pointer width, except where the compilers keep another alignment at
every call than the slots say (`abi_stack_align`): 16 on AArch64, PowerPC,
RISC-V, LoongArch and 64-bit MIPS, 8 on ARM, 32-bit MIPS and SPARC, 2 on the
word-aligned 68000. That is what a compiler relies on when it addresses the
second word of an 8-byte frame slot as `(fp - 0x20) | 4`, as clang does on
SPARC, or rounds an `alloca` pointer to 8 on ARM. The 256-byte reading is kept
only for an AND that realigns the frame (`kuna_framealign.rs
(and_operand_nz_mask)`): everything after it is addressed from the realigned
pointer, so the frame's offsets still name the same objects. Right after the
first heritage pass, while each register write is still its own value,
`kuna_framealign.rs (record)` lists the instructions whose AND result becomes
the stack pointer, directly (`and rsp,-0x40` in a prologue, `and esp,-0x10` in
an i386 `main`, `bfc sp,#0,#6` on ARM) or through copies and constant offsets
(Thumb-2's `mov r4,sp; bfc r4,#0,#6; mov sp,r4`, clang-cl's `mov edi,esp;
and edi,-16; mov esp,edi`), or on x86 becomes the frame pointer
(`frame_register`), through which MSVC addresses an over-aligned frame
(`lea rbp,[rsp+0x40]; and rbp,-0x20`). An AND of the stack pointer's own low
bits also realigns when constant offsets and negations take the result off
the stack pointer and the difference becomes the stack pointer
(`drops_low_bits`). That is PowerPC's `rlwinm r0,r1,0,26,31; subfic
r0,r0,-0xc0; stwux r1,r1,r0`, whose rotate by 0 and computed mask are seen
through (`unrotated`, `known`). Later passes no longer see those copies. A function that realigns its frame reads the stack pointer at
entry as 256-aligned throughout (`frame_realigned`), so an `alloca` or a
bit-field index off the realigned pointer agrees with the realignment. In
any other function, a rounding of a stack address goes through
`kuna_framealign.rs (fold_frame_and)`. x86-64 calls with the stack pointer
16-aligned and pushes 8 bytes, and gcc's i386 model 4 (`entry_push`), so a
rounding to 16 or less folds exactly from `entry + push` as a multiple of 16:
gcc's constant `alloca(16)` as `lea rbx,[rsp+0xf]; and rbx,-16` lands on
`entry - 0x38` where upstream said `entry - 0x30`, and i386's
`lea eax,[esp+0x1f]; and eax,-16` 0x2c below entry lands on `entry - 0x1c`.
The residue holds only where a call enters the function (`call_entered`):
a direct call (`E8 rel32`) in the image's code targets it, or a symbol of
the image's own table starts it, other than gcc's `f.cold` part, or it opens
a frame (`opens_frame`), and its entry lies inside no other function the
symbol table sizes. The calls and symbols are read once per image. An entry
strictly inside an `.eh_frame` FDE, such as a label given to
`--define-function`, takes the stack the FDE states there instead
(`StatedStack`, read on first use by
`decompiler/crates/kuna-analysis/src/loader/kuna_ehstack.rs`), and only a
direct call outranks it: a call's stack when the canonical frame address is
the stack pointer plus `push` modulo 16, the body's when it is the stack
pointer plus another offset. A frame address the FDE states through the frame
register or an expression, instructions that do not parse or evaluate (gimli
also refuses more than four nested `remember_state`), and the FDE of the
image entry, which the kernel enters without a call, state nothing, and the
rule below applies. A stack-pointer offset of 8 or 12 modulo 16 on i386 reads
as the body's, though the table fixes that residue too. gcc's shrink-wrapped prologue
after an early exit (`test ecx,ecx; jne L; ret; L: push r15; push r14` in
bash's `ignore_glob_matches`) is at the call's stack, while the same two
pushes at a label that passes an 8-argument call's stack arguments are at the
body's. Without the table the symbol extents take the first for the body's,
and a stripped image takes the second for a call's. Opening
a frame means `push rbp; mov rbp,rsp` (`push ebp; mov ebp,esp` on i386), or
on x86-64 two pushes of registers the callee saves, as the entry of a
function a tail call or a pointer reaches does. A block only a jump enters
(glibc's lock slow paths, gcc's cold block given to `--define-function`) has
the stack its body keeps, 16-aligned at the body's calls, and reads as
upstream did up to 16 bytes, in its stack pointer's mask too
(`input_alignment`). That includes a label inside a sized function that
pushes stack arguments or opens a frame of its own. It also includes a
function whose stack pointer takes the frame register's entry value
(`inherits_frame`, recorded beside the realignments): a `leave` or
`lea rsp,[rbp-0x20]` that restores a frame the code did not open, as in a
block that a function symbol names but only a jump inside a frame reaches.
An image that names no symbols and no code ranges, such as an XML test
image, reads every function as called unless it inherits a frame. i386 Windows code keeps only 4-byte alignment, and Go code
only pointer alignment, so neither has a residue. An
over-aligned object at a constant frame offset (`_Alignas(32)` on AArch64 or
Thumb gcc, which reserve 31 spare bytes and round a pointer into them, up to
128 bytes) folds as upstream read it: wherever the entry stack pointer lies,
the rounded pointer starts inside the spare bytes, so the object is a frame
variable of its own size. Keeping the mask there printed a smaller local at
the unrounded address that the object ran past. A pad that rounds a stack
address up, `-(sp + c) & 0xf` (`frame_pad`), folds only where the ABI fixes
its bits: to no more than the entry alignment, and on x86 in a function a
call enters, also when MSVC computes it in a 32-bit register. Every other
use of a stack address's low bits keeps them as upstream did, because a
constant there would be false. That covers a wider pad, the bits subtracted
to round down (`x - (x & 0x3f)`), an alignment test, MIPS `swl`/`swr` byte
lanes, i386 `aaa` junk code and a realigned frame. gcc's
`return (uintptr_t)buf & 31;` printed `return 8;` from a 32-aligned
reading of the frame, while the machine gives 0 or 16. A buffer
rounded up inside the frame by a runtime size while the stack pointer stays
unaligned, as U-Boot's `ALLOC_CACHE_ALIGN_BUFFER` does with
`(sp - n + 0x3f) & ~0x3f` into a general register, keeps its mask: it used to
print as `&Stack0 - n`, which is the machine's address only when the entry
stack pointer is a multiple of 64. It now prints the rounding:
`(uint8)&((char *)__builtin_dwarf_cfa() + 0x1f)[-n] & 0xffffffffffffffc0`.
The realigned reading keeps every load and store consistent, since the frame
below the realigned pointer and the one above the entry pointer never
overlap, and keeps the order of any two addresses taken from them, so a
comparison or a merge of the two (gcc's `va_arg` choosing between the
register save area and the caller's frame) keeps its meaning. It gives a
false constant only to a difference of the two stack pointers: `push rbp;
mov rbp,rsp; and rsp,-32; sub rsp,32; mov rax,rbp; sub rax,rsp` printed
`return 0x38;`, where the machine gives 0x20 or 0x30 by the entry stack
pointer. So the realigning ANDs keep their masks when an
`INT_SUB` takes the entry and the realigned stack pointer, each as the value
of the stack-pointer or the frame register (`subtracts_bases`). A difference
of two addresses inside the frames, such as `(char *)&a - loc`, prints as a
difference of the two objects and keeps the realigned frame.

(kuna) **Known bits of a collected sum.** `RuleCollectTerms` moves a term into an inner
addition, whose output then has another value under the known zero bits of the old one:
`v += (f + v) << 7; h[v & 3]` indexed element 0. The masks of the partial sums are
computed again (`ruleaction_1.rs (refresh_partial_sums)`).
`kuna-cli/tests/collected_terms_cli.rs` pins it.

`RuleMultiCollapse` keeps its operand traversal, marked-output list and
temporary rewrite operands in local inline scratch. Wide or deeply nested
phis can spill to owned buffers without changing visit order. Both success and
failure clear the same marks, and successful rewriting iterates copied IDs
directly. The traversal list is read in place: each entry is one
`MULTIEQUAL`'s run of input slots, in the order upstream appends that op's
inputs, so a walk that stops early has not copied the inputs of every
`MULTIEQUAL` it expanded first. Nothing writes an input during the walk, so a
slot read when the walk reaches it holds the value upstream copied.

The rule is the one stateful member of oppool1: a walk that fails records a
witness for its op, the input slots leading from the op to the non-matching
branch it stopped at
(`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_3.rs
(RuleMultiCollapse::fails_again)`). The next application derives the defining
branch as the walk would (the first input no `MULTIEQUAL` writes, else the first
unmarked input) and replays the witness. One scan remembers that fallback,
excluding the output itself and already marked branches, while looking for a
non-phi input. The full walk uses the same defining branch. When every link is still an input the
walk would expand (unmarked, not the op's own output, not the defining branch,
not functionally equal to it, and written by the `MULTIEQUAL` the next link
names) and the last slot still holds a branch that matches nothing, the walk
would reach that branch, and an earlier stop is a failure too. The rule
answers "no change" without walking. Any other outcome walks, and records a
new witness if the walk fails. The replay comes before the heritage test, whose
failure is also "no change". Witnesses belong to the rule instance and are
dropped when its pool resets, and the reset cuts the table back to room for
1,024 (`ruleaction_3.rs (WITNESSES_KEPT)`): the rule lives as long as the
program, and a cleared table keeps its capacity, so the largest function's
table would otherwise stay allocated for the rest of a batch (40 MB after
4,000 functions of serde-hkx's `hkxc.exe`). On a dispatch loop, where each handler's joins
take one input per dispatch site, most applications in a sweep repeat a failed
walk over a web nothing has edited since. On CPython 3.11's
`_PyEval_EvalFrameDefault` (joins of about 190 inputs), one pass applies the
rule 17.2 million times. Upstream's walk appends 35 billion entries and reads
17.7 billion of them. With witnesses, 16.97 million applications answer from a
witness and 223 thousand walk. The collapses are the same 15,113.

`RulePullsubIndirect`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_1.rs (RulePullsubIndirect)`)
narrows an INDIRECT whose readers are all SUBPIECEs to the bytes they use, from
the lowest used byte to the highest. The new output piece starts at the lowest
used byte, and kuna slices the piece of the INDIRECT's input at that same byte,
as `RulePullsubMulti` does. Upstream slices the input at the offset of whichever
SUBPIECE triggered the rule, so when another reader uses a lower byte the input
piece holds the wrong bytes; on a big-endian space it also sits below the
original storage, and the emitted C copies a value that does not exist into the
read bytes. The stack STORE guards of §3.1 (`stackstoreguard`) are the common
source of such INDIRECTs: two direct byte reads of an initialized buffer after
an indexed byte store.

The rule leaves a stack STORE INDIRECT whole when one
of its SUBPIECE readers reads more than one byte (a SUBPIECE that only feeds
another INDIRECT, left behind by an earlier narrowing, does not count). The
narrowed piece would be a separate stack location from the slot the store
indexes, so the variable map would declare it as its own local: the read would
no longer see the store, and the store's base would become an address-only
local declared at pointer width and printed with that stride
(`long v1; (&v1)[i & 3] = j; return v2;`). Kept whole, the read stays a piece
of the slot the store indexes (`unsigned int v1; ((char *)&v1)[i] = j; return
v1._1_2_;`). Byte readers still narrow, because a byte piece maps as an element
of the byte array the store indexes. The check is `keeps_store_indirect_whole`
in `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_stackstoreguard.rs`.
Keeping the slot whole does not by itself make the slot, its neighbours and the
read one local; the stack layout decides that, and it maps
every slot a bounded store may reach as one array and does not end an open range
inside a slot it absorbed (chapter 06, §6.2, "An indexed store's slots are one
local").

The pointer/division family in `ruleaction_6.rs` resolves opcode changes through
the canonical `TypeOp` table and applies them with `Funcdata::op_set_opcode`.
That mutation is infallible; its helper returns no `Result`, so rules do not
carry unreachable failure branches around it. Fresh unique outputs use
`Funcdata::new_unique_out` directly and retain their allocation-error handling.
These ownership changes do not alter rule guards, opcode flags, or rewrite order.

The boolean/arithmetic and bit-piece families in `ruleaction_3.rs` and
`ruleaction_4.rs` also allocate unique outputs through `Funcdata::new_unique_out`.
New outputs therefore receive high variables when high-level state is enabled,
including public rule calls after that transition, and matching lane-storage
records while lane collection is active. Rule matching and graph-edit order are
unchanged. Addressed outputs in `ruleaction_4.rs` likewise use
`Funcdata::new_varnode_out`: store promotion and extension shortening retain
the shared factory's high-variable, lane-storage and scope-property bookkeeping.
Shortening still adjusts the address for endianness and unsets the prior output
before allocating its replacement. Output reassignment uses
`Funcdata::op_set_output`, preserving old-definition unlinking and the bank's
reader-replacement callback. The shared property update supplies missing covers
in high-level state and marks high-variable cover information dirty. This also
applies when `RuleSubZext` turns a middle truncation, with or without a following
shift, into a full-width shift and mask.

For the 64-bit unsigned divide-by-three reciprocal, GCC can share one wide
multiply between the quotient and remainder. After `RuleDivOpt` recovers
`x / 3`, the sibling `(high64(x * 0xaaaaaaaaaaaaaaab) & ~1)` is exactly twice
that quotient. `RuleDivOpt` substitutes `(x / 3) * 2` only when the same
`x / 3` node precedes it in the same basic block; the ordinary term collection
and `RuleModOpt` rules can then recover `x % 3`. Other masks, reciprocals, widths, wide divisions, and
multiply-without-a-matching-quotient forms are declined.

A signed division by a power of two rounds toward zero by adding `2^n - 1` to
a negative dividend before the arithmetic shift. When the compiler makes that
add conditional — gcc's `lea 7(%rax),%rdx; test %rax,%rax; cmovs %rdx,%rax;
sar $3,%rax` at -O0, the `cmovns` form gcc and clang use at -O2, ARM gcc's
`it lt; addlt` or a `blt` to an out-of-line `add` — the shift reads a
MULTIEQUAL of `x` and `x + (2^n - 1)` at the join of a branch on the sign of
`x`, which printed as `if (x < 0) x += 2^n - 1; ... x >> n`. `RuleDivOpt`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_sdivpow2.rs`) recognizes
that join when all of these hold: it has two inputs, the same root plus two
constants that differ by `2^n - 1` (so `(bytes + 512) / 1024`, whose offset gcc
folds into both values, divides `bytes + 512`); `n` is at most `8 * size - 2`,
the largest power whose divisor is positive at the operand's size; each input
arrives over a different out edge of one CBRANCH block, directly or through a
block on that edge alone; the branch tests exactly the sign of the dividend
(`x s< 0`, `x s<= -1`, `-1 s< x` or `0 s<= x`, or the BOOL_NEGATE of one, read
through the branch's boolean flip); and the add's edge is the one taken when
the dividend is negative. Each read of the join that is a function of the
quotient is then rewritten where it stands: `M s>> n` becomes
`INT_SDIV(x, 2^n)`; so does `M >> n` when every read of its result truncates it
to at most `8 * size - n` bits, where the logical and the arithmetic shift
agree; byte `n / 8` of the join becomes the low bytes of a new
`INT_SDIV(x, 2^n)`; and `M & -2^n` becomes that quotient times `2^n`. Every
rewrite computes the binary's value for every input, the most negative one
included, so it is not an option. Once no read of the join is left, dead-code
removal deletes it and the add, and the `deadcontrolflow` actions remove the
emptied arm and the branch. A read of another kind (an unsigned comparison of
the join, a shift by another amount) keeps the join and its branch. A join of
one byte of each arm (`mov %ah` after which `%eax` stays live) and `abs` are
not recognized.

(kuna) `RuleDivOpt` divides no signed value by more than its type holds. The rounding term of
`x / 43200` is the sign of `x * 0xc22e4507`, which printed as `x / -0x57400000`.
`kuna-cli/tests/sign_of_product_cli.rs` pins it.

(kuna) `V + (V * m >> 32)`, the 33-bit reciprocal that `RuleDivTermAdd` and `RuleDivTermAdd2`
form, needs one bit more than the 64-bit product has. It is right as a step to the division that
`RuleDivOpt` makes of it, so it is formed only where that rule can match every reader, or where no
value of `V` reaches the carry (`loses_carry`). `RuleDivOpt` takes no arithmetic shift of an
unsigned product, and `RuleSignShift` makes one where only the top bit is read: `x / 25 >> 11` of an
`unsigned short` lost that bit. `kuna-cli/tests/lost_carry_cli.rs` and
`kuna-cli/tests/reciprocal_carry_cli.rs` pin it.

ARM gcc computes the signed remainder `x % 2^n` the same way, without a shift:
`rsbs r3,r0,#0; and r0,r0,#m; and r3,r3,#m; it pl; rsbpl r0,r3,#0` with
`m = 2^n - 1`, so the remainder is a MULTIEQUAL of `x & m` and `-(-x & m)` at
the join of a branch on the sign of `-x`, which printed as `t = -x; r = x & m;
if (0 <= t) r = -(t & m);`. `RuleMultiCollapse`, which the analysis pool
already offers every MULTIEQUAL, first tries
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_smodpow2.rs`, which turns
that MULTIEQUAL into `INT_SREM(x, 2^n)` when all of these hold: it has two inputs of
one size, one `x & m` and the other the negation (INT_2COMP, or a multiply by
-1) of `t & m` for the same `m`; `m` is `2^n - 1` with `n` at most
`8 * size - 2`; each input arrives over a different out edge of one CBRANCH
block, directly or through a block on that edge alone; the branch tests the
sign of `x` or of `-x` (`s < 0`, `s < 1`, `s <= 0`, `s <= -1` or their
reverses, or the BOOL_NEGATE of one, read through the boolean flip); the
dividend is the value the test reads, or the operand of the negation it reads,
so it reaches the join; `t` is `-x` (that negation, or another of a value equal
to `x`); and the negated arm is the one taken when `x` is negative. `x & m` is
the remainder for every `x >= 0` and `-(-x & m)` for every `x <= 0`; at the
most negative `x` both are 0, as the remainder is, so whichever way the test
decides 0 and the most negative value the result is the binary's, and the rule
is not an option. Dead-code and empty-block removal then delete the masks, the
negations and the branch. A mask that differs between the arms, or a negate
taken when `x` is positive, keeps the branch. When the masks read the low
bytes of a wider `x` and `-x` (a `char` or `short` stored from the remainder of
an `int` sum, after the truncation has been pushed into the arms), the
MULTIEQUAL becomes those low bytes (SUBPIECE) of a new `INT_SREM(x, 2^n)`;
truncation commutes with the mask and the negation, so this is exact too.

The cleanup pool's `RuleExpandLoad` is upstream's rewrite of a LOAD narrower
than its pointer's pointee into a LOAD of the whole pointee, with the loaded
bytes taken back out either as the least-significant truncation or inside the
`(V & C) == D` compares that are the load's only uses. Both forms read bytes the
program never reads, and a program may pass an object that ends at the last
byte it reads. A record parameter whose 4-byte field at `+8` is read whole on
one path and by its low two bytes (`movzwl 8(%rdi)`) on another printed the
second read as `(unsigned short)a0->field_0x8`, and a byte test of `+9` as
`(a0->field_0x8 & 0x2000) != 0`; compiled, each reads four bytes and faults
when the caller's object ends at `+10` at the end of a page. The same held for a
2-byte read at `+4` through a pointer a callee reads as `unsigned int *`
(`(unsigned short)a0[1]`), for the low half of the `long` one past a walk
(`(int)a0[a1]`), and for a masked byte of an 8-byte element (`(q[1] & 0x30) !=
0x10`).

kuna never takes the truncation form: the read prints at its own width and
offset, `*(unsigned short *)&a0->field_0x8`, with the one cast the truncation
had. The AND form is taken only when the widened pointer is a field of a record
or union that a declaration laid out -- DWARF, a parsed header, a libc layout --
and not one `structsynth` minted, and only when that pointer reaches a Varnode
whose type is locked (a declared prototype's parameter, a declared global)
through pointer arithmetic, copies and casts alone
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_narrowload.rs (widens_into_declared_field)`).
There the declaration attests the whole field, and the compare can name the
field's own enum constants, `(p->flagfield & (HIGH_2|HIGH_1)) != 0`, which a
byte of the field cannot; that is what `enum.xml` #4 pins. The rewrite widens
the whole test, not only its constants: each AND gets a fresh output of the
field's size and the compare reads it, where upstream kept the AND's narrow
output (`AL:1 = u:4 & #0x3000:4`), an op whose output is narrower than its
inputs that a reader trusting op sizes cannot evaluate. A bare pointer's
target is attested only at the bytes the program reads, even when the pointer
is declared, and a synthesized record attests only the accesses it was built
from, so both keep the narrow read,
`((unsigned char *)&a0->field_0x8)[1] & 0x20`. So does a declared record that a
call returns, that a loop's phi carries, or whose pointer is read out of
memory: its type comes from propagation, not from a declaration of that
pointer, and `(src(k)->flags & 0x8100) == 0x8000` for a byte test of a 10-byte
object at a page end faults. A STORE was never widened:
`TypeOpStore::getInputCast` casts the pointer of a store narrower than its
pointee.

Over the 45 castbench binaries (stripped) the rule fired at 82 loads in 30
functions (852 in 276 with `elemptr` off, which had kept an inferred pointee's
loads narrow); it now fires at none, and the datatest corpus does not move. On
18 DWARF builds (coreutils, findutils, grep, tar, iproute2, gzip, diffutils,
bzip2, shadow; tar, grep and ip at O2 and O2-noinline) the truncation form fired
at 177 loads and now at none; the AND form still fires at 182 loads in 81
functions, exactly the loads it widened before. Those are the residual: a
declared record's field reached from a declared parameter or global, such as a
DWARF-typed `r` in `(r->flags & 0x81) == 0x80`. The printed C reads the
whole declared field there, which faults only for an object shorter than its
declared type. `kuna-narrowload.xml` pins the narrow spellings, the declared
parameter's whole-field compare, and the narrow read through a call's result
and a loop's phi. `decompile_all_cli.rs`'s
`a_narrow_read_round_trips_through_the_printed_c` and
`a_narrow_read_of_a_declared_record_round_trips_through_the_printed_c` (the
`-g` builds) run the printed functions on objects that end at a page boundary.
`kuna-tiedphitrim.xml` #13/#14 and `structsynth-locals.xml` #2 pin the narrow
spelling of a 4-byte field read through an inferred `int8 *`.

Under `namestyle angr`, copy propagation also preserves the eliminated
destination's machine storage on the unchanged source value, except for a
register copy used only to supply outgoing call arguments. These per-function
facts are diagnostics only: arithmetic operands and a load's address never
become the result's storage. Same-width replacement and cloning carry the facts;
dead Varnodes and a cleared function release them. P9 uses them to annotate a
local even when a SLEIGH temporary's copy into a register has disappeared.
An outgoing-argument transport proof survives removal of its readers, but a
different definition assigned to the same Varnode clears that proof.
Retained source facts identify their machine write. If stack heritage later
reveals that a load was an outgoing reload of an existing local, its register
fact can be withdrawn without removing a different write to that register.

**Preserving memory-loaded global stores** (always on;
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_globalcallstore.rs`).
A persistent store keeps its COPY instead of propagating a LOAD input into
its sole marker use at the same address and width. Without the COPY, forced
variable merging can place the assignment at an earlier load. In stack-reload
cases, this can move a write before a call that observes the old global; a
later call INDIRECT or loop MULTIEQUAL exposes the issue. For non-folding
vector loads, retaining the COPY captures lane reads before stores to
overlapping source memory. The predicate is rechecked on each visit; folding
to a non-LOAD source releases this refusal to the existing rules. The
computed-value reload control preserves the call-before-write order even
without the refusal.
Ordinary or shared readers and non-LOAD inputs retain their existing handling.
A kept COPY prints its single-use LOAD inline at the store unless
`kuna_loadorder` keeps the load's own variable because it is live across a
store to a global it may read, and that check runs only at
`option indexaliasguard global`. The refusal therefore applies only at that
level (the default); at `off`, `load` or `full` it would print
`gj = 0; gi = *a0;` for a load the binary makes before the store to `gj`.
No new purity assumption is made.

The typed global field store rule (always on) keeps a typed global COPY spanning structure
fields or an array-typed global view, including a complete global array,
attached to its memory destination when read by a MULTIEQUAL or
INDIRECT marker.
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_globalfieldstore.rs`
keeps marker inputs attached to persistent `TYPE_PARTIALSTRUCT` and
`TYPE_ARRAY` COPY outputs. Replacing that output with its register source can
leave datatype splitting with register pieces that print as local assignments
or scalar assignments to the complete structure, removing the original global
field writes from emitted C. Scalar stores, complete structure values,
ordinary readers, and nonpersistent aggregate values retain the existing
propagation rules. The guard uses the view type known before propagation. A source defined directly by LOAD
requires `indexaliasguard global`, the level that preserves its read before
aliasing writes when the COPY prints that source inline. OFF restores legacy
propagation, including correct outputs whose storage comments or variable
merging the retained COPY also changes. The option is enabled in every mode;
existing type and memory-order guards remain in force.

Copy propagation preserves the storage homes of equivalent values in first-seen
order. Homes at the same address remain distinct when their widths or write
sites differ. A temporary membership index accelerates large merges without
changing the order or contents of the retained homes.

**Keeping a frame store that only a marker still reads** (always on).
`RulePropagateCopy` rewrites a reader of a `COPY` output to read the
`COPY`'s input instead. When the reader is an ordinary op that is pure gain: the
value is the same, and the `COPY` stays alive for whoever else reads its
location. When the reader is a **marker** — an `INDIRECT` guarding an
address-tied range across a call (§3.1), or a `MULTIEQUAL` at a join — it is
not, because markers never print. Once the marker has swallowed the last
remaining reader, an address-tied `COPY` has no descendants at all and is reaped
as dead, and with it goes the only statement that said where the location's
value came from. `Merge` normally conceals that (chapter 06): it merges the
source's HighVariable into the tied location's, so both print under one name and
the store reads as an assignment to that name. When the merge is DECLINED —
covers intersect — nothing repairs it, and the local's last printed assignment
is whatever preceded the store, typically its initialiser. Upstream already
refuses the propagation when the `COPY` output is `addrforce` ("don't propagate
if we are keeping the `COPY` anyway"), but `addrforce` is set only on heritage's
own guard outputs (§3.1), never on an ordinary frame store. kuna widens that
refusal by one case: the marker is about to take the **last** reader of a
non-`persist` address-tied `COPY` whose input is not itself address-tied and
whose value comes from a call — a `CALL`/`CALLIND`/`CALLOTHER` output, or the
`INDIRECT` that carries the return register across the call site before chapter
04's output promotion rewrites it. Propagating there buys nothing, since the
marker is invisible either way, and costs the store. Every other propagation is
untouched, including into a marker that is not the last reader, out of a
constant, out of a same-location copy, and into any marker over a `persist`
global — a global already has heritage's persist `RETURN-COPY` (§3.1) keeping
its last store printed, so the brake has nothing to add there.

**Keeping a retyped local out of its readers** (a strict fix, no option). A
`type` directive that retypes a printed pointer local to a pointer to a record
is replayed by locking the new type on the local's own definitions before type
inference (chapter 06, `decompiler/crates/kuna-decomp/src/p6_variables/kuna_stablenames.rs
(lock_retyped)`). Inference can then re-lay the frame the pointer points into,
and `RulePtrsubUndo` folds the old frame offset into a new `INT_ADD`, turning
the local's definition into a `COPY` of it. Propagated, that `COPY` handed its
input to every reader and left the local with no instance: on ARM32 and
PowerPC32 a register holding `&frame[1]` and retyped to `struct Probe *` printed
`consume(&v4)` four times over the new `Probe v4`, and the directive was refused
as `nothing is declared as \`v1\` after it`. `RulePropagateCopy` leaves a `COPY`
whose output is a definition the lock matched, still carrying the replayed type
itself
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stablenames.rs (is_retyped_definition)`),
as it leaves the type-locked pointer of an isolated Symbol, so the local keeps
its readers and prints `v1 = &v4; consume(v1);`. Another varnode locked to the
same type is not one of them and propagates as before. A run without such a directive
locks nothing and is unchanged.

**Keeping a pointer stored to a global out of the global's markers**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_pointeestorekeep.rs
(declines)`, a strict fix, no option, issue #767). When a register value is
stored to a persistent global and the value is also used as an address (the
address of a `LOAD` or `STORE`, or the base of a `PTRADD` or `PTRSUB`, directly
or through the `+` and `-` that offset it, following the `COPY`s, `INDIRECT`s
and `MULTIEQUAL`s that carry it unchanged), `RulePropagateCopy` leaves the
store's `COPY` as the input of the global's marker (a call's `INDIRECT`, a join's
`MULTIEQUAL`) and of a `COPY` into the same global. Without that the `COPY`
dies, chapter 06's forced marker merge joins the value with the global, and
`gc = q; x = q[1] + q[2]; touch();` printed `gc = &a0[a1]; v1 = gc[2];`: a
dereference in the pointee type of a global kuna never declares. The walk runs
before types exist, when `q + 1` is still an integer add, so every add on the way
to an address counts; after 256 varnodes it answers yes. Two stores keep
upstream's propagation. A value that is only the global read back through
`COPY`s, `INDIRECT`s and `MULTIEQUAL`s prints as the global because it is the
global. And when an earlier value of the global is still read after the store,
directly or through a copy into a register, the forced merge keeps the value
apart by trimming anyway, while keeping the store in place would make chapter 06
copy that earlier value at its definition, possibly above a pointer store that
changes the global (dash's `set_curjob` unlinks the list head through such a
pointer and then reads the head again). An earlier value also counts as read
after the store when the global's own `MULTIEQUAL` reads it on an edge from a
block the store dominates, or an `INDIRECT` after the store reads it
(`(old_value_read_after)`). Heritage never builds that; it is what remains when a
pointer `STORE` becomes the global's `COPY` after the global's heritage, and
keeping the store there made Merge restore the earlier value with copies (a
flex scanner's `yylex` at `-O2`).

The same function covers the loads the binary makes. Any other reader of the
global's `COPY` output is a load of the global after the store (`-O0` reloads a
global for every use). When heritage puts no `INDIRECT` on a global at a
pointer `STORE` (`indexaliasguard load`, or a function past the STORE guard's
budget) that load reads the `COPY` even
when a `STORE` between them may have changed the global, and rewritten to read
the stored value it prints the register where the binary reads memory: once the
value is kept apart from the global, `gi = q; x = q[2]; *pp = p; return gi[1] + x;`
printed `return v2 + v1[1];`, which returns 72 instead of 52 when `pp` points at
`gi`. So when the stored value is used as an address, `RulePropagateCopy` leaves
a load reading the global when a `STORE`, or a call heritage gave no `INDIRECT`
on the global, lies on a path from the store to the load (`(written_between)`,
walked backward from the load; past 2048 operations, or at a block the store
does not reach, the answer is yes), whether or not the load is used as an
address: `*a2 = a0; return v1 + gi[1];` at `-O0` and `-O2`, and
`*a2 = a0; return (gd - a0) + (long)v2;` for a load that is subtracted. Only a
store whose earlier value the global's own marker carries past it
(`(old_value_read_after)`, above) keeps upstream's propagation of its loads; an earlier
value read after the store through a register does not, so
`old = gi; gi = q; ... *pp = p; return gi[1] + x + old[0];` keeps its load.
`RulePushMulti` leaves a global's `MULTIEQUAL` in place when one of its inputs
is a store kept for the global's markers (`(keeps_join)`), rather than replace
it with an existing join of the stored values: at `-O0`,
`if (c) { q = p + k; gi = q; } else { q = p + k + 1; gi = q; }` stores a frame
variable's value in both arms, and the replacement made the load after
`*pp = p` read the frame variable. A register copy of
such a load is the same read: `RulePropagateCopy` does not put the global back
into a reader of the copy when a write lies between the copy and the reader, and
chapter 06 keeps the copy as its own variable, so
`r = gi; *pp2 = p + 1; return r[1];` keeps `r` where the binary loads it rather
than reading `gi` after the second store.

(kuna) `RulePushMulti` can hand the readers of the values it merges to a `MULTIEQUAL` that exists
already, and `RuleMultiCollapse`, `RulePullsubMulti` and `RulePullsubIndirect` hand new readers to an
existing op the same way. That value is from then on read for all that the replaced value was read for
(`funcdata_op.rs (Funcdata::join_consume)`, `ruleaction_1.rs (reuse_subpiece)`). Without that,
`v % 10` read a value of which only the low five bits had been used so far, and as those are zero,
the whole value was taken for zero. `kuna-cli/tests/new_reader_cli.rs` pins it.

These questions are asked again every time the rule pool visits a reader
(issue #818). One search for an earlier value read after the store first sets
aside every value of the global written at or after the store. Each of those
questions walks up the dominator tree plainly for eight blocks
(`decompiler/crates/kuna-decomp/src/substrate/block.rs
(BlockGraph::dominates_within)`), and only a walk still going after that asks
one memo for the store's block (`block.rs (BlockGraph::dominates_memo)`), which
keeps the answer for every block it passes, so a long chain of blocks below the
store is climbed once rather than once per value, and a short walk pays nothing
for the memo. Only the earlier values' readers are read after that, and
each `MULTIEQUAL` among them is read once, against the earlier values that list
it, rather than once for every value it joins
(`kuna_pointeestorekeep.rs (Store::join_after)`); the walk through register
copies stays bounded by `WALK_BOUND` readers per value. Past the plain steps,
one search visits each block of the dominator tree at most once, and it
otherwise costs time linear in the global's values, the earlier values' readers
and those joins' inputs; but the rule pool still asks it once per reader, so the
total grows faster than the function. The answers are
the ones the per-value walk gave, and `RulePropagateCopy` still asks this
question before `kuna_globalstorekeep`'s below, for every op, so a marker this
one keeps never reaches that walk or its marking. Before this a function
storing one pointer to a global 600 times, with a pointer store between, took
about 38 s to decompile where it had taken 16 s before the store was kept.

When the stored value is not used as an address it joins the global in chapter
06, and a load that uses what it reads as an address, in the slot above or
through a `COPY` or an add leading to one, keeps reading the global, so the
dereference prints through the global the binary reads rather than through the
register it stored: `*--line_num_start = '1'` still prints as
`line_num_start = &line_num_start[-1]; *line_num_start = '1';` at `-O0`, and
`gi = &a0[a1]; *a2 = a0; return gi[1];` keeps its load where kuna printed
`return (&a0[a1])[1];`. Other loads of such a value, and the stores of a
parameter, a frame variable or a constant, are left to the STORE guard above:
at `indexaliasguard load` a load after a pointer store still prints the stored
value there (issue #792).

**Keeping a loop counter's write-back**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_loopcounterstore.rs
(declines)`, always on) is the same refusal for the same op, on a different
shape. A counter the compiler keeps in a frame slot is read, bumped in a
register and stored back — `MOV EAX,[RSP+0x84]` / `INC EAX` /
`MOV [RSP+0x84],EAX` — so after heritage the write-back is an address-tied
`COPY` whose only reader is the loop header's `MULTIEQUAL`, and that
`MULTIEQUAL`'s output is *the same frame slot*. Propagating the register into
that phi cannot make the slot's definition printable, because the phi already
names the slot; it can only orphan the `COPY`, which then dies as dead. What
prints instead is the register's own definition under the register's
HighVariable, so the emitted loop initialises and tests one variable and assigns
its increment to another — `for (v55 = 0; v55 <= 4; v7 = v55 + 1)`, an induction
variable that is never updated and a loop that cannot terminate. kuna refuses
the propagation when all of the following hold: the marker is a `MULTIEQUAL`
whose address-tied output has exactly the storage — address and size — of the
`COPY`'s output; the `COPY`'s input is a **register**, not a `unique`; the
stored value is computed from that same `MULTIEQUAL` output, following `COPY`
chains, which is what makes it a counter rather than an unrelated value that
happens to land in the slot; and the marker is the last reader of a non-`persist`
address-tied `COPY` whose input is not itself address-tied. The register clause
is what separates `MOV EAX,[m]` / `INC EAX` / `MOV [m],EAX` from
`ADD dword [m],1`, whose intermediate is a lifter temporary that never becomes a
named variable and whose store `Merge` always folds; keeping the temporary's
store alive instead displaces the loop's iterator statement and costs the `for`
form. The `COPY`-chain walk is not cosmetic either: the rule pool decides for
itself whether the counter's load side or its write-back is folded first, so a
predicate that only accepted a direct reference to the phi output would fire or
not depending on that order. `tiedstorekeep` does not reach this shape — its
predicate requires the stored value to come from a call, and a counter bump is an
`INT_ADD`. One printing consequence travels with the brake. Where `Merge` would
have succeeded anyway the kept `COPY` becomes the statement's root op, with the
arithmetic hanging off it as an implied expression, and chapter 09's in-place
render (`option inplaceops`, DIV-36) matches only a bare two-input op — so a
loop that was never broken came out as `v = v + 1` rather than `v += 1`. The
renderer therefore looks through a `COPY` of an **implied** two-input value and
decides on the inner op; a `COPY` of an *explicit* value is left alone, because
there the statement really is `out = <that name>`.

**Keeping a computed global store on its path**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_globalorderkeep.rs
(declines)`, a strict fix under `indexaliasguard global`) prevents a forced
marker merge from bypassing chapter 06's global-write ordering check.
`RulePropagateCopy` leaves a guarded persistent COPY as the input of a marker
whose output has the same address and size when that COPY's value is computed
in another basic block, or across an observation in the same block. The shared
`kuna_globalorder.rs (write_moves)` predicate defines those barriers. The
value must be an ordinary computed temporary, with LOADs, calls, markers and
plain COPY roots left to the existing guards. Inputs, constants, address-tied
or persistent values and marked global loads are excluded, as are return
copies and stores with an earlier global value still read afterward, using
`(old_value_read_after)` below. A Clang `-O0` switch
computes a masked selector before dispatch and writes it to a volatile global
only in its case blocks. Propagating those writes into the return phi deleted
their COPYs and forced the selector to merge with the global, printing an
extra store before dispatch and reading the volatile global back in the cases.
Keeping the copies lets chapter 06 leave the selector separate and each store
on the path where the binary makes it.

**Keeping a global store whose value is read sign-sensitively**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_globalstorekeep.rs
(declines)`, a strict fix, no option) is the same refusal once more, for a
persistent global. When a register value is stored to a global and an operation
also reads that value where its declared signedness decides the result — a
`>>`, a divide, remainder or ordered compare, an extension, an integer-to-float
conversion, or a sub-`int` `==`/`!=` that is not against a constant with the
operand's top bit clear — `RulePropagateCopy`
leaves the store's `COPY` as the input of the global's own markers, of a
`COPY` into the same global (what a duplicated join block leaves of the
global's `MULTIEQUAL`), and of every load of the global. The value is everything chapter 06 would join with it:
it is followed through the `COPY`s, `INDIRECT`s and `MULTIEQUAL`s that carry it
unchanged, in both directions, so a reader of a stack reload at `-O0` or of a
join counts. An expression computed from it is followed forward too when C
gives the result the operand's type: `+`, `-`, `*`, the bitwise operators, `~`,
unary `-` and the shifted operand of `<<` compute the same bits whatever the
signedness, but `sink + 1 >> 4` shifts the way `sink` is declared, so a
sign-sensitive reader of `u + 1` counts as a reader of `u`. Globals and
constants end the walk, and a walk that visits more than 256 varnodes answers
yes, which keeps the store and every load where the binary makes them.

The decision cannot wait for the other rules: once the `COPY` is gone, chapter
06's join of the value into the global's marker is forced. So the walk also
counts a reader that a rule running later turns sign-sensitive. A fold moves a
compare's constant onto the value: `RuleEqual2Constant`, `RuleEqual2Zero`,
`RuleXorCollapse` and `RuleShiftCompare` rewrite `u + 1 == 0` as `u == 0xffff`,
and do the same across `-`, `*`, `^`, `~`, unary `-` and `<<`. A sub-`int`
`==`/`!=` on an expression computed through one of those therefore counts
whatever its constant; through `&` and `|` alone no rule moves the constant,
so there it counts only as above. `RuleCarryElim` turns a carry into an ordered
compare (`carry(u, c)` is `-c <= u`), `RuleAndZext` turns the low half of a
concatenation into a zero extension, and `RuleRangeMeld` merges two compares of
the value against constants that a boolean `&&`/`||` (or a `&`/`|` of the two
results) combines into one ordered compare when their ranges join into one
(`u == 0 || u == 1` is `u < 2`; `u == 10 || u == -1` stays). All three count;
for the last the walk asks the rule's own question, pulling both compares back
to the value and combining their ranges. Every other rule that creates a sign-sensitive
operation (the divide, remainder and sign-test recognizers, the float
conversions, `RuleSborrow`, `RuleScarry`, `RuleSignShift`, `RuleTestSign`,
`RuleZextCommute`) starts from a shift, an extension, a divide or an ordered
compare that the walk already counts, and the rules that turn an ordered compare
into `==` only remove a reader.

Without the refusal the `COPY` dies, the store survives only as
chapter 06's join of the value into the global, and the reader prints as a read
of the global in the global's signedness; with it, chapter 06 keeps the value
apart and the `COPY` prints at the binary's own store, ahead of any later
pointer store or call.

The refusal holds only while no earlier value of the global is still used after
the store (`old_value_read_after`). Where heritage gives a pointer `STORE` no
effect on a global (`indexaliasguard load`, or a function past the STORE
guard's budget; at the default `global` level the load reads the `STORE`'s
`INDIRECT`, and the copy lands after the store), in `*p = k; old = g; n = old * 3 + inc; if (n >> 20)
return 7; g = n; return old == 5 ? 1 : old;` the binary's load of `old` after
`*p = k` reads the version of `g` the function entered with, and that version is
still used after `g = n`. With the store's `COPY` kept, both versions are live
after the store, and chapter 06 has to give the earlier one its own variable: it
copies it right where that version is defined, here the function entry (a call's
`INDIRECT` or a loop head's `MULTIEQUAL` elsewhere), above `*p = k`, so the
printed C reads the global before the pointer store may change it. Without the
refusal the `COPY` dies, the forced merge of the global's marker finds the stored
value and the earlier one live together and trims the stored value to its own
variable, and every read of the global prints after the pointer store, as
upstream prints it. A use counts when some path from the store reaches it
without passing the earlier version's definition, which only a version defined
in a block that dominates the store can have, since a definition dominates its
uses; a `MULTIEQUAL` uses its input at the end of the predecessor block it
comes from, and a use of a register `COPY` of the earlier version counts too,
since a later propagation folds the copy into it. A walk past 256 copies or
65,536 blocks and operations answers yes.
Placing the copy of the earlier value at the binary's own load, which would let
the store stay, is not done.
The store check remembers up to eight completed walks of at least 128
blocks, keyed by the store block and the earlier definition that stops
the walk. A reused walk counts the same blocks against the budget. The
check still examines current readers and operation order. Mutable access
to the block graph discards every remembered walk.

A load is any other reader of the store's `COPY`: an operation that writes
something other than the global itself (a `PIECE` that joins the stored part
into the whole of a wider global is left to upstream). kuna's heritage puts no
`INDIRECT` on a global at a pointer `STORE`, so after `gi = u; *p = k;` the
binary's load of `gi` is still the store's `COPY`, and propagating `u` into it
would stand the value in for memory that `*p` may have changed. While the
refusal above holds, the load keeps the `COPY` too, so it prints as the
global (`gi = a0 * 3; *a1 = a2; ... if (gi <= -1)`) while the value's own uses
keep the value. A load the refusal lets through marks the value and the store
(the `global_load` bit of the varnode's additional flags); the mark follows the
value into the global's markers and later stores, a marked store takes
upstream's propagation from then on, and chapter 06 never keeps a marked value
apart, so the load prints as the global exactly as before. A parameter's store
is left to upstream, since a parameter never merges with a global, and so is a
constant's. Every other propagation is upstream's.

**Resolving a direct store's effects**
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_storecopyeffects.rs`,
a strict fix, no option). A STORE can become a direct COPY only after a
spilled address is recovered. Its existing INDIRECT guards must then read the
new write immediately: waiting for `RuleIndirectCollapse` lets the next
`ActionDeadCode` delete the otherwise unread COPY before that rule runs. For
example, AArch64 clang `-O0` spills the address in `gi = b; touch(); gi = 9;
touch();`; without this repair the second store disappears.

`RuleStoreVarnode` resolves the contiguous guards that explicitly reference
that STORE as soon as it converts it. An equal range becomes a COPY of the
write; a contained range reads its own bytes; a partially overlapping range
joins the new bytes with the unaffected bytes of its previous value. Byte
selection and concatenation follow the address space's endianness. The
replacement computations are placed after the direct write and preserve the
guard's output, so existing call, load, return, and join uses receive the new
value. A disjoint guard is replaced by its previous input. Guards for another
operation are untouched, and a write with no surviving uses can still be
removed as dead.

Conversion also requires complete effect coverage when the destination is an
already-heritaged persistent global
(`kuna_storecopyeffects.rs (can_materialize)`). The contiguous INDIRECTs that name
this STORE must cover every byte of the write; adjacent ranges can cover a wide
write together, but a gap or an effect belonging to another operation cannot.
If global alias guarding exhausted its budget, no such chain may exist.
`RuleStoreVarnode` then leaves the original STORE intact rather than creating
an unread COPY that dead-code removal can discard. Newly discovered locations
and nonpersistent frame storage retain the existing conversion path. This does
not raise the global guard budget or make an artificial SSA definition live.

On Carmel the C export reads untyped DATA through volatile views. Before
heritage, `kuna_storecopyeffects.rs (untyped_data)` gives each such read a
volatile operation at its original use. A branch that skips the read still
skips it, and both halves of a long use the same sample. Explicitly typed
objects keep their declared policy and read-only image data can still fold.

A store to either word of a long read stays a STORE
(`kuna_storecopyeffects.rs (overlaps_long_read)`). A COPY could widen the
write to both words. The extent of a volatile read comes from its result,
not its address annotation. When a STORE does become a COPY to untyped DATA,
the write stays live even if a later store replaces it: an intervening
volatile read names an address, not an SSA value.
For the same reason no value takes the name of such a word
(`funcdata_merge.rs (storage_reads_unseen)`): the cover of the word does not show those
reads, so `v = 9; if (c) v = word; word = v;` would lose the old word.
A variable of copies of the word and joins of these holds no other value, and
still joins it (`kuna_storecopyeffects.rs (copies_of_word)`). Where paths meet, a
join of the values that were stored does not replace the join of the word
(`kuna_storecopyeffects.rs (joins_word)`): it would print as one more write.
Two stores of one value are two writes, since an interrupt handler can change the
word between them (`kuna_storecopyeffects.rs (writes_word)`).
A read whose value nothing uses is left out. That assumes a word that a read does
not change, which holds for memory and not for every device register.

**Retyping an op mid-rule.** A rule that rewrites an op in place usually changes
its op-code, and the op-code is not just a tag: `set_opcode` caches the
op-code's *property word* (`unary`/`binary`/`booloutput`/`commutative`/`marker`/
… ) into the op's flags, and every later guard — `is_bool_output`,
`is_commutative`, the pool's eval-type dispatch — reads it back off the op. The
upstream `Funcdata::opSetOpcode` therefore takes a bare op-code and looks up the
architecture's singleton property record (`glb->inst[opc]`); kuna's
`Funcdata::op_set_opcode` takes the already-resolved record, so each rule file
resolves it at the call site. Every one of those call sites goes through the
single canonical port of that table,
`decompiler/crates/kuna-decomp/src/p5_types/typeop.rs (seam_type_op_for)`, whose
per-op-code rows are transcribed field-for-field from the upstream `typeop.cc`
constructors. The seam is **total**: the table's `match` carries no wildcard arm
(so a new op-code cannot enter the enum without the compiler demanding its row),
every registered op-code answers with real property bits, and the one value with
no upstream record — the `CPUI_MAX` sentinel, which is not an operation — yields
a property-less skeleton rather than aborting. This totality is load-bearing
rather than cosmetic: the rule files previously each kept their own partial
whitelist of "op-codes this batch emits" with a `panic!` default arm, and the
copies drifted apart, so a rule that legitimately produced an op-code its file
had not enumerated (`INT_SRIGHT` out of `RuleBitUndistribute`, or a
`FLOAT_INT2FLOAT`/`FLOAT_LESS`/`FLOAT_ADD` phi collapsing through
`RuleMultiCollapse`) unwound the entire decompilation — the caller saw one error
record and no C at all for that function.

**Commuting a right shift through zero extension.**
`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_4.rs
(RuleZextCommute)` rewrites `zext(V) >> n` into `zext(V >> n)` only when the
count's constant value or nonzero-bit mask proves it is below the width the
narrowed shift evaluates at. That width is `V`'s, except that when the output
language promotes a sub-`int` operand to a 4-byte `int` (C: the
`int_promotion` architecture flag), a 1- or 2-byte `V` shifts as 32 bits, so
counts below 32 are safe for it. Otherwise it retains the wide shift. P-code
defines a logical right shift at or beyond its operand width as zero, but
narrowing such a shift can produce undefined C or an overflowing Rust shift.
In particular, a zero-extended 16- or 32-bit value shifted by a count masked
to 63 must keep the 64-bit operation, while a byte rotate's `x >> (n & 31)`
still prints narrow in C. Rust, which shifts at the operand's own width, keeps
the `V`-width bound. This is a correctness requirement, with no option.

`RuleSubCommute` in the same file holds a left shift to the same bound. It turns
the low bytes of `zext(V) << n` or `concat(U, V) << n` into a shift at the width of
those bytes only when a variable `n` is proven below that width, with the same
promotion to 32 bits in C. Where promotion makes both shifts 32 bits wide, as for a
byte of a 4-byte shift, the narrow form loses nothing and is kept. The low 4 bytes of a 64-bit `x << (n & 63)` are zero from
count 32 on, so they stay a cast of the 64-bit shift. A constant count still
commutes: one at or past the narrow width folds to zero and is never printed.

**Lowering a non-least-significant truncation.** A SUBPIECE carries a byte
offset, and only the offset-0 form has a C spelling: it is a cast. Every other
offset is a p-code-level slice with no operator in the language, so the printer
falls back to rendering the operation itself — `SUB81(v,7)`, an identifier no
emitted header declares. `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_6.rs
(RuleSubRight)` (cleanup pool, registered `subright`) is what keeps that
fallback unreachable in practice: it rewrites `sub(V,c)` into
`sub(V >> c*8, 0)`, synthesizing an `INT_RIGHT` by `c*8` bits ahead of the
SUBPIECE and zeroing the SUBPIECE's offset, so the result prints as the cast of
a shift — the ordinary arithmetic the source wrote. The shift's temporary is
typed `TYPE_UINT` at the input's width so the shift renders unsigned. Three
cases decline. `c == 0` is already least-significant and needs nothing. A
truncation whose input carries a composite (struct/union/array) read-facing
type is marked for special printing instead and rendered as a field extraction
(`sym._2_1_`), because there the slice *is* the source-level operation. And
when output and input are both address-tied and overlap at exactly `c`, the
SUBPIECE is a storage marker that
`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(ActionCopyMarker)` will convert,
so rewriting it would destroy the partial-symbol rendering. One refinement
folds a level away: if the SUBPIECE takes the *high* end of its input
(`outsize + c == insize`) and its **only** reader is an `INT_RIGHT`/`INT_SRIGHT`
by a constant, the two shifts are lumped into one — the reader becomes the
least-significant SUBPIECE and the synthesized shift carries `c*8` plus the
reader's amount (so a 4-byte-offset SUBPIECE feeding `>> 5` becomes a single
`>> 0x25`). A lumped `INT_RIGHT` whose combined amount reaches the input width
would evaluate to zero and is declined outright; the arithmetic form clamps to
the sign bit instead, since that is a sign extraction.

Rules registered in the pools but implemented elsewhere: the sub-variable
triggers and split rules (§3.3, `subflow.rs`), `RuleOrPredicate` (§3.4,
`condexe.rs`), the kuna gated rules (§3.5), the double-precision family
(`decompiler/crates/kuna-decomp/src/p5_types/double.rs`, chapter 05), the
constant-sequence and bit-field cleanup rules
(`decompiler/crates/kuna-decomp/src/p5_types/constseq.rs`,
`decompiler/crates/kuna-decomp/src/p5_types/bitfield.rs`, chapter 05), and the
stack-probe-loop phi resolver
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_stackprobeloop.rs`, chapter
02). A note on the files themselves: their module headers still carry the
port-wave `STUB(...)` inventory from the mid-port merge; the live registration
and rule bodies are complete (the tree's action listing is byte-equal to the
C++ oracle dump, §0.6) — trust the code, not the header prose.

**Erasing the ISA-mode / alignment encoding on an indirect-call target.** On
processors that steal the low bits of a function pointer, the *instruction*
clears them before branching, so SLEIGH lifts the clear as a real p-code
`INT_AND` feeding the `CALLIND` target: ARM/Thumb `blx` goes through
`BXWritePC`, whose body is `local tmp = addr & 0xfffffffe`, and MIPS `jalr`
through `JXWritePC`, whose body is `tmp = -2 & addr`. That AND is machine
bookkeeping, not program semantics — the source performs no bit-clear — and
leaving it in place costs twice: the emitted C asserts an operation the program
never performs, and the mask stands between the `CALLIND` and its pointer
operand, so the pointer-to-code data-type never back-propagates onto the LOAD
that fetched the callee. A masked call renders as
`(*(code *)(*(uint4 *)(p + 0x44) & 0xfffffffe))(p)` where the un-masked form is
`(**(code **)(p + 0x44))(p)`.

`RuleFuncPtrEncoding` erases it. The width of the encoding is **not** a kuna
policy: it is declared per compiler spec by `<funcptr align="N"/>`, decoded into
`Architecture::funcptr_align` as the bit position of `N`'s first set bit
(chapter 00, the P0 knowledge plane), and read live by the rule. The rule fires
only on an exact match — the constant mask must equal `calc_mask(size) & (~0 <<
funcptr_align)`, i.e. all ones above the encoded bits — and rewrites the `INT_AND`
to a `COPY`, which is transparent, so any other reader of the masked value keeps
seeing it. A cspec that declares no `<funcptr>` leaves `funcptr_align == 0` and
the rule is inert, which is why x86/x86-64 keep every `& 0xfffffffe` their
programs really compute. The vendored specs declare `align="2"` (one mode bit)
for the four ARM cspecs, the nine MIPS cspecs, the four Loongarch cspecs and
8051, and `align="4"` (two word-alignment bits) for the five AARCH64 cspecs;
AARCH64's own `blr` masks nothing, so there the rule only fires on a mask the
program itself wrote. `funcptr_align` has two other live readers — the jump-table
model (chapter 02) and the Thumb const-pointer preservation (chapter 05,
§5) — and the three do not interact: this rule only ever removes an `INT_AND`
that a `CALLIND` consumes.

**Segmented addressing.** A processor spec can name the SLEIGH
user op that computes an effective address from a segment and an offset: the
pspec `<segmentop space="ram" userop="segment" farpointer="yes">` of x86 16-bit
real and protected mode, Z80 and HCS12, with a `<pcode>` snippet for the address
(`res = (zext(base) << 4) + zext(inner)` in real mode) and a `<constresolve>`
register that holds the implied segment of a constant near pointer (`DS`).
`decompiler/crates/kuna-decomp/src/infra/architecture.rs (decode_segment_ops)`
registers each one in the user-op table after the translator's own ops, the
pspec's before the cspec's, and its snippet joins the inject library;
`architecture.rs (initialize_segments)` then emits the compiled snippet into a
snippet emulator,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_segmentize.rs (SegmentDef)`,
which `SegmentDef::execute` runs on constant inputs (C++ `SegmentOp::execute`
over `ExecutablePcode::evaluate`). The definitions are shared into the
per-function architecture snapshot.

`ActionSegmentize`
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs (ActionSegmentize)`)
runs once per function right after the first heritage pass: each live CALLOTHER
of a segment op with three inputs becomes `SEGMENTOP(space, base, inner)`,
constant terms re-sized to the snippet's declared input sizes; a malformed one
is left a CALLOTHER with a header warning rather than failing the function as
upstream does. The stack and type passes already see through SEGMENTOP (the
spacebase check of `RuleLoadVarnode`/`RuleStoreVarnode`, the stack-offset walk
in heritage, slot-2 pointer propagation), so pushes, pops and frame accesses
become stack variables and parameters. The printer emits only the near pointer
in slot 2. `RuleSegment` (`ruleaction_7.rs (RuleSegment)`) folds a SEGMENTOP with
constant segment and offset to the snippet's result, and, for a far-pointer
segment op, replaces one whose segment and offset are the high and low SUBPIECEs
of a single value with that value (the `LES` far pointer). The jump-table
emulator executes SEGMENTOP through the same snippet
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_emulatefunction.rs`), so a
`jmp [cs:bx+table]` is recovered. A stack reference built against a stack whose
containing space has a segment op is wrapped in `SEGMENTOP(contain, 0, ref)`
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs (create_stack_ref)`).

Constant pointers resolve through the segment op
(`decompiler/crates/kuna-decomp/src/substrate/context.rs (resolve_constant)`, C++
`SegmentedResolver`): a constant no wider than the near pointer takes its segment
from the tracked value of the resolve register at the use point (0 when the
pspec tracks none), anything wider is a far pointer with the segment in its high
bytes. `Architecture::apply_segmentize` marks each inferable space that has such a
resolvable segment op as accepting near-pointer-sized constants (C++
`markNearPointers`), and a far-pointer segment op on the default data space sets
the data organization's pointer size to the near size and its alternate pointer
size to near plus segment (C++ `TypeFactory::setupSizes`).

The real-mode spec's code segment is `currentCS = (inst_next >> 4) & 0xf000`, the
instruction address rounded down to 64 KiB. For code in a segment that is not
64 KiB aligned a cs-relative table is read from the wrong segment, and its
entries are whatever words sit there. A table of the program's own branches
never targets bytes the image does not have, so while a segment op is active
`JumpBasic`'s sanity check rejects a table with any target outside the load image
(`kuna_segmentize.rs (table_leaves_image)`), where upstream only truncates at a
far unloadable row: the jump stays a jump-as-call
instead of decoding junk or failing the function on a fall-through off the end
of the image. A wrong-segment table whose words all happen to land inside the
image is still followed. Only a jump whose target, or the table read feeding
it, is computed by a SEGMENTOP is judged (a bounded walk up the target's
definitions): the Z80 spec declares a segment op that its unsegmented build
never emits, and a Z80 `jp (hl)` table with a row in RAM or the BIOS is
followed as upstream follows it (`tests/stages/kuna-segmentize-z80.xml`).
Ghidra mode has no local `.sla` to compile the snippet, so there the segment
ops are not decoded and the CALLOTHER stays.

## 3.3 Sub-variable flow

**Pointer flow on a truncated address space** (always on). A truncated
default data space has addresses narrower than the registers
that hold them: MIPS 64-32addr and N32, PowerPC e500 and the 32addr variants,
AArch64 ilp32. On such an architecture `RulePtrFlow`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_7.rs (RulePtrFlow)`)
narrows
LOAD/STORE address operands to their referenced space's address width and
indirect branch/call targets to the code-space width. A SUBPIECE takes the low
bytes (with storage adjusted for endianness); constants are masked directly.
Other uses retain the full value. Pointer-flow marks describe address uses;
they do not prove that upper integer bits are zero or unused. SUBPIECE- and
INT_ZEXT-triggered sub-variable analysis must apply its normal consumption and
value-range checks even to marked pointers, including comparisons, returns
and other consumers reached through arithmetic, copies or merges. In N32,
this works with the entry stack-register reconstruction (chapter 04) to recover
stack arguments and locals without truncating their 64-bit contents. Narrow
operands are never widened. Upstream sets sub-variable flow's aggressive mode
for a pointer-flow value; kuna does not, since the mark says nothing about the
upper bits of the full register.

On e500, `stwu r1,-32(r1)` shares a wide sum between the back-chain
store and the stack register update. That sum can outlive the synthetic
LOAD used to find a call's stack pointer. In a truncated space,
`RuleLoadVarnode` can resolve this placeholder from the low address-width
bytes of `PIECE(upper, input_sp) + constant`. The low input must be the
active logical stack pointer. The offset wraps at the address width.
The call keeps its model's original input recovery delay after the
placeholder is removed, so a later stack heritage pass can register the
ninth scalar argument at `8(r1)`. Ordinary memory accesses, including
accesses through copies of the pointer, still simplify together
(`kuna_truncatedstack.rs (placeholder_offset)`).

Octeon memory user operations identify only their first payload input as an
address. On N32, `RulePtrFlow` applies the same narrowing to that input; atomic
values, returned old values and other consumers of the original GPR retain
their full width. Ordering operations have no pointer input.

**(kuna) Octeon memory effects — `option octeoneffects`, default `atomic`,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_octeoneffects.rs`.** It
resolves the atomic, reservation, system and ordering operations an Octeon language
declares, unless a compiler spec injects its own p-code for one. A
fetch-and-add, exchange, load-linked, store-conditional or cache-block zero
accesses memory through its address operand, so under `atomic` heritage places
a guard across each of them over writable RAM and stack ranges, including
partial overlaps, through the shared helper in
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_memoryguard.rs (guard_memory)`
that the system-call guards also use. A guard retains preceding stores even when the
instruction result has no scalar consumer, so a store that only a load-linked
reads is kept, and a later read cannot reuse a value from before the update.
Both guarded modes also retain writable memory across changes to EntryHi
and CVMMemCtl, TLBR, TLBWI, TLBWR, guest TLB operations and hypercalls.
CACHE and the two PREF block commands (29 discards dirty state and 30
prepares for store) receive the same conservative treatment. Their effect
can extend beyond a single operand or the current virtual mapping. Even
private stack ranges retain guards. Ordinary PREF hints receive no guard.
WAIT and SYNCI take a guard only in `ordered`. EHB resolves execution
hazards and carries no RAM effect. None of these operations makes its first
argument a RAM pointer for N32 truncation. Under `off` the system operations
remain visible without the guards.

Read-only image ranges are never guarded, so a GOT or `.rodata` read still
folds as it does after an ordinary store, and only an address-tied range is
forced. For the atomic families a guard on a local whose address never escapes collapses under
`RuleIndirectCollapse`, so a spill stays a value. Cache-block zeroing is the
exception: it can overwrite such a local through a neighboring stack address,
so its guards survive even when that local's own address never escapes
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_octeoneffects.rs (keeps_unaliased_guard)`).
An address built from the stack pointer, loaded from memory, returned by a
call or transformed by arithmetic may reach any local. Absence of a
stack-pointer dependency does not prove disjointness: subtracting 256 from an
incoming pointer can move it into a newly allocated frame. Masks, shifts,
variable offsets, wrapping and unknown definitions also keep the guards.
Only an unchanged entry address retains the existing entry-pointer bound:
copies, same-width casts, extensions, low-part extraction or concatenation
preserving every target address bit, and joins of such values, preserve that proof. Canonical
N32 extraction of the low four bytes of a GPR is a representation change;
discarding actual address bits is not. The traversal is bounded and uncertainty
keeps the guard. For an unchanged entry address, guards survive on locals
overlapping the top 128 bytes of the frame or the caller's area above it, so
deeper spills beside a direct incoming pointer still stay values. No
scalar-width or stack-alignment proof establishes disjoint cache blocks here;
a kept guard covers every writable range.

The system calls of `syscallregs` and `x64syscall` and the selected Octeon
operations form one list
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_memoryguard.rs (memory_ops)`),
found once per heritage pass and once per `ActionMarkImplied` pass. Heritage
guards each. Guards alone do not stop an unresolved LOAD expression from moving
to a later use, so `ActionMarkImplied` also checks LOAD and call-result covers
against each, keeping a pointer load in an explicit statement before an
operation it originally preceded. `persistcalls` counts each as a STORE, so a
sparse call guard is kept wherever an Octeon guard would otherwise read a
global's value from before skipped calls.

`ordered` also guards
across every ordering operation, so a store before a barrier is kept; this is conservative about
concurrent modification, not a claim that an ordering instruction writes
memory, and the barrier itself stays a statement either way. Its guards grow
with ordering operations times global ranges, so it stays opt-in; under
`atomic` a store overwritten after a barrier is dropped, as upstream drops it.
`off` restores upstream's lifting of the instructions upstream's MIPS spec
also decodes, and only those: at architecture bootstrap each load-linked, store-conditional and
ordering operation gets a callother fixup holding upstream's p-code (a plain
load; a plain store whose success is 1; `SYNC(n)`), registered under the
operation's own name, and the flow's injection gate
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (is_injected_userop)`)
applies it only under `off`. The Octeon-only atomics (SAA/SAAD, the LA forms,
ZCB/ZCBT) decode in every mode, where the base branch rejected them and upstream
reaches them only through the SPECIAL2 catch-all Octeon excludes; under `off`
they stay opaque, with no memory effects or types.
The fixups are applied while lifting, so the option rewinds to P2. A fixup
cannot be compiled without a local `.sla` (ghidra mode); there `off` keeps the
memory effects of a load-linked or store-conditional left without one rather
than leave it opaque. A load-linked or store-conditional result for `$zero` is
discarded rather than written to `zero`; the raw p-code differs from
upstream's, the emitted C does not. The option governs decompilation only: raw
p-code and the analysis tier see the user operations in every mode.
Other targets and unrelated user operations keep their existing treatment.

**(kuna) Escaped stack slots at barriers — `option slotbarrier off|sync|poll`,
default `poll`,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_slotbarrier.rs`.** Upstream
gives a CALLOTHER no effect on storage other than its own output
(`Heritage::callOpIndirectEffect`), so a slot whose address was stored in a
global or passed to a call stays the function's own across a system call, a
memory barrier or a locked instruction. A value stored ahead of one is then
folded into every later read: `s = 1; while (s == 1) futex(&s);` prints
`while( true )` and the code behind the loop is dropped, and the failure path of
a compare-and-swap on such a slot is taken as impossible.

Under `sync`, heritage places an `INDIRECT` of an escaped stack range at each
operation where another agent's write can become visible, the way a call gets
one (`kuna_slotbarrier.rs (barrier_ops)`, from `Heritage::guard_slot_barriers`).
The operations are user operations named in one table over all processor specs
(`kuna_slotbarrier.rs (BARRIERS)`): system and hypervisor calls, memory
barriers, waits for an interrupt or event, and the `LOCK` and `UNLOCK` around an
x86 atomic. Everything else, such as vector, crypto and floating-point helpers
or `cpuid`, stays without effect, and so does a name to which a compiler spec
gives its own p-code. An operation `guard_memory` already guards is skipped.

Not every barrier guards every slot (`kuna_slotbarrier.rs (SlotBarriers::sites)`).
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_slotuse.rs (SlotUse)` walks
back from each comparison and from each address memory is accessed at to the
slots the value came from:

| Barrier | Guards |
|---|---|
| system call | every escaped slot |
| fence, or a wait for an event | one whose value is tested and never used as an address |
| `LOCK`, `UNLOCK` | of those, one the function also stores a constant in |
| any | one an atomic instruction of its own reads, or one the function waits on |

A local most often escapes to a callee that fills it in, and the caller then
counts down a reference through the pointer it got. No other agent writes that
local, so a guard would only add a copy in front of each `LOCK`. A test that
would fold to the stored constant is what a missing guard loses, so that one is
kept. A check of any other slot behind a locked instruction on another object
still takes the value from in front of it.

An acquire load is a plain load with a barrier behind it on ARMv7, PowerPC,
RISC-V, MIPS and LoongArch. No barrier stands in front of the first one, so it
would fold to the value just stored and the first test of a wait would be lost.
A tested read of a slot with a fence behind it in the same block, and no call or
store in between, is guarded itself (`kuna_slotbarrier.rs (acquires)`). Where the
function learns of another agent's write this way, or by leaving a polling loop,
every other escaped slot is guarded too: the result of the work it waited for is
read from one. AArch64's `ldar` and ARM's `lda` mark no barrier and lift to a
plain LOAD, so one of those outside a loop is not covered.

Only a range that an address known outside the function can reach is guarded.
`AliasChecker` takes any stack address used as a value for a possible alias of
all that lies above it. That is too wide here: unoptimized or volatile code keeps
`&local` in another local and reads it back.
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_slotescape.rs (published)`
follows each of those pointers through copies, arithmetic, joins and the slots it
is kept in. It drops one that is only loaded from, stored to, compared or
returned, or kept in a slot no published pointer reaches. A call or user
operation that takes it, a store of it through a pointer or into a global, a
register still holding it at a call, a use the walk does not know, and a register
or slot nothing reads all count as leaving. A stack that grows upward keeps
`AliasChecker`'s answer.

Most specs lift the read half of a load-linked or of an atomic
read-modify-write to a plain LOAD. `kuna_slotbarrier.rs (seed)` prints the
instructions of LOADs after flow, only in a function where some instruction
stores and also loads, branches or produces a constant, and records those with a
load-linked or atomic mnemonic. Each read of an escaped slot at such an address
is guarded too.

`poll` adds the waits no instruction marks. It guards a read in a natural loop
that holds no call, barrier or store through a pointer, never writes the slot,
and leaves on a condition made only of that read and of values the loop does not
change (`kuna_slotbarrier.rs (polls)`). The full-width version heritage puts
behind a write to a part of a slot is no write of the loop. Another way round to
the same head, a `continue`, may write the slot only if every exit of this one is
such a condition. A compiler that took the slot for
private would have read it once ahead of the loop, so the program asked for the
reread. A counter in the condition ends the match. An x86 `mfence`, `lfence` or
`pause` lifts to no p-code, so one reread behind it, outside a loop, is still
taken as the stored value.

A read has no operation later passes keep that could cause its guard, so the
`INDIRECT` in front of it names itself as its cause
(`kuna_slotbarrier.rs (guard_reads)`). `Funcdata::op_insert_before` does not step
back over one and a block that holds one is not empty. A LOAD
whose value goes on into a stack slot stays ahead of a barrier that guards a slot
(`kuna_slotbarrier.rs (crosses_guard)`, in `ActionMarkImplied`): the guard moves
the slot's assignment behind the barrier, and the LOAD would follow it. The walk that
resolves the stack protector's slot (chapter 07) passes these guards without
using up its depth. `off` restores upstream's placement.

Truncation can leave hundreds of fresh SUBPIECEs of one stack or base
register in a single pool pass. While the option is live, `RuleSelectCse`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_1.rs (RuleSelectCse)`)
therefore returns at once when the visited op's own output is not yet
heritaged. A pair is merged only when both outputs are heritaged, so the pair
such a visit would have merged is merged instead when one of its own ops is
visited, later in the pass or in the next one. No merge is lost, but merges can
happen in a different order, and so can the rules that run between them, which
changes how a few values group into variables. Rebuilding and sorting the list
of all siblings at every visit made a large N32 or e500 function several times
slower (bzip2's `BZ2_compressBlock` on N32: 11.8 s of CPU, against 1.9 s with
the early return and 1.5 s with the option off).

The option costs real work on the targets it reaches: decompiling a whole
binary takes 10-80% more CPU there (MIPS N32 17-24%, AArch64 ilp32 18%,
PowerPC 64-32addr 52%, PowerPC e500 10-77%), because every address use gains a
SUBPIECE that later passes must simplify, and jump tables that used to stop at
unmapped targets now have their cases decompiled. As upstream's constructor
does, the universal schedule registers `RulePtrFlow` on no opcode when the
default data space is not truncated, and `RuleSelectCse` checks the option and
the space before its early return, so an untruncated architecture runs none of
these steps and prints the same output with the option on or off. Off restores
the earlier output on truncated targets byte for byte: the port had
`RulePtrFlow` stubbed out (its op list was always empty), the stack register
was a single wide input, and `RuleSelectCse` visited every op.

A common-subexpression elimination leaves one of two ops computing the same
value and gives its output the readers of the other
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs (Funcdata::cse_elimination)`).
The consume masks are those the last dead-code pass computed, one per
Varnode, and upstream keeps the survivor's: a bit only the replaced Varnode's
readers use then reads as unconsumed until the next pass, and `RuleOrConsume`
or `ActionVarnodeProps` may drop the value in between (a `SUBPIECE` kept for
its top byte took over a twin read in full, and was replaced by zero). The
survivor's mask becomes the union of the two
(`funcdata_op.rs (Funcdata::join_consume)`).

`RuleSelectCse` builds the same `(in0 varnode, opcode)` sibling list for every
member offer: the first offer already collects, sorts and eliminates the whole
group, while each of the other siblings repeats the identical descend scan. On
a flattened dispatcher where thousands of `SUBPIECE`/`INT_SRIGHT` ops read one
shared varnode this is quadratic in the group size and dominated the dataflow
pool (a 59k-instruction VM interpreter spent over 100 s in the rule). The rule
therefore memoizes a completed group keyed by `(in0, opcode)` together with the
root varnode's structural dirty generation
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (Varnode::dirty_gen)`).
The generation advances on every descend-link add/erase/clear (membership moves,
which already covers an in0 edge being added or removed) and, through one
`Funcdata::bump_cse_root` helper at each mutation chokepoint, whenever a reader
op's opcode, any non-root input, or its output is rewritten
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs`): the CSE hash
reads the opcode, every input identity/constant and the output size, and the
heritaged predicate reads the output address, so attaching or replacing an
output must invalidate the group too. Slot insertion/removal that renumbers a
later input into in0 bumps both the displaced and the new root. Only a scan that
eliminated nothing is memoized. One scan merges a run of equal ops in disjoint
adjacent pairs, so a run of four leaves two that the next sibling's offer
merges, and calling the group settled after the first scan would keep both
(`tests/stages/kuna-selectcse-run.xml`). The memo is cleared on `Rule::reset`
and when the heritage pass epoch changes, because the heritaged test on an
output address can then give another answer.

Option `rulecache` (default `far`) keeps the declines of the subvariable trigger
rules described below
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_rulecache.rs`). Each of them traces a
value across the function before most declines, and every pass of a pool run
offers it every op of its opcodes. A flattened function runs the pool for tens
or hundreds of passes, in most of which nearly every trace reads the same graph
as before. From the 8th pass of a run on, such a trace notes what it reads:
the subvariable flow reads the graph through `Funcdata::read_vn` and
`Funcdata::read_op`, which cost a flag test when nothing is noting. When it
declines, `Funcdata::finish_trace` keeps, under the root, the mask and the kind
of trace, the change counter of each Varnode read (`Varnode::dirty_gen`, which
also advances when the definition or the non-zero or consumed mask changes) and
of the first input of each op read. Every change to an op's opcode, output or
inputs advances that counter too: the reader links of input 0 count a change of
input 0 itself, and `Funcdata::bump_cse_root` counts the rest, before the change
where the change can fail part way. A later trace from the same start whose
counters all still match is a decline without running it. A trace that rewrites
is never kept, and the order in which rules are offered ops does not change.
Before the 8th pass neither this option nor the CSE memo above remembers
anything, so `bump_cse_root` does nothing there, and the CSE memo is cleared
between two long runs as well.

A decline that depended on anything the counters do not cover is not kept: the
trace calls `Funcdata::drop_rule_reads` where it consults the returned-pair
recognizers, where its low-bit lookahead stops at a path an earlier trace
proved, before `flagwidth` records a web, and where the pull of a RETURN notes a
zero-extended word for `voidret`, which a skipped trace would not note again.
What only other actions change
(call prototypes, heritage, storage flags, locked types) cannot make an entry
stale, because a new pool run starts with none. The cheap tests in front of a
trace are not cached, and neither are other rules: a local test costs about as
much as the lookup, and the decline of `RuleDoubleIn`, for one, also depends on
state the counters do not cover.

Noting costs time, so a flattened function whose traces are short, or whose
graph moves in every pass, runs up to about 3% more instructions than with
`off`. A switch interpreter, where long traces repeat unchanged, runs about 20%
fewer.

`decompiler/crates/kuna-decomp/src/p3_dataflow/subflow.rs (SubvariableFlow)`
shrinks a logical value out of a larger container: given a *root* varnode and a
bit-mask identifying where the small value lives, it traces the value's flow
forward and backward through the data-flow graph, builds a parallel shadow
graph of placeholder varnodes/ops plus a patch list, and only if the **entire**
flow is expressible at the smaller size commits the rewrite
(`subflow.rs (SubvariableFlow::do_replacement)`) — replacing the wide ops with
logically-sized ones. It is all-or-nothing by construction: any placeholder the
trace cannot legalize aborts the whole transform with no IR change (marks are
cleared, `subflow.rs (SubvariableFlow::do_trace)`).

(kuna) Tracing forward, a reader whose output the trace already holds is left to
the walk back from that output. An output that already has the logical size and
mask (a byte-sized boolean result, for one) is kept as it is and never walked back,
so such a reader is traced like any other
(`subflow.rs (SubvariableFlow::stands_for_itself)`). Upstream's `traceForward`
skips it, and the op then keeps reading the old wide value: in
`u16 r = a & 1; r += (a & 1) != 1;` the argument is narrowed to a byte, the old
2-byte input moves to a temporary nothing writes, and the comparison prints that
temporary as an unset local. Pinned by `tests/stages/kuna-keptcompare.xml`.

An aligned, contiguous byte slice also retains its original machine-storage
slice for P9 source comments. Its address respects the source space's byte
order. A bit-field extraction that cannot describe a byte slice does not claim
the entire containing register as its storage.

A placeholder keeps its first input and slot number inline. A trace that
stops after a single input of a wide MULTIEQUAL avoids allocating the earlier
empty slots. A second distinct input creates the full slot list, preserving
input order, gaps and completeness checks. Each slot stores the index plus
one so zero still represents a gap.

Six trigger rules in oppool1 (group `subvar`) seed it from ops that *prove* a
smaller logical value exists: `RuleSubvarAnd` (INT_AND by a low mask),
`RuleSubvarSubpiece` (SUBPIECE), `RuleSubvarCompZero` (INT_EQUAL/INT_NOTEQUAL
against a masked constant), `RuleSubvarShift` (INT_RIGHT bringing high bits
down), `RuleSubvarZext`, and `RuleSubvarSext` (the last arming the
sign-extension-invariant mode). The mask's bit-span picks the logical size
(`subflow.rs (SubvariableFlow::new)`): 1/2/3/4 bytes, 8 only when the caller
passes `big`, anything else — including a zero mask or a span over 64 bits —
constructs an invalid engine that traces nothing.

Subvariable mask shifts validate the original unsigned constant before any
narrowing conversion or byte-to-bit multiplication. A bit shift of 64 or more,
a SUBPIECE offset of eight bytes or more, or a PIECE high half shifted beyond
the 64-bit mask precision stops the trace without changing the IR. Trigger
rules enforce the same limits. Valid shifts through bit 63 and byte seven
remain eligible; an oversized amount never wraps into a smaller shift in a
release build.

For a low-bit flag (mask 1) outside sign-extension mode,
`kuna_lowbit.rs (requires_input)` looks ahead on one mandatory backward
path as the ordinary trace runs. Reaching a function input proves the
trace must fail the sub-byte input check. A constant, a byte-sized
boolean result or an unrecognized edge ends the lookahead. Each worklist
step permits at most 32 edges, bounding the extra work on cycles and
traces that fail early. The cursor lives only for this trace.

For a path longer than one step, both banks remember its starting value.
A later walk reaching that value can stop if the banks still share the same
proof. Changes to Varnode definitions, unrestricted mutable Varnode access,
and edits of opcodes that can carry such a path invalidate it. Temporary
trace marks and comparison flips leave the path intact. Failed searches,
cycles and constants never establish a proof.

**When it refuses** (`subflow.rs (SubvariableFlow::set_replacement)`), roughly
in decision order (the constant-sext check actually sits in the constant arm
first; the sext size-mismatched-input refusal is bypassed in aggressive mode;
both type-lock refusals exempt `TYPE_PARTIALSTRUCT`): a varnode already visited with a *different* mask (two
inconsistent claims about where the logical value sits); any **free** varnode
(untraceable flow); an `addrforce` varnode of the wrong size (its full
container is pinned live); under sign-extension restrictions, a constant that
does not equal the sign-extension of its masked low part, and any
size-mismatched input or persistent varnode (their high bits cannot be assumed
to be extension); outside flag-sized traces (logical size ≥ 8 bits), a varnode
whose *consumed* bits extend beyond the mask — unless the caller is in
aggressive mode — because outside consumption means the container is probably
one real variable, not a packing; a type-locked varnode whose locked size
differs from the flow size; (kuna) an input the prototype states with its size
alone (`undefined8`), whose type is never locked, when that size differs from
the flow size, so that a call resolved later can still take the whole word; and
for function inputs, no sub-byte flags and no
mask that is not anchored at bit 0 (either would fabricate an input register
slice the ABI cannot name). Terminal ops (CALL/RETURN/BRANCHIND boundaries) do
not refuse but *patch*: the trace records a pull/push patch at the boundary
(`try_call_pull`/`try_return_pull`/`try_switch_pull`/`try_call_return_push`),
and `do_trace` additionally refuses to commit when **zero pull points** were
found — a rewrite whose small value never actually escapes the shadow graph
would churn the IR for no output gain. A value traced back to the output of a
CALL is a push (`try_call_return_push`, upstream `tryCallReturnPush`): when the
logical value is the low part, at least a byte, and nothing outside it is
consumed, the call's output becomes the narrow value and a ZEXT of it stands in
for the old output until dead code removes it. A call whose prototype locks its
output, or whose output trials are still being scored, refuses. Any trace may
end at a call this way, not only a RETURN pull: a caller that keeps only the
low bytes of a call's result reads the call at that width, so `u_int len =
sshbuf_len(b)` declares an `unsigned int`, a `uint32_t` caller of an unstated
callee does not mask it (`v1 & 0xffffffff`), an ARM caller tests a `bool`
callee's result as a byte, and a function returning a declared `int` on one
path and an unlocked call's result on another returns `int` instead of
printing the declared call zero-extended. An indirect call narrows the same way
as a direct one, and the declared `int` and `unsigned` results of two calls
beside an unlocked one give a single 4-byte return. A declared result that
fills a register pair (i386 `long long` in `edx:eax`) marks no byte unconsumed,
so the RETURN keeps the pair and the unlocked call beside it keeps both halves.
(kuna) A call pull whose dropped bits
are known zero, because the wide input's non-zero mask lies inside the logical
mask, is recorded on the call's spec when the rewrite commits
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_truncarg.rs (note_trimmed_arg)`),
so emission can print the zero-extension C's promotion would otherwise lose
(chapter [09](09-emission.md)). (kuna) A RETURN pull is recorded on the RETURN
op the same way when its dropped bits are known zero and the calling convention
extends a value of the trimmed width by the sign of its type
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_zextreturn.rs (unsigned_trim)`,
`note_trimmed_return`); a later trim of the same RETURN that drops bits not known
to be zero clears the record. Type inference reads it to type the returned value
unsigned (chapter [05](05-types.md)).

(kuna) The RETURN pull refuses to trim a 64-bit integer a 32-bit convention
returns in two registers
(`decompiler/crates/kuna-decomp/src/p3_dataflow/subflow.rs (returns_integer_pair)`):
a value no wider than eight bytes, wider than every single integer register of
the prototype model's output list, and laid out as one integer in the register
file's byte order. That covers the `join` return recovery builds for ARM `r1:r0`,
MIPS `$3:$2` or x86 `EDX:EAX`, and a register that names both halves, SPARC
`o0_1`. When the function writes the high register as zero the RETURN reads
`ZEXT(lo)`. Dead-code analysis counts only the possibly-nonzero bits of a RETURN
as consumed, so `RuleSubvarZext` used to trim the RETURN to the low register:
`u64 ins16(unsigned a, unsigned short b) { return ((a + 1) << 16) | b; }` (ARM
`orr r0,r1,r0,lsl #16; mov r1,#0; add r0,r0,#65536`) printed as
`int ins16(int a0,unsigned int a1)`, and a caller that widens the result
sign-extended the word the binary zero-extends. Kept whole, the function returns
`unsigned long long`, and the zero-extension is the conversion C performs at the
return, with a cast where the word's own C type is signed (`(unsigned int)(a1 + a0)`).
A pair joined against the register order keeps the trim: its high half is not
the convention's high word (on a big-endian target, `$3` above `$2`), so a zero
there says nothing about a 64-bit value. So does a 16-byte pair (x86-64
`RDX:RAX`): no standard C integer spans it, and a zeroed `RDX` there is far more
often the `-fzero-call-used-regs` scrub after an `int` function than an
`unsigned __int128`. Some 32-bit functions have exactly the
bytes of a zero-extended return and still mean a word, and now read as
`unsigned long long`: an i386 `int` function scrubbed by `-fzero-call-used-regs`
(`xor %edx,%edx; ret`), gcc -O0's `int f(u64 a) { return a >> 32; }`, which
copies the high word down and clears `EDX`, and compiler-rt's `rep_clz`.
`--option returnpair single` returns the first register alone for the run, which
restores the word for them.

(kuna) The RETURN pull also refuses to trim a zero-extended word where the
convention sign-extends every 32-bit return value whatever its sign
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_zextreturn.rs (zero_extended_word)`):
the RISC-V and LoongArch LP64 rule of chapter [04](04-calls-and-prototypes.md)
(`kuna_narrowext::sign_extends_any`), and MIPS64 under `narrowext compiler`.
The trim must drop only known-zero bits, and the word's sign bit must be
possibly set; the check applies to the RETURN being pulled and to each constant
RETURN the pull patches directly. There no 32-bit C type is extended the way the
binary extends the value, so the function returns the whole register (GH-865):
RV64 `unsigned long z32m(unsigned long x) { return (x * 3) & 0xffffffffUL; }`
(`slliw; addw; slli a0,a0,32; srli a0,a0,32`) printed as `int z32m(int a0)`,
and a caller widening the result sign-extended what the binary zero-extends; it
now prints `unsigned long z32m(int a0) { return (unsigned int)(a0 * 3); }`. A
constant returned zero-extended, such as `0xfffffff0` beside such a value, no
longer reads as `-0x10`. A word whose sign bit is known clear keeps the trim,
since its zero and sign extensions agree, as do a word the function sign-extends
(`addw`) and a narrower value, which the rule extends by its type's sign
(`kuna_zextreturn`, chapter [05](05-types.md)). Under `narrowext off`, and on
x86 (32- and 64-bit) and AArch64, the function alone keeps the trim: those
conventions leave the bits above a narrow return unspecified, so the printed
`int` callee compiles to the same instructions. Its callers settle it. A caller that computes with the
whole register (`add $1,%rax` after the call) relies on the zero-extension the
callee performs, and its printed C sign-extended the `int` result. In
`decompile-all` such a function is decompiled again with the width its callers
compute with (`Funcdata::kuna_wide_return`, `voidret` in chapter
[04](04-calls-and-prototypes.md)). Where a caller computes with all eight bytes
the pull refuses the trim the same way (`zero_extended_word`); where callers
compute with at most four, a narrower value keeps its trim and is unsigned
instead (chapter [05](05-types.md)).
A convention that extends the value by its type's sign (`inttype`) leaves the
trim alone, since there a caller may read the whole register of an `unsigned
int`. Each trim the pull makes of a zero-extended value is noted on the
function, with whether its sign bit may be set (`Funcdata::kuna_note_zext_word`),
which is what `voidret` asks its callers about.

Three sibling engines share the file. `subflow.rs (SplitFlow)` (trigger
`RuleSplitFlow`, oppool1) splits a double-sized value into hi/lo lanes through
the `decompiler/crates/kuna-decomp/src/substrate/transform.rs
(TransformManager)` machinery when a SUBPIECE proves the halves live separate
lives. `subflow.rs (SubfloatFlow)` (trigger `RuleSubfloatConvert`, group
`floatprecision`) does the same for a float value carried in a wider float
container, converting constant encodings between formats along the way.
The trace refuses to lower `FLOAT_ADD`, `FLOAT_SUB`, `FLOAT_MULT` or
`FLOAT_DIV` below their operand width (`SubfloatFlow::exceeds_precision`).
Inputs widened from a smaller format do not prove that arithmetic in the
wider format can be replaced: lowering an intermediate introduces an earlier
rounding and changes overflow and underflow. Binary32 inputs widened for
subtraction and addition in binary64 therefore keep their widenings and final
narrowing, printing `(float)((double)accum + ((double)neg_theta - (double)local_axis))`.
Conversion-only round trips and arithmetic already performed in binary32
retain their existing simplifications and grouping. This is a correctness
constraint on both forward and backward traces, including divided SIMD lanes.

Both engines also keep every narrowing rounding. `RuleFloatCast` combines two
successive `FLOAT_FLOAT2FLOAT` conversions only when the first is exact (an
identity or a widening); two narrowings round twice, and the direct
narrowing can differ: `(float)(double)0x1.000001000000001p0L` is `0x1p+0`,
while `(float)0x1.000001000000001p0L` is `0x1.000002p+0`. A `SubfloatFlow`
backward trace that reaches a narrowing conversion declines to lower its
result below the narrowed width, since the lowered conversion would bypass
that rounding. Widening-then-narrowing round trips still collapse under the
default NaN policy. This is a value-correctness repair with no option.

(kuna) A widening-then-narrowing round trip can also quiet a signaling NaN:
an x87 `fld`/`fstp` pair or `cvtss2sd; cvtsd2ss` returns `0x7fc00001` for the
input `0x7f800001`. Kuna keeps that effect only under `option nanignore none`,
the policy that keeps every NaN behaviour. The shipped `nanignore compare`
default and `all` drop it as upstream does, since the source most likely held
a plain copy (`*d = *s` compiles to `fldl; fstpl` on i386) and C does not
promise signaling-NaN preservation. Under `none`,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_floatquiet.rs (can_elide)`
permits removing the final conversion only when the input is already quiet.
Floating arithmetic, integer conversion and a conversion to another floating
format produce quiet values; copies and merges require their sources to be
quiet. Non-NaN constants also qualify. Unknown loads, inputs and bitwise sign
operations do not. The provenance walk has a shared 32-node budget; cycles and
larger ambiguous graphs conservatively retain the conversion. `RuleFloatCast`
uses this guard before making an identity COPY; `SubfloatFlow::trace_backward`
uses it before replacing a conversion by a COPY at the reduced precision.

Integer-to-float conversions also retain their rounding width (always on;
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_intfloatround.rs`). `RuleFloatCast`
combines an integer conversion followed by a floating conversion only when
both floating widths match or the intermediate format can represent every
signed source integer exactly. The required precision is one less than the
integer bit width; binary32 has 24 significant bits and binary64 has 53. The
80-bit extended format of x87 and 68k registers has no float-format entry and
counts 64.
Otherwise, signed32-to-binary32-to-binary64 keeps its first rounding, and
signed64-to-binary64-to-binary32 keeps its possible double rounding.
`SubfloatFlow` additionally requires the replacement format to represent every
signed source integer exactly before moving a conversion through the traced
network. Original-width exactness alone would allow new rounding ahead of
comparisons, truncation, or square root. The replacement is never wider than
the original, so its exactness implies the original's, and an x87 network
narrows as before. A constant source needs only its own significant bits, so
`fld1` and `fldz` still narrow. Other unknown formats decline the rewrite. This is an
architecture-independent value-correctness repair; it makes no new floating
exception or rounding-mode contract. It is an option because declining also
moves correct output: an x87 comparison of an int64 conversion stays in long
double where the narrowed form happened to be exact. `off` is upstream's
unconditional fold.

`RuleFloatCast` removes a floating conversion ahead of `FLOAT_TRUNC` only
when that conversion is exact: an identity or a widening. A narrowing keeps
its rounding, because rounding to the narrower format can carry a value
across an integer boundary before truncation: `(int)(float)0.99999999` is 1,
while `(int)0.99999999` is 0. Upstream folds every such pair. This is a
value-correctness repair with no option.

`subflow.rs (SplitDatatype)` (triggers `RuleSplitCopy`/`RuleSplitLoad`/
`RuleSplitStore`, cleanup pool) splits a whole-struct COPY/LOAD/STORE into
per-field transfers using recovered types — described with the type system in
chapter 05, as is lane division (`ActionLaneDivide` in stackstall, over
`subflow.rs (LaneDivide)` (built over `transform.rs (TransformManager)`)).
Splitting a STORE of a loaded value frees the pointer computation of the LOAD and
then the STORE's. When both read the same pointer (`*p = *p`), freeing the first
also frees where the second starts, so `RootPointer::free_pointer_chain` moves the
STORE's start past each Varnode it frees; upstream continues from the freed one.
A constant for a register stays whole where its type is text: the string analysis takes a
number of a literal pool, `0x0a333d70`, for `"p=3\n"`. A register that only carries the
constant to memory is split, because `strcpy(buf, "null")` compiles to that.
`kuna-cli/tests/pool_number_cli.rs` pins it.

`ActionLaneDivide` scans the Varnodes of each laned storage location in
location order and, as upstream does, starts the scan over after every split.
Upstream then traces every Varnode that failed before again, so a function
with a thousand splits traces each failing Varnode a thousand times (hkxc's
0x1401cd7a0: 146,912 traces for 1,001 splits, 37 s). A failed trace changes
nothing, and what it reads is bounded: the Varnodes it reached and every input
and output of the ops that define and read them
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_lanetrace.rs (footprint)`). A
split rewrites only within its own trace's footprint, taken before it is
applied. So the rescan skips a Varnode whose failed trace read nothing a later
split's footprint holds, which would fail the same way, and traces again every
other one (`kuna_lanetrace.rs (FailedTraces)`); the splits, and their order,
are upstream's. A failure keeps only its root and the Varnodes it reached; its
footprint is built when the next split on the same storage location is about to
be applied, which is the footprint the trace read because nothing changes the
IR between splits. A location with no later split builds none, so lane
division costs what upstream's does when nothing is skipped. On 0x1401cd7a0
lane division takes 4 s.

When lane division may downcast and meets a `SUBPIECE` narrower than the lane
it reads, it keeps that `SUBPIECE` as a terminator on the lane where its bytes
start. The `SUBPIECE` offset counts from its own input, which can hold only the
upper lanes of the split register, so the lane is the one at that offset plus
the input's starting position in the register. Counting from the start of the
register instead picked a lane too low by the input's skipped lanes: a silent
read of the wrong lane, or, when the result fell below the input's first lane,
a panic indexing before its piece array (#1157). Upstream Ghidra fixed the
same line as GP-7434. This is a correctness repair with no option.

Once a lane trace succeeds, applying it rewrites the function in stages:
new ops, new varnodes, the old ops removed, the old inputs deleted and the
lane pieces made inputs. A stage can still fail (another input overlapping a
lane piece, a varnode that cannot be deleted), and by then the function is
half rewritten. Upstream throws, failing the function; the action
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionLaneDivide)`) fails it the same way, with the stage's error. It used
to count the failure as a split that was never tried and walk on over the
storage it had already rewritten, so the next varnode it read could be one the
failed split had deleted (`ActionLaneDivide: stale vn`), or the pipeline ran
on over the half-rewritten function. This is a correctness repair with no
option.

One such failure is now caught before anything is rewritten: a transform that
would give a free varnode it creates a second reader
(`decompiler/crates/kuna-decomp/src/substrate/transform.rs
(check_free_fanout)`). The action runs that check once a trace succeeds and
counts a refusal as a failed trace: it tries the next lane size, and the
failure memo holds it like any other failure, since the check reads only what
the trace built. Upstream throws from `placeInputs` and fails the function.
x86 code meets this when instructions share unique-space temporaries: the
three `IMUL`s of `sub_e87b0` in Ubuntu 26.04's bash all compute their flags
through `u0x5a200`, one at 16 bytes, so heritage carries the 16-byte temporary
across blocks from an input at the entry, and its lanes, being unique storage,
become temporaries read by four MULTIEQUALs. The function used to fail with
`laned register split failed part way: Free varnode has multiple descendants`;
it now decompiles without that split
(`tests/stages/kuna-lanedivide-freefanout.xml`). This is a correctness repair
with no option.

The size of a lane comes from the pieces that are read. While a call's arguments are not
decided, it reads the low bytes of every register that may hold one, and upstream takes that
read for a lane too. clang copies two 8-byte stack parameters to the slots of a call through
`xmm0` (`movaps 32(%rsp),%xmm0; movups %xmm0,(%rsp)`). The call's read of four bytes cut the
copy into four lanes, the call took the low one of each slot, and both parameters lost their
upper halves. The same copy through `xmm8`, which holds no argument, was right. So where the
register is also read whole, a piece that only undecided arguments read does not choose the lane
size (`coreaction_render.rs (is_only_a_trial)`), and the copy is split into pointer-sized
lanes. This is a correctness repair with no option (`tests/stages/kuna-lanedivide-trial.xml`).

When `SplitDatatype` divides a constant, `kuna_constantbytes.rs` extracts
byte ranges from its 64-bit payload and returns zero beyond that payload.
For `PIECE` and `INT_ZEXT`, extraction respects the low operand's declared
byte width, including ranges that cross into the high operand. Both endian
orders use the same bounded extraction after mapping the field offset; no
shift wraps at the host word width. Output pieces wider than the host payload
still decline the extended-constant rewrite.

**Which copies the split declines** (`subflow.rs
(SplitDatatype::test_copy_constraints)`). Upstream refuses a COPY whose input is
a function input, whose input and output are address-tied at the *same* address
(the identity copy a heritage guard leaves behind), or whose input is the lone
output of a LOAD (handled by the LOAD split instead). kuna adds one more (DIV-55):
a COPY whose **output Varnode is read-only** — an address the load image reported
inside a non-writable section — is never split. A store into a read-only range is
not something the program performs, and the split is what makes such a copy
*visible*: whole, its input and output share a HighVariable and
`decompiler/crates/kuna-decomp/src/p6_variables/merge.rs
(Merge::mark_internal_copies)` marks it non-printing; split into one COPY per
array element, the pieces land in different HighVariables and P9 prints a block of
per-byte assignments into a `.rodata` string literal. The copies that reach the
gate in that shape were the `return_copy` guards of §3.1 after a block clone had
rewritten them: the clone lost the flag, copy propagation replaced its input with
the stored value, and neither the same-address test nor the flag could recognize
it. `substrate/funcdata_block.rs (CloneBlockOps::build_op_clone)` now keeps the
flag (chapter 08, CFG splitters), so a cloned guard stays an identity copy. The
read-only output test stays, because it is the property that actually matters. The
same invariant is what `substrate/funcdata_varnode.rs (Funcdata::fillin_read_only)`
warns about (`Read-only address (ram,X) is written`) when `readonlypropagate` is
on; declining the split does not depend on that option.

**Which LOADs the split declines** (`subflow.rs (SplitDatatype::split_load)`).
When a loaded value's only use is a COPY, upstream builds the per-field LOADs at
the COPY and writes the fields straight into the COPY's output. The COPY can sit
after a STORE or a call, though. A 4-byte read at `s+7` that spans four `char`
fields, then a byte store to `s->c9`, then the COPY into the return register
printed the four field reads after the store, so the function returned the new
byte. kuna declines the split when a STORE or a call lies between the LOAD and
its COPY, or when the two sit in different blocks
(`subflow.rs (SplitDatatype::store_or_call_between)`). The LOAD then stays whole
and prints as its own statement ahead of the store (`v1 = *(uint4 *)&s->c7;`).
Splitting at the LOAD and keeping the COPY is not the answer: when the COPY writes
a global at the function's return, the pieces land in a temporary and the COPY
into the global stops printing, which drops the global's store. With nothing between the
two, the split still happens at the COPY, as upstream does. This is a strict fix
with no option (`tests/stages/kuna-aliasoverlap.xml` #5 to #8).

**(kuna) Which constant integer writes into a byte array stay whole** (`option
bytestorewidth on|off`, default on,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_bytestorewidth.rs
(stays_whole)`). Upstream splits a constant COPY or STORE into one write per
component of its destination. Into a character array that is what makes GCC's
inlined `memcpy(buf, "abc", 4)`, one `str w1,[x0]`, read as `buf[0] = 'a'; ...
buf[3] = '\0';`, and what lets the stack-string recovery (chapter 05) join chunks
into `builtin_strncpy`. A 4-byte integer that lands in a byte array printed the
same way: one `movl $0x3,0x18(%rax)` through a record view whose `char` array
covers offset 0x18 became `v1[1].preceding[0] = 3;` and three assignments of
`0`. A LOAD from the same address already prints as one access through a cast.
With the option on, `SplitDatatype::split_copy` and `SplitDatatype::split_store`
decline a constant write of two, four or eight bytes whose destination range
lies inside one array of one-byte integer or character elements, unless a
recovery may need its bytes. A write of three, five, six or seven bytes, which
kuna narrows a partly overwritten initializer to, still splits, since kept whole
it has no type to print at and reads as a piece (`rumble_packet._0_3_ = 0x800;`).
So does a COPY that covers a whole byte array held in a register, since kept
whole it prints as an assignment to the array itself (`v20 = 0;` for an
`unsigned char v20 [4]`), and every later use of the register reads the array
as a value with it. The decision reads the write beside its neighbours: the runs
of constant writes in the same block that abut one another at its root (an
address space, reached by a COPY or through a constant pointer read as an
unsigned address, or one pointer plus constant offsets), clipped to the same
array, as bytes in memory order. The write splits when its own bytes are text
followed only by NULs: what an inlined `strcpy` or `strcat` of a literal writes
(`"/\0"` as one 2-byte store) or a short initializer padded with NULs (`"ok"` in
a `char s[8]`, one 8-byte store). It also splits when two of its bytes or more
are characters and the NULs among them read as text too, which is how UTF-16
text in a byte array (`"\\\0C\0"`, `0x43005c` whole) and a table of short
NUL-separated strings (`"/.\0vd\0Hr"`) are written, so their characters still
print one by one. It also splits while any run in the array
holds what a recovery would take: characters to `MINIMUM_SEQUENCE_LENGTH` (four)
elements, counting the leading non-NUL bytes and one NUL after them as
`ArraySequence::form_byte_array` counts, or sixteen equal bytes,
`MemsetSequence::MINIMUM_FILL_BYTES`, and while any run holds four characters
with NULs among them, so the last write of a UTF-16 string (`"c\0\0\0"`, one
character) splits with the rest. Both recoveries collect the array element
by element and give up on the whole array at a wider write, so an integer kept
whole beside a string, in the same run or apart from it, can cost the string;
the check does not model where a recovery may start, so such an array splits as
upstream even where no recovery follows. Any byte but NUL is a character there,
so a string still splits and is joined whether one write or several make it,
escapes and Latin-1 bytes included, and so does an integer whose leading
non-NUL bytes and a NUL reach four (`-2`, `fe ff ff ff`; `1000000`,
`40 42 0f 00`), as upstream splits it. A 2-byte write of one character and a NUL
splits too, since an inlined `strcpy` of a one-character literal writes exactly
that, so a `short` 100 splits. Everything else prints at its own width
(`*(unsigned int *)v1[1].preceding = 3;`): 4- and 8-byte `0`, `3`, `100`
(`64 00 00 00`, the bytes of the string tail `"d\0\0\0"`, which the recovery never
joins alone and no inlined string copy writes), `0x20`, `0x8000`, and adjacent
integer fields whose high bytes are zero, in an array that holds no string or
fill. A run another constant write overlaps without abutting splits, as upstream
does, and so does a write beside a constant wider than eight bytes in the array,
whose bytes a constant's value does not hold. The constant is the value
itself or one of the forms the split itself evaluates, the `INT_ZEXT` of a constant
and the `PIECE` of two. A write into distinct one-byte record fields still splits
into its named fields. Off keeps upstream's split of every such write.

### (kuna) `regnarrow` — a register local at the width its values fit

A `uint8_t` loop counter on ARM lives in a whole register and the compiler
truncates it after every increment (`adds r5, #1; uxtb r5, r5`); a byte read with
`ldrb` stays zero-extended in its register; an x86-64 `unsigned` counter written
through `%eax` is the zero extension of a 32-bit sum in `%rax`, which an index
reads whole. The SSA web that becomes the variable is register-wide, and the
local prints as `unsigned int` or `unsigned long`, with `v = v + 1 & 0xff` in the
body. The trigger rules above never narrow it: the web is read at full width (an
index, a compare, a call argument), and upstream refuses a flow whose container
is consumed beyond the logical value.

`regnarrow` (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_regnarrow.rs`)
looks at every web of register Varnodes that MULTIEQUALs join, and at a single
register definition read at least twice (`narrow_locals`). The nonzero-bit
masks (`ActionNonzeroMask`) of all its members must fit a low 1, 2 or 4 bytes
narrower than the register, and must reach that part's top bit; and every value
that enters the web from outside it must be an explicit narrowing: a zero
extension from at most that width (not of a memory-tied value, which the narrow
web would merge into), a mask by a constant that keeps only those bytes, a
constant, or a copy. A web that is small only by arithmetic (`x >> 24`,
`x / 60`, a counter incremented a few times on straight-line paths) is as often
an `int` as a narrow value and is left alone, and so is a single masked value
with no MULTIEQUAL (`masked_copy`): its narrow value would only be the low part
of the wider one, which every full-width reader widens back into a mask of its
own. No member may be an input or tied to memory.

The web is then rebuilt by `SubvariableFlow` in a zero-extended mode
(`subflow.rs (run_zext_uses)`): every container the flow reaches whose bits
above the logical value are known zero may be read at full width, and such a
reader takes the `INT_ZEXT` of the narrow value in that input slot
(`ZextUsePatch`), which is exactly the value it read before. A copy into
another register (or into a stack slot not tied to memory, so a `-O0` local
spilled to the frame narrows with its register), and an arithmetic or bitwise
reader whose result is consumed only in the low bytes (`v + 1` feeding the
`& 0xff`, a mask whose result is not widened again), are narrowed with the web,
and so is a call argument the callee consumes only in those bytes
(`try_call_pull`) when the call's parameter is no wider than the narrow value
(`narrow_param`). Below `int` such an argument reads the zero extension, which
the argument trimming may drop again and `kuna_truncarg` restores as a cast; a
web of `int` width read at a wider parameter is not narrowed at all, because
C would convert the trimmed `int` argument to the parameter by its declared sign
where the binary zero-extended it. A wider extension, a shift, a compare, a load or store
address and every other reader take the extension. A value the flow reaches backward whose definition it cannot narrow
(a load, a call, a right shift) or whose other readers need its full width is
read through a SUBPIECE after its definition and keeps its width (a leaf). The
flow aborts at a function input, at an `INDIRECT`, at a `RETURN` or the copy heritage puts
in front of one (return recovery splits a returned phi into one return per path,
which a returned extension would stop) and at a user-op's register operand (a
syscall number).
The trace must close: every placeholder op has all its inputs, so the rewrite
is never applied half way, and the zero-pull refusal above does not apply,
since the members themselves change width.

The pass runs in `fullloop`'s `ActionDeadCode` after `narrowargs`, once `mainloop`
has settled, so the nonzero and consume masks it reads are current; a rewrite
makes `fullloop` repeat, and `mainloop` folds the narrow arithmetic
(`v2 = v1 + 1 & 0xff` becomes `v2 = v1 + 1`). A function is rewritten at most
twice (`Funcdata::kuna_regnarrow_runs`). The p-code computes the same values
as before. The printed C does not automatically: C promotes a narrow operand to
`int` before it computes, so a narrowed `v + 1` is 256 in C where the byte
register holds 0, and a promoted sum is a signed `int`. The emission rules for
promoted operands make up the difference where a read depends on it: the
upstream integer-promotion casts at an extension, a comparison, a division or a
right shift, and the kuna unsigned-read and narrow-switch-selector rules of
chapter 9 (`kuna_unsignedread`, `kuna_narrowselector`). The narrow values the
pass creates are recorded (`Funcdata::kuna_regnarrow_values`), and type
inference gives one that nothing else types the unsigned integer of its width
(`unsigned_vote`): the value is the zero-extended low part of a register. The
local is therefore usually declared `unsigned char`, `unsigned short` or
`unsigned int`, but a value loaded through a `char *` keeps `char`, and its
zero-extending reads then print `(unsigned char)` casts. On decbench's
type_match the declared width is what moves: a
`uint8_t` counter or a byte read from a `uint8_t` field matches `char`, and an
x86-64 `int` matches `int`; a local the source declares `int` or an enum but
only ever loads from a byte field narrows too, and the binary cannot tell the
two apart (`tests/stages/kuna-regnarrow.xml`, `kuna-regnarrow-x86.xml`).

### (kuna) `regsigned` — a register local at the width its values are sign extended from

The signed counterpart of `regnarrow`. A `signed char` read with `ldrsb` or
`movsx`, a `short` counter the compiler re-extends with `sxth` after every
update, and an x86-64 `int` widened with `movsxd` all live sign-extended in a
whole register. Their nonzero-bit masks fill the register whenever the value can
be negative, so the masks `regnarrow` reads cannot fit them, and the local
prints as `int` or `long` with an `(int)` cast on every load.

The option is off by default (`narrow_signed`; `option regsigned on` turns it
on, and it is read only while `regnarrow` is on), so the default output keeps
these locals at the register's width. With it on, the same pass
(`kuna_regnarrow.rs (signed_width)`) also takes the webs the masks cannot fit,
seeding at a sign extension or a MULTIEQUAL. Every member must
be defined by a sign extension from at most 1, 2 or 4 bytes narrower than the
register (one of them from exactly that width `w`, which must not be of a value
tied to memory), a MULTIEQUAL, a copy, or a NEGATE, XOR, AND or OR; a constant
copied in must be the sign extension of its low `w` bytes. Any other definition
(arithmetic, a load at the register's width, a call, a function input) leaves the
web alone. So does a member whose value was stored to a frame slot wider than
`w` before simplification removed the slot (`wide_frame_home`, read from the
storage homes the copy propagation keeps): the `-O0` spill of `int v = c;` is an
`int` that holds a sign-extended `char`, and the program's own home for it says
so. A web with no MULTIEQUAL whose sign extensions all widen function inputs is
left alone as well: its narrow value would be the input itself, which every
reader then widens again (`(long)a0 * (long)a0` gains nothing by becoming
`(long)a0 * a0`). And so is a web whose values reach a BRANCHIND within a few
ops (`feeds_switch`): the switch's jump table was recovered for the selector at
its own width, and its model is matched again on the final p-code, through the
selector's definition (an ARM `tbb` indexed by a `short` would otherwise lose
its table).

The web is rebuilt by upstream's sign-extended `SubvariableFlow`
(`subflow.rs (run_sext_uses)`; `sextrestrictions`), extended the way
`regnarrow` extends the zero-extended one (`subflow.rs (sext_route)`). Going
forward, a copy, a phi, a wider sign extension, a NEGATE, XOR, AND or OR, an
arithmetic right shift by a constant, a truncation to at most `w` bytes and a
call argument whose parameter is no wider than `w` carry the narrow value
(each keeps a sign-extended value sign-extended). Every other reader that needs
the register's width (arithmetic, a compare, an index, a store, a wider call
argument, a copy into memory) reads the `INT_SEXT` of the narrow value in that
input slot (`ZextUsePatch` with a sign extension), which is exactly the value it
read before. Going backward the upstream rules stand: only a copy, a phi, a
bitwise op, a sign extension from `w` bytes, a zero extension from fewer bytes
or a constant right shift may define a member, a constant must be the sign
extension of its low part, and a function input of the register's width is
refused, so a value the flow cannot prove sign-extended aborts the whole
rewrite. The flow aborts at an `INDIRECT`, a `RETURN` (or the copy in front of
one), a user-op operand and a switch, as `regnarrow`'s does. The p-code
computes the same values. In the C, the integer promotions make a narrowed
`short` or `signed char` operand an `int` again, which is what the sign
extension computed.

The narrow values are recorded (`Funcdata::kuna_regsigned_values`), and type
inference gives one the signed integer of its width when nothing else types it,
or when the only vote is the `uint` a bitwise op gives its output
(`unsigned_vote`): the program sign-extends the value, so it is signed. A
`short` local therefore prints `short` (`int2`) and a byte `char`. On decbench's
type_match the declared width is what moves: on ARM firmware `int16_t` and
`int8_t` locals that were `int` match, while a source `int` that only ever
holds a sign-extended byte in a register is declared `char`, which the binary
cannot tell apart. The net is small (a few perfect functions on ARM firmware,
none on x86-64), and a narrowed value that a wider reader takes back gains a
cast (`(long)(int)v` on AArch64), which is why the option stays off by default
(`tests/stages/kuna-regsigned.xml`).

### (kuna) `flagwidth` — a flag at the width the program tests it

`RuleSubvarCompZero` takes a comparison of a value against zero whose only
possibly-set bit is bit 0 as proof of a one-bit logical value, and rebuilds the
value's whole flow at that bit. For a flag (`int first = 1; ... if (first)
...; first = 0;`) the flow runs back through the MULTIEQUALs that join the
flag's values, so the register web that would have been the variable becomes
a one-byte `bool`, declared in whatever storage the rebuilt bit landed in: the
zero flag the test wrote (`bool v1; // zf`), a temporary, or the register's
low byte. A gcc `-O2` flag held in `%eax`, `%r12d` or `%r13d` is printed that
way on x86-64 wherever it is tested.

The program states the flag's width in the instructions that test and write
it: a compiler tests an `int` with `test %eax,%eax` (or compares it with `1` in
32 bits), and a `_Bool` with `test %al,%al`, or with `test $1,%sil` on a byte it
zero-extended. `flagwidth`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_flagwidth.rs`) reads that
statement before simplification erases it: `RuleAndCompare` and `RuleAndMask`
turn clang's `test $1,%sil` on a `movzbl`'d byte into a test of the whole
eight-byte register. `ActionStart` therefore records, from the raw p-code of
every instruction (`capture`), whether it compares a value with zero and how:
an unmasked four-byte value is a full-width test; a value masked by a constant,
a byte or an eight-byte value is not. The parity flag x86 computes beside the
zero flag compares a population count, not a value, and is skipped. Every
register narrower than four bytes that an instruction tests is recorded too.

When the compared value is at least four bytes wide (`tested_at_full_width`),
`RuleSubvarCompZero` traces the flow as before and declines it
(`subflow.rs (run_subflow_keeping_webs)`) only when the traced web is one the
program handles only as a four-byte value (`keeps_int`):

1. no member is narrower than four bytes: a flag written a byte at a time
   (`mov $1,%sil`) or produced as a byte (a `setcc`, a `movzbl` load) is a byte
   flag whatever register holds it;
2. no member is masked by a constant, and every recorded test of a member is a
   full-width test, with at least one;
3. the web joins at a MULTIEQUAL of a register whose low byte the language
   names as a register of its own, and no instruction of the function tests
   that byte register: gcc tests a `_Bool` it only ever wrote with 32-bit moves
   with `test %r12d,%r12d`, and gives itself away by testing `%r12b` in another
   web of the same register (coreutils `sparse_copy`);
4. every register member of the web is that one register. A flag the compiler
   moves between registers would keep the copies between them as statements,
   and a copy left at a loop head reshapes the loop: clang `-O1` turned
   `while (!done)` into a `while (true)` around a `do`, and tar's
   `sparse_map_decoder` gained a `goto`, where the one-bit rebuild folds the
   copies into the conditions;
5. no stack member shares its slot with a value of another size: a flag
   spilled into a slot the frame also uses for a pointer would print as
   `*(int *)&p`.

The flag then keeps its register and its width and types as the integer its
constants make it (`int v1; // eax`); every test of it prints as before,
through the truthy form of chapter 9. The MULTIEQUALs of a declined web are
remembered, and any later flow narrower than four bytes that would rebuild part
of them declines as well (`holds`, in `run_subflow_returning` and
`run_ext_uses`): the decline holds for the whole web, so a byte flow from
`RuleSubvarZext` cannot rebuild ssh-keysign's `int found` as
`char v1; // r15b`. A flow that rebuilds a web before any full-width root is
judged is not undone.

Condition 3 is what makes the rule depend on the target. The registers with a
byte of their own are x86's (every x86-64 general register; on x86-32 only
`%eax`, `%ebx`, `%ecx` and `%edx`, so a flag the allocator put in `%esi`,
`%edi` or `%ebp` stays a `bool`) and m68k's data registers. No ARM or AArch64
register has one, and there an `int` flag and a `_Bool` compile to the same
`cmp r3,#0` after the same constant moves, so nothing the program does tells
them apart: without the condition 200 DWARF `_Bool` variables of ARM firmware
in the decbench corpus printed as `int`. With it, ARM and AArch64 output is
unchanged.

A kept flag is an ordinary four-byte web from then on, so when its register
later holds another `int`, the merge of chapter 6 can join the two into one
variable where the one-bit `bool` never could (bash `kill_pid`:
`v3 = 1; ... v3 = killpg(a0,a1); return v3;`). A kept flag's MULTIEQUAL in the
return register does not keep `structsynth` from typing a record a call
returned in that register unless it is the return's own size (chapter 5,
`storage_is_tied`), since only then does the register become one
whole-function variable. The p-code computes the same values either way.
`option flagwidth off` is upstream's rule (`tests/stages/kuna-flagwidth.xml`).

## 3.4 Conditional execution

`decompiler/crates/kuna-decomp/src/p3_dataflow/condexe.rs
(ActionConditionalExe)` (mainloop tail) removes a CBRANCH that re-tests a
condition an earlier block already decided. The candidate — the *iblock* — must
satisfy the two-block merge condition
(`condexe.rs (ConditionalExecution::verify)`), all read-only tests:

1. the iblock has exactly 2 in-edges and 2 out-edges and ends in a CBRANCH
   (`test_iblock`);
2. both in-paths, walked backward through any chain of single-in/single-out
   blocks, reach the **same** *initblock*, itself two-exit — so the iblock is
   purely a re-join of one earlier decision (`find_init_pre`);
3. the initblock also ends in a CBRANCH, and the two branch conditions are
   provably identical or complementary —
   `decompiler/crates/kuna-decomp/src/substrate/expression.rs
   (BooleanExpressionMatch::verify_condition)` matches the boolean expressions
   structurally (complement flips which path is "true"). Two tests of
   `flags & mask` can compute the AND separately if both inputs are the
   same SSA values or equal constants. This does not extend to address-tied,
   persistent or volatile inputs, or inputs defined by a marker such as
   MULTIEQUAL. Two polls of the same address need not read the same value.
   (kuna) Two conditions that mask the lowest bit out of one value match as
   well, whatever copies and negations follow the mask (`LowBit::of`): Hexagon
   tests a predicate as `p0 & 1` or its complement, computed anew at each jump;
4. every op in the iblock other than its branch is removable or movable
   (`test_removability`): no call, no flow-break, no LOAD/STORE/INDIRECT, no
   address-tied output; a MULTIEQUAL's readers must each tolerate the phi being
   pulled back into the predecessors (`test_multi_read` — a RETURN reader only
   in value position, an in-iblock reader only if COPY/SUBPIECE).

In a function whose branches `iteregion auto` records (chapter 08), a
candidate is also declined when its CBRANCH and the initblock's are both
recorded and one of them is a conditional value
(`decompiler/crates/kuna-decomp/src/p8_structure/kuna_o0select.rs (apart)`):
the source tested the condition once for each `?:`, and the two branches print
as two selects.

If verification passes, `condexe.rs (ConditionalExecution::execute)` rewires
the data-flow — each iblock op's output is replaced per consuming block, with
pulled-back MULTIEQUALs materialized in the post-blocks as needed
(`do_replacement`/`get_new_multi`) — deletes the iblock's ops in reverse order,
and splices the block out of the graph
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::remove_from_flow_split)`). The action loops over all blocks until a
full round makes no change, and refuses to run at all while unreachable blocks
exist. An iblock op whose output has **no readers** is removable only once
its space has had at least one heritage pass: before that, the missing readers
may simply not be linked yet. `condexe.rs (ConditionalExecution::build_heritage_array)`
records that per space from `Funcdata::num_heritage_passes`, as upstream. Most
such ops fall to dead-code removal first. They still reach the test when the
space's dead-code delay outlasts its heritage delay (the console
`deadcode delay` command, `tests/stages/kuna-condexe-heritage.xml`), and on
ARM predicated code: a `moveq`/`movne` pair ahead of the re-tested branch
(u-boot `env_attr_lookup`) now collapses into the guarded block.
`condexe.rs (RuleOrPredicate)` (oppool1, group
`conditionalexe`) handles the value-form of the same redundancy: an INT_OR
(or INT_XOR) where one operand is provably zero along the path that reaches it (the
`MultiPredicate` zero-slot analysis) collapses to a COPY of the other operand.

(kuna) **Which 0/1 selects fold into their condition** (`option boolbranch
fold|keep|return|tree`, default tree,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_boolbranch.rs (keeps_branch)`).
`ruleaction_7.rs (RuleConditionalMove)` (group `conditionalexe`) turns a
two-input MULTIEQUAL whose inputs are both boolean, under a CBRANCH root whose
arms are single-predecessor blocks, into a boolean expression: `c || x` or
`c && x` when one input is the constant, the condition itself (`zext(c)` or its
negation) when the inputs are the constants `1` and `0`. Upstream does that
whatever the binary did. For conditional execution it is right: a Thumb
`ite hi; movhi r3,#1; movls r3,#0`, an x86 `cmovg` (`tmp = rm; if (!cc) goto
inst_next; reg = tmp;` in SLEIGH) or an AArch64 `csel` lifts to a CBRANCH that
skips the rest of its own instruction, and the source wrote `v = a > b`. For a
branch instruction it erases an `if` the author wrote: unoptimized `if
(fnmatch(p, s, FNM_CASEFOLD) == 0) return true; return false;` is a `jne` over two
`mov` blocks, and printed as `return fnmatch(p,s,0x10) == 0;`. With `keep`, a
select of the constants `1` and `0` stays a branch when its CBRANCH is a branch
instruction, and the structurer prints the `if` (`if (!fnmatch(p,s,0x10)) return
1; return 0;` once `returndup` splits the shared return; an assignment prints
`v = c ? 1 : 0;` under `iteregion`). The test is the instruction address
(`kuna_boolbranch.rs (is_branch_instruction)`): a conditional-execution guard
falls through into the rest of its own instruction, so one arm block starts at
the CBRANCH's address or still holds an op of it, while a branch instruction is
the last op of its instruction and both arms begin at other instructions. The
block's start address is what survives `ActionConditionalExe`: after it merges a
Thumb `ite` pair into one diamond, both arms' COPYs can sit at the second
instruction's address, and only the first arm's start still names the guard's
instruction. Two kinds of branch instruction still fold, because a compiler
emits them for a source with no `if`. A jump on the unordered result of a float
comparison (`kuna_boolbranch.rs (branches_on_nan)`, a CBRANCH on `NAN(x)` or its
negation): GCC materializes a float `!=` as `mov $1,%edi; ucomisd; jp 1f; cmove
%eax,%edi`, which kept would print `v1 = 1; if (!NAN(a0)) v1 = 0;
read_nan(v1);` (the vendored `nan.xml` datatest) instead of `read_nan(NAN(a0));`.
And a flag the compiler sets with a jump and then only tests
(`kuna_boolbranch.rs (arms_only_assign, only_tested)`): the arms assign the
constant and do nothing else, and the select's value reaches, through copies,
extensions, truncations and joins, only branches and boolean operations. GCC at
`-O0` computes `__builtin_add_overflow` that way (`mov $0,%ecx; add; jno 1f; mov
$1,%ecx; 1: test %cl,%cl`); kept, it would print `v = 0; if (SCARRY8(a,b)) v =
1; if (v)` for a source with no `v`. A flag the author wrote keeps its branch
when its arm does other work (`set = 1; noeval++;`) or the value is returned,
stored or computed with. Selects of a boolean expression (the `c && x` forms) fold as before. `fold`
is upstream's rule. On the decbench corpus the default turns 171 functions at
`-O0` and 45 at `-O2` (ARM firmware whose compiler used a branch rather than an
IT block) into exact matches of the source's control flow and loses 3, where the
source wrote `return c ? 1 : 0;` or kept a flag the new output also shows
(`tests/stages/kuna-boolbranch.xml`, `tests/stages/kuna-boolbranch-thumb.xml`).
`return` is `keep` at this rule; it adds one re-spelling on the final tree,
for a function whose whole body is a guard on a short-circuit condition that
returns 1 or 0, which this rule cannot fold under any value (§8, *boolbranch
return*). `tree` is `keep` at this rule too; it also re-spells the 0/1 return
tails of optimized functions (§8, *boolbranch tree*).

**Conditional constants.** `decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionConditionalConst)` (mainloop tail, wrapper over
`decompiler/crates/kuna-decomp/src/p3_dataflow/condconst.rs (condconst_apply)`)
propagates the knowledge a CBRANCH creates: after `x == k` branches, `x` *is*
`k` on one out-edge (and a raw boolean is 0/1 down its two edges). Every read
of the varnode dominated by the constant edge is rewritten to the constant
(`condconst.rs (propagate_constant)`), constants are pushed through ops whose
other inputs are constant by direct evaluation (`condconst.rs (push_constant)`),
and — the phi case — a MULTIEQUAL input arriving on the constant edge is
replaced by a freshly-placed constant COPY in the edge's predecessor block,
but only when excising that edge leaves no alternate data-flow path rejoining
the original value (`condconst.rs (handle_phi_nodes)`; multiple disconnected
edges that flow together downstream get one shared placement).

A RETURN cannot take a constant input, so a dominated read by a RETURN gets
the constant through a COPY placed just before it, written at the varnode's own
storage. Upstream then stores that COPY in the RETURN's slot 1, which is the
return value only once return recovery has trimmed the RETURN to its address
and value. While the function's output trials are still open, a RETURN reads
every trial register — rax in slot 1, rdx in slot 2 on x86-64 — and a constant
known for rdx then replaced the rax slot: a function with a second RETURN
reached only when `rdx == 0` printed `return 0;` there instead of the entry
value. That happens whenever the output container outlives the first mainloop
iteration (a model with a delayed heritage space, or the `kuna_condexeret.rs` extra
pass, 04 §4.4). kuna stores the COPY in the slot that actually reads the
varnode (`condconst.rs (propagate_constant)`); on a trimmed RETURN that is slot
1, as upstream.

(kuna) A CALL keeps its read when only the low part of an incoming register is known
and the callee was recovered to read more of that register (`condconst.rs
(propagate_constant)`, `kuna_wholeinputarg.rs (callee_reads_more)`). After
`if ((unsigned short)x == 0)` the register is still handed on whole, and `h(0)` for
`h(x)` lost the upper half. The call later takes the whole register (04).

A block whose last op is a CBRANCH is read as a two-way branch, so
`condconst.rs (condconst_apply)` skips one carrying fewer than two out-edges rather
than indexing off the end of its edge list. The `funcboundflow` truncation used to
produce one; the guard keeps a malformed graph from killing the process before the
pass that malformed it can be identified, but it does not by itself make the emitted
C right.

(kuna) **Loop-block COPY placement** — GH-9203: that materialized COPY could
land inside a *loop* predecessor block, re-executing a supposedly
loop-invariant `= 0` every iteration and malforming the do/while.
`condconst.rs (handle_phi_nodes)` declines the placement when the predecessor
has a loop in-edge and leaves the phi edge untouched (always on; DIV-3 —
corpus-neutral, 0 of 675 assertions changed).

## 3.5 kuna peephole rewrites

Kuna-added transforms live beside the upstream rules, each resolving an
open upstream issue (the sanctioned `(kuna)`-tag exception: their
`phases.toml` rows record `ghidra-upstream` as lineage because an upstream
*issue*, not upstream code, specified them — the GH number is the row's
`issue`). The ones that are still options share one wiring pattern: the rule
is registered with its own baked-in enable flag off (the pool still dispatches
it), so each `apply_op` defers per-op to the live gate on the per-function
architecture snapshot (e.g. `kuna_addcarrychain.rs (RuleAddCarryChain::apply_op)`
testing `add_carry_chain`) — which makes them subject to the flag-copy hazard
of §0.5 — and every gate's engine default is set in
`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)`, mirrored by the `default` column of
`decompiler/crates/kuna-decomp/phases.toml` (the source quoted below; the
DIV-2/DIV-3 rows of `docs/history.md` carry the ablation evidence). With a
gate off, the rule returns 0 unconditionally and output is byte-identical to
upstream. The rules marked *always on* below carry no gate: their off value
only reproduced an unfolded idiom, so they run unconditionally. Full option
metadata: [docs/options.md](../options.md).

**globalarrayanchor** —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_globalarrayanchor.rs
(preserve_array_base)`.
With `option globalarrayanchor on` (default off), constant collection defers
combining an exact mapped array base with a negative whole-element displacement
in an element-scaled LOAD/STORE address. A named opaque (`TYPE_UNKNOWN`) object
also qualifies, with byte-sized offsets rather than an inferred element type.
This leaves the exact base available to constant-pointer recovery; subsequent
pointer rules can render the bias in the index. A name-locked declaration may
have an index origin larger than its extent: 23 bytes can be indexed by slots
53..75 after subtracting 53. Inferred arrays retain the extent bound. In
particular, a guessed string whose address matches the positive low half of a
split negative offset is not evidence of a pointer base. Neither is a declared
object at a page-aligned address when the bias fits a signed 16-bit low half:
MIPS `%hi`/`%lo`, PowerPC `@ha`/`@l` and RISC-V `lui`/`addi` pairs split one
address that way, and the high half equals whatever object starts on that
boundary. The opaque-object and beyond-extent admissions therefore decline
every such pair, whether or not a symbol covers the folded address, which
keeps its main-branch rendering (the containing object or the literal). A
declared base that is not page aligned is a complete materialized address
with a separate displacement, which a split cannot produce, and still anchors.
Variable coefficients must be element-size multiples. No nearby-symbol search
is performed. Ordinary arithmetic, unmapped addresses, unaligned byte
offsets, shared address trees and non-byte-addressed access spaces retain normal
folding. Pointer-typed variable terms also decline.

The check follows single-use additions, same-width copies and casts to the
LOAD/STORE address root, so multiple indices are judged as one expression (at
most 64 outward nodes and 256 inward nodes). Unused pure COPY/CAST readers do not
count as sharing; auto-live outputs and indirect-source operations still do.
Only unshared constants eligible for pointer inference in the unique compatible
access space are held. Literal COPY/OR expressions may supply the base before
ordinary constant folding finishes. Byte-array symbols, including mapped string
arrays, accept coefficient one as an element index; access width does not
change the test.

The guard is inactive without a scheduled constant-pointer action,
constant-pointer inference or type recovery,
from the fourth constant-pointer pass, or once recovery has checked and declined
the base after it folds to a constant varnode. The guard does not suppress
COPY propagation or constant OR folding in the ordinary rule pools. An all-constant inner addition also defers folding when the full
memory address meets the same test; unrelated constant expressions still fold.
The option is a readability choice: the disabled form still computes the
original machine address. The catalog default is off; aggressive enables it,
including auto when the input size selects aggressive. An explicit
`option globalarrayanchor off` after mode selection restores ordinary folding.

**addcarrychain** (GH-8913) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_addcarrychain.rs
(RuleAddCarryChain)`, oppool1, fires on PIECE. Pattern: the reassembly of an
8-bit carry-chained add, `PIECE(hi, lo)` where `lo = INT_ADD(a, b)` and
`hi = INT_ADD(hipart, carry)` with `carry` the carry of `(a, b)` — either a raw
INT_CARRY or its const-folded `INT_LESSEQUAL((-b) & mask, a)` form, matched
through CAST/COPY chains. Rewrite: one wide `INT_ADD(PIECE(hipart, b),
ZEXT(a))`, recovering the single 16-bit addition the 6502-class ADC pair
implements. The rule is always on.

Carry-chain and array-stride helper outputs use
`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs (new_unique_out)`
instead of private copies of the bank allocation sequence. The shared factory
links each definition and assigns its HighVariable when high-level variables
are already enabled; it also owns lane bookkeeping. Pattern guards, opcode
metadata, graph-edit order and option gates are unchanged. The ordinary
schedule applies these rules before high-level assignment, while direct rule
invocations must also preserve the function's existing high-level state.

**booleanmask** (GH-1282) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_booleanmask.rs
(RuleBoolSignShift)`, oppool1, fires on INT_SRIGHT. Pattern:
`(b << k) s>> k` with the same non-byte-aligned `k` on both shifts (the
byte-aligned case already belongs to `RuleLeftRight`), where the pre-shift
value's known-nonzero mask fits entirely below the shifted-out bits. Where the
top bit of the field is the only one that can be set, the value is 0 or that bit
and becomes `INT_2COMP(b)` (`0 - b`): `(b & 1) << 31 s>> 31` is 0 or all-ones,
which the surrounding compare rules then clean to a plain boolean test, and
`(b & 2) << 30 s>> 30` is 0 or -2. Where the top bit is known clear the value is
`b` itself. Any other field keeps its shifts. Always on.

**cancelbytearithmetic** (repipe `cancelling-byte-arithmetic-splits`) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_cancelbytearithmetic.rs`
owns the exact graph matcher; a small hook remains in the
upstream-derived `RuleSubCommute::apply_op` because the witness begins at its
`SUBPIECE(INT_LEFT(...),0)` arm. Pattern: an outer one-byte add whose inputs are
`low8(x << s)` and an inner add containing both an independent value and
`low8(x) * (-2^s mod 256)`, for constant `1 <= s < 8`. The two terms cancel for
every byte value, so the outer add is rewritten directly to a COPY of the
independent value. The matcher requires the same `x`, byte width and zero
offset in both SUBPIECEs, the exact modulo-256 coefficient, and a sole-consumer
chain from each intermediate result to the root. It accepts either operand
order for both adds and the multiply.

The filed witness additionally requires `x` to be the pure result of an
`INT_AND` with two nonconstant inputs. Constant masks and direct CALL/LOAD
producers decline. Wrong coefficients, sources, widths or offsets; shared
intermediates; variable or out-of-range shifts; and all unrelated
RuleSubCommute arms also decline. The fold does not push a SUBPIECE through the
shift and never creates narrow shift arithmetic, avoiding signed `char << s`
in emitted C. The original INT_ZEXT/PIECE route is unchanged. Always on.

**simdlane** (repipe `simd-constant-string-initializer`) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_simdlane.rs
(RuleSimdShuffleLane)`, oppool1, fires on SUBPIECE. *Pattern:* a one-byte lane
read of a byte-shuffle user op whose mask is constant — `SUBPIECE(CALLOTHER
pshufb(src, m), k)` with `m` a constant Varnode. `pshufb` has no p-code
semantics (the x86 SLEIGH spec models it as an opaque CALLOTHER over a 16-byte
value), so after `ActionLaneDivide` splits the vector consumers into byte lanes
every lane read is a SUBPIECE of something nothing downstream can see through,
and neither `RuleSubExtComm`/`RuleSubZext` nor copy propagation can collapse
them. *Rewrite:* the instruction is a pure permutation with an exact per-lane
definition once the mask is known, `dst[i] = (m[i] & 0x80) ? 0 : src[m[i] &
(N-1)]`, so the lane read becomes `SUBPIECE(src, m[k] & (N-1))`, or a COPY of
the constant `0` for a zeroing mask byte. It is an identity, not a heuristic.
Once every lane read is re-anchored on the source the CALLOTHER loses its last
reader; for the standard byte-broadcast idiom (`pxor xmm2,xmm2; pshufb
xmm0,xmm2` — an all-zero mask) all sixteen lanes resolve to `SUBPIECE(src, 0)`
and collapse into one value. *Bounds/failure:* only a user op the architecture
registered under a shuffle name (`kuna_simdlane.rs (SHUFFLE_USEROP_NAMES)` =
`pshufb`, `vpshufb`; the ids are resolved once per program in
`Architecture::build_arch_handle` and carried on the `ArchContext`, since a Rule
cannot reach the userop table); only the three-input form whose two operands and
output all have the vector width; only widths 8 (MMX) and 16 (SSE); only a
ONE-BYTE lane read, because a wider SUBPIECE of a shuffle is a concatenation of
lanes and not another SUBPIECE. A mask wider than eight bytes does not fit a
`uintb` offset and is accepted only at value `0`, where the offset IS the whole
value and every lane byte is provably zero — the broadcast mask, and the only
wide constant mask the engine constructs. Always on.

**Wide-slice SSA reduction** (always on) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_wideslice.rs
(RuleWideSlice)`, in the repeated analysis pool. Heritage widens each partial
lane write of a vector register by joining it with the bytes below it
(`normalize_write_size`), so a run of byte writes leaves intermediates 2..15
bytes wide, and `RuleConcatZext`/`RuleConcatZero` keep manufacturing such widths
while they fold zero lanes. Nothing upstream takes a 9..15-byte value apart
again: `SubvariableFlow` stops at a 64-bit mask, `RuleDumptyHump`,
`RuleSubCommute` and `RuleShiftSub` do not cross a piece boundary, and lane
division accepts only lane-aligned `PIECE`s. The rule pushes the demanded
`SUBPIECE` through `PIECE`, byte-aligned logical shifts and
`INT_AND`/`INT_OR`/`INT_XOR` as bitvector identities — a slice straddling a
`PIECE` becomes a `PIECE` of two slices, a slice reaching into a shift's zero
fill becomes a zero-extended shorter slice — without matching a function
signature, loop, source type or vector instruction. Free inputs, type locks,
precision marks, invalid ranges, non-byte shifts and arithmetic shifts are
refused.

Power-of-two widths stay with `ActionLaneDivide`, `simdlane` and
`constspaceload` to preserve their view of register lanes. The rule runs during
simplification because other rules can recreate the odd widths after heritage.
It leaves all 675 datatest assertions unchanged.
`tests/stages/kuna-wideslice.xml` pins clang
`-O3` SSE byte-unpacking (eight direct lane additions, no 13-byte locals and
no `SUB13x` reads);
`gh275-spillargtrial.xml` independently exercises a 12-byte packed-double tree.

**Common subexpressions** — `decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs
(cse_eliminate_list)` merges two equal readers of one value. An op that reads the value
twice (`x s>> x`) is in the list twice and is not merged with itself, which would count
as a change on every pass.

**Division width** (always on) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_divnarrow.rs
(RuleDivNarrow)`, in the repeated analysis pool after `modopt`. A hardware
divide takes a dividend twice as wide as its divisor: x86-64 `xor edx,edx; div
rcx` lifts to a 16-byte `INT_DIV` of two zero extensions, `cqo; idiv rcx` to a
16-byte `INT_SDIV` of two sign extensions. `RuleSubCommute` narrows the division
by moving the one `SUBPIECE` that reads it through both extensions, and it stops
in three cases: the dividend is a constant (`SIZE_MAX / n`, whose
`(0 << 64) | 0xffffffffffffffff` constant folding leaves assembled, being wider
than 8 bytes), the divisor is a constant still extended from more bytes than the
read takes (`n / 4` with a 32-bit `n` in a 64-bit divide), or the quotient has
more than one reader. For a division, remainder, signed division or signed
remainder of 8 to 16 bytes (a reader of a few bytes can have cut the 16-byte one,
to 12 say) the rule shows that each operand is a constant, zero
extension or sign extension that fits the lower half (4 bytes of 8, else 8),
divides at that half and
extends the result: `zext(a) / zext(b) => zext(a / b)`, `sext(a) s/ sext(b) =>
sext(a s/ b)`, and the same for the remainders. `SUB164(ZEXT416(n) /
ZEXT816(4),0)` prints as `n / 4`. A constant counts through the operations that
assemble it, so `LONG_MAX / n`, whose dividend is the `cqo` extension of
0x7fffffffffffffff, narrows too. *Bounds/failure:* the most negative value
divided by -1 fits the wide signed division and not the narrow one, so a signed
division is narrowed only when a constant or a narrower operand rules that pair
out, or when the division is x86's `idiv` of a two-register dividend (16 bytes
in 64-bit code, 8 in 32-bit) and every read takes its low half: that instruction
faults on the pair itself. `(long)a / b` of two 32-bit values in a 64-bit
register does not, and keeps its width, as does a doubleword divide on a target
that does not fault. A signed division also refuses a negative constant whose
literal is unsigned in C, which are the most negative value of either width and
an 8-byte constant from -0xffffffff to -0x80000000: `a / -0xfffffffd` would
divide by 3. So are refused a dividend with a real high half, a free operand and
a 16-byte constant whose bit 63 is set (its high half is not recorded). Where
`RuleSubCommute` applies, or `RuleSubZext` is about to fold the read into its
extension, the division is left to them. A result that arithmetic takes at its
full width, directly or through copies, keeps it: a narrower division would only
move the extension behind it, and would hide it from `RuleModOpt`, which makes
`x % c` of `x - (x / c) * c` at one width, and from the next step of a long
division, which prints as `(hi % d << 0x20 | lo) / d`. An 8-byte remainder
shifted into the high half is followed through its 4-byte register as well, so
the first step keeps that form when its dividend is a constant.
`tests/stages/kuna-divnarrow.xml` pins each shape.

**De-vectorized reductions** (`option devectorize`, default **off**) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_devectorize.rs
(ActionDevectorize)`, in the fullloop tail beside the stack-guard and
security-check strippers. clang and gcc vectorize `for (i) sum += a[i]` into a
guard `length >= S`, a stride-S loop with one accumulator per lane, a
horizontal fold, an early return when `length & -S == length`, and a scalar
copy of the loop that finishes the remainder or, when the guard failed, runs
from zero. After the wide-slice reduction the vector arm is S copies of the
scalar body in a different order. The action matches the whole shape on SSA and
proves it: the accumulators and the induction variable start at zero; each lane
zero-extends a disjoint E-byte slice of a load at `base + i*E + c`, and the
lanes tile exactly S elements for a power-of-two S the guard bounds. The lane
count must equal S before checking offsets in place, so a large stride encoded
in the input cannot cause an allocation proportional to S; expected offsets
must not overflow. The fold adds every accumulator once; the scalar loop starts
at `length & -S` with the fold, or at zero with zero, steps one element and
exits at `length`; both exits
hand back their sums (the early return and the scalar exit, or a shared join
whose other phis agree slot for slot); no block of the arm, the remainder loop,
the else block or the scalar exit writes global storage, so nothing the
remainder loop computes besides the sum can be observed; and nothing defined in
the arm is read outside it except on a phi slot of the join. A lane must lie
inside the bytes of the load it is sliced from, and a signed guard against a
negative constant proves no lower bound. Integer addition is associative and commutative modulo 2^(8Z), so
the scalar loop from zero computes the same value on every input; the guard's
vector edge is removed (`remove_branch`) and the arm is collected as
unreachable. The option ships off because the rewrite erases the stride, the
handoff alignment and the duplicated body, which a reader of the binary may
want; like every on/off default-off option it is in the `aggressive` preset,
so `--mode auto` turns it on for inputs under the aggressive size threshold.
Floats, saturating and sign-extended lanes are not matched, and neither is a
vector loop the compiler also unrolled (two vector iterations per trip with an
odd-trip epilogue, clang 14's x86-64 `-O2`/`-O3` default) nor any gcc 11 shape
measured.
`tests/stages/kuna-devectorize.xml` runs the byte-sum witness in both passes
(off: the guard, eight accumulators, fold and remainder loop; on: one
`do { v1 += bytes[v2]; ... } while (length != v2)`);
`tests/stages/kuna-devectorize-effects.xml` keeps the vector arm of two
hand-written sums whose exits disagree on a global store.

**Inline string lengths** (`option strlenscan`, default **on**) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_strlenscan.rs
(ActionStrlenScan)`, in the fullloop tail right after `devectorize`. gcc up to
version 9 (at -O1 and above) and older MSVC expand `strlen(s)` inline as
`or rcx,-1; xor eax,eax; repnz scasb; not rcx` (ECX on 32-bit x86). The
SLEIGH repeat prefix lifts the scan as a loop inside one instruction: a head
`H` that leaves when the count is zero and otherwise enters a body `B`, which
steps the count down and the pointer up, reads a byte, and returns to `H`
while the byte differs from AL. Upstream prints it as a do/while over the
string and `~count - 1` wherever the length is used. Once mainloop has settled
the count and the byte searched for to constants, the action matches the two
blocks on SSA. Every op of `H` and `B` sits at one instruction address, `H` is
entered from one block outside and from `B`, `B` only from `H`, and both leave
to the same exit `E`. It then proves the following. `H` holds exactly two phis,
the count, which enters as the all-ones constant of its width, and the pointer.
`H` leaves to `E` exactly when the count is zero; this is evaluated over
boundary values of the count, the condition reading nothing but the count and
constants. `B` decrements the count by one and increments the pointer by one, so
the direction flag is clear. It reads one byte through the pointer and computes
only pure values of loop values, its own results and constants. It returns to
`H` exactly when that byte is not zero, which is checked for all 256 values and
so also proves the byte searched for is zero. Nothing outside the loop reads a
loop value except through `E`'s phis, and the count only through a bitwise NOT,
the first step of every length computation built on it. Any other use of the
count declines the rewrite. The count starts at all ones and loses one per byte,
so it reaches zero only after the whole address space has been read; the
zero-count exit is never taken and the loop ends after `strlen(s) + 1` bytes
with the terminator read. The rewrite places `len = strlen(s)` at the top of
`B` (a `CALLOTHER` of the typed builtin `BUILTIN_STRLEN`, `char *` in, an
unsigned integer of the count's width out; `p5_types/coreaction_infertypes.rs
(output_type_local)` and `input_type_local` read those types). It then gives
every value `B` hands to `E` its final-iteration value: the count
`~(len + 1)`, which the NOT after the loop folds back to `len + 1`
(`RuleNegateNegate`); the pointer `s + len + 1`; and the byte read, zero, from
which the flags follow. Finally it removes the zero-count edge and the back
edge (`remove_branch`), so `H` and `B` run once and the next mainloop pass folds
the rest. Every scan a function holds is matched first and rewritten in the same
pass, so the fullloop repeats once however many there are. The builtin keeps the
call flag `CALLOTHER` carries, because its value depends on memory: a store, a
call or a `free` after the scan changes what a later `strlen` would return. So
it is ordered like a call. `ActionMarkExplicit` inlines it only where the
call-return fold allows (one reader, in the same block, with nothing between
them), the implied-cover check keeps it from moving past a store or a call,
the multiplier never duplicates it into several readers, and two of them on
different paths are never merged at a join. The printed `strlen` is therefore
taken where the scan was. A scan for any other byte (a `memchr`-like loop), one
whose count starts elsewhere, one whose raw count is read, and one stepping
backward keep their loops.
`tests/stages/kuna-strlenscan.xml` runs gcc 9 -O1 functions in both passes. The
default pass shows `return strlen(a0);`, a length read twice as one variable,
two lengths in one expression in order, a length taken before the store and
before the call that follow the scan, an inlined `strcat` taking its length once
before its two stores, a length on each side of a branch read after the join,
and the two non-length scans still loops. With the option off every scan is a
loop with `~v3 - 1`. `kuna-cli/tests/strlenscan_round_trip.rs` prints gcc 9
-O1/-Os x86-64 and -O1 i386 builds with the option off and on, and compiles the
x86-64 ones beside the source, with buffers whose bytes past the terminator are
not zero, to check each printed function computes the same values.

**Divide steps** (`option divsteps`, values `off`, `on` and `always`, default
**on**) — `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_divsteps.rs
(ActionDivSteps)`, in the fullloop tail right after `strlenscan`. TriCore 1.3
divides a word with `DVINIT`, four `DVSTEP` and, for signed operands, `DVADJ`.
SLEIGH lifts each step as an eight-round loop inside one instruction, so `a % 7`
printed as four loops. The pass takes a loop of one block whose operations all
sit at one address, whose counter leaves after a fixed number of rounds, and
which carries one remainder and one quotient. It evaluates a round over sums of
those two values, the quotient's top bit and the divisor, for both outcomes of
the comparison and, for a signed step, each pair of operand signs. The result
must be a step of restoring division: the divisor is taken off the shifted
remainder exactly when it fits, and the outcome enters the quotient.

Loops form a division when each starts with the pair the previous one leaves,
all have one divisor, the first remainder is zero (or the dividend's sign), and
the rounds consume every dividend bit, at the top of a zero-filled word for the
byte and halfword `DVINIT`. The remainder then never exceeds the dividend bits
read so far, so the shift cannot wrap. For a signed division the values computed
after the last step must be the corrected quotient and remainder, evaluated for
each sign and for a remainder of `-|d|` and any other. Then `INT_DIV`/`INT_REM`
or their signed forms take their place and the back edges are removed. The
sequences are matched again after each rewrite, because one division may read the
result of another (`a % 7 % 5`).

The hardware gives a result for a zero divisor and for the most negative word
divided by -1, where C has none. Under `on` the divisor must be a constant other
than those, or a branch above the steps must be decided by it and lead elsewhere
for them. `always` drops this condition, like the C of a `DIV` instruction.
Three steps, a second divisor, a remainder read between steps and a signed
sequence without its correction keep their loops.
`tests/stages/kuna-divsteps.xml` shows each of these cases.

**Inline copies, fills and compares** (`option repstring`, values `off`, `on`
and `frame`, default **frame**) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_repstring.rs
(ActionRepString)`, in the fullloop tail right after `strlenscan`. On x86 a
copy, fill or compare a compiler inlines (gcc and clang at `-Os`, gcc's
`-minline-all-stringops`, MSVC with `/Oi`) is one `rep movs`, `rep stos` or
`repz cmpsb`, which SLEIGH lifts the same way as the scan above: a head `H`
that leaves when the count is zero and otherwise enters a body `B` that returns
to `H`. The action matches the pair on SSA when every op of `H` and `B` sits at
one instruction address, `H` is entered from one block outside and from `B`,
and `B` is entered only from `H`. `H` must hold only its branch, the zero test
of the count (`n == 0` taking the exit or `n != 0` taking the body) and phis.
No other target lifts an instruction to this shape, so the action is inert
there. Every pointer the loop steps (the destination, and the source or both
compared operands) must be as wide as an address of the default data space or
as a pointer of the compiler spec. An x86-64 instruction with an address-size
override (`67 f3 ab`) steps EDI and ESI, which wrap within 4 GiB: with `EDI =
0xfffffffc` and `ECX = 2`, `rep stosd` stores its second dword at `0x0` and
leaves `RDI = 4`. No `memcpy`, `memset` or `memcmp` can wrap, so such a loop
is left alone and prints with its 32-bit pointer arithmetic, as it does with
the option off; that includes gcc `-mx32` code read under an x86-64 target,
whose compiler specs have 8-byte pointers. On i386 the pointers are 32 bits
wide, as wide as the address space, and under `x86:LE:64:compat32` (32-bit
code on the 64-bit model, whose compiler specs have 4-byte pointers) they are
the program's own pointers, which wrap only where its address space does, so
both still match. 16-bit code is unchanged: a `DI`/`SI` instruction stores
through `segment(ES,DI)`, which is not a stepped pointer, so it never matched,
and one with an address-size override steps EDI and ESI, as wide as an address
of `x86-16.sla`.

*Copies and fills.* `B` leaves only to `H`, and `H`'s phis are the count, the
destination and, for a copy, the source. `B` must step the count down by one
and each pointer up by the element width `w` (1, 2, 4 or 8; the steps are read
through COPYs, `INT_ADD`, `INT_SUB` and `PTRADD`, so a pointer that steps down
because the direction flag is set does not match), store one element through
the destination, and either load that element through the source (`movs`) or
store a value defined before the loop (`stos`). Nothing outside the loop may
read a value `B` computes. A frame location heritage did guard the element
store with (an `INDIRECT` on the store and a phi in `H`, for an address-taken
local the destination might alias) is kept: the rewrite gives it an `INDIRECT`
on the builtin, so a read of it after the loop still sees the write.

A destination in the function's own frame (the incoming stack pointer plus
constants, through copies) is taken only under `frame` (`on` declines it, the
behaviour before the value existed) and only when the count enters as a
constant `n`, so the builtin writes exactly the frame bytes `[d, d + n * w)`
from the destination's stack offset `d`. A struct zeroed or copied into a local
(`memset(&st, 0, sizeof st)`, `struct utmp ut = *p`) is this shape. The builtin
is placed after heritage, where the frame's SSA values already stand for what
the slots hold, so the rewrite settles three things:

* Values read past the loop. A frame value overlapping the range, defined
  outside the loop or an input, that a read after the loop sees as it was
  before (a read reached from `H`'s exit along a path that does not pass the
  value's own definition) is one heritage carried past the element store
  because no `INDIRECT` guarded the store with that slot. The builtin gets an
  `INDIRECT` with that value as its input and the read moves to its output,
  as for a guarded slot. A read `H` does not dominate would need a phi, so the
  loop is kept; so is one whose body reads a frame slot (a guard of the
  element load would leave with the body) or whose range holds a slot heritage
  has not linked yet.
* Later heritage. The builtin carries the `kuna_framebuiltin` op flag, and
  `kuna_memoryguard::guard_frame_builtins` gives it an `INDIRECT` for every
  stack range a later heritage pass links that overlaps its constant range, as
  `guardStores` would have done for the loop's store. A read that becomes a
  frame slot only after the rewrite (through the final pointer, now the
  destination plus a constant) sees the write.
* Layout. The store guard of the loop made the range one array when the frame
  was laid out (`MapState::addGuard`); with the store gone,
  `funcdata_spacebase.rs (gather_open)` adds the same open range for each
  flagged builtin, of elements as wide as the widest of 8, 4, 2 and 1, no
  wider than a stack address, that divides both `d` and the length (a
  `builtin_memset16`/`32`/`64` uses its own). Slots written or read around the copy print as elements of the array
  the builtin takes (`builtin_memset(v1,0,0x40); v1[3] = a0;`), not as
  separate locals the C would leave uninitialized.
* Merging. The loop's STORE was one of the ops a register may not be joined
  to an address-tied frame variable across (`StackAffectingOps`); each
  flagged builtin takes its place there, as a call does
  (`funcdata_merge.rs (populate_affecting_ops)`), so a register live across
  the fill of one request is not merged into a field of another
  (`tests/stages/kuna-zeroloopfield.xml` runs both forms).

Heritage's half is unconditional: the indexed-store guard of the stack
(`kuna_stackstoreguard.rs (store_bound)`) bounds a store it cannot bound from
its pointer to a provisional window of four elements (before the fallback
covered the whole provisional window, above), so a `rep stos` of eight
words left the slots past the fourth unguarded and a read of one after the loop
was linked to the value stored before it (gcc's `a[5] = x + 1; rep stosq;
return a[5]` printed `return a0 + 1`). When the store is the element store of a
rep loop whose count enters as a constant and whose destination enters in the
frame (`kuna_repstring::rep_store_window`), its window is the whole `[d, d +
n * w)`.
The rewrite places the builtin in `H` before its branch, over the values
entering the loop: `builtin_memcpy(dst, src, n * w)` for a copy;
`builtin_memset(dst, c, n * w)` for a fill whose value has the same byte
throughout (`stosb` always, a constant such as 0); and
`builtin_memset16`/`32`/`64(dst, value, n)`, whose count is in elements, for
any other fill of 2-, 4- or 8-byte elements. It points every read after the
loop of the count at 0 and of a pointer at the pointer plus `n * w`, and removes
the edge into `B`; the next mainloop pass deletes the unreachable body and the
single-input phis. `rep movs` is defined for a destination that overlaps its
source ahead of it, as an LZ77 decoder's match copy does on purpose, and
`memcpy` is not; the rewrite cannot tell the two apart, which is what the
option is for.

*Compares.* `B` leaves two ways, back to `H` and out. It must step the count
down by one and two pointers up by one, load one byte through each, and
otherwise compute only pure values; that it returns to `H` exactly while the
two bytes are equal is checked by evaluating its branch for all 65536 byte
pairs, which is what makes the instruction a `repz cmpsb` (a `repnz`, or a
compare of wider elements, keeps its loop). The first operand `a` is the
pointer whose byte a subtraction or ordered compare in `B` reads first, so the
carry flag reads `a[i] < b[i]`. `r = builtin_memcmp(a, b, n)` is placed in `H`.
Every value the code after the loop reads is then restated in terms of `r`, by
evaluation rather than by flag name. A value `B` computes is seen after the
loop only for the first pair that differs, and over all 65280 such pairs it
must be one constant (the zero flag, 0), `x < y` (the carry flag, `r < 0`) or
`x > y` (`0 < r`). A flag `H` merges is seen when the count ran out, as its
value for an equal pair, which must be the same for all 256; and since a zero
count leaves the flags as they were, the flag must also enter the loop holding
that constant (gcc emits `cmp eax, eax` before the instruction so that it
does), unless the count enters as a non-zero constant and the flag is read only
on the way out of `H`. A loop whose final count or pointers are read, or any
value that fits none of these, is left alone. When both ways out reach one
block, each of its phis becomes one expression (`r == 0` for the zero flag, `r
< 0` for the carry flag) and the edge into `B` is removed; otherwise `H`'s
branch is retargeted from the zero count to `r == 0` and `B`'s back edge is
removed, so `B` is what runs when the blocks differ.

The builtins keep the call flag, so they stay ordered against the loads, stores
and calls around them, as `strlen` does. `p5_types/coreaction_infertypes.rs
(input_type_local)` asks `kuna_repstring::input_type` for their pointer
operands: `void *` for a copy or fill, a pointer to the element for
`builtin_memset16`/`32`/`64`, and `char *` for a compare, so that a constant
operand prints as the string it points at (`builtin_memcmp(a0,"-",2) == 0` for
gcc's inlined `strcmp(s, "-") == 0`). Those same operands count as pointer
readers when a constant address is named: `ActionConstantPtr`
(`p9_emit/coreaction_render.rs (is_pointer)`) binds one that lands exactly on a
global symbol, as it does for the `COPY` into the destination register the loop
read it through, so a fill of `buf` prints `builtin_memset(buf,0,0x1118)` rather
than `builtin_memset((void *)0x4042c0,0,0x1118)`, and `globalref` (09-emission
§9.9) names an unnamed one `&dat_<addr>`, since passing that address as a
`void *` operand converts exactly as the cast did.
`tests/stages/kuna-repstring.xml` and `kuna-repstring-i386.xml` run gcc 15
`-Os -minline-all-stringops` builds of
`kuna-analysis/tests/fixtures/repstring.c` in both passes: fills of a mixed
word, of zero words and of a byte, a copy, a copy whose final pointer is
returned, compares used for equality, for order and with a run-time length, a
compare with no flags set up before it, and a compare whose final pointer is
returned, which keeps its loop; the x86-64 file adds a gcc 15 `-O2` fill of a
global `map address` names, which prints `builtin_memset(gfill,0,0x80)`.
`tests/stages/kuna-rex-before-prefix.xml` pins a `rep stosd`, a `rep movsq`
and a `repz cmpsb` with 32-bit addresses as loops, and a `rep stosw` through
RDI as `builtin_memset16`.
`tests/stages/kuna-repframe.xml` runs a gcc 11 `-O2` build of
`kuna-analysis/tests/fixtures/repframe.c` under the default and `on`: a zeroed
local array with a slot set after it, an eight-word fill whose slots 1 and 5
were written before and are read after (the read of slot 5 was the pre-fill
value in both passes before the window fix), a record copied into a local and
read after, a copy between two locals, a byte fill in the middle of a buffer,
and a fill inside a loop whose count gcc keeps in a register across a call,
which stays a loop.
`kuna-cli/tests/repstring_round_trip.rs`
compiles the printed x86-64 functions beside the source and checks they compute
the same values, does the same for the frame fixture under the default, and
checks that a `rep stosd` and a `rep movsd` under `x86:LE:64:compat32` still
print as builtins.

**Inlined string routines as library calls** (`option stringcalls`, values
`off`, `auto` and `on`, default **auto**: the Windows compiler models, where
`archid_is_windows` holds) — three passes that make one call of what a compiler
spelled out.

*Loops.* `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_strloop.rs
(ActionStrLoop)`, in the fullloop tail right after `repstring`. MSVC expands
`strlen`, `wcslen`, `strcmp` and `strcpy` as byte loops. `find_chain` matches a
loop whose head is entered from one block outside and from the last block of the
chain, whose other blocks are each entered only from the one before, and whose
blocks all end in a branch that either goes round or leaves. The chain may hold
loads, pure ops and at most one store; every value the head merges must be an
induction variable, stepped by a constant each round (or, for a store, a frame
slot heritage carries across it with an INDIRECT); and every load address is a
sum of induction variables and values from outside (`Affine`) that steps by the
characters the loop reads a round. An index the loop widens or masks before it
adds it is neither of the two, and declines the loop (`Chain::known`).

- A loop of one load that stays exactly while the character is not zero, over
  all its 256 or 65536 values, is `n = strlen(s)` (`wcslen` for two-byte
  characters), `s` being the first address loaded. Every induction variable `v`
  becomes `v0 + n * step`, the character zero, and the back edge is removed; the
  pointer arithmetic after the loop folds to `n` from there. If the loop stores
  what it loads at an address stepping alike it is `strcpy(d, s)` (`wcscpy`),
  and the length is taken only when something reads a pointer afterwards. The
  INDIRECTs of the store move to the call. A destination a known distance above
  the source is as good: a copy that ran into its own source would have written a
  character over the terminator before reading it, and not ended. One a known
  distance below keeps its loop, as `p[0] = p[1]` down a string is defined and
  `strcpy` there is not, unless both are in the function's frame and the string
  would have to run over the return address to reach the copy
  (`may_run_over_itself`). When the distance is not known,
  `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_strbase.rs (may_share)`
  walks back from both addresses to the parameters, loaded pointers, call
  results, frame and image they are built on. A loop whose two strings share one
  of those may move a string inside its buffer (`shift(p, p + n)`, or a trim of
  leading blanks) and stays a loop, and so does one whose address is the result
  of a call that was given the other string (`strchr(p, ' ')`). An index both
  addresses add to pointers of their own is no shared object. Two strings with
  nothing in common, such as two parameters, are taken not to overlap, as the
  loop the compiler makes of `strcpy` is this one; the loop alone does not show
  it.
- A loop of two strings is `r = strcmp(a, b)` when, over all 65536 values of
  each pair of characters it reads, it goes on exactly while they are equal and
  not zero. `Exits` evaluates each value read after the loop for the characters
  each exit leaves with, through pure ops and through merges only the loop's
  exits reach. It must be one constant for equal strings, one for a lower first
  string and one for a higher, and those three a test of `r` against zero, or 0,
  -1 and 1: `r` itself. Microsoft's `strcmp` returns exactly those, so under the
  Windows models `r` stands for them anywhere, and elsewhere only where the
  reader tests the sign. The substitution is made as far from the loop as it
  holds, so that `-(x < y) | 1` is `r` and not a flag of it. Exits that become
  one must agree on every value merged where they go. A value that is none of
  these declines the loop: its final pointers, or the difference of the two
  characters. So does a loop that nothing after it reads, which may have counted
  how far the strings are the same, and one that writes a variable in memory.

*Halves.* `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_strmerge.rs
(ActionStrMerge)`, right after it. Compilers before Visual Studio 2005 expand a
copy of `m` bytes as `rep movsd` of `m >> 2` and `rep movsb` of `m & 3`. Two
`repstring` copies (or fills with one byte) become one when the second starts
where the first stops at both ends, their lengths are `m & ~3` and `m & 3` of
one `m` (so constant lengths of 8 and 3, not of 32 and 140), the whole would
not reach its own source when each half stopped short of it, and no op between
them, in straight-line code, reads or writes memory a pointer can reach
(`AliasChecker`, so an argument pushed in between does not count). A copy of
`strlen(s) + 1` bytes from `s`, with nothing written since the length was
taken, is then `strcpy(d, s)`, and `strcat(t, s)` when `d` is `t + strlen(t)`.
Addresses are compared as sums, since the compiler computes the source as `(s +
n + 1) - m`. `strcat(t, "text")` is `strlen(t)` and a store of each word of the
literal past the end it gives: `appended` takes the stores that follow when
each has its value from read-only memory, as far into one literal as it writes
past the end, and together they write every byte of it through its only zero.
In the function's own frame those offsets would otherwise fold into the
buffer's slot and lay it out as one variable for each word. For the same reason
a frame address given to one of the calls is an open array of its characters in
the layout (`frame_strings`, read by `p6_variables/funcdata_spacebase.rs`), as
the load the loop made there showed. The characters of a wide string that were
stored one by one join it, and so does the address of one of them
(`join_wide`). The pass also folds `(0 < r) == (r < 0)`, what gcc's flag
arithmetic after `repz cmpsb` leaves, to `r == 0`.

*Names.* `decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_stringcalls.rs
(library_call)` gives the printer the name and argument count of a builtin the
other passes recovered: `memcpy`, `memset`, `memcmp`, `strncpy` and `wcsncpy`
without the prefix, and `strcpy(d, "text")` or `strcmp(p, "text")` for a copy
or compare of a constant length from a read-only literal whose only zero byte
is the last one. Such a compare stops where `memcmp` does, with the same sign.
A run of constant stores the constant-sequence pass collapses is `strcpy` under
the same condition. None of the three passes names a routine inside the
function that has its name (`is_routine`): the body of a linked `strlen` is the
loop, and `memcpy` there keeps the prefix. Arithmetic on a `wchar_t` the calls
bring in prints `c - 0x30U`, as it does on an `unsigned short`, where the
addend would be the character `L'\xffd0'` (`RuleAddUnsigned`).
`builtin_memset16`/`32`/`64` are no library call and keep their names.

Under the option `repstring` also takes three shapes it otherwise leaves: a copy
of a length that is not constant into the function's own frame (the slots
heritage guarded its store with are guarded with the builtin, and
`p6_variables/funcdata_spacebase.rs` gives the layout an open array at its
start), a pointer whose step sits in the head (`lea edi, [eax+4]` before the
instruction), and a `repe cmpsw`/`cmpsd` whose elements are only told equal or
different; and `strlenscan` takes a scan whose count is read without a NOT.

`tests/stages/kuna-stringcalls.xml` runs hand-written i386 functions in the
shapes of MSVC under `x86:LE:32:default:windows` by default and with `off`: a
length by the distance of two pointers, a compare returned and one tested, an
append by scans and repeated moves, a copy into a local, a literal appended to
one, a literal copied and one compared, and two near misses that keep their loops
in both passes. Six more must not become one call by default: a string moved down
its own buffer by a run-time distance and one trimmed of its leading blanks, a
pointer that steps beside a masked index, two copies that would overlap as one,
two fills that are not the halves of one, and the body of a function named
`strlen`. The last two are a digit test on the `wchar_t` a `wcslen` ends at and a
wide string stored a character at a time.
`kuna-cli/tests/stringcalls_round_trip.rs` prints
`kuna-analysis/tests/fixtures/stringcalls_pe_x86_64.exe` with the option off and
by default, compiles both with gcc and clang at `-O0` and `-O2`, and checks every
function against the library over pairs of strings.

**Inlined stdio fast paths** (`option stdiomacro`, default **on**) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_stdiomacro.rs
(ActionStdioMacro)`, in the fullloop tail right after `repstring`. glibc
defines `putc_unlocked`, `putchar_unlocked`, `fputc_unlocked`, `getc_unlocked`,
`getchar_unlocked` and `fgetc_unlocked` as inline functions over
`__putc_unlocked_body` (`ptr >= end ? __overflow(fp, (unsigned char) c) :
(unsigned char) (*ptr++ = c)`) and `__getc_unlocked_body` (`ptr >= end ?
__uflow(fp) : *(unsigned char *) ptr++`), so gcc at `-O1` and above turns each
call into a diamond. The action starts from every call to `__overflow` or
`__uflow` with an 8-byte stream and proves the diamond around it is that body:

- the call block `S` has one predecessor `H`, a two-way branch whose other
  successor `F` has `H` as its only predecessor;
- `H` (or up to three single-predecessor blocks above it) loads the pointer and
  the end from the call's stream at the LP64 `FILE` offsets (`_IO_write_ptr`
  0x28 and `_IO_write_end` 0x30 for a put, `_IO_read_ptr` 0x8 and
  `_IO_read_end` 0x10 for a get), with only pure ops, loads and branches from
  the first load to the branch, and the branch goes to `S` exactly when
  `end <= ptr`;
- `F` stores `ptr + 1` to the pointer field and stores one byte at `ptr` (put)
  or loads one byte from `ptr` (get), and does nothing else but pure ops, its
  stores' `INDIRECT`s, branches and returns;
- for a put, the stored value is provably 0..255 and has the call argument's low
  byte, so the call receives the macro's `(unsigned char) c` (a sign-extended
  `char` would pass 0xffffffff for byte 0xff and is declined);
- `S` holds only the call, its `INDIRECT`s, pure ops and branches, and the
  branches it reaches before rejoining `F`'s successor `J` are decided the same
  way for every value the fast arm can yield (the `EOF` test after `__uflow`);
- every phi in `J` reads equal values from the two arms (the same value, the
  same pure operation over equal values, the fast byte against the call's
  result, a slot the fast stores leave alone against the call's effect on it),
  or, with no `J`, both arms return equal values and leave equal globals.

The call then becomes the builtin `putc_unlocked(c, fp)` or `getc_unlocked(fp)`
(`p2_lift/userop.rs`, `BUILTIN_PUTC_UNLOCKED` to `BUILTIN_GETCHAR_UNLOCKED`),
`putchar_unlocked(c)` or `getchar_unlocked()` when the stream is the global the
program names `stdout` or `stdin`. It keeps the call's output, its `INDIRECT`
effects and its call flag, and the edge from `H` into `F` is removed, so the
fast arm and its stores become unreachable. The builtins take `int` and a
`FILE *` (when the program's types name `FILE`) and return `int`
(`kuna_stdiomacro::input_type` / `output_type`, asked by
`p5_types/coreaction_infertypes.rs`). A value the fast arm keeps in a register
while the slow arm reloads it after the call, a call block shared by two
diamonds, a buffer pointer carried around a loop, and 32-bit `FILE` offsets keep
the diamond. Over the decbench corpus the printed `__overflow`/`__uflow` calls
drop from 321 in 130 functions to 55 in 42, all in gcc `-O2` x86-64 glibc
binaries; every other image prints byte-identical C.
`tests/stages/kuna-stdiomacro.xml` runs the gcc 11 `-O2` build of
`kuna-analysis/tests/fixtures/stdiomacro.c` in both passes: `putchar_unlocked`
on `stdout`, a `putc_unlocked` whose arms both return, a tested result,
`getchar_unlocked`, an `fgetc_unlocked` feeding a `putc_unlocked`, and a
loop-carried `getc_unlocked` that keeps its diamond.
`kuna-cli/tests/stdiomacro_round_trip.rs` compiles the printed functions beside
the source with gcc and clang at `-O0` and `-O2` and runs both on memory streams
with 1- to 3-byte buffers and on a read-only stream, so the fast store, the
`__overflow`/`__uflow` call and the `EOF` result all run, and checks equal
results, bytes written and globals.

**constspaceload** (repipe `arm-neon-zero-initialization`) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_constspaceload.rs
(RuleConstSpaceLoad)`, oppool1, fires on LOAD. *Pattern:* a LOAD whose space
operand names the **constant** space and whose pointer is a defined Varnode
rather than a constant. That shape is what a SLEIGH constructor ending in
`export *[const]:N v` — a *dynamic* constant-space export — lowers to. The
defining property of the constant space is that an address IS its own value,
which is the identity `RuleLoadVarnode` applies when the pointer is already a
constant; it does not stop holding for a temporary, but nothing applied it
there. `RuleCollapseConstants` cannot supply the missing constant either,
because `PcodeOp::isCollapsible` declines any op wider than a `uintb`, so a
16-byte SIMD immediate (ARM `vmov.i32 q8,#0` is `ARMneon.sinc:549
simdExpImm_16`, whose body is `tmp:16 = 0; export *[const]:16 tmp`) survives as
a LOAD through a pointer. `ActionLaneDivide` then splits it into one lane LOAD
per word at `v`, `v+4`, `v+8`, `v+0xc` — invalid in the constant space, where
offsetting an address changes the value rather than selecting a word of it, so
lane 0 folds correctly and the rest read near-null memory. *Rewrite:*
`out:N = LOAD(const, p:N)` becomes `COPY p`, and only at equal widths. Applied
in oppool1 it lands before `ActionLaneDivide`, so each lane is split off the
*value*. *Bounds/failure:* only the constant space is matched; a width mismatch
is declined, because a dynamic `export *[const]:N tmp` gives the operand and
`tmp` the same size, so `N != S` is a different shape and resizing it would
invent a truncation rather than apply an identity — a `SUBPIECE`/`INT_ZEXT`
version of this rewrite was measured to re-render live AVX-512 `k` mask
registers on statically linked glibc, and in `__strlen_evex`-shaped code one
mask lost its reaching definition at a shared label, so the scan loop read a
stale earlier compare; a constant pointer is left to `RuleLoadVarnode`, which
also resolves the spacebase-placeholder tail that a bare COPY would drop; a
free pointer is declined. Always on (DIV-158).

**entryacrosscall** —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_entryregister.rs
(RuleEntryAcrossCall)`, oppool1, fires on INDIRECT and MULTIEQUAL, and only for a
register that an `entry-register` directive names. A read of the register behind a
call gets the constant that the register had before it if every path gives the same
one and each call on the way leaves the register alone. That needs the code of all
that the call runs: a direct call to a local body, followed to its returns, with
the direct calls in it (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callkeep.rs
(read_register_tree)`, at most 16 bodies). A body met again adds nothing, so recursion
ends. An indirect call or jump, an import, a user operation or a longer tree proves
nothing, and the read stays. The INDIRECT stays too: the callee may read what
this function wrote to the register, so that write is live. A register the convention
kills gets an INDIRECT that carries its value, not a creation, on the same proof.

**trivialshift** —
`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_3.rs
(RuleTrivialShift)`, oppool1. A constant shift by zero is its operand, and a
logical or left shift by the operand's width or more is zero. An arithmetic
right shift by that much gives the sign in every bit, so its count becomes the
width less one: `asr r0,r0,r1` with `r1 = 32` prints `a0 >> 0x1f`, where C
leaves `a0 >> 0x20` undefined. A count below the width of `int` stays, because C
promotes a narrower operand. The nonzero mask
(`decompiler/crates/kuna-decomp/src/substrate/op.rs (get_nz_mask_local)`) keeps
every bit for such a count. It used to wrap a count of 64 to zero and proved the
whole value zero, and the function returned 0. Not settable: the count is
defined in p-code and the value is the same.

**x87truncate** —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_x87truncate.rs
(RuleX87Truncate)`, oppool1, fires on CALLOTHER. *Pattern:* one of the x87
`x87_float_to_int16/32/64` user operations that `FIST`/`FISTP` lift to (§2,
x87 integer conversions), whose control-word operand provably has both
rounding-control bits (10 and 11) set. Compilers emit exactly this shape for a C
float-to-integer conversion on x87: save the control word, OR in `0xc00`, load
it, convert, restore. The proof is a bounded walk over the operand's definitions
that keeps the bits known to be 1 through constants, `COPY`, `INT_ZEXT`,
`INT_OR`, `INT_AND`, `PIECE`, `SUBPIECE` and `MULTIEQUAL` (every input must
agree); any other definition, an input, or an exhausted visit budget proves
nothing. The walk trusts the lift to define the control word at every
instruction that replaces it (§2, x87 integer conversions); a call between the
load and the conversion leaves an `INDIRECT`, which proves nothing. *Rewrite:*
the operation becomes `FLOAT_TRUNC` of its extended-precision
operand at the same output width, the same conversion `FISTTP` lifts to, so the
control-word computation dies and the function prints `(int)x`. A conversion
whose output dead-code removal has already cleared is deleted instead, since
its only remaining effect would be the unmodeled status flags. Precision
control, exception masks and infinity control do not change the result of an
in-range conversion. *Bounds:* a control word with unknown, nearest, downward or
upward rounding keeps the opaque operation; out-of-range and NaN operands, which
x87 converts to the integer indefinite value when invalid is masked, take
`FLOAT_TRUNC`'s unspecified result, as for `FISTTP`. Not settable: the rewrite
is the conversion the instruction performs under that control word.

**hexfloat** —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_hexfloat.rs
(RuleHexFloat)`, oppool1, fires on CALLOTHER. *Pattern:* the last operation of
one of the two sequences LLVM writes for a Hexagon floating operation. A V67
`double` product is `dfmpyfix` of both operands, `dfmpyll`, the two `dfmpylh`
and `dfmpyhh`. A `float` quotient starts from `sfrecipa`, `sffixupn` and
`sffixupd`, refines the reciprocal twice and the quotient twice, and ends in
`sfmpy:scale` with the exponent `sfrecipa` returned. *Rewrite:* the last
operation becomes `FLOAT_MULT` or `FLOAT_DIV` of the original operands, and the
named operations that nothing reads any more are deleted. *Bounds:* every
operation, its operands and their order must match, with one freedom: either
`dfmpylh` may come first. No intermediate value may be read elsewhere. Each sum
with a product in the quotient must be one `sfmpy` instruction with `:lib`, which
the specification lifts as `multiplyAddLib` or `multiplySubtractLib`. A separate
`sfmpy` and `sfadd`, or the forms without `:lib`, round differently and stay
`FLOAT_MULT` with `FLOAT_ADD` or `FLOAT_SUB`. The
shorter division of `-ffast-math` keeps its operations, because its result is
not correctly rounded. As for the other floating operations, the sticky status
bits in `USR` are not modeled. Not settable: each sequence returns the IEEE
result in all four rounding modes.

**opaquepredicate** —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_opaquepredicate.rs
(RuleOpaquePredicate)`, oppool1, fires on INT_EQUAL, INT_NOTEQUAL, INT_LESS,
INT_LESSEQUAL, INT_SLESS and INT_SLESSEQUAL. Where `option opaquepredicate`
lets it act, a comparison that has the same result for every input is replaced
by a `COPY` of that result, and constant-branch removal then deletes the arm
that never runs. `auto` (the default) acts in a function whose recovered body
sets `BodyPolicy::fold_opaque_predicates` (the `devirtualize` technique,
chapter [10](10-deobfuscation.md)) and in every function when the `mba`
technique runs (`ArchContext::deobfuscate_mba`); elsewhere it does nothing.
`on` acts in every function and `off` in none, whatever is being deobfuscated.
The `aggressive` preset, which mode `auto` selects for inputs under 500 KiB,
sets `on`. Control-flow obfuscation plants such comparisons in front of real
code: `x * (x + 1)` is always even, `x * x` is 0 or 1 modulo 4, `(x | y) - (x &
y)` always equals `x ^ y`. The rule folds only on an exact proof, of which
there are four. A signed comparison is decided by the first only.

*Value ranges* (`p3_dataflow/kuna_rangepredicate.rs`). Each side of the
comparison gets a set of values it can have, kept as at most eight unsigned
intervals; a set that needs more is replaced by the one interval around it. The
set starts as everything up to the known-nonzero mask. It is narrowed by the
operation that computes the value (`COPY`, extensions, a `SUBPIECE` at offset 0
whose operand fits, `INT_NEGATE`, `INT_2COMP`, and `INT_ADD`, `INT_OR`,
`INT_REM`, `INT_SREM`, `INT_DIV` or `INT_RIGHT` with a constant, up to six deep)
and by the branches that must have been taken to reach the comparison. Those are
found by walking up from its block: a block with one predecessor is reached only
over that edge, so the condition of the predecessor's CBRANCH is known, and from
a block with several predecessors the walk continues at its immediate dominator
and learns nothing from the step. At most 32 blocks are visited. A condition
says something about a value when it compares that same Varnode with a constant,
through `BOOL_NEGATE`, a taken `BOOL_AND` or a `BOOL_OR` that was not taken. A
branch says nothing about a value in global memory: two reads of a global with no
write between them are one Varnode, but the second read of a flag another thread
sets, or of a length the caller can still change, may return something else
(`tests/stages/kuna-opaquepredicate-reread.xml`). For
a signed comparison the sign bit of both sets is flipped, which turns signed
order into unsigned order. The comparison is folded when the bounds of the two
sets leave one result. After a loop that ends with `(int)i > 4` the test `i <= 4`
is therefore false, while `i <= 5` stays
(`tests/stages/kuna-opaquepredicate-range.xml`). A test whose result is compared
with an `INT_SBORROW` or `INT_SCARRY` is the sign half of a signed jump that
still has its CPU flags; it waits until the flag rules have made one signed
comparison of both halves, since folding it alone would leave the overflow half
behind. An empty set means the block cannot be reached under these conditions;
it proves nothing here. A result that a `MULTIEQUAL` reads is decided without
the branches: equal tests on several paths into a join become one test there,
and a constant on one of the paths would keep a flag variable instead.

*Low bits.* Bit `i` of a sum, difference, product, negation, left shift by a
constant, or bitwise operation depends only on bits `0..=i` of its operands,
and `COPY`, `INT_ZEXT`, `INT_SEXT` and a `SUBPIECE` at offset 0 keep the low
bits of their operand. Each side of the comparison must be a constant or a
value reduced to at most its low 8 bits — `INT_AND` with a constant mask, or
`INT_REM` by a constant power of two — possibly under zero extensions. The
operand of that reduction is read through the operations above; any other
definition is an *input*, and at most two distinct inputs are allowed. The
comparison is then a function of the low `k` bits of the inputs, where `k` is
the width of the widest mask, and it is evaluated for all `2^k` or `4^k`
assignments, stopping at the first two that disagree. A signed remainder
(`INT_SREM` by a power of two) takes the sign of its dividend, so only whether
it is zero follows from the low bits: it is admitted in an `INT_EQUAL` or
`INT_NOTEQUAL` against zero, and elsewhere only while every assignment makes
it zero.

*Low bits that always differ.* For `INT_EQUAL` and `INT_NOTEQUAL` whose sides
are both read through the same operations without a mask, the low four bits of
the two sides are evaluated for every assignment of the low four bits of the
inputs. If they differ every time the sides are never equal (`x * (x + 1)` is
even, `2 * y + 1` is odd). This proof can only show inequality.

*Linear combination of bitwise terms.* For `INT_EQUAL` and `INT_NOTEQUAL` each
side is read as a sum, difference or negation of terms, each optionally
multiplied or left-shifted by a constant, where a term is a constant or an
expression built from `INT_AND`, `INT_OR`, `INT_XOR` and `INT_NEGATE` over the
inputs with no constant other than zero and all ones. Such a sum takes the
value its per-bit truth table dictates in every bit position, so the two sides
differ by one constant for every input exactly when they do with each input set
to all zeros or all ones. The rule evaluates those assignments (four for two
inputs); if the difference is the same constant in all of them, the equality
is always true (difference zero) or always false. An operation that does not
fit the layer it is met in — a product of two inputs, an `INT_AND` with a mask
— is itself taken as an input, which only makes the claim proven stronger.

*An inequality beside an ordering.* Where `mba` runs, a comparison proving
`a != b` is kept when folding it would only drop a term next to an ordering of
the same two values: `a != b` under `&&`, or `a == b` under `||`, as in the
`!(a < b || a == b)` of a branch-if-above (`kuna_opaquepredicate.rs
(narrows_an_ordering)`). The rule pool then turns the pair into one comparison,
`b < a`; folding first would leave `b <= a`. Where folding decides the whole
condition, or there is no such partner, the comparison folds.

*Bounds.* A free Varnode, a value wider than 8 bytes, a third input, or a
tree of more than 48 operations proves nothing by the last three proofs, and a
comparison without any proof is left as it is. The rule does not fire inside jump-table recovery: the recovery copy of
the function has no edges back from the table's targets yet, so an index
initialized by `xor ebx,ebx` and counted up by the cases reads as the constant
0 there, and folding the `ebx == 9` half of a `cmp ebx,9; ja` guard would cut
the last entry from the recovered table. A comparison that some assignment
distinguishes, such as `x * (x + 2) & 1`, is left alone too. So is one that reads
the address of a stack slot in a function that realigns its frame (`and esp,-32`)
or rounds an address to more than the entry alignment
(`kuna_framealign.rs (frame_distances_are_exact)`): the rounded address has one
fixed offset here, but its true distance to the rest of the frame depends on the
caller, so `(unsigned)&a - 80 == (unsigned)loc` is true for some callers and
false for others (`tests/stages/kuna-opaquepredicate-realigned.xml`). Nothing
restricts the rule to obfuscated code: `x * 8 == 0x3f` folds on the same proof,
including when it is one half of a flag-derived `<=`. Outside deobfuscation the
default leaves the predicate in place because it is part of what the binary does:
with it folded, the output no longer shows that the function was obfuscated or
which blocks the bogus edges reached.

**flagcompare** (GH-1276 / GH-8777) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_flagcompare.rs`, two rules
for architectures that model condition flags as explicit bits.
`RuleBoolSignLess` (fires on INT_SLESS): a boolean shifted into the sign bit
and tested with `s< 0` — where the operand's nonzero mask is exactly the bit
landing in the sign position — becomes `b != 0`. `RuleSborrowGe` (fires on
BOOL_AND/BOOL_OR): the XNOR of a sign test of `V - K` with `SBORROW(V, K)`,
in either its AND-of-ORs or OR-of-ANDs lowering, becomes one signed compare.
The rule keeps the sign test's polarity. When the test is N (`(V-K) s< 0`), the
tree is `N == V` and becomes `INT_SLESSEQUAL(K, V)` (`V >= K`). When the test is
its negation (`0 s<= (V-K)` or `-1 s< (V-K)`, the spellings that simplification
usually leaves), the tree is `N != V` and becomes `INT_SLESS(V, K)` (`V < K`).
Always on (DIV-3).

**ovlesssimplify** (GH-7190) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_ovlesssimplify.rs
(RuleOvLessSimplify)`, oppool1, fires on INT_NOTEQUAL. Pattern: the explicit
S/OV-flag signed-less-than computation (V850-style),
`NE(SLESS(V+K, 0), BOOL_AND(signtest, SLESS(-1, V+K)))` — the sign flag XORed
with the overflow test spelled out in p-code. Rewrite: `INT_SLESS(V, -K)`.
Always on (DIV-2).

**compareform** (GH-558) — not a pool peephole but the canonicalization
round-trip for `<=`. The analysis wants one canonical compare form, so
`decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs
(Funcdata::replace_lessequal)` rewrites `V <= c` into `V < c+1` (and
`c-1 < V` from `c <= V`), with overflow guards, from exactly three sites: the
pool rule `ruleaction_1.rs (RuleIntLessEqual)` — carried in its own group
`canonicalcompare`, enabled in every root variant — and the two branch-flip
primitives in `funcdata_op.rs` (`op_normalize_flip` and the flip-in-place
path). A flip can follow type inference, so a constant typed as a pointer keeps
that type: negating `p <= (char *)0xffff` prints `(char *)0x10000 <= p`, not
`0x10000 <= p`, which orders a pointer against a number. Kuna does not look up
a string or global at the rebuilt limit, in either comparison form. Each rewrite stamps a
provenance bit on the op (`canonical_lessequal`). At the very end of the drive —
after structuring's last flips, before prototype/cast/naming fixation —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_compareform.rs
(ActionPresentCompareForm)` (group `presentcompare`, `decompile` variant only)
inverts every still-marked op back to the source `<=` form, re-validating the
shape from scratch so an op reshaped by a later transform is simply left
alone. Settable `compareform canonical|original`, shipped default
**original** (restore `<=`; DIV-2 — the flip re-pinned 12 of 675 datatest
assertions); `option compareform canonical` leaves the analysis form standing,
reproducing upstream Ghidra's rendering.

**arraystride** (GH-8724) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_arraystride.rs
(RuleArrayStride)`, oppool1, fires on MULTIEQUAL. Pattern: a strength-reduced
array walk — a loop-header offset accumulator
`acc = MULTIEQUAL(#0, acc + STRIDE)` (STRIDE constant, neither 0 nor 1) with a
sibling unit-step counter phi `cnt = MULTIEQUAL(#0, cnt + 1)` in the *same*
block, lining up edge-for-edge. Rewrite: every other use of `acc` is replaced
by `INT_MULT(cnt, STRIDE)`, re-exposing `cnt` as the array index so the
pointer rules and the emitter can render `arr[i]` instead of
`iVar += 0x414`. Settable `arraystride`, shipped default **on** (DIV-3).

**mulblob** (kuna) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_mulblob.rs
(declines_zext)`, consulted by `RulePieceStructure` rather than registered as a
rule of its own. It answers one question: whether a widened operand of a wide
multiply is a *value* or an *aggregate*.

x86-64 `MUL r64` lowers to `tmp:16 = zext(RAX) * zext(rm64)` with `RDX` and
`RAX` read back out by SUBPIECE. A 16-byte Varnode has no primitive data-type,
so the type factory hands it the width fallback `undefined1[16]` — an array,
which `Datatype::is_piece_structured` accepts along with every struct. That is
enough for `RulePieceStructure` to treat the extension as the root of a
concatenation tree building a structured value: it rewrites the `INT_ZEXT` into
a `PIECE` of a zero constant and the operand, marks the output a partial root,
and §6 then gives that root a declaration of its own. Every unsigned wide
multiply therefore costs two extra locals whose entire content is the operand
(`v8._8_8_ = 0; v8._0_8_ = v29;`) before a single `SUB168` reads the product
back. The signed sibling never had this: `IMUL` lowers through `sext`, and
`INT_SEXT` is not in `RulePieceStructure`'s op list, so kuna has always printed
`SUB168(SEXT816(x) * SEXT816(y),8)` for it.

With the gate on, `declines_zext` makes the unsigned form behave like the
signed one: `RulePieceStructure` leaves the extension alone at all three of its
conversion sites (the direct `INT_ZEXT` entry, the extension found above a
CONCAT root, and each `INT_ZEXT` leaf inside a gathered tree), the operand stays
an implied varnode, and the multiply prints over the operands themselves. The
IR is otherwise untouched — no op is added, moved or deleted — so both halves of
the product are the same SUBPIECEs of the same product they were before.

The decline is narrow, because the same rewrite is load-bearing wherever a
concatenation really does build a structure. It requires all of: the extension's
output is in the unique space, and is not addr-tied, mapped, persistent or
already a proto-partial; it is wider than 8 bytes and no wider than 16; its
data-type is exactly the width fallback (an array of that many one-byte
`undefined` elements, not a recovered array); no local Symbol covers its
address; and every reader is a same-width integer arithmetic op whose own
result is read only through SUBPIECE. A Varnode backed by real storage, or one
whose array type came from type recovery, keeps upstream's structuring in
either arm.

One naming consequence is worth stating, because it is the only place the
decline is visible outside the multiply itself. With the blob gone, an operand
that is read by the multiply *and* by something else has two readers of its own,
and §6's `ActionMarkExplicit` gives a value with a second reader through an
extension its own name. A reciprocal division whose dividend is also returned
therefore reads `v1 = x; ... = v1 / N;` rather than repeating `x` on both sides
— which is exactly how the signed sibling, whose operands were never
structured, has always rendered the same code. With the blob present the copy
into it supplied that second name, so the repetition survived.

Always on. Upstream Ghidra's rendering prints the same `undefined1 auVarN [16]`
blobs — this is a deliberate readability divergence, not a fidelity fix, and it
is inert on every function with no wide multiply.

**gostringpiece** (kuna) —
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_gostringpiece.rs
(declines_piece)`, consulted by `RulePieceStructure` with `gostringargs` on.
A `PIECE` of two eight-byte words whose output is the 16-byte
`GoStringArgument` layout (a string passed to a grouped Go string parameter
from its separate words) is left as one value instead of becoming a partial
root. Each word then takes its field's type (chapter 05), so a length keeps
its integer type even when nothing else types it, and P9 prints the string
whole: a literal for two constants, otherwise the rebuilt header. Other piece
trees of that type, and pieces of any other type, are converted as before.

**Devirtualized residue** (rides on the `devirtualize` technique of option `deobfuscate`, no option of its own) —
`decompiler/crates/kuna-decomp/src/deobf/kuna_residuerules.rs
(RuleResidueLogic)`, `(RuleResidueArith)`, `(RuleResiduePiece)` and
`(RuleResidueCarry)`, four oppool1 rules whose first test is
the body's policy (`BodyPolicy::residue_rules`), set only for a
body the devirtualizer replaced with its synthetic program (chapter [10](10-deobfuscation.md), §10.2). Every other function, and so the whole datatest corpus, keeps
its output byte for byte, and the gate costs one emptiness check per visited
op. The rules clean up what a VMProtect interpreter leaves after
devirtualization: its handlers build every logic operation from NOR gates
(`NOT a` is `NOR(a, a)`, read from two separate VM stack slots, so the two
operands are equal values computed by distinct ops), write `x - y` as
`~(~x + y)`, and split a value across two stack cells that heritage then joins
with a PIECE. Each rewrite is an exact bitvector identity and is taken only when
the result is strictly smaller than the expression it replaces, so the rules
reach a fixpoint with each other and with the upstream rules.

`RuleResidueLogic` fires on INT_AND, INT_OR, INT_XOR and INT_NEGATE, and on an
INT_ADD of two non-constant operands, at least one of them a logic operator,
whose non-zero masks are disjoint (no carry can occur, so the sum is an OR — the
way a flag-merging handler joins two masked halves of a word). It gathers the
tree of such operators below the root, at most 64 nodes, also through a
truncation (SUBPIECE at offset 0) or a zero extension of one: both commute
with the bitwise operators provided a NOT under an extension is taken at the
narrower width, and each leaf remembers how many of its low bytes reach the
root. Everything else is a leaf, and two leaves are the same leaf when they are
the same constant, or reach the root through the same width and compute the
same value through pure operators up to five levels deep. With at most six non-constant leaves it evaluates the tree on each
assignment of all-zeros or all-ones to every leaf, each leaf restricted to its
non-zero mask and constants taken as they are. Because the operators act on
each bit independently, these assignments cover every input exactly. Bit
positions are then grouped by the column of results they produce: a group that
is always zero or always one is a constant mask, and every other group is a
boolean function of the at most three leaves it depends on (a group needing more
declines the rule). That function is replaced by its minimal formula from a
table of the cheapest NOT/AND/OR/XOR formula of every function of one, two or
three variables, built once by enumerating formulas in order of size. The
candidates are a group's formula alone, masked to the non-constant bits and
OR'ed with the constant ones, the XOR of a formula with the mask of a
complementary group, and the OR of every group's formula with or without its
mask. Each candidate is checked on every assignment and the cheapest correct
one replaces the root when it costs less than the tree (one per operator, one
and a half per merging addition, a half per truncation or extension a leaf
needs or the tree passes through, nothing for an operator over constants). This
is what turns `~(~v & ~c) & ~(v & ~(~c | ~c))` into `v ^ c`, `~(~x & ~x & 0xffff)
& 0x815` into `x & 0x815`, and the tested bit of a re-assembled flags word into
the one flag term that can set it.

`RuleResidueArith` fires on INT_NEGATE, INT_ADD, INT_SUB, INT_MULT by a constant
and INT_2COMP. It reads the tree of those operators below the root (at most 64)
as a linear form over the leaves modulo the root's width, with `~x` taken as
`-x - 1`; equal leaves (the same test as above) cancel. It rewrites only a tree
containing a NOT whose linear form is cheaper: one operation per term with a
coefficient other than one, one addition per further term and one for a nonzero
constant, or a single NOT when the form is exactly `-x - 1`. The result is built
in the canonical shape the upstream rules use (`x + y * -1`), so `~(~x + y)`
prints `x - y`, `~-~r + 0xc65cfe5f` prints `0xc65cfe5d - r`, and `~x + 1` prints
`-x`, while `~x + 5` (no cheaper) is left alone.

`RuleResiduePiece` fires on PIECE. It describes each half as a run of bits of a
deeper value, following SUBPIECE, logical right shifts by a constant, ZEXT and
COPY (a SUBPIECE is followed only when the run stays inside it or the
SUBPIECE reaches the top of its input, so zero fill agrees). When the high half
is the run directly above the low half's run in the same value, the PIECE
becomes a COPY of an existing varnode holding exactly the joined run (one of the
intermediates along either chain), otherwise a COPY, SUBPIECE, logical right
shift, or a shift followed by a truncation or zero extension of that value. The
hash loop of a VMProtect "ultra" body reads `v ^= v >> 3` again only after the
two halves of `v >> 3`, spilled to the 6-byte and 2-byte VM stack cells, are
recognised as one shift.

`RuleResidueCarry` fires on INT_CARRY and INT_SCARRY. An addition whose operands
share no set bit (disjoint non-zero masks, or one operand the NOT of a value
equal to the other) carries out of no position, so neither the unsigned carry
nor the signed overflow can be set, and the op becomes the constant 0. The
flags word VMProtect pushes after its NOR-gate NOT carries `CARRY4(~v, v)` and
`SCARRY4(~v, v)` terms that this removes, after which the logic rule reduces the
masked word to the flags that really vary. Any other unsigned carry of an
addition with a NOT operand, `CARRY(x, ~y)` in either order, becomes the
comparison `y < x`: `x + ~y` is `x - y - 1` modulo the width, which wraps past
the top exactly when `x` exceeds `y`. That is how an interpreter computes the
carry for `jb`/`jae`, so a loop test the native code wrote as `cmp i,n; jae`
prints as `n <= i` instead of `!CARRY4(n,~i)`.

## 3.6 Early passes

`decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs` holds the
setup and maintenance actions the schedule interleaves around heritage and the
pools (§0.6 places them; this section says what each computes).

**Setup one-shots** (in the restart group's prologue or at phase switches):
`ActionStart`/`ActionStop` are no-ops in kuna — the start/stop bookkeeping the
C++ did there happens in the drive, which follows flow before the tree runs
(§0.6) — and exist so the tree's listing stays oracle-identical.
`ActionConstbase` injects a `COPY #val` at the entry block for each nonvolatile
*tracked register* the context database pins at this function's address
(the console `set track` surface). A tracked global register starts with
that value; the function does not write it. For example, tracking MIPS
`Status` lets `mfc0` return a constant without printing an assignment to
`Status`. An actual write such as `di` still appears.
Volatile registers such as Hexagon's `S8` are read at the instruction
that uses them, even when an entry value is supplied.
`ActionStartTypes` flips the function's
type-recovery flag — the gate the oppool2 pointer rules and
`ActionInferTypes` key on (chapter 05) — and `ActionStartCleanUp` marks the
transition into the cleanup phase. `ActionNormalizeSetup` (normalize variant
only) strips prototype locks for the normalization style.

**Per-iteration maintenance** (mainloop): `ActionSpacebase` marks
stack-pointer varnodes and their types ahead of heritage; `ActionHeritage`
drives §3.1; `ActionNonzeroMask` recomputes the known-zero-bits fact
(`Funcdata::calc_nz_mask`) that dozens of rules consult (§3.5's booleanmask
and flagcompare among them); `ActionVarnodeProps` applies storage-derived
properties — after the first heritage pass it releases the `autolivehold`
pins (except on values still LOADed through a constant/read-only pointer or
a proven volatile address),
replaces *read-only* storage with its image constant when
`readonlypropagate` is set — or, with that program-wide switch off, when the
varnode lies in one of the loader's `dynrelocs` ranges, the `PT_GNU_RELRO`-frozen
dynamic-relocation slots whose value the linker itself computed (§1.2), which is
what turns a call through a relocated GOT slot back into a named call, or when the
read lies entirely inside the image's executable read-only memory (`litpoolconst`,
§1.2), which is what renders an ARM literal-pool constant as its value — expands
*volatile* access into its user-op form. Both loader exceptions apply only to
the primary image space, not to a separate memory at the same byte offset.
An external-reference Varnode skips the
entire read-only fill branch, including program-wide `readonly`, `dynrelocs` and
`litpoolconst`: the mark says a loader supplies the run-time target, so file bytes
cannot replace its symbolic identity. This is load-bearing for a PE IAT placed in
an RX section, whose file word is a hint/name RVA rather than the function address
the Windows loader writes there. The action also folds to zero any varnode whose
consumed bits and nonzero mask are
disjoint (skipping constants and COPYs of nonzero constants, which would
recurse).
A float sign or magnitude mask folds whatever the `readonlypropagate` switch
says (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_signmask.rs`). x86
has no instruction that negates a float, takes its magnitude or copies its
sign: compilers apply `xorps`, `andps`, `andnps` or `orps` (and their `pd`
forms) to a 16-byte constant in `.rodata` that holds the sign bit or the other
bits in every lane (clang) or in the low lane only (gcc). The constant stayed a
global read (`*a0 ^ dat_400060`), so no rule saw a sign flip, and the lanes
above the low one carried the mask into the value a function returns
(chapter 04). A read-only read folds when its bytes, or those of the aligned
16-byte block that holds it, are such masks -- every 4-byte lane the sign bit,
the magnitude bits, zero or all ones, at least one of them a sign or magnitude
lane, so a `double`'s masks qualify -- and every value read from it reaches,
through copies, slices, joins, merges and spills, only logical operations
(`kuna_signmask.rs (folds)`). The SLEIGH `m128` operand of a logical
instruction reads the 16 bytes whole into a temporary and the lane operations
read slices of it, which no constant holds and which heritage has not yet
linked to the temporary, so before heritage the slices are found by storage
among the instruction's own ops and each is replaced by its constant
(`kuna_signmask.rs (fold_slices)`); a whole-register `orps` reads the 16 bytes
directly, and its slices fold once rules have pushed a SUBPIECE through it. The
fold runs on an unheritaged read only: once ram is heritaged the read is a
function input that a RETURN's COPY also reads to keep the global live, and a
constant there would print as a store of the mask to its own address. A float
constant a sign is copied onto (`orps` of `1.0f` for `copysignf(1.0f, x)`) is
not a mask and keeps its global, and so does a read of a range marked volatile
(`--assert 'volatile ADDR+SIZE'`, an SVD register): it is read every time.
With `stackalias on`, or when the function publishes a frame address to memory,
physical frame writes held by the P6 policy retain that hold across this pass (chapter [06](06-variables-and-merge.md)). Clearing a
hold that dead-code elimination immediately reinstates would prevent the main
loop from converging; ordinary temporary holds keep their existing release rule.


A physical stack LOAD lowered by `RuleLoadVarnode` retains its original read
block and byte range. Indexed frame LOAD guards also
record their conservative range when heritage creates the preserving COPY.
When copy propagation binds that read to call-written frame memory, the call
is associated with that provenance before the COPY is removed.
The original read ledger also survives COPY removal; removed CFG
blocks fail the later placement check. P6 uses it to distinguish a guarded
machine read from an unconditional preload whose value is used only under a
branch (chapter [06](06-variables-and-merge.md)); functions without calls do not
allocate this tracking state.

A read from a volatile range becomes a `read_volatile` user op only once its
address is a constant: `RuleLoadVarnode` turns the LOAD into a COPY of the
memory varnode, which carries the range's `volatile` property, and
`ActionVarnodeProps` rewrites that read. An address computed in registers (a
`movw`/`movt` pair feeding an ARM `ldm`, or an x86 base register plus
displacements) folds only in the rule pool, after `ActionDeadCode` has already
run, so a read whose value the program discards used to be deleted first when
the address sat deeper than the general `lastChanceLoad` lookahead (three
levels of binary operations). So before any removal path discards a LOAD,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_volatileload.rs` evaluates
its address through a bounded graph of constant integer operations and asks the
same local and global property query a new varnode at that address would get.
When the answer is `volatile`, the LOAD is kept: `lastChanceLoad` holds it on
every heritage pass, including a LOAD whose readers consume none of its bits
(which the sweep would otherwise replace with zero as never consumed),
`RuleEarlyRemoval` skips it, and `ActionVarnodeProps` keeps its `autolivehold`
pin. Each access therefore survives, in program order, until the ordinary
lowering above takes over.

The hardware reads a memory operand once per instruction, but SLEIGH lifts an
operand the flag macros re-load (x86 `add`/`or`/`and`/`inc` on memory, MSP430
`add src,x(Rn)`) as several LOADs of the same address, some of them after the
instruction's own store. So a volatile LOAD is neither held nor protected when
another live LOAD at the same instruction address reads the same storage and is
used, is already held, or was lifted first: one read per address per
instruction survives, the used one when there is one. Load-multiple
instructions read distinct addresses and keep every access. The key is the
instruction and the resolved address, not the operand, so two different
operands that resolve to the same volatile word also merge into one read when
the instruction's result is discarded (x86 `cmpsd` with `rsi` equal to `rdi`,
or MSP430 `cmp @r5,0(r5)`, with the flags unused); when the result is used,
both reads survive. The rule applies whichever path would have held the
LOAD, so it also removes the re-reads the eventual-constant hold kept for
shallow addresses. It does not reach an operand whose address is a constant at
lift time: those reads are memory varnodes from the start, not LOADs, and each
becomes its own `read_volatile`.

The evaluation respects operation widths, never reads memory, and declines phi
nodes, unknown inputs and cycles; constant leaves are free, and one proof may
evaluate at most 64 written varnodes beyond those `lastChanceLoad` already
proved in the same pass, so a long post-increment chain costs one step per LOAD.
An address that reaches the LOAD through a stack slot is not proven. Like the
lowering, the property is tested at the access's first byte. A range declared
both `readonly` and `volatile` over memory the image does not map prints each
kept read as a self-assignment at the function's exit. The volatile ranges
include those a processor specification declares (MSP430, AVR, 8051, PIC and
others), so default output changes on those processors; loads from any other
address keep the existing removal rules.

**Block-graph cleanup** (mainloop tail): `ActionUnreachable` deletes blocks
flow cannot reach (`Funcdata::remove_unreachable_blocks`); `ActionDoNothing`
(repeat-apply) and `ActionLateDoNothing` splice out empty do-nothing blocks
early and late (the late one keeps one of two empty arms, since without either
their branch would lead twice to one block, and no `if` around it could be
structured); `ActionRedundBranch` removes a branch whose target join adds
nothing (the redundant-join splice); and `ActionDeterminedBranch` converts a
CBRANCH whose condition has simplified to a constant into an unconditional
branch, severing the dead edge
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::remove_branch)`) — this is the in-loop feedback edge by which a
constant-propagation result (P5 facts) edits the P2 control-flow artifact
without any restart (§0.7): the next mainloop iteration simply re-heritages
the smaller graph.

(kuna) **Unoptimized branches to one exit** (`option retbranch`, default on;
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_retbranch.rs (split)`).
At `-O0` gcc emits a branch for every source `if`. When both arms of
`if (c) return K; return K;` only load K, the arm blocks empty out and the
branch's two edges reach one exit block, which `ActionRedundBranch` removes,
leaving `return K;` (with any call in `c` as a statement). In a function the
unoptimized detector accepts (`p3_dataflow/kuna_unoptimized.rs`), the action
first asks `split`, which gives the branch's second edge its own copy of the
exit block (`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::node_split_out_edge)`, the out-edge form of `node_split`); the
structurer then prints `if (c) return K; return K;`. It requires:

1. the exit block only returns a value (`copyable`): it has no out edges and
   at most 8 ops, each a COPY, a MULTIEQUAL or the final RETURN, reading no
   free varnode, so the cloner copies every op. An exit that computes is left
   alone: there the arms emptied because a rule merged the work they did into
   one computation at the join (`RuleConditionalMove`, §3.4, folding a 0/1
   select into `return x > 0;` under `boolbranch fold`; the two halves of an
   unsigned 64-bit integer to float conversion), and copying the exit would
   undo the merge;
2. each MULTIEQUAL in it takes the same varnode, or equal constants, along
   both edges: the branch has no effect on any value;
3. the CBRANCH is a machine branch. A conditionally executed instruction (an
   ARM IT block, an x86 `cmov`) lifts to a CBRANCH whose target is the next
   instruction; `record` lists those from the flow's instruction sizes right
   after the flow, and they are left to `ActionRedundBranch`;
4. the condition reads only constants, call results and inputs that are
   possible parameters (`source_condition`), so the `test al,al` that guards a
   variadic prologue's register save does not become an `if`; and no truth
   value in it is read outside the condition (a folded select that reuses the
   condition's own varnode).

Soundness: control reaches the exit from the branch either way; each copy of
the exit block holds the same ops, and by (2) each MULTIEQUAL of the original
gives the same value on both edges, so the copy computes and returns what the
original did on every path. The condition's ops are not copied: they run once,
before the branch, exactly as before, so a call in the condition prints once,
in the `if`. Functions the detector calls optimized are untouched, and
`retbranch off` restores upstream's removal. Stage test
`tests/stages/kuna-retbranch.xml`; round trip
`decompiler/crates/kuna-cli/tests/retbranch_round_trip.rs`.


The bounded local policy (`kuna_localstackviews.rs`) adds only positively proved local byte ranges to
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_stackeffects.rs`.
The native STORE hook exposes those ranges before the next heritage pass;
waiting for dead-code preparation can incorrectly fold a later frame read
across an escaped pointer write. Unknown pointer STOREs retain the existing
memory-version barriers. Literal global destinations and unrelated frame ranges
keep their existing policy, including the separate narrow-formal eligibility.
Recorded persistent publications also refuse COPY propagation into memory-SSA
markers while their original receiver and fixed input contracts remain valid;
this retains the actual write rather than replaying it after a call or loop.
The same marker boundary retains a lowered COPY of an original native STORE
only when its generational identity, source point, recorded stack address and
width, stack-store flag and live output still match, and one admitted local
footprint contains the whole write. This prevents a memory marker from carrying
the backing's aggregate type into an external packed numeric source and later
hiding the initializer as a self-copy. Ordinary value reads, explicit full views
and disabled local policy retain their existing propagation behavior.

With `stackviews on`, unresolved STOREs in the containing memory space guard
escaped frame ranges with an INDIRECT memory version. A reloaded pointer need
not remain syntactically derived from the stack pointer: it can still designate
those bytes. The existing deferred alias checker gates these additional guards.
A STORE whose destination is a literal global address cannot write frame bytes
and receives no guard. Storing a frame address into such a global is still an
escape: the published frame stores stay live through the `stackalias`
publication hold in every policy (chapter [06](06-variables-and-merge.md)). This prevents
folding a direct stack read to the old constant after an indirect whole or byte
write. Unknown call effects retain their existing frame guards.

Default narrow-parameter recovery uses the same unresolved-STORE barriers only
for its recorded reused extent of at most four bytes (§6). An escaped pointer
reloaded from memory can change those bytes before a direct stack read; the
barrier prevents that read from folding to the preceding register-carried store.
Other frame ranges retain their existing policy.

`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_calleememory.rs` derives
read, write and pointer-escape summaries from a direct callee's instructions
when `stackviews` or `stackalias` is enabled. A complete call-free body can
identify constant byte ranges relative to incoming pointer registers and exact
pointer-width stack argument slots. Copies,
constant pointer displacements and exact private-frame spills preserve those
origins; overlapping register writes invalidate them. Reads and writes from
every visited branch and loop state contribute to the summary. Storing an
incoming pointer outside the callee's frame records an escape, and return
states retain pointer origins for the caller's output-storage check.

An untouched incoming stack slot retains its entry offset independently of the
callee's changing stack pointer. Exact private spills preserve that origin;
partial slot writes and potentially aliasing stores invalidate it. Pointer
origins from stack slots match the locked prototype's actual stack storage,
including caller-cleaned cdecl arguments and x64 arguments beyond the register
bank. Positive entry-frame reads and writes also contribute direct byte
footprints: an access beyond the prototype's arguments is not treated as private
memory or silently ignored. Those footprints are translated using the recovered
call-site spacebase offset.

`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_calleehomes.rs` distinguishes
pointer writes into a verified Win64 home area from external pointer publication.
The callee summary retains each possible home escape and its full write footprint,
even if later writes partially overwrite the pointer. The caller may discharge
that escape only for the locked, non-variadic prototype model's exact `[8,40)`
home interval, mapped wholly into its own negative local frame. The caller scan
must rule out reads and forwarding of the residual cell, including stack-value
reads, pointer escapes and observations through other calls. The current
callee's own home loads are expected and do not substitute for that caller proof.
Other calls require the strict summary path, which checks lost provenance and
unresolved frame fragments even when the other callee has no homes of its own.
It does not recursively discharge further home escapes. Caller loads and stores
through unresolved pointers also decline when stack ancestry has been lost;
loading a pointer from a global does not prove that it cannot designate a home.
Literal global memory addresses retain their disjoint treatment.
Unknown calls, ambiguous
addresses and exhausted budgets decline. Home write effects remain present for overlapping-frame
preservation checks. Other positive stack slots and unknown pointer-sized stores
retain the existing conservative treatment.

Partial home reloads and unresolved loss of incoming pointer provenance
prevent discharge, including fragments of other arguments and narrow or bulk
frame reads whose contents may include pointer bits. Explicitly initialized
scalar register values do not count as entry pointer fragments; partial overwrites of tracked pointers
retain their original loss marker. Lost frame-pointer provenance is a
call-observation barrier even without
homes or when all actual arguments are constants: a published truncated stack
address could expose caller bytes independently of those arguments. Exhausting
the bounded loss metadata also declines observation proofs. Complete
write footprints and return inference remain usable. Modeled return storage
also checks unchanged input registers rather than
only explicitly written values. The caller scan is bounded to 4096 operations
and 128 ancestry nodes per value, with each mapped cell scanned once per query;
neither the scan nor its call-site proof is cached across decompilation phases.

When a write through an incoming pointer would invalidate a tracked home spill,
the summary may retain its pointer origin only with an explicit non-alias
condition between that write footprint and the home cell. Every such condition
must be proved from the actual call-site addresses before any summary effects
or return facts are used. These alias conditions use exact physical frame-cell
translation on any supported ABI; they do not grant the cell privacy. Only
escape discharge requires the stricter Win64 home proof. This lets repeated
home reloads survive known disjoint
field writes without guessing from a pointee layout. Unknown or overlapping
actual addresses decline; other spill invalidation stays unchanged.

An exact pointer-width spill wholly below the callee's entry stack pointer can
also retain its origin across an incoming-pointer write, conditional on the
same physical disjointness proof for that cell and every write footprint.
This does not declare negative frame bytes unobservable: an argument can point
at the callee's spill, and an overlapping or unresolved actual address rejects
the summary before its effects or return states are used. Partial frame stores
still invalidate the entire pointer spill. Conditions from every visited path
share the existing bounded metadata budget with home-spill conditions.

`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_calleeflags.rs` distinguishes
one-byte comparison/carry results from address fragments. Instruction-local
scratch feeding only those Boolean results retains its exact frame origin;
this covers the parity calculation accompanying a stack adjustment. Every use
before a scratch definition is replaced must have the exact width and lead to
a proved Boolean result. Memory uses, partial overlaps, unrelated register
results and unpublished scratch with no such use retain the loss marker.
Partial overwrites of pointer registers remain losses even for Boolean results.
Frame-derived flags retain their origin in the abstract state: copying one to
memory, exposing it through modeled return storage, or using it in an unproved
calculation still rejects observation proofs. Internally overwritten flags do
not cause the entire leaf summary to lose its frame provenance.

A leaf that loads its return target from entry-frame byte zero also requires
every incoming-pointer write to be disjoint from that exact return slot. The
architecture must declare the corresponding stack return address. An argument
can designate the return slot while missing every private spill; its write
could then transfer control outside the analyzed leaf. Unknown addresses and
even partial overlaps therefore reject the entire summary, including write
preservation queries. Register-link returns do not acquire a stack-slot rule.

The driver takes the summaries before heritage and re-seeds them after reflow;
each target is cached per image. Decode errors, nested or indirect calls,
user operations, indirect or internal p-code branches, unresolved memory
addresses and exhausted budgets yield no proof. The initial bounds are 256
instruction-state visits, 256 tracked values or effects, 64 spills or return
states, and 64 KiB constant displacements. Only byte-addressed, negative-growth
frames are supported. `const` and pointee layouts provide no memory-effect
evidence.
Return-address rewriting and bodies consisting only of return machinery also
decline a proof, so placeholder return stubs cannot narrow external-call effects.

With `stackviews`, a complete summary can leave a caller frame range unaffected
when none of its possible writes reaches that range. The range must lie above
the declared callee frame and argument area, including the full extent of every
locked stack parameter rather than just the callee's extra-pop count; explicit
effect overrides win. A call without an attached prototype store cannot provide
this boundary or a parameter contract, so its effects remain unknown even when
its body has a complete instruction summary.
Unknown aliases retain the existing guard. The P6 physical-write policy also
uses the possible reads and escapes to decide whether a call observes bytes
before a later overwrite. An opaque return value alone is not a memory read:
the subsequent CFG walk still stops at a possible dereference, another observer,
or a path without the overwrite. This permits ordinary pointer-width integer
results on 32-bit targets without accepting a returned-pointer read before the
overwrite. Explicit returned incoming-pointer origins remain conservative
observers. These proofs refine memory versions and write
liveness; they do not create independent logical objects or invalidate old
pointers.

With explicit `stackviews` or `stackalias` recovery, the declared-callee and
unknown-pointer-store guards test the complete frame range. An alias starting
inside a wider heritaged value must prevent forwarding its pre-call bytes; testing
only the first byte incorrectly declares that wider value unaffected. The existing
negative-stack alias boundary is monotone, so testing both endpoints suffices.
Positive-growth frames retain a conservative guard.

For the widened-operand guard, an isolated dynamic name without a type lock still describes a
numeric value. Mapping that name does not disable the widened-operand guard when
the datatype is the fallback array and every reader satisfies the existing
arithmetic/SUBPIECE checks. Explicit locked array types keep their structuring.

The stack-allocation pass distinguishes function-lifetime storage from shorter
native lifetimes. Function-lifetime lowering requires enclosing loop latches and
later reservations to retain the current backing. A proved restoration with a
later frame observer can instead delimit a nested, aligned VLA. Both structurers
preserve its explicit basic-block boundaries; values used afterward are captured
at their existing definitions, not recomputed from the expired array.
Nested reservations can end at a shared restore. A final array load may
follow the stack adjustment, even in the next packet. Keep the scope open
through those reads but not across a call, store or new reservation. A recovered
switch or hardware-loop edge must stay within the same single-entry region
or reach its exit. On TriCore and Hexagon, stacked variadic arguments below
the array are call inputs, not part of the source array.
Unrepresentable regions and missing lifetime proofs decline recovery rather than
retaining loop-local storage as function-lifetime alloca.
Lifetime graph and SSA walks are bounded. A cumulative four-million-operation
saved-frame span limit declines the function when its read proof is too expensive.
Lowering follows completed live call-input recovery so native SP relationships
are not replaced while real outgoing arguments are still being recovered.

A variadic call's stack arguments stored through a lowered allocation are not
visible to input recovery, so after lowering they are bound to the call
directly. When the last named argument was itself read from the call's
outgoing storage, the words stored contiguously above it are the tail. When
the call already fills the prototype model's register slots, the tail sits at
the model's own stack offsets from the stack pointer at the call operation
(after any return-address push, so x86-64 starts at 8 and MIPS o32 at 16); only
words that one whole store wrote since the previous call in the block, and that
lie below the recovered object, are bound. A call short of its register slots
takes its tail from the stack's first word only on Apple arm64, which passes
every variadic argument on the stack. A tail these rules do not place keeps the
option-off spelling: its stores stay in the backing and the call prints short,
as it does with the option off. Observed: a tail stored below an object the
compiler realigned inside the reservation (GCC's `(SP + 15) & ~15`) and 32-bit
PowerPC SysV calls. A call reached both with and without a reservation likewise
keeps its outgoing words written relative to the merged stack pointer.
