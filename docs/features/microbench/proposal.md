# microbench: in-crate benchmarks for SLEIGH lifting and function decompilation

kuna measures speed in two places, and neither one says which component got
slower.

- `scripts.pipeline.timeit` times a `kuna decompile` process with an option off
  and on, then reports the change against the process's whole wall-clock time.
  That time includes process startup, image load and `.sla` load. A pass that
  doubles its own cost can therefore stay under the +5% budget.
- The nightly run (`scripts/nightly/bench.py`) compares the total CPU time of a
  decbench sample with the previous night. It finds a regression only after the
  change is merged, and it does not say which crate or pass caused it.

`KUNA_ACTION_PROF` reports where one run spends its time, but there is no
baseline to compare it with. No crate has a `benches/` directory.

## What this makes possible

For a change to a decompiler pass, compare the branch with `main` on the same
machine:

```sh
cd decompiler
git switch main      && cargo bench -p kuna-decomp --bench decompile -- --save-baseline main
git switch my-change && cargo bench -p kuna-decomp --bench decompile -- --baseline main
```

The intended output (the names are the proposed benchmark ids, the numbers are
illustrative):

```
decompile/boolless      time: [41.2 µs 41.5 µs 41.9 µs]  change: [-0.8% +0.1% +1.0%]  No change in performance detected.
decompile/lzcount       time: [97.0 µs 97.6 µs 98.3 µs]  change: [+18.9% +19.6% +20.4%]  Performance has regressed.
```

The time covers only `decompile_func` and `print_c`. Architecture and image
loading happen once, before measurement starts.

## Scope

Two crates. Both sit on the path of every native decompile, and both already
have fixed, checked-in inputs.

**`kuna-decomp`, bench `decompile`.** Setup runs `decompile_func` and then
`print_c` for each function in the five datatests that `tests/decompile_e2e.rs`
already uses: `boolless`, `ccmp`, `gp`, `lzcount` and `condexesub`, five
architectures. A sixth case is the datatest function with the most p-code ops.
Part 1 selects it once and pins it by name, so the set does not change when the
corpus grows. The setup code shared with `decompile_e2e.rs` moves to
`tests/common/` and both files use it.

**`kuna-sleigh`, bench `lift`.** It lifts every instruction of each golden
fixture in `tests/golden/vectors/lift/` to raw p-code: 16 languages and 1171
instructions, one benchmark id per language. It loads the `.sla` and image
before measurement, as `tests/golden_lift.rs` does. A separate `sla_load` id
times loading one `.sla` (x86-64), because every `kuna` process pays that fixed
cost.

**Harness.** criterion 0.8 as a `dev-dependency` of those two crates, with
default features off and only `cargo_bench_support` on. Its `--save-baseline`
and `--baseline` options provide the A/B comparison above without extra
tooling. divan is lighter, but it has no saved baselines.

**Specs.** The benches load compiled `.sla` from `specs/`, the same way the
workspace tests do. If a spec is missing, the bench fails with the same message
the tests print. It never skips. In a linked worktree they use the main
checkout's `.sla` through the links described in `docs/agents.md`.

## Parts

1. `kuna-decomp`'s `decompile` bench, the shared setup moved to `tests/common/`,
   the criterion dev-dependency and one paragraph in `docs/agents.md`, "Adding
   features": for a change to a pass, attach the `--baseline main` comparison
   next to the `timeit` result.
2. `kuna-sleigh`'s `lift` and `sla_load` benches.

Neither part changes decompiler output, baselines, options or CI. No `make`
target runs the benches.

## Not in scope

- Other crates. `kuna-analysis` (function discovery), `kuna-jvm` and
  `kuna-slacomp` are candidates once these two have been used for a while. The
  driver crates (`kuna-cli`, `kuna-console`, `kuna-harness`, `kuna-wasm`,
  `kuna-ghidra`, `kuna-lift-diff`, `kuna-managed`) have no hot path of their own.
- A CI gate. Wall-clock times on shared runners vary too much to block a PR.
- Changing the `timeit` speed budget or what it measures.

## Cost

`cargo test --workspace` compiles the dev-dependencies of every package it
tests, so the `make rust-test` gate and the CI `rust-test` job also compile
criterion and its dependencies. Part 1 measures the cold and warm build time of
`make rust-test` before and after the change and reports both. If the increase
is not small, the benches move to a `decompiler/bench/` crate outside the
workspace, with its own `Cargo.lock`. That crate would depend on `kuna-decomp`
and `kuna-sleigh` by path.

## Open questions

- Should the benches live in each crate, as proposed, or in one crate outside
  the workspace from the start? The proposal keeps them in-crate unless the
  build-time measurement in Part 1 rules that out.
- Should the `docs/agents.md` paragraph ask for the `--baseline main` comparison
  for every pass change, or only when `timeit` reports a delta near the budget?
- Is criterion's default sample time acceptable for the six decompile cases, or
  should Part 1 set a shorter `measurement_time` so a full run fits in about a
  minute?
