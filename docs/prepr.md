# Before opening a PR: `aritydiff` and `difflint`

Two optional helpers for what review most often sends back: call arguments lost
on real binaries, and diff hygiene. Neither is a gate and CI does not run them;
the four gates in `docs/agents.md` are unchanged. They are worth running before
opening a PR that changes call recovery. What goes in the PR body is still
decided by `docs/pr-bodies.md`: a line or two of what they showed, not their output.

## `difflint`: the diff itself

```
python -m scripts.prepr.difflint            # against origin/main
python -m scripts.prepr.difflint upstream/main
```

Seconds. Errors fail the run:

- a binary added under `tests/fixtures/` that no README, note or source beside
  it (or in a directory above it, up to `fixtures/`) names: that is where its
  recipe and SHA-256 are recorded;
- a local path (`/home/<user>/`, `C:\Users\`, `.claude/jobs/`) inside an added
  binary or an added test line;
- an added `.obj`/`.o`/`.lib` that no test or script names;
- a `<stringmatch>` changed in a stage test that already exists on the base,
  unless a commit carries `Assertion-change: <test>: <why the new expectation is
  right>` (`kuna-catalog.xml`'s registry counts are exempt).

A new `kuna_*.rs` with no `phases.d/` row prints a warning: that is right
only for a strict correctness fix (`docs/agents.md`, "Adding features").

## `aritydiff` checks arguments and return use

Run from the repo root with two builds, or pass the same executable twice
to compare targets or a head-only option. For example, with the release
CLI and specs built locally, these examples use checked-in inputs.

```sh
k=decompiler/target/release/kuna
f=decompiler/crates/kuna-analysis/tests/fixtures
python3 -m scripts.prepr.aritydiff "$k" "$k" "$f/preparedreturn_ppc32_calls.so" \
  --base-target PowerPC:BE:32:default --head-target PowerPC:BE:32:e500 -v
python3 -m scripts.prepr.aritydiff "$k" "$k" "$f/fauxware" \
  --prototype 'int printf(char *fmt, ...)' --json
```

For a branch comparison, build `BASE_KUNA` from the merge base and
`HEAD_KUNA` from the branch in separate target directories. Each build
finds its own specs unless you set `KUNA_SPECS` for both. The checker
passes `--option` settings only to the head build.

```sh
python3 -m scripts.prepr.aritydiff BASE_KUNA HEAD_KUNA --corpus msvc32 -v
python3 -m scripts.prepr.aritydiff BASE_KUNA HEAD_KUNA BINARY --option NAME on
```

The checker reads one function at a time and leaves variable recovery
enabled. For native binaries it requests `decompile-all --json --language c`.
It pairs calls by caller address and printed callee, using instruction
addresses from `--tokens` to distinguish repeated calls. A unique
function token or indirect call's dereference takes precedence over
line mappings. The checker uses line mappings when a call token lacks
an address, an older build rejects `--tokens` or you pass `--line-only`.
A partial overlap between two multi-instruction lines is insufficient.
A single call on each side can be paired by name when mappings are absent.
Unresolved pairs appear as unmatched. If counts agree, the tool also
shows tentative changes in print order for review. Indirect calls are
grouped under `(*)`. A binary with no evaluated pairs is `UNTESTED`.
Check this count before claiming coverage, even when the command exits
successfully.

### Unmatched calls

Each binary's `unmatched` list groups calls by reason and printed callee.
The `before` and `after` counts refer to `base_target` and `head_target`.
Each side sums to that side's call count minus `evaluated`. Use `-v` or
`--json` to see up to three examples per side in each group. Occurrences
are numbered within a caller and callee. Each example includes up to
three instruction addresses.

- `missing_address`, `ambiguous_repeat`, `ambiguous_location` and
  `no_shared_address` describe missing or inconclusive location evidence.
- `changed_target`, `indirect_to_named` and `named_to_indirect` describe
  possible target changes at a unique location in the same caller.
  The examples include `other_callee` and the shared addresses.
  These hints never establish a match or excuse an argument loss.
- `missing_caller` and `missing_callee` mean a method or printed target
  is absent on the other side. `missing_occurrence` means all calls
  to that target on the other side were already paired.
- `caller_failed` and `run_failed` identify calls affected by a
  function error or a failed comparison.

### JVM methods

JVM inputs use the default renderer. Methods are identified by class,
method name and descriptor. C declarations and return-use checks apply
only to native code.

For Java and Kotlin, a nested method can also appear in its enclosing
method's source. The checker uses the source path, line and column to
count each printed call once. A property's getter and setter keep their
own identities even when they share a declaration. The checker looks
inside Kotlin string templates and counts a trailing lambda as an argument.
It compares printed calls and does not infer implicit bytecode calls.

### Interpreting the report

Use `-v` for each change or `--json` for per-binary records. A function
counts as changed if its text changes or a matched call changes arity
or return use. The report counts argument gains and losses, changes in
return use, unmatched calls and errors on each side.
Return use describes the printed expression. It cannot establish whether
a later statement reads an assigned variable.

- Repeat `--prototype` to supply known, simple C function declarations
  for the comparison. They apply to every native input in the run and take
  precedence over inference. They never change what kuna decompiles.
  Use `void` for an empty parameter list. A final `...` allows extra
  arguments beyond the fixed prefix. A bare `(...)` has no fixed prefix.
- Otherwise the checker infers a signature only when both builds print
  a unique definition with the same name, argument count, variadic
  status and void or value return. The printed name distinguishes an
  export from a differently named PLT stub. An unspecified `()` or
  `KUNA_ANY_ARGS` supplies no argument count but preserves the return type.
- A change that contradicts a signature fails. For a known
  `void quiet(void)`, changing `quiet(7)` to `quiet()` is a correction.
  The reverse change fails. Using a void result also fails.
- When calls cannot be paired reliably, the checker flags any increase
  in the number of arity or void-result violations for that callee in
  the caller. Matching by print order alone cannot excuse a loss.
- Other losses of arguments or return use still fail pending review,
  including losses at unknown calls. Gains without contradictory
  evidence require inspection and do not fail on their own. Compare
  inferred signatures with the disassembly before relying on them.

The run also fails if either command fails, a function vanishes or
starts failing, or a binary prints fewer calls. If every function fails
and the command still emits JSON, the report keeps the individual
errors. The other setting and remaining binaries are still checked.

`--corpus msvc32` is five public 32-bit MSVC executables, downloaded on first
use and pinned by SHA-256 (`scripts/prepr/corpus.py`): setuptools 59.6.0
`cli-32.exe`/`gui-32.exe`, pip 21.3.1's distlib `t32.exe`/`w32.exe`, and
Ghidra's `WinHelloCPP.exe`. They carry the MSVC CRT shapes the repo's fixtures
lack: `/GS` checks, SEH prologs, `_chkstk`. About 30 seconds per pair of
builds. Nothing is committed; the cache is `$KUNA_PREPR_CACHE` (default
`~/.cache/kuna-prepr`). Pass other binaries as arguments: decbench's i386
PEs are MinGW only (`docs/decbench-loop.md`), so they complement the corpus
rather than replace it, and its ELF slices are the off-target check.

Binaries that cannot be shared (a game you are reconstructing, a customer
image) go in `--corpus local`: one path per line in `$KUNA_PREPR_LOCAL`
(default `~/.config/kuna-prepr/local.txt`). They stay on your machine; quote at
most short excerpts of their output in a PR.

What it would have shown on recent x86-32 changes, base to head:

| Change | Functions changed | Arguments lost (to none) | Gained |
|---|---|---|---|
| callee purge as first submitted | 99 | 85 (33) | 6 |
| the same after review | 0 | 0 | 0 |
| ECX `__thiscall` inference, always on | 179 | 49 (19) | 305 |
| the same after review (option off) | 0 | 0 | 0 |
| callee stack-argument extent as first submitted | 215 | 257 (164) | 57 |
| the same after review | 20 | 14 (5), each classified | 11 |
