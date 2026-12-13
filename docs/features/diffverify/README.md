# diffverify — start here

`kuna-verify` answers one question about a decompiled function: **does kuna's final IR
compute what the machine code computes?** It runs both from the same random machine
state and compares what each does: the calls it makes and their arguments, the memory it
writes outside its own frame, and the value it returns. No source code is needed. When
they differ, it prints the input that shows it and what each side did.

It is a development tool. The crate is `decompiler/crates/kuna-verify`; the release `kuna`
binary does not link it, and nothing it does changes kuna's output.

## 1. Quick start

```sh
make binaries specs
(cd decompiler && cargo build --release -p kuna-verify)
K=decompiler/target/release/kuna-verify

$K check ./prog main parse_args          # some functions of a binary
$K check ./prog --all --jobs 10          # every function
$K corpus tests/datatests tests/stages   # every function the test corpus decompiles
make verify-corpus                       # the same against docs/baseline-verify.json
```

The optional [function oracle](function-oracle.md) runs the same explicit
x86-64 case in Unicorn, raw p-code and the final IR. Its observations are
available separately from the Tier C verdicts.
The [translation validator](translation-validation.md) checks scoped integer
equivalence with Z3 and produces concrete inputs for model differences.

A difference looks like this (#794's fixture, with the option that brings the bug back):

```
ins16  DIFFERS  (run 1 of 256)
  contract u64 ins16(unsigned a, unsigned short b)  (ins16.c)
  input    a0=0x00007fff (r0)  a1=0x0000007f (r1)
  machine  r1:r0 = 0x000000008000007f
  kuna     int4 ins16(int4 a0, uint4 a1) = 0x8000007f; as u64 0xffffffff8000007f
```

## 2. What it checks, and what it does not

- **Checked:** the final `Funcdata`, after every rule and action, against the function's
  own SLEIGH p-code. Calls are compared one by one: where they are made from, their
  target, their arguments, and the memory a callee could read at that moment. An
  argument is compared at the width kuna passes it. When kuna passes only part of an
  argument register to a stub callee with a recovered prototype, and the machine's
  register holds more than that part zero- or sign-extended, the run names the dropped
  bytes as a suspect (`kuna passes 4 bytes of x0, whose other bytes the machine sets`):
  a stub never reads them, so no comparison would see a pointer kuna cut to `(int4)p`.
  It is a lead only: an agreeing run still agrees, and unlike a prototype suspect it does
  not turn a run that differs into `UNKNOWN`, since kuna's cut can be why it differs. At the end,
  the memory written outside the frame and the return value are compared. The return
  value is compared under the calling convention, and under the real return type when a
  C prototype is given (`--contract FILE.c`). A `_Bool` contract compares zero or
  one after testing the whole recovered return value for zero, including through
  typedefs. Plain `char` there is unsigned on the
  System V ABIs of ARM, AArch64, PowerPC, RISC-V and s390, and signed on x86, Apple
  Silicon and Windows ARM; a source that mentions `-fsigned-char` or
  `-funsigned-char` (in a comment) overrides it. The source is read without a
  preprocessor, so a return type it cannot tell (a typedef defined two ways, one per
  `#ifdef` branch, or two declarations with different return types) gives no contract:
  `check` stops with an error naming it.
- **Not checked: the printed C.** A fault in the C printer (a cast, an operator's
  precedence, a type's spelling) is not in the IR, so `AGREES` cannot rule it out. That
  is Tier P, a separate axis ([proposal](https://github.com/Noelo-Lab/kuna/blob/eb91b37fb200ed666ce0cc71c45a6368ba4173bb/docs/features/diffverify/proposal.md)).
- **Shared semantics.** Both sides use the same p-code op semantics (`value.rs`). A wrong
  op semantic, or a wrong SLEIGH spec, is the same on both sides and invisible here. Tier
  L checks the spec and the op semantics against Unicorn, one instruction at a time
  (`tier-l-results.md`). The calling-convention models (`.cspec`) are shared the same
  way: where arguments and return values live, what a call preserves and what it pops.
  `cspec_check.py` checks those against clang's code for six targets (`cspec-check.md`).
- **What the machine side takes from kuna.** It runs the machine code, but it still has to
  know where each call's arguments live and whether a call returns. It does not take
  kuna's word that a call does not return. It stops there only on evidence of its own:
  - the callee's name is on Ghidra's no-return lists or on the checker's own list (for
    `error` and `error_at_line`, only with a nonzero status);
  - the compiler left only padding after the call;
  - an in-image callee, run for real, reaches such a call.

  An in-image callee that, run for real, returns without going through a stub proves
  kuna wrong. A run that ends on kuna's word alone is not counted (`noreturn-unverified`).
- **Where a function returns.** With a modelled outer return address, a run that
  reaches a top-level `RETURN` to an unexpected address is `UNKNOWN(unsupported-op)`
  when the calls ran without stubs. This catches functions that move their own
  stack or return address (`add rsp, 8; ret`) even after a real callee returns.
  Differences in earlier calls and system calls can still give `DIFFERS`.
  With a modelled outer return address, a callee run without a stub that returns
  to an unexpected unmapped address makes the run `UNKNOWN(unsupported-op)`.
  This check applies to direct calls and indirect calls to known function entries.
- **The calling convention, for a callee run for real.** After a callee that returns,
  the machine puts back only the registers the convention's model lists as
  `unaffected` (on x86-64: RBX, RBP, R12-R15), not every register kuna's prototype does
  not list as killed: the x86-64 cspec names only RAX, RDX and XMM0 killed, so the
  argument and scratch registers keep what the callee left, as on the hardware. The
  link register and the program counter are left out even where the cspec lists them
  (ARM does): the call writes the one and the return the other. When a
  callee at a function entry changes an `unaffected` register, the run is repeated with
  the change kept; if that changes what the run does, it is `UNKNOWN(abi-violation)`,
  otherwise the change is a suspect line. A callee returns when it jumps to its call's
  continuation, by a `RETURN` or an indirect branch (ARM's `ldr pc, [sp], #8`,
  x86's `pop rcx; jmp rcx`); the machine does not run the caller's code on as part
  of the callee.
- **Stack arguments on x86-32 `cdecl`.** For a recovered prototype, the checker
  tracks the mapped stack argument bytes a concrete callee reads before overwriting
  them. If kuna passes different values there, the checker reruns the machine with
  those values at the callee's entry stack pointer. Another callee return value or
  other observable effects can give `DIFFERS`. A replay that falls back to a stub
  or fails to return to the call's continuation with the expected stack pointer
  leaves the check undecided.
- **Tail calls kuna merged.** Under `tailmerge`, kuna keeps one call for the copies
  of a tail call a compiler made on each path, and the other copies branch to it. A
  direct branch to a callee kuna reaches by exactly one tail call is that call on the
  machine side too, so both sides make it once, at the address kuna kept.
- **An argument kuna's call keeps no storage for.** With no prototype parameter or
  trial, an argument that forwards one of the function's own register inputs is placed
  in that register, and any other by position. An input whose register an earlier
  argument already holds goes by position: two arguments cannot share a register.
- **The stack pointer at entry.** Both sides start from the stack pointer kuna's IR
  assumes (`Funcdata::assumed_entry_push`). On x86 a call leaves it 8 (x86-64) or 4
  (i386 gcc) below a multiple of 16, and kuna folds a rounding of a frame address
  (`lea rdi,[rsp+0xf]; and rdi,-16`) to the offset that gives. A function whose frame
  realigns, a block only a jump enters and Go code start at a multiple of 0x10000,
  which every reading kuna makes there allows.
- **A stack deeper than the model.** The modelled stack ends 8 MB below the entry
  stack pointer. A call made with the stack pointer past it (an `alloca` of a size the
  run drew at random, `kuna-stackalignbuf` `part_test`) pushes its return address, and
  a callee run for real builds its frame, below that pointer. Those bytes, up to 8 MB
  below it, are dead stack kuna's side never writes, and are left out of every
  comparison of memory, as the frame below the stack pointer is inside the model.
- **How much it catches** is measured by planting faults in the IR (`mutation.md`): 76%
  of reached mutants on the test corpus, 74–75% on `ls` and `find`.

## 3. Verdicts

| verdict | meaning |
|---|---|
| `AGREES(n)` | `n` runs agreed. Runs that trapped on both sides, or ran past `--budget` ops on both sides, are not counted, and the report says how many. A run past the budget on one side only makes the function `UNKNOWN(budget)`: one side may loop where the other does not. |
| `DIFFERS` | one run gave a difference. The report says which run and what differed. |
| `DIVERGES(id)` | the difference is one kuna makes on purpose, a declared divergence (`src/abi/divergence.rs`): `switchrunon-cut-row`, `synthesized-call`, `gowritebarrier`, `panic-check`, `ptrauth-trap`, `copy-overlap`, `divide-by-zero`, `nan-quieting`, `syscall-result`. Each one names the option that makes the trade, and the pattern the difference has to match. Any other difference under the same option is still `DIFFERS`. A declared call cuts the call trace at its site. An overlapping copy (a destination inside its source and ahead of it, also where the source wraps past the top of the address space) cuts the run at that instruction after comparing the earlier calls, system calls and memory, and the source, destination, byte count and direction of the copy. Unavailable machine operands, pending argument reruns or doubt about a callee's recovered prototype before the copy give `UNKNOWN`. |
| `UNKNOWN(reason)` | the check could not decide. `budget`: a side ran past `--budget` ops. `unsupported-op`: an op or user op the model does not run, or a system call whose registers kuna passes with a gap (§9). `trap`: only one side trapped, or both trapped in every run. `harness`: the model failed. `no switch row`: a switch value no row of kuna's table takes. `prototype-suspect`: the difference rests on a callee prototype kuna recovered and may have wrong. `uninitialized-local`: kuna's result depends on a local nothing assigned. `guessed-callee`: a callee whose effect the model had to guess. `noreturn-unverified`: every run ended at a call only kuna says does not return (§2). `call-reruns`: the replay limit left unchecked arguments before an overlapping copy or on every run. `callee-replay`: a callee could not be rerun concretely with kuna's arguments, or the resulting return value could not be compared. `assumed-domain`: it agrees only while a parameter kuna's recovered prototype types `bool` holds 0 or 1 (§5). `abi-violation`: a callee run for real changed a register the calling convention says it preserves, and the run depends on that change (§2). `timeout`: no verdict within `--fn-seconds`. |
| `SKIPPED(reason)` | reserved for Tier S. |

Exit status: 1 when a function differs, 3 when a file could not be checked, 2 for a usage
error, and 0 otherwise. With `--baseline`, it is 1 only for a regression (§6).

### Reading a report

| line | says |
|---|---|
| `input` | the run's inputs, by the parameters kuna declares and where they live |
| `machine` / `kuna` | each side's return value. `kuna` repeats the prototype it states. |
| `contract` | the C prototype used for the return value, with `--contract` |
| `call N at A to T` | a call one side makes and the other does not, or makes from elsewhere or to another target |
| `call N to T, argument i (reg)` | an argument value that differs. With a recovered prototype it is a `PROTOTYPE_SUSPECT` note, not a difference. |
| `the callee reads R` / `the callee reads stack[...]` | a callee run for real reads an argument whose value kuna's C changes or omits |
| `kuna passes N arguments, and the prototype it gives the callee takes M` | a call short of its callee's declared prototype |
| `memory before call N` / `memory at exit` | the first byte that differs, and how many do |
| `kuna's result depends on ... which its C never assigns` | rerunning kuna's side with another value there changes its result: the C reads something it never set |
| `note` | not a difference: runs left out (trapped on both sides, or ended at a call only kuna says does not return), a call the machine ran itself |
| `concolic` | with `--concolic`: z3 queries, the inputs found, and whether z3 ran |
| `trace` | with `--trace`: every call of the failing run on each side |
| `PROTOTYPE_SUSPECT(...)` | kuna's prototype for this function or a callee disagrees with what the run showed. This is not a verdict. |

`--json` prints the same as one object per function (`function`, `verdict`, `label`,
`run`, `lines`, `suspects`, `ms`, and `z3` with `--concolic`). A summary line follows.

## 4. Commands

```sh
kuna-verify check <binary> <function|0xaddr>... | --all  [--jobs N] [--fn-seconds S] [--contract FILE.c] [--option NAME VALUE]...
kuna-verify corpus <test.xml|dir>...  [--jobs N] [--file-seconds S] [--baseline FILE] [--save-baseline FILE]
kuna-verify localize <test.xml|binary> <function> [--pass N] [--contract FILE.c] [--option NAME VALUE]...
kuna-verify step <binary|test.xml> --regs R,R.. [--flags F,F..] [--states N] [--per-form N] [--limit N] [--canonical]
kuna-verify step <binary|test.xml> --decode [--limit N]
kuna-verify mutate <test.xml|dir>... | <binary> <function|0xaddr>... | --all  [--per-function N] [--jobs N] [--file-seconds S]
kuna-verify abi-model <binary> <function>... [--decl "C DECLARATION"]... [--option NAME VALUE]...
common: [--runs N (256)] [--seed S] [--budget OPS (200000)] [--concolic QUERIES (0)] [--call-reruns N (4)] [--json] [--trace] [--sleighpath DIR]
```

- **`check`** loads a binary with the options `kuna decompile` turns on (the Listing, and
  the discovery passes off x86-64), so the function checked is the one the CLI prints.
  `--option` passes kuna options through. With `--jobs`, the functions run in fixed chunks
  of 32, one worker process per chunk. A function with no verdict after `--fn-seconds` is
  `UNKNOWN(timeout)`. A time limit stops only a worker process, so giving `--fn-seconds`
  (or `--file-seconds` to `corpus` and `mutate`) runs even one function or file in one.
  A `--contract` file is read before any worker starts, and a worker that cannot read it
  fails the run.
- **`corpus`** checks every decompile a datatest script makes, under the options that
  script sets, one worker process per file. A worker still running after `--file-seconds`
  is killed and its file reported as an error. With `--jobs 1` every file runs in one
  process, so each datatest puts back the load-option environment its `option` commands
  wrote; the next file loads as it would in a process of its own.
- **`localize`** names candidate rule applications after which a function starts to
  differ, by holding rules back one at a time (`c3-results.md`), under the same
  `--contract` as `check`. For each rule it bisects the number of applications allowed:
  with `k - 1` the function agrees over every run, with `k` it differs. Bisection assumes
  that once an application makes the function differ, later ones do not undo it; a rewrite
  that a later one cancels can hide an earlier application, so `k` is a candidate to look
  at, not a proof that it is the first or the only cause. Holding a rule back also
  changes which rules apply after it, so a culprit may be one side of an interaction
  rather than the direct cause.
- **`step`** is Tier L's kuna side: one instruction's p-code from random register values,
  as JSON. `scripts/diffverify/tier_l.py` runs it against Unicorn, and
  `tier_l_esil.py` against radare2's ESIL on targets Unicorn does not run. `--decode`
  lists every instruction of the sweep, decoded and not run, for `tier_l_decode.py` to
  compare with GNU objdump and `rasm2`. A datatest XML is accepted, so any SLEIGH
  language with a stage test can be swept (`tier-l-results.md` §3).
- **`mutate`** plants faults in kuna's side and reports how many the check catches
  (`mutation.md`). A file or function that fails to load, or a worker that fails
  to finish, gives exit status 3.
- **`abi-model`** prints, as one JSON line per function, where kuna's calling-convention
  model puts each parameter and the return value of the function's prototype (stated
  with `--decl`, a `parse line` declaration), and what it says a call preserves, kills
  and pops. `scripts/diffverify/cspec_check.py` compares it with compiled code
  (`cspec-check.md`).
- **`--concolic N`** adds up to `N` z3 queries per function, for inputs that take a branch
  the random runs did not. z3 only picks inputs; the verdict still comes from running both
  sides (`c5-results.md`).

## 5. How a check runs

1. **Decompile.** `session.rs` drives the decompiler console in process and hands each
   finished `Funcdata` to the check.
2. **Compile kuna's side.** `program.rs` turns the `Funcdata`'s blocks and ops into a
   program with value slots. `calls.rs` records, for each call, what kuna says about it:
   its target, prototype, killed registers, whether it returns, and where its arguments
   live. Both sides use this record, so a call has one effect whichever side makes it.
3. **Make the state.** `state.rs` derives every register and memory byte from the run's
   seed, lazily. It knows the image's read-only data, code sections and stack, and what a
   call may write (memory an argument pointer reaches, globals).
4. **Run the machine side.** `machine.rs` lifts the function's own instructions one at a
   time with kuna's SLEIGH translator and executes the p-code (`value.rs`, `x87.rs`). A
   callee inside the image runs for real when the model can run it. kuna's side then
   replays that callee's effect. A callee outside the image, or one the model cannot run,
   gets a deterministic stub: it kills the registers the convention says it kills, with
   values derived from the run, and may change the memory it can reach. A discarded
   concrete attempt restores memory, registers and the execution metadata, including
   nested stub observations and symbolic bytes. It still spends its execution budget.
5. **Run kuna's side.** `graph.rs` interprets the compiled program from the same state,
   with the same stubs and replays. Where kuna's `varargsave` folded a variadic
   function's register-save prologue, the printed `va_list` setup stands for
   `va_start`, so kuna's side starts by filling the save area as `va_start` does (the
   vector registers only when `al` is nonzero). At a call that receives the `va_list`,
   the save area compared is the 176 bytes `va_start` defines, not the padding kuna's
   local may take in.
6. **Compare.** `check.rs` compares the calls in order, the memory before each call, the
   memory at exit and the return value. At a call, the frame objects compared are the
   ones a callee can reach: an argument points to one, its address was stored outside
   the frame (`global = &x`), or it was stored in an object already reachable
   (`h.p = &x; f(&h)`). It declares divergences (`divergence.rs`), and
   returns `UNKNOWN` where a difference rests on a guess. It also reruns kuna's side with
   other values in anything kuna's C reads but never assigns. Both sides start a
   parameter kuna's recovered prototype types `bool` at 0 or 1; a function that agrees is
   then run again with any byte there. Differing there, or ending `UNKNOWN` there, is
   `UNKNOWN(assumed-domain)`, since the domain is kuna's claim, not the program's; a
   declared divergence there is the verdict.
   Declared prototypes and the extensions the ABI documents keep their domain. Argument
   replay requires a recorded concrete effect in both runs. If the first value chosen
   for omitted register bytes prevents a concrete rerun, a second run can establish
   a difference with zero in those bytes. Replay and the main check
   use the ABI's return width, including x87 rounding, and apply the same NaN quiet-bit
   equivalence. A supplied return contract also checks its own storage on machine reruns.
7. **Report.** `report.rs` prints the verdict as text or JSON.

The crate is grouped by folder; the old module paths (`crate::check`, `crate::calls`,
...) are re-exported from `lib.rs`, so they still resolve.

| folder | modules | role |
|---|---|---|
| `src/` | `lib.rs`, `bin/kuna-verify.rs`, `session.rs` | entry points, worker processes, the CLI; driving the console with the load options `kuna decompile` uses |
| `semantics/` | `value.rs`, `x87.rs`, `storage.rs` | p-code op semantics both sides share, x87's 80-bit format, storage names |
| `state/` | `mod.rs`, `mem.rs` | the machine state, image and stack layout; memory by copy-on-write pages, temporaries |
| `machine/` | `mod.rs`, `thunk.rs` | the machine side: lift, run, callees run for real, stubs; following thunks |
| `graph/` | `mod.rs`, `program.rs` | kuna's side: compiling a `Funcdata` for repeated runs, and running it |
| `abi/` | `mod.rs`, `calls.rs`, `contract.rs`, `divergence.rs` | calling conventions, per-call facts both sides share, C contracts, declared divergences |
| `compare/` | `check.rs`, `observe.rs`, `setup.rs` | the runs and the verdict; comparing calls, memory and system calls; each run's starting state |
| `tools/` | `localize.rs`, `mutate.rs`, `concolic.rs`, `step.rs` | rule localization, mutation testing, z3 inputs, Tier L's kuna side |
| `report/` | `mod.rs`, `baseline.rs` | output; the corpus baseline |

A later tier gets a folder of its own (`symbolic/` for Tier S, `printer/` for Tier P).

## 6. In CI

`make verify-corpus` runs `corpus` over `tests/datatests` and `tests/stages` against
`docs/baseline-verify.json`. It runs as a non-gating step of the parity-gates job, which
uploads the verdict table and its own recording of the baseline.

The baseline keeps each function's verdict class, not its values: `AGREES(n)` with its
run count, `DIFFERS(where)` with the place it first differs (`return`, `unassigned`,
`call 1 at 0x18000c005`, `memory at exit`), `DIVERGES(id)`, and `UNKNOWN(reason)` without
addresses. A change that moves no verdict leaves the file as it is.

| change | result |
|---|---|
| a function that agreed, or a new function, now differs; a file can no longer be checked | regression: fails the step |
| a function that agreed now has a difference traced to a guess (`UNKNOWN(prototype-suspect)` and the like) | regression |
| a function that agreed is `UNKNOWN`, no longer checked, or agrees on at most half the runs it agreed on | lost coverage: a warning |
| a function that differed now differs elsewhere, agrees, or is `UNKNOWN` | listed |

A difference that moves stays a notice so a change that rewrites an output the check
already flags does not have to re-record the baseline, while the reviewer still sees it.
Rows are paired by function and occurrence, so a file whose function list changed is
still compared. Re-record the baseline with
`make verify-corpus VERIFY_ARGS='--save-baseline docs/baseline-verify.json'`, and say why
in the commit.

## 7. As a check on pull requests

The check is deterministic: its verdict comes from running the machine code, not from a
model's judgement, so it holds every pull request to the same bar whichever agent wrote
it. It has done three things review did not:

- **Found bugs in merged code.** The decbench run found seven kuna bugs (#1916–#1922)
  and three errors in the vendored SLEIGH specs (`tier-l-results.md`), all in code that
  had passed its tests and review.
- **Confirmed fixes on its own.** The stage tests #1924 and #1927 added give `DIFFERS`
  in their pass with the fix turned off and `AGREES` in the default pass, without anyone
  reading the printed C.
- **Gates regressions.** `make verify-corpus` (§6) names every function a change makes
  differ.

It is not a replacement for review. What it does not cover:

- **Recall on real bugs is lower than on planted ones.** Of 22 past P3/P4 fixes put back
  one at a time, it catches 7, and 11 with a C contract (`c4-results.md` §6). Planted
  faults are caught at 74–76% (`mutation.md`).
- **The printed C.** Casts, precedence and readability are Tier P's (§2).
- **About 11% of functions get no verdict** (`UNKNOWN`): mostly the run budget,
  unsupported ops (SIMD, user ops) and traps.
- **A `DIFFERS` still needs triage.** Most false ones so far were the harness's
  (`triage.md` §2), so someone has to rule it out before blaming kuna.
- **What a reviewer looks at.** Option rules, the design of an edge case and code
  quality are outside what running the IR can see.

**Feedback an agent can act on.** A `DIFFERS` names an input, the call or byte that
differs and what each side did; `localize` then names candidate rule applications after
which the function starts to differ (`c3-results.md`). That is a place to start debugging, not
only a verdict, which is what an agent fixing its own change needs.

**What is not claimed.** `AGREES` means the runs made agreed, not that the two are
equivalent on every input. The check covers semantic correctness of the decompile only:
not speed, memory safety or maintainability of the change.

**The experiment that would settle it.** The hypothesis is that the check lowers the
semantic regressions decompiler pull requests bring in, without a stronger model. With
the same model and the same reasoning budget in every arm:

| arm | how a change is written and checked |
|---|---|
| A | an agent writes the change and an agent reviews it |
| B | A, plus the existing tests (`make test`, `make test-stages`, `make rust-test`) |
| C | B, plus `kuna-verify`: a corpus baseline, the changed functions, `localize` on each `DIFFERS` |

Measured per arm: regressions that reach main, defects found before merge, fixes that
succeed, tokens spent, and fixes a maintainer has to add after merge. The tasks can be
replayed from merged pull requests that later needed a follow-up fix. It has not been
run yet.

## 8. When a function differs

1. **Read the report** (§3), and rerun with `--trace` to see every call.
2. **Rule out the harness** before naming a kuna bug (`triage.md`). The model has been
   wrong before, about RTOS context switches, libgcc's multi-level returns, no-return
   calls and joined return registers. `triage.md` lists them.
3. **Name the rule** with `localize` when a rule rather than an action is responsible.
4. **Reduce it** to a few lines of C where you can (`clang --target=...`). Check that
   `kuna decompile` prints the same wrong C, then file it or fix it.

## 9. Not done yet

- **Tier S and Tier P.** Proving agreement symbolically, and checking the printed C, are
  designed ([proposal](https://github.com/Noelo-Lab/kuna/blob/eb91b37fb200ed666ce0cc71c45a6368ba4173bb/docs/features/diffverify/proposal.md)) but not built.
- **PLT thunks as external calls everywhere.** Only the no-return check treats a thunk
  that leads out of the image as an external call. Doing it everywhere exposes frame
  pointers a function forms out of bounds (`ls` `O0` `group_number`, `&buf[-8]` aliasing
  another slot), and how to judge those needs a design first.
- **The domain of an inferred narrow parameter.** An inferred `bool` is also checked with
  any byte (§5); an `int` kuna infers in a register the ABI extends is still checked only
  with extended values, which is right only when the inferred width is. Checking those
  with any value too gave false `UNKNOWN`s (MIPS O32 `negative`), so it waits for a
  rule that tells a width kuna inferred from one the ABI fixes.
- **A wrong return address after stubs.** If a run has used a stub, the checker
  still accepts a top-level `RETURN` to an unexpected, unmapped address. The
  stub's guessed stack cleanup can move the stack pointer, as in
  `kuna-gobounds`. Checking this case requires tracking which stub effects
  the return address depends on.
- **A function pointer the harness made up.** A pointer argument is an input like any
  other, so an indirect call through one can land in the middle of some function in the
  image, and the machine runs that code as the callee. The run then usually ends in a
  return to another address, which is `UNKNOWN` (§2), so nothing false is claimed, but
  the function is not checked (`ls` `cmp_extension`, `hash_do_for_each`). Running only a
  known function entry fixes those, but it also stubs real pointers the image stores
  (the x86-32 `kuna-stackcookie` functions) and calls through an unrelocated import slot
  (`kuna-chkstkdarwin`); telling the two kinds of pointer apart comes first.
- **A callee that breaks the convention only because of made-up state.** On ARM
  firmware most `UNKNOWN(abi-violation)`s left are not callees that fail to save a
  register. Either a length or count the harness made up makes the callee overrun its
  own frame and the saved copies with it (`crazyflie` `vl53l0xSetVcselPulsePeriod`,
  a `memcpy` into a one-byte buffer; `u-boot` `flash_isset`), or an RTOS context switch
  moves the stack pointer to another thread's stack and pops that thread's registers
  (`chibios` `__port_switch`). `UNKNOWN` claims nothing false there, but those functions
  go unchecked. To tell them apart from a real violation, the machine would have to
  note that a callee's own saved copy was overwritten, or that the stack pointer moved
  to another stack, before the callee's epilogue.
- **The caller's stack.** Memory compared at exit is everything outside the stack
  region. Above the return address lie the incoming stack arguments, which the callee
  owns and kuna may fold into variables, and then the caller's frame; a write there is
  not compared yet. Telling the two apart needs the incoming argument area's size from
  the machine side, not from kuna's prototype.
- **Replaying a counterexample, and concolic paths of failed runs.** A `DIFFERS`
  prints its inputs as text; there is no `--replay` of a saved input, and a run that
  ran past the budget or trapped gives the concolic worklist no branches.
- **Unmapped stack arguments.** The x86-32 `cdecl` replay starts from stack slots
  identified by call recovery and uses the callee's reads to check those slots. Finding
  outgoing arguments that call recovery missed entirely requires independent evidence
  to distinguish them from the rest of the caller's frame. Other conventions still
  need their own stack mappings.
- **Object sizes for a callee outside the image.** What a callee can reach through a
  frame pointer is kuna's local that holds it. A callee run for real is also compared on
  the bytes it reads past that local, when they are another of kuna's locals; a stubbed
  callee reads nothing the model sees, so there kuna's sizing still bounds the compare.
- **Code after a call kuna thinks returns.** If kuna misses that a call does not return,
  it prints the bytes after it as code. No run reaches them on either side, so this is
  invisible here; it is a readability fault for Tier P. A run in which a callee aborts
  on its input stops on both sides, which is right.
- **Frame bytes kuna has no local for.** A callee run for real is compared on what it
  reads inside and past the object it was given, but only where kuna has a local. A
  byte kuna lost entirely (a store to a slot it never recovered) is not compared yet:
  telling it from the outgoing argument area and saved registers, which kuna does not
  keep in memory either, needs those found from the machine side first.
- **Symbolic proof (Tier S).** The opt-in `prove` command checks scoped integer
  and memory observations. It can compare loops over the inputs completing
  within a declared bound. See [whole-function validation](symbolic-memory.md).
- **A return kuna claims narrower than the machine's register.** The return is compared
  at the width kuna claims, and bytes of the return register outside it are not taken
  as a wider return just because they vary: a 32-bit result computed in a 64-bit
  register (`mov rax, rdi` for `int f(long x)`) leaves them varying too. A constant
  value there is reported as a suspect. A caller that reads those bytes is where a
  too-narrow return shows, when that caller is checked.
- **System-call arguments.** kuna passes a system call the registers its block sets
  up, in order, and may leave some out. When they are the first argument registers,
  each is compared with the machine's register at its place (one the machine never
  touched holds its starting value). Which ones a given call needs is not modelled, so
  one left out at the end is not a difference. One left out in the middle (the block
  sets `r8` and `r9` but not `r10`) makes kuna's C pass the later values in the wrong
  registers; its IR reads the right ones, so the check reports
  `UNKNOWN(unsupported-op)` rather than agree or differ (`kuna-x64syscall`
  `pointer_before`, pass `on`).
- **Arguments kuna recovered for a callee it has no prototype for.** At a call, the
  arguments compared are the callee prototype's parameters. One kuna recovered from the
  registers a call sets up (`sink(7)` where `sink` has no prototype) is checked only
  where the machine runs the callee and the callee reads it; for a callee outside the
  image it is not compared.
- **Which local function a PLT stub leads to.** A call kuna binds past a PLT stub is
  checked to be a call to that stub. Where the stub leads comes from relocations the
  machine side does not apply, so kuna's choice of target is not checked.
- **Speed.** Comparing memory by page rather than by byte, a lifting cache shared by a
  worker's functions, and overlapping z3 queries with runs. None is at the top of the
  current profile.
- **The pull-request experiment** of §7 has not been run.

## 10. The other documents

| file | what it holds |
|---|---|
| `../records/diffverify.json` | the design record: tiers, slices, measurements. The [proposal](https://github.com/Noelo-Lab/kuna/blob/eb91b37fb200ed666ce0cc71c45a6368ba4173bb/docs/features/diffverify/proposal.md) and [analysis](https://github.com/Noelo-Lab/kuna/blob/eb91b37fb200ed666ce0cc71c45a6368ba4173bb/docs/features/diffverify/analysis.md) it came from are in the tree before the docs cleanup. |
| `c1-results.md` | slice C1: register-only leaf functions |
| `c2-results.md` | slice C2: memory and calls |
| `c3-results.md` | slice C3: rule localization |
| `c4-results.md` | slice C4 on the test corpus: precision and recall against restored bugs |
| `c4-decbench-results.md` | slice C4 on the decbench binaries: harness defects found, every `DIFFERS` sorted by cause, the issues filed |
| `c5-results.md` | slice C5: concolic inputs |
| `tier-l-results.md` | Tier L: SLEIGH p-code against Unicorn, the spec errors found |
| `cspec-check.md` | kuna's calling-convention models against compiled code, and the gaps found |
| `function-oracle.md` | Replayable three-way function observations with Unicorn |
| `translation-validation.md` | SMT translation validation of integer blocks |
| `symbolic-memory.md` | Memory, whole-function and loop validation |
| `formal-rv64.md` | Independent RV64 ALU observations from Sail |
| `proof-certificates.md` | Checking archived symbolic refutations with Ethos |
| `verification-evidence.md` | Structured outcomes with scope and assurance |
| `layered-validation-results.md` | Fixture evidence, timing and memory measurements |
| `triage.md` | how to decide whether a difference is the spec's, the emulator's, the checker's or the harness's |
| `mutation.md` | mutation testing: what share of planted faults the check catches |
| `record.json` | the slices' measured numbers, for scripts |
