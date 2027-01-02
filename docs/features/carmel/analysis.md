# Carmel: how many instructions are in four words?

```sh
printf '\000\354\053\000\354\053\000\354\253\000\354\053' > carmel.bin
kuna disassemble carmel.bin 0x100-0x104 --raw-image \
  --target Carmel:LE:24:default --base 0x100
```

The proposed raw input is little-endian within each 24-bit CODE word. This
example uses the same `nop` payload four times. Only the format bit of the
third word differs. The listing should have three rows:

| CODE address | Words | Bytes | Operations |
|---|---|---:|---|
| `100` | `2bec00 2bec00` | 6 | `nop` in parallel with `nop` |
| `102` | `abec00` | 3 | `nop` |
| `103` | `2bec00` | 3 | `nop` |

A listing starting at `101` should instead start with one three-byte `nop`.
The odd word can be an entry point even when the preceding word decoded as
part of a pair. The entry does not depend on which address kuna visited last.

At an even address the top bit of the following word selects a full 48-bit
instruction when set. When clear, the current word's top bit separates two
sequential operations from one parallel issue. An even three-byte instruction
therefore needs information from a word it does not consume. Zero padding at
the end of a read is not evidence for either format.

This distinction also matters for control flow. Two delay issues can consume
six, nine or twelve bytes. SLEIGH's `delayslot(n)` expands whole instructions
until they cover at least `n` bytes. `delayslot(1)` already gives one issue,
but no single byte threshold gives exactly two for all three spans. A call's
saved return word must be checked separately from the end of its slots. For
example, see the [short-slot call in #1936](https://github.com/Noelo-Lab/kuna/pull/1936#issuecomment-7133892150).
