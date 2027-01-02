# 08 — Structuring

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p8_structure
```

This phase turns the basic-block CFG into a tree of high-level constructs —
if/else, loops, switches, and the residual `goto`s — and then spends a family
of passes driving the goto count and the structure shape toward the source.
The folder holds **two structuring engines and one pass family**: Ghidra's
`CollapseStructure` (§8.1, the ported default-lineage engine, still the
fallback), the angr Phoenix/SAILR **region structurer** (§8.2, the primary
path since DIV-12), and the **goto-quality passes** (§8.3), almost all
angr-derived (SAILR; Basque et al., USENIX Security 2024). §8.4 covers the
quality *signal* — what kuna can measure about a structuring, and what it
deliberately does not yet do with the measurement. This is the chapter with
the heaviest angr provenance: untagged prose is the Ghidra port; everything
option-gated below is registered with `source_decompiler = "angr"` in
`decompiler/crates/kuna-decomp/phases.toml` and tagged `(angr)` here. Option
defaults, tiers, symptoms, and flip guidance for every option named below
live in the generated catalog ([docs/options.md](../options.md)); this
chapter names only the divergence record that flipped a default
(DIV-10/12/14/17/18/23/25 in `docs/history.md`).

Structuring operates on a dedicated arena: `sblocks`, a `BlockCopy` mirror of
the real basic blocks seeded by
`decompiler/crates/kuna-decomp/src/p8_structure/blockaction.rs
(ActionBlockStructure)`. The tree is built on the main loop's first pass and
kept until the control-flow graph changes. A devirtualized body is the one
exception: it is built again once dead code may be removed in every space, and
each of its structurings first undoes the branch negations of the previous one
(chapter [10](10-deobfuscation.md), §10.2). Both engines collapse that mirror; neither mutates
p-code, with one deliberate exception — a branch-condition orientation flip
(`negateCondition`, needed whenever a schema requires the true edge on the
other side) is recorded during collapse and its data-flow half (the CBRANCH
`boolean_flip`/`fallthru_true` toggle) is realized afterwards by the driver (`blockaction.rs (CollapseStructure::take_pending_flips)` →
`Funcdata::block_basic_negate_lastop`, and identically for the region
structurer). The phase registry rows for everything here are the P8 sections
of `phases.toml`: the `schema-precedence` subphase (the latent rule-order
assertion §8.1 realizes), `goto-quality` (the option-gated pass family),
`readability-rewrites` (branch polarity), and `goto-quality-acceptance`
(§8.4).

## 8.1 Collapse structuring

The engine is `decompiler/crates/kuna-decomp/src/p8_structure/blockaction.rs
(CollapseStructure)`, the line-faithful port of Ghidra's structurer
(parenthetical provenance: `decompiler/cpp/blockaction.{cc,hh}`). The simple
case: repeatedly scan the live components and collapse the first sub-graph
that matches a code-structure schema, until one node remains. The schema
cascade in `blockaction.rs (CollapseStructure::collapse_internal)` is
**output-determining** — when several structurings are possible, the rule
order decides which one wins and therefore which edges are left over to
become gotos — so it is transcribed in exactly the upstream order:

1. `rule_block_goto` — wrap an edge already *marked* unstructured: a marked
   switch edge becomes a `BlockMultiGoto`, a marked 2-out branch a
   `BlockIf`-goto (negating the condition if the goto is not the true edge),
   a marked single out a `BlockGoto` leaf.
2. `rule_block_cat` — concatenate: a single-out block whose successor is
   single-in merges into a `BlockList`, extended while the tail stays
   single-in/single-out.
3. `rule_block_proper_if` — if-then: a 2-out condition whose one clause is
   single-in/single-out and rejoins the other successor.
4. `rule_block_if_else` — if/else: both clauses single-in/single-out,
   reconverging on the same block.
5. `rule_block_while_do` — while-do: condition with one edge looping back.
6. `rule_block_do_while` — do-while: a body whose own out-edge is the
   back-edge.
7. `rule_block_inf_loop` — a single-out block falling into itself.
8. `rule_block_switch` — a switch-out head whose cases share a determinable
   exit block (a loop-back, multi-in, or multi-out successor, else the common
   successor of all single-out cases), with no goto touching the exit. The top
   of a loop that holds more than the switch is the exit and never a case, also
   when gotos took its other entries: inside the switch it would hide the
   loop's only back edge, and the trace for likely gotos would never end;
   `blockaction.rs (CollapseStructure::check_switch_skips)` first converts a
   non-default case edge that jumps straight to the exit into a goto when a
   default exists elsewhere (the `case N: goto done;` skip shape).

Two rules are deliberately **deferred to a second scan** that runs only when
the cascade reaches a fixpoint, because firing them early robs better rules
of their match: `rule_block_if_no_exit` (an if whose clause has no exit at
all — a terminal arm) and `rule_case_fallthru` (a case falling through into
another case). One rule is deliberately **not in the cascade at all**:
`rule_block_or` (`&&`/`||` short-circuit folding into a `BlockCondition`) is
run to a fixpoint *before* everything else by `blockaction.rs
(CollapseStructure::collapse_conditions)`, so cascading guards fold into one
compound condition before the if-rules can consume them separately.

The cascade checks successor degrees before trying the rules. A binary
branch without a goto or self-loop needs a single-entry arm with one exit
for the immediate rules or no exits for the deferred rule. The one-exit arm
must return to the head, reach the other arm or join it at a common exit.
A straight-line sequence must start at the beginning of a chain. Switches
stay eligible and check the exit for gotos once the case bodies agree on it. Only the last unchanged scan supplies the deferred candidates
in component order. Each fold discards the list and checks degrees again.

**`guardarm` — which arm becomes the `if` clause.** `rule_block_if_no_exit`
folds the condition block and *one* terminal out-arm into a `BlockIf`; the
other arm survives as that node's fall-through, so the choice decides which
half of the function is nested inside the `if` and which is written flat
after it. Upstream walks the two out-edges in index order and takes the first
eligible one. Usually only one arm qualifies (in-degree 1, out-degree 0, a
decision edge) and there is no choice to make — but when the condition guards
a fatal call and the other side is the function's own `return`, **both** arms
qualify and the index order decides. Index order carries no source
information here: `negateCondition`'s `swapEdges` re-orients the block between
the two `collapse_all` runs the action pool performs, so the orientation the
rule sees is not the orientation the branch was assembled with, and the
`i == 0` arm is as likely to be the `return` as the fatal call. When it is the
`return`, kuna emits `if (ok) return v; fatal();` where the source, IDA and
Ghidra all write `if (!ok) fatal(); return v;` — the condition negated, the
body re-parented one level deeper, and the fatal call demoted to the
function's trailing fall-through.

`guardarm` breaks **only that tie**, and by code layout: of the two eligible
arms, the one whose first leaf lies earlier in the address space becomes the
clause. It takes `off`, `auto` and `on`; `auto`, the default, applies the
layout only in a function chapter 03's detector calls unoptimized
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs (detect)`,
read here through `is_unoptimized`), `on` in every function and `off` in
none. An unoptimizing compiler emits blocks in source order, so its layout is
the author's choice; an optimizing one moves cold paths and shares tails, so
elsewhere the earlier arm says nothing about the source. On the decbench
corpus the layout applied everywhere wins 279 and loses 58 exact matches at O0
but loses 67 against 24 at O2; under `auto` the O2 output is unchanged. An unoptimized compiler emits the taken
clause of `if (c) A; B;` in front of `B`, and emits the `then` side of an
`if/else` in front of the `else` side, so the earlier arm is the source's
`if` body in both shapes. A block with a single eligible arm is untouched, so
the rule's behavior is unchanged everywhere the choice was already forced.
The predicate deliberately does **not** consult the artificial-halt
(`op_mark_halt`) flag: preferring the no-return arm gets `openssh scp
xcalloc` and `dpkg-query control_list` right but inverts `coreutils
make-prime-list xalloc`, whose source really is `if (p) return p;
fprintf(...); exit(1);` — layout order gets all three right, because it is
reading what the compiler recorded about the source rather than guessing from
the callee.

**`loopcondhoist` — the loop's condition is its exit.** A loop written
`while (C) { … if (X) break; … }` has one natural exit, `C` failing; every
other way out is a `break`, a `return` or a `goto`. Three places decide which
exit a structured loop keeps, and each can lose the condition's. `LoopBody::findExit`
takes the first exit it meets, tails first; the deferred scan above folds the
first block whose terminal arm qualifies, and a loop's head sits ahead of its
own body in component order, so a head whose exit arm is a `return` folds to
`if (!C) return X;` and drops to one out-edge, after which
`rule_block_while_do` can never match it; and `ActionReturnSplit` copies a
return block for every goto into it, so a `break` to the return statement
after the loop becomes a second return that the head's exit no longer
shares. The loop is then emitted as `while( true ) { if (!C) return X; … }`
with the code written before a `break` printed after the loop.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_loopcond.rs (condition)`
names the block whose test is the condition. In a function chapter 03's
detector calls unoptimized it reads the layout: a compiler that does not
optimize enters a `while` or `for` loop by jumping to its condition, which it
places after the body, so a head laid out after every latch is the condition;
a head laid out first with one conditional latch is a `do … while`, whose latch
is the condition; and a head laid out first with no conditional latch is a
`for (;;)`, which keeps the structurer's choice. In an optimized function a
single conditional latch is the condition (`gcc` rotates a `while` loop into a
guard and a bottom test, which `looptest` later moves back to the top), else a
test at the head. An arm into a block that ends in a call that does not
return is not an exit for this purpose, so `for (;;) { …; if (n != len)
error(); }` stays an infinite loop. With a condition block known,
`CollapseStructure` hands it to `findExit` first, and the deferred
`ruleBlockIfNoExit` scan skips it in a first pass over the other blocks; while
its loop still holds an unstructured inner loop it skips it in the second pass
too, so `select_goto` resolves the inner loop before the outer condition can be
folded away. Each deferred scan marks the proper ancestors of live loops,
stopping at the first ancestor already marked. Conditions now in the same
component share the protection if any one of their loops has a live inner
loop. The marks expire after the scan because folding changes the components.
An inner loop whose jumps back have all become gotos never folds into one
block and stays live, so once `select_goto` has no edge left to cut, the
protection ends for the whole graph (`blockaction.rs
(release_loop_conditions)`) and the scan folds the conditions in component
order. Stopping there would leave a condition with both its exits, and its
test would print without a jump.
The region structurer's refinement keeps the condition's exit
edge structural (`region_structurer.rs (condition_exit)`). In an unoptimized
function `ActionReturnSplit` leaves an in-edge of a return block alone when
the goto it comes from is a `break` of its innermost loop
(`kuna_loopcond.rs (is_loop_break)`: the goto's target starts the code after
that loop) and the `returndup auto` record (`kuna_o0returns.rs (groups)`) says
that edge enters the same return statement as another (`kuna_loopcond.rs (shared_return)`), so the
break prints as `break;` to the one `return`. In optimized code a shared return
block is as often the compiler merging two `return`s as a source `break`, and
the split stays. Every change is a different nesting of the same blocks; no
statement is copied or moved along any path.

A structuring that follows the conditions is kept only where it prints no more
`goto`s than the structurers' own choice
(`kuna_loopcond.rs (printed_gotos)` counts the jumps that are neither the next
statement, a `break` of their innermost loop nor a `continue` to its start).
When the rule changed a choice and the result holds a `goto`,
`ActionBlockStructure` structures the graph again without it and keeps the
version with fewer (the region structurer's result is only kept against its
own choice; where that fails, `CollapseStructure` decides as upstream). The
first collapse is set aside and put back when it wins, instead of being
collapsed a third time: both start from a fresh seed of the same blocks,
which `blockaction.rs (copy_maps)` confirms by the copy each basic block maps
to. The
check is per structuring: the earlier structurings also decide which return
blocks `ActionReturnSplit` and `returndup` copy, so a function can still end
with one more `goto` than upstream, which on the decbench corpus happens to a
few dozen functions against a few hundred that lose one.

**`nestedexit` — a nested loop's exit is not its enclosing loop's head.** An
optimizing compiler threads a test that follows an inner loop into the inner
loop's exits where the outcome is already known. In

```c
while ((len = getline(&line, &n, fp)) != -1) {
  start = line;
  while (*start && isspace(*start)) start++;
  if (!*start) continue;
  …
}
```

the `*start == 0` exit of the inner loop jumps straight to the outer loop's
head, and only the `!isspace` exit reaches the rest of the body. Nested in an
enclosing loop, `LoopBody::findExit` takes the first exit edge that stays in
the enclosing loop, tails first, and here that is the edge to the enclosing
loop's head. The inner loop then ends the outer body, and the rest of the
body is reached only by `goto`s and prints after both loops.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_nestedexit.rs (other_exit)`
names the inner loop's next exit candidate in the enclosing loop other than
that head (`blockaction.rs (choose_exit)` with the head to avoid). When some
nested loop of a `CollapseStructure` run has one, the run reports it, and
`ActionBlockStructure` structures the graph once more, giving every such loop
its other exit, and keeps that structuring only when it prints fewer `goto`s
(`kuna_loopcond.rs (printed_gotos)`); otherwise the first is put back as for
`loopcondhoist`. The second run keeps the loop conditions the first one kept.
Both are structurings of the same blocks: an exit that is not a loop's own
prints as a `break`, a `continue` or a `goto` to the block it reaches, so no
path changes; only which edges print as jumps does. The region structurer's
result is not retried. `tests/stages/kuna-nestedexit.xml` pins the shape
above from `decompiler/crates/kuna-analysis/tests/fixtures/nestedexit.c`
(option on and off), and `kuna-cli/tests/nestedexit_round_trip.rs` compiles
the printed C of both under gcc and clang at -O0 and -O2 and runs it beside
the source.

The option takes `off` (the structurers' own choices, as upstream), `auto` (the
condition in unoptimized functions only) and `on`, the default (unoptimized
functions as under `auto`, optimized ones by the latch-then-head rule). On the
decbench corpus against main `on` gains 142 and loses 2 exact matches at O0
and gains 64 and loses 1 at O2-noinline, positive on both project halves at
both levels; `auto` leaves O2-noinline unchanged.

**`loopcontinue` — preserve secondary latches before greedy loop folding.**
A single-entry natural loop can have several back-edges to the same head:
error retries and early continues, followed by the ordinary end-of-body latch.
The collapse schemas can consume each retry as a smaller loop before their
fallback considers virtualizing any edge, producing nested infinite loops for
one source loop. With `loopcontinue on` (the default),
`kuna_loopcontinue.rs (refine_latches)` runs on the freshly seeded collapse
mirror, including after a region-structurer fallback. It requires one ordinary
entry, at least two back-edges, and domination of every latch by the head.
A head with an exit outside the natural-loop body, a switch anywhere in that
body, another loop head in that body, or a conditional retained latch is
excluded, preserving existing head-tested, bottom-tested, and switch-loop
schemas. The highest reverse-postorder latch stays structural; the others are marked as gotos before schema matching.
Every body node must have no outside predecessor except the head, and any
irreducible edge touching the body rejects refinement: dominators are computed
with those edges masked and alone cannot establish single entry.
No p-code, statement, or destination changes.

`kuna_loopcontinue.rs (recover_continues)` runs before `mark_unstructured`.
The value `auto` (the default) adds the record of jump statements in
unoptimized code described under `loopcontinue auto` in §8.3.
A goto or if-goto becomes `continue` only when its target's first leaf is the
first leaf of its innermost `BlockInfLoop`, or the continue point of its
innermost conditional loop. Entering a nested loop resets that scope. A
conditional loop's `continue;` evaluates a test or an iterate statement rather
than restarting the first leaf, so `kuna_loopcontinue.rs (continue_points)`
gives each one the leaf a `continue;` resumes at, or none. A while-do resumes
at the front leaf of its condition block, unless it prints as a `for` (an
iterate op), whose `continue;` would run the iterate statement first; in the
overflow form the condition block prints first inside `while( true ) { ... }`,
which is where the jump lands too. A do-while resumes at the last leaf of its
body only when that leaf prints nothing but the loop test: every op besides
the branch is not printed, a marker, or has an implied output, and only when
the output language's do-while runs its test on `continue;`: C's `do..while`
and Go's `for` post statement do, while Rust prints a do-while as
`loop { ..; if !(c) { break; } }`, where `continue;` would skip the test, so a
Rust do-while keeps the goto (the `do_while_continue` flag the architecture
derives from the output language). A switch
between the jump and the loop does not matter, since C's `continue` skips
switches. A jump into any other leaf, including the latch of a `while( true )`
loop, keeps its goto. `off` restores the original collapse precedence and
rendering.

**(angr) `condfold` — folding across a *complex* sibling.** `rule_block_or`
requires the sibling condition block (upstream's `orblock`, the right operand
of the prospective `&&`/`||`) to be *non-complex*: `substrate/funcdata_block.rs
(Funcdata::bb_is_complex)` counts the block's statements — the trailing branch
counts as one — and anything past two declines the fold. In practice that means
the sibling must be a bare test. When the compiler parked even one extra
statement in front of the second test (a spill, an address computation, a call
whose result *is* the test), upstream refuses to fold. Two shapes pay for that,
and they are the two proposals this option closes:

* a **crossing goto** — the second condition becomes its own block that
  branches back into the first arm's clause, where angr renders one compound
  condition. On coreutils `tr::build_spec_list` that is literally `result_idx =
  &v9; if (es_match(es_00,v11,'=')) goto label_40242e;`.
* a **goto + label into a guard cascade's shared body** — three permission
  guards whose arms reconverge cannot fold pairwise, so one of the two edges
  into the body has to be virtualized. On lighttpd `server.c::main` (angr
  corpus binary `newbury`) kuna emits 1 goto / 1 label where angr emits 0 / 0.

angr does not decline on either. `phoenix._match_acyclic_short_circuit_conditions`
(types a–d) checks `_is_single_statement_block` and, on a multi-statement
sibling, wraps the operand in an AIL `MultiStatementExpression` — a C **comma
expression** — under the `_should_use_multistmtexprs` policy (`MAX_ONE_CALL`:
at most one call and at most `_multistmtexpr_stmt_threshold`, default 5,
non-label statements), refusing outright on a non-terminal conditional jump or
any unconditional jump. kuna's `comma_separate` printer modifier *is*
`MultiStatementExpression`; kuna's `bb_is_complex` *is*
`_is_single_statement_block`.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_condfold.rs` ports exactly
that relaxation and nothing else. It widens the single `is_complex(orblock)`
decline in both engines: a complex sibling is accepted when **either** of two
admission rules takes it. The predicate is their union — the two rules were
derived independently against the two shapes above and neither subsumes the
other.

**The shared width budget.** Every admitted sibling first has to fit the
policy level's **printed-width budget**: `kuna_condfold.rs (printed_shape)`
walks the block's live op list with the *same* skip rules the printer applies
(`p9_emit/printc.rs (PrintC::emit_basic_block_ops)`: not-printed ops, SSA
markers, ops whose output varnode is implied, and the bare `CPUI_BRANCH`) and
counts what is left, the terminal `CPUI_CBRANCH` included because it renders as
the chain's last element. That count must not exceed five at `on` or nine at
`wide`. `printed_shape` also refuses outright on a block that does not end in a
`CPUI_CBRANCH`, or in which a non-terminal branch op survives the skips — angr's
own refusal, and a `goto` is not an expression. Both admission rules are then
applied on top of that one measure, so the level is the only thing that changes
how wide an operand either rule will let through.

**Rule A — bounded prefix.** The sibling is a `BlockCopy` of one `BlockBasic`
that `kuna_condfold.rs (prefix_eligible)` approves: within the width budget,
with at most one *statement-root* call, and carrying no comment — because
`emit_basic_block_ops` suppresses `emit_comment_group` under `comma_separate`
and folding would silently delete the comment. A
`BlockList`/`BlockIf`/`BlockCondition` sibling is never taken by this rule — such
an operand could render braces, multiple lines, or a label inside the
parentheses, i.e. invalid C.

**Rule B — statement shape.** `kuna_condfold.rs (shape_score)` applies an
explicit allowlist on top of the same width budget: every op must be a marker
(never printed), an op with an output varnode, a void `CALL`/`CALLIND`, a
`STORE`, or the single terminal `CBRANCH`. A `RETURN`, a second branch, a
`BRANCHIND`, a `CALLOTHER` (userop rendering can be multi-line or
special-cased) or a no-return call declines the block outright, as does a
comment of any type. Per block it allows at most two conservatively-scored
statements and two calls — counting *every* call, unlike Rule A.

Those two *scored* statements are counted with the same
`Varnode::calc_explicit` approximation `bb_is_complex` uses, rather than by
reading `Varnode::is_explicit()`, which is not yet meaningful when structuring
runs. **That score is an approximation of printed width and is not one.** On
`tr::build_spec_list`'s third-term sibling it reads 2 for a block that renders
seven comma elements; while it was Rule B's only length cap, `on` emitted the
option's widest operands and `wide` could not tell itself apart from `on` on any
named target. The score is retained only because the cross-leaf caps below are
expressed in it.

Rule B additionally admits a **nested `BlockCondition`** as the sibling, which
Rule A never does, and that is what lets a guard *cascade* fold: `newbury::main`
folds its second and third guards first and then takes the resulting Condition
as the sibling of the first. `printc.rs (PrintC::emit_block_condition)` emits
*both* sub-blocks of a nested Condition under `comma_separate`, so every leaf
must itself be Rule-B admissible (the recursion in `blockaction.rs
(CollapseStructure::is_shape_foldable)`), and the fold site enforces two
cross-leaf caps — at most four condition leaves and at most four scored
statements summed over them — because `collapse_conditions` is a fixpoint loop
with no natural bound. A leaf admitted only by Rule A is deliberately *not*
admissible as a nested leaf: a Rule-A block can hold up to nine printed
statements, which the cross-leaf caps have no honest way to charge, so a Rule-A
block may only ever be the direct operand of one fold.

**Which rule fires, and what separates them.** The disjuncts are tried in
order — `blockaction.rs (CollapseStructure::condfold_ok)` asks Rule A first — so
a sibling both rules accept folds through Rule A, and the two properties the
rules share can never tell them apart: the printed-width budget is enforced by
both on the same measure, and the comment guard declines both. Two properties
are Rule B's alone. One is the nested `BlockCondition` operand above. The other
is the call cap, and unlike the width budget it does **not** move with the
policy level: Rule A charges at most one statement-root call at `on` *and* at
`wide`, where Rule B allows two. A guard block holding two calls that each print
as their own comma element is therefore outside Rule A at every level and inside
Rule B. That is the shape of the middle guard in `tests/stages/ghangr-condfold-ruleb.xml`
(`su_log(); x = su_euid(); if (x != wu)`, where the failure arm consumes `x` so
the second call's output is not implied and prints as its own element): both of
its folds are Rule B's, in both engines, and the second one's sibling is a
nested `BlockCondition`, so the witness covers both exclusive properties in one
run. Removing Rule B reverts its second pass to its first.
`tests/stages/ghangr-condfold.xml` is the Rule A witness, and
`tests/stages/ghangr-condfold-newbury.xml` — the guard-cascade *shape* witness —
folds through Rule A too, because at `wide` Rule A's budget also admits its
guard blocks.

Both are observable. `KUNA_CONDFOLD_DEBUG=1` traces every per-block admission
verdict (with its decline reason and both of Rule B's measures) and every
relaxed fold, naming the engine that took it and the rule that admitted it;
`KUNA_CONDFOLD_DEBUG=ops` additionally lists each op `printed_shape` charges,
the terminal `CBRANCH` included, so the listing is exactly as long as the width
the same walk reports and a measurement can be reconciled element by element.

Two guards live at the gate rather than in either predicate. The pre-existing
`!is_interior_goto_target` decline is never relaxed, because `printc.rs
(PrintC::emit_block_copy)` emits the label statement *first* and a labelled
sibling would print `label_x:` inside an expression. And a node produced by a
relaxed fold is force-marked complex, because `BlockCondition::isComplex`
delegates to sub-block 0 and would otherwise report the *left* operand's
trivial verdict for a node whose right operand is a comma chain — letting
`rule_block_while_do` hoist the whole chain into a `while(...)` header. That
marking is also what keeps Rule B's expression-size caps reachable: a relaxed
result always re-enters the admission check instead of slipping past it as
non-complex. The caps nonetheless bound the relaxation only at each site where
it is *exercised*; they are not a global bound on the final condition's width,
because a purely upstream-legal fold (both operands non-complex) can still
extend a cascade on the left without consulting them, exactly as it can with
the option off.

**What the width budget bounds, stated exactly.** Per admitted leaf, the comma
chain `printed_shape` measures is at most five elements at `on` and nine at
`wide`. Measured across 2827 functions in seven binaries, the widest comma
operand the option *creates* is five elements at `on` and seven at `wide`; the
widest operand present in the emitted C at `on` is six, in `dd::human_readable`,
and that one is already there with the option **off** — Ghidra's own
`bb_is_complex` budget has the same score-versus-width slack, and refusing to
inherit it is the whole point of this measure. Three things the budget does not
bound. It is a per-leaf bound, so a Rule-B cascade of up to four leaves has no
bound on their summed printed width (the only cross-leaf cap is expressed in the
weak score). It is taken on the op list as it stands at structuring time, so a
later pass can still add or drop an op — on `tr::build_spec_list` the measure
reads six to nine across the structuring passes and the operand finally emits
eight elements. And where a call's stack-effect ops are still live at
structuring time (an unprototyped callee with no frame recovery), it
over-counts: the stage witness `tests/stages/ghangr-condfold-newbury.xml`
measures six for a guard block whose operand finally emits none, which is why
that witness needs `wide` although the real `newbury::main` closes at `on`.
Over-counting only ever declines a fold, so the error is in the safe
direction.

Nothing moves. `substrate/block.rs (BlockGraph::new_block_condition)`
re-parents two existing structuring nodes; no p-code op is moved, reordered,
cloned, or deleted, and the absorbed statements are printed by `printc.rs
(PrintC::emit_block_condition)` inside the right operand under the existing
`comma_separate` modifier. Soundness rests on a precondition `rule_block_or`
already enforces and this option never weakens: the sibling is single-in, so
its statements cannot execute on a path where the compound condition is not
evaluated; C's short-circuit rule evaluates the right operand exactly when
control used to fall into the sibling; and the comma operator is a sequence
point, so the prefix still runs before the test. The only synthesized operation
is `negate_condition_rec`, a boolean sense flip on an already-computed
condition, which is order-neutral. Consequently the concern raised in the
second proposal — that a de Morgan inversion cannot reorder predicates which
call `getuid`/`geteuid`/`getegid`/`getgid` — does not arise: the operands are
never swapped, only relabelled, and no purity analysis is needed. Every guard
listed above is a rendering-validity or readability guard, not a semantic one.

Rule A's call cap deserves a precise statement, because it is *not* an exact
match for angr's `MAX_ONE_CALL`. The eligibility walk mirrors the printer, and
the printer's implied-output skip necessarily runs **before** the call test —
an implied call is not a statement at all — so the cap counts only calls
printed as their own comma-chain element. A call whose result is inlined into
the sibling's own condition is not charged, and a folded operand may therefore
render more than one call (`mv -O2 copy_internal` at `wide` renders
`cached_umask(...)`, counted, alongside `fchmod(...)`, implied into the test
and not counted). Keeping the statement-root semantics is a deliberate choice:
the cap exists to bound the printed comma chain, the fold moves no p-code, and
the sequencing argument above is independent of the call count, so the looser
count cannot produce wrong C — it only admits a denser operand than angr would.
Rule B, which charges every call op, is the tighter half of the union.

Option `condfold`, default **auto**, five-valued: `noreturn` relaxes the gate
for one shape only (below), `auto` adds a second shape in optimized functions,
and `on` and `wide` include `auto`. `on` uses angr's statement
threshold (width budget 5, and Rule A additionally 1 statement-root call) and
`wide` raises the width budget to 9 for **both** rules; Rule A's call cap, Rule
B's shape allowlist and scored caps, the cross-leaf caps and every soundness or
rendering guard are identical at both levels. `wide` exists because kuna's
*printed* statement granularity is finer than angr's AIL for the same block —
argument recovery may leave operand computations as separate assignments where
angr renders one call statement, and an address-tied stack variable prints copy
shadows the AIL never materializes — so a block angr folds as one statement can
print as seven in kuna. Both levels apply to **both** engines (`blockaction.rs
(CollapseStructure::rule_block_or)` and `region_structurer.rs
(RegionStructurer::try_block_or)`, which are verbatim copies of each other);
implementing only one would no-op on functions where the other converges. Under
`off`, `noreturn` and `auto` the precompute is skipped and every disjunct is dead.

Two effects are accepted rather than fixed. The option is **not a monotone goto
reducer**: folding changes which edges the structurer can subsequently match,
so an individual function can gain a goto even where the aggregate falls
sharply. And a **later-produced advisory comment can be lost**: both rules
decline a block that already carries a comment, but the check only sees the
comments buffered in `Funcdata` at structuring time, while `comma_separate`
suppresses `emit_comment_group` for the whole operand — so an advisory emitted
by a pass that runs after structuring can still vanish (`newbury::main` emits
four `WARNING:` lines at `off` and three at `on`). Those are kuna
annotations, never a correctness signal, and the emitted C is unaffected.

**`condfold noreturn` — a chain of tests into one call that does not return.**
Source code often checks a sequence of calls and stops in one fatal call when
any of them fails, `if ((r = put(b, x)) != 0 || (r = put(b, y)) != 0)
fatal(r, "compose"); rest;`. The binary is a chain of two-way blocks, each
holding one call and its test, whose taken edges all reach one block that ends
in the call that does not return. `rule_block_or` would fold the chain, but the
function is structured inside the main loop, while each call block still holds
the call's stack bookkeeping (on x86 the push of the return address, a `STORE`
the stack analysis has not yet turned into a dead stack copy). `bb_is_complex`
counts the call, the store and the branch, so every later test is complex and
the chain prints as a ladder of nested `if`s, the continuation innermost and
the call after all of them. At the final `ActionBlockStructure` the same blocks
score as simple, but the tree already exists and is kept.

`p8_structure/kuna_fatalchain.rs (chains)` finds the shape on the basic
blocks: a block with no out-edge ending in the halt flow plants after a call,
whose call carries the no-return note (a flow cut at the next function's entry
carries another warning and does not count), entered only from two-way blocks
`C1 .. Ck` (k >= 2) where each later `Ci` is entered only from `C(i-1)` and
leaves either to the target or to `C(i+1)`. `kuna_fatalchain.rs (relax)` runs
wherever `ActionBlockStructure` builds a tree and drops `C2 .. Ck` from the
complex set both engines read, except a block the `condstmts` seed keeps
complex or one that carries a buffered comment. Once highs exist it also skips
a block printing more statements before its test than the `condstmts` cap; in
the main loop that check is left to `condstmts`' own final measurement, whose
reanalysis keeps such a block complex from the first structuring on, which is
what the old structuring also gives it. `blockaction.rs
(ActionBlockStructure::structure_held)` keeps a structuring that relaxed only
when it prints no goto; otherwise it restores the branch orientation and
structures the function again without the relaxation, because a fold in a
function that keeps gotos changes which edges the later goto passes take and
can leave it with more.

Folding the chain is not enough to give the source's form: when the rest of the
function also ends without falling through, the collapse's arm order makes the
continuation the `if` body, `if (!c1 && !c2) { rest } fatal(..);`.
`kuna_fatalchain.rs (ActionFatalChain)` runs after the tree is final (before
`retshape` and `tailform`) and, for each chain, finds the leaf printing its
target as the last statement of a list whose preceding statement is a plain
`if` testing the chain's later blocks; when that `if`'s arm does not fall
through, carries no label and is not a goto target, the condition is negated in
place and the arm and the call change places, `if (c1 || c2) fatal(..); rest`.
Neither form reaches past the call, so both run the same tests in the same
order with the same short-circuit, and the call sees the same values; no
p-code moves. This works at any depth, unlike `tailform`'s top-level no-return
rule, which then sees the rewritten list.

Measured on decbench (gcc O2 without inlining and O0, within one build,
`off` against `noreturn`): 66 and 89 more functions match the source's
control flow exactly and none is lost. `off` prints the ladder. Witnesses:
`tests/stages/kuna-fatalchain.xml` and
`decompiler/crates/kuna-cli/tests/fatalchain_round_trip.rs`, which compiles
the printed functions and runs them with each call failing in turn.

**`condfold auto` — a chain into an ordinary block, in optimized code.** The
same stale verdict ladders a chain whose tests all reach a block that returns,
`if ((r = put(b, x)) != 0 || (r = put(b, y)) != 0) { note(r); return -1; }`,
or the target of a `goto out`. Under `auto`, `kuna_fatalchain.rs (chains)`
accepts any target block that only the chain enters, in a function that
`p3_dataflow/kuna_unoptimized.rs (is_unoptimized)` does not flag; an
unoptimized function folds such a chain only where that removes a goto the
source does not have (below), because there the authors' nesting `if (p == 0
&& n == 0) { p = malloc(1); if (p == 0) .. }` is common enough to make the
fold a net loss everywhere else. Every guard of the no-return
case applies: the `condstmts` width cap, the comment check, the target entered
only from the chain, and `ActionBlockStructure::structure_held`'s goto
fallback. That fallback structures again only when a relaxed block actually
folded (otherwise the two collapses made the same choices), and once a fold
into an ordinary block has fallen back in a function of 64 or more blocks
(`kuna_fatalchain.rs (GIVE_UP_BLOCKS)`), later structurings of the same
analysis do not relax at all, so a large function re-structured many times
pays for the comparison once. Such a fold is not reoriented, since its target
can fall through.
A later print-tree pass can still leave a goto in a tree that had none when it
was structured (`taildup` does on expat's `startElementNS`), so
`kuna_fatalchain.rs (late_gotos)` reports a function whose kept structuring
folded a chain into an ordinary block and still prints a goto, and
`infra/decompile_drive.rs` analyzes it again without such folds, keeping the
copy with fewer gotos and the unfolded one on a tie. Measured against
`noreturn` within one build: 73 more functions match at O2 (102 gained, 29
lost; +51 and +22 on the two project halves), 14 more at O0 from functions the
detector misses, and no function gains a goto. The losses are sources that
nest the second test, mostly because they use its value afterwards, or keep
separate guards before one constant return; excluding plain-return targets,
chains whose every test calls, two-test chains, chains in loops, or chains
whose later test defines a value used afterwards each costs more gains than
losses on both halves. Witness: `tests/stages/kuna-chainfold.xml` (gcc -O2
folds, gcc -O0 keeps the ladder) and the second test of
`decompiler/crates/kuna-cli/tests/fatalchain_round_trip.rs`.

**`condfold auto` in unoptimized code — only to remove a goto the source did
not write.** gcc -O0 leaves every test of a chain a call, a copy and a branch,
so a chain into an ordinary block is complex at the main-loop structuring as
well, and where its target is one arm of an `if`/`else` the ladder reaches that
arm through a goto: `if (get_in(m) == 0 || get_in(m) == get_out(m)) put(..);
else put2(..);` prints `if (get_in(m)) { v1 = get_in(m); if (v1 != get_out(m))
{ put2(..); goto L; } } put(..); L:`. `blockaction.rs
(ActionBlockStructure::structure_granted)` structures an unoptimized function
as before and reads the tree. `p8_structure/kuna_o0fold.rs (gotos)` sorts the
gotos it prints into those whose target the record of the author's `goto`
statements marks (`kuna_o0gotos.rs (keeps)`, the record `gotoreduce auto`
reads) and the others, leaving out a goto to a return tail that `gotoreduce`
copies into the jump (`kuna_gotoreduce.rs (return_tail_chain)`,
`kuna_taildup.rs (return_call_tail_chain)`). When the tree prints a goto of the
second kind, none of the first, and some chain into an ordinary block has a
later test the fold would relax (`kuna_fatalchain.rs (may_grant)`, the guards
of `relax`), the function is structured again with such chains granted the
`auto` relaxation (`Funcdata::chainfold_granted`, read by
`kuna_fatalchain.rs (any_target)`). That structuring is kept when it prints
fewer gotos of the second kind and as many of the first; otherwise the first
is put back as it was taken out (`kuna_o0fold.rs (Structured)`: the tree, the
basic blocks' links to it, the branch orientation, the recorded negations, the
fold bookkeeping, the `loopcontinue` gate and the change count) instead of
being built a third time. A kept fold has paid for itself and does not ask the
drive for the late retry without folds. The old print stays reachable through
`condfold noreturn`.

The first tree decides without a second structuring wherever that is exact.
`is_complex` is read only for the right operand of a fold and for a loop head,
and a later test of a chain is entered only from the test before it, so it can
head no loop: a granted structuring that folds no relaxed test makes the same
collapses as one that relaxed nothing. One that folds a relaxed test and still
prints a goto is replaced by `structure_held`'s structuring without any
relaxation, which is the first structuring when that relaxed nothing, so
`blockaction.rs (ActionBlockStructure::structure_relaxed)` returns without
building it and the first tree is put back. And one that folds and prints no
goto has removed the author's gotos too, so a first tree with a goto the author
wrote is never tried. The second needs the first structuring to have relaxed
nothing, and the third also every block the grant relaxes to be new to the fold
bookkeeping (`kuna_o0fold.rs (Start::fresh)`), since only a new one counts as
folded; every trial measured on the corpus met both.
Measured on decbench O0 against the build without it: 58 more functions match
the source's control flow exactly (58 gained, none lost; +44 and +14 on the
two project halves), no function gains a goto and 113 print fewer; the O2
output is unchanged. The trials cost under half a percent more instructions on
gcc -O0 sshd, nearly all of it in one 648-block function analyzed nine times.
Witnesses: `tests/stages/kuna-o0fold.xml` (the fold, and the author's `goto
cleanup;` kept) and the third test of
`decompiler/crates/kuna-cli/tests/fatalchain_round_trip.rs`.

**`condfold auto` — a nested `if` with nothing else in it.** `if (a) { if (b)
S }`, where neither `if` has an `else`, the outer body is nothing but the inner
`if` and nothing prints before the inner test, is the same program as `if (a
&& b) S` and compiles to the same branches at every optimization level; the
sources write the second form about four times as often. The structurer folds
such a pair only when `is_complex` calls the second test simple, the verdict
taken in the main loop, so a test whose call or load ends up inlined into its
comparison stays an inner `if`. The chain relaxation above does not reach it:
the join after the pair is also entered from the body, so it is not a block
only the chain enters, and in about a sixth of the corpus's nests the two tests
do not leave to one block at all (one of them reaches a duplicated tail or a
return that `tailform` skips). Under `auto` (and `on`/`wide`) the print-tree
pass `p8_structure/kuna_nestand.rs (ActionNestAnd)` runs last among the tree
passes, after `boolbranch return`, and re-spells each such pair, outer pairs
first: the outer `if` takes a new `&&` condition over its own test and the
inner one, and the inner body (`block.rs (BlockGraph::kuna_join_nested_if)`).
It moves no p-code. `b` is evaluated exactly when the outer `if` entered its
body and `S` runs exactly when both hold, so the statements, their order and
the short-circuit are those of the nest, and because the pass runs after the
tree is final it changes nothing else in the function. The inner test is a
leaf, or a chain whose first leaf, that prints nothing but its comparison
(`kuna_boolret.rs (quiet_leaf)`), so the condition carries no comma
expression. A leaf beside the inner `if` that prints nothing at all (a jump
the tree already expresses, or a return `tailform` skips because the
function's final return follows; no label, no comment) is not another
statement: it leaves the tree with the inner `if`. Left alone: an inner test
that prints a statement first, a label or goto target on the inner `if` or its
test, an inner `if` that jumps (`if (b) goto L;`, `break`, `continue`: folding
them measured no difference), a body whose statements include a `do`-`while`
(the printer may print the inner test as that loop's `while`), an `if` that is
a statement of a `switch` arm (`switchmerge` may print it as a `case`), and an
`if` that `boolbranch return` prints as a return. In a function
`p3_dataflow/kuna_unoptimized.rs (is_unoptimized)` flags, a nest whose outer
test is itself a `&&`/`||` chain stays too: there the sources nest after a
compound test about as often as they extend it (folding those as well measured
10 fewer matches at O0: 6 fewer gained, 4 more lost). Measured on decbench
against the build without it: 16 more O2 functions match the source's control
flow exactly (19 gained, 3 lost; +10 and +6 on the two project halves) and 42
more at O0 (49 gained, 7 lost; +33 and +9); every changed function calls the
same functions, none gains a goto, and the losses are sources that nest the
second test. The nests print as before under `condfold noreturn`. Witness:
`tests/stages/kuna-nestand.xml` (gcc -O2 and -O0).

**`condstmts` — a cap on what a folded operand prints before its test.** The
opposite pressure: Ghidra's own non-complex budget can let a block fold whose
operand then prints a long comma chain. `bb_is_complex` scores a block with the
`calc_explicit` approximation while the function is structured inside the main
loop, before `ActionAssignHigh`; values that merging later makes explicit — a
load kept in a callee-saved register across a call, a copy into a merged
variable — are free in that score and cost one comma element each in the
emitted C. The structure is not rebuilt after `ActionMarkImplied` (the final
`ActionBlockStructure` returns at once when the tree already exists), so the
fold stands. The witness is four byte loads feeding a compare against a call's
result: it scores as one statement and prints as
`(v1 = *a2, v2 = a2[1], v3 = a2[2], v4 = a2[3], f(a0) == ...)`.

With `option condstmts N`, `p8_structure/kuna_condstmts.rs (record_hits)`
runs at that final `ActionBlockStructure`, where implied flags are final. It
walks the tree for the comma-printed positions — every leaf under the right
operand of a `BlockCondition` and under the condition of a `BlockWhileDo`
without overflow syntax — and measures each leaf with `kuna_condfold.rs
(printed_shape)`, the printer's own skip rules. A leaf printing more than `N`
statements before its terminal `CBRANCH` has its block start recorded on the
`Funcdata`. `infra/decompile_drive.rs
(decompile_func_full_with_override_dyn_prefollowed)` then analyzes that
function again from scratch with the recorded starts as a seed (kept across
`Funcdata::clear`, so an in-pipeline restart keeps it), at most twice, keeping
the last successful result. During the re-analysis
`kuna_condstmts.rs (complex_blocks)` adds every seeded block to both engines'
complex set, so `rule_block_or`/`try_block_or` decline the fold and
`rule_block_while_do` gives the loop overflow syntax. Re-analysing, rather than
restructuring in place at the final pass, is deliberate: by then
`ActionPreferComplement` and the structurers' own branch negations have already
rewritten `CBRANCH` polarity for the first tree, and a fresh collapse over those
ops re-orients unrelated `if`s and loses unrelated folds. The cost is a second
analysis of each affected function, and only those. Once highs exist (a tree
rebuilt after a late structure reset), `complex_blocks` also includes every
block that measures over the cap directly. The cap also bounds `condfold`:
`kuna_condstmts.rs (condfold_budget)` passes `min(condfold budget, N + 1)` to
`compute_condfold_sets`, since that budget counts the terminal `CBRANCH`.

The cap only removes folds, and can therefore only add statements and, where a
declined fold leaves two edges into one block, a goto. Default `3`: 0/675
datatest assertions change, and over 3,293 functions in six x86-64 binaries two
functions change (one of them gains two gotos) at no measurable cost outside
the re-analysed functions. At `2`, eight functions change and gotos rise by
four, but the affected functions are large enough that the second analysis
costs +8% (grep) and +26% (libselinux) of whole-binary time. `off` makes
`record_hits`, the seed and the budget clamp inert, so the output is
byte-identical to the uncapped form. Witness: `tests/stages/kuna-condstmts.xml`.

**`condstmts nest` — a call ahead of a nested test.** The default value `nest`
is the cap `3` plus one print-tree pass. `bb_is_complex` counts a call and the
branch as two statements, which it allows, so a test block holding one call and
its compare folds into an `&&` operand; once variables are merged the call's
result is explicit (it is read twice, or after the `if`) and prints as a comma
statement in the condition:
`if (a[i] == 3 && (r = pick(a + i), r == 1 || r == 0)) return r;`. Sources write
that shape as a nested `if` with the call as a statement of the outer body.
After the tree is final, `p8_structure/kuna_condnest.rs (ActionCondNest)` runs
right after `nestand`: for an `if` without `else`, not printed as a return and
not a statement of a `switch` arm, whose condition (or a list condition's last
member) is an `&&` chain `t1 && .. && tn`, it takes the first term `tk` (k > 1)
whose first leaf prints a call as a statement before its test — a term that is
an `||` counts by its first operand, whose statements run before the `||` — and
re-spells the `if` as `if (t1 && .. && t(k-1)) { if (tk && .. && tn) S }`
(`block.rs (BlockGraph::kuna_split_nested_if)`), outer splits first. It moves no
p-code: `tk..tn` are evaluated exactly when `t1..t(k-1)` all hold, `S` runs
exactly when all hold, and the statements of `tk`'s first leaf still run right
before its test. `nestand` joins only tests that print nothing before their
comparison, so it never undoes a split. Two shapes stay folded because sources
keep them inside the condition: a call that writes the variable the previous
test read (the error chain `r == 0 && (r = f()) == 0`, matched by the high
variable of the call's output against those the predecessor block's `CBRANCH`
reads through its implied expression), and one call whose result the test reads
(`(v = f()) != 0`, other statements beside it allowed), unless the leaf is the
first operand of an `||` whose later operands or body read the same variable
again (`r == 1 || r == 0` and `return r` in the example). A chain node carrying
a label or goto target is left alone, and the pass does nothing under
`condfold on|wide`, which asks for these folds. Folds in other positions — an
`if` with `else`, an `||` operand after the first, a loop condition — are kept:
splitting them needs a goto or a copied arm, and measured as a loss (declining
every call-carrying fold: 292 gained, 583 lost on decbench). Measured on
decbench against `condstmts 3` in the same build: 397 functions change, 43 gain
an exact control-flow match and 3 lose one (two
`(p != NULL) && (v = f(p), free(p), v)` in bash and a
`(Debug) && (dbgprintf(..), Debug)` in rsyslog), 173 improve and 160 worsen,
summed graph edit distance -298; at most +0.02% instructions. Witness:
`tests/stages/kuna-condstmts-nest.xml` (gcc -O0 and -O2).

**Goto selection (the pathological case).** When the cascade stalls with more
than one component live, `blockaction.rs (CollapseStructure::select_goto)`
marks one edge unstructured and the cascade retries. Which edge matters
enormously for output quality, and the machinery is layered:

- *Loops first, innermost first.* `blockaction.rs (LoopBody)` records every
  natural-loop body up front (identical heads merged, bodies ordered deepest
  first), because gotos must be resolved inside the innermost loop before the
  containing loop can collapse. Exit selection reads the enclosing loop by
  its index in this order. Both exit choices under `loopcondhoist` read the
  same records before the selected exit is stored.
  The candidate list survives graph mutation as
  `blockaction.rs (FloatingEdge)` records — an edge is remembered by its
  endpoints' current collapsed representatives, not by index.
- *The trace.* `blockaction.rs (TraceDAG)` traces every path from the scope's
  roots (the innermost live loop's head, with the loop's exit blocks masked;
  or the whole DAG when no loop remains), retiring branch points as their
  paths merge. When traces stall, `blockaction.rs (TraceDAG::select_bad_edge)`
  scores each blocked trace (`blockaction.rs (BadEdgeScore)`) and removes the
  least-structurable one, appending it to the **likelygoto** list. The final
  comparison (`BadEdgeScore` `compare_final`) prefers, in order: fewest
  sibling edges into the same exit; a destination with no exits of its own
  (a terminal); a greater distance between the conflicting branch points; a
  deeper branch point. The stable sort reads the exit index, branch index
  and outgoing slot once per trace. For a small group sharing an exit,
  `blockaction.rs (TraceDAG::process_exit_conflict)` walks each pair up to
  its common ancestor. When the group is large relative to the tree, it
  counts traces at each branch and finds nearest neighbors in two passes.
  The upward pass records the two closest directions at each parent so the
  downward pass can exclude the path through the child being updated.
  The tracer reuses score storage for a single walk. With eight or more
  candidates it keeps the best trace per destination in a heap. Equal scores
  prefer the earlier sorted position.
  Removing a trace can renumber siblings but preserves their order. If
  equal block indices could interleave branches or exits the tracer falls
  back to a fresh sort. Only the affected exit needs new distances and
  sibling counts. Only siblings can newly retire and only traces to that
  exit can newly advance. Opening a dead end there removes another
  candidate from the same group. Retiring a branch or adding any new
  traces discards the heap. After any progress the ordinary scan resumes.
  After the trace, the loop's own exit edges are
  appended (`blockaction.rs (LoopBody::emit_likely_edges)`).
- *Consumption.* Each `select_goto` call takes the next still-live likely
  edge and marks it (`set_goto_branch`); `blockaction.rs
  (CollapseStructure::update_loop_body)` regenerates the list only when the
  current loop is exhausted or dissolved.

**Failure mode.** If no likely edge is live, no loop remains, and the final
whole-DAG trace produced nothing, `blockaction.rs
(CollapseStructure::clip_extra_roots)` tries the last unblocking move —
marking as gotos the cross-over edges out of a region reachable only from an
*extra* root component (a second entry point); if even that finds nothing
the engine errors ("Could not finish collapsing block structure"). In the
unfinished tree a two-way branch nothing has folded would print its test
without a jump, so the last `ActionBlockStructure`, whose tree is printed,
structures the function again with every edge but a switch's own as a goto
(`kuna_foldentry.rs (mark_every_jump)`). If that fails too, "no change made" is
reported and what it left is printed, under a header warning from
`ActionFinalStructure`. The structurings before it keep the
unfinished tree, marked `BlockGraph::unfinished`: only the passes in between
read it, and `ActionReturnSplit` gives each of its jumps to a shared return a
`return` of its own. When no pass changed the function since, the last
structuring drops that tree and starts again.

**When this path still runs.** Since DIV-12 the region structurer (§8.2) is
the default S8 engine, and on the entire reducible corpus the two produce
byte-identical output (675/675 datatests verified at the flip).
`CollapseStructure` still runs in exactly three situations: `option
regionstructure off` (forcing the upstream path unconditionally); the region
structurer reports non-convergence — an irreducible/multi-entry knot it
declines or its hang-guard trips — and `ActionBlockStructure` re-seeds
`sblocks` and falls through; or the region structurer's own cyclic schemas
decline a loop with `regionlooprefine` off. The fallback guarantees the
region path is never *worse* than upstream.

**The rest of the file.** The same module carries the structuring-adjacent
actions from upstream: `blockaction.rs (ActionNodeJoin)` /
`(ConditionalJoin)` rejoin a split conditional (two blocks computing the same
branch condition merge into one decision point). Upstream puts each value the
two blocks carry differently into a temporary. The current versions of a stack
slot `option slotbarrier` guards (chapter 03) are joined in the slot instead
when another variable also takes the value on (`kuna_slotbarrier.rs (joined_slot)`):
slot and variable cannot both be the temporary, which would then be written back
to the slot, a store the machine code does not have. Both merge discovery and
exit-edge repair inspect every MULTIEQUAL in each exit block. Stack analysis
can replace an earlier stack-pointer phi with an INT_ADD in place, leaving
other live phis behind it. Rejoining two predecessor edges must still merge
their two values and remove exactly one input from each later phi, preserving
unrelated predecessors and their input order. Ordinary exit operations retain
their operands and block; a phi that has only one input after the repair becomes
a COPY. `blockaction.rs
(ActionReturnSplit)` is upstream's goto-driven epilogue splitter — it
duplicates a shared RETURN block only when structuring left a **goto** into
it (the Ghidra analog of what angr calls `ReturnDuplicatorLow`; the gotoless
cases are §8.3's business); `blockaction.rs (ActionPreferComplement)` picks
between symmetric if/else structurings by removing negations;
`blockaction.rs (ActionStructureTransform)` and `(ActionFinalStructure)` do
the print-prep — for-loop rerolling, switch-case label assignment and
sorting, the §8.3 `scopeBreak` hook, `mark_unstructured` (labelling every
goto target so the printer emits `label_N:`), and `mark_label_bump_up` (a
loop-head label is hoisted above the loop rather than into its condition).
A for-loop header's initializer and iterator are each a statement moved out
of the body or the pre-loop block into the header, so the move must not
reorder them against a printed statement. When the PHI's input is a hidden
COPY, the statement the header prints is the one feeding that COPY, not the
COPY itself; `decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::while_test_terminal)` therefore requires that statement to move,
respecting cover, up to the COPY as well. A call, or a statement whose result a
printed statement between them reads (`n = v & 1;` ahead of a loop over
`v = strtoul(...)`), keeps its place, and the header goes without it.
Upstream sorts the arms of a switch by label, and the `default:` arm sorts under
whatever label its table entry carries, so it prints first or between two cases.
An arm whose code ends in a call that does not return prints nothing that stops
it, so the arm printed after it reads as the code it falls into — `default:
die(...);` followed by `case 1: return "[*]";` shows an edge the program does not
have, and a reader takes it at its word. After the sort,
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_switchcaseorder.rs
(order_cases)` keeps the label order and every fall-through chain together and
moves the arms that would read wrong: the group holding `default:` after the
other arms (the order authors write), and an arm whose last basic block has no
successor and ends in a call rather than a return
(`kuna_switchcaseorder.rs (ends_unstopped)`) after all of those. Only the last of
several such arms can end the switch, so each of the others is printed with a
`break;` after its call (as in the `usage(0); break;` of a getopt loop). This is
a correctness fix with no option: no order it changes printed anything the
program does.

`blockaction.rs (ActionNormalizeBranches)` runs in the `jumptable` and
`normalize` pipelines, not in the C-emitting `decompile` action group.
When a two-successor conditional branch is the only user of a predicate
whose complement is canonical (for example, `x != y` becomes `x == y`),
the action complements the predicate, swaps the true and false successors,
and toggles the fallthrough polarity without changing the destination
for any input. Jump-table recovery reads the resulting predicate and edge
together to determine the selector values that reach the dispatch.

**The label invariant.** An emitted `goto label_X;` without a `label_X:` in
the same function is not C, so the set of blocks
`decompiler/crates/kuna-decomp/src/substrate/block.rs
(BlockGraph::mark_unstructured)` labels must cover every goto the printer
emits. It marks the front leaf of a `BlockGoto`'s target, a `BlockIf`'s goto
target, and each `BlockSwitch` case arm whose edge stayed unstructured.
Upstream marks a `BlockGoto`'s target only when `gotoPrints()` holds — the
target is not the block flow reaches next — because upstream's
`PrintC::emitBlockGoto` suppresses the goto under the same test. kuna's
printer (`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs
(PrintC::emit_block_goto)`) emits the trailing goto for every target it has,
so the mark here is deliberately wider than upstream's: gating it left the
printed `goto label_X;` unlabelled whenever its target happened to be the
next block in flow. The redundant goto itself is kept rather than suppressed,
because dropping a statement is a structuring decision, not a label fix.

**Final component ordering.** Structuring does not always end with a single
top-level component: an irreducible knot, a multi-entry loop, or a switch whose
arms could not be folded leaves the root `sblocks` graph holding several
siblings, and the printer emits them in list order
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs`, a plain walk of the
component list). Collapse order is not print order — the collapse appends each
new composite at the end of the parent's list, so the component that happens to
collapse last lands last no matter where its code lives in the function. The
first step of `blockaction.rs (ActionFinalStructure)` therefore re-sorts the
root's components into their final order
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::sblocks_order_blocks)` →
`decompiler/crates/kuna-decomp/src/substrate/block.rs
(BlockGraph::order_blocks)`): the component containing the function entry
first, components that end in a RETURN last, everything else by ascending
block index — the reverse-post-order number that `block.rs
(BlockGraph::add_block)` keeps at the minimum over a composite's members, so a
composite sorts by its earliest constituent block. The sort applies to the root
graph only; nested components already carry their schema's own order. It is a
printing decision, not a transform: the same statements are emitted, only the
order of the top-level pieces changes, and both engines (§8.1 and §8.2) reach it
because both hand the same root list to `ActionFinalStructure`. Without it, a
function whose structuring left more than one component can open in the middle
of its body and reach its real entry only after an unconditional `goto`, i.e.
emit the entry as unreachable dead code. Ties are broken stably, so the
several RETURN-terminated components the ordering rule treats as equal keep the
relative order the collapse produced instead of an arbitrary one.

Each collapse preserves the relative order of the surviving components in
the parent's list. `block.rs (BlockGraph::identify_internal)` removes marked
components in place and clears their marks during that scan. After the first
`if` fold in a collapse pass, the marks are clear. Further two-component
`if` folds can then close both gaps directly in list order. The new composite
keeps the order supplied by its schema and joins the end of the parent list.

**(angr) `ActionBranchFlip`** also lives here (`blockaction.rs
(ActionBranchFlip)`), scheduled on the *final* structured tree right after
the second `ActionPreferComplement` pass
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`). Pattern: a 3-component `if/else` whose guard is the
negated / equality-to-zero form — exactly the flip class the upstream
`preferComplement` leaves alone
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::branch_flip_complement)`: `split_flip_in_place_test` result `1`,
i.e. `==` / `== 0` / a constant-operand `<`/`<=`, where `preferComplement`
only takes result `0`, the flips that *remove* negation). Transform: flip the
condition in place with the proven flip machinery and swap the two arms, so
`if (x == 0) {A} else {B}` reads as the positive `if (x != 0) {B} else {A}` —
angr-SAILR condition-polarity linearity. Each flip logs a `branchflip:`
warning at the guard's CBRANCH. Failure mode: anything that is not a clean
3-component if/else with a flippable split point is left alone (result `0`
is `preferComplement`'s job; result `2` cannot be flipped). Option
`branchflip`, default flipped on by DIV-14 (which lists the datatest files
that pin the pre-flip polarity via per-test opt-outs); registered at the
`readability-rewrites` subphase in `phases.toml`. Invariant: the flip is a
*pure* arm swap, so the multiset of leaf components reachable under the
`BlockIf` is identical before and after it — a debug-build assertion in
`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::block_if_flip_negated_guard)` checks exactly that, and polices the
whole arm-rearranging family against a dropped or re-parented component. What
the swap *does* change is which arm the printer sees in the else slot; when
that arm is an `if` whose condition component carries statements, the `else if`
collapse governs the result, and its ownership rule is chapter 09's
*pending-brace ownership* (a nested frame that steals the collapse hoists the
arm's body onto the then-path).

## 8.2 The region structurer (angr)

`decompiler/crates/kuna-decomp/src/p8_structure/region_structurer.rs` is the
port of angr's Phoenix/SAILR structurer (parenthetical provenance: angr
`analyses/decompiler/structuring/{recursive_structurer,phoenix,sailr}.py`),
grown increment by increment (the archived plan is
the retired region-structurer roadmap, git history) and made the default S8 engine
by DIV-12 under `option regionstructure`.

**Input.** When `regionlooprefine` is on, `region_structurer.rs
(run_region_structurer)` first builds the chapter-07 region identifier fresh
over the real CFG, runs its loop half
(`decompiler/crates/kuna-decomp/src/p7_regions/kuna_regionid.rs
(KunaRegionIdentifier::compute_cyclic)`) the first time a loop needs refining
(`region_structurer.rs (RegionStructurer::cyclic_loops)`; the identifier reads
only the basic blocks, which structuring leaves alone, and most attempts never
get that far), and consumes its `kuna_regionid.rs
(KunaRegionIdentifier::cyclic_loops)` projection: each loop's refined body
and exit frontier keyed by block start address, which absorbs
dominated switch-case successors that a purely structural natural-loop walk
on the collapsing graph misses. Identification failure is non-fatal: the
structurer still runs on the `sblocks` topology alone. The structuring
itself operates on the same seeded `sblocks` mirror as §8.1, with the same
precomputed switch maps and complexity set `ActionBlockStructure` builds for
`CollapseStructure`, so the switch-finalization and rendering paths
downstream are unchanged.

After three lookups per mapped basic block on average, the structurer
remembers each component's front-leaf address, including an absent address,
while it uses one basic block address map. A fold creates
a new parent and leaves the children's first leaves unchanged. Each parent
gets its own entry in `region_structurer.rs (RegionStructurer::component_addr)`.

When several loop heads need refinement, the structurer can look up live
components by front-leaf address (`region_structurer.rs
(RegionStructurer::project_loop_body)`). Every component at a matching
address participates, in the same block-id order as a direct scan. The
index lasts only until the first successful refinement or the end of
that round. A single head or a body as large as the live graph still
uses a direct scan.

During that round, `region_structurer.rs (LoopMembers::fill)` reuses
membership marks for the current head and clears just the previous body.
The boundary walk visits the marked components in block-id order. It
chooses a normal exit only when multiple exits remain after handling
extra entries and latches.

For a scan with at least eight heads and eight identified loops,
`kuna_loopmasks.rs` can check the boundaries of up to 64 large loop
bodies together. One bit per loop tracks membership at each address.
Each round projects those bits onto the current components and counts
crossing edges. A loop with a unique head, no middle entries, and at
most one preheader, live latch and exit needs no edge edits. All other
heads retain their original refinement order. Refinement can reuse the
current membership bits for a large body, retaining every component
with a matching address. Members still sort by block id before the exit
choice. Debug traces still visit each head individually.

**The schema loop.** `region_structurer.rs (RegionStructurer::structure)`
first folds short-circuit conditions to a fixpoint
(`match_acyclic_short_circuit_conditions`, the mirror of `ruleBlockOr` —
run up front for exactly the reason §8.1 runs `collapse_conditions` first),
then iterates until one component remains, each round trying in order:

1. `region_structurer.rs (RegionStructurer::match_acyclic_switch_cases)` —
   a resolved jump-table head folds natively into a `BlockSwitch` carrying
   the same `CaseOrder` descriptors the Ghidra path produces; runs first so
   a nested switch resolves before its surrounding structure.
2. `match_acyclic_sequence` — the single-pred/single-succ chain collapse
   (angr `_match_acyclic_sequence`, extended like `ruleBlockCat`).
3. `region_structurer.rs (RegionStructurer::match_acyclic_ite)` — the
   structural ITE: `try_if_else` (both clauses single-in/single-out,
   reconverging) and `try_if_then_true_clause` (the true-edge if-then, which
   needs no condition negation). The mirror `try_if_then_false_clause`
   (`ruleBlockIf` `i == 0`: the false successor is the single-in/single-out
   clause falling through to the true successor) is gated by
   `option regionfalseclause` (default off): when on it runs
   `negate_condition_rec` to swap the edges and record the deferred data-flow
   flip, then folds the clause as the true arm. Without it a dense family of
   identical false-clause diamonds (for example a VM dispatcher with thousands
   of them) is declined by every ITE attempt and left to edge virtualization,
   whose repeated full-graph scans can exhaust the function budget before the
   Collapse fallback runs. The arm ships opt-in because folding it before the
   short-circuit/loop/edge-order passes re-associates some pinned nested
   `&&`/loop/guard-return shapes; with the option off the schema is byte-identical
   to the base one.
4. `match_pending_inf_loop` — completes a switch-bodied loop fold queued by
   the cyclic pass below. A retry borrows the saved address set and can stop
   at a live switch. Pending heads remain in address order and members are
   still collected in component order, with the head first. They are printed one
   after the other, so the fold waits until each live edge leads to the next
   member, or from the last one to the head: a test not folded yet would print
   without its jump.
5. `region_structurer.rs (RegionStructurer::match_cyclic_schemas)` — loops,
   innermost first: `try_fold_loop` folds a loop whose body has already
   collapsed to a single block with at most one structural exit into a
   `BlockWhileDo`/`BlockDoWhile`/`BlockInfLoop`; under `regionlooprefine`,
   `try_fold_switch_loop` handles the `while (getopt(...)) switch (c) {…}`
   shape (case→head continues kept structural so the switch folds with the
   head as its exit), and `refine_loop_edges` handles everything else (see
   below). A switch case must flow directly to the head. An incoming switch
   back-edge already puts its source in the natural body. An ordinary switch
   predecessor still needs the full body check.
6. `rule_block_goto` — wrap edges already marked unstructured, exactly as
   §8.1's rule 1.
7. The switch schema once more, splitting: a switch held back only because a
   continue case and its exit lead to different blocks has those continue
   cases made gotos (the one-successor rule at the end of this section).
8. `region_structurer.rs (RegionStructurer::virtualize_one_edge)` — the last
   resort: mark one structured edge as a goto (below). Because this always
   removes an edge, the loop converges; the only "stuck" exit is a component
   set with no virtualizable edge at all.

A hang-guard caps the rounds at `2*n^2 + 64` (`region_structurer.rs
(round_cap)`) so a mis-port fails cleanly instead of spinning; the cap, a
stuck knot, a schema error, or a finished tree that holds a statement where a
condition belongs (`kuna_switchcond.rs (misplaced_condition)`, below) all make
`structure()` report non-convergence, upon which `ActionBlockStructure`
re-seeds and falls back to `CollapseStructure` (§8.1).

The condition-folding and schema loops also check the current function's time
and memory budget before each round. Exhaustion stops the attempt, and
`ActionBlockStructure` returns without re-seeding or invoking the fallback
structurer. The drive then reports the usual per-function budget error instead
of printing the unfinished graph; later functions in a batch still run. With no
budget, these checks do not change the folding order or output.

A doomed attempt is also cut short. Every schema except the switch-loop
absorb merges components along edges, and no step adds an edge, so a live
component left with no in- or out-edges (typically after `rule_block_goto`
removes the last edge into a block whose own exits are already gone) can
never join the rest. Each round therefore first asks `region_structurer.rs
(RegionStructurer::has_stranded_component)` whether such a component exists
while others remain, and reports non-convergence at once if so. The one
exemption is a component the address-keyed absorb could still collect: its
address lies in a pending switch-loop body, or another live component shares
it (a later body set could then name it). A declined attempt is discarded
whole, so stopping early changes no output; it only skips rounds. That matters
on a large goto-heavy function, which declines once per `structure_reset` the
CFG passes take: Bash's `declare_internal` declines 18 times in one `kuna
decompile`, and each attempt strands a component within its first ~100 of
~800 rounds.

Most declines are foreseeable from the shape alone. Without a switch, every
fold takes one entry component plus members reached only from inside it,
gives the result its members' out-edges (a sequence those of its last
member), and adds no edge; only a switch absorbs cases that have no
successor, and only the switch-loop absorb merges by address. So once no live
component ends in a switch and no absorb is pending, two components without
out-edges (two `return`s that no switch gathers) or two without in-edges stay
apart for good: `region_structurer.rs (components_stay_apart)`. Each round
asks `region_structurer.rs (RegionStructurer::cannot_converge)` beside the
stranded test, and `run_region_structurer` asks before any setup and declines
at once; there it still runs the attempt when the function has recorded jump
statements, because the short-circuit pre-pass counts the folds the
`loopcontinue auto` gate refuses and `ActionBlockStructure` reads that count.
On the decbench O2 `bash`, 3,897 of 6,930 attempts decline before any setup.

**Edge virtualization and its ordering.** When forced to emit a goto, the
choice of edge is the whole quality game. Candidates are every structured,
non-self out-edge of a live component (edges inside a mid-fold switch-loop
body are protected and only offered when nothing else remains, so the
switch-loop schema is not shattered by its own fallback). The default
ordering (`region_structurer.rs
(RegionStructurer::order_virtualizable_edges)`) applies SAILR's H1 — fewest
siblings into the destination — then H3 — prefer an edge to a simple return
block — then a deterministic address-keyed base order. Ties keep component
and out-edge order. With no live switches, loop heads or pending loop folds,
the flat ordering can queue a leading run of false edges of two-way branches.
Each mark keeps the degrees and addresses unchanged and can only disqualify
sequence and conditional folds. The goto wrapper waits for a true edge.
Each queued mark still costs one round and checks the deadline. The first
different edge goes through the full schema search again.

**(angr) `option
regionedgeorder`** upgrades this to the full SAILR machinery
(`region_structurer.rs (RegionStructurer::order_virtualizable_edges_sailr)`,
the port of `phoenix._last_resort_refinement` +
`sailr._order_virtualizable_edges`): build a snapshot graph over the live
components, compute forward immediate dominators, and bucket the candidates —
*crossing* edges (neither endpoint dominates the other) are virtualized
before *secondary* edges (destination dominates source); a forward tree edge
is never chosen. Each call builds the snapshot afresh as a dense graph
(`p8_structure/kuna_compgraph.rs`): node `i` is the `i`-th live component,
parallel edges count once and self-loops count (as in a `networkx.DiGraph`),
and a synthetic head points at every component without predecessors. One
deterministic depth-first walk from the head (successors in address-then-index
order, the largest explored first) gives both the post-order the
immediate-dominator computation runs over and the `node_seq` tiebreak below.
Dominance queries read pre-order intervals of the dominator tree, two array
reads each, and a component the head cannot reach dominates only itself. A
dominator tree is unique, so the arrays answer exactly what a map-keyed graph
library would; they only drop its per-node map and allocation work, which
had made the ordering about a tenth of a small binary's run.
Within the winning bucket (`sailr_order_within_bucket`): H1;
then H2 — remove each candidate, recompute post-dominators, and keep the
edges whose removal yields the *most* post-dominators (most-linear result) —
bounded by `region_structurer.rs (POSTDOM_MAX_EDGES)` = 10 candidate edges
and `(POSTDOM_MAX_GRAPH_SIZE)` = 50 nodes, exactly angr's caps, because
post-dominator recomputation per edge is super-linear; then H3; then the
post-order `node_seq` tiebreak. `regionedgeorder` only changes *which* edge
is cut when the structurer is already forced to virtualize, but that happens
in reducible code too, and an edge cut into the function's exit prints as a
guard `return` rather than a goto. So the ordering also decides which tail
prints wrapped and which becomes a guard return, in functions that print no
goto either way: with it on, `if (a) x = 2; else if (!x) x = 1;` prints its
inner test as `if (x) return; x = 1;`. It is off in every mode. The
`aggressive` preset turned it on until the decbench corpus showed the default
ordering matching the source's control flow in 9 more O2 and 82 more O0
functions, and in none fewer; `option regionedgeorder on` still selects it.

**Loop refinement (angr, `option regionlooprefine`, flipped on by DIV-14).**
The base cyclic schemas fold only the clean shape: single entry, one
structural exit, one back-edge. Real loops have secondary exits (error
paths), secondary latches, and mid-body entries. `region_structurer.rs
(RegionStructurer::refine_loop_edges)` — the kuna analog of angr's
`_refine_loop_successors_to_guarded_successors` / `force_loop_single_exit` —
virtualizes exactly the abnormal edges so the loop *becomes* the clean shape,
in a strict order, one class per round so the acyclic schemas can re-collapse
in between: mid-body entry edges first (make the loop single-entry); then all
but one latch (keep the deepest as the structural back-edge — the rest become
`continue`); then all but one exit (keep the edge to the *normal* exit — the
region identifier's frontier target with the lowest address, or the
most-targeted exit without RI data — the rest become `break`). The
virtualized exit gotos are lowered to `break;` by §8.3's `scopeBreak` and the
latch gotos to `continue;` by loop construction, so the refined loop renders
as a structured `while`/`do-while`/`for` with break/continue instead of
falling back to `CollapseStructure`'s goto spray. Multi-entry heads are
handled only when the region identifier confirms a real loop (the extra
entries are virtualized); a structural false positive — a high-in-degree
merge the natural-loop walk mistook for a head — is bailed on
(`LoopRefineOutcome::Irreducible`) and left to the acyclic schemas. Because
refinement only touches loops the base schemas already declined, reducible
code is byte-identical with the flag off or on.

For each live entry at the head or in the middle, the incoming edge's
reverse index names the exact outgoing edge to mark. This avoids scanning
all the cases of an incoming switch once per destination. Each parallel
edge has its own index. All edges from the retained preheader stay structural,
and the debug trace keeps its original count of pairwise matches.

**Invariant.** The region structurer is byte-identical to `CollapseStructure`
across the full datatest corpus (DIV-12's verification) and structurally
cannot do worse: any function it cannot finish is re-structured by the
upstream engine from a clean re-seed.

Its result depends only on the basic-block graph, the loop-condition rule and
the `o0jumps` gate, so `blockaction.rs (ActionBlockStructure)` remembers,
within one application, that it failed under the current gate: the second
structuring of `structure_held` and the `o0jumps` structuring with the record
back on run on the same graph (restored with `restore_orientation`) and go
straight to `CollapseStructure`. On the decbench `bash` the region structurer
fails on four structurings in five, and each such failure costs several times
the collapse that follows it.

## 8.3 The goto-quality pass family (angr)

Everything in this section is an option-gated, SAILR-derived pass that runs
around the structuring engines to remove residual gotos or recover the
source's return/branch shape. They come in two placement groups, visible in
the schedule (`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`):

- **CFG splitters** in fullloop's `returnsplit` group (`returndup`,
  `earlyreturn`, `switchreturn`): they duplicate real p-code via
  `decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
  (Funcdata::node_split)` — the same machinery `ActionReturnSplit` drives —
  *before* final structuring, so the split returns flow through merge/naming
  and are structured normally on the next iteration.
- **Print-tree rewrites** after `ActionFinalStructure` (`gotoreduce`'s
  two passes, `ifelseflatten`, `crossjumprevert`, `dedupitetail`, `tailform`,
  `iteregion`, `iteboolean`, in that registration order): they edit only the structured
  `sblocks` tree (fresh `BlockCopy` leaves referencing the *same* underlying
  basic blocks, or `list`/`parent` splices, or a print mark) — no p-code is
  cloned, SSA/def-use is untouched, and the printer re-emits the same ops in
  the new layout.

A CFG split must leave every path performing the same writes, the same number
of times. The p-code half of `node_split`,
`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs (CloneBlockOps)`,
copies two kinds of op that write nothing but name a global as their output.
Upstream's clone let copy propagation turn both into stores (kuna #1355):

- *The return guard.* A RETURN block carries one `Heritage::guardReturns`
  `glob = glob` COPY per persistent global (§3.1). It is flagged `return_copy`,
  and that flag is what keeps `RulePropagateCopy` off it. Upstream's
  `buildOpClone` mask (`funcdata_block.cc:982`) drops the flag, so the clone's
  guard took the value the function last stored and printed a second
  `glob = <value>;` on the cloned path, after the real store had already run.
  `CloneBlockOps::build_op_clone` keeps the flag.
- *The phi.* A return block reached on paths that leave a global with different
  values starts with a MULTIEQUAL for it. Upstream's `patchInputs` turns the
  clone's copy of that phi, and the original once one edge is left, into
  `glob = COPY glob` from the incoming value. Propagation then turns that into a
  second store of what the predecessor stored. When the predecessor's own store
  had no other reader, the store was dropped and the copy printed it at the
  return instead, which reorders the function's stores.
  `CloneBlockOps::settle_one_input_phi` settles every phi the split leaves with
  one input. A phi from a global to the same global writes nothing: its readers
  take the incoming Varnode and the COPY is destroyed, in the clone and in the
  original block alike. A copy left in the original is no safer than one in the
  clone: the next split of that block clones it as a plain COPY, and
  `ActionVarnodeProps` replaces a known-zero COPY output with the constant 0, so
  the guard that read it printed `glob = 0;` a second time (bash `sh_getopt`,
  scp `getopt_internal`). A guard that reads a one-input phi through a temporary
  (`ConditionalExecution` builds those) takes the incoming Varnode when that is
  its own global.

What the split cannot recover is where a store sat once copy propagation folded
its value into the phi (`RulePropagateCopy` lets a non-constant value into a
MULTIEQUAL, and the store then dies). The clone's copy of that phi is the store,
at the start of the clone, after every store the predecessor kept; several such
stores print in the order the phis are cloned. That order is set by
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_clonephiorder.rs (order_global_phis)`,
always on: the phis on globals are cloned after the others and in address
order, which is how kuna printed most of these stores before the clone kept its
guards' flag. Block order would be the reverse of heritage's placement
(heritage inserts each phi at the block start in ascending address order, so
one pass's phis end up in descending address order). Only the clone is reordered: the original block keeps its op order,
which merging also reads (reordering its phis too printed bash
`get_urandom32`'s seed store inside the loop it leaves). Neither order comes
from the binary. Over 140 corpus binaries the two
orders differ in 119 store runs; of the 34 the disassembly decides, on matches
the binary in 21 and off in 9.

A `store; cmp; cmov; ret` function (clang and gcc, -O1 and -O2) hit the first
through `returndup`, `earlyreturn` and `switchreturn` alike, because SLEIGH lifts
the CMOV as a branch around one move, which leaves the RET with two in-edges. A
`-O0` function whose paths all jump to one `leave; ret` hit the second.
`ActionReturnSplit` clones through the same helper. Keeping the flag and
settling the phis is a strict fix with no option.

Two more run inside §8.1's machinery: `branchflip` (described there) and
`loopbreak_recovery` (inside `ActionFinalStructure`, below). All of them
share the safety stance: exact structural preconditions, hard caps, and
decline-on-any-doubt — there is no post-hoc validation to catch a bad edit
(§8.4).

### gotoreduce — return-tail duplication (angr `ReturnDuplicator`, `ReturnDuplicatorLow`)

`CollapseStructure` has no schema that duplicates a shared multi-predecessor
return tail, so one in-edge always renders as a goto. `gotoreduce` removes
that goto by inlining a print-tree copy of the tail into its source, clearing
the target's label when this was its last unstructured in-edge, so the goto
becomes a structured early return. The option's value says which return tails
qualify, and each tier is its own pass:

- `return` runs
  `decompiler/crates/kuna-decomp/src/p8_structure/kuna_gotoreduce.rs
  (ActionGotoReduce)` alone. *Pattern:* a `BlockIf` rendering as
  `if (cond) goto T` where `T` is a single-successor basic-block chain ending
  in `return`. *Transform:* the tail is inlined into the `if` arm
  (`kuna_inline_return_tail`). *Bounds/failure:* the chain is capped at
  `kuna_gotoreduce.rs (MAX_TAIL_BLOCKS)` = 3 blocks and `(MAX_TAIL_OPS)` = 8
  ops, and **any** `CALL`/`CALLIND`/`CALLOTHER`/`STORE` in the tail declines
  the match.
- `on` runs that pass and then
  `decompiler/crates/kuna-decomp/src/p8_structure/kuna_taildup.rs
  (ActionTailDup)` for the return tail that *contains a call* — the
  `free(p); return;` epilogue, which the call-free pass rejects and
  `crossjumprevert` (non-return tails only) declines. Two source shapes are
  matched: the bare `BlockIf` if-goto, and the `BlockGoto` leaf `{ stmts; goto
  T }` (the goto at the end of a multi-statement arm), each with the matching
  surgery. Because the tail ends in `return`, the duplicated call is reached on
  exactly one structured path, so no convergence proof is needed and the call
  runs as often as before. *Bounds/failure:* ≤ 3 blocks, ≤ 12 printed ops, at
  most `kuna_taildup.rs (MAX_TAIL_CALLS)` = 2 calls (angr
  `ReturnDuplicatorBase.max_calls_in_regions = 2` — a budget in calls rather
  than a veto), `STORE` always declines. The op count includes the casts
  chapter 09's `ActionSetCasts` inserted, since that pass runs first, so a cast
  policy that prints fewer casts (`castarith`) can bring a tail within the
  bound. Each duplication is logged (`taildup:`).
- `off` runs neither and keeps the upstream goto/label rendering.
- `auto`, the default, is `on`, except that in a function the
  unoptimized-code detector flags (§ `returndup auto`) both passes leave
  alone every goto whose target the author's own `goto` statements jump to.

`return` is the setting for the C `goto out;` idiom, where many early-exit
checks share one cleanup epilogue: `on` gives every check its own copy of the
cleanup call, which the source does not have, while `return` keeps the
epilogue behind its label and still turns the call-free return tails into
early returns. Both tiers were flipped on by DIV-14 (changing zero datatests).

### gotoreduce auto — the gotos an unoptimized function was written with

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_o0gotos.rs`. An
optimizing compiler threads and merges jumps until a goto in kuna's output
rarely corresponds to one in the source, and duplicating the return tail is
right there. An unoptimizing compiler invents no jumps, so a goto to a label
it can still see is usually the author's `goto out;`, and copying the cleanup
tail into every `if` gives a graph the source does not have. gcc -O0
compiles a `goto L;` that is the whole arm of an `if` into a `nop` the test
jumps to (kept so a debugger can stop on the statement's line), followed by a
jump to `L` or falling into it, and lays these statement blocks out right
before `L`. A bare `break;`, `continue;` and void `return;` compile the same
way, so at the first heritage pass `record` takes such a jump for a `goto`
only when nothing else explains it:

- it does not come from inside the loop its target follows. The loop is the
  one whose bottom test or back jump is laid out right before the target and
  its statement blocks; its range runs from that branch's destination to the
  branch. When the loop's last statement is `if (c) { S; break; }`, gcc folds
  the back jump into that test and lays `S` out after it, so a block entered
  only by the fall-through of a backward test extends the range to the target,
  unless the test is a `for` or `while` test (reached by the loop's entry jump
  from before the loop), after which the code is after the loop;
- it does not come from inside a jump-table `switch` whose cases end at the
  target (a case starts right after a plain jump to it, or a bare `case K:
  break;` block only jumps to it); the range runs from the dispatch to the
  target;
- the target is not a loop's head or test (a backward branch enters it, or the
  first branch it runs into goes backward).

Each such edge gets edge-label bit 31 (`GOTO_BIT`; `loopcontinue auto` uses bits
10..15 and `returndup auto` bits 16..30); a removed block's in-edges keep their
labels when they are re-pointed at its successor. `keeps` then answers, for the
first basic block of a goto's target, whether any in-edge carries the bit, and
`ActionGotoReduce` and `ActionTailDup` skip that goto. A `{ S; goto L; }`
compiles to a plain jump, exactly like the end of an `if` arm (the two
graphs are the same), and clang -O0 writes no `nop` at all, so a target reached
only by plain jumps is duplicated as under `on`. Counting plain jumps as
evidence (three or more into one target) recovered seven more matches on the
decbench O0 corpus but printed gotos in four more functions whose source has
none (else-if arm ends and switch breaks), and was left out. The
recogniser does not know a `switch` lowered to a compare tree, so a bare
`case K: break;` reached from such a dispatch counts as a `goto` (bash
`man2html` `change_to_font`). On the decbench gcc -O0 corpus `auto` makes 45
more functions match the source's control flow than `on` (45 gained, none
lost; no -O2 function changes); five functions whose source text has no `goto`
gain one, three of them through rsyslog's `CHKiRet` macro, which is a `goto`.

### Releasing a label the duplication passes converted away

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_gotolabel.rs`. The three
passes that turn a `goto` into a duplicated tail (`gotoreduce`'s two passes and
`crossjumprevert`) each end by clearing `f_unstructured_targ` on the target
they converted, so a label whose last goto is gone does not linger. That is a
*release*, and it is only correct when no other carrier still jumps there, so
the surviving-carrier census is shared and covers all four carriers a goto can
ride: a `BlockGoto`, a `BlockIf` goto, a `BlockSwitch` case arm whose edge
stayed unstructured, and a `BlockMultiGoto`'s virtual edges. A census that saw
only the first two released the label of a block a switch arm still jumped to,
and the arm printed `goto label_X;` into a function with no `label_X:`
(`coreutils/sort` O2 `main`: `default: goto label_661d;`). The comparison is
on **front leaves**, not on the blocks the carriers name, because the label
lives on the target's front leaf and two carriers can reach one leaf through
different enclosing nodes — a `BlockList` and the `BlockCopy` it opens with.
The census is only ever read to *decline* a release, so it can keep a label
the printer would otherwise drop but can never remove one.

A released target can still sit in the tree where nothing reaches it. Each
goto now carries its own copy of the tail, and the original stays where
structuring placed it. If that place is a `BlockList`, or the root graph of a
function structuring left partly unstructured, and the component before it
cannot fall through (it ends in a `return`, a no-return call or a goto), the
tail printed as dead statements after a `return`. gcc -O2 e2fsck
`e2fsck_readahead` ended `ext2fs_free_block_bitmap(v24); return v34;` and then
printed `v34 = v19; ext2fs_free_block_bitmap(v24); return v34;` again. After
the release, `kuna_gotolabel.rs (drop_unreached_targets)` climbs from each
released target to the outermost component it starts. When that component
follows one that cannot fall through, it and the components after it are
detached from the tree up to the first one a label still enters. All three
passes call it (`tests/stages/kuna-deadtail.xml`).

### retsplitglobal — a bound on cloning a global-writing epilogue

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_retsplitglobal.rs`, read by
`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::return_split_is_splittable)` — the predicate BOTH return splitters
consult, upstream `ActionReturnSplit` and kuna's `ActionReturnDup`
(`returndup`), which is why `option returndup off` does not change the shapes
this option governs. *Pattern:* upstream's `isSplittable` (`blockaction.cc:2242`)
asks whether a multi-predecessor RETURN block is a *bare* epilogue, cheap enough
to give every predecessor its own private copy. It admits only MULTIEQUAL, COPY
and RETURN and, for COPY, checks only that no INPUT is free; it never looks at
the COPY's OUTPUT. Upstream that is harmless, because the epilogue COPYs it was
written for move registers, which die at the return. A COPY into a *persistent*
Varnode is a store to a global the program can observe, and it is what P9 prints
as `dat_<addr> = ...`. *Transform:* count the block's observable global stores
and decline the split past `kuna_retsplitglobal.rs
(MAX_CLONED_GLOBAL_STORES)` = 8, so the epilogue stays shared. *A bound, not a
veto, is the design*, and it matches this phase's other duplication passes
(`crossjumprevert` and `dedupitetail` cap a duplicated leaf run at 8 printed
ops, `gotoreduce on` a return tail with a call at 12): a two-store epilogue is cheap to clone and reads better
cloned, because the merged form needs a phi per global and can print a global's
own value back into it on a path where the binary stores nothing; a 72-store
epilogue across three predecessors is 216 statements. *Bounds/failure:* only
COPY is counted (a MULTIEQUAL writing a persistent Varnode is a phi, not a
write — `node_split` rewires phis rather than duplicating an effect — and RETURN
writes nothing); `Heritage::guardReturns`' synthetic `glob = glob` self-copies
are excluded two ways, either sufficient, by the `return_copy` flag and by input
and output naming the same storage, because those are liveness markers present
before every RETURN in every function that has a global and counting them would
price a bare epilogue by how many globals the whole *program* has. Declining is
one-directional: it can only make a split not happen, so it cannot create a
duplication or change what the surviving merged block does. Settable
`retsplitglobal`, shipped default **on**.

### retsplitlimit — a bound on what one return split may clone

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_retsplitlimit.rs
(split_is_declined)`, read by `decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::return_split_apply)` once a return block's split edges are known.
*Pattern:* `node_split` clones the whole return block once per split edge, and
a return block carries, besides its epilogue, one `Heritage::guardReturns`
`glob = glob` COPY per global the function reads — the liveness markers
`retsplitglobal` deliberately does not count. A huge function that reads
thousands of globals and reaches one return from hundreds of gotos clones
millions of ops, which every later pass and the variable merge walk: serde-hkx's
194 KB deserializer (GH-1034) has two return blocks of 4,524 ops reached by 674
and 658 gotos, 6.0 million cloned ops (8.75 million ops in the function right
after the split, 7.19 million of them guard COPYs). *Transform:* when the
block's op count times its split edges exceeds the limit (`retsplitlimit <n>`,
default 2^20 = 1,048,576 cloned ops), none of that block's edges are split and
its gotos stay; `off` restores the unlimited split. *Bounds:* the test is per
block and in cloned ops, so a block under the limit splits exactly as upstream
and the C changes only in a function that would have cloned more, where those
paths print a `goto` to the shared return instead of their own `return`. Like
`retsplitglobal` it can only decline a split. The kuna const-return peelers that
also call `node_split` (`returndup`, `earlyreturn`, `switchreturn`) do not
consult the limit; their own in-edge caps bound them. Settable `retsplitlimit`,
shipped default **1048576**: the costliest return split in ordinary code is a
few thousand cloned ops, so the default declines only in functions like
serde-hkx's two largest (the one above, and a 174 KB one whose 3,665-op return
block is reached by 673 gotos).

### crossjumprevert — un-doing compiler cross-jumping (angr `CrossJumpReverter`)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_crossjumpreverter.rs
(ActionCrossJumpReverter)`. *Pattern:* compilers condense identical tail code
reached from several places into one block (Irreducible Statement
Condensing), leaving all but one predecessor to arrive by `goto` — a
`BlockGoto` leaf whose target is a small *non-return* block that falls
through to a unique successor `S`. *Transform:* duplicate the one tail block
inline and drop the goto — but only under the **convergence precondition**
(`kuna_crossjumpreverter.rs (converges_on)`): the structured fall-through
after the goto's parent (`decompiler/crates/kuna-decomp/src/substrate/block.rs
(BlockGraph::next_flow_after)`) must be exactly `S`, because unlike a return
tail this path stays open — duplicating it is only semantics-preserving if
both routes provably rejoin at `S`. *Bounds/failure:* exactly one tail block
(angr duplicates the single `goto_target` node), ≤ 8 printed ops, ≤ 1 call
(`MAX_TAIL_CALLS`, angr `max_call_dup`), no `STORE`; declines a tail ending
in `return` (that is `gotoreduce`'s case) and anything whose
convergence cannot be proven. Flipped on by DIV-14.

### ifelseflatten — guard-clause flattening (angr `IfElseFlattener`)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_ifelseflatten.rs
(ActionIfElseFlatten)`. *Pattern:* a full 3-component `BlockIf` whose true
clause is statement-terminating but which still carries an explicit `else` —
the residue the structurer or fallback could not invert away. *Transform:*
unlink the else clause and splice it into the parent list as the `if`'s
immediate follower: `if (c) { ...; return X; } else { body }` becomes
`if (c) { ...; return X; } body` — the guard-clause de-indent. *The
termination test is deliberately strict* (`kuna_ifelseflatten.rs
(clause_terminates)`, angr's `is_statement_terminating`): only a `return` or
a no-return call terminates; a trailing `goto`/`break`/`continue` does
**not** (its target may rejoin the after-if flow, so dropping the else would
be unsound), and a nested conditional that might fall through on one arm is
conservatively non-terminating. *Failure:* declines when the else clause
itself terminates (angr's exact dual test), when the if carries its own
goto, or when the parent cannot host the moved sibling. Flipped on by
DIV-14.

### dedupitetail — merging over-duplicated arms (angr ITE region dedup)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_dedupitetail.rs
(ActionDedupIteTail)`. The **inverse** of the duplication passes: here the
collapse-based structurer *cloned* a shared continuation into both arms of an
`if/else` (the compiler emitted two physical copies and structuring kept
both), and the win is merging them back. *Pattern:* a 3-component `BlockIf`
whose arms begin (prefix) or end (suffix) with runs of *leaf* blocks that
emit **identical C** — same printed-op sequence, constants matched by value,
named storage by location and variable, call targets by resolved callee. *Transform:*
hoist the shared run out of the `if` — a prefix before it (unconditionally
sound: both arms executed it first regardless of the condition), a suffix
after it, the latter only when each arm's divergent middle provably falls
through to that suffix (`kuna_dedupitetail.rs (plan_suffix_merge)`).
*Bounds/failure:* only flat leaves (never a nested if/loop, whose hoisting
would change control flow), ≤ `kuna_dedupitetail.rs (MAX_HOISTED_LEAVES)` = 8
leaves and ≤ `(MAX_LEAF_OPS)` = 64 ops per equivalence check, exact-or-decline
on any mismatch, and a leaf carrying a label/goto is never hoisted. Flipped
on by DIV-14.

Storage alone does not decide, because `v5 >> 4` and `v6 >> 4` may both read `eax`
(`kuna_dedupitetail.rs (input_equiv)`). An operand that the leaf computed matches the one
its counterpart computed. Any other operand has to be the same C variable, also in the
`unique` space, or the same expression if it prints as one. The variable a leaf assigns has
to be the same in both arms unless only that leaf reads it (`(output_equiv)`): a prefix moved
in front of the `if` keeps the first arm's name, and the rest of the other arm would read its
own. `kuna-cli/tests/tail_variables_cli.rs` pins it.

The hoist frees tree nodes: each dropped else-arm copy, and any arm list that
is left with one component and unwrapped to it. A goto, switch case or
multi-goto edge elsewhere in the tree can still name one of those nodes. A
goto from one arm into the start of the other names that whole arm. Before a
node is freed, every branch that names it is pointed at the node that took its
place (`decompiler/crates/kuna-decomp/src/substrate/block.rs
(kuna_free_replaced)`). An unwrapped arm hands over to its sole component,
which starts at the same leaf, so the goto keeps its label and lands on the
same statement. A dropped copy hands over to the copy that was kept. Before
this, the goto kept the freed node's id and printing its label panicked.

**Loop latches (`dedupitetail latch`, and the default `thread`).** An optimizing compiler
copies a loop's latch, the step and the test that jumps back, into each path
through the body that reaches it (tail duplication, jump threading through the
latch, rotation of a loop whose body ends in an `if`). The loop header then has
two back edges whose source blocks end in the same operations, and the
structurer prints two loops, one directly inside the other, where the source
has one loop with an `if` in it. `decompiler/crates/kuna-decomp/src/p8_structure/kuna_latchjoin.rs
(ActionLatchJoin)` joins such copies on the p-code graph, before structuring, so
every later pass sees one latch; it runs in the main loop right after the
upstream `ActionNodeJoin`, while the exit the copies share has not yet been
split by `ActionReturnSplit`.

*Pattern:* a header with exactly two back edges, whose source blocks `A` and `B`
both end in a conditional branch to the same two targets, one of them the header,
neither of them `A` or `B` (a self-loop latch is a separate inner loop, as in a
busy-wait). With a third back edge the joined loop would still have two
latches, and the structurer prints the third as a goto where it printed an inner
loop before, so such a header is left alone. *Identity rule:* the ops of `A` and `B` are paired from the branch
backwards, and the longest run that is operation-for-operation identical is
kept: same opcode, same arity, equal constants, the same output size, and the
same output storage whenever the storage is address-tied, persistent or not yet
in SSA form. A test with the opposite sense and its targets swapped is the same
test (`==`/`!=`, `<`/`<=` with operands swapped, signed and unsigned). Each
input of a paired op is the same value in both copies, the outputs of
corresponding ops of the run, or values from before the run, which then meet in
a new MULTIEQUAL; a value of address-tied or persistent storage, or a constant
against a non-constant, does not merge. Two loads from different addresses stay
in their copies (the run starts after them): a merged address would hide which
memory is read, and a variadic function's read of its own register save area
would no longer be seen as one. Up to two ops that only one copy has are
stepped over when they have no effect but their output (no memory access, no
call, an output in plain register or temporary storage) and read nothing the
run computes before them; they stay in their copy, ahead of the run. A copy that
reads a value of the run that the other copy does not cuts the run to start
after it. The run must hold the op that computes the branch condition. *Refused:*
calls, user ops, INDIRECTs, MULTIEQUALs, stores, any value of the run used
anywhere but the run and the target MULTIEQUALs on the copy's own edge,
irreducible edges, unconditional latches, and unoptimized functions
(`p3_dataflow/kuna_unoptimized.rs`), which do not duplicate latches.

*Transform:* `Funcdata::node_join_create_block` gives `A` and `B` one new
successor `J` that takes their out edges (the control-flow half
`ConditionalJoin` uses). `J` receives the MULTIEQUALs for the values that differ
and then `A`'s run, in order; `B`'s run is deleted. In each target, the
MULTIEQUAL inputs from `A` and `B` become one input from `J`: the run's output,
the shared value, or the new MULTIEQUAL; a target MULTIEQUAL left with one input
becomes a COPY. Every path still runs the same operations in the same order, so
the join is exact; `count_dns_rr` prints `while (p) { if (...) n++; p =
p->next; }` instead of a `while` loop inside a `do` loop.

*Goto guard:* joining can move where the structurer needs a goto, typically a
goto between two places in the joined loop where the nested loops used a `break`.
A function of at most `kuna_latchjoin.rs (MAX_RECHECK_OPS)` = 1000 ops whose
finished structure prints a goto from one place to another inside a loop that
holds a joined latch (`kuna_latchjoin.rs (gotos_near_joins)`; any goto at all
when that loop is not found) is decompiled again from the start with the join
withdrawn
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs`, after the
`stackstoreguard` and `condstmts` re-attempts, which the second decompile runs
again on its own); the joined result is kept unless the other is structured and
prints strictly fewer gotos (`kuna_latchjoin.rs (fewer_gotos)`, counted by the
print-time census in `p2_lift/kuna_loweredswitchkeep.rs (printed_gotos)`). The
second decompile costs as much as the first; on the decbench O2 corpus the
unjoined result printed fewer gotos in 32 of 479 such functions, all under 500
ops, so larger functions keep the joined result unchecked.

**Threaded latch tests (`dedupitetail thread`, the default).** Jump threading
leaves a loop with one latch that tests and one that does not: in
`while (n) { p = scan(p); if (p == lim) { if (!refill()) break; } else { n--; p++; } }`
the refill path leaves `n` alone, so gcc sends it straight back to the body and
copies the `n != 0` test only onto the counting path; in
`do { if (*s == '&') k++; } while (*s++);` the counting path knows `*s != 0`.
The header then has two back edges that the join above cannot pair, and the
structurer prints a loop inside a loop. When `ActionLatchJoin` finds no pair,
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_latchthread.rs
(thread_plan)` puts the test back. *Pattern:* a header with exactly two
reducible latches, `A` ending in a conditional branch to the header and an exit
`X` that is neither latch, and `B` with one edge to the header and at most two
out edges, not ending in an indirect branch or a return. The ops of `A` that
compute only its branch condition (every reader is the branch or another such
op, at most 8, pure arithmetic: no load, call, store, user op or MULTIEQUAL) are
the test; their other inputs are its leaves. A leaf `A` passes to a header
MULTIEQUAL maps to the value `B` passes to the same MULTIEQUAL; a leaf that
dominates `B` maps to itself; anything else refuses. *Proof:* the copy is
inserted only when it takes the back edge every time it runs, by one of two
arguments over SSA values (`kuna_latchthread.rs (implied)` compares and folds
the expressions; a value outside SSA form equals nothing).
(1) A fact on every path to `B`: a block on `B`'s dominator chain below the
header entered by the one edge of a two-way branch, or `B`'s own branch, tests
the same comparison, its complement, or binds a value to a constant that folds
the test. A dominating edge's condition holds at `B` because the values it reads
cannot be redefined between that edge and `B` without passing it again.
(2) The loop invariant: every leaf is a header MULTIEQUAL `B` passes back
unchanged (looking through the INDIRECT of a call only for storage the call's
prototype leaves unaffected) or a value from outside the loop, and every entry
edge into the header proves the test on the entry values (its own edge, facts on
its dominator chain, or folding). The test then holds on every arrival at the
header: on entry by the proof, from `A` because `A` exits otherwise, from `B` by
induction since `B` changed none of its inputs; so it holds at the end of `B`.
A `B` whose own branch is the same test (or its complement) is a second copy of
the latch that the join refused, not a path that skipped the test, and is left
alone. *Transform:* a new block `T` on the edge `B -> header` holds the cloned
test with `A`'s targets (`kuna_latchthread.rs (execute)`); header MULTIEQUALs
take `B`'s value through `T`, exit MULTIEQUALs take from `T` the value `A`
passes, mapped the same way. `A` and `T` are then two copies of one latch and
are joined as above; `T` is removed (`Funcdata::remove_do_nothing_block`).
Since `T`'s exit edge is never taken, a read of a value `A` passes into the
joined block, in code after the exit that only the joined block reaches, reads
that value's MULTIEQUAL in the joined block instead (`kuna_latchthread.rs
(reroute_exit_uses)`), so the loop variable does not live past the loop beside
its copy.

The second form, `kuna_latchthread.rs (rejoin_head)`, undoes a copy of the head
test: a header `H` holding only MULTIEQUALs and a pure test to `S` or `E`, and a
block `L` in the loop that ends in the same test on the values it carries and
branches to `S` and `E` itself. `L` is sent to `H` instead; each header
MULTIEQUAL takes the value `L` passed to the corresponding MULTIEQUAL of `S` or
`E`, or its own value when nothing past `H` reads it. `H` evaluates nothing but
its test, which agrees with `L`'s on those values (each implies the other), and
`S` and `E` receive the same values, so every path computes the same.

In a function where a test was put back, the optimized-code rule of
`p8_structure/kuna_loopcond.rs (Rule::Threaded)` takes a head test as the loop
condition when another latch does not test: once the guard in front of the loop
merges with the joined test the head tests, and a `do` loop on the remaining
conditional latch cannot express the unconditional one. A function of at most
`kuna_latchthread.rs (MAX_RECHECK_OPS)` = 1000 ops where a test was put back is
decompiled again from the start without it (`infra/decompile_drive.rs`, before
the goto check above); the threaded result is kept only when it prints fewer
loops and no more gotos (`kuna_latchthread.rs (keep_threaded)`). On the decbench
corpus (770 binaries) `thread` over `latch` makes one more function structurally
exact and none fewer, and moves 54 functions closer to the source and 44 further
(summed GED -62).

*Inner loops.* An inner loop that shares its outer loop's head and leaves the
outer test's inputs alone (`while (n--) { while (p > low && isspace(*p)) p--;
... }`, where the outer latch and the inner step both jump to the inner test)
has the same graph as a threaded test, and putting the test back folds it into
an if/else of one loop. `thread` declines the copy
(`kuna_latchthread.rs (inner_cycle)`, `kuna_latchthread.rs (repeats_step)`)
when all three hold: the test is proven only by the loop invariant (2); no
edge leaves the blocks on paths from the header to `B` for a block outside the
loop, so the `B` back edge closes a loop of its own whose exits all continue
the outer body; and `B`'s statements (no markers or branches) are not a
contiguous copy of `A`'s statements outside its test, compared by opcode,
output size and constant inputs. The last condition keeps the threaded latch of
`while (m) { if (m & bit) { ...; m &= ~bit; } bit <<= 1; }`, whose skipping
path repeats the step `A` also runs. Declining only leaves the graph as it was,
so the inner loop prints as the structurer finds it. `option dedupitetail
threadall` puts the test back in that case too, and `option dedupitetail latch`
keeps the join without putting tests back.

`option dedupitetail on` keeps only the if/else hoisting above and prints the
copies as before; `off` turns both off.

**Duplicated tests (`testjoin on`).** The compiler copies other
small test blocks too: loop rotation puts a copy of a loop's first test in front
of the loop, so a `while (*s == ' ' || *s == '\t') s++;` compiles to an entry
test of `' '`, a body that steps and tests `' '` again (looping on itself), and
one test of `'\t'` that both reach. The structurer sees the loop entered past its
first test and prints `if (c != ' ') goto label; do { do ... while (c == ' ');
label: ; } while (c == '\t');`.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_testjoin.rs
(ActionTestJoin)` runs right after `ActionLatchJoin` and joins any two blocks
`A` and `B` that end in a conditional branch to the same two targets, with the
latch matcher above (`kuna_latchjoin.rs (match_copies)`): the same identity
rule, refusals and transform, without the header. A copy may branch to itself,
as the body above does: after the join it falls into `J`, which branches back
to it. Each block is paired only with the other predecessors of its target with
fewer in-edges, and at most `kuna_testjoin.rs (MAX_JOINS)` = 16 joins run per
pass.

*Soundness:* after the join, a path that ran `A` runs `A`'s remaining
statements, then `J`: the MULTIEQUALs that select the values `A` would have
used, then `A`'s run, then the branch. `A`'s run read only values computed
earlier in the run or values from before it, and each of those is now read
through the new MULTIEQUAL on `A`'s edge, so `J` computes what `A`'s run
computed and branches the same way; the same holds for `B` with `B`'s values.
The run holds no call, store, user op or INDIRECT, so moving it into `J`
reorders no side effect, and its outputs were read only inside the run or by
the targets' MULTIEQUALs on the copy's own edge, which now read `J`'s outputs
on `J`'s edge. A self-target is the same argument with `A` among the targets:
`A`'s MULTIEQUAL input from `A` becomes its input from `J`, which carries the
value `A`'s run computed.

*Goto guard:* the guard above covers these joins with three changes. A joined
test that ends up outside every printed loop is rechecked only when the basic
block graph still loops through it (`kuna_latchjoin.rs (on_cycle)`: the join
cost the structurer that loop); otherwise it is not looked at: rechecking those
doubled their decompile cost and left the decbench corpus no closer overall. A function whose joins are all test joins is rechecked only up to
`kuna_latchjoin.rs (MAX_TEST_RECHECK_OPS)` = 200 ops, or
`kuna_latchjoin.rs (MAX_UNLOOPED_RECHECK_OPS)` = 400 when a joined test lost its
loop. And a function with a
test join keeps the joined result only when it prints strictly fewer gotos than
the decompile without the joins.
`skip_space` above prints `while ((c == ' ' || (c == '\t'))) { ... }`.
Unoptimized functions are left alone, as are tests whose copies branch with
opposite senses on a condition computed before the run (`count_blanks` in
`tests/stages/kuna-testjoin.xml`). `option testjoin off` prints each copy where
the binary has it.

**Loops entered at their test (`testjoin entry`, the default).** gcc lays out a
rotated loop with its test `L` at the bottom of the body and a copy `G` in front
of the loop. A path that skips earlier work (an `if` around the code before the
loop, or the previous loop's guard when several loops run in turn) jumps
straight to `L`, so the loop has two entries and the structurer prints
`goto label;` into the last statement of its body. `G` and `L` end in a
conditional branch to the same two targets, but `testjoin on` cannot join them
when each loads the value it tests through a different SSA value of one
register (`*name` from the two values of `name`), and the joined `L` would stay
behind as an empty block the skip path still enters. Under `entry`,
`kuna_testjoin.rs (entry_copy)` picks a pair where every op of `L` but its
MULTIEQUALs is in its run, `L` has two or more predecessors and lies on a
cycle, `G` is not reachable from `L`,
and the function reaches `L` without passing either branch target
(`kuna_testjoin.rs (entered_outside)`): `L` really is a second way into the
loop. For that pair two loads join when their addresses are values of the same
register (`kuna_latchjoin.rs (same_register)`; not a constant, not storage whose
address matters), and after the join each copy left with only MULTIEQUALs and a
branch to `J` (`kuna_testjoin.rs (emptied)`) is removed, so every entry reaches
`J`.

The upstream node join, which runs first, often takes only the compare and the
branch of `G` and `L` into a block `J` of its own and leaves each load in its
copy, which now falls into `J`. `kuna_testjoin.rs (find_sink)` handles that
shape when no pair joins: `J` has two predecessors that fall into it, `L` (two
or more predecessors) on a cycle and entered from outside as above, `G` not reachable from `L`, and no
predecessor of `L` already branches to `J`. `kuna_testjoin.rs (match_tails)`
pairs every op of `L` with one of the last ops of `G` (stepping over up to
`kuna_testjoin.rs (MAX_SINK_SKIPS)` = 2 side-effect-free ops of `G`) under the
identity rule above, with equal constants matching. `kuna_testjoin.rs
(execute_sink)` moves `G`'s matched ops to the top of `J`, reads each input the
copies differ in through a MULTIEQUAL of `J` (an existing one that already
selects the two values, or a new one), points `J`'s MULTIEQUALs of the two
copies' outputs at the moved ops, and deletes `L`'s matched ops; `L` is then
empty and removed. *Soundness:* as for the join: the moved ops hold no call,
store or user op, a stepped-over op of `G` reads none of them, and their outputs
were read only by each other and by `J`'s MULTIEQUALs pairing them, so each path
into `J` computes what its own copy computed. The kmod `cfg_free` loops (four
lists freed in turn, each guard jumping to the next loop's bottom test) print as
four `while` loops without a goto. `option testjoin on` keeps the earlier joins
only (`tests/stages/kuna-testjoin-entry.xml`).

### iteregion — `?:` recovery (angr `ITERegionConverter`)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_iteregion.rs
(ActionIteRegion)`. *Pattern:* the assignment diamond a source ternary
compiles to — a 3-component `BlockIf` with no goto, whose condition leaf's
only printed op is the `CBRANCH` and whose two arms are each a single `COPY`
to the same variable. *Transform:* **print-only** — set the `kuna_iteregion`
addl-flag on the matched CBRANCH; the S9 printer
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs`, via
`kuna_iteregion.rs (match_ite_assignment)`) re-derives the match and emits
`v = ( c ) ? A : B;` in place of the `if/else` — the ternary emit is the one
genuinely new piece (upstream printc has no ternary operator). No p-code is
touched; the arm COPYs stay live so later uses render unchanged. *Failure:*
declines any deviation — multi-statement arms, different destinations, a
side effect riding the condition. The two arms must assign one high variable
(`kuna_iteregion.rs (same_high)`), whatever its storage: an optimizing compiler
often builds the value in `eax` in one arm and `ebx` in the other, joined by a
register copy, and `if (c) a = x; else b = y;` can build both values in `eax`
(`tests/stages/kuna-iteregion-twovariables.xml`). **`iteexpr` (option,
default on)** broadens
`single_assign_arm` from a plain `COPY` arm to any single **computed** pure-value
op (`v = *p`, `v = b + 5` — a `LOAD`/`INT_*`/`PTR*`/`CAST`/`SUBPIECE`, whose
second-level operands are single-use implied varnodes), rejecting
side-effecting/control ops, so an arm is never a call;
the print-only render (`op_push_ir`) already handles arbitrary arm expressions.
A conditional evaluates only the arm it selects, as the branch did. The
choice moves the structural score: a `?:` with a simple arm (a name or a
non-negative constant) is one statement where the `if/else` is a diamond of
four, and a `?:` whose arms are both computed scores the same as the
`if/else`. Against the previous default (on only in `--mode aggressive`,
which `auto` picks below 500 KiB) the decbench corpus (O0, O2, O2-noinline)
gains 134 structurally exact functions and loses 48, with 586 scores closer
and 322 further; the losses are sources that wrote the `if/else`. Folding
a short-circuit condition chain or a call arm as well measured neutral, so
both keep the `if/else`. This is an explicit
**runtime choice**: an explicit source `if/else` compiles to the same bytes,
so the rewrite matches the source only when the source used a ternary;
`option iteexpr off` keeps the `if/else`. In an unoptimized function the
default `auto` value of `iteregion` replaces the
guess with what the binary records (see *iteregion auto* below).

### iteboolean — short-circuit `0`/`1` re-rolling (decbench)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_iteboolean.rs
(ActionIteBoolean)`. *Pattern:* the boolean **materialization** diamond a source
`x = a && b;` compiles to at `-O0` — a 3-component `BlockIf` with no goto whose
two arms are each a single `COPY` of the constants `1` and `0` (in either order)
to one integral variable, and whose condition component is either a clean
`CBRANCH` leaf or the folded short-circuit `BlockCondition` chain. *Transform:*
**print-only** — set the `kuna_iteboolean` addl-flag on the condition's terminal
`CBRANCH`; the S9 printer (via `kuna_iteboolean.rs (match_ite_boolean)`)
re-derives the match and emits the single statement `v = ( c );` — or
`v = !( c );` when the `0` arm is the true arm — in place of the `if/else`.

*Why it is a structuring decision and not a P3 one.* The rule that normally
collapses this is P3 `RuleConditionalMove`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_7.rs
(RuleConditionalMove)`), which folds a `MULTIEQUAL(0,1)` into `zext(cond)`. It
fires on the one-test shape, but requires each MULTIEQUAL input block to be the
CBRANCH root itself or a **single-predecessor** pass-through — upstream Ghidra's
`if (inblock->sizeIn() != 1) return 0` (`ruleaction.cc:9427`), ported verbatim. A
short-circuit `&&`/`||` chain gives the constant arm two or more predecessors, so
it bails, and the bail is *right*: no single dominating CBRANCH boolean stands
for the whole chain, and hoisting a guarded operand out of its branch (reading
`p[1]` when `p` may be null) would evaluate it unconditionally. The re-roll is
only expressible after structuring, where the chain has become one
`BlockCondition` that C's own `&&`/`||` renders with short-circuit semantics —
so the condition is emitted by the *same* `ONLY_BRANCH` renderer that produced
the `if (...)` header, and evaluation order, short-circuiting and any
comma-expression side effects riding the condition are preserved verbatim.

*Failure:* declines a labelled or multi-statement arm, a computed (non-constant)
arm, two arms writing different storage or the same constant, a pointer/float/
aggregate destination (which would lose the constant's own rendering), an `if`
carrying its own goto, and a condition component that is anything other than a
`CBRANCH`-terminated leaf or a `BlockCondition` tree of such leaves (capped at
`kuna_iteboolean.rs (MAX_CONDITION_DEPTH)` = 16). Like `iteregion` this is a
**runtime choice** — a source that really wrote `if (c) x = 1; else x = 0;`
compiles to the same bytes — flipped on by DIV-51.

### storesink — a store the compiler sank below an `if`/`else` (decbench)

An optimizing compiler merges the two stores of `if (c) *p = a; else *p = b;`
into one store where the arms meet: each arm computes its value into one
register, and the join stores it (a Thumb `ite eq; biceq r3,..; orrne r3,..;
str r3,[r0,#0xc]; bx lr`). Lifted, that is an `if`/`else` whose arms assign
one variable and a store of that variable after it, which `iteregion` prints
as a select:

```c
v1 = (a1 != 8) ? ((unsigned int *)a0)[3] | 0x1000 : ((unsigned int *)a0)[3] & 0xffffefff;
((unsigned int *)a0)[3] = v1;  /* source: if (bits == 8) *CR1 &= ~(1 << 12); else *CR1 |= 1 << 12; */
```

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_storesink.rs (matched)`
prints the store in each arm instead, `if (a1 != 8) ((unsigned int *)a0)[3] =
((unsigned int *)a0)[3] | 0x1000; else ...`, and the variable is not
declared. The source writes `s->f = c ? a : b;` as often as the `if`/`else`
when more of the function follows the store, so the match takes only a store
the function returns right after. It requires, in a function the detector does
not call unoptimized:

- a 3-component `if` with no goto of its own whose arms are each one printed
  statement assigning a value (an expression or a call's result);
- both arms fall into one block that only they reach, which holds only the
  store and a return without a value, and that block is the next component of
  the `if`'s list;
- the stored value is the `MULTIEQUAL` of the two assignments in that block,
  in a register, read only by the store, and the two assignments are read only
  by the `MULTIEQUAL`;
- only the two arms assign the variable: a parameter or a variable that held a
  value before the `if` is the source's own, updated in each arm and then
  stored (`if (dir) addr |= 1; else addr &= ~1; reg->dr = addr;`), and keeps
  its statements;
- the store's address reads nothing the join computes and no call, and an
  address read from memory (a load, or a global such as a peripheral register
  at a fixed address) needs arms that neither read memory nor call (C leaves
  the order of a store's address and value open).

Nothing runs between an arm's assignment and the store, so storing at the end
of each arm computes what the assignment and the store did. The transform is
print-only and C-only (`architecture.rs (build_arch_handle_for_entry)` turns
it off for Rust and Go output, which keep the select):
`kuna_iteregion.rs (match_ite_assignment)` declines the `if` so no select is
marked, `printc.rs (plan_store_sinks)` collects the stores before the
function's declarations (leaving out an `if` printed as a boolean and an arm
that needs a byte-copy form), and `printc.rs (emit_basic_block_ops)` prints
each arm as the store with the arm's value (`printc.rs (push_store_value)`)
and skips the store in the join.
Measured on the decbench corpus (O0, O2, O2-noinline) against off: 26
functions gain an exact control-flow match and none lose one; 34 scores change
(31 better, 3 worse, the last of a run of `x = c ? a : b;` stores that ends a
function), all in ARM firmware, where gcc keeps the one store in the block
before the return (on x86-64 it copies that short block into both arms
itself). Sinking every select that feeds a store, wherever it is, would make
51 functions exact and 61 not: in the middle of a function the source wrote
`s->f = c ? a : b;` as often as the `if`/`else`.

### itecondlist — matching a diamond whose condition was concatenated (decbench)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_itecondlist.rs
(cond_list_tail)`. Not a pass of its own: a one-predicate widening of the two
matchers above, shared by both because both bottom out in the same leaf helper.

*The gap.* `kuna_iteregion.rs (leaf_bblock)` descends a `BlockList` of **one**
component but returns `None` for a list of two or more, and both matchers reach
the condition component through it. Meanwhile the collapse structurer
concatenates a just-collapsed predecessor together with the following condition
block into a two-component `BlockList`, and *that list* becomes component 0 of
the next `BlockIf`. A run of structurally identical diamonds therefore alternates
between the bare-leaf shape and the concatenated shape, and only the bare-leaf
ones are re-rolled: over a chain of N diamonds kuna recovers exactly `ceil(N/2)`
(measured for N = 1..8: 1 1 2 2 3 3 4 4). The tell is that *which* diamonds are
missed depends on the **neighbouring** structure rather than on the diamond
itself — an immediately preceding structured `if` suppresses the very next one.
Three source-identical `x = a||b||c||d;` call arguments in bash
`shell_initialize` came out as one re-rolled boolean assignment and two explicit
diamonds.

*Transform.* In the **condition position only**, descend a `BlockList` to its
last component before applying the usual leaf test — `iteregion`'s
`cond_cbranch`, and `iteboolean`'s `BlockCondition` gate (which is where the
descent must sit: `cond_terminal_cbranch`'s leaf arm is only ever reached for the
individual clauses of an already-identified chain). The arms keep the strict
single-statement `leaf_bblock` test, the labelled-goto-target guard still applies
to the descended leaf, and the match struct keeps the **outer** list as its
`cond_block` so the printer still emits the leading components.

*Why the tail is the right component, and why it is sound.* The rewrite is
print-only and the printer already renders this exact shape.
`PrintC::emit_block_if` emits the condition component twice — once under
`NO_BRANCH` (its statements) and once under `ONLY_BRANCH` (its branch condition)
— and `PrintC::emit_block_ls` emits every component in order under `NO_BRANCH`
but **only the last** under `ONLY_BRANCH`. So the leading components already
print exactly once, as ordinary statements ahead of the `if` header, and
`emit_block_if_ite`/`emit_block_if_bool` perform the same two emissions on the
same block. Folding only the tail therefore cannot disturb, duplicate or drop
anything that precedes it: it is the tolerance `cond_cbranch` already documents
for leading statements *inside* one basic block, spelled across a block
boundary. The descent is deliberately restricted to `BlockList` and excludes
`BlockGraph`, whose emitter (`PrintC::emit_block_graph`) ignores `ONLY_BRANCH`
and emits every component — descending one would make the emitters print the
whole graph twice.

*Failure:* everything the two matchers already decline, unchanged. It is a
strictly narrower match than `iteregion`/`iteboolean` themselves and runs
whenever they do (DIV-56), so their options are the only ones that reach it.

### iteregion auto — the conditional values an unoptimized function was written with

`iteregion` folds a diamond by its shape, and in optimized code the shape is
all there is: `x = c ? a : b;` and `if (c) x = a; else x = b;` compile to the
same branch and the same merge. Unoptimized code keeps them apart. An
unoptimizing compiler finishes every statement with a store to the variable it
assigns and evaluates an expression in scratch registers, so a conditional
value loads a register in each arm and is stored (or passed, or tested) once
after the join, while the `if`/`else` statement stores in each arm. After the
stack is heritaged both are one phi over the arms, and the merge decides the
printed shape: two inputs that interfere get a copy in each arm and print as
the diamond, an input that shares storage with the result leaves an `if`
without an `else` (`if (c) b = a;` for `x = c ? a : b;`).

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_o0select.rs (record)`
reads the raw graph at the first heritage pass of a function the detector of
chapter 03 (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs
(is_unoptimized)`) calls unoptimized, when registers are in SSA form and the
stack is not. For every block that ends in a CBRANCH whose two successors each
have one successor, the same join:

- if each arm is entered only from the branch and the join holds a phi of a
  temporary register whose inputs are defined in the two arms and whose value
  is read, the branch is a *conditional value*, whatever else the arms do
  (`c ? i++ : j` also stores). A temporary is a register the calling
  convention does not preserve, or a preserved one whose only read is a copy:
  the compiler parks an argument there to carry it across a call before the
  one it belongs to, while a `register` variable in a preserved register is
  read wherever the source names it. A read is a store, a computation or a
  test of the value; a copy into another register that is then read; and a
  call, when the arms do nothing but set that register (an argument evaluated
  in place) or a copy moved the value into the argument register, because an
  unprototyped call also reads whatever a statement or an earlier call left in
  a scratch register. Only the low part of a
  partial-register piece carries the value, since the pieces heritage builds
  around a narrow write would otherwise make every overwritten register look
  read. A phi read only by the RETURN is a returned value and is left to
  `returndup auto` (`return c ? a : b;` compiles like two returns);
- otherwise, if both arms write memory (a STORE, or a direct write to a frame
  or global address; the return address a call instruction pushes does not
  count), the branch is a *statement*.

A conditional value whose test is an `&&`/`||` chain has an arm entered from
more than one branch: `x = (a && b) ? 4 : 5;` jumps to the `5` arm from both
tests. `kuna_o0select.rs (compound)` reads it from the chain's last branch,
whose two successors are the arms: every way into the arms must come from a
branch of the chain, every branch of the chain must lead only to another
branch of it or to an arm, and the chain must have one entry. The arms are
then read as above, and the form is recorded at every branch of the chain.

Each decided branch is recorded by the address of its CBRANCH, which every
later copy of the branch keeps. `kuna_iteregion.rs (match_ite_assignment)`
asks the record for the CBRANCH of the `if` it matches: a recorded statement
never folds, and `kuna_iteboolean.rs (match_ite_boolean)` declines it too; a
recorded conditional value folds with computed arms (what `iteexpr` does by
default), with an arm that is a call whose result is the value, and as an `if`
without an `else`, which prints `v = c ? A : v;`. A conditional evaluates only
the arm it selects, as the branch did, so the fold moves each arm's
computation into the expression unchanged. Unrecorded branches keep the shape
rule, and so does every branch of an optimized function except the selects of
the next section; `option iteregion on` restores the shape rule everywhere.
The structurer folds a chain into one condition block, which the shape rule
never matches; `match_ite_assignment` accepts it when the condition's last
branch (`kuna_iteboolean.rs (cond_terminal_cbranch)`) is a recorded
conditional value, and prints `x = ((a) && (b)) ? 4 : 5;`.

Two conditional values on one test, `use2(c ? 10 : 20, c ? 1 : 2)`, re-test a
condition the first branch already decided, and conditional execution
(chapter 03, §3.4) would merge the second branch into the first one's arms:
one `if`/`else` that assigns both values in each arm. `kuna_o0select.rs
(apart)` keeps the two apart when both are recorded and one is a conditional
value, so each prints as its own `?:`; two recorded statements still merge.
Keeping a branch the binary has changes no value.

clang does not separate the two forms: at `-O0` it keeps any value that
crosses a branch in a stack slot, so a conditional value is stored in each arm
like the statement. The record is not read in an image the container says
clang built (`decompiler/crates/kuna-analysis/src/loader/kuna_spillselects.rs
(built_by_clang)`: a `clang version` line in an ELF `.comment`, which the C
runtime's objects fill with a GCC line in every image, or any Mach-O image).

### iteregion auto — a flag's choice between two values in an optimized function

An optimizing compiler lowers `v = flag ? X : Y;` to a load of `Y`, the test
and a conditional move of `X` (x86-64 `cmov`, AArch64 `csel`, a Thumb `IT`
block, or a short branch over one move). Lifted and merged, that is a copy of
`Y` as the last statement of the block that ends in the test and an `if`
without an `else` whose one statement copies `X` to the same variable, and the
shape rule prints what the machine does:

```c
v = "cancel";          /* source: use(cancel ? "cancel" : "request"); */
if (!a0)
  v = "request";
```

Authors write clamps, minimum and maximum, and conditional updates with an
`if`, and those compile to the same shape, so the shape alone does not choose.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_truthselect.rs (matched)`
prints the select `v = (!a0) ? "request" : "cancel";` for the two classes the
source mostly wrote as one: the test is the truth of one variable (`v`, `!v`,
`v != 0`, `v == 0`, a global read by name counting as a variable), or both
values are constants (numbers, characters, string and data addresses) and
neither is a constant the test compares against (`v = 10; if (a <= 10) v = 3;`
keeps its `if`). `kuna_iteregion.rs (match_ite_assignment)` asks it for every
`if` without an `else` that the record of the previous section does not
decide, under `iteregion auto` only and only in a function the detector does
not call unoptimized. The match requires:

- the clause's one printed statement and the condition leaf's last printed
  statement before its CBRANCH each assign a constant, a variable or a global
  read through its constant address (a copy, possibly of an implied copy, or a
  PTRSUB of two constants for an address) to the same high variable;
- both assignments write a register or a temporary, as a conditional move
  does, and the variable is not a global: two stores to a variable in memory,
  and a value the compiler stored once to a global after computing it in a
  register, are the source's own statements;
- the test reads neither the variable nor a call, and neither value is the
  variable.

Each value is a constant or a variable and the test has no side effect, so
evaluating `Y` after the test reads what it read before it, and the select
computes what the two statements did. A value read through a pointer is left
out: it would be the same program too (the original's read of `Y` on the path
that does not use it is dead), but it adds two functions on the corpus. The
transform is print-only like the rest of `iteregion`: the match carries the
condition leaf's copy as the else arm with `hoisted` set, and the printer
skips that statement while it emits the condition leaf's leading statements
(a stack, so a select nested in the next one's condition list keeps its own
copy out). Measured on the decbench O2-noinline corpus: 68 functions gain an
exact control-flow match and 2 lose one, both the two-constant select of a
bitfield the source set under an `if`.

### nullelse — a null default set before a test in an optimized function

The same lowering covers a value the clause computes. `p = c ? f(x) : NULL;`
and `if (c) p = f(x); else p = NULL;` both compile to a load of the null
before the test and a clause that overwrites it (`xor ebp,ebp; test rdx,rdx;
je L; call f; mov rbp,rax; L:`), which the shape rule prints as
`v = NULL; if (c) v = f(x);`. The select of the previous section does not
apply, because the clause computes its value.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_nullelse.rs (matched)`
prints the null as the `else` arm instead, `if (c) v = f(x); else { v = NULL; }`,
under `option nullelse on` (the default) and only in a function the detector
does not call unoptimized. The match requires:

- an `if` with one clause and no goto, whose condition leaf's last printed
  statement before its CBRANCH copies a zero of pointer type (printed `NULL`);
- one printed statement in the clause that assigns the same high variable a
  value other than a constant, a variable or a global read by address (a
  call or an expression; those bare values are the select of the previous
  section);
- both assignments write a register or a temporary and the variable is not a
  global, as in the previous section;
- neither the test nor the clause's statement reads the variable.

The variable is a register local, so nothing the test evaluates (calls
included) can observe it, and the null is a constant: assigning it after the
test on the path that does not take the clause computes what the two
statements did. An integer zero default stays before the test: moving it the
same way makes about 18 functions of the decbench corpus structurally exact
and 75 not. The printer skips the copy while it emits the condition leaf
(`select_skip`, as for the select) and emits it as the one statement of the
`else` arm (`printc.rs (emit_null_else)`); no p-code changes. Measured on the
decbench corpus (O0, O2, O2-noinline) against `option nullelse off`: 8
functions gain an exact control-flow match and 1 loses one (`*string = value ?
xstrdup (value) : 0;`, the null spelled as an integer), 126 scores change
(O2-noinline 46 better and 13 worse, O2 25 better and 42 worse, mostly a
pointer the source set to NULL before an `if`, and the inlined bodies of
zlib's `deflate`), and no O0 body changes.

### earlyreturn — per-edge const-guard peeling (angr `ReturnDuplicatorHigh`, narrowed)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_earlyreturn.rs
(ActionEarlyReturn)`. *Pattern:* the leading argument-validity guard — a
shared RETURN block computing `v = MULTIEQUAL(#K /*guard arm*/, <var> /*body
arm*/); return v`, a **mixed** phi that whole-block gates structurally cannot
touch. Without it kuna renders the inverted diamond `if (guard) { entire
body } else { v = K; } return v;`. *Transform:* compute the phi input slots
that resolve to constants (`funcdata_block.rs
(Funcdata::earlyreturn_const_edges)`; slot *i* aligns with in-edge *i*) and
`node_split` **only those edges** (`funcdata_block.rs
(Funcdata::const_return_peel)`), leaving the variable body return merged.
Each peeled arm becomes its own `return K` predecessor; downstream
`branchflip` orients the guard and `ifelseflatten` drops the else, yielding
the source's `if (c) return K; ...body...; return <var>;`. *Bounds/failure:*
the block must pass the same bare-epilogue filter as `ActionReturnSplit`
(`funcdata_block.rs (Funcdata::return_split_is_splittable)` — only
MULTIEQUAL/COPY/RETURN over constant/annotation/non-free inputs, so calls and
stores are never cloned); the last remaining edge is never split; caps
`kuna_earlyreturn.rs (MAX_EARLYRETURN_INEDGES)` = 16 predecessors,
`(MAX_EARLYRETURN_SPLITS)` = 32 splits/function; each hoist logs an
`earlyreturn:` warning. Because it only ever peels a **constant** arm it
cannot reproduce `returndup`'s variable-return regression (below). Flipped
on by DIV-23 (ablation: +47 perfect matches, −576 summed GED, 158:54
improved:regressed over 508 binaries).

### switchreturn — the wide multi-way extension (angr `ReturnDuplicatorHigh`, switch-phi)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_switchreturn.rs
(ActionSwitchReturn)`. *Pattern:* the enum-dispatch switch whose every case
assigns a constant and breaks to one exit — `v = MULTIEQUAL(#K0, #K1, …);
return v` with one in-edge per case. `earlyreturn` **already** recovers this
for switches whose merge block has at most 16 predecessors — its
`MAX_EARLYRETURN_INEDGES` cap, read from the code — so a 17-case dispatch
was left merged. *Transform:* the identical const peel
(`funcdata_block.rs (Funcdata::switchreturn_apply)` delegates to the same
`const_return_peel` core) with the caps lifted to `kuna_switchreturn.rs
(MAX_SWITCHRETURN_INEDGES)` = 256 and `(MAX_SWITCHRETURN_SPLITS)` = 256, so
every constant case ends in its own `return K`. *Bounds/failure:* inherits
every earlyreturn safeguard (splittable filter, never the last edge,
const-arms only — a non-const default/body arm stays merged); logs
`switchreturn:` per hoist. Registered right after `earlyreturn` so the
narrower pass consumes the ≤16-edge diamonds first; when both are on,
switchreturn's incremental effect is precisely the wide tables. Flipped on
by DIV-25 (incremental ablation on top of earlyreturn: +2 perfect, −107
summed GED, 3:0 improved:regressed, zero regressions).

### loopbreak_recovery — `goto` → `break;` (Ghidra `scopeBreak`, angr-surfaced)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_loopbreak_recovery.rs
(kuna_scope_break)`. The mechanism is the faithful port of upstream Ghidra's
`BlockGraph::scopeBreak` — which upstream runs unconditionally but kuna's
port had left stubbed; the gap was found and the pass registered through the
angr comparison (record `docs/features/1after909-doit-73591e/`, hence the
angr provenance row). *Pattern:* after collapse, an edge that leaves a loop
for the loop's single successor (or a switch case exiting straight to the
switch successor) is the semantic `break;` — without this pass it rendered
as `goto label_N;` plus a synthesized label. *Transform:* one recursive walk
of the structured tree carrying the current fall-through and the innermost
enclosing loop's successor; every `BlockGoto`/if-goto/case-exit whose target
equals the latter is retagged `f_goto_goto → f_break_goto`, which the printer
emits as `break;`. It runs inside `ActionFinalStructure` strictly between
`finalizePrinting` and `mark_unstructured`, so the retagged target is never
label-marked and the dead label disappears (`continue` needs no handling
here — loop construction already tags back-edge gotos). *Failure:* an edge
whose target is not exactly the innermost loop successor is left a real
goto. Flipped on by DIV-10.

A `break;` leaves only the innermost loop or switch. When a switch or loop stands
at the end of an outer case, a jump from inside it to the code behind the outer
switch has the same target as a `break;` there, because the outer case exits the
switch. The printer adds the `break;` of the outer case only if the case is marked as
an exit, and a case whose every way out was a jump is not. The walk therefore
returns whether a new `break;` lets control reach the end of a block, and marks a case
that is not the last one as an exit (`scope_break`). Upstream has no such step, so
there the outer case runs into the next one. See `tests/stages/kuna-switch-break.xml`.

### gotonext — jumps to where control goes anyway (Ghidra `gotoPrints`)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_gotonext.rs
(goto_rewrites)`, read by the C printer
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (PrintC::emit_function_body)`).
Upstream prints a `BlockGoto`'s jump only when `BlockGoto::gotoPrints`
holds: the jump's target is not the block that `nextFlowAfter` says runs
next. kuna's printer printed every such jump, so a switch case falling into
the next case, and an `if` arm whose last statement jumps to the statement
after the `if`, printed `goto label_X;` directly above `label_X:`. Passes that
edit the structured tree after `scopeBreak` also leave jumps to the statement
after the innermost loop or switch, which is what `break;` does.

*Transform:* the census walks the final structured tree once per function,
at the top of body emission, so it sees the tree after every pass that edits
it. It uses `BlockGraph::next_printed_flow_after`, which is `nextFlowAfter`
with one addition: a switch case whose body prints no `break;` (it is not
an exit of the switch) falls into the next case even when the body is not a
`BlockGoto`. Then:

- a `BlockGoto` whose target's front leaf is the next flow prints no jump;
- a `BlockGoto`, `if (c) goto` or bare-goto switch arm of type
  `f_goto_goto` whose target's front leaf is the next flow after the
  innermost loop or switch whose body holds it prints `break;` (only while
  `loopbreak_recovery` is on, the option that owns `scopeBreak`);
- a label prints only if a jump that still prints `goto` reaches it. The
  label carriers are the ones `mark_unstructured` marks, and a
  `BlockMultiGoto` edge always keeps its label, so a printed `goto` never
  loses its label.

The census only changes how a jump is spelled, never where control goes:
each rewrite needs the target to be exactly the block the C text reaches
next. It applies to the C switch form only, because a Rust `match` arm does
not fall through and a Rust `break` leaves the loop, not the match.

*Case order:* `BlockSwitch::finalizePrinting` sorts the cases by label and
places each fall-thru chain (a case that is a `BlockGoto` to another case)
directly before the case it jumps to. `grab_case_basic` reads the chained
case's switch out-index from sblocks edges. A case wrapped in its own
`BlockGoto` has lost that in-edge, and the remaining sblocks indices can be
stale, so a chain was missed or pointed at the case itself; the sort then
printed that case first under label 0. With the option on,
`Funcdata::chain_fallthru_cases` re-derives each chain by matching the jump's
target leaf against the case blocks before the sort, and the jump between
the two cases is then a fall-through the census leaves out. Off restores
both the printing of every jump and the recorded chains.

### switchmerge — one switch for a search tree of jump tables

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_switchmerge.rs
(switch_plans)`, read by the C printer
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (PrintC::emit_block_switch_c)`)
and by the goto census. A compiler lowers a sparse source `switch` into a
search tree of jump tables on one selector: a table's range guard sends the
values it does not cover to the next table, and the table's holes go to the
source's `default:` code. The structurer gives each table its own
`BlockSwitch`, nested in the `default:` arm of the one before it, and prints
each hole as a `case N:` of an arm that only jumps to the code `default:`
runs.

*Transform:* at the top of body emission, for each C switch on the final
structured tree, outer switches first, the plan lists the arms to print:

- When the `default:` arm starts with a `BlockSwitch` on the same selector
  (the same varnode or the same HighVariable), that switch's arms take the
  place of the `default:` arm. The inner switch must print nothing before its
  `switch` (only implied ops in its header block), carry no label, and list no
  value the merged switch already lists. If the inner switch is the whole arm,
  its own `default:` becomes the merged one; it
  must have no jump-table entry that goes to its exit, and the arm must leave
  the switch or not leave at all, so a `break;` in it still goes to the same
  place. If the inner switch is the first block of a list (also inside a
  `BlockGoto`), it must have no `default:` arm, no arm that leaves it and no
  `break;` that leaves it; its unlisted values reach the rest of the list,
  which stays the `default:` arm and prints from the next block.
- A switch that has a jump-table entry going straight to its exit is not
  merged into: that value prints no label, and in the merged switch it would
  take the `default:` arm.
- Then, when `default:` is code, an arm that is only a `goto` to the first
  block of that code prints no labels. When `default:` is itself such a
  `goto` and another arm holds the code, the `default:` arm and the jumps are
  left out and the arm holding the code prints `default:` in place of its
  labels.
- An arm that is only a `goto` or a `break;` also prints no labels when every
  value it lists reaches its target through the `default:` code before that
  code prints a statement. For each value the walk starts at the basic block
  the `default:` arm prints first and decides each branch with the value: a
  `CBRANCH` whose condition the printer inlines from the selector and
  constants (`==`, `!=`, ranges, masks, casts; evaluated with the ops'
  `OpBehavior`), or a `BRANCHIND` on the selector, whose out-edge is the
  entry labelled with the value or else the default edge (none when the
  table has an unrecovered label or a label on two edges). It stops with no
  drop at a block that prints a statement other than its branch, a block it
  has seen, a back edge (which could reach a `switch` whose printed labels
  no longer match its table), a test of anything else, or after 256 blocks. A varnode is the
  selector when it is the switch's selector or an explicit varnode of the
  same HighVariable: the walk passes no printed statement, so no assignment
  to that variable runs between the `switch` and the test. Holes of a table
  whose `default:` is an `==` chain or a range test that leads to the next
  table go away this way.
- After that, while the `default:` arm (plain code, not a jump) starts with
  an `if (v == c) S` that has no else, whose condition block prints only its
  branch and whose test is `INT_EQUAL`/`INT_NOTEQUAL` of the selector and a
  constant `c` that no arm lists, with the then-branch reached exactly for
  `c`, the plan prints `case c: S` right before `default:` and `default:`
  prints the rest of its list. `S` runs for `c` and then falls into the rest,
  as after the `if`. The arm before `default:` must not fall into it, and a
  second `case` follows only an `S` whose printed code cannot run past its
  end (the rule below). When
  nothing is left of a last `default:` arm, it is not printed.
- Last, innermost first, an `if` with an else whose two branches each print
  as a switch on the same selector (a switch not merged elsewhere, or an
  `if` this rule already prints as one) prints as one switch: the first
  branch's arms, then the second's. Every label of each branch must route
  from the condition block to that branch under the value walk above, the
  label sets must be disjoint with the same size and sign, no owner switch
  may have a table entry to its exit, every header must print nothing, and
  the condition block and both branches must carry no label. The defaults
  must do the same: both absent or `break;`, or the same jump; the second's
  is left out. The first branch's last arm and the arm before the second
  branch's default must not fall through. The second switch and the
  switches merged into it are hosted by the first, so `break;` still leaves
  to the block after the `if`.

An arm moves or is left out only when the arm printed before it cannot run
into it. That is read from the printed code, not the case's structured edges:
the arm before must end in a `break;`, in a jump that prints, or in a leaf
whose basic block has no successor. A jump to the arm after it in the
switch's own order prints as nothing, and a tail the cross-jump reverter
duplicated into the arm carries no edges; both run into the next arm. The
census reads the plan: a left-out jump keeps no label alive, and
the target of a `break;` inside a merged switch is the block after the switch
that is printed. The plan only changes which arm a value is printed under,
never which code runs for it. It applies to the C switch form only.

### looptest — the test at the top of a rotated loop

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_looptest.rs
(loop_tests)`, read by the C printer
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (PrintC::emit_block_do_while_c)`,
`PrintC::emit_block_if`). An optimizing compiler rotates a loop: `while (c) body`
becomes `if (c) do body while (c);` (gcc's loop header copying), and the `if`
disappears when the compiler proves `c` on entry. The structurer recovers the
`BlockDoWhile` that is in the binary, so a loop the source tests at the top
prints as a guarded do-while. Under `option looptest proven` (the default) the
plan, made at the top of body emission like `switchmerge`'s, marks the
do-while loops that print as `while (c) { body }` and the guard `if` nodes that
print without their test. The p-code is not touched.

*Top test.* The latch is the last leaf of the loop body and ends in the
`CBRANCH`; the header must have one entry edge and one back edge (from the
latch), and no goto may target it. Moving the test to the top is the same
program when the condition reads, at the top of iteration k+1, what it read at
the bottom of iteration k. So every leaf of the printed condition (following
implied ops, which must call nothing and store nothing) that is defined inside
the loop must be the latch input of a header MULTIEQUAL in the MULTIEQUAL's own
HighVariable, or a varnode that input is a COPY of. A COPY source in another
HighVariable of the same type prints as the MULTIEQUAL's variable while the
condition is printed (`do { q = *p; p = q; } while (q)` prints `while (p)`).
An implied expression of the condition that computes a latch input again --
the same pure ops over the same varnodes, reading no memory, such as `&v2[1]`
beside `v1 = &v2[1]` -- has that input's value, so it prints as the carried
variable while the condition is printed, and the entry test reads that
variable's entry value in its place. An address the condition reads through (the
pointer of a LOAD, PTRSUB or PTRADD) is not replaced: `&q->k` has the value of
`p` when `k` is the first field, but not its type, and the printed access
carries the dereference. So `do { ...; q = &p[1]; p = &p[1]; } while (q->k)`
keeps its bottom test instead of testing the pointer (`while (p)`). A leaf that
the body assigns without a header MULTIEQUAL carrying it (the body never reads the old value) may also
print at the top when the guard in front of the loop tests that same variable:
`v2 = l->n; if (0 < v2) { i = 0; do { ...; v2 = l->n; i++; } while (i < v2); }
use(v2);` prints `v2 = l->n; i = 0; while (i < v2) { ...; v2 = l->n; i++; }`
(`Loop::resolve_pending`). The guard's test must read a value `w` of the
leaf's own HighVariable, defined outside the loop, through expressions that
print inline at the guard (an explicit temporary may hold a test computed
before a later write of the variable), and no op in the blocks
between the guard and the header may write that HighVariable; `w` then stands
for the leaf as its entry value. The top test reads the variable: on entry it
holds `w`, since the guard read `w` and the instances of one HighVariable never
overlap, and `w` passes the test because the guard's test equals the entry
test; on every later entry it holds the leaf, assigned in the iteration just
ended and live until the latch's `CBRANCH` that tested it. After zero
iterations the variable still holds `w`, which is what the skip path merges.
A global the body's calls may write is one HighVariable too, so `for (i = 0;
i < count; i++) f();` behind `if (count > 0)` turns the same way. `looptest
carried` keeps the bottom test of such loops. A condition that reads any other
body value (`do c = getc(); while (c != '\n')`) keeps the bottom test, and so
does a loop whose carried variable has an instance in the stack frame in a function
the unoptimized-code detector
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs`) flags: there
every counter lives in the frame and a bottom test is the source's own. In an
optimized function a counter in the frame is one whose address is taken, and
its loop is tested like any other.

A loop whose body prints nothing -- one block whose only printed op is its
`CBRANCH` -- is the condition's own loop: `do {} while (c);` and
`while (c) {}` evaluate `c` the same number of times for every input, calls in
`c` included, so it prints top-tested whatever `c` reads and without an entry
proof (`while (poll_busy()) {}`).

*Entry test.* The first top test must agree with the binary, which runs the
body once before testing. The entry test is the condition with each carried
value replaced by its entry value (the MULTIEQUAL input from the entry edge),
built as an expression over the varnodes' defining ops and put in a normal
form: COPY and CAST are transparent, constants fold, commutative operands are
ordered, comparisons become `==`, unsigned `<` or signed `<` with a constant
on the right and a negation flag (`0 < n` and `n != 0` meet, unsigned
`x < 1` is `x == 0`), `x == x + n` is `n == 0`, `p == &p[n]` is `n == 0`
(C pointer arithmetic), and a zero test sees through a zero or sign extension
and a multiply or shift by a constant that cannot wrap the extended value.
Comparisons and boolean ops of constants fold, and two sums of the same
non-constant terms (through `+`, `-` and `PTRADD`) are equal exactly when their
constants are, modulo the word: `p != &p->v[0x1d]` and `sp - 0x168 !=
sp - 0x108` fold to true. Two LOADs are equal when they are the same op, or
when their addresses are equal and both read the memory the loop header sees:
a LOAD the printed condition evaluates, one in pure blocks between the guard
and the loop, or one met walking back from the guard's branch -- through the
guard block and on into each block that is the only way into the one after
it -- before any call or side effect, where a STORE in between is passed when
its bytes and the LOAD's are disjoint offsets of the same base value (`p->nalloc
= 0` between a load of `p->num` and the loop). The loop prints top-tested when the
entry test folds to true (`i = 0; do … while (i < 16)`), when it equals the
condition of an edge that dominates the header and whose target has that edge
as its only way in (no LOADs in this case), or when it equals the condition of
a guard. Implication is not enough: with a signed count, `n > 0` and
`i != n` disagree for negative `n`, so the latch is not printed as it stands.

*An ordering test.* A rotated counted loop usually tests `i != n` at the
bottom behind a guard `n > 0`. When none of the proofs above holds, the plan
tries the latch's `==`/`!=` comparison as an ordering test. One side must be a
carried value `x` whose latch value is the MULTIEQUAL output plus a constant
`s` (`INT_ADD`, `INT_SUB`, or `PTRADD` by constant index and element size,
through COPYs), the other an invariant bound `b` (defined before the loop, or
an implied pure expression of such values with no LOAD). If `x` starts strictly
on the near side of `b` (`x_entry < b` for `s > 0`, `b < x_entry` for
`s < 0`) and `b - x_entry` is an exact multiple of `s`, then `x` takes the
values `x_entry, x_entry + s, ..., b` and stops there: `x != b` and `x < b`
(`x > b`) agree on every value the top test sees, and no step can wrap, since
each value lies between `x_entry` and `b`. A step of 1 needs no more; otherwise
the bound must be `&x_entry[n]` with `s` the element size (C pointer
arithmetic, also when `x_entry` is itself `&p[i]`), or `x_entry + n * c` /
`x_entry + (n << j)` with `c` or `2^j` a multiple of a power-of-two `s` (the
difference is then a multiple of `s` modulo the word, hence exactly). The entry test of the ordering test, `x_entry < b`
compared with the same signedness, must then equal the guard (which is dropped
under the rules below) or a dominating condition, through the same normal
form, which also orders pointers by their index (`p < &p[n]` is `0 < n`, and
`&p[i]` against `&p[j]` over one element size is `i` against `j`, C pointer
arithmetic; the same rule lets `&p[16] != &p[32]` fold to true as a constant
entry test) and compares an extended value with a constant at its own width.
The signedness is the one C will use: both operands must print with types of
the same class, signed integers, unsigned integers or pointers, read
from each high's declaration (the `signedness` rounding included) or, for an
expression, its own type; a constant bound must lie in `[0, 2^31)`. The
printer then spells that one comparison op with the ordering token (`<`, `>`,
or `>=`/`<=` for an `==` exit test, which its negation turns into the loop
test) while it prints the top test. The bound may also be `&x_entry[m * c]` over `e`-byte elements with
`c * e` a multiple of `s`, or `&x_entry[m]` with `e` a multiple of `s` (C
pointer arithmetic again), and in the entry test a signed `0 < c * m` with
`c >= 1` and `m` extended from a narrower value is `0 < m` (the product cannot
wrap), while a zero-extended value against a constant it fits orders as
unsigned at its own width (`0 < (ulong)n` is `n != 0`): `if (n > 0) { end =
&p[n * 3L]; do … p += 3; while (p != end); }` prints `while (p < end)`.

*A wrapped end index.* gcc computes the end of a counted pointer walk as
`&p[(ulong)(n - 1) + 1]`: the count less one, widened, plus one. That index
is the count only when `n` is positive, so the plain entry test (`0 < (ulong)(n
- 1) + 1`, true for every `n`) never equals the guard. When the index is the
PTRADD index of the printed bound and every op from the PTRADD down to `n`
(the add, the zero extension, casts, the subtract) is implied, the plan reads
the index as `n` extended the way its printed type extends it (zero extension
for an unsigned `n`, sign extension for a signed one) and builds the entry test
from that. Only when that entry test equals the guard (`n != 0` for an unsigned
`n`, `n > 0` for a signed one), so the guard is dropped, does the index print
as `n` (`while (p < &a[n])`); a wrapped end never turns a loop on a dominating
condition alone. The two indices agree whenever the guard holds: for `n >= 1`
(signed) or `n != 0` (unsigned) `n - 1` does not wrap at its width and the
widened `n - 1 + 1` is `n`. Where it fails the guard is dropped only if, as
for any dropped guard, the top test fails at once (`&a[n] <= a`), the skip
path's own result. The bound may also be a variable set once outside the loop
(`end = &a[(ulong)(n - 1) + 1]`) whose only read is the latch compare; the
index then prints as `n` in that statement (`end = &a[n]`). Its value differs
only when the guard fails, and then the guarded loop never reads it, while
with the guard dropped the top test reads `&a[n]` and fails at once as before.

*A guard-pinned end.* When neither reading of the bound gives the guard, the
plan asks the guard what it fixes. Each fact the guard states (`lo < hi`,
`lo <= hi`, `m != 0`, signed or unsigned) bounds `hi - lo` to `[j, 2^w - 1]`
at width `w`, and a zero extension `(ulong)t` in the bound with `t = hi - lo - i`
modulo `2^w`, `0 <= i <= j`, is then exactly `ext(hi) - ext(lo) - i`
(`(ulong)(n - 1) + 1` is `(long)n` under `n > 0` and `(ulong)n` under `n != 0`,
`(long)i + (ulong)(n - i - 1) + 1` is `(long)n` under `i < n`). The plan reads
each implied pure part of the printed bound as a sum of terms times constants,
replaces every pinned extension, and accepts the part when the sum is
`c * ext(n) + d` for a value `n` narrower than the part: one the part itself
prints (a variable or an implied expression such as `(int)m`), or a variable
the guard reads that is never reassigned, so it holds its value where the loop
test prints. The entry test is built with the part read that way, and only
when it equals the guard does the part print rewritten. It prints as `n` when
`c = 1`, `d = 0` and `n`'s type extends it as `ext` does; otherwise as
`(T)n * c + d` in the part's own type `T` when `T` has `ext`'s signedness, else
in the type of `T`'s width and `ext`'s signedness, with `n` first cast to the
type of its own width and `ext`'s signedness when its type extends it the other
way (`while (p < &a[(unsigned int)n])` behind `if (n != 0)` for a signed `n`;
`v1 = &sessions[(long)nsessions * 0x3a]`), and only when `|ext(n) * c + d| <
2^(8 * size(T) - 1)`, so the printed arithmetic never wraps a signed type. A
sign-extended count printed unsigned would be a huge index where the guard fails,
and a C compiler, which assumes an index never wraps the pointer, would then
pass the top test.
The two values agree whenever the guard holds, and where it fails the guard is
dropped only because the top test then fails at once, as for a wrapped end.
A variable bound set once outside the loop and read only by the latch takes
the part in its defining statement, as there. For such sums the multiple test
reads `b - x_entry` the same way: with a power-of-two step `s` each term's
coefficient times the term's known low zero bits (`x & ~7` has three) and the
constant must be multiples of `s` modulo the word; for another step each term
must be a zero extension of a narrower value with a coefficient that `s`
divides, and the sum must stay below `2^w`, so it does not wrap and is the
difference. In the entry test's normal form, two operands extended the same
way compare as their unextended values: sign extensions keep either order
(`(long)a < (long)b` is `a < b`), and zero-extended values order unsigned.

*The guard.* Walking back from the header's entry edge over straight-line
blocks reaches the guard, a block ending in a `CBRANCH` with one edge toward
the loop. When its condition (with the edge's polarity) equals the entry test,
the guard is left out if dropping it keeps the program: its printed condition
calls nothing, and the blocks between it and the loop (`pre`) hold no call,
STORE or LOAD (a LOAD the guard protects must not run when the loop is
skipped). The one call allowed is a direct call to a C library locator,
`__ctype_b_loc`, `__ctype_tolower_loc`, `__ctype_toupper_loc` or
`__errno_location` (`kuna_looptest.rs (LOCATORS)`), with a LOAD through the
address it returns: each returns the same valid thread-local address on every
call and changes nothing, so running it, or reading the table pointer it
locates, on the path the guard skipped computes nothing the program sees
(`if (n > 0) { t = __ctype_b_loc(); do ... }` loses its guard). Without the guard, the skip path runs `pre`, the top test (false,
since it is the guard's), and the loop's exit path, instead of what it ran
before; that is the same program when both reach the same place with the same
effects and the same values, and the loop then ran zero times, so every carried
variable still holds its entry value. The check evaluates the exit side that
way: each value it reads from the loop must be a carried variable in its own
HighVariable (a varnode the body computes and nothing carries has no value
after zero iterations), read as its entry value, and on the skip side a
failed `a != k` guard lets `a` read as `k`. The skip and exit paths qualify in
these shapes. They are the same block (the skip edge reaches the loop's exit).
Both end in a return: two bare returns with equal values, the exit's read at
zero trips (`if (b > 1) { x = a; ... return x; } return a;`), or two blocks
whose calls, stores and printed statements pair up in order with the same
callee, the same storage for any write to memory and equal operands, and equal
return values (`return report(head, n)` against `return report(NULL, 0)`; a
constant compares equal to one of another width when both extensions agree).
Or they meet at a join `J`: the skip block `S` (if any) flows into `J`, entered
only from the guard, and has no call, store or write to memory, so dropping it
loses nothing; the exit block `E` (if any) flows into `J`, entered only from
the latch, and has no call, store, LOAD or read of memory, so running it on the
skip path adds nothing; and every MULTIEQUAL in `J` receives equal values over
the skip edge and over the exit edge at zero trips (`if (b < end) { n = 0; do
… } else n = 0;`). A join is also how a write in `pre` to a variable that lives
on is checked when the skip edge reaches the exit block itself: a value the
code after the loop reads on the skip path reaches it through a MULTIEQUAL
there, since variable merging never lets `pre` overwrite a value that is live
across it.

*Initial values* (`decompiler/crates/kuna-decomp/src/p8_structure/kuna_loopinit.rs`).
gcc rotates `r = K; while (c) r = f(); return r;` into `if (!c) return K; do r
= f(); while (c); return r;`: the skip path returns `K` where the exit path
returns a value the body writes and nothing carries, so the zero-trip check
above fails. The guard still drops when the skip side's value is printed as an
initial assignment `r = K;` in its place (after the guard's condition
statements, before `pre`), giving `r = K; while (c) r = f(); return r;`. A pair
of operands that differ (the two returns' values, or a call argument or stored
value of two skip and exit blocks that otherwise pair up) qualifies when the
exit side reads `u`, a value the body writes as a statement of an unaliased
local variable `r` (not a MULTIEQUAL, not memory), of the skip side's width,
and the skip side reads a constant, a variable defined before the guard, or
`r` itself; the skip block has one way in. At a join, a MULTIEQUAL whose skip
input differs qualifies when both inputs and its output are one variable `r`,
`u` is written in the body, and the skip input is either defined before the
guard (it is what `r` already holds there: nothing is printed) or is the only
use of a COPY in `S` from a constant or such a variable (that COPY is printed
in the guard's place instead of in the dropped `S`). It is the same program
when, on the path that skips the loop, nothing between the guard and the join
writes `r` (`pre` and `E`, or the exit block, write no instance of `r`), so the
join or return reads the initial value, which is what the skip path delivered
(the value it reads is live at the guard, and reading it loads nothing); and
when, on the path that enters the loop, the new write is dead: walking the
basic blocks from the first block of `pre` (or the header), every path writes
`r` before any op reads it (a MULTIEQUAL or INDIRECT of `r` counts as a read).
The guard's skip path never ran the loop, and the entering path runs the body
at least once, so `r`'s value after the loop on that path is the body's, as
before. Inside a short-circuit guard (below) no initial value is printed. The tree shapes, checked on the flattened lists around the guard
`if`: `if (G) { pre; do … while (f); E }` and `if (G) { pre; do … while (f);
E } else { S }` (either arm) print the condition's statements and the loop's
arm; `if (G) { pre; do … while (f); return K; } return K';` prints the
condition's statements and the body (the trailing return is hidden, and a void
function's elided trailing return moves to the loop's); and `if (!G) return K';
pre; do … while (f); return K;` prints only the condition's statements. The
guard may also be the last test of a short-circuit condition, which gcc writes
for `if (p) for (i = 0; p[i]; i++) …` (`if (p && (v = *p, v)) do … while (v);`)
and for an early return ahead of a loop (`if (!p || n <= 0) return 0;`): `if
(A && G) { pre; do … while (f); }` prints `if (A) { G's statements; pre; while
(f) … }`, and `if (A || !G) return K; pre; do … while (f); return K;` prints
`if (A) return K; G's statements; pre; while (f) …`, with the statements the
condition block holds ahead of `A` first. When `A` holds the program does
what it did, the guard's statements included, and the guard drops by the
rules above; when `A` fails nothing else ran, and the `if` went where the
guard's skip edge goes (after the `if` for `&&`, the return for `||`), since
`A`'s other edge and that edge reach the same arm. The return the two edges
share may have no third way in. `A` may itself be a short-circuit condition;
its later parts keep their statements in the comma form. A
guard that is an `else` arm, or whose shape is anything else, stays, and then
the loop stays a do-while too: a source author does not write a test twice.

`option looptest binary` prints every loop where the binary tests it.
`carried` is `proven` without the guarded body-assigned leaf above. `assume` also prints the test at the top for a loop that passes the top-test
rule but has no entry proof (including one whose guard stays); it is wrong
when the source was a do-while whose first test can fail. The plan applies to
the C do-while form only.

### forstep — the step of a top-tested loop as the `for` update

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_forstep.rs (plan)`,
`option forstep`. An optimizing compiler schedules a counted loop's step
wherever its register is free, often ahead of the rest of the body: the loop
the source wrote `for (i = 0; i < 16; i++) { if (!(m >> i & 1)) continue; ...
}` comes out of `looptest` as `while (i != 0x10) { t = i << 1; i += 1; if (m
>> t & 1) ...; }`. The plan runs at print time beside the `looptest` plan, for
each `BlockDoWhile` that plan prints top-tested, and prints it as `for (init;
c; s) { body }` with `s` left out of the body.

*Pattern:* the latch `L` ends in the `CBRANCH`, its other edge leaves the
loop, and the header `H` has one edge from outside (`E`) and one from `L`. A
header MULTIEQUAL `v = phi(e, s_out)` whose latch input is the output of the
step `s`, printed as a statement in the same HighVariable as `v`, and the loop
test (the `CBRANCH` and the implied expressions it prints) reads `v`'s
HighVariable.

*Exactness.* `while (c) { A; s; B; }` and `for (; c; s) { A; B; }` run `A; B;
s; c` per iteration. The swap of `s` and `B` is checked on HighVariables:
- `s` is register arithmetic (`INT_ADD`, `INT_SUB`, `PTRADD`, `PTRSUB`,
  `INT_MULT`, shifts, `INT_AND`/`OR`/`XOR`): no load, store, call or division,
  so it cannot fault and sees no memory. It reads `v`'s MULTIEQUAL output
  directly; every other operand is a constant or an explicit register
  variable. Neither `v` nor `s`'s output is address-tied or persistent;
- `s`'s block sits in no loop nested in this one, so it runs once per
  iteration; it dominates `L`, since its output is `L`'s input to the
  MULTIEQUAL;
- `B` is the ops after `s` in its block and every block reachable from there
  without passing `H`: each of its edges stays in the loop except `L`'s exit,
  no block of it ends the function, and no edge from outside the loop enters
  it. So `B` leaves the iteration only through `L`, where both forms have run
  `s` once (a `continue`, a jump to `L`, comes after `s`; a `for`'s
  `continue` runs the update the body no longer prints);
- no op of `B` writes `v`'s HighVariable or that of an operand of `s`, and none
  reads `v`'s HighVariable except the loop test reading `s`'s output. Every
  reader of `s`'s output is the MULTIEQUAL, the loop test, or an op outside the
  loop (reached through `L`'s exit, after the update in both forms).

Statements in `A` that leave the loop do so before `s` in both forms.

The statement that sets the entry value `e` prints as the initializer when it
is in `E`, `E` flows only to `H`, `E`'s leaf is the statement list entry right
in front of the loop, and the statement is either the last one `E` prints or a
`COPY`/register arithmetic of constants and register variables that no later
op of `E` reads (through `v`'s HighVariable) or overwrites (its own or an
operand's). The statements after it print first, then the `for`.

*Wide shapes* (`option forstep wide`, the default, and `on`). Three shapes the
rules above refuse are exact too:
- *`B` reads `s`'s output.* ARM's pre-indexed load (`ldrb r3, [r2, #1]!`)
  makes the source's `for (; p != e; p++) if (p[1]) ...` come out as `while (p
  != e) { p = &p[1]; if (*p) ...; }`. Every op of `B` that reads `s`'s output
  `t` prints `s`'s expression instead of the variable (`*p` prints `p[1]`): in
  the `for` form the variable still holds `s`'s input there, `s`'s other
  operands are unchanged (no op of `B` writes them), and `s` cannot fault, so
  the expression has `t`'s value. A MULTIEQUAL or INDIRECT reader refuses (it
  has no expression to print). Reads in the loop test print the variable, which
  holds `t` once the update has run.
- *The step goes through a temporary.* gcc on x86-64 often computes the next
  value into another register and copies it back at the latch, `t = i + 1;
  sink(i); i = t;`, because the body still reads the old value after the step.
  When the latch input is `COPY(t)`, `t` is an explicit register value whose
  only readers are the `COPY` and the loop test (which `looptest` prints as the
  variable), and `t`'s defining op is a step as above, the plan prints `i =
  <step expression>` as the update and leaves out both statements. The rules
  for `B` start after the `COPY`; between the step and the `COPY` (the ops after
  the step in its block, the blocks it reaches without passing the `COPY`'s
  block or `H`, and the `COPY`'s block up to the `COPY`) no op writes the
  variable or an operand of the step, so the update at the end computes `t`'s
  value. The step dominates the `COPY` and the `COPY` dominates `L`, so every
  path that reaches `L` runs both; a path that leaves the loop in between
  leaves with the variable unchanged in both forms.
- *An exit follows the step.* An edge from `B` out of the loop, or a block of
  `B` that ends the function, is allowed when nothing reachable from the edge's
  target reads `v`'s HighVariable (a block ending the function inside the loop
  is checked by the rules for `B`, its reads of `t` printing `s`'s expression).
  The exit then runs with the variable unstepped in the `for` form and stepped
  in the binary, which nothing after it can tell apart: `while (i < n) { i++;
  if (pick(n)) return i; sink(); }` prints `for (; i < n; i = i + 1) { if
  (pick(n)) return i + 1; sink(); }`.

`option forstep mid` prints `for` only when `B` prints a statement (the step
was scheduled ahead of the rest of the body) and none of the wide shapes is
needed; `wide` (the default) adds them; `on` also prints `for` when `s` is
already the last statement, which scores the same on the decbench corpus and
also rewrites source `while` loops whose step comes last; `off` prints every
such loop `while (c)`. The plan applies to the C do-while form only.

### testsink — a latch the exit test was scheduled in front of

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_testsink.rs
(ActionTestSink)`, `option testsink`. An optimizing compiler often schedules a
bottom-tested loop's exit test before the latch's own work: the block `T` that
ends in the test branches out of the loop to `E` or into a latch block `L` that
only computes the next iteration's values (a reload of a global a call may have
changed, a step) and jumps back to the header `H`. Register allocation does the
same when it computes a variable's next value early and copies it into place on
the back edge: copy propagation empties `L`, but upstream's immediate-COPY rule
keeps the block until merging, and the merge puts the COPY back in it. Either
way the structurer sees no bottom test and prints
`while( true ) { B; if (C) break; S; }`, so `looptest` never sees the loop.

The action runs after variable merging, right before `ActionLateDoNothing`, when
the latch's statements (its own ops and the merge's COPYs) are final, and moves
every op of `L` but a trailing `BRANCH` to the end of `T`, ahead of the
`CBRANCH`. `L` is then empty; it is marked delayed-do-nothing, the late
do-nothing pass removes it, the header MULTIEQUAL's input from `L` becomes the
one from `T`, and `ActionBlockStructure` finds the bottom test:
`do { B; S; } while (!C);`, which `looptest` may then print top-tested.

*Pattern:* `L` has one in edge, from `T`, and one out edge, a reducible back edge
to `H`; `T` ends in a `CBRANCH` whose other target `E` is none of `L`, `H`, `T`.
A loop whose header also leaves it (`H` != `T` with an out edge outside the
natural loop of `L`) is left alone: it prints `while (c) { ...; if (C) break;
S; }` with the latch statements as the source's. So is a loop whose test block
is its header and prints nothing but the test (`T` == `H`): that is
`while (c) { S }`, whose whole body is the latch. Unoptimized functions
(`p3_dataflow/kuna_unoptimized.rs`) are left alone too.

*Exactness.* The printed program reads each HighVariable as a variable, so the
move is checked on HighVariables:
- each moved op writes a variable held in a register or temporary (register
  or unique space; not address-tied, persistent or volatile) and has no other
  effect, and cannot
  fault: no load, store, call, user op, `MULTIEQUAL`/`INDIRECT`, or division
  by anything but a nonzero constant; an input in memory must be a global
  inside an allocated section of the load image (so a memory-mapped register
  is never read an extra time);
- on the loop path every statement keeps its order, and evaluating the test
  writes nothing, so the moved ops read the values they read before;
- no variable a moved op writes is read on the exit path before it is written
  again: the reads of its member varnodes, followed through the expressions
  printed inline to where they print, are searched forward from `E` block by
  block (a read before or at a write in a block, since an op such as an
  INDIRECT or `x = x + 1` reads before it writes, or a MULTIEQUAL input on an
  edge out of a block not yet written, refuses), and a MULTIEQUAL in `E`
  reading it on the edge from `T` refuses. A search that gets back to `T` or
  `L` refuses too: `E` is then still inside a loop through `T` (the bottom test
  of an inner loop whose other edge is that loop's back edge), so the moved ops
  would run again on that path and read what they wrote. Only a temporary that
  the moved ops alone write and read is exempt;
- the test's expression tree reads none of those variables, except through a
  subtree whose root is the input of a moved `COPY` that no later moved op
  overwrites: the test then reads the `COPY`'s output, which holds the same
  value (`if (n <= (int)(i + 1)) break; i += 1;` becomes `i += 1; } while
  ((int)i < n)`). Every inline expression between the `CBRANCH` and that root
  must have one reader, so no other statement sees the change;
- a test that calls or stores keeps its latch when a moved op, or an expression
  it prints inline, reads memory.

A latch that loads the next element (software pipelining: `if (!p) break; v =
p->val;`) is refused by the load rule: the load may fault on the exit path.

### testsink step — a latch that tests the counter before its step

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_teststep.rs
(ActionTestStep)`, `option testsink step` (the default). A compiler often tests
a loop counter against its bound before the latch steps it: x86 `sub $1, %ebx;
jae` branches on the borrow of the decrement, which reads the count before the
step, and `cmp %rdi, %rcx; lea -1(%rcx), %rcx; jne` compares before the address
arithmetic. The latch then holds `f = x != b; x' = x + k; if (f) goto H`, where
`x` is what the header MULTIEQUAL carries and `x'` what it carries into the next
iteration. Once merging puts `x` and `x'` in one variable, the test reads that
variable before its step, so it prints as a flag
(`v2 = v1 != 0; v1 -= 1; } while (v2);`) and `looptest` declines the loop
("condition reads a body value").

The action runs right before `ActionAssignHigh`, on SSA form, and rewrites the
test to read the stepped value: `x != b` becomes `x' != b + k`, placed just
ahead of the `CBRANCH`. Merging then finds the test reads the variable after its
step and marks it implied, the loop prints `v1 -= 1; } while (v1 != -1);`, and
`looptest` may print it top-tested (`v1 = 0x1f; while (v1 != -1) { ... }` for
`for (i = 31; i >= 0; i--)`).

*Pattern:* the `CBRANCH` ends a block `L` that is a predecessor of a block `H`;
its condition is an `INT_EQUAL` or `INT_NOTEQUAL` in `L`, read only by the
branch, of a value `x` and a bound `b`. `x` is the output of a MULTIEQUAL of `H`,
directly or through `COPY`, `INDIRECT` or its low `SUBPIECE`; that MULTIEQUAL
reads, on the edge from `L`, the value `x' = x + k` (`INT_ADD`/`INT_SUB` of a
constant, or `PTRADD` with constant index and element size, defined in `L` with
`x` itself as its first input), directly or through `COPY`/`INT_ZEXT`/`INT_SEXT`.
`b` is a constant or a value defined outside the natural loop of the back edge
`L -> H` (a function input that is not in memory, or an op in a block outside the
loop); neither `x` nor `x'` is in memory. Only a loop whose sole exit is the
test in `L` is rewritten: a count tested before its step in a loop that also
breaks or returns is mostly the source's own `t-- == 0` timeout
(`while (!ready()) if (t-- == 0) return -1;`), which the flag spells as written.
Unoptimized functions are left alone.

*Exactness.* `x'` is `x + k` in the varnode's width, and adding `k` modulo 2^w is
a bijection, so `x == b` holds exactly when `x + k == b + k`. The new bound is
`b + k` folded when `b` is a constant, else a new `INT_ADD` (or `PTRADD` with the
step's own index and size) of `b` ahead of the test. The test op moves within
`L` to just before the branch: it was the branch's only reader, and both of its
new inputs are defined earlier in `L` or outside the loop, so every path
computes the same branch condition from the same values. Nothing but the
condition changes: no op is added to a path that did not run it before except
the pure, non-faulting `INT_ADD`/`PTRADD` of the bound.

### volatileshape — device registers are memory to the shaping passes

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_volatileshape.rs`,
`option volatileshape` (default on). Heritage rewrites every access to a
volatile range (a Cortex-M firmware's peripheral and system regions, the DOS
PC memory map, `--assert volatile`, `--svd`) as a `CALLOTHER` of the
`read_volatile` / `write_volatile` built-ins. The printer shows them as the
read of a global and an assignment to it, but a pass that classifies a block's
ops by opcode saw a call, and a register write as a call with no result.
`shape_code` gives such a pass the opcode it should read: `LOAD` for a volatile
read, `STORE` for a volatile write; `is_call` is `PcodeOp::is_call` without
them. The readers:

- the `tailform` model's features (`kuna_tailform/features.rs`): a register
  write is an assignment and can be the part's last statement; a register read
  in a test is the global it prints as (a leaf of the condition, `truthy` when
  tested alone);
- `returndup auto`'s merged-value returns (`kuna_retshape.rs (arm_returns)`):
  an arm that writes a register keeps the merge. An arm that writes an
  ordinary global leaves a `MULTIEQUAL` of that global at the join, which
  `value_tail` refuses; a volatile global is not heritaged and leaves none, so
  `arm_writes_volatile` looks for the write in the blocks of one out-edge that
  run into the join's in-edges, walking back to the nearest branch. The limit
  test of `guardfold` reads a register like a global;
- `errtail`'s test-only guard block and `exitjoin`'s guard path (`has_effect`):
  a register read is no call, a register write is a store;
- condition folding (`kuna_condfold.rs`, the shape score and the printed comma
  chain) and upstream's `BlockBasic::isComplex` for the short-circuit rule
  (`funcdata_block.rs (Funcdata::bb_is_complex)`): a register read is a
  calculation, a register write a store, both printed as plain expressions;
- tail duplication (`crossjumprevert`, `kuna_taildup.rs`): an access is
  duplicated like the global read or assignment it prints as, counting neither
  against the call budget nor as a store (each path still runs its own copy
  once);
- the unoptimized-function passes `kuna_o0select.rs (stores)` and
  `kuna_o0returns.rs (statement_only)`.

`iteregion` keeps refusing a register read as a `?:` arm: device-register
selects are written as `if`/`else` in firmware sources.

*Exactness.* Only which printed form a pass picks changes. None of these
readers moves, drops, merges or re-evaluates an op: a fold into a condition
keeps statement order, and a split return copies only the return. A
duplicated tail is the one place an access is copied: the copies sit on
disjoint paths, so every path still makes the access once. The passes that
move or skip statements (`looptest`, `loopinit`, `testsink`, `latchjoin`,
`tailmerge`, `storesink`, `truthselect`, the call-tail and error-tail node
splits) and `guardfold`'s statement fold (`pure_lead`) keep testing the
opcode, so a volatile access still stops them. A function without a volatile
access prints the same.

### headsink — a loop's first statement computed before the loop and in the latch

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_headsink.rs
(ActionHeadSink)`, `option headsink`. An optimizing compiler software-pipelines
a loop's first statement, typically the load of the next element: it computes the
value once in front of the loop and again at the end of every iteration, after
the exit test, so the header reads it from a register. The structurer then
prints `V = E0; while( true ) { B; if (C) break; V = E; }` for a loop the source
wrote as `while (true) { V = E; B; if (C) break; }`, and neither `testsink`
(the latch loads) nor `looptest` applies.

The action runs after variable merging, right before `testsink`. For a header
`H` with exactly two in edges, the entry edge from a block `P` outside the loop
whose only out edge it is and a reducible back edge from a latch `L` whose only
out edge it is, it takes `L`'s last statement `V = E` (the op before a trailing
`BRANCH` and the ops of the expression it prints inline, all in `L`), deletes the
definition of `V` that reaches `H` from `P` with its inline expression, moves
`L`'s statement to the top of `H` after its phis, and makes the readers of `V`'s
phi in `H` read the moved statement's output. It repeats on `L`'s new last
statement. An emptied `L` is marked delayed-do-nothing, the late do-nothing
pass removes it, and the loop prints `do { V = E; B; } while (!C);`; `testsink`
may then move `L`'s remaining statements ahead of the test, and `looptest` may
print the loop top-tested.

*Pattern:* `V` is held in a register (register or unique space; not
address-tied, persistent or volatile) and is explicit; the expression has no
call, store, user op, `NEW`, `MULTIEQUAL` or `INDIRECT`; `V`'s two definitions
are read only by the phi in `H` (`P`'s one sits in `P`). When `H` itself
exits, the loop was `V = E0; while (C) { B; V = E; }` and now prints
`while (V = E, C) { B; }`, the source's `while ((c = *p))` idiom. Unoptimized
functions are left alone.

*Exactness.* Write `n(q)` for the value of a variable `q` the expression reads
at the top of `H`: `q` itself when it is defined outside the loop, otherwise
the output of `H`'s phi whose back-edge input is `q` (none refuses); `e(q)` is
the same phi's entry input (or `q`).
- Back edge: nothing runs between the end of `L` and the top of `H`, so the
  moved expression, reading `n(q)`, computes what it computed at the end of
  `L`. The ops `L` keeps after the expression's first op write no memory when
  the expression reads memory (a load or a variable in memory), so a load
  reads the same bytes.
- Entry edge: the expression with each `q` replaced by `e(q)` is the
  definition `P` makes, operation by operation through copy chains (same
  opcode, size, load space and constants, equal leaves after copies), so it
  computes the same value; when the expression reads memory every op of the
  entry definition sits in `P` and no op of `P` after the first of them writes
  memory (a store, call, user op, `INDIRECT`, or a write to a memory-held
  variable). Otherwise the definition is a constant `K` and the expression on
  entry, with every `e(q)` a constant through plain arithmetic, loads bytes of
  a read-only range of the image that hold `K` (the compiler folded the first
  iteration's load of a `const` table).
- Nothing between the entry definition and `H` reads `V` (only the phi reads
  it), so deleting it changes no read.

So `V` holds the same value at the top of `H` on both edges as the phi gave
it, and every other statement runs in the same order on every path. A load runs
on the paths it ran on before, at the same address, except a constant-folded
first load, which reads read-only image bytes. A latch that calls is left
alone: its `INDIRECT`s would have to be rethreaded through the header.

### returndup — the whole-block duplicator (angr `ReturnDuplicatorHigh`)

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_returndup.rs
(ActionReturnDup)` is the whole-block gotoless return duplicator: every
shared bare-epilogue RETURN block passing the splittable filter *and* whose
whole return value resolves to a constant (`funcdata_block.rs
(Funcdata::returndup_is_const_ret)` — a literal, COPY chain, or
phi-of-constants; never a free variable) is split into per-predecessor
returns, capped at `kuna_returndup.rs (MAX_RETURNDUP_INEDGES)` = 16 /
`(MAX_RETURNDUP_SPLITS)` = 64. It exists to break `rule_block_or`'s
comma-folded guard merges (`if ((A||B) && (v=f(..), C)) …` with one trailing
return) back into the source's early-return guards.

**History — shipped, reverted, and re-shipped.** DIV-18 first made it a
default and it was **reverted the same cycle**: the decbench re-run measured
the then-*unselective* version (which also split `return <variable>`
epilogues) firing 21,768 times across 550 binaries and regressing the
aggregate GED-perfect count by ~976. On a majority of shared epilogues the
*source* used the merged form, so broad duplication was churn, not recovery.
The const-return gate (`returndup_is_const_ret`) was added afterwards and
drops the over-eager variable-return splits, which is what the −976 figure
had been measuring. Re-ablated with the gate in place over 536 decbench
slices / 52,862 functions — the same binary in both arms, the 46,005
functions the pass never touches scoring identically — the selective pass is
**+417 GED-perfect and −7,756 aggregate GED** (608 perfects created against
191 destroyed), net-positive in every one of nine partitions tested (split
count, void versus value return, distinct return values, return count,
presence of a `switch`, all-returns-identical, body size, project, opt
level). **DIV-54 therefore makes it a default again, superseding the DIV-18
revert.** One subpopulation is net-negative — a split that de-structures a
loop, so a `for` header becomes `while( true )` plus an early return (321
firings, −257 GED). A gate declining a shared RETURN whose predecessor sits
on a CFG cycle was built and scored at **+2 GED-perfect / −209 aggregate
GED** and was *not* kept: the predicate is far broader than the cell it
targets and eats into the profitable loop firings that pay for it.

The pass stays a per-run runtime choice (`option returndup off` restores the
merged upstream shape byte for byte) precisely because the merged and
split forms compile to the *same* object code, so nothing in the binary
distinguishes them. Its per-edge narrowings — `earlyreturn` (DIV-23) and
`switchreturn` (DIV-25) — remain separate options: they reach the mixed
const/variable diamonds this whole-block gate rejects outright.

A shared RETURN that a jump-table switch reaches only through its case arms
stays shared when the table recovered neither a default target
(`JumpTable::get_default_block` is -1) nor a range guard on its index
(`jumptable.rs (JumpTable::kuna_guard_count)` is 0, as for a stated
`override jumptable`). C lets a selector value that matches no `case` leave
the `switch`, so the printed function needs that return after it; splitting
it into the arms would let a non-void function fall off its end. Both
`returndup` and the per-edge peel that `earlyreturn` and `switchreturn` share
decline such a block (`funcdata_block.rs
(Funcdata::returndup_switch_implicit_exit)`). A guarded table sends
out-of-range values through the guard edge, and a recovered default arm
covers them, so both keep the per-case returns.

### returndup calls — one call per path for a cross-jumped call tail

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_returndupcalls.rs
(ActionReturnDupCalls)` runs in the `returnsplit` group right after
`returndup`, only at the value `option returndup calls` (not a default). gcc
`-Os` cross-jumps the tails of paths that end in the same call: each path sets
the arguments and jumps to one `call f; ...; ret` block, so the call reads
MULTIEQUALs and prints as `if (c) { a = b; k = 2; } return f(a, k);`. The pass
splits such a block once per predecessor with
`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::node_split_calls)`, the `node_split` clone with CALL and INDIRECT
cloning enabled: each cloned call gets its own copy of the original call spec
(`FuncCallSpecs::clone_for_split_call`, a fresh fspec handle), and a cloned
INDIRECT's iop input names the cloned call. Both this split and `errtail`
keep the recovered argument locations and any required zero extensions.
For example, if the caller passes the low 16 bits of a product, each path
must truncate the product before C promotes it. Each path prints its own call:
`if (c) return f(b, 2); return f(a, 1);`.

A block qualifies when it has no successors, two to four distinct
predecessors, at most 16 ops, exactly one direct CALL, an argument of that call
computed (within the block) from a MULTIEQUAL, and no INDIRECT that still
creates the call's output (prototype recovery has not settled the output yet;
a later fullloop pass retries). Each predecessor runs exactly one copy, so the
split preserves behaviour. It is a value of `returndup` rather than its
default because the source often wrote the merged form as a ternary argument
(`lua_pushstring(L, isint ? "integer" : "float")`), and the binary cannot tell
the two apart.

### tailmerge — one call for a tail call the compiler copied per path

gcc `-O2` copies a function's final call into every block that reaches it, so
`lock(p); if (a) f(p); else if (b) g(p); unlock(p);` compiles to three blocks
that each end in `jmp unlock`. Each copy is its own exit, and the structurer
printed `if (a) { f(p); unlock(p); return; }` and so on, one early return per
copy. `decompiler/crates/kuna-decomp/src/p8_structure/kuna_tailmerge.rs
(ActionTailMerge)` (`option tailmerge`, default `on`) joins the copies before
anything else sees them. It runs once in the start group, after
`chkstkdarwin` and before `ActionNormalizeSetup`, `ActionExtraPopSetup` and
`ActionFuncLink`, on the raw p-code (heritage pass 0): a call there has only
its fspec input, and the flow has left a recovered tail call as a block ending
in a direct `CALL` whose one successor holds only the `RETURN` planted at the
same address. Sites with the same callee and the same constant `RETURN` inputs
(no inline, inject or no-return callee) form a group. The `RETURN` block of the
lowest-addressed site takes its own `CALL` at its head; every other site's
`CALL` and `RETURN` are destroyed, its call spec removed, and its block's edge
moved to that `RETURN` block, whose orphaned copies the unreachable sweep
removes. Heritage then joins each argument register at the new merge point
with a MULTIEQUAL, so the paths meet before one call: `if (a) f(p); else if
(b) g(p); unlock(p);`. The same `jmp` runs on whatever state reaches it, so
the program is unchanged. The removed sites' `tail-call` warnings are dropped
(`Funcdata::kuna_drop_tail_call_warning`, and `drain_pipeline_comments` for
the ones flow already published), so the merged call carries one.

The binary cannot say whether the source wrote one call after the join or one
in each branch, but the arguments are strong evidence: a source that passes
different arguments on each path (`if (c) report(p, 1); else report(q, 7);`)
almost always wrote the calls apart. So under `on`,
`kuna_tailmerge.rs (ActionTailMergeSplit)` revisits each merged call in the
`returnsplit` group, after `returndup calls`, once prototype recovery has
settled its inputs (its call spec has no input trial left to score, and every
input's space has been heritaged; an INDIRECT in the block that creates what a
void callee leaves in a return register does not hold it back). An argument that is a MULTIEQUAL of the join
is first compared with the MULTIEQUALs of globals in the same block: when, edge
by edge, its input is the global's input or one is a COPY of the other, the
argument is that global's value at the join and the call reads the global
instead (`if (!table) table = make(8); add(v, table);`). When the call still
reads (directly or through at most four in-block ops) a MULTIEQUAL that is not
a global's value, the callee goes into the function's overrides
(`Override::set_tail_merge_apart`) and the function restarts; on the re-flow
`ActionTailMerge` skips that callee, so its copies print exactly as under
`off`. Every merged call settled at that point is checked before the restart,
so the callees to keep apart share one restart of the function's budget of
eight.

A join the check cannot read is kept apart the same way: one with more than
16 predecessors, another call or a branch, or an argument whose chain of
in-block ops runs deeper than four or past 48 ops, or reaches a Varnode
heritage never wrote. The merge stays only where every path is shown to pass
the same arguments, since a merged variadic call there keeps only the
arguments its trials agree on and drops those only some paths pass (bash
`print_redirection`'s `cprintf ("%d<&%d", ...)`). The check counts only the
ops it follows back from the call, so the MULTIEQUAL and INDIRECT each global
leaves in the join cost nothing: bash `initialize_traps` updates many globals
before its no-argument tail call and keeps the merge.

A trial dropped before that check runs leaves no input to read, so it is
caught earlier. At the top of `ActionActiveParam`,
`kuna_tailmerge.rs (keep_apart_dropped_trials)` takes each merged call's
unscored input trials. For one that reads a MULTIEQUAL of the join and that
the one verdict over the join (`AncestorRealistic` from the call) fails, it
scores each incoming value as that path's own call would: `AncestorRealistic`
from that MULTIEQUAL input, read for the call, then `ancestorOpUse`. When one
path's value would be an argument and another's is unrealistic (clobbered by
an earlier call), the trial would fail on every path and the merged call
would lose the argument (`if (k) { printf(fmt, x, y + 1); return; } prep();
printf(fmt, x);` printed `__printf_chk(1,a0,a1)`). So the callee is kept
apart and the function restarts at once. A path whose value is the
function's own untouched input never counts as dropping it: the verdict over
the join already takes such a value as realistic (`if (a) f(); unlock(p);`
stays one call). At a variadic call that path counts as passing it when
`ancestorOpUse` accepts the declared input, as `kuna_varargforward.rs` does for
one call: `if (k) { fprintf(f, fmt, x); return; } prep(); fprintf(f, fmt);`
keeps `x`, and a `printf` keeps the double it was handed in `xmm0`. `all`
skips both checks and keeps every merge, with that loss.
`tests/stages/kuna-tailmerge.xml` decompiles a three-copy unlock, two calls
with different arguments and a lazily created global under each value, ten
callees kept apart in one restart, eighteen variadic copies behind a wide
join, a variadic argument only one path passes, a no-argument call behind
sixteen global updates, a function declared to return what its void tail
callee leaves in `rax`, an unlock one path reaches with its input untouched,
and two variadic calls only one path hands a declared input.

### orchain — the split that must not happen (decbench)

`returndup` is right about a *guard clause* and wrong about the *operand chain
of a short-circuit expression*, and the two are the same CFG up to one
question: do the predecessors of the shared epilogue still need to share it?
`rule_block_or` (§8.1) fuses `bl -> {orblock, clauseblock}` with
`orblock -> {clauseblock, X}`, and the fold's entire precondition is that
**shared out-target**. Give each predecessor a private return and there is
nothing left to match — and because `ActionReturnDup` runs in fullloop's
`returnsplit` group while `collapse_conditions` runs later, the fold is lost
for good. One source `return a || (b && (c || d));` then prints as four
constant-return guards plus a trailing return (`iproute2 ip::sci_complete`,
GED 21 against 0 for the merged form), and `iteboolean` never sees the 0/1
select diamond either.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_orchain.rs
(shortcircuit_shared_targets)` is the gate for exactly that shape, and it is a
gate on the pass above rather than a pass of its own. It replays
`collapse_conditions` read-only on the **bblocks** CFG before the first split,
mirroring `ruleBlockOr`'s own admission test rather than approximating it: a
condition node starts as one two-out basic block, and two nodes fuse when the
sibling has exactly one in-edge, has two out-edges, is not a switch block, is
not `BlockBasic::isComplex` (the same `funcdata_block.rs
(Funcdata::bb_is_complex)` verdict the rule reads), and shares one out-target
with the head, whose other target is not the head. Each fuse records the
shared target and rewrites the head's out-targets, so a chain collapses
inside-out as the real fixpoint does. Three upstream tests are omitted because
they cannot hold at this point in the schedule: no goto has been elected yet
(`select_goto` runs after `collapse_conditions`), and a back edge into a
single-in-edge block would make that block unreachable from the entry. The
predicate then also protects a block joining two or more **single-exit arms
that are themselves recorded fold targets** — before the constants are
propagated into the epilogue phi, a chain's arms are one bare `v = K` block
each and the RETURN sits one edge further on, which is the graph the *first*
`returndup` invocation of the fullloop sees. `returndup_apply` declines the
whole function's splits when any of its own candidates is a recorded target,
which is the counterfactual the corpus measurement priced.

**Measurement.** DIV-54 flipped `returndup` on evidence from O2 and
O2-noinline only. Extended to all three levels (795 slices, 85,195 scored
functions) the pass is +640 GED-perfect corpus-wide but **-192 at -O0**, and
one sub-shape — the split that costs a short-circuit fold — carries -665 of
that O0 harm while costing +15 / +20 of the +832 the optimized levels gain.
The gate implemented here reproduces the `returndup off` body byte for byte on
94% of its firings and recognises 2,933 of the 2,951 functions the post-hoc
"a short-circuit was lost" signal marks at O0, at 126 further firings the
signal does not mark. Swept on the same corpus it is **+611 GED-perfect at O0
for -13 at O2 and -15 at O2-noinline — +583 net and -967 aggregate GED**, 781
functions moved to an exact structural match against 198 moved off, which is
92% of the post-hoc ceiling at a *smaller* optimized-level cost than the
ceiling itself. **DIV-69 makes it a default** (rather than a preset member:
`returndup` is a shipped default in every mode, and 45% of the corpus sits over
the 500 KiB `auto` threshold where a preset-only gate would never run). It is
part of `returndup` itself: the merged and split forms compile to the same
object code, and where the source did write the cascade the gate is wrong
(`coreutils factor`, GED 0 → 12), which `option returndup off` leaves merged as
upstream does.
`docs/decbench/returndup-o0-measurement.md` and
`docs/decbench/returndup-regression-triage.md` hold the corpus tables.

### rettriangle — the join of a one-block `if`

A shared constant-return block whose two predecessors are the arms of a
one-block `if` is no guard either. The condition `C` goes straight to the
return `R` or through one block `T` that is entered only from `C` and runs
into `R`; splitting `R` prints `if (c) f(); return 0;` as
`if (!c) return 0; f(); return 0;`, with one statement more and the return
written twice, where IDA and Ghidra print the `if`. The common source of the
shared block is a stack-protected function: once `stackguard` strips the canary
check, every exit reaches one bare `return 0`. With `option rettriangle on`,
`Funcdata::returndup_apply` drops such a block from its candidates
(`decompiler/crates/kuna-decomp/src/p8_structure/kuna_rettriangle.rs
(is_triangle_join)`): exactly two predecessors, one a two-way block whose other
successor is the second predecessor, which has that block as its only
predecessor and `R` as its only successor. Every other candidate of the
function still splits, so the option can only make `returndup` fire less, and
it is inert with `returndup off`.

The same shape is also a source guard clause, `if (!ok) return 0; ...;
return 0;`, which the option prints as `if (ok) { ... } return 0;`, so the binary
cannot tell the two apart. Over a decbench sample (12 projects, 126 slices,
`scripts.decbench.optsweep`) it moves O0 GED 31,382 → 31,219 and GED-perfect
+56 (64 functions to a perfect match, 8 off, McNemar z = +6.6), and O2 GED
69,032 → 69,092 with GED-perfect +1; most of the O2 cost is in tar's pax
decoders, whose source is the one-block `if` the option prints. Because the
O2 aggregate rises, the option ships off and is a member of the `aggressive`
preset, which `--mode auto` selects under 500 KiB.
`tests/stages/kuna-rettriangle.xml` decompiles gcc -O0 functions with the
default and with the option on, and
`kuna-cli/tests/rettriangle_round_trip.rs` compiles the printed C of gcc
-O0/-O2 and clang -O0 builds beside the source and checks each function
returns and calls what the source does.

### exitjoin — one return for a loop's exits

A loop whose exits all reach one `return` structures as a loop with a
condition or a `break`, followed by the return. When an exit reaches a return
block of its own, the structurer folds that block into the loop as
`if (c) return;`: the loop has no exit left, prints as `while( true )`, and a
rotated loop's guard skip path no longer meets the loop's exit, so `looptest`
cannot drop the guard. gcc -O2 gives `while (len--) { ... }` one epilogue
that the guard `if (len == 0)` and both copies of the latch test reach, and
`returndup` splits it into three; gcc also emits a `ret` of its own for a null
test it makes before the prologue, and copies a small epilogue per path.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_exitjoin.rs` (option
`exitjoin`, default `on`) takes the loops whose exits all end the function:
the strongly connected components of the block graph (`Loops::new`, Tarjan's
walk from the entry) with a cycle and no edge to a block that has a
successor. An edge into a return block belongs to such a loop when it leaves
the loop or comes from one of its guards (`Loops::edge_loop`). A guard
repeats a rotated loop's test: it is a two-way block on no cycle whose other
arm runs into the loop through at most four blocks of one entry and one exit
that neither call nor store, at a block that does not itself return what the
guard returns (`Loops::guarded_loop`). A test in front of a call or a store is
the source's own `if (!p) return;`, and a loop that tests at its head the way
its guard does has no rotated test for the guard to repeat; taking either for
a guard turns the early return into an `if` around the rest of the function. An edge out of a loop with any other exit is left
alone: the return block would compete with that exit for the loop's follow,
and the other exit would print as a `goto`.

`keep` (and `on`) changes what the return duplicators split. For a shared
return block, `kept_preds` takes the edges of one loop, partitions them by
the value each returns (the edge's input of the return block's MULTIEQUAL, or
the one value the RETURN reads) and keeps the largest set that holds a loop
exit, when it has two or more edges. `Funcdata::returndup_apply` (`returndup`,
`retshape`) and `Funcdata::const_return_peel` (`earlyreturn`, `switchreturn`)
split every other edge and leave the kept ones on the original block, so the
loop's exits and its guard still meet there. The duplicators only decline a
split, so the program is unchanged.

`on` also runs `ActionExitJoin`, once per function in the `returnsplit` group
before `ActionReturnSplit`, after the main loop has simplified the return
blocks. It joins two return blocks one loop's exits or guards reach when each
holds a RETURN with no halt type after nothing but COPYs, both RETURNs read the
same values (one varnode, or equal constants), each COPY writes storage no
other COPY of its block writes and is read by no op, the two blocks write the
same storage, and no block is a predecessor of both. The second block's
in-edges move to the first (`BlockGraph::switch_edge`), and for each COPY
whose input differs between the two blocks (heritage's `glob = glob` return
copies of a global the paths last wrote differently, two versions of one
storage) a MULTIEQUAL at the head of the kept block merges the inputs, the
moved edges' slots taking the dropped block's input, and the COPY reads it.
A kept block takes every other block that joins it in one step: all their
in-edges move first, no two of them sharing a predecessor, and each MULTIEQUAL
is then built once with an input per edge of the kept block, a joined block
whose input does not differ giving the kept block's own. Joined pair by pair,
the first pair's MULTIEQUAL had no input for the edges the second pair moved
in; a path lost its store, or `ActionReturnSplit` read the missing input and
the decompile failed (`tests/stages/kuna-exitjoin-three.xml`).
A volatile location is never merged this way: the printed C can show the
merged COPY as a store of the value the global already holds, which only a
volatile (memory-mapped) location could observe.
The dropped block is then unreachable and `remove_unreachable_blocks` deletes
it. Each path runs the same COPYs and returns the same values as before: a
value the RETURN reads is one varnode whose definition dominated every
predecessor of the block that read it, and a merged COPY input is, on each
edge, the varnode that path copied before. Blocks the `returndup auto` record
placed (`kuna_o0returns::recorded`) are skipped by both halves. A function
whose blocks were joined carries the header slug `exit-joined`.

`tests/stages/kuna-exitjoin.xml` pins gcc -O2 x86-64 `emit` (one epilogue
for a guard and two latch tests), `walk` (a null test that returns before the
prologue, joined with a MULTIEQUAL for a global's return copy) and `drain`
(an epilogue gcc copied for a retry exit) under the default, `keep` and `off`.
`kuna-cli/tests/exitjoin_round_trip.rs` compiles the printed C of the same
three functions under each value with gcc and clang at -O0 and -O2 and checks
the calls and state they leave against the source. On the decbench corpus,
against the build before the option, the default makes 15 functions
GED-perfect and loses 6;
171 functions move closer and 116 further, a summed GED change of -184.
The losses are early returns: a source `if (!p) return 0;` in front of a loop
whose guard shares its return block can print as `if (p) { ... }` around the
loop instead. Three phi joins print a redundant `glob = v` after the loop,
storing the value the global already holds.

### exitthread — a loop exit sent past the code after the loop

When the state on one exit of a loop already decides the test that follows
the loop, gcc's jump threading sends that exit straight to where the test
would go: past it (gzip's `fill_inbuf`, `do { ... if (len == 0) break; ... }
while (insize < N); if (insize == 0) { ... }`, whose `insize < N` exit cannot
see `insize == 0`), or into a copy of the code after the loop that it gives
that exit alone (cronie's `cron_pclose`, whose `pid == -1` exit runs its own
`sigprocmask(..); pids[fd] = 0; return -1;`). The loop then has two exits,
and one prints as an `if (c) { ...; return v; }` or a `goto` inside it, the
code after the loop twice.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_exitthread.rs` (option
`exitthread`, default `on`) runs once per function in the `returnsplit` group,
right after `exitjoin`. It takes the loops as `exitjoin` does (strongly
connected components, `Loops::new`), and tries each of a loop's exit targets
`H` in turn, skipping one whose path ends within four blocks at a call that
does not return. Every other exit `X -> T` of the loop, except such a
no-return one, must be provably the same program when moved to `X -> H`, or
none moves for that `H`; then the loop leaves on one block and prints its tests
as its condition or `break`s with the code after it once. At most eight edges
move in a function, one at a time, each planned on the graph the last left.

The proof walks `H` from `X` (`plan`):

- each MULTIEQUAL of `H` takes the value its storage holds at the end of `X`
  (its input of `T`'s MULTIEQUAL over that storage, else the last write on `X`'s
  dominator chain; a write of part of the storage gives none);
- a two-way branch on the walk must be decided by the facts on `X -> T` -- the
  conditions of the edges on `X`'s dominator chain and of `X`'s own branch, with
  equal values substituted (`latchthread`'s `implied`) or by the ranges their
  comparisons against constants put on a value -- and the walk must decide at
  least one;
- the walk ends at `T` itself having met no effect, each MULTIEQUAL of `T`
  getting the value `X` gave it; or `T` heads a copy (`T` and the blocks only
  it enters, up to a return or a join `J`): the copy is walked from `X` first,
  recording each call, store, load and write of memory with its input values,
  and the walk from `H` must meet the same ones in the same order (same
  callee or space, equal inputs; an output or an INDIRECT on the same storage
  from the same value stands for the copy's), then reach `J` with every
  MULTIEQUAL of `J` getting equal values from both, or return the same values.

Moving the edge cannot strand a read (`validate`). The dominator tree of the
rerouted graph is computed (Cooper, Harvey and Kennedy), and every read in a
block `H` reaches must have its definition dominate it, and a value in memory
(a global or an address-tied local, whose versions cannot overlap) defined
above `H` must be the version `X` leaves. A read `H` dominates may instead take
a new MULTIEQUAL in `H` joining the value with the one its storage holds at the
end of `X` (`fill_inbuf`'s `insize`, which the latch rewrote). A MULTIEQUAL's
read on an in-edge from a block `H` does not reach is on no new path.

The rerouted path runs `H`'s ops instead of `T`'s: they are pure but for
effects equal one for one to the copy's, in the same order and on the same
values, and their result reaches `T`, `J` or a return with the state `X`
handed `T`. Functions `kuna_unoptimized` calls unoptimized or that keep a frame
pointer are left alone (no compiler threads their exits).

A compiler that simplified the code after the loop with what its remaining
exits know (a strcmp-like `if ((*l == 0 || *l == u) && ...)` loses its first
conjunct) leaves a test the moved exit does not decide, and that exit stays.

`tests/stages/kuna-exitthread.xml` pins gcc -O2 x86-64 `fill` (the latch exit
moves to the test after the loop, with a new MULTIEQUAL for the global it
reads) and `reap` (the `pid == -1` exit's copy of the code after the loop is
matched call for call and store for store) under the default and `off`,
with clang -O2 `recv_pkt`, whose failure exit is decided by a call's result
left in the return register and whose return block's MULTIEQUAL takes a new
value on the input after the moved one.
`kuna-cli/tests/exitthread_round_trip.rs` compiles the printed C of four
functions (`readahead`, `pump`, `reap`, `fill`) under each value with gcc and
clang at -O0 and -O2 and checks the return value, the calls, the globals and
the no-return exit they take against the source. On the decbench corpus,
against `exitthread off` in the same build, no function gains or loses a
structurally exact match; 20 functions move closer and 12 further, a summed
GED change of -28. The further ones keep their exit inside the loop in the
source as well (`if (c) break;` ahead of the latch test, now printed with the
code after the loop once, where the reference spells the code differently),
or are functions whose early returns now share one return block with the
loop's exit and print nested in an `if`.

### threadguard — a loop guard's skip edge back through the post-loop test

gcc rotates `for (; p; p = p->next) s += p->v; if (s == 0) fail();` into
`if (p) { s = 0; do s += p->v; while ((p = p->next)); if (s == 0) fail(); }`
and, when the guard's failure already decides the test after the loop, jumps
the skip edge straight to the block that test would reach: a sum, count or
index the loop leaves at its start value decides `s == 0`, `n > 10` or
`i > 3`. The skip path and the loop's exit then no longer meet, so `looptest`
keeps the guard ("skip path does not meet the exit") and the post-loop test
prints inside it.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_threadguard.rs` (option
`threadguard`, default `on`) runs once per optimized function in the
`returnsplit` group, before `ActionExitJoin`. For each loop (a strongly
connected component of `Loops::new`) entered at one head from one outside
block, it walks up at most four blocks of one entry and one exit to the
two-way guard `G`; `G`'s other edge `G -> T` is the skip edge. For each block
`H` the loop's head or latch exits to, `plan` moves `G -> T` to `G -> H` when
evaluating `H` on the skip edge provably reaches `T` with the same state, and
`G` is the loop's own guard:

- `is_guard` takes the test of each latch that exits to `H`, puts the head
  MULTIEQUALs' entry values in place of the loop values it reads (through the
  loop's pure ops), and requires the facts on `G -> T` to decide that the test
  leaves for `H`. A test above the loop that the loop does not repeat (an early
  `return 0` before a fixed-count scan) keeps its place. So does the guard of
  a counted loop whose latch gcc rewrote from `i < n` to `i != n` once the
  guard holds: `0 != n` is not decided by `n <= 0`;
- each MULTIEQUAL of `H` takes from `G` the zero-trip value of its latch input
  (the input from the guarded arm of the head MULTIEQUAL that value, or a COPY
  of it, belongs to), else what `T` got from `G`, else the value its storage
  holds at the end of `G`;
- every value defined in a block that dominates `H` but not `G` (the loop and
  the arm in front of it) and read where `H` dominates gets a new MULTIEQUAL in
  `H`, taking the value's zero-trip value or its storage's value at the end of
  `G` from the new edge; a value with neither stops the move. A COPY of such
  a value (the return register's copy of a sum) that takes the same value from
  the new edge reads that value's MULTIEQUAL instead of a second one, so the
  two stay one variable;
- a zero-trip value that is a constant COPY in the arm (the compiler sank
  `s = 0` below the guard) moves up into `G` ahead of its branch, when it writes
  a register or temporary: every read of it lies below the arm, so the move
  changes no value;
- the walk from `H` follows each two-way branch the facts on `G -> T` decide
  (the conditional edges on `G`'s dominator chain and `G`'s own branch, with
  the walk's values substituted; equalities, complements and ranges against
  constants), must decide at least one, holds only pure arithmetic (no load,
  store, call or division), reads only values available at the end of `G` or
  computed on the walk, stays outside the loop, and ends at `T` with every
  MULTIEQUAL of `T` getting the value `G` gave it, or at a return that returns
  and copies what `T` does.

The moved edge runs the walk, which has no effect and reads no memory, and
reaches `T` (or an equal return) with the state the skip edge handed it. A
value the new MULTIEQUALs carry that the walk does not read is read only on
paths the skip edge does not take before it enters `H` again. `T`'s slot for
`G` is removed, and reads of a value that stops dominating its uses are moved
to the new MULTIEQUAL on the graph as it was before the move. `looptest` then
sees a guard whose skip path is the loop's exit and drops it when the loop's
entry test is the guard; the start value prints before the loop:
`s = 0; while (p) { s += p->v; p = p->next; } if (s) return s; fail(); return 0;`.

The skip edge may already meet the loop's exit and differ from it only in where a
value comes from. After `head = 0; tail = &head; for (; p; p = p->next) { ...; *tail
= q; tail = &q->next; } use(head);` gcc loads `head` behind the loop, which wrote it
through a pointer, and passes the 0 it knows on the skip edge. The copy on the loop's
exit edge then kept the guard and the bottom test. Before the first move,
`kuna_skipvalue.rs (find)` looks at each block `T` entered by the guard `G` of one
loop and otherwise only by that loop, directly or through empty blocks. It takes a
MULTIEQUAL of `T` whose inputs from the loop are one value in address-tied, not
volatile memory, and requires that

- `G` is the loop's own guard, as above, and `T` is where the loop's test leaves for;
- the memory held, before the loop, the value `G` passes (`Skipped::value_before`:
  the loop head's entry input), and that value is still its last write at the end of
  `G` (`storage_at`).

The MULTIEQUAL becomes a COPY of the memory's own MULTIEQUAL in `T`, made if there is
none. Every edge hands over the value it did before and no op moves, so an empty, a
one-entry and a longer list give what they gave. A skip edge that passes another
value, memory written ahead of the guard, and any op between the loop and `T` keep the
guard. So does a value read again after a later write of the memory, such as a call
that may set a global (`kuna_skipvalue.rs (held_over_write)`): it needs a variable of
its own, and merged with the memory it would print as a store the program does not
make. `tests/stages/kuna-skipvalue.xml` pins each of these.

Over the decbench corpus (O0, O2 and O2 without inlining) the default
makes 3 more functions match their source CFG and none fewer; 49
functions move closer and 55 further (38 and 29 by source function), with the
GED sum 7 lower. 24 of the further ones are copies of one OpenSSH function
that now prints its source's `while (*string)` loop and `if (!missingvar &&
...)` test, two GED nodes from where the guarded form scored.
Instruction counts change by at most 0.1%.

`tests/stages/kuna-threadguard.xml` pins gcc -O2 x86-64 `list_sum` (a sum
before `s == 0`, whose copy for the return shares the sum's join), `list_len`
(a length before `n > 10`) and `list_find` (a search index before `i > 3`),
each guarded by `p != NULL`, under the default and `off`.
`kuna-cli/tests/threadguard_round_trip.rs` compiles the printed C of the
fixture's five list walks under each value with gcc and clang at -O0 and -O2
and checks results and the `fail` calls against the source on lists of every
length from 0 to 12.

### returndup auto — the returns an unoptimized function was written with

`returndup`, `earlyreturn`, `rettriangle` and `tailform` choose where returns go
by rules, because in optimized code the binary does not record the source's
return statements. Unoptimized code does. An unoptimizing compiler gives a
function one epilogue and compiles every `return` into code of its own: the
value is put in the return register and control jumps to the epilogue or falls
into it. `if (c) { S; } return K;` therefore has one block that sets `K`, the
epilogue itself, reached from the condition and from `S`; `if (!c) return K;
S; return K;` has two, each ending its own path; and `v = K; if (c) { S;
v = K2; } return v;` loads the frame slot once in the epilogue. Simplification
erases the difference: the value-setting blocks become empty and are removed,
and every form ends as one RETURN block with a phi over its predecessors.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_o0returns.rs (record)`
reads the raw graph at the first heritage pass, in a function the detector of
chapter 03 (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs
(is_unoptimized)`) calls unoptimized and whose only RETURN is reached from two
to 64 edges. The join is the RETURN's block, or the stack-protector check in
front of it (a two-way block whose other successor is a dead end that makes a
call). Each in-edge of the join belongs to a statement:

- a predecessor that only computes a value on its way to the join (no store,
  call or decision) is one statement for every edge that enters it, so
  `if (a || b) return 1;` is one return reached twice;
- in a function that returns a value, every other predecessor ends in a return
  of its own, unless the join computes the returned register itself (the
  `mov eax, K` or frame load in front of `leave`), in which case all its
  in-edges share that one statement;
- in a void function `return;` is a `nop` (and a jump when it is not last),
  and kuna's flow gives a `nop` no p-code. A jump-only predecessor is a
  `return;` only when a branch into it lands on the `nop` in front of it; a
  bare jump is a `break` or `goto`. Every other path is told apart by the
  instruction it lands on: the target of a branch, or for a fall-through the
  first branch target between its last instruction and the join, and a run of
  landings with no p-code between them counts as the last one. Paths that land
  on the same address share a statement.

The record is carried by the edges themselves: bits 16–30 of each edge label
hold a tag naming the statement (separately for the valued and the void
reading, since the return type is not known yet), set on the join's in-edges
and on the in-edges of value-only predecessors. When a block is removed its
in-edges are re-pointed at its successor with their labels
(`BlockGraph::remove_from_flow`), so the tags reach the RETURN block's in-edges
after simplification; edge flags are only ever cleared by mask. Which reading
applies, and whether the join computed the returned register, is decided when
`returndup` runs, against the storage the RETURN op returns
(`kuna_o0returns.rs (groups)`). The prototype's output is recovered only after
`returndup`, so at that point it holds a declared output, which is the RETURN's
own storage, or nothing.

At `returndup` time `kuna_o0returns.rs (split)` groups the RETURN block's
in-edges by tag and gives each group its own copy of the epilogue with
`node_split` (a group of several edges is moved onto its copy only when the
block has no phi), the largest group keeping the original; a group's value may
be a constant or a variable. A RETURN block still behind the stack-protector
join, reached by one untagged edge from it, is spliced into the join first
(`kuna_o0returns.rs (joined)`), and an epilogue may be split when it holds
arithmetic the simplifier hoisted out of the returns (`p + MULTIEQUAL(i, i +
2)`), as long as it reads no memory and makes no call (`kuna_o0returns.rs
(pure_epilogue)`). When every RETURN block of the function is one
recorded statement the function is *decided*, and the rule-based passes stand
down: `returndup`'s const gate, short-circuit gate and `rettriangle`, and the
`earlyreturn`/`switchreturn` peels, skip recorded blocks (`recorded`), and
`tailform` leaves the function's tails as the record placed them, except that
`if (c) { S; return; } return;` is re-spelled as the guard `if (!c) return; S;`
— void returns are elided, and without the re-spelling the recorded explicit
`return;` would vanish. A block whose in-edges lost their tags (a later pass
made a new edge) is not recorded and the rules apply to it as before.

Two source forms are the same code at `-O0` and the record picks one:
`return c ? a : b;` compiles exactly like `if (c) return a; return b;` and is
printed as the second (merging non-constant returns instead was measured worse,
195 functions lost against 9 gained), and a `switch` whose `default: break;`
is the last statement emits the same `nop` as a `return;`. Optimized functions
are not recorded (the next section covers what `auto` does there); `option
returndup on` restores the rules everywhere, and `option returndup record` keeps
the record but not the optimized-function shapes.

### returndup auto in optimized functions — one guard per `||`, one return per arm

An optimizing compiler emits the same code for `if (a) return K; if (b) return
K;` and `if (a || b) return K;`, and for `if (c) v = f(); else v = g(); return
v;` and `if (c) return f(); return g();`. Which one structuring recovers is
decided by the return layout — whether the paths share a return block, and
whether the splitters above give each path its own — not by the author, and
measured against the sources it is the wrong one far more often than not: where
kuna printed one return fed by assignments in both arms of the last `if`, the
source wrote that form for 5 of 204 functions; where it printed adjacent guards
with the same return, the source had a `||` guard in 241 of 626 and separate
guards in 160. In functions the detector of chapter 03 does not call
unoptimized and that do not address their frame through a frame pointer (the
detector's own evidence, cached at the first heritage pass: small `-O0`
functions it misses keep one, optimizing compilers rarely do; on AArch64, where
optimized code keeps the frame record and Clang addresses locals through it,
the test is not made), `auto` re-spells
both
(`decompiler/crates/kuna-decomp/src/p8_structure/kuna_retshape.rs`).

**Guards.** `kuna_retshape.rs (ActionRetShape)` runs on the final tree right
before `tailform`. In every statement list (each `Ls`/`Graph` no enclosing list
flattens, with the condition prefixes of its `if`s hoisted the way `tailform`
hoists them, print-neutrally and only when a fold is decided) it folds a run of
adjacent guards `if (a) return K; if (b) return K;` into one `if (a || b)
return K;`: both arms must print only a bare return of the same value (void,
equal constants, one named variable, or the same expression varnode), the
second guard must print nothing in front of its test and carry no label, and
neither may be a guard the `looptest` plan drops. The folded condition is a new
`BlockCondition` over the two existing conditions, left-nested as
`rule_block_or` builds a chain, and the second return leaf leaves the tree. Each
leaf keeps its own `CBRANCH` polarity — it already printed the test that enters
its clause — so the `||` evaluates the same tests in the same order and runs the
same `return` on the same paths. Two adjacent tests that both call something
stay two guards when the return is void or a constant (authors check one call's
result per guard: across the corpus sources such joins were written as `||` 30%
of the time for void and 41% for constants, against 49-78% when at most one
test calls).

**Guards that compute their test.** With `option guardfold on` (the
default), the second guard may print statements in front of its test:
`if (a) return K; v = p->n + b; if (32 < v) return K;` folds into
`if ((a) || (v = p->n + b, 32 < v)) return K;`, the statements printing as a
comma expression in the right operand (`kuna_retshape.rs (pure_lead)`). The
statements ran only when `a` failed, and on the fall-through path they have
run, so the folded guard runs the same statements on the same paths. The
second guard's condition must be one leaf, which qualifies when it prints at
most the `condstmts` cap of statements, has no call, store, `CALLOTHER` or
volatile read, each statement is the only write of a local (`sole_write`: no other instance of its high is written, and it is not
a parameter or a global), and its test compares one value against a constant
or tests one value's truth (`limit_test`). The last two are the judgement: a
test of two computed values, or a variable assigned again elsewhere, is a value
the source named first (`iface = &cfg->interface[i]; if (iface->num <= alt)`),
and across the corpus folding those lost more exact functions than it gained.
A guard that the guard after it joins is declined too (`foldable_at` looks one
guard ahead): it heads a check of its own, typically an inlined validity check
`if (s == NULL || s->strm != strm) return 1;`, and the fold loop then joins it
with its follower first, after which it is no longer a single leaf. Measured on
the decbench corpus (770 binaries) against `guardfold off` in the same build,
the option changes 97 functions, 12 to a structurally exact match and 2 off it
(one u-boot function whose source names its ops table before testing the
callback); summed GED moves -37 at O2-noinline and +51 at O2, where inlined
helpers and switch cases leave guards the sources wrote apart.
The fold needs a comma operand, so it applies only when the output language has
one (`LangCaps::comma_expression`, C): Rust and Go output print the two guards
as with `off` (`Architecture` clears `guard_fold` in the context it hands the
function).

**Merged returns.** `kuna_retshape.rs (arm_returns)` adds candidates to
`returndup` (`Funcdata::returndup_apply`, before the short-circuit gate): a
RETURN block whose returned value is a phi of its in-edges, perhaps through
casts, extensions or a `SUBPIECE`, and which holds nothing else but the
return's own `glob = glob` guard copies (`value_tail`: no load, store, call,
branch or `INDIRECT`; at most 16 ops). The split is the same `node_split` the
constant duplication uses, so each arm runs its own copy of a value-only block
and returns the value it computed. On ARM the phi is often extended in the
return block (`sxth r0, r0` before `pop {pc}`), which the bare-epilogue filter
rejects; on x86 a stack-protector check joins the paths, and once
`kuna_stackguard` has stripped it the phi sits in a block that only runs into a
one-predecessor RETURN, which is spliced into it first (the same move as
`kuna_o0returns.rs (joined)`), after every other check has passed.

Which merges split is the judgement. Every in-edge must end an arm (one
out-edge), so a one-armed update `if (c) v += k; return v;` keeps its merge. An
arm entered from several places qualifies only when its entries join one `if`
(`if_join`: a two-way block and the one block it branches to, or two blocks
entered only from the same two-way block) or fold into one short-circuit chain
(`kuna_orchain.rs (folded_in_degree)`, the fold replay above, leaves it one
in-edge): any other arm, such as a cleanup block several failure paths and a
`switch` reach, becomes a terminal block with several entries once it returns
on its own, and the structurer needs a `goto` for it. The one exception to the
arm rule is a one-block `if` (`fresh_triangle`): `v = a; if (c) v = b; return
v;` splits when `b` does not read `a` (through copies), which is the source's
`if (!c) return a; return b;`, while the update keeps its merge.

**Arms beside a one-block `if`.** With `option retarms on` (the default),
a merged return whose in-edges all end such arms but for the two of one
one-block `if` splits too (`kuna_retshape.rs (partial_keep)`): exactly one
in-edge comes from a two-way block (not a switch), and one more from the block
that two-way block branches to, which has no other entry and runs only into the
return. Those two edges stay on the original return block
(`Funcdata::returndup_apply` keeps them like `exitjoin`'s kept edges) and every
other in-edge gets its own copy. `return p || q;` compiles to exactly that pair
(`v = p; if (!v) v = q;`), so a function with early returns ahead of it prints
`if (a) return x; if (b) return y; v = p; if (!v) v = q; return v;` instead of
an else-if chain assigning `v` and one return. It is the same `node_split` of a
value-only block, so every path returns the value it did. Any second two-way
in-edge, or an arm entered from several places outside the rules above, keeps
the whole merge. A constant return keeps `returndup`'s split of every in-edge:
the kept pair applies only to a block the constant gate did not take (without
that, `return a || b;` lost its 0/1 split in a first measurement). Measured on
the decbench corpus against `retarms off` in the same build (`off` prints every
function byte for byte as before): 1,222 functions change, 19 gain a
structurally exact match and none lose one, 126 move closer and 48 further,
summed GED -697. The functions that move further are sources that return one
result variable after a `goto out` (openssh `sshkey_fingerprint_raw`, whose
invalid-argument path now returns its constant itself). Instructions grow by at
most 0.03% on ls, sshd and bash.

Measured on the decbench corpus against `record` in the same build (main
fb88f5865, where `record` prints every function byte for byte as before),
`auto` makes 305 more O2-noinline functions structurally exact and 23 fewer
(+204 on one half of the projects, +78 on the other); measured one at a time
on the previous main (068372109), the guard fold was +60 (63 / 3) and the merged-return split
+222 (242 / 20). The losses are sources that wrote the other form: a ternary, a
result variable assigned in each arm and returned once, separate guards each
checking a call's result. The two shapes never touch a function the detector
calls unoptimized or one with a frame pointer; at -O0 the functions both tests
let through (mostly firmware built with optimization) move 61 functions to an
exact match and 8 off (+5 and +48 on the two halves); without the frame-pointer
test two small openssh functions in nine binaries were lost. Each is a
print-tree edit or a split of a value-only block, so both print the same
program. One function of the 35,197 gains a `goto`, through `loopcondhoist`:
with the arms split, the loop-condition structuring of its last pass prints a
`goto`, the retry without the rule does no better, and the function falls back
to `CollapseStructure` (with `loopcondhoist off`, or with `record`, it has
none). The extra work is one pass over the final tree, a check of each valued
return block, and one more round of the main loop in a function whose arms
split (0.5% more heritage passes over sshd, 0.3% over bash). Measured with
`KUNA_ACTION_PROF` and one job, `record` and `auto` side by side, whole-binary
time on those two binaries moves by +0.3% and -1.5%, inside the run-to-run
noise; `ActionRetShape` itself takes 5-10 ms per binary.

### errtail — one error exit per guard in optimized functions

A chain of guard clauses that each clean up and fail the same way,
`if (!a(p)) { free(p); return 0; } if (!b(p)) { free(p); return 0; }`,
compiles at `-O2` to one `free; return 0` block that every failed test jumps
to: gcc's cross-jumping merges identical tails. A guard clause needs a clause
block with one entry, so the structurer cannot print that block as the body of
each `if`; it makes the block the follow of a nested `if` instead, and the
guards print as a staircase, `if (a(p)) { if (b(p)) { ... } free(p); return 0;
} free(p); return 0;` (the ActionReturnSplit pass only splits an edge
structuring left as a `goto`, and these edges structure without one).

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_errtail.rs
(ActionErrTail)`, `option errtail on` (the default), runs in the `returnsplit`
group right after `returndup calls` and splits such a block once per guard
with `Funcdata::node_split_calls` (each cloned call gets its own call spec, as
under `returndup calls`), so the next structuring prints the guards one after
another. It applies where the optimized-function shapes of `returndup auto`
do (`kuna_retshape.rs (applies)`): not with `returndup record`, `on` or `off`,
and not in a function the unoptimized detector flags or one that addresses its
frame through a frame pointer, since an unoptimizing compiler does not
cross-jump and a shared tail there is the source's own.

`kuna_errtail.rs (tail_edges)` decides which blocks qualify and which of their
in-edges split:

- **The block.** No successors; a `RETURN` whose value is a constant (or
  nothing) on every in-edge, through copies and the block's own phi; one or
  two direct calls and at most 8 ops besides the MULTIEQUAL, INDIRECT and COPY
  bookkeeping; no `STORE`, no write to a global other than the `g = g` copy
  heritage leaves at a return, no other branch, and no INDIRECT that still
  creates a call's output. At most 8 in-edges and 16 splits per function. A
  returned call result (`return f(x);`) is the tail call `tailmerge` owns and a
  function's natural end, and stays shared.
- **The tests.** Each in-edge leaves a two-way test, directly or through up to
  four blocks that only move registers (the `mov rdi, rbp` gcc places on one
  path into the shared block). No test sits on a cycle: a loop's exits keep
  their common target.
- **A chain, not a join.** The tests lie on one path, each reaching the next
  without passing the block, and no block between the first and the last sits
  on a cycle. Tests in the two arms of an `if` share the block as that `if`'s
  join (`if (c) { if (x) S; } else { if (y) S; } T`, the source's own shared
  code), and a loop between two tests makes the block the code after it. And
  every test's other arm reaches a normal return of its own without passing
  the block: when the other arm only fails (`fatal()`, `exit()`), the block is
  what every surviving path runs, the end of the function and not an error
  exit.
- **Short-circuit operands keep the block.** Two tests where one jumps
  straight to the other, or to a test whose other arm is where the second goes
  when it fails (`a || (x && b)`), are one condition: the structurer folds them
  into one `if (a || b)` over the shared block, and sources write that form as
  often as separate guards (openssh's `if ((r = f()) != 0 || (r = g()) != 0)
  fatal(...)`). Such a group stays on the original block and only the guards
  outside every group split; a block the short-circuit fold replay needs
  (`kuna_orchain.rs (shortcircuit_shared_targets)`) is left whole.

Each in-edge moves to its own copy of the block, so every path runs the ops it
ran before, once, and nothing runs on a path that did not run it: the split
prints the same program. `kuna-cli/tests/errtail_round_trip.rs` compiles both
printings of the fixture beside its source and compares results, calls and
frees.

Measured on the decbench corpus (770 binaries at O0, O2 and O2-noinline,
main 31b3fb530) against `errtail off`, which prints every function as before,
the option changes 97 functions: 2 become structurally exact and none stop
being exact; 63 move closer to the source's control flow and 34 further
(summed GED -81 at O2, -96 at O2-noinline, -10 at O0 in firmware functions the
detector does not flag). The ones that move away are sources that wrote one
`||` guard whose second test computes its operand first (u-boot's EFI helpers,
`if ((uintptr_t)alloc & 0xfff || alloc->checksum != checksum(alloc))`), and
switch cases that fall into the next case's code (readline's `rl_ding`). Each
variant of the gates was measured the same way: a first cut without the
short-circuit, one-path and constant-return tests, and in unoptimized
functions too, made 519 functions inexact for 110 it fixed (its splits undo
`a || b` guards, if/else joins and merged tail calls); keeping no-return tails
(`fatal()`) shared fixed 3 fewer functions and moved fewer closer. The pass costs 0.06-0.32% more
instructions over bash, sshd and ls (cachegrind, `decompile-all`), mostly the
extra round of the main loop in a function whose tail splits.

### loopcontinue auto — the jump statements an unoptimized function was written with

The short-circuit fold (`try_block_or` in the region structurer, `rule_block_or`
in `CollapseStructure`) joins two tests whenever they share a successor, so a
loop body that opens with `if (c == NULL || c->type != 7) continue; if
(c->addr == NULL) continue; if (match(...)) { ... }` prints as one `&&` chain
around the body, and a `break;` test right after a loop test folds into the
loop condition. In optimized code nothing else is left to go by. Unoptimized
code keeps a marker: gcc `-O0` compiles a bare `continue;`, `break;` or `goto`
that is the whole arm of an `if` into a block of its own, so that a debugger
can stop on its line, while a structured `if` branches straight to its join.
The block is a `nop` the test branches to, followed by a jump to the
statement's target or falling into it (an `||` group sends every test to the
same `nop`); a `continue;` whose target is a `while` loop's test is instead
`jcc L; jmp T; L:`, a jump-only block the last test of the group falls into,
gcc sending the group's earlier tests straight to `T`. A jump at the end of a
non-empty block (`{ f(); continue; }`) and an empty statement leave no marker,
and a `continue;` that is the last statement of the body leaves no branch at
all. kuna's flow gives a `nop` no p-code, so the marker is a branch that lands
before the first operation of its destination block.

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_o0jumps.rs (record)` reads
the raw graph at the first heritage pass of a function the detector of chapter
03 (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs
(is_unoptimized)`) calls unoptimized. A statement is a jump-only block entered
on the `nop` in front of it, a run of `nop`s (at most eight bytes) a branch
lands on and that falls into its target (keyed by its address), or the
jump-only block of the `while` form together with the tests that jump straight
to its target and run only into the test before it. Every edge into a
jump-only statement belongs to it, and a fall-through that runs over a landing
in the gap before its block belongs to that landing (a void function's closing
brace is a `nop` both a jump and a fall-through reach). The record is carried
by the edges: bits 10–15 of each edge label hold a statement id (1 to 62, in
address order; a statement past that is not recorded), and
`BlockGraph::remove_from_flow` keeps an edge's label when it re-points the
edge past a removed block, so the ids reach the structurer after
simplification, and `build_copy_from` copies them into the structured graph.

The fold asks `kuna_o0jumps.rs (may_join)` before it joins two tests: two
edges into the same block join when they carry the same id or neither carries
one; otherwise they stay apart when that block is a loop latch (the block
holding a `for` loop's step or a `do` loop's test, a `continue;`) or a block a
loop exits to (a `break;`), or a loop head. A `while` loop's test is laid
out after its body, so once the loop is entered by a jump to that test the
test block is the loop head and every `continue;` in the body is an edge into
it: `if (a || b) continue; if (strcmp(s, t)) continue;` keeps its two
statements instead of printing as one `if (a || b || strcmp(s, t)) continue;`.
A `goto` the source wrote does not keep tests apart. The loop rules then see the source's tests one by one: a
`continue;` group prints nested, and a `break;` test stays a second exit that
`refine_loop_edges` virtualizes and `scopeBreak` prints as `break`.

`ActionReturnSplit` gives every goto into a RETURN block its own copy of the
block, a `break` included, which would turn the source's one `return` after a
loop into a second return inside it. In a function whose returns `returndup
auto` placed (`kuna_o0returns.rs (decided)`), `kuna_o0jumps.rs (keeps_return)`
leaves such an in-edge alone when it carries a statement id and its
structured goto leaves its innermost loop for the block after that loop.

After structuring, `kuna_o0jumps.rs (print_continues)` (run by
`ActionFinalStructure` right after `recover_continues`) prints the recorded
`continue;` statements: in a while-do or do-while whose `continue;` resumes at
a known leaf (`kuna_loopcontinue.rs (continue_points)`), the body's last `if
(c) { S }` before that leaf, whose condition reaches the leaf's block only
through edges that carry a statement id, becomes `if (!c) continue; S`, and
the rewrite repeats on `S`'s own last statement. Control reaches the same
place either way. In a function with a record `continue_points` also gives a
`for` loop the leaf that holds its iterate statement when that leaf prints
nothing else, so a jump to it prints as `continue;` too.

Keeping tests apart can leave the structurer a loop it cannot fold, and then
it falls back to gotos (two tests whose different `break`s both enter the next
loop's head, say; the loop rules need a head's in-edges folded, and the
`while` form's forwarding can leave the record incomplete there). The gate
therefore has three levels: `HEADS` keeps tests into latches, loop exits and
loop heads apart, `LATCHES` lets tests into a loop head join, and `OFF` joins
by shape. `ActionBlockStructure` structures a recorded function at the top
level and, while the fold refused a join and the result prints a goto that is
not a loop's `break` or an infinite loop's `continue` (`kuna_o0jumps.rs
(gotos)`), structures it again one level lower from the same branch
orientation (`orientation`, `restore_orientation`), keeping the form with the
fewest gotos and, on a tie, the highest level. Optimized functions are
untouched. `option loopcontinue autolatch` starts at `LATCHES` (the rule
before tests into a loop head were kept apart), and `option loopcontinue on`
restores the shape rule everywhere.

### tailform — the form of a function-tail `if`

`if (c) { S } return K;` and `if (!c) return K; S; return K;` are the same
program at the end of a function, and the binary does not say which one the
author wrote. Structuring recovers whichever the compiler's return layout
implies: a short body ending in a sibling call gets its own exit (a tail jump)
and reads as a guard clause, a long body shares the epilogue and reads as a
wrapped block. Authors do the opposite — over the decbench void-tail sites the
source wraps 86% of one-line bodies and 29% of bodies over eight lines — so the
inherited form is wrong more often than chance.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_tailform.rs (ActionTailForm)`
runs after `dedupitetail` and re-spells the tail. By default (`option tailform
model`) saved weights over the site's features choose the form, as described
below; under `option tailform on` or `<n>` the printed size of the conditional
part decides, with `<n>` lines as the threshold (4 for `on`). Both make the
same rewrites, shown here with the size rule:

- **wrap.** The last top-level `if (c) return K;` whose remaining statements
  print at most `<n>` lines becomes `if (!c) { ... }` followed by the final
  `return K;`. `K` must be the same on both returns: void, two constants of
  equal size and value, or one SSA varnode, so the value returned when `c`
  holds cannot change. A tail with a goto label, or in a valued function
  another `return`, is left alone.
- **guard.** A one-arm `if` right before the function's final bare return
  (void, or a constant `K`) whose body prints more than `<n>` lines becomes
  `if (!c) return K;` followed by the body; a valued body must fall through to
  the return.
- **merge.** In a valued function, an arm of that last `if` that ends in the
  same `return K;` the function ends with drops it, so the arm falls through to
  the one return (`if (c) { f(); return 0; } return 0;` prints
  `if (c) f(); return 0;`). In a void function with `voidtailreturn` on, the
  same holds for the `return;` ending an arm of the `if` before the final
  `return;` or of an `if` that is the function's last statement:
  `if (p) { ...; return; }` prints `if (p) { ... }` (O0 +17, 17 gained and none
  lost; O2 unchanged). An arm that is nothing but the return keeps it.
- **else** (`option tailelse`, default on). In a valued function, the last
  top-level one-arm `if (c) { A }` whose arm is straight-line code (leaves
  only, no label) ending in the `return K;` the function ends with, followed
  only by plain statements `B` (leaves: no `if`, loop, label, other return or
  truncated flow), becomes
  `if (c) { A } else { B } return K;`
  (`kuna_tailform.rs (else_site, else_arm)`). An optimizing compiler gives
  each arm of an if/else that ends a function its own copy of the epilogue,
  and structuring then prints the else arm after the `if`:
  `if (check && wrap) { wrap |= 4; return r; } wrap &= ~4; return r;`
  prints `if (check && wrap) wrap |= 4; else { wrap &= ~4; } return r;`.
  Sound: when `c` holds, `A` runs and its last statement was `return K`,
  which is now the shared final `return K` (the same constant or the same SSA
  varnode); when it fails, `B` runs and reaches the same return as before.
  Each path runs the same statements in the same order and returns the same
  value; only the nesting changes, and no op is cloned or moved. An arm with
  its own branches is left alone: an error path that cleans up after a nested
  test is written with the early return. A function whose returns
  `returndup auto` placed is left alone. decbench corpus, off vs on: 143
  functions gained and 11 lost, 207 improved and 62 worse, GED sum -764
  (O0 -160, O2 -206, O2-noinline -398). The losses are sources that write
  the early return themselves (`if (!help) { puts(...); return 1; }`);
  `option tailelse off` restores that form.
- **no-return.** When the function's top-level statements end in a call that
  does not return, the last one-armed `if (c) { X }` before it whose arm
  leaves — `return E` with any `E`, statements and a return, or a jump —
  becomes `if (!c) { T..; f(); }` followed by `X`, where `T..; f();` are the
  statements after the `if`. Neither path reaches the end of the function, so
  `X` still runs only when `c` holds: `if (0 <= n) return n; xalloc_die();`
  prints `if (0 > n) xalloc_die(); return n;`, as authors write it. The call
  is one flow marks as not returning: the artificial `noreturn` halt planted
  right after it, nothing printed between the two, and the call's address
  carrying the warning the printer shows as `// no-return`, which
  `Funcdata::warning` records (`Funcdata::kuna_noreturn_note`,
  `decompiler/crates/kuna-decomp/src/p8_structure/kuna_tailform/noreturn.rs (noreturn_block)`).
  A flow cut at the next function's entry (`funcboundflow`) plants the same
  halt after a call kuna does not know to be fatal, and does not count.
  The search walks back from the call over other statements and over `if`s
  whose arm falls through (they join the new arm); it stops at an `if` with an
  `else` or a goto, and at one whose arm already ends in a call that does not
  return. This runs before the size rule and has no threshold, for void
  functions too, and the size rule never turns an arm that ends in such a call
  back into a guard.

A guard `if` that the `looptest` plan (§8.3 looptest) drops in front of a loop
belongs to that plan: the pass computes the plan on the tree it is editing
(`kuna_tailform.rs (claimed_guards)`) and does not merge, wrap or guard such an
`if` or give it the no-return form, so `while (p) { ... }` is not turned back
into `if (!p) return; do { ... } while (p);`. A tail, body or arm that only
holds such an `if` is edited like any other: the claimed `if` keeps its own
block when the statements around it move, and the printer plans the edited
tree again, so a guard the new tree no longer lets go stays printed
(`if (lo > hi) return; do { i = 0; while (i < n) ...; } while (...);` prints
as `if (lo <= hi) { do { ... } while (...); }`). With `option looptest binary` there is no plan and the pass decides those tails too.

No edit moves a tail, body or arm that holds a truncated flow
(`kuna_tailform.rs (truncated)`): a decode-failure or `halt` return, or a
no-return halt with no call before it, where flow was cut at the next function's
entry. Such a path does not really end the function.

Lines are counted on the tree (`kuna_tailform.rs (count_lines)`): every
statement the printer would emit, each `if`/loop/`switch`/`case` header, labels
and gotos, never a lone brace. The decision is one function,
`kuna_tailform.rs (decide)`, over a `TailSite` (current form, void or valued,
lines), so a different policy plugs in there; `<void>,<value>` sets separate
thresholds for the two kinds, and `wrap` and `guard` force one form at every
site. In a function whose returns `returndup auto` placed from the binary
(`kuna_o0returns.rs (decided)`, see the previous section) no size or model
decision is made: wrap, guard and the valued merge leave the tree alone, and a
last `if` whose arm ends in its own return before the final bare return is
printed as a guard.

The default, `option tailform model`, decides each site with saved weights
instead of the size test. The site's features
(`decompiler/crates/kuna-decomp/src/p8_structure/kuna_tailform/features.rs (compute)`)
are read off the tree and do not depend on which of the two forms the tree is
in, apart from the form itself: printed lines, top-level statements,
statements, calls, assignments, returns, `if`s and loops of the conditional
part (not counting the returns the rewrite hides); what it ends with and
whether its last call shares a basic block with a return; the condition's kind
in the polarity that enters the part (`x`, `!x`, `==`, `!=`, an ordering,
`&&`, `||`, a bit test, a call), its operation count, and whether it reads a
call result or tests a parameter against zero; the returned value's kind; the
statements, returns, loops and guard clauses before the site; and whether the
binary laid the site out wrapped. Numeric features enter as `sign(x)·ln(1+|x|)`,
kinds one-hot, and the score is one dot product with the `const` table in
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_tailform_weights.rs`; a
positive score wraps. Features are computed only when the rule reads them or the
training dump is on. Two cases keep the threshold: a part that ends in a call
that does not return (the no-return form's, not a decision site), and a
function `kuna_unoptimized` (§3) flags, where the model, trained and measured
there too, lost to the threshold (held out, −10 and −28 functions at O0) while
the binary's layout was right at only 68% of those sites against 74% for the
threshold. An empty part is always wrapped, so every choice the model makes is
one the threshold rule makes for some threshold; a unit test checks this over
generated sites.

The table is generated by `docs/features/tailmodel/train.py` (commands in its
README) from two corpus runs with the decision forced each way and
`KUNA_TAILFORM_DUMP=<dir>` set, which makes the pass append one JSON line per
decided site (binary, function, site, features) to `<dir>/<pid>.jsonl`. A
function is an example when both runs decided the same single site and its
control flow matches the source under exactly one form. On 2,284 such sites from
optimized functions an L2 logistic regression (C = 0.01; `switch` and `goto`
counts left out, too rare to weigh long tails sensibly) picks the matching form
at 77% held out by project, against 73% for the 4-line threshold, and gains
+26/+40 functions (FIT/CHECK) at O2 and +11/+22 at O0 over it; a quarter of the
data already gives 76%. End to end against `on`, the shipped table gains 98 at
O2 (190 gained, 92 lost) and 41 at O0 (94 gained, 53 lost), and a table fitted
on the FIT projects only gains 27 and 32 on the CHECK projects it never saw.

`model` replaced the size rule as the default on 2026-11-25, after
`returndup auto`, `iteregion auto` and `loweredswitch auto` had changed which
functions reach the pass. Re-measured then (main bd07ce279), the shipped table
against `on` moves 100 more functions to an exact match at O2 (190 gained, 90
lost; FIT +38, CHECK +62) and 41 at O0 (94 gained, 53 lost; FIT +14, CHECK
+27). A table refitted on that main (2,276 sites from new forced runs) was no
better where it had not been trained: fitted on one half of the projects and
measured on the other, in both directions, it gains 54 functions at O2 and 41
at O0 together against 53 and 41 for the shipped table's training data fitted
the same way, and on the whole corpus it is 8 and 3 functions worse, so the
table fitted on 2,284 sites of the earlier main stays. The model chooses only
between the pass's two forms, so no function computes anything different:
every changed body holds the same non-control statements under either value.
The lost functions are sources that wrote the form the size rule happened to
pick: mostly a function whose whole body is one short `if (c) { ... }` with
nothing before it, which the model prints as a guard clause, and a guard late
in a chain of guards whose remaining tail the model wraps (openssh's
`sshbuf_free`, one source function linked into twelve binaries, is 12 of the
90 O2 losses). `option tailform on` restores the size rule.

Everything is a print-tree edit on the function's top-level statement list. Its
nested `Ls`/`Graph` containers and the statement prefix of each top-level `if`'s
condition list are first hoisted into one flat list, which prints the same; the
pass declines when a container it would free is labelled or a goto names it. A
wrap frees the guard's return leaf and moves the tail into the `if`; a guard
gives the `if` a fresh `BlockCopy` of the final return's basic block as its arm
and moves the body out after it. The condition is negated in place as
`FlowBlock::negateCondition` does it (`Funcdata::block_basic_negate_lastop` on
each leaf, the AND/OR opcode flipped through a `BlockCondition`), and only when
no other leaf prints the condition's block. No op is cloned, reordered or
removed. When the final `return K;` shares a basic block with the statements
before it — the shrink-wrapped `f(); return 0;` — that leaf is flagged
`F_RET_SKIP` and prints inside the `if` without its return, and a new leaf for
the same block flagged `F_RET_ONLY` prints just the return after it (§9 PrintC).
In a void function with `voidtailreturn` on, the bare `return;` that ends a
path moved to the end of the function is flagged `F_RET_SKIP` the same way.

Measured with decbench's own CFG extractor over the O2-noinline corpus (35,189
functions), the size rule (`on`) moves 549 functions to an exact match with the
source (gained 755, lost 206) and 461 at O0 (gained 717, lost 256) against
`off`.
The threshold was fitted on the even-hash half of the projects and checked on
the odd half (O2 +230 / +319); one to eight lines all help, the wrap side
peaks at four, and one value serves void and constant returns. The lost
functions are sources that wrote the other form. With the option on, `rettriangle`
is worth −5 instead of +73 functions at O2 and +75 instead of +378 at O0: the
pass covers the top-level triangle in both directions, and `rettriangle` keeps
deciding before structuring, including joins nested inside another construct.

The no-return form, measured the same way against the size rule alone (main
8d781e789), moves 266 more functions to an exact match at O2 (gained 276, lost
10; FIT +213, CHECK +53) and 236 more at O0 (gained 261, lost 25; FIT +173,
CHECK +63), re-spelling 544 and 587 sites. Void tails of any length are part of
it (+88 and +84 over leaving them to the size rule), and so are arms with
statements before their return (+141 and +129 over bare returns only). The same
rewrite in nested lists — `if` arms; loop bodies never end in such a call —
measured +28 at O2 but +6 at O0 (CHECK +1, thirteen losses), mostly one gnutls
idiom whose source writes `if (mand) { ...; exit(1); } else return NULL;`, so
the pass keeps to the function's top level. The lost functions are sources that
keep the fatal call last after a guard (coreutils `xalloc`:
`if (p) return p; ...; exit(1);`) and dispatch chains of returns that end in a
fatal call; refusing the form after such a chain cost more than it saved.
`tests/stages/kuna-tailform-noreturn.xml` decompiles gcc -O2 functions ending
in `abort` or `exit` with the option off and on, and
`kuna-cli/tests/tailform_noreturn_round_trip.rs` compiles their printed C beside
the source with `abort` and `exit` turned into a `longjmp`, checking that every
function returns, stores and stops where the source does.
`tests/stages/kuna-tailform-model.xml` decompiles the C runtime's
`__do_global_dtors_aux` under the default, which prints the source's guard
clause, and under `on`, which keeps the four-line tail wrapped.
`tests/stages/kuna-tailform.xml` decompiles gcc -O2 functions with the option
off and on, and `kuna-cli/tests/tailform_round_trip.rs` compiles the printed C
of gcc -O2 and -O0 builds beside the source and checks every function returns
and stores what the source does.

### armtail — the last constant guard of a nested block

`if (c) return K; S; return K;` and `if (!c) { S } return K;` are the same
program wherever they end a block, and in an optimized function the return
layout, not the author, decides which one structuring recovers: gcc gives the
path through `S` an epilogue of its own (tail duplication) while the path that
skips `S` jumps to an epilogue it shares with other returns, so the skip
becomes a guard. `tailform` re-spells the function's top-level statements;
`option armtail on` (the default) handles a block nested in a statement, an
`if` arm or a loop body, where the sources write the wrapped form
(`if (!flag_dirty) { if (opt_verbose) printf(..); return 1; }`).

`decompiler/crates/kuna-decomp/src/p8_structure/kuna_armtail.rs (ActionArmTail)`
runs on the final tree right after `tailform`. In every statement list but the
function's top one (each `Ls`/`Graph` no enclosing list flattens, as
`retshape` walks them, flattened print-neutrally the way `tailform` flattens
its list and only when a site is found), it takes the last guard, a one-arm
`if` whose arm prints only `return K;`, and rewrites it when:

- the list ends in `return K;` with the same constant `K`: a bare return leaf,
  or a leaf that prints its statements and then the return (that leaf then
  prints without its return, and a return-only copy of it follows the `if`,
  the `tailform` leaf flags `F_RET_SKIP`/`F_RET_ONLY`);
- something prints between the guard and that return;
- the statements in between hold no `RETURN`, no `goto`, `break` or
  `continue` (no `BlockGoto`/`BlockMultiGoto`, no `if` with a goto target, no
  goto flags), no label, no truncated flow, and no guard the `looptest` plan
  drops (`kuna_tailform.rs (claimed_guards)`), and the guard's condition can
  be negated in place (`kuna_tailform.rs (negatable)`).

The rewrite is `tailform`'s wrap: the guard's condition is negated
(`FlowBlock::negateCondition`, flipping each leaf's `CBRANCH`), the statements
move into its arm in order, and the guard's return leaf leaves the tree. Every
path through the block ends in a return of `K` either way, and the statements
run on exactly the paths where the guard's test failed, so no op is cloned,
reordered or removed and the printed program computes the same thing.

The returned value is the judgement. Measured with a text rewrite of every
nested site on the decbench corpus, a constant moved the summed GED by -175
over 345 one-site functions (+21 / -1 exact), a returned variable by -16, and
a void return by +366: in void functions the sources write the guard `if (c)
return;`. So only constants qualify (a variable that is the same SSA value on
both returns changed one function when tried), and only in functions
`returndup auto`'s optimized-function shapes apply to
(`kuna_retshape.rs (applies)`: not flagged by `kuna_unoptimized`, no frame
pointer), since an unoptimizing compiler compiles each source `return` on its
own and the recorded returns already place them. Inert with `returndup
record`, `on` or `off`. Only the last guard of a list is rewritten; the
guards before it hold a return in their tail.

Measured on the decbench corpus (770 binaries) against `armtail off`, the
option changes 302 functions, 25 to a structurally exact match and none off
it; 199 move closer to the source's control flow and 103 further (summed GED
-152 at O2-noinline, -39 at O2, -20 at O0 in firmware functions the detector
does not flag). The functions that move away print the source's form at the
rewritten block (dpkg `diversion_remove`, readline `rl_forward_byte`, tar
`names_parse_opt`), but other exits of the function were merged, so one fewer
return node leaves the whole graph further from the source's. The pass is one
walk over the final tree; instruction counts over whole binaries move by less
than 0.05%.
`tests/stages/kuna-armtail.xml` decompiles a gcc -O2 function with the option
on and off, and `kuna-cli/tests/armtail_round_trip.rs` compiles both printings
beside the source with gcc and clang at -O0 and -O2 and checks every function
returns, calls and writes what the source does.

### boolbranch return — one return of a short-circuit test

`return p != NULL && p[0] == '/';` and `if (p != NULL && p[0] == '/') return 1;
return 0;` compile to the same branches wherever the compiler materializes the
value with a jump (every unoptimized build, and optimized code for targets such
as Cortex-M where gcc branches to a `movs r0,#1` and a `movs r0,#0`): the short
circuit jumps to a block that sets 1 and a block that sets 0, and structuring
recovers a guard and a final return. P3 `RuleConditionalMove` cannot fold that
select into `return C;` under any `boolbranch` value (§3, *Which 0/1 selects fold
into their condition*), because the 0 arm is entered from every short-circuit
exit. For a function whose whole body is that test the source almost always
wrote the one return, so under `option boolbranch return` (and `tree`, the default)
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_boolret.rs (ActionBoolRet)`
re-spells it after `tailform`, on the final tree.

The match (`kuna_boolret.rs (find)`): the function's top-level statements,
flattened as `tailform` flattens them, are exactly a one-arm `if` whose arm prints
only `return K;` and a final leaf that prints only `return K';`, where `K` and `K'`
are the constants 1 and 0 in either order and the prototype returns an integer,
a Boolean or an unknown scalar; the condition is a `BlockCondition` chain (an
`&&`/`||`) every leaf of which prints nothing but its `CBRANCH` test
(`kuna_boolret.rs (quiet_chain)`), so the function prints no statement besides
the return (declarations aside) and the condition holds no comma expression; and
no block involved carries a label or is named by a goto. The edit sets
`kuna_boolret.rs (F_BOOL_RET)` on the `if`, plus `F_BOOL_RET_NOT` when the guard
returns 0, and frees the final return leaf. The printer
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (emit_block_if_return)`)
emits `return ( C );`, or `return !( C );`, with `C` rendered by the same
`ONLY_BRANCH` path as the `if` header, anchored on the guard's `RETURN`. `C`'s
operands are evaluated in the same order with the same short circuit, and `&&`,
`||` and `!` yield exactly 1 or 0, the constants the two returns gave; no p-code
is touched. The negation is printed as a `!` in front of the unchanged condition
rather than pushed through it: decbench's extractor makes no node for a bare
identifier operand, and pushing `!` through the leaves turns kuna's `!x` tests
into bare `x`, which cost 3 functions at -O2 and 5 at -O0 against the `!` form.
The context flag `bool_ret` is set only for C output.

Left alone, by measurement against the default on the decbench corpus: a simple
condition (`if (a == b) return 1; return 0;`), because an unoptimizing compiler
would have set a flag for `return a == b;`; two or more guards; a condition that
prints a comma expression (3 sites, all at -O0); and the same test after other
statements, which in optimized functions only gained 6 and lost 1 at -O2 but
gained 8 and lost 5 at -O0, negative on one half of the projects. Against
`keep` on main d85062bb5 the value makes 94 more functions structurally exact
at -O0 and 4 fewer (+59 on one half of the projects, +31 on the other), and 10
more at -O2 without inlining (+2, +8), every changed body being exactly
`if (C) return K; return K';` turned into one return. The losses are sources
that wrote the `if` (bzip2 `isempty_RL`, `if (c>=0x30 && c<=0x39) { return TRUE; }
else { return FALSE; }`), which the binary cannot tell apart.
`tests/stages/kuna-boolret.xml` (gcc -O0 x86-64: a returned `&&`, a negated
guard, a simple condition, two guards and a guard after a store, under `keep`
and `return`) and `tests/stages/kuna-boolret-thumb.xml` (two hand-assembled
Thumb functions in gcc -O2's layout) pin the shapes, and
`kuna-cli/tests/boolret_round_trip.rs` compiles the functions printed from a
gcc -O0 fixture under both values beside their source with gcc and clang at
-O0 and -O2 and checks that each returns what the source returns.

### boolbranch tree — a returned decision tree in optimized code

An optimizing compiler shares and duplicates return blocks, so `return
ready(x) && valid(x);` reaches the structurer as `if (!ready(x)) return 0; if
(valid(x)) return 1; return 0;` and `return p != NULL && *p == a;` as `if (!p)
return 0; return *p == a;`. Under `option boolbranch tree` (the default)
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_boolret.rs (ActionBoolRet)`,
when the whole-body `return` match does not apply and the function is
optimized (`kuna_unoptimized::is_unoptimized` false, no frame pointer) with an
integral return type, runs
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_boolret/tree.rs (run)` on
the final tree.

The match (`tree.rs (find)`): each statement list, flattened as printed
(nested lists opened, and the statements of an `if`'s condition list placed in
front of the `if`), is read from its end. The last statement and the `if`s in
front of it form a decision tree (`tree.rs (Scan)`): a one-arm `if` whose arm,
read the same way, returns on every path is a test whose false branch is the
rest of the list; an `if`/`else` whose arms both return is a test of the two
arms; a leaf prints only `return 0;`, `return 1;` or `return v;` where `v` is
computed by a comparison or a Boolean operator, through copies and zero
extensions (`tree.rs (boolean)`; a word's low bit such as `(m >> x) & 1`, the bit
test a compiler lowers a `switch` to, is not a truth value). Each test is a
`BlockCondition` chain of leaves that print nothing but their `CBRANCH` test;
only the first test of the tail may print statements before it, and those stay
statements in front of the return. No block involved carries a label or is
named by a goto, and no container opened carries a goto flag. The earliest `if`
from which the rest folds is chosen.

The fold (`tree.rs (fold)`), bottom up: a test `c` whose arms fold to `T`
(taken) and `F` is `c` when they are 1 and 0, `!c` when 0 and 1, `c && T` when
`F` is 0, `!c || T` when `F` is 1, `c || F` when `T` is 1 and `!c && F` when `T`
is 0; two expressions, or the same constant twice, do not fold. A path of the
decision tree evaluates its tests in order and stops at the first leaf; the
`&&`/`||` expression evaluates exactly the same tests in the same order, stops
at the same point, and yields that leaf's value, because `&&`, `||` and `!`
yield exactly 1 or 0 and the value leaf is already 1 or 0. The tests are
negated in place (`kuna_tailform` `negate`, flipping the `CBRANCH`), joined by
new left-associated conditions (`tree.rs (glue)`), a value leaf becomes the
last operand (flagged `F_BOOL_VALUE`, printed by `printc.rs
(emit_return_value)` as the returned expression), and the first `if` of the
tail is flagged `F_BOOL_RET` over the new condition and one constant return,
which `emit_block_if_return` prints as `return ( C );`. No p-code is touched.
A fold needs two operands or more: a lone test returning 1 or 0 keeps its
`if`.

Against `return` on the decbench corpus (main 758de7c19) `tree` makes 234 more
functions structurally exact and 28 fewer, 361 closer and 126 further; every
lost function's source wrote the guards, which compile to the same bytes
(`if (p == q) return 0; return *q == '=';`, `if (a && b) return 1; return 0;`).
Unoptimized functions are left alone: measured over them, folding lost more
than it gained. `tests/stages/kuna-boolrettree-thumb.xml` (two hand-assembled
Thumb functions in gcc -O2's layout, under `return`, `tree` and the default)
pins the shapes, and `kuna-cli/tests/boolrettree_round_trip.rs` compiles the
functions printed from a gcc -O2 fixture under `return` and `tree` beside their
source with gcc and clang at -O0 and -O2 and checks that each returns what the
source returns and calls its helpers as often.

### tailjoin — a function tail the compiler copied into an `if` arm

`if (p) dispose(p); p = 0;` compiles, under shrink-wrapping, to a call path
with its own copy of the store and the epilogue, so structuring prints
`if (p) { dispose(p); p = 0; return; } p = 0;`.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_tailjoin.rs (ActionTailJoin)`
runs after `armtail` (`option tailjoin`, default on). It matches an `if`
without `else` that is the second-to-last statement of the function body,
whose arm is straight-line code (leaves only) ending in `S; return R;`, where
the body's last statement is a leaf that prints exactly `S` and returns `R`
(`kuna_tailjoin.rs (site)`). The arm's last leaf is flagged, and the printer
skips that copy of `S` and its `return` (`kuna_tailjoin.rs (skipped)`), so the
arm falls out of the `if` into the remaining copy: `if (p) dispose(p); p = 0;`.

Sound because the two copies print the same C. Each pair of statements has the
same operation and callee, equal constants, the same variables (one high
variable) or global storage, and inline expressions of the same shape
(`kuna_tailjoin.rs (same_op)`). On the arm's path no statement runs between the
arm's other statements and the remaining copy, so that copy reads the
variables and memory the skipped copy read, computes the same values and
returns the same value. The other path is unchanged. No op is cloned, moved or
removed. An arm with its own nested control flow is left alone, because sources
write a copy for each early-exit path (`cleanup(); return;` after each failed
check).

On the decbench corpus, `tailjoin` on against off changes 13 functions: 10
more are structurally exact and none fewer (11 closer, 2 further). Requiring a
straight-line arm keeps the losses at zero. Joining every identical copy,
nested arms included, made 4 exact functions worse; each source wrote
`cliShowParseError(); return;` or `osalSysUnlock(); return;` after its own
failed check.

### flaghoist — one assignment of a flag a chain of failed tests sets

`done = 0; if (a && b) { S; done = 1; }` compiles to a test of `a`, a test of
`b` and a join where `done` merges a `0` from each failed test with the `1`
after `S`. When the compiler gives each failed test its own copy of the `0`,
structuring recovers one arm per test:
`if (!a) done = 0; else if (!b) done = 0; else { S; done = 1; }`.
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_flaghoist.rs (ActionFlagHoist)`
runs after `armtail` and before `boolbranch`, which then sees the edited tree
(`option flaghoist`, default on). It looks, at any
depth, for an `if`/`else` whose then-arm, and the then-arm of each `else if`
after it (two or more), is one leaf printing only `v = K` for the same variable
and the same constant (`kuna_flaghoist.rs (const_arm)`), where the last `else`
prints another statement and ends by assigning `v`
(`kuna_flaghoist.rs (ends_assigning)`). The first arm's
leaf moves in front of the chain, the other arms leave the tree, and the
chain becomes one `if` of the negated tests joined by `&&` whose body is the
last `else`: `done = 0; if (a && b) { S; done = 1; }`
(`kuna_flaghoist.rs (rewrite)`).

Sound when nothing between the hoisted assignment and the last `else`'s
assignment of `v` can see `v`: no instance of `v` is read or written by the
blocks of the tests, nor read by the last `else`; the last `else` has no
goto, break or continue, each of which would leave it carrying the value `v`
had before the chain past the hoisted `v = K` (gcc -O1's
`if (t()) goto out;` inside it reached `out:` with `v` unassigned); `v` is not address-tied or
persistent, so no call or memory access observes it early; every test after
the first prints only its test (a statement before the first test prints
before the `if` as it did). Then each path assigns `v` the value it did (`K`
on each path that failed a test, the last `else`'s value after `S`), runs the
same statements in the same order, and `&&` evaluates the tests in the
chain's order and stops at the one the chain took. No op is cloned, moved or
removed. A single constant arm (`if (!a) v = 0; else { S; v = 1; }`) is left
alone: sources write that shape both ways. So is a last `else` that only
assigns `v`: the chain is then a choice between constants
(`v = a || b || c;`), which the corpus scores worse as one `if`.

On the decbench corpus, `flaghoist` on against off makes 18 more functions
structurally exact and none fewer (35 closer, 6 further). All of them are in
the betaflight and cleanflight ARM firmware, including six barometer `Detect`
drivers at each optimization level. Without the rule that the last `else` print
another statement, 51 functions scored further.

## 8.4 The quality signal

What kuna can *measure* about a structuring today is the goto census. The
structured tree is walked by `decompiler/crates/kuna-decomp/src/substrate/block.rs
(BlockGraph::kuna_count_quality)`, tallying `BlockGoto` nodes — split into
nodes and *printed* gotos, because a `BlockGoto` whose target is exactly the
next block in normal flow prints nothing (`block.rs
(BlockGraph::goto_prints)`, which asks `next_flow_after`) — plus
`BlockMultiGoto` virtual edges and `BlockIf` if-goto edges still tagged as
real gotos. The console command `quality`
(`decompiler/crates/kuna-console/src/kuna_console.rs (IfcKunaQuality)`,
surfaced through `decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::kuna_quality_counts)`) reports the census for the current
function — basic-block count, goto nodes (and printed), multi-goto edges,
if-goto edges, and the unstructured total — and refuses politely when the
function has no structured blocks yet. Alongside the census, every §8.3 pass
logs its firings as warning comments in the output (`earlyreturn:`,
`switchreturn:`, `branchflip:`, `crossjumprevert:`, `ifelseflatten:` …), so
a diff of the rendered C always shows *which* quality pass produced it.

What kuna deliberately does **not** have is speculate-validate-rollback:
angr's `StructuringOptimizationPass` wraps every de-optimization in an
edit → re-structure → measure → restore-on-regression loop
(`prevent_new_gotos`, `strictly_less_gotos` et al.); kuna's passes are all
greedy accept-only, with the correctness burden carried up front by their
structural preconditions and caps. This is a recorded, intentional gap: the
`goto-quality-acceptance` subphase row in
`decompiler/crates/kuna-decomp/phases.toml` registers the accept-or-rollback
decision as LATENT, with the `quality` command as its observable half, and
the archived phase-model study (git history, mechanism
"speculate-validate-rollback") names porting it as future work. In practice
the validation loop runs *outside* the engine instead: the default flips in
this chapter were each gated on a measured decbench GED ablation
(net-positive for DIV-17/23/25; the DIV-18 revert is the same oracle saying
no), so the accept/rollback decision is made per-default at the corpus
level, not per-function at decompile time.


## 8.5 Outlining: excising a region into a synthesized pseudofunction (`outline`)

Every pass in §8.3 rewrites control flow the compiler produced so it reads like the
source. `outline` does something different in kind: it removes a block set from the
function altogether and emits a **call** to a pseudofunction in its place, reversing
compiler inlining.

```c
if (a1) {                          if (a1)
  v1 = a0 + 7;                       a0 = outlined_0x40100a(a0);
  if (0x33 <= v1)          -->     return a0 + 100;
    v1 = a0 + 4;
  a0 = v1 * 3;
}
return a0 + 100;
```

### Who chooses the region, and why it is not a detector

The region is supplied as the option value, `<fn_entry>:<head>-<exit>`. A human
reading the code, or an LLM agent, chooses it. That is a **measured** decision, not
a missing feature. Two automated detectors were built and scored against DWARF
`DW_TAG_inlined_subroutine` ground truth on the decbench corpus, and both failed:

* The SAILR premise — that a residual `goto` marks where the compiler restructured
  control flow, so block sets that become single-entry when a virtualized edge is
  deleted are candidate inlined bodies — scored **1.03–1.09x enrichment over the
  per-function base rate** at **4.5% recall** across 578 reported regions. That is
  indistinguishable from choosing blocks at random inside the same function.
* Structural enumeration plus scoring did no better. Measured within-function, every
  candidate-indexed feature sat at chance: interface narrowness AUC 0.528, stack-slot
  confinement 0.458 (anti-correlated), repetition refuted outright by the oracle. The
  *ceiling* — the best IoU any candidate in the richest pool achieves, i.e. the bound
  on a perfect scorer — is **0.507, 95% CI [0.474, 0.542]** over addressable instances
  in goto-free functions, with a per-binary median of 0.475.

And **63.8% of inlined instances cannot be addressed by a block-set method at all**:
they span fewer than two whole basic blocks (median instance 33 bytes). Region
enumeration is the wrong tool for most of the phenomenon. The one signal that beat
chance was matching against a known function body (out-of-line twin, AUC 0.562), so a
future detector should be content matching, not region enumeration.

The function entry is part of the grammar because an option value is global to the
run: it is applied once and every function is then decompiled under it.

### The region is re-derived, never trusted

The value names only a head and an exit. The member set is recomputed from the live
`bblocks` with `kuna_check_region`, a transcription of the private `check_region` in
`p7_regions/kuna_regionid.rs` (that file is a line-faithful port pinned by
`docs/spec/07-regions.md` and is not modified to expose it). A region is a block
**set**, never the interval `head..exit`: an inlined callee is routinely laid out in
several disjoint pieces, 66% of instances span more than one range, and in the stage
witness the exit address is below the head.

### The seam

Pre-SSA `bblocks` surgery, self-gated on `get_heritage_pass() == 0`. No `MULTIEQUAL`s
exist yet, so moving edges needs no phi patching, and `ActionFuncLink` still
materializes the call's argument and return varnodes afterwards. The pass is
registered before `varnodeprops` rather than directly before `heritage`, because the
`varnodeprops -> lowerswitchinstall -> heritage` run is a ported C++ adjacency
(`coreaction.cc:5751-5756`) pinned by `verify_w8x_allowlist.rs`.

The call is a real `CPUI_CALL` built from nothing — the first in the tree; every other
site mutates an op the decoder produced. It installs the fspec annotation by hand
exactly as `FlowInfo::build_call_specs` does, and `PrintC::call_callee_name`
short-circuits on the supplied name, so no printer change is needed.
`FuncCallSpecs::deindirect` is deliberately not used: it sets `restart_pending`, and
the restart re-lifts from raw bytes, destroying the synthesis.

### Liveness

There is no pre-SSA liveness API, so the pass computes its own over `bblocks`. Three
corrections matter more than the skeleton, each found by the transform declining:

* it is computed over the region's **continuation** — the blocks reachable from the
  exit without re-entering the region — because a read that happens *before* the
  region (the entry block's own flag test) is not a live-out. Without this every
  region is rejected;
* overlapping storage in one space is merged: an x86 32-bit write zero-extends, so
  SLEIGH writes both `EAX` and `RAX` at one offset and one register otherwise counts
  as two live-outs;
* slot 0 of a control-transfer op is its destination, a varnode in the code space. It
  is an address, not a value, and counting it makes every conditional look like a
  memory read.

Liveness is an over-approximation in the safe direction: over-counting can only cause
extra declines, never a wrong excision.

### Two primitives that do not do what their names suggest

* `Funcdata::node_split_block_edge` reads as "insert a block on this edge" and is not.
  It `copy_basic_range`s the target's p-code into the new block and gives it the
  target's successors, because it exists for tail duplication. Used for outlining it
  produces a clone of the region head whose out-edges point back into the region, and
  heritage then fails its dominator invariant. The correct sequence is that function
  minus the copy: `new_block_basic`, `switch_edge` to move the single entry edge onto
  it, `add_edge` to the join — after which the region is unreachable and
  `remove_unreachable_blocks` collects it, with no `remove_branch`/`push_branch`.
* A hand-built `FuncCallSpecs` has **no prototype store**, and every later
  `FuncProto::store` query panics on the null. Decoder-produced specs get theirs from
  `ActionDefaultParams`; a synthesized one must call
  `proto_mut().attach_internal_store(void_ty)`.

### v1 restrictions

The pass declines, leaving the function untouched, unless the head and exit really
bound a single-entry region over the live CFG, exactly one edge enters the head from
outside, at most one value is live out, and the region contains no call and no
`STORE`. Excising a region with a live-out that was not found silently produces C
that computes the wrong value, so v1 refuses rather than guesses. The no-call rule is
the most commonly hit: it declines regions containing compiler intrinsics such as
`__addvsi3` under `-ftrapv`, which are semantically pure.

It does not emit a pseudofunction **body**. There is no seam:
`PrintC::doc_function_full` is one `Funcdata` per document. The call is emitted and
named; the bytes remain in the binary and can be decompiled separately at the head
address.

### Measured coverage on real code

An LLM-driven evaluation over 15 coreutils `-O2` functions — agents read the
decompiled C plus the disassembly, chose a region, and applied the option — outlined
**0 of 15**, on cases selected so that a DWARF-confirmed inlined callee spanning at
least two whole basic blocks existed in every one. Two of those failures were the
pass emitting wrong C (both fixed, and pinned by
`tests/stages/kuna-outline-proto.xml`); the rest were correct declines against two
classes v1 cannot take at all:

* **Multi-exit inlines.** The compiler routinely fuses a callee's return-value
  dispatch into the caller's control flow, so the inlined body has two exits reaching
  two different places. No single join block exists, so no `exit` address bounds the
  region and `kuna_check_region` can never accept it.
  `__xargmatch_internal` — present in every coreutils binary — is this shape: the
  inlined `argmatch_exact` scan exits both to the "not found" tail and to the
  "return the index" tail.
* **Regions containing a genuine external call** (`strcmp`, `error`, `dcgettext`).
  Correctly refused; a function that is mostly I/O has no outlinable region at all.

These sit on top of the 63.8% of inlined instances that span fewer than two whole
basic blocks and are unaddressable by any block-set method. Taken together, the
single-entry/single-exit/one-live-out model fits the stage witness and comparatively
little real optimized code. Widening it — multi-exit regions returning a value through
a caller-side branch, and a purity allowlist so compiler intrinsics such as
`__addvsi3` under `-ftrapv` stop blocking otherwise-clean regions — is the work that
would make the transform generally applicable.

### Finding the regions: the twin report (`outline report`)

`--option outline report` excises nothing. It lists, in each function's header, the
regions whose raw p-code repeats the whole body of another function in the image —
the inlined copies of a helper the compiler also kept out of line, the one signal
the module's notes measured above chance. `p8_structure/kuna_outlinetwin.rs` holds
the matcher; the decompile drive calls it when it publishes a function's comments,
because the index it reads is image-wide and lives on the `Architecture`.

```text
void site_b(int *a0) // warn: outline report: 0x1299-0x12bb repeats clamp_mix at 0x1230:
                     //   114 ops, 96.8% agreement, 1 interleaved instruction, saves 113 ops
```

* **The index.** Every function entry in the symbol table is walked once per image
  over direct branches and fall-through (a call falls through unless its callee is
  no-return; another entry, a return and an indirect jump end a path) and each
  instruction is lifted with the raw translator. A function is a twin when the walk
  saw all of it, exactly one of its instructions returns, and its body without that
  instruction and without stack-frame instructions (a constant stack-pointer step
  that otherwise only pushes or pops registers or sets flags; a pushed constant is
  a call argument and counts) holds at least `min_ops` p-code ops. The index is keyed by the entry set and the thresholds, so `decompile-all
  --jobs N` and a serial run list the same candidates.
* **The shape.** A twin's instructions must appear in the reporting function in
  order with equal op shapes (opcodes, operand space classes and sizes). Up to four
  unrelated instructions, none of them a call, may sit between two matched ones,
  because the scheduler interleaves the caller's loads and moves with an inlined
  body.
* **The operands.** Registers and temporaries are values: each write starts one,
  and a value of the twin maps to exactly one value of the region, so the match is
  register-neutral and a register reused for a second purpose is two values. The
  next instruction's address (a pushed return address, a `cmov` skip) is relative
  on both sides. A stack displacement may differ, because an inlined copy
  addresses its caller's frame (and a pointer argument may become the caller's
  frame). Any other constant must be equal, and a direct call or a jump to another
  function (a tail call) must reach the same callee, or the region is refused
  whatever its agreement: two functions written alike in the source differ in a
  field offset, a string or a callee, and an inlined copy does not. A branch must land on the instruction matched to the
  twin's target, or outside the region where the twin leaves its body.
  Commutative operands may be swapped. Agreement is the share of agreeing
  operands, every operand of an interleaved instruction other than a frame
  instruction counting as a disagreement.
* **The refusals.** A region below `min_agreement` percent is not listed. Nor is a
  region where a matched instruction reads a value an interleaved instruction
  wrote over the one the twin reads there (a register copy of that value
  excepted): coreutils' -O0 `any_non_remote_file` is `any_remote_file` with an
  `xorl $1, %eax` before the test. Writes before a jump or a return are not
  followed past it, because the next address is reached from elsewhere, and
  1-byte writes are not followed at all: SLEIGH re-reads a flag to keep it
  through a shift by a constant, so the twin's `sar` would read a flag the
  caller's interleaved `add` set (`site_c`). Nor is a
  region where an interleaved instruction sets an argument of one of its matched
  calls or tail jumps: it writes an argument register of the default prototype
  model that reaches the call, along the region's control flow, before anything
  writes it again, or it pushes a value (a push that is not a frame instruction).
  A raw call lists no arguments, so the operand match cannot see that the twin's
  call would get another value there: such a region is a function written like
  the twin (`hdflush` and `hddown` in sysvinit differ in one `or $0x20,%esi` before
  a call), not a copy. Nor is a region where an interleaved instruction is a
  conditional branch to an address inside the region past its first instruction:
  it adds a path the twin lacks (bash's `it_init_enabled` is `it_init_builtins`
  with one more test in the loop). The caller's own work interleaved into a real
  inline site (a counter bump, the return value's `xor`, a store placed between
  the body's blocks or after the caller's `ret`) passes. Every argument register
  counts as an argument of every call, so a caller value that gcc keeps in an
  argument register across a call it knows leaves the register alone (`-fipa-ra`)
  also refuses a real inline site. A region that matches every
  instruction of its function (a duplicate of the twin) and a region that shares
  an address with its twin are not listed either. Of overlapping regions the one
  with most ops is kept.

The value is `report[:<min_ops>[:<min_agreement>]]` (defaults 40 and 85) and may join
excision runs separated by `;`. The fixture
`decompiler/crates/kuna-analysis/tests/fixtures/outlinetwin.c` inlines one helper at
four sites, three of them with interleaved caller instructions, beside four unrelated
bodies of the same size; `tests/stages/kuna-outline-report.xml` pins all four sites
and no report for the controls. `outlinetwin_siblings.c` beside it holds one case per
refusal (a tail call to another function, an argument register changed before a
call, a pushed register where the twin pushes a constant, a call inside the region,
one more test in the twin's loop, a tested value rewritten) and four copies that still report, two of them with the caller's own instructions
inside the body or after its `ret`; `decompiler/crates/kuna-cli/tests/outline_report_cli.rs`
checks them.

### Calling the twin (`outline twin`)

`--option outline twin` acts on the report: where a region can be proved to do what a
call of its twin does, the function prints that call in its place.
`twin@<entry>` restricts it to one twin, and the report's thresholds follow as
`twin:<min_ops>:<min_agreement>`. `p8_structure/kuna_outlinecall.rs` holds the proof
and the lift. x86-64 only.

```text
int site_a(int a0,unsigned int a1,unsigned int a2) // warn: outline twin: 0x1264-0x1283 is now the call to clamp_mix at 0x1230 (114 ops)
{
  return clamp_mix(a0,a1,a2) * 3;
}
```

The excision above works on basic blocks and refuses a call, a store and a second
exit. This form does not use it. The function is decompiled as it is first, then the
proof decides on the raw p-code. Where it holds, the function is decompiled once more,
and the flow follower is served other instructions for the region's first addresses
(`kuna_sleigh::kuna_pcodeoverlay`): copies into the argument registers, `call twin`, and
a jump to the region's exit. Every later pass sees an ordinary call, and the rest of the
region is never reached. The overlay is up for that one flow only, and the plan for that
one drive.

* **The proof.** The matched pairs run together, the twin from its entry and the region
  from its start, each register byte holding a named value: the caller's byte as the
  region starts, the output of an op whose inputs were equal on both sides, a constant,
  or nothing known. Where paths meet, bytes that were equal on both stay equal. On every
  path a load, a store and a branch must have equal operands, a branch must lead both
  sides to the same pair, and a call must reach the same callee with equal arguments.
  Where nothing exact tells the callee's parameters, every argument register counts. One
  the twin sets nothing in must be one the region sets nothing in either.
  The report's agreement score plays no part.
* **The arguments.** The register the region first reads where the twin reads a
  parameter holds that argument; a parameter the region takes from a constant or from
  two registers refuses it. The call is locked to the twin's declared prototype, or to
  the one the twin recovers when it is decompiled alone. It is refused when that
  prototype is not where the calling convention puts it, when the twin reads a register
  it does not list, or when it lists one the twin does not read.
* **What lives on.** The registers the caller reads after the region come from a
  backward pass over its body, callees included. Each must hold the twin's result, a
  value from before the region (copied around the call) or a constant. A second value
  the region computes refuses it. So does a second exit.
* **The caller's own instructions.** One the scheduler put inside the region goes before
  the call when it can trade places with every matched instruction above it, else after
  the call when it can with every one below it. A store or a load through a register may
  alias any other; two fixed addresses are compared. One that lowers the stack pointer
  stays before the call and one that raises it stays after, since the call may read the
  locals. One that runs on some paths only, or that belongs between two matched
  instructions, refuses the region.
* **The stack.** A matched instruction that uses the stack refuses the region. The
  matcher leaves the twin's own frame instructions unpaired, so `frame.rs` follows them
  along each path: a push must save a register a call keeps, still unchanged, for the
  pop that restores it. Any other push passes an argument on the stack, which the proof
  compares with nothing, and refuses the region. So does a
  leaf caller that keeps values below its stack pointer: the region left that red zone
  alone, and a call would push over it.
* **The function's own result.** A value a call merely leaves in its result register is
  not seen returned, so the function's recovered result is locked to what its first
  decompile found, unless a declaration gives it. The lock lasts for the pipeline only.
  A function that does not return its value in one register keeps its regions.
* **What the function shows.** `shown.rs` compares the two decompiles. The parameters
  with their types, the return type, the arguments of every call outside the regions and
  the returned values must be the same, save that a value the region computed may be the
  twin's result. It may read no register that nothing sets, or that a call leaves behind,
  unless the first decompile reads it too, and each store must write a float where the
  first decompile does. Each call inside a region
  must also print with as many arguments as its pair in the twin's own decompile.
  Otherwise the first decompile stands and every region of the function stays.

A refused region leaves the body as it is, and the header says why:

```text
warn: outline twin: 0x1527-0x155a repeats mix_of at 0x14e0 but stays: the copy uses the stack at 0x154c
```

A region that repeats the twin in the source without having been inlined from it is
called too: the call does the same. `tests/stages/kuna-outline-twin.xml` and
`decompiler/crates/kuna-cli/tests/outline_twin_round_trip.rs` check the calls, the
refusals and, by running it, the printed C.

A switch can itself be a loop header. In `RegionStructurer::try_switch_cases`, a
case backedge to that same switch is an internal loop edge, not a terminal
continue to an enclosing loop. It nominates the switch as the exit so
`BlockGraph::new_block_switch` restores a self-edge after collapsing its cases;
the loop schema can then wrap the switch. Backedges to a distinct enclosing loop
head retain their existing continue treatment. Treating both forms alike drops
the internal edge and emits a one-shot switch that loses later iterations.
GCC and Clang emit this shape for `for (;;) switch (f(x)) { ... }`: one jump
table at the loop head, with every case but the default jumping straight back.
The rule is shared by every architecture. When such a switch also has a case
leaving to a different exit block, one switch exit cannot carry both edges, so
the schema declines and the ordinary collapse structures the loop. Folding it
anyway dropped the backedge as well. The same holds beside a case that
continues an enclosing loop: that edge survives the collapse, so
`new_block_switch` would restore no self-edge, and a switch that is its own
exit folds only when no such continue case remains. A direct edge from the
switch to itself makes it its exit in the same way; Clang emits one for an
empty case when no range check precedes the table. An x86-64 compact switch with a retry
case therefore prints its biased selector inline (`switch(mode - 5)`), exactly
as it does with `regionstructure off`; its earlier `switch(mode)` came from
that lossy fold, rescued only when the structurer later stranded.

The self-edge that `new_block_switch` restores leaves the folded switch as a
block whose only edge loops back to itself. When the dispatch loop is a case
of an outer switch, such a case is not a continue either: folding it as a
terminal case would make its self-edge internal and drop the inner loop, so
the outer switch declines until the loop schema has wrapped it.

A folded switch keeps at most one successor, as it does in `CollapseStructure`,
where every case reaches the one exit. A continue case adds a second kind of
exit: its backedge survives the fold as an out-edge of the `BlockSwitch`. When
that edge's loop head is not the switch's exit, the folded switch would be a
block with two successors whose last statement is a switch, and the if and loop
schemas, which read any two-successor block as a condition, printed it as one:
`if` followed by the whole switch statement a second time, which is not C.
`RegionStructurer::try_switch_cases` declines such a fold. Usually the exit is
only the unfolded rest of one case, a case that runs an inner loop before it
continues (bash `man2html`'s `scan_format` at `-O0`); once the loop and
sequence schemas have folded that rest into the case, every case continues and
the switch folds as the source wrote it, the inner loop inside its case. When
nothing else can move, because cases that `break` rejoin after the switch, the
schema runs once more with `split` before any edge is virtualized: each
continue case whose loop head is not the kept successor becomes a `BlockGoto`
to that head, which `loopcontinue` prints as `continue;`, and the switch then
folds with the one exit. Continue cases to two different loop heads keep the
first case's head and split the rest.

A continue case is a case entered only from the switch. A loop's `if (p ==
NULL) continue;` in front of a switch whose `continue` arms run the loop
increment jumps to the same block those arms reach, so that block has a second
predecessor outside the switch. Taken as a continue case, it was folded into the
`BlockSwitch`, and the null test's edge to it moved onto the switch itself: both
of the test's edges then led to the switch, merged into one, and the test was
listed in front of the switch with its branch printed nowhere (`switch
(p->type)` read through a null pointer). `RegionStructurer::try_switch_cases`
leaves such a case to the exit rule, which makes a case with a second
predecessor the exit as `ruleBlockSwitch` does, so the null test folds as an
`if` around the switch or as a `continue;`. The shape is the compiler's for any
switch whose arms all continue, return or do not return: a gcc -O0 jump table
over dense cases lost its null test the same way as the compare tree
`loweredswitch` re-rolls from sparse ones.

### A fold is entered only at its entry (`foldentry`)

Every schema of both engines collapses a set of components into one node,
and `block.rs (BlockGraph::self_identify)` then moves each edge that enters
the set from outside onto the new node. For the first component, where the
node starts, that is the same jump. For any other it is not: the jump would
land at the start of the fold, and where its source also jumps to the first
component the two edges merge and a conditional branch prints nowhere, as the
null test above did. The upstream schemas never build such a fold, because
each requires the components after the first to be entered only from inside
it. `self_identify` counts every edge it moves from a later component
(`BlockGraph::side_entries`), and
`decompiler/crates/kuna-decomp/src/p8_structure/kuna_foldentry.rs (kept)`
reads the count when a structuring finishes. A debug build panics, so a test
that reaches such a fold fails. The region structurer reports the structuring
as failed, and `ActionBlockStructure` structures the function again with
`CollapseStructure` from a fresh copy of the blocks. A `CollapseStructure`
result that moved an edge is replaced by the structuring in which every edge
but a switch's own is a goto (`kuna_foldentry.rs (mark_every_jump)`), which
prints each jump as written. The check adds one comparison per edge a fold
moves. On the decbench corpus (both levels, 513 binaries) no function moved an
edge before the continue-case rule above was fixed, nor after.

Whatever produced it, no schema puts a block that prints a statement into a
condition slot. `kuna_switchcond.rs (renders_branch)` is false for a switch, an
`if`, a loop or a goto at the end of any nesting of lists, and the if/else,
if-then, short-circuit, while-do, do-while and if-goto folds all require it.
`structure()` checks the finished tree with `kuna_switchcond.rs
(misplaced_condition)` and reports non-convergence on a hit, so
`ActionBlockStructure` falls back to `CollapseStructure`, which cannot build
such a tree. The printer holds the last line (§9).
