# 00 — Overview & machinery

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/substrate
  - decompiler/crates/kuna-decomp/src/p0_knowledge
  - decompiler/crates/kuna-decomp/src/infra
  - decompiler/crates/kuna-cli/src
  - decompiler/crates/kuna-console/src
  - decompiler/crates/kuna-ghidra/src
```

This chapter is the machinery every other chapter assumes: the two tiers and their
hand-off, the front-ends, the IR containers, the knowledge plane, the two
`Architecture` types, the pass scheduler, and the feedback edges that make the
pipeline non-linear. The algorithms themselves live in chapters 01–09; this is how
they are hosted, ordered, configured, and restarted.

Overlapping DWARF stack locals are views of shared bytes. Before seeding local
symbols, `kuna_dwarfstack` groups connected overlapping intervals into one union
with an exact byte extent. Locals of one type at one offset (a compiler reusing
a frame slot for identically typed variables) are a single view, so such a group
stays one ordinary local under the first debug name. Each remaining view is a
union member named after its debug local, with a numeric suffix when names
repeat or collide with the raw `storage_bytes` member. Interior views use padded
structures at the recorded offsets; generated layout attributes preserve
nonnatural alignment. Adjacent objects remain separate. Synthetic types are reused only when their complete
layouts match, and explicit console mappings take precedence over intersecting
debug recommendations. Debug locals have no lifetime ranges here, so overlapping
names never justify independent C objects. If a conflicting extent cannot be
represented, its optional locks are omitted while the original debug facts remain
available and ordinary machine storage recovery proceeds. Use `stackviews on`
when overlapping views escape through calls so frame stores and subsequent reads
retain their shared storage identity.

C declarations supplied through the console or strict CLI assertions retain a
`volatile` qualifier on the type layer where it was written. `const` and
`restrict` are accepted and dropped, so they leave emitted C unchanged; the type
layer can carry them, but no declaration attaches them. Specifier qualifiers attach to the base before declarator
modifiers are applied; qualifiers following `*` attach to that pointer, including
in parameters and return types. A qualified type retains its underlying shape
for existing type consumers and an interned link to its unqualified type for
identity and spelling. Typedefs retain their own names and inherit the underlying
qualification. Kuna's type encoder preserves anonymous qualified layers in a
`qualified` element with a qualifier bit mask and an underlying type reference;
unqualified types keep their existing encoding.

The object-file bootstrap records an explicit ARM/Thumb input selection in
`Architecture::input_arm_isa_override`. This is an input fact, separate from
analysis options: metadata painters preserve it when discovery or graph/xref
commands revisit the code. Context precedence and decoder selection are
described in chapter 01, §1.3.

## 0.1 The two tiers

kuna is two engines with one boundary. The **program-preparation tier**
(`kuna-analysis`, chapter 01) looks at the whole binary once — loader parse, symbol
and relocation markup, strings, DWARF, entry discovery, the Listing, the no-return
family — and produces *facts*. The **decompiler tier** (`kuna-decomp`, chapters
02–09) analyzes one function at a time and never scans the program; everything it
knows about the outside world it reads from the knowledge plane (§0.4) that the
first tier populated. The analysis tier, symmetrically, never touches the
per-function IR.

The Listing keeps instruction records in bounded 1,024-row chunks and groups
their private address-index rows into 4 KiB pages. Exact lookups binary-search
within a page; range queries visit only intersecting pages and trim their boundary
rows. The index key remains independent of mutable instruction addresses, and
cloned Listings retain independent records.

(kuna) The hand-off is a three-step *stash → flags → gated commit* protocol, and
the order is load-bearing:

1. **Stash at load.** `decompiler/crates/kuna-console/src/engine.rs
   (bootstrap_from_object)` opens the object, builds the engine, then runs every
   analysis pass read-only over the parsed image
   (`decompiler/crates/kuna-analysis/src/passes.rs (run_default_analyses_per_pass)`).
   Nothing is committed: the per-pass facts — function/data symbols, discovered
   entries, no-return marks, no-fall-through call sites
   (`decompiler/crates/kuna-analysis/src/pass.rs (AnalysisOutput)`) — are parked on
   the program keyed by pass id (`decompiler/crates/kuna-console/src/engine.rs
   (ConsoleProgram::pending_analysis)`).
2. **Flags.** The caller applies its `option` lines. Each analysis pass has an
   enable flag on the engine `Architecture` (`decompiler/crates/kuna-decomp/src/infra/architecture.rs
   (reset_defaults_internal)`, the `analysis_*` block), flippable per run.
3. **Gated commit at the read-symbols boundary.**
   `decompiler/crates/kuna-console/src/ifacedecomp.rs (IfcReadSymbols)` calls
   `decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::commit_pending_analysis)`,
   which drains the stash, drops the facts of any disabled pass
   (`decompiler/crates/kuna-console/src/engine.rs (analysis_pass_enabled)` — an
   unregistered id fails *open*, so a new pass runs by default unless it is
   output-changing and registers a default-off gate), merges the survivors in pass
   order, and installs them through
   `decompiler/crates/kuna-console/src/engine.rs (commit_analysis_output)`. Every
   commit arm is additive and idempotent against the loader symbols already
   installed *in the symbol table*: the discovered-entry arm's overlap check
   resolves **across scopes**
   (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
   (Database::find_function_across_scopes)`, the port of C++ `Scope::queryFunction`,
   which spans the scope tree; it visits only the scopes that mapped a function at
   the address, since a demangled C++ image has a scope per class), so a function already known under a *namespaced*
   name is recognized as present and no placeholder is installed over it. Scoping
   that check to the global scope alone was the DIV-59 defect: a demangled C++
   funcsym lives in its namespace scope (`std::terminate` is base `terminate` in
   scope `std`), the synthetic `sub_<addr>` the arm would name a rediscovered entry
   carries no `::` and therefore resolves to GLOBAL, so the probe missed the real
   symbol and installed a duplicate beside it — and since the cross-scope resolver
   searches global first, that duplicate then shadowed the real name for
   `FlowInfo::queryCall`, rendering `sub_<addr>` at every C++ call site on any
   surface that enables a discovery pass. Idempotence does **not** extend to the
   flat name→address stream
   `decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::register_symbol)`
   maintains: that retains by NAME, so an entry the loader already named
   accumulates a second record whenever a pass supplies a different name for it —
   a debug-info name (DWARF/PDB/pclntab/objc), a FID rename, or the generated
   `sub_<addr>` placeholder for a rediscovered entry. Several names for one entry
   is therefore the normal state, and §0.2 defines how the whole-binary surfaces
   collapse it.

   That stream (`decompiler/crates/kuna-console/src/engine.rs (SymbolStream)`) is
   an insertion-ordered record list plus a name index, not a bare vector.
   Retaining by name as a rescan costs a full pass with a string compare per live
   record on every registration, and the analysis tier registers one symbol per
   discovered function, so the load is quadratic in the number of functions — and
   the generated `sub_<hex>` names all share a length and a prefix, so the length
   pre-filter never fires and a real byte compare runs at every visit. Registering
   a name instead tombstones that name's indexed records and appends the new one;
   iteration skips the tombstones and reports exactly the sequence a
   retain-and-append would, so the indexing is invisible to every consumer above.

   Each record also keeps where its name came from
   (`decompiler/crates/kuna-analysis/src/kuna_namesource.rs (NameOrigin)`): the
   source that states it (the symbol table, an ordinal table, debug information,
   runtime metadata, a signature match, a known body, a name the analysis composes,
   the Mach-O `LC_MAIN` convention, a placeholder, or a caller's declaration) and
   that source's own spelling where
   the registered name is not it (demangled, sanitized, a Mach-O name without its
   `_`). Registration takes it as an argument; a name enters the stream without one
   only where the engine cannot state it: a name `declare_function` or
   `ensure_function_symbol` keeps that no record sources, or an inventory entry
   `seed_function_inventory` is given none for. The spelling alone proves nothing,
   since a binary may carry a symbol named
   `sub_<addr>`. Registering a name again at the same address keeps the record's
   origin and binding. `ConsoleProgram::function_symbol_records`,
   `data_symbol_records` and `import_slot_records` list the records with the
   loader's own (each data symbol's spelling, stated size and binding; each import
   slot's import and the binding of the undefined symbol it imports), and
   `FunctionEntry::import` names the import a loader-bound stub forwards to. An
   ELF symbol's binding is its `st_info`'s: `STB_LOCAL`, `STB_GLOBAL` and
   `STB_WEAK` read as those, and any other (`STB_GNU_UNIQUE`) as `unknown`
   (`decompiler/crates/kuna-analysis/src/kuna_namesource.rs (symbol_binding)`).
   A PE's named data export that no data symbol spells has a data record with
   no size and no binding, which the export table states neither of, and nothing
   installs it
   (`decompiler/crates/kuna-analysis/src/loadimage_object.rs (pe_data_exports)`).
   An ELF image's data markers have data records too, and nothing installs or
   looks up any of them
   (`decompiler/crates/kuna-analysis/src/loadimage_object.rs (data_markers)`): each
   symbol its tables define in an allocated section that holds no code and is
   not thread-local, at an address a load segment maps, that has no type (`STT_NOTYPE`: `_DYNAMIC`,
   `_edata`, `data_start`) or is a data object of no size (`STT_OBJECT` with
   `st_size` 0: `__dso_handle`, `_GLOBAL_OFFSET_TABLE_`), each with the size its
   table states (none for `st_size` 0) and its binding, in table order, once per
   spelling at an address. A mapping symbol of 32-bit ARM or AArch64 (`$d`, `$x`)
   is none, nor is a thread-local, section, file or common symbol. An absolute
   symbol states a number, which may be a constant that only equals an address
   (`__foo_size`), so one is a marker only where the file states the place its
   name stands for: `_DYNAMIC` at a `PT_DYNAMIC` segment's or an `SHT_DYNAMIC`
   section's address, and `_GLOBAL_OFFSET_TABLE_` inside a section named `.got`
   or `.got.plt`, or at the dynamic table's `DT_PLTGOT`, as GNU ld writes both
   absolute on AArch64 where an x86-64 build defines them in sections; and
   `__bss_start` at the address of an allocated `SHT_NOBITS` section that is not
   thread-local, and `_edata` where a writable load segment's file bytes end, as
   an older GNU ld writes both absolute (`fauxware`). The dynamic table is the
   first a `PT_DYNAMIC`, or else an `SHT_DYNAMIC`, header names. The
   loader installs no data symbol of no size, since a marker such as `_end` may
   sit on the first byte of an unrelated object, and `loader_alias` marks a marker
   where a data symbol, a debug-information global or an earlier marker names its
   address. A Mach-O image has none: an `nlist` states neither a type nor a size,
   and the loader reads each of its data symbols already, with no size
   (`decompiler/crates/kuna-analysis/src/loader/macho_stubs.rs (data_symbols)`).
   Nor does a COFF or PE image: a COFF symbol states no size, so the loader reads
   no data symbol from one, and a PE image's export table names its data. Nor
   does an ELF relocatable object, whose sections the loader places itself.
   A Mach-O symbol pointer whose import is a data object is no stub and no
   function entry, but its slot record names the import; and a stripped Mach-O
   stub whose indirect-symbol entry `strip` overwrote states the import its
   slot's chained bind names, as that slot's record does
   (`decompiler/crates/kuna-analysis/src/loader/kuna_stubbinds.rs (stub_binds)`). The
   function and data records hold one record per spelling at an address, where
   the stream and the installed globals hold at most one name: identical-code folding
   puts one generic function's instances at one entry under spellings the loader
   names alike (Rust's `RawVec<T,A>::grow_one` instances differ only in their
   hash), and a symbol table can give one data object several names (glibc's
   `environ`, `__environ` and `_environ`). The loader keeps each further
   spelling in a list only the records read
   (`decompiler/crates/kuna-analysis/src/loadimage_object.rs (distinct_alias_spellings)`),
   where `loader_alias` marks it. `loader_alias` states where the name stands in
   the table, not what uses it: a function lookup reads one alias per name, and a
   data lookup still resolves a later name another source gives the address too,
   such as each data name a Mach-O or PE image exports. A
   stub's import and its slot record's import name are the same string, the name
   kuna installs (`printf` for a Mach-O `_printf`, an ELF name without its
   `@VERSION`), so a stub joins its slot by it; the slot record's `NameOrigin`
   keeps the import table's own spelling (`_printf`), which `raw_name` gives.
   `ConsoleProgram::segment_records` lists the loader's segments with the read,
   write and execute their format states (§1.2 of `01-program-prep.md`).

Two pass families cannot run at load at all and are deferred *into* the commit:
the Listing walk and its consumers (the call-graph no-return fixpoint, §1.6–§1.7;
`decompiler/crates/kuna-analysis/src/passes.rs (run_listing_consumers)`) and the
scalar-operand markup (`decompiler/crates/kuna-analysis/src/passes.rs
(run_operand_refs)`). Both decode through the engine's SLEIGH translator, whose
program load-image is only attached after the load-time pass list runs — so
`commit_pending_analysis` re-parses the stashed image bytes and runs them at the
boundary, when their gates are finally known.

The failure mode of this protocol is silent: an analysis option applied *after*
the read-symbols boundary is a no-op — the facts were already committed or
dropped, and the drained stash means a second `read symbols` re-commits nothing.
Every driver therefore emits option lines strictly between `load file` and
`read symbols` (`decompiler/crates/kuna-cli/src/decompile_all.rs (load_program)`,
`decompiler/crates/kuna-cli/src/decompile/script.rs (build_script_for_input)`).

Ghidra supplies an already loaded program. Its aggressive preset omits
`macho-arm64e` (language selection) and `ppc32picimports abi` (file import
discovery) at registration and on `setOptions`. In a file console session,
an explicit `mode aggressive` still configures both for the next load.

The commit is also not transactional. Its arms mutate the architecture in place
and in order, so an arm that fails leaves the earlier ones applied and abandons
every later one — library and DWARF prototypes, processor-context paints,
tracked register values, call-fixups, stack locals, source-line comments — and
the drained stash makes it unretryable. A partial commit is therefore a *failed*
load, not a degraded one, and every surface says so and stops: the in-process
drivers propagate the error as `read symbols (analysis commit) failed: <reason>`,
and the subprocess driver recovers the same reason from the console transcript
and reports it identically (§0.2). Nothing about a partially-committed program is
visible in the C it would render, which is what makes reporting it — rather than
printing that C — the contract.

**Parity isolation.** The XML `<binaryimage>` bootstrap the datatests use
(`decompiler/crates/kuna-console/src/engine.rs (bootstrap_program)`) never runs
the analysis tier: nothing is stashed, so the gated commit is structurally a
no-op and the datatest parity oracle (`docs/baseline.json`) cannot be perturbed
by any analysis change. Only the real-object path pays for — or benefits from —
tier one.

## 0.2 Front-ends and the decompile-all walk

The public command names and handlers have one ordered table in
`decompiler/crates/kuna-cli/src/main.rs`. Dispatch and the top-level help's
command list use that same table. Help integration tests discover the names
from the real CLI, reject empty or repeated entries, and exercise both help
spellings for every advertised command. Version/help aliases remain separate;
missing or unknown commands retain exit status 2 and diagnostics on stderr.

Catalog search selects options by a case-insensitive substring of their name, aliases,
summary or symptoms. Text output gives one line per match. JSON returns the same
full rows as an unfiltered catalog query.

The CLI shares flag-value and option-pair consumption in
`decompiler/crates/kuna-cli/src/args.rs`. Command-specific parsers retain their
flag sets and diagnostics; option names are validated before loading, and pairs
remain in argv order when forwarded from `decompile --json` to `decompile-all`.
Missing flag values make the parsers return a usage error (exit status 2)
immediately, without invoking the command engine.

String filtering is separate from inventory and reference attribution. The
private `decompiler/crates/kuna-cli/src/strings/filter.rs (Regex)` module owns
the existing pattern grammar, case folding and bounded matching. A repetition
carries its node, limits and greedy/lazy policy together; ordinary and counted
quantifiers share suffix handling. Count parsing scans all ASCII digits before
checking the value, so overflow retains the same cursor and literal-brace
fallback behavior. Match-budget accounting and warnings remain unchanged.

The private `decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs`
owns callee-first execution for whole-binary and project-export commands.
It applies the call-graph plan, runs caller-vote rounds and structure convergence,
parks eligible callbacks, then converges element globals. Results retain target
order. Each planned decompile copies the driver's output options and changes
only prototype parking; ledger resets, budgets and failed-redo handling remain
part of the same execution path. Loading and target selection stay in the parent
command module, while call-graph planning stays in `callgraph.rs`.

A whole `--raw-image` run takes the same order. It has no object file for the
call graph to parse. Instead, `decompiler/crates/kuna-cli/src/callgraph.rs (CallGraph::load)` walks
the bytes the program loaded at `--base`
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::headerless_image)`), which are
the same addresses the inventory uses. Before, a raw image decompiled in address
order, and none of the rounds that settle what a callee returns ever ran. A
forwarding wrapper whose result its callers read was then declared `void` in the
`decompile-project` header, next to callers assigning that result, and the
project did not compile. This happened 180 times on a 712 KB AArch64 bootloader
image. Over nine raw images (that bootloader, six Cortex-M firmware images and
two x86-64 programs flattened from their ELF files), header-versus-call
mismatches in `gcc -fsyntax-only` change as follows:

- `void value not ignored`: 402 to 34.
- argument-type warnings: 4,532 to 2,181.
- too many arguments: 564 to 465.
- too few arguments: 2,675 to 2,640.

Arity disagreements largely remain. Each one comes from two independent
recoveries, the callee's own and the caller's, because `protoorder` states
types and not arity. On the bootloader, most of them are calls to a variadic
`printf` whose AArch64 register-save prologue `varargsave` does not fold.
Object files are unaffected.

FID library ingestion deduplicates across inputs in
`decompiler/crates/kuna-cli/src/fid.rs (dedup_records)`. Membership is keyed by
full hash, specific hash and borrowed name; a retain mask preserves input order
and the first record's metadata without cloning names. Different names or
specific hashes remain separate records. Database serialization and command
diagnostics are unchanged.

The database serializer visits full-hash buckets in ascending hash order and
retains insertion order within each bucket. Names are interned on first
encounter through one entry lookup, and repeated names reuse the same byte
offset. Both hash maps are private lookup indices; the serialization traversal
sets record and string-blob order explicitly. The flat format, version and
reader behavior are unchanged.

Archive-member loading is owned by
`decompiler/crates/kuna-cli/src/fid/archive.rs`. Each object member is written to
a privately created temporary file whose guard removes it after loading or on
unwind. The writing handle is closed before the path-based loader opens it;
simultaneous ingests have independent member files. Non-object members are
still skipped, bootstrap failures retain the archive/member warning, and
record order and cross-input deduplication remain unchanged.

Archive inputs to the image commands are settled before dispatch by
`decompiler/crates/kuna-cli/src/armember.rs (resolve)`. An argument that names
an `ar` archive, alone or as `lib.a:NAME`, is replaced by the path of one
member: the one `--member NAME` or the `:NAME` suffix names, else the only
object member, else the only object member defining a symbol that another
argument spells (a Mach-O name also matches without its leading underscore).
Any other case is a usage error listing the object members. A name stored
more than once is selected as `NAME#K`, its K-th occurrence, and an argument
that is an existing file is never split at a `:`. The member is written under
an owned temporary directory that is removed when the command returns; a thin
archive's member is named in place, resolved against the archive's directory,
and must be a regular file (read on demand, one at a time), with a `note:`
when its path leaves that directory. `--member` with no name prints the member
list, and `functions` with no member re-runs itself once per object member
(`--member=NAME`) and joins the listings with a `member:` prefix on each name.
Commands never see the archive, so a member loads exactly as its `.o` does.

Text decompilation owns its C and optional region-output files for the entire
console run, including a discovery retry. Each file is privately created and
its initial writing handle is closed before launching the console. Scope exit
removes both files on success, error or unwind; file-creation failures return
a driver error before spawning the console. Script ordering, empty-output
handling and recovered pipeline diagnostics remain unchanged.

Inventory queries share function attribution and address records through
`decompiler/crates/kuna-cli/src/function_info.rs`. Attribution prefers the
reference walk, then the engine's inventory. String and constant rows prefer
their canonical inventory names before entry, symbol and generated-name
fallbacks. Cross-reference queries retain their separate target/global-name
precedence but share the generated-name fallback and ordered function JSON
record. No query command depends on another command's implementation.

Browser smoke tests use `integrations/web/test/cdp-client.mjs` as a checked
process boundary: spawn, exit and port-deadline failures retain bounded stderr
diagnostics and clean up the owned profile. Availability skips remain the
caller's decision; a failed launch is not converted into a skip.

(kuna) **Engine dispatch.** `kuna` decompiles two kinds of input with two engines that
share nothing below the CLI. Before a subcommand reads its input,
`decompiler/crates/kuna-cli/src/main.rs` hands the command line to the CLI's non-native
dispatch, which takes the input operand (the first argument that is neither a flag nor
a flag's value) and asks `decompiler/managed/kuna-jvm/src/p0_knowledge/kuna_input.rs
(sniff)` whether it is JVM input: a directory, a class file (`CA FE BA BE` and a
class-file major version at bytes 6-7, which a fat Mach-O with the same magic does not
have), a zip archive, a `.jmod`, a jimage or a DEX file, or a `.jar`/`.war`/`.ear`/`.zip`
whose zip end record follows a launcher stub. A native binary pays one `stat` and one
eight-byte read for the check, and `--raw-image` and the internal worker flags skip it.
A JVM input never reaches the native loader, the `kuna-decomp` option tables or
`decomp_dbg`: the CLI's own JVM argument parsers take it, refuse native-only flags, and
run the JVM engine (chapter 11). Subcommands that take no input (`test`, `catalog`,
`docs`, `modes`, `specs`, `install-skill`) are never routed. Everything else in this
section is the native path.

Four front-ends drive one engine assembly:

- **The console** — `decomp_dbg`
  (`decompiler/crates/kuna-console/src/bin/decomp_dbg.rs`), the interactive
  command interpreter (`load file` / `read symbols` / `decompile` / `print C`),
  and the datatest harness `decomp_test_dbg`
  (`decompiler/crates/kuna-harness/src/bin/decomp_test_dbg.rs`), which drives the
  same bootstrap over the XML corpus. This is the parity surface: it never arms
  the watchdog and (on the XML path) never runs tier one.
- (kuna) **`kuna decompile`** (`decompiler/crates/kuna-cli/src/decompile/script.rs
  (build_script_for_input)`) — subprocess-per-function: it scripts a fresh `decomp_dbg` for
  each request, so every invocation re-parses the SLEIGH spec and re-runs the
  whole-binary analysis. It injects `option listing on` by default (unless the
  caller names `listing`), so the no-return analyses fire even on the
  single-function path. Its two selection forms resolve the printed function name
  the same way: `load function <name>` carries the requested name through, and
  `--addr <vma>` (`decompiler/crates/kuna-console/src/ifacedecomp.rs
  (IfcAddrrangeLoad)`) first asks the symbol table what is installed at that
  address — across scopes, so a demangled C++ entry reports its qualified
  `Class::method` form — and only falls back to the generic
  `Architecture::name_function` (`sub_<addr>`) for a genuinely unknown address. An
  explicit `load addr <vma> <name>` still wins over both. Before DIV-59 the address
  form skipped the lookup entirely, so an addressed function on an **unstripped**
  binary printed a `sub_<addr>` header that the by-name form printed correctly.
  Because the engine runs in another process, this surface holds no error object:
  it recovers what failed from the transcript
  (`decompiler/crates/kuna-cli/src/decompile.rs (check_errors)`), and does so to
  the same wording the in-process surfaces produce, so one failure reads the same
  from all four commands (DIV-90). A failed `load file` prints the escaped error
  and then `Could not create architecture`, so the reason is the line before the
  trigger; the generic `(unsupported/!recognized binary)` wording is only the
  fallback for a transcript that carried no reason at all. A failed analysis
  commit is an `Execution error:` the console prints while **keeping the session
  alive**, so `print C` still renders C and the command's exit code is the only
  thing left to distinguish a program whose debug facts were dropped from a
  binary that never had any: each console diagnostic is attributed to the command
  echo above it, and one belonging to `read symbols` is reported with the
  in-process surfaces' message and exit code rather than the C. A refused
  `option` line is read the same way and reported ahead of it (`option_failure`,
  below).
- (kuna) **`kuna decompile-all` / `kuna functions`**
  (`decompiler/crates/kuna-cli/src/decompile_all.rs (run, decompile_all)`) — the
  whole-binary, machine-readable surface: load and analyze **once** in-process
  (`bootstrap_from_object` → options → `commit_pending_analysis`, i.e. the
  `load file` + `read symbols` seam inlined,
  `decompiler/crates/kuna-cli/src/decompile_all.rs (load_program)`), then loop
  `decompile_func_full_with_override_dyn` + `print_c` over every selected
  function. A failed function degrades to a per-function `error` record — the
  pipeline drive catches un-ported-seam panics, and the render/variable
  extraction is wrapped in its own `catch_unwind` so a printer invariant cannot
  discard the functions already decompiled. `kuna functions` is enumeration
  only, but it enumerates what `decompile-all` would decompile: both surfaces
  take the same driver discovery defaults, so on a stripped non-x86-64 binary
  the inventory is built with `funcstart_patterns`, `aif`, and the Listing that
  gates them, exactly as a whole-binary run is (DIV-68). What the inventory
  surface does not take is the Listing on an architecture where the Listing
  discovers nothing: on x86-64 it is the decompiling surfaces' default alone,
  because there it changes no-return facts and therefore emitted C, never the
  entry set. An explicit `--option`, and any preset that names one of these
  options, still wins on either surface.

  The `--json` record is one shape for `decompile-all` and `kuna decompile`,
  which renders its one function through the same serializer
  (`decompiler/crates/kuna-cli/src/decompile_all.rs (result_json)`). A caller can
  narrow it with `--omit` (`decompiler/crates/kuna-cli/src/decompile_all/omit.rs`):
  each named collection (`aliases`, `line_mappings`, `variables` with
  `stack_objects`, `types`) is absent from every record and listed in a
  top-level `omitted`, so absence is never read as an examined empty
  collection; a document that omits
  nothing carries no `omitted` key and is byte-identical to one rendered without
  the flag. The omission reaches the decompile loop, not just the serializer:
  `--omit variables` skips the variable and stack-object extraction exactly as
  `--no-vars` does, and the markup render behind the line mappings and the
  variables' line evidence (`print_c_with_provenance`) runs only when one of the
  two is still wanted (`decompile_all.rs (Args::wants_provenance)`). `code` is
  the plain render in every case, so it does not change. `aliases` names no
  decompile work: the list is an inventory fact gathered at load time, so
  omitting it only shrinks the record of an entry exporting hundreds of names,
  which keeps its primary `name` and address.

  The full callable-symbol inventory these surfaces share is
  `decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::function_entries_canonical)`,
  which yields **exactly one record per function entry address**, address-ordered.
  It exists because the raw symbol stream
  (`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::function_entries)`)
  holds one record per NAME (§0.1), so without it a whole-binary run reports — and
  decompiles — the same function once per name it carries. Each record keeps the
  most informative name and carries the rest as aliases. A caller's declaration
  comes first. After it, any name but a generated placeholder comes before one. A
  placeholder is known by its recorded source, or by its spelling (`sub_`, `func_`,
  `FUN_`, `LAB_`) only where no record sources the name, so a binary's own
  `sub_total` is a stated name
  (`decompiler/crates/kuna-console/src/engine.rs (sort_entry_names)`). Then a name
  some source states (a symbol, an export, debug information such as Go's
  `pclntab`, runtime metadata, a signature or a known body), or one whose source is
  not recorded, comes before one the analysis makes up (composed, or the Mach-O
  `LC_MAIN` convention), whatever the two are spelled
  (`decompiler/crates/kuna-console/src/engine.rs (made_up_name)`). Names of equal
  standing are ranked by
  `decompiler/crates/kuna-console/src/engine.rs (entry_name_rank)`: a real symbol
  outranks a synthesized dynamic-table name (`_INIT_<i>` / `_FINI_<i>` /
  `_DT_INIT` / `_DT_FINI`,
  `decompiler/crates/kuna-console/src/engine.rs (is_structural_entry_name)`), which
  outranks a generated placeholder
  (`decompiler/crates/kuna-console/src/engine.rs (is_generic_placeholder_name)`);
  ties prefer the unprefixed spelling over the underscore-prefixed one, then the
  shorter name, then lexicographic order, so the choice is total and independent of
  symbol-stream order. Name-keyed selection resolves aliases too
  (`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::find_entry_by_name)`),
  so collapsing the records never makes a name stop selecting its function.

  A name-keyed selection that matches nothing is then retried as the ADDRESS it
  spells, when — and only when — it is a name this build would MINT there
  (`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::placeholder_name_address)`).
  The decision is made by minting rather than by parsing: the candidate offset is
  rendered in EVERY naming style — `sub_<addr>` (the default), `func_<addr>`
  (upstream) and `FUN_<addr>` (ghidra mode), the three arms of
  `Architecture::name_function` gathered by
  `decompiler/crates/kuna-console/src/engine.rs (minted_function_names)` — and
  accepted only if one of them comes back as the requested name, so a
  word-addressed space's scaling of the printed offset follows without parsing
  it. All three rather than only the ACTIVE one because `option namestyle`
  decides how a placeholder is PRINTED and a placeholder holds nothing but the
  address whichever vocabulary spelled it; matching one style made the styles
  disjoint name spaces, so a name taken from `kuna functions` — which reports the
  default style and takes no naming option — stopped selecting its function the
  moment a run asked for the other style, and the same binary answered
  `no function matches "sub_15dc"` while decompiling `func_0x000015dc` in full.
  The retry is additionally gated on the address holding
  mapped bytes — the numeric selector's own test — so a name resolved this way
  reaches exactly the function `--addr` on the same address reaches, and every
  other miss keeps its by-name `NotFound`. A binary that really does carry a
  symbol spelled like a placeholder is unaffected: the fallback runs only after
  the name match found nothing. This exists because a placeholder carries no
  information beyond the address while kuna prints them for entries the canonical
  inventory does not hold — a recovered tail call renders `sub_1170(a0)` at a
  call target that discovery folded into the enclosing function, and `kuna
  strings` names a literal's owner from the reference walk's own flow attribution
  (`decompiler/crates/kuna-cli/src/strings.rs (owning_function)`), which reaches
  starts the inventory never recorded — so the name kuna printed was one the
  by-name selector then refused.

  (kuna, issue #666) A second miss retry covers the ABI decoration the container
  applies to a C identifier. Mach-O stores `int main(void)` as `_main`, so the
  spelling a caller reads in the source is not a name the image carries at all,
  and `kuna decompile <macho> main` missed on an image whose symbol table held
  every name it needed. The decoration is a one-bit property of the container,
  read off its magic at bootstrap
  (`decompiler/crates/kuna-console/src/engine.rs (bootstrap_from_object_with_isa)`
  → `ConsoleProgram::symbol_underscore_prefix`) rather than guessed from the
  names, so ELF, PE and COFF are untouched: an ELF that carries `_start` and not
  `start` still answers `start` as a miss. The name as GIVEN is tried first and
  the decorated spelling only after it found nothing, so an image carrying both
  `main` and `_main` resolves `main` to `main`. The retry is one-directional:
  a caller who types the decorated spelling has typed a name the image carries,
  and reading `_main` as `main` would invent a decoration rather than strip one.

  (kuna, issue #666) A miss that remains a miss reports what the image DOES
  carry, because the front-end cannot know. `EntryLookupError::NotFound`
  (`decompiler/crates/kuna-console/src/entry_selector.rs`) carries two facts the
  selector model is the only thing in a position to state: the nearest spelling
  the image holds — the same identifier under a different leading-underscore
  decoration, never a merely similar name
  (`decompiler/crates/kuna-console/src/engine.rs (nearest_spelling)`) — and how
  many entries carry a name the image supplied rather than one the engine minted
  (`decompiler/crates/kuna-console/src/engine.rs (named_entry_count)`). Zero of
  the latter is the stripped image, where no name can select and only an address
  can; that, and only that, is what the CLI's "for a stripped binary pass an
  address with `--addr`" is the answer to
  (`decompiler/crates/kuna-cli/src/decompile.rs (name_miss_hint)`). Before this,
  every by-name miss carried that sentence, so an unstripped Mach-O with all its
  symbols present was reported as stripped. On an
  ARM-family spec the grouping key folds away the Thumb mode bit (`vma & !1`, the
  same normalization
  `decompiler/crates/kuna-console/src/project.rs (build_asm)` applies to its
  labels), so an `entry` and its `entry|1` twin are one entry; address-keyed
  selection folds it too
  (`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::find_entry_at)`),
  so `--addr` on an odd ARM address reaches the function rather than decoding
  mid-instruction. Both folds are gated to ARM, where an odd symbol address is
  never an instruction boundary; elsewhere an odd address is genuine and is left
  alone. `kuna functions` and wasm `list` report this complete canonical
  inventory, including callable import pointer slots. Unfiltered
  `decompile-all`, `decompile-project`, and wasm whole-binary runs derive their
  default target set through
  `decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::function_entries_executable)`:
  only entries inside a loader section carrying `CODE` are treated as function
  bodies. Import slots remain installed for call naming, prototypes, and generic
  symbol/address lookup. A decompiling selection adds a body check: a known IAT
  slot is refused instead of lifting its pointer bytes, even when its section is
  executable. A caller declaration overrides that classification when the image
  metadata is wrong. A
  loader that publishes no section metadata retains the complete canonical set.

  When a stub and its slot share a name, that same executability test settles the
  SELECTION rather than pruning the inventory
  (`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::lone_executable_candidate)`,
  reached from both name lookups). A dynamically linked image spells an import's
  name on both the forwarding veneer a direct call targets and the IAT/GOT slot
  that veneer reads, so the name matches two entries and every by-name surface
  refused it: `kuna decompile <macho> strcmp` answered `selector "strcmp" is
  ambiguous` for all nine imports of a 26-entry inventory, while `disassemble`
  and `read`, which fall through to the raw symbol table when
  `find_entry_by_name` declines, answered at the pointer word instead — 78 names
  across the vendored PE fixtures listed the slot's bytes rather than the thunk's
  `jmp [slot]`. Exactly one candidate is executable, and it is the only one that
  can have a body, so that one is the answer. Pruning the data row would settle
  the ambiguity too and is wrong: a slot with no veneer — a `__DATA,__got` or
  `__DATA,__nl_symbol_ptr` word, an IAT entry a `call [slot]` reaches directly —
  is the only place its name appears at all, and on one measured Mach-O two of
  nine non-executable rows were lone. The narrowing therefore fires only where a
  veneer exists, and it requires EXACTLY one executable candidate: two
  same-named definitions in different code sections of a relocatable object are
  both executable and keep the ambiguity error, as does every candidate set on a
  sectionless image, where the test reads every address as executable.

  (kuna, issue #667) An ambiguity that survives that narrowing has to offer a
  selector the INPUT has. `.section+0xOFFSET` and `SECTION_INDEX:0xOFFSET`
  resolve against `object_sections`, which a relocatable load fills and a linked
  one leaves empty, so the unconditional "use a section-qualified selector" hint
  sent a caller to a form that could only answer `no function matches` there.
  `EntryLookupError::Ambiguous` therefore carries the same `relocatable` bit
  `Unmapped` already does: the section-qualified hint is for a relocatable
  input, and a linked image is given the address form, spelled out once per
  candidate so the answer is pasteable rather than a grammar to apply. The
  per-candidate line follows the same fact. A relocatable object's definitions
  and an undefined external really do sit at addresses kuna minted, and stay
  labelled `synthetic`; a candidate a linked image maps itself does not, and is
  reported at the address the program runs at. This is
  what makes Mach-O behave the way ELF already did by naming only the PLT stub.
  A **caller-declared** entry (the declared-extent plane below) is kept whatever the section flags say
  (`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::is_declared_entry)`).
  The `CODE` test is a guess about where code lives, and a packer defeats it for
  free by not setting the bit: a NEOLite-packed PE flags all six of its sections
  `INITIALIZED_DATA|READ|WRITE`, `.text` included, so `--define-function
  0x4f7001-0x4f700c=entry` enumerated an 11-byte function that `kuna decompile`
  emitted a body for and that unfiltered `decompile-all` then dropped, answering
  `count: 0` with a null error. A declaration is an assertion rather than a
  candidate, so it outranks the filter; nothing undeclared is lifted with it, and
  the filter is unchanged for every image whose flags mean what they say.

  (kuna) **The run-level discovery verdict is read off that same executable set,
  never off the canonical inventory.** An unfiltered run that found no function
  is reported as the failure it is — non-zero exit, the reason on stderr and in
  the document's `error` field — and the question "found no function" has to mean
  *no body*, because the canonical inventory retains import pointer slots for
  call naming and an image can consist of nothing else. The reported NEOLite PE
  enumerates six imported Win32 names at its Import Address Table and no body at
  all, so `decompile-all` named the cause while `kuna functions` and `kuna
  functions --summary` answered `count: 6` with a null error and exit 0 — the
  packed-image diagnosis the caller can act on, withheld from the two surfaces an
  agent orients with first. All three now ask
  `decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::any_executable_entry)`,
  which is `function_entries_executable` decided over an inventory already in
  hand: one section-table walk, no second enumeration. The six names stay in the
  listing beside the error, because a name the packed stub is going to call is
  the answer for that file. A declaration is still what clears the verdict: one
  declared body makes the run a run.

  (kuna) **The native decompile verdict is also read after the selected functions
  run.** Selection succeeded and individual failures were isolated, but a non-empty
  result set with no `FuncResult::code` body is not a usable decompilation. The shared
  `decompiler/crates/kuna-console/src/project.rs (BatchOutcome)` classifier makes
  `decompile-all` and both `decompile-project` writers report that state as a
  run-level error. This is an aggregate verdict, not fail-fast: all text/JSON records
  and all project artifacts are finished first; one body keeps a mixed batch at exit
  zero and every failed function remains its own error record. A streamed all-failed
  export is complete rather than interrupted, so it finalizes the README and
  `index.jsonl`, removes `.streaming`, then returns exit one. An empty narrowed
  selection has no result set and remains an ordinary filter answer.

  Explicit selection of an entry with **no mapped bytes** — a relocatable
  object's undefined symbol bound to a synthetic extern-area address
  so that calls to it render by name — answers with the entry's nature rather
  than with the lifter's byte-load failure: the shared decompile step probes
  `decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::entry_bytes_mapped)`
  first and emits a one-line external-symbol body. The console performs the same
  check before following flow and reports
  `Selected entry is an undefined external symbol` only for entries with
  `UndefinedExternal` provenance. The text CLI recognizes only that diagnostic
  as an external. A named XML symbol outside its byte chunks still fails with
  `Selected entry has no mapped bytes`; a later byte-load error while decoding
  a mapped entry also remains a failure, as it does in JSON output. Because that
  probe reads through the loader's 512-byte staging window, an unmapped address
  just past mapped bytes can pass it; on a mapped-flow-boundary-eligible image it then
  fails in the checked decode with `Instruction bytes at <addr> are not mapped`,
  while an address far from any segment is refused by the CLI selector with
  `address <addr> is not mapped in this input`. Address arguments are hexadecimal and
  the numbers in `--json` output decimal, so that refusal, a name miss on such digits,
  the one of `read`, `disassemble` and `raw-pcode`, and an empty `xrefs` answer also give
  the decimal reading of the digits when the image maps it and not the address
  (`decompiler/crates/kuna-console/src/kuna_decimaladdress.rs
  (ConsoleProgram::decimal_address_hint)`). Beside each numeric address field the
  documents carry a `0x` string under the same name with `_hex`, except in the
  `addresses` arrays of line mappings and variables
  (`decompiler/crates/kuna-cli/src/jsonfmt.rs (address_fields)`). A PE IAT slot
  is different:
  its pointer bytes are mapped, so body selection consults the loader's import
  ranges and returns a non-success diagnostic naming the import and slot before
  flow following starts. The mapped-byte probe remains a one-byte read
  rather than a section-flag test, so an address that is mapped but outside any
  `CODE` section (packed code in `.data`, a hand-picked `--addr`) decompiles
  exactly as before. The browser inventory sorts the same entries into its
  imports-and-thunks group off that predicate
  (`decompiler/crates/kuna-console/src/classify.rs`), which a name test cannot
  do: loader names are demangled (`CellClass::Cell_Coord`) and symbol-table names
  are not. That classifier sits beside the shared decompile-project core rather
  than in either front-end because two surfaces answer "what kind of function is
  this" — the browser inventory and the `kuna decompile-graph` document (§9.7) —
  and they must not answer it differently.

  (kuna) **The listing surfaces read the same section flags to choose a view.**
  `kuna disassemble` and its `kuna read` spelling
  (`decompiler/crates/kuna-cli/src/disassemble.rs (render)`) are one command with
  two renderings of one walk: decoded instructions, or the bytes as a hexdump
  with an ASCII gutter and, under `--json`, the span as one contiguous hex
  string. `--as code|data|auto` selects, and `auto` — the default for
  `disassemble`, where `read` defaults to `data` — decides from the loader's own
  classification of the section holding the start address
  (`decompiler/crates/kuna-cli/src/disassemble.rs (decide_view)`): a section
  carrying `DATA` without `CODE`
  (`decompiler/crates/kuna-sleigh/src/loadimage.rs (section_flags)`) holds bytes,
  so it is shown as bytes. Two exceptions keep the inference honest. A target that
  resolved to a discovered function entry is code wherever it was linked, so it is
  never reclassified; and an address in no section the loader published — the XML
  `<binaryimage>` corpus, a raw blob — is silence rather than evidence and keeps
  the instruction listing. Only an inferred flip is explained, on stderr and in
  the JSON `notes`, so `--json` stdout stays one document; an explicit `--as` is
  the caller's decision and is not narrated back at them. This exists because the
  instruction view alone is a wrong answer that reads like a right one: `.rdata`
  and `__TEXT,__const` decode perfectly well into `ADD`/`OR` rows that describe
  nothing in the program, which is what sent two RE-loop testers to `xxd` and
  `objdump -s` (`docs/re-needs/cli-mode-read-raw.md`).

  (kuna) **The byte view says which of its bytes are the file's** (GH #1379).
  It lists the load image, the bytes the decompiler and the browser's Data tab
  read, and that image is not the file wherever a load-time fixup lands: a
  chained-fixup rebase or an ELF `RELATIVE` slot holds the pointer the loader
  stores rather than the chain word or zero on disk, and a chained bind holds a
  zero where the loader writes another image's address. Showing the file instead
  would turn every rebased pointer back into a chain encoding, so the listed bytes
  stay the image's and every fixup slot the listed span overlaps is reported
  whole (`decompiler/crates/kuna-cli/src/disassemble/fixups.rs (overlapping)`),
  from the loader's own list
  (`decompiler/crates/kuna-analysis/src/loader/kuna_dynrelocs.rs (fixup_sites)`):
  its kind (`rebase`, `bind`, `relocation`), the symbol a bind names, the value
  the loader stores where the image determines it, the file's bytes and the
  image's. What the listed bytes are there is decided by comparing the two: the
  file's when they agree (also where the file
  already holds the loader's value, as a GNU ld x86-64 `RELATIVE` slot or a `REL`
  or `RELR` one does), kuna's zero placeholder for an unvalued bind whose image
  bytes are zero, and the loader's value otherwise. A span that overlaps anything
  but a rebase whose bytes already are its target also gets one note, on stderr
  and in the JSON `notes`, naming up to three slots; a rebase that still holds its
  chain word or a `RELA` zero is named, since those bytes are
  not the pointer. A relocatable object lists no slots (coverage `none`) although
  its bytes are kuna's relocated layout of it.

  (kuna) **A listing names the branch targets it decoded across, and `--follow`
  decodes from them.** A straight-line walk assumes every byte in the range
  starts an instruction or is inside one; hand-written and obfuscated code breaks
  that deliberately, and the resulting listing is not merely short a row — it
  spells calls and out-of-image jumps the bytes do not contain. So every code
  listing reports the addresses its own instructions branch or call to that no
  row of it starts at (`decompiler/crates/kuna-console/src/disasm.rs
  (skipped_targets)`), on stderr and in the JSON `notes`. The evidence is the
  listing's own: the fixed flow targets already harvested for the literal-pool
  fold (`decompiler/crates/kuna-console/src/engine.rs (FixedRefs)`), restricted to
  the listed span, because a branch out of the range says nothing about the range.
  A constant load can identify a pool only in the memory it reads. Its pointer
  counts that memory's words; a direct storage operand already counts bytes.
  `--follow` (`decompiler/crates/kuna-console/src/disasm.rs (follow_rows)`) then
  decodes from every address flow from the start reaches, to a fixpoint over
  whatever the newly decoded rows themselves name: one re-anchor is not enough,
  because the instruction at a jumped-to address is commonly another jump over
  another decoy byte. A run steps forward while the instruction has a
  fall-through successor — the `xref_control_flow` last-op rule
  (`decompiler/crates/kuna-console/src/engine.rs (FixedRefSink)`), where a
  `goto` whose destination is the instruction's own fall-through is not a dead
  end, since SLEIGH gives the x86 `E8 00000000` get-PC idiom its own `goto`
  constructor — and stops at an address an earlier run already decoded, so no
  address is decoded twice and the fixpoint terminates. A run is not stopped by
  bytes an earlier run read as a different instruction: a conditional branch into
  the middle of the fall-through it skips, a jump back into an instruction, and a
  `75 01` hop over a junk lead byte all reach the same bytes along two paths, both
  readings are reachable, and both are listed, so rows can overlap. Clipping the
  later path at the earlier one's rows dropped the branch target outright whenever
  its instruction ran past the next claimed row (GH #1363), and silently ended a
  re-anchored run the first time it crossed one. A row budget (`--count`, or the
  derived-length cap) is spent on the lowest addresses: once that many rows are
  decoded a run continues only below the highest of the lowest that many, so a
  target flow reaches late still gets its row if it is among the rows the listing
  prints. Finding those rows is bounded too: the walk spends at most
  `FOLLOW_DECODES_PER_ROW` (4) decodes per budgeted row plus a small fixed
  slack, because each lower level of a staircase of branch targets displaces
  the rows of the one above and would otherwise cost the whole window; a target
  the walk did not get to is then reported as past the budget. What flow never
  reaches is then filled by the ordinary straight-line walk between the followed
  rows, clipped so nothing crosses into one, which is why `--follow` never lists
  less than the plain listing and both cover the same span. A target still
  without a row is reported with the reason that is true of it
  (`decompiler/crates/kuna-console/src/disasm.rs (Skip)`): named only by that
  straight-line fill, not decodable, at or past the window's end, or past the row
  budget; the note on what `--follow` re-anchored counts only targets it actually
  started a row at that the straight line walked over. It is off by default
  because it costs a second walk and the straight line is the right answer for
  compiler output (`docs/re-needs/linear-disassembly-silently-skips.md`).

  (kuna) **A window the caller bounded is answered without the discovery walk.**
  `--count`, `--bytes` and an explicit `start-end` range each bound the listing on
  their own (`decompiler/crates/kuna-cli/src/disassemble.rs
  (window_is_caller_bounded)`), so such a target does not need the program-wide
  function inventory the whole-binary driver defaults build. It is loaded once
  with the analysis tier's two discovery gates — `listing` and `fast_funcdisc` —
  turned off (`decompiler/crates/kuna-cli/src/disassemble.rs
  (windowed_options)`), unless the caller named either option, in which case their
  word stands. The walk is deferred, not dropped: the inventory reaches a bounded
  listing through exactly two values, the target's name and whether it resolved to
  an entry, so the windowed answer is kept only when the program named the target
  from a fact it already held AND the view it chose does not depend on there being
  an entry at that address (`decompiler/crates/kuna-cli/src/disassemble.rs
  (windowed_answer_is_final)`). Anything else — a name only discovery invents, an
  address only it knows, a bare address in a data section — reloads with the full
  bundle and answers exactly as it did before, which is what keeps `kuna
  disassemble sub_1190` from becoming the "no function matches" regression
  `docs/re-needs/analysis-generated-function-name.md` records. A listing whose
  length is the function extent is never bounded by the caller, so it always takes
  the full walk. The motive is that the walk is priced by the image, not by the
  request: `--mode auto` selects `fast` from 2 MiB up, whose retained
  `fast_funcdisc` pass decodes every executable byte, and on a 9.4 MB PE that is
  99.4% `.text` printing 40 instructions cost 20.1 s
  (`docs/re-needs/disassembling-40-instructions-takes.md`).
- **`kuna_ghidra`** (`decompiler/crates/kuna-ghidra/src/bin/kuna_ghidra.rs`) —
  the ghidra-mode process front-end: the stock Ghidra GUI spawns it as its
  decompiler core and talks the burst-framed stdin/stdout protocol
  (`decompiler/crates/kuna-ghidra/src/protocol.rs`). No `.sla` is loaded in this
  mode; every instruction's p-code, every byte, symbol, and type arrives by
  callback query (`decompiler/crates/kuna-ghidra/src/client.rs`).
  `registerProgram` builds a live engine `Architecture` over the query-backed
  translator (`decompiler/crates/kuna-ghidra/src/process.rs`,
  `decompiler/crates/kuna-ghidra/src/translate.rs (GhidraTranslate)`), and
  `decompileAt` drives the real `decompile_func`, its providers issuing nested
  queries on the still-open command response
  (`decompiler/crates/kuna-ghidra/src/provider.rs (SharedClient, GhidraLoadImage)`).
  A decompile failure degrades to the incomplete-function response shape so the
  GUI never desyncs.

  (kuna) **The language id.** registerProgram carries no language id: the
  pspec is the language's processor-spec file as text, the cspec is Java's
  re-encoding of the compiler spec, and the tspec holds only spaces and
  endianness. The engine's `archid` is what kuna's target passes test
  (`x86:LE:32:default:windows`), so registerProgram names it from the wire
  documents (`decompiler/crates/kuna-ghidra/src/langid.rs (resolve)`), and the
  wire still answers with the slot number. The repo's `.ldefs`, `.pspec` and
  `.cspec` files are compiled into `kuna_ghidra` (`build.rs`). The sent pspec
  is the file whose text matches apart from whitespace, or failing that the
  one with the most registers, context fields and properties in common
  (Jaccard similarity at least 0.8). The languages that use it, with the
  tspec's endianness and default-space width, are the candidates, and the
  compiler is the one whose spec has the same `<default_proto>` names and
  the most features in common with the sent one. A feature is an element's
  path under its model or fixup, with each parameter entry or rule compared
  whole. Register names become spaces and `group`s are flattened, as Java
  writes them, and data-organization defaults that Java leaves out are
  ignored. Ties go to a non-deprecated language, then to an id whose endian
  field is the data endianness (`BE`, not `LEBE`), then to the `default`
  variant, then to the language listing more compilers (`v8A` over
  `AppleSilicon` for the shared Go spec). A compiler spec the repo lacks (no
  candidate has its default model, e.g. Ghidra 12.1's `__swiftcall`
  specs) keeps the language and names the compiler `unknown`, so only
  processor-level passes run. Over the 283 language and compiler pairs of
  Ghidra 12.1.2, 178 resolve to the same id and 97 to one with the same spec
  files. Of the other 8, 3 are the Swift specs (`unknown`), 3 big-endian
  64-bit MIPS `o32` resolve as `n32`, and 2 PowerPC `e500mc` as `e500`, which
  no target test tells apart. When nothing matches, the archid stays the
  slot number and no target pass runs, as before.

  (kuna) **The Phase-3 lazy providers** make ghidra-mode consume the program
  facts the host already has. The wire has no enumerate-the-program query, so
  eager pre-population (what the console's analysis commit does) is impossible;
  kuna instead ports upstream's lazy `ScopeGhidra` model to the seams its own
  pipeline reads. `RemoteScope`
  (`decompiler/crates/kuna-decomp/src/infra/remote_provider.rs`) is installed on
  the `Architecture` at registerProgram (after the cspec `<global>` ranges and
  pspec property paints are in — the `lockDefaultProperties` point) and rides
  every per-function `ArchContext`; when present, every global-scope read
  (`decompiler/crates/kuna-decomp/src/substrate/context.rs
  (ArchContext::effective_global_query)`: properties, global names/types,
  containers, callee prototypes, deindirect resolution) and the flow
  environment's callee name / no-return queries
  (`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (ArchFlowEnv)`)
  resolve through it. A miss inside a cspec `<global>`-ranged space fires ONE
  getMappedSymbols query; the `<doc><mapsym>` answer decodes through the
  symbol-family decoder (`decode_mapped_answer`: `<symbol>`, `<function>` with
  its `<prototype>` and `<localdb>` category-0 parameters, `<functionshell>`,
  `<labelsym>`, `<externrefsymbol>`, `<equatesymbol>`, `<facetsymbol>`) into
  `GlobalEntry` records merged over the Database snapshot; a `<hole>` answer
  lands in a negative-cache range list (never re-queried) and its
  readonly/volatile bits paint a local property map that `clear()` rolls back
  to the locked default. Namespace ids resolve once through getNamespacePath.
  A decoded LOCKED signature (typelocked params or a locked-void input) parks a
  `TypeCode` prototype for `query_callee_proto` plus `PrototypePieces` for
  `ActionDefaultParams` (a call through an import slot takes the `TypeCode`'s
  prototype). Code types are shared by signature and keep the parameter names
  of the first function that made one, so a function whose names differ
  parks a `TypeCode` of its own
  (`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (get_type_code_proto_own)`):
  `Sleep`'s argument stays `dwMilliseconds` when the callee walks have
  materialized `SetLastError(dwErrCode)` first. For the current function, it
  seeds the fresh
  `Funcdata`'s prototype at `decompileAt`, whose display name now comes from
  the mapsym answer (the Java `Function.getName()` echo), getCodeLabel demoted
  to fallback. The decoded `<function noreturn>` fact truncates flow at
  no-return call sites, exactly as the console's analysis facts do.
  Types: registerProgram decodes the wire `<coretypes>` (so kuna's core-type
  ids equal the host's), and a `find_by_id` miss fetches the definition with
  getDataType (`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
  (decode_type, decode_core_types, find_by_id_or_remote)`); composites intern
  an incomplete stub before their fields decode so a self-referential struct
  cannot re-query forever. Comments fill once per flush cycle from getComments,
  filtered by the printer's comment settings (an empty filter issues no query).
  Registers resolve through a query-backed lookup installed on the ghidra-mode
  space manager (`decompiler/crates/kuna-ghidra/src/translate.rs
  (GhidraRegisterLookup)`) — the mirror of the Sleigh's own installed lookup,
  without which the naming pass misclassifies every register-storage high as
  global data and the output leaks raw `EAX`-style tokens. The pspec
  `<tracked_set>` (e.g. x86-64's `DF = 0`) decodes into the engine trackbase in
  ghidra mode too (`decompiler/crates/kuna-decomp/src/infra/architecture.rs
  (decode_ghidra_tracked_sets)`), resolving register names through the
  query-backed translator, so `ActionConstbase` plants the direction seed.
  Because that lookup is a host query, an undefined name is not a local miss:
  Ghidra's callback throws `No Register Defined`, which the host logs as an
  `Unexpected Exception` with a stack trace before the exception frame ever
  reaches kuna — recoverable on the wire, but visible to the user and
  unsuppressible from this side. So a *speculative* by-name lookup — a pass
  asking "does this language happen to have register X?" rather than resolving
  a name the host itself supplied — must go through the probe seam
  (`decompiler/crates/kuna-base/src/space.rs (RegisterLookup)`'s
  `probe_register` and `decompiler/crates/kuna-decomp/src/infra/engine_translate.rs
  (EngineTranslate)`'s `probe_register_varnode`) instead of the exact lookup.
  Both default to the exact lookup's `Ok`-to-`Some`, so the standalone Sleigh
  path is unchanged; the ghidra translator overrides them to answer from the
  `nm2addr` cache alone and issue no query. A `None` therefore means "not
  resolvable here", never "this language has no such register" — which is why
  only speculative tests may consult it. The x86 direction-flag assertion
  (chapter 04) is the case this shapes: its `DF` probe still resolves in ghidra
  mode because the pspec `<tracked_set>` sweep above runs first and caches `DF`,
  and every stock x86 pspec carries that set.
  The same absence of a local `.sla` leaves every p-code INJECTION payload
  without a compiled template. Registration still happens — the cspec
  `<callfixup>`/`<callotherfixup>` names, their `incidentalcopy`/`paramshift`
  flags and their parameter lists all decode as usual, and the passes that read
  that metadata are unaffected — but the snippet bodies are never compiled, so
  the two template consumers
  (`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (emit_inject)`)
  fall through to a second translator seam
  (`decompiler/crates/kuna-decomp/src/infra/engine_translate.rs
  (EngineTranslate)`'s `fetch_inject_pcode`). The ghidra translator answers it
  with a getPcodeInject query carrying the live injection context — base
  address, call address, and the sized input/output operand lists, with the
  follow-on address deliberately omitted because the host re-derives it — and
  streams the response straight into the emitter. What comes back is p-code the
  host has ALREADY LIFTED against that context: the ops are stamped with that
  call site's address and bound to that site's storage, so it is not a reusable
  template and must never be cached — two queries for the same payload name
  legitimately differ. A host exception on the query becomes a low-level error
  naming the payload rather than a passed Java exception, so a payload the host
  cannot supply costs that one function and not the whole command. On the
  standalone path the template always exists and the seam is unreachable. The
  reach is wide: `ARM.cspec` and all nine vendored MIPS cspecs declare a
  `setISAMode` `<callotherfixup>` that every interworking branch raises, so
  without the fetch most functions of both architectures fail outright in
  ghidra mode.
  External references resolve through the upstream two-step
  (`ScopeGhidra::resolveExternalRefFunction`): the `<externrefsymbol>` answer
  keeps its resolve address, getExternalRef fires at the POINTER address, the
  returned function materializes at its own entry, and the pointer symbol
  types as pointer-to-code.  The pointer symbol carries `externref` and maps
  the whole pointer, not the single byte of storage Java sends for it
  (`Scope::addMap` sizes an entry by the symbol's bytes consumed), so a read of
  the slot is an external reference to `ActionDeindirect` and a call through a
  PE import slot prints as the import.  A function answer without a declared
  prototype is still typed as code (`FunctionSymbol::buildType`), which is what
  lets `ActionConstantPtr` bind a constant pointer to it and print the
  function's name.  The printer's read-only test for a string literal
  (`PrintC::pushPtrCharConstant`'s `isReadOnly` on the global scope) goes
  through the remote scope as well
  (`decompiler/crates/kuna-decomp/src/infra/architecture.rs
  (Architecture::is_global_read_only)`): the local symbol table is empty in
  ghidra mode, so asking it answered "not read-only" for every string Ghidra
  defines, and each printed as its `s_…`/`u_…` label.  A C++ symbol arrives
  as its bare name plus the host id of its namespace, and the namespace chain
  is printed the way upstream's
  `PrintC::pushSymbolScope` prints it
  (`decompiler/crates/kuna-decomp/src/p9_emit/kuna_namespaces.rs`): a call
  carries the scopes Ghidra's namespace strategy (Minimal by default) needs
  from the calling function's namespace, its own declaration carries its whole
  path, and each scope is a separate token so Java renders the `::`.  The
  name-collision test that can add one more scope asks the host
  (`isNameUsed`) once the function's own locals are ruled out.  Ghidra's Call-Fixup Installer tags a function with a cspec
  call-fixup (`__chkstk` with `alloca_probe`, `_guard_dispatch_icall_nop` with
  `guard_dispatch_icall`, the x86 `__EH_prolog3`/`__SEH_prolog4` helpers,
  `__security_check_cookie`), and Java sends the tag as the `<inject>` of the
  function's `<prototype>` (`FuncProto::decode`).  The decoder resolves it
  against the cspec call-fixups registered at registerProgram and carries the
  payload id on the function's facts and its global entry, so the flow's
  `queryCall` and `ActionDeindirect` (a Control Flow Guard call goes through a
  read-only dispatch pointer) both see an injected callee; the payload itself
  comes from getCallFixup at each call site.  The helper call disappears, and a
  guarded call prints as the indirect call it dispatches.  The `extrapop` of a
  function's `<prototype>` (its purge from analysis plus the model's stack
  shift, or `unknown`) is parked on its global entry like `option extrapop
  <n> <name>` (`GlobalEntry::func_extra_pop`), so `ActionDefaultParams`, the
  declared-prototype copy flow makes, and `ActionDeindirect` all give the call
  that pop, whether or not the signature is locked; under `x86win.cspec`,
  whose models leave extrapop unknown, it states how far a `ret n` callee
  moves the stack where kuna's own evidence does not (`kuna_hostpop`, chapter
  [04](04-calls-and-prototypes.md)).  A function
  answer's RAW name and its `label` stay
  SPLIT (the upstream `Funcdata` name/displayName pair): the raw name is the
  Funcdata identity `HighFunction.decode`'s name echo compares against, the
  label only ever prints (`Funcdata::set_display_name`).  The host's
  per-address tracked registers arrive for real: decompileAt issues
  getTrackedRegisters at the entry (`RemoteScope::tracked_at`, cached until
  flush) and merges the answer OVER the pspec `<tracked_set>` defaults —
  wire values win per register.  A wire/decoder failure inside a lazy query
  negative-caches the address as a one-byte hole for the flush epoch and
  surfaces ONE "Warning:"-prefixed 16/17 line (`RemoteScope::drain_warnings`)
  instead of re-querying unboundedly.  setOptions follows the upstream
  reset-then-apply contract (`Architecture::reset_wire_defaults` + the DIV-77
  preset layer before every decode) because Java delta-encodes the list.
  ghidra-mode also prints a `Kuna v…` plate comment (the release
  `KUNA_VERSION` bake, `kuna_banner_text`) at the top of every function —
  cache-only, HEADER-typed, rendered by the printer's plate arm
  (`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs
  (emit_comment_func_header)`), which also renders the host's PLATE comments;
  the standalone pipeline never inserts HEADER comments, so that arm is inert
  there.  `flushNative` clears it all in the upstream order
  (`Architecture::flush_remote_caches`): symbol cache + property rollback +
  the tracked cache, non-core types (`TypeFactoryImpl::clear_noncore`),
  comments, decoded strings.
  `setOptions` decodes the `<optionslist>` for real through
  `decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs (decode_lenient)`
  — every known option applies, unknown elements are skipped whole with a
  "Warning:"-prefixed 16/17 line (DIV-76), and the command always answers `t`.
  registerProgram also applies the CLI `aggressive` ENGINE-TIER preset (the
  GUI has no `--mode` surface) and flips address-derived fallback naming to the
  Ghidra GUI convention `FUN_`/`DAT_`/`LAB_` (DIV-77) via
  `Architecture::kuna_name_style` — kuna's angr-style local naming stays on.
  The preset holds `stackguard` off
  (`decompiler/crates/kuna-ghidra/src/process.rs (apply_ghidra_mode_defaults)`):
  the Listing beside the Decompiler window shows the canary check's
  `__stack_chk_fail` call, so removing it reads as a lost call.
  `msvcstackguard` stays on: Ghidra's own call fixup replaces a named
  `__security_check_cookie`, and the result of a call to an unnamed checker
  would print as the function's return value. The preset holds `stackstruct`
  off because Java looks a structure up by its database id, which a synthesized
  one lacks: a symbol of such a type is sent as an unnamed type of its size
  (`p5_types/kuna_hosttype.rs (Datatype::encode_symbol_ref)`), which the program
  receives as undefined bytes.
  A Ghidra user sets kuna options in the environment variable
  `KUNA_GHIDRA_OPTIONS` (`NAME=VALUE;...`), since the wire carries only upstream
  ones. They land on top of the preset (naming, `aggressive`, and the options it
  holds off) at registerProgram and after every `setOptions` reset. A refused
  setting prints as a `WARNING:` plate comment on every function, and so does one
  that cannot act: an option that reads the file kuna would load, one that needs a
  whole-program run, or an output language other than C
  (`decompiler/crates/kuna-ghidra/src/kuna_user_options.rs (UserOptions)`).
  None of this touches the standalone path: no provider installed means every
  seam takes its frozen-snapshot branch, byte-identically.

  (kuna) **The Phase-4 full response encode** makes the `decompileAt` answer
  carry everything the native GUI features consume, in the upstream child
  order (`Funcdata::encode`,
  `decompiler/crates/kuna-decomp/src/substrate/funcdata_encode.rs`): the base
  `<addr>`, the `<localdb>` symbol scope, the `<ast>` (savetree), the
  `<highlist>` (savetree + high-level on), the `<jumptablelist>`, and the
  `<prototype>`.  `<localdb>` is `ScopeLocal::encode`
  (`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs`) over the
  function's private symbol database
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
  (Database::encode_scope, Symbol::encode_header, SymbolEntry::encode)`):
  every `<symbol>` carries its NONZERO id (internal `SYMBOL_ID_BASE`-range for
  kuna-invented symbols; Java's `HighSymbol.decodeHeader` throws on 0), every
  `<mapsym>` at least one storage entry (`<addr>`/`<hash>` + its uselimit
  `<rangelist>`), parameters their `cat=0` + slot `index` + exact storage (the
  Java rename path re-commits the whole signature when these disagree with the
  database), and the `<scope>` opens positionally with `<parent>` +
  `<rangelist>` because `LocalSymbolMap.decodeScope` skips both blind.
  Because kuna's naming pass binds plain strings (`kuna_name`) instead of the
  C++ `ActionNameVars::linkSymbols` Symbol objects, two mechanisms supply the
  ids the wire needs. First, the naming pass RECORDS the bind it actually made
  (`HighVariable::kuna_link_symbol`,
  `decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs`) when
  a high resolves to a covering localmap entry — and, for a `&symbol`
  REFERENCE, the identity of the Symbol referred to
  (`HighVariable::kuna_ref_symbol`, set by `Funcdata::link_symbol_reference`,
  the port of C++ `Varnode::setSymbolReference` →
  `HighVariable::setSymbolReference`). That second record is what a stack
  aggregate reached ONLY through `&sym` — a `char v [16]` passed to `memcmp`,
  whose entire HighVariable is the constant `PTRSUB` offset operand and which
  therefore owns no storage to re-derive a Symbol from — is declared off; it is
  read for the declaration only, because such a high encodes
  `class="constant"`, where Java's `HighConstant.decode` does nothing with a
  mapped local symref. Second, an encode-time link
  pass (`Funcdata::kuna_link_high_symbols`) gives every REMAINING named high a
  **wire-only symbol**
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs (WireSymbol)`):
  a mapped one at its storage when nothing covers it, or — when a Symbol does
  cover the storage yet the naming pass declined the bind as a CONFLICT (the
  narrower addr-tied return over a wider scalar parameter; the float8 lane over
  a float4 param) — a data-flow-HASHED one, upstream's `buildDynamicSymbol`
  answer. The encode never re-derives a container binding itself: doing so
  would hand a conflict-separated high the parameter's id, and a rename from
  that variable's token would rename the parameter. Wire symbols are encoded
  into `<localdb>` and referenced by `<high symref>`, but never enter the
  analysis scope — which is what lets the pass run BEFORE the markup is
  printed (so `<vardecl symref>` carries the same ids) without changing a byte
  of the emitted C. The `<highlist>` (`Funcdata::encode_high`, the
  `HighVariable::encode` port: `repref` = name-representative create-index,
  the five-way `class` rule, `symref` + partial `offset`, the type reference,
  one instance `<addr ref>` per member) therefore points only at ids the
  just-encoded `<localdb>` resolves — a symbol the encode skipped defensively
  is withheld from `symref` too (`Database::encodable_symbol_ids`, and
  `WireSymbol::is_encodable` for the wire ones: a 0-sized data-type at MAPPED
  storage is the `MappedEntry.decode` throw, so such a high takes the hashed
  shape instead), because an orphan reference is the Java hard-throw the skip
  exists to avoid.  The markup's `<vardecl symref>` passes the SAME filter and
  falls back to the create index when it fails — an unresolvable declaration
  reference is not a throw (`ClangVariableDecl.decode` logs and returns) but it
  is a dead rename on that line, which is the whole point of the attribute.
  Globals echo the REAL host database id delivered by
  getMappedSymbols (`GlobalEntry::symbol_id`,
  `decompiler/crates/kuna-decomp/src/substrate/context.rs`) and NEVER a
  fabricated one — an unknown id omits `symref` (Java warns and falls back to
  address-keyed rename) rather than silently renaming the wrong symbol.  Type
  references marshal through the `Datatype::encode_ref` port (chapter
  [05](05-types.md)); the prototype through `FuncProto::encode` (chapter
  [04](04-calls-and-prototypes.md)).  The `<jumptablelist>` re-uses the ported
  `JumpTable::encode` and is emitted INDEPENDENTLY of savetree — the switch
  analyzer asks `noc`+`notree`+`jumpload` and consumes only this list; the
  session's jumpload toggle reaches recovery as the upstream
  `FlowInfo::record_jumploads` flowoptions bit, applied per-decompile in
  `decompiler/crates/kuna-ghidra/src/process.rs` so the setOptions baseline
  reset can never strand it.  Under action `paramid` with parammeasures on,
  the doc contains ONLY `<parammeasures>`
  (`decompiler/crates/kuna-decomp/src/infra/paramid.rs
  (ParamIDAnalysis::encode)`, the `<rank>` child always on — Java throws
  without it); otherwise an optional `<parammeasures>` precedes the function
  pair.  The markup `<function>` is rendered BEFORE `fd.encode` runs (the
  link pass must not perturb the printed C) and spliced after the syntax tree,
  keeping the upstream document order.
  The rename/retype PERSISTENCE loop closes the circle: a GUI edit is a DB
  write (`HighFunctionDBUtil.updateDBVariable`) followed by an event-driven
  re-decompile whose getMappedSymbols answer now carries the edited local in
  the function's `<localdb>` (Java `LocalSymbolMap.grabFromFunction`).  kuna
  decodes those non-parameter locals
  (`decompiler/crates/kuna-decomp/src/infra/remote_provider.rs
  (RemoteLocalVar)`) and seeds them into the fresh `Funcdata` along FOUR
  channels, chosen by the two bits Java sets — the storage class and the
  typelock:
  a mapped, TYPELOCKED local (a retype — Java sends `typelock=false` only for
  `Undefined` types) seeds as a real mapped/usepoint symbol
  (`Funcdata::seed_mapped_symbols` / `Funcdata::seed_usepoint_symbols`,
  surviving restructure's typelock-keep rule); a mapped, namelocked-only local
  (a plain rename) — which C++ itself never keeps as a Symbol — stages as a
  NAME RECOMMENDATION (`Architecture::kuna_pending_name_recs` →
  `Funcdata::seed_name_recommendations`), the `ScopeLocal::nameRecommend`
  mechanism of chapter [06](06-variables-and-merge.md) §6.4; and the same two
  cases in DYNAMIC (`<hash>`) storage — the class Java writes for every
  variable that `requiresDynamicStorage`, i.e. unique-space representatives and
  `splitOutMergeGroup` products — seed as a dynamic Symbol
  (`Funcdata::seed_dynamic_symbols`) or a DYNAMIC name recommendation
  (`Architecture::kuna_pending_dyn_recs` →
  `Funcdata::seed_dynamic_recommendations`, applied through
  `DynamicHash::find_varnode` by
  `Funcdata::kuna_apply_dynamic_recommendations`).  Dropping the hash-storage
  half would silently revert renames of exactly the register/temporary
  variables users rename most.  The host's declared prototype MODEL and its
  EXACT committed parameter storage ride along too
  (`Architecture::kuna_pending_proto_model`,
  `Funcdata::apply_locked_prototype_with_model`, and the decoded cat-0
  storage threaded into `Funcdata::apply_mapped_params`, whose slots are
  counted in the SAME compacted basis `RemoteProto::to_pieces` builds).  The
  storage echo is the load-bearing half: Java's `checkFullCommit` compares the
  parameter COUNT, each `categoryIndex`, and each storage — never the model
  name — so a kuna-rederived storage or a slot skew force-rewrites the user's
  signature on the next rename.  The model rides along because the storage kuna
  would otherwise derive comes from it, not because Java inspects it.  Those
  echoed pieces carry the `ParameterPieces` lock bits (`TYPELOCK|NAMELOCK`),
  never the same-named `varnode_flags` ones — the two namespaces share no bit,
  and `apply_mapped_params` re-`setParam`s each slot WHOLESALE after the
  prototype channel has already locked it, so unlocked pieces here silently
  unlock the whole signature (`FuncProto::isInputLocked` reads slot 0's
  typelock) and the host's declared types and names get re-derived instead of
  applied.

(kuna) **Locating the engine and the specs.** `kuna` is the whole toolchain
(`decompiler/crates/kuna-cli/src/paths.rs (decomp_dbg, slacomp, specs_dir)`). The
decompiler console and the SLEIGH compiler are library entry points
(`decompiler/crates/kuna-console/src/consolemain.rs (main)`,
`decompiler/crates/kuna-slacomp/src/slacompmain.rs (main)`) that the `decomp_dbg`
and `slacomp` binaries and `kuna`'s own hidden `decomp_dbg` and `slacomp`
subcommands all call, so `kuna decompile`, `kuna catalog` and `kuna specs` launch
the running `kuna` again rather than look for siblings — a separate binary is used
only when `KUNA_DECOMP_DBG` or `KUNA_SLACOMP` names one. The child is still a
separate process, which keeps the per-run memory limit and crash isolation the
console had as its own binary. A release `kuna` also carries the compiled SLEIGH
tree (cargo feature `embed-specs`, an `include_bytes!` table that
`decompiler/crates/kuna-cli/build.rs` generates from every file under `specs/`
except the SLEIGH sources). The engine reads specs only through plain `std::fs`
path reads — the same contract the WASI front-end relies on — so the table is
unpacked rather than read in place
(`decompiler/crates/kuna-cli/src/embedded_specs.rs (unpack)`): into
`specs-<id>` under the per-user cache directory, falling back to the system temp
directory, where `<id>` hashes every path and byte of the table. Each unpack is
written to a private staging directory and renamed into place only after its
`.complete` marker is written, so a reader never sees a partial tree, concurrent
first runs settle on one copy, and a tree without the marker is replaced. Creation
and repair hold an exclusive file lock for that content ID and recheck the marker
after acquiring it. This prevents concurrent repair from deleting a newly
published tree and avoids duplicate unpacking. The sibling lock file remains on
disk so all writers lock the same file; the operating system releases the lock
when its handle closes, including on process exit. A caller waits at most 30
seconds for the lock, then moves on to the next cache location, so a stopped or
hung holder cannot hang every later run. A release whose specs did not change
reuses the finished tree without acquiring the lock.

The spec root resolves in this order: `KUNA_SPECS`, then `KUNA_ROOT`'s `specs/`,
then the built-in tree, then the first directory that holds a
`Ghidra/Processors` tree among the checkout's `specs/`, a `specs/` inside or next
to the directory holding `kuna`, and the current directory's. A checkout build is
recognised by its path, `<root>/decompiler/target/[<triple>/]<profile>/kuna`; any
other directory has no repo root, and popping three parents off it lands on a path
that exists nowhere, so the pop is refused rather than reported. `decomp_test_dbg`
is not built in: it is probed for beside `kuna` and in the checkout's
`decompiler/target/<profile>/`, under its bare name and then the platform's
executable suffix, because `Path::exists` applies no suffix of its own. The
environment overrides (`KUNA_ROOT`, `KUNA_SPECS`, `KUNA_DECOMP_DBG`,
`KUNA_DECOMP_TEST`, `KUNA_SLACOMP`, `KUNA_RUST_PROFILE`, all documented in
`docs/cli.md`) win over everything else. A probe that finds nothing names the
directories it looked in and why a built-in tree could not be unpacked: a missing
SLEIGH tree is reported where it is resolved rather than as the engine's
downstream `No sleigh specification` — which reads as a problem with the binary.

`kuna specs --diff` is informational: it writes verification guidance without
starting a compiler (`decompiler/crates/kuna-cli/src/specs.rs (run)`). It identifies
pinned Ghidra compiler element-stream comparisons separately from decompiler
behavioral assertions; neither substitutes for the other.

(kuna) **Compiler filenames.** The single-file `slacomp` command accepts one input
and at most one output filename. It appends `.slaspec` or `.sla` when the filename
has no extension; dots in parent directories do not count. Explicit matching
suffixes, including the filenames `.slaspec` and `.sla`, are accepted unchanged,
while other filename extensions are rejected. With no output argument it writes
the input's sibling `.sla`. Extra positional arguments fail before compilation.
Both filename arguments use the same normalization rule
(`decompiler/crates/kuna-slacomp/src/bin/slacomp.rs (with_extension)`).

The compiler's `-y` flag selects the XML debug encoding in both single-file and
recursive (`-a`) modes. After successful parsing and compilation, the driver
chooses the XML encoder or the default compressed binary encoder according to
that flag; filename selection and write-error handling are the same in both
modes (`decompiler/crates/kuna-slacomp/src/slgh_compile.rs (run_compilation)`,
`decompiler/crates/kuna-slacomp/src/encode.rs (encode_to_xml_bytes)`).
The symbol and constructor encoding path retains the `OpcodeEncoder` interface
so each encoder chooses its own opcode representation: names in XML, signed
integer values in binary. Treating every encoder as binary would produce numeric
XML attributes where Ghidra expects names
(`decompiler/crates/kuna-sleigh/src/sleighbase.rs (encode)`,
`decompiler/crates/kuna-sleigh/src/slghsymbol.rs (SleighBaseTrans)`).

The corresponding decoding path retains `OpcodeDecoder` through symbol tables,
subtables and constructor templates. XML opcode names and packed opcode values
therefore use the existing format-specific readers, including their validation.
The shared ID table in `decompiler/crates/kuna-sleigh/src/slaformat/ids.rs` defines
every SLA element and attribute once and supplies the complete XML registration
list. Existing `sla` import paths re-export that table. `SleighBase::registry`
builds its XML name lookup on demand; binary decoding uses numeric IDs directly.

Encoding borrows the existing constructor-template slice through the symbol
table, symbols and constructors. It preserves main-section and named-section
order, skips absent sections without renumbering later sections, and reports
invalid handles before reading a template. The mutable `SleighBaseTrans`
callback is used only while decoding new templates. Encoding therefore needs
neither a mutable adapter nor a copy of the template collection.

The compiler's `with` stack owns each block's parsed context changes. Every
enclosed constructor receives copies in outer-to-inner block order, followed
by its local changes. Closing a block removes its assignments from subsequent
constructors. These copies pass directly to the constructor; they do not need
temporary handles in the parser's context-change arena.

Compiler diagnostics for a constructor resolve its stored source-file index
and line number. Consistency checks and section finalization share this lookup,
so included-file diagnostics keep the constructor's location after parsing
returns to the parent file. No separate constructor-location map is maintained.

Constructor patterns are built one operand at a time, in operand order, and an
operand whose disassembly action is a bare operand (`[ idx = fld; ]`) takes
that operand's pattern. When the named operand is the operand itself
(`[ idx = idx; ]`) or comes later in the order, its pattern does not exist yet,
so the compiler rejects the constructor with
`idx: operand is defined as itself or an operand that follows it`, as Ghidra's
compiler does with `operand idx has an issue`. Listing the source operand first,
or writing an expression such as `fld + 0`, compiles
(`decompiler/crates/kuna-sleigh/src/slghsymbol.rs (build_constructor_pattern)`,
`decompiler/crates/kuna-sleigh/src/slghpatexpress.rs (gen_min_pattern)`).

A context assignment runs while the instruction is still being parsed, before
its length is known, so it cannot use `inst_next` or `inst_next2`. The compiler
follows the definitions of the operands an assignment names, so
`[ tgt = inst_next + simm; mode = tgt; ]` is rejected like
`[ mode = inst_next; ]`. An operand that only prints such an address, or names
the target of a `globalset`, is still accepted: both are evaluated after the
parse. If a malformed `.sla` file contains such an assignment, decoding returns
an error (`decompiler/crates/kuna-sleigh/src/slghsymbol.rs (validate_context_expression)`,
`decompiler/crates/kuna-sleigh/src/slghpatexpress.rs (address_value)`).

The consistency checker rejects a temporary that is read exactly once and
written exactly once in the same semantic section when the read precedes or
occurs in the write operation. This fatal error propagates through constructor
optimization and the compiler pipeline before encoding can produce an image.
The CLI prints the error's explanation and exits with status 2. A correctly
ordered write and read remains eligible for copy propagation.

Consistency checks borrow template varnodes and their size and offset fields.
Selecting a copy-propagation rule and reporting unused temporaries iterate the
existing records in increasing offset order, without copying their keys into
a separate collection. Only a selected rule is copied out of the read-only
search; applying it retains the owned varnode copy needed to rewrite an operation.
Overlapping temporary records are borrowed while computing their combined span
and read/write counts, then the map entries are replaced by the merged record.
Both traversals visit existing definitions in order and the new record last;
coalescing does not build an owned copy of the records.

After consistency checking, the compiler checks whether different operands of a
constructor can export the same temporary storage. It follows subtable exports
and re-exports, including the temporary used by a dynamic export, while ignoring
constant and register exports. Each operand traversal visits a symbol once.
Constructors without a main template, with fewer than two operands, or containing
only build directives are skipped. The compiler reports at most one collision
per constructor and a total count; `slacomp -c` adds the conflicting operand names
and constructor location. These warnings do not change the compiled image.

Both compiler constructor-building entry points use the same complete
finalizer. The entry point accepting a section vector owns it directly; the
parser-arena entry point takes the vector from its slot before delegating.
Finalization borrows this local vector while validating its sections, then
attaches valid templates and context changes. Scope cleanup runs after either
success or a validation error, including constructors without semantic sections.

Parser constructor handles index the runtime's `ConstructorRef` values, which
carry a table identity and an index within that table. Driver helpers pass this
reference through operand creation, section finalization and diagnostics instead
of maintaining a second pair representation. Section checks borrow the existing
operand list. Inherited pattern composition walks the `with` stack directly,
from inner to outer blocks, before combining each outer pattern with the result.
Address-space lookups use the `PcodeCompile` override-or-base policy for both the
parser's expression builders and `CompilerHost` callbacks; the existing public
setters and parser handle types are unchanged.

Pattern construction borrows the equation arena while updating the symbol table.
Later handmap and decision-tree passes traverse the existing table list. When
crossbuilds require extra unique-space offset bits, the compiler updates each
referenced template in place: root table first, then declared subtables, with
each constructor's main section before its named sections. Missing sections are
skipped. The pass does not copy table or template-handle lists, move templates
out of their arena, or alter templates without a constructor reference.
Register-name collision checking likewise walks the global scope directly and
borrows each register's spelling while forming its uppercase comparison key;
collision order and the `-s` policy remain unchanged.
The decoder rebuilds runtime register cross-references from the encoded symbols.
It walks global symbols directly in name order, copying names only for stored
registers, user operations and duplicate-register reports. Duplicate storage
keeps the first register name and reports the later name before that original
name. Context registration and re-registration use the same scope order and
stop at the first error, retaining registrations and cross-references already
completed.

Context values and change masks have matching word counts. Resizing preserves
existing words, zeroes new words and reuses buffer capacity. Partition copies
preserve values and clear explicit-change masks. Context-cache hits refetch the
current database slice; misses update the cached space and bounds before
copying the database's word count into the caller's buffer.

Register-name lookup borrows the selected name until the caller constructs its
return value. The base API returns an owned byte vector; both the native engine
and register snapshots form strings directly from the borrowed bytes. Exact
lookups retain the storage-key comparison;
containing-register lookups retain their address-space identity checks,
same-offset fallback and wrapping bounds. Misses remain empty. Invalid UTF-8
still uses replacement characters in string results.

P-code construction appends default varnodes as a single batch, retaining stable
pool indices and reusing allocations between instructions. Both direct and
dynamic inputs generate their storage location before any auxiliary load; a
pointer adjustment preserves the original queued operation before replacing it
with the addition. Relative labels update one varnode at a time, retaining
wrapping offsets, size masks and partial updates when a later label is missing.
Queued p-code operations pass borrowed varnode slices to the emitter, retaining
stored space-index constants. An unimplemented template is reported from the
failing context's base constructor, with that context's address and the total
instruction length including delay slots.

Memory-state register setters borrow the varnode's address-space handle for the
write. Bank lookup checks the space index once; absent, negative and out-of-range
indices remain unmapped, and constants still read as their own offsets.

XML load images prune redundant chunks in address order, comparing space
identity and wrapping inclusive endpoints. Each surviving original chunk gets
up to 512 zero bytes of padding, bounded by the next chunk and the end of its
space; newly inserted pads are not visited again in the same pass. Encoding
writes lowercase hex directly into the content string, with a leading newline,
a newline after every twentieth byte and a final newline. Decoding retains its
signed-byte stopping rules and permissive digit arithmetic, skipping whitespace
only before each pair. These rules are implemented in
`decompiler/crates/kuna-sleigh/src/loadimage_xml.rs`.

XML image relocation uses the same ordered operation for byte chunks and
symbols. The signed adjustment is scaled by each address space's word size,
truncated to a signed 32-bit byte offset, then added with address wrapping.
Colliding keys keep the last value visited in the original address order.
Chunks are relocated before symbols; read-only markers and the symbol cursor
keep their existing addresses.

Named register bit ranges with byte-aligned ends use ordinary varnodes at the
appropriate byte offset for the declared endianness. Other ranges register a
compiler-only bitrange symbol holding the parent register, least-significant
bit offset and width. Existing bitrange expression and assignment builders
lower reads and writes; symbol-table cleanup removes these aliases before
encoding. Zero-width and out-of-bounds ranges retain their existing errors.

The three attachment directives share duplicate reporting and the replacement
loop for pattern-value lookup, table-size validation and symbol construction.
Duplicate entries are removed in their original order, preserving the selected
warning symbol. Variable attachments check register widths after the duplicate
warning and before replacing symbols. Each directive keeps its existing table
representation, diagnostic labels and public entry point.

Symbol cleanup takes ownership of removed arena slots and uses their existing
names and operand lists. Macros and unused subtables lose their operand locals;
non-operand locals and empty non-global scopes are also discarded. Retained
symbols stay in place until compaction. The compacted ids update scope name
bindings as well as parent scopes and symbol references, so name lookup and
scope iteration remain consistent with numeric lookup after repeated cleanup.

Symbol insertion gives the scope map one owned name and borrows the stored
symbol's name when reporting a duplicate. A rejected duplicate still occupies
its assigned slot while the original scope binding stays intact. Replacing a
symbol updates that binding directly, including when the replaced slot came
from a rejected insertion; its id and scope are preserved.

Expression copies in operands and context changes remap embedded operand
references after symbol compaction or constructor operand reordering. Both
remappers use one left-to-right walk. Table-id callbacks run once per reference;
completed updates remain if a later callback panics. Index remapping leaves
negative and out-of-range indices unchanged.

Pattern construction borrows completed constructor patterns while folding their
common subpattern and populating decision nodes. Context validation borrows the
constructor's changes. Each decision node still owns its simplified patterns,
moving the simplifier's result directly into the node. Source patterns and
context changes remain owned by their constructors.

Snippet expressions have no built-in `new` operation. The byte lexer treats
`new` as an ordinary identifier, resolved through local and language symbols.
Clearing a snippet removes its result, diagnostics and
non-space locals, including `inst_dest` and `inst_ref`, while preserving space
symbols and the temporary base.

Runtime context application borrows the constructor's commands and expressions.
Commands run in stored order against the mutable parser context; evaluation
stops at the first error without undoing preceding local updates or queued commits.

Runtime handle resolution borrows operand expressions and result templates from
its immutable SLEIGH tables. It writes computed handles to the parser context;
if evaluation fails, earlier handle updates remain in place.

The SLEIGH builder appends resolved Varnodes directly to the p-code pool.
The first dynamic input reserves space for any remaining inputs before
emitting its load. The instruction still reads one contiguous slice, with
each load writing to its input slot and each store reading the result.

Operand-value evaluation borrows explicit defining expressions and owns the
expressions returned by defining symbols. Its synthetic walker stores only an
instruction offset: the referenced operand's offset when its constructor is
on the current path, otherwise the current node's offset. Instruction reads
use that offset; context reads retain the local parser context, and address
values use the cross context when supplied. Missing definitions evaluate to
zero; nested operand references from the synthetic walker are rejected.

Constructor operand patterns use the defining symbol when present. Otherwise,
pattern generation borrows the operand's defining expression without copying
its tree. The operand retains ownership of the expression throughout the build.

Token-pattern concatenation shares the existing minimum-length calculation
and performs one final intersection with a nonnegative alignment shift.
Interior-ellipsis cases use zero shift; invalid interior or double ellipses
retain their existing rejection order. True patterns use the same constructor
as boolean patterns, with no tokens or ellipses.

Aligned instruction patterns intersect and find their common subpattern from
borrowed blocks. Blocks are normalized when constructed or decoded, so a zero
alignment shift needs no copied block or additional normalization.

Block normalization removes leading zero mask words, shifts mask and value
words together past leading zero bytes, and truncates words after the final
nonzero mask. Fixed-width bit counts determine the leading and trailing byte
padding. Always-true and always-false blocks retain empty storage and zero
offset; ordinary blocks retain the same significant byte span.

Mask and value reads share one word extractor, preserving unsigned word-index
conversion, zero fill outside the stored words and masked shift counts.
Specialization, identity and intersection resolution compare instruction then
context constraints with the same short-circuit order and absent-block rules.

OR-pattern simplification uses the same conservative truth query as callers:
one alternative must itself be always true. The query for unconstrained
instruction bits still requires every alternative to qualify. Block comparisons
bound each positive remaining span to one word and retain the existing maximum
extent.

Expression evaluation uses one arithmetic traversal for runtime walker values
and compiler leaf substitutions. Each mode supplies its leaf reader; both visit
left before right, stop at the first leaf error, and retain wrapping arithmetic,
masked shift counts and the existing division behavior. A failed substitution
retains the cursor progress made before the error or panic.

Token alignment compares matching prefix or suffix slices in the required
direction, retaining the first mismatch and ellipsis error order. Reverse
alignment sums unmatched token sizes from right to left. Common subpatterns
copy the shared prefix or suffix once, retaining token metadata and the same
ellipsis flags; combining patterns leaves both inputs unchanged.

Decision nodes enumerate compatible branch values in ascending order without
building a temporary list. Terminal nodes sort pattern indices by specialization
while retaining the original patterns for conflict checks. The sorted prefix
determines each insertion point; conflict resolution still identifies entries
by matching pattern values and constructor ids. Once checking finishes,
patterns move into their final order. Sorting does not copy pattern trees or
search copies to recover their indices.

Field selection reuses a bounded counter array for candidates up to eight bits
wide. Each score resets only the candidate's bins; fixed-pattern counts, entropy
arithmetic, candidate order and tie-breaking remain unchanged. Each pass
explicitly examines context fields before instruction fields. Root and child
nodes both start from the same default state.

Runtime constructor resolution and matched-pattern capture share one decision
walk. The matched leaf supplies both the constructor id and the precise pattern
needed for instruction masking. Id-only callers borrow the leaf without cloning
its pattern. Non-subtable symbols use the same index validation in both APIs.

Syntax construction examines the last display piece once. Standalone whitespace
chunks normalize to one space, adjacent literals coalesce, and operand pieces
keep their boundaries. Empty chunks are ignored; the first-whitespace index is
recorded before deciding whether a chunk merges with the previous piece.

Constructor printing shares literal and operand-piece handling across full
text, mnemonic and body output. Each entry point retains its piece boundaries
and flow-through operand dispatch. Literals retain lossy UTF-8 conversion;
operand references retain the existing validation. Constructor-level failures
keep partial text and walker progress. The public assembly string wrapper
still clears both output strings when an error is returned.

Pattern-building failures report the accumulated reasons. Subtable errors
identify the table at its source location, and unreferenced-table warnings
include its name. Decision-tree errors retain both constructors' table-qualified
references, so equal local constructor ids in different tables remain separate
errors. Reports identify both source locations, including included files.
Identical patterns are always errors; unresolved overlaps are reported when
strict conflict checking is requested with `-l`.

Finalized macro templates are shared immutably between their symbols and the
compiler's expansion table. Expanding a macro borrows this shared definition
and creates independent output operations for parameter substitution and label
adjustment. It does not copy the entire definition first. The expansion table
contains only completed definitions; an invalid macro index still rejects the
expansion.

(kuna) **Mixed builds.** The engine binary `kuna` runs can come from a different
build than `kuna` itself (an override naming another install, or a sibling left
behind when only `kuna` was rebuilt), and nothing in the output shows it. So every
spawn of `decomp_dbg` or `decomp_test_dbg` exports the parent's identity as
`KUNA_PARENT_BUILD`
(`decompiler/crates/kuna-console/src/kuna_buildstamp.rs (identity, answer_parent, report)`).
The child compares it with its own before reading its arguments and, only when the
two differ, writes one `kuna-build-mismatch: <identity>` line to stderr. `kuna`
removes that line from the captured stderr before anything reads it (`kuna test`
parses the unit-test grammar from the same stream) and prints one warning per
process naming both paths, both identities, and the flag or variable that chose the
child. Stdout is not involved, so no transcript, datatest result or `--json`
document can be disturbed, and a child older than the handshake simply ignores the
variable. The variable name and the reply prefix are read by builds that differ by
definition, so they stay fixed.

An identity is the version `kuna --version` prints plus a hash of the selected
child's production source graph, the workspace `Cargo.toml` and `Cargo.lock`
(`decompiler/crates/kuna-console/build.rs`). `decomp_dbg` is rooted at
`kuna-console`; `decomp_test_dbg` is rooted at `kuna-harness`, so runner-only
changes cannot masquerade as a matching test binary. `tests`, `benches` and
`examples` are excluded and CR bytes are skipped. The version alone cannot tell
two source builds apart, since both report the workspace Cargo version. A git
commit would miss uncommitted edits and needs a `.git` that a source tarball
lacks, and a per-build nonce would make a checkout's debug `kuna` disagree with
its release child. A content hash has none of these problems. Every included
input is a Cargo rerun trigger and an unreadable input fails the build rather than
silently weakening the identity. `kuna-cli`'s own sources are outside both hashes:
they are not part of either child.

(kuna) **Loading a spec.** A `.sla` is a zlib stream behind a `sla\x04` header,
inflated and checksum-verified in full before a single element is decoded
(`decompiler/crates/kuna-sleigh/src/slaformat.rs (FormatDecode::ingest_stream)`).
The decompressed buffer is then *handed* to the packed decoder rather than
copied into it (`decompiler/crates/kuna-base/src/marshal.rs
(PackedDecode::ingest_owned)`): the inflate buffer becomes the decoder's leading
byte chunk as it stands, and only the trailing partial chunk is copied, to carry
the `ELEMENT_END` pad that ends the input one byte past its last. Where the
chunk boundaries fall is not observable — a Position carries its chunk index and
that chunk's own end offset, so a boundary decides only how often the cursor
crosses one — and nothing else about ingestion moves: the first NUL byte still
ends the input (no valid packed byte is zero), and reading past the pad is still
`Unexpected end of stream`. Decoding rests on the same distinction: an encoded
integer lying wholly inside the current chunk is read from that chunk's slice in
one step, while a read that reaches the chunk's end stays on the byte cursor,
which is where end-of-stream is detected (`marshal.rs
(PackedDecode::read_integer)`). Owned and borrowed streams use the same byte
scan for the first NUL. Each saved cursor holds a chunk index and an offset.
The decoder reads the chunk length from the input. When skipping a scalar
attribute it steps over the payload in one move if the next byte remains in
this chunk. Strings and chunk boundaries take the full cursor path, including
end-of-stream checks.

(kuna) **The option-name contract.** Every `kuna` surface that takes
`--option NAME VALUE` checks the NAME in its own parser, before a binary is
opened or a `decomp_dbg` spawned
(`decompiler/crates/kuna-cli/src/optname.rs (check)`), against the two tables the
engine dispatches on: the kuna stage-model options
(`decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs (KUNA_OPTION_NAMES)`)
and the upstream `OptionDatabase` element ids
(`decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs
(UPSTREAM_OPTION_ELEMENTS)`). An unrecognized name exits 2 and names the nearest
catalogued spelling; nothing is decompiled. The check is up front rather than at
dispatch because the settable namespace is the control surface an agent reasons
with: a name that is silently ignored turns "flipping this decision changed
nothing" into evidence that the decision is innocent, when in fact it never
flipped. The subprocess surface could not learn it any other way — the console
reports an unknown name as an `Execution error:` on **stdout** while keeping the
session alive and exiting 0, and the driver deliberately does not treat a console
diagnostic as a verdict (§0.2), so the rejection had nowhere to surface.

(kuna) **The option-value contract.** The VALUE is the engine's to judge — each
option owns its grammar (`on`/`off`, a closed word set, a count, a prototype
model name) and only `Architecture::set_kuna_option` and `OptionDatabase::set`
know it — so, unlike the NAME, it cannot be checked in the parser. The in-process
surfaces get the refusal as a `Result` and stop
(`decompiler/crates/kuna-cli/src/decompile_all.rs (apply_one_option)`), while the
subprocess surface has only the transcript: the console reports the refusal as an
`Execution error:` and, because the driver's script arrives on **stdin** rather
than as a pushed script — `errorisdone` is set only by
`decompiler/crates/kuna-console/src/interface.rs (push_script_state)` — the
session simply runs on. The run then printed the DEFAULT C and exited 0, which is
the same false evidence the name check exists to prevent, and worse for being
indistinguishable from a decision point that genuinely changes nothing. So
`decompile.rs (option_failure)` attributes a diagnostic to the `option` echo
above it exactly as the analysis-commit arm does, and answers with
`option <name>: <reason>` and exit 1 — the wording and the status
`apply_one_option` already uses. This is a narrow exception to §0.2's rule that a
console diagnostic is not a verdict, and it stays narrow by attribution: only a
diagnostic whose own command was an `option` line is one, and the arm sits behind
the architecture arm, since a failed `load file` makes every later `option`
answer `No load image present` — a consequence, not a bad value. A value the
engine accepts, including one upstream's own lenient parsers tolerate, is
untouched; so is a two-parameter form such as `--option togglerule "subright
off"`, which reaches the console as the three tokens it wants.

(kuna) **Surfacing a failed function.** A per-function pipeline abort is
*recoverable*: the drive catches the unwind and returns the reason as an error
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (panic_message)`
recovers the panic payload's text — it must take the `catch_unwind` payload by
value, since a `&Box<dyn Any + Send>` downcasts as the box and loses the
message). Each front-end then decides how to report it, and every one of them
must make the failure observable:

- `decompile-all` / `decompile-project` / wasm record it as the function's
  `error` field and continue the batch (above).
- The console keeps the session alive — it prints `Skipping <fn>: <reason>` and
  returns success, so a datatest's `<stringmatch>` rules still evaluate rather
  than the whole file erroring
  (`decompiler/crates/kuna-console/src/ifacedecomp.rs`, the `IfcDecompile`
  error arm). Because the *previous*, un-decompiled `Funcdata` survives, a
  following `print C` renders a shell with no structured blocks; the arm
  therefore stamps the reason onto that `Funcdata`
  (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
  (Funcdata::set_kuna_pipeline_failure)`) so the emitted comment names the
  abort instead of blaming structuring (chapter
  [09](09-emission.md) §9.2).
- `kuna decompile` recognizes that notice in the subprocess transcript
  (`decompiler/crates/kuna-cli/src/decompile.rs (find_pipeline_failure)`) and
  reports it: the reason plus the forwarded `decomp_dbg` stderr on its own
  stderr, and **exit 1** — the shell still goes to stdout. Without this the
  command exits 0 with a plausible-looking empty function, because the rendered
  shell is not empty (DIV-45; the contract is `docs/cli.md`).

(kuna) **The stdout boundary.** Every CLI command renders its output and hands it
to `decompiler/crates/kuna-cli/src/output.rs (emit)` rather than calling
`println!`, which panics — exit 101, with a Rust panic trace on stderr — as soon
as a downstream reader closes the pipe, because Rust `SIG_IGN`s SIGPIPE and the
print macros unwrap the resulting `EPIPE`. A closed pipe is a normal terminal
condition, so the boundary is fallible and the failure is folded into the status
the command already reached (`output.rs (status_after)`): `BrokenPipe` keeps that
status and says nothing, any other write error is reported and forces 1.

Keeping the status is the load-bearing half. The write failed because nobody was
reading, which is orthogonal to whether the work succeeded, and stderr is still
open — so collapsing it to 0 would convert a false red into a false green:
`kuna test | head` would report a REGRESSED parity run as passing, and the DIV-45
contract above would hold only while someone was listening. `kuna specs` is the
one command whose stdout is a child's (`slacomp`): it streams that pipe through
the same boundary and leaves stderr inherited, because slacomp's diagnostics are
on stderr while the `Compiling <spec>:` line that attributes them is on stdout,
and capturing both would print every warning of a run ahead of every progress
line (DIV-89).

(kuna) **The parity command's selection.** `kuna test` cannot learn from
`decomp_test_dbg` which datatest *files* it ran. The harness keeps a requested
name only when it is the file name of an `*.xml` directly in the corpus
directory, drops every other name silently, and reports the tests *inside*
each file by their own names. So
`decompiler/crates/kuna-cli/src/test/selection.rs` resolves the file-level
selection itself, by the harness's rule, before starting it: the corpus files
matched, and the requested names that match none. Unit tests are named in the
harness's own stream, so a requested unit test that never reported is missing
once the run reaches its footer. A missing name, an empty corpus or an
unreadable corpus directory is a selection error. Each error is named on
stderr and in the `--json` `selection` object, the existing tests still run
and are reported, the run exits 2, and `--save-baseline` refuses to record the
partial result. Before this, each of those cases scored `0/0` or a subset and
exited 0, a false green to anything reading only the status or `data_footer`.
The empty unit registry stays a complete selection, because it is empty by
design and no name was asked of it. The saved baseline record is unchanged.

Script construction borrows the parsed single-function request. The subprocess
driver supplies its resolved binary path, effective address mode, output paths
and per-attempt defaults separately; retries and transcript diagnostics remain
in that driver. The script module owns command ordering and path quoting. Raw
and object-image loads retain their distinct spellings, explicit options follow
injected defaults, and each assertion keeps its existing application slot.

(kuna) **The console's filename grammar.** `kuna decompile` is the one front-end
that reaches the engine through a console *script* rather than an in-process
call: it writes `load file <path>` / `openfile write <path>` into `decomp_dbg`'s
stdin (`decompiler/crates/kuna-cli/src/decompile/script.rs (build_script_for_input)`), where the
other three read the image with `bootstrap_from_object` and never tokenize the
path at all. Upstream reads every path with `s >> filename`, a pure whitespace
scan, so a path containing a space arrived as two arguments: `load file` took the
head as a BFD target and loaded the tail, and `openfile write` truncated the
redirect at the split, writing the C to a file named after the first component.
The four commands that take a path — `load file`, `openfile write`, `openfile
append`, `parse file` — now read it with
`decompiler/crates/kuna-console/src/interface.rs (CommandStream::read_filename)`,
which accepts an optional double-quoted argument (`\"` and `\\` are escapes
inside quotes; any other backslash is literal, so a Windows path survives either
spelling) and is byte-identical to `read_token` for unquoted input, so the
vendored corpus and every script written before quoting existed parse exactly as
before. The two producers — `decompile/script.rs (console_path)` and its mirror in
`scripts/decompile.py` — quote only a path that needs it, which keeps the emitted
script byte-identical for every path that works today, including for an older
`decomp_dbg` reached through `--decomp-dbg` (DIV-100).

The redirect's own write is fallible for the same reason. `decomp_dbg` re-syncs
the open redirect after every command
(`decompiler/crates/kuna-console/src/bin/decomp_dbg.rs (sync_redirect_file)`),
and the open both creates and TRUNCATES its target, so discarding the error is
how a mis-parsed path became silent data loss. A target that cannot be opened or
written is now reported on stderr, once per target — the CLI forwards that into
its failure report, so a write that did not happen is never mistaken for a
decompiler that produced nothing.

(kuna) **One decompile step, two surfaces.** Every front-end turns a function
into a `Funcdata` through the same driver-tier step
(`decompiler/crates/kuna-console/src/decompile_step.rs (decompile_one)`), which
wraps the engine drive
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs
(decompile_func_full_with_override_dyn)`) in the parts of the per-function
contract that are policy rather than pipeline. Today that is format-string
varargs typing (chapter [01](01-program-prep.md) §1.4), in two parts. The
shipped default (`formatstring static`) is a park-and-consume: the step hands
the FIRST drive the per-call-site prototype overrides the load-time resolver
already parked for this function on the architecture, which costs nothing beyond
installing them — but it means a function that has one may not adopt IR followed
before the park, because a prototype override is consumed at flow time. The
step then checks each parked override against that first drive, and withdraws
any the drive contradicts: a call that passes a different number of arguments
than the override declares, or a format argument that is not the resolved
string. The function is then driven once more without those overrides. Under
`formatstring full` the step also runs the loop the option began as: decompile
once, read the constant format strings off the lifted printf/scanf-family
`CALL`s, install the derived overrides and decompile a second time. Reading a
constant that way needs read-only propagation, so the step enables it for the
duration of the loop and restores the prior value. The caller supplies only the facts it has — the console its `map addr` /
`parse line` / `override` state, the whole-binary loop the function's DWARF
locals and the no-return flow prunes — through one seed struct, and both the
console `decompile` command
(`decompiler/crates/kuna-console/src/ifacedecomp.rs`, `IfcDecompile`) and the
whole-binary loop
(`decompiler/crates/kuna-console/src/project.rs (decompile_targets)`, behind
`decompile-all` / `decompile-project` / wasm) go through it. Duplicating the
step is a defect, not a variation: while the loop lived only in the console
command, `--option formatstring on` was a **silent no-op** on every whole-binary
surface even though `--mode aggressive` — and therefore `auto` under 500 KiB —
named it, so every benchmark number was measured on the weaker of the two. Making
both surfaces honour it then exposed what it costs: a caller whose call sites
yield an override is decompiled **twice**, which is +43% to +77% on a
printf-heavy whole binary (DIV-66). That cost is the reason the typing now
happens at load instead, and the reason `full` — the loop — remains a per-run
opt-in rather than the default.

The step's last drive checks raw caller reads (`kuna_callerreads.rs`,
chapter [04](04-calls-and-prototypes.md)): when the finished function returns
`void` and a direct caller reads one of its return registers after the call, the
step forces that return and drives the function once more, keeping the redo only
when it returns a value. Only the callee-first driver with a built call graph
delegates this question to its return settling pass. A batch that visits its
selection in ordinary order uses the same raw caller evidence as a single
function, even when the caller is outside the selection.

(kuna) **Surface defaults.** The drivers inject their defaults before the option
pass, from one shared table
(`decompiler/crates/kuna-cli/src/decompile_all.rs (driver_default_options)`), and
which bundle a surface takes is named at its one call site rather than inferred: `option listing on` (DIV-15 — without the Listing the
default-on no-return propagation is a structural no-op, and a stripped binary's
unnamed exit wrapper swallows every following function into its caller), and
`option funcstart_patterns on` plus `option aif on` for non-x86-64 objects only
(DIV-20 — the prologue-pattern pass and the aggressive gap-walk are the primary
discovery sources where the x86-64 scan oracle does not apply).

The discovery bundle belongs to every surface, `kuna functions` included
(DIV-68). Discovery passes exist to add entries, so an inventory command that
declined them reported an entry set the whole-binary command contradicted —
`decompile-all` decompiled functions `functions` did not list. Because both
non-x86-64 passes read the Listing's code units and are inert without it, the
Listing is part of that bundle and not separable from it. The Listing-only
default remains the decompiling surfaces': on x86-64 it is measured entry-neutral,
so building it for enumeration would buy nothing and cost a whole-program decode.
Every injection yields to an explicit caller option — the driver skips it whenever
the caller (or the resolved preset) names that option at all — and none of them
touches the engine default or the console/datatest surfaces.

Single-function `kuna decompile` reads the same table, and that is why the table
is shared rather than duplicated: it builds a `decomp_dbg` script instead of
loading in-process, so it applies the pairs as `option` lines ahead of
`read symbols` (`decompiler/crates/kuna-cli/src/decompile/script.rs (build_script_for_input)`).
What it does differently is *when*. It injects the Listing up front and holds the
discovery half back for a **second attempt**, made only when the console answers
a by-name selection with `no function matches`.

The gap that forced this: on a non-x86-64 image `kuna functions` listed, and
`kuna decompile-all` decompiled, entries that exist only because
`funcstart_patterns` found them, while `kuna decompile <that generated name>`
answered that no such function exists. kuna printed a name it would not then
accept, which is worse than not finding the function at all — an agent cannot
tell a name it mistyped from a name the tool minted. It hid behind the mode
policy, since `auto` resolves to `aggressive` under 500 KiB and that preset names
all three options itself, so it surfaced only above the size threshold or under
an explicit `--mode reliable`.

The retry rather than plain alignment, because the bundle is not free. It changes
the ENTRY SET, and not every entry it adds is real: on i386 and PPC64 the
prologue matcher seeds a start a few bytes inside a function it already knew
(PPC64 ELFv2's local entry point sits 8 bytes past the global one), and
`funcboundflow` truncates the outer function's flow at that seed, so a
`__do_global_ctors_aux` that decompiles to a loop becomes an empty husk. A
whole-binary surface takes that trade knowingly — its inventory has to contain
everything it will decompile, and the husk is a discovery defect to fix at the
analyzer tier, not a reason to under-enumerate. A caller who has already named
one function gains nothing from the wider inventory unless the name is not there,
which is exactly the condition the retry tests. So the first attempt is the
script this surface has always emitted, and only a MISS — not an ambiguity, not a
load failure, not a pipeline abort, and never an `--addr` selector — buys the
second one.

(kuna) **The watchdog.** `decompile-all --max-fn-seconds N` (`0` disables) is
driver policy, not a phase-model option. An unfiltered whole-binary run in the
resolved `fast` preset defaults to 10 seconds per function. Native selected
runs and other presets retain 120 seconds, and an explicit value always wins.
The WASM front-end arms the same 10-second budget only for fast whole-binary
`decompile` and `project` commands; its other commands remain unbudgeted. The
driver sets the budget on the
architecture (`decompiler/crates/kuna-cli/src/decompile_all.rs
(decompile_all)`), which the drive arms as a wall-clock deadline covering
flow-follow, the jump-table sub-pipeline, and the action pipeline
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs
(decompile_func_full_with_override_dyn)`). The deadline is probed cooperatively —
at every group/sub-action boundary and repeat gate
(`decompiler/crates/kuna-decomp/src/infra/action.rs (ActionGroup::apply,
Action::perform, ActionRestartGroup::apply)`), every 1024 op-visits inside the
rule-pool loop (`decompiler/crates/kuna-decomp/src/infra/action.rs
(POOL_DEADLINE_STRIDE)`), at the heritage loop
(`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs`), before each
range heritage's guard placement visits and before each
address the written-slot guard guards, every 256 new values a pointer walk of
`stackstoreguard` visits, every 64 steps of a variable-merging pass
(`decompiler/crates/kuna-decomp/src/p6_variables/merge.rs (Merge::budget)`,
chapter 06), every 1024 seeds the implied-variable walk visits
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(MARK_IMPLIED_PROBE_STRIDE)`), every 256 Varnodes the dead-code sweep visits
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(SWEEP_DEADLINE_STRIDE)`: destroying a dead operation unlinks it from each
input's reader list, which is linear in that list, so a function whose dead
operations all read one Varnode sweeps in quadratic time and the sweep stops
where the budget ends, leaving the rest of the dead operations in place),
before each region attempt of region identification (chapter
07), before each call-argument trial `ActionActiveParam` scores and every 256
steps of the trial's use walks (chapter 04), and again after the final layout checks: the drive
publishes its deadline to
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (deadline_passed)`,
so a walk inside one pass gives up rather than run past it. Flow-time
jump-table recovery probes it too, before and after each table's attempt and
after its basic and default-path models (`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs
(FlowInfo::recover_jump_tables)`, `decompiler/crates/kuna-decomp/src/p2_lift/jumptable.rs
(JumpTable::recover_model)`); a table reached past the deadline is not attempted
and its indirect jump is truncated as an unrecovered one. Inside a model, every
loop over the values of the switch variable (building the address table,
checking its rows against the guards, labelling them) advances through
`decompiler/crates/kuna-decomp/src/p2_lift/jumptable.rs (walk_within_budget)`,
which fails the walk once a probe sees the budget spent, so a table of any
length the `jumptablemax` ceiling admits ends with its drive instead of after
its last row. On expiry the
containers stop scheduling work and unwind; the driver converts that into the
function's `error` record (a pass panic after the deadline passed reports the
same budget error) and the batch continues. The record names where the budget
ran out: the first probe to see the expiry records its site
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (note_budget_site)`)
and later ones leave it, so the site is the innermost polled loop that was
running when the deadline passed — an action (a rule pool adds the rule that
applied most since the function's reset, `decompiler/crates/kuna-decomp/src/infra/action.rs
(ActionPool::budget_site)`), heritage, variable merging, region identification,
region structuring, `action activeparam`'s trial scoring, a
store-reachability walk or a jump-table step (`jump-table value walk` for
the loop over a table's values). A walk that recurses too often
to read the clock at each step probes through
`decompile_drive.rs (budget_probe)`. The inline counter calls the clock and
memory check every 256th probe. Once it sees the budget spent, each probe
answers at once for the rest of the drive. The loop driving the walk names
the site. While a flow-time table is being recovered
(`decompile_drive.rs (JumpTableScope)`) a site from inside that recovery — an
action of the reduced `jumptable` pipeline, say — is suffixed with the indirect
jump's address. Each drive starts with no site and restores the enclosing
drive's on exit. A memory-limit trip keeps its unsuffixed message. `kuna
decompile` passes the same budget to `decomp_dbg` (`--max-fn-seconds N`,
default 120 like its `--json` face, `0` none), which sets it process-wide
(`decompile_drive.rs (set_default_fn_budget_secs)`) for every drive whose
architecture carries none. The flow `load function` / `load addr` follow before
any drive, which the next `decompile` adopts, is held to the same budget and
memory limit (`decompile_drive.rs (build_and_follow_flow_within_budget)`): a
follow still running when either runs out fails the load with that one's
error, whose site is `flow following` unless a probe inside the follow (a
jump-table step) named one, which `kuna decompile` reports as the function's failure, so a
truncated IR is never adopted, and the drive that adopts a completed one arms
its own, measuring from where the follow left the resident set. Its clock is
charged for the follow: the IR carries how long the follow took
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (Funcdata::flow_spent)`)
and the adopting drive's deadline is that much nearer, so `kuna decompile`'s
budget bounds the follow and the analysis together, as a `decompile-all`
drive's does. A `decompile` that rebuilds the flow instead (a console fact
between the two commands, `formatstring full`) follows it again inside its
own drive and is not charged for the load's follow. When the adopting drive
stops at its budget or memory limit,
the console keeps for `print C`'s failure shell a function it builds without
following the flow again (`decompile_drive.rs (budget_stop_shell)`): that
follow, every jump-table recovery included, would run past the limit that
stopped the drive, and the shell prints nothing it adds. A later command that
reads the IR — `print raw` and the `region` commands, which `kuna decompile
--raw` / `--regions` run — follows it then, unbudgeted, so it prints the raw
p-code and regions it printed when the stop followed again at once
(`decompiler/crates/kuna-console/src/ifacedecomp.rs
(IfaceDecompData::follow_stopped_flow)`). The follow
recovers every jump table, and a jump table's sub-pipeline heritages
everything flow has reached, so in a huge function the follow is where the
memory goes.
`--max-fn-memory MiB` arms the
same probes with a memory limit
(`decompiler/crates/kuna-decomp/src/infra/kuna_fnmemory.rs`): the driver sets
it process-wide, each drive reads the resident set it starts from (first
releasing free heap pages with glibc `malloc_trim` and reading again when the
process holds 16 MiB more than the last release left,
`kuna_fnmemory.rs (settle)`), and
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (budget_spent)` —
the one test every probe makes — also asks, reading the resident set at most
every 50 ms, whether the process is over the limit and the drive itself has
added at least 64 MiB (`kuna_fnmemory.rs (trips)`), so what the batch built
up before a function began cannot stop it. What a function leaves behind for
the rest of the run should be its result and the facts later functions read,
not its working state: a `Funcdata` releases on drop the fspec-space entries
its call specs registered under their process-unique handles
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (Funcdata::drop)`),
which were otherwise kept for every call site of every function; an inlined
callee's handles pass to the function it is inlined into, whose cloned call
ops still name them
(`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (FlowInfo::inline_flow)`), and the
per-callee summaries a run caches are stored compactly (04, `kuna_calleedeadarg.rs`).
The allocator keeps a function's freed working memory resident, so without
a release a batch would start every later function at the high-water of the
largest one before it, and the pages a function cannot reuse would count as
its growth. With no explicit limit (the cgroup default, or none) the drive
start releases them once the process holds 64 MiB more than the last release
left, at most one part in 32 of the time since the last release
(`kuna_fnmemory.rs (release_due)`), which also returns them to the rest of
the machine. A rule object outlives the function it ran on, so
`RuleMultiCollapse` cuts its witness table back at each reset (03). The
callee-first driver holds every result until its last round has run: it
writes each one, in a `--jobs` worker's result record, to an anonymous
temporary file and reads it back when a round or the final document needs it
(`decompiler/crates/kuna-cli/src/decompile_all/result_store.rs (ResultStore)`),
falling back to the encoded record in memory when the file cannot be made or
written; after a failed write the file is only read, so the records already
on it stay readable.
It also drops the call graph, and with it the reference index, before its
first decompile and returns the freed pages: only the plan and the callback
park read the graph, and the park's answers about the targets are taken up
front (`decompiler/crates/kuna-cli/src/callgraph.rs (CallGraph::callback_refs)`).
On serde-hkx's `hkxc.exe` that is 242 of the 312 MiB of heap the first
function started with, leaving about what a `--jobs` worker starts with.
The `decompile-all --json` document is written to stdout a record at a time
(`decompiler/crates/kuna-cli/src/decompile_all.rs (write_selected_json)`), so
neither it nor the value tree it is rendered from is held whole beside the
results; built whole, the two took about four times the document's size at
the end of the run. The release at a drive's start uses glibc's `malloc_trim`
and happens only on Linux with glibc; elsewhere the drive starts from the
resident set the allocator left. A driver whose drives run on many threads of
one heap at once turns the start release off
(`kuna_fnmemory.rs (set_release_before_drives)`): the JVM engine's front end
does (chapter 11), since there each release trims every thread's heap while
the others allocate and the resident set it lowers is not the drive's own.
The native drivers never call it.
A drive armed only by the limit
gets a deadline a year out so the probes run. The trip holds for the rest of
the drive, the function's `error` names the limit, and the drive releases free
heap pages on the way out. Without the flag, a process under a finite cgroup
v2 `memory.max` takes the cgroup default instead
(`kuna_fnmemory.rs (use_cgroup_default)`): the serial run, every `--jobs`
worker (the parent passes a value only when one was given) and `decomp_dbg`
(`--max-fn-memory cgroup`). It budgets the container, not the process. With
a margin of max(512 MiB, 10% of the cap), a drive trips once some capped
cgroup on the path to the root holds more than its cap less the margin,
counting `memory.current` without the file-backed LRU pages reclaim can drop
(`decompiler/crates/kuna-decomp/src/infra/kuna_hostmem.rs
(unreclaimable_bytes)`), AND the drive has itself grown by that cgroup's
floor: the margin, or half the room the cap left the process when the drive
started if that is less, and never under 64 MiB (`kuna_fnmemory.rs
(cgroup_trips)`). The room term is what keeps a runaway under a small cap
from reaching the cap before the floor. The cgroup files are read only on a
sample that finds the drive grown that much. A fixed per-process share of
the cap would stop functions the container could have held while the other
workers were small; the shared
budget stops only a function that has grown by the floor while the container
is inside its margin. Inside that band the stop is a judgment: a function
that grew by the floor while other workers filled the container can be
stopped although it would have fit, and which one it is varies from run to
run, but each such stop usually replaces a worker the kernel would have
killed outright. A run outside a capped cgroup has no default. The resident set
is `kuna_hostmem.rs (resident_bytes)`: `VmRSS` on Linux, on Windows the
larger of the working set and the private commit, and on macOS the physical
footprint (`proc_pid_rusage`'s `ri_phys_footprint`), which, unlike the resident
size, drops when the allocator marks freed pages reusable, so a function is not
charged for the freed transients of the one before it although macOS has no
`malloc_trim`; a platform that reports no resident set refuses a non-zero
limit. Printing the function counts
against the same budget: the drive hands back what is left of its deadline
with the function (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::render_budget)`), and whoever renders it publishes that, counted
from when rendering starts, as the deadline the probes read
(`decompile_drive.rs (RenderBudget)`): the batch render and its variable
extraction (`decompiler/crates/kuna-console/src/project.rs (decompile_pulled)`)
and the console's `print C`. The printer probes before each statement of a
basic block and every 256 Varnodes of its local declarations
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs
(PrintC::emit_basic_block_ops, PrintC::emit_local_var_decls)`) and stops
printing once it has passed; the batch probes again after the C text and
after the variable extraction. A render past the budget never reaches the
output: the function's `error` (or the console command's error, which
`kuna decompile` reports as `decompilation failed for <fn> in <binary>:`
followed by it) is the budget message naming `rendering C` or `extracting
variables`. A function
whose drive and rendering complete before expiry is byte-identical with or
without a budget, and the console/parity paths set one only through
`decomp_dbg --max-fn-seconds`. It is not a hard wall around discovery,
unprobed SLEIGH work, assembly/JSON construction, total project time, or
memory.

(kuna) **Synthesized structures across a batch.** With `structsynth` on, a
function decompiled later can measure more of a record that an earlier one has
already named. The layout ledger then mints the larger layout beside the older
one instead of widening it (chapter [05](05-types.md) §5.2, struct synthesis).
After an eager batch (`decompile_targets` behind `decompile-all`,
`decompile_export_targets` behind a non-stream `decompile-project`),
`decompiler/crates/kuna-console/src/project.rs (converge_synthesized_structs)`
asks the ledger which names have been superseded and decompiles again, once,
exactly the results that spell one. The default callee-first order
(`protoorder`, chapter [04](04-calls-and-prototypes.md)) runs the same sweep at
its end, in its own plan order
(`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs (converge_callee_first)`),
and within a budget: a redo costs what the function's first decompile cost, so
the redos are admitted shortest first, charged the lines each first body
printed, up to 5% of what the whole first pass printed or 2,000 lines,
whichever is more
(`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs (STRUCT_SWEEP_BUDGET_PCT)`),
and a body of at most 32 lines is always admitted. A function the budget does
not reach keeps its first body, whose superseded structure is still defined and
still answers for it. Every other binary measured redoes under 2,000 lines, so
the budget reaches only outliers: an AutoIt-compiled 1.2 MB image names
superseded `this` records in 37 bodies of about 1,500 lines, the interior
entries of one interpreter routine, and redoing them took a fifth of its run.

(kuna) **A result read from a `void` function.** After each function of the
callee-first plan, the driver decompiles again every function recovered `void`
whose result a caller reads
(`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs (VoidReads::settle)`), each
told the storage its callers read, in plan order, together with each reader of
a function whose recovered return a redo changed, each function whose float
return a reader keeps as another type, and each redone function left returning
a register a call only clobbers, for up to ten rounds, since a redone
wrapper reads its own callee's result. The recording hook is the one
that states `callrettype`'s return
(`decompiler/crates/kuna-console/src/project.rs (decompile_pulled)`), and the
recovery is chapter [04](04-calls-and-prototypes.md)'s. A redo that fails keeps
the first body. The worker pool, which has no callee-first order, does not run
it.

(kuna) Which `struct_N` a layout becomes is decided by the order the program is
visited in, so the whole-program surfaces that keep a ledger take the SAME
order. `decompile-project` asks
`decompiler/crates/kuna-cli/src/decompile_all.rs (callee_first_decision)` the
question `decompile-all` asks and runs the same loop with the export's own
per-function options
(`decompiler/crates/kuna-console/src/project.rs (export_options)`), so a name in
the exported header is the record `decompile-all` means by it. Without that the
two disagreed wherever the orders diverged -- on coreutils `du` -O2, 29 of 30
synthesized names -- and nothing on either surface said so. A streamed export
writes each body as it finishes and cannot buffer a plan, so it keeps the
address-order schedule and says on stderr that the option does not reach it; the
browser front-end's `project` export calls the eager batch directly
(`decompiler/crates/kuna-wasm/src/lib.rs`) and keeps that schedule too, since the
plan is a `kuna-cli` driver. If a redo fails where the first pass
succeeded, for example because it ran past a watchdog budget that the first pass
fit in, the first body is kept. That body still names a structure that is
defined. The streamed export has already written its bodies before any name can
be superseded, so it runs no sweep. On both paths the header declares only what
the document names. `build_header` passes the type block through
`prune_unreferenced_synth_types`, which keeps a synthesized `struct_<digits>`
definition only when a prototype, a body, an exported variable row or a field of
another kept definition names it. The test reads names and never needs a body,
so it also holds for streamed records, whose `code` is already `None` by the
time the header is built. It reads the document once: every result's text and
every kept definition's members are split into identifiers and looked up among
the minted names, so its cost follows the text rather than the text times the
number of minted names, which no longer has a cap. The sweep's own scan for
results naming a superseded structure hashes those names once in the same way
(`project.rs (TypeNames)`).

(kuna) **The worker pool.** The per-function loop is ~96% of a whole-binary run's
wall clock, and the engine is structurally single-threaded: a `Funcdata` holds
`Rc<ArchContext>` and the flow environment a raw `*const Architecture`, so nothing
in the pipeline is `Send`. `--jobs N` on `decompile-all`, `decompile-project` and
`decompile-graph` therefore fans the loop out over **processes**, re-executing the
`kuna` binary itself (`decompiler/crates/kuna-cli/src/jobs.rs`) in a hidden worker
mode. `--jobs 1` is the default and is the in-process loop above, unchanged; the
console and parity paths never see a pool.

The record codec is isolated in `decompiler/crates/kuna-cli/src/jobs/wire.rs`;
it does not own worker processes or scheduling. Chunk specifications and result
frames retain their existing version markers, little-endian fields and field
order. A worker flushes each completed function's result, and the parent keeps
every complete frame before a truncated tail. Wire counts reserve no more
storage than the remaining bytes can justify. Literal-byte tests pin both
formats independently of their decoders.

Worker-result reconciliation indexes produced records by byte address and
then walks the requested targets in order. The last produced record for an
address wins, and each stored record is consumed once; missing records become
errors without moving neighboring results. Lookup-table iteration cannot
determine output order.

Scratch storage is owned by `decompiler/crates/kuna-cli/src/jobs/scratch.rs`.
The session holds a temporary-directory guard through inventory, worker and
result handling, so normal return, errors and unwinding all release its files.
Directory creation is exclusive and requests private Unix permissions before
any content is written; the final mode remains 0700 regardless of umask. Missing
temporary parents are still created. The pool holds an exclusive `owner.lock`
file lock until its guard drops. That marker is published by renaming an already
locked temporary file, so a concurrent sweep cannot mistake an owner still being
initialized for an abandoned run. A sweep removes only versioned directories
whose published owner marker it can lock without waiting; an inaccessible marker
or lock error leaves the directory intact. Process IDs and ages do not prove
abandonment across PID namespaces sharing the same temporary directory. When
the temporary filesystem cannot lock files, the pool runs without a marker, so
its directory is never a sweep candidate.

Names use `kuna-jobs-v2-<pid>-<suffix>` so older PID-based sweepers do not recognize
them as cleanup candidates. The PID remains diagnostic. Legacy and unmarked
directories are left alone because their ownership cannot be proved. Normal guard
cleanup and the workers' parent-pipe cleanup still release their own directories.

Synthesized-structure reconciliation is owned by
`decompiler/crates/kuna-cli/src/jobs/synth.rs`. It keeps the first-pass and sweep
caches, replay plans, compatible renames and serial fallback together. The pool
hands it the recorded run and receives the final worker kind and optional table;
worker lifetime, chunk scheduling and record serialization remain separate.

The pool is driver policy, and its contract is that it cannot be observed in the
output. Work is planned longest-first into equal-work chunks and handed out
dynamically, which is deliberately not output order; every target owns a slot
index and results are filed positionally, so the merged document is identical to
`--jobs 1` whatever order the workers finish in. On `decompile-all` that is
`--jobs 1 --option protoorder off`: the serial default decompiles callees first
(chapter [04](04-calls-and-prototypes.md)) and a worker cannot see another
worker's callees, so a pool never takes that order and says so on stderr before
it starts. `decompile-project` takes the order serially and reports the same
serial run; `decompile-graph` does not, so there the serial run is the plain
one. What the pool cannot make
identical is the emission the engine already makes depend on decompile history:
a handful of type and symbol decisions are first-toucher-wins inside one
process's database, so they follow the SET of functions that process decompiled,
and sharding changes that set. Measured at 2 records in 32,777 on an 18 MB PE,
both a two-byte string constant rendering as `"BM"` rather than the UTF-16
`"䵂"`; narrowing a serial run to one of those functions flips it the same way,
so the dependence is the engine's and not the pool's.

The synthesized structures of `structsynth` are the same kind of state at a
larger scale, and the pool reproduces it instead of living with it. The serial
run names each `struct_N` in decompile order, every ledger lookup reading what
the functions before it minted, and then decompiles once more the functions that
name a structure a later, larger one superseded. A worker left to itself would
number its own structures. What a function ASKS the ledger, though, does not
depend on what it is answered: the evidence is collected before anything is
installed, and a field takes the type an access carried. So the first pool's
workers record every lookup and what their own ledger answered
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(SynthRequest)`), and the parent, which decompiles nothing, replays the lookups
in target order through the ledger's own decision
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(Replay)`). The replay yields every answer, every mint, the superseded set and
the answers the convergence sweep's lookups will get.

Most functions need nothing more. A function whose own worker answered each
lookup with a structure that has exactly the members of the serial answer's --
it minted what it measured, and so did the serial run under another number --
printed the serial text with other numbers, so the parent renames the
identifiers in its C, prototype, variable types and type definitions
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(renaming)`). The renaming is refused when an answer's members differ, when two
names would become one, or when the text spells a structure name the renaming
does not cover or spells one inside a string or character literal
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(rename_identifiers)`), and when a name it covers is a symbol's rather than a
type's -- nothing kuna names spells a `struct_N`, but a binary's own symbols
could. On `tar` O2, 100 of the 106 functions that synthesize
are renamed. The rest are decompiled a second time by the same workers, each of
which first destroys the structures it minted itself, and every type built on
one (`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(forget_minted)`), mints the replayed structures in the serial order
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(install_table)`) and answers each lookup with its replayed name; a function the
sweep will decide differently is renamed onto its sweep answers or goes out
twice in that pool, and the parent applies the sweep on the first-pass text
exactly as the serial batch does (`decompiler/crates/kuna-cli/src/jobs/synth.rs (name_structs_serially)`). The second
decompile records its lookups as well, and they have to be the first ones,
repeats aside. A decompile can ask one question twice (a restarted pass measures
the same layout again), whether it does follows the process's history, and a
forced worker answers a repeat as it answered the first asking
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(distinct)`), so the replay also requires every question to get the same answer
at the end of its function as when it was first asked. A function whose first
answers do change what it asks next is the real exception: its questions up to
the first difference were answered as the serial run answers them, so the parent
takes the corrected record, replays again and renames or decompiles only the
functions whose answers moved.

Replay cache checks borrow the answer names and current definitions instead of
constructing temporary owned keys. A match requires equal answer count, absent
answer positions, names and full definitions; a held name with no minted
definition differs from a newly minted name. Owned keys remain attached to
retained results across replay rounds. Each retained first-pass result also
owns its rename provenance, so replacement and invalidation update the result
and its reported rename count together. The cache stays sparse over functions
that asked the ledger; sweep results remain separate from first-pass results.
Each plan owns its temporary replay. After deriving the answers, superseded
names and ordered worker message, the plan consumes the replay's minted table
into its name lookup instead of copying names and field recipes. Replay rounds
still start from a fresh clone of the same base ledger.

A structure can travel only if another process can rebuild every field type,
and a named type counts only if the worker's load created it
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(AtLoad)`): `pebnames` creates `PEB` and `TEB` the first time a function reads
them, so one worker holds them and another does not. The unnamed unknown
placeholder a Varnode starts with is held by no factory and is rebuilt as itself
(chapter [05](05-types.md)). When such a field would
have to travel, when the questions do not settle in four rounds, when a repeated
question could be answered differently, or when a second decompile fails where
the first did not (a dead worker, a table it could not install), the functions
that asked are decompiled again in target order by one worker that runs the
ledger and the sweep itself, which is the serial computation restricted to the
only functions that take part in it, and stderr says so. Only a function the
watchdog or a worker failure cut short in the first pool is exempt from the
checks, since it asks a different number of questions on every run.

A `decompile-project` header is rendered by the workers
(`decompiler/crates/kuna-cli/src/jobs/type_blocks.rs (merge_type_definitions)`). The workers that hold the replayed structures
render their block in full; when no function was decompiled again, every idle
worker installs them before it retires
(`decompiler/crates/kuna-cli/src/jobs.rs (install_on_idle_workers)`). Every
other worker, including every worker the one-worker path did not use, renders
its block without the structures it minted or installed, so the types its own
functions interned (a `TEB` read by a function that synthesizes nothing) still
reach the header. A block that holds every definition any block holds is the
serial answer and is emitted as is; otherwise the parent warns and emits the
union. The merger parses each block once and borrows complete definition spans
from canonical printer text. Membership and subset checks do not determine
emission order: the first containing block wins, or definitions are appended in
block/item order. CRLF and missing-final-newline input retain the earlier
normalization for comparison and appended items; a selected whole block, and
the first block of a union, remain byte-for-byte as supplied.
Across thirty-two binaries (seventeen projects at O0, O2 and
O2-noinline, stripped and with DWARF, an ARM firmware ELF and two PEs) at
`--jobs 2` and `--jobs 4`, `decompile-all` (text and `--json`),
`decompile-graph` and every `decompile-project` artifact are byte-identical to
the serial run, with 788 of the 852 functions that synthesize renamed at
`--jobs 4`, 93 decompiled again and none sent to the one-worker path; a third
pass that forces every one of them to decompile again lands on the same
documents. (On `decompile-all` the serial side of that comparison is
`--option protoorder off`, above.) What a pool cannot repair is a header type
it never touches: `dash` with DWARF still places one debug-info structure in
one of two spots from one serial run to the next, since the type tree orders it
by an address. `decompile-project --stream` writes each body as
it lands and runs no sweep, so its workers still run with `structsynth off` and
say so
(`decompiler/crates/kuna-cli/src/jobs.rs (structsynth_shard_note)`). The parent resolves the concrete
`--mode`, every `--option` and the watchdog budget once and passes them to every
worker, so a shard cannot resolve a different policy just because the run was
sharded. `--assert` and `--raw-image` are refused with a pool: assertion outcomes
are per-load state a merge cannot reconstruct, and a raw image's entry seeds are
its load.

A worker's load is the expensive half of it — 17 s and 469 MB on an 18 MB PE, next
to ~70 ms for the average function — so a worker is started once and then serves
chunk after chunk down a pipe until the plan is empty, and is recycled only when
the functions it has decompiled reach a ceiling. That ceiling bounds an allocator
arena rather than a leak: per-function transients are freed, but a process keeps
their high-water mark, so only a fresh worker returns to the memory floor. A
worker also skips the whole-binary discovery the parent has already run
(`fast_funcdisc`), because that discovery is most of the load; its *product* is
what `FlowInfo::queryCall` reads, so the parent hands its canonical inventory
over instead, replayed through the loader-symbol seam
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::seed_function_inventory)`).
The seeding is strictly additive — an address this load already resolves, or a name
it already carries, is left alone — because a name is installed into the scope its
`::` path names, and replacing one buries a name the worker derived correctly.
The ARM frame recovery (`armframes`) is the other half of a stripped A32 load, and
its decisions shape more than the inventory: the final Listing it builds also
decides decode modes, no-return facts and call returns. The parent therefore writes
the recovery's outcome next to the inventory: the final frame roots, code-pointer
and AIF entries, and the prior entries it retained. A worker replays that record
and builds only the final Listing from it, which is the parent's Listing because
every discarded round ran in a rolled-back decode context
(`decompiler/crates/kuna-cli/src/decompile_all.rs (replay_worker_arm_frames)`).
`--jobs-full-load` restores the parent's exact load in every worker.

The pool's width is fixed after the parent's load, the only point at which the
parent knows what a load costs (`decompiler/crates/kuna-cli/src/jobs.rs
(affordable_jobs)`). A worker is priced at a quarter of the parent's peak
resident set, less what its decode lanes added (256 MiB at least; the whole
peak under `--jobs-full-load`), and the pool may take two thirds of the memory a
new process could still take
(`decompiler/crates/kuna-decomp/src/infra/kuna_hostmem.rs (available)`). On
Linux that is `MemAvailable`, or the headroom of the cgroup v2 hierarchy the
process runs in when that is smaller: each cgroup on the path to the root with
a finite `memory.max` leaves that cap less its `memory.current` without the
file-backed LRU pages reclaim can drop, and the smallest such headroom bounds
the pool (`kuna_hostmem.rs (headroom_from)`), because a container's cap kills a
worker long before the host runs short. On Windows it is the smaller of the
free physical memory and the commit still available under the commit limit,
and the parent's cost is the larger of its peak working set and its peak
commit: Windows refuses an allocation past the commit limit rather than
overcommitting, and the worker aborts. On macOS it is the physical memory times
the percentage the memory status reports free, and the cost is `ru_maxrss`.
`--jobs auto` comes down to what fits and names the bound it hit; an explicit
`--jobs N` is kept and warned about. Where neither number is known, `auto` is
the core count.

Progress is written to stderr. Its ETA is withheld until each worker has completed
its first chunk and then uses only the rate measured after that point, so every
one-time worker load remains in elapsed time without being charged again to each
remaining function.

A pool is also the first arrangement that can enforce the watchdog for real. The
in-process deadline above is cooperative, so a function wedged where nothing probes
it runs straight through; the parent, which is not the stuck process, kills a
worker that has produced no record for well past the budget and records the
function it was running as `error`. The same budget is a wall clock, so a
function that finished just inside it serially can miss it under N-way contention;
the run counts those and says so, as it counts the functions lost to a worker that
died. Cancellation runs the other way: each worker's stdin is a pipe whose only
write end its parent holds, so end of pipe means the parent is gone by any route
including SIGKILL, and the worker removes the pool's scratch directory and exits
rather than running on reparented to init.

Progress is the result file growing, so a worker that holds its records back has
to show progress some other way. The one-worker structsynth path does: it
delivers its ordered chunk only after its own convergence sweep has run, and that
chunk is every function that synthesized (8,991 of dxcompiler.dll's 37,204). Its
silence used to look exactly like a wedged function. The parent killed the worker
after four budgets plus a load, blamed the chunk's first function (a 144-byte one
that decompiles in 2 ms), and re-ran the rest one function per chunk, which
undoes the ordering the path exists for. So that worker writes a begin frame as
it starts each function, in the pass and in the sweep. The frame carries the
function's chunk position and is not a record
(`decompiler/crates/kuna-cli/src/jobs/wire.rs (ResultWriter::begin)`). The stall
window then measures one function, as it does for any streaming worker. If the
worker dies anyway, the last frame names the function it was on, and only that
function is the suspect.

A worker that dies — a panic no per-function guard catches, an OOM kill, a
signal, or that stall kill — costs the function it was running and nothing else.
A worker decompiles its chunk in spec order and flushes one record per function,
so the records it leaves are a prefix: the first target without one is the
function it was on, and every later target never started. The holding worker
leaves no records, so the function it was on is the one its last begin frame
names, and every other target counts as never started. Before it takes more
work, the thread that served the chunk re-runs each of those targets once as a
chunk of its own (`decompiler/crates/kuna-cli/src/jobs.rs (retry_order)`): the
function that was running goes first, onto the fresh worker the thread starts
next, so the `error` record it ends with is what it does alone, and the targets
that never started follow. A worker that died before opening its chunk (the
result file it creates just before its first target is what tells) ran none of
it, and every target of the chunk is re-run the same way, whether it died
between chunks or in its own program load. A load death used to forfeit the
whole chunk unretried, on the theory that every re-run would repeat it, but the
parent has already completed that load on the same binary, and the deaths that
actually occur there are the machine's: a pool's memory peaks while its workers
load at once, and an allocation refused then aborts the worker, which Windows
reports as `0xc0000409` (the shape of issue #1039's report: 188 functions of a
17,837-function export lost to that exit code, each of which decompiled on its
own). A load that fails every
time is bounded by the pool-wide check below instead, as a re-run that could not
start counts against it. Two failures are not re-run, each because a re-run would
repeat a cost no single target caused or one already paid. A function the stall
watchdog killed has already run four times past its budget, and the in-process
watchdog's verdict on such a function is final too. And a chunk no worker ran,
because its spec could not be written or no worker could be spawned, failed for a
reason no target has. A re-run is never itself re-run. The cost is one extra worker load for every
function that fails again on its own, since its crash takes the re-run's worker
with it, and the stopping rules only cap that cost where re-running is futile.
Chunks are cut from a size-sorted order and functions that crash alike sit side
by side, so the targets that never started are re-run in bit-reversed order
(`decompiler/crates/kuna-cli/src/jobs.rs (spread)`): every prefix of that order
samples the whole chunk, and a run of neighbouring crashers cannot look like a
chunk full of them (its weakest pattern is a crasher at every other place, since
the first half of the order is the even offsets). A function that stalls when
re-run costs one stall window and the chunk carries on, as a stall in a planned
chunk costs one function. A chunk stops re-running, and its remaining targets
keep their record with `; not re-run: <why>` appended, at the first re-run that
cannot reach its target (no worker spawns, or the fresh one dies before opening
its chunk), once two of its re-runs have stalled, which caps its extra stall
windows at two, or once eight of those targets have failed again and outnumber
the ones recovered (`decompiler/crates/kuna-cli/src/jobs.rs (ChunkReruns)`); the
function that was running only counts toward the stalls, since it is expected to
crash again. And a pool-wide check (`decompiler/crates/kuna-cli/src/jobs.rs
(RetryGate)`), asked each time a re-run would start, holds it back while sixteen
or more re-runs have failed or could not start and they outnumber every record
the workers
delivered, planned or re-run: workers that die on everything deliver nothing and
so pay a bounded number of extra loads, and since a held-back re-run cannot
fail, a run whose workers mostly work catches up and resumes re-running, even
after a burst of crashes among the large functions the planner runs first.
Re-runs stay on the thread whose worker died.
That keeps termination structural — a thread re-runs at most the targets of the
chunk it holds and never waits on another thread — and costs no parallelism,
because that chunk was that thread's serial work to begin with. Every target
still reaches the result sink exactly once, which the positional merge and the
streamed writer below both depend on, and the closing warning reports what the
re-runs recovered separately from what is still lost.

(kuna) **The streamed export.** `decompile-project --stream`
(`decompiler/crates/kuna-cli/src/project_stream.rs`) is the same pool and the
same per-function loop with the opposite contract. It is driver policy too — a
flag rather than a `phases.toml` row, and off by default — and it exists
because the non-stream contract has a cost the pool cannot pay down: a document
that only exists when it is complete makes the whole run dead time for whoever
is waiting on it, which on a 147 MB image is about twenty-one minutes (1,248 s)
at `--jobs 14` before the first line of C. A streamed run writes the folder as it
goes and starts from the entry point, so availability rather than a reproducible
file order is what it optimizes.

That inverts the two things the pool paragraph above rests on. First, the static
plan is replaced by a **dynamic, result-steered scheduler**
(`decompiler/crates/kuna-cli/src/project_stream.rs (Scheduler)`), handed to the
same worker threads through the chunk-source seam
(`decompiler/crates/kuna-cli/src/jobs.rs (ChunkSource, run_pool_streaming)`)
that `run_pool`'s longest-first plan now also goes through: seeds (the image
entry point and `main`) first, then the frontier their results open up, then the
remaining targets in address order. The steering comes from the results
themselves because the alternative does not fit the budget — building the static
call graph on that image costs ~85 s, which is the wait the flag exists to
remove — so each finished function reports the entries it reaches
(`decompiler/crates/kuna-console/src/project.rs (FuncResult::callee_hints)`) and
the scheduler intersects them with the resolved target set. Those hints are a
**scheduling hint and not an edge model**: they are never serialized into any
artifact, they are not what `kuna decompile-graph` or `--reachable-from`
traverse — that is `decompiler/crates/kuna-cli/src/callgraph.rs
(CallGraph::callees_of)`, built from the reference index — and intersecting
rather than unioning is what keeps an `--addr`/`--functions` export from growing
callees it was not asked for. The seeds are pool chunks like any other, which is
what keeps one function from ending the export: a stack overflow aborts rather
than unwinding, so a seed decompiled in the parent took the whole run down with
it, where a seed decompiled in a worker costs its own record and nothing else.
That is paid for in the order. Nothing fills the frontier before the pool
starts, so at `--jobs N` the workers that do not draw the seeds spend the first
round on the address cursor and the seeds' neighbourhood lands later in the `.c`
than it did when the parent decompiled them; `--jobs 1`, which keeps the
breadth-first walk exactly, is the setting for a reader who wants the
neighbourhood first, and is also the one setting a dying function can still end.
Second, the contract is **deliberately observable**: the `.c` is in decompile order, and under `--jobs N` its
interleaving is worker completion order and is not reproducible. That is the
feature, not a leak — a reader gets the entry point's neighbourhood in seconds —
and it is paid for by `index.jsonl`, the append-only address-to-offset index
written after each block, which gives back the random access the address
ordering used to provide. The function set, the prototypes and the disassembly
are still what the same selection produces serially. The engine's own
first-toucher dependence rides along with the order, so a streamed run can
differ from a non-stream one in the same handful of bodies the pool already can,
at every job count including `--jobs 1`.

The arrangement is forced by the same `!Send` reality the pool works around, one
level in. Nothing derived from the program crosses a thread: the targets are
flattened to plain specs and the README's program facts snapshotted on the main
thread before the scope opens (`decompiler/crates/kuna-console/src/project.rs
(ReadmeFacts::snapshot)`), so what the pool thread sees is data. The **main
thread keeps the program** and runs the disassembly sweep on it, one resumable
step at a time (`decompiler/crates/kuna-console/src/project_stream.rs
(AsmSweep)`), which is also why the variable comments a non-stream `.asm` prints
under each label move to their own appended section: the sweep completes long
before the variables exist. A separate **writer thread owns every text
artifact** the results feed — the `.c`, the `.h`, `index.jsonl`, `README.md` and
the `.streaming` status file — and drives them off its own clock rather than off
the result stream, so a run whose functions land in bursts still reports at a
steady rate. At `--jobs 1` there is no pool thread and the main thread
alternates decompile batches with sweep steps instead, so a serial streamed run
starts producing C after its first function and still finishes its `.asm` early.

(kuna) **Where the sweep resumes.** Bytes that do not decode print as `db` lines up to
the next address an instruction can start at, or the next label, switch of instruction
set or section end if that comes first (`decompiler/crates/kuna-console/src/disasm.rs
(instruction_grid, resume_span)`): the language's `define alignment`, raised from two
to four where the context at the address selects the uncompressed encoding (`TMode`,
`ISA_MODE` or `vle` clear), or one word on a word-addressed raw image. Resuming one
byte later, which is right only on x86 and other unaligned languages, put every
AArch64 instruction after a data word off its address up to the next label. Data that
decodes across a switch of instruction set prints as `db` up to the switch only where
an ARM `$a` or `$t` mapping symbol marks it (`crosses_marked_switch`), because the
switches inferred for a stripped image can fall inside a real A32 instruction. `kuna
disassemble` uses the same step until it has decoded a row, and then the alignment its
rows share, with the same early ends. The sweep is still linear: data that happens to
decode prints as instructions, because the functions a run found are not proof that
the bytes between them are data.

(kuna) **A selected export's disassembly.** An export narrowed by `--functions` or
`--addr` has a `.c` of the selected functions only, so its `.asm` sweeps only the
code that `.c` came from, not every CODE section
(`decompiler/crates/kuna-console/src/kuna_asmscope.rs (selection_spans)`). For each
selected function that is its inventory extent, `[entry, entry + size)`, joined with
the bytes its decompile decoded (`FuncResult::ranges`, chapter
[01](01-program-prep.md), coverage). Neither is enough alone. The extent holds what
the flow does not decode, such as a switch table, a literal pool, or the padding to
the next entry, and it is all a failed decompile has. The ranges hold code the
extent misses: gcc's `.cold` blocks, which sit away from their function, and tails
that ARM soft-float helpers share. The union is merged where it touches and
clipped to the same CODE sections the whole-image sweep walks, so a selected `.asm`
never disassembles bytes a whole-image one would not. Each stretch is swept by the
same resumable walk (`project_stream.rs (AsmSweep::over)`) under a `code range`
line instead of a `code section` line, with only the selected functions labeled.
The data tail is cut down the same way. A whole-image tail labels every named global
in the image, which on an unstripped image is most of the file: 61 MB of the
`.asm` for four functions of `libLLVM-15.so.1`, whose code is 14 KB of it. A
selected tail keeps a named global only when the `.c` names it
(`kuna_asmscope.rs (referenced_names)`) or the swept code points into it
(`kuna_asmscope.rs (TailScope)`). The `.c` names a global the `.h` declares, or a
token of the C text, found the way the `dat_<hex>` labels already are. The code
points into a global when a `0x<hex>` constant in an operand of a swept
instruction falls inside it: that is the address a reader follows from the
disassembly, and it keeps the label of a string the C prints as a literal. The
globals a selected tail leaves out still bound a bare `dat_<hex>` label's dump, so
a label it prints reads as it does in a tail that keeps them all. A streamed
export gathers the names as each body is written, before it drops the text, and
the operands as its sweep runs.

A `dat_<hex>` suffix is a byte offset. The data tail matches names, bounds
dumps and reads bytes at that offset in the memory the name is in: the
default data space, or the one it carries (`dat_EXTMEM_200`). Only the displayed
address and the comparison with disassembly operands use the listing's
units. For example, a raw CP1600 store at word 4 names `dat_8` in C, and
its assembly data label is `dat_8:  ; 0x4`.

The selected code ranges exist only once the decompile has run, so a selected streamed export
sweeps during finalization instead of alongside the decompile. Its sweep is still
the non-stream one without the variable comments, and its `.streaming` reads `asm:
pending` until then. A whole-image export, streamed or not, is unchanged byte for
byte.

Owning every artifact also makes the writer the run's failure oracle. A write it
cannot complete means nothing a reader polls is advancing, so it records its own
error, publishes the `failed` status itself and raises a stop flag that the
serial pull closure and the scheduler both read: each producer finishes the
function or chunk it is on and stops, and the run reports the writer's error
rather than the closed channel its producers saw. What a failed run leaves behind
follows the same rule from the other end — until this run has truncated an
artifact of its own, the folder still describes the previous export, so a
failure before that point restores its `README.md` and leaves the status file as
the only trace. Progress writes are the exception in both directions: the status
file and the running README report on the export rather than being it, so a
failed rewrite of either warns and is retried on the next tick.

(kuna) **Progress without streaming.** `decompile-project --progress`
(`decompiler/crates/kuna-cli/src/project_stream/progress.rs`) keeps the half of
the streamed contract a pipeline polls — `.streaming` and a per-function feed —
and drops the incremental artifacts, which is what cost reproducibility. It does not
schedule or write anything itself: it runs the non-stream export
(`decompiler/crates/kuna-cli/src/decompile_project.rs (decompile_project,
ExportWatch)`) with an observer attached, so the static plan, the
structure-naming replay, the positional merge and the four artifacts are that
export's, byte for byte, and the folder is exactly as independent of the job
count as the non-stream export is. The observer is told about the load, the
resolved target set, every target's *first* result — from the pool's planned
first pass through `decompiler/crates/kuna-cli/src/jobs.rs (PoolWatch)`, a chunk
at a time, or from the serial and callee-first loops one function at a time
(`decompiler/crates/kuna-console/src/project.rs
(decompile_export_targets_watched)`) — the start of finalization, and the
written artifacts. Later decisions about a function (the structure-naming pass,
the convergence sweeps) are not reported, because the feed is progress, not the
answer: it is appended to `index.jsonl` in completion order with no `.c` span,
and the file is replaced at the end by the address-ordered index computed from
the final results, the one artifact this layout adds. One clock thread publishes
`.streaming` throughout and the running README until every function is in; a
lock shared with the move to `finalizing` keeps a late running README from
landing on top of the export's own. The previous export's `.c`, `.h` and `.asm`
are removed where `--stream` would truncate them, so the folder never
pairs a new feed with an old body.

(kuna, issue #1971) **One file per function.** `decompile-project --layout
per-function` replaces `<name>.c` with one file per function, so a consumer of a
large export reads one function without slicing a whole-program file. The file of
the function at `addr` is `funcs/0x<window>/0x<addr>.c`, `window` being `addr`
rounded down to 64 KiB
(`decompiler/crates/kuna-console/src/project.rs (function_file_path)`). It holds
the block `render_c` writes for that function in the single `.c`, after an include of
the header two folders up (`project.rs (render_function_file)`), so the files in index
order concatenate to the single export's `.c`. A second result at one address takes a
`_2` suffix. `index.jsonl` then carries `path` in place of `c_offset`/`c_len`
(`decompiler/crates/kuna-cli/src/project_stream.rs (IndexSpan)`). The non-stream
export writes it address-ordered, the streamed writer appends a line after each file,
and `--progress` writes `path: null` feed lines before the final index. The `.h`, the
`.asm` and the function set are the single layout's, and the single layout itself is
unchanged byte for byte. A per-function export removes the function files a
previous one left under `funcs/`, matched by name (`0x<window>/0x<addr>[_<n>].c` as
`function_file_path` spells it, `addr` inside `window`), then the folders that leaves
empty, and `<name>.c`, before it writes, so another run's bodies never sit beside
its index and a file it did not write is kept
(`decompiler/crates/kuna-cli/src/decompile_project.rs (clear_function_files)`). It
never follows a link: a symlinked `funcs/`, window folder or function file is
unlinked, and the writer (`FunctionFiles::write`) makes each folder below the export
a real one before it writes into it.

(kuna) **Declared function boundaries.** Every function boundary the engine knows
is derived: discovery supplies the entries, and the extent is the
address-contiguous clip `[entry, next_entry)` over an unbounded flow follow
(`decompiler/crates/kuna-console/src/funcextent.rs`). That is the wrong answer on
exactly the images where reverse engineering is hard — obfuscated, packed or
hand-written code, where a missed entry merges two functions and an invented one
splits a body — so a caller can override both halves.

The primitive is a **declared extent**, entry VMA → byte size, held per program in
`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::declared_extents)`
and written by
`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::declare_function)`.
Declaring also installs the `FunctionSymbol` and the name→address registration
`map function` installs, so the entry enumerates, resolves by name and names its
call sites; an address that already carries a function symbol is renamed rather
than given a second one, and only when the caller supplied a name. The store is
consulted by every later load of that entry — `load function`, `load addr`
(`decompiler/crates/kuna-console/src/ifacedecomp.rs`) and the whole-binary loop
(`decompiler/crates/kuna-console/src/project.rs (decompile_targets)`) — which pass
it as the `Funcdata` size that bounds flow following (chapter
[02 §2.1](02-lift-and-flow.md)), and by `funcextent` when the inventory reports an
extent. A declaration therefore outlives the one command that made it, which is
what separates an interface from a one-shot flag. It also enters the whole-binary
target list whatever the image says about where code lives, because the entry-VMA
set `declare_function` writes
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::declared_entries)`)
is consulted by the section-flag filter above.

(kuna) The same lying flags reach the **run verdict**. A run that discovered
nothing is a failure only when the image carries executable content — a data-only
relocatable object and a resource-only PE have no functions to find, and failing
those would turn a correct answer into an error
(`decompiler/crates/kuna-cli/src/decompile_all.rs (classify_code_evidence)`). An
image where *nothing* is flagged executable cleared that test, so the packed case
answered `count: 0`, exit `0`, silent stderr: a successful run's voice for a file
an agent could still get a body out of. An image that declares an **entry point
inside one of its sections** carries code whatever its flags claim, so it is a
failure instead, and the message names the address and the section it landed in
and points at `--define-function`, which is the command that recovers the run.
Landing inside a section is the whole test: a PE with no `AddressOfEntryPoint`
states no entry point
(`decompiler/crates/kuna-analysis/src/analyzers/entry/mod.rs (image_entry_vma)`), so the
resource-only case keeps its honest empty answer, and a Mach-O `LC_MAIN` entry is
tested at its address (`__TEXT` plus `entryoff`), not at the bare `entryoff`.

Two surfaces reach it. The console command is `function bounds <start> [<end>]
[as <name>]`
(`decompiler/crates/kuna-console/src/kuna_console.rs (IfcKunaFunctionBounds)`),
which takes plain integers rather than the `parse_machaddr` address grammar
precisely because that grammar's `[space,offset,size]` size is indistinguishable
from the address width for a small size, and keys the name with `as` so a
declaration that gives a name but no extent cannot have its name read as the end
address. The CLI flag is `--define-function <start[-end][=name] | @file>`
(`decompiler/crates/kuna-cli/src/funcdecl.rs`), repeatable, honored by
`decompile`, `decompile-all`, `functions`, `decompile-project`, `decompile-graph`,
`disassemble`, `read` and `raw-pcode`.
`end` is exclusive. (kuna, issue #1971) `start+size` states the extent as a byte
count, decimal unless it carries `0x` as in the `readonly` directive, and the empty
range `start-start` is the one byte at `start`: the engine has no empty extent (a
size of 0 is unbounded), so the empty range has no other reading, and a loader
table's one-byte function needs a spelling. The grammar is one parser,
`decompiler/crates/kuna-console/src/assertsyntax.rs (parse_function_flag)`, shared
with the `function` directive and the browser. An `@file` is still all or nothing,
so one bad line rejects it before the load, but the error names every bad line
(the first ten) with its reason and then the spellings a line may take. Two hex
words separated by a blank are the `start end` or `start size` columns a table
exports, so that reason spells both forms. The script surface emits the console command AFTER `read
symbols` and BEFORE the load, and the in-process surfaces apply the declarations
after `commit_pending_analysis`
(`decompiler/crates/kuna-cli/src/decompile_all.rs (load_program)`): in both, a
declaration is applied after discovery has had its say, because it is an assertion
that outranks it. Durability is caller-carried — the `@file` form is the artifact,
and kuna does not write boundaries back into the image.

(kuna, issue #1978) **Selection lists from a file.** The selection flags take the same
`@file` form, so a selection is not bounded by what fits in an argument vector: a
selection of 300,000 addresses is a file, not 600,000 arguments. `--functions`,
`--addr` and a raw image's `--entry`, in the parser that `decompile-all`,
`decompile-project`, `decompile-graph` and `functions` share
(`decompiler/crates/kuna-cli/src/decompile_all.rs (parse_args_with_filters)`), and
`fid query --addr` read a value that starts with `@` through one reader
(`decompiler/crates/kuna-cli/src/listfile.rs (ListReader)`). The format is the
`--define-function` file format: one entry per line, `#` comments, blank lines
skipped. A line is one whole entry, so a name may hold the spaces and commas the
inline comma list splits on. In a name list a `#` opens a comment only at the start
of a line or after a blank, because a name kuna prints can hold one (a Swift
`vtable#2` thunk, a Rust v0 `{closure#0}`). An address line may also be a
`--define-function` declaration, which selects its start, so a single boundaries
file declares and selects.
Repeated flags add up. `--functions` used to keep only its last occurrence, which a
second list would have dropped without a word. The escapes keep every earlier value
spellable. `@@` stands for a literal leading `@`, which a decorated MSVC name needs.
`@-` is standard input, read once per command line. `kuna decompile`'s single target
is forwarded to the shared parser with its `@` doubled, so a name stays a name there.
An empty list is an error rather than an empty selection, because an empty `--addr`
selection means the whole binary.
(kuna, issue #1971) `--rva OFFSET|@FILE` selects at the image base plus each offset,
for addresses read from headers as RVAs. The base is a PE's optional-header
`ImageBase`, else the lowest address a segment of the file maps
(`decompiler/crates/kuna-analysis/src/loadimage_object.rs (static_image_base)`), and
`None` for a relocatable object. The parser adds it once the binary is known, in
place, so a selection keeps its argv order and every later stage sees plain
`--addr` addresses. `kuna decompile --rva` resolves the same base before it writes
the console script. The loader keeps the same base on `ProgramImageMetadata`, and
`ConsoleProgram::resolve_entry` uses it when a numeric selector is not mapped: if
the base plus the selector is mapped, the `Unmapped` error names that address
(`decompiler/crates/kuna-console/src/entry_selector.rs (EntryLookupError)`). The selection resolves one entry at a time, which
is why an address lookup is a binary search of the cached, address-ordered inventory
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::find_entry_at)`)
rather than a scan of a fresh copy of it. The copy cost every address the size of the
whole inventory, about 40 ms per address on a 98,598-function library, so a list of
that library's own entries took over an hour to resolve.

(kuna, issue #1971) **Exact boundaries.** A declaration is layered on discovery:
the entries discovery found stay, including one inside the declared extent, which
is right for a correction and wrong for a caller that holds an authoritative map.
`--boundaries <range | @file | @->` (`functions`, `decompile-all`,
`decompile-project`, `decompile-graph`;
`decompiler/crates/kuna-cli/src/boundaries.rs`) states that each range is one
whole function. A line is a declaration that states its end, parsed by
`decompiler/crates/kuna-console/src/assertsyntax.rs (parse_boundary_lines)`, and the
map is refused before the load when two ranges share a byte or a
`--define-function` start lies strictly inside a range. The engine half is
`decompiler/crates/kuna-console/src/engine/kuna_boundaries.rs`. The ranges are
installed before the analysis commit (`ConsoleProgram::set_exact_boundaries`), each
keeping its size when its start carries an ARM Thumb state bit (a symbol table's
`0x20009+14` is `[0x20008, 0x20016)`, the extent its declaration gets; the overlap
check runs before the load, on the addresses as written, so a Thumb range whose odd
end abuts an even ARM start is refused), and the
commit drops every discovered entry strictly inside one, beside the `fdeinterior` /
`pdatainterior` rejection, so such a start never gets a symbol. After the commit
each range is declared as `--define-function` declares it, and a sweep
(`ConsoleProgram::apply_exact_boundaries`) removes from the inventory every other
entry inside a range, such as a symbol-table name, while its symbol stays to name
the calls to it. Discovery outside the ranges is unchanged.
`--strict-boundaries` extends both halves to the outside: the commit keeps no
discovered entry that is not a listed start, and the sweep removes every entry outside
the ranges that names code in the image and that no caller declared. Import slots
and undefined externals stay. The sweep's `BoundaryReport` (ranges, starts dropped
inside, entries outside) becomes the `boundaries` object of the `functions`,
`functions --summary` and `decompile-all` documents, and under strict mode one
`warnings` entry per dropped outside entry. A `--jobs` worker reads the same map, and
the `--define-function` declarations, from the pool's scratch directory
(`decompiler/crates/kuna-cli/src/jobs.rs (DECLARATIONS_FILE)`), because 300,000
declarations do not fit in an argument vector, so its load drops what the parent's
dropped. A list with a `#` in a name, which a file line would cut, stays in argv.

(kuna, issue #1438) **A declaration the image does not map** is still honored:
the entry enumerates, resolves by name and names its call sites, which is what a
routine in a boot ROM or another module, called at a fixed address, needs. What
a declaration cannot supply is bytes, so `declare_function` measures each one
when it is made against the loader's shared byte map — the map the lifter refuses
unmapped instructions by, rather than a staged `load_fill`, which can answer out
of a padded window — over `[start, end)`, or the entry byte alone when no end was
given (`decompiler/crates/kuna-console/src/kuna_declaredbytes.rs`). A segment the
image declares inaccessible (a Mach-O segment with no initial protection, such as
`__PAGEZERO`, which the byte map serves as zero fill) is not counted, and neither is
the last byte of the address space, which ends no half-open extent and which the
lifter never treats as mapped. A loader with
no shared map is asked through its section table, and one with neither through a
probe of the entry. The outcome is `mapped`, `partial` (the entry is mapped and
the extent runs past the mapped bytes; the first unmapped byte is kept) or
`unmapped` (the entry itself is not mapped), stored beside the declared extent
and read back as one sentence per declaration that is not `mapped`
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::declaration_notes)`).
Every surface says it the same way: the in-process ones print each sentence as a
`warning:` once per process right after the declarations are applied (a `--jobs`
worker, which loads the same declarations, prints nothing), the console's
`function bounds` writes it to the transcript, from which the script surface
relays it, and the `--json` documents carry it in a run-level `notes` array and
put a `declared: {bytes}` object on each declared entry's record. Both keys are
absent from a run that declared nothing, so its documents are unchanged. Nothing
about the decompile changes: an unmapped entry is still refused by the command
that needs its bytes, and a partial extent still bounds flow where it was
declared to end.

(kuna) **Caller assertions (`--assert`).** Declared boundaries are one fact an
agent can state; the assertion plane is the rest of them. Everything the engine
knows about a program it derived, and the console has long carried the commands
that correct each derivation — `rename`, `retype`, `map param`, `map return`,
`map address`, `comment instruction`, `parse line` — while none of them was
reachable from the `kuna` binary, whose generated script emitted a fixed
vocabulary (`option`, `read symbols`, `load`, `kassert`, `function bounds`,
`decompile`).

A **directive** is one line of an intent-keyed vocabulary — an agent does not have
to know that renaming is P9 to rename something — parsed by
`decompiler/crates/kuna-console/src/assertsyntax.rs` (shared with the in-browser
front-end; `decompiler/crates/kuna-cli/src/assertdecl.rs` keeps the console-script
lowering) and applied by
`decompiler/crates/kuna-console/src/assertions.rs`:

| directive | lowers to | writes at |
|---|---|---|
| `function <start>[-<end>][=<name>]` | `function bounds` | P1, the `--define-function` spelling |
| `typedef <C declaration>` | `parse line` | P5 type-propagation |
| `prototype <func> <C declaration>` | `map prototype` | P4 prototype-source |
| `keeps <func> <register>...` | `map keeps` | P4 prototype-source |
| `data <addr\|[space,addr]> <C typedeclaration>` | `map address` | P5 const-pointer |
| `data-name <addr> <name>` | `map data-name` | P9 naming-policy |
| `import <slot> <name>` | `map import` | P1 environment-binding |
| `entry-register <func\|*> <register> <value>` | `map entry-register` | P1 environment-binding |
| `param [<func>::]<i> <storage> <C typedeclaration>` | `map param` | P4 prototype-source |
| `return [<func>::]<storage> <C typedeclaration>` | `map return` | P4 prototype-source |
| `comment [<func>::]<addr> <text>` | `comment instruction` | P9 external-refinement |
| `flow [<func>::]<addr> branch\|call\|callreturn\|return` | `override flow` | P2 flow-classification |
| `callee [<func>::]<callsite> <name\|address>` | `override indirect` | P2 flow-classification |
| `callproto [<func>::]<callsite> <C declaration>` | `override prototype` | P4 prototype-source |
| `name [<func>::]<symbol> <newname>` | `rename` | P9 naming-policy |
| `type [<func>::]<symbol> <C type>` | `retype` | P5 type-propagation |
| `format [<func>::]<addr> hex\|dec\|oct\|bin\|char [<value>]` | `force constant` | P9 literal-format |
| `isolate [<func>::]<symbol>` | `isolate` | P6 merge-aggressiveness |
| `readonly <addr>+<size>` | `readonly` | P1 code-data-partition |
| `volatile <addr>+<size>` | `volatile` | P1 code-data-partition |
| `bytes <addr> <hex\|@FILE>` | `override bytes` | P1 code-data-partition |

(kuna) **A storage token names storage the target has, or the directive is
rejected.** The console's address parser,
`decompiler/crates/kuna-base/src/space.rs (AddrSpace::read)`, reads the storage of
`param` and `return`, as it reads every address in a console command. Upstream's
`strtoul` fallback read a token that is neither a register name nor a number as
offset 0 and ignored any text after a name or number, so `no_such_register`, `RAX`
on AArch64 (both the register at offset 0, `pc`) and `%x0:junk` applied silently and
`--assert-strict` exited 0. Here such a token is an error that names it, as is
anything after a name or number other than a complete `:size`, `:size+offset` or
`+offset` suffix. A name the speculative register probe misses is tried with the
exact lookup as written, then in upper and lower case, so `rax` is x86's `RAX`. A
number is still read in C notation (`%4000` is decimal), and its suffix is read
from where the number ends.

(kuna) **A key names a local by its storage and its first definition.**
`name` and `type` take `%<register>@<definition>` or
`stack<+|->0x<offset>@<definition>` in place of a printed name
(`decompiler/crates/kuna-console/src/kuna_hightarget.rs`, `VariableKey`). The
key is resolved against the high variables of the decompile the directives
are applied to: each high not global with an instance at exactly the key's
register (same space, offset and width) or with its first stack byte at the
key's offset, a high that is part of a Symbol excluded unless it is the whole of
a register's (a parameter), identified by the Symbol the naming pass linked it to,
else by itself. Its definition is the lowest address of an operation writing one of
its instances in the key's storage, a `MULTIEQUAL` and an `INDIRECT`
excluded, or none: the register itself, or the stack bytes from the key's
offset to the end of the widest instance that starts there (a Symbol with no
instance there: to the end of the Symbol). A register name the language does not
spell is matched against its register names without case, and must answer to one
register. A definition address counts units of the function's code space,
just as in the listing; a stack offset still counts bytes. An address that
overflows when scaled cannot name a definition. Exactly one match binds; none or
several rejects the directive. A key after a directive
that recorded a retype that is not a unit retype (`retypes_as_unit`), which
can split or merge variables in the next decompile, is rejected.

A processor's `<data_space>` selects the default space for C data pointers
before the compiler model is built. Its address size and addressable unit
apply even when the program counter is wider or counts larger words. On an
ATmega256, for example, an array of data pointers has two-byte elements
in `mem`, not three-byte elements sized like the PC. Without this declaration
the code space remains the default for data.
An indirect call or jump identifies its target as a code pointer. A link
saved by a call on a separate hardware stack is not a data pointer: on
PIC16F, for instance, the saved return offset can coincide with a peripheral.
Flat image listings use code-space labels, not a peripheral at the same byte
offset. The project data listing retains both spaces, but a raw CODE image
cannot supply the bytes of a separate data space.

A data assertion with `[space,addr]` resolves the named processor space and
scales the hexadecimal address by that space's word size before inserting the
symbol. The mapping and any outer `volatile` qualifier apply only to that
space. Bare addresses keep the existing default mapping. The console lowering
is `map address data [space,addr] <C typedeclaration>`, a form `map address`
recognizes before its machine-address grammar; it always maps a global. An
unknown space's rejection lists the target's processor spaces.

`map address` retains an object's outer `volatile` qualifier and marks a
global object's entire byte range volatile, so `--assert 'data 0x20000 volatile int cursor'`
has the same access semantics as a separate volatile range assertion.
Declarator binding matters: `volatile int *p` qualifies the pointed-to data,
while `int *volatile p` qualifies the mapped pointer itself. An array inherits
its element qualifier, including through nested arrays and typedefs. The property
comes from the resolved type: `typedef volatile int VolWord;` followed by
`data 0x20000 VolWord cursor` marks the mapped word volatile, while a pointer to
`VolWord` does not make the pointer's own storage volatile. Function-local mappings
carry the symbol attribute only;
the global property map does not describe stack-local storage. Volatility remains
a storage property.

Four application points, and the ordering between them is forced rather than
stylistic. **Image-scoped** directives state what memory holds before anything
reads it. `bytes` replaces the mapped bytes at an address with the caller's own
(`assertions::apply_image_scoped` -> `LoadImage::kuna_overlay_bytes`, implemented
by the object and TE loaders' `overlay_span` methods);
`readonly` and `volatile` OR one boolean
Varnode property over a memory range, and must be stated before the image's
symbols are mapped: `Scope::addMap` folds the range property into each
`SymbolEntry` as it maps it (`database.cc:1156-1158`) and never consults the range
again, so a property painted afterwards is silently inert over every address the
loader named. The generated console script therefore emits them ahead of `read
symbols`; the in-process surface, where `bootstrap_from_object` has already read
the loader's symbols before a caller can say anything, re-applies the property to
the symbols the range covers (`assertions::paint_property`). Both surfaces then
render the same C. `bytes` is bound by the same ordering for a different reason:
the bytes it states are the INPUT to every later decode, and nothing re-reads an
address it has already lifted, so it is applied ahead of the analysis commit on
both surfaces (`load_program` before `commit_pending_analysis`; the script's
image slot before `read symbols`). It is the one fact a loader cannot derive at
all — a packer's plaintext exists only once the packer has run — and the recorded
workaround was patching a copy of the executable with an external script
(`docs/re-needs/byte-overlay-assertion-recovered.md`). The overlay lives in the
load image and nothing is written to disk. Two limits follow from where it lands
and are reported rather than papered over: an address no loaded segment maps is
REJECTED naming the span, since inventing backing store would decompile a program
the caller never described; and the loader's analysis passes have already run over
the file image, so function discovery does not see a recovered layer — its
functions are declared with `function`/`--define-function` in the same assertion
file. **Program-scoped** directives (`function`, `typedef`, `prototype`,
`data`, `import`) are applied right after the analysis commit
(`ConsoleProgram::set_assertions` + `assertions::apply_program_scoped`, called
from `decompiler/crates/kuna-cli/src/decompile_all.rs (load_program)`), for the
same reason a declared boundary is: an assertion outranks discovery.
**Function-scoped** directives (`param`, `return`, `comment`, `flow`,
`callproto`) become
decompile SEEDS (`assertions::function_seed`), because a prototype fact is
consumed at flow time and cannot be applied afterwards. A `comment` seed is
stored in the program's comment database, which keeps what it is given across
decompiles, so it is stored once (`add_comment_no_duplicate`): a program that
decompiles the function again seeds it again and still prints it once.
**Symbol-scoped** directives (`name`,
`type`) can only be applied to an already-decompiled function — the local they
name does not exist until a decompile has produced it — so
`decompiler/crates/kuna-console/src/project.rs (decompile_targets)` decompiles,
applies them to the first pass's `Funcdata` (`assertions::apply_symbol_scoped`),
and decompiles again with the mutated local scope carried across as
`mapped_symbols`. That second pass is emitted only when such a directive bound to
the function, so every run without one costs exactly what it did before. The
script surface (`decompiler/crates/kuna-cli/src/decompile/script.rs (build_script_for_input)`)
emits the same facts at the same three slots, with the same conditional second
`decompile`.

(kuna) **`callproto` states the prototype of one call instruction.** A
`prototype` describes a function and reaches a call through the callee's symbol;
a call through a pointer or a register has no such symbol, and a variadic
callback takes different arguments at each call, so the only place the fact can
be stated is the call itself. The engine has carried that store since the port
(`Override::insert_proto_override`, consumed by `FlowInfo::build_call_specs`
when the call spec is created), reachable only from the console's `override
prototype`. `decompiler/crates/kuna-console/src/kuna_callproto.rs` is the one
parser both surfaces use: the declaration is the grammar `prototype` takes, the
trailing `;` is optional, and a parameter may be followed by `@<storage>` in
the spelling `param` takes, which rides in the pieces' `input_storage` so the
model places the remaining parameters around it; a `@<storage>` after the
parameter list is the return's `output_storage`. The override is built under
the default model (`build_override_proto`; the pieces carry no model), so a
declaration naming any other calling convention (`__thiscall`) is rejected
rather than laid out under the wrong one, while an alias of the default model
with the same `this` handling (`<modelalias>`: `__cdecl` on x86-64 Windows) is
the default under another name and is accepted; `@<storage>` states a
non-default placement.
Two directives for the same call site keep the later one, and the earlier
reports `rejected` (`assertions::restated_call_prototypes`, used by both
surfaces). The in-process surface seeds
the pieces as the drive's per-call-site overrides (`FunctionSeed::proto_overrides`),
where a stated one outranks a format-string one discovered at the same address,
and the script surface lowers to `override prototype` in the function slot. A
call site is an address at which the followed function has a call spec, which
includes a tail jump treated as a call; any other address is rejected with `No
call is made at this address` — by the console command on the script surface,
and by `assertions::record_unbound_call_prototypes` against the decompiled
function on the in-process one. Like `flow`, the directive withdraws the
`callwide` whole-image proof, which did not see it. A stated prototype locks
the call's inputs, and `calltargettype` (chapter 05) still gives the target of
such an indirect call the stated type, so the call stays one C can make.

(kuna) **A symbol-scoped directive reaches the register locals too, by mapping a
Symbol over their storage.** `name`/`type` resolve their target through
`ScopeLocal::query_by_name`, which sees only the locals a `Symbol` backs: the
stack slots and the parameters. Every register-resident local kuna prints
(`v6 // rax`) is a HighVariable the naming pass named directly, with nothing in
the scope behind it, so the plane could not name the majority of a function's
variables — while `kuna decompile --help` taught `type v2 char[16]` on exactly
such a name. When the scope answers nothing,
`decompiler/crates/kuna-console/src/kuna_hightarget.rs` looks the printed
identifier up among the HighVariables, takes the name representative's storage
and `Varnode::getUsePoint`, and maps an isolated, locked Symbol there — the
mapping `type varnode %RAX(pc) <type>` already made, keyed by the identifier the
printer chose instead of by a hand-written varnode specifier. `linkSymbol`'s
`query_container_for_link(addr, usepoint)` then binds it on the second pass, and
`assertions::carried_usepoint_symbols` carries it across the in-process surface's
IR rebuild.

`format` and `isolate` are symbol-scoped in the same way: each names
something only a finished decompile has, and takes effect in the second pass.
`format` names a constant by the address of the instruction that reads it
(`decompiler/crates/kuna-console/src/kuna_constformat.rs`). The candidates are
the integer constants the live operations at that address read, leaving out the
inputs that are not printed as numbers (a LOAD or STORE space id, a user-op
index, a branch, call or return target, a SUBPIECE truncation, a PTRSUB offset,
a PTRADD element size) and a constant whose read-facing type is an enum, which
prints as the enum's names whatever its format; when only such a constant is
read the rejection says so. One candidate value needs no more; several need the
directive's `<value>`, and the rejection lists the values so the caller can
pick. A `char` request is refused for a constant wider than 32 bits whose
value is not the sign extension of its low 32 bits, since the character
literal keeps only those bits. Each chosen constant gets
the EquateSymbol `force varnode` builds (`Funcdata::build_dynamic_symbol`,
anchored by the constant's dataflow hash) with the display format set and the
type locked, and `assertions::carried_dynamic_symbols` carries it to the
second pass, where the dynamic mapping finds the constant by its hash and the
printer reads the format. After the second pass `assertions::verify_formats`
looks for a constant at the address that holds a Symbol of that format; when
there is none the directive is refused, since the C then prints the constant
as before. The console spelling is `force constant <addr> <format> [<value>]`,
and its `decompile` prints `Rejected force constant ...` for the same check.

`isolate` resolves its name as `name` does and sets the Symbol's isolated flag
(`kuna_hightarget.rs (isolate_local)`); the console's `isolate` command is the
same function. A printed register local gets the isolated, type-locked Symbol
over its definition that a `type` stating its present type would map, and the
use-point carry brings it to the second pass. A stack local and a parameter
are isolated without a type lock, and reach the second pass by their storage
(chapter 06, `decompiler/crates/kuna-decomp/src/p6_variables/kuna_isolated.rs`).

When a Varnode is created at an isolated local's mapped definition,
`Funcdata::set_varnode_properties` applies its exact, locked type before
inference propagates competing types. The lookup includes the definition
usepoint, so an input or a later reuse of the same register is not locked by
that assertion. A simplification that moves the existing output preserves
its type lock; ordinary recovered local types remain inference hints.

A parameter edit also crosses the prototype store. The standalone engine keeps
its parameter Symbol separate from its prototype entry, so replaying only the
Symbol can leave the old name or type in the signature while the body reads an
uninitialized local. `decompiler/crates/kuna-console/src/kuna_paramasserts.rs`
matches locked
parameter Symbols by category, slot and input storage, and carries their edited
names and types through the existing parameter-map seed. When any parameter
changes, the complete input list keeps its recovered slots, storage and parameter
properties. The declared output and calling convention remain the original
prototype's. Both the in-process second pass and the console rebuild consume
these maps; the console retains them for subsequent decompiles. Ordinary local
Symbols continue to use their scoped storage maps. Parameter Symbols are
excluded from those generic maps: replaying one as a locked local can split it
from the forced prototype input, leaving a branch condition or return reading
an uninitialized local even when the signature carries the edited name.

A printed register alias of a later value uses the local-symbol channel instead.
It may share an input parameter's register when the definition identity and
storage width identify the later value independently. Replay must preserve both
Symbols: parameter creation checks the entry usepoint, type seeding checks each
Varnode's definition usepoint, and naming and declaration emission retain the
selected Symbol identity. Renaming the later local then changes its assignments
and call uses while entry comparisons continue to read the declared input.

Three properties of that mapping are load-bearing, each measured on
`sub_1005350` of the `graphy` VM:

* **The usepoint is not decoration.** Mapped with an invalid usepoint — the
  whole-scope mapping an ordinary stack local gets — the entry matches every read
  of the register in the function, more than one high binds it, and the printer
  declares the storage twice (`unsigned long *v6; // rax` beside a bare
  `unsigned long v6;`) in a body that uses both. That is invalid C, so the target
  carries the representative's own use point.
* **The Symbol is left for the naming pass to number.** Binding the printed
  identifier back as a namelocked Symbol keeps the caller's name on the variable,
  and is also invalid C: the `vN` allocator does not consult the scope, so it
  hands the same `v5` to an unrelated temporary and the body declares `v5` twice.
  A bare `type v6 <T>` therefore states no name, and the retyped local can come
  back under a different number; its storage comment is what identifies it across
  the two passes, and `type v6 <T> <newname>` pins a name outright.
* **Synthetic storage needs a dynamic anchor.** A `unique`-space temporary is
  renumbered on every IR rebuild and a `join` is a synthetic register pair, so a
  Symbol mapped over one binds nothing on the second pass and survives as a
  declared-but-unused local while the variable the caller aimed at is unchanged.
  Such targets use the dynamic-hash channel
  (`Funcdata::seed_dynamic_recommendations`). Before reporting `applied`, the
  resolver verifies that the hash selects the same HighVariable and width;
  unresolved or ambiguous identities are rejected.

(kuna) **Every `name`/`type` in one batch reads its identifier against the same
pass.** A batch is the directives applied between two decompiles: the
in-process surface's list, or the script's `rename`/`retype` lines. Mapping a
register local's Symbol used to clear the analysis (after upstream
`IfcTypeVarnode`), which emptied the HighVariables the next directive looks its
identifier up in, so of two independent renames the second always answered
`No symbol named:`, in either order. Nothing needs that clear -- both surfaces
rebuild the IR from the scope for the second pass -- so the pass is left intact,
and `Funcdata::kuna_directive_symbols` records every Symbol the batch renamed,
retyped or created, keyed by the identifier the pass printed for it.
`decompiler/crates/kuna-console/src/kuna_hightarget.rs` then gives an identifier
two readings, in order:

1. the variable the pass printed under it, whatever an earlier directive renamed
   it to, so directives on different locals do not depend on their order and
   `name a b` with `name b a` swaps the two (the untouched locals' `vN` defaults
   skip the names the swap locked; chapter [06](06-variables-and-merge.md));
2. otherwise the variable an earlier directive in the batch gave that name, so
   `name v1 rc` followed by `type rc unsigned int` retypes `rc`.

Where both readings exist and name different variables, nothing says which was
meant: after `name v1 v2`, the identifier `v2` in `type v2 unsigned int` or
`name v2 x` is both the variable printed as `v2` and the one just given that
name, so the directive is rejected as `Ambiguous name: v2 is both the local
printed as v2 and the local printed as v1 (now v2)`, and the message says `(now
tmp)` after the first when an earlier directive renamed it away. The one
exception is a `name` directive whose new name the pass also printed, on a
variable that still carries the identifier: `name v2 v1` after `name v1 v2`, or
each step of a rotation. That caller is permuting the names it was shown, so the
first reading applies; the second would only undo or chain the earlier rename
onto a name another local still prints. A second directive on a local the batch
already mapped edits that Symbol rather than mapping another, and it keeps the
register's width, so `type rc char *` on a 4-byte register is still `Storage is
4 bytes, the stated type is 8, and only a stack local with a slot of its own can
change its width`. Different-width register locals whose storage overlaps --
`char *s; // rax` and a later `uint4 v1; // eax` -- can receive distinct
Symbols when their definition identities distinguish them. The second pass
retains both values instead of folding the narrower value into `s._0_4_`.
On the stack, `name v2 credbuf` followed by
`type v2 char[8]` now retypes `credbuf` where it used to be rejected, and still
maps one Symbol over the slot.

Locals that the first pass already distinguishes may bind separate
Symbols when `(storage, width, definition usepoint)` uniquely identifies each
selected HighVariable. Their logical CFG covers need not be disjoint: copy
propagation can keep an earlier register value live through a saved copy after
the register is reused. The replay mapping retains its definition usepoint and
is isolated from speculative merges. These identities survive separate console
decompiles, including mixed-width locals and later reuse of parameter registers.
Definitions sharing one native instruction address use a verified dynamic-hash
anchor; an unresolved or ambiguous anchor still rejects the directive.
Type seeding uses the definition usepoint, and naming retains the selected SymbolId;
a storage-only re-query must not attach another lifetime's name or type.

Console `rename` and whole-variable `retype` edits carried by `PriorNames`
survive switching to another function and returning within the loaded program.
`IfaceDecompData`
records the replay after an explicit edit, keyed by the resolved entry address
and its address space. An untouched function gets its own fresh analysis. The
replay uses the existing definition identities and numbering context to find
the edited local. The active function continues to carry its current edits
directly across rebuilds. Later edits replace the saved replay for that entry,
and explicitly loading the already-selected entry clears its replay and starts
a fresh local analysis. Clearing the architecture clears the session records.

(kuna) **A `prototype` directive binds to `<func>`, whatever name its declaration
carries.** The operand says which function the signature describes; the
declaration supplies the return type, the parameter types and the parameter
names. That is what makes the directive usable on the function an agent has just
worked out — `prototype sub_1400055e0 void *sha256(void *out,void *input)` — where
the whole point is that the declaration is written under a name the image does
not use. The in-process surface has always overwritten the parsed
`PrototypePieces::name` with `<func>` (`assertions::apply_prototype`); the script
surface lowered the directive to `parse line extern <decl>`, which is keyed by the
DECLARED name (`Architecture::setPrototype`'s `queryFunction(basename)`), so a
renaming declaration parked a signature on a fresh symbol nothing referenced and
left the selected function with its recovered one — silently, and `exit 0` even
under `--assert-strict`, because the console reported no error for a prototype it
had genuinely parsed. The console spelling of the directive is therefore
`map prototype <func> <C declaration>`
(`decompiler/crates/kuna-console/src/kuna_console.rs (IfcKunaMapPrototype)` ->
`ifacedecomp.rs (bind_prototype)`), which takes the target as its first token and
parks the pieces under it; `parse line extern` keeps its upstream meaning.

(kuna) **`<func>` is a name first and an ENTRY ADDRESS second.** Both surfaces
resolve the operand through
`decompiler/crates/kuna-console/src/assertions.rs (resolve_proto_target)`. An
existing name first goes through the same public `ConsoleProgram::resolve_entry`
contract as decompilation: aliases canonicalize to their entry, a PE import
slot/thunk pair narrows to its lone executable thunk, and two executable
definitions are rejected as ambiguous rather than chosen by symbol-table order.
The result parks by that entry address. An unresolved name stays pending by name,
which preserves the console workflow where `map prototype main …` precedes the
symbols it describes; failing that, a hexadecimal operand that a function starts
at binds by address. The address form exists because parking by name is not
always expressible. The park is the callee's `FunctionSymbol`, and the READ side
— `ArchContext::callee_proto_pieces`, which `ActionDefaultParams` consults per
call site — is keyed by the callee's ENTRY ADDRESS. Before this canonicalization,
a PE import thunk and the IAT slot it jumps to were two FunctionSymbols with the
same name, the global by-name query answered with the slot while every direct
call targeted the thunk, and the directive was accepted, reported `applied`, and
read back as nothing. An explicit address also goes through
`Architecture::set_function_prototype_pieces_at`, the same address-keyed door the
DWARF and demangled-signature passes use. `pieces.name` is set to the resolved
function's own display name, so an address operand states a signature without
renaming the function to its VMA. A `0x`-prefixed operand that starts no function
is REJECTED with the address in the detail rather than parked under a key nothing
reads: `0x…` is not a C identifier, so such a directive is provably inert, and an
accepted-and-inert directive is the one failure an agent cannot see. A bare hex
token is ambiguous with an identifier (`abc` is both), so it takes the address
path only when it resolves and nothing of that name exists, and never errors.
The same resolution serves the cross-function `param <func>::<i>` /
`return <func>::<storage>` qualifier.

(kuna) The undo of `Architecture::set_function_prototype_pieces_at` is
`Architecture::clear_function_prototype_pieces_at`
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(clear_function_prototype_pieces_at)` ->
`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(clear_function_proto_pieces)`), which takes the exact entry byte-offset
`Address` of a `FunctionSymbol` (canonical normalized entry with the mode LSB
cleared on ARM Thumb and on LSB-set MIPS16/microMIPS symbols), removes its parked pieces
together with any stated `PrototypeSource`, `stated_entries` marks across its
mapped entries, attached prototype metadata (such as Go string-input and
pointer-receiver metadata), and cached callee forward/purge summaries, bumps
`Database::kuna_generation` so cached callee-prototype snapshots refresh, and
silently no-ops (without bumping `kuna_generation`) when no `FunctionSymbol`
starts at the address. Calling-convention models (`declared_proto_models*`,
`explicit_proto_models_at`, `loader_proto_models`), prototype-bearing
`Symbol::dtype` values, unrelated function flags, and `ConsoleProgram` pending
maps stay untouched.

(kuna) **A by-address selection installs its own symbol, so a directive can name
it.** `load addr <vma>` builds the `Funcdata` and follows flow from an address
without installing a `FunctionSymbol` there (the symbol-table `addFunction` is a
later boundary), which is fine for printing C and fatal for the assertion plane:
the resolution above reads the symbol table, so `kuna decompile <bin> 0x401571
--assert 'prototype 0x401571 …'` emitted the function in full and answered
`rejected: no function starts at 0x401571` — the address it had just decompiled —
while the identical directive bound the moment the same run selected the function
BY NAME. Pointing `--addr` at an address claims a lift entry, but does not
override loader knowledge that the address is an import pointer. The generated
script ensures a symbol exists
(`decompiler/crates/kuna-cli/src/decompile/script.rs (build_script_for_input, selected_vma)` ->
`function symbol <vma>` -> `ConsoleProgram::ensure_function_symbol`) between the
caller's own `--define-function` declarations and the program-scoped directives.
It is the symbol-table half of `--define-function <start>`, and it is skipped
when the caller declared that start themselves, whose extent a second bare
declaration would clear back to unbounded. Only an explicit declaration records
body provenance; the implicit symbol cannot turn an IAT word into code. The
symbol is the SELECTION's alone: an operand naming some other address that starts
no function is still
rejected, which is the only signal an agent gets that a directive is inert
(`docs/re-needs/prototype-assertion-rejects-explicit.md`). Installing the symbol
preserves why that address exists — an import's synthetic address stays an
`UndefinedExternal`, so an addressed import keeps answering with its
external-symbol note rather than `not mapped in this input` — and folds the
ARM/Thumb mode bit out of the address, so the declaration lands where every later
resolution of it looks.

(kuna) **A by-address selection inside another function is said to be one.**
Pointing `--addr` at an address is how an entry discovery missed gets
decompiled at all, so a selection that starts no inventory entry is decompiled
from where it points rather than refused or moved. The same command at an
address inside a function discovery did find printed a `sub_<addr>` body that is
a fragment of its neighbour, with nothing to say so, and such fragments were
cited as function entries (issue #1039). The fragment's `sub_<addr>` name
selects the same address, so the question is asked of the address a selection
RESOLVES to, whatever its spelling — a name, a numeric address with or without
the Thumb mode bit, an object's section coordinate: the canonical entry
immediately below it whose inventory size — the address-contiguous clip `kuna
functions` reports, or a declared extent — reaches past it
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::entries_containing)`,
which enumerates the inventory once for a whole batch of targets). An address
that is itself an entry, or that no extent covers, has no answer. `kuna
decompile` asks the console with `function containing <selector>` before
installing the selection's symbol and reads the answer off the transcript; the
in-process surfaces (`decompile --json`, `decompile-all`, `decompile-project`)
ask about the targets their selection already resolved and deduplicated
(`decompiler/crates/kuna-cli/src/interior.rs (selections)`), and an unfiltered
run, which selects inventory entries only, asks nothing. `decompile-graph` does
not ask: it keeps only executable inventory entries, so it never decompiles an
interior target. Each prints
one `note:` per record on stderr naming the containing function and the offset,
and the JSON record of such a target carries it as `interior_to`. The key exists only
there, so `kuna decompile --json` of an entry stays byte-identical to its
`decompile-all` record, and the exit status and the C are unchanged. A
`--define-function` at the address registers an entry there before the
question is asked, which is how a caller says the fragment is meant.

(kuna #2122) The inventory is the one the decompiling load holds, and a load
that skips discovery for latency holds fewer entries than `kuna functions`
lists. The text `decompile` leaves out the non-x86-64 discovery bundle, and an
address selection turns `fast_funcdisc` off (unless `calleereginputs custom` or
`usercall` is named on an image it can act on), which in `--mode fast` drops the
discovery walk entirely. The entry in front then reached over functions that
load never found, so a function `kuna functions` lists was called interior to
the one before it, at an offset equal to that one's size. The owner is kept only
while its own flow may reach the selection
(`decompiler/crates/kuna-console/src/engine/kuna_interiorflow.rs (ConsoleProgram::selection_owners)`,
used by both `function containing` and `selections`). The flow runs from the
owner's entry through jumps and fall-throughs, with calls returning. A jump to
another entry ends the path. An x86 jump through a table at a fixed address
reaches every table word that names code, and the table's own bytes count as
reached. A jump through one fixed word that names no code (an import slot) ends
the path. A word an instruction loads from code within 4 KiB after itself (an
ARM literal pool, read as a fixed memory operand or a `LOAD` of a constant
address) counts as reached. Code the unwinder enters through a table, and a
block the owner only calls into, is reached by no jump, so the owner is also
kept while the image states a body for it that holds the selection: a sized
function symbol (`Architecture::func_sizes`), or the single-function
`.eh_frame` FDE, `.pdata` record or Go `pclntab` extent that starts at the
entry (`Architecture::kuna_function_bodies`). An owner the image states no
body for is kept whenever the image carries landing-pad tables
(`.gcc_except_table`, `.ARM.extab`, `__gcc_except_tab`), since a pad may sit
anywhere in its extent. On a 4-byte address space it is kept too when its flow
stores to `fs:[0]`, or when a call in its first 0x40
bytes reaches a helper whose straight-line start does (`__SEH_prolog4`,
`__EH_prolog3`): the function installs an i386 exception frame, whose handlers
may sit anywhere in its extent. When none of this holds and every instruction
reached ends at or before the selection, the owner is dropped and no note is
printed. Another computed jump, bytes that do not decode, or more than 8,192
instructions keep the owner, so the check only removes notes and never names a
different function. An x64 filter or catch funclet is a function of its own:
its parent's `.pdata` record does not hold it. What remains is still a claim about
the decompiling load. A function that load did not find and that
the owner reaches by a jump reads as part of the owner, as that load decompiles
it. An address that no entry of the load covers draws no note, even where `kuna
functions` lists a function around it.

(kuna) **The C the assertion plane accepts is the C it prints.** Six directives
carry a C declaration, and every one of them goes through the console's
C-declaration grammar (`decompiler/crates/kuna-console/src/grammar.rs (CParse)`),
a port of upstream's `grammar.y`. Upstream has no scalar keywords at all: a base
type is whatever `TypeFactory::findByName` answers, so only Ghidra's own `int4` /
`uint8` / `float8` core-type names parse. kuna's printer, though, spells those
types the way the target's own compiler would (§9,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_ctypes.rs`), which left the two
halves speaking different languages: a declaration kuna had just emitted could
not be pasted back at it, and the manual's own example
(`prototype authenticate int authenticate(char *user,char *pass)`) was rejected
as a syntax error.

The declaration lexer retains its 65,536-byte line limit, but sizes its scratch
buffer to the smaller of that limit and the input length, plus one EOF lookahead
byte. Short type assertions do not allocate a full maximum-length line; long
declarations and line-limit errors retain the same behavior. A newline that
finishes a token is consumed only after extracting that token, allowing a type
and its declarator on separate lines. An unterminated quoted token reports a
parse error instead of resetting the buffer underneath the token. EOF after
whitespace or a completed comment ends the declaration rather than producing a
spurious token, so a file may end with a newline.

The grammar therefore also accepts the standard C scalar specifiers
(`decompiler/crates/kuna-console/src/grammar.rs (CParse::scalar_specifier)`):
`void`, `char`, `short`, `int`, `long`, `float`, `double`, `signed`, `unsigned`,
`_Bool` and `wchar_t`, in any legal combination and in every position a type may
appear — a return type, a parameter, a `type` / `param` / `return` / `data`
operand, a struct field. A run of these keywords names ONE base type, and its
width is read from the compiler spec's `<data_organization>` rather than from a
fixed table, so `long` is eight bytes on LP64 and four on LLP64 — the same
source, read the same way, that §9's speller prints them back out from. A
combination that is not a C type (`short long`, `float int`, three `long`s) is
rejected by name rather than as a bare syntax error, and a keyword whose width
the compiler spec never declared names nothing on that target and is rejected
too, rather than resolving to a zero-sized type.

An empty parameter list is C's too: `f()` states no parameters, and `f(void)`
states that there are none (`CParse::parameter_type_list`). The parser gives the
first as an empty list with a recovered tail
(`PrototypePieces::RECOVERED_INPUT_TAIL`): no variadic definition matches `f()`, so a
call through such a pointer passes its arguments by the convention for named ones.
Its type prints as `f()` again (`FuncProto::states_no_parameters`).
A declaration of a function is then settled on what is stated of it already
(`decompiler/crates/kuna-console/src/kuna_openparams.rs (settle)`). As C composes two
declarations of one function, a parameter list from debug information, a library
signature or an earlier directive stays under the new return type. With none, only
the return value is parked, as a `return` directive parks it, so the function's own
parameters and the arguments of its calls are recovered as they are without the
declaration. A `main` declared with the return type the C runtime gives it keeps the
runtime's declaration. A value returned through a hidden pointer has no storage of
its own to park, and keeps the open list. A `callproto` with an empty list is
rejected: it would say nothing of the call.

The Ghidra vocabulary is untouched and still wins: a run of exactly one keyword
is resolved by `findByName` first, so `void`, `char` and any host-supplied type
that happens to be spelled with a keyword resolve to exactly the interned type
they always did. Only combinations, and the keywords the type factory does not
name, take the width-driven path.

(kuna) **An `enum` is laid out and numbered as C lays it out.** Upstream's
`newEnum` interns every parsed enum at the type factory's `enumsize`, which
`setupSizes` fills with the default data space's address size — eight bytes on
x86-64, AArch64 and every other 64-bit target — so a struct member after an enum
field landed four bytes past where the compiler put it
(`struct Packet { enum Mode mode; float gain; int value; }` read `value` as
`gain`). And `assignValues` numbers an enumerator with no `=` from one past the
largest explicit constant, so `enum Color { RED, GREEN, BLUE }` was 1, 2, 3 and a
function returning 2 printed `return GREEN;`. The grammar now follows C
(`decompiler/crates/kuna-console/src/grammar/kuna_enumlayout.rs`): an enumerator
with no `=` is one past the enumerator before it, the first zero, and the enum
takes the underlying type gcc and clang give it (MSVC, which always uses `int`,
agrees on the width whenever every constant fits `int`). With no
negative constant that is the first of `unsigned int`, `unsigned long` and
`unsigned long long` that holds every constant; with one it is the first of
`int`, `long` and `long long`, and the enum is signed, which is what makes
`enum Sign { NEG = -1, ZERO, POS }` four bytes wide and lets `e < ZERO` read as
a signed comparison. The widths come from the compiler spec's
`<data_organization>`, and no vendored spec declares an enum size of its own.
Bare-metal ARM is the exception the spec cannot see: gcc for `arm-none-eabi`
defaults to `-fshort-enums`, so its enums are as narrow as their constants. A
C23 fixed underlying type (`enum Small : unsigned char { ... }`) states that
layout, or any other: it sets the width and signedness outright, may be any
integer type or `_Bool`, requires the body, and refuses a constant the type
cannot represent rather than truncating it. C lets two enumerators share a
constant (`enum Op { NOP, ADD, SUB, LAST = 2 }`); the enum's value map names a
value once, so the first enumerator keeps it and the later alias is not
recorded. Only the C grammar interns an enum at a default width; DWARF and the
Ghidra wire give theirs explicitly and are unaffected.

(kuna) **A struct with bitfields is laid out as GCC and Clang lay it out.**
Upstream's `assignContiguousBitfields` gives each run of bitfields ceil(bits / 8)
bytes at the first one's type alignment and starts the next member after them,
so `struct { char a; int b : 3; int c; }` was 12 bytes with `b` at byte 4 and
`c` at 8, where GCC and Clang put `b` in the byte after `a` and `c` at 4 in 8
bytes. On a little-endian target whose compiler is not MSVC the grammar lays a
struct with bitfields out by the rules the two share
(`decompiler/crates/kuna-console/src/grammar/kuna_bitfieldlayout.rs`): a
bitfield takes the next free bit unless from there it would span more units of
its type's alignment than its type has, and then starts at the next such unit;
an unnamed bitfield (`int : 3`) pads, and a zero-width one (`int : 0`) moves the
next member to its type's alignment; a named bitfield raises the record's
alignment to its type's, and on ARM's AAPCS an unnamed one does too; any other
member starts at the next byte at its alignment. A run of named bitfields with no
bits between them shares one container over its bytes, at most 8, as upstream's
run does, so a struct upstream already laid out right keeps the same bitfields.
The convention is the architecture's
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (bitfield_convention)`):
MSVC for a cspec's `<use_MS_convention>` or a Windows compiler id; on 32-bit
ARM the old APCS for an `:apcs` compiler id or an Apple image, else AAPCS; on
64-bit ARM System V for an Apple image (Mach-O, which `load file` records as
`image_apple` and then decides again) or the `AppleSilicon` language, else
AAPCS; System V otherwise. gcc 12 and clang 14 agree on each, and clang's
arm64-apple-macos and arm64-apple-ios lay bitfields out as x86-64 does. 2,160 generated records (mixed widths, unnamed and
zero-width bitfields of every integer width, `_Bool` and an enum, arrays, nested
records and unions) match gcc and clang on x86-64, i386 and AArch64, and their
layouts on MIPS, RISC-V and 32-bit ARM equal those; 160 of them are the unit
test's corpus. An MSVC, APCS or big-endian target keeps upstream's layout (MSVC
gives each bitfield type its own unit, APCS does not align a bitfield by its
type, and the MIPS datatest's declaration is written for upstream's big-endian
order) and refuses an unnamed or zero-width bitfield, which upstream has no
reading of. On every target a bitfield must have an
integer, `_Bool` or enum type and a width no wider than that type and at most
64, and only an unnamed one may have width 0, as C requires; upstream read
`int z : 0` as a whole `int`. A union holds a bitfield as a member of its full
type, so one GCC and Clang store in fewer bytes than its type (`long long b : 3`
is 4 bytes on i386) is refused, and so is an unnamed bitfield in a union. In a
record, `enum E : 3` is an unnamed bitfield of `enum E`, not a C23 underlying
type.

(kuna) **A tag survives being declared.** `findByName` is also how the lexer
classifies every other identifier, so the moment `struct JSValue { … };` interns
the tag, `JSValue` stops reaching the parser as an identifier and comes back as
a type name. Upstream's `struct_or_union_specifier` reads its tag from the
identifier terminal alone, which made the second mention of any struct — `struct
JSValue` as a return type, a parameter, a field — a bare syntax error, while a
typedef alias for the same structure worked. The tag position therefore accepts
a type name as well (`decompiler/crates/kuna-console/src/grammar.rs
(CParse::tag_identifier)`), and `enum` reads its tag the same way. The position
is unambiguous: a type name after `struct`, `union` or `enum` matched no
production before, with or without a body. Which type the tag names is still
decided by the construction action, not by the token — `oldStruct` rejects a tag
that names something other than a struct with the kind error it always had, so
`struct int4` is refused for saying `struct`, not for being unparseable.

(kuna) **A tag may be named before its body.** Upstream's `oldStruct` and
`oldUnion` reject a tag that names no type yet, so a record could not mention
itself (`typedef struct Node { struct Node *next; };`, or a callback member
`void (*cb)(struct Node *)`), two records could not point at each other, and the
forward declaration `typedef struct Node Node;` was refused. C declares such a
tag as an incomplete record, and the grammar now does the same
(`decompiler/crates/kuna-console/src/grammar.rs (CParse::old_struct)` through
`TypeFactory::kuna_declare_record`). A tagged body declares its tag before its
members are read, so the members can name it; a body for a tag that is already
complete is refused (`Cannot redefine a completed record`), and a member that
holds an incomplete record by value, or an array of one, is refused as C refuses
it. A failed body leaves its tag declared but incomplete, so a pointer an
earlier declaration built still names the stub a later, correct body completes;
a failed anonymous body is discarded. `typedef struct Node Node;` keeps the tag under its own name, and
a typedef made of a record while it is incomplete is completed with the record.
A pointer built to the declared stub reads the completed record (chapter 05,
§5.1), so `node->next->next->value` prints as fields.

Anonymous struct and union occurrences receive internal names before their
shells are interned (`decompiler/crates/kuna-console/src/grammar.rs
(CParse::new_anonymous_record)`). The declaration text, data organization and
occurrence within that declaration determine the name, so separate occurrences
remain distinct while worker parse order does not change their C identity.
Repeated parsing checks the layout before reusing an existing occurrence.
Nested records therefore reach the emitted type definitions instead of becoming
`undefinedN` fields. An anonymous struct or union used directly in a typedef
keeps the declared typedef name.

(kuna) **A name that is also a type name is still a name.** The same
`findByName` classification reaches the declarator, where C says the identifier
being declared hides any type of that spelling. Upstream's `direct_declarator`
reads only the identifier terminal, so a variable or parameter named after an
interned type was a syntax error with the caret on its own name — and `code`,
one of the core types every compiler spec registers, is also the word an agent
reaches for when it declares an interpreter's instruction stream. The same
collision covers a tag or typedef declared earlier in the run, and on a `-g`
binary every DWARF type name the program uses. Two positions therefore admit a
type name: the specifier run stops at one once it has already named a type
(`decompiler/crates/kuna-console/src/grammar.rs
(CParse::declaration_specifier_starts)`, and its `specifier_qualifier_list`
twin inside a struct body), and the name position takes it
(`decompiler/crates/kuna-console/src/grammar.rs (CParse::declarator_identifier)`),
which together cover `unsigned char code`, `unsigned char *code`, `int4
(*code)(void)`, a struct field, an enum constant and the tail of a `a::b`
scoped name. Only the *unparenthesised* name position moved: `int4 (code)` is
genuinely ambiguous in C and keeps its abstract reading, a function of one
`code`. Every declaration that parsed before parses to the same type — the
first specifier of a run is unchanged, so `code *p` is still a pointer to
`code`, and the two positions that changed were both hard errors ("Syntax
error" and "Multiple type specifiers") before.

(kuna) **A `prototype` declaration may name its calling convention**, which is
the other half of speaking the target's own C: on Windows every declaration
worth pasting carries one. An identifier the loaded compiler spec registered as
a prototype model is classified as a function specifier rather than as a bare
identifier (`decompiler/crates/kuna-console/src/grammar.rs
(CParse::lookup_identifier)`, upstream's `glb->hasModel`), so `__stdcall`,
`__cdecl`, `__fastcall` and `__thiscall` parse on an x86 Windows target and
`MSABI` or `syscall` parse on x86-64 gcc — while a spelling the spec does not
declare stays an identifier and the declaration is still rejected, so a
misremembered name cannot be silently dropped. C admits the specifier in two
positions and both are accepted: before the return type (`int __fastcall
f(int)`) and in declarator position, after the return type's `*` and before the
name (`void * __stdcall LoadLibraryExW(...)`, the spelling Windows headers and
Ghidra's own listings use, which the C-standard specifier run cannot reach
because it ends at the `*`). The same allowance covers a parenthesised
declarator, so the callback shape `int (__stdcall *cb)(int)` parses too. Naming
two conventions in one declaration is the error `addFuncSpecifier` already had a
diagnostic for, `Multiple parameter models`.

Where the named convention goes is §4: it is resolved against the architecture's
model registry and rides with the parked prototype, so the declared function's
parameter storage — and, for a callee, the storage a *caller* reads its arguments
out of — is assigned under the convention the operator declared rather than
under the target's default.

A directive that names no function binds to the function being decompiled, which
is unambiguous only when the run selected exactly one; on a whole-binary run it
would silently mean *every* function that happens to have a `v2`, so it is
rejected there with a detail naming the `<func>::<operand>` form. Rejecting is the
design: every directive produces exactly one row in the run's report
(`ConsoleProgram::assertion_outcomes`, serialized as the `assertions` array of
every `--json` document and spoken on stderr on the human surface), because a
directive that is accepted and does nothing is worse for an agent than one that
errors. `--assert-strict` turns any rejection into a non-zero exit; without it a
rejection is reported and the run continues, so a batch of forty renames against a
re-decompiled binary does not lose the other thirty-nine to one stale name.
One class of rejection is fatal without it, and the report marks it `fatal`: a
directive the pipeline ACCEPTED and then REFUSED while applying it. A rename that
did not bind leaves a correct body one annotation short, and the caller can see
which one; a refused `flow` override leaves C that describes a control-flow graph
other than the one asked for, looking exactly as healthy as the C the caller
wanted, so silence there is the failure this plane exists to end.
Durability is caller-carried, as it is for boundaries: `--assert @FILE` is the
artifact.

(kuna) **Declarations from a header (`--types`).** A program built against a
library that kuna carries no table for shows that library's handles and option
codes as bare integers, and stating each prototype and enum as its own
`--assert` does not scale to a header. `--types <file.h|dir>` reads a header and
states its declarations on the same plane. `kuna_cheader::load_types` cuts the
text into top-level declarations: it blanks comments, skips `#` lines (a
`# <line> "<file>"` marker re-anchors the position it reports, and a
`#pragma pack` line is followed, below), ends a
declaration at a `;` outside braces and parentheses, drops a function body, and
looks through an `extern "C" {` wrapper. Each declaration becomes one
directive. One that starts with `typedef` is a `typedef` directive. One whose
first parenthesis outside braces follows an identifier is a `prototype`
directive for that identifier, so it binds a function or an import of that
name and parks for a name the image does not have. A `struct`, `union` or
`enum` declaration states its tag as a `typedef` directive whatever variables
it also declares: a definition (`struct s { int a; } v;` states `struct s {
int a; }`) or a standalone forward declaration (`struct s;`). A forward
declaration declares an incomplete record, as a prototype naming `struct s *`
does, so its size stays unknown until a definition completes it, and a
forward `enum` the grammar refuses unless the enum is already defined. Anything
else (a variable, including one whose record has no tag) states nothing and is
skipped. Identical declarations are stated once, which is what makes a
header that several others include harmless.

The C grammar behind `typedef` and `prototype` reads plain declarations only,
so the front end rewrites the spellings real headers use that it has no
reading for: compiler decorations are removed, except the ones that set a
record's layout (below), an enumerator value or array
bound that is an integer constant expression over literals and earlier
enumerators is replaced by its value, and `__builtin_va_list` is spelled `void *`, the storage every
supported ABI passes it in. The value is the one C gives the expression: each
literal takes its C type from its digits and suffix, operands meet under the
usual arithmetic conversions, unsigned arithmetic wraps at its width, and a
signed `<<` wraps as GCC and Clang define it. The width of `long` differs
between targets, so a `long` or `unsigned long` result is kept only while it
means the same at 32 and 64 bits. A hex or octal `LL` literal above the signed
64-bit range is unsigned under GCC and Clang but signed under MSVC, so it is
not folded. The loader reads headers before it knows the target, so `int` is
32 bits wide: on a target whose `int` is 16 bits (AVR, MSP430) a folded value
that overflows 16 bits is the 32-bit one. An expression C leaves undefined (a
signed overflow, including `INT_MIN % -1`, a shift by the width or more, a
division by zero), one that depends
on the target, one with a `char` or `short` cast, and one whose value the
grammar cannot read back (above the signed 64-bit range) is left as written,
and the grammar refuses its declaration: a declaration is stated with C's
value or not at all, because an enumerator that is off by a wrap can widen its
enum and shift every field after it in a record. A single literal the grammar
reads as C does is left as written; a binary literal and an enumerator name are
replaced, since the grammar has no reading for either. kuna runs no preprocessor unless `--types-cpp <cc>`
names one; then each header is piped through `<cc> -E` and the output is what
is cut.

A decoration that sets a record's layout is kept for the grammar: the `aligned`
and `packed` entries of an `__attribute__` (the others are removed, except
those that change a size or a layout the grammar does not model, `mode`,
`vector_size`, `ext_vector_type`, `ms_struct`, `gcc_struct` and
`randomize_layout`, which are kept so the grammar refuses the declaration by
name instead of reading it at the wrong size),
`_Alignas`, and `__declspec(align(N))` spelled as `aligned(N)`, moved after the
keyword when it comes before `struct` or `union`, where MSVC reads it as the
record's (`kuna_cheader.rs (undecorated)`). An alignment written as an integer
constant expression is folded like an array bound. The grammar reads them after
`struct` or `union`, after the tag and on a member; after the closing brace it
reads an `__attribute__` as the record's, and leaves an `_Alignas` there to the
member or object it aligns, as C does. A record that carries one is laid out as
C does (`kuna_recordlayout.rs`): a member's alignment is its type's, 1 when the
record or the member is packed, raised to any alignment the member states; a
member starts at the next multiple of its alignment; the record's alignment is
the largest of its members' and its own, and its size is rounded up to it.
`struct Item { unsigned char tag; _Alignas(16) unsigned int value; }` puts
`value` at 16 and is 32 bytes, as the compiler lays it out, and a getter reading
offset 16 prints `p->value`. An alignment is a power of two or the alignment of
a type, `_Alignof(type)`; GCC's `__alignof__` is a type's preferred alignment,
which on i386 differs from the one a record uses for `long long` and `double`
(and arrays of them), and is refused where they differ. A decoration the layout
has no reading for refuses the declaration rather than giving it the natural
layout: on a record with bitfields, on an enum, `aligned` without a value (the
target's largest alignment), on a record larger than 2 GiB, and on a typedef
whose alignment it would change (a tagged record the typedef defines stays
defined; an anonymous one is dropped, and a declaration that names the refused
typedef is refused with it). A decoration on a record named without its body
before the record is defined (`struct __attribute__((packed)) s;`) is refused
too: clang lays the later definition out by it and GCC ignores it, so the
layout depends on the compiler; that definition itself is laid out as GCC lays
it out. Once the record is defined, or on a parameter, a decoration sets no
layout and is dropped, as both compilers ignore it. A record with no decoration
keeps the grammar's own layout. A struct may end with a flexible array member
(`T data[]`, including as its only member or with fixed inner dimensions such as
`int rows[][4]`, after bitfield members, and combined with `packed`/`aligned`
decorations): its offset is
aligned after the fixed members, its alignment contributes to the struct's
alignment, it contributes zero bytes to `sizeof`, and the completed struct is
marked `variable_length` with a one-element trailing array field so offset
lookups resolve the member name. A flexible array that is not the last member,
sits in a union, has a bitfield width (`int a[] : 3`), has an incomplete or
`void` element type, or stands alone outside a struct is refused. GNU's
zero-length array (`T data[0]`) is read as a flexible array member, which is
how GCC and Clang lay it out as a struct's last member; elsewhere it is refused
with the flexible array's reasons. A parameter is the exception
(`decompiler/crates/kuna-console/src/grammar.rs (CParse::array_parameter)`): one
declared as an array of unknown size, named or not (`char *const argv[]`,
`int m[][4]`, `char *[]`), is a pointer to its element type qualified by the
qualifiers inside its brackets, as C11 6.7.6.3p7 adjusts it, so a declaration
`prototype` or a header states with it is not refused. An array of `void` or of
functions, or one whose inner dimension is unsized, is still refused, and a
sized array parameter keeps its array type as upstream's grammar reads it.

The grammar reads MSVC's `__declspec(align(N))` where it reads `aligned(N)`; one
just before `struct` or `union` sets the record that keyword introduces, as
MSVC and Clang read it, and any other `__declspec` entry is refused by name. A
`#pragma pack` reaches the grammar as C99's `_Pragma` operator at the front of
a declaration (`_Pragma("pack(push, 1)") struct Hdr { .. };`, the one string
literal the grammar reads): `pack(N)` and `pack(push, N)` for N of 1, 2, 4, 8
or 16, and `pack()` or `pack(0)` for none. Every record the declaration defines,
nested ones included, is laid out with each member's alignment capped at N, as
GCC and Clang do; the record's own stated alignment still applies on top, so
`struct __attribute__((aligned(16)))` under `pack(2)` has its members at
2-byte steps and is 16-aligned. A pack that caps no member leaves the record on
the grammar's own path. One declaration has no pack stack, so `pop`, a named
push and any other pragma are refused, as is a `_Pragma` inside the
declaration, a record with bitfields under any pack (GCC and Clang then drop
the padding that keeps a bitfield inside one unit of its type, even where the
pack caps nothing: `struct { char a; int b : 30; char c; }` is 8 bytes under
`pack(4)` or `pack(16)` and 12 without one), and a pack that
would lower a member's stated alignment (its own `aligned`, `_Alignas` or
`__declspec(align)`, or that of a record type it holds, an array of one
included, whose alignment exceeds its members'): GCC and Clang lower it, MSVC
keeps it, and the grammar does not know the target's compiler
(`kuna_recordlayout.rs (pack_caps)`).

The loader follows the header's `#pragma pack` lines and leading
`_Pragma("pack(..)")` operators in order, with the `push`/`pop` stack and
named entries the compilers keep, and states each declaration that defines a
record behind a `_Pragma("pack(N)")` for the pack in effect
(`kuna_cheader.rs (PackState)`). It keeps the stack four ways. GCC and Clang
disagree on a few forms: GCC ignores `pop, N` and `pop, name, N` where Clang
pops and then sets N, GCC reads `push, N, name` as `push, name, N` where Clang
ignores it, GCC pops one entry for a `pop, name` no push gave where Clang
ignores it, and Clang expands a macro in the pragma where GCC reads the name
as written; both ignore a value other than 0, 1, 2, 4, 8 or 16, an argument
that is neither a name nor an integer literal, a `pop` on an empty stack and
any other malformed pragma. The loader keeps the object-like macros the
headers `#define` for that, and a macro it cannot expand (a function-like one,
or one defined under an `#if`) leaves the Clang reading open to every pack. A
directive continued over lines ending in `\` is read as one line. And a
header read without its preprocessor
leaves its `#if`s unevaluated, so a pragma under an `#if`, `#ifdef` or
`#ifndef` (other than an include guard, an `#ifndef X` or `#if !defined(X)`
whose next directive is `#define X`) may or may not apply: Windows and macOS
packs in a portable header usually stand under one. The stack is kept as
each compiler reads it, each with every such pragma followed and with none of
them. Where the four readings give one pack, the record is stated under it.
Where they differ, it is stated behind the kuna form `_Pragma("pack(0|8)
<reason>")`, naming the candidate packs and the pragma that split them, and
the grammar refuses the record unless no candidate caps one of its members, in
which case every reading gives the natural layout (`kuna_recordlayout.rs
(pack_for_record)`). Under `--types-cpp` the preprocessor has already decided
every `#if`, and its output keeps the `#pragma pack` lines and, with the `-dD`
kuna adds, the `#define` lines. A `#pragma pack`
line inside a declaration (between a record's braces) is left there as a
`_Pragma` for the grammar to refuse, since GCC applies the pack in effect at
the record's closing brace and Clang the one at its opening, and the stack
moves on after the declaration.

The header's directives are placed ahead of the caller's own, whatever the
order of the flags, and program-scoped directives are applied in order, so an
`--assert prototype` for the same function is applied last and wins. A header
prototype is otherwise a `prototype` directive like any other: it outranks the
signature DWARF and the built-in library tables give the same name, and it is
not checked against the code, so a header that does not match the binary is
believed. Types go the other way: the grammar does not redefine a completed
record or an existing typedef name, so a type that DWARF, a built-in table or
an earlier header defined keeps its first definition and the header's is a
`rejected` row. Each
directive's report row carries `--types <file>:<line>:` and the declaration; a
declaration the grammar refuses is a `rejected` row and a warning, the others
still apply, and such a row never fails the run, under `--assert-strict` too:
a header is loaded as far as it parses.

(kuna) **CMSIS-SVD register layouts (`--svd`).** `kuna_svd` turns one caller-supplied
device description into program-scoped `data` assertions. It resolves explicit
`derivedFrom` inheritance, then applies the enclosing register-size defaults.
Each address is the sum of the peripheral base, enclosing cluster offsets, the
register offset, and each array index times its stride. The first non-alternate
definition at an address takes precedence over an alternate definition. Each
register is a volatile unsigned scalar of its declared size; neither
read-only access metadata nor a reset value makes it constant. The assertions
are applied before explicit `--assert` declarations. The loader mapping and
instruction-level access widths are unchanged.
Register fields also supply `mmio-mask` assertions keyed by the register's
address and byte width. Field geometry comes from `bitOffset`/`bitWidth`,
`lsb`/`msb`, or `[msb:lsb]` and uses bit strides for field arrays. A mask
described by different field names in one register is not supplied. If
several register views share an address, their widths and field masks must
agree before a mask is supplied; the primary register name is still used.

A `flow` directive is the sharpest of the function-scoped ones, and the only
one that changes which bytes are in the function at all. P2 classifies the flow
out of each instruction — branch, call, call-that-does-not-return, return — and
`FlowInfo::process` consults the per-function `Override` store
(`has_flow_override`/`get_flow_override`, then `Funcdata::overrideFlow`) before it
decides. The directive seeds that store: `assertions::seed_one` resolves the
address in the default code space, maps the caller's word through
`Override::string_to_type` (rejecting anything outside `branch`, `call`,
`callreturn`, `return` with a reason rather than dropping it), and parks the pair
in `FunctionSeed::flow_overrides` for the per-function drive. A caller-stated
flow override takes precedence over an inferred no-return status at the same
call. The script surface reaches the same store through the ported console
command (`kuna-console/src/ifacedecomp.rs (IfcFlowOverride)`), whose facts the
console re-seeds on every IR rebuild; the two surfaces render the same C. Because
the override is read at flow time, a type the engine cannot honour at that
instruction — `call` at an indirect call, which has no destination to make direct —
raises `Could not apply flowoverride`. That refusal REJECTS the directive; it does
not discard the function. `Funcdata::overrideFlow` gives up before it rewrites any
opcode, so the IR that follows is the one the same run without the directive would
have produced: `FlowInfo::process` records the refused `(instruction, flow type,
reason)` on the `Funcdata` (`note_rejected_flow_override`) and flow follows on.
Both surfaces then read that record back — the in-process one directly
(`assertions::record_rejected_flow_overrides`), the script one from the
`Rejected <command>: <reason>` line the console prints under the `decompile`
(`IfcDecompile`) — and turn it into the directive's `rejected` row, which is
`fatal`. This is the one refusal a caller cannot see in the output, so the C comes
back and the exit code carries the verdict. Aborting instead deleted whole
recovered bodies, and on the script surface it deleted them silently: nothing
looks for a `decompile` that raised, so the run exited 0 with the printer's
"structured blocks unavailable" shell and an empty stderr while `--json`, driving
the same engine in process, exited 1 on the same command. Every per-function abort
is now stamped onto the retained `Funcdata` (`set_kuna_pipeline_failure`) so that
shell names its reason, and the script surface reports the raised abort the way it
already reported the swallowed one.

A `callee` directive states where one indirect call goes. The engine cannot
derive the destination of `call *(%rax)`, and it already has the store for it:
the per-function `Override` keeps an indirect-call redirect, which kuna plants
itself when it resolves a call and restarts. The directive plants the same
redirect before flow (`decompiler/crates/kuna-console/src/kuna_calleeoverride.rs
(plant)`). It first decodes the instruction at the call site and accepts an
indirect call or an indirect jump; a direct call, any other instruction and a
destination that is not a function entry are rejected with the reason, and
nothing is planted. A destination is a function name or a `0x` entry address.
The fact is parked on the architecture under the entry of the function that
holds the call, and P2 turns the call into a direct call to the callee, or the
jump into a tail call (02, *Call sites*). The script surface lowers the
directive to the console command `override indirect <callsite> <name|address>`
(`kuna-console/src/ifacedecomp.rs (IfcOverrideIndirect)`), which calls the same
`plant`. A call site the function's flow does not reach cannot be seen before
flow, so the engine records it on the `Funcdata` after the follow and both
surfaces turn that record into a `fatal` rejection, as they do for a refused
`flow` (`assertions::record_rejected_callee_overrides`, and the console's
`Rejected override indirect ...` line). The planted redirect is consulted before
any resolution of kuna's own, so the statement outranks a destination kuna
would have recovered (the import a GOT-slot call loads). Two `callee`
directives for one call site leave the later one planted; the same function
reports the earlier one rejected.

A `data-name` directive states the name of program data and nothing else of it
(`decompiler/crates/kuna-console/src/kuna_dataname.rs`). `data` declares a
global, so it states a type, an extent and a lock, and each changes the C. Here
a symbol that starts at the address is put in the global scope under the name
with the type and locks it has. An address no symbol covers gets no symbol, as
one of any size would split or join the accesses there: the name is kept in
`Architecture::stated_data_names`, by offset in the default data space, and
`printc.rs (global_data_name)` prints it where it would spell `dat_<address>`.
The map also has the scope and the name a symbol there had before. A lookup by
name (`ConsoleProgram::lookup_data_alias`) finds the address. The last name
stated is the one the address has. A `data`, `import` or `function` directive
after it that is declared at or over the address (`kuna_dataname::forget_under`),
or a function whose extent covers it, removes the name, and a symbol there takes
back the name it had before the first `data-name` (`StatedDataName::before`)
when it is code or an import that is declared. Data with a
symbol of its own keeps its name inside a `data` object. The `data-name`'s
outcome stays `applied` and its detail says that it no longer holds
(`kuna_dataname::settle`). A later directive of those three that gives something
else the name is rejected, as the name is in the other order, and so is a C
declaration that gives it to a type or an enumeration's constant
(`grammar.rs (CParse::check_not_data)`). `kuna decompile` runs the directives as a
console script and keeps no program, so it reads the detail off the directives
(`assertions.rs (note_replaced_data_names)`): a later one at the address, or a
function whose stated range has it, but not a wider object that starts before it.
Rejected, each with why: an address with no byte of the image, in a function's
code, in an import's slot, or inside a larger object; a name that is no C
identifier, names a type or an enumeration's constant, is a macro of the
exported header (`kuna_callprototypes::header_macros`), or is something else's in
the program; and a target whose data is in a space of its own or is addressed by
words. A function's parameter or local may still have the name. Its C then
qualifies the data's (`::name`) or gives the local a suffix (`v1_1`), as it does
beside a symbol.

An `import` directive states what the loader would have read from an import
table entry: the pointer word at `<slot>` holds the address of the external
function `<name>`. It exists for an image whose table no longer says so. A
protector that rebuilds the import directory keeps the program's slots and their
references but drops their names (Themida lists one import per DLL); a program
that fills a table from `GetProcAddress` or `dlsym`, or an image dumped from
memory, has slots no table describes at all. The fact is committed in the
loader's own model of an import slot
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::declare_import)`):
the `externref` property is painted over the word, a `FunctionSymbol` named
`<name>` is mapped at the slot (renaming one already there), the slot joins the
import-slot set so the whole-binary inventory does not decompile it as a body,
and the name's built-in libc signature is parked on the symbol as a declared
function's is. `ActionDeindirect` then resolves any `CALLIND` whose target is
the slot's contents through its `isPersist() && isExternalRef()` arm, exactly
as it does for a slot the PE or Mach-O tables named, so native calls through the
slot and the calls a devirtualized function makes through it (10, section 10.2)
both print as calls to `<name>`. A data symbol already covering the slot keeps
its name for the slot's own reads and writes; the property is ORed into it by
`Database::kuna_add_range_property`, because upstream's `setAttribute` masks
`externref` off (only an `ExternRefSymbol` carries it there). The script surface
lowers the directive to the console command `map import <slot> <name>`
(`kuna-console/src/ifacedecomp.rs (IfcMapImport)`), which calls the same method.

A `call` (or `callreturn`) override carries one more fact with it: the RET-call
chain it starts. `push <continuation>; push <target>; ret` is a call spelled
without a `call` instruction — the `ret` pops `<target>`, and the callee returns
to `<continuation>`, which is the address of the instruction right after the
`ret`. A body built out of them is one such `ret` per callee, and reclassifying
one link is not enough: P2 resumes at the continuation exactly as it should, meets
the next link's `ret`, and ends the flow there, so everything past the first
recovered call is dead and prints as `return;`. The caller gets one call and no
evidence the chain exists. So both surfaces extend the directive before they seed
it (`decompiler/crates/kuna-console/src/kuna_retcallchain.rs
(kuna_chain_sites)`): a straight-line walk from the function's entry decodes each
instruction through a `PcodeEmit` that records each raw op and how the
instruction leaves, follows an unconditional direct branch, falls through
ordinary instructions, and stops at conditional or indirect control flow. A
single scanned path cannot prove that stores after a conditional dominate a
later RETURN. At each `CPUI_RETURN`, a deliberately small affine provenance
walk must prove that RETURN's destination came from a LOAD of a slot written in
the current straight-line run, and that the immediately adjacent continuation
slot contains this `ret`'s OWN fall-through address. Address equality alone is
not evidence: `push $next; add $word,sp; ret` discarded the matching slot, and a
store of `$next` to unrelated memory does not feed RETURN. An ordinary epilogue
has no in-run store feeding its popped value. A real `call` clears all
provenance because its callee may mutate the stack and volatile registers. The
walk clears provenance at every accepted link,
stops at the first `ret` that fails the test, at an indirect branch, at a decode
failure, at an address it has already decoded, and at the site/instruction caps;
and it reports nothing at all
unless the overridden address is itself one of the links it found, so a `flow
<addr> call` anywhere in ordinary code extends to nothing. The affine state
tracks COPY and constant INT_ADD/INT_SUB through the stack register, exact
STORE/LOAD slot identity including the p-code input-0 memory-space ID, overlap
invalidation, and the final RETURN input.
Constants used in affine arithmetic are sign-extended from their p-code
varnode width, so `[eax-4]` aliases the continuation at `entrySP-4` instead of
becoming a distant positive address. Register invalidation is byte-overlap
aware: a partial write to SP invalidates ESP-derived values and store facts.
An unknown pointer store clears remembered store facts; an unsupported
`CALLOTHER` clears all remembered provenance. Both the
ported console command and the in-process seed run it, so the script and
`--json` surfaces render the same C. Measured on the round-9 witness (`docs/re-needs/
flow-call-override-retain.md`): one directive against a 22-link body, which went
from `LoadLibraryA(s_40151e);` to the whole self-unpacking sequence.

The same bounded walk recognizes a chain reached from the function entry
without a directive (`kuna_entry_chain_sites`; the P2 `entryretdispatch`
recovery, DIV-168, always on). Before the shared
decompile step follows flow, every recognized link without an explicit caller
fact is seeded as `call`. Caller-stated flow classifications own their sites;
in particular, explicit `flow <site> return` vetoes an automatic CALL and is
not redundantly sent to the engine as a RETURN override on a raw RETURN. This
is deliberately not a general computed-RETURN conversion. A plain `ret`, a `ret N`, a return
through the incoming return-address word, a discarded exact-fall-through push,
an unrelated exact-fall-through store, and a computed return whose source lacks
the adjacent in-run store pair produce no sites and keep RETURN semantics. The
console's prefollowed-IR fast path is declined only when
the entry scan finds a link, because that IR was followed before the
derived calls were known. The site and instruction caps, continuation clearing, opaque-flow
stops, and multi-link behavior are the same code as the explicit override path
rather than a second recognizer.

The same provenance has a separate one-store classification, the
`pushimmediateret` recovery (DIV-170, always on). When RETURN pops the sole current-run
stack store and that exact store is an immediate, the shared decompile step
seeds BRANCH rather than CALL, with no fall-through and without registering the
target as a function. A second same-stack store declines so the adjacent-pair
form above cannot be stolen. As with `entryretdispatch`, any caller-supplied
flow fact at the RET wins; explicit RETURN is a clean veto. The complete P2
proof and negative boundary are specified in chapter
[02 — Lift & flow recovery](02-lift-and-flow.md).

A `readonly` range is the one directive whose effect depends on a second switch:
folding a read-only load into the value behind it is
`ActionVarnodeProps`/`Funcdata::fillin_read_only`, gated on the program-wide
`readonly` option, which is default-off. Asserting a range therefore turns that
option on for the run — a directive that paints a property and then declines to
act on it would be the accepted-and-inert failure this plane exists to end — and
it is applied ahead of the caller's own `--option`s, so an explicit `--option
readonly off` still wins. The reverse composition is not equivalent: the option
alone folds only what the loader already marked (section flags), which is why
`.data` that nothing writes needs the range and not the switch.

There is deliberately no `global` directive. `global add`/`global remove` are the
console commands `phases.toml` names as the `code-data-partition` exposure and
they are wired here onto `Database::add_range`/`remove_range`, but every stock
cspec's `<global>` already claims the whole default data space (`<range
space="ram"/>`), so on any ordinary image an added range was global before the
caller spoke; only the removal direction moves the C. Exposing an assertion that
is measurably a no-op would be the same failure the plane is built to avoid.

(kuna) **Load-time env bridges.** Loader gates are consumed *inside* the
bootstrap — before any console `option` line can possibly run — so the option
surface alone cannot deliver them; each is bridged through a process environment
variable exported first. Both CLI paths use the bindings and value conversions
in `decompiler/crates/kuna-cli/src/loadtime.rs (binding, settings)`:
`apply_to_command` configures the console subprocess, and `apply_to_process`
temporarily configures the in-process loader. Repeated options keep their final
value. An omitted option leaves the inherited environment alone; an explicit
`macho-arm64e off` exports the off-token the loader reads. `LoadtimeEnv` restores inherited
values, including non-Unicode values, when the load returns or unwinds. The
conversions preserve each loader's accepted tokens and fallback behavior;
runtime option validation remains separate.

The default-on and opt-in boolean loader gates share
`decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs (env_toggle)`.
They trim Unicode whitespace and compare ASCII case-insensitively: `off`, `0`
and `false` disable; `on`, `1`, `true` and the empty string enable. Missing,
non-Unicode or unrecognized values retain that gate's default. Gates with
different vocabularies, such as relocatable-object loading, keep their own
conversion rules; these permissive loader tokens do not change the strict
runtime `on_or_off` parser.

| env var | option | read at |
|---|---|---|
| `KUNA_IFUNCFPRET` | `ifuncfpret` | x86-64 IFUNC (`R_X86_64_IRELATIVE`) stub naming, `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_ifuncfpret.rs (IFUNCFPRET_ENV)` |
| `KUNA_PPCAPU` | `ppcapu` | PowerPC32 ELF selection from APU requirements and the embedded ABI flag, `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_ppcapu.rs (PPCAPU_ENV)` |
| `KUNA_CALLTARGETTYPE` | `calltargettype` | DWARF `DW_TAG_subroutine_type` import as a function prototype (on unless the option is set off, and never for Rust output), `decompiler/crates/kuna-decomp/src/p5_types/kuna_calltargettype.rs (CALLTARGETTYPE_ENV)` |
| `KUNA_MACHO_SLICE` | `--slice` | Mach-O fat-binary slice peel, `decompiler/crates/kuna-console/src/engine.rs (select_macho_slice)` |
| `KUNA_MACHO_ARM64E` | `macho-arm64e` | arm64e spec selection (on by default), `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_macho_arm64e.rs (MACHO_ARM64E_ENV)` |
| `KUNA_ARM_ISA` | `--isa` | explicit ARM/Thumb `TMode` selection over the mapped code ranges, `decompiler/crates/kuna-console/src/engine.rs (ARM_ISA_ENV)` |

The matching `option` is still applied afterwards so the run's configuration
record is honest.

(kuna) **Explicit load options.** The environment is the CLI's channel, not
the only one.
`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_loadoptions.rs (LoadOptions)`
holds every load-time setting: the load-time catalog options, the fat slice,
the `.pdb`, `.fid` and FLIRT paths, the Go release, and the `KUNA_LOAD_OBJC`,
`KUNA_LOAD_STRINGS` and `KUNA_LOAD_MMAP` switches. A library caller passes it
through `decompiler/crates/kuna-console/src/kuna_bootstrap.rs (Bootstrap)`.
Each gate first reads the options in force on its thread (`scoped`) and falls
back to its environment variable only when no options are in force.
Precedence is per load and never a merge. A load with explicit options reads
and writes no load-time environment variable: a field left at its default
means the shipped default, not the environment's value, and an unset ARM ISA
leaves the image's own evidence to decide instead of reading `KUNA_ARM_ISA`. A load
without options puts the environment in force on its thread for the whole
load, whatever another program has in force there, so the CLI and the
`bootstrap_*` entry points read exactly the variables they read before. The
built `Architecture` remembers which kind of load built it. An explicit
program keeps a copy of its options and re-enters them
(`Architecture::load_scope`) around its analysis commit, decompiles, name
lookups, assertions and console commands, so a later load with other options
on the same thread cannot leak into it. An environment program keeps reading
the variables live. A load-time `option` line updates both the program's copy
and the environment variable, so a later `load file` in the session still sees
it. `calltargettype` is the exception: its line sets only the decompile-time
switch, so its load-time half, the DWARF function-pointer mapping, follows the
load's options or `KUNA_CALLTARGETTYPE`, never the console line. Scopes belong
to one thread and nest: the most recently entered live scope is in force, and
releasing a scope out of order removes only its own options.
Kuna enters and leaves its scopes inside each synchronous call; a caller that
enters one itself must not hold it across an `.await` on a shared executor
thread.

(kuna) **Memory-map loading.** A headerless firmware image can be loaded from a
caller-supplied memory map through
`decompiler/crates/kuna-console/src/kuna_bootstrap.rs (Bootstrap)`
(`Bootstrap::memory_map`) and
`decompiler/crates/kuna-console/src/kuna_loadmap.rs (LoadMap)`.
Each backed region carries its own `Arc<[u8]>` bytes so one map can combine
slices of a file, separate firmware banks, or in-memory buffers without Kuna
performing filesystem I/O.
`decompiler/crates/kuna-console/src/kuna_memorymap.rs (plan)` validates the map
against the target address space: at most 1024 non-empty regions that do not
overlap in memory, none of them ending on the last byte of a 64-bit space
(region ends are exclusive); byte-backed regions cannot be volatile; zero-filled regions
may be marked executable (`CODE | NOLOAD`, skipped by raw call-target sweeps,
though an entry the caller places in one is still decoded, reading zeros,
unless a context assignment reads its tokens: the map does not supply those bytes);
at least one executable region is present; and at least one entry or vector table seeds discovery.
`Bootstrap::raw_regions` resolves `--raw-region SPACE:BASE:MODE:FILE` after the
target selects its code space. Code banks join the primary file in that space;
other dumps use `LoadMap::data_region`. A raw view for listing and byte queries
does not require entries and performs no discovery.
Ordinary regions, entries and vector tables attach to the default code space.
`LoadMap::data_region` places non-executable regions in another SLEIGH memory
space. Each space has its own address units and overlap checks. For example,
AVR code word `0x100` and byte `0x200` in `mem` have the same byte offset but
can hold different bytes. `MappedBytes` and `ImageView` walks report byte offsets;
32-bit ARM entries drop bit 0, and the bootstrap's explicit ISA paints the
executable ranges. Read-only and literal-pool folding apply only to byte-backed
regions without write access, so zero-filled RAM or ROM regions never fold to
zero, while volatile regions mark their address ranges with `volatil` so every
peripheral access survives. Entries carry optional names that win over
generated `sub_<hex>` names at `read symbols`.
A map may also declare hardware vector tables through
`decompiler/crates/kuna-console/src/kuna_loadmap.rs (VectorTable)` (`VectorTable::CortexM`),
accepted only on 32-bit ARM in Thumb mode (omitting `Bootstrap::arm_isa` implies
Thumb when every declared table is `VectorTable::CortexM`, while explicit
`ArmIsa::Arm` is refused), decoded in the language's data byte order at unique
4-byte-aligned start addresses inside byte-backed regions, with any stated slot
count in `2..=512` fitting within its region and slot 1 holding a valid Thumb
handler pointer into an executable region. Targets falling inside the table
itself (`[address, address + slots * 4)` when `slots` is stated, or
`[address, vma + 4)` on an unstated scan) are rejected in every slot. Each
table's harvested handlers join the discovery entries, and each declared table's
byte span is excluded from raw linear call-target sweeps so pointer words are
not decoded as instructions. Slot 1 takes `Reset_Handler` and other system
exceptions (slots 2–7, 11–12, 14–15, where slot 7 is ARMv8-M
`SecureFault_Handler`) take their CMSIS names only when no other slot number
across any table points at the same handler; explicit `LoadEntry` names win over
table names even after symbol-name sanitization, and the first table keeps any
CMSIS name two tables would both claim.
A memory-map program exposes its primary regions through
`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::image_view)` for
the view-based reference and string queries, including
`decompiler/crates/kuna-console/src/inspect.rs (function_xrefs_in)`,
`string_uses_in`, and `data_uses_in`.
An access to a separate memory is indexed by that memory and its byte
offset. An AVR `lds` from `mem` does not reference the flash byte at the
same offset. When the default data and code spaces differ, a bare integer
does not establish which memory it names. Direct storage operands outside
the register file and constant load or store pointers do; the latter count
the addressed memory's words.

(kuna) **Pointer-slot scan.** `decompiler/crates/kuna-console/src/inspect.rs (pointer_slots)`
scans an `ImageView` at a caller-supplied byte width (`1..=8`) for words at
`width`-byte-aligned addresses (`address % width == 0`) matching a target set,
returning matched slot addresses per target in ascending, deduplicated order
(unmatched targets are omitted). Returned slot addresses use the view's section
or region address coordinates (byte offsets of the default code space on
`MappedView`, already scaled by `word_size` on word-addressed targets; Harvard
spaces are not disambiguated). Words are decoded in
`ImageView::is_little_endian()` byte order from raw stored bytes, zero-extended
to `u64`, and matched verbatim against `targets` without applying load-time
relocations, scaling by `word_size`, or stripping architecture-specific mode
bits. Over an object file it scans `file.sections()` matching
`SectionKind::Data`, `ReadOnlyData`, or `ReadOnlyDataWithRel`, plus allocated
non-executable, non-TLS, non-compressed ELF array sections by section type
(`SHT_PREINIT_ARRAY`, `SHT_INIT_ARRAY`, `SHT_FINI_ARRAY`); executable sections
(including embedded literal pools), sectionless object files, and Mach-O
sections that `object` reports as `SectionKind::Unknown` (such as
`__DATA_CONST,__const` or `__mod_init_func`) are not scanned, and relocatable
objects with `sh_addr == 0` overlay their sections at `0`. Over any other
`ImageView` (such as `MappedView`) it scans non-code regions that hold backing
bytes (clamped to `ImageRegion::size`). Empty target sets and widths outside
`1..=8` return an empty map, and slots whose byte addresses (`base + skip` or
`slot + width - 1`) would overflow `u64` are skipped.

## 0.3 The IR substrate

Code-type identity distinguishes indirect value parameters from ordinary
pointers even when their lowered types and ABI storage coincide. Interning
must preserve that distinction so declaration order cannot change a call's
source-level argument contract.

When `TransformManager` materializes a lane of an existing varnode, storage
addresses follow the target's byte order, but consumption masks always follow
bit significance. `create_var_replacement` preserves the lane's original
least-significant-byte offset before computing its big-endian storage address,
and passes that preserved offset to `transfer_varnode_properties`. Using the
address offset here would swap the masks of a register pair and allow live
pointer, loop-bound or floating point values to be replaced with zero. This
applies to integer and FPU lanes.

Before `TransformManager` materializes anything,
`decompiler/crates/kuna-decomp/src/substrate/transform.rs (check_free_fanout)`
refuses a transform that would give a free varnode it creates more than one
reader: an undefined temporary or a lane of a varnode that is not an input.
That is the condition `Varnode::addDescend` rejects, and the upstream code only
meets it in `placeInputs`, after `removeOld` and `transformInputVarnodes` have
already destroyed ops and varnodes. Failing first keeps a refused transform free
of side effects, so the rules that treat a failed apply as "no change"
(`RuleSplitFlow`, `RuleSubfloatConvert`) leave the function as it was. A lane of
an input stays allowed, since it becomes an input itself, and so does a
constant, since `opSetInput` gives every reader after the first its own copy
(a lane-split LOAD from a constant address reads its base pointer twice).
`ActionLaneDivide` runs the same check once a trace succeeds and counts a
refusal as a failed trace (chapter 03).

Lookup-only hash maps keyed by engine ids and image addresses (values the
decompiler makes or reads from the binary, so they need speed rather than
collision resistance) hash with
`decompiler/crates/kuna-decomp/src/infra/kuna_fasthash.rs (FxHasher)`,
rustc's xor-multiply hash, instead of the standard library's SipHash. They
are the per-function storage-source, call-transport and storage-write maps of
`Funcdata` (three lookups for every deleted varnode), the region graph's
depth-first visit sets, and the visited sets and memos of the callee vote,
element-pointer, float-register, caller-pointer, partial-global-load,
index-alias and storage-home walks. None of them is iterated in an order that
reaches the output (with SipHash that order already differed between runs), so
the fixed hash changes no result. SipHash cost about 5% of a decompile's
instructions on these maps; the xor-multiply hash costs a small fraction of
that.

Partition lookup in `decompiler/crates/kuna-base/src/partmap.rs
(PartMap::get_value_mut)` returns the value at the greatest split point no
larger than the query, or the default value before the first split. Mutable
lookup handles the default interval first, then borrows the preceding tree
entry directly. It neither clones the split key nor creates split points.

Opcode-name lookup in `decompiler/crates/kuna-num/src/opcodes.rs` searches the
existing name-index table and returns immediately on an exact match. Lookup
is case-sensitive, retains the SLEIGH aliases, skips `BLANK`, and rejects
`UNUSED1` when converting a matched index to an opcode. Enum values and wire
names are unchanged.

Complement lookup returns the complementary opcode and writes whether its
inputs must be swapped. An opcode with no defined complement returns
`CPUI_MAX` without changing the caller's reordering flag.

Integer bit queries in `decompiler/crates/kuna-base/src/address.rs` use Rust's
primitive bit operations. Least- and most-significant-set-bit queries return
`-1` for zero; population count returns zero and leading-zero count returns 64.
The 128-bit operations in
`decompiler/crates/kuna-num/src/multiprecision.rs` convert little-endian limb
pairs to native `u128` values for unsigned comparisons, wrapping addition and
subtraction, and division. Division retains its 64-bit and smaller-numerator
shortcuts. A zero divisor still panics when the numerator fits in 64 bits and
returns the existing low-level error for a wider numerator, without modifying
the result arrays.

Floating-point constant evaluation uses `decompiler/crates/kuna-num/src/float.rs`
(`FloatFormat`). Finite arithmetic uses host `f64`; NaN payloads are canonical.
Square root, ceiling, floor, and rounding preserve an input NaN's sign;
negation flips it and absolute value clears it. Binary arithmetic takes the
first NaN operand's sign in p-code input order. Operations on non-NaN inputs
that produce NaN use the negative quiet encoding pinned by the x86 golden
oracle. This policy is explicit because Rust arithmetic does not guarantee a
NaN result's sign, even across optimization levels of the same compiler.

The per-function IR is one container, `Funcdata`
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (Funcdata)`), owning
slotmap arenas keyed by three generational id newtypes — `VarnodeId`, `OpId`,
`BlockId` (`decompiler/crates/kuna-decomp/src/substrate/context.rs`). Where the
C++ original links objects with raw pointers, kuna links them with arena keys: a
stale handle is a caught lookup failure, not a use-after-free. The arenas are the
varnode bank (`decompiler/crates/kuna-decomp/src/substrate/varnode.rs
(VarnodeBank)` — storage-sorted def/free/input trees), the op bank
(`decompiler/crates/kuna-decomp/src/substrate/op.rs (PcodeOpBank)` — a
`SeqNum`-keyed optree, whose stable key order is what lets a rule-pool cursor
survive op deletion, §0.6, and which counts its own insertions and removals in an
*epoch* so a holder of cached successor ids can tell in O(1) whether the tree
still orders the way it did — `decompiler/crates/kuna-decomp/src/substrate/op.rs
(optree_epoch, ops_after_seq)`), and **two** block graphs
(`decompiler/crates/kuna-decomp/src/substrate/block.rs (BlockGraph)`): `bblocks`,
the CFG, and `sblocks`, the structuring tree — physically distinct, seeded as a
`BlockCopy` mirror of the CFG when structuring begins
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (seed_sblocks_copy)`).

The op bank keeps consecutive sequence numbers in sorted pages, splitting
a page at 128 entries. The tree stores an inclusive upper bound for each page
(`substrate/kuna_opindex.rs`). The key uses address order and unique time.
Inserting a duplicate replaces its op id and preserves the stored sequence
number, including its original order field. A range scan locates the first
page once, then reads consecutive entries across page boundaries.

Basic-block operation orders remain strictly increasing along the intrusive
operation list. Ordinary insertion uses `before + (after - before) / 2`, so odd endpoints
cannot round the new order down onto the predecessor, including near the
unsigned maximum. This preserves distinct positions for variable-cover and
operation-order comparisons. When no integer lies between the neighbors, the
whole block is renumbered
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (bb_set_order)`). An
insertion between two operations spreads the block over the full order space; an
append at the block's end spreads it over the lower half only. Appends approach
the top of the space by halving the remaining gap, so a block renumbered to end
near the maximum would run out of room again within a few dozen appends, and
building a block of tens of thousands of operations would renumber it thousands
of times. With the upper half free, a renumber is followed by roughly 280
appends before the next one. That alone still renumbers a growing block once
per 280 operations, which is quadratic work in a long straight-line block: a
30,000-instruction block took minutes to build. So an append steps by the
smaller of the fixed gap (`0x1000000`) and the order space divided by the
block's operation count. Blocks of up to 255 operations step exactly as
before; a longer block's gap shrinks as it grows, a renumber then leaves room
for about as many appends as the block already holds, and the renumbers of a
block grow with the logarithm of its length.

Heritage prepends MULTIEQUALs to the block. The first takes the midpoint
before the first regular operation. Each new MULTIEQUAL prepended to the
run takes the integer just before the previous head. These operations all
have cover point zero. An ordinary insertion at the beginning still goes
after the run, with the other half of the gap available.

Heritage can place thousands of INDIRECT guards before one call. The first
guard takes the midpoint, leaving room for ordinary inserts that skip back
over the run. Each additional INDIRECT inserted after another guard before
an existing op takes the next integer. This uses the available gap one slot
at a time and avoids repeatedly renumbering the block as the run grows.
An exhausted gap still triggers a full renumber and cover invalidation.
Each guard's cover point remains the effect's order
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (bb_insert_op, op_uindex_code)`).

Deleting a varnode through `Funcdata::delete_varnode` first checks the bank's
deletion precondition: the node must have neither a defining operation nor any
readers. A rejected deletion leaves the node, both bank indexes, HighVariable
membership, and storage-source metadata unchanged. Once eligible, the node is
detached from its HighVariable while its location is still available; an empty
HighVariable is erased, followed by the node and its storage-source metadata.

The Varnode and op banks' `get` and `get_mut` accessors are inlineable, exposing
repeated accesses to the optimizer without changing their lookup contract.
Bounds checks and full-id comparisons remain enabled in release and debug builds;
stale and null ids still return `None`. Retired PcodeOps remain accessible until
the bank is cleared. The checked arena
(`decompiler/crates/kuna-decomp/src/substrate/kuna_checkedarena.rs`) stores each
value in a slot followed by a 64-bit key word. An occupied slot's word is the full
FFI encoding of its live id, so a lookup checks the slot index against the slot
count and compares that one word. The word sits directly after the value's last
fields, which for Varnode and PcodeOp currently include their flag words, so the check
normally reads a cache line the caller touches anyway; there is no separate key
array. A vacant slot's word holds an even version and the index of the next free slot,
which never names the slot itself, and the sentinel slot's word is zero, which no
id encodes, so a checked id cannot match a vacancy. Allocation, free-list order,
version increments and clearing order replicate `slotmap::SlotMap`, so every id is
unchanged, and these two slot types keep SlotMap's slot size.
The record getters `PcodeOp::code` and
`Varnode::has_no_descend` are inlineable as well; `code` still panics if the
opcode has not been assigned.

Registering an input varnode also applies the prototype's saved-register and
return-address effects. This is unconditional registration behavior, not a
separate feature gate; `funcdata_varnode.rs (apply_input_effect_marking)` uses
the canonical `fspec.rs (effect_type)` values rather than maintaining copies.

Symbol lookups in the interval map
(`decompiler/crates/kuna-base/src/rangemap.rs (RangeMap::find_subsorts)`)
start at the first matching key. Up to four matches stay in the iterator
in tree order, so a lookup from either end needs one tree search. With
more matches, a bounded tree iterator covers the entire result including
the first four. Both paths preserve duplicate records and subsort limits.

The varnode bank maintains a location tree for all Varnodes and a definition
tree for inputs and written Varnodes. Free Varnodes have identical relative
order in both indexes: address, size, then creation index. Definition iteration
therefore appends a filtered location-tree view for the free class instead of
inserting and erasing a duplicate definition entry. Free definition bounds are
translated to location bounds with the same inclusion or exclusion; ranges
ending in the input or written class never traverse that view
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (iter_free_def)`).
Creation inserts a free node only in the location tree. Becoming input or written
adds its definition entry; becoming free removes that entry and rekeys its
location entry. Destroying a free node removes only its location entry. Both
logical orders retain the same ids and comparator semantics. Immediate teardown
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs (destroy_varnode)`)
clears the definition and class flags without reinserting a temporary free entry.
High-variable and descendant cleanup read nodes by id, then destruction erases
the retained indexed snapshot; no location or definition query runs in between
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (make_free_for_destroy)`).

The keys (`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (LocKey, DefKey)`)
store integer ordering fields rather than `Address` or `SeqNum` objects. Sentinel
rank and signed space index share a packed prefix, followed by the offset;
flipping the index's sign bit preserves signed order within each rank. The
input/written/free wrap ordering is computed once when a key is constructed,
including the combined input-and-written mask. Location keys also pack signed
size, sign-biased, and the preordered class into a single unsigned prefix.
One comparison therefore retains the original size-then-class ordering,
including negative sizes and extreme range bounds. Converting a location key
to a definition key restores the signed size and class without consulting the
live Varnode.
Storage address, size and creation index are immutable within a Varnode.
The node records only its indexed class (free, input or written) and, for a
write, the defining PC and sequence number. Removal rebuilds the location key
from that snapshot and the immutable fields, then derives the definition key
from it. This preserves the indexed class even if the live flags changed or
the definition was cleared during teardown
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (VarnodeBank::unindex)`).
A write retains the sequence's uniq-only equality check before comparing PC
and time. A free key uses the creation index as its uniq field and an input
takes a null sequence. Reindexing reuses the reconstructed address and size
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (LocKey::with_class)`).
Insertion takes a single location-tree descent
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (VarnodeBank::xref)`).
The equivalent-node lookup and insertion share one search, and the subsequent
`insert` flag is outside the key's input/written mask.

The definition index keeps its input range current. A query that reaches
the written range builds that part of the index from the installed location
keys, then later inserts and removals update both orders. An input lookup
that finishes before reaching writes does no work on the written range.
The shared lower bound of the written range also splits reverse iteration
and queries that span both ranges
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (VarnodeBank::written_defs)`).

The first two reader ids fit inside the node. Additional reads spill into an
ordered list, including repeated reads by the same operation. Together the
smaller snapshot and reader list reduce a Varnode arena slot on x86-64
from 232 to 184 bytes including its key. A Varnode with a live range or a
dynamic symbol owns a separate record for both. Removing the range preserves
any symbol binding and releases the record if neither remains. Keeping that
record out of the arena reduces each slot by another 24 bytes on x86-64
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (VariableMapping, Varnode::clear_cover)`).

A PcodeOp stores the opcode id directly and shares the standard `TypeOp`
for that opcode. Supplied descriptors with a different name or flags, and
owned names, stay attached to the individual op. This leaves room for two
nullable inputs in the record without increasing its size on x86-64.
Further inputs, custom descriptors and the previous and next links of the
opcode dispatch list share one optional allocation per op. The first extra
input fits in that allocation. The block and insertion list links stay in
the arena record. Shrinks and erases clear
unused inline slots so out-of-range reads still return no value
(`decompiler/crates/kuna-decomp/src/substrate/op.rs (PcodeOp, shared_opcode)`).
A big function's banks hold millions of Varnodes and ops at once, retired ops included
(heritage's placeholders and guards in serde-hkx 0.7.3's `hkxc.exe`, `0x1406198f0`,
put 10.8 million Varnodes and 4.3 million ops in the arenas in one pass), so these
changes save space per Varnode and an input allocation on unary and binary ops.

The workspace enables the `union` feature of `smallvec`. A small vector uses
its capacity to distinguish inline and allocated storage, saving one word
per vector without changing the inline limit or iteration order.

A Varnode created without a data-type has the unnamed unknown base of its size
(`Datatype::is_unknown_placeholder`), and it allocates that 168-byte skeleton the
first time its type is read, not when it is created
(`decompiler/crates/kuna-decomp/src/substrate/varnode.rs (unknown_skeleton)`).
Most such Varnodes are retyped before anything reads the skeleton, or are never
read at all, like the iop annotations of call guards; nonzero-mask propagation,
which visits every Varnode before type inference, reads an input's type only when
it is type-locked (`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
(Funcdata::calc_nz_mask)`). Each skeleton still belongs
to exactly one Varnode: merging and retyping compare types by identity, so
sharing one skeleton per size would let two unrelated unknown-typed variables
compare equal and merge. In libpython3.11's `0x3b72c0` the guards' outputs and
annotations held 1.9 GB of skeletons at the first full heritage pass.

Read-only block queries walk the stored Varnode descendants without copying
them. Common-subexpression lookup returns the first eligible equal op in that
sequence; earliest-use lookup instead compares block-local op order. The common
subexpression query still checks its op, Varnode and optional cutoff before
walking descendants, including when the descendant list is empty.

Nonzero-mask propagation appends descendants directly to its local worklist
after updating the output mask. Stored descendant order and duplicate reads
are preserved; iterating the successors does not mutate the IR. The initial
alive-op snapshot remains because the depth-first walk updates op marks.

Every cross-arena mutation routes through `Funcdata` — Rust cannot hold two
`&mut` arenas through a method on one of them, so the op-in-block primitives the
C++ splits between `Funcdata` and `BlockBasic` are all `Funcdata` methods here
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (bb_insert_op,
bb_remove_op)`).

Call/store membership and operation positions carry a per-function revision
(`Funcdata::affecting_ops_revision`). Moving or removing a call/store, changing
its opcode, renumbering operations, mutating the basic-block graph, or changing
the call-specification list advances it. Chapter 06's intersection cache checks
this revision before reusing its saved call/store positions or crossing verdicts;
the merge engine can be temporarily borrowed out of the function while these
mutations occur, so invalidation is checked on the next query.

**Phi arity tracks in-degree, and the marker run is not a place to look it up.**
A basic block's MULTIEQUALs carry one input per in-edge, in edge order, so CFG
surgery that severs an edge must drop the matching slot from every phi in the
target — `decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(branch_remove_internal, block_remove_internal)`. Both scan the target's whole op
list for the opcode rather than walking the leading run of markers and stopping at
the first op that is not one, because that run is not stable: a phi can be
rewritten into an ordinary op **in place**, keeping its position among the markers
— `op_zero_multi` turns a 1-input MULTIEQUAL into a COPY, and the stack-pointer
solve rewrites a solved phi into an `INT_ADD`
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_stackptr.rs
(analyze_extra_pop)`). A resync that stopped there would leave the phis behind it
claiming an edge the block no longer has, and the next pass to index a phi slot as
an in-edge — `descend2_undef`, reached from the unreachable-block sweep — would
read past the end of the edge list.

**The impl map.** `Funcdata` is one struct whose `impl` blocks are split by the
phase that owns the mutation — the split is itself the documentation of which
phase mutates what (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs`,
module docs):

| impl block | owns |
|---|---|
| `decompiler/crates/kuna-decomp/src/substrate/funcdata.rs` | construction, arenas, flags, `clear` |
| `decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs` | op creation/mutation primitives |
| `decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs` | varnode creation/lookup primitives |
| `decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs` | CFG surgery + the jump-table drivers |
| `decompiler/crates/kuna-decomp/src/substrate/funcdata_encode.rs`, `decompiler/crates/kuna-decomp/src/substrate/funcdata_printraw.rs` | marshaling, raw printing |
| `decompiler/crates/kuna-decomp/src/p2_lift/funcdata_resolveflow.rs` | flow resolution (P2) |
| `decompiler/crates/kuna-decomp/src/p5_types/funcdata_union.rs` | union facet resolution (P5) |
| `decompiler/crates/kuna-decomp/src/p6_variables/funcdata_facing.rs`, `decompiler/crates/kuna-decomp/src/p6_variables/funcdata_merge.rs`, `decompiler/crates/kuna-decomp/src/p6_variables/funcdata_spacebase.rs` | variable/merge/stack tiers (P6) |
| `decompiler/crates/kuna-decomp/src/p9_emit/coreaction_casts.rs` | cast insertion hooks (P9) |

**Data types are shared IR, not per-function state.** The type factory
(`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (TypeFactoryImpl)`) is one
`Rc` owned by the engine and shared into every per-function handle
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (build_arch_handle)`),
so a type interned while decompiling one function — or committed by a prototype
lock — is the same object every later function resolves. Chapter 05 owns the
lattice; here it only matters that `Datatype` handles cross function boundaries
and IR arenas do not.

## 0.4 The knowledge plane (P0)

P0 is everything that outlives a function's IR — the plane a restart re-reads
and an agent writes:

- **The symbol database** (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
  (Database, Scope)`): symbols in a namespace-scoped hierarchy, mapped to storage
  by range-tree `SymbolEntry`s, plus the boolean property map (read-only /
  volatile paint). Populated by the loader-symbol read and the analysis commit
  (§0.1); queried by name, address, containment, or property, walking the scope
  chain exactly as the upstream `stack*` helpers do.
  A qualified symbol name is nested by splitting it on every `::`
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
  (find_create_scope_from_symbol_name)`), one Scope per component, and an **empty**
  component — `a::::b`, `::b` — cannot name a Scope: `attach_scope` rejects it.
  That rejection is raised while the loader symbols are being installed, i.e.
  inside the architecture build, so it does not cost one symbol — it escapes the
  build, and every command answers `could not build an architecture for <binary>:
  Non-global scope has empty name` and emits nothing. (Answering with the reason
  attached is what DIV-90 gave the subprocess surface, which until then replaced
  it with a fixed string — so this symptom, which `docs/options.md` publishes as
  the trigger for the repair, was unmatchable from the surface an
  agent is most likely driving.) Symbol-name bytes are attacker-controlled data
  that no header check
  validates, which makes that a denial-of-analysis primitive a hostile binary can
  buy for a few `.strtab` bytes. The repair
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_symbolnamerepair.rs`) skips
  the degenerate component instead, so the symbol keeps the rest of its scope path
  and the load survives; only the empty component is treated as degenerate, since
  every other string names a Scope perfectly well however strange it looks.
  The scope path is not the only thing a name's bytes reach: the same string is
  printed into emitted C, and nothing on the way validates it.
  `symbolnamechars` (off|safe|ident, default safe;
  `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_symbolnamechars.rs`) is the
  character half of the same problem, and it sanitizes at the mint rather than at
  the printer for a reason that is about the control surface: `kuna decompile
  <name>`, the console's `load function` and the DB scope path all key on the
  string the symbol table holds, so a printer-side rewrite would put a name in
  the `.c` that cannot be handed back. Chapter 01 §1.1 states the byte-level
  behavior; here it only matters that the name in `prog.symbols`, in `kuna
  functions`, in the `.c`/`.h`/`.asm` export and in the Scope chain is ONE
  string, and that it is decided before the symbol reaches this database.
  The same split is also a **resource** seam, and a second gate bounds it.
  Nothing limited how many components a name could have, and a `Scope` is not
  cheap — a range list, three ordered maps, two strings and a per-address-space
  map table, about 1.5 KB resident — so one name bought one `Scope` per `::`
  without limit, and the interning key includes the parent, so even a repeated
  component name allocated a fresh `Scope` at every level. That made a symbol
  name a roughly 498-fold input-to-RSS amplifier: 600 KB of `.strtab` in a single
  name cost 292 MB, and the whole-binary path is quadratic in depth on top of
  that, so tens of kilobytes already bought a stall of tens of seconds.
  The scope bound (256 components, always on;
  `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_symbolnamebound.rs`) caps
  the scope-component count, and with it each component's length and the whole
  scope path's length. A name over a limit is **folded**, not truncated: the
  dropped run of components collapses into one synthetic component carrying a
  hash of the exact bytes it replaced, so two names that differed only inside the
  folded region still differ, and two symbols that share a scope path but differ
  in their base name still share the folded scope. The base name is never
  rewritten — it nests no `Scope`, so it was never the amplifier. The hash is
  written out in the module rather than taken from the standard library's default
  hasher, whose per-process seed would make the folded spelling differ between
  runs and turn every golden comparison into noise. The fold is applied
  identically on the **read** path
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
  (resolve_scope_from_symbol_name)`) and at the loader's own name list, and it is
  idempotent, so a symbol installed under a folded path is addressable by the name
  the binary spells *and* by the name the listing renders, and one spelling
  reaches every surface. The defaults are set from measurement, not from taste:
  over 1,683,515 demangled names — the repo fixtures, fourteen large C++ objects,
  nine rustc-built binaries, and the sixty largest system objects — the deepest
  `::` nesting is 21 (a Rust name; C++ never exceeds 6), and over the DWARF names
  of a rustc binary it is 79, because the DWARF path does not strip template
  arguments and every `::` inside `<…>` counts. The longest scope component is
  exactly 256 bytes, which is where rustc's own mangler truncates, and the longest
  name of all, 1,780 bytes, carries no `::` at all and so is not a scope path in
  the first place. The ceilings sit at 256, 1024 and 4096, three to four times
  above each, and the fold is therefore unreachable in practice; `off` restores
  the unbounded behavior exactly, for reproducing a report.
  The bound caps what **one name** costs, not what a symbol **table** costs.
  The amplifier is per-`Scope`, so the same `.strtab` bytes spent on many
  moderately deep names buy the same memory — 3,000 distinct 64-component names,
  1.9 MB of ELF, cost 343 MB with the gate on or off, since none of them reaches
  the ceiling and none of their scopes can be shared. Closing that needs a cap on
  the total `Scope` population, or a cheaper `Scope`; what this gate closes is
  the reported primitive, one name turning 600 KB of `.strtab` into 292 MB, and
  the quadratic whole-binary blowup that rode on it.
- **The Override store** (`decompiler/crates/kuna-decomp/src/p0_knowledge/overrides.rs
  (Override)`): per-function commands that override pipeline decisions — flow
  reclassification, direct-call redirects, prototype replacement, multistage
  jump-table requests, dead-code delays, forced gotos, and (kuna) per-call-site
  output type locks (`insert_output_typelock`, applied by the P5
  `sitetypelock` action — chapter 05). Its defining property is
  that it **survives `Funcdata::clear`**
  (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (clear)` resets the
  arenas and analysis state but not the override store): a mid-pipeline pass that
  discovers a decision too late writes the correction here and requests a
  restart, and the restarted run reads it back (§0.7).
- **The typed assertion facade** (`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_assert.rs
  (validate_assertion, Dispatch)`) (kuna): `kassert <phase> <subphase> …`
  validates a request against the phase registry, computes the *reported* minimal
  rewind scope, logs it, and routes it to whichever battle-tested store already
  implements it (Override, proto locks, retype/rename, an option). It adds a
  model over the stores, not a new mechanism.
- **The option surface** (`decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs
  (OptionDatabase, KUNA_OPTION_NAMES)`): upstream options dispatch by registered
  element id through `OptionDatabase::set`; the kuna-added options are an
  allowlisted name set routed to
  `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_option_dispatch.rs
  (set_kuna_option)`, which writes the live flag the consuming pass reads.
  The handler declaration generates both the dispatch and its name allowlist;
  adding a handler cannot leave those two out of sync. Catalog metadata remains
  independent, so `kuna catalog --check` compares the documented options against
  the implemented handlers. The machine-readable
  catalog rows — values, defaults, tier, symptoms, flip guidance — are generated
  into `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_phases.rs
  (SETTABLE_TABLE, emit_catalog_json)` from `decompiler/crates/kuna-decomp/phases.toml`
  by `decompiler/crates/kuna-decomp/build.rs`. The build uses the TOML parser
  with a typed schema in `decompiler/crates/kuna-decomp/build/registry.rs`:
  row order is preserved, required fields have explicit types, and duplicate or
  unknown fields are rejected. Live mappings must supply all three fields or
  none. The rendered catalog is
  [docs/options.md](../options.md) and this spec never duplicates its metadata.
  Default CLI catalog discovery calls the static emitter in-process: no console
  subprocess, binary input or SLEIGH tree is needed. An explicit `--decomp-dbg`
  override, or a non-empty `KUNA_DECOMP_DBG` when the flag is absent, selects the
  external console's catalog instead; a missing selected binary remains an error.
  Text and JSON retain the same rendering and tier filters on both routes.
  `--check` compares the selected catalog with this CLI build's registered handlers;
  `--markdown` always renders the local table. The compatibility flags `--engine`
  and `--sleighpath` do not themselves select the external route.
  The CLI parses catalog JSON with the standard JSON parser while preserving
  field order, duplicate keys, and number spellings for its existing renderers.
  Conversion is bounded to 128 nested containers and rejects malformed or trailing
  content. The parity command separately validates its baseline's required
  string-valued passing set: invalid records are errors, not empty expectations.
  CLI JSON rendering uses one traversal for compact, indented and sorted output
  (`decompiler/crates/kuna-cli/src/jsonfmt/writer.rs`). Numeric tokens retain
  their original spelling; string escaping remains ASCII-safe, including UTF-16
  surrogate pairs for non-BMP characters. Unsorted objects borrow their stored
  field order directly. Sorted output orders borrowed field references stably,
  preserving duplicate-key order, and applies the same policy to nested objects.
- **Modes (option presets)** (kuna)
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/modes.rs (MODE_TABLE, mode_overrides)`,
  applied by `decompiler/crates/kuna-decomp/src/infra/architecture.rs (apply_mode)`):
  a *mode* is a named, ordered list of `(option, value)` overrides layered over the
  shipped defaults — a P0 pipeline-variant preset over the option surface, **not** a
  `[[settable]]` row (it references existing option names, so it never touches the
  catalog or its count/tier gates). Three concrete presets ship:
  **`reliable`** (the shipped defaults, an empty-override alias),
  **`aggressive`** (every off-by-default recovery/analysis pass on, except
  `dwarf_lines`, which annotates rather than recovers and would bury a `-g`
  binary's body in `/* src.c:NNN */` comments; the exclusion list is enforced by an invariant test in
  `decompiler/crates/kuna-decomp/src/p0_knowledge/modes.rs`, so a default-off
  option is either in the preset or listed there with its reason),
  and **`fast`** (`listing`, `funcstart_patterns`, and `aif` off to avoid
  program-wide decode and speculative discovery, `ctypes` on). A fourth frontend
  policy, **`auto`**, resolves from the raw input length before the Architecture
  is built: `<500 KiB` selects `aggressive`, `500 KiB–<2 MiB` selects `reliable`,
  and `>=2 MiB` selects `fast`. `auto` also carries its own override list,
  applied before the selected preset's: `ctypes=on`, so the C spelling of the
  core types (chapter [09](09-emission.md) §9.2) does not change with input
  size.
  Size selects how much discovery and recovery a run can afford; spelling costs
  nothing and is not part of that trade. An explicit `--mode reliable` stays the
  catalog defaults. One function,
  `decompiler/crates/kuna-decomp/src/p0_knowledge/modes.rs (resolve_overrides_for_size)`,
  returns the concrete preset with the full ordered override list, and the CLI,
  the WASI/browser frontend and the ghidra-sim CLI oracle all apply it. File-based
  CLI commands use `auto` when `--mode` is omitted.
  The interactive console accepts concrete `mode <name>` presets but cannot
  apply unresolved `auto`, because an Architecture has no input-file metadata.
  Overrides are applied *before* the user's `--option` (last-write, so an
  explicit `--option` still wins). Discover with `kuna modes`; full membership
  and exact byte boundaries are in [docs/modes.md](../modes.md).
- **The restart log** (kuna)
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_restartlog.rs (RestartLog)`):
  owned by the engine `Architecture` so it survives function clears; every
  restart trigger records *why* (§0.7). Observability only.
- The phase registry itself
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_phases.rs (KunaPhase)`):
  P0–P9 with Band-B membership (`KunaPhase::in_band_b` — P3..P6), queryable at
  the console. The model behind it is [docs/phases.md](../phases.md).

**Effective defaults — the single narrative.** A knob's effective value is
layered, in order: (1) the engine default —
`decompiler/crates/kuna-decomp/src/infra/architecture.rs (reset_defaults_internal)`
is the *single source*, and the `default` column of
`decompiler/crates/kuna-decomp/phases.toml` mirrors it (a hard-coded live-default assertion, `decompiler/crates/kuna-decomp/src/infra/architecture/tests.rs (kuna_anchor_flags_default_to_div_values)`, pins the engine defaults to the DIV values; the toml column mirrors them by convention); (2)
the file frontend's mode policy (`auto` when omitted) resolves to a concrete
preset, and load-time members plus explicit load-time options are exported
before bootstrap with last-write precedence; (3) per-program loader adjustments
made at bootstrap (e.g. `readonlypropagate` forced on for
MIPS so GOT-slot loads fold to import names,
`decompiler/crates/kuna-console/src/engine.rs (bootstrap_from_object)`);
(4) driver surface injections (`listing`, non-x86-64
`funcstart_patterns`/`aif`, §0.2) for options the concrete preset did not name;
(5) `auto`'s own overrides (when the mode was omitted or `auto`), the concrete
mode's runtime overrides, then the user's `--option`/`kassert` lines (which
override the mode); and finally
(6) the per-function snapshot copy (§0.5), after which the value is frozen for that
function's drive.
Which defaults deliberately diverge from upstream, and the measurements behind
each flip, live in `docs/history.md`, not here.

## 0.5 The two Architecture types

There are two types named "architecture", and confusing them is the classic way
to ship a dead option.

The **engine god object**
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (Architecture)`) owns
everything program-wide: the SLEIGH translator, the symbol database, the option
and action databases, the user-op and injection libraries, the type factory, the
printer, the restart log, and the whole bag of tuning values.

The **per-function snapshot**
(`decompiler/crates/kuna-decomp/src/substrate/context.rs (ArchContext)`) is the
`glb` every `Funcdata` carries (`ArchHandle`, an `Rc<ArchContext>`): the
IR-boundary slice of the god object that passes and rules may reach while the
pipeline holds `&mut Funcdata`. It shares the engine's single address-space
manager, type factory, string manager, and loader by `Rc`, and *copies* the
scalar configuration — every tuning value and (kuna) every rule gate — plus
read-only snapshots of the global symbol scope, callee prototypes, and tracked
registers.

The global-symbol snapshot
(`decompiler/crates/kuna-decomp/src/substrate/context.rs (GlobalQuery)`) groups
mapped entries by address-space index once when it is built. Grouping is stable:
the encounter order of entries within one space is unchanged, preserving
`findContainer`'s first-match behavior for equal-size overlaps and its
use-point selection. Within each space, an offset interval index restricts
container candidates to entries whose first offset is at or below the query
start and whose last offset reaches the query end. The final reduction still
uses stable encounter order for equal-size entries, preserves the effect of the
exact-size early break, and applies the original use-point validity test.
Property, naming, container, and callee lookups first isolate the requested
space, so register, stack, and other non-global varnodes do not scan mappings
from unrelated spaces. Every new varnode also asks the snapshot's property map
and owned ranges about its storage
(`decompiler/crates/kuna-decomp/src/substrate/kuna_spaceprops.rs (SpaceProps)`).
The property map is ordered by space first, so a space holding none of its split
points reads one value everywhere, that of the last split point below the space,
and a space holding no owned range is owned nowhere; those answers are taken
once per space, the first time it is asked about, and dropped if the property
map is changed.

The copy happens in exactly one place:
`decompiler/crates/kuna-decomp/src/infra/architecture.rs (build_arch_handle)`,
called from `(Architecture::new_funcdata)` when a function's `Funcdata` is
built. Two consequences:

- **The flag-copy hazard** (kuna). A gate a rule reads through the per-function
  handle (`data.get_arch().<flag>`) exists twice — on the god object (where
  `option`/`kassert` writes it) and on `ArchContext` (where the rule reads it).
  If `build_arch_handle` does not copy it, the rule silently reads the
  `ArchContext` constructor default (`decompiler/crates/kuna-decomp/src/substrate/context.rs
  (ArchContext::new_shared)`) — deliberately `false` for the kuna rule gates, so
  hand-built fixtures keep gated rules inert — regardless of what the option
  surface wrote. The symptom is an option that parses, is confirmed, appears in
  the catalog — and changes nothing. Every new per-function-consumed flag must be threaded
  through `build_arch_handle`.
- **Snapshot timing.** The handle is built once per `Funcdata` and kept for that
  function's whole drive, including restarts (the restart re-flow clears and
  reuses the same `Funcdata`, `decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs
  (refollow_flow)`). Options must therefore be in effect before the function is
  built — which the console guarantees by rebuilding a fresh `Funcdata` on every
  `decompile` command, *except* when `decompile` adopts the IR `load function`
  already followed (§0.8), and that adoption is refused the moment any command at
  all — an `option` among them — has run since the load.

(kuna) The tracked-register snapshot is the context database's track base plus the
loader's register seeds for the entry being built
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (Architecture::loader_entry_tracks)`,
today only the PowerPC64 ELFv1 TOC of §1.3). The seeds are merged into that one
entry's snapshot at this copy rather than written into the track base at load, so a
`set track` issued at any point before the build stays visible, and a register the
live track base already pins at the entry keeps the user's value while the other
seeds are added.

(kuna) `entry-register` values (`decompiler/crates/kuna-console/src/kuna_entryregister.rs`)
are kept apart from both, in `Architecture::stated_entry_registers`, because the analyses
of other functions read the track base. They join the snapshot of the one entry they name,
in a drive no other drive contains, so a callee recovered for its caller's sake is recovered
without them. A run of several functions decompiles the named one without the values first,
and records for the others what that drive found
(`decompiler/crates/kuna-console/src/project.rs (record_for_others)`). A stated value replaces the tracked bytes it
covers and goes first, which is the entry `tracked_value` returns and the one whose COPY
`ActionConstbase` leaves last. Where the storage is a variable of the program, that COPY
stands for what the storage already holds and is not printed
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_entryregister.rs
(restates_shared_storage)`); a write by one of the function's instructions is. Values stated
with `*` are in `Architecture::assumed_entry_registers` and join the snapshot of every entry
(`at_entry`), in nested drives too, because they hold for the caller's calls as well. A value of the
function's own replaces their bytes, and where it is left out so are they
(`decompiler/crates/kuna-console/src/kuna_entryregister.rs (without_own)`). The C opens with a
comment that states them (`file_comment`). The copy of
the function that recovers where an indirect jump goes keeps the register it returns through
as an input (`returned_through`): a return is recognized by that input, not by its value.
For the same reason `returnbranch` does not read a RETURN whose register still holds, or
holds again, the value stated for it as a jump to a known address
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_returnbranch.rs (forget_entry_values)`).

Two of those snapshots — the global-symbol query and the callee-prototype list —
are whole-database derivations, so re-deriving them once per function dominates
per-function cost as soon as the symbol table is large. On an 18 MB Windows PE
with 73,366 mapped globals each pair costs about 25 ms to build and 12 ms to free,
flat in the size of the function being decompiled, and the symbol table it reads
does not move once for the whole run. Both are pure functions of the symbol
database (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs (Database)`),
so `build_arch_handle` derives them at most once per state of that database and
hands every `Funcdata` a shared `Rc` to the same pair, keyed on a monotone
mutation generation the database bumps in every one of its `&mut self` entry
points (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(kuna_generation)`). A mutation between two function builds — a `map addr`, a
rename, a recovered prototype — moves the generation and both snapshots are
rebuilt on the next build, so what a `Funcdata` sees is still the database as of
its own build and the emitted C does not move.

The reuse is only as sound as that bump, which is why the generation is not
maintained by hand at the call sites that matter: a unit test re-reads the
database source and fails if any `&mut self` method does not open with the bump,
if an `impl Database` block is written in a form that scan cannot enter, or if
interior mutability appears in the database's own types (which would let a
mutation past a `&mut self` scan unseen). `KUNA_NO_SYMBOL_SNAPSHOT_CACHE`
re-derives both snapshots on every handle, so the memoized and re-derived paths
can be compared on any binary.

## 0.6 The schedule

The pipeline's execution order is not the folder order. Every per-function run
executes a single declarative pass tree, `universal_sched`
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs (universal_sched)`,
based on upstream `ActionDatabase::universalAction`, with kuna-specific passes).
The tree is built
once per engine as `SchedNode` values (Action leaf / Pool of rules / Group /
RestartGroup), *filtered* by the root variant's enabled group list
(`decompiler/crates/kuna-decomp/src/infra/action.rs (build_default_groups,
ActionDatabase::set_current)`), and *materialized* into engine objects. Six root
variants exist — `decompile` (34 groups: everything), `jumptable` (12 groups:
only what a reduced flow analysis needs — the switch-recovery sub-decompilation
of §2.3 runs under it), `normalize`, `paramid`, `register`, `firstpass`. A
variant is a filter over the same tree, not a separate pipeline, which is what
makes reduced sub-queries cheap.

The shape, outermost-in: a RestartGroup wraps setup passes (constant-base,
default params, extrapop, prototype seeding, function linking), then
**fullloop**, a repeat-group that iterates until no member reports change. Inside
it, **mainloop** repeats the core sequence: unreachable-block and
varnode-property maintenance, (angr) lowered-switch installation, **heritage**
(SSA construction, §3.1), the prototype phalanx (param-double, direct-write,
active-param, return recovery, local restriction — §4), **dead-code
elimination**, spacebase and non-zero-mask analysis, **type inference** (§5),
varnode restructuring, and then **stackstall**, itself a repeat-group whose heart
is the `oppool1` rule pool — the opcode-indexed worklist of simplification rules
(141 registered in the default tree, plus per-architecture extras) that fires to
a local fixpoint — followed by lane division, CSE, shadow-var elimination, deindirection, and
stack-pointer flow. Mainloop's tail runs redundant-branch removal, block
structuring, constant-pointer recovery, the 5-rule `oppool2` (pointer-arithmetic
forms), determined-branch pruning, node joining, and conditional-execution/
conditional-constant analysis. Phases 3–6 therefore do not run as a sequence:
they co-evolve inside mainloop until mutual quiescence — the Band-B fixpoint
(`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_phases.rs
(KunaPhase::in_band_b)`). Fullloop's own tail (likely-trash, switch
normalization, (angr) lowered-switch detection and stack-guard stripping, return
splitting and the (angr) return-duplication family, unjustified params, active
return) runs between mainloop convergences.

Only after fullloop exits do the one-shot tails run: the 22-rule cleanup pool,
the merge phalanx (§6), prototype fixation, naming and casts (§9), final
structuring, and (angr) the goto-quality passes (§8.3). A pass that discovers it
has invalidated earlier work does not edit backwards; it requests a restart by
setting the restart-pending flag, having first persisted its lesson into the
knowledge plane (§0.7).

**The restart machinery, as actually implemented** (kuna): the in-tree
RestartGroup (`decompiler/crates/kuna-decomp/src/infra/action.rs
(ActionRestartGroup::apply)`, budget `max = 1`) cannot re-follow flow — the
action loop carries only the IR-boundary handle, not the SLEIGH translator — so
it hands every restart up (`ActionContext::reflow_requested`) to the outer drive,
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (run_pipeline)`,
which owns `&mut Architecture`: it clears the function (`Funcdata::clear` — the
Override store survives) and the analysis warnings the previous pass raised for it
(`refollow_flow`, upstream `Architecture::clearAnalysis` clearing
`Comment::warning|Comment::warningheader`, both those already published and those
still buffered on the `Funcdata`), re-follows flow, and re-performs the root,
bounded at 8 cross-flow restarts (`MAX_REFLOW`); past the budget it keeps the last
analyzed IR rather than failing. Clearing the warnings is what keeps a comment from
describing a pass that was thrown away: a `funcboundflow` truncation at a call the
restart now knows does not return, or a `branch-flip` on a guard the re-run did not
flip. Restarts are refused outright during jump-table recovery
(`is_jumptable_recovery_on`, same `apply`). The relocation is behavioral
plumbing, not semantics: trigger, clear, re-read-P0, re-run are the upstream
restart contract.

A restarted pass starts from the state the first pass of a fresh drive starts
from, so what a function prints does not depend on whether it restarted.
`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (clear)` keeps what the
drive seeded before the first pass (the Override store, a declared prototype,
the attempt's withdrawn flags; the callee seeds `run_pipeline` takes again after
the re-flow) and drops what the passes of one analysis hand to each other: the
frame slots and stack records `restructure_varnode` collects, the stack objects
`castobject` reconciles, the joined loop latches and the blocks they were placed
in, the type-propagation plateau, the `condfold` give-up and the return notes
kept for callers. The prototype store needs the drive. Upstream's store exists
from construction; kuna attaches it late in every pass (`ActionOutputPrototype`),
and `clear()` keeps it with its output cleared, so `run_pipeline` drops it after
the re-flow unless the drive seeded one with a declared prototype. Before that, a
restarted pass saw a store from its first action on, and every reader that asks
whether the function has a prototype store yet answered as no fresh pass does:
`returndup auto` read the cleared output as the returned register and split the
shared epilogue of each unoptimized function that restarted to install a
re-rolled switch.

Two engine details are output-affecting and deliberately preserved
(`decompiler/crates/kuna-decomp/src/infra/action.rs`): `Action::perform` is a
resumable status machine (an action with `rule_repeatapply` loops until its
change count stops rising; `rule_onceperfunc` latches done), and
`ActionPool::process_op` walks each op's per-opcode rule list *resetting the walk
to index 0 whenever a rule changes the op's opcode* — rules observe each other's
effects mid-op, and the reset order is part of the observable output. The rule slice is
resolved once for each opcode and refreshed on a change. During a pass, the
pool keeps the last consumed operation id and reads a run of successor ids
per tree descent. Insertion and removal invalidate the run via the optree
epoch. The pool can retain the remaining successors when it retires the
operation it just consumed. Its arena slot remains valid until the bank is
cleared. Only a breakpoint needs a copy of the last consumed `SeqNum`.
Resuming searches for the first key strictly greater than it and continues
at the saved rule index, even after another breakpoint at the same op.

The `decompile` listing is checked byte-for-byte against a maintained kuna
schedule snapshot, including its added passes, flags, numbering and separators.
It is not an independent C++ oracle. The tests separately pin pass presence and
adjacency, root-filter behavior and the empty `UNPORTED_ALLOWLIST`
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs`). Snapshot changes
require an intentional schedule change; matching it alone does not prove
decompilation parity, which remains covered by the output regression suites.

After a sweep consisting only of dead-operation removal or input replacement,
the next rule wave includes the affected operations, definitions and readers.
The wave expands long reader lists once. Removals cannot add a reader, and
each input replacement explicitly records the new reader. A different rewrite
discards the wave and its record of expanded lists. Rule order stays unchanged.

`RuleSelectCse` enumerates a shared value's readers and groups them by CSE
hash with the upstream stable sort by hash; stability keeps equal-hash readers
in descend-list order, so the adjacent equal-hash candidate pairs — and thus
the elimination order — match the ported C++. The `heritagePass(addr)` test
for each candidate output is memoized on the rule for the current heritage pass
counter and cleared on rule reset, since the disjoint location map is read-only
inside a rule wave; this removes repeated BTree range queries for the same
stack/context address across the pool's restarts. The repeated full group scan
across sibling offers is separately skipped via a per-varnode dirty generation,
once a scan finds nothing to eliminate (see the SSA/simplification chapter).

Flow-follow itself runs *before* the tree (the upstream `followFlow` →
`startProcessing` order), bounded by the P0 flow options — decode-error policy
`error_toomanyinstructions` and a 100000-instruction ceiling by default
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)`), applied at
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (follow_flow_on_fd)`.

**Where a run's time went** (kuna). The schedule can be asked to account for
itself: with `KUNA_ACTION_PROF` set to a path, every `apply` call is timed and
the engine writes an exclusive-time table there
(`decompiler/crates/kuna-decomp/src/infra/actionprof.rs`), rewritten each time
the outermost timing frame closes. A scope guard closes frames on both normal
return and panic unwind, so a caught action panic cannot strand the timing stack
or prevent later actions from publishing. Totals belong to the current thread;
threads and worker processes do not merge their tables when sharing an output
path. File-write failures remain non-fatal. Rendering borrows the accumulated
rows and sorts by descending exclusive time, then by name for ties.
Time is exclusive — a group is charged only what it spends outside its children,
so the rows sum to the schedule's wall time and a container cannot hide a leaf —
and each row is keyed by the root variant it ran under, which is what separates a
function's own `decompile` pass from the reduced `jumptable` pipeline running on
a partial clone beside it. The root label is set where the variant is selected
(`decompiler/crates/kuna-decomp/src/infra/action.rs
(ActionDatabase::set_current)`). This is a measuring instrument, not a decision
point: it changes nothing the engine emits, and with the variable unset it costs
one cached read per `apply`.

**What the semantic check reads** (kuna). The developer tool
`decompiler/crates/kuna-semcheck` runs a function's final IR against its machine code. The
`semcheck-hooks` cargo feature, which only that tool turns on, compiles
`decompiler/crates/kuna-decomp/src/infra/kuna_semcheck_hooks.rs`: a cap on how often
one rule may apply, a record of the stores `varargsave` folds, and the stack alignment
assumed at entry. Without the feature none of it exists in a build.

## 0.7 Feedback edges

The pipeline is a fixpoint machine wearing a pipeline's clothes. Beyond the
in-tree repeat groups (§0.6), these are the edges where a *later* phase dirties
an *earlier* phase's artifact, what each persists, and where each lives in kuna.
(The mechanism taxonomy — local fixpoint, staged re-entry, restart-with-hints,
reduced sub-query, knowledge-store re-run — derives from the 2026-06 stage-model
study summarized in `docs/history.md`; every row below is re-verified against the Rust.)

| Edge | Mechanism | Trigger | Survives / persisted where | kuna anchor |
|---|---|---|---|---|
| rule pools → themselves | local fixpoint | any rule fires; opcode change rewinds the per-op rule walk | — | `decompiler/crates/kuna-decomp/src/infra/action.rs (ActionPool::process_op)` |
| P2 → P2, jump-table recovery | reduced sub-query | `BRANCHIND` with unrecovered targets mid flow-follow | recovered table → `jumpvec`; the cloned partial is discarded | `decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (run_jumptable_pipeline)`, driven from `decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (generate_ops_with_jumptables)` |
| Band B → P3/P2, dead-code delay | restart + persisted hint | a free varnode reappears at an already-heritaged address after dead code was removed | `Override::insert_deadcode_delay` (+1) in P0 | `decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs (bump_deadcode_delay)`; suppressed during jump-table recovery (the `is_jumptable_recovery_on` guards at its call sites) |
| P4 → Band B, late prototype | restart + persisted hint | a resolved indirect call's prototype cannot be merged in place (`late_restriction` fails) | `Override::insert_resolved_call` — the re-flow rebuilds the CALLIND as a direct CALL, unless a multistage jump table added paths | `decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (FuncCallSpecs::deindirect, FuncCallSpecs::force_set)` |
| (angr) P2 → P2, lowered switch | detect-then-restart, two halves | a comparison cascade recognized as a compiler-lowered switch after simplification | the recovered cascade record, in a store shared by both halves | detect in fullloop writes + requests restart, install in mainloop (before heritage) reads on the restarted run — `decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitch.rs (ActionLowerSwitchDetect, ActionLowerSwitchInstall)` |
| P5 → P2, determined branch | in-loop re-entry | constant folding decides a conditional branch, removing a CFG edge | the simplified ops themselves | `decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs (ActionDeterminedBranch)`, inside mainloop |
| (kuna/angr) P7/P8 structuring fallback | degraded re-run | the region structurer cannot collapse the graph to a single root | nothing; `sblocks` is re-seeded clean | `decompiler/crates/kuna-decomp/src/p8_structure/blockaction.rs (ActionBlockStructure)` falls back to `CollapseStructure` after `decompiler/crates/kuna-decomp/src/p8_structure/region_structurer.rs (run_region_structurer)` declines |
| P0 → everything, the outer loop | knowledge-store re-run | an operator/agent writes an assertion (`option`, `kassert`, override) and re-decompiles | the entire P0 store | `decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_assert.rs (Dispatch)`; the console rebuilds the IR per `decompile`, re-seeding stashed facts — `decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (decompile_func_full_with_override_dyn)` (§0.8 is when the rebuild is skipped) |

**Partly implemented in kuna**: the upstream jump-table *size-mismatch*
restart. When `matchModel` finds a flow-time table of one address whose late
model has more entries, kuna persists `Override::insert_multistage_jump` (with
the late model's targets) and restarts, at most once per jump
(`decompiler/crates/kuna-decomp/src/p2_lift/jumptable.rs (JumpTable::request_multistage)`;
§2.3 *Multistage recovery* has the guard and reach checks). Every other size
mismatch keeps the flow-recovered addresses and does not restart
(`decompiler/crates/kuna-decomp/src/p2_lift/jumptable.rs (JumpTable::match_model)`).

Mechanisms are mutually disabling by design: no restart, and no dead-code-delay
bump, fires inside the jump-table sub-decompilation — the sub-query must answer
its one question and be discarded, never mutate P0.

(kuna) Every restart trigger and suppressed trigger records its reason in the
engine-owned restart log
(`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_restartlog.rs (RestartLog)`),
because a function that silently decompiles twice is otherwise invisible.

(kuna) Some edges cross decompiles. A callee's recovery states its prototype
for the callers decompiled after it (`protoorder`, `passthrough`,
`callrettype`, `narrowret`), a whole-binary run's rounds fill their ledgers,
the per-image caches keep what a callee's body was found to do, the float scan
keeps its answer, and `structsynth` mints its structures program-wide (§5). So
one function decided twice in one process can be answered two ways. A host that
answers one request at a time from one loaded program, and wants each answer to
depend only on the binary and the request, puts the program back before each
request: `decompiler/crates/kuna-decomp/src/infra/kuna_forgetdecompiles.rs
(Architecture::kuna_forget_decompiles)` forgets what the decompiles since
`Architecture::kuna_before_decompiles` left, and
`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(forget_minted)` destroys the structures they minted. A host that decides
several functions one after another, each as the first after the load, and keeps
what each one minted, hides the earlier ones' structures instead
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/ledger.rs
(hide_minted)`). The lowered-switch cascades a decompile found go too
(`KunaLoweredSwitchStore::clear`, through the table the action database holds):
the table lets a later decompile of the same function apply a cascade from its
first pass, without the restart that found it. So does the decode context a
decompile painted: an ARM decompile keeps the instruction-set mode it decoded an
address in (`decompile_drive.rs (preserve_arm_decode_mode)`), which every later
decode there reads, so `kuna_before_decompiles` copies the context database and
the translator's cache of it
(`decompiler/crates/kuna-sleigh/src/kuna_contextscope.rs (ContextSnapshot)`), and
the forget puts the copy back. A MIPS image's unaligned load/store pairs, which
the first flow after the load paints into the context once
(`kuna_mipsunaligned (paint)`), go with it, and the forget lets the next flow
paint them again. The p-code a deobfuscator installed for the last body it
recovered is taken down (`decompiler/crates/kuna-decomp/src/deobf/kuna_deobf.rs
(uninstall)`), so a request that reads instructions sees the program's own, while
the recovered bodies stay: they depend on the image and the options alone.
A table added to `Architecture` is cleared by the forget or
named, with why it may stay, in the `KEPT` list of the module's tests: one of
them reads the struct's fields and fails on a table in neither place.

(kuna) A drive that replaces another inside one decompile starts from the
structures the replaced one found: a re-flow after a restart
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (run_pipeline)`),
the drive again after the float scan, the format-string overrides or a
contradicted call return, a `lazyfuncs` round, and the caller-reads redo
(`decompiler/crates/kuna-console/src/decompile_step.rs`). The replaced drive's
structures are destroyed first
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs (discard_since)`),
since they would otherwise answer the next drive's lookups: a function
restarted for a lowered switch typed its parameter with the structure the
restarted pass minted after the one the discarded pass left (`struct_1 *`),
where the same function decompiled with no restart typed it `struct_0 *`
(`tests/stages/kuna-restart-mints.xml`). A dropped caller-reads redo leaves
none of its structures either, and a kept drive whose structures went before the
redo is driven again in its place (one that asked for none stays as it is). A callee statement made during the
replaced drive (a callee contract) may name one of its structures, so then
nothing is destroyed. Nor is anything destroyed while a type that a callee statement
or a recovered return (`kuna_returned_outputs`) holds is built on a structure
minted since the replaced drive began: a statement that replaced another for
the same callee leaves the number of statements as it was, and a recovered
return is no statement, yet a later drive reads both.
A `--jobs` worker's hook goes back with the factory: the replaced
drive's lookups leave its record, a forcing hook takes back the answers it gave
them, and a recording hook forgets the lookups that minted the destroyed names
(`shard.rs (MintMark, discard_since)`), so the parent replays the function as
one process decides it and numbers every later structure as the serial run
does.

## 0.8 One flow follow per decompile

The console has two commands that build IR for a function, and a `kuna decompile
<bin> <fn>` runs both: `load function <fn>` (or `load addr`), then `decompile`.
Upstream follows the flow once — C++ `IfcFuncload` follows it, and `IfcDecompile`
re-runs the action pipeline on *that* `Funcdata` after
`Architecture::clearAnalysis`. kuna's `decompile` instead builds a fresh
`Funcdata` and follows the flow again, because a decompile is seeded with facts
that `load function` never applied — and some of them are consumed AT FLOW TIME,
so re-seeding them onto an already-followed IR would be too late:

- `override prototype` call-site overrides, which `FlowInfo::build_call_specs`
  consumes as it builds the call specs, and every `parse line` prototype re-parked
  on its global `FunctionSymbol` before the drive (a callee prototype the follow
  resolves against). These two are the genuinely flow-time seeds.
- `override flow` facts, likewise consumed at flow time — but `load function`
  seeds these too, from the same store, so the two follows agree on them.
- `map address` symbols and DWARF stack locals, `type varnode %REG(pc)` usepoint
  symbols, `map hash` dynamic symbols, a `parse line extern` prototype for the
  function itself, and `map param` storage locks. The drive re-seeds all of these
  onto the `Funcdata` *after* the follow, so they do not require a re-follow —
  they are nonetheless required absent below, because "no facts at all" is the
  condition that is cheap to prove and impossible to get subtly wrong.

So the rebuild is *required* when a flow-time fact exists, and pure waste when no
fact exists at all — which is every plain `kuna decompile`. The waste is not
small: the second follow repeats the whole lift, the block build, and the
jump-table sub-decompilation (§0.7), which on a large switch-heavy function is the
single most expensive thing the run does.

`decompile` therefore **adopts** the loaded IR when it can prove the rebuild would
repeat the same follow
(`decompiler/crates/kuna-console/src/ifacedecomp.rs (PristineFlow)`, consumed
through `decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs
(decompile_func_full_with_override_dyn_prefollowed)`). Two independent guards must
both hold:

- **Every seed above is empty**, flow-time or re-seeded alike. A flow-time seed
  present means the loaded IR was followed without it, so adopting would silently
  drop it; the re-seeded ones are held to the same bar deliberately, so the guard
  is one question ("did the console learn anything about this function?") rather
  than a per-seed judgement that a later seed could be forgotten from.
- **The architecture is configured as it was at the load.** A `Funcdata`
  snapshots the per-function flags into its ArchSeam handle when it is *built*
  (§0.5), so a flag flipped afterwards is invisible to it. Three things move
  between the load and the drive and therefore refuse adoption: `formatstring
  full`, which turns read-only propagation on around the drive so the printf
  format constant can be read (adopting there leaves `printf((char *)(dat_… + …),
  …)`, the format string unresolved); the watchdog's per-function budget, armed
  inside the drive; and ghidra mode's staged name/dynamic/prototype-model
  recommendations. A parked `formatstring static` override refuses adoption for
  its own function only, in the step itself: the override is consumed at flow
  time, so IR followed before the park does not carry the typing.
- **The `decompile` is the immediately next command.** `load function` records the
  console's command counter
  (`decompiler/crates/kuna-console/src/interface.rs (IfaceStatus::command_seq)`)
  and `decompile` requires it to have advanced by exactly one, along with the same
  name, entry, declared extent and flow overrides. The counter is the whole
  invalidation story on purpose: an `option` that changes a flow-time decision, a
  `kassert`, a `map`, a second `load` — anything at all — advances it, so no
  command needs its own invalidation hook and none can be forgotten.

Adoption is a pure-performance seam: the adopted `Funcdata` is the one the rebuild
would have produced, so the emitted C is byte-identical either way, and
`decompiler/crates/kuna-console/tests/verify_flowreuse.rs` asserts exactly that
(plus that the fast path is really taken, via `IfaceDecompData::adopted_flows`).
The one place the two paths differ is the failure arm: a drive that aborts
consumes the adopted IR, where the rebuild path left the loaded `Funcdata`
untouched for a following `print C`, so the error arm re-follows the recorded
name/entry/size/overrides to put it back.

## 0.9 Reading order

The folder taxonomy is the *artifact* order, not the execution order. Source
under `decompiler/crates/kuna-decomp/src` is arranged as `substrate` (the IR
containers, §0.3), `infra` (scheduler, god object, drive — this chapter),
`p0_knowledge` (§0.4), and `p1_partition` … `p9_emit`, which map 1:1 onto
chapters 01–09 of this spec; the program-preparation tier is
`decompiler/crates/kuna-analysis/src` (chapter 01). `deobf` is the
deobfuscation plane (chapter [10](10-deobfuscation.md)): it is no phase, and
holds the deobfuscators together with the hooks the phases call them at. Execution order is §0.6's
tree — when you need to know *when* a pass runs, read
`decompiler/crates/kuna-decomp/src/infra/universalaction.rs (universal_sched)`
and search for the pass's constructor, never the folder.

Conventions worth knowing before reading anything:

- **Tests ride in sibling directories**: a module `foo.rs` ends with
  `#[cfg(test)] mod tests;` and its tests live at `foo/tests.rs` (e.g.
  `decompiler/crates/kuna-decomp/src/infra/universalaction.rs` +
  `decompiler/crates/kuna-decomp/src/infra/universalaction/tests.rs`).
- **C++ citations in code comments** (`decompiler/cpp/<file>.cc`) are upstream
  Ghidra anchors at the pinned `GHIDRA_REV` (`docs/history.md`) — the tree kuna
  was ported from — not paths in this repository.
- **`Funcdata` methods are phase-owned**: find the owning phase through the impl
  map (§0.3) rather than grepping one giant file.
- Option metadata lives in the generated catalog
  ([docs/options.md](../options.md)); the phase model at a glance in
  [docs/phases.md](../phases.md); intentional default divergences, their
  measurements, and the original derivation study in `docs/history.md`.

Suggested order for a first full read: this chapter, then 01 → 02 → 03 (the
world up to SSA), then 04/05/06 as one unit (they converge together, §0.6), then
07 → 08 → 09.

Formal byte-addressed stack objects may cross entry SP=0. The mapping helper
`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_wrappedstackmap.rs` represents
that object with one whole native JOIN mapping and two mapped precision-piece
entries, one ending at the stack space mask and one starting at zero. Their
logical offsets preserve the object's byte positions in either endianness.
The precision pieces do not increase the whole-mapping count. A stack-scope
snapshot records the main JOIN address and reconstructs its pieces on reload.
Ordinary address spaces and word-addressed stack spaces retain the existing
overflow rejection. Same-size retyping updates the shared type; changing a
joined symbol's size is rejected without changing its mappings.

Function serialization keeps the physical entries internal and gives each
wrapped symbol a distinct temporary storage address from the normal analysis
unique allocator. Ghidra cannot store two stack pieces as one variable, and
its emergency JOIN fallback otherwise collapses same-size awkward joins into
one unique location. The wire carrier preserves the symbol id and logical
size, avoids the emergency location, and is reused while its reserved size
matches the symbol. A size change after removing mappings reserves fresh
storage; an unrelated JOIN mapping on the same symbol retains its native
encoding. Each snapshot records the whole JOIN that owns its physical piece,
and rebuild carries that JOIN only once.
Reserving it creates no analysis varnode and changes no physical mapping or
emitted C. Ghidra receives temporary storage for the logical local, rather than
a persistable ordinary stack-variable location; ordinary symbol storage and
register-plus-stack parameter JOINs keep their existing encoding.

### Variable-use provenance lookup

When attaching rendered line and address evidence to reported variables,
`decompiler/crates/kuna-decomp/src/infra/decompile_drive/kuna_varrefs.rs`
collects the requested parameter and stack-storage keys, then traverses the
varnode bank once. Only matching storage buckets are retained for this render;
there is no cache across IR edits. Parameter keys preserve exact address-space
identity and byte width, and input varnodes take precedence at parameter storage.
Stack keys preserve the existing address-space-index check and normalize offsets
to the stack space's signed address width. Reused storage still requires a unique
high variable or a unique matching name. If storage supplies no rendered lines,
the first name lookup scans the high variables. Further lookups share a name
index for the render, retaining every match in bank order. Only shared names
require a stack-range check. The address-taken parameter fallback remains last.
The selected references supply line numbers and addresses in one collection pass.

### ARM exception index lookup

The `arm-unwind` CLI and exception resumption share the ELF32 PREL31 and
row decoder in `decompiler/crates/kuna-analysis/src/loader/kuna_exidx.rs`.
The CLI checks an allocated SHT_ARM_EXIDX section or a PT_ARM_EXIDX
segment. When both exist, their addresses, offsets and extents must
agree. Bytes must be file-backed by one load segment. The lookup checks
at most 4096 program headers, 65536 section headers, 1048576 symbols
and 131072 rows. Section names are optional. Nonzero header counts
require table offsets. ARM attributes are limited to 1 MiB. A missing
dynamic symbol section permits lookup via a 64 KiB dynamic segment,
using the SysV or GNU hash table to bound the count. At most 16 MiB
per table is read from its file-backed load.
It checks the entire index in order, rejects duplicate or descending
normalized starts and keeps the selected row's original Thumb bit.
The last interval ends at 2³². A terminal cantunwind sentinel bounds the
preceding recipe without creating a function.

The lookup requires executable backing for the query, including an
executable section when section headers exist. With only program headers,
an executable mapping can contain non-code bytes. This is a metadata
query, independent of instruction analysis. The PC and start must be word-aligned.
Both the queried PC and the start of a recipe require executable
backing. ARM attributes can exclude A32. The current mapping symbol
takes precedence over the function tag. An extended symbol section
index leaves the mode unsupported.
With no mode evidence the recipe describes metadata only. Short-form instructions are read most
significant byte first regardless of file byte order. Finish may be
implicit. Unsupported operations stop the recipe without a final delta.
The exception analyses retain their original source selection, coverage
and handling of duplicate rows.

### Emulating byte ranges

`MemoryState::get_chunk` and `set_chunk` can start or end inside a bank
word. They transfer just that byte range in the address space’s byte order.
A write keeps the bytes outside the range, including at both ends when it
crosses a word or a page.

### A32 memory effects query

`decompiler/crates/kuna-cli/src/arm_effects.rs` walks the requested ELF32
symbol and its direct A32 callees using raw SLEIGH operations. The query
takes the relative ranges, storage overlap checks and escape distinction
from the callee memory model. The optimization cache cannot supply partial
paths or instruction sites, so the query keeps its own per-run evidence.
No decompiler decision consumes it.

Only a unique extent in executable file-backed code may bind a direct
target. A branch outside the current symbol must land at such an entry
to count as a tail transfer. Conditional branches fork even inside a lift.
The active language names the interworking user operation on returns or
indirect transfers. Other user operations leave the result open.
A return must use the entry link, possibly after an exact private spill
and reload. A write that could overlap any byte of a saved link
invalidates that copy. A callee returning with an unbalanced SP
invalidates the caller’s SP binding.
The walk binds r0 through r3 and SP, invalidates volatile registers at
calls and joins possible accesses by retaining all paths. A word stored
outside private storage may publish a pointer. Incomplete results have no
closed write set.

After image loading and symbol indexing, a query visits at most 32 bodies,
three nested edges, 32 forks and 256 instruction states with at most 64
operations per lift. The image limit is 64 load segments. Displacements
are bounded to 65536 bytes either side of the root. The query refuses
loops, support gaps and budget cuts without discarding earlier evidence.

### A32 saved word query

The optional `arm-effects --slot` view records caller events in execution
order. Each root path must have a unique four-byte save of the entry
value in a local slot, one direct call and a matching reload. The call
projects the callee writes onto the caller's bindings. Half-open
intervals make an adjacent byte harmless. Any intersection, unresolved
alias, escape or incomplete effect bound prevents preservation. The
query assesses the final SP separately from the physical load and its
contents. It does not consume unwind records or alter return recognition.

### Raw p-code query

`kuna raw-pcode` (`decompiler/crates/kuna-cli/src/disassemble/raw_pcode.rs`) lifts
each instruction with `Translate::one_instruction` before the decompiler
pipeline and reports the opcode and ordered varnode tuples beside the exact
loaded bytes the translator consumed. It resolves its operand, its window and
its program load through `kuna disassemble`'s path, so a caller-bounded window
takes the same windowed load. The straight-line walk never guesses: it stops at
the first instruction that does not lift or that would cross the window or the
end of mapped memory, and returns the lifted prefix, its exclusive end, the
failure and exit status 1. A lift that includes a delay slot reports the
combined byte span and the slot's operations in the same row. On generic
PowerPC64, a failed lift of a complete `isel` word within the window names
the instruction and suggests the byte-order-matched A2ALT target. The error
stays attached to the failed address in both straight-line and followed walks.

The `--follow` walk (`raw_pcode/flow.rs`) reads each lift's successors with the
rule `FlowInfo::xrefControlFlow` applies (`p2_lift/flow.rs`): a branch into the
constant space is p-code-relative and stays in the lift, ops after an
unconditional transfer that no relative branch skips are dead, and the lift
falls through unless its last live op is a BRANCH, BRANCHIND or RETURN or a
relative branch runs to its end. A predicated instruction therefore continues
the walk with a branch and a fall-through to the next address. Calls are
assumed to return. The walk visits direct successors inside its window, groups
the lifts into basic blocks, and reports indirect, out-of-window, overlapping,
over-budget and undecodable paths; its completeness flag is scoped to that
bounded walk and does not prove all dynamic execution paths.

A raw-pcode `--follow --noreturn 0xSITE 0xTARGET` contract binds only to a
reached lift ending in one direct CALL into the image's mapped code space.
The site and destination are in displayed code units. Any other call or
unconditional transfer in the lift makes the binding ambiguous. Suppress
only the implicit return edge. Keep external conditional branches and
relative skips to the end, even when they also reach the next address.
Report the assumption on this walk. It leaves other walks and the
decompiler's flow unchanged.

When raw-pcode receives an odd ARM32 code pointer, its private decode context
starts in Thumb mode at the corresponding even byte address. The mode seed is
scoped to that query and leaves the loaded program's context unchanged.

For `xrefs --batch` and `raw-pcode --batch`, the CLI emits one ordered JSON
result per request as it finishes. A batch owns the image and scopes decode
context to each lookup. Raw walks share one program per load policy,
retaining the bounded load and its full-inventory fallback. Each gets its
own window, limits, contracts and work queue. Reference queries share the
inventory and data-pointer map. The ordinary reference walk considers
executable seeds before any focus request, even if they fail to decode.
Reuse its index only when every candidate is such a seed. Otherwise build
a private focused index so another query cannot add code, alter ownership
or supply evidence for a call outside executable sections.
