# The lift against Unicorn

Both sides of `check` use kuna's SLEIGH specs and p-code semantics, so an error there is
invisible to it. `scripts/lift_check.py` tests them on their own: it runs one instruction's
p-code and the same instruction under Unicorn (QEMU's TCG as a library) from the same
state, and compares the results.

```sh
make semcheck
python3 decompiler/crates/kuna-semcheck/scripts/lift_check.py x86-64|aarch64|thumb BINARY [--limit N] [--states N]
```

It needs `unicorn==2.1.2` and exits 1 when an instruction form differs. Follow
[triage.md](triage.md) before naming a cause: the spec, Unicorn, kuna-semcheck's evaluator,
this driver and the architecture's own undefined results have each been the answer.

- **kuna side:** `kuna-semcheck step` sweeps each function and picks a few instructions of
  each form: the mnemonic, with every number in the operands replaced. It runs each from
  random values of the named registers and prints the registers before and after, the memory
  bytes read and written, and the next address. `--canonical` keeps 8-byte registers below
  2^47, so that a pointer among them is one the address space can hold.
- **Unicorn side:** the driver sets the same registers, flags and memory, runs the
  instruction, and compares the registers, the flags the architecture defines after it, the
  bytes written, the next address, and any byte Unicorn reads that kuna did not.

Skipped, and counted:

- an instruction that reads or writes a register outside the compared set (x87, MMX, the
  upper half of a YMM register, `FPSCR`, ARM's `D16` and up). SLEIGH's own scratch registers
  do not count;
- user operations `step` does not run (`syscall`, `cpuid`, coprocessor access);
- a Thumb instruction inside an IT block, whose condition comes from state that one
  instruction run alone does not carry.

## Results

| binary | forms | same | `AF` only | differ | skipped |
|---|---:|---:|---:|---:|---:|
| x86-64 `factor` | 1,153 | 858 | 293 | 0 | 2 |
| x86-64 `bash` (first 2,000 instructions picked) | 1,259 | 988 | 269 | 0 | 2 |
| Thumb `betaflight` STM32F405 (first 2,000) | 847 | 585 | — | 7 | 255 |

Ghidra's x86 spec does not compute the auxiliary carry `AF` for most arithmetic. No
decompiled C reads it, so those forms are counted on their own.

## Known differences

| instructions | kuna | the architecture | where |
|---|---|---|---|
| AArch64 `ldrsh`/`ldrsb` into a `W` register | sign-extends into all 64 bits of `X` | sign-extends to 32 bits, zeroes the top 32 | `AARCH64base.sinc`: the 32-bit forms write `Rt_GPR64 = sext(...)` |
| Thumb `stmia Rn!` with `Rn` in the list | no writeback | `Rn += 4 × count`, always | `ARMTHUMBinstructions.sinc`: `Rn_exclaim_WB`, the LDM rule, is used for STM too |
| Thumb-2 `ands`, `bics`, `mvns` with an expanded immediate or a shifted register | `C` unchanged | `C` is the shifter's carry-out | `thSBIT_ZN` sets `Z` and `N` only |
| VFP `vcvt.s32/u32.f32` out of range | x86's integer indefinite, or 0 | saturates | p-code's `TRUNC` leaves it undefined |
| VFP `vfma`, `vfms`, `vfnma` | one unit in the last place off | fused | the spec multiplies and adds with a rounding between |
| VFP `vsqrt` of a negative | `0xffc00000` | `0x7fc00000`, ARM's default NaN | the default NaN differs by architecture |

The first three are errors in the vendored SLEIGH specs, and every decompile of those
instructions has them. After `ldrsh w0, [x1]`, kuna's IR holds a 64-bit sign extension where
the machine holds a zero-extended 32-bit value, so a later 64-bit use of `x0` is wrong. The
VFP rows are operations p-code cannot say exactly. `check` runs the same semantics on both
sides, so none of these becomes a `DIFFERS` there.

A data word that a function sweep decodes as code can also differ: `betaflight`'s list has
two such forms, which write `pc` with a register the architecture forbids there.
