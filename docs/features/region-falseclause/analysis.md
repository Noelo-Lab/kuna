# region-falseclause — the region ITE schema missing Ghidra's `i == 0` if-then arm

Issue: [Noelo-Lab/kuna#2227](https://github.com/Noelo-Lab/kuna/issues/2227).

## The gap

The region structurer's structural ITE schema (`match_acyclic_ite`) folded
if/else (`try_if_else`) and the **true-edge** if-then
(`try_if_then_true_clause`, Ghidra `ruleBlockIf` `i == 1`, no condition
negation). The mirror shape — the clause on the **false** edge
(`ruleBlockIf` `i == 0`, which needs `negateCondition`) — was not implemented;
`docs/spec/08-structuring.md` documented it as deliberately left to the
virtualize fallback.

Both orientations are the same reducible diamond; only the branch sense
differs:

```
true-clause (handled):          false-clause (missing):

        cond?                       cond?
       T/    \F                    T/    \F
        ▼      ▼                    │      ▼
     clause   after                after  clause
        └─────►│                    ▲      │
               ▼                    └──────┘
              join                  join
```

In the false-clause orientation the true edge reaches `after` directly and the
false successor is a single-in/single-out clause that falls through to
`after`; the C source is `if (!cond) clause;`.

## Why it matters at scale

A real AArch64 VM dispatcher (`libshpssdk.so`, `sub_1eb46c`, 94,256 bytes,
~23.5k instructions, ~4k blocks) contains **3,840 identical false-clause
diamonds**. Every ITE attempt declined each one, so the schema cascade fell
through to `virtualize_one_edge`, which removes one edge per round while every
round re-scans all live components (`0..n` across six schemas). The result is
the quadratic repeated-failure scan the round cap and per-function watchdog
exist to stop:

| build | result on `sub_1eb46c` |
|---|---|
| kuna v1.1001 (before the early-stranded guard) | `per-function decompile budget exceeded (120 s) in region structuring`, no C (without the watchdog the run exceeded 600 s) |
| current `upstream/main` `7b341790e` | 6.2 s: `STRANDED … (round 3843)` early exit, then the `CollapseStructure` fallback prints the C |
| `upstream/main` + this change | 7.1 s: region converges natively (`ok=true`, 3,840 folds, 0 gotos), no fallback |

The C produced by the region path with this change is byte-identical to the
`CollapseStructure` output (the current default fallback) on the witness and on
the large function; the change closes the documented capability gap and removes
the wasted failed region attempt on this shape.

Current `main` no longer times out on this function because of the
`components_stay_apart` / stranded early exit and the Collapse fallback
(#2019 and earlier). This change is the root-cause completion: the primary
region path now folds the arm itself instead of detecting failure and deferring
to the ported Ghidra engine.

## The fix

`try_if_then_false_clause` mirrors `try_if_then_true_clause` with the edge
orientation swapped:

1. require a two-out, non-switch, branch-rendering condition with both decision
   outs free of back/goto/irreducible flags;
2. `clause = false out`, `after = true out`; require the clause to be
   single-in/single-out, non-switch/non-goto, and its only out to be `after`;
3. call `negate_condition_rec(bl, true)`, which swaps the two edges and records
   the deferred data-flow flip (the `CBRANCH` boolean is negated when the
   output is realized, the same mechanism `ruleBlockIf i == 0` uses);
4. `new_block_if(bl, clause)` folds the clause as the true arm.

The arm is gated by `option regionfalseclause` (default off). With it off the
ITE schema is the base one, and output is byte-identical to `main`. With it on,
functions the region path used to hand to `CollapseStructure` are structured by
the region path itself, so their printed shape can change: forced on in every
stage test, seven pinned chainassoc/loopcontinue/regionedgeorder assertions
re-associate nested `&&`/`||` chains or pick a different loop/guard-return
shape. On decbench O2 (270 binaries, 75,166 functions) turning it on changed
188 functions (77 distinct), every one control-flow equivalent: re-associated
`&&`/`||` chains, loops restructured with the same order of effects, and 18
gotos removed (crc32_combine/crc32_combine64) with none added.

## Verification

- `p8_structure::region_structurer::tests::false_clause_if_then_folds_after_negating_the_condition`
  — schema-level red/green witness on a synthetic three-block diamond.
- `false_clause_if_then_declines_a_clause_with_another_predecessor` — the
  single-in clause admission guard.
- `tests/stages/kuna-regionite-falseclause.xml` — end-to-end x86-64 bytechunk
  of the `if (x != 0) y = 1;` shape; identical guard/assignment/return with
  `regionfalseclause` off (the region path gives up and the Collapse fallback
  prints the guard) and on (the region path folds it), zero `goto`.
- `make test`, `make test-stages`, `make check-spec`, `kuna catalog --check`.

The proprietary `libshpssdk.so` is not redistributed; the committed witness is
the minimal position-independent bytechunk above.
