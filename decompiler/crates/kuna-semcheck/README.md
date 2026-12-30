# kuna-semcheck

`kuna-semcheck` answers one question about a decompiled function: **does kuna's final IR
compute what the machine code computes?** It runs both from the same random machine state
and compares the calls they make and their arguments, the memory they write outside the
frame, and the value they return. It needs no source code. When the two differ, it prints
the input that shows it and what each side did.

It is a developer tool. No shipped binary links it and nothing it does changes kuna's
output. Everything it owns is in this folder, and [it can be removed](#removing-kuna-semcheck)
in a few steps.

## Quick start

```sh
make binaries specs     # once
make semcheck           # decompiler/target/release/kuna-semcheck

K=decompiler/target/release/kuna-semcheck
$K check ./prog main parse_args          # some functions of a binary
$K check ./prog --all --jobs 10          # every function
$K localize ./prog parse_args            # which rule a difference comes from

make semcheck-corpus    # every function the test corpus decompiles, against baseline.json
make test-semcheck      # the tool's own tests
```

`make test-semcheck` also runs the tests of `scripts/`, which need:

- Python 3.11 or later with `unicorn==2.1.2`. For a virtual environment, pass
  `PYTHON=path/to/venv/bin/python`.
- `z3` on the `PATH`. The workflow uses the one from `pip install z3-solver==4.13.3.0`.
- `clang`, `ld.lld`, `llvm-nm` and `llvm-objdump`. The workflow uses LLVM 21. `CLANG`,
  `LD_LLD`, `LLVM_NM` and `LLVM_OBJDUMP` name versioned ones, such as `CLANG=clang-21`.

The other two targets need none of these.

A difference looks like this (stage test `kuna-narrowext`, with the option that brings
the bug back):

```
ins16  DIFFERS  (run 1 of 256)
  contract u64 ins16(unsigned a, unsigned short b)  (ins16.c)
  input    a0=0x00007fff (r0)  a1=0x0000007f (r1)
  machine  r1:r0 = 0x000000008000007f
  kuna     int4 ins16(int4 a0, uint4 a1) = 0x8000007f; as u64 0xffffffff8000007f
```

## What it can and cannot tell you

- `DIFFERS` is a concrete run in which the two sides did different things. It is not yet a
  kuna bug: most false ones so far were this tool's own. Work through
  [docs/triage.md](docs/triage.md) before naming a cause.
- `AGREES(n)` says that `n` random runs agreed. It is not a proof, and rare inputs are
  missed. Of faults planted in the IR, [three in four are caught](docs/mutation.md). Of 22
  real past bugs put back one at a time, 7 were caught, and 11 when a C prototype was given.
- It checks **the IR, not the printed C**. A wrong cast, a missing parenthesis or a wrong
  type name in the output is invisible to it.
- Both sides use the same SLEIGH specs, p-code semantics and calling-convention files. An
  error there is the same on both and cannot be seen. [`lift_check.py`](docs/lift-check.md)
  and [`cspec_check.py`](docs/cspec-check.md) check those against Unicorn and clang.
- It checks the function kuna decompiles with the catalog's default options. `kuna
  decompile` picks a preset by file size, so for a small or a very large binary pass
  `--mode auto` to check the options it uses.

[docs/limits.md](docs/limits.md) lists what is not modelled, in detail.

## Verdicts

| verdict | meaning |
|---|---|
| `AGREES(n)` | `n` runs agreed. Runs that trapped or ran past `--budget` on both sides are not counted, and the report says how many there were. |
| `DIFFERS` | One run gave a difference. The report names the run and what differed. |
| `DIVERGES(id)` | The difference is one kuna makes on purpose (`src/abi/divergence.rs`). Each names the option that makes the trade and the pattern the difference has to match. |
| `UNKNOWN(reason)` | The check could not decide. |

The reasons for `UNKNOWN`:

| reason | why |
|---|---|
| `budget` | one side ran past `--budget` operations |
| `unsupported-op` | an operation the model does not run, or a return to an unexpected address |
| `trap` | only one side trapped, or both did in every run |
| `harness` | the model itself failed |
| `no switch row` | a switch value no row of kuna's table takes |
| `prototype-suspect` | the difference rests on a callee prototype kuna recovered and may have wrong |
| `uninitialized-local` | kuna's result depends on a local nothing assigned |
| `guessed-callee` | a callee whose effect the model had to guess |
| `noreturn-unverified` | every run ended at a call only kuna says does not return |
| `call-reruns`, `callee-replay` | a callee could not be rerun with the arguments kuna passes |
| `assumed-domain` | it agrees only while a parameter kuna typed `bool` holds 0 or 1 |
| `abi-violation` | a callee changed a register its convention preserves, and the run depends on it |
| `timeout` | no verdict within `--fn-seconds` |
| `not found` | the file has no function of that name |

Exit status: 0, 1 when a function differs (with `--baseline`, only for a regression), 2 for
a usage error, 3 when a file could not be checked or a function named to `check` does not exist.

### Reading a report

| line | says |
|---|---|
| `input` | the run's inputs, by the parameters kuna declares and where they live |
| `machine` / `kuna` | each side's return value; `kuna` repeats the prototype it states |
| `contract` | the C prototype used for the return value, with `--contract` |
| `call N at A to T` | a call one side makes and the other does not, or makes elsewhere |
| `call N to T, argument i (reg)` | an argument value that differs |
| `the callee reads R` | a callee run for real reads an argument kuna changes or omits |
| `memory before call N` / `memory at exit` | the first byte that differs, and how many do |
| `kuna's result depends on ...` | the C reads something it never set |
| `note`, `PROTOTYPE_SUSPECT(...)` | a lead, not a difference |
| `trace` | with `--trace`: every call of the failing run on each side |

`--json` prints one object per function instead.

## Commands

`kuna-semcheck --help` lists every flag.

| command | does |
|---|---|
| `check BINARY FUNCTION...` or `--all` | Checks functions of an object file. `--option NAME VALUE` and `--mode NAME` choose kuna's options. `--contract FILE.c` compares the return value under a C prototype. `--concolic N` spends up to `N` z3 queries on inputs that take a branch the random runs did not; the verdict still comes from running both sides. |
| `corpus TEST.xml\|DIR...` | Checks every decompile a datatest script makes, under the options that script sets. |
| `localize BINARY\|TEST.xml FUNCTION` | Holds rules back one at a time and names the rule applications after which the function starts to differ. They are candidates: holding a rule back also changes which rules apply after it. |
| `mutate` | Plants faults in kuna's side and counts how many the check catches ([docs/mutation.md](docs/mutation.md)). |
| `step` | Runs one instruction's p-code from random registers, for `scripts/lift_check.py`. |
| `abi-model` | Prints where kuna's calling-convention model puts a prototype, for `scripts/cspec_check.py`. |
| `oracle-case` | Exports one x86-64 case to run in Unicorn too ([docs/function-oracle.md](docs/function-oracle.md)). |
| `prove` | Compares an x86-64 integer function with z3 instead of random runs ([docs/translation-validation.md](docs/translation-validation.md)). |
| `rv64-terms` | Exports the terms `scripts/sail_rv64.py` compares with Sail ([docs/formal-rv64.md](docs/formal-rv64.md)). |

## The corpus baseline

`baseline.json` holds the verdict class of every function `tests/datatests` and
`tests/stages` decompile. `make semcheck-corpus` compares a new run with it and writes the
verdicts to `decompiler/target/semcheck-corpus.md`.

| change | result |
|---|---|
| a function that agreed, or a new one, now differs or rests on a guess; a file can no longer be checked | regression, exit 1 |
| a function that agreed is `UNKNOWN`, no longer checked, or agrees on at most half as many runs | warning |
| a function that differed now differs elsewhere, agrees, or is `UNKNOWN` | listed |

Many recorded `DIFFERS` are not to be fixed: a stage test often runs a function once with a
fix's option off to show the bug, and the check sees that bug.
[docs/triage.md](docs/triage.md#differences-the-corpus-keeps) lists them.

A new test that legitimately moves the baseline is recorded with

```sh
make semcheck-corpus SEMCHECK_ARGS='--save-baseline decompiler/crates/kuna-semcheck/baseline.json'
```

The commit that does so names the reason. Never record a regression to silence it.

`.github/workflows/semcheck.yml` runs both make targets on a pull request that touches the
engine crates the check runs, the specs, the test corpus or this tool. An engine change
fails it only when the tool no longer compiles or its unit tests fail. The tests that
decompile fail it only when the pull request touches the tool, and the corpus step never
does: a regression is an error annotation, and the verdicts are uploaded. `make rust-test`,
`make lint` and the `Tests` workflow do not run the tool.

## How a check runs

1. **Decompile.** `session.rs` drives the decompiler console in process and hands each
   finished `Funcdata` to the check.
2. **Compile kuna's side.** `graph/program.rs` turns the blocks and ops into a program.
   `abi/calls.rs` records what kuna says about each call: target, prototype, killed
   registers, argument storage, whether it returns.
3. **Make a state.** `state/` derives every register and memory byte from the run's seed.
4. **Run the machine side.** `machine/` lifts the function's own instructions and runs the
   p-code. A callee inside the image runs for real when the model can run it, and kuna's
   side replays its effect. Any other callee gets the same deterministic stub on both sides.
5. **Run kuna's side** from the same state (`graph/`).
6. **Compare** (`compare/`). Calls are compared in order, with the memory a callee could
   reach at that moment, then the memory at exit and the return value. A difference that
   rests on a guess is `UNKNOWN`. A run that depends on something kuna's C never assigns
   differs.

The machine side does not take kuna's word that a call does not return, that an argument
register is unused, or that a parameter is a `bool`. It looks for evidence of its own, and
reports `UNKNOWN` when there is none.

| folder of `src/` | role |
|---|---|
| `lib.rs`, `session.rs`, `bin/` | entry points, the console session, the command line and its worker processes |
| `semantics/` | p-code operation semantics both sides share, x87's 80-bit format |
| `state/`, `machine/`, `graph/` | the machine state, the machine side, kuna's side |
| `abi/` | calling conventions, call facts, C contracts, declared divergences |
| `compare/`, `report/` | the runs and the verdict; output and the baseline |
| `tools/` | `localize`, `mutate`, concolic inputs, `step`, `abi-model` |
| `oracle/`, `symbolic/` | `oracle-case`; `prove` and `rv64-terms` |

`scripts/` holds the Python drivers and their tests, `tests/` the Rust tests.

## When a function differs

1. Read the report, and rerun with `--trace` to see every call.
2. Rule out the harness with [docs/triage.md](docs/triage.md).
3. Name the rule with `localize`, when a rule rather than an action is responsible.
4. Reduce it to a few lines of C and check that `kuna decompile` prints the same wrong C.
   Then fix it or file it.

## Changing the tool

- **A change must not move verdicts it did not mean to move.** Compare the corpus and one or
  two real binaries (`check --all`) with the previous build, and explain each verdict that
  moved.
- **Cross-check against something independent** where one can run the same thing: Unicorn or
  QEMU, hardware, a compiler's own output.
- **Stubs and reruns must have the same effect on both sides.** A fact taken from kuna
  (a prototype, a no-return claim, a killed-register list) makes a fault in that fact
  invisible, so look for evidence in the machine code first.
- **When in doubt, `UNKNOWN`.** A false `DIFFERS` costs a person's time, and a false
  `AGREES` hides a bug.
- **A mutant changes kuna's side only**, and leaves the facts as a real fault would.
- **Cut a run at a declared divergence only from that point on.** What came before it is
  still compared.
- **Recheck functions of a binary by address.** Two functions can share a name.

Traps already met: a `CALL_RETURN` flow override also turns a branch into a tail call, so
only one on a call instruction means "does not return"; ARM's cspec lists `lr` and `pc` as
preserved, though a call writes one and a return the other; the x86-64 cspec names only RAX,
RDX and XMM0 as killed, so the other scratch registers keep what a callee left; a loader
option set by one datatest stays in the process environment unless its `LoadEnv` is dropped.

## Hooks in the engine

The check needs three things the engine does not otherwise expose: to hold a rule back
(`localize`), to learn which stores the `varargsave` option folded, and to learn the stack
alignment assumed at entry. They are in `kuna-decomp/src/infra/kuna_semcheck_hooks.rs` and
at a few call sites, all behind the `semcheck-hooks` feature of `kuna-decomp`, which is off
by default. This crate's `hooks` feature turns it on, and only `semcheck.mk` asks for that,
in a build of this crate alone. In every other build the hooks are not compiled, and this
crate is an empty library. `git grep semcheck-hooks` finds every site.

## Removing kuna-semcheck

Run from the repository root:

1. Delete the tool, its workflow and the hook module:
   ```sh
   git rm -r decompiler/crates/kuna-semcheck
   git rm .github/workflows/semcheck.yml decompiler/crates/kuna-decomp/src/infra/kuna_semcheck_hooks.rs
   ```
2. Run `git grep -n -i semcheck -- ':!*.lock'` and delete what it finds:
   - `Makefile`: the `-include` line, which is the last one;
   - `docs/agents.md`: the line in the doc map;
   - `docs/spec/00-overview.md`: the paragraph "What the semantic check reads" and the blank
     line after it;
   - `decompiler/crates/kuna-decomp/Cargo.toml`: the `[features]` section, which holds only
     this, and the blank line after it;
   - `decompiler/crates/kuna-decomp/src/infra/mod.rs`, `src/infra/action.rs` and
     `src/p4_calls/kuna_varargsave.rs`: each `#[cfg(feature = "semcheck-hooks")]` line with
     the one statement or item under it.
3. Run `cargo build --release` in `decompiler/`, which takes the crate out of `Cargo.lock`.

`git grep -i semcheck` then finds nothing. Nothing else refers to the tool.

## Documents

| file | about |
|---|---|
| [docs/triage.md](docs/triage.md) | deciding whether a difference is kuna's, the spec's, the emulator's or this tool's |
| [docs/limits.md](docs/limits.md) | what is not modelled or not compared |
| [docs/mutation.md](docs/mutation.md) | what share of planted faults the check catches |
| [docs/lift-check.md](docs/lift-check.md) | single instructions against Unicorn |
| [docs/cspec-check.md](docs/cspec-check.md) | calling-convention models against clang's code |
| [docs/function-oracle.md](docs/function-oracle.md) | one x86-64 function in Unicorn, raw p-code and the final IR |
| [docs/translation-validation.md](docs/translation-validation.md), [docs/symbolic-memory.md](docs/symbolic-memory.md) | `prove`: straight-line code; memory, branches and loops |
| [docs/formal-rv64.md](docs/formal-rv64.md), [docs/proof-certificates.md](docs/proof-certificates.md) | optional checks against Sail and with cvc5 and Ethos |
