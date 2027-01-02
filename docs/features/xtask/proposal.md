# xtask: one local command for the pre-commit gates and worktree setup

Before each commit a contributor runs five gates by hand (`docs/agents.md`, "Build
and test"), and CI's `gates` job runs more: `make test-tools`, `make lint`, the
spec-tree completeness check, `make test-cli`, `kuna catalog --check`,
`scripts.repipe.counters --check`, the `docs/options-jvm.md` freshness diff and the
ghidra-sim harness. Nothing local runs that list, so a branch that passes all five
gates can still fail CI on a step the contributor did not know about.

A linked worktree needs more manual steps: export `KUNA_SPECS` and `SLEIGHHOME`,
link each compiled `.sla` from the main checkout, turn off incremental builds and
debug info, never run `make specs`, and delete `target/debug` afterwards.
`tools/pipeline/worker.sh` does this for pipeline workers. Everyone else follows
the prose in `docs/agents.md`.

## What this makes possible

```sh
cargo xtask preflight
```

The intended output (the step names are real, the timings are illustrative):

```
[ 1/12] test-tools ............................ ok      4s
[ 2/12] binaries .............................. ok    212s
[ 3/12] specs (main checkout, 158 .sla) ....... ok      0s
[ 4/12] lint .................................. ok     31s
[ 5/12] test .................................. ok     88s   PARITY OK 675/675
...
[12/12] rust-test ............................. FAIL  401s
        rerun: cargo xtask preflight --from rust-test
peak memory 71%
```

In a linked worktree, the same command uses the main checkout's specs, applies the
low-disk build settings and removes `target/debug` on exit. For a manual session,
`cargo xtask worktree link` and `eval "$(cargo xtask worktree env)"` do the same.

## Design

**Crate.** `decompiler/xtask/`, a workspace member with `publish = false` and no
dependencies, like the `xtask` crates in other Rust projects. It uses only `std`
and adds nothing to `Cargo.lock` besides its own entry. A test checks that its
`[dependencies]` stays empty.

**Alias.** `decompiler/.cargo/config.toml` holds `xtask = "run -q -p xtask --"`.
A root `.cargo/config.toml` holds the same command with
`--manifest-path decompiler/Cargo.toml`. Cargo gives the deeper file precedence,
so `cargo xtask` works from the repo root and from `decompiler/`. The binary
locates the repo root itself, so its behaviour does not depend on the working
directory.

**`preflight`.** It runs a fixed table of steps in the order the CI `gates` and
`rust-test` jobs run them. Each step is either a Makefile target (`make test`,
`make lint`, ...) or, for CI-only steps, the command CI uses. The Makefile
remains the single definition of each gate; xtask only orders and supervises
the steps.

- It stops at the first failure and prints the rerun command. `--from STEP`,
  `--only STEP[,STEP]` and `--keep-going` change that, and `--list` prints the
  table.
- A guard samples system memory while each step runs, using `/proc/meminfo` on
  Linux and `vm_stat` plus `hw.memsize` on macOS. Above `--max-mem 90`
  (`KUNA_MAX_MEM_PCT`) it stops the step's process group and exits with a
  distinct code. That enforces the 90% rule in `docs/agents.md` instead of leaving
  it to whoever is watching.
- A step whose external toolchain is missing is reported as `skip` with the
  reason. Under the existing rule a build failure with the toolchain installed
  is still a failure.
- A unit test reads `.github/workflows/tests.yml` and fails when the `gates` or
  `rust-test` job gains a `run:` step that the table neither runs nor lists as
  CI-only (for example the web suites, which need Chrome). This catches drift
  between local and CI runs when the workflow is edited, not on the next red CI
  run.

**`worktree link | env | clean`.** This ports `worker.sh`'s `link_specs`,
environment block and cleanup trap. A linked worktree is detected through
`git rev-parse --git-dir` against `--git-common-dir`, and the main checkout is
the parent of the common dir. If the main checkout has no `.sla`, it fails with
"run `make specs` in the main checkout". It never compiles specs in a worktree.
`preflight` calls `link` at startup and `clean` on exit when it runs in a linked
worktree.

## Parts

1. The crate, both aliases, `preflight` with the memory guard, the CI coverage
   test and the empty-dependency test. Add `-p xtask` to `make lint`. Document
   `cargo xtask preflight` under "Build and test" in `docs/agents.md`.
2. `worktree link | env | clean`, with `preflight` calling them in a worktree.
   `tools/pipeline/worker.sh` replaces its own `link_specs` and trap with
   `cargo xtask worktree link` and `clean`.

Each part is one PR. Neither changes decompiler output, the baselines or any
option.

## Not in scope

- Replacing the Makefile or changing CI. CI keeps calling `make`. Whether CI
  should call `cargo xtask preflight --ci` later is a separate decision.
- Porting the Python tooling (`scripts/`, `tools/`) to Rust.
- Building on Windows without `make`. Steps shell out to `make`, so Windows
  still needs it. Moving each command into the table would remove that need,
  at the cost of a second definition of every gate.

## Open questions

- Should `preflight` call `make` targets (one definition, `make` required) or
  own the commands (no `make` needed, two definitions kept equal by the coverage
  test)? This proposal picks `make`.
- Should the crate live at `decompiler/xtask/` (inside the workspace, the
  default) or at the root with its own manifest (outside `cargo test --workspace`,
  but a second `Cargo.lock`)?
- Should the default run include the ghidra-sim harness (about 2 min), or should
  it go behind `--full`, like the five gates the docs list today?
