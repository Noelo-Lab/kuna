# The `kuna` CLI reference

The user-facing commands are the single Rust binary `kuna`
(`decompiler/crates/kuna-cli`, built to `decompiler/target/release/kuna` by
`make binaries`). This is the full reference; the one-screen version is in
`docs/agents.md`.

**Every subcommand describes itself.** `kuna <subcommand> -h|--help` prints that
command's own usage block — its flags, what they take, and the shape of its `--json`
document — and exits `0` before anything is loaded, so it needs neither an input binary
nor a compiled `.sla`. `kuna --help` lists the subcommands. Help goes to stderr, as
every usage block in this CLI does.

**JVM class files, jars, directories, DEX files and APKs** are inputs too: the commands that take an input
recognize them and decompile them to Java (and Kotlin classes to Kotlin) with a separate
engine. Where this reference
says *binary*, read *native binary*; everything specific to JVM inputs is in *JVM inputs*
below.

All command output goes through a fallible stdout boundary. A downstream reader that closes
the pipe early is a normal terminal condition, not the `println!` panic (exit `101`) it used
to be: no panic text, no broken-pipe diagnostic. It suppresses the *diagnostic*, not the
*verdict* — the command still exits with the code its own work earned, so `kuna test | head`
on a regressed baseline exits `1` and the DIV-45 failure contract below holds with or without
a reader. Other stdout write failures are real errors: reported, and exit `1`.

Thin Mach-O loads and CLI metadata probes use a private read-only file mapping.
Keep the input file unchanged for the duration of analysis: private mapping does
not isolate reads from external writes or truncation. Set `KUNA_LOAD_MMAP=off`
to use the owned input path instead; mapping failures also fall back to that path.
Fat Mach-O and other formats retain their existing reads. In-process byte overlays
modify owned regions without writing to the input file.

An ELF whose **section table is unusable** is loaded anyway, from its program headers.
A corrupt `e_shoff`/`e_shnum`/`e_shstrndx` used to reject the whole file — every
command exited `1` with `not in recognized object file format: Invalid ELF section
header offset/size/alignment` on an image `readelf -l` reads happily. The section
table is link-time metadata; the entry point and the `PT_LOAD` map are not, so it is
dropped and the run continues, printing one line on stderr naming what was dropped
and what survived:

```
$ kuna functions ./sstripped --json
[kuna] ELF section table unusable (57007 section headers at e_shoff 0xdead run
2176129 bytes past the end of a 161156-byte file); continuing from the program
headers (entry 0x80492d0, 2 load segment(s))
```

Discovery then works from the executable `PT_LOAD` segments, so `functions`,
`decompile-all`, `disassemble` and `strings` all answer (`strings` reports
`"scanned": "segments"`). A UPX-packed image is left alone: it is section-less too,
but its load segments are a decompressor stub, and the zero-discovery diagnostic
pointing at `kuna unpack` is the more useful answer.

A PE whose **data-directory count does not fit its own optional header** is loaded
anyway, from the directories that are really there. `NumberOfRvaAndSizes` is
declared separately from the room `SizeOfOptionalHeader` leaves for the array;
Windows reads whichever is smaller, and packers overwrite the field, so a count of
1531532893 in a header holding 16 directories used to exit `1` with `not in
recognized object file format: Invalid PE number of RVA and sizes` before any code
was mapped. The count is clamped to what fits — the real import table, not a
fabricated one — and the run continues, printing one line on stderr:

```
$ kuna functions ./packed.exe --json
[kuna] PE NumberOfRvaAndSizes is 1531532893, but only 16 data directories fit in a
224-byte optional header; clamped to 16 (entry 0x40908e, 8 section(s))
```

A PE whose **DOS header `e_magic` is not `MZ`** is loaded anyway when `e_lfanew`
(offset `0x3c`) still points at a `PE\0\0` signature. The format used to be sniffed
from the first two bytes alone, so an image whose first byte was overwritten exited
`1` on every command with `not in recognized object file format: Unknown file magic`
(or `unrecognized input format` from `kuna decompile`) although its NT headers and
section table were intact. `MZ` is restored in the loaded copy only (the file is
never modified), and the run continues, printing one line on stderr:

```
$ kuna functions ./UnholyDragon-150.exe --summary --json
[kuna] PE DOS header e_magic is 0x5a15, not MZ (0x5a4d); loaded via e_lfanew 0xe8
-> PE signature (repaired in memory; the file is unchanged)
```

Each of these header repairs is also listed, verbatim and without the `[kuna] `
prefix, in the `warnings` array of `kuna functions --summary --json` (and as
`warning<TAB>…` lines in its text form), so a caller that reads only stdout still
learns that the image it is orienting in was repaired. A well-formed image has
`"warnings": []`.

## Compiling and verifying SLEIGH specs

`kuna specs` forwards compilation arguments to `slacomp`. `kuna specs --diff`
only prints verification guidance; it does not invoke a compiler or run checks.
From the source checkout's root:

```sh
cargo test --manifest-path decompiler/Cargo.toml --release -p kuna-slacomp --test compiler_parity
make test
```

The first command compares decompressed `.sla` contents with pinned Ghidra
outputs. The second checks decompiler behavior against the datatest baseline.
These are separate contracts: passing the datatests does not establish compiler
output equality. Fixture provenance is in
`decompiler/crates/kuna-slacomp/tests/golden/README.md`; the retired live C++
differential is described in `docs/history.md`.

## Where kuna finds the engine and the specs

`kuna` runs two programs besides itself — the decompiler console `decomp_dbg`
(behind `decompile`) and the SLEIGH compiler `slacomp` (behind `kuna specs`) —
and both are built into it: `kuna decomp_dbg` and `kuna slacomp` are those
programs, and `kuna` launches itself that way. `catalog` reads the option table
in-process and needs neither the console nor specs, unless `--decomp-dbg` or
`KUNA_DECOMP_DBG` selects a separate console. The engine also needs a compiled
SLEIGH tree, found in this order when nothing pins it:

- **built in**: a release `kuna` (cargo feature `embed-specs`) carries the tree and
  unpacks it once, under a name derived from its contents, into the per-user cache
  directory — `%LOCALAPPDATA%\kuna`, `~/Library/Caches/kuna`, or
  `$XDG_CACHE_HOME/kuna` (default `~/.cache/kuna`) — falling back to the system
  temp directory;
- **a repo checkout**: the repo's `specs/`, above `decompiler/target/<profile>/`,
  also when `kuna` is started through a symlink to that build;
- **beside the binary**: a `specs/` directory inside or next to the one holding
  `kuna` (the binary a symlink resolves to first, then the link's own directory),
  then one in the current directory.

A probe that finds nothing names the directories it looked in, and why a built-in
tree could not be unpacked.

| Variable | What it pins |
|---|---|
| `KUNA_SPECS` | The SLEIGH tree passed as `-sleighpath` (`SLEIGHHOME` is the engine's own name for the same thing). Wins over a built-in tree. |
| `KUNA_DECOMP_DBG` | A separate `decomp_dbg` binary to run instead of the built-in console; a non-empty value also makes `catalog` query that build. `--decomp-dbg PATH` does the same for one `decompile` or `catalog` run, and wins over the variable. |
| `KUNA_DECOMP_TEST` | The `decomp_test_dbg` datatest harness (`kuna test --binary PATH`). It is not built in; it is looked for beside `kuna`, then in the checkout's `decompiler/target/<profile>/`, under its bare and `.exe` names. |
| `KUNA_SLACOMP` | A separate `slacomp` binary for `kuna specs` to run instead of the built-in compiler. |
| `KUNA_ROOT` | The repo root, when the binaries are not in-tree: `specs/`, `tests/datatests/` and `decompiler/target/<profile>/` are all read from it. |
| `KUNA_RUST_PROFILE` | The `decompiler/target/<profile>` directory the in-tree fallback reads (default `release`). |
| `KUNA_DECODE_JOBS` | Decode lanes for the discovery walk, without `--jobs` — what `--jobs N` exports for the duration of the load (capped at 32, forced to `1` in pool workers). |
| `KUNA_DECODE_MIN_BYTES` | Lowers the 8 MiB executable-bytes floor under which the lanes decline. The only way to get lanes on a small image; the equivalence tests set `0`. |
| `KUNA_DECODE_INTERVALS` | Intervals per lane (default 32, clamped to 4096). A measurement knob. |
| `KUNA_DECODE_SELFCHECK` | `1` runs both walks, compares them field by field and returns the serial result; `abort` panics on a difference. Keeps the runtime's panic report, as `KUNA_DECODE_STATS` does. |
| `KUNA_DECODE_STATS` | `1` prints one line of lane/interval/round/crossing/decode counts and the walk, merge and lane-memory figures. It also keeps the runtime's panic report for a lane fault, which the fallback otherwise silences. |
| `KUNA_DECODE_FAULT` | Test-only: `<n>` panics lane `n` once, `spawn:<n>` makes lane `n`'s spawn fail — the two fallback paths. |
| `KUNA_CGROUP_ROOT` | Test-only: the directory read in place of `/sys/fs/cgroup` by the `--max-fn-memory` cgroup default and when `--jobs auto` reads a cgroup's headroom. |
| `KUNA_JOBS_FAULT` | Test-only, comma-separated: `panic:<addr>` / `panic-once:<addr>` / `stall:<addr>` make a `--jobs` worker panic (the first time only) or wedge as it starts the target at that byte address (`*` for every target), `stall-again:<addr>` wedges it only the second time that target starts in a run, `spawn:<n>` refuses every worker spawn after the first `n`, and `load-abort:<n>` makes the first `n` worker loads of the run abort as a refused allocation does (`*` for every one) — the pool's re-run paths. A stall only ends when `--max-fn-seconds` is non-zero. |

An override wins over all of these, and one pointing at nothing is reported as
such rather than silently re-probed.

A separate engine binary can come from a different build than `kuna`: an
override pointing at another install, or a `decomp_test_dbg` left behind when
only `kuna` was rebuilt. (The built-in console is `kuna` itself, so it always
matches.) `kuna` passes its build identity to every `decomp_dbg` and
`decomp_test_dbg` it runs (as `KUNA_PARENT_BUILD`). A child from another build
answers, and `kuna` prints one warning on stderr naming both, then carries on:

```
$ KUNA_DECOMP_DBG=/opt/kuna-v1.329/decomp_dbg kuna decompile ./a.out main
warning: decomp_dbg is a different build from this kuna
  kuna:       0.1.0 (source 6cbd2f1a5e1f83af) /home/me/kuna/decompiler/target/release/kuna
  decomp_dbg: 1.329 (source 91c04e7d2b3a5f60) /opt/kuna-v1.329/decomp_dbg, chosen by KUNA_DECOMP_DBG
```

An identity is the version `kuna --version` prints plus a fingerprint of the
child's production source graph, the workspace manifest and `Cargo.lock`.
`decomp_dbg` uses the `kuna-console` engine graph; `decomp_test_dbg` adds the
`kuna-harness` runner. Two source builds of different trees therefore differ even
though both report the workspace version, while a checkout's debug and release
builds agree. Matching builds print nothing. The warning never goes to stdout,
so a `--json` document stays clean. A child older than the handshake cannot
answer: it runs as before, without a warning.

## `kuna test` — the parity gates

```bash
kuna test --all --baseline docs/baseline.json          # expect: PARITY OK
kuna test --datatests --json                           # machine-readable
kuna test --datatests --datatests-dir tests/stages \
    --baseline docs/baseline-stages.json --exact-baseline  # the stage-issue corpus (= make test-stages)
kuna test --jvm                                        # the JVM engine's corpus (= make test-jvm)
```

`--jvm` runs the JVM engine's regression corpus (`decompiler/managed/kuna-jvm/corpus/cases.tsv`, `decompiler/managed/kuna-jvm/corpus/README.md`)
in process: each case decompiles its class files with its pinned options and must print
its pinned text, by a digest of kuna's text or by an expected file of kuna's reviewed text.
It has no baseline: every case must match, and
`--baseline`/`--exact-baseline`/`--save-baseline` are refused (exit `2`). Its `--json` results use `jvm:`
keys, and it needs neither the SLEIGH specs nor a JDK. `--name N` keeps the cases whose id
contains `N`, `--jobs N|auto` sets how many run at once (default: the core count, at most
16), `--manifest FILE` runs another manifest, `--out DIR` (new or empty) writes each run's compared text as
`DIR/<id>.java` or `.kt`, and `--save-digests` re-records in the manifest the `kuna`
digest of each run it made, once a change of kuna's text is reviewed. A digest
mismatch prints both digests; `decompiler/managed/kuna-jvm/corpus/README.md`, "Running a case and investigating a
red one", has the commands. The datatest flags (`--all`, `--unittests`,
`--datatests`, `--datatests-dir`, `--binary`, `--sleighpath`) are refused next to it, and
`--jobs`, `--manifest`, `--out` and `--save-digests` without it (exit `2`). The summary line reads
`jvm: 985/985 cases matched (0 mismatch, 0 error) in 5.2 s`. `--all`
stays unit tests plus datatests.

`kuna test` parses the harness's two streams separately (unit results on **stderr**,
datatest results on **stdout**) and exits nonzero on any failure or baseline regression.
A passing test the baseline does not list is reported as `newly passing`; with `--exact-baseline`
(what `make test` and `make test-stages` use) it fails parity too, so a stage test added
without re-recording the baseline, or a key lost in a merge, does not go unnoticed.
`--save-baseline PATH` re-records a baseline. Routine use: `docs/baseline-stages.json`
when adding stage tests. `docs/baseline.json` is re-pinned only for sanctioned intentional
changes (an upstream sync per `docs/history.md`, or a deliberate default flip the commit
message names) — never to absorb a regression.

**Selection.** `--name N` (repeatable) narrows `--datatests` to the corpus file `N.xml`
(`N` itself when it ends in `.xml`), and `--unittests` to the unit test `N`. The datatest harness only
runs a name that is the file name of an `*.xml` directly in the corpus directory, and it
ignores any other name without a word. A name that matches nothing, a corpus directory
with no `*.xml` files, and an unreadable corpus directory are all **selection errors**.
Each error gets its own `error:` line on stderr. The tests that do exist still run and
are reported, the run **exits 2**, and `--save-baseline` writes nothing, so a typo'd
`--datatests-dir` cannot re-record a baseline as empty. The unit registry of
`decomp_test_dbg` is empty by design (engine unit tests run under `cargo test`). A plain
`--unittests` run therefore still reports `unit_footer: [0, 0]` and exits `0`. Only a
named unit test the harness did not run is an error.

| Exit | Meaning |
|---|---|
| `0` | every selected test ran and passed, and parity held when `--baseline` was given |
| `1` | `--baseline` reports a regression, any failure or (with `--exact-baseline`) an unlisted passing test, or (without `--baseline`) a datatest file errored |
| `N` | without `--baseline`, `N` tests failed (the harness's own count, at most 255) |
| `2` | a selection error, with the report still printed; or the run could not start or record (harness missing, unreadable or malformed baseline, a `--save-baseline` write failure, usage error), with no report |
| `128+N` | without `--baseline`, the harness was killed by signal `N` |

A selection error takes precedence over every other status. With `--baseline`, as
`make test` and `make test-stages` run it, the status is only ever `0`, `1` or `2`, so
`2` there always means an error. Without `--baseline` the status is the failure count,
so a run with two failed tests also exits `2`, and automation should read
`selection.complete` rather than the status alone.

With `--json` the report is one object: `unit_footer` / `data_footer` (`[passed, total]`
for unit tests, `[applied, passing]` for datatests, `null` for a half that did not run),
`passing` (the `unit:`/`data:` keys a baseline records), `returncode` (the harness's own
status), `failures` (`unit`, `data`, `data_errors`), `parity` (with `--baseline`) and
`selection`:

```json
"selection": {
  "complete": false,
  "errors": ["datatest 'nope.xml' not found in /repo/tests/datatests"],
  "data": {"corpus": "/repo/tests/datatests", "requested": ["forloop1.xml", "nope.xml"],
           "matched": ["forloop1.xml"], "missing": ["nope.xml"]},
  "unit": null
}
```

`complete` is `false` exactly when `errors` is non-empty, and then the exit is `2`.
`data.matched` lists the corpus files the harness ran: the whole corpus when no `--name`
was given, so an empty corpus is `matched: []`. `unit.matched` lists the unit tests
the harness reported running. `data` is `null` under `--unittests` and `unit` is `null`
under `--datatests`. A saved baseline (`--save-baseline`) is only the sorted `passing`
array, one key per line, so recording one never depends on `selection` and two branches
that add different tests change different lines.

A baseline must be a JSON object with one `passing` array containing only strings.
Other metadata is optional. Malformed JSON, trailing non-whitespace content, a
missing or repeated `passing` field, and wrongly typed entries exit `2`; they are
not treated as an empty baseline. An explicitly empty `passing` array remains valid.

## Addresses in JSON output

Every address argument is hexadecimal, with or without `0x`, and every numeric
address in a JSON document is decimal, as JSON has no other form. Pass the `_hex`
string back to a command, never the number:

```bash
kuna functions ./fauxware --json | jq '.functions[] | select(.name == "main") | .address, .address_hex'
#   4196125
#   "0x40071d"
kuna xrefs ./fauxware --to 0x40071d
```

A number passed back is read as another address, and nothing can tell where the image
maps that one too: `4400` for `0x1130` selects `0x4400`. Where the image maps only the
decimal reading, the message about the unmapped address says so:

```bash
kuna read ./fauxware 4196125
#   error: no bytes mapped at 0x4196125 in ./fauxware: no loaded segment covers it (a packed
#   image maps none of its original addresses -- `kuna unpack` first); addresses are
#   hexadecimal, and 4196125 read as decimal is 0x40071d, which is mapped
```

Beside each numeric address field `NAME` stands `NAME_hex`, a string with `0x`, which is
`null` where the number is (`address`/`address_hex`, `start`/`start_hex`,
`from_address`/`from_address_hex`). `decompile-graph` names its fields in camel case, so
there it is `NAMEHex`. A field that is already a `0x` string (`addr` in `index.jsonl`,
`site` in `java_calls`, the addresses of `kuna fid` and `kuna bsim`) has no second form.
The strings also keep an address above 2^53 exact in JavaScript and `jq`, which round the
number.

The two `addresses` arrays, of a `line_mappings` row and of a variable, are the
exception: they hold numbers only. They list an address for nearly every instruction, and
a second array for each would make the `decompile-all --json` document of `bash` 36%
larger. Convert one before passing it on (`hex(a)` in Python, `printf '0x%x\n' "$a"` in a
shell).

## `kuna decompile` — one function

```bash
kuna decompile ./a.out main
kuna decompile ./stripped.bin 0x401040 --addr
kuna decompile ./a.out main --option compareform canonical
kuna decompile ./sparc.elf main --option returnpair single
kuna decompile ./a.out main --language rust
kuna decompile ./protected.exe main --deobfuscate off
kuna decompile ./obfuscated.elf check --mba
```

Drives `decomp_dbg` as a subprocess and captures `print C` via `openfile write`, so
interactive prompts never pollute the output. `--option NAME VALUE` (repeatable) and
`--kassert "<args>"` flip phase-model sub-phase assertions per run; `--mode
auto|reliable|aggressive|fast` applies an option preset (`docs/modes.md`).
`--deobfuscate LIST` selects the deobfuscation techniques and is accepted by
every subcommand that takes `--option`, of which it abbreviates one, `--option
deobfuscate LIST`. `auto` (the default) lets each technique act on the
functions where it detects its obfuscation, `off` decompiles the protected code
as it is, and technique names separated by commas run those alone, on the
requested function, without waiting for their detection. `devirtualize`
recovers a function protected by a VM-based
obfuscator (VMProtect, Themida, Tigress Virtualize) with the Pushan algorithm
(NDSS 2027); the header of a function it recovered starts with `warn:
devirtualize:`. `mba` rewrites mixed boolean-arithmetic as the shorter
expression it is proven equal to, `(x ^ y) + (x & y) * 2` as `x + y`, with the
two passes of GreySynth (CCS 2026). `mba` also cancels a stack address or a key
that a protector adds into its arithmetic and takes away again. An unknown
technique is an error that lists the known ones.

`mba` is opt-in: it runs only when asked for, so the default output has none of it.

| Flags | Virtual machines | Mixed boolean-arithmetic |
|---|---|---|
| none, or `--deobfuscate auto` | where detected | never |
| `--mba` | where detected | simplified |
| `--deobfuscate devirtualize` (or `devirtualize,mba`) | on the requested function | simplified |
| `--deobfuscate devirtualize --option mba off` | on the requested function | never |
| `--deobfuscate mba` | never | simplified |

`--mba` abbreviates `--option mba on` and is accepted wherever `--deobfuscate` is;
`--option mba off` wins over it and over the list.

A devirtualization runs under its own work budget, which `--max-fn-seconds` does not
count: over 48 protected test functions the decompile took 12 s at the median
and five minutes at most, with up to 3.7 GiB resident. `--max-fn-memory` does
stop it, and in a `--jobs` run so does the pool's stall watchdog (four times
`--max-fn-seconds`), which leaves that function an `error` record to decompile
on its own. `--deobfuscate off` skips it.
For an AArch64 target (any compiler spec with `<prefersplit>`), a single-function
decompile also bootstraps its direct callees' recovered parameter types — at most
32, no recursion, types only — so a split-register argument takes the callee's
type; `--option protoorder off` disables it. Batch, `--jobs`, and
`decompile-project` keep their own documented schedules.
`--max-fn-memory MiB` stops the decompile once `decomp_dbg` holds more than MiB
resident and the function has added 64 MiB (see *Per-function memory limit*
under `decompile-all`, including its cgroup default) and reports `per-function
memory limit exceeded` instead of being killed. The limit covers the flow
follow too, which recovers the function's jump tables before the decompile
starts. `--max-fn-seconds N` is the
wall-clock half (default 120, the same as `--json`; `0` disables): `decomp_dbg`
arms it as the drive's cooperative deadline (see *Per-function watchdog* under
`decompile-all`), and separately for the flow follow of its `load function`
step, and a function still running at N seconds in either fails with
`per-function decompile budget exceeded (N s) in <pass>`, a note naming the
flag, and exit 1 instead of spinning on.

`--json` emits the `decompile-all` document for the one selected function (see
*The JSON documents* under `decompile-all`), and takes the same record
selection: `--no-vars`, `--omit aliases,ranges,line_mappings,variables,types` and `--tokens`
behave as they do there. Without `--json` each is refused, since the C text carries none of
those collections.

`--asm` puts the instructions beside the C, for reading the two together:

```text
$ printf '\205\377\164\003\211\360\303\061\300\303' > choice.bin
$ kuna decompile choice.bin 0x1000 --asm --raw-image --target x86:LE:64:default:gcc --base 0x1000
unsigned int sub_1000(int a0,unsigned int a1)
{
  // 1000   TEST EDI,EDI
  // 1002   JZ 0x1007
  if (a0)
    // 1004   MOV EAX,ESI
    // 1006   RET
    // 1007 - XOR EAX,EAX
    return a1;
  // 1009   RET
  return 0;
}
// 6 instructions, 1 without a line of C of their own
```

Every instruction that the function's flow decoded stands once, as `kuna disassemble` spells
it, above the first line of C that it is behind. A later line that it is also behind ends in
`// also` and its address. A `-` marks an instruction that is behind no line of C: it stands
after the instruction before it in the listing, so nothing is left out. That is common for a
saved register, a jump between blocks and padding, but it is also where a missing statement shows. The last
line counts them. The C does not change: without the comment rows and the `// also` ends it is the
text of the run without `--asm`. `decompile-all --asm` does the same for each function. The JSON
output has both parts already (`line_mappings` and `kuna disassemble --json`), so `--asm` with
`--json` is refused, and so is `--jobs`.

An option **name** is checked before anything is loaded, on every surface that takes
`--option`, and an unrecognized one exits 2 rather than running as if it had not been
given. Names are case- and separator-sensitive, so the message names the nearest
catalogued spelling when there is one:

```bash
kuna decompile ./a.out main --option LOWEREDSWITCH off
#   error: option LOWEREDSWITCH: Unknown option (did you mean "loweredswitch"?);
#          `kuna catalog` lists every settable name
```

The **value** is the engine's to judge — each option owns its own grammar — so it is
answered at the point of application rather than in the parser, and a refused one
exits 1 on every surface with the reason the engine gave:

```bash
kuna decompile ./a.out main --option realtypes zzz
#   error: option realtypes: Must specify toggle value, on/off
```

`kuna catalog` lists each option's accepted values.

**A generated name is a selector.** kuna calls a function no symbol covers
`sub_<addr>`, and it prints such a name for entries the whole-binary inventory
does not hold — a recovered tail call renders `sub_1170(a0)`, and `kuna strings`
names a literal's owner from the reference walk's own flow attribution. Those
names now select:

```bash
# `kuna strings` reported sub_100a3be as the owner of "No error information";
# before, only the address form reached it
kuna decompile ./graphy sub_100a3be
#   char * sub_100a3be(unsigned int a0) { ... }
```

The name is read as the address it spells only when some naming style would
*mint* it there, and only when that address holds mapped bytes — so it lands on
exactly what `--addr` on the same address lands on, and a real symbol spelled
that way still wins. All three styles count, not just the run's own, because
`--option namestyle` decides how a generated name is *printed* and `kuna
functions` reports the default spelling whatever the run asks for:

```bash
kuna functions ./a.out --json          # ... "name": "sub_15dc" ...
kuna decompile ./a.out sub_15dc --option namestyle ghidra
#   unsigned long sub_15dc(void) { ... }   # same function as func_0x000015dc
```

Anything else keeps the by-name miss:

```bash
kuna decompile ./graphy sub_deadbeef
#   error: no function "sub_deadbeef" in ./graphy; for a stripped binary pass
#          an address with --addr
```

**The C spelling works on Mach-O.** Mach-O decorates a C identifier with a
leading underscore, so `int main(void)` is stored as `_main` and the name a
caller reads in the source is not one the image carries. kuna tries the name as
given first and, only on a miss, retries it decorated — so an image that really
does carry both spellings still answers the one that was asked for, and no other
container gains an underscore it never had.

```bash
kuna decompile ./mre main            # the image spells it _main
#   unsigned int main(void) { ... }
```

**A miss says what the image does carry.** The by-address advice is for a
stripped image, and it is given only when the image really is one — every entry
named by an engine placeholder. Otherwise the miss names the near spelling, or
says how many names the image has:

```bash
kuna decompile ./mre decode
#   error: no function "decode" in ./mre; did you mean "_decode" (0x100000378)?
kuna decompile ./mre zork
#   error: no function "zork" in ./mre; this image names 6 functions, none
#          spelled that way
```

`kuna functions` lists them. A near spelling is the same identifier under a
different ABI decoration, never a merely similar name. A name that labels a
global instead (a data symbol, a PE or Mach-O data export) is answered as data,
not lifted as code:

```bash
kuna decompile ./mre audit_global
#   error: no function "audit_global" in ./mre; it names data at 0x100004000
#          in __data, not code -- `kuna read` shows its bytes
```

**An import name selects the code half.** A dynamically linked image spells an
import's name twice — on the forwarding veneer a direct `call` targets, and on
the IAT/GOT slot that veneer reads — so `strcmp` matches two entries. The
executable one wins: the veneer is the only candidate that has a body, so the
selector is answered there rather than refused.

```bash
kuna decompile ./mach-o-crackme strcmp
#   int strcmp(char *a0,char *a1) { ... }      # the __TEXT,__stubs veneer
```

Both entries stay in `kuna functions` — a slot with no veneer (`__DATA,__got`,
`__DATA,__nl_symbol_ptr`, an IAT entry a `call [slot]` reaches directly) is the
only place its name appears at all — and every surface that takes a name
(`decompile`, `decompile-all --functions`, `disassemble`, `read`, `xrefs`)
resolves it to the same veneer. The narrowing needs **exactly one** executable
candidate, so two same-named definitions in different code sections of a
relocatable object still report the ambiguity with every candidate listed.

When an import has no body-bearing veneer, `decompile` and explicitly filtered
whole-binary decompilation refuse its IAT slot with exit code 1. The diagnostic
names the import and slot and explains that the bytes are a loader-written
pointer, so neither an executable section flag nor direct `--addr` turns
adjacent IAT words into instructions. Among several `--addr`/`--functions`
selectors of one filtered run, a selector naming such a slot is reported as
`warning: <diagnostic>; skipped` and the others still decompile; the run fails
only when the skips leave nothing to decompile. Inventory, graph, disassembly/read, and
xref consumers still resolve the slot because they do not lift a body. An
explicit `--define-function` or `--assert function` declaration overrides the
loader classification when the image's import directory is known to be false.

**The instruction budget.** Flow following decodes at most `maxinstruction`
instructions per function — 100000 by default, which no ordinary function comes
near and an obfuscated one blows through. Past the budget the decompiling
surfaces **truncate** the flow and emit the body they did decode, under a
warning header that says so:

```bash
# a 1.8M-instruction MBA-obfuscated checker: a truncated body, not a failure
kuna decompile-all ./crackme.exe --functions sub_140001000 --json
#   "code": "unsigned int sub_140001000(...)  // warn: Exceeded the 100000
#            instruction budget: some flow is truncated ..."

# ask for more of it (the cost is roughly linear, in time and in memory)
kuna decompile-all ./crackme.exe --functions sub_140001000 --option maxinstruction 400000 --json

# or make the overrun fatal again, which is upstream's policy and the engine default
kuna decompile ./crackme.exe main --option errortoomanyinstructions on
#   error: Flow exceeded maximum allowable instructions
```

Both options are upstream `OptionDatabase` names rather than phase-model ones, so
they are reachable through `--option` on every surface but do not appear in `kuna
catalog`. `--max-fn-seconds` (see `decompile-all` below) is the wall-clock half of
the same budget, and `--max-fn-memory` the memory half.

The jump-table ceiling is the other budget a giant function hits: a switch whose
range check admits more than `jumptablemax` cases (1024 by default) is not
recovered, and its dispatch prints as a computed call (`// jump-as-call`).
`jumptablemax` is catalogued (`kuna catalog`), and the same value bounds how far
`kuna functions`/`xrefs`/`strings`/`crypto`/`blobs` follow a switch table:

```bash
kuna decompile ./state_machine.exe 0x14000c0b0 --addr \
    --option maxinstruction 4000000 --option jumptablemax 100000
```

`kuna functions --summary --json` (and `functions --reachable-from --json`) report
which functions would hit either budget before anything is decompiled; see `limits`
below.

**An offset from the image base selects with `--rva`.** An address the headers give
relative to the image, such as a PE `.pdata` or export RVA, is not the VMA kuna
lists functions at. `--rva OFFSET` takes the place of the function argument and
selects the image base plus `OFFSET` (hexadecimal, with or without `0x`). The base
is a PE's optional-header `ImageBase`, else the lowest address a segment of the
file maps: an ELF's first `PT_LOAD`, a Mach-O's `__TEXT`. An address given without
`--rva` that is not mapped, but is mapped once the base is added, is refused with
the address it meant, here and by `decompile-all`, `decompile-project` and
`decompile-graph`:

```bash
kuna decompile ./app.exe 0x1010
#   error: address 0x1010 is not mapped in this input; as an offset from the
#          image base 0x140000000 it is 0x140001010, which is mapped
kuna decompile ./app.exe --rva 0x1010       # the same as 0x140001010
```

`decompile-all`, `decompile-project` and `decompile-graph` take `--rva OFFSET|@FILE`
beside `--addr` (see *`--functions` / `--addr`* below). A relocatable object has no
image base, so `--rva` refuses it. It refuses `--raw-image` too, whose base is the
`--base` you gave.

**An address inside another function is decompiled as asked, and said to be
one.** `--addr` declares that a function starts where it points — that is how an
entry discovery missed is reached at all — so it is never refused or moved. But
an address inside a function discovery *did* find decompiles to a plausible
`sub_<addr>` that is only a fragment of its neighbour, so stderr names the
function whose inventory extent (the `size` `kuna functions --json` reports)
holds it, and the offset:

```bash
kuna decompile ./kuna_repro.exe 0x140001040 --addr
#   int sub_140001040(int a0) { return a0 * 0xb + -4; }
#   note: 0x140001040 is interior to sub_140001030 (0x140001030+0x10), not an entry
#         kuna discovered; decompiled from 0x140001040 as asked (--define-function
#         0x140001040 declares a function there)
```

Select the containing function by its name or entry address to decompile it
whole; if a function really starts there, `--define-function <addr>` makes it an
entry and the note goes away. The exit status is unchanged. It is the address
the selection resolves to that is checked, so the fragment's own name (`kuna
decompile ./kuna_repro.exe sub_140001040`), a Thumb address carrying its mode bit
and an object's `.text+0xOFF` answer the same way, and so do `decompile-all` and
`decompile-project` for each target selected by `--addr` or `--functions` — one
note per record. With `--json` the record of such a
target carries it as `interior_to`: `{name,address,address_hex,offset}`. No other
record has the key, so every other document is byte-for-byte what it was.
The extent is the one in the load that decompiles. That load can list fewer
entries than `kuna functions`: the text `decompile` leaves out discovery on
non-x86-64 images, and an `--addr` selection turns `fast_funcdisc` off. So the
function whose extent holds the address is named only while one of these holds:

- its own flow may reach the address. The flow runs from the entry through jumps
  and fall-throughs, with calls returning. A word an instruction loads from code
  within 4 KiB after itself (an ARM literal pool) counts as reached. A computed
  jump the flow cannot follow, bytes that do not decode and a flow of more than
  8,192 instructions keep the note;
- the image states a body for it that holds the address: a sized function
  symbol, or the `.eh_frame` FDE or `.pdata` record that starts at its entry;
- the image states no body for it but carries landing-pad tables
  (`.gcc_except_table`, `.ARM.extab`, Mach-O `__gcc_except_tab`), so a landing
  pad may sit anywhere in its extent;
- on i386, it installs an exception frame (a store to `fs:[0]`, in its own code
  or in a helper it calls in its first 64 bytes), so a handler may sit anywhere
  in its extent.

Otherwise every instruction the function reaches ends at or before the address
(the next function, or padding after the last instruction), and no note is
printed. Code the function reaches by jumping to an address where this load
lists no entry still counts as the function's, as this load decompiles it.
These draw no note although they belong to the function: a block it only calls
into, when the image states no body for it; an i386 `__except` block whose frame
a helper called after the first 64 bytes installs; and a pool word an
instruction loads through a register (`adr`, then `ldr`). An x64 filter or catch
funclet is a function of its own (the linker map names it, and its parent's
`.pdata` record does not hold it), so an address in one is not named as its
parent's. An address that no listed extent covers draws no note.

On a DOS program, where a function's extent ends with its flow (see `size` under
`kuna functions`), an address after that end and short of the next function is
in no function: it has no `interior_to`, and stderr says whose flow ended before
it (`note: 0x3a880 is past the end of sub_3a856 at 0x3a872, after the last
instruction its flow reaches, and in no function kuna discovered; ...`).

**`--define-function <start[-end][=name] | @file>`** (repeatable) tells kuna where a
function starts and ends. Every boundary kuna knows is otherwise *derived* —
discovery finds the entries, and the extent is the address-contiguous clip to the
next one over an unbounded flow follow — which is the wrong answer on exactly the
images where reverse engineering is hard. A missed entry merges two functions into
one; a phantom one invents a function that is not there.

```bash
# an entry discovery missed: name it and decompile it
kuna decompile ./packed.bin 0x4014a0 --addr --define-function 0x4014a0=stage2

# two functions merged into one: say where the first really ends
kuna decompile ./packed.bin --addr 0x4013c9 --define-function 0x4013c9-0x401420=stage1

# keep the boundaries you worked out, and pass them to every later command
cat > bounds.txt <<'EOF'
# recovered by hand from the unpacked image
0x4013c9-0x401420 = stage1
0x401420-0x401500 = stage2
EOF
kuna functions ./packed.bin --json --define-function @bounds.txt
```

`start` declares the entry: it gets a function symbol (so call sites name it), it
enumerates in `kuna functions`, and it resolves by name. `end` is **exclusive** and
declares the extent: flow following stops there, so the body no longer swallows its
neighbours, and the extent reported by `kuna functions --json` is the declared one
rather than the clip. `=name` is optional and names the entry (an entry the image
already named keeps its name unless you supply one); `end` is optional too — a bare
`--define-function 0x4014a0` asserts an entry and leaves the extent natural.
Addresses are hexadecimal with or without `0x`. `start+size` gives the extent as a
byte count instead of an end: `0x4013c9+0x57` is `0x4013c9-0x401420`, and the size
is decimal unless it carries `0x`, as in `--assert readonly`. An empty range,
`start-start`, declares the one byte at `start`, the same as `start+1`. kuna has
no empty extent, and a table exported from a loader may list a one-byte function
that way.

A name that one of kuna's built-in libc signature tables knows also carries that
signature to the entry, so declaring the callee gives its call sites a prototype
and not just a spelling — `--define-function 0x8048968=ptrace` on a stripped,
statically linked image turns `ptrace()` into
`ptrace(v18[-0xc],v18[-0xb],(void *)v18[-10],(void *)v18[-9])`. The load-time
prototype passes cannot reach this case: they match a name the *image* carries,
and a stripped image carries none. An explicit `--assert prototype` on the same
function still wins.

A name that a call-fixup targets installs that fixup the same way:
`--define-function 0x6519c0=__ftol2_sse` makes each `fld …; call 0x6519c0` a plain
`(int)(…)` conversion of its x87 operand. On a PE32 i386 image kuna already
recognizes the MSVC `__ftol` family by its bytes, so this is only needed for a
helper build it does not know.

A declared `end` that cuts real control flow is reported rather than silently
truncating the body: the function carries a `// warn: Function flows out of bounds`
comment on its prototype and one at each cut edge, naming the address the edge left
for. That holds for a conditional branch over the end as much as for fall-through
past it — including a branch to the exclusive end itself, which is what a
tail-clipped `if (err) goto fail;` looks like. A correct boundary ends in a return
or a recognized tail transfer and produces no warning. With `tailcalljump on`
or `direct`, a terminal conditional branch to a separately known function entry
outside the declared extent is a tail call on its taken path. Unknown targets
and mid-function addresses still clip and warn, so that comment is the signal
to review the range.

A declaration also survives the whole-binary filter. Unfiltered `decompile-all`,
`decompile-project` and the browser inventory decompile only entries inside a
section flagged executable, which is a guess a packer defeats simply by not
setting the bit — a NEOLite-packed PE flags all six of its sections
`INITIALIZED_DATA|READ|WRITE`, `.text` included. There `kuna functions` listed the
declared entry and `kuna decompile` emitted its body while `kuna decompile-all`
with the same flag answered `count: 0`. A declared entry is now kept whatever the
section flags say; nothing undeclared is lifted with it. And a run that finds
nothing in an image which declares where execution starts is reported as the
failure it is, rather than as an empty success:

```console
$ kuna decompile-all ./packed.exe --json
error: no functions discovered in ./packed.exe: its entry point 0x4f7001 lies in
section .NEOpack, which the image does not flag executable -- pass
`--define-function 0x4f7001` to decompile there anyway
```

The `@file` form is the durable one: one declaration per line, `#` comments and
blank lines skipped. kuna does not write boundaries back into the image, so the file
is the artifact — generate it, diff it, and pass it to every invocation. A file is
applied whole or not at all. If any line does not parse, the command exits 2 before
it loads anything, and the error names every such line (the first ten of them) and
the spellings a line may take:

```console
$ kuna functions ./app.exe --define-function @bounds.txt
error: --define-function @bounds.txt: 2 of 299257 declarations do not parse, so none was applied:
  bounds.txt:2: "0x140001040 0x140001052": "0x140001040 0x140001052" is two words; write
  0x140001040-0x140001052 if 0x140001052 is the exclusive end, or 0x140001040+0x140001052 if it is the size
  bounds.txt:4: "0x140001060-0x140001050": end 0x140001050 is below start 0x140001060
each line is START, START-END (END exclusive; START-START is the one byte at START) or
START+SIZE (SIZE decimal, or hex with 0x), then optionally =NAME; addresses are hex with or without 0x
```

A `--jobs` worker reads the declarations from a file in the pool's scratch
directory. A map of this size passed as arguments, as before, exceeded the system's
argument-list limit, so every worker failed to start (`Argument list too long`).

The flag is accepted by `decompile`, `decompile-all`, `functions`, `decompile-project`,
`decompile-graph`, `disassemble`, `read` and `raw-pcode`; a declaration is applied
after analysis has had its say, so it overrides discovery rather than competing with
it. The console spelling, for a hand-driven `decomp_dbg` session, is
`function bounds <start> [<end>] [as <name>]`.

A declaration outside the bytes the input maps is kept, and said to be. An
assertion can name what the image does not hold — a routine in a boot ROM or another
module that the code calls at a fixed address — and the declared name is what those
calls then render as. What it cannot supply is bytes. So each declaration is checked
against the image's mapped bytes (the extent, or just the entry when no `end` is
given), and one that is not wholly mapped gets one `warning:` on stderr from every
command above. A segment the image declares inaccessible, such as a Mach-O
`__PAGEZERO`, counts as unmapped here even though `read` lists it as zero fill. The `--json` documents of `functions`, `decompile`, `decompile-all`,
`disassemble`, `read` and `raw-pcode` also carry the sentence in a top-level
`notes` array (`decompile-project` and `decompile-graph` say it on stderr only), and
the entry's record in `functions` and `decompile-all` carries a `declared` object:

```console
$ kuna functions ./ls --json --define-function 0x999999999-0x9999999a1=asserted_unmapped
warning: declared function asserted_unmapped at 0x999999999-0x9999999a1: its entry
0x999999999 is not mapped in this input; the function is kept as asserted (calls to it
use its name), but there are no bytes there to decompile or disassemble
#   "notes": ["declared function asserted_unmapped at 0x999999999-0x9999999a1: ..."],
#   {"name": "asserted_unmapped", "address_hex": "0x999999999", ..., "size": 8,
#    "declared": {"bytes": "unmapped"}}
```

`declared.bytes` is `mapped` when the whole extent is in the image, `partial` when
the entry is but the extent runs past the mapped bytes (the warning names the first
unmapped byte), and `unmapped` when the entry itself is not mapped. Every declared
entry carries it, so a row without `declared` is one kuna found rather than one it
was told about. Exit statuses and the C are unchanged: `functions` still lists the
entry and exits 0, and a command that needs the bytes of an `unmapped` entry
(`decompile`, `disassemble`) still refuses it, now after the warning that says why.
A section flagged non-executable is not a reason to warn; a declaration there is
honored as described above.

**`--boundaries <start-end[=name] | start+size[=name] | @file | @->`** (repeatable)
hands kuna a function map it should trust: each range is one whole function, exactly.
`--define-function` is layered on discovery, so a start discovery finds inside a
declared extent stays a function of its own. A pipeline that already has the
boundaries from a loader table or a symbol file wants the opposite, and on a large
image those extra starts are both duplicate work and bodies cut in the middle.
`functions`, `decompile-all`, `decompile-project` and `decompile-graph` take it:

```console
$ printf '0x140001000-0x140001030\n0x140001040+18\n' > map.txt
$ kuna functions decompiler/crates/kuna-analysis/tests/fixtures/pe_addrtaken_x86_64.exe --boundaries @map.txt
0x140001000	sub_140001000
0x140001030	sub_140001030
0x140001040	sub_140001040
0x140001052	sub_140001052
0x1400010b0	sub_1400010b0
```

`sub_140001010`, which discovery finds at a call target inside the first range, is
gone: inside a listed range the listed start is the only entry. A start discovery
finds there is dropped before it is committed, so it never becomes a function, and
any other inventory entry there, such as a symbol-table name, is left out of the
inventory while its name still labels calls to it. Each range is then declared as
`--define-function` declares it, so its extent is exact and its `=name`, if any,
names it. Discovery still runs outside the ranges, so a function the map misses is
still found: `sub_140001030`, `sub_140001052` and `sub_1400010b0` above.

A line is a `--define-function` line that states its end: `start-end` (`end`
exclusive, `start-start` the one byte at `start`) or `start+size`, then optionally
`=name`. A bare `start` is refused, because a range without an end is not a
boundary. So is the two-column `start end` / `start size` table form, because its
second column can be read both ways; the error names both spellings. The file is
read like an `--addr` file (`#` comments, blank lines skipped, `@-` for standard
input) and is applied whole or not at all, as a `--define-function` file is. The map
must also be one: two ranges that share a byte, or a `--define-function` start
strictly inside a range, refuse it (exit 2) with every conflict named. Repeated
identical lines collapse.

`--strict-boundaries` makes the map the whole inventory. Discovery adds no entry
outside the ranges either, and each entry it would have kept there (a discovered
start, a PLT stub, an export) is dropped and reported, so a pipeline can measure
what its map misses:

```console
$ kuna functions ./pe_addrtaken_x86_64.exe --boundaries @map.txt --strict-boundaries
warning: --strict-boundaries dropped 3 function starts outside every --boundaries range:
0x140001030, 0x140001052, 0x1400010b0; a --json report lists each in `warnings`
0x140001000	sub_140001000
0x140001040	sub_140001040
```

The `--json` documents of `functions`, `functions --summary` and `decompile-all`
carry a `boundaries` object whenever `--boundaries` is given: `ranges` (the ranges
listed), `dropped_inside` (the distinct starts left out inside them), `unlisted` (the
entries outside every range, kept unless strict) and `strict`. A strict run adds a
top-level `warnings` array with one entry per dropped start, such as
`"0x140001030: a start discovery found outside every --boundaries range; dropped by
--strict-boundaries"`, or `"0x30e10 unlink: an entry outside ..."` for a named one.
Import slots and undefined externals name nothing in the image, are never
decompiled, and are not counted. An entry declared with `--define-function` outside
the ranges is listed by the caller, so it stays under `--strict-boundaries` too.
Dropped entries are only left out of the inventory: a call to a named one still
prints its name.

kuna already reads a PE's `.pdata` and an ELF's `.eh_frame`: each `BeginAddress` or
FDE start is an entry, and a discovered start strictly inside a record that
describes one function is dropped (`pdatainterior`, `fdeinterior`). What neither
does is make the record's extent the function's: the inventory still reports the
clip to the next entry, and an image whose records do not pass that eligibility test
keeps its interior starts. Feeding the table to `--boundaries` makes it exact. On
x64, a leaf function needs no `.pdata` record, so a map built from `.pdata` alone
misses leaf functions. `--strict-boundaries` lists them rather than decompiling
them. On a 10.8 MB MSVC image with 98,078 records, `kuna functions` finds 114,553
entries, and strict mode reports the other 16,475.

**`--assert <directive> | @file`** (repeatable) is the other half: where
`--define-function` tells kuna where a function *is*, `--assert` tells it what
anything *is*. Everything kuna knows it derived, and until this flag the only
levers the `kuna` binary offered were `--option` and `--kassert` — the console has
carried `rename`, `retype`, `map param`, `map return`, `map address`,
`comment instruction` and `parse line extern` all along, unreachable.

```bash
kuna decompile ./a.out authenticate --json \
  --assert 'prototype authenticate int authenticate(char *user,char *pass)' \
  --assert 'type v2 char[16]' \
  --assert 'name v2 credbuf'
```

```text
- unsigned long authenticate(char *a0,char *a1)     - char v2 [8];
+ int authenticate(char *user,char *pass)           + char credbuf [16];
```

One directive per `--assert`, keyed by intent rather than by phase:

| directive | what it states |
|---|---|
| `prototype <func> <C declaration>` | the signature of `<func>` — a name or an entry address (parameter names and calling convention included) |
| `keeps <func> <register>...` | `<func>` returns with these registers as they were at the call, for a callee whose code does not show it: one that calls through a pointer, or lies outside the image |
| `param [<func>::]<i> <storage> <C typedecl>` | the storage and type of one input |
| `return [<func>::]<storage> <C typedecl>` | the storage and type of the return value |
| `name [<func>::]<symbol> <newname>` | rename a local |
| `type [<func>::]<symbol> <C type>` | retype a local |
| `format [<func>::]<addr> hex\|dec\|oct\|bin\|char [<value>]` | the form the constant read by the instruction at `<addr>` is printed in |
| `isolate [<func>::]<symbol>` | this local is its own variable: it is not merged with another |
| `typedef <C declaration>` | intern a `struct`/`union`/`enum`/`typedef` so `type` can name it |
| `data <addr\|[space,addr]> <C typedeclaration>` | a named, typed global, optionally in a named processor space |
| `data-name <addr> <name>` | the name of the data at `<addr>`, and no type |
| `import <slot> <name>` | the pointer word at `<slot>` holds the address of the external function `<name>` |
| `entry-register <func\|*> <register> <value>` | what the register holds each time `<func>`, a name or an entry address, is entered; `*` is every function |
| `comment [<func>::]<addr> <text>` | a comment rendered into the C at that instruction, once however often the program decompiles the function |
| `flow [<func>::]<addr> branch\|call\|callreturn\|return` | the flow out of this instruction is not what kuna decided |
| `jumptable <site> <target> [<target> ...]` | every taken destination of a computed branch, in hexadecimal code addresses |
| `callee [<func>::]<callsite> <name\|address>` | the indirect call at this instruction goes to this function |
| `callproto [<func>::]<callsite> <C declaration>` | the arguments and return of the one call made by the instruction at `<callsite>` |
| `function <start>[-<end>\|+<size>][=<name>]` | the `--define-function` spelling, on this plane |
| `readonly <addr>+<size>` | the bytes in this range never change at run time |
| `volatile <addr>+<size>` | device memory: every access is a real access |
| `mmio-mask <addr> <bytes> <hex-mask> <name_Msk>` | name an exact mask of a volatile register read in C; the width is decimal (1, 2, 4, or 8 bytes) |
| `bytes <addr> <hex\|@FILE>` | the bytes mapped here are these, whatever the file holds |

Storage is a register name (`RDI`), the console's `%RDI`, or its address grammar
(`[stack,-0x18,8]`). A register name is matched as the language spells it, then in upper
and lower case (`rax` is x86's `RAX`). A name the target's language does not define
(`no_such_register`, or `RAX` on AArch64), or text after it other than a `:size` or
`+offset` suffix (`%x0:junk`), is **rejected** with the token, and `--assert-strict` exits
non-zero. A numeric register offset is read in C notation, so write it with `0x`
(`%0x4000`, `[register,0x4000,8]`); `%4000` is decimal. Addresses are hexadecimal with or without `0x`. A size is
decimal unless it carries a `0x`, and `<addr> <size>` is accepted wherever
`<addr>+<size>` is. A C type may be anything the console's `parse line` accepts,
including a `typedef` you asserted earlier in the same run.

A `data` declaration replaces inferred strings that overlap its byte range,
including one that runs past either end. Interior named data and previous
explicit declarations retain their mappings.

A `data-name` states a name alone. A global that starts at the address keeps its type,
its extent and its locks under the new name; where no symbol is, the name is printed in
place of `dat_<addr>` and the accesses there stay as they are. It is rejected, with why,
for an address the image has no byte at, a function's code, an import's slot, or the
inside of a larger object, and for a name that is not a C identifier, names a type or an
enumeration's constant, is a macro of the exported C's header (`NULL`), or is something else's. A later `data-name` for the address, or a
`data`, `import` or `function` at or over it, replaces the name, and the outcome's detail
says so; a global that starts inside a `data` object keeps its name. A later `data`,
`import` or `function` that gives something else the name is rejected, and so is a C
declaration that gives it to a type or an enumeration's constant.

A `keeps` directive is for a routine with a convention of its own: its callers go on with
a value in a register that the calling convention lets any function change. kuna sees this
where it can read the whole routine. Where it cannot, the caller prints a local that is
read and never assigned, and the directive gives it the value from before the call:

```text
$ kuna decompile fw.bin caller --assert 'keeps helper rdx'
```

It says nothing about the arguments of the routine or its result; state those with
`prototype`, which has no way to say what a call leaves alone. The comment that opens the C
lists the directive. It is rejected for a function or register that does not exist, the stack
pointer, a volatile register and one of more than 8 bytes.

For a call through a pointer, `keeps @0x1003 rdx` says that every destination
of the indirect call at `0x1003` preserves `rdx`. The destination stays indirect.
The instruction must decode to one indirect call, not a jump or a direct call.
This does not apply to other calls through the same pointer. Combine it with
`callproto 0x1003 void hook(void)` to state the argument and result contract too.

An `entry-register` value is decimal, or hexadecimal with `0x`, and is for the decompile of
that function alone: its callers, its callees and every other function are decompiled as
without it. It replaces a value the processor specification or the loader gives the same
storage (x86's `DF = 0`). A register the function shares with the rest of the program as a
variable is not assigned the value in the C, since it holds it already. A value stated for
the register that holds the return address is what the code reads there, and a jump to it is
still the function's return. On a target whose specification does not name that register
(ARM, AArch64, MIPS64), this is so for the return instruction; an indirect jump through a
copy of the register is a jump to the stated address. The directive is rejected, with why,
for a function or register that does not exist, a register of more than 8 bytes, a value
that does not fit, the stack pointer, a volatile register, a second value for the same
storage, and a register that can pass an argument unless the function's parameters are
declared (`prototype`), since the function would lose a parameter its callers pass. In a run
of several functions the named one is decompiled a second time, without the value, for what
the others learn of it. If the signature recovered under the value then takes or returns
something else, the directive has a warning; declare the prototype.

With `*` for `<func>` the value holds at the entry of every function, which suits a register
that the whole program keeps at one value: a small-data base, or a mode register that only
one routine changes and puts back. Only the value at the entry is stated: what the function
writes to the register, or a call may leave in it, is as without the directive. A call
leaves the register alone if kuna can read all the code it runs and none of it writes the
register; an indirect call or an import may change it.

```text
$ kuna decompile-all fw.bin ... --assert 'entry-register * mode 0' --assert 'entry-register 0x1200 mode 4'
/* Stated by --assert, not found in the program:
   at the entry of every function: mode = 0
   over the above, mode = 4 at the entry of 0x1200
*/
```

A value stated for one function is the one used there, whichever directive comes first, and
what others learn of that function then holds without either. The comment stands before the
first function, and in `<name>.h` of a project; JSON has the directives in `assertions[]`.
A register that can pass an argument is rejected for `*`.

The bare address retains the default mapping. To select another processor space,
use `[space,addr]` as one token with the exact, case-sensitive space name. The
hexadecimal address is in that space's addressable units: `[mem,0x181]` on AVR
means byte `0x181` in `mem`, while `[code,0x181]` means word `0x181` (byte `0x302`)
in `code`. An unknown space or out-of-range address is reported as a rejected
assertion, and an unknown space's message lists the target's processor spaces;
`--assert-strict` exits nonzero.

**`name`/`type` reach the register locals, not just the stack ones.** A local
kuna prints with a storage comment — `unsigned long v6; // rax` — has no symbol
behind it; naming one used to answer `No symbol named: v6` no matter how it was
spelled. It now resolves. A `name` alone changes nothing but the name: the second pass
finds the variable by its instances and names all of it, so a merged register
local is never split, re-merged with a neighbour or retyped by being renamed.
A `type` that keeps the variable's width and kind (an integer to an integer, a
float to a float, a pointer to a pointer) types the whole variable the same
way: only its declaration, the casts at its uses and, for an enumeration,
`bool` or a character type, the constants it is assigned or compared with
change. A pointer to a structure, union, array or function also reaches type
inference, on every part of the variable, so its fields print; the variable
keeps its name and number, but its type can reach its copies and the signature
and reshape their expressions. A `type` that changes the
width maps a locked symbol over the variable's storage at its use point, and
can split or merge the variable. A new name that is a C keyword or a type's
name (`name v6 int`, `name v6 uint4`) is `rejected`. A `name` or `type` whose
local the output does not then declare under that name, or with that type, is
reported refused (`fatal`), with the reason, never `applied`: the function is
decompiled again without it, and the C is what the other directives give. So is a
`type` that gives a stack local another width and would change another local with
it, or move an index from one to another; the reason says which. A local the printer had to suffix, because the name already belongs
to another identifier (`name v7 score` prints `score_1` when the program has a
function `score`), is `applied`, with a detail saying what it was printed as,
and later directives reach it by that name (`name score_1 total`). A `type`
can change the width of a local kept on the stack. A wider scalar covers the
locals after it, whose uses become uses of its bytes; a narrower one leaves the
other bytes to the locals the code uses there:

```bash
kuna decompile ./app sum --assert 'type v5 unsigned char'
#   unsigned char v5;  // stack - 0x14        (was: unsigned long v5;)
#   unsigned char v7;  // stack - 0x13
#   unsigned short v8; // stack - 0x12
```

It is `rejected`, with the reason, before it applies where the C could not show
it: a local in a register; a narrower scalar for a local whose address is
taken, or that indexes a stack buffer; a wider one that would cover a parameter, a saved register, the return
address, part of a local or a local another directive names. A structure, union
or array may grow or narrow a stack local whether or not its address is taken,
within the stack. The locals a narrower type leaves are named by the next
decompile, so the same command cannot also `name` one of them. Two independently retyped whole-frame locals may not cover the same stack bytes: that would emit separate C objects and lose their alias. Declare one aggregate or union covering the shared storage instead. A whole scalar local keeps its explicitly stated type even when a merged storage instance retains a weaker recovered type. If coalescing drops the direct Symbol binding, a matching type-locked member must still confirm the carried declaration type.

```bash
kuna decompile ./graphy sub_1005350 --json --assert 'type v6 unsigned long *'
#   unsigned long *v6;  // rax        (was: unsigned long v6;)
```

A bare `type <local> <T>` states no name, so the retyped local keeps its `vN`
while the retype leaves the variable whole; `type v6 unsigned long *vmtop` pins
a name outright.
Register assertions identify a definition at its native address and width.
Saved copies, joins and later reuse of that register remain distinct. JOIN
values, temporaries and ambiguous definition addresses use a validated
dataflow anchor. A missing or ambiguous anchor rejects the directive rather
than applying it to another value.

**A key names a local by where it is kept and where it is first written, not by
its printed name.** A printed name follows the output: `v2` in one run can be
another local in the next. In place of the name, `name` and `type` take a key:
`%<register>@<definition>` for a local in exactly that register, or
`stack<+|->0x<offset>@<definition>` for one whose first byte is at that offset
from the stack pointer's value at the function's entry. A parameter has a key
too: `%edi@none` is the one that arrives in `edi`. The definition is
`0x<address>`, the lowest address of an instruction that writes the local in
that register, or in its stack bytes, or `none` when no instruction of the
function does; a phi node and a call's possible write are not instructions that
write it, and neither is a write to a copy of the local that kuna keeps in
other storage. A register is spelled as the language spells it, or in another
case when only one register answers to that spelling, so the lower-case name the
C prints is one (`%ebx` is x86's `EBX`, `%xmm0_qa` its `XMM0_Qa`).
The key is looked up in the decompile the directives are applied to, and binds
only when exactly one local matches: none, or several, is `rejected`, never the
nearest match. A key does not name a wider or narrower register (`%rbx` is not
the local in `ebx`), a part of a stack object, or a value printed inside an
expression. Use the instruction address in the listing, even on a processor
that addresses code in words. For example, `%R24@0x100` names a write at
AVR word `0x100`, not at word `0x200`. Stack offsets always count bytes.
A key after a directive that can split or merge variables (a
`type` that changes a local's width or kind, or an `isolate` of a printed
local) is `rejected`: which variable it names is known only in the next
decompile.

```bash
kuna decompile ./localnamebatch_x86_64 two_locals \
  --assert 'name two_locals::%ebx@0x401007 iteration' \
  --assert 'type two_locals::%r12d@0x401009 unsigned int accumulator'
#   unsigned int accumulator; // r12d
#   int iteration; // ebx
```

**`format` and `isolate` change how one constant or one local is shown.**
`format <addr> oct` prints the constant the instruction at `<addr>` reads in
octal; the forms are `hex`, `dec`, `oct`, `bin` and `char`. The address is the
one `kuna disassemble` shows for the instruction, and `--json` lists the
addresses behind each line of C in `line_mappings`. When the instruction reads
several constants, a `<value>` (decimal, or hex with `0x`) picks one, and the
rejection of a request without it lists them. An address where the decompiled
function reads no integer constant is `rejected`, and so is a constant that
prints as an enum's name and a `char` request for a value wider than 32 bits,
which no character literal holds. A format that was taken and
whose constant the second pass does not find again is reported refused
(`fatal`).

```bash
kuna decompile ./mode.so is_rwx --assert 'format 0x1304 oct' --assert 'format 0x130c oct'
#   return (a0 & 0777) == 0755;       (was: return (a0 & 0x1ff) == 0x1ed;)
```

`isolate <symbol>` keeps a local out of the merges kuna chooses to make: a
copy with its source, and the result of an operation with its input, which
is what prints one variable for two values (`v1 = v1 * 3 + 1;`) or reuses a
parameter (`a0 *= 3;`). The isolated local keeps the values it is defined
with, and the other value gets a declaration of its own. Values that meet
where two paths join are one variable and stay one. The name is resolved as
`name` resolves it, so a register local, a stack local and a parameter can
all be isolated.

```bash
kuna decompile ./a.out triple --assert 'isolate a0'
#   v2 = a0 * 3;                      (was: a0 *= 3;)
```

With `option stackviews on`, the console command `print stack objects` lists
logical frame objects at declared address uses: calls, typed pointer assignments,
volatile writes, and declared pointer returns. Each record includes its
physical range, native use addresses and the reaching definitions of its bytes.
Repeated unchanged contents share a record; overwrites can create another at
the same address. `uncertain` records retain incoming bytes or opaque effects.
These records do not allocate separate storage or stop escaped pointers aliasing.
The record's `object_<address>_<slot>` identifier accepts ordinary `name` and
`type` directives. Equal layouts reused at one address can therefore receive
independent names and types:

```text
name obj_reuse::object_40104b_1 initial
name obj_reuse::object_401064_1 replacement
type obj_reuse::initial struct SemanticPair
```

`decompile --json` and `decompile-all --json` expose these selectors in a
per-function `stack_objects` array when objects were recovered. Each row has
`id`, `name`, `stack_offset`, `size`, `defined`, and `uses`; each use has its native
`address` and `address_hex`, input `slot`, and declared pointee `type`. `name` initially equals
`id`, then reflects an applied object name. Pass `id` to a function-scoped
`name`/`type` directive. Native addresses follow the CLI's address units; treat
selectors as opaque identifiers. `--no-vars` suppresses these records.

For Android ELF, `decompile --json`, `decompile-all --json` and project
`index.jsonl` rows carry `java_calls` and `binder_services` when the respective
analysis recovers evidence for that function (`java_calls` only with
`--option jnicalls on`, which is off by default). A Java call records its native
`owner` and `site`, dispatch and argument form, and a list of targets with
class, name, JVM descriptor and native `lookup` instruction. A known class
also supplies a JVM `key` such as `Ltest/Bridge;->count(I)I`. A null class
leaves the key null. `incomplete` means some paths have an unresolved target;
an ID read from a cache, or a call inside a helper, is always incomplete.
A Binder service records its interface `descriptor`, the `define_site`
instruction and the `create`, `destroy` and `transact` callbacks. Each
transaction carries its numeric `code`, a nullable method `name` and a
nullable callback comparison `site`. These native addresses are hexadecimal
strings. The service appears on its callbacks and on the function containing
the definition instruction.

For an existing mapped frame layout, a logical name can appear as a typed
`<name>_view` pointer into that physical object. Repeated uses of the same family
share one pointer; different families can name the same address independently.
The declared frame object keeps its layout. Name collisions add a numeric suffix.

The asserted type must be complete and occupy the same number of bytes. Named
objects appear as members of the shared backing, such as `frame.initial.left`
and `read_pair(&frame.replacement)`. Each native use must still match its byte
family after replay. Packed or ambiguous writes can retain raw storage views.

**Every `name`/`type` in one run reads the output you were shown.** Each
directive's identifier is looked up in the C kuna printed before any of them
applied, so directives on different locals work in any order, and `name v1 v2`
with `name v2 v1` swaps the two. A later directive may also use a name an
earlier one gave (`name v1 rc` then `type rc unsigned int`). When an identifier
is both a printed name and a name an earlier directive gave a different local
(`name v1 v2`, then `type v2 ...` or `name v2 x`), the directive is `rejected`
as an ambiguous name, naming both locals. The exception is a `name` whose new
name was also printed (`name v2 v1` after `name v1 v2`, or a rotation): it
renames the local printed under the identifier. Two register locals that share a
register at different widths (`char *s; // rax` and `uint4 v1; // eax`) can both
be named when their definition identities are distinct.

**A directive renumbers no other local.** Every local keeps the `vN` the output
you were shown printed, so after `name v9 idx` the old `v10` is still `v10` and
the next directive naming it still reaches it. The renamed local's number is
left unused. A local that loses its number to a rename (`name v3 v7` when `v7`
exists) and a local the directives created (a retype that splits a variable)
take a number past the last one printed, so a number never comes back on a
different variable; a variable a retype merged away leaves its number unused.

Parameter `name` and `type` directives update the signature and its body uses.
They retain the parameter's native storage, so a retype must occupy the same
number of bytes. Renames also survive reuse of the incoming stack area and
repeated console decompiles.

**Write the type in C.** The standard scalar keywords — `void`, `char`, `short`,
`int`, `long`, `float`, `double`, `signed`, `unsigned`, `_Bool`, `wchar_t` — are
accepted in any legal combination, in return position, in parameter position and
as a `type`/`param`/`return`/`data` operand, so a declaration kuna emitted can be
pasted straight back at it:

```bash
kuna decompile ./a.out sub_140004dcc --json \
  --assert 'prototype VirtualAlloc void *VirtualAlloc(void *p,unsigned int n,unsigned int a,unsigned int b)'
```

A struct with bitfields takes the layout gcc and clang give it on a
little-endian target other than Windows: `struct { char a; int b : 3; int c; }`
is 8 bytes with `c` at 4, and unnamed (`int : 3`) and zero-width (`int : 0`)
bitfields pad as they do there. An arm64 Mach-O follows Apple's rule, the same
as x86-64's. Windows, big-endian and 32-bit ARM APCS targets (an armv7 Mach-O,
or a `:apcs` compiler id) keep Ghidra's layout, which has no reading of an
unnamed bitfield.

An `enum` takes the layout gcc and clang give it: `int`-wide (signed if a
constant is negative) unless a constant needs `long long`, with its unvalued
constants counting on from the one before. gcc for `arm-none-eabi` defaults to
`-fshort-enums`, which makes enums as narrow as their constants; state that
layout, or any packed enum, with C23's underlying type, `typedef enum Mode :
unsigned char { IDLE, RUN };`.

A `struct` or `union` takes the layout its decorations give it under GCC and
Clang: `__attribute__((packed))`, `__attribute__((aligned(N)))`, `_Alignas(N)`
and MSVC's `__declspec(align(N))` on the record or a member. A `#pragma pack`
is written as the `_Pragma` operator in front of the declaration, and caps the
alignment of every member of each record the declaration defines:

```bash
kuna decompile ./net hdr_port \
  --assert 'typedef _Pragma("pack(push, 1)") struct Hdr { unsigned char kind; unsigned int len; unsigned short port; } Hdr;' \
  --assert 'typedef struct Msg { int n; char data[0]; } Msg;'
```

`pack(N)` and `pack(push, N)` take N of 1, 2, 4, 8 or 16, and `pack()` means
none. A struct may end in a flexible array member, `char data[]` or GNU's
`char data[0]`. Rejected with the reason: `pop` and named pushes (one
declaration has no pack stack), a `_Pragma` inside a declaration, a record
with bitfields under any pack (GCC and Clang drop a bitfield's padding there),
a pack that would lower a member's stated alignment
(GCC and Clang lower it, MSVC keeps it), a `__declspec` other than `align`, and
an attribute that changes a size (`mode`, `vector_size`).

**A parameter may be named after a type.** kuna interns a type called `code`,
and a `-g` binary interns every DWARF type name it uses, so the name you want
for a parameter is often already a type name; the declaration still reads it as
the parameter's name, exactly as C does:

```bash
kuna decompile ./graphy 0x1005350 --addr --json \
  --assert 'prototype 0x1005350 unsigned long vm(unsigned char *code,unsigned int index,void *ctx)'
```

Only the parenthesised form stays a type: `int4 (code)` is a function of one
`code`, which is what C reads it as.

A tag you declared earlier in the same run is usable as a type, in the `struct
X` / `union X` / `enum X` spelling as well as by bare name — including as a
return type, which is how a function returning a small struct by value gets its
field accesses back:

```bash
kuna decompile ./qjs main \
  --assert 'typedef struct JSValue { unsigned long payload; long tag; };' \
  --assert 'prototype sub_875e0 struct JSValue JS_ReadObject(void *ctx,char *buf,unsigned long len,unsigned int flags)'
```

A record may name its own tag, a sibling record defined by a later `typedef`, or
a tag declared ahead of its body (`typedef struct Node;`), as C allows, and the
decompiled code reads through those pointers as fields (`n->next->next->val`),
including from a prototype stated before the body:

```bash
kuna decompile ./a.out walk \
  --assert 'typedef struct Node;' \
  --assert 'prototype walk int walk(struct Node *n)' \
  --assert 'typedef struct Node { struct Node *next; int val; void (*visit)(struct Node *n); };'
```

A record cannot hold itself, or a tag that has no body yet, by value, and a
record that already has a body cannot be given another.

**`<func>` is what the prototype binds to, not the name inside the
declaration.** The reason to state a signature at all is usually that the
function has no name worth keeping, so the declaration gets written under the
name the function deserves:

```bash
kuna decompile ./rage.exe sub_1400055e0 \
  --assert 'prototype sub_1400055e0 void *sha256(void *out,void *input)'
```

```text
- void sub_1400055e0(unsigned int *a0,unsigned long long *a1)
+ void * sub_1400055e0(void *out,void *input)
```

The declaration supplies the types and the parameter names; `sha256` names
nothing — a prototype does not rename the function (`name` renames a local).
The `function` directive does: add `--assert 'function 0x1400055e0=sha256'` and
the function is `sha256` everywhere, its old name kept as an alias (`kuna
decompile` prints the new name when you select the function by it; the
in-process surfaces — `decompile-all`, `decompile-project`, the browser — print
it however you selected it).
The console spelling is `map prototype <func> <C declaration>`, which is why
`<func>` survives into a hand-driven `decomp_dbg` session too; `parse line
extern <decl>` binds by the declared name and can only confirm a signature for
a function that is already called that.

When decompiling the body of a function with an explicit fixed-arity x86-64
System V or Windows x64 prototype, Kuna checks whether the body uses an incoming
integer argument register outside the declared storage. The assertion report names the
function and register, and its JSON row is `rejected` although the C is still
rendered under the asserted prototype. Normal mode emits the C with a
diagnostic. With `--assert-strict` the same contradiction gives exit status 1.
A register is not reported when its entry value reaches a use only where
control flow merges it with a value the body computed, or when the body only
passes it to a callee with no declared prototype.

Each decompiled call to such a function is checked too. A caller that sets an
argument register the prototype leaves out, or whose value for a declared
register argument was left there by an earlier call, is named in a warning:

```console
$ kuna decompile-all homespill_pe_x86_64.exe \
    --assert 'prototype sub_140001200 long long f(long long *a,long long *b)'
warning: --assert "prototype sub_140001200 ...": sub_140001100 sets R8, R9 for its call at 0x140001171, outside the asserted parameter storage
warning: --assert "prototype sub_140001200 ..." rejected: sub_140001200 uses incoming R8, R9 outside the asserted parameter storage
```

A value left by an earlier call is a hint rather than proof: gcc can keep an
argument in a register across a call to a local function it knows leaves that
register alone. The call still takes the declared arguments. These warnings go
in the row's `warnings` list and leave its status `applied`, so
`--assert-strict` does not fail on them. A caller that hands its own incoming
registers on to the declared function, as a tail call does, takes them as
parameters once the prototype says the callee reads them; that is not reported.
Neither is a register the caller still reads after the call, such as an
argument gcc set for a later call and kept across a local callee it knows
leaves that register alone.

**`<func>` may be an entry address instead of a name**, in `prototype` and in a
`param`/`return` qualifier alike. A name is tried first, so nothing changes for
a function you can name; an address is what you need when you cannot, and it is
the only way to say which of two same-named functions you mean — a PE import
thunk and the IAT slot it jumps to are both called `sqrt`, and every call in the
program goes to the thunk:

```bash
kuna decompile ./KeyCheker.exe sub_140001890 \
  --assert 'prototype 0x140003ddf float8 sqrt(float8 x)'
```

```text
- v26 = (double)sqrt();
+ v26 = sqrt(v35._0_8_);
```

A `0x`-prefixed operand that starts no function is **rejected**, naming the
address, rather than accepted and dropped. The address you selected with `--addr`
always counts as one: pointing `--addr` at an address declares that a function
starts there, so a directive may name the very address this run is decompiling
even when discovery never found an entry at it.

```bash
kuna decompile ./illusion.exe 0x401571 --assert-strict \
  --assert 'prototype 0x401571 void decrypt(unsigned int key, unsigned int start, unsigned int end)'
```

```text
- void sub_401571(unsigned int a0,int4 a1,int4 a2)
+ void sub_401571(uint4 key,uint4 start,uint4 end)
```

**A prototype may name its calling convention**, in either of the two C
positions — before the return type, or between the return type's `*` and the
function name, which is where Windows headers put it:

```bash
kuna decompile ./Cube.exe sub_401ba0 \
  --assert 'prototype 0x4050a6 void * __stdcall LoadLibraryExW(unsigned short *n,void *f,unsigned int g)'
```

The conventions you may name are the ones the target's compiler spec declares —
`__stdcall`, `__cdecl`, `__fastcall` and `__thiscall` on x86 Windows,
`__stdcall`, `MSABI` and `syscall` on x86-64 gcc. The convention decides where
each argument lives, so declaring one on a callee changes what the caller's
arguments resolve to. A spelling the spec does not declare is **rejected**
rather than ignored, so a misremembered convention name cannot silently leave
the default in place.

A parameter declared as an array of unknown size is the pointer C makes of it:
`char *const argv[]` is `char *const *argv`, `int m[][4]` is `int (*m)[4]`, and an
unnamed `char *[]` is `char **`. A sized array parameter (`char *v[2]`) keeps its
array type.

Widths come from the target's own compiler spec, so `long` is eight bytes on LP64
and four on LLP64. Ghidra's sized spellings (`int4`, `uint8`, `float8`,
`undefined`) still work and take precedence for a name the type factory already
knows. A combination that is not a C type (`short long`, `float int`) is rejected
by name.

**The two range directives are for memory kuna cannot classify by itself**, which
on a hostile or embedded image is most of it. `--option readonly on|off` is a
program-wide switch, not a range, and the loader's own read-only markup stops at
what the section flags say:

```bash
# `.data` is writable, so the loader never calls it read-only -- but nothing in
# this program writes these eight bytes, and the agent has checked.
kuna decompile ./fw.elf sample --assert 'readonly 0x404028+8'
#   - return scale * a0 + bias;
#   + return a0 * 7 + 100;

# 0x50000000 is a device register. Two reads of it are two reads; without this
# they are two loads of one unwritten address and CSE merges them.
kuna decompile ./fw.elf sample --assert 'volatile 0x50000000+4'
#   - return dat_50000000 * 2;
#   + v1 = dat_50000000; return v1 + dat_50000000;
```

Asserting a `readonly` range turns read-only propagation on for the run, because
painting a range read-only and then not folding it would be a directive that is
accepted and does nothing. It is applied *before* your own `--option`s, so an
explicit `--option readonly off` still wins.

**`bytes` is for code that does not exist in the file.** A packer's plaintext
appears only once the packer has run, so nothing a loader can read will ever
contain it; without this directive the recovered layer had to be written back
into a *copy* of the executable with an external script, and every later run
started from that copy instead of from the original plus a statement.

```bash
# `decrypt_stage1` rewrites the 2967 bytes above itself. Hand the recovered
# plaintext back at the addresses it belongs to and the next layer decompiles.
kuna decompile ./crackme.exe 0x43d0c6 --addr --assert 'bytes 0x43d0c6 @notes/stage1.bin'
#   - void sub_43d0c6(void) { return; }        // the ciphertext decodes to nothing
#   + *(int *)(v2 + 0x403393) = v2 + 0x40294c; // the stage-2 body
```

The payload is one unbroken run of hex digits (an optional `0x` is allowed), or
`@FILE` for raw bytes — which is what makes a whole recovered layer a single
directive. The overlay lives in the load image, so **the file on disk is never
touched**, and `--assert @overrides.kuna` beside a `function <start>-<end>=<name>`
line for each recovered function is the durable form: state the bytes and the
boundaries once, replay them on every run.

The statement must land before anything reads those addresses, so it is applied
ahead of the analysis commit. Two consequences worth knowing: an address no
loaded segment maps is *rejected*, naming the span, rather than invented; and
function discovery has already run on the file image, so functions inside a
recovered layer are yours to declare (`function`/`--define-function`) rather than
kuna's to find.

**`flow` is the structuring lever**, and the one directive that changes which
bytes are even *in* the function. kuna decides at P2 whether an instruction
branches, calls, calls-and-does-not-return, or returns; on an obfuscated or
hand-written image it gets that wrong, and everything downstream inherits the
mistake. Stating the right answer costs one line:

```bash
# `sub_13c9` reaches an indirect `call *%rdx` that never comes back, so flow
# walks on into its twenty-four neighbours and the body is 25 dead temporaries.
kuna decompile ./a.out --addr 0x13c9 --json --assert 'flow 0x1405 return'
#   - v2 = (**(void **)(...))(dat_4014); v3 = sub_1129(v1); ... return v2 + v3 + ...;
#   + return dat_4014;
```

The four words are the console's own (`Override::stringToType`): `branch` reads
the instruction as a jump — which is what puts an indirect call back through
switch-table recovery — `call` as a call, `callreturn` as a call whose
fall-through is dead (the "does not return" case), and `return` as the end of the
function. A type the engine cannot apply at that instruction (`call` on an
indirect call has no destination to make direct) is neither silently dropped nor
fatal to the function: the override is rejected, the body you would have got
without the directive still comes back, and the run exits non-zero with the
engine's own reason.

```console
$ kuna decompile ./a.out --addr 0x13c9 --assert 'flow 0x1405 call'; echo "exit $?"
int sub_13c9(void)
...
error: --assert "flow 0x1405 call" refused by the pipeline: Could not apply flowoverride (the C below does not show it)
exit 1
```

**`callee` states where an indirect call goes.** kuna prints a call through a
table or a function pointer as the pointer expression, because the destination
is not in the code. When you know it, name the call instruction and the
function, by name or by entry address:

```console
$ kuna decompile ./ops.so twice
  v1 = (*(int (*)(unsigned long,unsigned int))**(unsigned long **)&table[(a1 & 3) * 8UL])(a0,a2);
$ kuna decompile ./ops.so twice --assert 'callee 0x147a handle_open'
  v1 = handle_open(a0,a2);
```

The call is rebuilt as a direct call before the function is analysed, so the
callee's name and prototype apply to its arguments and its result. An indirect
jump (`jmp *%rax`) is taken as a tail call: a call to the function, then a
return (no return after a callee that never returns); no switch is recovered
from it. The statement outranks a destination kuna would recover itself, such
as the import a `call *slot(%rip)` loads. The directive is rejected when the
instruction is a direct call, when it is not a call or an indirect jump, and
when the destination is not a function (declare one first with `function`). A
second `callee` for the same call site replaces the first, which is reported
rejected. A call site the function's flow never reaches is refused after the
decompile, and the run exits non-zero. In the console the same fact is
`override indirect <callsite> <name|address>`, given after `load function`.

**`import` names a pointer slot the import table does not.** A call through an
import slot prints the import's name because the loader read the name from the
import table. A packer that rebuilds the table keeps the slots and drops the
names: Themida leaves a protected PE's Import Address Table where the linker put
it and lists one import per DLL, so every other call through it prints as
`(*dat_403064)(&v4,0,0x10)`. The same holds for a table a program fills itself
from `GetProcAddress` or `dlsym`, and for a dumped image. When you know what a
slot holds, from the unprotected build, a debugger or a memory dump, say so:

```console
$ kuna decompile ./blaster_tiger_protected.exe 0x40134e --addr
  (*dat_403064)(&v2,0,0x10);
$ kuna decompile ./blaster_tiger_protected.exe 0x40134e --addr --assert 'import 0x403064 memset'
  memset(&v2,0,0x10);
```

The slot becomes what an import table entry makes it: a function symbol named
`<name>` at the slot, with the slot's pointer word marked as an external
reference, so every call through it, in native code and in a devirtualized
function alike, is a call to `<name>` with that name's built-in signature when
kuna has one. Reads and writes of the slot itself still print it as data, it is
not listed as a function body, and a symbol already at the slot is renamed. One
directive names one slot; an `@FILE` of them restores a whole table. In the
console the fact is `map import <slot> <name>`, given after `read symbols`.

**Known computed-branch destinations.** Use `jumptable SITE TARGET [TARGET ...]`
when you know every taken destination of one computed jump. Supply hexadecimal
code addresses in the default code space, using ELF/object byte VMAs or the
selected raw target's address units. List only the taken destinations. The
instruction's guard still determines whether its fall-through executes.
The case values are the computed destination operand in addressable units.
The list can be unordered and can repeat a destination.

From a Kuna checkout, this example uses the linked fixture included with the tests.

```sh
image=tests/fixtures/stated-jump/dispatch.elf
kuna decompile "$image" dispatch --assert 'jumptable 401009 401050 401020 401030'
```

The switch selects addresses `0x401020`, `0x401030` and `0x401050`. A guard
miss returns 77. Repeat `--assert` to name additional sites, or put one
directive per line in a file and pass `--assert @FILE` to either command.
`decompile-all --jobs N` accepts a file containing only these directives.
The console spelling is `override jumptable SITE TARGET [TARGET ...]`.

Kuna checks that the site decodes to one indirect branch, every destination
is mapped and instruction-aligned in code-space units, and the distinct count fits
`jumptablemax`. Trap or exception-handler transfers are rejected. PowerPC classic CTR/LR
branches discard the low two selector bits. For a classic PPC32 branch through
LR, the directive identifies a computed jump even when the incoming LR value
is unknown. Sites without a directive use ordinary return and jump recovery.
AArch64 BR uses the lifted
register value. A switch on a live pointer needs its runtime value, so the
directive is rejected for code that may run at another address: a PIE, a
shared object, a relocatable object, a PE or UEFI TE image with base
relocations, a Mach-O PIE, and an MZ executable, whose segment DOS chooses. A
raw image runs at its stated `--base`. It is also rejected for a branch whose
target Kuna cannot label: any computed branch of a 16-bit x86 language,
near or far, whose destination prints as an offset in its code segment, a
destination wider than the value the jump takes (a 32-bit `jmp ax` cannot
reach 0x401003), ARM32 interworking, AArch64
other than BR, and PowerPC other than classic CTR/LR. In MIPS16e and microMIPS languages only a
4-aligned standard-mode destination can be stated. The site then keeps
ordinary recovery. Batch summaries report rejected image-wide assertions and
honor `--assert-strict`.

The destinations must belong to the jumping function. One that is the entry
of another function declared by the symbol table, `--define-function` or a
`function` directive anywhere in the list rejects the set; state a single
tail-call destination with `callee` instead. A function holds the site when
its symbol size or declared extent covers it. A destination stays in that
function when the extent covers it too, unless only the symbol table gives
the extent and the caller declared a function at the destination. The
holder's own entry is a loop, and a part GCC split off it (`f.cold`) is
part of it. A symbol without a size, as PE exports and Mach-O symbols are,
holds no site, so a loop to its entry needs a declared extent such as
`--define-function START-END=NAME`. Entries that only discovery found do not
count, because discovery also names address-taken case blocks as functions.
In the console a later `function bounds` that would make an installed
destination another function's entry is refused, as a conflicting second
set is. A conflicting second set is rejected and the first accepted set stays active.
The JSON status `applied` records installation for this image. Each function
uses the fact only when its flow reaches the site. As with other program
assertions, `--assert-strict` makes a rejected fact fail the command.

**A `call` override follows the RET-call chain it starts.** `push
<continuation>; push <target>; ret` is a call written without a `call`
instruction: the `ret` pops `<target>` and jumps to it, and the callee returns to
`<continuation>`, which is the instruction right after the `ret`. Packers and
crackmes build whole bodies out of them, one link per callee. Reclassifying one
link recovers one call — and the next link is still a `ret`, so the rest of the
body is dead and prints as `return;`, with nothing to say the chain continues.
So `call` and `callreturn` walk the chain from the link you named and plant
themselves on the rest of it. The walk follows unconditional jumps, falls through
everything else, and stops at the first `ret` the run reaching it did not push a
continuation for — an ordinary epilogue, which never pushes the address of the
instruction after itself, so an ordinary `flow <addr> call` extends to nothing.
The console prints the links it added.

```console
$ kuna decompile ./bm3.exe 0x401757 --addr --assert 'flow 0x40176f call'
-  void sub_401757(void) { LoadLibraryA(s_40151e); }
+  dat_40151a = GetProcAddress(LoadLibraryA());
+  ...  VirtualProtect(...); CreateFileA(...); ReadFile(...);   /* 21 more links */
```

**Every directive's fate is reported.** `--json` grows an `assertions` array — one
row per directive, in the order you gave them, carrying the directive text, its
phase and sub-phase, `applied`, `skipped` or `rejected`, and a reason:

```json
{"directive": "name v9 credbuf", "kind": "name", "phase": "P9",
 "subphase": "naming-policy", "status": "rejected",
 "detail": "No symbol named: v9", "fatal": false, "warnings": []}
```

`warnings` lists evidence against a directive that did not stop it applying,
such as a caller that fills a declared function's argument registers otherwise
than its `prototype` says.

A directive qualified with a function (`<func>::`) that the program does not have is
rejected. `prototype 0x1124 void send(int n)` does not name that function `send`, so
`param send::0 …` needs `function 0x1124=send` as well. A directive about the inside of a
function that exists, but that this run does not decompile, is `skipped`. That is no
rejection, and `--assert-strict` accepts it.

A rejection is also printed on stderr, on both surfaces. It is **not** fatal by
default — a batch of forty renames against a re-decompiled binary must not lose the
other thirty-nine to one stale name — and `--assert-strict` makes any rejection
exit non-zero.

`"fatal": true` is the exception, and it exits non-zero on its own. It marks a
directive kuna accepted and then **refused while applying it**. A rename that never
bound leaves a correct body one annotation short and you can see which. A refused
`flow` override leaves C that describes a different control-flow graph than the one
you asked for and looks exactly like the C you wanted. A `name` or `type` that bound
but whose local the replayed C does not then declare under that name or with that
type, or whose new width would change the rest of the frame, is undone, and the C you get is the one without it. Both are reported as the
run's verdict. Finding which of many new widths to undo decompiles the function several times: where a large
function needs too many, the widths not yet checked are undone too, and the reason asks for fewer at once.

**Order matters, and so does scoping.** Directives are applied in the order given:
`type v2 char[16]` then `name v2 credbuf` retypes and then renames, where the
reverse leaves the second naming a symbol the first renamed away. `name` and
`type` name a *local*, which does not exist until the function has been decompiled
once, so kuna decompiles it twice — but only when such a directive is present, so
nothing else pays for it. A directive that names no function binds to the function
being decompiled; on a run that decompiles more than one (`decompile-all`,
`decompile-project`) it is rejected rather than applied to every function that
happens to have a `v2`, so qualify it:

```bash
kuna decompile-all ./a.out --json --assert 'name authenticate::v2 credbuf'
```

**A qualifier names the function the directive describes, which need not be the
one being decompiled.** `param` and `return` describe a *signature*, and a
signature is exactly the thing a caller needs to know about its callee, so
qualifying one with a callee's name states that callee's prototype and the call
site renders against it:

```bash
kuna decompile ./maze.exe sub_402020 \
  --assert 'param sub_401c50::0 ECX char *maze' \
  --assert 'param sub_401c50::1 EDX char *moves'
```

```text
- v15 = sub_401c50();
+ v13 = sub_401c50((char *)maze,moves);
```

The declared storage is the storage the argument is read from, which is what
makes a non-default convention statable at all: `ECX`/`EDX` above is a
`__fastcall` callee, and the same two directives spelled against stack storage
render different arguments. Slots may be declared in any order and one you do
not name is `undefined`; declaring them all is the same statement as a
`prototype` directive with the storage added.

**`callproto` states one call.** `prototype` describes a function and `data` can
type a function-pointer global, but a call through a pointer or a register has
no callee symbol to carry a signature, and a variadic callback takes different
arguments at each call. `callproto` gives the call made by one instruction its
own declaration, in the grammar `prototype` takes:

```console
$ kuna decompile ./vlog.so report --assert 'data 0x2458 void (**logger_slot)(char *fmt, ...)'
  (**v1)("%s %d %d",a1,(unsigned long)a0,(unsigned long)(a0 + 1),*v1); // jump-as-call
$ kuna decompile ./vlog.so report --assert 'data 0x2458 void (**logger_slot)(char *fmt, ...)' \
      --assert 'callproto 0x13b0 void f(char *fmt, char *s, int a, int b)'
  (*(void (*)(char *,char *,int,int))*v1)("%s %d %d",a1,a0,a0 + 1); // jump-as-call
```

In C output, `callproto` can also convert an indirect call's target at
that one instruction. For example, with a slot declared `void (*hook)(void)`
and `callproto 0x1009 int invoke(int)`, a call through the slot reads
`(*(int (*)(int))hook)(0x11)`. The slot declaration and other calls through
it keep their own types. This requires `calltargettype` and `ctypes`, and
a signature C can pass in the storage used by the call.

The call is laid out under the default calling convention, so a declaration
naming any other (`__thiscall` on x86) is **rejected**; a name the compiler
spec gives the default one (`__cdecl` on x86-64 Windows) is accepted. A
parameter followed by `@<storage>` is read from that storage instead of the
place the convention gives it (`int a @R8D`, `char *s @[stack,0x8,8]`), and a
`@<storage>` after the parameter list places the return value; the parameters
without one are placed by the convention around those that have one. An address where the function
makes no call is **rejected** with `No call is made at this address`, and of
two directives for one call the later is applied and the earlier **rejected**.

`comment`, `flow`, `callproto`, `name` and `type` describe the inside of one
function body and have no cross-function reading, so qualifying one with a
function this run did not decompile is **rejected** — with a `warning:` line naming it, and a
non-zero exit under `--assert-strict` — rather than quietly applied to the
function that was selected.

A range property is painted before the image's symbols are mapped, because
mapping a symbol folds the property into it and never consults the range again —
so a range you state is honoured even where the loader already gave the address a
name. There is deliberately **no** `global` directive: `global add` is the console
command that would carry it, and every stock cspec's `<global>` already claims the
whole default data space (`<range space="ram"/>`), so on any ordinary image the
range is global before you say anything. `global add`/`global remove` are wired
and usable from `decomp_dbg` (the removal direction is the one that moves the C),
but a directive that is accepted and inert has no place on this plane.

The `@file` form is the durable one, exactly as for `--define-function`: one
directive per line, `#` comments and blank lines skipped, and the file is the
artifact — kuna does not write assertions back into the image.

```bash
cat > overrides.kuna <<'EOF'
# worked out from the strings and the xrefs
prototype sub_401200 int check_license(char *key,int len)
name sub_401200::v3 keylen
type sub_401200::v2 char[32]
data 0x601048 char *expected_key
flow sub_401200::0x40123f return   # the dispatch tail never comes back
readonly 0x601050+16   # the key table, written only by the installer
volatile 0x40021000+4  # RCC->CR
EOF
kuna decompile ./a.out sub_401200 --json --assert @overrides.kuna
```

Accepted by `decompile`, `decompile-all`, `decompile-project` and `functions`.
The console spellings, for a hand-driven `decomp_dbg` session, are the commands in
the table's second column.

**`--types <file.h | dir>`** (repeatable) loads C declarations from a header for
this run, so a program built against a library kuna has no table for shows that
library's types instead of bare integers. Each function declaration becomes the
prototype of the function or import of that name, and each `struct`, `union`,
`enum` and `typedef` is defined, so `type` and `data` directives can name it. A
directory contributes its `*.h` files in name order.

```bash
cat > curl.h <<'EOF'
typedef void CURL;
typedef enum { CURLOPT_URL = 10002, CURLOPT_TIMEOUT = 13 } CURLoption;
CURL *curl_easy_init(void);
int curl_easy_setopt(CURL *h, CURLoption opt, ...);
EOF
kuna decompile ./curlish.so fetch --types curl.h
```

```text
-   v1 = curl_easy_init();                  +   h = curl_easy_init();
-   curl_easy_setopt(v1,0x2712,a0);         +   curl_easy_setopt(h,CURLOPT_URL,a0);
-   curl_easy_setopt(v1,0xd,0x1e);          +   curl_easy_setopt(h,CURLOPT_TIMEOUT,0x1e);
```

The header's declarations are applied before the `--assert` directives of the
same run, wherever the two flags stand on the command line, so an `--assert` on
the same function wins. A prototype for a function the binary does not have
does nothing. A function is typed by its own declaration only: declare `fetch`
in a header too (`int fetch(const char *url);`) to name its parameter and state
its return type.

A header's prototype has the weight of a `prototype` directive: it replaces the
signature kuna would otherwise give that function and every call to it, the
one DWARF or a built-in library table states included, and only an `--assert`
outranks it. kuna does not check it against the code. A header from another
version of the library, or one that declares a different function under a name
the binary also uses, still gives that function the declared signature:
arguments the code passes but the declaration lacks are dropped from the calls,
and a `void` return drops the value the callers use. Load the headers the
binary was built against. A type does not replace one the run already has: a
`struct`, `union` or `typedef` name that DWARF, a built-in table or an earlier
header defined keeps that definition, and the header's is reported as rejected.

The text must be preprocessed C. kuna runs no preprocessor on its own: it skips
`#` lines, so a header that needs its macros or its `#include`s expanded leaves
declarations that do not parse. **`--types-cpp <cc>`** runs your preprocessor
over each header first: the value is the command (`cc`, `clang`,
`'cc -I include -DNDEBUG'`), kuna adds `-E` when the command does not carry it,
and the header path goes last. A preprocessor that fails is an error. The
declarations of the headers it includes are loaded as well, and a rejection is
reported at the file and line the preprocessor's line markers give.

```bash
kuna decompile ./client fetch --types /usr/include/curl/curl.h --types-cpp cc
```

A declaration that does not parse is reported on stderr with its file and line,
and the rest still apply; under `--json` it is a `rejected` row of
`assertions[]`, whose `directive` starts with `--types <file>:<line>:`. Such a
rejection never fails the run, under `--assert-strict` too.

```text
warning: --types bad.h:4: CURL_EXTERN CURL *curl_easy_init(void): rejected: Bad C syntax
```

What a header may say is what the `typedef` and `prototype` directives accept,
with a few spellings rewritten first: `__attribute__((..))`, `__asm__(..)`,
`__extension__`, `__restrict` and `_Noreturn` are dropped, except an
attribute's `aligned` and `packed` entries, `_Alignas` and
`__declspec(align(N))`, which lay a record and its members out as the compiler
does (one the layout cannot represent, such as a packed or aligned record with
bitfields, a packed enum or `aligned` without a value, is reported as
rejected), and an attribute that changes a size or a layout kuna does not
model (`mode`, `vector_size`, `ext_vector_type`, `ms_struct`, `gcc_struct`,
`randomize_layout`), which is kept so its declaration is reported as rejected;
`#pragma pack(..)` lines and `_Pragma("pack(..)")` operators are followed with
their `push`/`pop` stack, and a record defined under a pack is laid out by it
as GCC and Clang lay it out (a record with bitfields under a pack, or whose
layout depends on a pragma the two compilers read differently, such as
`pack(pop, 4)`, `pack(push, 2, name)` or a macro as the value, which only
Clang expands, or, without `--types-cpp`, on one under an `#if` other than the
include guard, is reported as rejected; a pragma continued over lines with `\`
is read whole, and `--types-cpp` passes `-dD` so the macros stay visible); a
function body is
dropped and its declaration kept; an `extern "C" {` wrapper is transparent; an
enumerator value or an array bound that is an integer constant expression
(`(1 << 4) | 3`, `10000 + 2`, an earlier enumerator) is replaced by the value C
gives it (`0xFFFFFFFFu + 1` is 0, `1 << 31` is -2147483648), and one whose
value depends on the target's `long` (`~0UL`), on a `char` or `short` cast, or
on what C leaves undefined (`1 << 32`, a signed overflow) is not, so its
declaration is reported as rejected; and
`__builtin_va_list` is `void *`. Variable declarations are skipped, but a
`struct`, `union` or `enum` defined beside a variable (`struct s { int a; } v;`)
is stated without the variable, and a forward declaration (`struct s;`) gets
its own row: an incomplete record until a definition completes it, and for an
`enum` (C has no incomplete enum) a rejection unless the enum is already
defined. A struct may end in a flexible array member (`char data[];`): it is
laid out as C lays it out, adds nothing to the struct's size, and an indexed
read of it prints as `p->data[i]`; GNU's zero-length array (`char data[0];`) as
the last member is read the same way. Not read, and reported as rejected: `sizeof` in a
constant expression, a flexible or zero-length array member that is not a
struct's last member or sits in a union, a `#pragma pack` inside a record's
braces, and an anonymous struct or union member. An empty parameter list
(`int f()`) states the return type alone: parameters that debug information, a library
signature or an earlier declaration states stay, and otherwise they are recovered, as
with no declaration. Write `int f(void)` for a function that takes none. Accepted
wherever `--assert` is, with its limits: not with `--jobs` above 1 on a whole-binary
run, and not with `--stream`.

**`--svd <device.svd>`** names and types memory-mapped peripheral registers in
`decompile`, `decompile-all`, `decompile-project`, and `decompile-graph`. Use
the SVD for the exact device. For example, for a Thumb image linked at
`0x08000000` with an entry at `0x08000100`:

```bash
kuna decompile firmware.bin 0x08000100 --svd device.svd \
  --raw-image --target ARM:LE:32:v8:default --base 0x08000000 --isa thumb
```

Kuna expands `derivedFrom` and peripheral, cluster, register, and field arrays. It
imports byte-addressed 8-, 16-, 32-, and 64-bit registers as unsigned volatile
globals, named from their peripheral, clusters, and register (for example,
`RCC_CR`). Read-only hardware registers are still volatile: their values can
change between reads. Without an SVD, an ELF that kuna recognizes as Cortex-M
firmware by its hardware vector table still reads the architecture's device
regions as volatile: the Peripheral (`0x40000000`-`0x5FFFFFFF`), External
device (`0xA0000000`-`0xDFFFFFFF`) and System (`0xE0000000`-`0xFFFFFFFF`)
regions, except where the image loads bytes. For aliases at the same address,
Kuna prefers the first non-alternate definition. An explicit `--assert 'data …'` at the same address
can override the imported name and type.

In C output, an exact `&` mask on a proven full-width register read can use
the field name, for example `RCC_CR & RCC_CR_HSERDY_Msk`. Kuna defines the
macro with the original literal in the function's output and undefines it
at the end. A mask stays numeric if register views at that address disagree,
if more than one field matches, or if the value came from another source. Kuna
does not emit C bitfield lvalues, infer field writes, or interpret enumerated
field values, interrupts, reset values, or device-specific side effects.
The SVD does not set the firmware's image base or identify literal pools.
Kuna names accesses when it can resolve their addresses. If a known flash
literal stays unresolved in a raw image, use a `readonly` assertion for the
literal's bytes, not for the device register. Use one SVD per run, with
`--jobs 1` and without `--stream`.

**Paths containing spaces work (DIV-100).** This is the one surface that reaches the engine
through a console *script* rather than an in-process call, and the console reads a
filename with `s >> filename` — whitespace-delimited. An unquoted path with a space
therefore split into two arguments: `load file` took the head as a BFD target and
loaded the tail, and `openfile write` truncated the redirect at the split, writing
the C to a file named after the first component. The CLI now quotes a path that
needs it, and the console's `read_filename` accepts a double-quoted argument
(`\"` and `\\` are escapes inside quotes; any other backslash is literal, so a
Windows path survives either spelling). Unquoted paths parse exactly as before.
Hand-written console scripts and interactive `decomp_dbg` sessions get the same
grammar — quote the path when it contains a space:

```
load file "/home/u/test dir/a.out"
openfile write "/tmp/out dir/main.c"
```

`--language go` emits Go function signatures, declarations, operators and control
flow. The catalog option `--option outlang c|rust|go` selects the same output
plane; it and `--language`/`--option setlanguage` obey argument order. Go output
uses explicit width conversions, `unsafe.Pointer`/`uintptr` bridges and
`unsafe.Add` for pointer indexing. It can retain low-level helpers and incomplete
ABI/type recovery, so arbitrary output is not promised to compile. This selector
does not add Go multi-result, string, slice or interface recovery. `auto` still
selects Rust for a detected Rust image and C otherwise, including Go images.

**`--language auto|c|rust|go`** selects the output language. **`auto` is the
default and follows the binary**: a Rust binary renders as Rust, because kuna
already detects one (`kuna-analysis`'s `sourcelang` pass, the port of Ghidra's
`SourceLanguageAnalyzer`) and rendering it as C is worse in a way the reader has
to undo by hand (DIV-80). Detection is high-precision, not heuristic; an
unreadable file leaves C in place; and `--language c` always wins, so the policy
can only ever add a language. It lowers to the upstream `option setlanguage`, so
`--option setlanguage rust-language` is equivalent; an unknown name is an error
rather than a silent fall back to C. `decompile-all --json` reports the resolved
choice in a top-level `"language"` key. The same recovered function is rendered
through a different profile — types, structuring and analysis are identical —
producing `unsafe fn n(mut a0: i64) -> u32`, `let mut v: T;` declarations, Rust
primitive spelling, `x as T` casts, `loop`/`while c {}`, and `match v { A | B =>
{ … } _ => {} }`. The contract is `syn::parse_file` validity, not `rustc`
compilation: the output calls functions that have no definition and does no type
checking. Constructs Rust cannot express — an unstructured `goto` the structurer
could not remove, a C switch fall-through — render as a comment plus a diverging
`panic!("kuna: …")` so a lossy site is never mistaken for a translation. An
emitted `goto` marker is also **reported**: one `note:` line on stderr naming the
function and the count, and a per-function `unstructured_gotos` in the `--json`
record (`0` on a C render). The run still exits `0` with a `null` `error` — the
body either side of the marker is a translation, so this is a fidelity warning,
not a failed run. `--language c` spells the jump as a real `goto`; a P8
structuring option (`kuna catalog`) can remove it instead. `--language` also works on
`decompile-all`; `decompile-project` is C-only -- it never auto-selects, and errors on an
explicit non-C language -- and the Ghidra front-end pins its markup document to
C. The browser decompiler carries the same three choices in its **Language**
control. See `docs/spec/09-emission.md` §9.6.
Omitting `--mode` selects `auto`: files below 500 KiB use `aggressive`, files
from 500 KiB up to 2 MiB use `reliable`, and files at least 2 MiB use `fast`.
The raw on-disk byte length is used, with exact cutovers at 512,000 and
2,097,152 bytes. `auto` also turns `ctypes` on at every size, so core types
print as C (`int`, `unsigned long`, `double`) whichever preset it selects; an
explicit `--mode reliable` keeps the catalog's `int4`/`uint8`/`float8`. A
partial access of a variable prints as a typed pointer access
(`((short *)&v1)[2]`) in every mode, the catalog default of `partialaccess`;
`--option partialaccess off` restores Ghidra's `v1._4_2_`. A later
explicit `--option` wins over the resolved preset.
Address-selected single-function decompilation suppresses a preset-provided
`fast_funcdisc` whole-image walk because the requested entry is already known.
Name selection suppresses it too on the first attempt, because a name the
loader or the remaining discovery already carries needs no whole-image walk to
resolve; that attempt then renders what `--addr` on the same entry renders. A
name that misses retries with the preset's walk restored, so a miss reports
what it reported before, and a placeholder spelling (`sub_<hex>`, `FUN_<hex>`,
`func_0x<hex>`) keeps the walk from the start, since its entry may exist only
because the walk found it. Explicitly spelling `--option fast_funcdisc on|off`
always wins. Only the text surface defers it; `--json` keeps the preset.

`--target <SLEIGH-language-id>` selects the decoder while a recognized object
container continues to own its section mappings and image base. `--target default`
requests automatic language selection, including the normal compiler-model fallback.
The decoder's instruction width, architecture and endianness need not match what
the container's header declares; for example, ELF32 can carry 16-bit x86 code. An
endian disagreement is reported on stderr and the requested decoder is still used.
This also permits a valid PE/COFF image whose machine value is newer than the object
parser's architecture table to load under an explicit language. PE/COFF machine
`0x01c2` is recognized directly as little-endian ARM32, including bare COFF
objects whose machine prefix the generic object parser does not recognize.

`--isa auto|arm|thumb` is available on `decompile`, `decompile-all`,
`decompile-project`, `decompile-graph`, `functions`, `disassemble`/`read`,
`strings`, and `xrefs`. It controls ARM32's per-address `TMode`
context, which a language id alone cannot select. `auto` is the default: kuna
uses ELF mapping/FUNC markers, Cortex-M metadata, and Thumb-specific PE/COFF
machine values when the resolved decoder is ARM32. These inferred hints preserve
an explicit non-ARM `--target`; explicit `--isa arm|thumb` still requires ARM32.
Explicit `arm` or `thumb` takes precedence over that metadata
during discovery, cross-reference analysis, and graph assembly as well as
decompilation. On ELF images without section headers, explicit ISA context covers
executable `PT_LOAD` ranges. Fixed-A32 languages without `TMode` accept `--isa arm`
without a context paint and reject `--isa thumb` with a target-selection diagnostic.
With no mode evidence, decoding uses the selected language's default context; use
`--isa` to select another mode. `--isa` is refused where it could not apply —
`strings --no-xrefs` decodes nothing, so the pair is a usage error rather than a
silently dropped flag.

### Nintendo Switch NSO modules

Open a standalone AArch64 `NSO0` module directly, even if its name is `main`
without an extension. Use `kuna functions main` to list discovered addresses.
The analysis base is `0x7100000000`; add the module-relative offset to that
base. Raw and LZ4 segments can coexist. Object views use a synthetic ELF
layout, not offsets into the original NSO.

Kuna reads MOD0 relocations and dynamic symbols, demangles SDK names and
names import stubs without loading other modules. It applies module-local
RELA and packed RELR fixups, leaving external pointers unresolved. Stripped SDK routines
without symbol or import evidence still need a matching FID or BSim library.

Horizon SVC wrapper names and known prototypes apply automatically to NSO
modules. For a known Switch 2 module, use
`KUNA_HORIZON_PROFILE=switch2 kuna functions main --filter '^svc'`.
NSO0 does not identify the console generation, so the default covers only
the shared ABI. Unknown services keep their original names.

Inside a recognized wrapper, `CallSupervisor` takes the service number
and kernel inputs. `svc_result(status, 1)` denotes the value returned in
`x1` by that call, not a second system call. Use `--option syscallregs off`
to inspect the original instruction model.

### UEFI TE images

UEFI TE images are recognized directly on `decompile`,
`decompile-all`, `functions`, `disassemble`/`read`, `decompile-project`, the
interactive console, and the browser front-end, which all load through one
dispatcher. The TE header owns the image base, entry point, and section
mappings; `--target` may select a compatible SLEIGH language but does not
reinterpret those addresses. Kuna applies the TE stripped-header bias to
section file offsets while retaining their original loaded VMAs. Recognition reads the `VZ`
signature, the machine word, and `StrippedSize`, so a file that merely opens
with those two letters keeps the headerless-image guidance. The retained
TE header, section table, and padding are mapped read-only from
`ImageBase + StrippedSize - 40` up to `ImageBase + BaseOfCode`; the file backs
that region only up to the first section's adjusted raw offset, and the
alignment slack behind it reads as zero, so an ordinary 0x200-file-aligned
image loads. Kuna validates that the file-backed part lies inside the file and
that no section's raw data starts inside the section table. It validates the two data directories and every other
header/section/file range before allocation, and seeds the container entry as
the initial function using the active `namestyle`. A `bytes` assertion or
console `override bytes` can replace a complete span within one TE mapping,
including its zero-filled virtual tail; a span crossing the mapping boundary is
rejected without changing any bytes. A nonzero section `VirtualSize` bounds its
mapped extent even when `SizeOfRawData` includes file-alignment padding; a zero
`VirtualSize` falls back to the raw extent, and a virtual tail beyond the raw
bytes is zero-filled but never folded to a constant, since the image carries no
copy of it.

Language selection uses the same machine table as PE: `ARM`, `ARMTHUMB_MIXED`,
and `ARMNT` all select the Thumb-2-capable `ARM:LE:32:v8` language, with the
UEFI calling conventions as the compiler model (C/cdecl for IA-32, the UEFI x64
convention for x64, AAPCS for AArch32, AAPCS64/LP64 for AArch64); an explicit
compatible `--target` can request another model. The ARM decode-mode policy is
one table shared with the PE loader: `ARMNT` declares a wholly Thumb stream on
every container, `ARM` may interwork on every container, and machine `0x1c2` is
read the way its container family names it — `THUMB` on a PE (painted wholly
Thumb) and `ARMTHUMB_MIXED` on a TE (interworking). Where the policy leaves the
mode to the entry bit, on a TE or a PE alike, an odd entry proves Thumb at the
entry alone, and the entry-reachable Thumb walk carries that mode
along the flow reachable from the entry, after any byte overlays:
fall-through, direct branches, and direct `BL` calls, while an interworking
`BLX` target keeps the mode its own encoding selects. Exactly the instruction
ranges the walk decoded are painted Thumb, so A32 code elsewhere keeps its mode.
The walk covers only the bytes the file backs, does not fall through past a
direct call to a callee the loader already knows never returns, and decodes
with the language's own context writes suppressed, so an interworking `blx`
cannot flatten the Thumb code above its target.
The walk is bounded at 4096 instructions; reaching the bound keeps the ranges
walked so far, reports that once on stderr, and leaves the unreached code at the
language default. `--isa thumb` paints the whole image when it is wholly Thumb.
Unsupported machines and target
width/data-endianness conflicts are explicit errors.

A TE image has no `object`-crate view, so the discovery passes that re-parse the
input (`listing`, `aif`, `funcstart_patterns`, and the other Listing consumers)
do not run: `functions` reports the container entry plus any declared
boundaries, and every TE load says so once on stderr rather than leaving an
inventory of one to be inferred. For the same reason `strings`, `xrefs`, `decompile-graph`, and
the graph-backed `--summary` and `--reachable-from` filters reject a TE with a
capability error naming the supported commands. `--slice` names a Mach-O fat
slice and is ignored, as on any thin image. Project exports retain the TE entry
(reported through the inventory, at its even address) and the named section
table.

### MS-DOS MZ executables

A DOS `.EXE` (an `MZ` header that is not the stub of a PE, NE, LE or LX image)
loads without `--raw-image`. kuna places the load module at segment 0x1000
(linear 0x10000), applies the relocation table, and seeds discovery from the
header's `CS:IP`, decoding as `x86:LE:16:Real Mode:default` unless `--target`
names another language:

```bash
kuna functions GAME.EXE --json            # the entry, (0x1000+CS)*16+IP, then discovery
kuna decompile GAME.EXE 0x2b580 --addr
kuna decompile-project GAME.EXE -o out/
```

Addresses are linear real-mode addresses, `segment * 16 + offset` with the load
segment added. The decoder is told the entry's code segment and the segment of
every relocated far call or jump target that lies inside that segment (below
the next segment the image names), so a near branch wraps inside its segment as
the CPU's does. Only the load module is mapped: the header, any
overlay past the image size, and the uninitialized memory the header asks for
are not. The call sweep that widens discovery past the entry reads the module's
relocations (`mzsweep`): a far call counts only through a
relocated segment word, and a call decoded among zero fill, or to a target that
does not open with code, is data in a far data segment rather than a function.
A file packed with PKLITE or LZEXE loads too, but its code is the
decompressor stub and a packed body, so kuna says so on stderr; unpack it first
(`kuna unpack` for PKLITE, for example `deark -m lzexe` for LZEXE).
A program linked with Microsoft's or Borland's 8087 emulator carries its float
instructions as `INT 34h`-`3Dh`; when the load module holds emulator code,
kuna decodes them as the x87 instructions they stand for (`--option fpuemu
off` keeps the interrupts, `on` forces the decode, for example on a
`--raw-image` `.COM` program).
Each function starts with DS holding the data segment the startup code loads
into it (the linker's DGROUP, read off the entry code at its first call, when
the rest of the startup keeps it there), so a near data access prints as the
global at its linear address (`dat_3dfbe`) instead of a DS offset
(`*(short *)0x308e`); the entry point itself starts with the PSP in DS, and a
routine the startup calls with another segment in DS starts with DS unknown.
`--option mzdgroup off` leaves DS unknown, for a program that runs functions
with other segments in DS.
`decompile`, `decompile-all`, `functions`, `disassemble`/`read`,
`decompile-project` and the console support MZ input; `strings`, `xrefs`,
`decompile-graph` and the graph-backed `--summary`/`--reachable-from` need an
object-file view and refuse it with a capability error, as for a TE.

### Intel HEX (AVR flash)

Use `kuna targets` to check the records and list the AVR processors you can
choose. A HEX file does not identify its processor. Pick the part you built
for, not just the smallest one that fits: the size determines where relative
branches wrap. No conversion, `--raw-image`, base or entry flag is needed.

```sh
file=integrations/web/test/fixtures/flash.hex
kuna targets "$file" --json
part=avr8:LE:16:default@32
kuna functions "$file" --target "$part"
kuna disassemble "$file" 0x100 --target "$part" --count 1
kuna decompile "$file" 0x107 --target "$part"
kuna read "$file" codebyte:0x221 --bytes 13 --target "$part"
kuna xrefs "$file" --to mem:0x200 --target "$part"
```

`targets --json` gives the same `start`, `segments` and `targets` as the
[browser](web-integration.md), each `start` with its `start_hex`. The file uses **byte addresses**. `start` is
null when there is no start record. The loader starts at the declared entry
and reset vector when present, otherwise at the first complete word. Gaps
stay unmapped. The text records have no linear file offset: `read --json`
reports `intel-hex` provenance and a null `file_offset`.

On the other commands, code addresses are **words**. Flash byte `0x200` is
word `0x100`. Its `call 0x20e` names a byte offset in assembly, but the
callee is at word `0x107`. Sizes and `--bytes` still count bytes. `read` can
also name the byte view of flash (`codebyte`, up to the processor's `LPM`
limit). `strings --json` adds `address_byte_offset` for a string starting
inside a word. Data memory (`mem`) is separate: `xrefs` can show who reads
`mem:0x200`, but those SRAM bytes are not in this file. In JSON, `to_space`
qualifies such an edge and `space` qualifies a non-code target or result.
For HEX, `xrefs --from 0x100` treats `0x100` as a function start even when
only a reset jump reaches it. The project README reports its entry in words.

The same `--target` works for `raw-pcode`, `decompile-all`,
`decompile-project` and `decompile-graph`. `--raw-image` always requests the
literal file bytes instead. No other processor profile is inferred from HEX.

### Headerless raw images

`--raw-image` loads a file that has no object header. It is separate from
`decompile --raw`, which still means “also print raw p-code.” A raw image must
name its decoder with `--target <SLEIGH-language-id>`, map file offset zero with
`--base <address>`. Decompilation and inventory also need a numeric entry:
`decompile` uses its positional address, and the inventory commands accept
repeatable `--entry` or `--addr` values. `disassemble`, `read`, and `raw-pcode`
take a numeric address or range instead and do not discover functions.

```bash
kuna decompile payload.bin 0x4001 --raw-image \
  --target ARM:LE:32:v4t:default --base 0x4000 --isa thumb

kuna functions payload.bin --json --raw-image \
  --target ARM:LE:32:v4t:default --base 0x4000 \
  --entry 0x4001 --isa thumb
```

The primary file is one contiguous executable mapping. Repeat
`--raw-region SPACE:BASE:MODE:FILE` to add independent dumps. Use the target's
exact SLEIGH space name, a hexadecimal base in that space's address units, and
`r` for read-only bytes, `rw` for writable data, or `rx` for executable code.
Only the default code space accepts `rx`. Regions in one space cannot overlap;
the same number in another space refers to different bytes. Use `rw` for RAM
snapshots so the decompiler does not treat their contents as constants.
`decompile-project` defines the objects whose bytes a data region holds with
those initial values, for `r` and `rw` alike.

```sh
kuna decompile flash.bin 0x100 --addr --raw-image --target avr8:LE:16:default:gcc \
  --base 0x100 --raw-region mem:0x200:rw:sram.bin --raw-region code:0x400:rx:boot.bin
```

Here flash starts at code byte `0x200`, SRAM at data byte `0x200`, and the
second code bank at code byte `0x800`. Multi-region `read --json` names the
backing dump in `source_file`; `provenance` offsets count bytes in that file.
A listing stops at the boundary of the selected dump. `fid query` accepts the
same `--raw-region` mappings as `functions` and hashes selected code banks only.

Base and
entry values use the selected language's address units, so address `1` in a
two-byte word-addressed code space selects file byte offset `2`. The mapping is
checked for arithmetic and address-space overflow, and an entry outside all
executable ranges is rejected. Duplicate entries collapse. ARM32 raw input requires
`--isa arm|thumb`; odd ARM function pointers are normalized to their underlying
even byte address before validation. Other addresses retain every input bit, so
an odd ARM data or property address still selects the odd byte.

An x86 real-mode image (`x86:LE:16:Real Mode`) also needs its code segment, the
CS that a linear address is CS*16 + IP in. A file that ends inside the first
64 KiB runs with CS 0 (a `.COM` program at `--base 0x100`, a boot sector at
`0x7c00`); any other file of at most 64 KiB is one segment that starts at its
base paragraph (`--base 0xf0000` is `F000:0000`). A larger file states no
segment: its near branches past the first 64 KiB decode as the linear sum of
the next address and the displacement, until a far call or jump names the
segment of its target.

Raw images carry no symbols, so there is no object-backed discovery tier to
run; `rawdiscover` sweeps the executable bytes for direct call
targets and hands them, with the seeds, to the ordinary recursive descent, so
`functions` reports what the image calls rather than only what you typed:

```bash
$ kuna functions fw.bin --json --raw-image \
    --target Cortus:LE:32:APS3:default --base 0x80000000 --entry 0x8000010c
#   "count": 556
```

`--entry` therefore seeds the load without *selecting*: an unfiltered
`decompile-all` decompiles the discovered inventory, not just the seed. `--addr`
still does both, so it remains the way to narrow a raw run to named addresses.
A function no direct call reaches and no seed names is still undiscovered;
`--define-function` or `--assert function` declares it. Named `--functions`, section-relative selectors,
`--slice`, `--summary`, and `--reachable-from` are rejected. `decompile-graph`,
`xrefs`, and `strings` still require object metadata. A headerless file used
without `--raw-image` reports the required raw-image command shape, including when its first byte is
`<`; only a parsed document containing `<binaryimage>` is treated as XML. Quoted
console filenames preserve paths containing whitespace; the interactive spelling
is `load raw <target> <base> <entry[,entry...]> <filename>`, where the target may
be quoted too, as the DOS target needs: `load raw "x86:LE:16:Real Mode:default"
0x0 0x70 dazzle.exe`.

On raw Thumb, an unconditional direct call whose decoded caller reads `r0`
can help recover the wrapper's return value even when only the wrapper is
selected. A call found only by the sweep is not evidence, and explicit
prototypes and bounds still take precedence.

**Failure contract (DIV-45).** A function whose decompile pipeline aborts is
*loud*:

- **exit code `1`** — the same code as a run-level error (no such function, no
  architecture, no C at all). Exit `0` means the pipeline completed.
- **stderr** carries `error: decompilation failed for <fn> in <binary>:
  <reason>`, followed by `note: decomp_dbg stderr:` and the console's own
  stderr (the panic line and its source location), truncated at 2000 chars.
- **stdout still carries the recovered shell**, whose body comment names the
  same reason: `/* WARNING: decompilation failed: <reason> */`. A shell with
  the generic `/* WARNING: structured blocks unavailable (structuring
  declined) */` means the pipeline *ran* and produced no structured blocks —
  a different failure.
- **a render past the budget prints nothing**: when printing runs past what
  the drive left of `--max-fn-seconds`, the console's `print C` refuses, stdout
  is empty, and stderr carries `error: decompilation failed for <fn> in
  <binary>: per-function decompile budget exceeded (<N> s) in rendering C` and
  the `--max-fn-seconds` note.

**Load and analysis failures (DIV-90).** `kuna decompile` runs the engine in a
subprocess, so it recovers *why* a run failed from the console transcript — and
reports it in the same words `decompile-all` / `functions` / `decompile-project`
use, so one failure reads identically from all four commands:

- **the binary could not be loaded** — `error: could not build an architecture
  for <binary>: <reason>` (e.g. `Non-global scope has empty name`, `No sleigh
  specification for x86:LE:64:default`, `not in recognized object file format`),
  exit `1`. The older `could not build an architecture for <binary>
  (unsupported/!recognized binary)` is now only the fallback for a transcript
  that carried no reason at all.
- **the analysis commit failed** — `error: read symbols (analysis commit)
  failed: <reason>`, exit `1`, **and no C**. The console keeps its session alive
  after a failed `read symbols`, so C *can* still be rendered, but from a program
  whose debug facts were applied only up to the failing step and cannot be
  re-committed; that C used to be printed with exit `0`, indistinguishable from a
  binary with no symbols at all. Naming whichever analysis pass is implicated
  is the way to get a run through.

The abort itself is not fatal to the console session (`decomp_dbg` prints
`Skipping <fn>: <reason>` and keeps going, so datatest `<stringmatch>` rules
still evaluate); the CLI is what turns it into a non-zero exit.
`decompile-all` / `decompile-project` / the WASM front-end are unaffected: a
failed function stays a per-function `error` record and never aborts the batch
(its text now carries the real panic message instead of `panic with non-string
payload`).

## `kuna decompile-all` / `kuna functions` — whole binary, machine-readable

```bash
kuna functions ./a.out --summary --json                # where do I start?  (~1 KB)
kuna decompile-all ./a.out --json                      # every CODE-backed function
kuna decompile-all ./a.out --functions main,parse --json
kuna decompile-all ./module.o --addr .text+0x660 --json
kuna functions ./a.out --json                          # full callable-symbol inventory
kuna functions ./a.out --sort size --limit 10          # the ten biggest functions
kuna functions ./big.bin --json --jobs 16              # the same answer, 16 decode lanes
kuna decompile-all ./a.out --reachable-from main --json    # only what main touches
kuna decompile-all ./a.out --json --jobs 12            # 12 processes (see the --jobs contract)
kuna decompile-all ./a.out --functions main,parse --json
kuna decompile-all ./a.out --json                      # every CODE-backed function
```

The whole-binary surface (the benchmark + LLM path). Runs **in-process**
(`kuna_console::engine::bootstrap_from_object` → `commit_pending_analysis` → loop
`decompile_func` + `print_c`), loading + analyzing the binary **once** instead of
`kuna decompile`'s subprocess-per-function (≈10×+ faster on a many-function binary).

### `--functions` / `--addr` — a selection, inline or from a file

`--functions a,b,…` selects functions by name or alias, and `--addr` by address,
`.section+0xOFF` or `INDEX:0xOFF`. Both are repeatable and add up, and a function
that both select is decompiled once. Either one reads its list from a file when the
value starts with `@`, so a selection of any size fits on a command line. The same
holds on `decompile-project` and `decompile-graph`, for a raw image's `--entry`, and
for `kuna fid query --addr`:

```bash
kuna functions ./big.exe --json --sort size --limit 500 | jq -r '.functions[].address_hex' > big.txt
kuna decompile-project ./big.exe -o proj --addr @big.txt
kuna decompile-all ./a.out --functions @names.txt --json
grep -v TODO worklist.txt | kuna decompile-all ./a.out --addr @- --json
```

The file holds one entry per line. Blank lines are skipped, `#` starts a comment
that runs to the end of its line, and the spaces around an entry are trimmed. A line
is one whole entry: a `--functions` file is not split on commas, so it can name
`operator new` or a demangled name that contains a comma, which the inline list
cannot. In a `--functions` file a `#` starts a comment only at the start of a line
or after a space or tab, because a name kuna prints can hold one: the Swift thunk
`M.T.vtable#2.method`, the Rust closure `f::{closure#0}`. A line of an `--addr`
file is anything `--addr` takes, or a `--define-function` line
(`start[-end][=name]`), which selects its start. The boundaries file kept for
`--define-function @FILE` therefore also selects the functions it declares:

```bash
kuna decompile-project ./packed.exe -o proj --define-function @bounds.txt --addr @bounds.txt
```

`--rva OFFSET` selects like `--addr` at the image base plus `OFFSET` (the base is
described under `kuna decompile` above). It is repeatable, it reads `@FILE` the
same way, and a `--define-function` line in its file selects the image base plus
the line's start. The selection keeps the command-line order across `--addr` and
`--rva`:

```bash
kuna decompile-project ./app.exe -o proj --rva @pdata_rvas.txt
```

`@-` reads the list from standard input, once per command line. A second `@-` is
refused, and so is a terminal. A value that starts with `@@` is that value with one
`@` removed. That is how to select a name that itself starts with `@`, such as the
MSVC `__fastcall` name `@check@8`: `--functions @@check@8`. Inside an inline comma
list (`--functions main,@check@8`) and inside a file, `@` is an ordinary character.
`kuna decompile` takes one function, not a list, so its positional target is
never read as a file.

A file that cannot be read, a file that lists nothing, and a bad entry are usage
errors (exit 2). The message names the flag, and for a bad entry the file and line:

```console
$ kuna decompile-all ./a.out --addr @picked.txt
error: --addr @picked.txt:3: invalid address "mian"
```

An empty list is refused rather than read as no selection, which would decompile
the whole binary. A name the image does not carry is the usual `warning: no
function named …` for that name, and the run goes on with the rest. Each address
is one binary search of the inventory, so a long list costs little on its own: on
`libLLVM-15.so.1` (98,598 functions), selecting all 98,598 addresses from a file
adds less than a second to a load of about 10 s.

### Triage — narrowing the run

An unfiltered whole-binary answer is only usable if the caller can narrow it
*before* it is produced: a 211 KB PE crackme is 1,150 functions and **5.9 MB** of
`decompile-all --json`, which is more context than the question is worth. Both
surfaces therefore take the same selection flags, and they choose which entries
the run *has* — `decompile-all` decompiles only what survives them, so narrowing
is what makes the run cheap as well as small.

| Flag | Selects |
|---|---|
| `--filter REGEX` | functions whose name — or any alias — matches (unanchored [Rust `regex`](https://docs.rs/regex) syntax; `(?i)` for case-insensitive) |
| `--min-size N` / `--max-size N` | functions whose inventory `size` is within the inclusive bound |
| `--reachable-from <name\|0xaddr>` | the named function plus everything it reaches through the call graph |
| `--sort addr\|size\|name` | ordering — `addr` (default) ascending, `size` **largest first**, `name` ascending; every key breaks ties on the address, so a narrowed run is reproducible |
| `--limit N` | keep the first N after sorting |

Filters compose (they intersect), and a selection that matches nothing is an
answer, not a failure: it exits 0 with `count: 0`. The zero-discovery verdict
below stays attached to *discovery*, so it can never fire because a filter was
too narrow. `--filter` / `--min-size` / `--max-size` / `--limit` are pure
inventory arithmetic and cost nothing extra; `--reachable-from` additionally
walks the program once.

That verdict counts **bodies**, not inventory rows, on `functions` and
`decompile-all` alike. The inventory keeps an import pointer slot as an entry so
that a call to an import renders its name, and an image can consist of nothing
else: a NEOLite-packed PE that flags every section `INITIALIZED_DATA|READ|WRITE`
enumerates its six imported Win32 names and not one body. The six names are still
listed — they are what the packed stub is going to call, which is exactly what a
caller wants from that file — and the run still reports the failure:

```console
$ kuna functions ./packed.exe --json
{"binary":"./packed.exe","count":6,"total":6,
 "error":"no functions discovered in ./packed.exe: its entry point 0x4f7001 lies in
          section .NEOpack, which the image does not flag executable -- pass
          `--define-function 0x4f7001` to decompile there anyway",
 "functions":[{"name":"GetProcAddress", …}, …]}
$ echo $?
1
```

`--reachable-from` is the "what does the entry point actually touch" question,
answered with **`kuna xrefs`' own reference edges** (`kuna-analysis`'s
`listing::xrefs`) rather than a second call-graph model that could disagree with
them. A call, a tail jump, and an *address-taken function pointer* all count as
edges — the third one matters: on a glibc ELF `_start` reaches `main` only
through the pointer it hands `__libc_start_main`, and a callback registered with
`CreateThread` or `atexit` is likewise code the caller reaches. A `call qword ptr
[__imp_X]` reaches the import it names, so a Windows program's API calls are
edges like any other. A materialized
address that does not land on a known function entry is a string or a global, not
a callee, and is not an edge. The operand resolves as a name first and only then
as bare hex, so a function genuinely called `abc` is never read as `0xabc`. A
name that resolves to nothing exits 1.

On the 211 KB PE above, pointing `--reachable-from` at the one function that
references the challenge prompt (found with `kuna xrefs --to` on the string) cuts
the run from 1,036 decompiled functions to 307 — **5,943,701 bytes / 11.5 s down
to 876,577 bytes / 2.5 s**, with the answer still inside it. Adding `--min-size
256 --sort size --limit 10` brings it to 115,667 bytes / 1.8 s.

Buffered `decompile-all`, `decompile-project` and `decompile-graph` make scalar address arguments
compatible with character-pointer parameters declared by other successful
functions in the same output. This conversion adds a cast without narrowing
the local variable. It also applies to filtered selections, `--jobs`, and
`--option protoorder off`; the option below controls inference. A callee omitted
from the output supplies no declaration for this conversion. Standalone and
streamed output do not perform this batch reconciliation.

The same three commands compare the calls made through a field of a structure
kuna recovered. Where every call in the output states one type, the field is
declared with it and the calls print without a cast; where they do not, the field
stays `void *` and each call is cast:

```c
    void (*field_0x18)(long);      (*a0->field_0x18)(a0->field_0x28 + 3);
    void *field_0x20;              (*(void (*)(long,long))a0->field_0x20)(a0->field_0x28 + 1,a1 + 2);
```

The declaration is in the `decompile-project` header and, with
`--option structdefs on`, in each function's definitions and its `types`. A
selection compares only the functions it prints. `kuna decompile`, which sees one
function, and `decompile-project --stream`, which writes each function as it
finishes, keep `void *` and every cast.

An import's stub, whose jump kuna cannot follow, is defined as
`unsigned long strfry(KUNA_ANY_ARGS)`: kuna does not know what the import takes,
and `(void)` would say it takes nothing. The header of a `decompile-project`
export or a unit defines the macro; the text of `decompile-all` and the `code` of
the JSON documents only name it. `kuna decompile` without `--json` prints `(void)`
there. To state the parameters, name them:
`--assert 'prototype strfry char *strfry(char *s)'`.

### `--option protoorder` — decompile callees first (on by default)

`decompile-all` used to decompile in address order, so each function was typed
from its own evidence and what one function recovered about its parameters never
reached the calls to it. It now orders the run by the call graph — callees before
callers — and each callee states the types its own recovery found for the callers
still ahead of it, so a call's arguments carry the types the callee actually has.
The output is still emitted in address order; only the decompile order changes.

```bash
kuna decompile-all ./fmt | grep sub_3700          # unsigned long sub_3700(FILE *a0,char *a1)
kuna decompile-all ./fmt --option protoorder off  # unsigned long sub_3700(FILE *a0,unsigned long a1)
```

The default value is `cycles`, which states ONLY types: nothing is locked, so no
call gains an argument and every call recovers its own argument list as `--option
protoorder off` does. The one argument a call can lose is a trailing register
argument that `argclobber` (on by default) drops when the callee's stated list and
its body both say nothing reads that register; under `cycles` that can now happen
at a call to a recursive function too.

A recursive function states its types too: a cycle has no callee-first order, so
its members are decompiled once each, the ones something outside the cycle calls
last, and each states what it recovered as it finishes.
`--option protoorder types` is the same without recursive functions, which then
state nothing, so every caller of a self-recursive string walker such as gnulib's
`quotearg_buffer_restyled` keeps an integer where the walker takes a `char *`:

```bash
kuna decompile-all ./cp | grep 'sub_a6db('                            # void sub_a6db(char *a0,char *a1,char *a2)
kuna decompile-all ./cp --option protoorder types | grep 'sub_a6db('  # void sub_a6db(unsigned long a0,unsigned long a1,long a2)
```

A stated type is one more vote about the value passed, not a declaration the
argument is converted to: where the caller's own evidence wins, the argument
renders exactly as it does with the option off. Where the vote
wins, the spelling can change beyond the type: a constant it makes a pointer
prints with a cast (`caller((unsigned char *)0x402000,3)`), a character pointee
it guesses can split a wide constant store into character stores of the same
bytes (any other pointee narrower than a constant the caller stores through the
pointer refuses the vote), and an unsigned vote can make a parameter unsigned. The vote is refused outright where the caller
knows better: the argument is the address of a stack object (a pointer vote
there would re-lay the frame), the value comes from a declared parameter or a
global, another call reads the same value as a different kind of thing (pointer,
integer, float), the value or its register disagrees with the vote about being
a float, a pointer vote lands on a constant inside a function's code (a Thumb
function address would print as `&sub_8130[1]`), or what the caller loads and
stores through a pointer disagrees with the pointee the vote would give it. `--option protoorder lock` also states the callee's recovered ARITY,
which collapses a caller that over-recovered but fabricates parameters where the
callee's own recovery over-counted; it is opt-in for that reason.
`KUNA_PROTOORDER_TRACE=1` prints what each function stated, or why it declined.

It is a whole-binary surface only: `kuna decompile` forks one `decomp_dbg` per
function and cannot see what another function's decompile stated, so the two
surfaces may disagree about a call's argument types. A run narrowed by
`--functions`, `--addr` or a triage filter, or one that selects a single function,
decompiles in address order and builds no call graph, unless the option is given by
name; then it orders the selection and says on stderr that a callee outside it states
nothing. A whole `--raw-image` run is ordered like an object file: its call graph is
walked over the bytes loaded at `--base`. An explicit `--option protoorder` is refused alongside
`--jobs N` (a statement is per-load state that does not cross a worker process);
a `--jobs` run that does not ask for it states nothing and says so on stderr, so
its output can differ from the serial run's (see the `--jobs` contract below).
`--option calleereginputs custom` (a callee-saved register argument on 32-bit
Windows, decided over every caller and callee of the image) and `usercall` (EAX,
ECX and EDX as well) ride the same whole-binary run. On a 32-bit PE that
Microsoft's linker wrote (it has a Rich header) `usercall` is the default of that
run and of a selection (below); every other run and image defaults to `on`. Only a
named value is refused or warned about: each is refused alongside `--jobs N`, and
`decompile-project --stream` and `decompile-graph` warn that it has no effect. A
selection (`kuna decompile`, `--addr` or `--functions` on
`decompile-all` or `decompile-project`) decides the selected functions and their
direct callees from the image's call sites. Each selected function is decided by
itself, with the result it has when it is selected alone, and may spend 1,000
instructions on it, its second decompile and its callees' counted: a larger
function or callee keeps the output of `on`, so `kuna decompile f` can print
fewer arguments than `decompile-all` does. Only the functions something is
decided for are decompiled again. `kuna decompile` decides by default in every `--mode`, in
text and in `--json`, with `--assert` and `--types` too; `--kassert` alone keeps
`on`. When either value is named it runs in process (`--raw`, `--regions`,
`--kassert` and `--decomp-dbg` are refused with it), and an address selection
keeps the preset's function discovery, which costs more. A whole-binary run
outside the callee-first order (`--option protoorder off`) says on stderr that it
decides nothing.

`decompile-project` takes the same order, under the same conditions. It has to:
both surfaces keep a `structsynth` ledger, which numbers `struct_N` in the order
the program is visited in, so an export that kept its own address-order schedule
put a different record under the same name — on coreutils `du` -O2, 29 of the 30
synthesized names meant something else in the exported header than they did in
`decompile-all --json`. `--option protoorder off` gives both surfaces the old
schedule. A streamed export (`--stream`) writes its `.c` in decompile order as
each function finishes and `decompile-graph` decompiles one function per row, so
neither takes the order; both produce the option-off output and say so on stderr
when it is asked for explicitly, rather than accepting it silently.

### `--option calleevote` — what every caller passes (on by default)

The callee-first run also works the other way. After the pass, a parameter a
function typed only as `void *` or `long` takes the type every call to it passes,
when that is one committed pointer (a record with a layout — a synthesized
`struct_N` or one the program declares — or a `char *`) and every caller is a
direct call the call graph knows: a function
whose address code takes, or the image stores as an aligned pointer-width word, has
callers nobody can list and states nothing. A name with no layout is not a
commitment: `FILE *` is voted only where the shell carries its fields
(`libctypes glibc`, the default on an x86-64 glibc ELF; not under `opaque`). The callee is decompiled once more
with that type as a vote its own uses can refuse. That second decompile is the
option's whole cost, so a function's printed length is what redoing it charges:
the redo pass may reprint 5% of what the first pass printed, shortest function
first, and one printing at most 32 lines is redone even once that is spent.
The default value `fields` also reads a one-field getter's lone field as a record field, for a function
whose callers are all known direct calls; a `qsort` comparator reads a field
the same way but keeps its `void *`.

Only an x86-64 image qualifies. The call graph reads one instruction at a time,
and on AArch64, ARM, MIPS, PowerPC, RISC-V and i386 PIC a function's address is
built from two instructions it does not join, so there, in a relocatable object
(`.o`), and in an image without section headers the option changes nothing. An
address kept as an offset from another one (a 32-bit offset table, a relative
vtable) is not seen either, and neither is a function pointer at an unaligned
offset of a packed struct in an image with no dynamic relocation for it.

```bash
kuna decompile-all ./calleevote_x86_64 --option calleevote off | grep peek_used   # long peek_used(void *a0)
kuna decompile-all ./calleevote_x86_64 | grep peek_used                           # long peek_used(struct_1 *a0)
```

`types` states only the callers' types; `off` restores the one-way run. Like
`protoorder` it needs the callee-first pass, so it is inert on `kuna decompile`,
a narrowed or `--jobs` run, `decompile-project --stream` and under
`--option protoorder off`.
`KUNA_CALLEEVOTE_TRACE=1` prints each decision and its reason.

### `--option callbacktype` — the prototype of the slot a callback is passed to (on by default)

A function reached only through a function pointer has no call site of its own,
so neither direction above reaches it. The library declares it anyway: `qsort`'s
fourth parameter is `int (*)(const void *, const void *)` and `signal`'s second
is `void (*)(int)`. When a function's address is handed to one of 23 such slots
(`qsort`, `bsearch`, `signal`, `atexit`, `pthread_create`, `scandir`, `nftw`,
`tsearch`, `glob` and the rest; the list is in `docs/spec/04-calls-and-prototypes.md`),
the run parks that declaration on it and decompiles that function again, after
every other function has been decompiled. Nothing else changes: every other
function, a direct caller of the callback included, prints exactly what it
prints with the option off. A declaration that is exactly the signature the body
already printed is not parked:

```bash
kuna decompile-all ./callbacktype_x86_64 --option callbacktype off | grep -E '^(int|void).*(by_key|on_int)\('
# int by_key(int *a0,int *a1)
# void on_int(void)
kuna decompile-all ./callbacktype_x86_64 | grep -E '^(int|void).*(by_key|on_int)\('
# int by_key(void *a0,void *a1)
# void on_int(int a0)
```

The declaration closes the parameter list, so it has to be exactly right. It is
refused when a declared prototype already exists (DWARF, `--assert`, the library
tables), when two slots disagree, when the address goes anywhere the slots do
not explain (exported, stored in data, a relocation target, used a second time
by the body that registered it), and when the function's own body contradicts
the declaration: more inputs than it declares, fewer while something also calls
the function directly, an input or a returned value wider than the declared
storage (a `struct ctx *` routine cast into `signal`'s `int` slot, a `long`
comparator cast into `qsort`'s), a `void` slot on a body that returns a value, a
value-returning slot on a body that computes none, or a computed value narrower
than the declared return whose upper bytes the machine code does not clear on
every path (a `char` comparator that is `mov (%rdi),%al; sub (%rsi),%al` leaves
the rest of `eax` as its caller left it). A direct call the caller already
printed refuses it when it passes another number of arguments than the
declaration (clang -O0 passing an `idiv` remainder left in `rdx`, clang -O2
forwarding its registers untouched and printing no argument), uses a result the
declaration does not return, or reads more of the return register than the
declared return holds; so does a direct call from code the run did not
decompile. A handler that never reads
its signal number and that nothing calls directly does gain the parameter, as
DWARF gives it; `--json` exports it with empty `line_numbers` and `addresses`.

Only an x86-64 image qualifies, for the reason `calleevote` gives. Like
`protoorder` it needs the callee-first pass, so it is inert on `kuna decompile`,
a narrowed run, `decompile-project --stream`, under `--option protoorder off`,
and on a `--jobs N` run that does not name it; naming it alongside `--jobs N` is
refused. `KUNA_CALLBACKTYPE_TRACE=1` prints each park or refusal and its reason.

### `kuna functions --summary` — orientation in one call

```bash
kuna functions ./crakersme.exe --summary --json    # 2,820 bytes
```

The first call to make on an unknown binary: it answers *where do I start*
without emitting a function list at all, let alone pseudocode.

For an explicit Rust signature comparison on a linked x86-64 ELF image:

```bash
kuna functions ./fmt --summary --json --rust-signature-manifest ./rust-signatures.json
```

The manifest identifies an external corpus, the candidate profiles to compare,
and the exact bytes of each signature bank. Relative paths resolve from the
manifest's directory. Nothing is downloaded, renamed, or used to relax compiler
ABI/layout guards. Matching runs once against the image's final accepted Listing.

```json
{
  "corpus": {"identity": "angr/flirt_signatures", "pin": "<immutable corpus revision>"},
  "candidates": [{"version": "1.88.0", "optimization": 3}],
  "signatures": [
    {"path": "inline/1.88.0-O3.sig", "sha256": "<64 lowercase hex digits>",
     "version": "1.88.0", "optimization": 3, "bank": "inline"},
    {"path": "no-inline/1.88.0-O3.sig", "sha256": "<64 lowercase hex digits>",
     "version": "1.88.0", "optimization": 3, "bank": "no-inline"}
  ]
}
```

Unknown or duplicate JSON fields, duplicate candidates/banks/files, invalid
versions or optimization levels, unrequested profiles, unreadable files, and
SHA-256 mismatches are errors. Both banks must be present for every requested
candidate before the report can select a unique profile. An omitted bank is
reported as `incomplete`; a listed file that cannot be read is an error.

Only this flag adds the top-level `compiler_provenance` and
`rust_signature_profile` fields. Compiler provenance retains raw `rustc_records`
and embedded Rust `source_commits`; a compatible signature profile is a separate
measurement. The profile report contains the manifest hash, corpus identity/pin,
verified source paths/hashes, candidate and bank scores, matched addresses/names,
and `status`: `unique`, `ambiguous`, `incomplete`, `no_matches`, `no_candidates`,
`unsupported`, or `unavailable`. Only `unique` has a `selected_profile`; ties have
`tied_profiles`. A unique best score does not prove the compiler's nominal version.

`comment_profile_hint` optionally suggests a complete requested O3 profile
from consistent stable ELF `.comment` records. The `basis` is `exact_version`,
`same_minor` for an older patch in the same minor, or `newer_than_available`
when the compiler's minor exceeds the requested O3 range for that major.
Prereleases and gaps within that range omit the hint. Compatibility scoring
and any use of matched names require their own signature evidence.

The flag requires `functions --summary --json`, cannot be repeated, and does not
accept raw images, slice/target/ISA selection, image-selection options, assertions,
or function-definition overrides. Unsupported image formats or unavailable
analysis retain an explicit report status instead of guessing a profile.

Use `kuna rust-signatures check --json` to check a locally provisioned corpus
without opening an image. An explicit `--manifest PATH` overrides the default
manifest. The default is `kuna/rust-signatures/x86_64/linux/manifest.json` in
the user data directory. On Linux this is an absolute `XDG_DATA_HOME` or
`$HOME/.local/share`. macOS uses `$HOME/Library/Application Support` and Windows
uses `LOCALAPPDATA`.

The check verifies the manifest's format, hashes and banks. It returns
`ready` and exits zero when both banks are present for every requested profile.
`absent`, `incomplete` and `invalid` exit nonzero. A validated manifest's
inventory includes the corpus identity, manifest hash and the profile and
verified bank counts. Install the manifest and its bank files locally before
checking them. Analysis still takes an explicit manifest path for either
reporting or application.

To apply names from a manifest you trust, request application separately:

```bash
kuna functions ./fmt --json --apply-rust-signatures ./rust-signatures.json
kuna decompile ./fmt '<recovered raw symbol>' --apply-rust-signatures ./rust-signatures.json
kuna decompile ./fmt 0x154a20 --json --apply-rust-signatures ./rust-signatures.json
```

Application requires a complete comparison and a unique positive profile. Only
exact raw symbol/address pairs accepted by both banks of that profile become name
proposals. Existing loader and metadata names, name ownership, and conflicting
FID/FLIRT matches still take precedence. Caller function declarations and
assertions retain their precedence. This supplies names only; it does not infer
compiler identity, types or ABI layouts, and it leaves the JSON schema unchanged.

The manifest is evaluated once before function selection. Inventory and
single-function text/JSON use the same analysis defaults, including discovery
when selecting an address; explicit `--option` choices still apply. Unsupported
images, incomplete or ambiguous profiles, and absent bank agreement are errors.
`--apply-rust-signatures` cannot be repeated or combined with the report-only
flag. It rejects archive inputs before member listing, selection or fan-out, as
well as byte overlays, raw images, slice/target/ISA/image-selection changes, `--jobs` values other than `1`, and batch/project/graph commands. Single
function application uses the in-process engine for text and JSON and rejects
`--raw`, `--regions`, `--kassert`, `--decomp-dbg`, and `--engine`.

```json
{"binary":"…","count":1150,"total":1150,"error":null,"warnings":[],
 "summary":{"entry":{"name","address","address_hex"},
            "main":{"name","address","address_hex"},
            "reachable_from_entry":334,"no_callers":714,"code_bytes":171971,
            "size_buckets":[{"bucket":"0","min_size":0,"max_size":0,"count":114}, …],
            "largest":[{name,address,address_hex,aliases,size}, …],
            "runtime":[{id,version,hint,actionable}, …],
            "limits":{"maxinstruction":100000,"jumptablemax":1024,
                      "over":[{name,address,address_hex,size,instructions,
                               over_maxinstruction,
                               switches_over_jumptablemax:[{address,address_hex,cases,read}]}]}}}
```

- `entry` is the **image's declared entry point** (a PE `AddressOfEntryPoint` is
  the CRT startup, not `main`), named with kuna's best name for it, or `null`
  when the format declares none. Always a virtual address: a Mach-O `LC_MAIN`
  states its entry as a `__TEXT`-relative file offset, and it is rebased here
  (`0x1000005b0`, not `0x5b0`).
- `main` is the program's own entry function: the first of `main`, `wmain`,
  `WinMain`, `wWinMain` the inventory names (as a name or an alias), or `null`.
  On a stripped PE that name comes from the CRT-startup scan, which
  follows the in-image CRT startup to the function it calls, so `entry` and
  `main` together answer both "where does the image start" and "where does the
  program start". The text form prints it as `main\t0x<addr>\t<name>`.
- `reachable_from_entry` counts *discovered* functions the entry point reaches,
  and is `null` when there is no entry point or nothing was decoded at it (a
  packed image); `no_callers` counts *selected* functions that no CALL site
  references — the roots and the dead code. Both come from the same xref edges
  `--reachable-from` walks.
- `size_buckets` partitions the whole extent domain (`0`, `1-15`, `16-63`,
  `64-255`, `256-1023`, `1024-4095`, `4096+`), so nothing falls between buckets;
  `max_size` is `null` on the open-ended one.
- `largest` holds the `--limit` biggest functions, 10 by default.
- `warnings` lists the loader's header repairs for this image (a dropped ELF
  section table, a repaired PE DOS `e_magic`, a clamped PE data-directory count),
  one string each, in the order they were applied — the same lines the run prints
  on stderr, without the `[kuna] ` prefix. Empty for a well-formed image.
- `limits` names the selected functions a decompile would hit an engine budget
  on, measured off the same reference walk and never by decompiling.
  `instructions` counts the function's own descent: fall-through, branches and
  the switch cases the walk read, stopping at every other inventory entry. Code
  two functions share (a gcc `.cold` fragment that jumps back into its parent)
  counts for both. Counting stops at `maxinstruction + 1`, so a function over
  the budget reports exactly that; raise `--option maxinstruction` to measure
  further. `over_maxinstruction` is `instructions > maxinstruction`.
  `switches_over_jumptablemax` lists each dispatch whose table is longer than
  the live `jumptablemax`, under the function whose extent contains it: `cases`
  is the count its range check states (`null` when there is none and the read ran
  into the ceiling), `read` how many entries were followed (`0` when the ceiling
  is below the two entries a table needs). Both ceilings honour `--option`, so
  re-running with a higher `jumptablemax` reads the whole table and re-measures
  the body it reaches. On the in-repo MSVC fixture, whose one switch has four
  cases:

  ```console
  $ kuna functions pe_switchdelta_x86_64.exe --summary --json --option jumptablemax 2 | jq -c .summary.limits
  {"maxinstruction":100000,"jumptablemax":2,"over":[{"name":"sub_140001040","address":5368713280,
   "address_hex":"0x140001040","size":128,"instructions":16,"over_maxinstruction":false,
   "switches_over_jumptablemax":[{"address":5368713309,"address_hex":"0x14000105d","cases":4,"read":2}]}]}
  $ kuna functions pe_switchdelta_x86_64.exe --summary --json --option jumptablemax 4 | jq -c .summary.limits
  {"maxinstruction":100000,"jumptablemax":4,"over":[]}
  ```

  The text form prints the same under a `limits` line.
- The triage flags apply: `--summary --reachable-from main` summarizes just that
  subgraph. `count` is what was selected, `total` what discovery found.
- `runtime` names what wrapped or built the image when native decompilation is
  not the whole answer, one `{id,version,hint,actionable}` row each (`[]` for an
  ordinary image):

  | `id` | Recognized by | `hint` |
  |---|---|---|
  | `dotnet` | PE data directory 14 (CLR header) non-zero | `managed .NET assembly: native decompilation shows only the stub; use ilspycmd` |
  | `nativeaot` | an ELF with sections named `__managedcode` and `.dotnet_eh_table`, or a PE that exports `DotNetRuntimeDebugHeader` or has `.unbox` and `.modules` sections; `version` is the ILC release in the `.comment` section | `NativeAOT (ILC 10.0.2) image: native code from C#; decompiles as native C, but method names need the .dbg sidecar or a NativeAOT metadata tool` |
  | `pyinstaller` | the `MEI\x0c\x0b\x0a\x0b\x0e` CArchive cookie; `version` is its Python version | `PyInstaller bundle (Python 3.12): extract with pyinstxtractor-ng` |
  | `nuitka` | `NUITKA_ONEFILE_PARENT` / `__nuitka_binary_dir` | `Nuitka-compiled Python: …; extract a onefile payload with nuitka-extractor` |
  | `autoit` | `AU3!EA06`/`AU3!EA05` in a PE | `AutoIt compiled script: extract the script with autoit-ripper` |
  | `upx` / `neolite` / `pklite` | `UPX0`/`UPX1` sections, `UPX!` in the first 4 KiB or a UPX PackHeader; the NEOLite stub; a PKLITE stub at the DOS entry point | `UPX packed: run 'kuna unpack'` |
  | `twinbasic` / `vb6` | `twinBASIC` / an `MSVBVM60.DLL` import name in a PE | the runtime model and what to use for P-Code |
  | `go` / `rust` | the toolchain verdict the loader already makes | informational (`actionable: false`); a `rust` row says `Rust binary (rustc 1.95.0): …` when the compiler is known |
  | `ppc32-pic-imports` | a PPC32 ELF whose `.plt` holds validated slots and whose code has r30-relative PIC stubs, in a run of a subcommand that prints import names (every noted one but `strings` and `read`) whose `--option`, mode preset (each subcommand's default mode, `auto`'s choice included) or `KUNA_PPC32PICIMPORTS` leaves `ppc32picimports` short of `abi` | `3 PPC32 PIC import stubs print as sub_; --option ppc32picimports abi may name them by proving r30 at every call (…)` |

  A `rust` row carries two more facts. `version` is the compiler release: the
  `rustc version` record of `.comment` (prerelease suffix kept, `1.89.0-nightly`),
  or, when the image has no such record, the stable release whose commit its
  standard library source paths name (`/rustc/<commit>/library/...`); `null`
  when neither identifies one release. `crates` lists the registry dependencies
  the image names in `registry/src/<index>/<crate>-<version>/` source paths, as
  sorted `{name,version}` rows (`[]` when it names none). Only crates that left
  a source path in the image appear, so the list is a lower bound.

  The PE walk does not insist on the `MZ` magic, so an image whose DOS header
  was damaged is still named even though it does not load. Every other
  subcommand that takes a binary (`decompile`, `decompile-all`,
  `decompile-project`, `decompile-graph`, `functions`, `disassemble`, `read`,
  `xrefs`, `strings`) prints each *actionable* row as one line on stderr before
  it runs, so a `--json` stdout stays the document:

  ```
  note: ./chat_client: PyInstaller bundle (Python 3.12): extract with pyinstxtractor-ng
  ```

  `--summary` prints no note unless the load itself fails; the text form lists
  the rows as `runtime\t<id>\t<hint>` lines, each `rust` row followed by one
  `crate\t<name>\t<version>` line per crate.

Without `--json` the same measurements print as tab-separated lines. `--summary`
is accepted on `decompile-all` too, where it short-circuits the decompile loop
entirely — asking where to start must never cost a whole-binary decompile. Both
surfaces load through the `functions` (inventory) driver bundle for it, so the
numbers a caller orients by are the ones `kuna functions` reports.

### The JSON documents

`--json` emits
`{binary,count,functions:[{name,address,address_hex,aliases,object_location,size,code,error,
unstructured_gotos,warnings:[{kind,message,line,address,address_hex}],
ranges:[{start,start_hex,end,end_hex}],line_mappings:[{line_number,addresses}],variables:[{name,type,kind,arg_index,
stack_offset,size,line_numbers,addresses}],types:[{name,definition,size}]}]}`, and with `--tokens` each record
also carries `tokens:[{text,kind,address,address_hex,function,function_hex,variable,global,global_hex,decl,type}]` and `tokens_error`
(see `--tokens` below) (`kuna functions --json` emits
`name`/`address`/`address_hex`/`aliases`/`object_location`/`size` per function; with
`--reachable-from`, which already walks the image, it also carries a top-level `limits`
object shaped like the `--summary` one over the listed functions, and the key is absent
otherwise, so the plain listing never pays for the walk). A record whose entry a
`--define-function` or `--assert function` declared also carries
`declared: {bytes: mapped|partial|unmapped}`, and a document in which a declaration is
not wholly mapped carries a top-level `notes` array of the stderr `warning:` sentences
(see `--define-function` above; the `--summary` document puts them in its `warnings`).
Neither key appears in a run that declared nothing.
A run whose FID pass was given a database (`kuna_fid_db`) also carries a top-level
`fid_databases` array saying whether it was loaded or why not (see `kuna fid` below).
`object_location` is `null` for linked images and undefined imports; for a relocatable
definition it is `{section_index,section,offset,offset_hex}`. A record selected (`--addr` or `--functions`)
inside another function's extent also carries `interior_to` (see `kuna decompile`
above): `{name,address,address_hex,offset}` of the function that holds it. `count` is what the
`functions` array holds. `kuna functions --json` also carries `total`, the count
before any triage narrowing; `decompile-all --json` carries `total` only when a
triage flag actually narrowed it, so an unfiltered whole-binary document — the one
the decbench backend and `kuna decompile --json` read — carries the same keys as
before plus `unstructured_gotos`. That is how many jumps in `code` the Rust
back-end had no form for and rendered as a diverging `panic!` instead of a
translation; it is `0` on every C render, and a non-zero one is also spoken as a
`note:` on stderr. It does not change the run's verdict — a record with a
`null` `error` and a non-zero `unstructured_gotos` is usable output with named
lossy sites, which is what makes it worth filtering or re-running on.
`warnings` lists the analysis warnings the engine wrote into `code` as
comments, one `{kind,message,line,address,address_hex}` per warning in the order it wrote
them, so a consumer can tell a truncated body from a clean one without parsing
the C. It is always present, `[]` for a function with none and for a failed
one. The entries come from the engine's own warning records, not from the text:
a comment that only spells a warning (an `--assert comment` reading
`WARNING: ...`, a storage comment, the original name a Rust or Go render keeps
above the prototype) is never listed. `message` is the engine's text less its
`WARNING: ` marker (`Subroutine does not return`, `Bad instruction - Truncating
control flow here`), the same under both `warnstyle` values, though `inline`
prints it as a slug; `line` is the 1-based line of `code` carrying its comment,
which joins to `line_mappings`. `address` is where the engine recorded a body
warning: the bad instruction, the unresolved indirect jump, or the address a
flow cut at the budget, out of bounds or into unmapped memory went to (for
`unmapped-flow` no instruction is there; its `message` names the one that
flowed there). A header warning carries the function's `address`; `address` (and
`address_hex`) is `null` only for `structuring-declined`, the printer's own note on a body it
has no structure for. `kind` is a stable code: `bad-instruction` and
`unimplemented-instruction` for decode failures; `instruction-limit` for a flow
cut at the instruction budget; `jump-as-call`, `jump-as-return` and `jumptable`
for an indirect jump left unresolved or a jump table only partly recovered;
`out-of-bounds`, `unmapped-flow` and `funcboundflow` for flow that left the
function's extent or the mapped image; `weak-relocation` for a reference to an
undefined weak symbol in a relocatable object whose null check could not be
modeled; `structuring-declined` for a body the printer could not structure;
`unset-read` for locals the body reads and never sets, named with their
registers or stack slots (option `unsetreads`); the slug
`warnstyle inline` prints for any other warning it abbreviates (`no-return`,
`tail-call`, `branch-flip`, `return-dupe`, `inlined`, ...), less its ` xN`
count; the producer tag of a kuna warning (`calltrampoline`, `overlapbranch`,
`tailcallframe`, ...); and `other` for the rest. Like `unstructured_gotos`, a
warning does not change the verdict: `error` stays reserved for a function that
failed to decompile, and the exit status is the same with or without warnings.
A document in which some function ran into bytes that do not decode also
carries a top-level `bad_instruction_functions`: how many records list a
`bad-instruction` warning. Such a function still counts as decompiled, so a run
decoded in the wrong mode can report no failure while every body is noise; this
number is how a caller notices without reading the records. The key is absent
when the count is 0, so a clean document is unchanged.
A variable's `kind` is `arg` for a parameter, `stack` for a local with a frame
offset, and `register` for a local the C declares outside the stack frame (a register,
a temporary, or a value with no storage of its own). A `register` row carries the
declaration's own name, so it joins to its declaration line in `code`, and its type
spelled as the other rows spell theirs (`char[16]` for `char v1 [16];`); its
`stack_offset` and `arg_index` are `null`.
`line_mappings` maps 1-based
lines in `code` to sorted, unique machine-instruction VMAs, as numbers only (see
*Addresses in JSON output*). Variable `line_numbers`
come from the printer's `varref` tokens; variable `addresses` are the union of the
mapped instruction addresses on those lines. Both are empty when no backed use is
emitted. The references are captured from Kuna's markup emitter and resolved against
the live p-code IR, rather than inferred from the rendered text. A conditional branch
belongs to the line of the condition it tests. The ordinary
plain-text renderer still produces `code`, so its bytes are unchanged.
Reported variables are joined to native varrefs by ABI or stack storage and recovered
high-variable identity; a `register` row by the high-variables its declaration covers. Multiple high-variable fragments are combined only when they
share the reported name and their stack storage lies inside the reported variable's byte
range, or when a stack-address constant names its base. This lets element uses contribute
to an array's evidence without crediting a same-named fragment from another frame object;
ambiguous name-only matches stay empty.

Per-function `size` is the entry's byte extent, and both surfaces report the same
number with the same meaning — it is an **inventory** fact, measured without
decompiling, so `kuna functions --json` alone is enough to rank a binary's functions
by weight (the "decompile the three biggest functions" first move costs one call, not
a whole-binary run). It is an **upper bound**: the address-contiguous clip from the
entry to the next entry, or to the end of the containing CODE section, whichever comes
first — so inter-function alignment padding is counted in. Against ELF `st_size` over
the 1428 symbolized-fixture functions with ground truth it is never short, exact for
231, and overshoots by a median of 8 bytes (worst 52). An entry in no CODE section — an
import pointer slot, an undefined external — reports `0`, as does a function whose
extent could not be measured. An image with no usable section table at all (a
sectionless ELF; a corrupt one the loader recovers from the program headers) is clipped
against its executable load segments instead, so the last entry of a segment runs to
the end of that segment rather than to the end of a `.text` — looser, but still an
upper bound, where every entry used to report `0` and `--min-size 1` discarded the
whole binary.

On a 32-bit ARM raw image, a complete decoded walk can shorten the clip to
the last reached instruction inside it, including any gaps. The extent also
includes the literal pool bytes (and their preceding padding) that the function
loads or addresses, up to the clip. An unresolved path or an exhausted walk
budget keeps the clip. Mapped entry-only declarations can get the same
measurement without seeding the ordinary function inventory. Explicit
extents take precedence.

An MS-DOS executable or a `--raw-image` x86 real-mode program has no
section table, and its one CODE range is the whole load module, data segments
included, so there the extent ends where the function's flow does: from the entry to
the end of the last instruction reached from it before the next entry, calls not
entered, a call to a no-return function or a DOS exit ending its path, a fall-through
or jump into another entry ending it too (a conditional branch into one is followed,
as the decompiler follows it), and a `cs:` switch table followed to its cases. The
span is still contiguous from the entry and never longer than the clip: a switch
table between reached instructions counts, one laid out after the last instruction
(as Turbo C and Borland C place theirs) does not. An entry whose flow meets a
computed branch nothing resolves keeps the clip, and an address past the end of its
function's flow reports `0`. A caller needing the exact body must still decompile,
and the record's `ranges` is that body.

`ranges` lists the bytes of every instruction the decompile decoded for the
function, as half-open `{start,start_hex,end,end_hex}` ranges in address order,
joined where they touch, in the units of `address`. That takes in a branch's delay
slot, and code the decompile went on to prove dead, which the C leaves out. Where
`size` runs on through the alignment padding to the next entry, `ranges` stops at
the last instruction the flow reached, and a body laid out around another function
lists each piece. The instructions of a callee it inlines whole count as its own; a
callee with no branch or call, folded onto the call, adds none. Two records' ranges
can overlap, as a function's and its split-off `.cold` part's do where each jumps
into the other. A function whose C failed to render was decoded all the same and
keeps its ranges; one whose decompile failed has none. `--omit ranges` leaves the
key out.

`decompile-all --json --coverage` also carries a top-level `coverage` object after
`count`: how much of the image's executable code the run lifted and decompiled. It
measures the whole binary, so the run must keep every discovered function:
`--coverage` is refused with `--functions` or `--addr`, and with a triage filter that
drops a function. A byte that several records cover counts once.

- `executable_bytes` is what the image holds of its CODE sections. Where it has no
  section table, it counts the executable load segments, the same spans the `size`
  clip uses.
- `lifted_bytes` is the part of those bytes that some record's `ranges` cover.
- `decompiled_bytes` is the part covered by the `ranges` of the records whose
  `error` is `null`.
- `unlifted_nul_bytes` counts the NUL bytes no record covers. These are alignment
  fill and zero-filled tails far more often than code. Fill of any other byte, such
  as the NOPs and `INT3`s x86 compilers pad with, stays in the total, as does data
  laid out in the code (a literal pool, a switch table).
- `lifted_share` and `decompiled_share` are those two byte counts over
  `executable_bytes` minus `unlifted_nul_bytes`, to four places. They are `null`
  when that total is 0.
- `functions`, `decompiled_functions` and `unlifted_functions` count the records,
  the records with a `null` `error`, and the records with no `ranges`.

Without `--coverage` the document carries no `coverage`, so it stays the one
`kuna decompile --json` gives for the same selection. `--jobs` reports the same
figures as a serial run.

```bash
kuna decompile-all ./fauxware --json --coverage
#   {"binary": "./fauxware", "language": "c-language", "count": 21,
#    "coverage": {"executable_bytes": 990, "unlifted_nul_bytes": 32, "lifted_bytes": 853,
#                 "decompiled_bytes": 853, "lifted_share": 0.8904, "decompiled_share": 0.8904,
#                 "functions": 21, "decompiled_functions": 21, "unlifted_functions": 0},
#    "error": null, "functions": [..., {"name": "main", ..., "size": 195, ...,
#      "ranges": [{"start": 4196125, "start_hex": "0x40071d", "end": 4196309, "end_hex": "0x4007d5"}], ...}]}
```

Per-function `code` can include whole-batch inference and pointer-argument casts
that standalone `kuna decompile` cannot derive (elsewhere, see the injected
defaults below). `error` isolates a single failed function, and `variables`
(params in ABI order + DWARF/stack locals) feed type-recovery
scoring. `--no-vars` leaves `variables` empty but still emits function line mappings;
the empty array is indistinguishable from a function with no variables, which is
what `--omit variables` below is for.

**`--omit KEY[,KEY]...`** (repeatable, `decompile-all --json` and
`decompile --json`) leaves whole collections out of every record, for a caller
that wants the function's identity, `code` and `error` and not the rest. The keys
are `aliases`, `ranges`, `line_mappings`, `variables` and `types`; `variables` also withholds
`stack_objects`, which `--no-vars` already ties to it. `aliases` is for an entry
exported under many names: the record keeps its primary `name` and address, and
`kuna functions --json` (which takes no `--omit`) still lists every alias. An
omitted key is absent from every record, not emptied, and the document says which
ones in a top-level
`omitted` array, in record order. `variables: []` therefore still means a function
whose variables were examined and none reported, and an absent `stack_objects`
with no `omitted` still means none were recovered. A document that omits nothing
has no `omitted` key, so the default document is unchanged. The run-level
`language`, `count`, `error` and `assertions` and each record's `name`,
`address`, `address_hex`, `object_location`, `size`, `code`, `error`,
`unstructured_gotos` and `warnings` (and `interior_to` and `declared`, where
they apply) are always present;
`code` and the exit status are what they are without the flag. An unknown key
exits 2.

```bash
kuna decompile ./fixture audit_many --json --omit aliases,line_mappings,variables,types
#   {"binary": "./fixture", "language": "c-language",
#    "omitted": ["aliases", "line_mappings", "variables", "types", "stack_objects"],
#    "count": 1, "error": null,
#    "functions": [{"name": "audit_many", ..., "code": "void audit_many(void) ...",
#                   "error": null, "unstructured_gotos": 0, "warnings": []}],
#    "assertions": []}
```

Omitting a collection also skips the work behind it where nothing else needs it.
The line mappings and the variables' `line_numbers`/`addresses` come from a second,
markup render of each function, which runs unless both `line_mappings` and the
variables (`--omit variables` or `--no-vars`) are left out; `--omit variables`
skips the variable and stack-object extraction, as `--no-vars` does. For one
x86-64 function of 500 volatile stores, omitting `line_mappings`, `variables` and
`types` takes the document from 75,234 bytes to 22,603 (its C is 21,623). Over 24
decbench binaries (3,830 functions) the whole-binary document shrinks to 18% of its
default size, and a whole-binary run of `cmp` or `ln` takes 3-6% less time. For a
two-instruction function exported under 600 names of 177 bytes each, those three
leave 114,080 bytes, and adding `aliases` takes it to 836 (its C is 217).

`--omit` trims the document around `code`; `--option compactc comments` trims
`code` itself for a reader that pays per token. It leaves out each local's
storage comment (`int v2; // r12d`) and the notes structuring leaves
(`// branch-flip`, `// early-return x2`), keeping the engine's warnings
(`// no-return`, `// jump-as-call`); `compactc on` also prints a float's bits as
`KUNA_BITCAST(float, unsigned int, x)`, which a `decompile-project` header
defines. Over 7,495 decbench O2 functions the C shrinks by 9.7% (`comments`)
and 10.0% (`on`) in cl100k tokens (`kuna catalog --option compactc`).

A storage comment names the one register or frame slot the variable lives in.
`--option varhomes all` lists every location the value passed through instead,
argument registers and pushed slots included:
`void *v1; // rax | rcx | stack - 0x28` where the default prints
`void *v1; // stack - 0x28`.

**`--tokens`** (`decompile-all --json` and `decompile --json`, native engine)
adds two keys to every record, for a front-end that highlights, links or edits
the C without parsing it. `tokens` is the record's `code` as a list of
`{text,kind,...}` objects whose `text`s concatenate to `code` exactly, spaces
and line breaks included; `tokens_error` says why a record that has `code` has
no tokens. Without the flag neither key appears and the document is unchanged.

```bash
kuna decompile ./fauxware main --json --tokens
#   "tokens": [{"text": "int", "kind": "type", "decl": "return", "type": "int"},
#              {"text": " ", "kind": "whitespace"},
#              {"text": "main", "kind": "function", "function": 4196125, "function_hex": "0x40071d", "decl": "function"}, ...
#              {"text": "authenticate", "kind": "function", "address": 4196270, "address_hex": "0x4007ae",
#               "function": 4195940, "function_hex": "0x400664"},
#              {"text": "(", "kind": "punctuation"},
#              {"text": "buf", "kind": "variable", "address": 4196260, "address_hex": "0x4007a4", "variable": 3}, ...],
#   "tokens_error": null
kuna decompile ./fauxware main --json --tokens | jq -j '.functions[0].tokens[].text'
#   int main(void)            <- the record's `code`, byte for byte
#   ...
```

`kind` is one of `keyword` (`if`, `return`, `goto`), `type`, `function`,
`variable` (a local, or a name the map does not resolve, such as a function
passed by name), `parameter` (a name the prototype declares, wherever it is
used), `global`, `field` (a member, or a variable
piece such as `._4_12_`), `constant` (a number, character, `NULL`, `true`, an
enum value, a `case` value), `string` (a string literal), `comment`, `label` (a `goto`
target and the label line it names), `operator` (`=`, `->`, `*`, `++`, and the
`CONCAT44`-style p-code operators), `punctuation` (`(`, `{`, `;`, `,`),
`whitespace` (a run of spaces) or `newline` (one `\n`). A type token spells a
whole declarator part (`unsigned long *`, and `)(void *,int)` after a function
pointer's name). The other members appear only when known. Addresses are
numbers in the units of the record's `address`, each followed by its `_hex` string:

- `address`: the instruction the token was printed for; for a comment or a
  label, the address it is attached to (a label's is its target block's).
- `function`: the entry of the function the token names: a call's callee, or
  the record's own `address` for the name in its prototype.
- `variable`: the index in the record's `variables` of the variable the token
  names. It is absent when the record leaves `variables` out, or has none
  (`--no-vars`).
- `global`: the address of the global data the token names, a symbol or a
  `dat_<hex>` the decompiler named.
- `decl`: `return`, `function`, `param` or `local` for a token inside the
  prototype or a local declaration.
- `type`: the type a `type` token spells, or the composite a `field` belongs to.

The tokens come from the markup render that `line_mappings` also comes from,
with `code` rendered as without the flag, so `code` and every other key are
the same with and without it. The map is checked against `code` while the list
is built, after the batch's pointer-argument casts and called fields, which it
follows. A record
whose map does not fit has `tokens: null` and the reason in `tokens_error`; a
failed record (`code: null`) has `null` in both. `--jobs` carries the maps from
its workers, and they follow the structures the parent renames to the serial
run's `struct_N` names. Over 71 decbench binaries (12,436 functions, x86-64 and 32-bit ARM,
O0 and O2) every function had tokens and every token list concatenated to its
`code`. The flag costs about 5% more CPU time than `--json` alone (from -4% to
+9% over five binaries), and the document is about 4.3 times as large, one
object per token.

`types` is the layout side of the same record: one object per composite, enum or
typedef the function's C names, carrying its name, its definition text (the same
line(s) the `decompile-project` header gives it) and its size. It is present
unless `--omit types` and is empty unless `--option structdefs on` — the array and the
definitions that option prints above the function are one decision. `size` is
the size the type is held at, which an opaque shell has too (a `libctypes`
`FILE` reports 216 with no member known), so "layout unknown" is read off the
`/* opaque */` `definition`, never off `size`.

The run-level verdict is aggregate, not fail-fast. If the selected set is non-empty
and every record has `code: null`, `decompile-all` first emits the complete JSON or
text result, then reports `decompilation produced zero function bodies ...` on stderr
and exits `1`; JSON also carries that message in its top-level `error`. If even one
record has a body, the run remains exit `0` with top-level `error: null`, and every
failed function stays visible in its own record. An empty narrowed selection remains
the filter answer described above rather than an all-failed run.

Behaviors specific to `decompile-all`:

- **Executable default targets** — an unfiltered run decompiles canonical entries
  contained by loader sections marked `CODE`, minus the **import pointer slots**
  the loader resolved names at. Callable slots in PE IATs, Mach-O symbol-pointer
  sections, and similar data areas remain in `kuna functions`, remain installed
  for named calls and prototypes, and remain reachable through explicit `--addr`;
  they are not automatically decoded as function bodies. A Mach-O slot whose
  import's mangling names a data object (a Swift type's metadata or descriptor, a
  witness table, an Objective-C class, a C++ vtable or static member) is not in
  `kuna functions` at all: it is named in the symbol table only, as an ELF GOT
  data slot is, and that name selects the slot as a data object (`kuna xrefs
  --to OBJC_CLASS_$_NSObject`, `kuna read`). The slot test is what
  covers a packed PE that keeps its whole import directory inside its one
  `CODE|EXECUTE` section, where the section flags cannot tell the two apart.
  Analysis-discovered entries inside executable sections join
  this default set, and so does a PE entry point declared inside the image's own
  header page — the `SizeOfHeaders` bytes before the first section, where a
  packer is free to lay its stub and where no section flag speaks for the bytes
  at all. Nothing else in a header page is decompiled; an entry in a section the
  image flags non-executable still needs the `--define-function` above. A name that identifies entries at several addresses is rejected as
  ambiguous instead of selecting the first. Loaders without section metadata retain the
  complete inventory. A `--define-function` declaration outranks both tests, so an
  address the import directory claims can still be decompiled on request.

- **Relocatable-object selectors** — an `ET_REL`/`.obj` is loaded into a synthetic VMA
  space, but its original coordinates remain available. `--addr` accepts a synthetic
  `0xVMA`, `.section+0xOFFSET`, or `SECTION_INDEX:0xOFFSET`. A bare numeric address keeps
  backward compatibility: a mapped synthetic VMA wins; otherwise it resolves a defined
  function at that raw section offset only when unique. Ambiguities list every candidate
  with its section, raw offset, synthetic VMA, and symbol binding. Arbitrary unmapped
  addresses are errors. Only symbols marked undefined/import by the object are reported as
  external.

- **An ambiguity offers a selector the input actually has.** Section-qualified coordinates
  exist only in a relocatable object, so a linked image whose name identifies two entries
  is offered the address form instead, one per candidate — and its candidates are reported
  at the addresses the image is mapped at, not as synthetic VMAs:

  ```bash
  kuna decompile ./mre _decode
  #   error: selector "_decode" is ambiguous; candidates:
  #     _decode at 0x10000039c
  #     _decode at 0x1000003e0
  #   use an address selector to choose one candidate: --addr 0x10000039c, --addr 0x1000003e0
  ```

- **Relocation diagnostics** — supported relocations are applied before decoding. Entries
  that cannot be applied are grouped by architecture, relocation type, and failure reason,
  with exact totals, at most eight groups, and at most three samples per group. A public load
  emits that report at most once; successful loads are silent. Diagnostics remain on stderr,
  so JSON on stdout stays valid, and the fixed group/sample limits keep stderr bounded even
  for objects containing thousands of identical failures.

- **One record per function entry** — a whole-binary run reports (and decompiles) each
  entry address exactly once. A function can carry several names: a `.symtab` symbol
  plus a debug-info one (`macho_dwarf.o` has `_l0` and `first_byte` at `0x0`), a
  decorated/undecorated PE pair, or the generated `sub_<addr>` placeholder an analysis
  pass registers over an already-named entry. An ELF image can also give one address
  several symbol-table names — a weak alias beside its strong symbol (`fflush` beside
  `_IO_fflush` in static glibc), a versioned or compatibility spelling, a veneer or
  `.localalias` beside the global it shares a body with. The first of those in
  `.symtab`, PLT, `.dynsym` order is the loader's name for the address, the one call
  sites print; the others are only ever `aliases`. `name` reports the most informative of
  them — a real symbol beats a synthesized `_INIT_<i>`/`_FINI_<i>`/`_DT_INIT`/`_DT_FINI`
  table name, which beats a generated `sub_`/`func_`/`FUN_`/`LAB_` placeholder; ties
  prefer the unprefixed spelling (`main` over `_main`), then the shorter name — and
  `aliases` carries the rest (`[]` when there is only one). `--functions <name>` matches
  aliases too, so any name that used to select a function still does: an ELF alias
  spelled like a different function's own name never takes that name over, except from
  an import stub (a definition wins over a same-named PLT stub). On ARM the Thumb
  mode bit is folded out of symbol addresses, so a function whose ELF `st_value` is odd
  (`compute` at `0x100b9`) is reported once, at its real even entry — and `--addr` accepts
  either spelling, resolving an odd ARM address to the entry it belongs to instead of
  decompiling mid-instruction. The fold is ARM-only: an odd address on a byte-aligned ISA
  is a genuine entry and is left alone.

- **Injected default options**: under the concrete `reliable` preset it injects
  `option listing on` unless the caller names
  `listing` (DIV-15), so the default-on `noreturn_propagate` call-graph fixpoint fires and
  a stripped binary's unnamed exit/fatal wrappers no longer swallow the functions after
  them; on non-x86-64 binaries it likewise injects `funcstart_patterns on` and `aif on`
  unless the caller names them (see `docs/history.md`). `--option listing off` opts
  out. Single-function `kuna decompile` injects the Listing the same way, and
  reaches for the **discovery half on a second attempt**: a by-name selection that
  the console answers with `no function matches` is retried once with
  `funcstart_patterns on` + `aif on` on a non-x86-64 image, so a name that exists
  only because discovery generated it -- the `sub_<addr>` `kuna functions` and
  `kuna strings` print -- selects the same entry those surfaces report. Nothing
  that already resolved changes: the first attempt is the script it has always
  been, and the retry is skipped for `--addr`, for an ambiguous selector, and for
  a load or pipeline failure. The bundle is not injected up front because it
  changes the entry set and not every entry it adds is real -- on i386 and PPC64
  the prologue matcher seeds a start a few bytes inside a function it already
  knew (PPC64 ELFv2's local entry point), and `funcboundflow` then truncates the
  outer function at that seed. That trade is the whole-binary surfaces' to make,
  where the wider inventory is the point; a single-function request that already
  named its function gains nothing from it. (The gap was invisible under the
  default `auto` policy below 500 KiB, which resolves to `aggressive` and names
  all three options itself.) By default the injected `aif on` uses a byte-granular gap
  cursor. `aggressive` sets `aif strict`, the aligned one, and an explicit
  `--option aif on` after it replaces `strict` by last-write precedence.
  `kuna functions` shares the **discovery** half of that policy (DIV-68): on a
  non-x86-64 binary it injects `funcstart_patterns on`, `aif on`, and the
  `listing on` those two are gated behind, so the inventory always contains every
  entry `decompile-all` would decompile (stripped betaflight STM32F405 under
  `--mode reliable`: 1 entry listed before, 5,798 after, against the 5,797
  `decompile-all` decompiles). That costs a whole-program decode there — 0.08 s to
  5.27 s on that firmware — which is the price of a correct answer. The functions
  the gap walk accepts are walked like the other roots, so a function only they
  call directly is listed too, as `kuna xrefs` already reports it. On x86-64
  `kuna functions` injects nothing and is unchanged: the Listing is measured
  entry-neutral on that architecture, so it stays the decompiling surfaces'
  default. The interactive console keeps the engine default off; an auto-selected
  `aggressive` preset names all three itself, on either surface.

  A processor that guarantees fixed-width instruction slots from the beginning
  of every executable section may declare their size in its processor spec,
  for example `<property key="kuna.aif.sectionInstructionStride" value="6"/>`
  inside `<properties>`. AIF then probes section-relative slots in the gap
  walk, including the first slot at address zero. A discovered entry must start
  a complete slot of undefined bytes in its own section. Its first instruction
  must fit within that slot. When skipping padding, AIF publishes the
  destination only if the validated body reaches it.
  With only executable segment or raw mapping bounds, AIF keeps the cursor
  policy of the selected mode.
  Symbol and explicit function entries keep their usual admission rules.
  Omitted `--mode` first resolves the size-based `auto` policy. `--mode fast`
  names and disables the three exhaustive program-wide decode/discovery options
  (`listing`, `funcstart_patterns`, `aif`), suppressing those injections, and
  enables `fast_funcdisc`. That bounded pass recursively promotes direct CALL
  targets from loader-backed roots and adds conservatively validated
  pointer-table targets, so a stripped project does not collapse to imports plus
  its entry point. An explicit `--addr` selector suppresses the preset-provided
  pass because the entry is already known; `--functions` keeps discovery active
  so generated names can resolve. Explicitly spelling `--option fast_funcdisc
  on` opts an address run back in. A later explicit `--option` always wins.
- **Per-function watchdog** — `--max-fn-seconds N` (`0` disables): an
  unfiltered `decompile-all`/`decompile-project` run in the resolved `fast`
  preset defaults to 10 seconds per function. On native, selected-function runs
  and the other presets retain 120 seconds; an explicit value always wins. WASM
  arms only the fast whole-binary 10-second policy and leaves its other commands
  unbudgeted. `kuna decompile` takes the same flag (default 120). A function
  whose decompile drive exceeds the budget is cut off cooperatively (deadline
  probes at the action/rule-pool/heritage loop boundaries, including each range
  heritage guards, each region-structuring round, and before, between and after
  the models of each flow-time jump-table recovery) and recorded as that
  function's `error`
  (`"per-function decompile budget exceeded (N s) in <pass>"`), the batch
  continuing. `<pass>` is the first probe that saw the deadline pass, the
  innermost loop that was running: an action (a rule pool adds its busiest rule
  this function), `heritage`, `region structuring`, or a jump-table step, and
  anything inside a flow-time table recovery adds `during jump-table recovery at
  <indirect-jump address>`, e.g. `in action oppool1 (busiest rule earlyremoval)`
  or `in jump-table recovery at 0x1820e009b`. Printing the function and
  extracting its variables get what the drive left of the budget; a render
  that runs past it fails the same way, `in rendering C` or `in extracting
  variables`. This is not a hard process timer: it does not bound
  discovery, unprobed decoder work, artifact
  construction, total export time, or memory. Driver policy, not a stage-model
  settable — zero output change for a function whose drive and render complete
  before expiry; the console / `decomp_dbg` parity path arms it only when given
  `decomp_dbg --max-fn-seconds N`, which `kuna decompile` passes. On `kuna
  decompile` the budget covers the flow follow `load` made as well as the
  drive, as it does on `decompile-all`, whenever the drive adopts that follow
  (no function-scoped `--assert`/`--kassert` directive or `formatstring full`),
  and a stopped function's shell is printed without following its flow again;
  `--raw` and `--regions` follow it after the shell, unbudgeted.

- **Per-function memory limit** — `--max-fn-memory MiB` (`0` disables) on
  `decompile-all`, `decompile-project`, `decompile-graph` and `kuna decompile`.
  A function is stopped once the process decompiling it holds more than MiB
  resident AND the function itself has added at least 64 MiB since it began;
  it is cut off at the same cooperative probes as the watchdog and recorded as
  its `error` (`"per-function memory limit exceeded (N MiB)"`), and the batch
  continues. The 64 MiB floor is what keeps a long batch's creep (the
  per-image facts later functions read) from stopping an ordinary function,
  so the process can end up to that much over the limit before a function is
  blamed. The resident set is read when each function starts and then at most
  every 50 ms while it runs. Before a function starts, a process holding
  16 MiB more than the last release left first hands free heap pages back to
  the system (glibc `malloc_trim`) and measures again, so a function is not
  charged for the freed working memory of the large function before it; a
  stopped function hands its own back before the next one starts. With no
  explicit limit the same release happens once the process holds 64 MiB more,
  at most a thirty-second of the run's time. These releases happen only on
  Linux with glibc; on Windows and macOS what the allocator keeps is its own
  policy, and a function starts from the resident set it left. A one-worker
  run in the callee-first order (option `protoorder`, the whole-binary
  default) keeps each finished result in an anonymous temporary file in the
  system temporary directory (`TMPDIR`, `%TEMP%` on Windows) until its last
  round, as a `--jobs` worker hands its results over, and lets the call graph
  it planned that order with go before the first function, so neither the
  results of the functions before one nor the graph is charged to it. The
  file has no name and goes when the process ends, however it ends; results
  that cannot be written to it stay in memory. The `--json` document is
  written a record at a time, so it is not held whole beside the results.

  An explicit limit is per process: the serial run, each `--jobs N` worker,
  and the `decomp_dbg` child of `kuna decompile` each get the value given.
  When the flag is absent and the process runs under a finite cgroup v2
  `memory.max` (`docker run --memory`, `systemd-run -p MemoryMax=6G`), every
  one of those processes takes the **cgroup default** instead, which budgets
  the container rather than the process. Its margin is max(512 MiB, 10% of
  the cap): a function that has itself grown by the margin is stopped once a
  capped cgroup on the path to the root holds more than its cap less the
  margin (5,529 MiB of a 6 GiB cap, after 614 MiB of growth), counting
  `memory.current` without the file-backed pages reclaim can drop
  (`active_file` + `inactive_file`). Under a small cap the growth needed is
  half the room the cap left the process when the function started, if that
  is less (and never under 64 MiB), so a runaway is stopped before the cap
  is reached. Every `--jobs` worker therefore shares the one budget, and a
  worker whose function is taking the container to its cap records that
  function's memory `error` instead of being killed. A function that grew by
  less is never stopped, nor is one that grows while the container has room.
  Inside the margin band the stop is a judgment, not a measurement: a
  function that grew by the margin while other workers filled the container
  can be stopped although it would have fit, which of them it is varies from
  run to run, and each such stop usually stands in for a worker the kernel
  would have killed. The cgroup is read only on a 50 ms sample that finds
  the function grown that much, and free heap pages go back as with no
  explicit limit. The error names the limit,
  as for an explicit value. A pool wider than the container can hold even
  without its big functions (each worker's load counts) can still be
  killed; `--jobs N` lowers it. An explicit
  value, `0` included, always wins; outside a capped cgroup there is no
  default, and a function the limit never stops is unchanged. It reads the
  resident set (`VmRSS` on Linux; on Windows the larger of the working set and
  the private commit; on macOS the physical footprint, which drops as the
  allocator marks freed pages reusable), so on a platform without one a
  non-zero value is refused. A function the limit stops usually has an
  alternative that keeps some output: `--max-size N` leaves functions over N
  bytes out of the run, and `--option maxinstruction N` truncates their flow
  (see *The instruction budget*).

- **`--jobs N|auto` — the worker pool, and the decode lanes.** The per-function
  loop is ~96% of a whole-binary run's wall clock and the engine is
  single-threaded, so `--jobs N` spreads it over `N` copies of the `kuna` binary.
  `--jobs 1` is the default and is today's in-process path, byte for byte. Also
  on `decompile-project` and `decompile-graph`; `--jobs-chunk N` fixes the
  functions per scheduling unit and `--jobs-full-load` makes each worker run its
  own whole-binary discovery instead of taking the parent's inventory.

  The same flag also sizes the **discovery decode**, which is the other half of a
  big run's wall clock and happens before any worker is spawned — so `--jobs` is
  accepted by `kuna functions` too, which never spawns a pool at all. That half
  has its own section below.
  - **The output of a non-stream run does not depend on how the pool scheduled
    it.** Work is handed out in a longest-first order that is deliberately not
    output order, but every target owns a slot and results are merged
    positionally, so the document is identical to `--jobs 1`, synthesized
    structures included (below), whatever order the workers finish in. On
    `decompile-all` and `decompile-project` that holds with `--option
    protoorder off` on both runs: a worker cannot see another worker's callees,
    so the pool does not take the callee-first order (the next bullets). The
    concrete `--mode`, every resolved `--option` and the watchdog budget are
    settled once by the parent and passed to every worker.
    `decompile-project --stream` is the one surface where the schedule *is*
    observable, and only in the order of the `.c` (`--progress` reports on a
    non-stream export instead). A streamed export writes each
    function as it finishes, so under `--jobs N` the interleaving is worker
    completion order and is not reproducible run to run. The set of functions,
    the prototypes and the disassembly are what the same selection produces
    serially; `index.jsonl` indexes the order the run happened to take.
  - **It is the serial answer with `--option protoorder off`.** A serial
    `decompile-all` or `decompile-project` decompiles callees first by default
    and types call arguments from what each callee recovered; a pool worker
    cannot see another worker's callees, so the pool does not. The same batch
    decides which globals and tables are arrays (`elemptr`): a global is
    declared an element pointer only where every function that uses it agrees,
    which no worker sees, so a pool of more than one function types no global
    or table, and neither does a serial run that is not callee-first. The
    register arguments a serial run recovers by default on a 32-bit MSVC image
    (`calleereginputs usercall`) need every caller and callee too, so a pool
    does not print them. A PLT stub's own tail call to the export the image
    binds it to takes the export's whole prototype where that is proven; where
    the export declares none, the proof is the export's recovered statement,
    which a pool worker does not hold, so the pool prints that tail call with a
    warning, as a serial run with `--option protoorder off` does. Under
    `--jobs N` with the default, the parent prints a note and
    call-argument types, those arguments, array globals and those stubs can
    differ from the serial run; add `--option
    protoorder off` to both to compare them byte for byte.
  - **It can depend on how the work was divided, wherever the engine's own output
    already does.** A few emission decisions are first-toucher-wins in the
    per-process type and symbol database, so they are a function of which *other*
    functions the same process decompiled, and sharding changes that set. On the
    18 MB PE above this is 2 of 32,777 functions, both a two-byte string constant
    rendering as `"BM"` where the serial run printed the UTF-16 `"䵂"`. The pool
    does not cause it: a serial `--filter '^sub_18073e690$'` over the same load
    prints `"BM"` too, and adding the function that reaches that address first
    turns it back into `"䵂"`. `--jobs 1` is the definition of the answer.
  - **Synthesized structures keep their serial names.** `structsynth` names a
    `struct_N` in decompile order, each function reading what the ones before it
    minted, so a worker left to itself would number its own. Instead the workers
    record every question a function asks the structure ledger and what their
    own ledger answered, and the parent replays the questions in target order to
    get the answers the serial run gets. A function whose own structures have
    exactly the members of the serial ones keeps its text with the numbers
    renamed; the others are decompiled a second time, by the same workers, with
    the serial answers. The run says so on stderr:

    ```text
    [kuna --jobs] structsynth: 106 function(s) with synthesized structures named as --jobs 1 --option protoorder off names them: 100 renamed, 10 decompile(s) again
    ```

    The line names the serial run it replayed: on `decompile-all` and
    `decompile-project` that is the one without the callee-first order, and on
    `decompile-graph`, which never takes that order, plain `--jobs 1`.

    The second decompile's questions are checked against the first (a question
    asked twice counts once). A function whose answers change what it asks next
    has its questions corrected and the replay runs again, which renames or
    decompiles only what moved. The functions with structures are decompiled
    once more in order by a single worker, with a `note:` line saying why, when
    that does not settle, when a structure has a field type another worker may
    not hold (`PEB`/`TEB`, which `pebnames` creates only in a worker that reads
    them), or when a second decompile fails where the first did not. The `.h` of
    a `decompile-project` declares the minted structures after every other
    type, by number, which is also what makes two serial exports of one binary
    agree. `decompile-project --stream` still runs its workers with
    `structsynth off` and says so, since a streamed export writes each body
    before a later structure could supersede its names.
  - **Memory, not cores, is the limit.** Every worker loads the binary itself, so
    peak memory is roughly `N ×` one worker's resident size, on top of the
    parent's. On an 18 MB PE with 33,214 functions that is 469 MB per worker
    against the parent's 1.99 GB, because a worker skips the discovery the parent
    hands over; `--jobs-full-load` puts each worker back on the parent's own load
    and its memory. `--jobs auto` takes this machine's parallelism capped at 16,
    then lowers that to what free memory holds and says so; an explicit
    `--jobs N` is obeyed with a warning instead. The pool takes two thirds of
    the free memory, at a quarter of the parent's peak resident set per worker
    (256 MiB at least; the whole peak with `--jobs-full-load`). Free memory is
    Linux `MemAvailable`, or, under a cgroup v2 `memory.max` (`docker run
    --memory`, `systemd-run -p MemoryMax=`), what that cap still leaves when
    it is the tighter bound: for each capped cgroup
    on the path to the root, its `memory.max` less its `memory.current`
    without the file-backed LRU pages (`active_file` + `inactive_file`) that
    reclaim can drop. The message then says `free under a cgroup's
    memory.max`. On Windows it is the smaller of the free physical memory and
    the commit still available, since Windows refuses an allocation past its
    commit limit (the worker then aborts with `0xc0000409`), and a worker's
    cost is priced from the larger of the parent's peak working set and its
    peak commit. On macOS it is `hw.memsize` times `kern.memorystatus_level`,
    priced from `ru_maxrss`. A cgroup v1 limit is not read (only
    `MemAvailable` applies); on other platforms `auto` is the core count,
    untrimmed.
  - **Small runs are slower.** A worker pays a whole program load before its first
    function (17 s on that PE), so a run only wins once the work exceeds one such
    load — a few hundred functions there, and nothing at all on a handful of
    them.
  - **The first progress lines omit ETA.** The pool waits until every worker has
    completed its first chunk, then estimates from work completed after that
    point. Worker startup is therefore shown in elapsed time but is not projected
    across the remaining functions.
  - **The watchdog becomes a real one.** `--max-fn-seconds` is cooperative in
    process, so a function wedged where nothing polls the deadline runs through
    it; the parent, which is not the stuck process, kills a worker that has
    produced no record for well past the budget and records the function it was
    running as `error`. The same budget is a wall clock, so a function that
    finished just inside it serially can miss it under N-way contention: the run
    reports how many did and points at `--max-fn-seconds`.
  - **A worker that dies costs one function, not its chunk.** A worker
    decompiles its chunk in order and writes each result as it finishes, so when
    it dies — a panic, an OOM kill, a signal, the stall watchdog — the pool knows
    which function it was on and which never started. The one ordered
    structsynth worker holds its results until its sweep has run. It writes a
    marker as it starts each function instead, so the stall watchdog times each
    of its functions and not the whole chunk, and a stall there is charged to the
    function that stalled. The thread that gave it
    the chunk re-runs every function the worker did not deliver, one function per
    chunk: the one that was running first, on a fresh worker, so its `error`
    record is the failure it repeats on its own, then the rest. Without this, one
    panicking function took its whole chunk with it (26 to 512 functions wide on
    a large binary). A worker that died in its own program load, before its
    first function, is no exception: the parent has already loaded the same
    binary, and what kills a worker there is the machine — every worker loads at
    once, and an allocation refused then aborts it (`exit code: 0xc0000409` on
    Windows, `signal: 6 (SIGABRT)` elsewhere) — so its chunk is re-run like any
    other. Two failures are not re-run: a function the stall watchdog killed (it
    already ran four times past its budget, and a second try costs the same
    window again); and a chunk no worker ran at all, because a spawn was refused
    or its spec could not be written.

    The cost is one extra worker load for every function that fails again on
    its own, because its crash takes the re-run's worker with it; functions that
    succeed share one worker. Chunks are cut from functions sorted by size, and
    functions that crash alike tend to sit next to each other, so the functions
    that never started are re-run in an order spread across the chunk rather
    than one neighbour after another. A re-run is never re-run. A function
    that stalls when re-run costs one stall window and the chunk carries on, as
    a stall in a planned chunk costs one function. A chunk stops re-running at
    the first re-run that cannot start (no worker spawns, or the new one dies in
    its load), once two of its re-runs have stalled, so one chunk waits out at
    most two extra stall windows, and once 8 of its re-runs (not counting the
    function that was running) have failed again and they outnumber the ones
    that came back. And no re-run starts while 16 or more re-runs have failed
    or could not start and they outnumber every result the workers delivered,
    which is what workers that die on everything look like; the run says so
    once, and re-running
    resumes when deliveries catch up, so a burst of crashes among the large
    functions a run starts with does not switch it off. Functions left behind
    keep their `error`, with `; not re-run: <why>` appended. The closing lines
    count both sides:

    ```
    [kuna --jobs] 18 function(s) left unfinished by a failed worker process were re-run one at a time and recovered.
    [kuna --jobs] warning: 1 function(s) have no result because their worker process failed (crash, OOM kill, an external signal, or the stall watchdog); they are `error` records in the output. 1 of them failed again when re-run on their own. Re-run those functions, with fewer --jobs if the machine ran out of memory.
    ```

    A run where no worker dies is unchanged, byte for byte and in time. Re-runs
    happen on the thread that owned the chunk, which was that chunk's serial
    path anyway, so crashes cost worker loads, not parallelism. `--stream` uses
    the same pool and the same rule; there a re-run also rebuilds its worker's
    callee-hint table, one pass over the function inventory per re-run.
  - **Cancelling the run stops the pool.** Each worker's stdin is a pipe whose
    only write end its parent holds; end-of-pipe means the parent is gone by any
    route including SIGKILL, and the worker deletes the shared scratch directory
    (0700, holding the symbol inventory and every function's C) and exits.
  - With `--jobs > 1`, `decompile-all` can replay image-wide `jumptable`
    assertions in every worker. Other assertions require one worker because
    their outcomes depend on per-load state. The pool also requires an object
    image because a raw image's entry seeds are its load. `kuna functions --jobs N` spawns no
    pool, so both combinations work there — the lanes read the parent's own
    overlaid bytes, and a raw image simply runs no discovery walk.

The decbench backend (`decbench/decompilers/raw/kuna_raw.py`) shells out to
`kuna decompile-all --json`.

### `--jobs N` — the decode lanes

The decode lanes are the half of `--jobs` that is **not** the worker pool, so they
apply to `kuna functions` — which never spawns a pool — exactly as they do to
`decompile-all`, `decompile-project` and `decompile-graph`.

- **`--jobs N` runs the discovery walk on N decode lanes.** The
  recursive-descent walk that finds and disassembles every function is the
  dominant cost of loading a large image (71 s of an 80 s load on a 147 MB
  x86-64 binary). Under `--jobs N` it runs on N threads inside the one process:
  the seed list is cut into `32 × N` address intervals, each lane decodes only
  the addresses it owns, and a successor outside its interval is handed to the
  interval that owns it. Nothing is shared but the image bytes, each lane has
  its own SLEIGH engine, and the result is the serial walk's, byte for byte —
  the same inventory, the same disassembly, the same references. Measured on
  that binary: `kuna functions --json` 76.6 s serial against 18.6 s at
  `--jobs 16` (4.11x), identical stdout.
- **Where the lanes will not run.** All-or-nothing, decided once before any
  thread, with the serial walk — which is byte-identical by definition — as the
  fallback. With `--jobs > 1` the walk says which it took:

  ```text
  [kuna --jobs] decode: 16 lanes, 512 intervals
  [kuna --jobs] decode: serial (language commits context)
  ```

  A gate refusal prints one line. A refusal *after* the lanes start prints two —
  the plan line, then `decode: serial (<reason>)` — because the plan line is
  printed before the walk and is not withdrawn. `KUNA_DECODE_STATS=1` adds a
  third.

  The gate group, decided before any thread is spawned, so nothing is wasted:
  `language commits context` (the loaded `.sla` has a `globalset`, so a decode at one address
  changes how another decodes — ARM, MIPS, PowerPC, PA-RISC, PIC, 16-bit x86 and
  friends, while 32-bit x86, x86-64, AARCH64, RISC-V, SPARC, SuperH and Z80 pass),
  `language has
  delay slots`, `no rebuildable decode engine`, `loader cannot share its bytes`,
  `per-address decode context`, `executable range not fully mapped`, `executable
  image too small` (under 8 MiB of executable bytes the engine builds cost more
  than they save), `no seeds`, `no threads on this target`, `engine rebuild
  failed` and `rebuilt engine disagrees` (the pre-spawn probe re-decodes 1,024
  sampled seeds on a rebuilt engine and compares them against the parent's).
  `thread spawn failed` sits between the two groups: the OS refused a lane
  thread (`RLIMIT_NPROC`, a container `pids.max`, no memory for a stack), and
  whether anything is discarded depends on which spawn failed — the first one
  discards nothing. After the lanes start, `lane fault`, `unmapped fetch`,
  `merge collision`, `round limit` and `context moved` each discard the parallel
  result and re-walk serially. `kuna functions --raw-image` reports
  `a raw image's discovery walk has no lanes`: `rawdiscover` is a serial sweep
  and descent, so the flag has nothing to size. Nothing is printed when `--jobs` is
  absent and `KUNA_DECODE_JOBS` is unset.
- **The two caps are different numbers.** `--jobs auto` gives the pool this
  machine's parallelism capped at 16 (a worker pays a whole program load) and
  the decode lanes the same parallelism capped at 32 (a lane pays one SLEIGH
  engine, ~48 MB); `auto` is then trimmed further by the free-memory estimate.
  An explicit `--jobs N` is obeyed as written for the pool — warned about when
  it does not fit, never lowered — and capped at 32 for the lanes.
- **The lanes neither shrink the pool nor grow it.** They raise the parent's
  peak resident size while they run (5.74 GiB serial against 8.67 GiB at 16
  lanes and 9.55 GiB at 32, on that binary), and the pool sizes itself from that
  peak — so the parent subtracts what its own lanes added before estimating a
  worker, which is forced back to one lane and never pays it. Without the
  subtraction `decompile-all --jobs auto` prices a worker ~1.5x too high and
  opens a pool ~40% smaller than the serial run's. The subtraction is **bounded
  by the lanes' own footprint** — one rebuilt engine per lane plus the shards
  the merge is still holding — because the rest of it is inferred from a
  per-instruction map price measured on the `listing off` walk, and a `listing
  on` walk's map costs over twice that. Unbounded, the surplus would read as
  lane cost and price a worker ~2x too *low*, which is an OOM kill rather than a
  narrow pool.
- **`kuna xrefs` and `kuna strings` are out of scope.** They run a different,
  order-dependent walk of their own, which this does not touch.
- **Comparing runs.** On a decompiling surface pass `--max-fn-seconds 0` to both
  sides of an A/B, or a function that finishes just inside the budget on one
  side and misses it on the other will move the document for reasons that have
  nothing to do with the lanes.

## `kuna arm-unwind` — look up one ARM EHABI record

```sh
kuna arm-unwind program.elf 0x10004 --json
kuna arm-unwind library.so 0x1a30
```

Use a hexadecimal link-time PC in an ARM ELF32 executable or shared
object. This read-only query prints the covering record and its recipe, or
with `--json` the document described here. The file is limited to 256 MiB
and the index to 1 MiB. The query needs no compiler spec or function
symbols. Usage errors exit 2, file and format errors exit 1. A lookup
result exits 0, including an absent or malformed index.

`table` names the source, virtual address, file offset and byte count.
`record` includes the actual eight bytes, both field locations, the signed
PREL31 reference and the half-open index range. The last row runs to the
32-bit address limit. A range can cover more than one function. Check
`relation` for an exact start or coverage by an earlier record.

`mode` describes the queried PC. Function and mapping symbols may identify
A32, Thumb or data. A mapping symbol describes the bytes at the PC
more precisely than a function entry tag. Thumb, data, conflicting
mappings and extended symbol section indices give an unsupported
result. With `unknown`, a recipe describes the index alone.
An even index address cannot confirm A32 execution.

| Status | Interpretation |
| --- | --- |
| `compact` | Inline personality zero, with a complete supported recipe |
| `partial` | Supported operations up to the first unknown instruction |
| `cantunwind` | Explicit entry with descriptor 1 |
| `missing`, `uncovered` | No index or PC before the first row |
| `outside_code` | No executable backing for this PC, including an end marker outside code |
| `unsupported` | Outside A32 or outside the supported personality or encoding |
| `malformed` | Inconsistent bounds, invalid table or unreadable reference |

`recipe` records positive virtual SP adjustments, core-register pops and
Finish. Restore offsets are bytes relative to initial virtual SP. For
example, 0x8001a8b0 places r4 at offset 8 and LR at 12, with final SP
advance 16. External records expose a reference and header when readable.
No personality is run. Compare the metadata with `kuna raw-pcode` separately.
A recipe alone cannot establish which instructions have run, whether a
saved word is intact, or where a function returns.

## `kuna xrefs` — cross-references

```bash
kuna xrefs ./a.out --to authenticate            # who references this?
kuna xrefs ./a.out --to 0x1030 --json           # by address, machine-readable
kuna xrefs ./a.out --json --batch --to authenticate --to 0x1030 --to main
kuna xrefs ./a.out --from main                  # what does this reference?
kuna xrefs ./a.out --from main --kind call      # call sites only
kuna xrefs libplayer.so --to 'Ldemo/Player;->seek(I)V' --option jnicalls on --json
kuna xrefs libplayer.so --from 0x5084 --kind java-call --option jnicalls on --json
```

The navigation query: `--to` returns everything that references the target — call
sites, branches, and data references — and `--from` returns what the target
references: its callees, the functions it tail-jumps to, and the data it touches.
The two directions and the per-row `kind` mirror the DecLib CLI's
`xref_to`/`xref_from`, so an agent that knows one knows this.

Use `--batch --json` with one or more `--to` requests on the same object
image. The ISA, slice, target, mode, options and kind filter apply to
every lookup. Use a fixed dyld cache selection (`--image` with all required
images or `--follow-images 0`). This mode rejects `--from` and Intel HEX.
A lookup that needs a scoped PPC32 PIC import proof reports an item error
and must be run separately. See [batch results](#batch-results) below.

The target is a **symbol name or an address** (`0x`-prefixed, or bare hex). A name
is always resolved as a symbol first, so a function really called `abc` is not
silently read as `0xabc`. Function names, the `s_<addr>` string symbols the
`strings` pass installs, named data globals and imported data symbols all resolve — which is what makes
the string-to-its-users hop work: `kuna xrefs ./a.out --to s_400915`. An imported
data symbol (`--to stdout`) resolves to the slot holding its address, so its rows
are reads of that pointer, and `--to` answers for every slot one is kept in
(ELF on x86, ARM, AArch64, PowerPC and RISC-V; reads of such a slot are not
listed yet on MIPS or in a PowerPC64 image with several TOC bases, so there the
name is refused). The rows are the reads the walk can attribute: a function
whose base register it does not follow, such as PowerPC64 large-model code,
contributes none. A function
name that identifies several *distinct* entries — two same-named locals in a
relocatable object — is reported as ambiguous with every candidate, never answered
for whichever one the symbol table holds first. A name that identifies several
addresses of the **same** callable is not ambiguous in any sense the caller can
act on and is answered; see below.

| `kind` | What it is |
|---|---|
| `call` | A CALL to the target (a call site): a direct `CALL 0x1030`, or a `CALL qword ptr [slot]` that reads its destination out of a fixed slot — the shape every imported Windows API call has. The slot is where the edge lands, because the slot is what carries the import's name. Also a call through a register an earlier instruction loaded from such a slot — `adrp x16,_malloc@GOTPAGE; ldr x16,[x16,…]; blr x16`, `mov rax,[rip+slot]; call rax` — filed from the call; the load is its own `read` row of the slot. |
| `jump` | A direct branch to it: a tail call, a PLT thunk. Intra-function branches are control flow, not references, and are omitted from `--from`. |
| `data` | The target's address is materialized as a value — address-taken: a function pointer, a string pointer, a global's address. Also the value of a **literal pool** word an instruction loads (`ldr r0,[0x86e4]` where 0x86e4 holds the string's address), which is how an ARM literal gets an owning function at all; the pool word itself is a separate `read` row from the same instruction. Only pointer-sized reads of *non-writable* memory are followed. Also an address a **register pair** forms across instructions (`adrp x0,…; add x0,x0,#0x488`, `lui a0,…; addi a0,a0,0x25`), filed from the instruction that completes it. |
| `read` | The target is loaded from — including through a register an earlier instruction set to (part of) the address (`adrp x8,…; ldr w0,[x8,#0x1d0]`, `lui a1,…; lw a1,0x1d0(a1)`), and a GOT slot position-independent 32-bit code reads through an address it computes from its own location: ARM's `ldr r0,[pc,r0]` after a literal load and Thumb's `add r0,pc; ldr r0,[r0]`, and PPC32's `lwz r9,-0x8000(r30)` where every path into the load derives r30 from `bcl 20,31,$+4; mflr r30` or from a call to the `blrl` before the GOT. The row is the slot; an import's slot names nothing further. |
| `write` | The target is stored to, likewise. |

### Addresses formed in two instructions

A fixed-width ISA cannot hold a whole address in one instruction, so it builds one
in two: AArch64 `adrp` + `add`/`ldr`/`str`, RISC-V `lui` or `auipc` +
`addi`/`lw`/`sw`/`ld`, MIPS `lui` + `addiu`/`lw`, PowerPC `lis` + `addi`/`lwz`. The
walk carries a register's constant to the instructions that fall after it and reads
the address off the instruction that completes it: `data` where that instruction
only forms the address, `read`/`write` where it accesses memory there. A carried
value lives for at most eight instructions, survives a call only in a callee-saved
register, and is never believed past a **join** — an instruction another branch,
switch case or function entry also reaches — so two bases meeting at a label form
nothing. The page or high half on its own is not the reference: an AArch64 `adrp`
page is a `data` row only when the run uses the page itself (`ldr x16,[x16]`, or
the `add x0,x0,#0` that completes a page-aligned symbol) or nothing the walk
follows completes it, never when the run only completes it into other addresses on
that page.

Shapes that build a number rather than an address do not file `data`: a copy of the
register, bitwise composition (`movk`, `ori`, `movt`) and a 32-bit add widened into a
64-bit register (RV64 `addiw`). Nor does a constant subtracted from a carried
address, which biases it: Swift's `sub x8,x8,#0x20` turns a string literal's address
into its string object, and the literal stays the reference. In an ELF shared object or PIE an absolute immediate
cannot be an address, so there only a value computed from the instruction's own
address (`auipc`, A32 `add rX,pc`) is carried; on x86-64 and AArch64 the PC-relative
form (`lea [rip+…]`, `adrp`) is already a decode-time constant and is carried as
before.

An address below `0x1000` is reported when the instruction formed it from the
program counter. A zero-based image keeps code and constants there: an arm64
dylib's first functions, the `.rodata` ld.lld puts first in a shared object or
PIE, firmware linked at 0. So `adrp x0,0x0; add x0,x0,#0x378`, `lea rax,[rip+…]`,
an `auipc` pair, an i386 GOT-relative `lea` and A32/Thumb `adr` all file their rows
there. The same value as a plain immediate (`mov x0,#0x378`) is still a number.

### One import, two addresses

An imported function has two addresses and the import's name is on both: the
**IAT/GOT slot** the loader fills in, and the **forwarding veneer**
(`jmp qword ptr [slot]`) a direct `call` can target. `kuna functions --filter
VirtualProtect` on a MinGW PE therefore answers with two entries — a veneer at
`0x1400079b0` and a slot at `0x14000d234` — and which of the two a given call
site references is a compiler decision, not something the question was about.

`--to` is answered over both: the veneer, the slot it jumps through, and any
other veneer through that same slot are one **alias class**, and the answer is
the same whichever member is asked for. The class comes from the decoded
forwarding jump, never from a shared name, so two unrelated functions that happen
to be called `init` are never folded together. The veneer's own `jmp [slot]` is
excluded from the answer — it is the other half of the callable, not a caller of
it. `target.aliases` lists the other members (empty for everything that is not an
import, which is nearly everything), and every row still carries the real
`to_address` it landed on, so an agent can see whether a call site went through
the veneer or straight through the slot.

A data import kept in several slots is the one other class: `--to stdout`
answers for every slot holding `stdout`'s address, `target.aliases` lists the
other slots under the import's name, and the text header says so.

```
# 4 references to shared_count @ 0x1f4c
# same import at 0x1f58 - another slot holding its address
```

Because the name is on both addresses, `--to VirtualProtect` is a selector that
matches two entries. It is still answered: the candidates are settled against the
alias class the walk found, and candidates that are all one class are one callable,
so the query proceeds at the class's code half — the veneer, which is the address
an agent goes on to `kuna decompile`. Candidates that are *not* one class are
genuinely different functions and keep the ambiguity error with every candidate
listed. So the fold never rests on the name: it rests on the decoded forwarding
jump, and the name only has to point the walk at the addresses to check.

```
# 2 references to VirtualProtect @ 0x1400079b0
# same import at 0x14000d234 (VirtualProtect) - a forwarding veneer and the pointer slot it jumps through
0x140001a9e	call	__write_memory.part.0+0x18e	CALL qword ptr [0x14000d234]
0x140001cce	read	_pei386_runtime_relocator+0x19e	MOV R12,qword ptr [0x14000d234]
```

### An export called through its own PLT stub

A shared library built without `-fvisibility=hidden`, `-Bsymbolic` or
`-fno-semantic-interposition` calls its own exports through `name@plt`, so the
name is on two functions: the export's body and the stub. A name selects the body
(it is what `kuna decompile` lifts), but nothing calls the body directly. So when
`--to`/`--from` is given a **name**, the alias class also takes in every forwarding
veneer whose slot the image's own dynamic relocations bind to that body (the
relocation's symbol is defined in the image at the body's address). The callers
through the stub are then the export's callers, and `target.aliases` lists the
stub and its GOT slot. The join is the relocation, never the shared name. On ARM,
AArch64, PowerPC32 (absolute stubs and the executable BSS PLT) and PowerPC64 ELFv1
the stub is recognized by its instruction shape and the slot it loads. On ARM
the four-byte Thumb entry GNU ld puts in front of a stub (`bx pc; b .`, the
target of a Thumb caller's tail call) belongs to the stub: it is listed as
`the other entry of its PLT stub`, for an import and for an export, and a query
for either entry's address answers for both. `--long-plt` and PAC
(`autia1716`) entries and PowerPC32 secure-PLT PIC stubs are not joined; query
the stub's address for those. An **address** otherwise answers for that address
alone: `--to <body>` stays at the direct references, and `--to <stub>` lists its
slot as an alias, or on ARM its Thumb entry if it has one.

```
# 3 references to bump @ 0x1120
# same export at 0x1050 (bump) - its own PLT stub
# same export at 0x4018 (-) - the GOT slot its PLT stub jumps through
0x1137	call	bump_twice+0x7	CALL 0x1050
0x1140	jump	bump_twice+0x10	JMP 0x1050
0x1158	call	bump_and_read+0x8	CALL 0x1050
```

When the name also matches a function outside the answered class (for example a
stub whose forwarding jump the walk could not decode), the answer is still for the
selected address, and stderr says so with
`warning: "NAME" also names 0x...; this answer is for 0x... only, query that address for the rest`.

Flags: `--json`, `--kind call,jump,data,read,write,pointer,java-call` (repeatable-by-comma
filter), plus the shared `--mode`, `--option N V`, `--slice`, `--target`, `--sleighpath`.

On an Android ELF with `--option jnicalls on` (Java call recovery is off by
default), a JVM lookup key in `--to` accepts the complete class,
method name and descriptor, including the return type. Quote the key so the
shell preserves it. A key such as `Ldemo/Player;->seek(I)V` can be copied
directly from a JNI call comment in the decompiled code. Each matching row
names the native function, its call instruction, the dispatch and argument
form, and the lookup instructions
behind the candidate targets. The `incomplete` field records additional
unknown possibilities. A Java target has no native implementation address.
`--from <native function or instruction> --kind java-call` returns those same
rows. For a Java query, `coverage.enabled` records whether the analysis ran
on this target, and `coverage.limited` reports a decoding or analysis limit
even if the query returned zero rows. A mixed native query (including `--kind call`) adds `java_refs` and
`java_refs_count` when managed calls are present. Its ordinary `xrefs` and
`count` keep their native address semantics.

**A pointer stored in data is a `pointer` row, not an instruction xref.** The
`xrefs` rows are references an instruction makes. A word in `.data` that holds a
function's address (an initialized function pointer, a vtable or callback table
entry) is a different fact, and no instruction makes it, so it is reported apart:
the image's own rebase/relocation metadata lists every such word, and `--to`
answers each word holding the target's address, `--from` each word inside a data
target. The source is the image's: Mach-O chained-fixup rebases or classic rebase
opcodes, ELF dynamic relocations (`SHT_RELR` and Android's `SHT_ANDROID_RELR`
included; x86, ARM, AArch64, RISC-V and PowerPC), PE base relocations.
`data_refs_coverage` says how much of it the rows cover, and `data_refs_reason`
why not all of it:

| `data_refs_coverage` | Meaning |
|---|---|
| `chained-fixups`, `rebase-opcodes`, `dynamic-relocations`, `base-relocations` | kuna read all of that metadata; `data_refs_reason` is `null`. An empty `data_refs` means no stored pointer holds the address. |
| `partial` | Some of the metadata could not be read (a relocation section whose `sh_link` is not the dynamic symbol table or whose size is not a whole number of entries, a table the dynamic section declares that no section covers, a PE base-relocation directory outside every section, an Android-packed table, a Mach-O fixup chain the walk could not follow to its end); the rows are what was read, and each row's `source` names the metadata. |
| `unsupported` | The image keeps metadata kuna does not read: a MIPS or SPARC image's dynamic relocations, a relocatable object's relocations, an `--emit-relocs` executable's static ones, an image of a kernel collection or dyld shared cache (`MH_DYLIB_IN_CACHE`), whose rebases the collection's chained fixups or the cache's slide info keep (kuna applies them, but does not list them). |
| `none` | The image keeps no pointer-relocation metadata (a non-PIE ELF executable, a PE without `.reloc` or whose base-relocation directory has size 0): its pointers are plain words. |

Under anything but a complete source, an empty `data_refs` means "not
enumerated", not "none stored". A word bound to an import is not listed; it holds
an address of another image. On x86 a relocated word inside a decoded instruction
that references the same address (a 32-bit PE's `push offset f`) is that
instruction's row, not a stored pointer, and is left out; a word past the end of
that instruction, such as a pointer table in `.text`, is still listed.

```
kuna xrefs fixture --to _audit_target
# 1 reference to _audit_target @ 0x1000003c8
0x1000003e4	call	_audit_direct_call+0x8	bl 0x1000003c8
# 1 data-held pointer to _audit_target @ 0x1000003c8 (chained-fixups)
0x100004008	pointer	_audit_func_ptr
```

Without `--json`, a `partial` or `unsupported` coverage gets its own `#` line
with the reason, so the text answer never reads as complete when it is not:

```
# 0 data-held pointers to audit_target @ 0x1370 (dynamic-relocations, partial: .rela.dyn (section 5): sh_link 999 is not the dynamic symbol table)
# data-held pointers to say @ 0x494 not listed (unsupported: MIPS dynamic relocations are not read: its local GOT entries are relocated without one)
```

`--kind` filters these rows too: `--kind pointer` gives only them, any other
`--kind` list leaves them out.

`--json` emits

```json
{"binary": "...", "direction": "to", "count": N,
 "target": {"name","address","address_hex",
            "aliases": [{"name","address","address_hex"}],
            "call_destination_candidate": {"reason","call_site","call_site_hex"}},
 "coverage": {"decoded": true, "section": "__TEXT,__text",
              "code_section": true, "executable": true,
              "unwalked": [{"name","address","address_hex","section"}],
              "unread_tables_count": N,
              "unread_tables": [{"address","address_hex",
                                 "function": {"name","address","address_hex"}}],
              "notes": ["..."]},
 "xrefs": [{"address","address_hex","kind",
            "from_address","from_address_hex","to_address","to_address_hex",
            "from_function": {"name","address","address_hex"},
            "to_function":   {"name","address","address_hex"},
            "instruction": "CALL 0x1030"}],
 "data_refs_coverage": "chained-fixups|rebase-opcodes|dynamic-relocations|base-relocations|partial|unsupported|none",
 "data_refs_reason": "... or null",
 "data_refs_count": N,
 "data_refs": [{"kind": "pointer", "from_address","from_address_hex","from_name",
                "to_address","to_address_hex","to_name","width","source"}]}
```

`count` and `xrefs` are the instruction rows alone; `data_refs` carries the stored
pointers, `from_address` being the word and `from_name` the data object holding it.
`coverage` says what the walk examined; see below.

Both ends of every edge are always spelled out, so a consumer never has to infer
which one `address` meant; `address` itself is the end the query did not already
name (the referencing site for `--to`, the referenced location for `--from`).
`from_function` / `to_function` are `null` when nothing owns that address — a
`.rodata` string has no containing function. Without `--json` the output is a `#`
header line naming the query followed by one tab-separated row per reference.

```
# 1 reference to __cxa_finalize @ 0x1030
0x1102	call	_FINI_0+0x22	CALL 0x1030
```

This is a query, not an engine change: it loads the binary once through the same
in-process seam `decompile-all` uses (`bootstrap_from_object` →
`commit_pending_analysis`), then reads the references out of the p-code the SLEIGH
lifter already emits for every discovered function
(`kuna-analysis/src/listing/xrefs.rs`). It commits nothing into the engine and
changes no emitted C. Function discovery is the `kuna functions` inventory, which
the walk then extends by following the call graph out of it, so a callee the
inventory missed is still covered.

`--mode` is **not** resolved through `auto` here, unlike the decompiling surfaces:
`auto` selects `aggressive` under 500 KiB, and `aggressive` is a preset for the
quality of emitted *C*. Two of the passes it turns on cost a whole extra decode of
the program apiece and answer nothing a reference query reads — the analysis-tier
Listing walk (whose recursive descent `xrefs` repeats itself over the same bytes)
and `operand_refs` (whose scalar markup `xrefs` recomputes from the p-code it
already has). So the query surface defaults to the shipped defaults, and
`kuna xrefs --mode aggressive` still asks for the full analysis bundle explicitly.
On a 466 KB obfuscated i386 image the two skipped decodes were 1.08 s and 0.58 s of
a 3.4 s answer that is byte-identical without them.

Dropping the Listing does **not** drop the discovery it fed. The query surface takes
the same DIV-20/DIV-68 discovery flags every other surface does (`funcstart_patterns`,
`aif`); it just consumes them itself, from its own decode:

* the `<patternpairs>` prologue starts go straight into the walk's seed set;
* the speculative gap-walk (`aif`) runs over the partition the walk leaves behind,
  and the functions it accepts are walked like any other, so their references join
  the answer. Without it, a function reached only through a function-pointer table
  is in no seed set and `--to` loses every call site inside it — measured on a
  stripped i386 PE as 61 of one function's 174 callers.

The address you ask about is itself a seed. A recursive descent answers for the code
it can reach, and an entry with no inbound CALL edge is not reachable from any seed
set, so `kuna xrefs --from <that entry>` used to answer `count: 0` about a function
that plainly has references. It is now walked last, after the seeded descent has
drained, so it can only add coverage — an address the walk already decoded is
attributed exactly as before, and an address that does not decode is not recorded as
a function at all.

### Code outside the code sections

The walk decodes the sections the linker marked as code: ELF `SHF_EXECINSTR`, Mach-O
`S_ATTR_PURE_INSTRUCTIONS`/`S_ATTR_SOME_INSTRUCTIONS`, PE `IMAGE_SCN_MEM_EXECUTE`.
The loader obeys the segment, so memory can be executable without being marked: an
Apple toolchain links a function placed in `__TEXT,__const` with no instruction
attribute although `__TEXT` is `r-x`, a firmware link script leaves `.ramfunc` `WA`
in an `RWE` `PT_LOAD`, and GNU ld puts AArch64 `.rodata` in the `R E` segment. The
walk does not decode that memory by itself (it is mostly strings and tables, and
`kuna functions` leaves Mach-O symbols there out), but **an explicit `--from` source there
is decoded as code when the image says it is code**: a direct call or branch the
walk decoded targets a symbol there, or the ELF symbol table declares a function
(`STT_FUNC`, its Thumb bit ignored) at it. A call through a slot is not evidence;
its target is the slot. Nor is a call alone: on an ARM image an instruction decoded
in the wrong mode reads as a `bleq` into the strings beside the code, so an address
no symbol names is not decoded however it is reached.

```
$ kuna xrefs unflagged_macho_arm64 --from _middle
note: 0x1000003fc is in __TEXT,__const, which the image maps executable but does not mark as code: it was decoded as code because it was asked about and a decoded direct call or branch targets the symbol _middle there (other queries do not walk it)
# 1 reference from _middle @ 0x1000003fc
0x1000003e4	call	_goal	@0x1000003fc	bl 0x1000003e4
```

The section must lie in a segment the image maps executable (ELF `PF_X`, Mach-O
`initprot` execute) and have a type that can hold code: not a Mach-O literal,
pointer or zero-fill section (`__TEXT,__cstring` stays data), not an ELF string,
symbol or relocation table. An address the ELF symbol table declares a data object
(`STT_OBJECT`) is never decoded, and neither is one nothing calls and no function
symbol names: an x86-64 image from GNU ld before binutils 2.31, and an AArch64 one
from any GNU ld, has `.rodata` in the `R E` segment, and a string there decodes to
plausible jumps. A Mach-O symbol has no type, so a symbol alone is not evidence;
such an address answers `count: 0` with `coverage.decoded: false`, and
`kuna disassemble --as code` reads its bytes.
Only the source's own body is read: a call out of it is a row, and its callee is
walked under the ordinary rules. `--to` decodes nothing new, so `--to _goal` still
misses `_middle`'s call; `coverage` names the code it skipped instead. A PE section
is its own mapping unit, executable and walked or not executable at all, so PE has
no such gap.

`coverage` is in every `--json` answer:

| Field | Meaning |
|---|---|
| `decoded` | The walk decoded an instruction at `target.address`. `false` with `count: 0` means nothing was examined there, not that the code references nothing. |
| `section` | The section the address is in (`__TEXT,__const`, `.rodata`); `null` in none. |
| `code_section` | That section is marked as code, so every walk decodes it. |
| `executable` | The image maps that memory executable. `null` when it is in no section, or for a relocatable object. |
| `unwalked` | The targets of decoded direct calls and branches that lie in executable memory not marked as code, that a symbol names, and that the walk did not decode. The references they make are in no answer; `--from` one decodes it. |
| `unread_tables_count` | How many computed jumps through a jump table the walk could not read (see below) the answer may be missing code behind: for `--from` a function, the ones it dispatches from; for `--from` such a jump, that jump; for a `--to` that finds nothing, every one in the image. Code only they reach was not decoded. `0` otherwise. |
| `unread_tables` | The first three of those jumps in address order, the ones the note names, with the function each is in (`null` when nothing owns it). |
| `notes` | The sentences also printed on stderr as `note:`. A `--from` answer gets one unless it is code decoded in a code section, and one when the function (or the jump) asked about dispatches through a jump table the walk could not read (see below); either gets one when it finds nothing at an unmapped address whose digits are a mapped address in decimal (see [Addresses in JSON output](#addresses-in-json-output)); a `--to` answer gets one while `unwalked` is not empty, when it finds nothing and the image has such a jump, and when the image is one entry of a kernel collection and the address is in another entry or in none ([`--option kernelcache`](#--option-kernelcache-id--one-entry-of-an-apple-kernel-collection)). |

An incoming JSON answer may include `target.call_destination_candidate`. It names
the lowest-address decoded direct call site to the exact selected address. The
reason `unflagged_executable_section` means the named destination is outside the
function inventory and the walk stopped at its executable section, which has no
instruction flags. Kuna omits the field for declared data, alias-only calls,
indirect calls, and queries that filter out calls. This is evidence for an
explicit follow-up; it does not establish a function body or add an inventory
or project-export entry.

```
$ kuna xrefs unflagged_macho_arm64 --to _goal
note: 2 targets of decoded calls or branches were not walked, because their sections are mapped executable but not marked as code: 0x1000003fc (_middle, in __TEXT,__const), 0x100000404 (_quiet, in __TEXT,__const). References made from them are not in this answer; `kuna xrefs --from <address>` decodes one
# 1 reference to _goal @ 0x1000003e4
0x1000003ec	call	_direct_goal	bl 0x1000003e4
```

The descent also follows a **jump table**. A computed jump has no static successor,
so the walk used to stop dead at every switch dispatch and the case bodies — with
every reference they form — were invisible: on a stripped i386 PE, `kuna strings
--filter "Product Already Registered"` answered `xrefs_count: 0` and no owning
function for a message the window procedure plainly pushes. The table base is the
address the dispatch itself materializes, and its entries are read out of read-only
image content while each lands in the same executable section as the dispatch. The
switch's range check says how many there are: `cmp $3,%edi; ja default` and `cmp
$4,%edi; jae default` both admit four. With no range check the first word that is
not one ends the table, or the function's next jump table does (`switchextent`); an
`and` above the jump does not, since at a loop's latch it may end just one case.
The case bodies are walked as part of the **dispatching function**, so the message
above now answers with the handler rather than with an address inside it. An import
veneer's `jmp [slot]` is not a table (its slot is a data operand, not a materialized
constant) and is unaffected.

Real x86-64 compilers write neither half of that shape: the base lands in a register
one to a few instructions ahead of the jump and the entries are signed 32-bit
displacements from it, gcc measuring them from the table and MSVC from the image
base. The walk therefore also asks what the branch register holds, stepping back over
the already-decoded instructions that feed it, and reads a displacement table where
they compose one. How far the table runs comes from the switch's own range check —
`cmp $0xa,%r11d; ja default` is eleven cases — because two such tables laid back to
back are indistinguishable from one long one. When the check compares the register
the table is indexed by, `jae` after `cmp $c`, or a `jb` into the dispatch, admits
`c` cases where `ja` admits `c + 1`. Without a range check to read, nothing
is followed. This is what puts the callees inside a `switch` on
`kuna decompile-graph`'s callee list.

The base and the range check need not sit in the dispatch's own block. A base
hoisted above a loop or an `if/else`, or shared by two switches (MSVC keeps one
`LEA reg,[__ImageBase]` for every table of a function), is found by following the
one decoded branch into a block nothing falls into, and a range check may sit up
to 128 instructions above the jump. Either way the check must compare the register
the table is indexed by, or one it was copied from just above the comparison, with
no call in between that may overwrite it, and
`jae` after `cmp $c` admits `c` cases where `ja` admits `c + 1`. A dispatch whose
check compares another value, or that a branch enters between the check and the
jump, is still not followed. A block several branches enter is followed back the
same way when all of them sit in one straight run that nothing else enters and
that does not change the base (MSVC's `if (a && b && c) { ...; continue; }` above
a switch). The last of them may be the table jump of a switch whose `default`
body is also the target of the values the switch has no case for. MSVC's byte-index switch (`movzx eax, byte ptr [rdi+rbx+map]; mov
ecx,[rdi+rax*4+table]`) is read when its check compares the byte table's index:
the jump table then has one entry per value the checked byte entries take, which
must be every value up to the largest. A byte or halfword table indexed at
another scale than its entry width, or sign-extended (`movsx`), is not read.
A check against a register is read when that register holds one constant on
every decoded path into the check (MSVC's `mov r12d,8` above a loop and `cmp
ecx,r12d; ja` at its head). A switch inside a loop may be based and checked on
the way in. A base set ahead of the loop is read when it holds one constant on
every decoded path into the dispatch, and its check may sit below a branch into
the dispatch block only when that branch is the same check (clang-cl tests the
selector once on each arm of an `if/else` above the switch). A check above
checks of other arguments (gcc's `cmp edi,8; ja out; test edx,edx; jle out`
ahead of the dispatch) is read when it is the only check of the index on the one
decoded path from the function's entry, and every check on that path compares
registers the function was entered with. Since a `default` the compiler knows is
unreachable leaves a table shorter than such a check admits, these tables are
read only when every entry is code in the dispatching function and nothing the
function's code names, such as another table's address, lies inside them. The
same holds for any check such a dispatch finds once the function's walk is done,
and a `jb` into the dispatch after `cmp $c` then admits `c` cases. With no check
at all, nothing is read.
A check may also compare the index's value in another register: clang checks
`lea -0x49(%r9),%eax` with `cmp $7,%al`, reuses eax, tests other values, and
recomputes the index with `add $-0x49,%r9d`. Where the check nearest the jump
compares another value, or none is read, the walk follows the values of the
straight run above the jump through copies, extensions and constants added, and
the checks up that run of the same value, together, bound the table: a byte
check only when the index came from a byte or halfword it provably keeps in
range (`cmp $7,%al` on a `movzbl` less 0x49 is eight cases, and so is `cmp
$0x49,%al; jb` above `cmp $0x50,%al; ja`). Where the checks leave the index 2
to 8, the table has nine entries, the first two unused. The walk reads such a
count once the function's walk is done, so that a branch into the run below a
check is known. The count stands only for a table of code in the dispatching
function with nothing else inside it. Checks of that value that provably do not
bound the index read no table, rather than one as long as the nearer check of
another value admits; where that check admits more than a table holds, the
table is read as far as its entries are code, as before.
An index built from comparisons, such as the region code MSVC and clang build
from float compares out of `setae`, `cmov` and `sbb`, takes known values, but a
`default` the compiler knows is unreachable makes the table only as long as the
case labels, so those values do not say where it ends. A loaded value, an
argument or a loop counter bounds nothing either, so `for (i = 0; i < 9; i++)
switch (i)` is not read.

A table the walk does not read is not silent. A computed jump whose target is an
entry read out of a table (a pointer at an index scaled by its width, or a
narrower entry added back to a base), but whose base or range check the walk
cannot prove, leaves its case bodies undecoded, and the references they make are
in no answer: gcc `-fipa-ra` keeps the base in a caller-saved register across a
call, a float-derived selector or a loop counter only the case bodies keep in
range has no range check, MIPS PIC loads the base from
the GOT. `--from` a function that dispatches through such a table says so in
`coverage.notes`, as does `--from` the jump itself, and a `--to` that finds
nothing names the first three in the image with their functions, since the
reference asked about may be made in a case body (`coverage.unread_tables` lists
the same three, `coverage.unread_tables_count` counts them all). A jump through
a pointer (a structure field, an argument, a GOT or import slot, a vtable, a
returned value, an array of function pointers passed in or called after the
epilogue, a table whose entries are function entries), a PLT stub and a return
index no table and add no note, and neither does a table the walk read.
`kuna decompile` reads a switch through the function's own data flow and
recovers many of these.

```
$ kuna xrefs unreadtable_x86_64 --to t_c_0
note: 3 computed jumps dispatch through jump tables the walk could not read (their base or bound is not proven), at 0x10001b in caller_saved, 0x100052 in unguarded, 0x10007a in bit_index: code only those jumps reach was not decoded, so a reference made there is not in this answer
# 0 references to t_c_0 @ 0x100128
```

A target nothing references is exit `0` with `count: 0` — an answer, not a
failure. A name that resolves to nothing is exit `1` with the reason on stderr; a
malformed command line is exit `2` with the usage block.

## `kuna arm-effects` — A32 memory accesses across calls

```sh
kuna arm-effects program.elf helper --json
kuna arm-effects program.elf 0x10000
```

Supply a function symbol or its exact hexadecimal entry in a linked ARM
ELF32 executable. Both forms emit JSON. The query needs sized A32 function
symbols and file-backed code. It does not guess extents from the next name.

Each read or write carries its instruction address, width in bytes, base
and signed byte offset relative to entry, region and direct transfer chain.
For instance, if the caller adds four to r0 and the callee stores one byte
at r0 plus three, the reported offset is seven. Different argument bases
may alias. A store through an argument can also invalidate a saved link
when the walk cannot rule out overlap. Negative SP offsets denote the
local frame and nonnegative offsets the incoming stack.
The chain gives the actual arguments at each transfer.
Paths list hexadecimal instruction addresses. The `choices` array
records conditional edges taken (true) or skipped (false) within each
body, including branches that bypass a predicated operation. A transfer
or access carries the choices leading up to it. The active instruction
language must match the data byte order. BE8 inputs are rejected.

Inspect `complete` first. An empty `writes` array rules out modeled writes.
A null `writes` leaves the set open. Consult `observed_writes`, `escapes` and
`unresolved` for partial observations. Those include possible continuations
assuming normal, ABI-conforming returns. The analysis does not reconstruct
pointers from fragments or follow pointers loaded from memory. It assumes
ordinary private stack memory and nonwrapping pointer arithmetic. A missing
body, uncertain address, unsupported operation or budget cut prevents a
complete result. These are successful queries. Input errors exit 1 and
usage errors exit 2.

### Checking a saved word

```sh
kuna arm-effects program.elf caller --slot r0 --json
kuna arm-effects program.elf caller --slot lr --json
```

`--slot` takes an incoming register (r0 through r12, or lr). It asks
whether its four stored bytes survive one direct call until a reload
into that register. A saved LR may also be loaded into PC. Read the
three booleans in `slot` independently. `same_location` checks the
addresses and widths, `sp_restored` checks the final SP at return and
`preserved` requires a matching word with no possible intervening
clobber on any path. A false result means the fact was not established.

Offsets are relative to entry SP, except `slot_from_call_sp` which is
relative to SP in `call.arguments`. Each path gives the save, reload,
call, intervening writes and refusal reasons. A conditional overlap on
even one path prevents a guarantee. The check assumes normal returns
and a private frame. It makes no prediction about the eventual return
target or argument types.

## `kuna raw-pcode` — instruction-level SLEIGH output

```
kuna raw-pcode ./a.out main --count 10
kuna raw-pcode ./a.out 0x401000 --count 1 --json
kuna raw-pcode ./a.out 0x401000-0x401020 --json
kuna raw-pcode ./a.out main --follow --json
```

```text
# 1 instruction at main @ 0x40071d (0x40071d..0x40071e, 1 bytes)
0x40071d: 55  PUSH RBP
  (unique,0x4f900,8) = COPY (register,0x28,8)
  (register,0x20,8) = INT_SUB (register,0x20,8), (const,0x8,8)
  STORE (const,0x3,8), (register,0x20,8), (unique,0x4f900,8)
```

Each instruction's p-code exactly as SLEIGH lifts it, beside the bytes it
consumed and its disassembly, before any decompiler analysis, simplification or
SSA construction (`decompile --raw` prints the decompiler's IR after its
passes). The operand, the flags and the window are `kuna disassemble`'s: a name
lists its function extent, a bare address 64 bytes, and `--count`, `--bytes` or
a `0xstart-0xend` range bound the walk; a derived walk stops at 1024
instructions. A window the caller bounded is answered without the whole-image
discovery walk when that walk could not change it, as for `disassemble`.

For a headerless file, use `--raw-image --target T --base ADDRESS` and a
numeric address or range, as in `disassemble`. Listing and `--follow` addresses
use the selected target's CODE units; p-code varnode offsets keep the
translator's representation.

The straight line is lifted forward from the start and never guessed: it stops
at the first instruction that does not lift or that would cross the end of the
window or of mapped memory, keeps what it lifted on stdout (text `# stopped at`,
JSON `error`), prints `error:` on stderr and exits `1`. `stop_reason` is
`range_end`, `instruction_limit`, `mapped_end` or `decode_error`, and `end` is
the exclusive end of what was lifted. `truncated` means what it means for
`disassemble`, that the 1024-instruction cap on a derived walk ended it (text:
`# truncated at`), and also that a lift failed; a `--count` the walk met is not
truncation. A walk the end of mapped memory cut short gets `disassemble`'s
note. A start in a non-executable data section is lifted anyway, with a
`note:` on stderr (and in `notes`).

`--json` is `disassemble`'s envelope with `kind: "pcode"` — `binary`, `kind`,
`target` (`name`, `address`, `address_hex`), `start`/`start_hex`,
`end`/`end_hex`, `count`, `bytes`, `truncated`, `notes` — then `stop_reason`,
`error` (`address`, `address_hex`, `message`, or null) and `instructions`. Each
row has `address`, `address_hex`, `size`, lowercase hex `bytes`, `mnemonic`,
`operands` and the ordered `ops`. Each op has the SLEIGH `opcode`, an `output`
varnode or null, and ordered `inputs`; each varnode has its address `space`,
`offset`, `offset_hex` and byte `size`. A `const` offset is the constant itself;
the first input of `LOAD`/`STORE` is the accessed space's id, and a `BRANCH` or
`CBRANCH` into `const` is a branch by that many ops inside the same lift.

When SLEIGH lifts a delay slot with its branch (a MIPS `jr`), the row's `size`
and `bytes` cover both and its ops include the slot's before the branch;
`--count` counts the pair as one. A MIPS unaligned pair (`lwl`/`lwr` and the
like) lifts as the decompiler lifts it: one half makes the whole access and
the other has no effect. An odd ARM32 address is a Thumb code pointer:
it lifts as Thumb at the even address, inside a function too, in a decode
context scoped to the query. `--isa arm` with an odd address is an error, a
range is read literally, and other architectures keep odd addresses.

`--follow` walks direct flow from the start instead and groups the lifts into
blocks. Successors are read the way the decompiler's flow reads them: a branch
into `const` stays inside the lift, ops after an unconditional transfer are
dead, and a lift falls through unless its last live op is `BRANCH`,
`BRANCHIND` or `RETURN`. So a predicated instruction (ARM `movle`, x86
`CMOVG`) lists the next address twice, as a `branch` and as its `fallthrough`,
and the walk goes on; a call is assumed to return and is not entered. The
window is `--bytes` or the range, else the function extent (64 bytes outside
any function); `--count` caps the lifts (1024 by default), and a failed lift is
reported once however many edges reach it. JSON has `binary`, `kind: "flow"`,
`target`, `start`, `range_end` (exclusive bound of the window, not a claim every
byte below it was lifted), `complete`, `instruction_count`, `notes`, `issues` and
`blocks` (`start`, `start_hex`, `successors`, `instructions`). An edge has a
`kind` (`branch`, `fallthrough`, `indirect`, `unresolved`) and a `target`
(null when unknown). `issues` lists `indirect_branch`, `out_of_range`,
`overlapping_instruction`, `instruction_limit`, `decode_error` (with its
`message`) and `unsupported_pcode_flow` (a relative branch that leaves the
lift); `complete` means the bounded walk met none of them, not that every
runtime path is proven. A decode error exits `1` with the graph already built.

If a direct call will never return, add `--noreturn 0xSITE 0xTARGET` to
`--follow`. For example, `--noreturn 0x10008 0x10010` stops the path through
the call at 0x10008 to 0x10010. Other calls to 0x10010 still fall through.
A skipped conditional call and a separate branch can still reach the next
instruction. The callee need only be mapped in this image, even outside
the window. Its behavior is your assumption.

Use hex code addresses in the same units as the instruction addresses.
Repeat once per distinct site. Duplicate sites, bad syntax or omitting
`--follow` exit 2. Each site must be reached and lifted within the budget,
with one direct `CALL` as its last op and no competing transfer except
conditional branches. An indirect call, unmatched site or destination, or
unmapped target exits 1 with a diagnostic and no graph. Accepted contracts
appear in the text header and in a JSON `assumptions` array sorted by site
(`kind: "noreturn"`, `site`, `site_hex`, `target`, `target_hex`). The field
is absent without contracts.

For several walks, put the image, `--follow --json` and shared load options
(including ISA, slice, language, mode, definitions and raw image mapping)
before `--batch`. Start each request with `--walk` and a name, address or
range. Only that walk gets its `--addr`, `--count`, `--bytes` and `--noreturn`
flags. A Thumb pointer changes the context for one walk.

```bash
kuna raw-pcode ./a.out --follow --json --batch --walk main --count 8 --walk 0x401000 --bytes 32
```

### Batch results

Both commands stream a JSON object with a `results` array in request order,
including duplicates. Choose a member explicitly with `--member NAME` for
multi-object archives. Each item has a zero-based `index`, the original
`request` operand, numeric `status`, an `error` string or null, and `result`
containing the single-query JSON. A failed lookup has a null result. A
decode error keeps its partial graph. Diagnostics also go to stderr.
Image-wide hints appear once per load. The process exits 0 if all requests
succeed, or 1 after reporting all items if any fail. A shared input error
can prevent the entire batch.
Invalid command syntax exits 2 before any answers are written.

## `kuna disassemble` / `kuna read` — instructions or bytes, when the pseudocode is not enough

```bash
kuna disassemble ./a.out main                    # a function, whole extent
kuna disassemble ./a.out main --json             # machine-readable
kuna disassemble ./stripped.bin 0x8049850 --addr # a raw address
kuna disassemble ./a.out 0x1140-0x11a0           # an explicit range
kuna disassemble ./a.out 0x2010 --addr --bytes 64  # bytes no function owns
kuna read ./a.out 0x100003f30 --addr --bytes 96  # a hexdump of a data address
kuna disassemble ./packed.bin 0x2010 --addr --as code   # decode data as code anyway
```

The floor to fall back to when the ceiling gives way. Every RE agent that asked
for this had already tried decompiling: a function with no recovered body, a
dispatcher emitted as `switch(0)`, an indirect call through a stack buffer the
program decrypts at runtime. When the pseudocode cannot answer, the instructions
still can — and until now the only way to see one was to leave kuna for
`objdump`.

The target is a **name**, an **address**, or a **range**:

| Target | What is listed |
|---|---|
| `main` | The function's extent — the same extent `kuna functions` reports as `size`. On a DOS program that is where the function's flow ends, and a note names the range holding the bytes up to the next function. A name is resolved as a symbol first, so a function really called `abc` is never read as `0xabc`. |
| `0x8049850` (`--addr` for bare hex) | That function's extent if the address is a discovered entry; otherwise 64 bytes from exactly there. |
| `0x1140-0x11a0`, `0x1140..0x11a0` | Exactly that half-open span — the direct replacement for `objdump -d --start-address=.. --stop-address=..`. |

`--count N` stops after N listed entries and `--bytes N` after N bytes; either
overrides the derived extent, and a listing stops at whichever limit it reaches
first. Also accepted: `--as`, `--follow`, `--json`, plus the shared `--mode`,
`--option N V`, `--slice`, `--target`, `--sleighpath`.

For a headerless image, use a numeric address or range with `--raw-image`,
`--target`, and `--base`. For example, these AVR bytes contain `NOP; RET`:

```bash
printf '\000\000\010\225' > avr.bin
kuna disassemble avr.bin 0x100-0x102 --raw-image --target avr8:LE:16:default --base 0x100
kuna read avr.bin 0x101 --bytes 2 --raw-image --target avr8:LE:16:default --base 0x100
```

Address `0x101` selects file offset `2`. Numeric addresses, displayed row
addresses, and span endpoints are in CODE units; `--bytes`, `size`, and file
offsets are always bytes. A partial final word rounds the displayed exclusive
end up, not the byte count. Operand text is the language's own rendering and is
not rescaled: AVR prints branch targets as byte offsets, so a `rjmp 0x2` row at
`0x0` jumps to the row at `0x1`. The `.asm` of `decompile-project` adds that word
after the instruction (`; to word 0x1`). Reads have file provenance and no object fixups.
For raw ARM32, specify `--isa arm|thumb`. A single odd code address denotes a
Thumb pointer; explicit ranges and data addresses are literal.

```
$ kuna disassemble ./fauxware main --count 9
# 9 instructions at main @ 0x40071d (0x40071d..0x40073e, 33 bytes)
0x40071d      55                    PUSH RBP
0x40071e      4889e5                MOV RBP,RSP
0x400721      4883ec40              SUB RSP,0x40
0x400725      897dcc                MOV dword ptr [RBP + -0x34],EDI
0x400728      488975c0              MOV qword ptr [RBP + -0x40],RSI
0x40072c      c645f800              MOV byte ptr [RBP + -0x8],0x0
0x400730      c645e800              MOV byte ptr [RBP + -0x18],0x0
0x400734      bf15094000            MOV EDI,0x400915
0x400739      e8d2fdffff            CALL 0x400510
```

Address, raw bytes, instruction. The instruction text carries exactly **one**
space between mnemonic and operands — the same spelling `kuna xrefs` puts in its
`instruction` field, so one `grep 'CALL 0x400510'` matches both surfaces and the
JSON. `--json` emits

```json
{"binary": "...", "kind": "code", "target": {"name","address","address_hex"},
 "start": N, "start_hex": "0x..", "end": N, "end_hex": "0x..",
 "count": N, "bytes": N, "truncated": false, "notes": [],
 "instructions": [{"address","address_hex","size","bytes","mnemonic","operands","text"}]}
```

`bytes` on a row is that instruction's own bytes as contiguous lowercase hex
(`"4889e5"`); `end` is one past the furthest byte the listed instructions cover —
the last one's end, except where `--follow` rows overlap — so a truncated listing
hands back the address to resume from. `kind` is `"code"` here
and `"data"` in the byte view below.

Bytes the translator will not decode are listed in place as `.byte` rows and the
walk continues — a listing that ran into inline data says so where it happened
instead of stopping silently. How far one such row reaches depends on the
architecture. Where any address can start an instruction the row is one byte, and
the walk tries the next. Where instructions must be aligned, code can only resume
on that grid, so the row runs to the next boundary and the listing stays on it:

```
0x10020       b8feffff              .byte 0xb8,0xfe,0xff,0xff
```

rather than a `.byte 0xb8` at `0x10020` followed by rows at `0x10021`, `0x10025`
and `0x10029` — addresses no ARM instruction can begin at. The grid is the
alignment the rows already decoded all share, so an ARM listing of 4-byte rows
resumes on 4 and a Thumb listing that has decoded a 2-byte row resumes on 2.
Before the first decoded row it is what the instruction set needs: 4 on AArch64,
A32, MIPS32 and PowerPC, 2 on Thumb and RISC-V. A row ends early where the code
switches between A32 and Thumb (or MIPS32 and MIPS16) or a known function starts,
and bytes that would decode across a switch that a `$a` or `$t` mapping symbol marks
are a `.byte` row up to it.
In raw word-addressed images an undecoded row runs to the next CODE word.
Staying on the grid is also what lets the literal pool below be recognized at
all: a pool word is only folded when it starts a decoded row.

### Literal pools are listed as data

A constant that will not fit an ARM/MIPS/PowerPC immediate is parked in `.text`
beside the code that uses it and loaded PC-relatively, so a function's own extent
contains words that are not instructions. Decoded, they are a lie: `main` in the
`1337ARM` crackme ended

```
0x8454        10a89de8              ldmia sp,{r4,r11,sp,pc}
0x8458        39050000              andeq r0,r0,r9, lsr r5
```

where `0x8458` is the success constant `0x539` the `ldr` at `0x8440` loads, and
`andeq` is four bytes nothing executes. Such a word now lists as the constant it
holds, with the reason on **stderr** (and in `notes`):

```
0x8458        39050000              .word 0x00000539
```

The evidence is inside the listing and nowhere else: some instruction **in the
listed range** spells the address out and reads it, and none branches to it. A
word is left decoded if it is in a writable section, if a function symbol sits on
it, if it is unaligned or not 1/2/4/8 bytes wide, or if its width does not tile a
whole number of decoded rows — so no address in the listing ever moves, folded or
not. The width is the width of the **access**, not of the address: `ldrh
r0,[0x1003c]` reads two bytes out of a four-byte slot, and folds nothing. Listing the word on its own contains no such load, which is the escape hatch
when the raw decode is what you want:

```
$ kuna disassemble ./1337ARM.bin 0x8458-0x845c
0x8458        39050000              andeq r0,r0,r9, lsr r5
```

The `mnemonic` is `.byte`/`.short`/`.word`/`.quad` by width and `operands` is the
value zero-padded to it; the row's `bytes` are the image's, as for any other row.

### Branch targets a straight line walks over — and `--follow`

Decoding forward from one end assumes every byte starts an instruction or is
inside one. Hand-written and obfuscated code breaks that on purpose: a two-byte
`EB 01` jumps over one junk byte, and from the junk byte on the listing is a
reading of instructions the program never executes. The rows that come back are
not merely missing one — they are wrong, and nothing in them says so:

```
$ kuna disassemble ./corrupt.exe 0x43d060 --addr --count 70
0x43d08c      eb04                  JMP 0x43d092
0x43d08f      eb01                  JMP 0x43d092
0x43d091      c2aceb                RET 0xebac          <- covers 0x43d092
...
0x43d0ad      e9c0c89504            JMP 0x4d99972       <- outside the image
0x43d0c0      e83492aae2            CALL -0x1d119d07    <- not in the bytes
```

Two things now happen. Every listing reports the addresses **its own branches
name** that no row of it starts at, on **stderr** and in `notes`:

```
note: the decode ran across 3 addresses this range's own branches name --
0x43d092, 0x43d0ae, 0x43d0c1 -- so no row starts at them; the instruction printed
over each one, and the rows after it until the decode re-synchronizes, spell bytes
the program never executes that way -- re-run with --follow to decode from those
addresses too
```

Only targets inside the listed span are reported: a branch out of the range says
nothing about the range. On ordinary compiler output there is nothing to report —
across ~800 vendored fixture functions the note fires on eight, every one of them
a real desynchronization.

`--follow` then decodes from every address flow from the start reaches — the
targets of its branches and calls, to a fixpoint over whatever the new rows
themselves branch to. One re-anchor is not enough: at `0x43d092` the very next
instruction is another `EB 01`, and only following that one too reaches the real
`0x43d096`.

```
$ kuna disassemble ./corrupt.exe 0x43d060 --addr --count 70 --follow
0x43d08f      eb01                  JMP 0x43d092
0x43d091      c2                    .byte 0xc2
0x43d092      ac                    LODSB ESI
0x43d093      eb01                  JMP 0x43d096
...
0x43d0c3      aa                    STOSB ES:EDI
0x43d0c4      e2cc                  LOOP 0x43d092
```

— a LODSB/STOSB decryption loop with its back edge, where the straight line had a
call and a jump that are not in the file.

`--follow` never lists **less** than the plain listing: bytes no flow reaches are
still listed, decoded straight-line in between and spelled `.byte` where they do
not tile an instruction, and the two listings cover the same span. It is off by
default because it costs a second walk and a straight line is the right answer
for compiler output.

Where two reachable paths read the same bytes as different instructions — a
conditional branch into the middle of the instruction it skips, a jump back into
an instruction, a `75 01` hop over a junk `e8` lead byte — **both rows are
listed**, each path decoded until it meets an address the other already starts a
row at, so rows can overlap under `--follow` and only under it. A note names the
rows that start inside another:

```
$ kuna disassemble ./fixture.dylib 0x240 --addr --bytes 12 --as code --follow
note: --follow decoded from one address the straight line would have walked over -- 0x245 --; ...
note: 3 rows start inside another listed row -- 0x245, 0x249, 0x24a -- where two reachable
paths read the same bytes as different instructions; --follow lists both readings, so these
rows overlap rather than tile
0x240         85ff                  TEST EDI,EDI
0x242         7401                  JZ 0x245
0x244         b8b82a0000            MOV EAX,0x2ab8       <- the fall-through reading
0x245         b82a000000            MOV EAX,0x2a         <- the branch target's
0x249         00c3                  ADD BL,AL
0x24a         c3                    RET
0x24b         c3                    RET
```

Rows stay in address order, and `end` (with `bytes`) is one past the furthest
byte any row covers, which under overlap need not be the last row's own end.
`--count N` lists the N lowest-addressed rows, however late flow reaches one of
them, spending at most four decodes per row to find them, so a staircase of
ever-lower branch targets cannot make a short listing decode its whole window (a
target the walk did not get to is reported as past the budget); as in the plain
listing, a `--count` that runs out is the length you asked for and does not set
`truncated`, which only the 1024-instruction cap below sets.

A branch target `--follow` still has no row for is reported with the reason that
is true of it, each with its own move, and is never also counted among the
addresses it decoded from:

| Reason in the note | Move |
|---|---|
| only bytes no flow from the start reaches branch there (the straight-line fill) | disassemble from it on its own |
| flow reaches it and the bytes there do not decode as an instruction | none: the branch, not the listing, is suspect |
| the window ends at or before it, inside the instruction straddling the end | widen `--bytes` or the range |
| the `--count N` budget (or the 1024-instruction cap) ran out before it | raise `--count` |

### The byte view

An instruction listing is the wrong answer for a data address, and for a while it
was the only one on offer. An agent that asked kuna for the encoded globals at
`0x100003f30` got `ADD byte ptr [RCX],AL` / `OR CL,byte ptr [RBX]` — a correct
decode of `00 01 02 03 ..` and a lie about the program — and left for `xxd`.

So the target picks its own rendering, and `--as` overrides it:

| `--as` | What is listed |
|---|---|
| `auto` (default for `disassemble`) | Instructions, unless the start address is in a section the loader marks as data and not as code (`.rdata`, `.rodata`, `__TEXT,__const`) — then bytes, with the reason on **stderr**. A discovered function entry is always code, wherever it was linked. |
| `code` | Instructions, whatever the section says. A packer puts real code in `.data`. |
| `data` (default for `kuna read`) | Bytes, whatever the section says. |

`kuna read` is the same command with `--as data` as its default — the spelling to
reach for when what you want is the bytes, not a view of them as instructions.

```
$ kuna read ./crackme 0x100003f30 --addr --bytes 96
# 96 bytes at 0x100003f30 (0x100003f30..0x100003f90)
0x100003f30   00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f  |................|
0x100003f40   10 10 10 10 10 10 10 10 10 10 10 10 10 10 10 10  |................|
0x100003f50   20 20 20 20 20 20 20 20 20 20 20 20 20 20 20 20  |                |
0x100003f60   25 73 00 43 72 61 63 6b 6d 65 20 4c 65 76 65 6c  |%s.Crackme Level|
```

Sixteen bytes a row, space-separated, with the printable-ASCII gutter — `xxd -g1`
with kuna's own address column, so the two are diffable. `--json` replaces
`instructions` with the contiguous span and its rows:

```json
{"binary": "...", "kind": "data", "target": {...},
 "start": N, "start_hex": "0x..", "end": N, "end_hex": "0x..",
 "count": N, "bytes": N, "truncated": false, "notes": ["..."],
 "hex": "000102030405060708090a0b0c0d0e0f",
 "rows": [{"address","address_hex","size","bytes","ascii"}],
 "fixups_coverage": "chained-fixups", "fixups_reason": null,
 "fixups": [{"address","address_hex","size","kind","symbol","addend",
             "target","target_hex","file_bytes","image_bytes","returned"}],
 "provenance": [{"start","start_hex","end","end_hex","size","source",
                 "file_offset","file_offset_hex","segment","overlaps"}]}
```

`hex` is the whole span in one piece and `rows[].bytes` is that same string cut
into sixteens — use either, never both. `count` is the number of listed entries
in both views (instructions, or hexdump rows); `bytes` is the span. A byte view
honors the requested end exactly, where an instruction listing overshoots to the
end of the instruction that straddles it. `notes` carries anything the command
would have said on stderr, so a `--json` caller never has to read two streams.

The bytes are the **load image's**, the ones the decompiler and every other
surface read, and that is not the file wherever a load-time fixup lands. A
Mach-O chained-fixup rebase or an ELF `RELATIVE` slot holds the pointer the
loader stores, not the chain word or the zero on disk; a chained **bind** holds
a zero, kuna's placeholder for the address the loader looks up in another image
at run time. So every fixup slot the span overlaps is listed whole in `fixups`:

| Field | What it is |
|---|---|
| `kind` | `rebase` (an address in this image, which the loader slides), `bind` (a symbol's address, which the loader looks up: a chained bind, an ELF `GLOB_DAT`/`JUMP_SLOT`), or `relocation` (any other ELF dynamic relocation, which kuna does not apply). |
| `symbol`, `addend` | The symbol a bind or relocation names, as the image spells it (`_malloc`), and a bind's addend; `null` where there is none. |
| `target` | The value the loader stores, where this image alone determines it: a rebase's target, a bind to a symbol the image defines. `null` for an import. |
| `file_bytes`, `image_bytes` | The slot's bytes in the file (`null` past the segment's file content) and in the load image. |
| `returned` | What `hex`/`rows` hold there: `file` (the file's own bytes), `applied` (the loader's value, `target`), or `placeholder` (zero standing in for an import's address). It is decided by comparing `image_bytes` with `file_bytes`, so a slot whose file bytes already hold `target` says `file`: GNU ld writes x86-64 `RELATIVE` targets in place, and a `REL` or `RELR` slot keeps its addend, the target, there. |

`fixups_coverage` names the metadata the list came from — `chained-fixups`
(Mach-O `LC_DYLD_CHAINED_FIXUPS`), `dynamic-relocations` (a linked ELF's
dynamic relocation tables, `SHT_RELR` included), `partial` (some of an ELF's
tables, or of a Mach-O's fixup chains, could not be read, and `fixups_reason`
says which; the slots they relocate are missing from `fixups` and hold the
file's bytes), or `none`, where `fixups` is empty. `fixups_reason` is `null`
otherwise. `none` is a PE at its preferred base or a classic Mach-O, whose rebased
words are already the unslid pointers and whose bytes are the file's wherever
`provenance` below says `file`, and a relocatable object (`.o`, `.obj`), whose
bytes are kuna's own layout of it with the relocations it supports applied,
which this list does not cover.
`returned` says `file` where the loader keeps the file's own bytes. A span gets
one note, naming up to three slots, when it
overlaps anything but a rebase whose bytes already are its target: a bind, an
applied slot, an unapplied relocation, or a rebase whose file word is not yet
its target (a chain word, or a `RELA` slot's zero):

```
$ kuna read ./fixture.dylib 0x4000 --addr --bytes 8
note: these bytes overlap a load-time fixup slot: 0x4000 bind _malloc (kuna's zero
placeholder for an address the loader looks up at run time; the file holds
0000000000000080) -- `--json` lists each in `fixups`
# 8 bytes at malloc @ 0x4000 (0x4000..0x4008)
0x4000        00 00 00 00 00 00 00 00                          |........|
```

Where the bytes come from is the other half. The load image answers for a
segment's whole memory size, and the file need not back all of it: a `.bss`
(an ELF `p_memsz` past its `p_filesz`), a Mach-O segment whose `vmsize` runs past
its `filesize` (`__PAGEZERO`, which holds nothing in the file, or the page
Apple's ld64 rounds `__LINKEDIT` up to), a PE section whose `VirtualSize` runs
past its raw data. kuna reads that memory as zeroes, as the decompiler always
has. `provenance` cuts the span wherever the source changes, so a zero the file
holds and a zero kuna filled in no longer look alike. The ranges tile
`[start, end)` exactly:

| Field | What it is |
|---|---|
| `source` | `file` (the file's bytes from `file_offset` on, which are the listed bytes except at a slot `fixups` lists), `zero-fill` (memory the segment declares past the bytes the file holds for it), `repaired` (file-backed bytes kuna rewrote before parsing the image: an ELF section table it cannot read cleared, a PE's DOS magic set to `MZ`, its data-directory count clamped; the file holds other bytes at `file_offset`), or `unknown` (an image no segment of the file describes: a relocatable object, whose layout is kuna's own, or a TE or MZ image). |
| `file_offset` | Where the range starts in the file, counted from the file's first byte, so a fat Mach-O's slice offset is included. `null` unless `source` is `file` or `repaired`. |
| `segment` | The segment holding the range, as the image declares it: `index` (its 0-based entry in the table that declares it: the ELF program header table, as `readelf -l` numbers it; the Mach-O load commands, as `otool -l` does; the PE section table, as `objdump -h` does; `null` for the PE header page), `name` (the Mach-O segment or PE section; `null` for an ELF `PT_LOAD` and for the PE header page), `start`/`start_hex` and `size` (`vmaddr` and `vmsize`, `p_vaddr` and `p_memsz`, a section's address and `VirtualSize`), `file_offset`/`file_offset_hex` and `file_size` (the bytes kuna reads from the file for it: `filesize`, `p_filesz`, a section's raw data up to its `VirtualSize`), and `permissions`. `null` where `source` is `unknown`. |
| `overlaps` | Every other segment that declares the range's addresses, below; empty for nearly every image. |

`permissions` is `r`, `w` and `x`, each or `-`, from Mach-O `initprot`, ELF
`p_flags` or a section's `IMAGE_SCN_MEM_READ`/`WRITE`/`EXECUTE` bits; the PE
header page is `r--`, as Windows maps it. A segment that declares no read
access (`__PAGEZERO`'s `---`, a `PT_LOAD` without `PF_R`, a section without
`IMAGE_SCN_MEM_READ`) is listed all the same. Zero fill, repaired bytes and an
unreadable segment are also notes, on stderr and in `notes`, and the text
view's rows do not change:

```
$ kuna read ./fixture 0x0 --addr --bytes 16
note: zero fill, not file bytes: 0x0..0x10 in __PAGEZERO (0x0 bytes in the file,
0x100000000 in memory) -- kuna reads a segment's memory past what the file holds
for it as zeroes; `--json` lists each range's source in `provenance`
note: no read access: 0x0..0x10 in __PAGEZERO (permissions ---) -- the image
declares the segment unreadable; kuna lists its bytes anyway
# 16 bytes at Reset @ 0x0 (0x0..0x10)
0x0           00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00  |................|
```

A read across the end of `__LINKEDIT`'s file content comes back in two ranges:

```json
"provenance": [
  {"start_hex": "0x1000102d8", "end_hex": "0x1000102e0", "source": "file",
   "file_offset": 33496, "file_offset_hex": "0x82d8",
   "segment": {"name": "__LINKEDIT", "start_hex": "0x100010000", "size": 16384,
               "file_offset": 32768, "file_offset_hex": "0x8000",
               "file_size": 736, "permissions": "r--"}},
  {"start_hex": "0x1000102e0", "end_hex": "0x1000102e8", "source": "zero-fill",
   "file_offset": null, "file_offset_hex": null, "segment": {"name": "__LINKEDIT", ...}}]
```

An image can also declare an address more than once: two `PT_LOAD`s over one
page from different file offsets, a Mach-O segment or PE section whose extent
runs into another's. The load image serves one of them, the same one for every
surface: it orders the segments by start address, segments that start together
in the order the image's table lists them, ends each one's zero fill where the
next one starts, and reads an address from the first segment that covers it.
So the first-listed of two segments at one address wins, a lower-starting
segment's file bytes win over a higher-starting one's, and any segment's file
bytes win over another's zero fill. That is kuna's static choice, not a
loader's: Linux maps `PT_LOAD`s in program-header order with `MAP_FIXED`, so the
last one wins, a whole page at a time, and Ghidra puts the later one in default
memory and the earlier one in an overlay. The bytes and the range's `source`, `file_offset` and
`segment` stay the served segment's. Each other segment that declares any of
the range's addresses is listed in `overlaps`, as `{source, file_offset,
file_offset_hex, segment}`: what that segment holds there (`file`, `repaired` or
`zero-fill`), where its bytes for the range start in the file, and the segment
in the same shape as above. The span is cut wherever that set changes, so every
overlap covers its whole range. Segments that only meet (`p_vaddr + p_memsz` at
the next `p_vaddr`) or share a page without sharing a byte are not overlaps,
which also means a page Linux would replace whole is not listed for the bytes
outside the later segment. A span with any overlap gets one note. Two 16-byte
`PT_LOAD`s at `0x401000`, from file offsets `0x1000` and `0x2000` (Linux 6.8 maps
the second's `ff ee dd ...` there):

```
$ kuna read ./ab.elf 0x401000 --addr --bytes 16
note: overlapping segments: 0x401000..0x401010 is read from file offset 0x1000 in
the PT_LOAD at 0x401000 (program header 0), and the PT_LOAD at 0x401000 (program
header 1) maps it from file offset 0x2000 -- the image maps these addresses more
than once; kuna orders its segments by start address, equal starts in table
order, ends each one's zero fill where the next starts, and reads the first that
covers an address; `--json` lists the others in each range's `overlaps`
# 16 bytes at sub_401000 @ 0x401000 (0x401000..0x401010)
0x401000      11 22 33 44 55 66 77 88 99 aa bb cc dd ee ff c3  |."3DUfw.........|
```

```json
"provenance": [
  {"start_hex": "0x401000", "end_hex": "0x401010", "source": "file",
   "file_offset": 4096, "file_offset_hex": "0x1000",
   "segment": {"index": 0, "name": null, "start_hex": "0x401000", "size": 16,
               "file_offset": 4096, "file_offset_hex": "0x1000",
               "file_size": 16, "permissions": "r-x"},
   "overlaps": [
     {"source": "file", "file_offset": 8192, "file_offset_hex": "0x2000",
      "segment": {"index": 1, "name": null, "start_hex": "0x401000", "size": 16,
                  "file_offset": 8192, "file_offset_hex": "0x2000",
                  "file_size": 16, "permissions": "r-x"}}]}]
```

A listing stops at the end of **mapped memory**, whatever length was asked for.
The load image answers a read that starts on a mapped address for its whole
length, zero-filling anything the segments do not cover, so a window that runs
off the end of the code used to decode that fill: on a crackme whose executable
segment stops at `0x080d1904`, `kuna disassemble 0x80d18b0 --count 30` listed
eight `ADD byte ptr [EAX],AL` rows out of bytes that are not in the file, while
`kuna disassemble 0x80d190b` — an address in the same unmapped gap — correctly
refused. Both now agree: the listing clips to the mapped run holding the start,
an instruction that would straddle the end lists as `.byte`, and the stop is on
**stderr** and in `notes`, with the next mapped address to resume from.

```
$ kuna disassemble ./keygenme 0x80d18b0 --addr --count 30
note: the listing stops at 0x80d1904, where the segment holding 0x80d18b0 ends --
the bytes above it are not in the image, and the next mapped address is 0x80d2f50
```

A listing whose length nobody asked for is capped at 1024 instructions, flagged
`truncated` and marked in the header. The extent is only an upper bound — clipped
at the next discovered entry or the end of the CODE section — so where discovery
is thin one "function" can run to the end of `.text` (`main` in one unpacked
crackme clips to 19,106 instructions). On a DOS program, whose code range holds its
data too, the listing stops where the function's flow ends and says so:

```
$ kuna disassemble dazzle.exe sub_3a856
note: sub_3a856 ends at 0x3a872, after the last instruction its flow reaches; its flow reaches none of the 12146 bytes from there to 0x3d7e4 (the range 0x3a872-0x3d7e4 lists them)
# 13 instructions at sub_3a856 @ 0x3a856 (0x3a856..0x3a872, 28 bytes)
```

An explicit `--count`, `--bytes` or range is honored however long.

This is a query, not an engine change, and it reinvents nothing: the binary is
loaded once through the same in-process seam `decompile-all` uses
(`bootstrap_from_object` → `commit_pending_analysis`), and every row comes from
`Translate::print_assembly` — the seam the console's own `disassemble` command
(`IfcPrintdisasm`) and the `decompile-project` `.asm` export already print
through. Nothing is committed into the engine, nothing is decompiled, and no
emitted C changes. Verified against `objdump -d`: 19,368 instructions across four
binaries — a 32-bit x86 ELF, an x86-64 ELF, a stripped x86-64 PIE and an x86-64
PE — byte-identical at every address, with the same instruction boundaries.

A window the caller bounded — `--count`, `--bytes`, or an explicit `start-end`
range — does not pay for the program-wide function-discovery walk. That walk is
what `--mode` turns on for a whole-binary *decompilation*, and on a large image it
dominates: `auto` selects `fast` from 2 MiB up, whose retained discovery pass
decodes every executable byte, so listing 40 instructions of a 9.4 MB PE whose
`.text` is 99.4% of the file took 20.1 s, of which 40 instructions were 0.1 s.
Such a listing is answered from the load's own symbols instead (1.4 s, the same
bytes). The walk is not skipped, only deferred: when it is the only thing that can
answer — a name it invents (`sub_1190` on a stripped image), an address it alone
knows, a bare address in a data section whose view depends on there being an entry
— the command falls back to it and answers exactly as before. Naming `--option
listing` or `--option fast_funcdisc` yourself keeps your setting either way, and a
listing whose length came from the function extent always takes the full walk.

Exit codes follow the house contract: a listing is `0`; an unresolvable name or
an address with nothing mapped behind it is `1` with the reason on stderr (on a
packed image, run `kuna unpack` first — the original addresses do not exist until
you do); a malformed command line is `2` with the usage block.

## `kuna strings` — the string inventory

```bash
kuna strings ./a.out                                  # every literal, with the functions that use it
kuna strings ./crackme.exe --json                     # machine-readable
kuna strings ./a.out --filter '(?i)password|flag'     # regex over the text
kuna strings ./crackme.exe --encoding utf16           # wide Windows literals
kuna strings ./crackme --encoding utf8                # literals opening with a non-ASCII character
kuna strings ./a.out --section .rodata --min-length 8
kuna strings ./bundle --termination nul               # only the char[N] literals
```

The triage query: what text is in this binary, where does it live, and — the part
`strings(1)` cannot answer — **which function uses it**. Finding the prompt is
never the goal; opening the routine that prints it is, and that hop is one
command here because kuna already has both halves.

The rows come from the analyzer tier's own matcher, not a second scanner
(`kuna-analysis/src/analyzers/strings/`, the port of Ghidra's `StringsAnalyzer`),
over the address set that pass scans; under `--termination nul` a row here is
exactly a `char[N]` literal `kuna decompile` prints, at the same address. The
reference columns come from the same index behind `kuna xrefs`
(`kuna-analysis/src/listing/xrefs.rs`). Nothing is committed into the engine and
no emitted C changes.

| Column | What |
|---|---|
| `address` / `address_hex` | The **virtual** address of the first character byte — not a file offset, so it pastes straight into `kuna decompile --addr` or `kuna xrefs --to`. |
| `text` | The literal, terminator excluded. TAB/CR/LF are escaped in the text surface so a row stays one line; `--json` carries them verbatim. |
| `length` | Visible characters (code units for a UTF-16 row). `byte_length` is what it occupies, terminator included. |
| `encoding` | `ascii`, `utf8` or `utf16` — which reading found it. A row is `utf8` only when it actually holds a multi-byte sequence. |
| `nul_terminated` | The run ended at a NUL, so it is a C string and not merely printable text. Always `true` under `--termination nul`. |
| `section` | The section it lives in, `null` on an image scanned by segment. |
| `xrefs_count` | How many references land anywhere in the literal's extent, so `lea rax,[fmt+4]` still counts as a use. |
| `functions` | The functions those references come from, `{name, address, address_hex}` each. |

### Flags

`--encoding ascii\|utf8\|utf16\|all` (default `ascii`). `ascii` is the analyzer's
own 1-byte width. **`utf16` is not a convenience** — a UTF-16LE literal read at
1-byte width ends at the NUL after its first character, which is exactly why a
wide Windows API argument renders as `LoadLibraryW("n")` instead of
`L"ntdll.dll"`. The 2-byte matcher mirrors the 1-byte one exactly (same character
recognizer, same require-NUL-end rule, same minimum), over units on even
addresses. Scope is UTF-16**LE** whose units are in the 1-byte charset — the
Windows-API case; a big-endian or non-Latin wide literal is not recovered.

`utf8` is the other reading of the **1-byte** width, not a third width. The
recognizer is ASCII, so a byte `>= 0x80` ends a run and a literal that opens with
a non-ASCII character is reported from the byte after its last multi-byte
sequence — an address nothing in the image refers to, so that row also comes back
with `xrefs_count 0` and no `functions` while `kuna xrefs --to` the literal's real
start answers one. `utf8` decodes well-formed sequences as characters, which puts
the row back on the address the code loads and lets the existing reference walk
fill the last two columns:

```
$ kuna strings ./no-standards --encoding all --json --filter magical      # before
  "address_hex": "0x200c", "text": ")/ so what was the magical keycombination? ",
  "length": 43, "encoding": "ascii", "xrefs_count": 0, "functions": []
$ kuna strings ./no-standards --encoding all --json --filter magical      # now
  "address_hex": "0x2000", "text": "＿φ( °-°)/ so what was the magical keycombination? ",
  "length": 50, "encoding": "utf8", "xrefs_count": 1, "functions": [{"name": "sub_1011", …}]
```

It is a superset of the ASCII reading rather than a rival to it — a continuation
byte is never in the 1-byte charset, so no decoded sequence can swallow a byte
the ASCII matcher would have taken, and an ill-formed sequence costs one byte and
the scan carries on. So `all` takes it *in place of* the ASCII reading (running
both would report the same text twice, once at a truncated address), a row with
no multi-byte content is still reported as `ascii`, and an image with no
multi-byte content reads identically under `ascii` and `utf8`. `--min-length`
counts characters, so a 5-character kaomoji in 12 bytes is 5. Overlong encodings,
surrogates, out-of-range lead bytes and control characters are all declined, so
none of them joins two neighbouring runs into one.

`--termination nul|any` (default `any`). Ghidra's `requireNullEnd` takes only a
run closed by a NUL, because the markup it plants is a `char[N]` and nothing else
describes one. As a report that rule loses whole regions: a length-prefixed name
table — `\x0cout.js\x06std\x12_0x8ec6b3`, the shape a bundled JS or bytecode
payload carries — holds no NUL at all, so
`--section .rodata --filter '_0x|out.js'` over a 977 KB Node bundle answered
`count 0` where `strings -a` read 635 names. The default is therefore `strings(1)`'s
rule over kuna's address set, and `nul` restores the pass-faithful view. Both
report `nul_terminated` per row, so a C literal stays distinguishable from a
printable fragment, and both report the policy in the `termination` field and the
text header.

The cost is the same one `strings(1)` pays: a printable run inside code is
usually instruction bytes. On a 1 MB x86-64 image the relaxed scan reports 5,138
rows against 1,776 — 2,565 of the additions are in `.text`. `--section` and
`--filter` narrow it; `--termination nul` removes it entirely.

`--min-length N` (default `5`, the analyzer's own `minStringLength`).

`--filter REGEX` matches anywhere in the text. The flavor is
`. * + ? | () [] {n,m} ^ $`, the `\d \w \s` shorthands and their negations,
backslash escapes, and a leading `(?i)` for case-insensitive matching; groups are
always non-capturing. Anything outside that — a lookaround, `\b`, `\xNN` — is a
command-line error (exit `2`), never silently reinterpreted into a different
pattern. Backtracking is budgeted: a pathological
pattern reports those rows as non-matching with a warning on stderr rather than
hanging.

`--section NAME` restricts the scan to one section; the leading `.` is optional
(`--section rdata` finds `.rdata`). A section the image does not have is exit `1`
naming the ones it does.

`--no-xrefs` skips the reference walk — the expensive half, since it loads and
lifts the program. Rows still carry text, address, and section; `xrefs_count` is
`0` and `functions` empty.

Plus the shared `--json`, `--mode`, `--option N V`, `--slice`, `--target`,
`--sleighpath`.

### Output

```
# 8 strings in ./SCORPiON.exe (ascii, min length 5, termination any, scanned by sections)
0x416030	ascii	15	.data	1	sub_401160	Correct serial!
0x41605c	ascii	16	.data	1	sub_401160	E24546F5F6B39F59
0x41613c	ascii	14	.data	1	sub_401350	%[^-]-%[^-]-%s
```

A `#` header naming the query, then one tab-separated row per string: address,
encoding, length, section, reference count, referencing functions, text. Text is
last because it is the only unbounded column.

```json
{"binary": "...", "encoding": "ascii", "min_length": 5, "filter": null, "section": null,
 "termination": "any", "scanned": "sections", "xrefs": true, "count": N,
 "strings": [{"address","address_hex","text","length","byte_length","nul_terminated",
              "encoding","section","xrefs_count",
              "functions": [{"name","address","address_hex"}]}]}
```

### What it deliberately does not report

The scan covers the **loaded and initialized** address set — the allocated,
file-backed sections, which is Ghidra's `getLoadedAndInitializedAddressSet`. So
`.strtab`/`.symtab` symbol names and `.comment` are absent whatever
`--termination` says: those are not in the image the program runs, and the ones
that name something are already in `kuna functions`. That is the narrowing
against `strings -a`, which reads the whole file.

An image with no usable section table — a UPX-packed ELF keeps its program
headers and nothing else — falls back to its `PT_LOAD` segments, and the
`scanned` field says which set was walked (`sections` or `segments`). On a packed
image the answer is the packer's own data; unpack first and ask again:

```bash
kuna unpack ./packed -o ./unpacked && kuna strings ./unpacked --filter '(?i)flag'
```

A binary with no strings is exit `0` with `count: 0` — an answer, not a failure.
An unreadable or unparseable binary, or an unknown `--section`, is exit `1` with
the reason on stderr; a malformed command line is exit `2` with the usage block.

## `kuna crypto` — the crypto-constant inventory

```bash
kuna crypto ./crackme.exe                             # every recognized constant, with the functions that use it
kuna crypto ./crackme.exe --json                      # machine-readable
kuna crypto ./crackme.exe --algorithm aes             # keep rows whose algorithm contains "aes"
kuna crypto ./crackme.exe --section .rdata --no-xrefs # one section, no reference walk
```

findcrypt's question: which well-known cipher and hash constants does this image
carry, where, and **which function uses them**. The scan is a byte-signature
search over the same loaded, initialized sections `kuna strings` walks (segments
on an image with no section table); the owners come from the same reference index
behind `kuna strings` and `kuna xrefs`. Nothing is committed, so no emitted C
changes. Load flags (`--mode`, `--option`, `--isa`, `--slice`, `--target`,
`--sleighpath`) are those of `kuna strings`.

Three kinds of row:

| `kind` | What | Where it is looked for |
|---|---|---|
| `table` | AES S-box, inverse S-box, Te0–Te3, Td0–Td3, rcon; DES S1, IP, PC-1; MD5 T; SHA-1 IV; MD5/SHA-1 A..D; SHA-224/256/384/512 IV; SHA-256/512 K; CRC-32 (reflected `0xEDB88320` and normal `0x04C11DB7`) and CRC-32C tables; Blowfish P-array and the first 16 words of each S-box; ChaCha/Salsa20 `"expand 32-byte k"` / `"expand 16-byte k"` | every section, at every byte offset, as bytes (`u8`), bytes widened to 32-bit words (`u8->u32le`/`be`), 32/64-bit words in either byte order (`u32le`, `u64be`, ...), and a 64-bit table as hi/lo 32-bit pairs (`u32x2le`/`be`) |
| `immediate` | TEA/XTEA delta `0x9E3779B9` (also RC5/RC6 Q32), `0x61C88647`, `0xC6EF3720`; RC5/RC6 P32; CRC-32/CRC-32C polynomials; SHA-1 K0–K3; the first word of the MD5/SHA-1/SHA-2 IVs, MD5 T[0], SHA-256/512 K[0]; ChaCha `"expa"` | executable sections only, in the image's own byte order |
| `alphabet` | a Base64 alphabet: a printable run of exactly 64 distinct characters (or 65 ending in a `=` pad), at least 48 alphanumeric; `name` says `standard`, `URL-safe` or `custom` and `text` carries it | every section |

SHA-256's IV is also BLAKE2s's and SHA-512's is BLAKE2b's, so those rows say
`SHA-256/BLAKE2s` / `SHA-512/BLAKE2b`. A match wholly inside a longer one is
dropped: the SHA-1 IV is one row, not also the MD5 state it begins with, and
the first word of a table is not also reported as an immediate.

A `table` or `alphabet` row names every function with a reference into any byte
of it (`xrefs_count` counts those references). An `immediate` row names the
function whose decoded instruction encodes it, or, for a literal-pool word that
is loaded by reference, the functions that load it. An immediate built from
several instructions (ARM64 `movz`/`movk`, MIPS `lui`/`ori`) has no contiguous
bytes and is not found.

### Output

```
# 6 crypto constants in ./cryptoconst_x86_64 (scanned by sections)
0x401184	TEA/XTEA	negated delta 0x61C88647	immediate	u32le	4	.text	0	tea_encrypt
0x4011bb	TEA	decrypt sum 0xC6EF3720 (32 * delta)	immediate	u32le	4	.text	0	tea_encrypt
0x4011f8	CRC-32	polynomial 0xEDB88320 (reflected)	immediate	u32le	4	.text	0	crc32_update
0x402020	Base64	alphabet (custom) ZYXWVUTSRQPONMLKJIHGFEDCBAzyxwvutsrqponmlkjihgfedcba9876543210+/	alphabet	text	64	.rodata	1	b64_char
0x402080	SHA-256	round constants K	table	u32le	256	.rodata	1	sha256_round
0x402180	AES	S-box	table	u8	256	.rodata	1	sub_bytes
```

A `#` header, then one tab-separated row per constant: address, algorithm, name,
kind, layout, byte length, section, reference count, functions.

```json
{"binary": "...", "algorithm": null, "section": null, "scanned": "sections",
 "xrefs": true, "count": N,
 "constants": [{"address","address_hex","algorithm","name","kind","layout",
                "byte_length","section","text","xrefs_count",
                "functions": [{"name","address","address_hex"}]}]}
```

A binary with no recognized constant is exit `0` with `count: 0`. An unreadable
or unparseable binary, or an unknown `--section`, is exit `1` with the reason on
stderr; a malformed command line is exit `2` with the usage block.

## `kuna blobs` — the embedded-file inventory

```bash
kuna blobs ./firmware.elf                      # every embedded image and archive, with the functions that reference it
kuna blobs ./firmware.elf --json               # machine-readable
kuna blobs ./firmware.elf --extract out/       # also write each file to out/<kind>_<address>.<ext>
kuna blobs ./firmware.elf --kind png,zip --section .rodata --no-xrefs
```

Lists the whole image and archive files stored in the binary's mapped sections:
a logo, an icon set, a packed resource, a dropper's payload. Each row has the
file's address, kind, exact length and section, and the functions that
reference any byte of it, from the reference index `kuna strings` and
`kuna xrefs` use. The image is not modified.

A candidate is a magic number. It is listed only when its container structure
walks to its end, which is also what gives the exact length:

| `kind` | listed when |
|---|---|
| `png` | every chunk from `IHDR` to `IEND` has a matching CRC-32 and an `IDAT` is present |
| `jpeg` | the marker segments reach `EOI` after a frame header and a scan |
| `gif` | the block stream reaches the trailer after at least one image |
| `bmp` | the header's file size equals the pixel array the DIB header describes |
| `ico` | the directory's images follow it back to back and each is a PNG or a DIB |
| `zip` | the end-of-central-directory record's directory names a local header for every entry |
| `gzip` | the deflate stream inflates to the trailer's CRC-32 and length |
| `xz` | the stream footer and index CRC-32s match and the index sums to the blocks |
| `zstd` | the frame's blocks reach the last block inside their size limits |

No image is decoded. A truncated file (a PNG with no `IEND`) is not listed. A
file stored inside a listed one (a PNG in a zip or an ICO) is not listed
separately. A zip is located from its end record, so a self-extracting stub in
front of it is not part of the row; a zip64 archive is not listed. A zstd frame
of only raw blocks with no declared content size is not listed. The scan's work
is capped at sixteen times the section size, so a hostile image built to make
every candidate walk far ends the scan early with the rows found so far.

`--extract DIR` creates `DIR` and writes each listed file as
`<kind>_<address>.<ext>` (`png_3c0.png`, `jpeg_440.jpg`, `gzip_6c0.gz`); the
row's `file` field names it. `--kind` keeps the named kinds, comma-separated.
`--section` scans one section (with or without its leading dot). `--no-xrefs`
skips the reference walk (`xrefs_count` 0, no functions) and needs no processor
spec.

`kuna decompile` names the same files: each is a `<kind>_<address>` data symbol
typed `unsigned char[length]` unless a symbol already covers the address
(`--option blobs off` turns that off).

### Output

```
# 5 embedded blobs in ./embedded_blobs_x86_64.so (scanned by sections)
0x3c0	png	69	.rodata	1	get_logo
0x410	gif	47	.rodata	1	get_icon
0x440	jpeg	331	.rodata	1	get_photo
0x590	zip	297	.rodata	1	get_archive
0x6c0	gzip	86	.rodata	1	get_packed
```

A `#` header, then one tab-separated row per file: address, kind, length,
section, reference count, functions, and the extracted path under `--extract`.

```json
{"binary": "...", "section": null, "scanned": "sections", "xrefs": true, "count": N,
 "blobs": [{"address","address_hex","kind","length","section","file","xrefs_count",
            "functions": [{"name","address","address_hex"}]}]}
```

A binary with no embedded file is exit `0` with `count: 0`. An unreadable or
unparseable binary, an unknown `--section`, or an `--extract` directory that
cannot be written is exit `1` with the reason on stderr; a malformed command
line is exit `2` with the usage block.

## `kuna unpack` — statically unpack a UPX-, NEOLite- or PKLITE-packed executable

```bash
kuna unpack ./packed                                   # writes ./packed.unpacked
kuna unpack ./packed -o snake.bin --json
kuna unpack ./stripped --raw-lzma 0x1403ea000:0x14053e47c -o payload.bin --json
```

The first move on a packed binary, and the only one that helps: every other kuna
surface is honestly useless on one. A UPX-packed file contains a loader stub and a
compressed blob, so `kuna functions` finds nothing, and decompiling the entry point
gives you the decompressor. `kuna unpack` reconstructs the original image so the rest
of the CLI has a program to work on — on the witness that filed this gap, `kuna
functions` goes from `count: 0` to 70, `main` included.

Three packers are recognized, and which one is decided before anything is decoded,
so the answer on a file that is none of them is unchanged. A **NEOLite** image
announces itself with a `.NEOpack` section that owns the entry point; a **PKLITE**
DOS program with its decompressor stub at the DOS entry point (a PE, NE, LE or LX
program whose DOS stub is one is not); everything else goes to the UPX arm, whose
`no UPX PackHeader found` is still what an unpacked file gets.

It runs **in-process**, with no external tooling: `upx -d` cannot be assumed present
wherever a release `kuna` runs, and handing a hostile binary to a packer to look at it
is not a thing an analyzer should do. The UCL NRV2B / NRV2D / NRV2E decompressors, the
LZMA1 decoder and the branch-target filters are reimplemented in
`kuna-analysis/src/upx/`.

Default output is `<binary>.unpacked`, overwritten if it exists (the name is
unambiguously this command's own artifact, and a command that fails its second
invocation is worse than one that rewrites its own output). `--json` emits
`{binary,output,packer,loader_version,format,format_name,method,method_name,level,
filter,filter_hex,pack_header_offset,pack_header_offset_hex,packed_size,
compressed_size,unpacked_size,count,blocks:[{offset,offset_hex,u_len,c_len,method,
method_name,filter,filter_hex,stored}]}`, where `count` is the number of compressed
blocks consumed.

### PKLITE

```bash
kuna unpack ./DAZZLE.EXE -o dazzle.exe      # "packer": "pklite" with --json
```

PKLITE (PKWARE, 1990–96) compresses a DOS EXE or COM behind a decompressor stub.
The rebuilt EXE has the original MZ header, relocation table, load module, `CS:IP`,
`SS:SP` and allocation fields, plus any overlay; a COM comes back whole.

```text
unpacked DAZZLE.EXE -> dazzle.exe
  packer:      PKLITE 1.00 (header says 1.00/l)
  compression: large
  compressed:  73824 bytes at 0x300 (packed file 74730 bytes)
  load module: 189160 bytes, 58 relocations
  header:      original (PKLITE's copy at 0x50)
  entry:       1b58:0000, stack 2e68:0080
  alloc:       min 0x0042, max 0xffff paragraphs
  overlay:     7 bytes
  unpacked:    189679 bytes
```

Where the compressed data starts and how it was compressed are not in any header
field you can trust (the version word is often wrong), so they are read out of the
stub's own code. Covered: the 1990 betas, 1.00–1.15, 1.50–2.01 and the v1.20
in-house builds, small and large compression, extra compression (`-e`), scrambled
stubs, the Megalite and UN2PACK variants, and the PKLAXFIX startup patch. On 64
real PKLITE files from 1990s shareware archives, and on the file in issue #1288,
the output is byte-identical to deark's. Without `-e`, PKLITE keeps a copy of the
original header, and it is used when it agrees with the footer's registers and the
relocation count. Otherwise (`"header": "reconstructed"`) the header is rebuilt
from the footer: `MAXALLOC` is the packed file's, and `MINALLOC` is estimated from
the stub's free-memory check. Results that do not stop the unpack come back as
`warnings`, for example a program that checks the `PK` signature PKLITE writes into
its PSP, or a kept header that disagrees with the footer. A stub that matches no
known variant exits `1` naming the part (`unsupported PKLITE file: the copier
matches no known PKLITE copier`), and data that does not decode exits `1` with
`corrupt PKLITE file: …`. Neither writes a file.

`--json` emits `{binary,output,packer,container,reported_version,detected_version,
large,extra,v120,scrambled,compressed_offset,compressed_offset_hex,compressed_size,
load_module_size,relocations,header,header_copy_offset,header_copy_offset_hex,entry,stack,min_alloc,
max_alloc,overlay_size,packed_size,unpacked_size,warnings}`. `container` is `exe` or
`com`. `extra` is `none`, `xor` (standard `-e`) or `complement`. `header` is
`original`, `reconstructed` or `none` (COM). `entry` and `stack` are `SEG:OFF` hex
strings.

### NEOLite

```bash
kuna unpack ./CryptoME.exe --json     # "packer": "neolite"
```

NEOLite (NeoWorx, ~1999) compresses each original section **in place** and appends
`.NEOpack`, the loader stub, and `.NEOdata`. The original section table survives
untouched, so every virtual address and virtual size still describes the original
image and nothing has to be inferred by running the stub — which is what the tester
who filed this had to do, in Unicorn. The codec is an LZX derivative (58 position
slots, three repeated offsets, `256 + slot * 8 + len_slot` main symbols) with
DEFLATE's length tables and code-length transmission; `kuna-analysis/src/neolite.rs`
decodes it.

Three things are restored beyond the bytes: the entry point moves off the stub to
the `push OEP; ret` operand the stub hands over with, the import data directory is
re-pointed at the program's own descriptor array (found in the recovered `.rdata`,
not the stub's decoy), and the section the entry point lands in gets its
`CNT_CODE | MEM_EXECUTE | MEM_READ` back — the packer rewrites every section to plain
read-write data, and a `.text` that does not say it is code is a section no
disassembler walks. A section the packer stored uncompressed — resources usually are
— is carried through as it stands and reported `"compressed": false`; it fails the
code-table validity test on its first block header, which is what keeps plaintext
out of the decoder.

`--json` emits `{binary,output,packer,entry,entry_hex,stub_entry,stub_entry_hex,
import_directory,import_directory_hex,packed_size,compressed_size,unpacked_size,count,sections:[{name,va,
va_hex,packed_size,unpacked_size,compressed}]}`, where `count` is the number of
sections that held a stream. On the witness (`CryptoME.exe`, 139,776 bytes) that is
3 sections and 447,488 bytes out, after which `kuna functions` goes from 0 to 387
with import names, and the recovered entry decompiles to the MSVC CRT startup.

Only 32-bit x86 PE32 images are rebuilt; a `.NEOpack` image with any other optional
header magic exits `1` naming it rather than rebuilding a layout nothing has been
checked against. The original imports come back but the packed image's own
`.NEOpack`/`.NEOdata` sections are kept, so the stub is still there to read.

**Coverage, and the failure contract.** Implemented: the ELF formats, `win32/pe` and
`win64/pe` (amd64 PE32+), methods 2–10 (NRV2B/NRV2D/NRV2E in their `_LE32`, `_LE16`
and `_8` bit layouts) and 14 (LZMA — what `upx --lzma` and `upx --best` write, and
what most recent packed binaries carry), and the x86 `cto`/`ctoj`/`ctok`/`ct32` and
ARM/AArch64 branch filters. A PE keeps its `PackHeader` in the header padding rather
than the tail, and its payload in one block followed by a trailer the unpacker
replays: the original PE header and section table, the import descriptors and names
UPX stripped out of the image, the base relocations it rebased and delta-coded, the
export directory it moved (every DLL's), and the resources it moved out of it all
come back, so the recovered file has a working import table, relocations and exports
and not just working code; an overlay (a signature, a MinGW COFF symbol table) is
appended at its original offset. The result is the file `upx -d` writes, except that
the import-address-table directory, `SizeOfHeaders` and each import descriptor's
`OriginalFirstThunk` keep real values where `upx -d` zeroes or recomputes them.
Everything else — the remaining methods (CL1B, DEFLATE, ZSTD, BZIP2), the
`win64/arm64` and `wince/arm` PE targets, UPX's exact-layout PE mode (PackHeader
version 14) and PE PackHeaders older than version 12, the remaining non-ELF targets,
a packed ELF shared library, the pre-12 ELF loader block layout, the
`ctojr`/PowerPC/RISC-V/delta filters — exits `1` with the thing it cannot do
**named**, and writes no file:

```text
error: ./x: unsupported UPX image: compression method 15 (DEFLATE)
error: ./x: unsupported UPX image: unimplemented UPX filter 0x80 (ctojr32: …)
error: ./x: unsupported UPX image: target format 43 (win64/arm64) -- only win32/pe and win64/pe (amd64) are implemented
error: ./x: no UPX PackHeader found
```

**`--raw-lzma` — when discovery cannot work.** A repacker that strips the
`PackHeader`, or a private packer that only borrows UPX's codec, leaves an image whose
payload is perfectly decodable and whose metadata is gone. `no UPX PackHeader found` is
then a correct answer and a dead end, because the one thing that gets past it —
*where the stream is* — is knowledge the reader already has:

```bash
kuna unpack ./keygenme.exe -o payload.bin --raw-lzma 0x1403ea000:0x14053e47c --json
#   "unpacked_size": 5489913,  "end_marker": false
```

`--raw-lzma START:END` skips discovery and decodes that range as one raw LZMA1 stream.
`END` is exclusive and `START+LENGTH` is accepted; endpoints are virtual addresses read
in hex — what you copy out of `kuna disassemble` or `kuna xrefs` — clamped to the bytes
the file actually stores for the section. `--raw-offsets` reads them as file offsets
instead, which is also the only reading available for an image no object parser
recognises.

Nothing declares the uncompressed size in this situation, so the decode runs to the end
of the *input* rather than to a length: **the size is a result, not a parameter**.
`--raw-max-size N` caps it (default 512 MiB) so a range that is not really a stream
fails instead of running until memory does. By default the range's first two bytes are
read as UPX's parameter prefix (`pb` in the low three bits of the first; `lc` and `lp`
in the low and high nibbles of the second); `--lzma-props pb,lp,lc` — or those two bytes
as hex, `--lzma-props 0x1a03` — overrides that for a stream carrying no prefix, and then
the range is stream body from its first byte. `--json` emits
`{binary,output,packer,codec,range_kind,range_start,range_start_hex,range_end,
range_end_hex,file_offset,file_offset_hex,lc,lp,pb,packed_size,compressed_size,
compressed_read,unpacked_size,end_marker}`.

What comes out is a payload, not a rebuilt executable — imports, relocations and a PE
header are not reconstructed, and `end_marker: false` is the normal answer because UPX
writes none. It is bytes to carve further, not a program to hand back to `kuna
decompile`.

That asymmetry is deliberate. A wrong unpacked binary is far more expensive than no
output at all: an unreversed filter leaves every call target in the file pointing
somewhere wrong while every size still adds up, the ELF still parses, and a reader has
no way to tell. So a run either produces the original file or refuses. Success is not
assumed from "it decoded" either — the walk requires the block stream to end on the
`UPX!` marker adjacent to the PackHeader (on a PE, to account for every byte of the
packer's trailer), to total exactly the original file size, and to reproduce **both**
of the packer's own Adler-32 checksums (a flipped literal byte
decodes to a wrong image of exactly the right length; only the checksum catches it).

### A dyld shared cache

```bash
kuna unpack dyld_shared_cache_arm64e --list [--json]        # index, address, install name
kuna unpack dyld_shared_cache_arm64e --image CoreFoundation # writes <cache>.CoreFoundation.unpacked
```

A dyld shared cache is not packed, but it is the same kind of first step: every
system library of an iOS or macOS release exists only inside one. Pass the main
cache file; its sub-caches (`.01`, `.27.dylddata`, `.44.dyldlinkedit`, ...) and
`.symbols` file are found beside it by the names its header records. `--list`
prints the images. `--image NAME` writes the chosen image as a standalone thin
Mach-O, the same rebuild every other surface does for itself (see
[`--image NAME`](#--image-name--one-image-of-a-dyld-shared-cache)). `--json`
reports `{binary, output, packer: "dyld_shared_cache", image, unpacked_size}` or,
with `--list`, `{binary, arch, mappings, images: [{index, address,
address_hex, path}]}`.

## `kuna decompile-project` — recompile-oriented project export

```bash
kuna decompile-project ./a.out                         # writes ./a.out.kuna/
kuna decompile-project ./a.out -o proj --functions main,parse
kuna decompile-project ./a.out --jobs 12               # 12 processes, protoorder-off artifacts
kuna decompile-project ./a.out --stream --jobs 12      # readable while it fills
kuna decompile-project ./a.out --progress --jobs 12    # progress, artifacts at the end
kuna decompile-project ./a.out --layout per-function   # funcs/0x<window>/0x<addr>.c + index.jsonl
```

The project-export face of the same in-process core
(`decompiler/crates/kuna-cli/src/decompile_project.rs`, a thin wrapper over the shared
`kuna_console::project` module — the decompile loop + artifact builders also behind the
web UI's Download-Binary-Source zip and `kuna_wasm project`). Identical
load-once/decompile-many path and flags —
`--functions`/`--addr`/`--max-fn-seconds`/`--max-fn-memory`/`--mode`/`--option`/
`--isa`/`--slice`/`--target`/`--sleighpath`/`--jobs`/`--stream`/`--progress`/`--layout`;
no `--json`.
`--functions` and `--addr` take `@FILE` lists here too
([above](#--functions----addr--a-selection-inline-or-from-a-file)). Omitted mode is the same
size-based `auto` policy as the other file front-ends. In particular, a project input
at least 2 MiB automatically suppresses the exhaustive Listing consumers, prologue
scan, and AIF gap walk through the `fast` preset, while substituting rooted direct-call
and bounded pointer-table discovery. Its unfiltered per-function watchdog also
defaults to 10 seconds instead of 120; `--max-fn-seconds` overrides it,
including `0` to disable. Explicit `--addr` selections remain exact and
suppress that whole-image walk by default; named selections keep it so
generated names can resolve. Explicit `--option fast_funcdisc on` can restore
its program facts for an address-selected run, but does not add definitions
outside the selection. An unfiltered serial export decompiles callees before
callers, the same order `decompile-all` takes (`--option protoorder`, above),
so a `struct_N` in the exported header is the record `decompile-all` means by
that name.

Project exports use the same aggregate verdict as `decompile-all`. Individual failures
remain comments/prototype tombstones and count in the final README. A mixed export with
at least one body exits `0`; a non-empty selection that produces zero bodies exits `1`
with the completed-file summary on stdout and a run-level diagnostic on stderr. The
verdict is taken only after the `.c`, `.h`, `.asm`, README and, under `--stream`,
`index.jsonl` have been finalized. `--assert` directives follow the same rules as on
`decompile-all`: every rejection is printed on stderr, `--assert-strict` makes one exit
`1`, and a directive the pipeline refused exits `1` on its own, again only after the
artifacts are written.

The completion line of a whole-binary export ends with how much of the image's
executable code the export covers. It is measured as `decompile-all --coverage`
measures it, with the NUL bytes no function lifted left out of the total:
`functions: 21 ok, 0 failed; code: 89.0% lifted, 89.0% decompiled of 958 bytes`
(fauxware above).
A share short of 100% never rounds up to it. The clause is left out when the
image publishes no executable bytes.
When some function ran into bytes that do not decode, the completion line of any
export also says how many, counted as `decompile-all --json` counts
`bad_instruction_functions`: `functions: 6 ok, 0 failed; 6 ran into bad
instructions; code: ...`. These functions are among the `ok` ones. Without any,
the line is as above.

`--layout per-function` writes one C file per function instead of `<name>.c`, so a
consumer of a large export reads one function without slicing a whole-program file
(the default, `--layout single`, is unchanged):

```console
$ kuna decompile-project ./pe_addrtaken_x86_64.exe -o proj --layout per-function
wrote proj: funcs/ (6 files, 917 bytes), pe_addrtaken_x86_64.exe.h (2521 bytes), ...
$ head -2 proj/index.jsonl
{"seq":0,"name":"sub_140001000","addr":"0x140001000","size":16,"path":"funcs/0x140000000/0x140001000.c","error":null}
{"seq":1,"name":"sub_140001010","addr":"0x140001010","size":32,"path":"funcs/0x140000000/0x140001010.c","error":null}
```

A function's file is `funcs/0x<window>/0x<addr>.c`, named by its address, where
`<window>` is the address rounded down to 64 KiB, so no folder holds more than one
64 KiB stretch of code. It holds exactly the block the single `.c` holds for that
function, after `#include "../../<name>.h"`, so the files concatenated in index order
are the single export's `.c`. A failed function still gets its file, holding the
error comment. `index.jsonl` has the `--stream` feed's fields with `path`, relative
to the export folder, in place of `c_offset`/`c_len`; it is address-ordered, or in
decompile order under `--stream`, where each line is written after its file. With
`--progress` it is the feed (`path` null) until the final index replaces it. The `.h`,
the `.asm` and the README's other sections are the single export's. A
per-function export first removes the function files a previous one left in `funcs/`
(only the `0x<window>/0x<addr>.c` names it writes; other files there stay, and a
symlinked `funcs/` or window folder is unlinked, never followed) and `<name>.c`, so it
never leaves another run's bodies beside its index. With `--boundaries`, each
listed range is one function, so the export writes one file per range plus one per
entry found outside them, or one per range alone under `--strict-boundaries`. Passing
the map as the selection too exports exactly its ranges:

```bash
kuna decompile-project ./app.exe -o proj --boundaries @map.txt --addr @map.txt --layout per-function
```

On a JVM input the export is a source tree instead, one `.java` file (`.kt` for a class
written as Kotlin) per root class under its package path (*JVM inputs* below). For a native binary it writes a
project folder — default `<binary-filename>.kuna/` next to the binary,
`-o/--output DIR` overrides — of four artifacts designed so a human or LLM can study the
binary and attempt recompilation:

- `<name>.c` — every decompiled function, address-ordered (decompile order under
  `--stream`), under `// Function: <name> @ <addr>` headers, failures as comments,
  `#include "<name>.h"`.
  One definition per loader- or analysis-discovered executable entry address:
  the export shares
  `decompile-all`'s CODE-backed target policy and one-record-per-entry
  enumeration above, so data import slots are not rendered as functions and a
  function carrying several names cannot produce several identical definitions.
  On a target that keeps data in memories apart from its code, the objects the header
  declares there and the ones a `data` directive types follow the functions, each with
  its initial value, when the image holds all of its bytes:
  `unsigned char table[4] = {0x12, 0x34, 0x56, 0x78}; /* EXTMEM:0x200 */`. Bytes held in
  part, or that C cannot spell at that type, are given in a comment, and an object
  without any, or in volatile storage, keeps only its declaration. A selection
  defines only what its functions name. With `--layout per-function`, `<name>.c` is
  written for these definitions alone.
- `<name>.h` — include guard + a generated recompile prelude (core scalar and
  `undefined`-family typedefs), the recovered user-defined type definitions, an
  `extern` declaration for every global the `.c` names by address (`&dat_2b080`, from
  `option globalref`) at the type the code uses it at, and one prototype per decompiled
  function, token-identical to the `.c` definition line. A global two functions use at
  two types is declared once, never as a scalar that disagrees with a direct `dat_<addr>`
  read or write elsewhere in the program (a record wins; direct accesses at two types
  leave it undeclared), with the other types listed in a comment on its line. On a
  target with several memories the comment also gives the global's place
  (`/* EXTMEM:0x200 */`).
  These are recovered signatures, not source-language declarations invented by the
  exporter. In particular, a `main` whose return register is not recovered can appear
  as `void main(void)`, which strict C compilers reject because `main` is a reserved
  entry-point name. A syntax-only consumer can remap it while including the header
  (`#define main kuna_recovered_main`); making it `int` would assert ABI information
  the decompiler did not recover and would break the header/definition identity.
- `<name>.asm` — labeled linear disassembly of every CODE section: labels match the `.c`
  function names, per-function `; arg:`/`; stack:` comments map decompiled variables to
  storage, undecodable bytes as `db` lines up to the next address an instruction can
  start at (4-byte steps on AArch64, A32, MIPS32 and PowerPC, 2 on Thumb and RISC-V,
  one byte on x86, one word on a word-addressed raw image, and never past a switch
  between A32 and Thumb; on a DOS program, a `; end of <name>` line
  where a function's flow ends short of the next label, as its `size` does; the bytes
  after it are still decoded), and a `; --- data ---` tail labeling named
  globals plus every `dat_<hex>` the `.c` references, with raw bytes and an `??` line for
  each part the image does not hold. Data-tail addresses
  use their source address space's units, and name the space when it is apart from the
  code (`; EXTMEM:0x200`). The number in a `dat_<hex>` name is such an address in the
  default data space, and `dat_51_byte1` is the second byte of the word at 0x51; in
  another memory the name carries it, `dat_EXTMEM_200`. A
  `dat_` name aliases a named symbol only at the same place.

  A narrowed export (`--functions` or `--addr`) sweeps only the code its `.c` was
  decompiled from, not every CODE section. For each selected function that is its
  extent, `[entry, entry + size)` as `kuna functions` reports it, joined with every
  instruction its decompile decoded (the `ranges` of `decompile-all --json`). Those
  ranges reach past the extent where the flow does, for example to the `.cold` block
  gcc lays out away from its function. The union is clipped to the CODE sections and
  merged where it touches, and each stretch is swept under its own
  `; --- code range 0x<start>..0x<end> ---` line, in address order, where a whole-image
  export prints `; --- code section` lines. Only the selected functions are labeled.
  Inside a stretch the sweep is the whole-image one, apart from an instruction that
  would run past the stretch's end, which becomes `db` lines. A function with no
  extent and nothing decoded inside a CODE section gets no stretch and no label. The
  data tail labels the `dat_<hex>` addresses the `.c` references, as a whole-image
  tail does, but of the image's named globals only those the `.c` names or the swept
  code points into. The `.c` names a global the `.h` declares, or a name the C text
  spells, split at `.` and `:` so `obj.field` and `ns::obj` name `obj`. The code
  points into a global when a `0x<hex>` constant in a swept instruction's operands
  falls inside it, so a string the C prints as a literal keeps its `s_<hex>` label
  when an instruction loads its address. A small constant can keep a label at a low
  address as well, such as an ARM vector name. The globals left out still end a bare
  `dat_<hex>` label's dump, so every label reads as it does in a tail that keeps
  them all. The README's file inventory says the `.asm`
  covers the selected functions' code; the `.c`, the `.h` and the rest of the README
  are what they were. Four functions of `libLLVM-15.so.1` (117 MB) selected with
  `--addr` export in 7 s with a 15 KB `.asm`, where the whole-image `.asm` was
  869 MB and the export took 32 s.
- `README.md` — size, arch id, entry point, function counts, sections table, file
  inventory. The entry point is the container's, reported through the inventory
  (an ARM entry carrying the Thumb bit prints at its even address) and
  `unavailable` for a container that declares none, such as a relocatable
  object. The sections table lists the loader's named, mapped sections at their
  load addresses — for a relocatable object, the synthetic layout the rest of
  the export uses, not every section at file offset zero.

The artifact format is purely additive and has no exporter-specific transform
(spec §9.7); the set of emitted definitions follows the selected P1 discovery
options, including `fast_funcdisc`.

Under `--jobs N` the `.h` needs one extra step. Its type block renders the
architecture's type factory *after* the loop, and a decompile can intern a type
into it, so a sharded parent's factory would be missing whatever the workers
recovered. Each worker therefore renders its own block and sends it back: when
they agree — which is what a shard that interned nothing renderable looks like,
and what every fixture measured here does — that block is the serial answer and is
emitted as is. The synthesized structures come back the same way: every worker
that renders them first forgets its own and mints all of the replayed ones, in
the serial order, and every other worker also sends its block without the
structures it numbered itself, so the types its own functions interned still
reach the header. When one block holds every definition the others hold, that
block is emitted as is; otherwise the parent says so on stderr and emits the
union, one whole definition at a time, so the `.h` still declares everything
the `.c` uses.

### `--stream` — the folder is readable while it fills

```bash
kuna decompile-project ./big.bin --stream --jobs 14
```

An ordinary export writes its folder at the end, so the whole run is dead time for
whoever is waiting on it: on a 147 MB image with 392,814 functions that is about
twenty-one minutes (1,248 s) at `--jobs 14` on this box before the first line of C
exists, and hours serially. `--stream` writes the same folder as the run goes and
starts at the entry point, so the part of the program a reader asked about first is
the part that is there first. It is driver policy — a flag, not a phase-model option —
and it is off by default.

**What appears when.** Before the load, which on a large image is the longest single
wait in the run, the folder is created and two files are written into it: `README.md`,
carrying the binary's path and size with `pending` in every cell the load has not
answered yet, and `.streaming`, phase `loading`, which keeps ticking on its own clock
for as long as the load runs so `updated_at` and `elapsed_s` separate a live load from
a dead process. Nothing else is touched, so a previous export of the same binary keeps
its `.c`/`.h`/`.asm` — and, if this run fails while loading, its `README.md` — while a
new one loads. Once the program is loaded, the C-only check passes and the target set
is non-empty,
the four artifacts plus `index.jsonl` are truncated and created — the `.c` with its
`#include`, the `.h` with the prelude and a pending type block, the `.asm` with its
two header lines, `index.jsonl` empty — and `.streaming` moves to phase `decompiling`
carrying `functions_total`. From there the decompile, the disassembly sweep and the
writer run at once: the `.asm` completes early, and each function is appended to the
`.c` and then announced in `index.jsonl`. Finalisation puts the real type block in
the `.h`, appends the `.asm` tails, rewrites the README and removes `.streaming`. A
narrowed export (`--functions`/`--addr`) is the exception for the `.asm`: its sweep
covers the bytes the selected functions' decompiles decoded, so it runs during
finalisation, ahead of the tails, and the `.asm` holds only its two header lines
until then.

**The order.** Two seeds start it: the image entry point (resolved through the
inventory, so an ARM entry carrying the Thumb bit lands on its even address) and
`main` by name, each taken only when it is one of this run's targets. Every finished
function reports the entries it reaches — direct `CALL` destinations, plus constants
that are known function entries inside a code section, which is the edge that reaches
`main` from `_start` through `__libc_start_main`. Intersected with this run's own
target set, those are the frontier the scheduler works breadth-first; when it empties, the
remaining targets follow in address order. The hints are a scheduling input and
nothing else: they enter no artifact, and an `--addr`/`--functions` export does not
grow a callee it was not asked for. When neither seed is a target the run says so on
stderr and the order is address order throughout. Under `--jobs N` the frontier is
served to N workers and the `.c` interleaves in completion order, which is not
reproducible run to run — and a frontier only leads while it is deep enough to feed
the pool. The 147 MB image's entry point calls three functions, which fills one chunk,
so once the seeds report, at `--jobs 14` the other workers start on the address cursor and the seed
neighbourhood is a short prefix of the `.c` rather than its whole first wave. At
`--jobs 1` the order is the plain breadth-first walk.

At `--jobs N` the seeds are handed to a worker like every other function, rather than
decompiled by the parent before the pool starts. A function can take its process down
with it — a deep enough expression overflows the stack, and a stack overflow aborts
rather than unwinding — and in a worker that costs the seed's own record, where in the
parent it cost the whole export. The seeds still lead, because they are still the head
of the frontier, but their neighbourhood no longer does: nothing fills the frontier
until their results arrive, so the other workers spend that first round on the address
cursor. Measured on the `fauxware` fixture at `--jobs 2`, `main`'s direct callees move
from the fourth block of the `.c` to the last. Ask for `--jobs 1` when the
entry-point-first order is what you are here for. That is also the one job count this
does not protect: with no pool, the parent decompiles every function itself and one of
them can still end the export.

**How the artifacts differ.** The function set is identical to a non-stream export of
the same selection, and the prototypes are the ones `--option protoorder off` produces:
an append-only export writes each body as it finishes and so cannot decompile callees
first, which is what types a call argument from the callee's recovered record in an
ordinary export. The layout differences below are what append-only costs on top of
that, and they are the contract:

- `<name>.c` — decompile order, not address order. A block is appended with one write
  and is never rewritten, so an offset a reader took stays valid; `index.jsonl` is the
  address-to-offset index that replaces the address ordering.
- `<name>.asm` — the sweep is byte-identical to a non-stream `.asm` with its
  `; arg:`/`; stack:` comment blocks removed from under the labels. Those blocks are
  appended afterwards in a `; --- variables ---` section, ahead of the unchanged
  `; --- data ---` tail, because the sweep finishes long before the variables exist
  and an append-only file cannot go back under a label. The `; --- variables ---`
  marker is written whether or not any function has variables — it is where a reader
  splits the sweep from the tails.
- `<name>.h` — the same prototype set, in the `.c`'s order. It is rewritten whole and
  atomically as prototypes accumulate, so it is always readable, but it carries no
  type definitions until the export completes and does not compile against the `.c`
  until then. At `--jobs N` its final type block is the worker-shard merge described
  above.
- `index.jsonl` — new, and kept after the run.
- `.streaming` — new, and removed when the run succeeds.
- `README.md` — rewritten whole at most every five seconds. While the export runs it
  opens with a streaming banner and a `## Streaming status` table; its file inventory
  describes the streamed layout, not the address-ordered one.

**`index.jsonl`** is append-only: one compact JSON object per line, written *after*
that function's `.c` block.

```
{"seq":0,"name":"_start","addr":"0x400580","size":44,"c_offset":23,"c_len":270,"error":null}
```

| Field | Meaning |
|---|---|
| `seq` | Zero-based, in write order. |
| `name` / `addr` | The function and its display address as a `0x…` string — the two the block's `// Function:` header prints. |
| `size` | The inventory extent in bytes, as a number; `0` when the extent is unknown. |
| `c_offset` / `c_len` | The block's byte span in the `.c`: `c[c_offset..c_offset+c_len]` is exactly `// Function: …` through the block's trailing blank line. |
| `error` | `null`, or this function's error string — the block is then the one-line `// Function: … (error: …)` comment form. |

A line exists only once its block is whole, which makes it the torn-read oracle for a
reader following the `.c`, the per-function progress feed, and the index a
decompile-ordered `.c` needs. The line itself is one write, but nothing promises a
write is atomic: a reader polling a running export ignores a final line that does not
end in a newline and picks it up on the next read.

**`.streaming`** is one line of compact JSON, replaced atomically, present only while
the export runs.

```
{"schema":1,"phase":"decompiling","pid":2927817,"started_at":1789162729,"updated_at":1789162747,
 "elapsed_s":17,"jobs":4,"seeds":1,"functions_total":3153,"functions_done":1570,
 "functions_failed":1,"seconds_since_last_result":0,"c_bytes":2316041,"asm":"complete","error":null}
```

| Field | Meaning |
|---|---|
| `schema` | `1`. Bumped whenever a field is added, removed or changes meaning. |
| `phase` | `loading`, `decompiling`, `finalizing` or `failed`. |
| `pid` | The exporting process, so a reader can tell a live export from an abandoned one. |
| `started_at` / `updated_at` | Unix seconds: when the export started, and when this file was last written. |
| `elapsed_s` | Seconds since `started_at`. |
| `jobs` | The `--jobs` request while `phase` is `loading`, and the workers actually spawned once the pool opens — `--jobs N` asks, the pool's memory trim answers. On a large image the load is most of the run, so a poller reading this during it is reading the request. `1` is the serial run. |
| `seeds` | How many seeds the order started from. `0` means neither the entry point nor `main` was a target, so the order is address order. |
| `functions_total` | Targets for this run. `null` while `phase` is `loading`. |
| `functions_done` | Results written so far, failures included. |
| `functions_failed` | How many of `functions_done` are error records. |
| `seconds_since_last_result` | How long the decompile has been quiet — the staleness signal. |
| `c_bytes` | Size of the `.c` as of this write. |
| `asm` | `pending` (the sweep has not started), `sweeping`, or `complete`. An image with no CODE section has nothing to sweep and reports `complete` from the first `decompiling` write — it is `pending` for as long as the phase is `loading`, since the target set that decides there is nothing to sweep is not resolved yet. A narrowed export's sweep waits for the decompile, so it reads `pending` until `phase` is `finalizing`. |
| `error` | `null`, or why the run stopped. Non-null only with `phase: failed`. |

It is written on the writer's own 500 ms clock rather than per result, so it can trail
`index.jsonl` by up to one tick; the index is the live feed and the status file is the
summary.

**Failure is reported in the folder.** Any operational error after the folder exists — an
unloadable image, a non-C output language, an empty target set, an I/O error on the
`.c`, the `.h` or `index.jsonl` — rewrites `.streaming` with `phase: failed` and the
message, and exits `1`. `.streaming` always carries the message; the README carries it
too, in its `## Streaming status` table, except in the one case where a previous
export's README is put back instead. That case is a failure before the run has
truncated anything of its own, which leaves the folder as it found it: a previous
export's `.c`/`.h`/`.asm` are untouched and its `README.md` is restored byte for byte,
so `.streaming` is the only trace of the attempt. With no previous README to put back,
a run that failed that early writes one that says so and inventories nothing, because
nothing was created. A `.streaming` left behind whose `pid`
is dead and whose phase is not `failed` means the run was killed.

An all-failed function set is deliberately different from an operationally failed
export. Every selected function finished and its error record is useful, so the exporter
finalizes every artifact, writes the `0 decompiled, N failed` README and complete
`index.jsonl`, removes `.streaming`, prints the completed-file summary, and only then
exits `1` with the aggregate diagnostic on stderr. A missing `.streaming` marker therefore
means the artifacts are complete, not that the process necessarily returned zero.

One case reports nothing in the folder: if whatever killed the writer also makes
`.streaming` unwritable — a full disk is both — the status file keeps its last good
contents and only stderr and the exit code say the run failed.

**Stopping takes a chunk.** When the writer dies the producers stop rather than
decompile the rest of the binary into a channel nobody reads, but they stop at a
boundary: `.streaming` flips to `failed` within a tick, while each worker first
finishes the chunk it is holding — up to 64 functions apiece, plus re-running
the ones that chunk's worker died before finishing, which can start fresh workers
and wait out one more stall window — so a `--jobs N` run ends within one chunk
rather than instantly, and `--jobs-chunk K` bounds that directly. At
`--jobs 1` the producer pulls one function at a time and stops at the next one.
The pool's closing `done: N functions` line counts what it actually delivered,
which on a run that stopped early is less than `functions_total`.

Two things are deliberately not immediate run failures. Per-function failures — including a
worker process that cannot be spawned, which degrades that whole chunk to error
records — are `error` records in the `.c` and in `index.jsonl`; the run exits `0` if at
least one body lands and exits `1` after finalization if none does. A poller that sees
no `failed` phase still has to read the final README or process status. And a
`.streaming` or `README.md` rewrite that fails mid-run,
since those report on the export rather than being it, warns once on stderr per file
per outage and is retried on the next tick — only the first pair, written at t=0 as the
proof the folder can be written at all, fails the run.

A binary that does not exist is refused before anything is created, and never leaves a
folder behind. Which refusal you get depends on the mode: the default `--mode auto`
stats the file to size the mode while arguments are parsed, so it exits `2` with the
usage block and `error: cannot read input binary metadata for mode auto: …` (this is
`decompile-project`'s own behaviour, with or without `--stream`); an explicit
`--mode fast|reliable|aggressive` skips that stat, and the streamed export's own check
exits `1` with `error: binary not found: …`. A folder another live export is already
streaming into is refused too (`.streaming` carrying the pid of a running process) —
the second run would truncate the first's `.c` and invalidate every offset a reader had
taken from it. That refusal names the way out: wait, pass `-o`, or delete the
`.streaming` if the process it names is gone.

**Refused.** `--stream` with `--assert` exits `2` without creating the folder: a
streamed export decompiles every function in turn, so an unqualified directive would
bind to all of them. `--stream` is a `decompile-project` flag only — `decompile-all` and
`decompile-graph` reject it as an unknown option, because each produces one document
that does not exist until it is complete. `--jobs`'s own refusals (`--assert`,
`--raw-image` with a pool) are unchanged.

**`--jobs 1` streams too.** A serial run of more than a few dozen functions prints one
line on stderr (`[kuna --stream] serial run; --jobs auto uses every core`) and then
interleaves: the
sweep is cut into sixteen steps alternating with decompile batches that grow from one
function to sixty-four, so the first `.c` block lands after the first function and the
`.asm` is complete within the first few hundred, after which the rest of the run is one
uninterrupted loop. The interleave is not what makes a serial run slow — on a 3.4 MB
PE with 3,153 functions it measured 1m50.8s streamed against 1m52.4s non-stream.

**The engine caveat `--jobs` carries applies here at every job count.** A handful of
type and string decisions are first-toucher-wins inside one process's database, so they
follow the *set* of functions that process decompiled and the order it saw them in.
`--stream` changes that order deliberately, including at `--jobs 1`, so a few bodies —
and with them their variable comments and the `dat_` tail they drive — can differ from a
non-stream export of the same binary. A non-stream `--jobs 1` run remains the definition
of the answer.

**What it buys, and what it costs.** The 147 MB stripped PIE x86-64 image the flag
was built for — 392,814 functions — at `--jobs 14`, against a non-stream run of the
same command on the same machine:

| Step | `--stream` | non-stream |
|---|---|---|
| output folder exists | 0.04 s | 1,237.6 s |
| first `.c` block readable (first `index.jsonl` line) | ~95 s | 1,237.6 s |
| `.asm` sweep complete (1.55 GB) | ~143 s | 1,237.6 s |
| export complete | 1,294.7 s | 1,238.3 s |
| parent peak RSS (with its 14 workers) | 12.8 GiB (33.8 GB) | 13.0 GiB (33.9 GB) |

Availability is what it buys and the tail is what it costs. The folder is worth
reading nineteen minutes before the non-stream one exists — everything before ~95 s
is the load, which is the same wait either way — and it finishes about 5% later
(56 s, with the streamed arm on the busier half of a shared machine), because the
static longest-first plan a non-stream `--jobs N` run uses is close to the best
makespan available and entry-point-first order is not. At this size that is under a
minute of tail for twenty minutes of head start.

### `--progress` — progress reporting over an ordinary export

```bash
kuna decompile-project ./ssh -o ssh.kuna --progress --jobs 4
```

Two things are bundled in `--stream`: progress reporting (`.streaming` and the
`index.jsonl` feed) and incremental artifacts (a `.c` readable while it fills). The
second is what costs reproducibility — an append-only `.c` can only hold functions in
the order they finish. `--progress` is the first without the second, for a caller that
only needs to know how far the export has got, such as a pipeline that stores the
folder content-addressed.

| | progress feed | artifacts written | reproducible under `--jobs N` |
|---|---|---|---|
| neither flag | no | at the end | yes |
| `--progress` | yes | at the end | yes |
| `--stream` | yes | as the run goes, decompile order | no |

`--stream` already reports progress, so with both flags the export is the streamed one.

`--progress` runs the non-stream export unchanged — the same serial or pooled
decompile, the static longest-first plan, the structure-naming replay, the positional
merge — and reports on it while it runs. When it succeeds, `<name>.c`, `<name>.h`,
`<name>.asm` and `README.md` are byte-identical to `kuna decompile-project` with the
same arguments minus `--progress`, and `index.jsonl` is the address-ordered index of
that `.c`, the same file whatever the job count. So the folder is as reproducible as
the non-stream export: under `--jobs N` it does not depend on `N` and is the `--jobs 1
--option protoorder off` answer (the `--jobs` bullets above give the exceptions, which
apply here unchanged). Measured on `/usr/bin/ssh` (1,090 functions): `--progress` runs
at `--jobs 4` and `--jobs 2` and a plain `--jobs 4` run leave identical folders apart
from `index.jsonl`, and the CPU time of the two `--jobs 4` arms is within run-to-run
noise (158–170 s user each).

**What appears when.** The load is reported as under `--stream`: `README.md` and
`.streaming` (phase `loading`) are written first and a previous export is untouched.
Once the program is loaded and the target set is non-empty, the previous export's
`<name>.c`, `<name>.h` and `<name>.asm` are removed, so a reader never takes them for this
run's, and `index.jsonl` is truncated. `.streaming` moves to `decompiling` with
`functions_total`, and from there:

- `index.jsonl` is the **feed**: a line is appended as each function's first decompile
  lands, in completion order, with `c_offset` and `c_len` `null` because there is no
  `.c` to point into yet. Under `--jobs N` lines land a pool chunk at a time
  (`--jobs-chunk K` bounds that); serially, one function at a time. The `error` field is
  that first decompile's. A structure-naming or convergence pass that decides a function
  again later is not fed.
- `.streaming` counts the feed (`functions_done`, `functions_failed`,
  `seconds_since_last_result`) on its own 500 ms clock, with `jobs` the workers the pool
  actually started. `seeds` is `0` and `c_bytes` stays `0` until the `.c` exists; `asm`
  is `pending` until the artifacts are built.
- Once every function is in, `phase` is `finalizing` while the pool finishes naming
  structures and the artifacts are built (`asm` then reads `sweeping`). The README stops
  being rewritten at that point.
- At the end the four artifacts are written, `index.jsonl` is **replaced** (one atomic
  rename) by the final index, and `.streaming` is removed.

So `index.jsonl` changes meaning once: while `.streaming` exists it is the feed; once
`.streaming` is gone it is the final index, sorted by address, `seq` its line number,
and every `c_offset`/`c_len` slicing the `.c` to exactly that function's block. A
reader tailing the feed by byte offset should stop when `phase` reads `finalizing`.
A failed append to the feed warns once on stderr and ends the feed; the run goes on
and still writes the final index, which is the artifact. Failure reporting and the
refusal to export into a folder a live run is writing are `--stream`'s. Unlike
`--stream`, `--progress` accepts `--assert`, with the non-stream export's rules.

## `kuna decompile-graph` — the whole program as one JSON graph

```bash
kuna decompile-graph ./a.out                           # to stdout
kuna decompile-graph ./a.out -o graph.json --label v3  # to a file
kuna decompile-graph ./a.out --functions main,parse    # every node, two bodies
kuna decompile-graph ./a.out --jobs 12                 # the same document, 12 processes
```

One document holding every discovered function — its recovered signature,
parameters, C body and assembly — plus the call edges between them
(`decompiler/crates/kuna-cli/src/decompile_graph.rs`). The same in-process
load-once path and the same flags as `decompile-project`
(`--functions`/`--addr`/`--max-fn-seconds`/`--max-fn-memory`/`--mode`/`--define-function`/
`--option`/`--slice`/`--target`/`--sleighpath`/`--jobs`; no `--json`, the document
always is), plus `-o/--output FILE` and `--label TEXT`, which is copied verbatim into
`binary.label` for a consumer that wants to stamp the document with its own
version. Written to stdout when `-o` is absent; with `-o` the file is the only
output.

**The document is C.** `codeC` names its language, so this surface refuses any
other — `--language rust` (or `--option setlanguage rust-language`) is an error
rather than Rust in a field called `codeC`, and the auto policy that follows a
rustc-built binary is off here for the same reason it is off for
`decompile-project`. Use `kuna decompile` or `decompile-all --json` for the other
output languages.

**`address` is the key, not `name`.** A name repeats inside one document
whenever several addresses stand for one callable: a PLT thunk and the import
slot it forwards through are both `printf`, and a Mach-O image carries the two
plus its stub. A consumer keying rows or edges by name will collide.

**Every discovered function is a node.** A decoded forwarding relation also
supplies its pointer-slot node when the loader inventory omitted it, as ELF does
for a GOT slot behind a named PLT veneer. `--functions`/`--addr` narrow which
nodes get a decompiled *body*, not which appear — so `--functions main` buys the
whole call graph plus one body, at the price of one decompile. The bodies an
unfiltered run renders are exactly the ones `decompile-all` renders (the
CODE-backed target policy above); an address outside that policy is a labelled
row with no body even when `--addr` names it explicitly, and the run says so on
stderr.

**Both ends of every edge are rows of the same document.** Edges are the
`kuna xrefs` reference edges, walked through the same call-graph model
`--reachable-from` uses, and they carry that command's `kind` vocabulary: a
reference into the middle of a body resolves to the body, and one landing in no
discovered function (a `CALL 0x0` off a nulled relocation, a branch into a gap,
a materialized address that is a string) is not a call-graph edge and is not
emitted. Two runs of one command are byte-identical.

### The JSON document

```
{schemaVersion: 5,
 binary: {name,label,sourcePath,analysisImageBase,analysisImageBaseHex,
          functionCount,edgeCount},
 functions: [{address,addressHex,name,size,kind,parameters:[{ordinal,name,type}],signature,
              assembly,codeC,error,hasIndirectCalls,forwardsTo,forwardsToHex,
              isEntryPoint}],
 edges: [{callerAddress,callerAddressHex,calleeAddress,calleeAddressHex,kind,
          calleeOrder}]}
```

| Field | Meaning |
|---|---|
| `schemaVersion` | `5`. Bumped whenever a field is added, removed or changes meaning. |
| `binary.label` | The `--label` string, `""` when not given. Never interpreted. |
| `binary.analysisImageBase` | The PE optional-header ImageBase, else the lowest non-empty loadable segment VMA — the same static VMA space as every address below. `null` for a relocatable object, which has no static base. |
| `address` / `size` | The node address and its byte extent. Loader-inventory nodes carry the same two numbers `kuna functions` reports; a forwarding pointer slot recovered only by the graph has size `0`. `address` is the document's only unique key — see above. |
| `kind` | `normal` a body of its own; `thunk` a body that only forwards (a PLT/stub-section entry, an imported name, or a lone jump); `import` a pointer slot the program calls through (a PE `.idata` entry, an ELF GOT slot recovered from its PLT veneer, or a Mach-O `__got`/stub slot); `data` any other named address that is not code (a Mach header symbol, an Objective-C class object); `external` a loader-defined undefined symbol with no bytes here at all. The last three are the rows with no body: this surface never decompiles an address that is not executable content, not even one `--addr` names. |
| `parameters` | The recovered parameters in ABI order. Empty for a row with no body. |
| `signature` | The `.h`-style prototype line, without the trailing `;`. `null` for a row with no body. |
| `assembly` | The function's instruction listing, one `<vma>  <MNEMONIC operands>` per line — the `kuna disassemble` walk, so an undecodable byte inside the body is a `.byte 0x..` row rather than the end of the listing. Present whenever a body was attempted, including when the decompile failed: the listing is what is left to look at. |
| `codeC` | The decompiled body, byte-identical to this function's `decompile-all --json` `code` — including the `--option structdefs on` type-definition preamble, which this document has nowhere else to carry (it has no header artifact). |
| `error` | Why this function has no `codeC`, when the decompile was attempted and failed. `null` with a `null` `codeC` means no body was attempted: a bodyless `kind`, or a `--functions`/`--addr` narrowing that did not select it. |
| `hasIndirectCalls` | The body contains a computed call (`CALLIND`). It files no edge when its destination is computed at run time; a `call qword ptr [slot]` through a fixed slot does file one, and sets this flag too, as does a call through a register loaded from that slot (`ldr x16,[x16,…]; blr x16`, `mov rax,[rip+slot]; call rax`). An indirect *branch* is not one — see `forwardsTo`. The call site is attributed to the row that contains it, the same rule that decides which function `kuna xrefs --from` lists an instruction under. |
| `forwardsTo` | Where a forwarding entry sends control: the destination of a direct lone jump, or the fixed pointer slot an indirect one reads. A non-null target is also a row and a `jump` edge endpoint. The slot half needs the jump to name it as a decode-time constant, which an x86 `jmp [rip+disp]` stub does (an x86-64 Mach-O `__stubs` entry forwards to its `__la_symbol_ptr` or `__got` slot) and an AArch64 `adrp`/`ldr`/`br x16` stub does not — an arm64 Mach-O `__stubs` entry is therefore `kind` `thunk` with a `null` `forwardsTo`, and the import slot it reaches is a row of its own found by name. `null` for anything that does not forward. |
| `isEntryPoint` | This row is the image's declared entry point, resolved through the inventory so an ARM `e_entry` carrying the Thumb mode bit still lands on it, and rebased so a Mach-O `LC_MAIN` — which states a `__TEXT`-relative file offset rather than a VMA — marks the row it names. A format that declares no entry point marks no row. |
| `edges[].kind` | The `kuna xrefs` kind, so the two surfaces cannot disagree: `call` a call, direct or through the fixed slot an imported API is called through; `jump` a tail call or a branch into a neighbouring entry; `data` an address handed to something else to call — the edge that gives `main` a caller, since `_start` passes it to `__libc_start_main` as a pointer rather than calling it. A caller that both calls and mentions one callee gets one edge carrying the strongest of the two. |
| `edges[].calleeOrder` | Contiguous and zero-based per caller, in first-reference order, deduplicated on the callee. |

Rows are entry-VMA ordered, and each caller's edges follow that caller's order.
A field the program cannot supply is `null`, never a placeholder; a field that
could never be supplied is not carried at all, which is why there is no
module-qualified callee — the loader retains no library-module mapping.

```json
{
  "address": 4195940,
  "addressHex": "0x400664",
  "name": "authenticate",
  "size": 137,
  "kind": "normal",
  "parameters": [
    { "ordinal": 0, "name": "param_1", "type": "char *" },
    { "ordinal": 1, "name": "param_2", "type": "char *" }
  ],
  "signature": "unsigned long authenticate(char *a0,char *a1)",
  "assembly": "00400664  PUSH RBP\n00400665  MOV RBP,RSP\n...",
  "codeC": "unsigned long authenticate(char *a0,char *a1)\n{\n...",
  "error": null,
  "hasIndirectCalls": false,
  "forwardsTo": null,
  "forwardsToHex": null,
  "isEntryPoint": false
}
```

Design notes and the reasoning behind each rule: spec §9.7.

## JVM inputs — class files, jars, directories, DEX files and APKs

```sh
kuna functions app.jar --filter 'Main\.check' --json
kuna decompile app.jar 'com.ex.Main.check(Ljava/lang/String;)Z'
kuna decompile-project app.apk -o out
```

The JVM engine recognizes class files, jars (including war, ear and zip), directories,
DEX versions 035–039 and APKs. It distinguishes class files from fat Mach-O by the
class-file version and recognizes executable jars with a launcher prefix. An archive
uses its class files if present, otherwise its root `classes*.dex` entries in order.
The first DEX definition of a class wins. Multi-release jar variants are skipped and
nested jars stay unopened. A directory must contain classes. Jmod, jimage, malformed
DEX and archives without classes or DEX produce an input error. Use `--raw-image`
to select native processing explicitly.

For Android translation limits, JDK selection, Kotlin output and engine diagnostics,
run `kuna docs jvm`. [JVM engine manual](jvm.md)

### Commands and selectors

| Command | JVM output and selection |
|---|---|
| `decompile INPUT [TARGET]` | A class's compilation unit, a nested class's declaration or one or more methods. Only a single class file may omit the target. |
| `decompile-all INPUT` | One compilation unit per root class. `--functions A,B` selects classes or methods. A method selection or triage flag prints methods with source paths and lines. An explicitly selected whole class still prints as a unit. |
| `decompile-project INPUT [-o DIR]` | Package-relative `.java` and `.kt` files under `DIR` (default `<input>.kuna/`). Nested classes share their outer class's file. Accepts `--functions A,B`. |
| `functions INPUT` | Class and method inventory read directly from the input. Includes synthetic methods even when they have no source declaration. |

Use a dotted or slashed class name, optionally ending in `.class`; a simple name
must be unique. Both `Outer$Inner` and `Outer.Inner` select nested classes.
`Class.method` and `Class#method` select all overloads in source order. Append the
JVM descriptor to select one. Use `<init>` and `<clinit>` for constructors and
static initializers. On a single class file the method name alone suffices.

Kotlin selections use class-file names from `functions`. Select a property by its
getter or setter, a companion method on `Outer$Companion`, and a top-level function
on the file class (such as `CountersKt`) or the multifile part class. Methods folded
into another declaration have no selectable Kotlin text. Methods sharing a Kotlin
declaration print together in text and have separate JSON records.

### Flags

- `--filter REGEX`, `--min-size N`, `--max-size N`, `--sort addr|size|name` and
  `--limit N` apply to `functions` and `decompile-all`. Filter on the qualified
  method name including descriptor. Size is bytecode length. Address order is
  class-file order. A limited selection skips synthetic and bridge methods.
- `--language auto|java` selects the source language. The default writes Kotlin
  for Kotlin classes and Java otherwise. `java` sets `jvm_kt_enable off` and
  conflicts with explicitly turning that option on.
- `--option NAME VALUE` uses the names and value types in `kuna catalog --engine jvm`.
  Accepted `--mode` presets all use the JVM defaults. Repeat `--lib PATH` to add
  classes, archives or directories as type context. Pin the runtime with
  `--option jvm_include_runtime /path/to/jdk` or disable it with `off`.
- `--jobs N|auto` sets the worker count. Decompilation commands accept
  `--max-fn-seconds N` per method and `--max-fn-memory MiB` for the shared process.
  The time limit defaults to 120 seconds. Zero disables it.
- Native image, address, assertion, SLEIGH and worker-tuning flags are usage
  errors. JVM inventory lacks the native `--summary` and `--reachable-from` modes.

### The JSON documents

`decompile --json` and `decompile-all --json` use the native decompilation schema
with these changes.

| Field | JVM value |
|---|---|
| `engine`, `language`, `runtime` | `"jvm"`, the units' language (`java`, `kotlin`, `mixed` or null for none), and the context JDK as `{path, version}` or null. |
| `omitted` | Always includes `variables`, `types` and `stack_objects`. Use `--omit line_mappings,classes` to omit either or both additional collections. |
| `count`, `total` | Emitted methods, and the full input's method count when a method selection or triage flag narrows the result. Folded or hidden methods have no record. |
| `functions[]` | Native method keys plus `class`, `method`, `descriptor`, `access`, `path`, `language`, `line`, `nested_errors` and `warnings`. Addresses and `object_location` are null, aliases empty and `unstructured_gotos` zero. `size` is bytecode length. Line mapping addresses are bytecode offsets within the method. `line` locates the declaration in its source file. |
| `classes[]` | One record per class selected whole, with `name`, `path`, `language`, `size`, `code`, `status`, `error`, `note` and `nested_errors`. Size counts the input class-file bytes for the unit. Status is `decompiled`, `failed` (error comment or null code), or `hidden` (null path, code and error, with the reason in `note`). A method-only selection produces an empty array. |

`functions --json` returns `binary`, `engine`, `count`, `total`, `error`,
`functions` and `classes`. Its method records contain `name`, `address`, `address_hex`,
`aliases`, `object_location`, `size`, `class`, `method`, `descriptor` and `access`.
Class records contain `name`, `outer` (null for a top-level class), `source_file`,
`size` in bytes and `access`. Inventory requires no decompilation.

### Failures and warnings

A failed method body appears as a comment in the source and sets the method record's
`error`. Each failed body printed inside it also appears in `nested_errors` as
`{body, error}`. When only nested bodies failed, the method's error is
`in <body>: <message>` for each, joined with `; `. Failures outside methods belong
to the class's `nested_errors`. Flagged writer comments such as `Could not resugar
all assert statements!` appear in `warnings` and leave a successful method's
`error` null. `decompile` reports these warnings and failed bodies on stderr.

`decompile-project` writes partial units and gives a failed class without output
a one-line stub at its expected Java path. The summary reports file counts by
language, bytes, successful and failed classes and methods, and any failed bodies
outside methods. A method counts once even if several bodies inside it failed.

| Exit | Meaning |
|---|---|
| `0` | Successful selection or inventory. Batch and project output succeeded for at least one class, possibly with failed methods. |
| `1` | Input or selection error, unsupported command, all selected methods failed, selected class failed, or no class could be decompiled in a batch. |
| `2` | Invalid flag, option, value or command syntax. |

## `kuna docs` — the manual, inside the binary

```bash
kuna docs                 # the topics, one per line, with a one-line summary
kuna docs cli             # print one of them
kuna docs --json          # [{topic, title, summary, bytes}]
kuna docs --all           # everything, concatenated, for piping into a context window
```

Every document is embedded at compile time with `include_str!`, so a release binary carries
its own manual and needs no checkout, no network and no `--sleighpath`. That is the point:
an agent handed only the binary can still discover the option catalog and the JSON schemas
it needs to drive it.

| Topic | Source | Why an agent wants it |
|---|---|---|
| `cli` | `docs/cli.md` | every subcommand, flag, exit code and JSON schema |
| `options` | `docs/options.md` | the generated option catalog with the symptom index — bad output → the flip that fixes it |
| `agents` | `docs/agents.md` | the repo rulebook and the doc map |
| `phases` | `docs/phases.md` | the P0–P9 model, for reasoning about *which* decision to flip |
| `modes` | `docs/modes.md` | the `--mode` presets and the size thresholds `auto` selects on |
| `jvm` | `docs/jvm.md` | the JVM engine: its inputs, the JDK it reads, the options worth knowing, Kotlin output, failures, its limits |
| `options-jvm` | `docs/options-jvm.md` | the generated `jvm_*` option catalog |

The `options` topic is not embedded: `kuna docs options` renders the catalog in-process
from the registry the binary was built with (the bytes of `kuna catalog --markdown`), so
it cannot be stale. `docs/options.md` holds the same bytes for reading on GitHub, and
`kuna-decomp/tests/options_md_fresh.rs` fails when a PR leaves it behind the registry.

Exit codes: `0` ok, `2` unknown topic (the message lists the valid ones).

## `kuna install-skill` — the agent skill, inside the binary

```bash
kuna install-skill                  # every agent whose config dir exists (~/.claude, ~/.codex, ~/.config/opencode)
kuna install-skill --agent opencode # just one: claude | codex | opencode | all
kuna install-skill --project        # ./.claude/skills, ./.agents/skills, ./.opencode/skills, to commit with a repo
kuna install-skill --dir DIR        # DIR/kuna-decompiler/SKILL.md, for any other agent
kuna install-skill --print          # write the skill to stdout, install nothing
```

`skills/kuna/SKILL.md` is embedded with `include_str!`, like the manual above, so the skill
always matches the binary that installs it and needs no checkout or network. It lands in
`<skills>/<name>/SKILL.md`, where `<name>` is the skill's frontmatter `name`. The user-level
roots honor `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, and `OPENCODE_CONFIG_DIR`. OpenCode scans
`$XDG_CONFIG_HOME/opencode/skills` (`~/.config/opencode/skills` when `XDG_CONFIG_HOME` is
unset or empty) and, when it is set, `$OPENCODE_CONFIG_DIR/skills` as well; the two are
additive, so installing into the override alone is enough
([skill discovery](https://opencode.ai/docs/skills/)). `--agent all` selects all three
agents. Each target is reported as `installed`,
`updated` or `current`; an existing copy that differs (another kuna version, or local edits)
is kept unless `--force` is given. A note on stderr says so when `kuna` is not on `PATH`,
since the skill invokes it by that name.

Exit codes: `0` installed or already current, `1` a write failed or a differing copy was
kept, `2` usage error or no agent config directory found.

## `kuna catalog` — option discovery (the LLM control API)

```sh
kuna catalog --engine all --search "jump table"    # find candidates across engines
kuna catalog --option jumptablemax --json         # inspect one option
kuna catalog --engine jvm --search bridge --json
```

Search matches a case-insensitive substring in the option name, aliases, summary
or symptoms. Text search prints one line per match with its name, values, default,
phase and tier. Add `--json` for the complete matching rows, or `--tier` to
restrict either output to `transform`, `analysis` or `core`.

JSON always returns an array, including for an exact `--option NAME` lookup.
Each row contains `option`, `values`, `default`, `destructive_as_default`,
`phase`, `subphase`, `strength`, `rewind`, `issue`, `summary`, `use_when`,
`example`, `source_decompiler`, `inspiration`, `change_kind`, `tier` and
`symptoms`. A search with no matches returns an empty array. An unknown exact
option is an error.

The default listing covers native options. An exact lookup also resolves a JVM
option such as `jvm_decompile_finally`. Select `--engine native|jvm|all` to
include `engine` and `aliases` fields. The combined listing puts native rows
first. The legacy engine spellings `cpp` and `rust` use the default listing.

`--markdown` renders the native manual and `--markdown --engine jvm` renders
the JVM manual. Each uses the registry compiled into the binary. Markdown
requires a single engine. `--check` verifies catalog registration and reports
drift via a nonzero exit status.

Catalog queries normally work offline without processor specs. For native text,
JSON and validation queries, `--decomp-dbg PATH` takes precedence over a nonempty
`KUNA_DECOMP_DBG` to select an external console. A missing selected executable
is an error. `--sleighpath` supplies its spec directory. Identity warnings go
to stderr.

## `kuna specs` — the SLEIGH compiler

```bash
kuna specs -a specs/             # compile every .slaspec under a dir (slacomp's -a mode)
kuna specs <file.slaspec>        # compile one
```

A thin alias for `slacomp` (same CLI as upstream's `sleigh_opt`).

## `--slice ARCH` — which arch of a universal Mach-O

A Mach-O universal ("fat") binary is several thin images in one file, and every
kuna surface works on exactly one of them. With no override the pick is
deterministic: x86-64, else arm64, else the first arch present. `--slice ARCH`
names another (`x86_64`, `arm64`, `arm64e`, `i386`, `arm`, `ppc`, `ppc64`, …); a
`--target` SLEIGH id steers it too, by its leading arch stem. A slice the file
does not carry falls back to the default rather than failing.

```
$ kuna functions ./CrackMe --json | head -3          # the default slice
$ kuna strings ./CrackMe --json --slice i386         # the other one
```

It applies to every surface that reads the image — `decompile`, `functions`,
`decompile-all`, `strings`, `xrefs`, `disassemble`, `decompile-graph`,
`decompile-project` — so an inventory, its `--summary`, and a string scan of the
same file all describe the same slice.

A JVM class file starts with the same `CA FE BA BE` magic. It is told apart by bytes
6-7, which hold its major version (45 or more) where a fat header holds the low half of
its architecture count, and goes to the JVM engine, which refuses `--slice`.

## `--image NAME` — one image of a dyld shared cache

A dyld shared cache (`dyld_shared_cache_arm64e` and the sub-caches beside it)
holds thousands of images, and every kuna surface works on the ones you name. Pass the
main cache file as the binary and name the image with `--image`: a full install
name (`/usr/lib/libobjc.A.dylib`), else a unique basename (`libobjc.A.dylib`,
`CoreFoundation`), else a unique basename without its last extension (`libobjc.A`).
Without `--image`, a cache of one image loads it, and a larger one exits `2` with
the image count; an unknown or ambiguous name exits `2` with the closest matches.
`kuna unpack <cache> --list` lists the images.

```
$ kuna decompile dyld_shared_cache_arm64e --image libobjc.A.dylib class_copyMethodList
$ kuna functions dyld_shared_cache_arm64e --image CoreFoundation --json
```

The image is rebuilt as a thin Mach-O before anything parses it, and every
segment keeps its address in the cache, so addresses match `ipsw` and crash logs.
Pointers in its data are rewritten from the cache's slide-info chains (v2, v3
with arm64e auth pointers, v5) to their targets. Its local symbols come from the
`.symbols` file, in place of the `<redacted>` placeholders in its own symbol
table. Calls into other images name their targets: a `bl` to a `__TEXT_STUBS`
stub island, or to another image's stub, renders as the callee
(`os_unfair_lock_lock_with_options(...)`), and so does a load through a `__got`
slot the cache builder coalesced. `--option dyldcrossrefs off` shows the raw
island addresses instead. `--image` is global: it applies to every subcommand
and is passed to the `decomp_dbg` subprocess through `KUNA_DYLD_IMAGE`. The
console spells it `option dyldimage NAME`, given before `load file`; it is
accepted before any image is loaded. A JVM input goes to the JVM engine, which
refuses `--image` and `--image=NAME` (exit `2`), as it refuses `--slice`.

### Several images, and `--follow-images N`

A call followed out of one image ends in another. Join image names with `+` to
load them as one program:

```
$ kuna decompile dyld_shared_cache_arm64e --image Foundation+CoreFoundation __NSLogv
$ kuna decompile dyld_shared_cache_arm64e --image Foundation+CoreFoundation 0x1870ac53c --addr
```

A `+` that is part of an image's own name does not split it: `--image
libc++.1.dylib` is one image and `--image libc++.1.dylib+libc++abi` two. The
longest run of `+`-joined pieces that names an image wins, and `libc++` alone
names no image (it is not read as `libc`).

Each image is rebuilt on its own and the results are joined into one thin
Mach-O: every segment at its cache address, one symbol table, one
indirect-symbol table, one function-starts table. `functions` lists the
functions of every image, and `kuna unpack --image A+B` writes the joined file.
The joined images may hold at most 255 sections together (a Mach-O symbol names
its section in one byte); four or five large frameworks fit.

`decompile`, `disassemble` and `xrefs` also load an image on demand. Each `0x`
address of the request that lies outside the loaded images is looked up in the
cache's image ranges, and the image that holds it is added, with a note on
stderr:

```
$ kuna decompile dyld_shared_cache_arm64e --image Foundation 0x186db0400 --addr
[kuna] 0x186db0400 is a stub for 0x1870ac53c, which lies in /System/Library/Frameworks/CoreFoundation.framework/CoreFoundation; loading that image too
void __CFLogvEx3(...)
```

A stub-island address belongs to no image, so `decompile` and `disassemble`
follow the stub to the function it jumps to and answer for that function.
`xrefs` does not: the island is the address the call sites reference.
`--follow-images N` (global, default 2) bounds how many images one request may
add; `--follow-images 0` turns the lookup off, and the request then fails with
"not mapped in this input" and a note naming the image to add. A call through
a stub island still renders as a named import of the calling image, so `xrefs
--to` the callee's own address lists the direct calls only.

## `--option kernelcache ID` — one entry of an Apple kernel collection

An iOS or macOS kernelcache is an `MH_FILESET`: the kernel and every kext, each
with its own Mach-O header, in one file (raw, or inside an IMG4 / IM4P
container). kuna loads one entry: the kernel by default, or the entry
`--option kernelcache <bundle-id>` names, by full id or a unique dotted suffix
(`--option kernelcache list` prints them all). Like `--image`, the choice
applies to the whole invocation: `functions`, `decompile`, `disassemble`,
`xrefs`, `strings`, `crypto`, `blobs`, `decompile-all`, `decompile-graph` and
`decompile-project` all read the same entry. So does `--option dyldimage NAME`,
the option spelling of `--image`. Given more than once, the last one wins. The
option overrides `KUNA_KERNELCACHE` (or `KUNA_DYLD_IMAGE`) set in the
environment, and `--option dyldimage` overrides `--image`.

```
$ kuna xrefs fileset_calls.macho --to pmgr_wait_pending --option kernelcache com.example.driver.PMGR
# 5 references to pmgr_wait_pending @ 0xfffffe0007007840
0xfffffe0007007808	call	pmgr_set_perf_state+0x8	bl 0xfffffe0007007840
...
0xfffffe0007007868	call	pmgr_idle_enter+0x8	bl 0xfffffe0007007840
```

The reference walk decodes only the loaded entry. An address another entry
holds is not decoded, and `xrefs` says which entry it is in. For `--to`, the
rows are the loaded entry's own references to it. `coverage.notes` carries the
explanation, also printed as a `note:` line:

```
note: 0xfffffe0007007000 is in the MH_FILESET entry com.apple.kernel, not in com.example.driver.PMGR, the entry loaded: only references made from com.example.driver.PMGR are listed; `--option kernelcache com.apple.kernel` loads that entry
```

### `--option kernelcache-boot PATH` — the collections a System or Auxiliary collection links

A macOS `AuxiliaryKernelExtensions.kc` (third-party kexts) or
`SystemKernelExtensions.kc` points into the boot collection with fixups that
are offsets from the boot collection's base, so it cannot be resolved from its
own bytes. kuna looks in the directory of the input for the collection whose
UUID the input's `__PRELINK_INFO` names (`_BootKCID`, and `_PageableKCID` for
the System collection), rebases those pointers against it and names the kernel
functions they reach:

```
$ ls
AuxiliaryKernelExtensions.kc  BootKernelExtensions.kc
$ kuna decompile AuxiliaryKernelExtensions.kc gadget_start
[kuna] MH_FILESET: loaded com.example.driver.Gadget (entry 1 of 1, 1 chained-fixup pointers rebased, 2 pointers into the boot collection rebased from BootKernelExtensions.kc (2 functions named)); ...
void gadget_start(unsigned long a0)
{
  kernel_add(a0,7);
}
```

On a Mac the two files are `/Library/KernelCollections/AuxiliaryKernelExtensions.kc`
and `/System/Library/KernelCollections/BootKernelExtensions.kc`.

Only an input with pointers into another collection reads any other file.
`auto` then opens the regular files of the input's directory (at most 4096
entries) for their first 16 bytes, and reads whole only the `MH_FILESET` ones
(at most 16, never the input itself) until the UUID matches; the load note
names the file it used. `--option kernelcache-boot PATH` names the file (raw,
or an IMG4 / IM4P container) or a directory to search instead; `off` reads no
other file. A file with a different UUID is not used. When no file matches,
the pointers stay unresolved and the note says how many and which UUID is
missing. Like
`kernelcache`, the option applies to the whole invocation and overrides
`KUNA_KERNELCACHE_BOOT`.

## `--member NAME` — one member of an `ar` archive

A static library (`libfoo.a`) is an `ar` archive of relocatable objects, and
every kuna surface works on one of them. Pass the archive as the binary and name
the member with `--member NAME`, or spell both as one path, `libfoo.a:NAME`.
`--member` with no name after it (last, or before another flag) lists the
members with their sizes; with `--json` the listing is
`{archive, members: [{name, size, object}]}`, where `object` says whether the
member is an object file kuna can load. A name the archive stores more than
once (common in static libraries built from several directories) is listed and
selected as `NAME#K`, its K-th occurrence: `--member cpu.o#2`. An argument
that is an existing file is never split at a `:`.

```
$ kuna functions libm2.a --member
a1.o	1064
a2.o	1064
$ kuna decompile libm2.a --member a2.o cube
$ kuna decompile libm2.a:a2.o cube
```

Without a member, an archive of one object loads it. Otherwise the member is
the one that defines a symbol the arguments spell, and a `note:` line on stderr
names it:

```
$ kuna decompile libm2.a cube
note: libm2.a: using member a2.o
int cube(int a0)
{
  return a0 * a0 * a0;
}
```

When no member, or more than one, defines such a symbol, the run exits `2` and
lists the object members to choose from. An unknown member name, and `--member`
on an input that is not an archive, also exit `2`.

`kuna functions <lib.a>` with no member lists every object member, each name
prefixed with its member (also when the archive holds only one):

```
$ kuna functions libm2.a
0x400000	a1.o:sq
0x400000	a2.o:cube
```

With `--json` that is `{archive, members: [{member, functions}]}`, where
`functions` is the member's own `kuna functions --json` document. A member
that does not load is skipped with a `note:` line. `--summary` describes one
image, so it needs a member.

The selected member is loaded exactly as the same `.o` file is: its relocations
are applied, and a call into another member stays an external reference,
because members are not linked against each other. The member is written to a
temporary file for the run (`<tmp>/kuna_ar_*/<archive>/<member>`), removed on
exit, and a `binary` field in JSON output names that file. A thin archive
stores only member paths, so its members load from their own files: each path
is resolved against the archive's directory as `ar` does, only a regular file
is read, and a member whose path leaves that directory is named in a `note:`
line when it loads. `--raw-image` reads the file as bytes and skips all of
this. `--member`
applies to `decompile`, `decompile-all`, `decompile-project`,
`decompile-graph`, `functions`, `disassemble`, `raw-pcode`, `read`, `xrefs`,
`strings`, `crypto` and `blobs`; `kuna fid build` reads a whole archive itself.

## `kuna bsim` — function similarity across a corpus

FID asks whether a function matches a known library fingerprint. BSim uses
weighted features from the decompiler's IR to find functions with similar shape.
From a Kuna checkout, try this with the bundled fixture:

```bash
bin=tests/fixtures/fid/callees/prog
kuna bsim build "$bin" -o app.kbsm
kuna bsim query "$bin" --corpus app.kbsm --address 0x401000 --json
kuna bsim info app.kbsm --json
```

`build` signs discovered function bodies and stores the signatures in a corpus
with one weights profile. A new corpus defaults to the profile for the input
language. Use `--profile nosize` when creating a corpus for mixed native
architectures or address sizes. Appends and queries inherit the stored profile
and reject incompatible inputs. Rebuild version-1 `.kbsm` files.

Ingest deduplicates by the MD5 of the source bytes used to load the executable
(the extracted Mach-O for a dyld shared cache). `build` does not accept Mach-O
fileset collections: their entries can share a language and source digest.
Supply a standalone image instead. `--max-functions N` caps the
total signatures for that executable, including any already stored. Rerun a
capped or incomplete ingest with a higher cap or no cap to fill missing entries
without duplicating rows. `info` reports whether the ingest is complete. An
executable with no signatures is not stored. To add a different build with the
same filename, pass `--name`.

`query` signs the function at `--address` or `--name` and reports the best matches
first, with **similarity** (0 to 1) and **significance**. It applies
`--min-similarity` (default 0.7) before the positive `--max-matches` limit
(default 10). An empty result includes the floor and the number of functions
considered. **A match measures shape, not identity.** Unrelated functions that
compile alike can score highly, and structurally identical PLT stubs can score 1.0.

Kuna bundles the default weights for each local profile. To override them,
use `--weights <dir>`, set `KUNA_BSIM_WEIGHTS`, or put the selected profile's
`lshweights_*.xml` beside the corpus, in that order. The weight table's signature
settings must match the corpus. No Ghidra installation is needed.

### Compare two local function bodies

`compare` decompiles both entries and emits a unified C diff. No corpus is
required; the reference binary and address are explicit.

```bash
kuna bsim compare "$bin" --address 0x401000 \
    --reference "$bin" --reference-address 0x401020 --json
```

JSON includes both C bodies and a `diff`. If either entry has no local body or
its decompilation fails or is truncated at 1,000 lines, `diff` is null. Textual
agreement does not establish semantic equivalence. Direct local comparison
does not verify reference identity.

## `kuna fid` — function identification by fingerprint

The Visual C++ runtime a Windows program links statically needs no database:
kuna names those functions from a built-in table, and its string and memory
routines also by what they do (`docs/options.md`, option `crtnames`, on by
default). For any other library:

`kuna fid build <lib.a|*.o ...> -o <out.fid> --lang <id> --cspec <id>` writes a kuna
`.fid` database of FID fingerprints; `--option listing on --option fid on` with the
`kuna_fid_db` environment variable naming it renames matching stripped functions
(see `docs/options.md`, option `fid`). Use `--option fid strict` to require
the same record to match the specific hash and code-unit count as well. Strict
mode can reject correct matches, and both modes leave multi-name buckets
unresolved. The specific hash includes operand values that change between
links, so strict suits a database built from the same link as the target;
against a `libc.a` database it keeps only a few percent of the correct names.
A name strict declines still counts against a different FLIRT name at that
address.

For Ghidra `.fidbf` and `.fidb` databases, Kuna honors mandatory record
restrictions before proposing a name. A record that requires call relationships
is not used for naming when that evidence is unavailable, and a record that
requires the specific hash is not used when Kuna's specific hash differs. Such
a record still makes a different name in the same bucket ambiguous, except that
a specific-hash miss drops the record when Kuna's specific hash matches another
record in the bucket. A naming
record also needs Ghidra's minimum match score of 14.6. The score counts the
record's code units (instructions other than calls), adds 0.67 for each
constant when the specific hash matches, and is at least 24 for an
`AUTO_PASS` record, so an `AUTO_PASS` record always reaches it. Kuna does not add
Ghidra's caller and callee scores, so a short function that Ghidra names only
through its callers or callees keeps its placeholder.

### Which database applies, and what a run says about it

A `.fid` header records the language (`--lang`) and compiler spec (`--cspec`)
it was built for. A database applies to an image only when its header language
has the image language's processor, address size and instruction byte order as
the `.ldefs` define them, which is Ghidra FID's rule. The variant and the compiler
spec do not take part: an `x86:LE:64:compat32` or `--cspec windows` database
applies to an `x86:LE:64:default` gcc image, while an `AARCH64:LE:64:v8A` or
`x86:LE:32:default` one does not, and a header language no loaded `.ldefs`
defines applies to nothing. The `.ldefs` facts are not always the id's fields:
`MIPS:BE:64:64-32addr` has a 32-bit address size, and `ARM:LEBE:32:v8LEInstruction`
and `AARCH64:BE:64:v8A` have little-endian instructions.
Kuna applies this rule to each Ghidra library separately. It reads Ghidra
databases without a Ghidra installation. A packed `.fidb` declaring more than
128 MiB of uncompressed data is rejected before decompression.

`kuna fid build` refuses an object whose own language, the one kuna decodes it
with, `--lang` does not apply to: it exits 1 without writing the database, and an
archive member is skipped with the same reason. An archive whose object members
`--lang` describes none of is refused the same way, rather than written as an
empty database. `kuna fid query` exits 1 on a database that does not apply to its
binary.

When `kuna_fid_db` names a database and the FID pass runs, the run says what
became of it:

| `status` | Meaning |
|---|---|
| `loaded` | Read, applies to the image, matched against. |
| `missing` | No file at that path. |
| `unreadable` | The path exists but cannot be read (a directory, no permission). |
| `invalid` | Unrecognized, incompatible format version, or malformed database. |
| `incompatible` | A valid database whose language does not apply to the image. |

Every status but `loaded` is printed once on stderr (by the text `decompile` too,
whose console session prints it at `read symbols`), and the run still exits 0:
the database only adds names, every function is still listed and decompiled under
its placeholder, and one database set for a batch of mixed-architecture images is
expected to be incompatible with some of them.

```
$ kuna_fid_db=$PWD/aarch64.fid kuna functions stripped --json > out.json
warning: FID database /work/aarch64.fid: database language AARCH64:LE:64:v8A (AARCH64 64-bit, little-endian instructions) does not apply to image language x86:LE:64:default (x86 64-bit, little-endian instructions): the processor differs; no function was matched against it
```

The `--json` documents of `functions`, `functions --summary`, `decompile` and
`decompile-all` carry a top-level `fid_databases` array with one
`{path, status, records, language, compiler_spec, reason}` per configured
database. `records` is the number of indexed records; `language` and
`compiler_spec` describe the Kuna header or a representative Ghidra library.
These fields are `null` when the database could not be read; `reason` is `null`
for `loaded`. The `--summary`
document also lists the stderr sentence in `warnings`, and its text form prints
`fid database\t<status>\t<records>\t<path>`. The key is absent when no database
is configured or FID did not run, so those documents are unchanged. FID runs when
it is on (`--option fid on`, or the `aggressive` mode `auto` picks below 500 KiB)
and the Listing is built (`--option listing on`, also set by `aggressive` and by
`decompile` and `decompile-all`). A `sub_` name beside a `loaded` database means
its fingerprint had no unique match; beside any other status, nothing was looked up.

### Build a FID database

Build and lookup walk reachable instructions, bounded by the next function
entry. They include direct branches and proven switch cases, and decline to
fingerprint functions with unresolved indirect jumps. ARM32 Thumb symbols
decode in Thumb mode at their even address. Rebuild version 1 and 2 Kuna `.fid`
databases from the original inputs; their fingerprints are incompatible.

### `kuna fid query` — candidates for an address, without renaming

`kuna fid query <binary> --db <database> --addr <address|@FILE> [--addr <address|@FILE> ...] --json`
reports full-hash candidates without renaming. Addresses are hex, `0x` optional.
`--addr @FILE` reads them one per line, in the format `decompile-all --addr @FILE` reads.
Kuna accepts `.fid`, `.fidbf`, and `.fidb` databases. Only compatible libraries
from a Ghidra database contribute candidates.

For a raw image, supply the SLEIGH target and the address of file offset zero.
The `--addr` values seed discovery. Raw ARM32 also requires `--isa arm|thumb`;
an odd Thumb pointer selects its underlying even address.

```bash
kuna fid query ./rom.bin --db ./library.fidb --addr 0x329 --raw-image \
  --target ARM:LE:32:v7 --base 0 --isa thumb --json
```

For automatic naming, give `kuna functions` the same raw mapping, an explicit
`--entry`, `--option listing on --option fid on`, and the database in `kuna_fid_db`.

For one address, the JSON root contains `binary`, `database`, `requested_address`,
`address`, `entry_source`, `instruction_boundary`, `identity_verified`, `status`
and `candidates`. `requested_address` is the input; for an ARM32 Thumb pointer
`address` has its low bit cleared. `entry_source` is `discovered` when the initial
Listing already has a function there, or `user_supplied` when the query adds it.
Raw query addresses are always `user_supplied` seeds.
`instruction_boundary` is `instruction_start`, `inside_instruction`, `undecoded`,
or `non_executable`, according to the initial Listing. These are analysis facts,
not proof that the address is a function entry.

Status `single_candidate` means the full-hash bucket has one distinct name;
`ambiguous` means multiple names and `no_match` an empty bucket. These three also
carry `database_format` (`kuna_fid` or `ghidra_fid`), `language`, `match_basis` (`full_hash`) and
the function's own `full_hash`, `specific_hash` and `code_unit_size`; each candidate
is `{name, specific_hash, specific_hash_matches, code_unit_size, code_unit_size_matches}`, sorted by name.
Ghidra candidates also carry `ghidra_flags`; the query lists candidates before
applying the automatic naming policy.
`identity_verified` is always false: even a single candidate can be wrong, and
functions whose masked bodies are identical share a bucket, so one name can be
reported at several addresses. Specific hashes are reported for comparison and do
not decide the match. The result summarizes their agreement as
`specific_hash_evidence`: `matching_candidate`, `no_candidate_matches`, or
`no_candidates`. `unavailable` includes a `reason`, such as `too_short` (fewer
code units than FID hashes), `mask_failed` (an instruction did not decode),
`decode_context_mismatch` (ARM32 context no longer reproduced the decode), or
`unresolved_computed_jump` (switch targets could not be proven). Malformed or
incompatible input is an error.

For multiple addresses the root is `{binary, database, queries}`; `queries`
contains results in input order, including duplicate addresses. An address that
cannot be queried has `status: "error"` and a `reason`; a database or binary
error fails the command. One address retains the single-result JSON shape. Raw
addresses share one partition seeded by the whole batch; an invalid raw seed
fails the load. On object images, discovered functions share the initial
Listing. Each added entry needs a separate walk and scoped decode context. The
initial Listing is seeded from the container alone, so `kuna functions` can name
entries the query reports as `user_supplied`. Relocatable query targets are
unsupported.

Exit codes: `0` the document was written; inspect each result's `status`.
`1` the binary or database could not be loaded, a raw seed is out of range, or a
single linked-image address is not a decodable entry. `2` malformed command line.

## `kuna flirt make` — write FLIRT `.pat` and `.sig` files

`kuna flirt make <lib.a|*.o ...> -o <out.pat> [--sig <out.sig>] [--libname NAME]`
writes FLIRT signatures for the functions of object files or static libraries, so
a library you have (a vendored `libz.a`, one build of a libc) can name its
functions in a stripped binary:

```
$ kuna flirt make libthree.a -o three.pat --sig three.sig
kuna flirt make: libthree.a: 8 pattern(s)
kuna flirt make: wrote three.pat (8 pattern(s))
kuna flirt make: collision: twin_one, twin_two are not told apart; left out of three.sig
kuna flirt make: wrote three.sig (6 module(s), 1 unresolved collision(s))
$ KUNA_FLIRT_SIGS=$PWD/three.sig kuna functions prog --option flirt on
0x401060	sum_bytes	(sub_401060)
0x4010d0	wrap_mix	(sub_4010d0)
```

`-o` is the `.pat` text, one line per function that has a global name:

```
4883EC08BE0B000000E8........4883C40883C001C3.................... 00 0000 0016 :0000 wrap_mix ^000A mix_fold
```

The fields are the first 32 bytes (`..` is a byte a relocation rewrites, or
padding past the end of a shorter function), the length and value of the CRC-16
over the fixed bytes after them, the function length, each public name as
`:0000 name`, each referenced global name as `^offset name`, and the remaining
bytes. Functions with only a local symbol, compiler-generated names and functions
with fewer than four fixed bytes in their first 32 are left out; the last are
counted on stderr.

`--sig` also writes the binary signature file (format version 10, uncompressed)
that `--option flirt on` reads through `KUNA_FLIRT_SIGS`. `--libname` sets the
library name in its header; the default is the first input's file stem. All
inputs must be objects of one architecture, format and byte order, and the header
admits the executable format they link into (ELF objects make a signature for ELF
binaries).

Functions with the same leading 32 bytes and the same CRC collide. `flirt make`
tells them apart by a tail byte (an offset after the CRC region where they all
have a fixed byte and differ), then by a referenced name (`wrap_mix` and
`wrap_sum` above are the same bytes around a call to a different function, and
the matcher accepts each only where the call goes to that name). Functions that
nothing tells apart are reported as a `collision:` line and left out of the
`.sig`; they stay in the `.pat`. Functions with the same bytes and the same name
are written once. The exit status is 0 when the files were written, 1 when an
input cannot be read or no function is left to write, and 2 on a usage error.

## Everything else

`kuna modes` (list the option presets) also exists, plus minor flags not covered
here (`--no-vars`, `--raw`, `--regions`, `--timeout`, …) — ask the command itself
with `kuna <subcommand> --help`.
