# The decbench improvement loop

The decbench-driven continuation of the angr feature campaign (`docs/improvement-pipeline.md`).
The signal source changes — a real-binary benchmark instead of angr's testcase
corpus — but the feature factory downstream is identical: one PR per feature,
option-gated, default-on when clean, measured.

## Standalone AArch64 NSO campaign

Run from the repository root. The build needs Clang, LLD and `llvm-strip`
(LLVM 21.1.8), Python with pyelftools 0.32 and lz4 4.4.5. Scoring needs
Python 3.11+ with the DecBench and Rust Joern revisions in
`.github/workflows/nightly.yml`, including the native `RUST_JOERN_LIBRARY`.
Use the same Python environment as [nightly](nightly.md) for step two.

```sh
python3 -m scripts.decbench.nso_corpus
KUNA_BIN=decompiler/target/release/kuna python -m scripts.decbench.nso
```

On Nix, with Clang on PATH, the build command is:

```sh
nix-shell -p llvmPackages_21.lld llvmPackages_21.llvm 'python3.withPackages (p: [ p.lz4 p.pyelftools ])' --run 'python3 -m scripts.decbench.nso_corpus'
```

The default directory is `decompiler/target/nso-decbench` (override with
`--out DIR` at build time and `--corpus DIR` at score time). `results.json`
contains paired scores per optimization and module, totals by format,
and the Kuna binary digest. Each case retains the original DWARF ELF,
stripped ELF, raw NSO, `entryscore` JSON inventories and Kuna output.
C and C++ cases also retain Clang's preprocessed translation unit (`.i` or
`.ii`) with source line markers. Both scorers use that snapshot, not the
current checkout. Rebuild older corpora without snapshots before rescoring.
`segments` also has an LZ4 twin, reported separately to avoid double counting.
No files enter the shared results tree or upstream leaderboard.

- Compile the homebrew fixtures and a branch/loop case at O0, O2 and
  O2-noinline. Both formats use the same linked code at RVA `0x1000`
  (ELF treats a zero entry as absent). NSO addresses add `0x7100000000`.
- Measure unseeded `functions` precision and recall against defined ELF
  function symbols plus the startup branch and named PLT veneers. Unknown
  starts count against exact precision but are not necessarily spurious.
- Independently decompile at the known addresses. Match results by RVA and
  relabel only for DecBench. Score C/C++ bodies with Rust Joern GED and
  DWARF type_match. DecBench's native Kuna adapter rebases variable and
  line addresses to the DWARF ELF so register locals can match by instruction
  overlap as well as by argument position or stack offset.
  The C++ fixture uses C-compatible bodies with namespace
  wrappers removed for source CFG extraction. Separately compare scalar
  parameter order, arity and return types with DWARF. Report missing metric
  values as null, with scored and perfect counts alongside total functions.
  A failed body stays in the total even if the whole batch failed. Its
  signatures, GED and type_match are null; the report retains Kuna's error.
  The pinned DecBench type index visits only direct compilation-unit
  children. It skips `nn::fixture::twice`; the separate signature checks
  walk nested DWARF entries and include it.
- Compare SDK exports and imports at their expected addresses, read the
  relocated `current` pointer against `seed`, and score assembly SVC wrappers
  for names, kernel inputs and the exact sequence of result stores between
  the trap and status return. These checks measure
  emitted C, not execution on a console. ELF has no NSO profile, so missing
  Horizon names and register effects on that control are expected.

## The signal

[decbench](https://github.com/mahaloz/decbench) scores decompilers per function on a
compiled-project corpus (**94,575 functions / 803 binaries / 39 projects ×
{O0, O2, O2-noinline}**, eleven decompilers including kuna). The campaign metric is
**GED** — CFG graph edit distance between the Joern-parsed original source and the
Joern-parsed decompiled C. Lower is better; **0 = perfect structural recovery**.
`decbench improvements` mines the per-function cases where a base decompiler beats a
target.

Where kuna stands after the **2026-08-03** refresh (share of functions scored perfect,
from `~/github/decbench/results/full_run/scoreboard.toml`):

| metric | scored | standings |
|---|---:|---|
| **GED** | 91,072 | ida 36.06% · **kuna 35.93%** · angr 34.20% · ghidra 25.13% · binja 20.42% |
| **overall** (all three metrics) | 94,267 | ida 38.01% · **kuna 37.91%** · angr 36.98% · ghidra 27.07% · binja 23.26% |
| **byte_match** | 90,890 | **kuna 3.41% (1st)** · ida 1.77% · angr 0.53% · ghidra 0.48% · binja 0.20% |

**Treat this tree as a mining instrument, not a publishable cross-tool leaderboard.**
kuna's column is current — re-decompiled and re-scored on 2026-08-03 from a pinned build.
Every rival's column is whatever its own last run left behind, weeks earlier. The columns
are therefore not contemporaneous, and kuna's byte_match is additionally *under*-counted on
ARM/PE at two of three optimisation levels (see *Refreshing the signal*). Use the numbers to
find cases; do not quote them as a measured cross-tool result without re-running every
decompiler on one tree.

So the campaign mines **two** reference pools — `--base angr` (the original) and
`--base ida` (the current GED leader) — plus the NOVEL pool below.

Decisions baked in:

- venv: `~/.virtualenvs/decbench` (angr 9.2.213 pinned, pyjoern, cfgutils, editable
  decbench). Only `rescore`/`srcsizes` need it; `mine`/`novel`/`triage`/`status` run on
  plain python3.
- results tree: `~/github/decbench/results/full_run` (override `KUNA_DECBENCH_RESULTS`).
  The benchmark ran on **stripped** copies with the function's own name relabeled
  post-hoc, so fresh decompiles must use `<opt>/<project>/stripped/<bin>` + self-relabel
  to stay comparable.
- **Verify-first is mandatory, and it is not optional bookkeeping** — see the next
  section for exactly how stale the stored output is.
- **PE addresses: the pools carry RVAs, kuna wants VAs.** decbench records a PE
  function's address as an RVA (`function_results.json`, and every rival's
  `// Function: <fn> @ 0x..` marker — only kuna's own artifact writes VAs), so a mined
  case may hold either form. `triage`/`rescore`/`showcase` rebase it off the binary's
  own PE `ImageBase` before calling `kuna --addr` (`config.kuna_addr`), which differs
  per binary — `mydoom.exe`/`x0r-usb.exe` 0x400000, `dexter.dll` 0x69940000. ELF
  addresses are already VAs and pass through untouched.
- GED quirks to respect in triage: graphs > 60 nodes are **approximated** as
  |Δnodes| + |Δedges| (`approximated: true` on a case, taken from the run's own
  `ged_large_graph_audit.json`); `inf` means missing/unparseable, not "bad"; a
  degenerate source CFG (`source_nodes: 1`) means the source function is a single basic
  block — either genuinely straight-line (then extra control flow in kuna's output IS a
  real defect, usually a missed no-return) or a Joern parse failure (then the score is
  meaningless). Read the source before deciding which.

### The stored output is stale in three different ways

1. **Print normalization.** PRs #202–#211 (DIV-34…DIV-39) changed how nearly every line
   renders: `NULL` for zero pointers, compound assignment, truthy conditions, elided
   braces, inline `// slug` warnings. Textual diffs between the stored and a fresh run
   are expected and mean nothing. **Judge structure**: gotos, labels, loop shape, switch
   vs if-cascade, function boundary, missing blocks, wrong types.
2. **Mode presets did not exist when the benchmark ran — and the scored column is
   `aggressive`, not `reliable`.** This file said the opposite until round 4 checked the
   backend: `decbench/decompilers/raw/kuna_raw.py`'s `_build_command` builds
   `kuna decompile-all <bin> --json --max-fn-seconds 120`, appends `--mode` **only** when
   `DECBENCH_KUNA_MODE` is set (it is not), and appends `--option` only from
   `config.extra_options`, which is empty. There is no injected `option listing on`
   anywhere in it. So the benchmark ran `--mode auto`, which picks from the input's byte
   length: `aggressive` below 500 KiB, `reliable` up to 2 MiB, `fast` at 2 MiB and above.
   **Consequence: an aggressive-only regression is *inside* the published number**, and
   any triage that assumes `reliable` mis-attributes it — round 4's Rank 5
   (`regionedgeorder`, on only because `AGGRESSIVE_OVERRIDES` turned it on, and since
   dropped from the preset) is exactly that case. Reproduce in `auto`/`aggressive` first; run `reliable` as the contrast, not the
   baseline.
   **On this corpus `fast` never happens.** The largest stripped benchmark binary is O0
   `bash` at 1,513,904 bytes (1.44 MiB), so across all 803 binaries `auto` resolves to
   **768 aggressive / 35 reliable / 0 fast**. The 35 are every `bash`, `sshd`, `ssh`,
   `ssh-keygen`, `ssh-keysign`, `ssh-keyscan`, `ssh-add`, `ssh-agent`, `rsyslogd`,
   `e2fsck`, `ip`, `u-boot` and `tar` build. So:
   - a fresh no-flag run shows **today's product default**, which is what a user sees;
   - `--mode reliable` shows **the benchmark's option surface**, which is what the score
     measured;
   - on the 35 `reliable` binaries those are the same thing, so a disagreement there is a
     code change, never a mode change. On the other 768 they differ by the whole
     `aggressive` preset.
   Run both when they disagree, and say in the triage record which one closed the gap —
   "a code fix landed" and "the default mode got stronger" are different outcomes.
   `aggressive` applies 21 overrides, covering 20 of the 26 options that ship default-off;
   `condfold`, `cortexmvectors`, `ptrentry`, `paramcopyhoist`, `dwarf_lines` and
   `v850indirectbranch` are the six it does not carry, so sweep those explicitly
   (`--option condfold on|wide`). **Recount rather than copy this** — the queue adds
   options faster than the prose tracks them.
3. **The stored kuna column is a snapshot of one pinned build, and it is never HEAD.** The
   2026-08-03 refresh re-decompiled all three optimisation levels from **kuna 9623dc27**
   (`~/decbench-campaign-state/stable/PINNED_KUNA_COMMIT.txt`), which closed the worst case
   of this — round 2 opened with the O0 pool ~100 commits behind, older than the
   2026-07-27 date the docs then cited, and one whole track resolved to `already-fixed`
   purely because of it. It does not remove the rule: **verify on today's build before any
   finding counts**, and expect everything merged after the pinned commit to be missing
   from every stored pane.

## Standing requirements

Rules 1–5 of `docs/improvement-pipeline.md` → *Standing requirements* apply verbatim
(one PR per feature; end-to-end two-pass stage test; output-changing ⇒ option, described
in its `phases.toml` row and spec chapter; speed always measured via
`scripts.pipeline.timeit` with the ≤5% budget; large work goes through a `[PROPOSAL]`
draft PR). Plus:

6. **Every output-changing PR records its benchmark delta.** Run
   `scripts.decbench.rescore --case <case-id> --record docs/features/<slug>/record.json`
   (add `--siblings` when the dedup group has more instances) so the PR's
   `record.json` carries `ged_before` / `ged_after` / `ged_delta` for the exact
   mined case — the GED analog of timeit's speed block. Update the triage record's
   `status:` when a PR closes its case.
7. **The refute brief asks "would this produce WRONG output?", not just "would it produce
   ANY output?"** — see below.
8. **Diff every changed function, not the witness** — see below.
9. **Derive every shared counter from a green build and run, never by arithmetic** — see
   *Shared counters in a busy queue* below. A rebase in this queue is not a merge problem,
   it is a measurement problem.
10. **Every type-recovery PR records the typesweep benchmark block.** GED's
   `rescore` block prices structure; a change to types, prototypes or variables is
   priced on `type_match`, in the fixed shape of `docs/features/libcsigs/record.json`
   (per project `n / perfect_off / perfect_on / mean_off / mean_on / improved / worse`,
   plus the same seven pooled). Produce it with

   ```bash
   ~/.virtualenvs/decbench/bin/python -m scripts.decbench.typescore \
       --record docs/features/<slug>/record.json --write
   ```

   which runs `scripts.decbench.typesweep` with the option passed **explicitly in both
   arms** and splices the block in. `improved`/`worse` are the ship gate, not the
   perfect count: committing a type forfeits the metric's width-only free pass, so a
   change that flips 400 functions each way moves the scoreboard by zero.
   - **Struct or layout work also records `structscore`** — `type_match` cannot see it
     at all (a synthesized `struct_0 *` scores exactly what recovering nothing scores).
     `~/.virtualenvs/decbench/bin/python -m scripts.decbench.structscore <stripped>… --all`
     reports layout-F1 and nesting-F1 against the unstripped twin's DWARF (parameters
     only, RecStruct §4.1 normalization), the TRex Fig. 6 prioritized score with its
     per-step pass rates, and the struct-candidate census. The census is split by
     what the evidence was — a base the code reads at a written-down byte offset
     (`*(T *)(B + K)`, `B->f`) against one seen only through `B[k]`, which an array
     walk produces just as readily — and the match→miss channel (candidates kuna
     **already** types correctly, and would spend) is only meaningful per pool: it is
     ~1% on the field pool and ~15% on the index pool.
   - **A claim about variable *count* is made with `varcensus`**, not by eye:
     `python3 -m scripts.pipeline.varcensus <binary> --baseline before.json` counts
     declarations, single-def/single-read temporaries, `[N]` blobs and the declared-type
     histogram. `type_match` scores the JSON `variables[]` array, so a merged-away
     temporary is invisible to it in both directions.
   - A PR whose metric effect is genuinely zero says so **with the measurement**
     ("0 moved either way over N functions"), which is a result; "metric-neutral by
     construction" without a run is not.

### A symptom is evidence; a diagnosis is a hypothesis

Round 1 filed five mechanisms and **two of them were right**. Round 2's refuters
**overturned the filed diagnosis on three of eight** — and in every one of those eight the
*symptom* stood. That ratio is the campaign's most reliable finding: the pane is data, the
root cause in the triage record is a guess until someone instruments it. Two rules follow,
and both were paid for in this round.

**"Not a no-op" is not the same as "correct."** The adversarial-refute step asks whether a
proposed mechanism would actually change the output — a useful question, and not the
dangerous one. On `paramcopyhoist` (#250) a refuter proved the proposed `Merge::trimOpInput`
hook did reach the printer, and the hook was **still the wrong site**: implementing it there
silently deleted an assignment (`e2fsck ext2fs_read_inode2` lost `v10 = a3;`, leaving an
empty `if` body and a `memcpy` reading a value that is never assigned), a second design lost
an early return in `sub_544cc`, and a third made `sub_7431a` return the wrong parameter
unconditionally. All three *fired*. So the brief needs an explicit **would this produce
wrong output?** axis alongside the reachability one — and the answer to it is a measurement,
not an argument.

**Diff every changed function, not the witness.** Each of those wrong designs **passed on
its witness** and failed only under a whole-corpus before/after sweep. For any pass that
moves, deletes or re-anchors statements, a sweep across **all** changed functions is a
standing expectation, not a nicety. Round 2's four merged output-changing PRs did this at
3,031 (#250), 12,241 (#253), 14,720 (#251) and 15,386 (#252) functions; two of the four
caught real problems that way — #250's three wrong designs, and #251's two functions in
14,720 that gain a dead partial-register shift. Automate the audit where the change has a
shape (`docs/features/itecondlist/audit.py` classifies every hunk and leaves only the
unclassifiable ones for a human).

### Shared counters in a busy queue — the merge is not the hard part

*History: the hard-coded counters below are gone. The count tests compare against the
registry, the catalog tallies are lower bounds, and `docs/baseline-stages.json` is only
sorted keys, which `make test-stages` compares exactly. The rule still stands: never add a
literal shared total.*

This queue ran up to four output-changing PRs concurrently, and every one of them touches
the same handful of hard-coded counters (`catalog_bytecompat.rs`, `phase_catalog.json`,
`kuna-base/src/xml.rs`' corpus count, `docs/baseline-stages.json`, the `kuna_phases`
count asserts, `tests/stages/README.md`). Round 2 produced **three distinct failure
shapes, and only one of them announced itself**:

| shape | what happened | why it is dangerous |
|---|---|---|
| **A conflict** | the DIV number for #257 raced from **55 → 56 → 57 → 58** as #252/#253/#254 claimed each in turn | the loud case — git stops you. Retired with the registry itself: nothing claims a DIV number any more |
| **A silent identical-edit auto-merge** | `catalog_bytecompat.rs` kept `86` because **both sides had made the identical `85 → 86` edit**, so git merged cleanly and the count was one short (#254) | no conflict, no diff to review, wrong answer — caught only by running the suite |
| **A silent keep-both auto-merge** | a `docs/baseline-stages.json` auto-merge left a stale `data_footer` of `375` while the real key count was `381` (#253); and five rounds of keep-both resolution **duplicated a row in `tests/stages/README.md`** | keep-both is git's safe default and is exactly wrong for a counter or a table |

The rules that fall out, and that #255 then executed cleanly:

- **Derive every shared counter from a fresh capture and a green run on the rebased tree,
  never by arithmetic.** "Base + mine + theirs" is how you get `86` when the answer is
  `87`. Re-capture `phase_catalog.json`, re-record `docs/baseline-stages.json`
  (`kuna test --datatests --datatests-dir tests/stages --save-baseline …`), re-count the
  corpus files, regenerate `docs/options.md`. #255 verified even the byte-identical
  outcomes rather than assuming them.
- **Diff every keep-both resolution against `main` and assert you removed nothing *and*
  added nothing twice.** A duplicated table row survives every gate in this repo.
- Nothing here is caught by review of the *conflict*. It is caught by the build and the
  suite, so the gates must be re-run **after** the rebase, not before it.

Provenance: `source_decompiler = "angr"` stays when angr's behavior is the reference;
set `inspiration = "decbench:<case-id>; <angr pass/class>; <function>"` — the
`decbench:` prefix is what `scripts.decbench.status` keys campaign features off.
Stage tests stay `tests/stages/ghangr-<slug>.xml` for angr-derived fixes;
use `ghdec-<slug>.xml` for fixes with no angr analog.

## The loop

```bash
# 0. SOURCE SIZES — one-time per results tree; decides which scores are edit
#    distances at all (needs the decbench venv; writes ~/.cache/decbench/)
~/.virtualenvs/decbench/bin/python -m scripts.decbench.srcsizes

# 1. MINE — snapshot the benchmark signal into the repo
python3 -m scripts.decbench.mine --select 30              # base angr
python3 -m scripts.decbench.mine --base ida --select 20   # base ida (current leader)
python3 -m scripts.decbench.mine --base ida --metric type_match --select 20  # the type pool
python3 -m scripts.decbench.novel --select 16             # the NOVEL pool
#   -> docs/decbench/cases[-<base>].json    the full pool, bucketed + deduped (gitignored)
#   -> docs/decbench/cases-missing*.json    kuna-failed pool (recall workstream owns it)
#   -> docs/decbench/backlog[-<base>].md    ranked human table (one row per group)
#   -> docs/decbench/novel.{json,md}        kuna-is-best-and-still-bad, ranked by warts
#   -> docs/decbench/triage-queue*.json     the stratified triage picks
#   a non-GED pool suffixes every one of those with its metric
#   (cases-ida-type_match.json, ...), so the GED pools are never overwritten

# 2. TRIAGE — one agent per queue case; verify-first, then root-cause
python3 -m scripts.decbench.triage --case <case-id> --also ida,ghidra
#   a case id carries no metric, so an id in both pools resolves to the GED row
#   unless --metric type_match asks for the other; triage says when it is in both
#   write docs/decbench/triage/<case-id>.md (front-matter schema below)

# 3. CLUSTER — group feature-candidate records by root cause
#   -> docs/decbench/features.md  (the go/no-go menu: slug, cases, coverage, scope)

# 4. FIX — one branch feat/decbench-<slug> per feature, standard worker protocol

# 5. RESCORE — the benchmark gate, spliced into the feature record
~/.virtualenvs/decbench/bin/python -m scripts.decbench.rescore \
    --case <case-id> --record docs/features/<slug>/record.json --siblings

# 6. STATUS — where the campaign stands
python3 -m scripts.decbench.status
```

### The bidirectional sweep is the campaign's default instrument

`rescore` prices ONE mined case. That is the wrong unit for anything that changes a
default, because the mining pipeline only ever produces one direction of evidence: it
mines losses and never prices the wins the same change destroys. At O0 the net deficit
against IDA is **129 functions** while every round-4 cluster is 300–430 functions wide,
so a change that flips 400 each way moves the scoreboard by zero and nothing upstream of
this tool would show it.

```bash
~/.virtualenvs/decbench/bin/python -m scripts.decbench.optsweep \
    --option <name> <value> --opt O0 --opt O2 --opt O2-noinline \
    --workers 16 --joern-workers 8 --out docs/features/<slug>/sweep
#   -> report.md   headline + BOTH directions + per project/arch
#   -> moved.csv   every function that moved, by name, both directions
#   -> changed.txt the standing-requirement-8 diff set
#   -> rows.json   per-function, for ad-hoc partitioning
```

It carries three harness controls, and a run that fails any of them is not a
measurement: functions the pass never fires on must score identically in both arms,
banner-only diffs must score identically, and the ON arm must reproduce the published
column. Joern is JVM-heavy — cap `--joern-workers` at ~8 and watch `free -g`, especially
alongside concurrent cargo builds.

This is what standing requirement 8 looks like as a gate rather than as prose. Use it for
every default flip and every gate on a default-ON pass.

### `entrysweep` is its discovery-tier twin — GED cannot see which functions you found

`optsweep` measures the C kuna emits for a function it already found, so a P1 discovery
change (`aif` and its `strict`/`precise` values, `ptrentry`, `poolentry`, `tailcallentry`,
`funcstart_patterns`) is invisible to it: an option that invents a thousand phantom
functions, or loses a thousand real ones, moves no GED at all. `entrysweep` measures the
entry set directly, against the unstripped `compiled/` twin every stripped decbench
binary has — so ground truth is an exact symbol table, not a reference decompiler's
guess.

```bash
# the GH-299 / GH-313 baseline command: 110 non-x86-64 twins, three arms, ~4 min
python3 -m scripts.decbench.entrysweep --arch non-x86-64 \
    --arms shipped: nostrict:aif=on aifoff:aif=off \
    --marginal aifoff --out /tmp/sweep.json
python3 -m scripts.decbench.entrysweep --report /tmp/sweep.json   # re-print, no runs
# one image with no twin, scored against a reference-decompiler inventory JSON
python3 -m scripts.decbench.entrysweep --witness game.exe ida_game.json --arms shipped: g:x=on
# one image, one arm, ~2 s -- the smoke test for any discovery change
python3 -m scripts.decbench.entryscore <stripped> <twin> --option aif off
```

`midbody` (an entry strictly inside a ground-truth body) is the number GH-299 and GH-313
are about, and it only means anything **marginally**: `--marginal aifoff` re-scores each
arm's entries minus the reference arm's, which for `aif off` is exactly "the entries AIF
added, and how many landed inside a body". Two traps the tool prints around on every run:

* **Aggregate blindness.** ~80% of the corpus mid-body mass sits in 8 of the 110
  non-x86-64 binaries, all ARM firmware, so a guard that trades PE precision for ARM
  recall reads as a clean win in the totals. Read the per-binary table and the
  `--tripwire` rows (u-boot and `CMSIS_DAP.axf` by default) before the totals.
* **Baseline drift.** `--mode aggressive` (the default here) carries
  `AGGRESSIVE_OVERRIDES`, which for this corpus IS the shipped default path, `aif strict`
  included. Scoring a new guard against a hand-disabled preset member books that
  member's win as the new guard's own — the exact error GH-313's issue body makes.

### The type instruments — what GED's tools cannot see

`optsweep` and `entrysweep` both score structure. Types have their own four, and
standing requirement 10 says which to run when.

```bash
# the corpus A/B on type_match, both directions, the same call decbench's own scorer makes
~/.virtualenvs/decbench/bin/python -m scripts.decbench.typesweep \
    --option <name> <value> --opt O0 --opt O2 --project grep --out docs/features/<slug>/sweep
#   --baseline-only measures the build; --dump-decisions gives one row per GT variable

# the same run, shaped as the record's benchmark block (and spliced in with --write)
~/.virtualenvs/decbench/bin/python -m scripts.decbench.typescore \
    --record docs/features/<slug>/record.json

# structs: layout-F1 + nesting-F1 vs DWARF, the TRex Fig. 6 score, the candidate census
~/.virtualenvs/decbench/bin/python -m scripts.decbench.structscore <stripped>... --all

# variable counts from the emitted C (the JSON surface cannot see a merged-away temp)
python3 -m scripts.pipeline.varcensus <binary> --json --baseline before.json
```

Five things to know before quoting any of them:

* **The scored surface is the JSON `variables[]` array, not the C text** — args, stack
  symbols and `framelayout` slots. Register-resident locals are never exported, so
  roughly half the DWARF variables in an -O2 function have nothing to pair with, and
  `structscore --trex` prints that as its `unpaired` column rather than hiding it.
* **Signedness and variable count are worth zero on `type_match`** (qualifiers are
  stripped, an uncommitted same-width spelling matches any scalar). Pointers with the
  right pointee are what moves it. A primitives/variables change is therefore priced by
  `varcensus` and the TRex score, and says "0 either way" on `type_match` **with** the run.
  The TRex score takes its ground-truth signedness from the twin's DWARF
  `DW_AT_encoding`, not from decbench's form list, which has the qualifier stripped out
  of it — quote `mean` for a signedness claim and `mean_0_5` (the same score without the
  last step) for anything else.
* **`typescore`'s one invalidating control is `identical_variables_scored_differently`**,
  which must be 0: two arms that handed the metric byte-identical `variables[]` cannot
  legitimately score differently. `retyped_functions` next to it is the count the option
  actually changed — the expected signal, not a warning. Its cached rows carry the kuna
  binary (by content), the decbench commit and both arm values; a cache that disagrees
  with the run is dropped instead of re-reported, and every field of the block —
  including which projects it covers — is derived from the rows summarized.
* **Read the TRex score's loss table, not its pass rates.** The score stops at the
  first failing step, so a first failure at step *i* costs `6 - i` points; a step late
  in the order can fail twice as often as an early one and be worth a third of it.
  `--trex` prints the decomposition (`loss` in the JSON) and it reconstructs the mean
  exactly, so the step to work on is the one holding the points. On coreutils at O0
  that is `is_c_pointer` (53–65% of the loss); at O2 it is `defined`, i.e. the export
  surface, at 76–80%.
* **`structscore` reports 0 layout-F1 today by construction** — kuna synthesizes no
  structs, so the number to record before any struct work is the *denominator*: how many
  pointer-to-struct parameters and GT fields exist to be recovered at all.

### Triage buckets (in `cases.json`, computed from cross-decompiler consensus)

| bucket | meaning | action |
|---|---|---|
| `kuna-specific` | kuna GED > ghidra + 2 — regression vs kuna's own ancestor | fix first, most tractable |
| `inherited` | kuna ≈ ghidra — Ghidra-family-wide gap vs the base | SAILR-style structuring features |
| `ahead` | kuna already beats ghidra, still behind the base | genuine remaining distance |
| `artifact_suspect` | kuna ≤ best(ghidra, ida, binja) + 1 while only the base = 0, or the source CFG is degenerate | verify truncation / parse failure; route to a decbench fix |

### The three pools

| pool | question it answers | miner | size (2026-08-03) |
|---|---|---|---|
| `angr` | where does angr's structuring beat ours | `mine.py` (default base) | 3,596 cases / 1,813 groups |
| `ida` | where does the current scoreboard leader beat ours | `mine.py --base ida` | 6,057 cases / 2,687 groups |
| `novel` | where is kuna already the best and the output is **still bad** | `novel.py` | 4,842 cases / 2,301 groups |

The NOVEL pool exists because a metric win says nothing about whether the pane reads
well, and because no rival holds the answer there — the fix has to be invented. It
ranks by warts in kuna's own emission (gotos, `(code *)` casts, raw register names,
`CONCAT`/`SUBPIECE` soup, `halt_baddata`), not by GED, and excludes O2 by default
because inlining detaches the decompiled CFG from the source function. **A fix that
comes out of this pool is tagged `(NOVEL)` in its commit subject** so the provenance is
unambiguous: no other decompiler showed us the answer.

### The recall pool (`cases-missing*.json`) is not a triage pool — check it first anyway

Functions the base scored and kuna produced **no usable GED for at all**, every one of them
a guaranteed zero. On the 2026-08-03 snapshot that is **1,420 functions against
`--base angr`** (966 of them base-perfect) and **1,552 against `--base ida`**, with
**0 whole-binary failures**. It is now almost entirely embedded ARM Cortex-M:

| project | angr-base pool | ida-base pool |
|---|---:|---:|
| betaflight | 575 | 591 |
| crazyflie | 392 | 362 |
| cleanflight | 247 | 276 |
| chibios | 74 | 94 |
| nuttx | 67 | 78 |
| libopencm3 | 28 | 97 |
| everything else (x0r-usb, dexter, mydoom, libbsd, riot-os) | 37 | 54 |

Recall work outranks structuring work per function recovered — check this pool before
mining another structuring case. The three causes this file used to name are all resolved
or were never right, and none of them should be repeated:

- **"u-boot 100%, freertos 100%" was a decbench artifact, not a kuna discovery failure.**
  Neither project appears in either pool, and not because kuna improved: **angr and ida
  score nothing at all there**, so the pool cannot contain them. decbench's raw backends
  keep only functions inside `.text`, u-boot's `.text` is 936 bytes and freertos is built
  `-ffunction-sections`. Measured past the filter, kuna covers 261 of freertos's 265 and
  1,833 of u-boot's 2,968 functions (`docs/decbench/recall-measurement.md`).
- **"betaflight 22%" is stale.** betaflight is still the single largest contributor at 575
  rows, but that is 6.0% of the 11,070 betaflight functions any non-LLM rival scored.
- **The coreutils `main` failure is fixed.** `comm`/`join`/`timeout`/`uniq` `main`
  decompile to full bodies (97 / 230 / 134 / 176 lines) at their DWARF addresses on
  today's build, `decompile-all` on `comm` exits 0, and zero coreutils rows remain in
  either pool.

The measured breakdown of what is left — 98.3% of it function-entry granularity on
embedded ARM, median 24 bytes from the containing kuna entry — is
`docs/decbench/recall-measurement.md`. The approved sequence against it was
**[PROPOSAL] PR #239**, and it is now essentially delivered: step 1 `cortexmvectors`
(#248), step 2 `ptrentry` (#255) and step 3 `tailcallentry` (#259) are merged, as is an
unplanned step 5, `poolentry` (#278). Only **step 4 (TBB/TBH switch resolution) is not
started**, and it needs re-scoping from scratch — its "297 addresses" estimate predates all
four merged discovery passes.

All four shipped default-OFF and were therefore **inert on every default path** until
DIV-93 put them in the `aggressive` preset. Measured over the 110 stripped non-x86-64
decbench twins (50,724 symbol-table function starts): entry recall **88.63% -> 93.31%**
(+2,373 entries) while mid-body false entries *fall* 8,333 -> 7,117, with zero
ground-truth entries lost. Per-step and per-project tables are in the DIV-93 PR; the
per-option acceptance numbers are in `docs/features/{cortexmvectors,ptrentry,tailcallentry,poolentry}/`.

### Per-case procedure (the triage agent)

1. `triage --case <id> --also ida,ghidra` — read every pane side by side.
2. Gap gone on fresh kuna? → `status: already-fixed` (name the PR; rescore to confirm).
   Say whether `--mode reliable` also closes it (a code fix) or only the no-flag run
   does (the aggressive default closed it).
3. Sweep relevant default-OFF options (`kuna catalog --json`, `use_when` match;
   `triage --case <id> --option <name> on`). One closes it? → `status: covered-by-option`
   (a default-flip candidate, not a new feature). `--mode aggressive` already carries 26
   of the 33 on/off default-off options; `guardarm`, `loopcondhoist`, `paramcopyhoist`,
   `ifuncfpret`, `dwarf_lines`, `formatstring` and `v850indirectbranch` are not among
   them, and the five multi-valued default-off options (`condfold`, `rustabi`,
   `calloverlap`, `spillargtrial`, `outline`) have no single "on" a preset could pin.
4. Pin ONE dominant structural difference (gotos into shared tails, missing switch,
   loop shape, boundary overrun, …).
5. Metric-artifact check: approximated large CFGs, Joern parse failures on kuna's
   emission style, degenerate source CFG, truncated angr output scoring 0.
   → `status: metric-artifact` (sub-reason) or a decbench-side bug note.
6. Read the ORIGINAL SOURCE — it is what "correct structure" means, and it is in the
   results tree: `grep -l '<fn>' ~/github/decbench/results/full_run/O0/<project>/compiled/*.i`.
   Judge every pane against it, not against the reference's pane.
7. Root-cause in the reference: for angr, the venv site-packages (9.2.213 — the version
   that ran) is ground truth, `~/github/angr-dev/angr` master for readability; name the
   pass/class. For the ida and novel pools there is no readable reference — root-cause
   in kuna alone.
8. Owning kuna phase from `docs/phases.md`.
9. Scope: small option-gated pass vs `[PROPOSAL]`.
10. Check siblings reproduce the same symptom.
11. Write `docs/decbench/triage/<case-id>.md`:

```markdown
---
case_id: <id>
pool: angr | ida | novel
group_id: <project>::<function>
status: feature-candidate | covered-by-option | already-fixed | metric-artifact | needs-proposal | load-failure
tier: L|M|S|A|N
margin: <n>
fresh_verdict: <one line: what today's build actually does>
option_closing: <name or null>
feature_slug: <proposed or null>
scope: small | proposal
confidence: high | medium | low
---
## Side-by-side      (reference / stored kuna / fresh kuna, fenced)
## Source            (the original function from the .i)
## Analysis          (symptom, root cause, why the reference wins; kuna phase)
## Proposed fix      (mechanism, owning files, risks)
```

A verdict of `feature-candidate` requires ALL of: reproduced on today's build, one
named structural symptom, one named phase, and a mechanism that fits in one module.
Without the mechanism the honest status is `needs-proposal`. A disproven case is worth
more than an invented feature.

## Finding good kuna examples

The loop above mines kuna's **losses**. The same results tree also answers the mirror
question — *where does kuna already beat everyone?* — which is what stocks the landing
page's compare section (`integrations/web/compare-samples.js`, rendered at
[kuna.noelo.org](https://kuna.noelo.org) → *compare*). Ask an agent to **"find good kuna
examples"** and this is the procedure it runs.

```bash
# 1. MINE — optimized builds, medium functions, kuna beats ida and nobody beats kuna
python3 -m scripts.decbench.showcase --perfect --limit 40 \
        --dump /tmp/showcase-cands
#   --rival ghidra|binja|angr   compare against a different decompiler
#   --no-sweep                  accept beating --rival only (default: beat all four)
#   --perfect                   require kuna GED == 0 (structurally exact)
#   --min-size/--max-size       pane fit, default 22..100 decompiled lines
#   -> /tmp/showcase-cands/<case-id>/{kuna,ida,ghidra,binja,angr,source}.c + meta.json

# 2. VERIFY — does the recorded pane still reproduce on today's build?
python3 -m scripts.decbench.showcase --perfect --limit 40 \
        --dump /tmp/showcase-cands --verify        # nonzero exit on any drift

# 3. JUDGE — this is the step that decides. Never ship a mined candidate unread.
# 4. EMIT — render the picks straight out of the bundles, no retyping
python3 -m scripts.decbench.showcase --dump /tmp/showcase-cands --emit picks.json
#   picks.json = [{"case_id": "..."}, ...]   — `name` (the dropdown label) and
#   `meta` (the provenance line) are generated; override only to disambiguate.
```

The page carries **no per-sample commentary**, by design: the dropdown label is a
neutral identifier (`fn() — project binary, arch`), the line under it is provenance,
and the only claim made is the measured GED for the pair on screen. A caption telling
the reader what to notice would be the one thing there that is not machine-derived —
the panes are the argument. Keep the emitter's output free of prose.

**Step 3 is the whole job.** GED is a *filter*, not a verdict: roughly half of decbench's
cross-decompiler gaps are scoring artifacts (see *Caveats*), and a metric win says
nothing about whether kuna's pane is pleasant to read. So fan out one reviewer per
handful of candidates — each reads **all six panes in full** — then run an **adversarial
second pass** whose brief is *"this sample is about to embarrass kuna on its own front
page; find the reason"*. Both passes were what turned an 89-candidate mined pool into
the shipped samples; the first pass rejected roughly two thirds, and the skeptics killed
half of what survived.

Reject a candidate for any of:

- **Semantic wrongness** — kuna's body disagrees with `source.c` (dropped call, inverted
  test, a value read before the call that produces it). A pretty but wrong pane is fatal.
- **A rival that simply reads better.** The visitor can flip the dropdown; if Ghidra or
  angr wins that pane, the sample backfires. This is why the miner defaults to `--sweep`.
- **An invisible GED win** — kuna scores lower only because it *dropped* code the rivals
  recovered (compare pane lengths, then read for the missing block).
- **Constants kuna alone fails to resolve** — a bare `0x7f373` in a `printf` format slot,
  or a `dat_XXXX` where all four rivals print `stderr`. One or two is normal on a stripped
  binary; a pattern of it while every rival resolves is a loss the visitor sees.
- Raw register names as variables, leaked uniques, `halt_baddata`, a truncated decode.
- A trivial three-line wrapper, or a source pane that is macro soup (`source_status:
  "preprocessed"` in `meta.json` — the `.c` was unavailable and the `.i` was used).

Explicitly **not** a defect: kuna's own `/* WARNING: <pass>: ... */` transform banners
(`branchflip`, `taildup`, `earlyreturn`, `tailcalljump`, …). They are documented,
default-on provenance annotations (`docs/options.md`) — judge the code, not them.

Provenance the page must state correctly: decbench decompiled the **stripped** binary
with every decompiler, then renamed each function's own `sub_<addr>` placeholder to its
DWARF name (`_relabel_to_dwarf`). Callees stay `sub_`/`dat_` in every pane. That rename
is the *only* edit — bodies are verbatim tool output, which `--verify` re-checks against
the current build before anything ships.

## Refreshing the signal

After a future benchmark re-run: point `KUNA_DECBENCH_RESULTS` at the new tree, re-run
`srcsizes` (it reads that tree's `ged_src/` + `ged_large_graph_audit.json`), then
`mine`/`novel` — a new snapshot supersedes the old; existing triage records keep their
case ids. The mined pool JSONs are gitignored (tens of MB, regenerable); the ranked
tables, the triage queues and the triage records are committed.

Refreshing **kuna's own column in place** (re-decompile + re-score just kuna, leaving the
rivals frozen) is a different and much more dangerous operation. The working recipe lives
outside this repo, at `~/decbench-campaign-state/`, because it carries multi-hundred-MB
pinned inputs:

| path | what |
|---|---|
| `o0-refresh/resume_from_ged.sh` | the driver — GED, byte_match, type_match, finalize |
| `o0-refresh/make_baseline_all.py` | builds the GED comparison baseline |
| `o0-refresh/restore_kuna_bytematch.py` | repairs the byte_match trap below |
| `o0-refresh/STATE.md` | what the last run did, and what it broke |
| `ged-baseline-20260727/` | the pinned published GED inputs the rivals' scores are bound to |
| `stable/kuna` + `stable/specs` | a snapshotted kuna binary and specs |

Two pinning rules it enforces, both by aborting:

- **decbench must not move off its pinned commit** (`PINNED_DECBENCH_STATE.txt`). The
  rivals' frozen GED checkpoints were produced by that evaluator; a different one silently
  re-defines the metric under them.
- **The refresh must run a snapshotted kuna binary and specs** (`KUNA_BIN`/`KUNA_SPECS`
  → `stable/`), so a concurrent `make binaries` in the main tree cannot swap the
  decompiler mid-run. A refreshed column that is half one build and half another is worse
  than a stale one.

And one baseline rule that is not obvious and cost a whole run:

> **The GED baseline must drop kuna's published scores for EVERY optimisation level that
> has been re-decompiled — not just the one you are refreshing.** `reeval_ged.eval_one`
> audits by replaying the *published* evaluator against the *on-disk* artifact and
> asserting it reproduces the published score. That assertion is only meaningful while the
> artifact is unchanged, so offering a July score as evidence for an August artifact kills
> the run: an O0-only baseline died on an O2 slice with
> `cannot reproduce published fallback 58.0: reconstructed=54`. Dropping all three costs
> nothing — the new score is computed independently.

### Trap 1: byte_match recompiles, and this machine has no cross toolchains

`reeval_bytematch.py` reuses any checkpoint that **exists** — checkpoints are never
auto-invalidated — so refreshing a decompiler's byte_match requires deleting its
checkpoints first. But byte_match **recompiles** the decompiled C with an
architecture-matched toolchain (`decbench/metrics/byte_match.py:267` — PE → MinGW,
ARM → `arm-none-eabi`, x86 → gcc). **This machine has only `gcc`**: no
`arm-none-eabi-gcc`, no MinGW. For every ARM and PE binary the metric returns
`{"skipped": True}`, the re-scorer drops it, and an **empty** checkpoint is written.

So deleting kuna's checkpoints **destroys kuna's ARM/PE byte_match while every rival keeps
theirs** — an asymmetric corruption that makes kuna look like it compiles nothing on
embedded targets. `finalize_results.py`'s coverage guard caught it (34 slices, every one
kuna at O0 on ARM/PE: betaflight 2,848 → 0, crazyflie 2,128 → 0, cleanflight 1,967 → 0)
and `restore_kuna_bytematch.py --apply` repaired them from
`pre-o0-refresh-backup/function_results.json`.

**kuna's ARM/PE byte_match at O2 and O2-noinline is still missing.** An earlier session hit
the same trap and published it with `DECBENCH_ALLOW_DROPS=1`; no local copy of those values
survives, and the 2026-07-27 published snapshot does not carry them either. kuna leads
byte_match anyway — with two of three optimisation levels under-counted on embedded targets.

> **Never pass `DECBENCH_ALLOW_DROPS=1` without reading every `[guard]` line.** The guard is
> the only thing standing between a toolchain gap and a published regression. Install the
> cross toolchains, or leave byte_match checkpoints alone on this box. (A legitimate drop
> block does exist: ~179 shrinking counters from `phoenix`, a retired decompiler still on
> disk. Any **non-phoenix** guard line means stop.)

### Trap 2: `rescore` cannot touch a PE case

The mined pools store a PE function's address as an **RVA** where kuna uses the **VA**, and
`scripts.decbench.rescore` passes `case["address_hex"]` straight to
`kuna decompile-all --addr`. Every PE case therefore fails out of the box:

```
$ kuna decompile ...O0/mydoom/stripped/mydoom.exe --addr 0x41e2     # the pool's address
error: no C output for "0x41e2"
$ kuna decompile ...O0/mydoom/stripped/mydoom.exe --addr 0x4041e2   # ImageBase + RVA
void sub_4041e2(int4 a0) { ...
```

This silently blocks PE rescoring campaign-wide: **119 PE cases** across the three current
pools (36 angr, 48 ida, 35 novel) in mydoom, minipig, x0r-usb and dexter. The same skew
fabricated 181 fake gaps in the recall measurement until it was corrected by hand
(`docs/decbench/recall-measurement.md`).

**Independently re-confirmed by #254 after the results-tree refresh and the pool re-mine** —
`address_hex` is still the RVA, so the refresh did not fix it — on the PR that moves exactly
the half of the corpus this blocks. That PR took its GED numbers via a throwaway local
address fix-up and reverted it, leaving `docs/decbench/triage-queue*.json` unmodified; do
the same rather than editing a pool by hand, because the pools are a snapshot of what
decbench recorded and a hand edit will be silently reverted by the next `mine`.

Known limitation, not yet fixed. Suggested direction: have `rescore` resolve the image base
from the loaded binary (kuna already reports absolute addresses in `functions --json`) and
add the delta when the pool row's address falls outside the loaded range — a per-case fix in
`scripts/decbench/rescore.py`, not a miner change.

## Caveats

- The Jun-29 run-binary skew: always trust the fresh decompile, not the stored one.
- `~/.cache/decbench/metric` and `~/.cache/decbench/kuna-src-cfg` are
  content-addressed — fresh inputs always recompute; never stale, safe to delete.
- The decbench working tree carries user WIP: campaign tooling only READS it; any
  decbench fix goes through a fresh branch off `origin/main` staging only named files.
  It must also stay on its **pinned commit** while the rivals' frozen checkpoints are in
  play (*Refreshing the signal*).
- Joern is JVM-heavy: cap concurrent rescores (~8) — the last refresh was killed at 8
  workers when the box fell to 3 GB available RAM alongside concurrent cargo builds.
- `rescore` cannot touch a **PE** case (RVA-vs-VA), and byte_match cannot be recomputed on
  this box for ARM or PE (no cross toolchains). Both are *Refreshing the signal*.
