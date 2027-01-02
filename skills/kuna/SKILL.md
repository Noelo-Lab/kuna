---
name: kuna-decompiler
description: Use the Kuna CLI to recover searchable C and assembly, trace program logic, compare functions with BSim, and identify library code with FunctionID. Covers using Kuna, not developing the decompiler.
---

# Kuna for reversing binaries

Kuna decompiles locally through a CLI on PATH, not an MCP server. Decompilation
does not require a network connection or save analysis state between invocations.
In a checkout, the built CLI is `decompiler/target/release/kuna`.

Decompile once for the chosen scope, then reuse the output with `rg`, file reads, and
byte offsets. These examples focus on CTF reversing.

## Choose the scope, then decompile

Default to exporting the entire binary to disk:

```bash
kuna decompile-project ./challenge --stream --jobs auto -o ./challenge.kuna
```

After initial loading, `--stream` makes completed functions readable while the export
continues. Start reading then; the scheduler prioritizes the entry point, `main`, and
their callees when discovered, but parallel completion can interleave other functions.

`--jobs auto` sizes parallel processing using CPU and memory availability. Use an
explicit count when resources are known, or `--jobs 1` for small workloads where
worker startup outweighs the benefit. A sub-1 MB file is only a rough size guide.

When scale is unknown, `kuna functions ./challenge --summary --json` reports counts,
entry point, reachability, and code bytes. It still loads and analyzes the image, so
skip this extra call if scope is clear. Its `summary.runtime` array names a PyInstaller
or Nuitka bundle, a .NET assembly, a UPX stub, AutoIt, VB6 or twinBASIC with the tool to
use instead; other subcommands print the same hint as a `note:` line on stderr.

For a few dozen short functions, `kuna decompile-all ./challenge` is manageable to
read directly; use a project when assembly or repeated navigation is needed.

Select known targets before decompiling: project export accepts `--functions name1,name2`
or repeatable `--addr 0x401000`, and either takes `@FILE` (one entry per line, `#` comments)
for a long list. `--filter REGEX` and `--reachable-from main` are only
for `functions` and `decompile-all`. Static reachability can miss runtime dispatch.

Use `decompile` for a function needed immediately, a failed function, or an option comparison:

```bash
kuna decompile ./challenge main
kuna decompile ./challenge 0x401230 --addr --json
```

Batch multiple functions instead of looping over `decompile`. Use `decompile-all --json`
for structured batch output; project export does not accept `--json`. When only the code
is needed, `--omit aliases,ranges,line_mappings,variables,types` on either `--json` drops those
collections (named in the document's `omitted`), keeping it near the size of the C.

## Java and Kotlin: class files, jars and directories

Kuna decompiles JVM bytecode with a separate engine (it began as a port of Vineflower
and its plugins): to Java, and a class compiled from Kotlin to Kotlin. Pass a `.class`, a jar
(also war, ear, zip) or a directory wherever a binary goes:

```bash
kuna functions app.jar --json                    # classes and methods; nothing is decompiled
kuna decompile app.jar com.ex.Main               # one class, as its whole .java (or .kt) file
kuna decompile app.jar com.ex.Main.check         # one method (all overloads, or add a descriptor)
kuna decompile-project app.jar -o ./app.kuna     # DIR/com/ex/Main.java, DIR/com/ex/UtilKt.kt, ...
kuna decompile-all app.jar --json --filter '^com\.ex\.'
kuna decompile app.jar com.ex.UtilKt --language java   # a Kotlin class as Java
```

Name classes as `com.ex.Main`, `com/ex/Main`, `com.ex.Main$Inner` or `Main.Inner`, and
methods as `Class.method` or `Class#method`, optionally with a JVM descriptor such as
`check(Ljava/lang/String;)Z`. Names are always the class file's, also for Kotlin: a
property is selected by its accessor (`getName`, `setName`; both print the property), a
companion member is in `Outer$Companion`, a top-level function in the `FileKt` class.
JSON records carry `language` (`java` or `kotlin`) and the unit `path` (`.kt` for
Kotlin). The Kotlin view hides compiler-generated methods (`$default` stubs, lambda
bodies, constructors generated for default arguments); `--language java` shows every
JVM method as Java. `strings`, `xrefs`, `disassemble`, `read`, `crypto` and
`decompile-graph` do not take JVM inputs yet; search the exported source files instead.
A method kuna cannot decompile is written as `// $VF: Couldn't be decompiled` followed by
its bytecode, so read that listing rather than retrying.

Kuna reads the JDK's classes as context (`JAVA_HOME`, else `java` on `PATH`, else the usual
install directories such as `/usr/lib/jvm`); without one it notes that on stderr and may omit `@Override` and some generic arguments. Extra
dependency jars go in with `--lib other.jar`. Engine options are `jvm_*`: list them with
`kuna catalog --engine jvm --json` and set them with `--option jvm_NAME VALUE`
(Vineflower's own option names also work, e.g. `--option rsy off` to show synthetic
members). Native options are refused on JVM inputs, and `--mode` presets do not change
Java or Kotlin output.

## Navigate the export

| Artifact | How to use it |
|---|---|
| `index.jsonl` | Search this streaming index first: `name`, `addr`, `size`, `error`, and the C block's byte span, `c_offset`/`c_len`. |
| `<name>.c` | Function bodies under `// Function: <name> @ <addr>` headers. |
| `<name>.h` | Prototypes and recompile prelude; recovered type definitions arrive at finalization. |
| `<name>.asm` | Disassembly and data bytes; often much larger than the C, unless `--functions`/`--addr` narrowed it to the selected code. Search by symbol or address. |
| `README.md` | Image details, progress, and success/failure counts. |
| `.streaming` | Live status and operational failures while exporting. |

Read only newline-terminated index records: each announces a complete C block. Defer
an unfinished last record until the next read. Streamed C follows completion order,
so locate functions by the index rather than position.

Check per-function errors even after a successful exit or removal of `.streaming`.
Retry relevant failures individually; adjust `--max-fn-seconds` for budget overruns.

Keep notes, solver scripts, symbols, addresses, and useful settings outside generated
artifacts, which another export can replace. Summarize findings instead of pasting
large C or assembly regions.

## Use the embedded documentation

`kuna docs` lists topics and sizes. Read or search only the relevant topic: `cli` for
syntax, supported combinations, exit codes, and JSON schemas; `modes` for presets and
size thresholds; `options` when tuning as below. Use `kuna --help` or
`kuna <subcommand> --help` for quick syntax checks. Avoid loading `kuna docs --all`
or the full option catalog into context for routine analysis.

## Find similar functions with BSim

Use BSim to find candidate matches across builds. Similarity measures shape,
not identity. Read both similarity and significance, and compare code or
instructions before accepting a name. A truncated result is not exhaustive.

```sh
kuna bsim build ./known-build -o ./known.kbsm
kuna bsim info ./known.kbsm --json
kuna bsim query ./target --corpus ./known.kbsm --address 0x401230 --json
kuna bsim compare ./target --address 0x401230 \
  --reference ./known-build --reference-address 0x401000 --json
```

The default CLI works offline. A CLI built with `bsim-network` can query a
Kuna BSim server (`--server "$BSIM_URL"`) or existing PostgreSQL BSim
(`--postgres`), and compare a returned `--match-id`. Native server comparison
fetches and verifies the original binary; PostgreSQL comparison needs a local
`--reference`. If `diff` is null, read both `code` results before drawing
conclusions.

Use `kuna-bsim-server import` for original binaries and
`kuna-bsim-server import-ghidra` for saved Ghidra 12.1.2 projects or `.gzf`
archives. Neither requires a running Ghidra installation. With `bsim-network`,
`kuna bsim push` uploads the whole executable with a reviewed name. Publish
only with permission and a separate write token. See `kuna docs cli` for
build, authentication, and TLS instructions.

## Identify library functions with FunctionID

Use FunctionID for library fingerprints, not similarity ranking. Query exact
loaded addresses without renaming; repeat `--addr` or use `--addr @FILE` for
a batch. Query accepts Kuna `.fid` v2 and Ghidra `.fidb` or `.fidbf`.

```sh
kuna fid build ./lib.o -o ./lib.fid --lang x86:LE:64:default --cspec gcc
kuna fid query ./target --db ./lib.fid --addr 0x401230 --json
kuna_fid_db="$PWD/lib.fid" kuna functions ./target --option listing on --option fid on --json
```

For a raw image, add `--raw-image --target ... --base ...` and, for ARM32,
the verified `--isa arm|thumb`. The query's `--addr` seeds discovery. For
automatic naming with `functions`, supply a verified numeric `--entry`.
Choose the library's actual language and compiler spec when building.
`single_candidate` is not a verified identity;
check instructions and reference provenance before renaming. A lookup error
is not a no-match. For automatic naming, check `fid_databases[].status` before
assuming the database was usable.

## Explore options only when the task warrants it

Explore `--option NAME VALUE` only when an error blocks progress or changes the
solution, or the requested operating mode calls for exploration. Skip cosmetic
issues; even a small error matters if it changes the checker's comparison.

1. Identify the concrete discrepancy using assembly, bytes, or observed execution.
2. Search `kuna docs options` by symptom, or `kuna catalog --json` for structured
   discovery. Read `kuna docs phases` only if phase context is needed.
3. Change one relevant option for the affected function, keeping other settings fixed.
   Compare against the original result and evidence; stop once the uncertainty is resolved.

For a custom processor with fixed instruction slots, keep the executable section
headers when comparing function inventories. AIF counts slots from each section
start when the processor spec declares `kuna.aif.sectionInstructionStride`.
A segment-only ELF or raw mapping uses the ordinary cursor for the selected mode.

Supply known prototypes and types with `--assert` and function entries with
`--define-function`. If assembly or execution establishes every taken destination
of a computed jump, pass `--assert 'jumptable SITE TARGET [TARGET ...]'` using
hexadecimal code addresses. Keep the guard's fall-through out of the list.
Destinations must stay in the jumping function; state one tail-call target
with `callee`. A symbol without a size, such as a PE export, holds no jump,
so declare the function's extent with `--define-function START-END=NAME` when
a destination is its entry or another symbol inside it. Kuna rejects the set where case labels would be false, such as a PIE, shared
object or relocatable PE, TE or MZ image, a segmented jump, or a destination
wider than the jump's value, and the function then decompiles as without it. Use `--assert-strict` to catch rejected facts. Save reusable directives one per
line and pass `--assert @FILE`. For `decompile-all --jobs N` with multiple
workers, every directive must be a `jumptable`. Use `--jobs 1` for a mixed
file. For project exports with assertions, use serial, non-streaming mode.
See `kuna docs cli` for a runnable example and address conventions.

## Read VM-protected functions

Kuna devirtualizes by default: a function protected by a VM-based obfuscator (VMProtect,
Themida, Tigress Virtualize) prints as the program the VM runs, not as its interpreter.
Find these by their header, `// warn: devirtualize: VM-protected function recovered (...)`,
or in `--json` by a warning whose `kind` is `devirtualize`. The header also states what
the recovery assumed, such as bytecode in writable memory being what the file holds.

- `devirtualize: incomplete: ...` in the header means the recovery was cut short or still
  holds protector state. Treat that body as a lead, not as the program.
- A recovered body is not the function's instructions: `kuna disassemble` shows the stub
  or interpreter and cannot confirm it. A body can also be wrong with no warning, so
  confirm answer-critical logic by execution.
- `--deobfuscate off` prints the protected code as it is, for studying the VM itself.
- A recovery can take minutes and several GiB for one function, and `--max-fn-seconds`
  does not count it (`--max-fn-memory` stops it). In a `--jobs` run a slow one can end as
  a stalled-worker `error`: decompile that function alone with `kuna decompile`. For a
  quick first export of a protected binary pass `--deobfuscate off`.
- `--deobfuscate devirtualize` runs the technique on the requested function without
  waiting for its detection. Try it with `kuna decompile` on a function that still prints
  as a stub or dispatch loop.
- `--assert 'import SLOT NAME'` names a call through an import slot whose name the
  protector stripped.

`--deobfuscate LIST` takes `auto` (the default), `off`, or technique names separated by
commas, wherever `--option` is accepted. The techniques are `devirtualize` and `mba`.

`mba` prints mixed boolean-arithmetic, such as `(x ^ y) + (x & y) * 2`, as the plain
operation it is proven equal to (`x + y`). It never runs by default. When the output holds
such sums, add `--mba`. `--deobfuscate devirtualize` turns it on as well; add
`--option mba off` to see a recovered body's arithmetic as it was respelled.

## Follow challenge clues and verify critical operations

Search the export for input handling, prompts, and success/failure paths. If needed,
query string owners and references:

```bash
kuna strings ./challenge --filter '(?i)password|flag|correct|wrong' --json
kuna crypto ./challenge --json          # AES/SHA/MD5/CRC/TEA/Base64 constants + the functions using them
kuna blobs ./challenge --json           # embedded PNG/JPEG/GIF/BMP/ICO/zip/gzip/xz/zstd files, exact lengths (--extract DIR)
kuna xrefs ./challenge --from main --json
```

Treat generated C as an estimate. Verify answer-critical branches, widths, signedness,
and indirect calls against assembly or observed execution. Use `kuna disassemble` for
targeted instructions and `kuna read` for encoded data and lookup-table bytes.

## Recover from command failures

Read the actual error and apply a relevant suggested correction before retrying.

| Error or input | Next step |
|---|---|
| Packed image (UPX or NEOLite) | Run `kuna unpack ./challenge -o ./challenge.unpacked`, then analyze the output. |
| Entry section not flagged executable | If the bytes are code, retry with `--define-function 0xADDR` using the reported address. Unpack packed images first. |
| Unmapped address copied from `--json` | Pass the `address_hex` string: numbers in JSON are decimal, and address arguments are read as hexadecimal. |
| Known headerless image | Use `--raw-image` with the correct target, base, and entry, as below. Do not infer these from a damaged header alone. |
| Archive (`.tgz`, `.zip`) | Extract it and analyze the executable inside. |

For a DOS `.COM` loaded at offset `0x100`:

```bash
kuna decompile-all ./challenge.com --raw-image \
  --target 'x86:LE:16:Real Mode' --base 0x100 --entry 0x100 --jobs 1
```

Adjust target/base/entry to the image; a bare-metal firmware image usually keeps its
entry in its first word, so `entry = *(uint32_t *)&file[0]` and the base is that value
rounded down to the region start. `--entry` only seeds the load: discovery sweeps the
executable bytes for call targets from there, so an unfiltered `decompile-all` emits
what the image calls, not just the seed (`--addr`
to narrow). Raw-image decompilation requires explicit entries and serial execution;
`--summary`, `--reachable-from`, `strings`, `xrefs`, `disassemble`, and `read` require
object metadata.

If corrections fail, record the command and error, then use another decompiler or
dynamic analysis when available. Suggest an issue report after the original task;
if fixing Kuna is in scope, consult the [repository](https://github.com/Noelo-Lab/kuna).

## Share files when delegating

When delegating, give each analyst the binary path, shared project directory, one
bounded question, and relevant symbols or addresses. Request concise findings with
exact symbols, addresses, and evidence; share the running export rather than duplicating it.
