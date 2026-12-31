# Writing and changing SLEIGH processor specs

kuna decodes every instruction through the SLEIGH processor modules under
`specs/Ghidra/Processors/`. Most were vendored from Ghidra. kuna also fixes them
(x86, SPARC, AArch64 rounding modes), extends them (the Octeon MIPS variants) and adds
modules Ghidra does not have (Cortus APS3). This page covers both kinds of work and
the places that have to change with them. Concrete examples are cited by commit.

For the SLEIGH language itself (tokens, constructors, context, p-code semantics), read
Ghidra's manual: <https://ghidra.re/ghidra_docs/languages/html/sleigh.html>. `slacomp`
compiles the same language, so it applies unchanged, and adds one directive
([Delay slots counted in instructions](#delay-slots-counted-in-instructions)). This
page covers only what is specific to kuna.

## The files of a module

A module lives in `specs/Ghidra/Processors/<P>/data/languages/`:

| file | holds | read at runtime? |
|---|---|---|
| `.slaspec` (+ the `.sinc` files it `@include`s) | registers, tokens, instruction decoding and p-code semantics | no; compiled to `.sla` |
| `.sla` | the compiled form; a build artifact, gitignored | yes |
| `.ldefs` | one `<language>` per variant: its id, `.sla`, `.pspec` and the `.cspec` of each compiler | yes |
| `.pspec` | the program counter, context register defaults, volatile (MMIO) ranges | yes |
| `.cspec` | data sizes, stack pointer, return address, calling conventions, callee-saved registers | yes |
| `.dwarf` (optional) | DWARF register numbering and the CFA offset, which Ghidra reads | no; kuna's DWARF analyzer keeps the one value it uses (`call_frame_cfa`) in code |

A language id is `processor:endian:size:variant`, and a target adds the compiler id:
`Cortus:LE:32:APS3:default`. kuna finds modules by scanning every `.ldefs` under its
spec roots, so there is no registration table; the web front-end bundles the same
runtime files the same way (`docs/web-integration.md` §3).

## Compiling

```sh
kuna specs specs/Ghidra/Processors/Cortus/data/languages/aps3.slaspec   # one spec
make specs                                                               # all of them
make specs SPECS_FORCE=1                                                 # rebuild all
```

In the main checkout, `make specs` checks the compiler, its flags, each source,
the files it actually included and its compiled image by content. A match skips
the compiler and its diagnostics. Use `SPECS_FORCE=1` to see every warning again.
Manifests live in `decompiler/target/sleigh-cache`. Builds sharing this cache
take turns, and a failed compile preserves the previous image. To use the same
check elsewhere, run `slacomp -a --incremental CACHE_DIR SPEC_DIR`. Use the same
cache directory for all concurrent builds writing to the same specs.

`kuna specs` is `slacomp`, which has upstream `sleigh_opt`'s command line. It writes
the `.sla` next to the `.slaspec`. Ordinary single-file and `-a` writes follow
symbolic links. The `--incremental` and `--rebuild` modes refuse linked outputs.

In a worktree, do not run `make specs`; symlink the main tree's `.sla` files instead
(`docs/agents.md`, Conventions). That sharing is only for specs the worktree does not
change. Before compiling a spec the worktree changes, or one whose `.sinc` closure it
changes, delete that `.sla` link (`rm`, which removes the link and not its target).
Otherwise the compile overwrites the main tree's file, and every other checkout that
links to it silently decodes with the changed spec.

To look at what a constructor produces, `kuna raw-pcode <binary> <addr> --count N`
prints each instruction's bytes, disassembly and p-code before any analysis
(`docs/cli.md`). `raw-pcode` needs an object file. A headerless firmware image loads
only into `decompile`, `decompile-all`, `decompile-project` and `functions`, with
`--raw-image --target <id> --base <vma>`; `specs/Ghidra/Processors/Cortus/README.md`
shows a full example.

## Delay slots counted in instructions

`delayslot(n)` takes instructions until they fill at least `n` bytes. `delayslot(1)`
already takes one whole instruction, as in MIPS16. For two or more variable-width
slots a byte minimum may not work: one six-byte instruction and two three-byte
instructions occupy the same space. `delayslot_issues(n)` takes exactly `n` instructions:

```
:call dest is op=0x13; dest { link = inst_next; delayslot_issues(2); call dest; }
```

- `n` is a constant from 1 to 15. One constructor's main p-code section may split
  a group into successive `delayslot_issues` directives totalling at most 15.
  For example, `delayslot_issues(2); r0 = 1; delayslot_issues(1);` writes `r0`
  after the second slot and before the third. Do not mix byte and issue counts
  or distribute a group across different constructors.
- Segments own their instructions in source order. A local branch that skips
  a segment skips its effects, not its bytes. A loop around a segment runs
  those same instructions again. To run the same slot on either path, join
  the paths before a single directive.
- In the branch's p-code, `inst_next` is the address after the last slot. In a
  disassembly action (`[ reloc = inst_next + simm; ]`) it is the address after the branch's
  own encoding. In both, a slot instruction sees the address after itself.
- Decoding fails, and changes no context, when a slot is not fully mapped, has no
  length, or has delay slots of its own. A counted slot may branch to a local
  p-code label, but cannot jump, call or return to another instruction.
- Each instruction of the group gets its own temporaries, so a condition the branch
  computed before its slots survives a slot that uses the same constructor.

Ghidra's compiler does not know the directive. Use `delayslot` in a module that must
also compile there.

## Indexed instruction encodings

If an instruction selects a second part of its encoding from a table in
instruction space, a local context action can read it without advancing
`inst_next`. For example, with two-byte instruction words and a table at
word `0x40`, entry 3 starts at byte `0x8c`:

```sleigh
define context contextreg present=(0,0) noflow opcode=(1,8) noflow
                          argument=(9,24) noflow mode=(25,32) noflow;
:use index,operation is index & operation
    [ fetch(0x40 + 2 * index, present, opcode, argument, mode); ]
    { build operation; }
```

`fetch` is a Kuna extension, not a reserved word. A specification with a
symbol named `fetch` cannot use this action. The address uses the current
instruction space's address units. It may use instruction bits, `inst_start` or an
incoming context field, not a processor register. The address cannot
depend on `inst_next` or `inst_next2`, even through an operand. Expression
arithmetic wraps as usual before the conversion to a byte address. The
conversion and the byte range must both fit the instruction space. As in
an image map, the exclusive end must fit in 64 bits.
The first destination is a presence bit. Each remaining destination takes
one to four consecutive bytes in instruction-space byte order, up to 16
bytes in total. Fields must be disjoint and `noflow`.

Only a complete entry supplied by the image sets `present`. A gap, a
zero-filled region without backing bytes, an address outside the space, or a
loader unable to certify the bytes clears **every** destination. A file
containing actual zero bytes still supplies those bytes. Use a subtable
row with `present=0` and `unimpl` to show a reference when the image lacks
the entry. Test `present=1` on the other rows. A condition shared by every
row also constrains the parent, **before** its context actions run. Use a
p-code load instead for data read at execution time.

### NDS32 `EX9.IT`

`EX9.IT` executes one 32-bit word of a table whose base is in the ITB register.
Decoding cannot read a register, so `NDS32:LE:32:default` and
`NDS32:BE:32:default` print the index and lift an opaque `ex9` operation. If you
know the base, and the program does not change it, select `NDS32:LE:32:ex9` or
`NDS32:BE:32:ex9` and state it in a private copy of the module. Under
`<processor_spec>` in the copy's `nds32.pspec`, for a table at `0x540000`:

```xml
<context_data>
  <context_set space="ram">
    <set name="ex9_known" val="1"/>
    <set name="ex9_base" val="0x540000"/>
  </context_set>
</context_data>
```

```sh
mkdir -p my-specs/Ghidra/Processors
cp -r specs/Ghidra/Processors/NDS32 my-specs/Ghidra/Processors/
# Edit my-specs/Ghidra/Processors/NDS32/data/languages/nds32.pspec, then:
kuna specs my-specs/Ghidra/Processors/NDS32/data/languages/nds32le_ex9.slaspec
KUNA_SPECS=my-specs kuna decompile fw.bin 0x500000 --raw-image \
    --target NDS32:LE:32:ex9 --base 0x500000
```

Add `first` and `last` to `context_set` when parts of the image use different
tables. In a console session, `set context ex9_known 1` and
`set context ex9_base 0x540000` do the same.

The loaded image must hold the table. Entries are big-endian in both languages,
and the two low bits of the base are ignored. An entry decodes at the address of
its `EX9.IT`, so an indexed `JAL` links to that address plus 2. An indexed `J` or
`JAL` holds target bits 24 to 1 and takes bits 31 to 25 from that address. `EX9.IT`
stays opaque when the base is not stated, the image lacks any byte of the entry,
or the entry is a 16-bit instruction. An unsupported 32-bit entry stops
decoding just as it would in the instruction stream.

### Andes EXEC.IT tables

Andes compilers can replace a repeated 32-bit instruction with a two-byte
`exec.it` that names an entry in a table. The `uitb` register holds the table's
address, which startup code normally sets once. Kuna does not guess it: by default
`exec.it` is a jump into the `ExecTable` overlay. To decode the entries, copy
`specs/Ghidra/Processors/RISCV/data/languages` (with its `.sla` files) and add
the address, **shifted right by two**, to the `<context_set>` in the copy's
`RV32.pspec`. For a table at `0x20ead4`:

```xml
<set name="xtable" val="1"/>
<set name="uitb" val="0x83ab5"/>
```

```sh
kuna decompile firmware.elf main --target RISCV:LE:32:AndeStar_v5:gcc --sleighpath COPY
```

In an ELF file the table is at `_ITB_BASE_` or `_EXECIT_BASE_` if the symbol was kept.
Otherwise look for the write to `uitb`. Load a raw image at the address its
code runs from: a call in the table holds the low 21 bits of its target,
not an offset. An entry the image lacks prints as
`exec.it ?`, and one Kuna has no table row for prints as `exec.it .word VALUE`.
Both are unimplemented. Examples without a row include branches, `jalr`,
atomics, and floating-point, DSP and vector instructions.

## Adding a module Ghidra does not have

Cortus APS3 is the reference: four files and a README (`d3617d648`), and one stage
test (#730).

1. **Write the module and a README next to `data/`.** Say where the instruction set
   came from. Cortus's was recovered from firmware because no opcode table is public,
   so each guessed constructor carries a `# GUESS` comment with its evidence, and the
   README states what is proven (lengths and operand formats for all 256 opcodes) and
   what is not (some mnemonics).
2. **Choose between `unimpl` and an opaque operation by what is known about the
   instruction.** kuna turns `unimpl` into an artificial halt: flow stops there and the
   function is marked truncated. An opaque operation (`define pcodeop
   aps3_unknown_op;`, its result assigned to the destination register) keeps the
   function whole. On Cortus this took the functions with an unimplemented-instruction
   warning from 24 to 0. But an opaque operation is a fallback, not a sound model: it
   claims the instruction has no effect beyond the outputs the constructor writes.
   - Use it when the length, the operands and the set of effects are known, and only
     the computed value is not: a register or flag the instruction writes gets an
     opaque value too.
   - Keep `unimpl` when the instruction may change control flow, access memory, or
     write state the constructor does not name. A fall-through or a missing store there
     produces a wrong CFG or wrong values with no warning, which is worse than a
     truncation that says so.
3. **Measure the `.cspec`, and record the measurement in its comment.** `aps3.cspec`
   gives, per register, the share of call sites that set it and of prologues that save
   it, which is where its argument registers and its callee-saved split come from.
4. **Mark MMIO windows volatile in the `.pspec`**, so repeated register reads do not
   fold into one.
5. **Make it loadable.** If an object format can name this processor, map it in
   `compose_language_id` (`decompiler/crates/kuna-analysis/src/loadimage_object.rs`).
   Otherwise it is reached with `--raw-image --target`.
6. **Check context commits.** `decompiler/crates/kuna-sleigh/tests/verify_context_commits.rs`
   compares every built language with its source. Include the new processor in
   the appropriate group to catch a missing build or an unexpected commit.
7. **Add a stage test** with `<binaryimage arch="<id>:<compiler>">` and the
   instruction bytes in `<bytechunk>`s (`tests/stages/cortus-aps3-constructors.xml`),
   then re-record `docs/baseline-stages.json`
   (`docs/agents.md`, Conventions).

Adding the new spec to the compiler oracle (below) is optional; the Octeon variants did,
Cortus did not.

## Adapting a third-party module

Community SLEIGH modules exist for many processors Ghidra lacks (the backlog in #1789
lists them with their licenses). Starting from one is fine when its license allows it:

- **Apache-2.0, MIT, BSD or ISC**: adapt it. Keep its copyright headers, and add a
  paragraph to `NOTICE` that names the project, its URL, its license and the directory
  it went into, reproducing the license text when the license requires it (the deark
  paragraph is the model).
- **No license, or one that is unclear** (WTFPL, "all rights reserved", a missing
  `LICENSE` file): do not copy from it. Read it for its approach, and write the module
  from the processor manual.

Record in the module's README the upstream repository and the commit it was taken from,
and what kuna changed. The checks in the next section apply in full: a community
module's quality varies, and having been published is not evidence that its p-code is
right.

## Checking a new module

`slacomp` accepting a spec says nothing about its semantics. A PR that adds or largely
rewrites a module states which oracle it was checked against and what was measured.
From strongest to weakest:

| oracle | what it checks | the PR reports |
|---|---|---|
| execution: QEMU, Unicorn, or a binutils-gdb `sim/` simulator | registers, flags and memory after each instruction | instruction forms whose state matches from random inputs, and why each of the rest differs (the s390x proposal #1703 compared 1,047 forms against Unicorn) |
| a reference CPU core in MAME | the same, through MAME's debugger | the same |
| a reference disassembler (`objdump`, `llvm-objdump`) | decode and operand syntax only | mnemonic agreement over real code or assembler-generated vectors (the proposals #1700 and #1703) |
| the ISA manual alone | nothing automatic | hand-checked instruction vectors |

A disassembler oracle does not check flags, carry and borrow, delay slots or bank
switching, so those still need vectors from the manual. Vectors become a stage test:
instruction bytes in `<bytechunk>`s, one function per behavior, with the expected
p-code effect in the comment, as `tests/stages/cortus-aps3-constructors.xml` does.

## Changing a vendored spec

A constructor that produces wrong p-code is a strict correctness fix. It ships with no
option, and its stage test pins the corrected output.

**The compiler oracle.** `decompiler/crates/kuna-slacomp/tests/golden/compiler.sha256`
pins the SHA-256 of each listed spec's decompressed `.sla` element stream, as produced
by Ghidra's C++ `sleigh_opt` at the pinned `GHIDRA_REV`. The stream records source line
numbers, so any edit to a listed spec, or to a `.sinc` it includes, changes its digest,
even when the semantics of the other constructors do not change. To update an entry:

1. Show that the compiler you use reproduces the current digest on the unmodified
   sources.
2. Regenerate the digest on the changed sources with the same compiler.
3. Say in `decompiler/crates/kuna-slacomp/tests/golden/README.md` which entries changed,
   why, and with which compiler.

```sh
cargo test --manifest-path decompiler/Cargo.toml --release -p kuna-slacomp --test compiler_parity
```

An edit can leave the other variants' digests unchanged only if their preprocessed
source is unchanged, line numbers included. The `x86-16` hook in `ia.sinc` met both
conditions: it is under `@ifdef IA16` and replaced three blank lines, so the `x86` and
`x86-64` digests did not move. Keeping the line count is a technique for that, not a
guarantee. Run `compiler_parity` and look at every entry that includes the changed file.

**Shared `.sinc` files reach every language that includes them.** A change meant for
one variant goes behind a guard: `x86-16.slaspec` defines `IA16`, and the Octeon
constructors sit behind conditional guards in the shared MIPS `.sinc` files
(`e27d88545`).

**Upstream syncs.** `tools/sync_upstream.py` maps Ghidra's
`Ghidra/Processors/<P>/data/languages/` onto these directories and falls back to a
three-way merge when a file was edited locally (`docs/history.md`, Upstream provenance
& sync). Small, local edits are what keeps that merge clean.

**Describe the change** in `docs/spec/02-lift-and-flow.md`, as its Octeon and x86-16
passages do.

## Before committing

1. `kuna specs` on the changed spec compiles with no new errors.
2. The `compiler_parity` test above passes, with any digest change explained.
3. The four gates in `docs/agents.md` pass.
