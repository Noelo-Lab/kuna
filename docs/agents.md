# Working on kuna

Kuna is a Rust decompiler with per-run controls. Start with the installed binary or
`decompiler/target/release/kuna`. These queries work offline.

```sh
kuna --help                             # commands
kuna docs --json                        # index of embedded manuals
kuna catalog --engine all --search TEXT # find options by name or symptom
kuna catalog --option NAME --json       # values, default and guidance for one option
```

Pass `--option NAME VALUE` on a decompilation. Use `kuna docs cli` for flags and
output schemas, `kuna docs phases` for the native phase model, and `kuna docs jvm`
for Java and Kotlin inputs.

## Source map

The Cargo workspace is in `decompiler/`. Under `crates/`, `kuna-cli` dispatches
commands, `kuna-analysis` loads images and discovers functions, and `kuna-decomp`
runs the native passes. Its source groups knowledge/configuration under P0 and
partition through emission under P1–P9. Look up actual pass order in
`kuna-decomp/src/infra/universalaction.rs` (`universal_sched`). Each phase folder
has an owning chapter with an `Anchors:` block. [Phase specification](spec/00-overview.md)

`kuna-sleigh` and `kuna-slacomp` read and compile processor specs.
`kuna-console` builds `decomp_dbg` and `kuna-harness` builds `decomp_test_dbg`.
Non-native engines live under `decompiler/managed/`. The Ghidra and web front-ends
live under `integrations/`. [Managed engines](../decompiler/managed/README.md)

## Build and test

In the main checkout, `make` builds release binaries and processor specs. For Cargo
commands, work in `decompiler/`. Run the gates locally before each commit.

| Gate | Expected result |
|---|---|
| `make test` | `tests/datatests/` matches `docs/baseline.json` (675/675) |
| `make test-stages` | `tests/stages/` matches `docs/baseline-stages.json` key for key |
| `make rust-test` | Workspace tests and generated option catalogs pass |
| `make check-spec` | Chapter anchors, source paths and phase ownership resolve |
| `make test-jvm` | Every pinned JVM corpus output matches (Java section changes only) |

Run the JVM tests only when a change touches the Java section: `decompiler/managed/`,
`kuna-cli`'s `src/managed.rs`, `src/managed/` and `tests/jvm_cli.rs`, `tests/cli/jvm-*`,
`docs/options-jvm.md`, or the workspace `Cargo.toml` and `Cargo.lock`.
`scripts/jvm_scope.py` holds this list and compares your tree with its merge base on
`origin/main`. Without such a change, `make test-jvm` does nothing, and `make rust-test`,
`make lint` and `make test-cli` leave out the JVM crates and cases. CI applies the same
rule to each PR and push, and the nightly runs everything. Pass `JVM=1` to force the JVM
tests or `JVM=0` to skip them.

CI also runs `make test-tools`, `make lint` and `kuna catalog --check`. Use temporary
state directories for Python tooling tests. For same-repo PRs, the `full-ci` label
triggers the workspace suite in CI.

- Keep local RAM usage below 90%. Stop the build or test if it reaches that level
  and ask the user before continuing above the limit.
- In a linked worktree, reuse the main checkout's compiled specs. Set
  `KUNA_SPECS`/`SLEIGHHOME` for the CLI and symlink the main tree's `.sla` files
  at matching paths under the worktree's `specs/` for the Cargo suite. Never run
  `make specs` in the worktree. Build with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
  CARGO_PROFILE_TEST_DEBUG=0`, then delete the worktree's `decompiler/target/debug`.
- Register integration tests in the crate's `tests/integration.rs` with
  `#[path = "x.rs"] mod x;` and `use crate::common;`. Use a separate `[[test]]`
  for process-global mutations or a test that relaunches itself by name.
  Run one module with `cargo test -p PKG --test integration x::`.
- Processor specs are required. An absent optional external toolchain can skip its
  test, and so can one too old for the test or unable to build for its target. The
  test prints why. Any other build failure with an installed toolchain fails the test.
  CI sets `KUNA_REQUIRE_GO`, so a Go test that checks it cannot skip there. On Windows,
  Linux round trips run in WSL (`KUNA_TEST_WSL_DISTRO` selects the distro). Keep
  run-only Linux executables there with the `.exe` suffix. Omit that suffix on
  Linux binaries kuna reads. See `decompiler/crates/kuna-cli/tests/common/linux_host.rs`.

## Adding features

- Gate judgement calls behind a named option. A strict correctness fix ships
  unconditionally with a one-pass stage test. Extend a related option or add a
  value to it when refining an existing feature.
- Put new native logic in `kuna_<slug>.rs` in its phase folder. For a new option,
  add its `[[settable]]` row as `decompiler/crates/kuna-decomp/phases.d/NNNN-<option>.toml`
  (`NNNN` one past the highest there) with every field filled, including tier and
  symptoms, and add a handler in `src/p0_knowledge/kuna_option_dispatch.rs`.
  Recapture `tests/fixtures/phase_catalog_rows.json` as `tests/catalog_bytecompat.rs`
  shows. Regenerate `docs/options.md` with `kuna catalog --markdown > docs/options.md`.
- The catalog gives the product default. Use mode presets for size and risk trade-offs.
  A target-specific feature defaults on for that target. Name it in the first
  sentence of the catalog row and verify byte-identical output off target.
  A default-on change must preserve 675/675 assertions and meet the speed budget.
  Pin upstream spelling per affected datatest with `<com>option NAME off</com>`
  when appropriate. Compare speed within one profile.
- Add JVM options to `decompiler/managed/kuna-jvm/options.toml`. Keep Vineflower
  and bundled plugin rows one-to-one with upstream. Give kuna-specific rows a
  `jvm_` name and `source_decompiler = "kuna"`. Require full JVM corpus parity
  for default-on. Run `kuna catalog --engine jvm --markdown > docs/options-jvm.md`
  and update `docs/spec/11-jvm.md`.
- Describe each new behavior in the owning spec chapter in the same PR. Include
  an end-to-end stage test for a native feature (option off and default) and a
  measured speed delta. Submit one feature per PR and open a draft `[PROPOSAL]`
  first for large or multipart features. [Standing requirements](improvement-pipeline.md#standing-requirements-every-pipeline-pr-must-satisfy-these)
- For each added stage XML, run
  `kuna test --datatests --datatests-dir tests/stages --save-baseline docs/baseline-stages.json`.
  The file holds only the sorted passing keys, so on a conflict re-record it on the
  merged tree. No test pins a registry-wide or corpus-wide total; do not add one,
  because every parallel PR would edit it. Re-pin `docs/baseline.json`
  only for an intentional upstream sync or deliberate default change and name the
  reason in the commit. [Stage test conventions](../tests/stages/README.md)

## Conventions

- Match surrounding module and method names. Reserve ElementIds 4000+ and
  PcodeOp addlflags bits from 0x1000 for kuna. Keep comments short at the file or
  function level, using inline comments only for a confusing workaround.
  `decompiler/cpp/` citations identify upstream source. [Ghidra revision and sync](history.md)
- Keep build artifacts (`decompiler/target/`, `*.sla`) out of commits. When other
  agents may use sibling worktrees, avoid `git stash` because all worktrees
  share it. Copy a file aside or use another checkout for comparisons.
- Commit milestones with descriptive messages. Prefix automatically created public
  PRs, issues, replies and comments with `[AUTOMATED]`. Include that marker in
  automated commit messages. Open a PR directly, omit maintainer mentions, lead
  with a runnable example and keep the body under one screen. Leave internal
  process out. End with `Model: <model id>`. Read [PR body conventions](pr-bodies.md)
  before opening or editing a PR.

## Doc map

Use the guide for the part you are changing.

- **Native engine** · [Phases](phases.md) · [Modes](modes.md) · [Options](options.md) · [Default decisions](option-surface-study.md) · [Language recovery](multilang.md) · [Analysis tier](missing-ghidra-analyses.md)
- **JVM engine** · [Usage](jvm.md) · [Options](options-jvm.md) · [Benchmarks](jvm-benchmark.md)
- **Front-ends and processors** · [CLI](cli.md) · [Ghidra](ghidra-integration.md) · [Browser](web-integration.md) · [SLEIGH specs](sleigh-specs.md)
- **Development tools** · [Improvement pipeline](improvement-pipeline.md) · [RE pipeline](re-pipeline.md) · [DecBench](decbench-loop.md) · [Observatory](observatory.md) · [Pre-PR checks](prepr.md)
- **IR against machine code** (developer check) · [kuna-semcheck](../decompiler/crates/kuna-semcheck/README.md)
- **Build and release** · [Dev container](devcontainer.md) · [Nightly CI](nightly.md) · [Release process](release.md)
