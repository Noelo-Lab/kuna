# diffverify — calling-convention models against compiled code

Tier C runs kuna's IR and the machine code, but both sides take the calling
convention from the same `.cspec`: which registers and stack slots hold a call's
arguments and its return value, which registers a call leaves alone, and how many
bytes a callee pops. An error there is the same on both sides, so no Tier C run
can see it. Two have been found that way by accident (`kuna-semcheck/AGENTS.md`):
ARM's cspec lists `lr` and `pc` as preserved, and x86-64's names only RAX, RDX and
XMM0 as killed.

`decompiler/crates/kuna-semcheck/scripts/cspec_check.py` asks a compiler instead. clang does not read a
cspec, so where its code puts things is independent evidence.

```sh
(cd decompiler && cargo build --release -p kuna-semcheck)
python3 decompiler/crates/kuna-semcheck/scripts/cspec_check.py                 # every target
python3 decompiler/crates/kuna-semcheck/scripts/cspec_check.py --arch arm-hf --all --keep /tmp/probes
```

It needs clang, ld.lld and llvm-nm with the targets' backends, and Unicorn 2.1.2.
`make test-diffverify-tools` runs it, through `test_cspec_check.py`, as CI does.

## 1. What it compares

For each target it builds two objects with clang (`-O2`, freestanding, no
inlining or sibling calls) and links them statically:

| probe | compiled side | kuna's side |
|---|---|---|
| `probe_<case>` calls `sink_<case>(...)` with a distinct marker in every argument; the sink stores each parameter in a global | Unicorn runs the caller up to the callee's entry, then finds where the callee reads each parameter (below) | the storage kuna's model gives each parameter of `sink_<case>`'s declared prototype |
| `sink_<case>` returns | Unicorn runs it from entry to return and measures the stack pointer | the prototype's `extrapop` |
| `use_<type>()` calls `ret_<type>()`, which returns a marker, and stores the result in a global | Unicorn runs to the return from `ret_<type>`, then finds where the caller reads the value | the prototype's output storage |
| `keep_int` and `keep_fp` (where the target has an FPU) each keep 16 values, returned by calls, across a call to `touch()` | run once with sentinels in every register; then with `touch` replaced by a stub that clobbers chosen register bytes | the model's `unaffected` and `killedbycall` lists |

`kuna-semcheck abi-model BINARY FUNCTION... --decl "C DECLARATION"...` prints kuna's
side: it loads the binary, states each prototype with `parse line`, decompiles the
function and prints the storage of each parameter and of the output (the physical
pieces of a joined one), the `unaffected` and `killedbycall` lists and `extrapop`.

Where the compiled code reads a value is found by changing it: from the callee's
entry (or the point a call returns to) the rest of the probe runs once as it is,
then once for each register and each stack slot with that spot's bytes changed. A
stored value that changes was read from that spot. Comparing only the bits in
kuna's storage is not enough: a compiler that builds a constant in a scratch
register before moving it can leave the same bits in a register the other side
never reads. clang 22 does that for the `double` of `struct S_ld` on RISC-V
(`fmv.d.x fa0, a1`), and kuna's model before #2098, which read `a1`, passed
against clang 22 and failed against clang 20 and 21.

A run counts only if it ends where it should: a caller at its callee's entry, a
callee back at its return address. One that faults or runs out of steps is
`unsupported`, whatever its registers hold.

A finding is one of:

- `match`: the compiled code reads the value from exactly the spots kuna's
  storage lies in, and kuna's storage, read in its piece order, holds the marker;
- `mismatch`: it reads it from other spots (the line names kuna's storage and
  the spots the code reads), or from the same spots in another order;
- `control`: a link register or program counter kuna lists as preserved changed.
  A call writes the one and a return the other, so no caller keeps a value there.
  kuna-semcheck leaves them out of what it puts back (README §2);
- `known`: a finding listed in `decompiler/crates/kuna-semcheck/scripts/cspec_known.json` with its
  reason, the same kind and the same text: kuna's storage and the spots the code
  reads. The text holds nothing a compiler's register allocation leaves behind,
  so an entry holds across compiler versions. It does not fail the run. A known entry whose finding is now
  different (kuna reads yet another register) is `changed`, and one that now
  matches is `fixed`; both fail, so a new fault cannot hide behind an old entry and
  the list is pruned when the model is fixed;
- `unsupported`: the script cannot read the storage kuna names, kuna did not
  decompile a probe, a run did not end where it should, or no changed spot
  changes a stored value. It fails the run: a
  check that did not happen is not a pass;
- `unexercised`: a register kuna lists as `unaffected` in which no probe keeps a
  value across the call, so nothing tests whether callers may rely on it. It is
  reported and does not fail; today only RISC-V `gp` and `tp`, which compilers do
  not allocate.

The preserved-register check runs both ways. A register kuna lists as `unaffected`
that the compiled function returns changed is a mismatch. And if the function's
result changes when the stub clobbers every register kuna does not list, or only
the registers kuna lists as `killedbycall`, the compiled code keeps a value across
the call somewhere kuna's model says a callee may destroy; the registers that do it
alone are named. A register in both lists is a mismatch too.

The probes' values come from calls and are combined with one more call's result
after `touch`, in a way the compiler may not reassociate. Otherwise it recomputes
them from the arguments, or folds them into one running sum, and keeps only two or
three registers live: an early version left ARM's `r5`-`r11` and `d8`-`d15` unused,
and so untested. Each `unaffected` register is clobbered alone to see whether some
probe keeps a value there.

The tests plant a fault of each kind in kuna's x86-64 model (two argument
registers swapped, a wrong return register, a wrong `extrapop`, RAX listed as
preserved, the callee-saved registers left out, RBX listed as killed, a register
the script cannot read) and check that each is reported, and that a run that does
not return yields no match.

## 2. Targets and cases

| target | clang target | kuna's model |
|---|---|---|
| `x86-64` | `x86_64-linux-gnu` | `x86-64-gcc.cspec` `__stdcall` |
| `x86` | `i386-linux-gnu`, `-mno-sse` | `x86gcc.cspec` `__cdecl` |
| `aarch64` | `aarch64-linux-gnu` | `AARCH64.cspec` `__cdecl` |
| `arm-hf` | `armv7a-linux-gnueabihf`, VFPv3 | `ARM.cspec` `__stdcall` |
| `arm-soft` | `armv7a-linux-gnueabi`, soft float | `ARM.cspec` `__stdcall` |
| `riscv64` | `riscv64-linux-gnu`, `lp64d` | `riscv64-fp.cspec` `__stdcall` |

Argument cases: ten `int`s; every integer width and a pointer; ten `double`s; 18
`float`s; integers and floating point mixed; 64-bit values after a 32-bit one
(register-pair alignment); and structures of two `long`s, two `double`s, two
`int`s, two `float`s and a `long` with a `double`, alone and between two `int`s.
Return cases: each scalar type, and those structures where the ABI returns them in
registers.

## 3. Results

On every target the argument and return placement, the stack cleanup and both
directions of the preserved-register check agree with clang, except:

- **ARM hard-float back-filling** (`known`). AAPCS-VFP lets a `float` take an
  `s` register a `double` skipped for alignment. For
  `(int, double, long, float, int, double, char, float, long long, double)` clang
  passes the second `float` in `s3` and the last `double` in `d3`. kuna's model
  takes `s` registers strictly in order, so it reads them from `s6` and `d4`. A
  decompile of such a call or callee names the wrong registers. This is a kuna
  finding, not yet fixed.
- **RISC-V structures of one integer and one floating-point field** (fixed).
  The lp64d psABI passes and returns `struct { long; double; }` in `a0` and `fa0`.
  `riscv64-fp.cspec`, as Ghidra's, had no rule for a mixed structure and joined
  `a0` and `a1`. #2098 added the rule, and both cases now match.
- **`lr` on ARM and `x30` on AArch64** (`control`), listed as `unaffected` by the
  cspecs; see above.

## 4. Not covered

Variadic calls; structures passed or returned in memory (a hidden pointer);
Windows x64 and other non-default models (`__fastcall`, `__thiscall`,
`__stdcall` on x86-32); big-endian targets; MIPS, PowerPC and SPARC. Each needs a
case set and, for Windows, a PE link.
