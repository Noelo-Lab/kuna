# Infineon Carmel

`Carmel:LE:24:default` takes raw CODE as little-endian triples. Addresses
count 24-bit words. DATA has a separate address space of 16-bit words, so a
load from DATA word 7 and a branch to CODE word 7 do not refer to the same
bytes.

```sh
printf '\000\354\053\000\354\053\124\200\261\000\330\053' > carmel.bin
kuna disassemble carmel.bin 0x100-0x104 --raw-image --target Carmel:LE:24:default --base 0x100
kuna raw-pcode carmel.bin 0x100-0x104 --raw-image --target Carmel:LE:24:default --base 0x100
kuna decompile carmel.bin 0x100 --raw-image --target Carmel:LE:24:default --base 0x100
```

The first two words issue together. The third writes 42 into `a0l`; the
fourth returns. Starting at `0x101` instead decodes a single NOP, even if
nothing has decoded the preceding pair.

The encoding rules were recovered by comparing disassembly and observed
instruction results. The examples here and in `tests/stages/kuna-carmel-issues.xml`
are hand-encoded. The compiler spec describes the stock TASKING scalar
convention, not function-specific register assignments.

The initial constructors cover issue boundaries, NOP, unpredicated literal
moves to address registers, accumulators and their halves, register
moves into accumulators and halves, `inc` and `dec` into an accumulator
half, and unconditional relative
jumps, calls and returns. A number in braces is the encoded number
of delay issues. A jump or call runs up to three, a return up to five.
A call at word `0x100` with `{1}` saves word `0x104` even when the slot
at `0x102` is only three bytes. Word `0x103` still decodes on direct entry.
See `tests/stages/kuna-carmel-call.xml`.

`a1l = inc(a0l) || a0l = dec(a1l)` reads both original halves. The
same two words issued sequentially leave `a0l` unchanged when neither
operation saturates. A lone word uses the left flags even at an odd PC.
With `ecfg.ALIM` set, incrementing `0x7fff` or decrementing `0x8000`
keeps the signed endpoint instead of wrapping.

`a1l = a0l || a0l = a1l` exchanges the halves. A move from a word to
a whole accumulator sign-extends it unless marked `(unsigned)`. A move
between whole accumulators copies the guard byte too. Neither kind of
move limits the value. `btr` and `x` name register 1 on the left and
register 2 on the right.

A `cliw` row lists the definition index,
frame, two address and read/write pairs, the last two addresses and the
condition bits (ALU1, MAC1, ALU2, MAC2 from high to low). It does not
include the four words of the definition.
Unresolved references and unidentified operations have no p-code. A listing
is not evidence that the entire program can be lifted.
