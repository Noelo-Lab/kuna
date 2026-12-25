# What kuna-semcheck does not check

`AGREES` means that the runs made agreed on what is compared. This page lists what is not
modelled, not compared, or only guessed. A difference that rests on one of these guesses is
reported as `UNKNOWN`, not `DIFFERS`.

## Outside its reach

- **The printed C.** The check ends at the final IR. A cast, a precedence or a type name the
  printer gets wrong is not seen.
- **Shared inputs.** The SLEIGH specs, the p-code semantics (`src/semantics/value.rs`) and
  the `.cspec` calling conventions are the same on both sides.
  [lift-check.md](lift-check.md) and [cspec-check.md](cspec-check.md) test them on their own.
- **Rare inputs.** 256 random runs do not hit `x == 0x1badb002`. `--concolic N` helps with
  integer branches.
- **Presets.** `check` uses the catalog's default options and `kuna decompile`'s Listing and
  discovery defaults. `kuna decompile` in its `auto` mode also applies the `aggressive`
  preset below 500 KiB and `fast` from 2 MiB. `--mode auto` applies the same preset. The
  PPC32 PIC-import and arm64e selections of a preset, which belong to the file load, are not
  applied.
- **Code no run reaches.** When kuna misses that a call does not return, it prints the bytes
  after it as code. No run gets there, so nothing differs.

About one function in ten gets no verdict: the run budget, SIMD and other user operations,
and traps are the usual reasons.

## Calls

- **A callee outside the image** gets the same stub on both sides: it kills the registers the
  convention says it kills and may change the memory it can reach. Its integer arguments do
  not change what it does. An argument kuna invents or drops for a callee without a declared
  prototype is not seen there. A pointer cut to a narrower argument gives a suspect line.
- **What a callee can reach through a frame pointer** is kuna's local that holds it. A
  stubbed callee is not compared past that local, so a local kuna sizes too small can hide a
  difference. A callee run for real is compared on the bytes it reads, but only where kuna
  has a local. A store to a frame slot kuna never recovered is not compared.
- **PLT stubs.** A call is checked to go to the right stub. Where the stub leads comes from
  relocations the machine side does not apply.
- **Function pointers the harness made up.** An indirect call through a random pointer
  argument can land inside another function. The run usually ends as `UNKNOWN`, so the
  function goes unchecked.
- **Stack arguments** are replayed for x86-32 `cdecl` only, and only for the slots call
  recovery found.
- **System calls.** Each argument kuna passes is compared with the machine's register at its
  place. How many a given call needs is not known, so one left out at the end is not a
  difference. One left out in the middle is `UNKNOWN(unsupported-op)`.

## Memory and return values

- **The caller's stack.** Above the return address lie the incoming stack arguments, which
  kuna may fold into variables, and the caller's frame. Writes there are not compared.
- **Stack deeper than 8 MB** below the entry stack pointer is left out of every comparison.
- **The return value** is compared at the width kuna claims, unless `--contract` gives the C
  prototype. A return kuna claims too narrow shows only when a caller that reads the missing
  bytes is checked. A contract file is read without a preprocessor. A return type it cannot
  tell is an error, not a guess.
- **A wrong return address** is `UNKNOWN(unsupported-op)`, but only in a run that used no
  stub: a stub's guessed stack cleanup can move the stack pointer.
- **Inferred parameter types.** A parameter kuna infers as `bool` is checked with 0 and 1 and
  then with any byte. One it infers as a narrow integer, in a register the ABI extends, is
  checked with extended values only.

## Machine faults

- `check` does not model x86's divide fault when a quotient does not fit. The p-code result
  is truncated on both sides. A division by zero traps.
- Runs in which both sides trap are not counted, and the report says how many.
- `check` traps a store to read-only image data. A read of unmapped memory gives made-up
  bytes, not a fault. `oracle-case` has a full memory map instead.
- Embedded code that switches stacks (an RTOS context switch) or whose made-up lengths
  overrun a callee's frame usually ends as `UNKNOWN(abi-violation)`.

## `prove` and `oracle-case`

- x86-64 ELF only, at a fixed address, without calls, floating point or SIMD. Everything
  outside the model is `INCONCLUSIVE`.
- The direction flag is 0 at entry, as the ABI requires. A `rep` instruction that can stop
  early (`repe scasb`) is `INCONCLUSIVE`.
- Inputs on which the machine code's own division faults are left out, and the report's
  `limitations` say so.
- An equivalence result holds for the declared inputs and memory, and for the shared SLEIGH
  and p-code semantics.

## Not run in CI

`scripts/sail_rv64.py` needs an Isla build and `scripts/proof_certificate.py` needs cvc5 and
Ethos. Their tests skip when the tools are absent, as they are in CI, so only the parts that
need no external prover are tested there. `localize` exits 0 for a function whose check is
`UNKNOWN`: read its output.
