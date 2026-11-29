# 02 — Lift & flow recovery

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p2_lift
```

For Go images, `kuna_atomicxadd.rs` records a bounded single-instruction
LOCK/load/add/exchange/store/UNLOCK candidate before SSA. The record retains
original op identities and the old-value load; it changes no p-code. All memory
accesses must share the same storage address and four- or eight-byte width,
and the exchange must copy a loaded old value into a register without changing
the memory address before the store. Extra calls, branches, transaction hints
and effects refuse. Flow overrides do not acquire a record. The record is
cleared on restart and cannot authorize a later rendering without the final
whole-function SSA proof described in chapter 09.

This phase turns an entry address into a function: raw p-code ops for every
reachable instruction, a basic-block graph over them, a call-spec record per
call site, and — the centerpiece — a recovered `JumpTable` for every indirect
branch that is really a switch. The driver is
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (follow_flow_on_fd)`
(the C++ `Funcdata::followFlow`): it constructs a
`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (FlowInfo)` over the fresh
`Funcdata`, applies the architecture's flow options (default
`error_toomanyinstructions`, instruction budget 100000 —
`decompiler/crates/kuna-decomp/src/infra/architecture.rs (reset_defaults_internal)`),
runs op generation + block generation, maps each recovered jump table's
addresses onto block out-edges (`JumpTable::switch_over`), and finally computes
the dominator tree (`structure_reset`) the SSA phase requires. `FlowInfo`
reaches the architecture only through the
`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (FlowEnvironment)` trait; the
live implementation is
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (ArchFlowEnv)`.

Instruction and byte queries over a headerless raw image use the caller's
SLEIGH language and file mapping without adding function entry points. Their
walks and mapping checks use byte offsets; input and reported CODE addresses
use the language's address units. Byte counts and lifted varnode offsets are
not rescaled.

PPC32 `blr` and its conditional forms are not necessarily ABI returns: LR can
hold a locally computed code address. Before return processing discards that
target, `decompiler/crates/kuna-decomp/src/p2_lift/kuna_ppc32lrflow.rs (classify)`
propagates raw p-code values over the function's blocks to a fixed point.
Constants, combinations of proven values and loads from immutable image data are
re-followed as indirect branches;
ordinary incoming LR values, saved copies and unproved reloads remain returns.
An image load requires readable bytes in the code address space, read-only and
nonvolatile properties across its full width, and no preceding untracked store
or call on any incoming path. A fixed address alone is not proof of a code
pointer: writable slots can hold a saved incoming LR and remain unproved.
The proof tracks exact stack stores and reloads, invalidates overlapping writes,
projects known constants into narrow register views in either byte order,
forgets memory across calls and respects each callee's preserved registers. It
makes no claim when the bounded analysis runs out of work or loses provenance.
Explicit flow assertions win. Newly reached code is checked again before the
caller-local import proof runs. Reclassified LR targets discard the low two bits
and use the 32-bit instruction address, including with eight-byte registers;
QEMU confirms a target with a low bit set reaches the same instruction. This
classification repair has no option.

Automatic branch overrides are temporary discovery decisions. The proof keeps
the values from each path together through joins. It evaluates each calculation
within one path and collects the resulting destinations. A block can retain up
to eight distinct states. If it exceeds that bound, only facts shared by all
incoming states survive the join. Each surviving state must prove a destination
before flow can install the table. A known conditional outcome or dispatch target
restricts the edges that its state can reach. Masking and logical right shifts
preserve known comparison bits when a condition register also contains an
unknown status bit. The proof checks the recovered destination set after each
expansion. A mismatch triggers another flow pass with the proven
addresses and address-based case labels. When a newly completed table forms
a loop back to its own dispatch, the proof must resolve each incoming edge
to one destination. Flow copies the work before the transfer and uses direct
edges for those paths, so a switch exit cannot hide a repeated dispatch.
A converted direct tail call is
rechecked against LR at the call site. When another computed destination is
possible, flow follows the instruction again as an indirect branch. If one
incoming edge proves an LR restore while another proves a computed transfer,
the returning edge receives a closed copy of the work before the transfer.
This preserves the call on paths that still prove its destination. A restart
derives these decisions again without changing explicit caller assertions.
Calls, further branches and other contexts that cannot be copied safely cause
a diagnostic instead of publishing an unproved branch. An unknown branch
decision or a call after the incoming return address is observed may select
paths based on that address. The proof retains that possibility at joins
and declines to classify subsequent LR transfers on those paths. An
unconditional store of the incoming LR followed by an independently proven
constant transfer can still reach its destination. Computations carry dependence
on the incoming LR to their results. A branch predicate, indirect target,
memory address or escaping value can expose that dependence. An unused
register result leaves the proof intact. The proof also accounts for partial
stores of the incoming LR, partial overwrites of a saved LR slot and unresolved
loads that may alias it. A known store that completely overwrites the slot
discards the old fact. An equality constraint can make an apparent target the
caller's return address. The proof conservatively retains such returns without
solving general path constraints. Proof work is bounded across discovery and
revalidation together; exhaustion cannot validate a temporary decision.
Entry registers begin unproved: an input register can already contain the
return address. A move from an input into LR alone is not evidence of a
computed branch. An explicit flow assertion remains available when the caller
knows that an otherwise unproved target is a branch.
Idempotent bitwise copies and the e500 zero extension of a four-byte address
preserve its stack or incoming-return identity in an eight-byte register.

Ordinary code never proves a constant LR, so the discovery round first runs
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_ppc32lrflow.rs (may_return_constant_lr)`,
a single-state pass whose joins take the union of every path and context. It
records only which bits of a location may be known zero or one, and which
incoming-stack offset an address may have. Each operation over-approximates
the proof's own transfer: a constant needs every input possibly constant, the
partial-bit rules keep the bits they could know, calls and user operations
forget what the proof forgets, a store to one known stack offset replaces that
slot, and a store to an unknown offset may reach any slot. Temporaries are
dropped on edges that leave an instruction; a temporary read after such a drop
without being written again is unknown. If no LR return can see a fully known
LR on any path, the round has no site, and the multi-state fixed point does
not run.

In 64-bit code spaces, SLEIGH display operands marked as code addresses retain
that interpretation through their nested display subtables. Their evaluated bit patterns
print as unsigned hexadecimal addresses even when bit 63 is set; ordinary
signed immediates keep their minus sign. Pattern-expression arithmetic already
wraps at 64 bits. This lets disassembly and its direct-reference consumers
agree on upper-half branch and call targets, including Apple arm64e kernel
addresses (issue #1505). Text disassembly always separates the address and
encoding columns, including a full-width address. This is a correctness repair
without an inference option.

Loader-validated MIPS lazy-binding resolver sites carry call-and-return
overrides in the shared architecture snapshot
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_stubtailcall.rs (flow_override)`). The resolver binds the import
and jumps to it with the stub caller's return address restored, so the stub is a
tail call: flow recovery keeps the indirect call, including its delay slot and
register writes, and ends the stub with a return after it. It is not an
indirect branch, so no jump-table recovery or fallback warning applies. It does
not follow a nonexistent local return into the next stub or section padding,
and does not declare the imported function no-return. Explicit per-function
flow overrides take precedence. Raw inputs and unvalidated stubs do not acquire
these facts. The object loader validates the stubs once per image
(`decompiler/crates/kuna-analysis/src/loader/kuna_mipsstubs.rs (MipsLinkage)`);
for a MIPS language bootstrap installs their resolver sites, and the Listing and
`kuna xrefs` walks follow the same sites.
Off, the resolver call is decoded as an ordinary call that falls through into
the next stub, as upstream decodes it, and the Listing keeps that fall-through.

Canonical PowerPC `bcl 20,31` PC reads into the
current function's accepted single-function body follow the taken edge while
preserving the LR write. The inline literal after the instruction is not a
return continuation. This avoids dropping the remaining body when its interior
entry is suppressed. The destination must be forward, skip at most three words,
lie strictly inside that body and not be a known function. A `bcl` to the next
instruction cannot be a call. When it skips literal words, the fall-through path
from the target (following direct unconditional branches inside the body, and
past conditional ones) must read LR with `mflr` within 32 instructions, before
any LR return, LR write, call, other unconditional transfer or trap. Within the
next 32 instructions, a D-form load based on the register that `mflr` wrote
must read one of the skipped words, with a displacement inside the skip, before
any instruction that may overwrite that register and before any return, call,
CTR jump, absolute branch or trap. A load based on r0 does not count, because
a D-form base field of zero means address zero. In the same window the path must
not move the `mflr` register back into LR, and must not return through LR
before `mtlr` from another register restores it. Either of those resumes at the
skipped words, so they were code returned to, not a literal. A forward
`bcl 20,31` to a helper that never loads those words, whether it returns
through LR, restores LR first or tail-jumps away, or to one that loads them and
then returns into them, is therefore still a call. All 20,573 forward `bcl 20,31`
sites inside FDE bodies of 135 compiler-built PPC32 images satisfy this rule;
the 570 that skip literal words load one within 19 instructions of the `mflr`.
Other calls retain their existing treatment. The rewrite is the same
CALL-to-BRANCH conversion the call-trampoline rule uses. The recognition
lives in `decompiler/crates/kuna-decomp/src/p2_lift/kuna_ppcpcread.rs (is_pc_capture)`.

The A32 single-register `POP {pc}` alias (`ldr pc,[sp],#4`) lifts as a return,
including its conditional forms. Its address mode still advances SP by four
bytes and its PC write preserves interworking. Other PC loads retain their
existing branch behavior; an explicitly prepared LR retains the indirect-call
form. This is a SLEIGH correctness repair, without an inference option.

The 16-bit Thumb `stmia Rn!,{list}` always writes the base back, adding four
bytes per listed register, and disassembles with the `!`. Upstream gave it
`ldmia`'s rule, which skips the writeback when `Rn` is in the list, so after
`stmia r0!,{r0,r1}` the base kept its entry value. `ldmia` keeps that rule,
which is the architecture's for loads. The word `stmia` stores for a listed
`Rn` is its entry value: the architecture defines that only when `Rn` is the
lowest listed register and leaves it UNKNOWN otherwise, and the entry value
is what QEMU stores there. This is a SLEIGH correctness repair, without an
inference option.

The Thumb-2 flag-setting `ands`, `bics`, `movs` and `mvns` with a modified
immediate or a shifted register set C to the shifter's carry-out, as `orrs`,
`eors` and `tst` already did: bit 31 of a rotated constant, the last bit
shifted out of the register, or C itself when nothing is rotated or shifted.
Upstream set only N and Z, so a `bcs` after `ands.w r0,r1,r2,lsr #1` read the
carry from before it. `movs.w` of an unshifted register still leaves C alone.
This is a SLEIGH correctness repair, without an inference option.

The ARM VFP compares (`vcmp` and `vcmpe`, f16, f32 and f64, against a
register or zero, in A32 and Thumb) set the carry for unordered operands.
The architecture writes NZCV as 0110 for equal, 1000 for less, 0010 for
greater and 0011 for unordered, so C is "not less than". Upstream's
`FloatVectorCompare` macro in
`specs/Ghidra/Processors/ARM/data/languages/ARMneon.sinc` computed C as
`op2 f<= op1`, which is false for a NaN. After `vmrs APSR_nzcv, fpscr`,
`bhi` and `bcs` then decided a NaN as not taken and `bls` and `bcc` as
taken, the opposite of the hardware, whatever the NaN folding does later.
C is now the negation of N, `!(op1 f< op2)`, the value AArch64 `fcmp`
already gives it (0011 for unordered, `op1 f>= op2` otherwise). This is a
SLEIGH correctness repair, without an inference option.

The SPARC floating-to-integer constructors use the integer result width:
`fdtoi` and `fqtoi` write one 32-bit word through `fsrd`, while `fstox` and
`fqtox` write 64 bits through `fdrd`. Scalar destinations preserve odd register numbers;
double destinations use the V9 encoding that maps an odd encoded field into
the upper register bank. The rules apply in both language variants. See the
[SPARC V9 instruction mapping](https://docs.oracle.com/cd/E19963-01/html/821-1607/sparcv9-32853.html).
This is a SLEIGH correctness repair, without an inference option.

The AArch64 float-to-integer conversions and round-to-integral instructions
round in the mode they name. Upstream lifts every scalar, SIMD-scalar and
vector `FCVT{A,M,N,P,Z}{S,U}` as `TRUNC(x)`, and every `FRINT{A,I,M,N,P,X,Z}`
and `FRINT32/64{X,Z}` as `TRUNC(x)` written into the float register, so
`(int)floorf(x)` and `(int)ceilf(x)` lifted alike and a test of the floor
against the ceil of one value folded away (Kuna #1535; upstream master is
unchanged as of 2026-11-10). A conversion now truncates `FLOAT_FLOOR(x)`
(`M`), `FLOAT_CEIL(x)` (`P`), `FLOAT_ROUND(x)` (`A`: ties away from zero,
which is what p-code's `ROUND` does), the `FLOAT_ROUNDEVEN(x)` user op (`N`),
or `x` itself (`Z`, unchanged). The conversions do not saturate: an input
whose rounded value is outside the destination's range converts as `TRUNC`
does. `FRINTM`, `FRINTP` and `FRINTA` are `FLOAT_FLOOR`, `FLOAT_CEIL` and
`FLOAT_ROUND`; `FRINTN` and `FRINTZ` are the `FLOAT_ROUNDEVEN` and
`FLOAT_TRUNC` user ops; `FRINTX` and `FRINTI`, which round in the FPCR mode
with and without the inexact exception, are the `FLOAT_RINT` and
`FLOAT_NEARBYINT` user ops. Each of these is exact for every input,
including values too large for any integer, infinities, NaNs and negative
zero. Chapter 05 types the four user ops as floats. `FRINT32Z` and
`FRINT64Z` are `INT2FLOAT` of a 32- or 64-bit `TRUNC(x)`, and `FRINT32X` and
`FRINT64X` the same of `FLOAT_RINT(x)`: exact while the rounded value fits
the integer, except that a result of zero is +0.0 even for a negative input;
like the other scalar and 64-bit vector writes they now zero the bits of the
vector register above the result. Unsigned conversions keep the signed
`TRUNC` of the destination width, exact when the rounded value is at least
zero and below 2^31 (2^63 for a 64-bit destination); a negative one, which
the instruction saturates to zero, converts as a signed value. The only
unsigned spelling p-code has, a wider `TRUNC` narrowed to the destination,
prints `(long)x & 0xffffffff` and widens every variable that holds the
result. The SVE forms stay user ops. Subtables beside the mnemonic tables
decode the mode (`fcvt_srnd`, `fcvt_vrnd`, `fcvt_vlanes`, `frint_s` and
`frint_vlanes` in
`specs/Ghidra/Processors/AARCH64/data/languages/AARCH64neon.sinc`); every
encoding decodes and disassembles as before, and `FCVTZS` and `FCVTZU` lift
to the same p-code. This is a SLEIGH correctness repair, without an inference
option.

The AArch64 X-register forms of `CASP`, `CASPA`, `CASPL` and `CASPAL`
compare the first register against the doubleword at the base address and
the second against the doubleword at base plus eight, in both byte orders.
On a match the replacement pair is stored in that same order. Both outcomes
write the old words back to the expected pair. When a pair ends in XZR,
that operand reads as zero and discards writeback.

The AArch64 SVE scalar counts `CNTB`, `CNTH`, `CNTW` and `CNTD` overwrite
the destination X register. Each element width has its own user operation
taking the encoded predicate pattern and the decoded multiplier. The active
vector length stays implicit in that operation. Scalar increments and
decrements also take the previous value of the destination.

Single-predicate `WHILELO` takes two unsigned W or X bounds and the
encoded element size (log2 bytes). Its predicate user operation overwrites
the destination. N is set when the first bound is below the limit, Z is its
inverse, and V is clear. C is set when the active prefix does not fill the
vector. The lift compares the unsigned distance between the bounds with
the current lane count, obtained from `CNTB ALL` and the element size.
Dead-code removal drops the native AArch64 byte-count query when its
result is unused. A live count still reads the current vector length.

The unpredicated SVE2 `EOR3 Zdn.D, Zdn.D, Zm.D, Zk.D` reads the old
destination and both other Z registers, even when register numbers coincide.
It lifts to two bitwise XORs over the full Z register in the language model.
The model gives each Z register 32 bytes. It does not vary that width with the
hardware vector length.

The AArch64 sign-extending byte and halfword loads with a `W` destination
(`ldrsb`, `ldrsh`, `ldursb`, `ldursh`, `ldtrsb` and `ldtrsh`, in every
addressing form) sign-extend the loaded value to 32 bits and zero bits 63:32
of the `X` register, as every write of a `W` register does. Upstream's
constructors in
`specs/Ghidra/Processors/AARCH64/data/languages/AARCH64base.sinc` sign-extend
`ldrsb`, `ldrsh`, `ldursh` and `ldtrsh` into all 64 bits, so `ldrsh w0,[x0]`
of `0xd564` left `x0 = 0xffffffffffffd564` where the processor leaves
`0x00000000ffffd564`, and a `W` result later read as 64 bits (an index, an
address, a returned `unsigned long`) was negative; they zero-extend `ldursb`
and `ldtrsb` with a `W` destination, losing the sign. Each now lifts as
`local tmp:4 = sext(*:N addr); Rt_GPR64 = zext(tmp);`. The `X`-destination
forms, `ldrsw` and the `ldapursb`/`ldapursh` constructors were already right
and are unchanged. Found by comparing one-instruction lifts against Unicorn
on AArch64 builds of `ninja`, `libsnappy` and `libdouble-conversion`. This is
a SLEIGH correctness repair, without an inference option.

The AArch64 pointer-authentication instructions keep their register defined
while hidden. `AARCH64.pspec` leaves the `ShowPAC` context at 0 for every
AArch64 language, so `pac*`, `aut*` and `xpac*` lift under the `"hide"`
constructors of
`specs/Ghidra/Processors/AARCH64/data/languages/AARCH64_base_PACoptions.sinc`
and the decompiler models every signed pointer as already authenticated (the
`ptrauthtrap` section below describes that model). Upstream's `"hide"` bodies
are empty, so `pacda x0,x16` wrote nothing: a function whose only write to
`x0` is the signing had no definition of `x0` at its `ret`, return recovery
found no result, and `return ptrauth_sign_unauthenticated(p, ..)` decompiled
as `void f(void)` (Kuna #1621). A hidden form that writes a general register
(`pac{i,d}{a,b}`, `pac{i,d}z{a,b}`, `aut{i,d}{a,b}`, `aut{i,d}z{a,b}`,
`pac{i}{a,b}1716`, `aut{i}{a,b}1716`, `xpaci`, `xpacd`) now lifts to a copy of
that register onto itself, `Rd = Rd`, the transparent model's own semantics:
the value flows to the return or store, and the function returns its pointer.
When the compiler builds a blended modifier in place in `x1`
(`movk x1, #d, lsl #48` then `pacda x0, x1; ret`), return recovery also takes
that scratch `x1`, and the function returns the `x1:x0` pair, as it does for
any other write to `x1` before `ret`. The forms that act on `x30` or `sp`
(`pac{i}{a,b}sp`, `pac{i}{a,b}z`,
`aut{i}{a,b}sp`, `aut{i}{a,b}z`, `retaa`, `retab`, `xpaclri`) and the
authenticating branches and loads (`braa`, `blraa`, `eretaa`, `ldraa` and
their `b`-key forms) stay empty: the return address carries no value the
output needs, and `ptrauthtrap` keys on `x30` being unwritten. The FPAC-less
failure check after a data `aut*` still folds, since the stripped copy still
equals the original. On an iOS system daemon and three jailbreak dylibs
(6,517 functions, 491 pointer-auth instructions in one of them) the output is
byte-identical. This is a SLEIGH correctness repair, without an inference
option.

The AArch64 memory-tagging (MTE) instructions lift with their tag effect
(`option acleintrinsics on|off`, default on, AArch64 only; Kuna #1626).
`AARCH64.pspec` leaves the `ShowMemTag` context at 0, and under it
`specs/Ghidra/Processors/AARCH64/data/languages/AARCH64base.sinc` lifts
`irg` as a copy, `addg` and `subg` as a plain add, `gmi` as a copy of its
mask, `ldg` and `stg`/`st2g` as nothing, and `stzg`/`stz2g`/`stgp` as their
data store alone. The lift is then false about the program:
`return __arm_mte_create_random_tag(p, 0);` is `irg x0, x0; ret` and
decompiled to `return a0;`, and a function that only tags memory decompiled
to an empty `void f(void)`.
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_memtag.rs (paint)` runs
before each function's flow and makes the context agree with the option: it
reads `ShowMemTag` at the function entry and, when that differs, sets the
default and paints the whole code space. Only the memory-tagging
constructors read that context, so every other instruction decodes and lifts
exactly as before, and a language without the variable (every non-AArch64
one) is left alone. `off` paints it back to 0, so one session can lift the
same function both ways.

The `ShowMemTag=1` constructors are kuna's, not upstream's. Upstream kept
the destination register an untouched copy and put the tag operation in a
user op with no output, to keep the pointer's data flow; the output then
still read `return a0;` after a detached `RandomizePtrTag_Exclude(a0, ..)`
statement. Here the tagged pointer is the user op's result:
`Rd = RandomizePtrTag_Exclude(Rn, Xm)` for `irg` (zero when `Xm` is absent),
`Rd = AddPtrTag(Rn +/- imm, tag_offset)` for `addg` and `subg`, both of which
advance the tag, `Rd = ExcludePtrTag(Rn, Rm)` for `gmi`,
`Rt = LoadPtrTag(Rt, address)` for `ldg`, and `StorePtrTag(address, Rt)` for
each granule `stg`, `st2g`, `stzg`, `stz2g` and `stgp` tag (`stgp` takes the
tag from the address itself). `GCR_EL1.Exclude`, which `irg`, `addg` and
`subg` also honour, is part of those ops' meaning and is not an operand. The
`stg` family raises an alignment fault on an address that is not
granule-aligned; upstream modelled it as a branch to `AlignmentFault()`
before each store, a block and two edges that are in no source and that
cost the function its return value, so the fault is not modelled. The
EL1-only bulk forms `ldgm`, `stgm` and `stzgm` keep upstream's
`ShowMemTag=1` bodies, so with the option on they lift as loops of
`LoadMemTag` / `StoreMemTag` over a block whose size is read from `GMID_EL1`
(`DCZID_EL0` for `stzgm`); under `ShowMemTag=0` `ldgm` reads as zero and
`stgm`/`stzgm` store no tag. Chapter 09 prints the tag ops of the single-granule forms as ACLE
intrinsics.

SPARC integer branch conditions snapshot the ICC/XCC carry, negative, and
overflow flags before expanding the delay slot. A flag-writing slot still
publishes its new flags to subsequent instructions, but cannot change the
current branch's decision. Ordinary and predicted branches share these
condition operands; annulled branches retain their conditional slot execution.
The non-annulled register branches (`brz`, `brlez`, `brlz`, `brnz`, `brgz`,
`brgez`) likewise test `rs1` before the delay slot, so a slot that rewrites
that register keeps its new value without changing the branch. Annulled forms
already tested the register first. This is a SLEIGH correctness repair,
without an inference option.

A SPARC direct `call` whose executed delay slot restores the caller's window
or overwrites `%o7` can return through that link instead of continuing at the
instruction after the slot. When the slot proves this case, the lift keeps
the slot effects, the call and the return, but supplies no local continuation
to listing or decompilation. This does not mark the callee as non-returning.

PowerPC `lwarx` sets the reservation (`RESERVE`, its length and its address)
before loading the word, as the ISA constructor does. `stwcx.` and `stdcx.`
store only while `RESERVE` is set, so a load-reserve/store-conditional retry
loop decompiles to its single conditional store instead of a loop that tests
an uninitialized reservation flag. The generic constructor takes precedence
for ordinary encodings in every PowerPC language, the ISA languages included.
This is a SLEIGH correctness repair, without an inference option.

The generic 64-bit PowerPC constructors (the languages without the `IS_ISA`
instruction set, including e500) decode extended opcode 21 of primary opcode
31 as `ldx` and opcode 84 as `ldarx`, matching the ISA languages. Both lift to
an indexed doubleword load. `ldarx` also sets the reservation, as in the ISA
languages, so a following `stdcx.` stores unconditionally rather than testing
an uninitialized reservation flag. Encodings with the exclusive-access hint bit set remain
undecoded there. This is a SLEIGH correctness repair, without an inference option.

Generic ARM `MCR`/`MRC` and `MCR2`/`MRC2` transfers pass the encoded
`CRn` and `CRm` numbers to their opaque coprocessor intrinsics as four-byte
constants. A32 and Thumb constructors use unattached numeric aliases of the token
fields, retaining the `cr0`–`cr15` attachments for assembly spelling. The CPU
source of `MCR` remains live register data; `MRC` still writes its CPU
destination, including the Thumb APSR flag destination. Coprocessor number,
opcode fields, condition handling, and instruction spelling are preserved.
This repairs selector identity without an option and does not emulate CP15,
interpret processor-specific registers, or change named CP15 intrinsics,
coprocessor data processing, or double-register transfers.

An x86 near branch with a 16-bit displacement (`CALL`/`JMP`/`Jcc rel16`) in
32-bit code takes a 0x66 prefix, and its target is masked to the low 16 bits,
since the CPU zeroes the high half of EIP (GH-7418). Code whose default operand
size is 16 bits (`x86:LE:16:Real Mode`, `x86:LE:16:Protected Mode` and
`x86:LE:32:System Management Mode`) decodes with its own spec,
`specs/Ghidra/Processors/x86/data/languages/x86-16.slaspec`, which is
`x86.slaspec` plus the real-mode code segment in the decode context; `x86.sla`
and `x86-64.sla` are unchanged. A real-mode address is the linear CS*16 + IP,
and a code segment need not start on a 64 KiB boundary. The context variable
`realCS` (default 0) holds CS. A near branch (`rel8` and `rel16`: `CALL`,
`JMP`, `Jcc`, `LOOP`, `JCXZ`) wraps IP inside the segment, so its target is
`realCS*16 + ((IP + displacement) & 0xFFFF)`, and it commits `realCS` to that
target (a SLEIGH `globalset`), so a callee decodes in its caller's segment. A
far `CALL`/`JMP ptr16:16` commits the segment it names to its target. Every
16-bit `CALL` pushes IP, not the low half of the linear address; a far `CALL
ptr16:16` keeps its own segment in the scratch context field `callerCS` while
`ptr1616` states its target's, so it pushes IP in its own segment. The CS a `CS:`
override or a near indirect `CALL`/`JMP` reads is `realCS`, so a `jmp
[cs:bx+table]` reads its table from its own segment (upstream assumed the
instruction's 64 KiB block). An instruction that starts outside the 64 KiB
above `realCS*16` cannot be in that segment (one that ends on the segment's last
byte is inside it, and its IP wraps to 0): there a near branch is the linear sum of
the next address and the displacement, which is exact unless the branch was
encoded through the wrap, `CALL` pushes the low 16 bits of its next address,
and CS is upstream's 64 KiB block. A committed segment holds from its target up to
the next address the segment was set at, so this bound is what keeps a far
target's segment from reaching unrelated code above it. With the default CS 0
the first 64 KiB wrap as the GH-7418 mask did (a `.COM` program's
`call 0x9103` from 0x100 encoded as -0x7000), and code above it takes the
linear sum, which the mask had sent into the first 64 KiB (issue #1288: a DOS
program loaded at segment 0x1000 lost all but 12 of its 330 functions). A
loader states the segments it knows through
`decompiler/crates/kuna-analysis/src/loader/kuna_realmodecs.rs (paint)`. A
raw image (`--raw-image`) that ends inside the first 64 KiB keeps CS 0, another
raw image of at most 64 KiB is one segment that starts at its base paragraph,
and a larger one states none (`raw_image_cs`). The raw image's linear call
sweep decodes data as code, so it runs with `realCS` commits masked
(`without_commits`). With the main segment of that DOS program stated (CS
0x2b58), all 697 of its `rel16` branches decode to their targets, against 651
with the linear sum and none with the mask. In 16-bit protected mode an address
is selector*0x10000 + offset, so a near branch keeps the selector and wraps the
offset, as upstream computes it. This is a SLEIGH correctness repair, without
an inference option.

An x86-64 REX prefix applies only as the last prefix before the opcode. The CPU
ignores one that a legacy prefix follows (`0x66`, `0x67`, `F2`, `F3`, `F0`, or a
segment override): `f3 48 67 ab` is `rep stos` of dwords with a 32-bit address,
and the REX.W does not apply. Upstream's REX constructors move the decode into its
primary phase, so the legacy prefix after the REX byte was read as the opcode, and
the function stopped at a bad-instruction halt. A constructor in `ia.sinc`, under
`@ifdef IA64`, now matches a legacy prefix in the primary phase right after a REX.
It undoes the REX (the prefix bits, and the operand size, which a REX.W had set
to 64 bits and which goes back to 16 bits after a `0x66`, else 32), returns to
the prefix phase, and decodes on from the legacy prefix. The constructor replaces
two blank lines, so `x86.sla` and `x86-16.sla` are byte-identical. This is a SLEIGH
correctness repair, without an option.

A DOS program built by Microsoft's or Borland's compilers for the 8087
emulator carries no x87 opcodes: the linker's emulator fixups turn each `WAIT`
and ESC opcode pair into a software interrupt that the emulator services or,
once it finds a coprocessor, patches back. `INT 34h+n` stands for ESC `D8h+n`
and is followed by the instruction's ModR/M and displacement. `INT 3Ch` is
followed by a byte holding the segment override in bits 6-7 (DS, SS, CS, ES)
and the ESC opcode in bits 0-2, then the ModR/M. `INT 3Dh` is `FWAIT`. Read as
interrupts, the operand bytes decode as garbage instructions: `FLD1` (`CD 35
E8`) becomes `INT 35h` and a near `CALL` to a phantom function. In
`x86-16.slaspec` the ESC constructors are a table `x87` that reads its opcode
byte through the `X87_Dn` patterns. The byte is the opcode itself, the `34h+n`
of an `INT 34h-3Bh` form (context `fpuEsc` 1), or the segment byte of an `INT
3Ch` form (`fpuEsc` 2, which also sets the segment override). Root
constructors dispatch the native opcode and, where the context bit `fpuEmu`
is 1 (default 0), the emulator forms; `INT 3Dh` there is `WAIT`. Each form
emits the p-code of the real instruction. `ia.sinc` keeps the constructors in
place: outside 16-bit x86 each `X87_Dn` expands to the old `byte=0xDn`, the
quoted mnemonics print as before and the `with x87` block is under `@ifdef
IA16`, so `x86.sla` and `x86-64.sla` are byte-identical, and so is the
16-bit decode of every native ESC instruction.
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_fpuemu.rs (apply)` paints
`fpuEmu` over the default code space from `option fpuemu` (`off|auto|on`,
default `auto`). `on` sets it, `off` clears it, and `auto` sets it when the
MS-DOS loader found emulator code in the load module (`emulator_evidence`): at
least two emulated instructions that run straight into an emulated `FWAIT` or
follow one. A compiler ends a float sequence with that `FWAIT`, and data
almost never holds the pair. A table of `INT n; RET` thunks holds every `INT
34h-3Dh` back to back but no pair, because each `RET` byte reads as a register
ModR/M. A language without `fpuEmu` ignores the option, and so does a
bytechunk or raw image under `auto`. On the deark-unpacked `DAZZLE.EXE`
(Turbo C, issue #1288) the evidence holds, and `decompile-all` changes 18
functions. All 75 calls through `swi(0x34)`..`swi(0x3d)` become float
arithmetic. The last three bad-instruction warnings go away and
`funcboundflow` truncations go from 10 to 7. Two phantom functions that IDA
does not list (one the `FLD1` call target) are gone, 297 to 295. Borland's
`INT 3Eh` shortcut calls into the emulator library are left as interrupts.
On 42 FreeDOS executables the evidence never holds, so their output is
byte-identical.

MIPS reads and writes a word at an address that may not be aligned with a
pair of instructions: `lwl $3,0($2); lwr $3,3($2)` on a big-endian target,
`lwl $3,3($2); lwr $3,0($2)` on a little-endian one, and `swl`/`swr`,
`ldl`/`ldr` and `sdl`/`sdr` likewise. The processor spec lifts each half
alone as a merge of memory into the register by a shift its address's low
bits pick, so the pair reads the register it overwrites and prints as shifts
and masks around that value: after a call, the call's dead second return word,
which made SQLite's callers read `sqlite3PagerWrite`'s result as a 64-bit
pair, so `kuna_voidret` saw them disagree and printed it `void`. The spec also
has whole-access forms for both halves, selected by the context bit
`PAIR_INSTRUCTION_FLAG`: the half at the lower address on a big-endian target
(the higher on a little-endian one) loads or stores the whole word, and the
other does nothing. Ghidra's `MipsPreAnalyzer` sets the bit;
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_mipsunaligned.rs (paint)`
does the same once per image, at the first flow (and before `callwide`'s
whole-image proof); the painting is always on.
It reads the image's executable ranges, collects the target of every direct
branch and jump, and pairs a half with the other half of the same width, base
and data register three (seven) bytes away on the side the byte order puts
it, when that follows within five instructions, nothing on the way writes the
base, reads or writes a load's data register or writes a store's, and no
control transfer comes first except one whose delay slot holds the partner
(not a branch-likely, whose slot runs only when taken). The first half may
not sit in a delay slot, a load may not use its data register as its base,
and no branch (an Octeon `bbit` too, when the language is Octeon) and no
sized function symbol may land after the first half and at or before the
second, since a path entering there would run one half alone. Code decoding
as MIPS16, microMIPS or release 6 is left alone. The whole-access form of a
left half sets the bit at the next instruction too, so a pair whose left
half is followed by a half that pairs with nothing is dropped. Turned off
again, the bit is cleared on the same halves. `kuna raw-pcode` paints the
same pairs before it lifts, so it shows the p-code the decompiler reads.
The scan looks at registers only: a store between the halves of a load (or
any access between the halves of a store) that overlaps the word is assumed
not to change what the pair moves, as it never does in compiled code, where
the only overlaps are struct copies writing the same bytes twice. XML images
and headerless `--raw-image` inputs (no executable ranges) and every other
language are unchanged, so the datatests are byte-identical.
Over 355 gcc and clang MIPS images (zlib, Lua and authored shapes, -O0 to -O3
and -Os, big- and little-endian PIC shared objects and big-endian non-PIC
objects) and four SQLite builds, with their DWARF stripped, 3,481 functions
change: 790 lose all or some of their shift-and-mask merges (clang's struct
copies, whose halves can sit more than five instructions apart, keep some),
2,539 only renumber auto-named struct types after an earlier function's types
changed, and the rest follow from callees whose arguments or results no
longer read a stale register. Fifteen returns change, each to its DWARF type:
`sqlite3PagerWrite` returns its `int` in the three gcc builds, and 12
functions that printed an `int` for a `void` (`walChecksumBytes`,
`checkPtrmap`, a `void fv(int *)` whose caller's `lwl` read `$2`) return
nothing. Of 68 parameter counts that change, 65 move to the DWARF count; the
other three lose an argument only the merge read. PowerPC, ARM, SPARC and x86
images print byte-identically.

Ordinary ARM flow establishes a `TMode` write boundary at the function entry.
A backward interworking call may publish the callee's mode up to that boundary,
but cannot repaint the caller. After a successful instruction, a mode commit
that reached the instruction's own address is bounded by restoring its original
mode there, preserving the call's fall-through. Other context fields, including
Thumb IT state, retain their normal effects. Direct and indirect branches retain
their existing target-mode selection. This strict correctness repair applies
without Listing or frame discovery and adds no option.

Return-dispatch recognizers own their decode context scopes. Segment and mode
commits remain visible within each probe, including ARM `TMode` and local IT
state, but cannot repaint the real walk's entry mode when the probe ends.
The scope journals only touched context partitions, restoring their values and
explicit-set masks and removing new split points on exit. Opening a scope does
not copy the image's context database.

Option defaults and flip guidance for every option named below live in the
generated catalog ([docs/options.md](../options.md)); the rows are defined in
`decompiler/crates/kuna-decomp/phases.toml` and the intentional
default-divergences are DIV-3/4/13/14 in `docs/history.md`.

> Scope note: `decompiler/crates/kuna-decomp/src/p2_lift/funcdata_resolveflow.rs
> (Funcdata::resolve_in_flow)` is, despite its name, the union-field
> `resolveInFlow`/`resolveTruncation` dispatch — type-recovery machinery
> described in chapter [05 — Types](05-types.md). It lives in this folder only
> for file-lineage reasons and plays no part in flow recovery.

## 2.1 Instruction following

**Two-phase model.** `flow.rs (FlowInfo::generate_ops)` produces every raw
p-code op into the op bank's *dead list*, instruction by instruction;
`flow.rs (FlowInfo::generate_blocks)` later organizes them into basic blocks
(§2.2). The simple case is a worklist: pop an address off the fall-through
stack, decode one instruction through the SLEIGH translator
(`flow.rs (FlowInfo::process_instruction)`), record it in the `visited` map
(address → first-op sequence number + byte length), classify the emitted ops'
control flow (`flow.rs (FlowInfo::xref_control_flow)`), and push the
fall-through successor plus any branch targets (`flow.rs
(FlowInfo::new_address)`). RETURN and BRANCH end fall-through; CALL and CALLIND
are treated as fall-through ops; a BRANCHIND is parked on `tablelist` for
jump-table recovery (§2.3). A branch whose target is a *constant* is a branch
internal to the instruction's own p-code (`flow.rs (FlowInfo::find_rel_target)`);
ops beyond the deepest internal branch time are dead and deleted
(`delete_remaining_ops`). The op-creation and classification order here is
observable — it fixes the SeqNum allocation every later phase keys on.

(kuna `coverage`) When the main flow is done, the decompile drive keeps the
`visited` map's byte extents on the function as its decoded ranges
(`flow.rs (decoded_ranges)`, `Funcdata::flow_ranges`): every instruction the flow
decoded in the entry's space, joined where they touch. Each entry's length is the
step the flow took, so a branch's delay slot is inside it. An entry whose first op
is an artificial halt (a decode failure, a cut flow, a filled-in stub) was never
decoded and is left out. A callee inlined whole (`inline_clone`) merges its flow's
map into the function's, so its instructions count as the function's own; a
callee with no branch or call, folded onto the call address (`inline_ez_clone`),
leaves the map alone and adds none. The ranges outlive the simplifications that
later drop a dead block, and are what a decompile reports as its function's body
(§1, *coverage*).

**The dead list is a list, and the walk must treat it as one.** The C++ holds
`std::list<PcodeOp *>::iterator`s directly (`insertiter` on each op), so
"the op after this one", "the op before this one" and "the last op" are all
constant-time. kuna's dead list is the same doubly-linked list, realized as
prev/next `OpId` links on each op (`op.rs (IntrusiveList)`), and
`op.rs (PcodeOpBank::dead_next / dead_prev / dead_front / dead_back)` read those
links. Position must never be re-derived by scanning `iter_dead()`: the marker
idiom in `process_instruction` (remember the tail, decode, then take the first
op after the marker) and the per-op walk in `xref_control_flow` run once per
instruction over a list that grows to the whole function, so a scan there is
quadratic in the function's op count. Membership is the `dead` flag *plus* a live
link — `destroy` retires an op to `deadandgone` with the flag still set, and the
alive list shares the same link pair — so the cursor reports a non-member as
`None`, which is what a scan for an absent op returned.

**Declared flow bounds.** A function normally follows flow wherever the code
goes: `FlowInfo`'s allowed range is initialized to the whole entry-point space, so
the extent is discovered, not asserted. A `Funcdata` that carries a non-zero byte
size instead restricts flow to `[entry, entry + size - 1]`
(`decompile_drive.rs (follow_flow_on_fd)` calls `flow.rs (FlowInfo::set_range)`
before op generation, the C++ `Funcdata::followFlow(baddr, eaddr)` shape). `eaddr`
is inclusive, so the last in-body byte is `entry + size - 1`. A branch target
outside the range is not followed (`flow.rs (FlowInfo::new_address)`), and
fall-through stops when it would leave it (`flow.rs (FlowInfo::fallthru)`); both
route through `flow.rs (FlowInfo::handle_out_of_bounds)`, which under the default
flow options continues rather than failing the decompile — `errorreinterpreted`-style
hard failure needs `error_outofbounds`.

When fall-through reaches an instruction already recorded in `visited`, it joins
that instruction's existing block, including when the instruction starts exactly
at the inclusive `eaddr`. Only an unseen instruction at `eaddr` is decoded as the
last in-range instruction. Decoding a previously visited final `RET` again would
replace its address-to-op record and make earlier return edges target the later
predecessor's body. In a switch with a return-only entry and a last case sharing
that `RET`, this incorrectly moves the last case's write after the switch and
executes it for the return-only entry and out-of-range selectors as well.
`tests/stages/kuna-switch-return-paths.xml` and the CLI native round trip pin
this join across both structurers and the return-duplication settings.

Continuing quietly would be the wrong contract for a *declared* bound, because the
caller cannot otherwise tell a correct boundary from one that truncated the body:
both just produce a shorter function. So the out-of-bounds handler emits the C++
diagnostics — a `Funcdata::warning` at each cut edge and, once per function, the
`Function flows out of bounds` `Funcdata::warning_header` — which the emitter
renders as comments on the prototype and the offending statement. A correctly
declared function ends in a return or a recognized tail transfer. A known callee
outside the extent can be recovered under `tailcalljump` without following its
body; an unrecognized edge still clips and warns, so its declared end needs review.

Warning is only half of continuing, though, because the cut edge still needs a
head: the target was never decoded, so it has no op, and until DIV-121 the block
build asked for one anyway and the whole function died with `Could not find op
at target address` — in every mode, so a declared end that cut any real edge
produced no C at all rather than a clipped body. §2.2 closes that: the halt
`fillin_branch_stubs` already planted at each out-of-extent address is now
registered as the instruction there, so the branch lands on it and the body ends
at the boundary carrying the warnings above. The registration is restricted to
the addresses `handle_out_of_bounds` recorded, so the diagnostic still means
what it says everywhere else. Size 0 is the unbounded default every caller took
until the boundary-declaration surface existed (chapter
[00 §0.4](00-overview.md)) and leaves the range at the whole entry-point space, so
both the bound and its diagnostics are inert for a run that declares nothing.

**Branch targets the image cannot supply.** A declared bound is not the only way
flow leaves the code: a `jmp` or `jcc` displacement can resolve to an address no
segment of the image maps at all, which is ordinary in obfuscated, packed and
statically linked binaries. Such a target is a dead end — there is nothing there
to decode under any option — but queueing it anyway made the walk pop it and ask
the loader for its bytes, and `LoadImage::load_fill`'s `Unable to load N bytes`
raise unwound the entire flow follow. The function was then lost whole: a body
whose own bytes are mapped and disassemble cleanly produced no C, and the CLI,
reading that failure out of the console transcript, reported the *selected entry*
as an external symbol defined in another module.

So `flow.rs (FlowInfo::new_address)` probes the load image for one byte at the
target (`flow.rs (FlowEnvironment::code_bytes_mapped)`, the same question
`ConsoleProgram::entry_bytes_mapped` asks) before queueing it, and an unmapped
target ends that path exactly as an out-of-extent one does: recorded on
`unprocessed`, registered in the out-of-extent set so §2.2 gives its edge a halt
to land on, and reported by `flow.rs (FlowInfo::handle_unmapped_target)` as a
`Funcdata::warning` at the branch site plus a once-per-function
`Function flows into unmapped memory` header. Unlike the declared bound this has
no ignore/error mode, because it is a fact about the image rather than a policy
about a range. The probe is only reached for a target that is already inside the
allowed range, and only an address with no bytes behind it can fail it, so no
flow that previously decoded is cut: the change turns functions that produced
nothing into functions that produce a body carrying the warnings above.

**Mapped ELF x86 fall-through.** Mapped-flow boundary recovery (always on)
retains decoded paths when another path falls through an image edge. The
load-time predicate in
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_mappedflowboundary.rs (eligible_elf)`
requires a linked little-endian ELF (ET_EXEC or ET_DYN), class/machine
ELF32/i386 or ELF64/x86-64, and matching resolved SLEIGH processor, endian,
and width. Other images and mismatched targets retain legacy flow. Each
flow follow takes a fresh loader `ImageBytes` snapshot and releases it on
completion, so byte overlays remain exclusive and later flows see current
bytes.
Mapping warnings from an earlier eligible flow are refreshed when it is
rebuilt, so an intervening return override
or byte overlay cannot leave a stale unmapped-flow warning on the new body.
Other warnings are retained.
Cleanup and publication of buffered flow comments occur only after all
replacement flow steps succeed. A failed reload retains the previous selected
body and its mapping diagnostics.

On eligible flows, `Translate::one_instruction_checked` validates the
actual decoded instruction span with `ImageBytes::mapped_covers` before
context commits or p-code emission. A full prefetch need not be mapped: a
one-byte RET at the final mapped byte is valid. Touching and overlapping
mappings may supply one instruction, and mapped zero-filled data tails (the
`p_memsz` excess the loader maps for non-executable segments only) are valid,
so flow that branches into one lifts its zeros up to the mapped end; an
instruction spanning a gap is not. SLEIGH's checked entry point
declines delay-slot instructions, which this x86 scope does not produce.
No loader error is converted wholesale into a successful halt: a read failure
on a mapped byte and a genuine decode error keep their existing policies.

An instruction that flow reaches from decoded code, whose first byte is mapped
but whose encoding runs past the contiguous mapped run, is the same fact as a
fall-through into unmapped memory: the path cannot continue on image bytes.
The check in
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_mappedflowboundary.rs (truncated_instruction)`
re-derives it from the image with a length-only decode, so a failed read cannot
qualify. That path then ends in a one-byte missing halt at the instruction's own
address with the warning `the instruction at <addr> runs past the mapped bytes`
and the unmapped-memory header; nothing from the truncated encoding is lifted,
and the mapped bytes before it (a zero padding `add [eax],al`, say) are decoded
as usual. The flow's own entry instruction keeps the error, because there is
no decoded path to retain.

In-lined callee flows (`option inline`) take neither this cut nor the
fall-through cut below. The in-line clone turns a callee's RETURN into a branch
to the call's return address and the easy model stops at the first RETURN, so a
missing halt inside the callee would read as a normal return in the caller. Such
a callee keeps the mapping error instead.

An unmapped instruction span may still be the losing stream of an existing
`option overlapbranch on` overlap. A length-only decode must establish that
the queued branch target lies strictly inside that span, its own complete
instruction is mapped, and the two instruction ends differ. Flow then applies
the existing overlap halt and warning without lifting the unmapped stream.
These probes emit no p-code or context commits. With an incomplete target or
`option overlapbranch off`, the losing stream is a truncated instruction as
above; reconvergent prefix streams retain the existing overlap policy.

After effective flow classification, including flow overrides and no-return
facts, an unmapped fall-through inside the declared flow range receives an
immediately registered missing halt and the existing unmapped-flow warnings.
Queued branches can resolve through already decoded p-code-free instructions
to that halt, and later stub filling reuses it. Stub filling shares an op
already registered at a cut address only when it is a missing halt; any other
op there, such as a `funcboundflow` no-return halt reached by fall-through, is
left to its own edge and the branch gets a fresh stub. Other queued mapped paths
still run. Known-function bounds take precedence, and flow outside a declared
range retains the caller's fatal, warning or ignore policy before mapping
recovery. Explicit branches can cross gaps into mapped destinations. Branch
probes also use this authoritative map, so a warmed zero-filled loader window cannot
invent a mapped target. This recovers incomplete flow without inferring a
different ISA or claiming that an unavailable path returns.

**Nested operand expressions.** An operand's defining expression may name
another operand of the same constructor: the PowerPC64 `rldic`, `rldimi` and
`rldcr` masks and every PA-RISC immediate branch target and 11-bit immediate
do. An operand named in an expression is evaluated at the out-of-band state its
constructor sets up
(`decompiler/crates/kuna-sleigh/src/sleigh.rs (OobWalker)`, the C++
`setOutOfBandState`), and an operand named inside that operand's own
expression is evaluated from the same state. A constructor-relative operand is
offset from the state's simulated offset, as upstream does; an operand whose
offset depends on an earlier variable-length operand reads its resolved child
of the real constructor node, where upstream would index the temporary state,
which has no children. A reference to another constructor, an operand not yet
resolved, or a chain deeper than the parse-depth limit fails that instruction's
decode instead of reading outside the tree.

**Decode scratch storage.** Every SLEIGH translation checks out a parser
context from the engine-local pool
(`decompiler/crates/kuna-sleigh/src/sleigh.rs (Sleigh::checkout_context)`).
Checkout resets the parse state, addresses, context words, commit records, and
root node; each child node is reset before it is allocated. The state arena and
its allocation capacities are retained across instructions. Reset empties each
node's child list without clearing its reserved slots; resolution appends children
in operand order as plain arena indices. The list length marks the resolved prefix,
so links need no separate null tag. An operand not yet linked remains unresolved, including during
instruction-local context evaluation. Simultaneously
live main-instruction, `inst_next2`, and delay-slot resolutions hold distinct
contexts, and a guard returns each context after successful translation or an
error. The pool keeps each context in a box, transferring ownership through
pointer moves while retaining its address and scratch allocations. The engine
stores no instruction-result cache; ordinary translations
resolve the bytes and painted context on every call.

Assembly-only rendering borrows the engine's reusable mnemonic and operand
buffers without keeping their `RefCell` borrow across translation or the emitter
callback (`decompiler/crates/kuna-sleigh/src/sleigh.rs (Sleigh::print_assembly)`).
Each render clears its logical text while retaining allocation capacity, and
returns the buffers after either success or a decode error. Failed decodes emit
no assembly; later successful renders cannot observe text from an earlier call.

Read-only constructor and p-code-template queries borrow the parser or builder
cursor (`decompiler/crates/kuna-sleigh/src/sleigh.rs (ParserWalker)`). Navigation
through such a view first copies the cursor, preserving its parent's position,
depth, and breadcrumb path. Ordinary disassembly traversal owns its cursor. A
cross-build view reads the constructor tree, instruction bytes, and context words
from the target context, and instruction/next/reference addresses from the caller
context.

Speculative consumers can open a `Translate::context_scope` to decode against a
private context database and cache. Dropping the scope restores both; committing
it retains the changes. Copies preserve explicit write boundaries and tracked
registers, so later context writes behave as they would in the original database.
Nested scopes restore their parent, and `probe_original` temporarily restores
the context saved before the outer walk. A scope can protect one variable while
allowing other instruction-local state changes
(`decompiler/crates/kuna-sleigh/src/kuna_contextscope.rs`). Stateless translators
return no scope.

The optional `Translate::one_instruction_reusable` contract also returns a context
key when the result can be retained by an analysis consumer. SLEIGH certifies only
lifts without context commits or delay slots and with exactly one parser-context
query across lifting and assembly rendering. Nested reads, including
`inst_next2`, decline reuse. The consumer must retain the same image, translator
and instruction address and compare every effective context word, including
read overrides, before replaying p-code; other translators decline by default.
Changing an override invalidates a key when it changes the decoded context;
equivalent database and override values still match. This certificate does not suppress any
translation or context effects inside SLEIGH itself.

Constructor matching and operand-expression evaluation retain the concrete
walker type when available, allowing direct instruction and context reads.
Symbol validation, context operations, assembly rendering and handle templates
retain that type through their calls as well. Runtime walkers lend resolved
handles to scalar template reads instead of cloning the handle and all its
address-space references. Exports and emitted varnodes still own the spaces
they retain. Other walker implementations can supply owned handles through the
same interface (`decompiler/crates/kuna-sleigh/src/kuna_handleview.rs`).
Erased walkers still use the same interfaces. Decision branches and terminal
patterns retain their original order, and matching captures the same pattern
leaf before any later context changes. Expression leaves evaluate directly;
compound expressions retain left-to-right evaluation and wrapping arithmetic.

Decoded compound expressions prepare an evaluation plan on their first runtime use
(`decompiler/crates/kuna-sleigh/src/kuna_expressionplan.rs`). It folds only
literal constant subtrees and combines operations with leaf or constant operands,
preserving the order of all instruction, context, address and
operand reads. Subtraction followed by an arithmetic shift and a one-bit mask
executes as one step with the same wrapping arithmetic and masked shift count.
Other right subtrees use bounded scratch storage; expressions requiring more
scratch retain tree evaluation. The original tree remains the
source for encoding, inspection and replacement-value evaluation. Mutable child
access and operand remapping invalidate the plan. Preparation does not evaluate
a division by zero; its failure remains conditional on runtime evaluation.

Constructor-relative primitive operands also bind their token-field or literal
definitions on first use (`decompiler/crates/kuna-sleigh/src/kuna_operandplan.rs`).
Each read computes the original out-of-band offset and evaluates against the
current instruction bytes. Variable offsets, missing definitions and other
expressions retain ordinary symbol resolution and its failure order. Mutable
specification access invalidates these engine-local bindings; independent
symbol-table walkers use ordinary resolution. Subsequent reads access the bound
definitions directly, entering initialization helpers only for a missing plan.

**Instruction-byte window.** A parser context buffers a fixed 16 bytes of the
instruction stream, the longest encoding any supported processor admits. Reads
out of that window are bounded by their *starting* byte: a read that begins at or
past the window is the architecture's instruction-length limit and raises bad
data, which the decode-error policy below turns into a truncating halt. A read
that begins inside the window but runs off its end is not an error, because
pattern matching walks a candidate pattern in fixed-width words however narrow
the pattern really is: matching an instruction at the length limit issues a
word-sized read straddling the end of the window. Those tail bytes are outside
the matcher's mask and cannot affect the verdict, so kuna reads them as zero
rather than rejecting the instruction (the C++ reads whatever memory follows the
buffer). Without this an x86-64 15-byte alignment NOP — clang's `-O2` loop
padding — failed to decode, truncating flow at the padding and dropping the loop
it preceded from the emitted function.

Where a four-byte word fits in the buffer, common one-to-four-byte reads use a
packed big-endian word
(`decompiler/crates/kuna-sleigh/src/kuna_instructionbytes.rs`). Bit fields wholly
inside that word use shifts of the packed value. Tail reads and wider or unusual
fields retain zero padding and masked shifts. Little-endian fields up to eight
bytes use native byte swaps; other widths retain the original bytewise behavior.

**Decode-error policy** (`flow.rs (FlowInfo::handle_decode_error)`). An
unimplemented instruction is, per the flags, treated as a NOP
(`ignore_unimplemented`), re-thrown (`error_unimplemented`), or replaced by an
*artificial halt* that truncates flow at that point. Undecodable bytes (bad
data) halt-truncate or throw; a branch outside the flow bounds is
recorded on the `unprocessed` list (`flow.rs (FlowInfo::new_address)`, via `handle_out_of_bounds` for the warn/throw policy); flow into the
middle of an already-decoded instruction is a *reinterpretation* (warn, or
throw under `error_reinterpreted`). An artificial halt
(`flow.rs (FlowInfo::artificial_halt)`) is a synthesized RETURN annotated with
its cause (`unimplemented`/`badinstruction`/`noreturn`/`missing`), so the CFG
always terminates cleanly and the printer can attribute the truncation.

**(kuna) A decode-failure halt says so (`kuna_decodehalt.rs`, always on).**
Three of the four halt causes are decode failures rather than program returns:
`badinstruction` (the bytes at the address are not an instruction),
`unimplemented` (SLEIGH decoded them but has no semantics for them) and
`missing` (the address was never decoded at all — the out-of-extent branch stub
of §2.2). `flow.rs (FlowInfo::handle_decode_error)` buffers
the truncation warning at the failing address and, once per function, the header
warning naming the cause
(`kuna_decodehalt.rs` holds the strings), and P9 renders the halt as the
pseudo-call naming it rather than as a `return;` (chapter 09). Before this, the
halt was planted and terminated the CFG but reported nothing: a function that
ran off into bytes it could not read printed a bare `return;` and `error: null`,
indistinguishable from a function that returns normally. The fourth cause,
`noreturn`, is not a decode failure and is deliberately untouched: it is already
reported on the call it follows.

When the generic `PowerPC:BE:64:default` or `PowerPC:LE:64:default` decoder
fails on an aligned `isel` encoding, the halt also names the selected target
and suggests an explicit `--target PowerPC:<endian>:64:A2ALT` for AltiVec code.
The hint reads only the four bytes at the failure; an unreadable word, another
opcode or another target adds no hint. It neither retries nor changes the ISA.
ELF machine/class, ABI version flags and GNU vector calling-convention attributes
do not identify a complete ISA: the A2 variants have conflicting vector encodings,
and a matching `isel` word can also be data. The user must choose the variant
appropriate to the input. The ordinary truncation marker remains.

**The instruction budget.** `max_instructions` (100000 by default, `option
maxinstruction N`) caps how many instructions one function's flow may decode.
Reaching it either throws — `option errortoomanyinstructions on`, upstream's
default and what the datatest harness and the interactive console take — or
truncates: a `badinstruction` artificial halt is planted at the address that
would have been decoded, registered in `visited` as the instruction there so a
branch arriving later resolves to it, marked as starting a basic block and an
instruction, and reported with no fall-through, which ends the walk down that
path. Each address still queued is halted the same way when it is popped, so
the decode stops at the budget rather than running to the end of the reachable
body; a function of 1.8 million instructions truncates in seconds instead of
exhausting memory. The truncated function carries a warning header naming the
budget and the option that raises it. The CLI's decompiling surfaces (`kuna
decompile`, `decompile-all`, `decompile-project`, `decompile-graph`) choose the
truncating policy (DIV-120) so an oversized function yields the body kuna did
decode; the engine default is still upstream's throw.

**Call sites.** Each CALL gets a `FuncCallSpecs` bound to the op
(`flow.rs (FlowInfo::setup_call_specs)`, shared body `build_call_specs`): the
callee entry is resolved through the symbol table (`FlowEnvironment::query_call`),
the call op's input 0 is replaced by an *fspec annotation* Varnode carrying the
spec's identity, per-call prototype overrides are applied before the query
(`override prototype`), and a declared callee prototype is copied onto the spec
(kuna performs the C++ `ActionDefaultParams`-time copy here, excluding inline
calls, with identical observable result — the analysis path locks callee
signatures before flow runs). A CALLIND keeps its computed target as input 0
(`setup_callind_specs`) unless a previous decompilation pass planted an
indirect override (de-indirection), which converts it to a direct CALL before
the spec is built. (kuna `msvcsig`) One more CALLIND is made direct there: a
call through an import slot whose MSVC-declared prototype the analysis commit
locked onto the import symbol (01, `msvcsig`)
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_msvcimportcall.rs
(locked_import_slot)`). The target must be the word the call's own instruction
reads from a constant address (the folded `COPY` of a memory varnode, or a
`LOAD` through a constant pointer, through temporary copies), that address must
be in the slot set the commit recorded and painted external by `peimportcall`,
and the FunctionSymbol there must carry an input-locked prototype. Left to
`ActionDeindirect`, such a call is resolved only after the default-model
prototype it was given has been merged against a locked `__thiscall` or
`__cdecl` one, which fails and restarts the function to plant exactly this
override; resolving it here removes that restart, which on a 32-bit MSVC C++
image nearly every function paid. Other import calls stay indirect here: one whose
symbol carries only parked pieces (the Win32 and libc tables) takes their
parameters from the early slot query of `ActionDefaultParams` (04), where the
caller's own writes back them, and becomes direct at `ActionDeindirect`, which
keeps that declaration. A call to any address that set names, direct or made direct
here, copies the locked prototype at flow and so never reaches the
`ActionDefaultParams` arm that gives a declared callee the stack adjustment its
parameter list implies (`kuna_calleeprotostack.rs`, 04); the copy applies that rule
itself
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(resolve_declared_extra_pop)`), so a
`__thiscall` or `__stdcall` import pops what its declaration says instead of
what the push run in front of it suggests.

(kuna `--assert callee`) The reader can plant the same indirect override. A
front-end parks `call site -> callee entry` facts on the architecture, keyed
by the entry of the function that holds the call, and
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_calleeoverride.rs (seed)`
copies a function's facts into its `Override` store when the flow build
creates the `Funcdata`. `setup_callind_specs` then makes the named CALLIND a
direct CALL, so the callee's name and its declared prototype apply. A named
BRANCHIND is a tail call: `recover_jump_tables` asks the environment
(`FlowEnvironment::stated_callee_site`) before it tries a table, and for a
stated site `flow.rs (FlowInfo::stated_tail_call)` builds the CALLIND, the
direct call and, unless the callee never returns, the return, with no warning.
After the follow, `kuna_calleeoverride.rs (audit)` looks for a direct call to
the stated callee (or, for a PLT stub, to the definition the stub binds) at
each site and records every site that has none on the
`Funcdata` (`note_rejected_callee_override`); the front-ends report those as
refused directives. A function with no parked fact pays one map lookup.

`flow.rs (FlowInfo::check_for_flow_modification)` then
applies the callee's flow effects: an *inline* callee queues the op for
injection; a *no-return* callee gets an artificial halt planted directly after
the call plus the `"Subroutine does not return"` warning, so flow never runs
off past the call (§2.4 covers who supplies the no-return facts).

**Inlining** (`flow.rs (FlowInfo::inline_sub_function)`). The callee's p-code
is generated by a nested `FlowInfo` over a fresh callee `Funcdata`
(`inline_flow`), then woven in by one of two models. The *EZ model* — the
callee is a straight-line leaf (no call or branch ops, `check_ez_model`) —
clones the body re-addressed to the call site and deletes the call: the inline
is invisible to addressing. The *hard model* clones the body at its original
addresses, replaces each callee RETURN with a BRANCH to the op after the call
site, and rewrites the CALL itself into a BRANCH to the callee entry; it is
refused (`test_hard_inline_restrictions`) when there is no op to return to or
the return address equals the call address. A recursion set
(`inline_recursion`, forwarded into nested flows) stops a function from being
inlined into itself; the failure mode of every refusal is the same — the call
stays a call — with a per-cause warning (`"Could not inline here"` for
recursion; distinct no-fallthrough / return-address messages from
`test_hard_inline_restrictions`; a missing callee body refuses silently).

**P-code injection.** Three substitution kinds run from a queue drained during op
generation (`flow.rs (FlowInfo::inject_pcode)`); the user-op and call-fixup kinds
share one weave (`flow.rs (FlowInfo::do_injection)`), while inlining uses its own
clone weave (above): emit the payload's p-code at the dead-list
tail, classify its control flow, optionally mark it *incidental copy*, splice
it after the original op, repoint the target map, and destroy the original op.

Classification queues an op the moment it is decoded, so the drain must run once
per flow-discovery round or the ops queued by a later round are dropped: the
queue is drained after the initial fall-thru phase (`generate_ops`) and again
after every jump-table round (§2.3), and a drain clears the queue. Which round
found a block therefore has no bearing on whether its injections are applied —
a spec-declared eraser such as ARM's `setISAMode` `<callotherfixup>` removes the
op uniformly, whether the block was reached by fall-thru or only through a
recovered switch table.

- **Injection library.** `decompiler/crates/kuna-decomp/src/p2_lift/pcodeinject.rs
  (PcodeInjectLibraryBase)` holds the payloads — `<callfixup>`,
  `<callotherfixup>`, and executable-p-code snippets — decoded from the
  compiler/processor specs; their SLEIGH source bodies are compiled to p-code
  templates by `decompiler/crates/kuna-decomp/src/p2_lift/inject_sleigh.rs
  (parse_inject)` and emitted at a concrete address through
  `inject_sleigh.rs (SleighInjectEngine)`. Local compilation needs a loaded
  language, so in ghidra mode — no `.sla` — the payloads are registered but
  never compiled, and each injection instead asks the host to lift the snippet
  for that one call site (chapter 00). The metadata half is unchanged either
  way; only the ops change source.
- **User ops.** `decompiler/crates/kuna-decomp/src/p2_lift/userop.rs
  (UserOpManage)` manages the CALLOTHER black-box ops (unspecialized, datatype,
  volatile, segment, jump-assist, injected). A CALLOTHER whose user op is
  *injected* is queued during classification and replaced by its
  callother-fixup body (`flow.rs (FlowInfo::inject_user_op)`) — e.g. the ARM and
  MIPS `setISAMode` no-op, which dead-code elimination then removes. A user op
  with no declared fixup is not injected and survives as a black box the printer
  renders as a call; that is the intended rendering for unimplemented semantics
  (ARM `DataMemoryBarrier`, the coprocessor family), and only a *declared* fixup
  makes disappearance the correct outcome.
- **Call fixups.** A call spec carrying an inject id has its CALL/CALLIND
  replaced by the named call-fixup payload
  (`flow.rs (FlowInfo::inject_sub_function)`); the payload's parameter shift is
  transferred to the call spec created inside the woven body, and a nested call
  to the same fixup entry is cycle-broken (it must not re-inject).
- **kuna-owned call fixups.** Payloads are not required to come from a spec
  file. `decompiler/crates/kuna-decomp/src/p2_lift/kuna_msvcftol.rs` synthesizes
  a `<callfixup>` in Rust and registers it through the same
  `PcodeInjectLibraryBase::decode_inject` path immediately after the cspec's own
  (`architecture.rs (decode_kuna_call_fixups)`), so the vendored spec tree stays
  byte-identical to upstream while `parse_inject_all` still compiles every body
  together. Its subject is the MSVC x86-32 float-to-integer CRT helper family
  (`__ftol`, `__ftol2`, `__ftol2_sse`, and the `ftol2.obj` SSE2 entries
  `__ftol2_pentium4` / `__ftol2_sse_excpt`). MSVC passes that helper's argument in the
  x87 stack top `ST0` and returns the `__int64` in `EDX:EAX`, but no vendored
  x86 prototype model has an `<input>` `<pentry>` naming an x87 register — `ST0`
  appears only as an `<output>` pentry — so `FuncProto::characterize_as_input_param`
  answers `NoContainment`, `Heritage`'s call guard never appends the argument,
  nothing reads `ST0`, and the entire feeding `FLD` chain is dead-code eliminated
  along with every register it was based on (on a `__thiscall` method, the `ECX`
  `this` pointer). Widening a shared prototype model with an `ST0` input pentry
  is *not* the alternative: it invents a phantom `float10` first argument on
  every unrelated stack-passing callee. The fixup body pops the return address
  the `CALL` pushed (mandatory — x86 `CALL rel32` lifts as
  `push44(&:4 inst_next); call rel32`, so a replaced CALL otherwise leaks the
  pushed address into the next call's arguments), truncates `ST0`, and pops the
  x87 stack. The result width follows the helper: `__ftol` and `__ftol2` return
  the full `__int64` in `EDX:EAX`, while the SSE2 entries of `ftol2.obj`
  (`__ftol2_sse`, `__ftol2_pentium4`, `__ftol2_sse_excpt`) get a second payload
  that writes `EAX` alone. Their SSE2 path is `cvttsd2si eax, …` and never
  touches `EDX`, and MSVC emits them only for 32-bit conversions; a body that
  wrote `EDX` would make a caller returning the converted `int` on one path and
  an untouched `EDX` on another look like it returns an `EDX:EAX` pair, with the
  untouched `EDX` promoted to a phantom register parameter. Registration is
  guarded to x86-32 (every register the body names must resolve, at a 4-byte
  code space) because the body would not compile elsewhere and the helper exists
  nowhere else.
  Registration is skipped outright in ghidra mode, exactly as the Cortex-M
  callother fixup below is and for the same reason: with no local `.sla` there
  is nothing to compile the body against, so the payload could never install.
  Skipping it also keeps the x86-32 language test — which asks whether this
  language has `ST0` — off the wire, since every 32-bit language reaches it (the
  test's cheap half is the code-space width, which ARM32/MIPS32/PPC32 all pass).
  The analysis-tier call-fixup installer tags the payload onto its targets at
  `read symbols`.
- **kuna-owned callother fixups.** The same freedom applies to the user-op side.
  `decompiler/crates/kuna-decomp/src/p2_lift/kuna_cortexmpriv.rs` supplies a
  `<callotherfixup>` body for the ARM user op `isCurrentModePrivileged`, which
  the vendored Cortex-M SLEIGH raises at twelve places. Every VERSION_7M MRS/MSR
  constructor in `ARMTHUMBinstructions.sinc` models its special-register move as
  a *runtime* privilege test — `b:1 = isCurrentModePrivileged(); if (!b) goto
  <notPriv>; <effect>` — so lowering the model literally gives each such
  instruction one extra basic block and two extra CFG edges that the source it
  came from does not have; a Cortex-M `irq_disable`/`irq_restore` pair drops four
  phantom branches into an otherwise straight-line function. The fixup body is
  the constant `1` (its single output operand carries no declared size, so the
  injector binds it to the real CALLOTHER output varnode), which lets the guard
  condition constant-fold and its block and edges die while the real effect
  survives untouched. `architecture.rs (register_cortexmpriv_fixup)` installs it
  between the cspec `<callotherfixup>` dispatch and `parse_inject_all`, only on a
  language whose translator presents the user op and only when no compiler spec
  has already specialized it — so a spec-declared fixup always wins, and every
  non-ARM target is unaffected by construction. That "the core is privileged" is
  an assumption rather than a proof (Cortex-M Thread mode really can run
  unprivileged, and the moves really do read as zero there) is why it is
  `option cortexmpriv`, on by default and reached only on a language that
  declares the user-op. Because
  the architecture bootstraps before any `option` line, the flag is read at the
  *consumption* seam instead — `decompile_drive.rs (is_injected_userop)`, the one
  live per-CALLOTHER predicate that sees the applied options — so with the option
  off the CALLOTHER is never queued, survives as an ordinary black box, and the
  emitted C is identical to a build carrying no such payload.
  `architecture.rs (register_octeon_upstream_fixups)` installs upstream's MIPS
  lifting of `ll`/`lld`/`sc`/`scd`/`sync` the same way for an Octeon language's
  reservation and ordering operations, each registered under its operation's
  name (`inject_sleigh.rs (manual_call_other_fixup_named)`; upstream names
  every manual payload "unknown", so only one could exist), and the same gate
  applies them only under `option octeoneffects off` (chapter 3).

## 2.2 CFG construction

Blocks are built only after *all* ops exist — the deferred second phase
(`flow.rs (FlowInfo::generate_blocks)`). First every referenced-but-undecoded
address gets a `missing` artificial halt so branches have a landing op
(`fillin_branch_stubs`), and the halts planted for addresses flow reached by
*leaving the declared extent* are registered in `visited` as the instruction
there, so `collect_edges` can resolve the cut edge to them. The rest are not:
an undecoded address inside the extent means an op that should exist does not,
and resolving that to a halt would silently shorten a function instead of
reporting the defect, so it keeps upstream's "Could not find op at target
address". Then `collect_edges` walks the dead list
pairing branch ops with their target ops — a BRANCHIND contributes one edge per
recovered jump-table entry, deduplicated, and contributes *no* edges when no
table was recovered (the partial-flow "assume no branches out" rule);
`split_basic` cuts the list into blocks at the `startbasic` marks planted
during classification; `connect_basic` materializes the edges. If the entry
block acquired an in-edge (a loop back to the function start), a fresh empty
entry block is prepended so the entry is always in-degree 0. Jump-table
recovery runs *between* the phases (§2.3) precisely because it needs blocks and
SSA over a function whose blocks are not built yet — it gets them on a clone.

The same machinery serves the restart loop: when a late pass requests a
restart, `decompile_drive.rs (run_pipeline)` re-follows flow on the cleared
`Funcdata` (`refollow_flow`; per-function overrides survive the clear, recovered
jump tables do not — they are re-recovered) and re-runs the action pipeline, at
most 8 cross-flow restarts before keeping the last analyzed IR.

**(angr) Tail-call jumps — `option tailcalljump`, default on (DIV-14),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_tailcalljump.rs
(kuna_is_tail_call_branch)`.** At `-O2` a "call X then return" tail compiles to
a direct `jmp X`. Decision rule: a `CPUI_BRANCH` whose direct machine-address target is the
entry of a *known function* (including a PLT thunk) that is not the current
function's own entry is a tail call, unless the target lies inside the current
function's caller-declared extent or an exact-address `flow ... branch` override
was applied at that instruction, turning its call into this branch. The explicit
extent makes an independently discovered interior entry an intraprocedural
destination; a genuine veneer target outside its declared extent remains a tail
call. The flow override owns precedence over the inferred call and is resolved
before either `tailcalljump` or `tailcallframe` is consulted. An override at
another instruction, of another kind, or refused does not suppress recovery; a
`branch` override on an instruction that already branches (a tail `jmp`) has no
call to rewrite and is refused. The
rewrite lives in the BRANCH arm of
`flow.rs (FlowInfo::xref_control_flow)`: the BRANCH becomes a CALL with a full
call spec, an artificial RETURN is planted after it (unless the callee is
no-return, whose halt was already planted), and a
`tailcalljump: recovered tail call` warning makes the introduced call
attributable. Without it the follower walks *into* the PLT thunk, whose body is
an indirect GOT jump; jump-table recovery fails on it and the function renders
a `(*dat_...)(...)` computed call with a `"Treating indirect jump as call"`
warning. Two datatests (Long double #1/#2) opt out per-test.

**Explicit call resumes.** An unconditional direct branch immediately after
`CALL` or `CALLIND` in the same instruction's p-code is followed as the call's
explicit resume edge, even if its destination is also a known function entry.
`flow.rs (FlowInfo::tail_call_kind)` declines that `CPUI_BRANCH` before the
extent check, so neither tail-call rule claims it. A conditional branch after a
call still makes a separate flow decision, and so does a branch after
`CALLOTHER`. A jump in a different instruction can still be a tail call. A
no-return call never reaches its branch: the halt planted after the call ends
the instruction first. No vendored constructor emits a call and then a `goto`:
SPARC `call` resumes through `if (didrestore==0) goto inst_next`, a
`CPUI_CBRANCH`. The shape comes from a call-class instruction in a delay slot.
A SPARC `ta` or `t<cc>` (lifted as `call [sw_trap(..)]`) in the delay slot of
`ba` or an annulled branch returns to that branch's target. Before this rule, a
function declared at that target, as discovery declares one after a call,
printed as a second call. If the target really is another function, the
follower now walks into its body. No genuine case occurs in 357 Debian
SPARC32/SPARC64 images. `tests/stages/kuna-sparc-trap-resume.xml` pins the
SPARC case. `decompiler/crates/kuna-cli/tests/post_call_resume.rs` pins
direct and indirect resumes, a separate tail `jmp` and a same-instruction
conditional tail on a test processor.

**Bounded conditional tails.** With an explicit extent, a machine-address
`CPUI_CBRANCH` to another known function's entry outside that extent is the
conditional form of the same direct tail. Both `on` and `direct` recover it
when the branch is the instruction's last p-code op. The taken path receives a
CALL with normal callee prototype and flow-effect setup, followed by RETURN
(or the callee's no-return halt); the false path skips that block and continues
at the next instruction. Each path keeps its own register state, so argument
swaps on the false path cannot change the taken call's inputs. The local taken
block has a stable, effect-free COPY before the call so its relative branch
target survives explicit callee inlining or call-fixup injection; ordinary
dataflow cleanup removes that unused copy.

An entry inside the asserted extent stays local, and a target that is unknown,
mid-function, self-directed, or a relative p-code destination is never recovered
by this rule. It does not infer conditional tails from frame teardown. A
conditional with remaining p-code in its instruction keeps the original flow,
as does an unbounded conditional. `off` retains clipping for an out-of-extent
conditional even when its target is declared. A false edge that itself crosses
the bound still receives the missing halt and out-of-bounds warning.
`tests/stages/kuna-conditional-tail.xml` pins argument order, both direct modes,
backward value-returning tails, no-return callees, inlining, and these refusals.

`option tailcalljump` takes three values. `off` disables the rule, `direct`
applies it to direct jumps only, and `on` (the default) also applies it to a
computed jump with exactly one destination. A linker veneer or long-branch
stub (`ldr r1,[pc]; bx r1`, `ldr pc,[pc,#-4]`, the Thumb `ldr r3,=f; bx r3`)
reads its target from a read-only literal, and jump-table recovery turns that
into a table whose every entry names the same address
(`kuna_tailcalljump.rs (kuna_sole_table_destination)`). Under `on`,
`flow.rs (FlowInfo::recover_jump_tables)` turns that jump into a tail call when
the address is another known function's entry and one of two things holds
(`kuna_tailcalljump.rs (kuna_is_tail_call_table)`):

- the address lies outside the function's declared extent, where following
  it can only end in `halt_missing()`; or
- no explicit caller extent is supplied and the call states everything the callee's body would
  (`kuna_tailcalljump.rs (tail_call_states_the_body)`). The callee's prototype
  is stated: input-locked on its symbol, or parked as pieces by a
  declaration, DWARF, a library signature or a demangled C++ name, which
  `ActionDefaultParams` copies into the call
  (`kuna_tailcalljump.rs (stated_by_pieces)`), so it fixes the call's
  arguments. And either that prototype says the callee returns nothing, or the
  function's own output is stated. A function whose output is left to
  recovery never takes a tail call's return value, so with an unstated output
  the call would print `void` where the copied-in body returns the callee's
  result.

  Only a stated `void` says the callee returns nothing: a `void` return type
  in the pieces, or a locked `void` output on the symbol's prototype
  (`kuna_tailcalljump.rs (stated_by_proto)`). Pieces with no return type
  leave the return to recovery, which is what `cppsig` parks, because a C++
  mangled name encodes the arguments but not the return type; such a return
  is unknown, not `void`. The function's own output counts as stated only
  when its parked pieces name a return type or return storage, or its
  symbol's prototype locks the output
  (`kuna_tailcalljump.rs (output_stated_by_pieces)`). So a C++ veneer or a
  `-mlong-calls` stub into a C++ function keeps the copied-in body unless
  DWARF or a declaration states a return type.

The table is then dropped and `flow.rs (FlowInfo::recover_table_tail_call)`
gives the BRANCHIND a code reference to that entry, as upstream
`RuleSwitchSingle` does for a one-destination switch, and the now-direct jump
takes the direct rewrite above (`flow.rs (FlowInfo::recover_tail_call)`): a
CALL with the callee's call spec, then the artificial RETURN or the callee's
no-return halt, and the `tailcalljump:` warning. The register the jump read
its target from (`flow.rs (FlowInfo::jump_target_carrier)`, traced through
the COPY and mask ops of the jump's own instruction) is recorded on the call
spec, and input recovery marks a trial on it unused
(`funcdata_callsite.rs (check_input_trial_use)`): its value is the callee's
own address, never an argument.

In every other case, unless the GOT-slot rule below takes it, the old behaviour
stays: the follower walks into the callee through the table, and
`RuleSwitchSingle` (03 §3.2) then turns the jump into a direct branch, so the
callee's body is copied in as straight-line code. That copied-in body stands
in for a call, but it still shows the callee's return value and the arguments
it reads, which a call with no stated prototype would lose: a single-function
decompile cannot recover a tail call's arguments or return value without
one. The same holds for a multi-entry table whose entries all name one
function. Only a one-entry table whose index is not a constant keeps its
one-case `switch`.
Outside a declared extent a callee with no prototype is still tail-called and
is printed with whatever arguments the function's own registers show and no
return value, exactly as a direct `b f` there is. A destination that is not a
known function entry keeps the table, and outside a declared extent it still
meets the out-of-bounds halt. A `flow ... branch` override cannot veto this
per site: `override_flow` refuses `branch` on a computed jump, so the only
switch is the option value.

**(kuna) Tail calls through a GOT slot — part of `tailcalljump` (GH-904),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_gottailcall.rs`.**
A position-independent tail call loads its target from a GOT slot and jumps
through it: MIPS `lw $t9,%call16(f)($gp); jr $t9`, x86-64 `-fno-plt`
`jmp *f@GOTPCREL(%rip)`. Jump-table recovery reads the slot, so it is the
one-destination computed jump above, and with no stated prototype the
function printed `f`'s copied-in body, or, when the slot names an extern of
a relocatable object, `halt_missing();` with the call's arguments gone. Under
`tailcalljump on`, the GOT-slot rule adds two cases to the `call_states_the_body`
test that `decompile_drive.rs (ArchFlowEnv::is_tail_call_table)` hands
`kuna_tailcalljump.rs (kuna_is_tail_call_table)`:

- the destination has no bytes (the same mapped-bytes test
  `flow.rs (FlowInfo::new_address)` makes): following the table can only end
  in `halt_missing()`, so the jump is a tail call and keeps the arguments the
  caller sets, `ext(a0 + 1); // tail-call`;
- the destination is a function a callee-first `decompile-all` decompiled
  earlier and filed (`kuna_gottailcall.rs (callable)`).

After each function of a callee-first run, `kuna_gottailcall.rs (record)`
files it when a call to it loses nothing a copied-in body would show. A
function recovered with no parameters and no return value always qualifies.
Otherwise it needs a `protoorder` statement, no declared prototype (that is
`tailcalljump`'s rule above) and no variadic list, and two more things. If it
returns a value, the statement must state it. Passthrough must also forward
every parameter: each is a register, and its entry probe reads it, or it
hands it on to a callee that takes it, by the same reads passthrough checks
before it forwards a register (`kuna_gottailcall.rs (takes_every_input)`).
A function whose stated parameter sits on the stack, or which passthrough
would not see reading it, keeps the body. One example is a MIPS callee that
reads an argument only in its `jr ra` delay slot.
From the statement, passthrough gives the call the registers the caller
forwards untouched and the caller the callee's return value:
`return adler32_z(a0,a1,a2); // tail-call`, as the same code built non-PIC or
through a PLT prints. A callee that returns a value is taken only where the
flow so far reached no return of the caller's own, a RETURN with no call at
its instruction, because passthrough takes no tail call's result beside one.

Whether passthrough then gives the call those arguments and that return
also depends on the caller. clang's `push %rax` stack-alignment slot reads
as a SysV vector count, so passthrough treats the function as variadic and
claims nothing in it. A second tail callee that states no return leaves no
return to claim either. So `kuna_gottailcall.rs (record)` checks every tail
call the decompile took against the result (`kuna_gottailcall.rs (loses)`).
If the callee returns a value and the caller came out returning nothing, or
a call to the callee passes fewer arguments than its statement names, the
pair is refused and the caller is decompiled again with the copied-in body.
Each flow of a callee-first run first drops the function's earlier
recovered-tail-call warnings (`kuna_gottailcall.rs (clear_stale_warnings)`),
and every tail call the new flow takes warns again, so a refused tail call
leaves no `// tail-call` on the body the redo copies in.

The reference walk behind the callee-first plan does not see these jumps. A
MIPS `$gp` slot is not a constant it reads, and an x86 `jmp [slot]` is an
edge to the slot, not to the function. So the callee is often planned after
its caller. `kuna_gottailcall.rs (record)` therefore also files every caller
whose flow followed a one-destination table into a callee not yet filed. The
flow notes each such table as it declines the tail call
(`kuna_gottailcall.rs (followed)`), because `RuleSwitchSingle` drops the
table before the function is finished.
Once one of the callees it copied in is filed, every other one the plan
holds has been decompiled, and voidret's redos of the round are settled,
`kuna_gottailcall.rs (due)` names that caller, and
`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs` decompiles it
again in plan order. That redo takes the tail call with the callee's
statement in hand. Waiting for the last callee keeps a `switch` whose cases
tail-call many functions through their slots to one redo instead of one per
callee, each copying in the callees still to come. A refused caller is
redone at once. That is the call-graph edge the walk misses, learned from
the caller's own decompile. The ledger lives only for the length of a
callee-first run. A single-function `kuna decompile`, `--jobs N`, `protoorder
off` and a run narrowed past the callee file nothing and keep the copied-in
body. `tailcalljump off` keeps the copied-in body for these jumps too.
`tests/stages/kuna-gottailcall.xml` pins the extern arm, with
an unmapped non-function and a jump to the function's own code as controls, and
`tests/cli/gottailcall-*.json` pin the callee-first arm on an x86-64
`-fno-plt` library and a MIPS PIC object.

**(kuna) Frame-teardown tail jumps — `option tailcallframe`, default on
(DIV-109), `decompiler/crates/kuna-decomp/src/p2_lift/kuna_tailcallframe.rs
(kuna_is_frame_teardown_tail_call)`.** `tailcalljump` above resolves the callee
through `query_call`, so it only fires on a target some discovery oracle already
found. Every kuna oracle reaches a function from a symbol, from an unwind record,
or from a direct `call` the recursive-descent Listing walk arrived at; a callee
reached *only* through a code pointer in initialized data satisfies none of them,
because the walk never enters the callback that calls it. Decompiling such a
callback by address then follows its tail `jmp` as ordinary intraprocedural flow
and decodes the entire callee into it — on the round-2 RE-friction witness (a
stripped Wayland/xkb PIE) the keyboard callback at `0x6500` emitted 1,555 lines
instead of 427, with the renderer at `0x4610` inlined inside it *and* called by
name a few blocks later. Decision rule: the tail jump is the caller's last
instruction, so the compiler tears the frame down before it and the `jmp`
executes with the stack pointer exactly where `ret` would find it. Two constant
stack-pointer deltas are measured over the already-decoded raw p-code — the
*prologue*, accumulated forward from the function's entry address, and the
*epilogue*, accumulated backward from the branch — and the branch is a tail call
when the epilogue is a strictly positive teardown of exactly the prologue's
frame. Both scans stop at the first control-flow op (so neither leaves the block
it starts in), at a stack-pointer write that is not `SP = SP ± <const>` (a
`leave`-style `SP = FP` restore is not modelled and declines), at an instruction
address more than 16 bytes from its neighbour (so a hole in the decoded stream
cannot make two unrelated instructions look adjacent), and after 24 instructions.
A frameless leaf can never match: with no frame torn down there is no evidence,
and an ordinary unconditional intraprocedural jump would be indistinguishable
from a tail call. Neither can the function's own entry (self tail recursion stays
a back-edge, as in `tailcalljump`) nor an address this function has already
decoded (already-decoded blocks are live flow, whatever the stack looks like).
The rewrite is the one `tailcalljump` already drives in the BRANCH arm of
`flow.rs (FlowInfo::xref_control_flow)`; `flow.rs (FlowInfo::tail_call_kind)`
declines an explicit call resume, then
checks the caller-declared extent before asking either tail-call rule, then asks
`tailcalljump` first for eligible targets. A known eligible target keeps that
path and warning text, and a `tailcallframe: recovered tail call` warning
attributes calls introduced by the frame rule. Byte-identical on both parity
corpora, whose bytechunks carry no such shape. **Known limit:** without a
caller-declared extent, frame evidence cannot distinguish an external callee
from an in-function target after a complete frame teardown. A jump that tears
the frame down *completely* before branching to a shared return sequence in the
same function can still be recovered as a tail call. That shape is not optimizer
output: a shared return
sequence must be shared including its teardown, so the jump is emitted part-way
through the epilogue and the exact-cancellation test rejects it (gcc and clang at
`-O1/-O2/-O3/-Os` emit `add rsp,0x68; jmp <shared tail>` against a `-0x70`
prologue; a 26,458-function LLVM `-O2` corpus carries 103 sites of the raw shape
and none of them fire). Deferring the decision until the flow work-stack drains,
and then asking whether the function decoded `dest` by another path, is the sound
fix; it is a change to the walk's ordering rather than to this predicate.

**(kuna) A teardown has to give back what the entry block saved — part of
`tailcallframe` (DIV-157),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_tailcallsaved.rs
(kuna_stack_saved_bytes / kuna_stack_restored_bytes /
kuna_teardown_restores_saves)`.** Cancelling deltas are necessary but not
sufficient. Because both of `tailcallframe`'s scans stop at the first
control-flow op, the backward one cannot see past a `call`, and on a cdecl caller
what sits immediately in front of the branch is the argument cleanup for that
call rather than the frame teardown: on the round-8 RE-friction witness
(crackmes.one `5ab77f5f33c5d40ad448c820`, a character classifier at `0x4010b0`)
the entry block is `push ebx; push esi` for a `-8` frame, and the run ending at
the `jmp 0x401102` is the `add esp,8` that discards the two arguments of the
`call 0x40167d` above it. The deltas cancel, but `ebx` and `esi` are still on the
stack, the stack pointer is still 8 bytes below its entry value, and `0x401102`
is the `TEST EAX,EAX` both sides of the branch at `0x4010e2` reach — so the
recovered call truncated the function at an internal join and emitted the rest of
its body as a callee. Decision rule: a tail jump runs with the stack as `ret`
would find it, so every callee-saved register the entry block pushed must have
been popped back before the branch, and each scan is asked for a second number
beside its delta — the bytes it moved *through* the stack pointer. An instruction
that lowers the stack pointer and stores through it is saving (`push`); one that
raises the stack pointer and loads through it is restoring (`pop`); a `LOAD` or
`STORE` whose pointer operand is not exactly the stack-pointer register (`mov
eax,[esp+8]`) is neither, and each instruction's transfer is capped at its own
stack-pointer motion, so a multi-register `push`/`pop` can never account for more
than it moved. The branch is a tail call only when `restored >= saved`. A frame
built purely by `sub rsp,N` saves nothing and so demands nothing, which is what
keeps the `sub rsp,8; call f; add rsp,8; jmp g` alignment shape gcc emits at
`-O2`; the under-count on an architecture whose multi-register push writes only
its first word through the stack pointer is symmetric, because its pop reads only
the first word back. One-directional: the rule can only decline a recovery
`tailcallframe` would have made, never introduce one. Byte-identical on both
parity corpora and across 803 `decompile-all` runs of the decbench corpus.

**(kuna) Fall-through function bound — `option funcboundflow`, default on
(DIV-67), `decompiler/crates/kuna-decomp/src/p2_lift/kuna_funcboundflow.rs
(kuna_should_bound_at_entry)`.** A kuna `FunctionSymbol` is an entry address with
no extent, and CALL/CALLIND are fall-through, so flow stops only at a RETURN or a
*known* no-return callee (`query_call_no_return`). A function whose last act is a
`call` to a routine kuna cannot prove no-return — in a stripped, statically-linked
binary the unnamed `exit`/`abort`/`__stack_chk_fail` bodies and the app-level
`die()`/`throw` wrappers built on them — compiles with no trailing `ret`, just
inter-function alignment padding, and kuna's follower runs the padding's
fall-through straight into the next function's entry, decoding *that* function's
body into the current one (the following function is then emitted twice: once
correctly, once as a garbage tail of its predecessor). Decision rule: a
fall-through whose target is the entry of another *known* function
(`query_call(next).is_some()`), and is not the current function's own entry, has
run off the end of the current function, unless the current function carries an
explicit extent that contains the target. That caller assertion keeps an
independently discovered interior entry in the same flow. Apart from that
extent rule, the bound is omitted only when the complete instruction at the
foreign entry describes an unconditional `CPUI_RETURN` with no other
control-transfer op. Such a return is admitted as a shared epilogue: it has no
successor, so decoding it cannot consume any instruction beyond the separately
callable function. Direct and computed branches, and conditional returns, are
not part of the exception because they can still reach more code and cross a
boundary; if the one-instruction probe cannot decode the entry, the conservative
bound remains. The truncation lives at the fall-through push
of `flow.rs (FlowInfo::process_instruction)`: instead of pushing a non-return
target, a no-return artificial RETURN is planted (mirroring the
`check_for_flow_modification` no-return-call halt) and a `funcboundflow` warning
makes the truncation attributable. The halt also *starts a basic block*:
`flow.rs (FlowInfo::collect_edges)`
emits a fall-through edge for every CBRANCH whatever else the walk decided, so when
the truncated instruction is a conditional branch the edge otherwise resolves back
to the branch's own block. That self-edge is what the structurer renders as the
condition-less, syntactically invalid `} while ;`, and where the branch's taken edge
lands on that same block the two collapse into a single out-edge that the two-way
block readers index off the end of. Giving the halt its own block puts a real
no-return RETURN on the far end of the fall-through instead. The halt is deliberately
*not* marked as an instruction start: `flow.rs (FlowInfo::fallthru_op)` can only
resolve the fall-through to it as a same-instruction op, the truncated address never
having been decoded. This overlaps the no-return name matches of `noreturn_known` (which stop
the same leak by callee *name*) but is name-independent — it bounds at the function
*boundary* whatever the callee. On real binaries ~36% of application functions in a
measured static-pie build end in such a call and were corrupted this way; IDA and
Ghidra both bound decompilation to the function body. The `longdouble` datatest
(which deliberately flows a tail `jmp` into its callee and on across adjacent
functions) and the `ghangr-noreturn_extern` test (which isolates the
name match) opt out per-test.

The foreign entry is also retained as an effective flow cutoff. A branch target
can have been queued but left unprocessed when another path discovers that
boundary; `fillin_branch_stubs` may register its artificial halt only when the
target is in the cutoff's address space and at or beyond the cutoff. This gives a
deliberately clipped edge a resolvable head without weakening the missing-op
invariant: an unprocessed address before the cutoff, or in another space, still
raises `Could not find op at target address`.

The same bound holds at the function's own literal pool
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_funcboundflow.rs
(kuna_should_bound_at_pool)`), on ARM32. A compiler places the PC-relative
constants a body loads right after its last instruction, so a function that ends
in a call kuna cannot prove no-return (an unnamed import, a call to an address
outside the image) is followed by its pool, not by code: armv5te `probe` ends `bl
use; bl die`, and the walk took the second call's fall-through, decoded the first
constants as instructions and stopped at one that decodes as nothing, printing
`die(); halt_baddata(); // warn: Bad instruction - Truncating control flow here`,
while `kuna disassemble` listed the same words as data. Worse, a pool word that
decodes as a branch carried the walk into code the call never returns to (a
`u_pool` that calls `hi` ahead of `__builtin_unreachable()` printed the other
path's `return` after the call). The walk cannot be its own witness for where a
pool is — it reaches the pool by falling through a call, and a constant that
happens to encode a PC-relative load or a branch is then indistinguishable from
evidence — so the pools come from the analysis tier: the Listing's trusted-reference
extents (chapter [01](01-program-prep.md), `kuna_poolextents`), computed once over
the completed image walk and parked on the architecture before any function is
walked. When an unconditional `CALL`/`CALLIND` (no `CBRANCH` in the instruction,
`flow.rs (FlowInfo::ends_in_unconditional_call)`) would fall through into one of
those extents (`kuna_funcboundflow.rs (kuna_pool_pad)`, a range lookup, in
executable non-writable image bytes), the call does not return: the walk plants
the no-return halt and a `funcboundflow` warning saying the fall-through is the
literal pool. The pool may start up to one instruction past the fall-through, when
the bytes between decode as instructions that do nothing (`kuna_is_padding_run`)
or are zero — the alignment padding a compiler leaves before a doubleword pool, or
after a Thumb call that ends halfway through a word. Live code never sits between a
call and the pool it must jump over. The halt stays in the call's block, as a known
no-return callee's does, so `p4_calls/kuna_noreturnretuse.rs` still lets a status
the failure call is handed be the function's return value. The judgement is a
lookup against a set computed before the walk, so decode order changes nothing,
no evidence the walk gathers is used, and the function is walked once. A word
anything trusted branches to is never in an extent, and a load decoded past a
non-returning `svc` or an unproven call witnesses nothing, so the live code after
a returning call stays; a pool after a call to a function that does return (a
`u_pool` that calls `hi` ahead of `__builtin_unreachable()`) is seen by the strict
witness, whose trust crosses no call at all. The listing's own pool rule (`kuna-console` `litpool.rs`,
which folds any width the decoded rows tile) is a separate decision about what to
render. The pools are a fact of the Listing (`option listing`), so without it —
`--mode fast`, and under `auto` at 2 MiB and above — and on every other target no
call is bounded at a pool; an inlined callee's nested flow is not re-walked, so the
bound does not apply inside an inline; and a code space that is not byte-addressed
keeps every fall-through.

The cutoff address itself maps to the no-return halt inserted by the truncating
fall-through. This lets `target` walk across already-decoded instructions that
generated no p-code and terminate at the proven boundary. It does not mark the
foreign entry as decoded and does not mask a missing op before the cutoff.

**(kuna) Return-address-discarding call trampolines — always on (DIV-144),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_calltrampoline.rs
(kuna_trampoline_branch_target)`.** `CPUI_CALL` is a fall-through op, so the
follower decodes the return address as the next instruction. A protector breaks
that assumption with a fragment the caller reaches by `call`: `lea esp,[esp+4]`
(or `add esp,4`, or a `pop`) throws the pushed return address away, one real
instruction runs, and an unconditional `jmp` resumes the caller. Control never
arrives at the return address, so the byte there is free to be junk — and the
follower lifts it anyway, decoding a store to a global that does not exist and
leaving the whole remaining body one byte out of phase with the real instruction
stream. The re-entry point is the fragment's own `jmp` target, which is *usually*
the return address plus the junk byte but need not be: on the witness the fragment
at `0x44ac4d` re-enters at exactly the return address, so the rule is written
against the `jmp` target and never against `ra + 1`.

Decision rule, over the callee's raw p-code decoded out of band (up to
`KUNA_TRAMPOLINE_MAX_INSTRS` instructions, `KUNA_TRAMPOLINE_MAX_OPS` ops, and
stopping at the first control transfer): the stack pointer must reach **exactly**
`entrySP + <pointer size>` — the instant the pushed return address stops
existing — and the run must then end in a direct `CPUI_BRANCH`, with no call,
conditional branch, indirect branch or return in between and no unaccountable
stack-pointer write. The stack pointer is tracked symbolically as
`entrySP + <constant>` through `COPY`/`INT_ADD`/`INT_SUB` chains, because
`lea esp,[esp+4]` lowers through a temporary rather than writing `ESP` directly
the way `add esp,4` does. The *net* delta is deliberately not what is measured:
the witness's first fragment is `lea esp,[esp+4]; sub esp,0xcfc; jmp`, whose net
effect is a large allocation — what identifies the shape is that the run passes
*through* `entrySP + ptrsize`. On an architecture whose call writes a link
register rather than pushing, the displacement never reaches one pointer word and
the rule is inert, which is the correct answer: there is no return address on the
stack to discard.

The rewrite lives in the `CPUI_CALL` arm of `flow.rs
(FlowInfo::xref_control_flow)`: the op becomes a `CPUI_BRANCH` and its target is
queued, which is the rewrite `funcdata_op.rs (Funcdata::override_flow)` applies
for a hand-written `flow <addr> branch` assertion. It is deliberately *not*
routed through the `CPUI_BRANCH` arm, which would hand the branch to
`tail_call_kind`: the fragment is a known function entry precisely because it is a
CALL target, so `tailcalljump` claims it and ends the caller at a synthetic tail
call — the acceptance-passing, body-deleting outcome. A `calltrampoline` warning
at the call site makes the reclassification attributable.

**Known limit and its guard:** `add esp,4; jmp printf` has the same p-code shape
and is an ordinary tail-call thunk; flowing through it would decode `printf` into
the caller and abandon everything after the call site. Nothing in the callee's
bytes separates the two, so `decompile_drive.rs
(ArchFlowEnv::is_return_discarding_trampoline)` additionally requires the `jmp`
target to be an address `query_call` does **not** resolve as a function entry. A
fragment that re-enters mid-stream satisfies that by construction; a thunk to a
discovered callee does not, and stays a `CALL` for `tailcalljump` to claim at its
own `jmp`.

**(kuna) Return-address-popping call transfers — always on (DIV-163),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_callpopret.rs
(kuna_call_pops_return_address)`.** A second flavour of the same family ends in
`ret` instead of `jmp`: `call` jumps over inline data, the callee pops the
pushed return address into a result register, adjusts that pointer, then `ret`s
through the word above it. The callee therefore returns to its caller's caller;
the call site never regains control, and its fall-through bytes are data. The
round-12 witness is `call 0x4f708d; nop; "kernel32.dll\\0..."`, with
`pop eax; inc eax; ret` at the target. Following the ordinary CALL fall-through
decodes the DLL names as port-input operations and arbitrary stores; treating
the call as a transfer lets normal dataflow emit `return s_4f703c;`.

The bounded out-of-band decode shares `calltrampoline`'s six-instruction and
64-op limits, but proves a different terminator. It symbolically tracks the
stack pointer and values loaded through it. A match requires the stack pointer
to pass through exactly `entrySP + pointer-size`, then a `CPUI_RETURN` through
the untouched pointer-sized word loaded from that address. Any call, branch,
CALLOTHER, store, unaccountable stack-pointer write, or a return through another
slot declines. Thus `mov ebx,[esp]; ret` (`__x86.get_pc_thunk`) stays an ordinary
call because the stack pointer never discards the call site's return address;
the `add esp,4; ...; jmp` flavour remains owned by `calltrampoline`; and a callee
that pops two words is declined because it consumes the caller's frame beyond
this rule's claim. Link-register architectures decline because their call does
not put a return address on the stack.

On a match the same `FlowInfo::xref_control_flow` seam rewrites CALL to BRANCH
and queues the callee entry. The push, pop and final return then belong to one
flow graph, preserving the pointer result while excluding the unreachable
inline bytes. A `callpopret` warning at the call site makes the rewrite
attributable. Section executability is deliberately irrelevant: the witness's
whole packer stub, both code and inline data, occupies a section without the
executable flag.

**(kuna) Immediate-stack RET tail transfers — always on (DIV-170,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_pushimmediateret.rs`).** A packer can spell an unconditional terminal transfer
as `push <immediate>; ret`. Left as RETURN, flow ends correctly but dead-store
elimination erases the pushed destination, so emitted C loses the transfer.
Before following the function, the shared console decompile step runs the
bounded raw-p-code provenance walk in
`decompiler/crates/kuna-console/src/kuna_retcallchain.rs
(kuna_push_immediate_ret)`. RETURN must load a stack slot written in the
current straight-line run, the exact last store must carry a constant, and RET
must advance the same affine stack base by the loaded width. The result seeds
the existing P2 BRANCH flow override at that RET. BRANCH has no call-return
fall-through; the C printer may nevertheless spell a terminal branch to an
untyped destination as an indirect tail-call statement.

The proof intentionally declines any second live store through the same stack
base. That keeps `push continuation; push target; ret` exclusively under
`entryretdispatch`, whose two-store proof models a call. A real call clears
provenance, so a pushed argument before a later call/RET cannot match; stack
adjustments, overwritten slots, computed stored values, conditional or
indirect control flow, decode failure, and opaque userops also decline. An
explicit flow fact at the RET owns the site, including an explicit RETURN veto.
The flow override changes only the current function's graph: it never registers
or decodes the constant target as a function, because an unpacker destination
can still be encrypted in the static image.

The RET-transfer walks, including the chain extension of an `override flow`
call, and the bounded out-of-band raw decoder shared by `calltrampoline`,
`callpopret` and the `funcboundflow` entry and padding checks use a private
decode-context transaction. Segment or mode commits remain visible within the
probe, but are rolled back when it ends, even when no transfer is recognized.
An advisory walk can pass a no-return call or a flow override that the real
flow follower respects; its speculative far branches must not change another
function's real-mode return IP. Normal flow decoding still publishes its
segment discoveries.

**(kuna) `__fastfail` is a no-return — always on (DIV-120),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_fastfailnoreturn.rs
(is_fastfail_callind)`.** x86 SLEIGH lifts `INT imm8` to `intloc = swi(imm8);
call [intloc]` — a `call` with no matching push, unlike every other x86 `CALL`,
which lifts as `RSP = RSP - 8; push &next; call target`. Nothing downstream
distinguishes the two, so the interrupt is an ordinary modelled call and the
compiler spec's `extrapop` hands its bytes back after it: on `x86-64-win.cspec`'s
default `__fastcall` (`extrapop="8" stackshift="8"`) every interrupt raises the
stack pointer by eight, and the printer says so — `(*(void *)swi(0x29))(5);`
followed by `v62 = &v61[8];`. The damage is not local. Once two paths join
carrying stack-pointer values eight apart, the frame stops being a constant
offset from the spacebase: stack locals degenerate into offsets off a `char *`,
each `CALL`'s return-address push (normally a dead store into a slot nothing
maps) survives as an explicit store, and outgoing stack arguments go the same
way, so a Win32 call renders with stack blobs where it takes values. Decision
rule: on a Windows image, a CALLIND that reads the storage a `swi` CALLOTHER
wrote in the same instruction, from the one-byte constant vector `0x29`, is
`__fastfail` — the MSVC `/GS` and STL `_STL_VERIFY` failure path, which
terminates the process and by contract never returns. Its call spec is marked
no-return in `flow.rs (FlowInfo::setup_callind_specs)` and the artificial halt
`check_for_flow_modification` plants for a named no-return callee is planted
here too, so the block ends at the interrupt and the unbalanced stack pointer
reaches no join. Unlike that path no `"Subroutine does not return"` warning is
buffered: the divergence is definitional rather than a surprise, and one
function can hold a dozen sites. The vector is checked exactly — `int 0x80` is
a Linux syscall (`option linuxsyscall`) and `int1`/`int3`/`into` carry a
`return` in their own SLEIGH semantics and do return — and the gate is the
compiler-spec component of the resolved language id, since `int 0x29` is
`__fastfail` by Windows convention alone.

**(kuna) DOS exits are no-returns — always on (#1288),
`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (FlowEnvironment::is_dos_exit_callind)`.**
An interrupt that ends an MS-DOS program (`INT 20h`, `INT 27h`, `INT 21h` with
AH = 00h, 31h or 4Ch) lowers to the same falling-through `swi` call, so flow
used to run past `mov ah,4ch; int 21h` into whatever follows it, typically zero
fill decoding as `ADD [BX+SI],AL` until a `funcboundflow` warning stopped it at
the next function. Which interrupts exit is decided once, for the whole image,
by the raw discovery (chapter [01](01-program-prep.md), *A DOS program exit
ends the flow*): AH is a value the code sets before the interrupt, which only
the Listing's program-wide view of branch targets can prove reaches it on every
path. The decision rule here is a lookup: a CALLIND at an address in the
architecture's `dos_exit_sites` has its call spec marked no-return and goes
through `check_for_flow_modification` like a call to a no-return function, so
the halt is planted after it and the `Subroutine does not return` warning is
buffered (printed `// no-return`). Unlike `__fastfail` the warning is kept: the
service an `INT 21h` asks for is in AH, which the C does not show, so the
annotation is the only thing on the line that says the program ends there. The
list is empty unless a real-mode raw or MZ image was discovered, so every other
input, the XML corpus included, is byte-identical.

**(kuna) The `int3` pad control ran into — `option int3pad`, default `warn`
(DIV-128), `decompiler/crates/kuna-decomp/src/p2_lift/kuna_int3pad.rs
(is_int3_callind)`.** `INT3` lowers the same way (`intloc = swi(3); call
[intloc]; return [0:1]`), so a decoded breakpoint byte prints as `v1 = (code
*)swi(3); return (*v1)();` — an ordinary call through a function pointer, whose
result the function then returns. Nothing in the C says the byte at that address
is `0xcc`, that it is one of a run of them, or that control got there by running
off the end of the decoded code; on an anti-debug binary the clean-run path
frequently ends in exactly that pad, and only the disassembly shows it. Decision
rule: a CALLIND that reads the storage a `swi` CALLOTHER wrote in the same
instruction, from the one-byte constant vector `3`, is a decoded `int3` — the
same shape walk `fastfailnoreturn` uses, read for the vector rather than tested
against `0x29` (`kuna_fastfailnoreturn.rs (swi_vector_of_callind)`). The site is
named: `kuna_int3pad.rs (pad_run_length)` counts the `0xcc` bytes at the address
one loader read at a time (the loader fills a full word and refuses a short one
at a section end, which is where a pad tends to sit) and
`FlowInfo::setup_callind_specs` buffers the warning the P9 slug table renders as
`// int3-pad xN` (chapter 09, `printc.rs (warning_slug)`). The count is dropped rather
than guessed when the read fails or the encoding is the two-byte `INT 0x03`
rather than `0xcc`. Under `option int3pad halt` the call spec is additionally
marked no-return and the artificial halt is planted, so the pad renders as a
statement and the fabricated return value goes away; that is not the default,
because an `int3` does return to a debugger that steps past it, and the value of
naming the pad does not depend on asserting that the process dies there. `option
int3pad off` restores the unannotated rendering. Exercised by
`tests/stages/kuna-int3pad.xml`.

**(kuna) A compiler's AArch64 `brk` trap ends the flow — always on,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_brktrap.rs
(is_brk_trap_branchind)`.** AArch64 SLEIGH lowers `BRK #imm16` to `pc =
SoftwareBreakpoint(imm16, inst_next); goto [pc];` (`AARCH64base.sinc`, `:brk`):
a jump through a user-op's result, not a call. Jump-table recovery cannot
resolve that BRANCHIND, so `truncate_indirect_jump` (§2.3) turns it into a
CALLIND followed by an ordinary return, and the trap path returns whatever the
call leaves in `x0`. Return recovery then drops the function's return value or
returns one fabricated from the call: clang -O2's `adds x0,x0,x1; b.vs trap;
ret; trap: brk #1` (an `__builtin_add_overflow` checked add) prints as a `void`
function that passes the sum it returns to `SoftwareBreakpoint` as an argument,
and a bounds check ending in GCC's `brk #1000` returns `(*v1)()` on its trap
path. That return is false for any `brk`, whose exception returns to the `brk`
itself and never to the caller, so the fix carries no option. Decision rule: a
BRANCHIND that jumps through exactly the storage a `SoftwareBreakpoint`
CALLOTHER wrote in the same instruction, with no other write of that storage in
between, found by the walk back over the instruction's raw ops that
`sparcstructret` uses for SPARC's `unimp`, whose two-byte constant immediate is
one a compiler emits for a trap that does not return: `#1` (`llvm.trap`:
clang's `__builtin_trap`, Rust's `abort`, Swift's overflow and bounds checks,
and the trap Darwin and Windows targets plant for `__builtin_unreachable`),
`#1000` (GCC's `__builtin_trap`), `#0x5500`..`#0x55ff` (`llvm.ubsantrap`:
`-fsanitize-trap` and clang's `-ftrapv`), `#0xc470`..`#0xc473` (the arm64e
pointer-authentication failure traps) or `#0xf003` (MSVC's `__fastfail`, the
counterpart of the x86 `int 0x29` above). Flow already stopped at the jump, so
no instruction is dropped; what changes is that the trap path no longer returns.
`FlowInfo::xref_control_flow` replaces the matched BRANCHIND with the artificial
no-return halt a call that never returns gets, before it reaches `tablelist`,
and hands the halt to its `CPUI_RETURN` arm. The CALLOTHER stays and prints as a
`SoftwareBreakpoint(1,..);` statement; its output has no reader left, so
dead-code removal drops it. `__fastfail` passes its failure code in `w0`
(`mov w0,#8; brk #0xf003`), and the code says why the process died, so for
`#0xf003` alone the flow also appends a read of `w0` to the CALLOTHER's inputs
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_brktrap.rs (read_code)`): the
trap prints as `SoftwareBreakpoint(0xf003,..,8);`, as the x86 `int 0x29` keeps
its `ecx` argument. A `w0` set in the function resolves to its value there; one
the function never sets is its incoming `w0`, which `__fastfail(code)` called
with a parameter really does read. No other trap immediate reads a register. As
for `fastfailnoreturn`, no warning is buffered: the trap is definitional, and a
function with checked arithmetic often holds several. The halt shares the `brk`'s address, so a pointer-authentication trap
block is still the one-instruction block `ptrauthtrap` anchors on, and that
pass removes the check in front of it as before; a trap it leaves (a guard that
is not the return-address bit test, or `option ptrauthtrap off`) now ends the
flow instead of returning. Not matched, because a debugger or a kernel handler
steps past them: `brk #0xf000` (`__builtin_debugtrap` and `__debugbreak`, which
is why clang emits the function's `ret` behind it), `brk #0` (a debugger's
breakpoint, Go's `runtime.breakpoint`) and Linux's kernel immediates (`#0x800`
for `BUG`/`WARN`, KGDB, kprobes, KASAN, KCFI). They keep the jump-as-call,
except for a `#0x800` the image's `__bug_table` names (next paragraph). Only
the AArch64 specs define `SoftwareBreakpoint`; elsewhere the lookup of its
user-op index fails before any op is walked. Exercised by
`tests/stages/kuna-brktrap.xml`.

**(kuna) A Linux kernel `WARN`/`BUG` site prints as the statement it is — always
on, `decompiler/crates/kuna-decomp/src/p2_lift/kuna_kernelbug.rs (rewrite)`.**
The kernel plants a trap at every `WARN_ON`/`BUG_ON` site — `ud2` on x86, `brk
#0x800` on AArch64 — and names it in a `__bug_table` entry whose flags say
whether the handler resumes after the trap (`BUGFLAG_WARNING`) or panics. x86
SLEIGH lowers `ud2` the way AArch64 lowers `brk`: `target =
invalidInstructionException(); goto [target];` (`ia.sinc`, `:UD2`), so each site
took the jump-as-call path above and printed as `(*(void (*)(void))
invalidInstructionException())(); // jump-as-call` followed by a return — false
both ways, since a `WARN` site falls through to the next instruction and never
returns, and a `BUG` site never continues. The analysis tier reads the table
(chapter 01, `kernelbug`) and parks one `KernelBugSite` per entry on
`Architecture::kernel_bug_sites`, sorted by trap address. Decision rule, asked
in `FlowInfo::xref_control_flow` before the `brktrap` match: a BRANCHIND whose
address is a parked site and which jumps through exactly the storage a
CALLOTHER wrote in the same instruction (`kuna_brktrap.rs (trap_producer)`, the
walk `brktrap` and `sparcstructret` use), that CALLOTHER being
`invalidInstructionException` with no operand or `SoftwareBreakpoint` with the
kernel's `#0x800`. The CALLOTHER's user-op index is then replaced by one of two
built-ins (`userop.rs`, `BUILTIN_KERNEL_WARN` / `BUILTIN_KERNEL_BUG`, registered
with the string built-ins): `__WARN(file,line)` — the kernel's own spelling of
the macro, the file a pointer constant the type inference marks `char *`
(`coreaction_infertypes.rs (input_type_local_with)`) so it prints as the literal,
the line an `int` the printer writes in decimal (`printc.rs (op_callother_ir)`);
both absent on a table built without
`CONFIG_DEBUG_BUGVERBOSE`, where the statement prints bare — or `BUG()`. The
BRANCHIND is destroyed. After a `__WARN` the instruction falls through, exactly
as the trap handler resumes it; after a `BUG()` the flow plants the artificial
no-return halt a call that never returns gets, as `brktrap` does. A trap the
table does not name (an `__builtin_trap`, a KGDB or kprobes breakpoint) keeps
its rendering, and an image with no `__bug_table` pays one empty-list test per
BRANCHIND. The AArch64 `#0x800` the previous paragraph leaves alone is matched
here only through a table entry. Exercised by `tests/stages/kuna-kernelbug.xml`.

**(kuna) The x86-64 `SYSCALL` user-op's ABI effects — `option x64syscall`,
default `on`, x86-64-gated (DIV-152),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_x64syscall.rs
(ActionX64Syscall)`.** The 64-bit instruction is not an interrupt and takes none
of the paths above: `ia.sinc:4836` lowers it as `RCX = inst_next; R11 = rflags;
syscall();`, a `CALLOTHER` with no inputs and no output at all. That one fact
produces both halves of the damage on a syscall wrapper. With no inputs the
register writes that set the call up have no reader, the dead-code fixpoint
collects them, and the number and every argument are erased — the op prints as
`syscall()` with empty parens. With no output nothing redefines `RAX` across the
instruction, so the `RAX` the wrapper stores afterwards is still the one it
loaded from its own `number` parameter, and the whole body comes out as
`syscall(); return number;`. The return value is not invented: it is correct copy
propagation over an operation kuna has been told writes nothing, which is what
makes the emitted C a false statement about the program rather than an incomplete
one. `linuxsyscall` above cannot cover the native instruction — there is no
`CALLIND` to retarget and the number is a runtime value rather than a constant
to look up in the syscall table. Its x86-64 support is only for the distinct
`INT 0x80` compatibility path, so this fix has to be number-independent.
Decision rule: a `CALLOTHER` whose only input is the user-op
index, with no output, whose index is one the architecture resolved for the name
`syscall` into the ArchSeam (`architecture.rs`, alongside `simd_shuffle_userops`,
because the boundary `ArchContext` carries no userop table), is the instruction.
It is rewritten in place — register reads inserted after the index, `RAX`
installed as the output — which is why the pass sits in the once-per-function
block beside `ActionLinuxSyscall`: like it, the pattern is read off the raw
p-code, and adding a register read or write is only legal before heritage builds
SSA. `RCX` and `R11` are already written by the SLEIGH constructor and are left
alone, and a user-op a compiler spec has specialized with its own
`<callotherfixup>` carries an injection id and is dropped at seam-resolution
time, so a spec-declared model always wins.

A successful rewrite also marks the op with `kuna_x64syscall` in
`substrate/op.rs (pcodeop_addlflags)`. The mark survives dead-code removal of
an unused RAX output; a late memory fence must still recognize a system call
whose result the function ignores. `kuna_x64syscall.rs (guard_memory)` adds
unknown effects on writable default-data and stack ranges during chapter 03's
heritage, preserving a global store that the kernel reads before the function
overwrites it. Read-only ranges, register storage and unique temporaries are
excluded. Only marked, recognized, uninjected calls under `on` or `abi` act;
the memory model additionally requires the exact GCC AMD64 target, the live
ordinary `__stdcall` SysV model with eight-byte extra-pop, and its real negative,
byte-addressed eight-byte stack based on `RSP`. `architecture.rs (build_arch_handle)`
passes the exact-target fact through `ArchContext`, and
`kuna_x64syscall.rs (memory_abi_supported)` checks the selected function and
evaluation models after prototype setup. Windows targets and MSABI evaluation
or function models retain the existing register-only syscall rendering: the
emitter cannot yet express their unnamed incoming-stack addresses. The mark
alone therefore never admits a memory effect or an ordering fence. `off`
retains its model, and image/preset decisions and ABI argument recovery remain
as described below. Chapter 06 uses the same admitted set to keep saved loads
before the instruction. For a pipe read replacing 3 with 100,
`v = *p; syscall; return v * 5 + *p` returns 115 rather than 600.

Which argument registers are read is the one judgement in the pass, and with a
runtime number nothing can settle it, so the option carries both answers. Under
`on` an argument register is taken only where a bounded backward walk of the
`CALLOTHER`'s own basic block finds an op writing it before the instruction —
declining at the first call or branch, at the top of the block and at a 64-op
budget, and counting any overlapping output, since a 32-bit `MOV ESI` sets up
`RSI` just as a 64-bit one does. Every read it adds is therefore of a value the
function demonstrably places there, and no undefined register is ever introduced;
the cost is that a wrapper whose setup sits in a predecessor block keeps the old
rendering for that argument. Under `abi` all six are taken unconditionally, which
is what the kernel contract permits the callee to read and is the answer for a
multi-block wrapper, at the price that a register the function never writes reads
as an undefined input and can add a parameter the source has not got. `RAX` is
read and written under both: the number is in it by definition, and the output is
the half that retires the false return. Inert on every language but x86-64 —
`RAX` and all six argument registers must resolve at eight bytes and the default
code space must be eight bytes wide — and on any function with no `SYSCALL`.
Exercised by `tests/stages/kuna-x64syscall.xml`, whose functions include the
register witness, a no-`SYSCALL` control, a split-block wrapper that separates
`on` from `abi`, and a saved pointer value across a buffer-writing system call.
`decompiler/crates/kuna-cli/tests/x64_syscall_memory.rs` compares native code
with emitted C using actual Linux pipes, including kernel-observed stores and
returned byte counts followed by a buffer read. Chapter 06 owns the shared
call-result ordering checks for recognized system calls. Its Windows/MSABI
controls compare prior output across default, aggressive, `on`, `abi` and `off`
and compile the enabled output with GCC and Clang; an ordinary SysV metadata
store remains preserved.

**(kuna) The system call of ARM, AArch64, RISC-V, MIPS and PowerPC —
`option syscallregs`, default `auto`,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_syscallregs.rs
(ActionSyscallRegs)`.** `svc` (ARM and AArch64), `ecall` (RISC-V), `syscall`
(MIPS) and `sc` (PowerPC) lift to a `CALLOTHER` with no register inputs and no
output, so the same two halves of damage follow as for x86-64. The Linux and BSD
kernels these instructions trap into return a result in a register (`r0`, `x0`,
`a0`, `v0`, `r3`), and kuna, told that nothing changes, hands later readers the
value the function put there to set the call up: a wrapper that swaps its
arguments into `r0`/`r1` returns them as a register pair, a MIPS wrapper returns
the syscall number it loaded into `v0`, and a test of the result tests the
argument instead.

Not every handler returns a result. A bare-metal RTOS uses the same instruction
for a context switch or a privilege change and preserves every register, and its
compiler keeps live values in the result register across it: FreeRTOS's Cortex-M
`xPortRaisePrivilege` sets `r0 = 0`, issues `svc 2` and returns that `r0`. So the
value decides where the pass acts. `on` acts on any image. `auto`, the default,
acts only when the loader identified the image as a program for an operating
system's user space: `load file` records
`decompiler/crates/kuna-analysis/src/loader/format/elf_userland.rs
(is_os_userland_image)` on the Architecture, which answers yes for an ELF with an
`EI_OSABI` of NetBSD, GNU/Linux, FreeBSD or OpenBSD, a `PT_INTERP` segment, a
`PT_DYNAMIC` segment holding `DT_NEEDED` or `DT_SONAME`, or a type-1 ABI note of
the `GNU`, `FreeBSD`, `NetBSD`, `OpenBSD` or `Android` owner (in a segment or, for
a relocatable object, a section). Firmware carries none of these, and neither do
a statically linked musl or uClibc program, a relocatable object or a raw image,
so those keep the vendored model unless `on` is set. The XML bootstrap never
sets the fact, which keeps `auto` inert on the datatest corpus, and the Ghidra
front-end, which does not load the file itself, never sets it either.

The pass runs right after `ActionX64Syscall` for the same reasons. The language
id's processor field picks the family, and the family's user-op
(`software_interrupt`, `CallSupervisor`, `ecall`, or `syscall` on MIPS and
PowerPC) is resolved to its index at seam time, leaving out one a compiler spec
has specialized with a `<callotherfixup>`. A matching `CALLOTHER` (the index, at
most the instruction's immediate, no output) is rewritten in place. It writes the
result register. After its existing inputs it reads the number register (`r7`
on ARM, `x8` on AArch64, `a7` on RISC-V, `v0` on MIPS, `r0` on PowerPC) and then
the argument registers in order (`r0`–`r6`, `x0`–`x7`, `a0`–`a6`, `a0`–`a3`
plus `t0, t1` for the 64-bit MIPS ABIs, `r3`–`r8`), each only while the function
writes it on every path to the instruction with no call between the write and
the instruction. The first argument register that fails ends the list, and a
number register that fails empties it. A printed argument is therefore always in
its own position, and every read is of a value the function placed there, so no
undefined register becomes a parameter. The must-define test is a dataflow over
the raw blocks that reach the instruction: a block decides for itself when it
writes the register or makes a call, otherwise it takes the conjunction of its
predecessors, and the entry decides no. Every block starts at yes and only
falls, so a loop is decided by the paths into it, and more than 256 blocks
answers no. Another system call writes the result register, and on MIPS and
PowerPC its error flag (below) as a value the function did not set, so a flag
left by an earlier system call is not an argument the function wrote.

The register pair goes away as a consequence. The low half is now the call's
output, and the high half is an argument the call reads. Return recovery's
`only_op_use` treats a rewritten system call as a call site
([04 — Calls and prototypes](04-calls-and-prototypes.md)): a value it reads as an
argument is not also a returned half, even when the function throws the result
away and the kernel-preserved argument register still reaches the `RETURN`. It
stays free to be the next call's argument.

MIPS and PowerPC kernels also report a failure outside the result: MIPS sets
`a3` to 1 (0 on success) and PowerPC sets the summary-overflow bit of `cr0`, and
the C library tests it right after the instruction (`movz` or `bnez` on `a3`;
`bns`, or `mfcr` and a mask). So on those two families the rewrite also inserts,
right after the system call, `a3 = syscall_error()` or `cr0 = syscall_error()`
(`kuna_syscallregs.rs (define_error_flag)`): a `CALLOTHER` of the built-in user
op `BUILTIN_SYSCALL_ERROR` (`decompiler/crates/kuna-decomp/src/p2_lift/userop.rs`)
whose only input is that user-op id, with its call flag cleared. It is an
ordinary write placed before heritage, so heritage treats it like any other
register write (an `INDIRECT` there would not work, see below), and with no
side effect dead-code removal drops it wherever nothing reads the register. A
copy made when a block is duplicated (`funcdata_block.rs
(CloneBlockOps::build_op_clone)`, `funcdata_op.rs (Funcdata::clone_op)`) clears
the call flag that setting its opcode restores, so a copy dies the same way.
The test after the call then
reads the kernel's flag. Before, it read the function's entry `a3`, which became
a phantom fourth parameter, or a `cr0` nothing set, printed as an uninitialized
local; where the function had itself loaded `a3` as the fourth system-call
argument, the test even folded to a constant, and glibc's MIPS `lutimes` always
returned -1. The whole `cr0` field takes the opaque value: the Linux system-call
ABI lists `cr0` as volatile across `sc`, its summary-overflow bit being the error
condition, so code after the call cannot rely on its other bits.

Three later consumers keep the flag tied to its own call. Every flag has the
same input, the user-op id, but not the same value, so the test of whether two
values are the same (`expression.rs (functional_equality_level)`) answers no for
it, as it does for a call: `(e1 | e2) != 0` over two calls' flags is not folded
to one of them, and the flags of two branches are not merged into a new
`syscall_error()` after the join, which as a new op would also have regained the
call flag and printed as a bare statement. Chapter 04's
`AncestorRealistic` treats the flag reaching a later call's killed-by-call
argument register like a value carried through a call, so it is not that call's
argument. Chapter 06's implied-variable check treats its definition like a
call's output: when its range crosses a call or another system call it is
printed at its definition, so a `syscall_error()` never appears after a later
system call it does not belong to.

On MIPS the phantom `a3` had also pulled a wrapper's real parameters in with
it: parameter recovery fills the positions before the last input it finds, so a
`read` wrapper that hands its three parameters to the kernel in place printed
`(a0,a1,a2,a3)` although the call read none of them, and without the phantom it
printed `(void)`. So a MIPS system call goes on reading argument registers,
written or not, up to as many as the kernel's entry point for its number takes
(`kuna_syscallregs.rs (mips_floor)`), each one only while, on every path to the
instruction, it holds the function's incoming value with no call on the path or
a value the function wrote after the path's last call
(`kuna_syscallregs.rs (reaches_without_call)`). The o32 ABI does not preserve
`a0`..`a3` across a call, while kuna's call model carries them through it, so a
register that crossed a call would print the value from before the call:
`foo(1,2,3,4)` followed by a `reboot` that sets `a0`..`a2` printed the 4 set up
for `foo` as reboot's fourth argument. The first register that fails ends the
list, which then reads exactly what the written-registers rule reads. The
number is the constant that every write of `v0` reaching the instruction, with
no call in between, writes
(`kuna_syscallregs.rs (constant_at)`). The count comes from one table sorted by
number (`kuna_syscallregs/mips_args.rs`), since the three ABIs number their
calls in disjoint ranges (o32 from 4000, n64 from 5000, n32 from 6000). It is
built from the kernel's own `syscall_o32.tbl`, `syscall_n64.tbl` and
`syscall_n32.tbl` and the parameter lists of the entry points they name, an o32
64-bit parameter taking an even-aligned register pair; o32 reads at most four
registers and n32/n64 six. These are the kernel's counts, not the documented
wrappers': `faccessat` takes three registers, `ppoll` one more than its
wrapper. A number the table does not know, one computed at run time as in the
C library's `syscall` dispatcher, reads all of `a0`..`a3`: such a function
hands its own `a3` to the kernel, and taking fewer would drop a real parameter.
Where it does not, its flag test still reads as a fourth parameter, as it did
before. A call that sets up fewer registers than the kernel's entry takes, with
no call before it, shows the rest as the function's parameters, since the
kernel does read them: a `write` that sets `a0` and `a1` also passes the `a2`
its caller left. PowerPC keeps the written-registers rule: its flag is not an
argument register, so no phantom pulled parameters in there.

The same policy gives the recognized system call unknown effects on writable
memory. `kuna_syscallregs.rs (guard_memory)`, called by chapter 03's
`Heritage::guard`, places an `INDIRECT` on every new writable range in the
default data space or stack space, with address-tied outputs forced as for an
ordinary call. It runs during heritage rather than inserting markers before
heritage, which would falsely make the range look previously processed. A
store before `read(fd, &sink, 4)` remains observable to the kernel, and a load
after it reads the global buffer instead of the earlier stored value: `sink =
v; svc; return v * 5 + sink` no longer folds to `return v * 6` (GH-856).
Registers, unique temporaries, read-only ranges, unrelated user ops, and
compiler-spec injected system calls keep their existing effects. `off`, and
`auto` on an unclassified image, retain the original memory model too.

What it does not model. Outside MIPS, arguments the function hands the kernel
untouched are not read, since nothing says how many of them the kernel reads,
and taking all of them would give a zero-argument call phantom parameters; the list stops at
the first of them, so a later argument the function does write is not shown
either, and a pass-through wrapper prints its call with the number alone. When
that leaves a written register out, return recovery can still take it as the
high half of a returned pair, as the vendored model does. The MIPS `v1` that a
few calls return a second value in keeps its pre-call value, and the o32
arguments past `a3`, which the kernel reads from the stack, are not read. An
`INDIRECT` creation was tried for the error flag first and rejected: `Heritage::collect`
reads a marker op already in a range as evidence of an earlier heritage pass and
clears the range's new-addresses property, which turns off the call, store and
return guards for that register. On MIPS, every call in a function with a
`syscall` then lost its `a3` argument. An image whose handler preserves `a3` or
`cr0` under `on` reads the opaque flag where it kept its own value, the same
caveat as for the result register.
`option syscallregs off` restores the vendored zero-effect `CALLOTHER`.

Exercised by `tests/stages/kuna-syscallregs-arm.xml`, `-aarch64.xml`,
`-riscv.xml`, `-mips.xml` and `-ppc.xml`, each with the pair or number witness
under `on`, a use of the result after the call, a barrier `CALLOTHER` as the
control, and a pass under the default `auto` that keeps the vendored model on a
byte chunk. The ARM test adds a call whose result is discarded, a call followed
by a use of the kept `r1`, and a call that writes `r1` but not `r0`; the RISC-V
test adds a loop that passes `a1`/`a2` through and keeps scratch values in
`a3`/`a4`, none of which takes an argument position.
`tests/stages/kuna-syscallregs-mips-a3.xml` (a clang `movz` and a gcc branch on
`a3`, the latter followed by a call while `a3` still holds the flag) and
`-ppc-cr0.xml` (an `mfcr` and a `bns` test, and a compare of the result as the
control) check the error flag under `on` and the phantom parameter or the
uninitialized `cr0` under `off`. The MIPS test adds a test of two calls' flags
(`e1 | e2`), a `read` wrapper that hands its three parameters over in place, and
a `reboot` after a call whose `a3` is not read;
the PowerPC test adds a flag that each branch sets and that is saved across a
call after the join. In `-mips.xml`, `number` makes a `write` (4004) with two
registers set, so it also passes the kernel the `a2` its caller left.
`tests/stages/kuna-syscallregs-cortexm.xml` is the bare-metal control: FreeRTOS's
`xPortRaisePrivilege` keeps its returned `r0` under `auto` and `off`.
`decompiler/crates/kuna-cli/tests/syscall_regs_cli.rs` loads the ARM witness as
an object with and without a GNU ABI-tag note: the note turns the default on.

**(kuna) Overlapping branch target — `option overlapbranch`, default on
(DIV-106), `decompiler/crates/kuna-decomp/src/p2_lift/kuna_overlapbranch.rs
(kuna_overlaps_pending_branch)`.** A conditional branch pushes both successors and
the follower pops the fall-through first, so the fall-through instruction is
decoded before the branch target is ever looked at. The x86 anti-disassembly
overlap exploits exactly that ordering: a `75 01` short JNZ hops over a junk `e8`
lead byte, so the fall-through decodes as one long bogus `CALL` that *swallows*
the branch target and desynchronises everything downstream — an out-of-image
callee, stores through never-assigned pointers, and invented `dat_` globals, all
of them artefacts of operand bytes read as opcodes. `FlowInfo::set_fallthru_bound`
notices the clash only afterwards, in `reinterpreted`, by which time the losing
stream and its successors are already built. Decision rule: the instruction just
decoded is the fall-through of the previous instruction's conditional branch, and
that branch's own target lies **strictly inside** its encoding (`curaddr < target
< curaddr + step`). Both ends are strict — `target == curaddr` is a branch to its
own fall-through and `target == curaddr + step` is a branch over one instruction,
both ordinary compiler output. **One legitimate overlap is excluded first**
(`kuna_streams_reconverge`): glibc's compiler-generated conditional-`LOCK`
idiom (`JE` over a `LOCK` prefix byte, e.g. `malloc_consolidate` in a static
binary) is the same instruction with its prefix taken or skipped, so the two
decodes END AT THE SAME ADDRESS and both streams are real — truncating the
fall-through there would delete an atomic store on a live path. The branch
target's own instruction length is therefore decoded and the rule declines
whenever `target + target_len == curaddr + step`, and likewise whenever the
target does not decode at all (following it would gain nothing over the decode
that did work). The test is architecture-neutral — no prefix-byte table — and
runs only after the strict-interior test has already matched, which it never
does in ordinary code. Ownership policy: **the branch target wins**,
because a branch target is an address the program *encodes* while a fall-through
is only ever inferred from the previous instruction's length, and because two real
instruction starts cannot sit at `next` and strictly inside `next` — whenever the
rule fires at least one of the two decodes is already wrong. The loser is
truncated in place, in `flow.rs (FlowInfo::process_instruction)` right after the
decode: the ops that decode just emitted are dropped (`delete_remaining_ops`), an
artificial RETURN marked `badinstruction` is planted at the loser's own address,
its recorded size is set to 1, and an `overlapbranch` warning makes the truncation
attributable. The conditional stays a conditional and its fall-through edge stays
in the graph — the edge simply ends in a halt — and the pending target is then
decoded on its own boundary by the ordinary `addrlist` walk. The halt is marked
`badinstruction` rather than `noreturn` because a `noreturn` halt is folded into an
empty `if (cond) { }` by `kuna_ifnoexit`, which reads as though the fall-through
continues. Nothing already committed to is deleted or re-anchored: the loser is
the instruction *currently* being decoded and the winner is still pending, which
is what keeps this out of the "repair the flow graph afterwards" class of change.

**(kuna) Stack-probe loops — always on (DIV-3),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_stackprobeloop.rs
(RuleStackProbeLoop)` (from Ghidra issues GH-8017/6858).** gcc's
stack-clash/`-fstack-check` prologue probes a large frame one page at a time,
leaving the post-loop stack pointer as a self-referential phi
(`PHI = PHI - page`) the spacebase tracker cannot resolve — every post-loop
local renders as `&pxVar[-0x1000]` noise and argument stores at unmatched
offsets vanish from calls. The rule (it runs in the simplification pools but is
stack-pointer normalization, so it is specified here) matches the exact shape —
a two-input stack-pointer `MULTIEQUAL` whose back edge subtracts the page
constant and whose loop exit compares against a stack-relative limit — and
rewrites the phi to the value the exit comparison pins:
`INT_ADD(SP_in, limit_const - page)`. Inert on functions without a probe loop.

**(kuna) V850 indirect branch — `option v850indirectbranch`, default on, V850-gated,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_v850indbranch.rs
(kuna_is_v850_indirect_jmp)` (from Ghidra issue GH-8817).** The V850 SLEIGH
spec lifts `jmp [reg]` to a CALLIND, so a compiler switch dispatch never
reaches jump-table recovery (which is gated on BRANCHIND). When on, a CALLIND
through a named non-PC hardware register is reclassified to BRANCHIND at the
top of `xref_control_flow`. Gated on the V850 language id
(`kuna_v850indbranch.rs (applies)`), because the same pattern is a genuine
computed call on other architectures. The register name is resolved
through the translator-neutral `RegisterLookup::get_register_name` surface:
standalone runs read SLEIGH's local register table, while Ghidra mode uses its
existing `getRegisterName` host callback. The shared flow predicate must not
downcast through `EngineTranslate::as_sleigh`, because Ghidra deliberately has
no standalone SLEIGH engine. The backend-boundary failure and regression drive
are recorded in
[`docs/features/ghidra-v850-register-lookup/analysis.md`](../features/ghidra-v850-register-lookup/analysis.md).

**(kuna) Computed return-register jumps — `option returnbranch`, default on,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_returnbranch.rs (computed_target)`.**
A SLEIGH spec marks a jump through the return register as RETURN whatever the
register holds, so MIPS code that loads a constant code address into `$ra` and
executes `jr $ra` ended the function there and dropped what it reached. At the
same point in `xref_control_flow`, a RETURN whose target a bounded
straight-line prefix from the function entry proves constant is reclassified
to BRANCHIND, unless the proven target is zero: `move ra, zero` marks the end
of a backtrace, and a function start that discovery placed on such a delay
slot (u-boot's `relocate_code` jumps to `board_init_r` with it) would otherwise
turn the next function's real return into a jump to address zero. The prefix
starts with the tracked context values, never counts
the incoming return address as known, evaluates at most 256 raw operations in
emitted p-code order (so delay-slot writes after the target is captured do not
change it) and stops at any call, branch or unknown user operation. A write
whose value is not proven invalidates the storage it overlaps, a store forgets
every value in the space it writes, and a read of part of a known register
takes the bytes it names in the space's byte order. Decoded instructions that
emitted no p-code at all may precede the prefix, since they cannot have changed
anything; a MIPS `nop` is one, and demanding an operation at the entry address
itself rejected the proof outright. A mode marker that selects the ordinary ISA
does not stop the prefix. That marker is recognized by the user-op name the
language declares, and the incoming return storage is the cspec's return
address or a register the language names `ra` when the cspec names none — as
the Octeon specs do. Neither consults the architecture id, which the Ghidra
front end spells as a session number, so both front ends decide alike.
`Prefix` is the one evaluator for such bounded target proofs. Only the flow
kind changes: jump recovery must still prove the destination. It inherits one
limitation it shares with every architecture's register jump, rather than
introducing it — a recovered single-entry table whose register is redefined on
a back edge found after recovery is not staged again, so that later transfer is
missing from the output, exactly as it is for an x86-64 `jmp *%rax` of the same
shape. A flow override at the return keeps its classification, and off keeps
the instruction's original flow kind in this pass. The decompiler leaves
PPC32 returns through LR to the PPC32 classifier, which follows additional
paths to the same transfer and distinguishes local jumps from returns.

**(kuna) Re-entered indirect dispatches — `option constselectjump`, default
`reentry`, `decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (generate_ops_with_jumptables)`.**
A dispatcher loop jumps through one register, and each step's code loads the
next step's address and jumps back. Flow recovers the dispatch's first target
before that code is decoded, so upstream keeps a one-entry table and drops every
later step. Under `reentry` (and `on`), a recovered in-bounds, non-override
single-target table is provisional. A multi-target dispatch is also provisional
when the jump forwards its target operand directly or through the transfer
instruction's copies and alignment mask. For a table that reads its destinations
from memory, an edge into the dispatch block can bypass the incoming range
check, change the table base, or skip the load entirely. Flow compares the
actual jump operand against its known destinations on these paths. It can
also follow a local target supplied by the edge, including a target read
from a proven constant address in immutable memory. For an edge through the
load, flow checks whether a recovered case can reach its source. An acyclic
edge from a sibling switch can share the guarded table without re-entering it.
If a conditional re-entry repeats the range check, the finished flow graph
can retain the table. Each incoming selector must have a proved range, and
every value must read the original rows and reach a known destination.
Before any of that, `decompiler/crates/kuna-decomp/src/p2_lift/kuna_returnbranch.rs (classify_indexed_edge)`
replays the edge: the run from its block, after any call on it, then the
suffix, reading immutable rows from the image.
- If the replay proves nothing, it enumerates a bounded operation on the
  index side of the row load: an AND with a mask below 1024 (only values
  inside the mask), or a one-byte load or zero extension. Up to three such
  operations are tried, nearest the jump first; one whose values disagree
  passes to the next.
- A conditional edge keeps only the values that take it.
- When every value reads a recovered row and reaches a recovered destination,
  the edge is part of the table, and the switch stays closed. Examples are a
  bytecode loop that fetches and masks its next opcode, a `goto` back to the
  dispatch with a re-masked or constant index, and a guard the edge
  re-evaluates.
- When a replay's row load, the load nearest the jump on the target's
  dependencies, reads outside the rows, or the replay proves a target no row
  supplies, the dispatch is opened. An example is a case that loads a new
  table base. Other loads on the way are data, such as a bytecode fetch
  through a pointer a case set to a constant address, or a global state
  variable. They never open the dispatch; one outside the memory recovery
  reached leaves the replay unproved. An enumerated operation opens it only
  when every value it can carry escapes: a mask wider than the table, or a
  zero the code cannot produce, may be unreachable.
- When the replay cannot tell, an edge through the load keeps the recovered
  table, as upstream does. Examples are a base or index register set outside
  the run.
- A row whose target lies inside its own dispatch suffix is the table itself.
- A table that reads its destinations from memory is provisional only when it
  has one target. A single-target table re-entered before its load, such as by
  a jump back to its range check, is staged again.
After each round of table following,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_indirectreturn.rs (reentry_edges)`
collects the new direct branches and fallthroughs into previously decoded
instructions, reading only the dead list's tail: flow appends what it
generates and moves injected or inlined sequences only next to other new
operations. A recovered table destination that is already decoded is an edge
as well, since following it creates no operations. Flow records each edge from
its first discovery, including the original singleton. A re-entered table is
followed again on every round, so its transfer/destination pairs are followed
once each; other tables keep upstream's re-following, which on x86-64 gnulib
`quotearg_buffer_restyled` already shapes the output.

`decompiler/crates/kuna-decomp/src/p2_lift/kuna_indirectreturn.rs (reaching_edges)`
keeps, for each provisional dispatch, only the new edges whose destination
reaches it over raw flow: fallthroughs, direct targets, every operation of an
instruction with an internal relative branch, and recovered table targets. An
edge elsewhere cannot bring the dispatch another value, so it costs that
dispatch nothing. A round's walks visit at most 2^20 operations; past that,
every dispatch counts as reached. When every reaching edge lands on the
dispatch instruction itself,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_returnbranch.rs (target_on_edge)`
runs the edge's block and the dispatch instruction's own operations through
the same `Prefix` evaluator as the entry proof, and a proven local constant
extends the table without another partial decompile. Selectors are in addressable
units. Flow scales them by the code-space word size and applies function-pointer
alignment before checking locality and mapping. A basic singleton retains the
emulated branch operand. Local extension keeps that operand and each arriving
selector for case labels, including distinct values with the same byte address.
When the original operands are unavailable and conversion can lose bits, flow
requests SSA recovery. Any other reaching edge
requests a full recovery once the locally proved frontier drains. At most 128
such retries run per flow. A successful retry must account for the local
targets already followed. If it omits one, the union of the known targets
stays reachable. A failed re-entry retry adopts a validated multistage hint
instead when the hint covers the restored singleton. With `off`, flow skips discovery of additional local
targets for a register dispatcher. In all three modes, an indexed bypass uses
the computed address and can reveal a local case outside the original range.

When recovery fails, is disabled, or exhausts its retries, flow keeps the
unresolved dispatch until table following finishes. At the original jump it
captures the computed operand once, after the instruction's side effects.
It branches directly to each distinct known destination on equality and
uses the ordinary indirect tail call and return for the remaining values.
These operations share the jump instruction's address and require no unused
instruction address for the call. An explicit table override retains its
declared targets.

For a transfer that may also return, the first SSA pass identifies the incoming
return register or an entry-block load of the return at the initial stack
pointer before any possible memory overwrite. A store to a proven disjoint
entry-stack byte range preserves the saved return; an unknown pointer or even
a partial overlap ends the proof. It follows the selector
through copies, identity operations, merges and the transfer's own alignment
mask. An incoming return address takes a separate conditional return. A
parallel merge carries that decision and a defined selector on each edge,
so a callback may use any address value and other uses of the original
selector keep their definitions. Each SSA operand and edge in this walk is
visited a bounded number of times, including loop-carried merges.

A re-entered dispatch can also receive the caller's return address, and not
always last: an early exit can reach it before the later steps are decoded.
For such a retry the select model accepts values that are local constants or
the incoming return, through the transfer's own mask, with its walk bounded by
the table ceiling. The return becomes the table's last, unlabelled address: a
synthetic RETURN that `FlowInfo::kuna_return_stub` plants one byte past the
jump, where no instruction is decoded, and that the table marks as its default
case. If an instruction is already decoded there, the return destination is
handled by the conditional return of an open dispatch. Whatever the dispatcher block does, including a
delay-slot update, runs before that return exactly as it does before each case.
Out-of-bounds or unmapped destinations retain one placeholder and do not make a
singleton table provisional. The original transfer's mask is recorded from raw
storage before SSA can combine it with other operations.

`decompiler/crates/kuna-decomp/src/p2_lift/kuna_indirectreturn.rs (normalize_return_selector)`
checks a bounded COPY/PHI/low-pointer projection of known destinations and the
incoming return token. All constant targets must already be represented.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_returnselector.rs (ActionReturnSelector)`
then clones only this selector expression, replacing the caller-return input in
the clone with a representable sentinel distinct from every real target. Labels
and guards are recovered first. Other readers of the original values are
unchanged, and dead original selector operations are removed before
declarations. The synthetic default RETURN thus has a defined C selector,
including conditional and early returns. Every dispatcher operation remains;
unknown inputs, destructive masks, unsupported projections or an exhausted
finite encoding refuse normalization with a warning.

## 2.3 Jump tables & switch recovery

A switch exists in the output only if a BRANCHIND op carries a recovered
`decompiler/crates/kuna-decomp/src/p2_lift/jumptable.rs (JumpTable)` — a map
from index values to code targets, attached to the op, with per-target case
labels. Everything in this section exists to manufacture, verify, or rescue
that artifact; when all of it fails the BRANCHIND is demoted to a CALLIND and
the switch (and any loop containing it) is destroyed.

### Caller-stated destinations

An image-scoped `jumptable` assertion supplies the complete taken target set
of one machine instruction with a single BRANCHIND, including a classic PPC32
branch through LR that SLEIGH initially lifts as RETURN. An explicit site
bypasses the path-sensitive LR proof. Unstated sites retain normal return
classification and inferred destinations. Flow attaches the explicit
table at that operation before testing for tail calls or running speculative
jump-table recovery. It follows each distinct destination and preserves the
guard and any miss edge already present in the instruction or its predecessor.
The fixed model uses the branch's effective destination as the selector.
For a classic PowerPC branch through CTR or LR, flow explicitly clears the
two architecturally discarded bits before SSA. An image whose code relocates
at run time, or a branch whose target encoding is unresolved, cannot label a
switch on the live pointer, so the assertion is rejected when it is installed
and the site keeps ordinary recovery. Every bootstrap records whether code can
move; the architecture assumes it can until the loader proves a fixed
placement or the caller states the base of a raw or XML image. A branch input
computed by the address space's segment operation is rejected too: the C
prints it as the offset within its code segment, which a linear label cannot
match. Every computed branch of a 16-bit x86 language is rejected the same
way, because SLEIGH lifts some without the segment operation: a prefixed near
jump still adds CS, and a far jump drops the segment it loads. The walk back
from the branch input to the segment operation passes through copies,
extensions and truncations in the same instruction. A zero extension on that
walk, or a branch input narrower than the address, bounds every value the
jump can take, so a destination above that bound is rejected: a 32-bit
`jmp ax` never reaches 0x401003.
A destination that enters another function declared by the loader's
symbols or by the caller is a tail call, not a case, and is rejected as well.
A declared function holds the site when its known extent, the caller's or
else the symbol table's size, covers it; a size-less entry holds nothing. A
destination inside a holder's extent stays in it unless the caller declared
a function there and only the symbol table states the extent, because a
caller's declaration outranks the image's. The holder's own entry is a loop,
and a part split off it stays as well: the loader pairs `f.cold` and
`f.cold.N` with `f` by raw symbol name, since demangling gives a C++ part
its parent's name. Entries and extents are compared with any ARM or MIPS
ISA bit cleared. Discovery's own entries are not evidence, since it names
address-taken case blocks as functions. Directives that declare functions
apply before every `jumptable` in the same list, and a later console
declaration under which an installed destination would enter another
function is refused before it changes anything.
Its case values are the destination addresses in code-space addressable units.
The model has no table-index ordering, inferred default or guard to fold.
A fresh follow of the same image consults the same site map.

### The recovery stage: a reduced sub-decompilation at flow time

The BRANCHINDs parked on `tablelist` during op generation are recovered before
block building, in a loop that re-fills flow from each new table's targets
(`flow.rs (FlowInfo::generate_ops_with_jumptables)`). Each round of that loop
ends by draining the pending p-code injections (§2.1) — the newly reached blocks
queue their own, and an injected body can itself introduce indirect branches, so
the loop re-runs while `tablelist` is non-empty. The address computation
feeding a raw BRANCHIND is unusable as lifted — it must be simplified first, but
the function has no blocks or SSA yet. So each attempt runs as a **reduced-tree
sub-decompilation on a clone**
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs
(Funcdata::stage_jump_table)`, C++ `stageJumpTable`): the raw ops and existing
tables are cloned into a partial `Funcdata` (`"@@jumprecovery"`), its blocks are
built against the parent flow's `visited` snapshot, and the reduced
`"jumptable"` action set — heritage plus the simplification core, no
structuring — is run over it (`decompile_drive.rs (run_jumptable_pipeline)`).
The model is then recovered against the *partial*'s BRANCHIND and the finished
table is written back keyed to the real op. **One partial is built per
`recoverJumpTables` batch and shared by every table in it**
(`jtsharepartial`, default on): the C++ guards the clone plus the reduced
pipeline behind `if (!partial.isJumptableRecoveryOn())`, so upstream pays for the
sub-decompilation once per function however many BRANCHINDs it has, and kuna now
does the same. Recovery itself still runs per table against that shared partial,
and it mutates it (the emulation walks its ops), exactly as upstream's does.
Turning the option off restores kuna's older per-table clone, in which a later
table's fresh partial re-clones the siblings recovered before it; that is what
`unrolledguard` (below) needs to see, and it is the only reason the per-table
shape is still reachable. Sharing is worth about 16% of the wall time of a
two-table function, and on the interleaved shape `unrolledguard` was written for
it recovers the same tables without any tolerance rule, because the shared
partial's edge collection runs once while every sibling table is still empty.
(kuna) Under a per-function budget (`00-overview.md`, *The watchdog*) the loop is bounded in
time as well: `flow.rs (FlowInfo::recover_jump_tables)` asks the drive's
deadline before each table and after its attempt, and `jumptable.rs
(JumpTable::recover_model)` after the basic and the default-path model. A
table reached once the deadline has passed is not attempted — its BRANCHIND is
truncated like any unrecovered one, so the loop drains instead of staging more
sub-decompilations — and the budget error names the step and the indirect
jump's address. Without a budget each probe is one thread-local read.
Two pre-checks bound the attempt:
`funcdata_block.rs (Funcdata::early_jump_table_fail)` backtracks up to 8 ops
through value-preserving arithmetic looking for a computation the recovery can
never emulate -- but its only failing arm (the uninjected-CALLOTHER
classification) is a stubbed loss, so in live kuna the check always passes, and `funcdata_block.rs (Funcdata::test_for_return_address)`
recognizes a BRANCHIND whose input chains back to the saved return address —
that is a return, not a switch (`RecoveryMode::FailReturn`).

Failure demotes: `flow.rs (FlowInfo::truncate_indirect_jump)` rewrites the
BRANCHIND to a RETURN (`fail_return`, warning `"Treating indirect jump as
return"`) or to a CALLIND with an artificial RETURN after it (`fail_normal`,
which marks the call's `FuncCallSpecs` a bad jump table so the warning
`"Treating indirect jump as call"` is published only if that call survives
simplification, chapter 9; `fail_thunk` silently; a
CALLOTHER-computed target additionally marks the halt no-return) (unreachable today: nothing produces the CALLOTHER failure, see above). This is the
failure mode every rescue below is fighting for: one unbounded table turns a
switch into an opaque computed call.

(kuna) A panic in the sub-decompilation is not one of these failures.
`decompile_drive.rs (run_jumptable_pipeline)` catches it so it cannot end the
batch, but it does not demote the table: the panic is the function's error,
worded as the main drive words its own (`decompile pipeline reached an
un-ported seam (LOSS-131) in jump-table recovery at <addr>: <panic>`), and the
flow's later tables are not attempted (`decompile_drive.rs
(follow_flow_on_fd)`). A budget already spent when the panic is caught is the
error instead, as in the main drive; within a drive, one spent while the rest
of the flow finishes does not replace the panic. An error the sub-decompilation
returns still demotes that one table, as upstream's `LowlevelError` does.
Demoting on a panic too printed the panic but left the function with C, its
table dropped and no error, so a `decompile-all` record could not tell a
function whose recovery crashed from one with an ordinary unrecoverable table.
For tests,
`KUNA_JUMPTABLE_FAULT=<entry>` (`kuna_jumptablefault.rs (check)`) panics the
recovery of the function at that entry.

### The JumpBasic model

The base recovery (`jumptable.rs (JumpBasicModel::recover_model_basic)`) is
Ghidra's JumpBasic: derive a *normalized switch variable* plus a *value range*
such that emulating the address computation for each in-range value enumerates
the case targets.

1. **Path meld.** Starting from the BRANCHIND input, walk the defining
   expressions backwards, depth-first, pruning at calls/phis/constant-free ops
   (`jumptable.rs (JumpBasic::find_determining_varnodes)`). The
   `jumptable.rs (PathMeld)` intersects all paths into the sequence of Varnodes
   *common to every path* — the candidates for the switch variable — ordered
   from the branch backwards.
2. **Guards.** `jumptable.rs (JumpBasicModel::analyze_guards)` walks up the
   CFG from the branch through at most 2 dominating CBRANCHes; each guard's
   branch condition is pulled back through at most 2 defining ops
   (`jumptable.rs (circlerange_pull_back)`, the op-coupled `CircleRange`
   pull-back, non-zero-mask-refined) into a `jumptable.rs (GuardRecord)`: a
   circular value range the guarded Varnode must lie in for control to reach
   the switch. A guard applies to a candidate if they are literally the same
   Varnode, quasi-copies of one base value, duplicate calculations, or loads of
   the same location (`jumptable.rs (GuardRecord::value_match)`). Two LOADs
   read the same location when their addresses are one Varnode or one base plus
   equal constants, or when the addresses are computed by the same pure ops
   from the same Varnodes and no STORE, CALL, CALLIND or CALLOTHER lies between
   the loads on a chain of single-predecessor blocks
   (`jumptable.rs (GuardRecord::no_write_between)`). gcc's compact selector
   `cmp byte [rax+rcx],N; ja; movzx edi,byte [rax+rcx]` guards one load and
   indexes the table with the other; without that match the byte's full 256
   rows were emulated and the next table's rows were read with this table's
   base, sending flow into instruction interiors (#1028).
   A logical right shift also matches a high-byte slice of the same SSA input
   (`kuna_highslice_guard.rs (matches)`). For an input of `N` bytes, shifting
   right by `8*k` produces exactly the unsigned value of `SUBPIECE(input,k)`
   when the slice has `N-k` bytes and the shift retains the input's width.
   Both offsets must be constant, `0 < k < N`, and `N <= 8`. This lets a
   32-bit bounds comparison constrain an AMD64 table index produced by a
   64-bit right shift. Arithmetic shifts, shorter interior slices, different
   SSA inputs and non-byte shifts do not establish this equality. Matching
   changes no guard condition: the existing circular-range intersection keeps
   its signed, unsigned or wrapping value set. `highsliceguard on|off` gates
   this exact value match; it does not infer equality from a cached non-zero
   mask. The option is off in every preset: enabled recovery added 10.8%
   median CPU time and 11.2% median wall time on the pinned upstream table
   case, exceeding the 5% default speed budget while preserving all 675
   original datatest assertions. An explicit `highsliceguard on` requests the
   additional recovery work.
3. **Range.** For each meld candidate, `jumptable.rs
   (JumpBasicModel::calc_range)` seeds a range from what the Varnode itself
   proves (a constant; a boolean output = {0,1}; an AND-mask bound + power-of-2
   stride from the non-zero mask) and intersects every matching guard range;
   ranges still larger than 0x10000 are assumed positive. After that existing
   domain narrowing, matching guards are intersected again by
   `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchguardrange.rs (intersect)`.
   Two circular guard ranges whose first intersection needed two intervals may
   now intersect as one interval. This retains both bounds of a guarded A32 `ADDPL pc,pc,index,lsl #2`
   table instead of dropping its branch bodies into an unresolved interior call.
   ARM's lifted PC+8 base, the predicate's fallthrough, and actual indirect calls
   retain their existing flow semantics.
   `find_smallest_normal` picks the candidate with the smallest reaching range
   as the normalized variable — refusing a 1-byte, 256-value candidate unless a
   table LOAD lies between it and the branch (a bare byte is not evidence of a
   switch). One special case: if the meld is a single read-only Varnode, the
   "switch" is a jump through a read-only pointer; its value is read from the
   load image and the table has one entry.
   If that normalized variable is itself the output of a byte-sized LOAD, a
   bounded common input farther down the meld may prove a smaller, exact output
   domain. Kuna emulates every input value through the path, with one total
   budget of 65,536 values across candidates (`jumptable.rs
   (MAX_SELECTOR_INPUTS)`, or `jumptablemax` when that is larger), and accepts that
   domain only when every direct or implicit load-image read is wholly covered,
   byte by byte, by global read-only and non-volatile properties. It then
   carries the resulting finite set through target recovery. An unbounded input,
   failed emulation, or any writable or unclassified read leaves the original
   selector range intact, so an image snapshot cannot stand in for mutable
   program state. The budget counts emulations, not table rows: a map is as long
   as the range of the index that reads it, which can pass `jumptablemax` while
   the map selects only a few rows. MSVC's byte map for a 1,477-value range in
   node.exe selects three; with the budget set to `jumptablemax` the selector kept
   all 256 values, map bytes were read as table rows, and flow left for the
   addresses they named. A candidate stops as soon as its values cover the
   selector's whole range, since it can no longer narrow it: a 65,536-entry
   map that names all 256 rows in its first 256 bytes costs 256 emulations.
   When no candidate proves a domain (the index takes more values than the
   budget, or the map is not read-only), the selector keeps its whole range,
   but the table still cannot run through the map: the map's bytes are
   selector values, not rows. `jumptable.rs
   (JumpBasicModel::end_table_at_selector_map)` finds the bytes the map
   occupies and ends the table at the first selector value whose row would be
   read from them. The map's extent comes from the nearest upstream index that
   a guard bounds to a range that does not wrap: the path is emulated at the
   range's two ends and the selector LOAD's addresses there are the map's
   first and last (`jumptable.rs (JumpBasicModel::selector_map_extent)`). Only
   addresses are used, never the map's values, so this needs no read-only
   proof. Each selector value is then emulated in order with its LOADs
   collected; the first one that reads a byte of the map ends the table, and
   the earlier values keep their rows. A table whose first row already lies
   in the map is left alone. When no guard bounds any upstream index, the
   map's extent is unknown but its start is not:
   `kuna_bytemaprows.rs (map_base)` takes the constants in the selector LOAD's
   address (their sum, when the rest of the address is one term), and the map
   runs up from there. A row read at or past that base is read from the map,
   as before, unless the compiler folded the index's normalization into the
   constant (`map - 2 + tag`, or gcc's `movzbl cls-97(%rdi)`), which puts the
   table's last real rows past the base. So a row there ends the table only
   when it lands outside the function's own code (between its entry and the
   next known entry, in its section, `kuna_bytemaprows.rs (own_code)`) and
   every byte it reads is a selector value below its own
   (`kuna_bytemaprows.rs (map_bytes)`), as each map byte names a row already
   kept. A real row that lands outside the function, such as a case gcc moves
   to the function's split-off `.cold` part below its entry, holds an address
   or an offset instead and is kept: with the destination test alone, gcc
   -O2's `switch (cls[c - 'a'])` with an unreachable default ended at its
   first cold case and lost the cases after it. A row that comes back below
   the base after one past it leaves the table alone. The cut also runs after
   a proven domain: an index whose range only its width bounds (a byte tag
   read straight from memory) reads a shorter map's following bytes as map
   values, and their rows lie in the map. Before this, a two-stage table whose
   bounds check the guard analysis did not find (in the stage fixture the
   check is repeated on both arms of two branches before the dispatch) kept
   all 256 values of the map byte. In a 34 MB image the rows read from the map
   named code all over it, mostly below the function where the run-on cut
   keeps them, and the flow decoded that code for up to 90 seconds, or until
   the budget stopped it (#1157). The `kuna-bytemap-noguard.xml` stage pins
   the plain base, the folded base, the byte tag and a folded table with a row
   in a split-off part. The `selector_domain.S` fixture places a three-row
   table directly before its byte map, as MSVC lays out its two-stage tables;
   with a 70,000-entry or writable map, rows 3 to 255 were read from the map
   and from the bytes after it, and flow left for the addresses they named.
   Only the selector's own map ends the table: a map placed before the table,
   another switch's map after it, or padding between table and map is still
   read as rows.
   **Stranded rows.** The smallest range can belong to a variable in front of
   a map: in `switch (map[mode])` one guard bounds `mode` and a second bounds
   `map[mode] - 8` to the table, and `mode`'s range is the smaller. A value of
   that variable whose map entry the second guard rejects never reaches the
   table, yet the model still gives it a row, read from wherever its
   out-of-range index points. `jumptable.rs
   (JumpBasicModel::skip_stranding_variable)` looks for such values whenever a
   guard's CBRANCH has no record that restricts the chosen variable
   (`jumptable.rs (JumpBasicModel::unbounded_guards)`). It emulates each
   value's path and evaluates those guards' varnodes from what the path
   computed (`decompiler/crates/kuna-decomp/src/p2_lift/kuna_emulatefunction.rs
   (EmulateFunction::evaluate_held)`: pure ops back to computed values and
   constants, a LOAD only through an address computed from them). A value
   outside a guard's range is not dispatched (`jumptable.rs
   (JumpBasicModel::row_dispatch)`). The table over the variable is wrong
   (`jumptable.rs (JumpBasicModel::rows_strand)`) when such a row has no
   destination at all, so the table cannot be built and the dispatch would
   print as a call. It is also wrong when the sanity check below cuts it at
   such a row while a later dispatched row reaches a destination no kept row
   reaches, so the bodies only the later values reach are lost, and when a
   kept row the code does not dispatch reaches a destination no dispatched
   row reaches. In those cases the normalized variable moves toward the
   branch, to the smallest range among the candidates in front of it. When
   none of them is bounded, a guard whose varnode holds the same value bounds
   one (`jumptable.rs (JumpBasicModel::bound_by_guard)`): GCC compares
   `map[mode]` in memory and reloads it to index the table, and the two loads
   read through equal addresses (`jumptable.rs (same_value)`). The new
   variable is kept only when every one of its values emulates and none
   strands, and, at the late check below, when it can label the flow-time
   rows. Otherwise the first choice stands. The table is then built over the
   map value and the switch is printed with the map values as its labels.
   Where the lost destination was the default block, the old table could
   still print correctly, but only when the guard's join followed the switch;
   GCC's x86-64 shape returns from the guard and lets the switch fall off the
   end of the function instead. The move stops, keeping the first choice and
   its stranded rows, where a narrow value reaches its sign bit. A 1- or
   2-byte variable can be printed as a signed `char` or `short`: a label
   like `0xf0` then never matches it, and arithmetic on it, such as
   `map[mode] + '\x88'`, is done after sign extension instead of in 8 bits.
   So no candidate is taken when a 1- or 2-byte common varnode between it and
   the first choice holds, for some value the code dispatches, a value with
   its sign bit set, or one the path did not compute (`jumptable.rs
   (JumpBasicModel::narrow_sign_values)`, from the first choice's emulated
   rows); nor when one of the candidate's labels does, on the candidate or a
   variable it extends or offsets by a constant, as the unnormalized switch
   variable below may be chosen (`jumptable.rs
   (JumpBasicModel::labels_reach_sign_bit)`, labels from `jumptable.rs
   (JumpBasicModel::backup_value)`). A byte map holding 0xf0 that the switch
   dispatches therefore keeps its table over `mode`. The rows this search
   emulates read the load image through its 512-byte staging window, and a
   read whose first byte is unmapped succeeds only inside that window, so a
   stray row past the image could read as zero or fail depending on the reads
   before it. The search saves the window first and puts it back when it is
   done (`LoadImage::read_window`, `LoadImage::restore_read_window`), so the
   table built afterwards reads exactly what it would have read without it.
4. **Accept or rescue.** If the chosen range exceeds `max_jumptable_size`
   (1024, `architecture.rs (reset_defaults_internal)`; settable per run as the
   catalogued `option jumptablemax <n>`: upstream's `OptionJumpTableMax`, parsed
   strictly by `Architecture::set_kuna_option`, so anything but a positive
   decimal count is refused; the analysis tier's switch-table read takes the
   same field, see chapter 01) and no guard of the switch bounds it (kuna:
   `JumpBasicModel::guard_bounds_table` accepts a range of at most 65536
   entries, narrower than the selector's width, when `analyze_guards`
   recorded a guard; upstream refuses every range over the cap), the four kuna bound
   extensions below get one chance each, in order; if none installs a bound the
   model is declined, model 2 is tried, and then recovery fails with
   `"Could not recover jumptable ... Too many branches"`
   (`jumptable.rs (JumpTable::recover_addresses)`). A guard-bounded table
   longer than the cap fails the same way after enumeration when its entries
   reach more than `max_jumptable_size` distinct addresses, so the cap still
   bounds the arms the structurer sees: clang lowers one sparse switch into
   range-checked tables of several thousand entries that reach a few hundred
   arms, while a switch with thousands of distinct arms stays a computed call.
   Such a table also fails when it admits more than four values per table slot
   (`GUARDED_VALUES_PER_SLOT`): the slots are the distinct entries its
   emulated values load (`JumpTable::read_slots`), or its distinct addresses
   when it loads none. A table indexed by the selector reads one slot per
   value, but gcc guards the original value and indexes with one derived from
   it (`if (x <= 0x28ff) goto tbl[x >> 8]`: 0x2900 values over 41 slots), and
   every value would print as its own `case` label. Tables of at most
   `max_jumptable_size` entries are not affected.
5. **Enumeration.** `jumptable.rs (JumpBasicModel::build_addresses_basic)`
   emulates the meld path once per in-range value on the one-path syntax-tree
   emulator (`decompiler/crates/kuna-decomp/src/p2_lift/kuna_emulatefunction.rs
   (EmulateFunction::emulate_path)`), masking each result by the architecture's
   function-pointer alignment; with `option jumpload` the table LOADs are also
   recorded as `jumptable.rs (LoadTable)` entries. A sanity pass
   (`jumptable.rs (JumpTable::sanity_check)`) truncates the table at the first
   null target or far target (> 0xffff from the first) with no loaded data
   behind it, rejects it outright if the *first* entry is bad, and classifies a
   1-entry table whose target is null or > 0xffff from the branch as a thunk
   (`"Likely thunk"`). A BRANCHIND sitting behind an already-collapsed constant
   guard is marked *partial* — recovered as far as flow allows, revisited by
   `jumptable.rs (JumpTable::recover_multistage)` (re-recover, restoring the
   saved model and addresses on failure).

   **Run-on rows (`kuna_switchrunon.rs`, always on).** A table whose model
   found no guard at all (`selectguards` empty) has as many rows as its
   selector's bits allow: 256 for a byte. That is how a compiler that knows
   the selector is in range lowers a switch, Rust matching on a `u8` enum
   parameter or C with an unreachable default, so the real table is the first
   few rows, and the rest are the next functions' tables, which the linker
   put right after it, read as offsets from this table's base. Flow would
   decode each of those destinations, then the tables of the functions it
   reached, and so on: serde-hkx's 1,312-byte 0x14000a040 matches on a
   4-variant enum and decoded 4,791 blocks of 64 other functions, 4.2 GB and
   no C in 300 s. The model's sanity check
   (`jumptable.rs (JumpBasicModel::own_rows)` over
   `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchrunon.rs (own_rows)`)
   reads each row's owner from the global symbol snapshot (the last known
   function entry at or before it, `context.rs
   (GlobalQuery::function_entry_at_or_before)`, together with the entries
   `lazyfuncs` left as names, so that option does not change the cut) and
   keeps only the leading rows the function owns when every later row is
   owned by another function or by none, those rows reach at least two
   different owners, and the first of them lands past the function's entry
   and inside the load-image section that holds the entry (`context.rs
   (ArchContext::in_section_of)`). The run-on rows are the next functions'
   tables, which lie after this one, so they run forward into neighbouring
   code. A case the compiler split off does not: gcc places a function's
   `.cold` block below every hot body, and BOLT moves cold and warm blocks
   to their own `.text.cold` and `.text.warm` sections, so a table whose
   first row out lands below the entry or in another section is a real
   case, not a run-on. That table is kept whole, and so is one that returns
   into its own function after leaving it, one whose outside rows all land
   in one place (a function start discovery put inside a body), a guarded
   table, and one whose first row is already outside. The rows cut are not dispatched
   (`jumptable.rs (JumpTable::cut_rows_dispatched)`), so the late label pass
   does not read them back. The function then decodes its own body only:
   0x14000a040 prints its four cases in 0.7 s.

   **The function's next table (`kuna_switchextent.rs`, `switchextent`,
   default on).** A table whose selector the compiler knows to be in range
   has no guard and a selector wider than a byte: Swift's `switch` over a
   multi-payload enum indexes a halfword offset table straight with the case
   `swift_getEnumCaseMultiPayload` returned, and clang does the same for a C
   `switch` whose `default` is `__builtin_unreachable()`. The range then
   exceeds `jumptablemax` before any row is read, the basic model declines,
   and the dispatch prints as a computed call that ends the function's flow:
   a 13 KB Swift copy helper decompiled to its first 500 lines. The entries
   of such a table are offsets and say nothing about where it ends; the
   table after it does. A function's jump tables are emitted together, back
   to back in one read-only section, so a table runs exactly to the lowest
   table of the same function above it. When a table's recovery fails
   outright (no model, or the basic model's normal failure) and the function
   has not been scanned yet, the flow decodes the function's extent once
   (`flow.rs (FlowInfo::recover_jump_tables)` over
   `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchextent.rs
   (function_tables)`: its entry to the next known function entry,
   `context.rs (ArchContext::function_entry_after)`, or a MiB), folds every
   register through the small lattice the dispatch shapes need (the newest
   16 values: past that the oldest is dropped, so a long run of constants
   early in a function does not hide its later tables) and names
   the table of each computed jump the fold proves reads one, sorted on the
   function (`Funcdata::kuna_extent_tables`, shared with the recovery
   partial). An instruction that branches inside its own p-code (AArch64
   `csel`/`csinc` lift to a conditional branch over one copy) joins two
   values, so the fold takes what it writes after the branch as unknown,
   not as its last copy: a dispatch that picks its index with a `csel`
   over constants and adds it to the table's address before the load
   otherwise reads as a load from one address, its table is never named,
   and the table before it runs on into it. With
   two or more tables named, the recovery runs once more: when the basic
   model finds the range unbounded and every other fallback
   declines, `jumptable.rs (JumpBasicModel::kuna_try_extent_bound_table)`
   takes the melded path's one LOAD, reads its address as a constant table
   plus an index scaled by the entry width (`kuna_switchextent.rs
   (table_read)`), and re-bounds the range to `[0, N)` on that index with
   `N` the entries that fit before the next table, at least two and at most
   `jumptablemax`, and only when the next table lies in the same load-image
   section (`context.rs (ArchContext::in_section_of)`), as the discovery
   Listing requires; the rows then pass the run-on cut above like any
   unguarded table's. A function whose extent names fewer than two tables,
   or a dispatch retried after an earlier recovery, is not re-run, so a
   recovery that fails for its own reasons costs one extent scan and no
   second pipeline. A function's last table has
   no such bound and is left as it was: an object the function merely reads
   may sit anywhere in the section, and a bound taken from one could run the
   table on into another function's, whose entries are plausible code
   addresses measured from the wrong base. The discovery Listing applies the
   same rule when it reads an AArch64 compact table with no range check
   (chapter 1, `kuna_a64switch.rs`).

   A Swift enum's table needs no neighbour: its count is in the binary.
   `swift_getEnumCaseMultiPayload(value, metadata)` returns a case of the
   enum `metadata` describes, and the enum's context descriptor states its
   payload cases (the low 24 bits of the word at offset 20) and its empty
   cases (offset 24); their sum is exactly the table's length, also for a
   function's last table. The `swiftmetadata` pass records each local enum's
   case count by its metadata accessor
   (`kuna-analysis/src/analyzers/swift/descriptors.rs`,
   `AnalysisOutput::swift_enum_cases`), which the engine hands to the
   architecture (`ArchContext::swift_enum_cases`). The extent scan then also
   follows calls (`kuna_switchextent.rs (enum_calls)`): an accessor's result
   register holds that enum's metadata, kept across later calls while it
   sits in a register the default prototype preserves; a call to
   `swift_getEnumCaseMultiPayload` whose second argument holds it returns a
   case, which stays a case through copies, widening and scaling; and a
   table indexed by one is recorded with the count
   (`ExtentTables::cases`). The re-bound takes that count before the next
   table's distance, and a function with such a table is re-run even when it
   names only one. A metadata the function does not get from a local
   accessor (a generic parameter, a value loaded from memory) gives no
   count, and the table falls back to its next table.

   A table that a mask bounds only to its selector's width is the other
   half of the same shape. A Swift enum's string switch masks the case
   with `and x8, x0, #0xff` and reads 256 halfword rows, and when the table
   is its function's last the rows past its own cases are the next
   functions' tables measured from the wrong base: they land all over the
   next functions and back inside this one, so the run-on cut, which keeps
   every row until the first that leaves the function, keeps them all and
   the 45-case switch printed 1,200 lines of phantom cases. When the run-on
   cut leaves an unguarded table whose rows leave the function,
   `jumptable.rs (JumpBasicModel::kuna_next_table_rows)` reads its table and
   stride as above and ends it at the lowest jump table above it in the same
   section, of this function or of the next ones, when that leaves at least
   two rows. The next functions' tables come from the flow: the sanity check
   inside the recovery partial records the table it wants
   (`Funcdata::kuna_later_wanted`) and fails, and
   `flow.rs (FlowInfo::recover_jump_tables)` decodes the extents after this
   function (`kuna_switchextent.rs (later_tables)`: function by function, at
   most 32, until one dispatches through a table above the one asked
   about), stores their tables on the function (`Funcdata::kuna_later_tables`)
   and runs the recovery once more. When no known function follows, the
   list is empty and the recovery still runs once more, so the table ends
   at the function's own next table or keeps its rows as before. The
   request can also come from the retry the function's own tables bound
   (a row of the bounded table lies in the next known function); the flow
   then answers it in a second round. Either way the request never leaves
   a table unrecovered. A table whose rows all stay
   inside the function costs nothing, and the decode runs only for a table
   already unguarded and leaving the function.

   **Guards that leave the top open (always on).**
   `jumptable.rs (JumpBasicModel::analyze_guards)` records the
   conditional branches on the path just before the dispatch as guards
   whether or not they test the selector, as upstream does; a guard only
   narrows the table when `kuna_switchguardrange.rs (intersect)` finds it
   value-matches the variable being sized. A Rust deserializer loop is the
   common case: `match self.next_key()? { ... }` calls `next_key`, compares
   the returned Result's tag (`cmp rcx,r13; jnz`) and then dispatches the
   byte key it holds through an unguarded table. The tag check is recorded,
   so a rule keyed on "no guard at all" leaves the 256-row table whole, and
   the rows past the real four reach the next functions' tables, whose own
   dispatches carry the same tag check: APoseFix.dll's 600-byte serde-hkx
   visitors decoded 6,200 to 23,000 instructions of 25 to 111 other
   functions, hit the 60 to 120 s budget at 0.5 to 2.5 GB (one reached
   11 GB), and never printed. Others first send one key back to the loop
   head (`cmp eax,1; je`). That guard does test the selector, but it only
   takes out a value: the range becomes 2..0xff and wraps to 0, 255 rows
   that run on just the same.

   A model-1 table also counts as unguarded
   (`jumptable.rs (JumpBasicModel::unguarded)`) when the variable it was
   sized from can still take the largest value its size and known-zero
   bits allow (`jumptable.rs (JumpBasicModel::width_range)`, the start of
   `calc_range`), so no recorded guard bounds it from above. The run-on
   conditions above then decide the cut, unchanged, with one addition for
   a range that wraps past its top: its rows for the values below the first
   one (case 0 above) come last in iteration order and would read as rows
   that return into the function. `jumptable.rs (JumpBasicModel::own_values)`
   reads such a table in value order instead, takes the leading values the
   function owns when the rest run on, and replaces the range with exactly
   those values (`JumpValuesRange` explicit values, which iterate in
   ascending order); `jumptable.rs (JumpTable::recover_addresses)` then
   builds and checks the table again from them, so the rows, their loads
   and the late label pass all follow the kept values. A table a guard
   bounds from above keeps its rows, and so does a model-2 table, whose
   default comes from a guard. The visitors then decode only their own
   bodies and print in about a second at 110 MB. Off, any recorded guard
   keeps the table whole.

**Model 2 — the default-path variant** (`jumptable.rs
(JumpBasicModel::recover_model2)`, C++ `JumpBasic2`). Some compilers merge the
out-of-range path back into the switch by loading a constant "default" target
into the same variable: the failed model-1 meld ends at a 2-input MULTIEQUAL,
one input a COPY of a constant. Model 2 re-runs the model-1 analysis restricted
to the non-constant path and iterates the range *plus* that one extra value
(`jumptable.rs (JumpValuesRangeDefault)`), so the default becomes an explicit
last entry; a dominance check (`check_normal_dominance`) decides whether the
normalization walk can proceed past the join.

**Model 3 — the constant destination set** (`kuna_constselectjump.rs
(JumpModelConstSelect)`, kuna, `option constselectjump`; `on` admits it for
every table, the default `reentry` only for the re-entry retry described
under re-entered indirect dispatches above). Both
models above are value-range models over one switch variable, and
`jumptable.rs (JumpBasic::isprune)` stops the backward walk at any marker op, so
a destination computed by a conditional move — `CMOVZ R11,R10; JMP R11` over two
`LEA`-loaded code addresses — leaves the MULTIEQUAL output as the normalized
variable with nothing to bound it. The destination set is not lost there, it is
simply never promoted into the CFG: every reaching definition is already a
literal address. When the model is admitted and both value-range models have
declined, `kuna_constselectjump.rs (kuna_collect_const_destinations)` walks the
MULTIEQUAL/COPY web behind the BRANCHIND input; if every reaching definition is
a constant, the set becomes a fixed address table whose case labels are the
raw branch inputs. The table holds their aligned byte destinations.
The walk admits only MULTIEQUAL and COPY and requires at least one MULTIEQUAL
and two distinct destinations, so it can never claim a shape either basic model
already handles. Every destination must also sit within `0xffff` of the branch —
the same intraprocedural-vs-thunk yardstick `sanity_check` uses above — so a
conditional *tail call* between two distant function entries keeps the upstream
`CALLIND` rendering rather than splicing both callee bodies into the caller.
When the model is not admitted the branch is truncated to a `CALLIND` carrying
`"Treating indirect jump as call"` and neither arm is ever decoded.

**What is deliberately absent.** The CALLOTHER-assisted `JumpAssisted` model
(the `jumpassist` user-op family) and the manual `JumpBasicOverride` model are
unported shells: `jumptable.rs (JumpTable::set_override)` and the
`<basicoverride>` arm of `jumptable.rs (JumpTable::decode)` return errors, and
`recover_model` walks only JumpBasic/JumpBasic2 and, when `option constselectjump` is `on` or the table is a re-entry retry, the constant-destination model above (Trivial exists only as the label-time fallback).

**Multistage recovery.** A flow-time table can come out with a single address
when the partial clone folds its index to a constant. One case is a stack slot
stored before a call, whose address is passed to that call and read back as the
switch index. The partial does not yet know the call's inputs, so it collapses
the INDIRECT the call casts over the slot and reads the stored value. As
upstream does at `matchModel` time, a table of one address whose late model has
more entries records a multistage hint for its jump and restarts the function
(`jumptable.rs (JumpTable::match_model)`). On the next flow,
`flow.rs (FlowInfo::check_multistage_jumptables)` queues the hinted table again
and recovers it through `jumptable.rs (JumpTable::recover_multistage)`. (kuna) The
second stage runs on the same kind of partial, so it can fold the index again.
The hint therefore also carries the targets the late model built
(`overrides.rs (Override::multistage_targets)`). An ordinary second stage with a singleton
adopts the guarded hint. A failed re-entry retry adopts it only if it covers the restored singleton (`jumptable.rs (JumpTable::kuna_adopt_multistage_targets)`),
so flow follows every case and the late check below labels them. Each jump is
restarted at most once. A jump is not restarted unless every value in the
late model's range passes the guards on its path
(`jumptable.rs (JumpBasicModel::values_pass_guards)`) and every target is
mapped and within the `0xffff` reach of the jump. A range wider than its guards,
as `switchguardbound` can recover under a lower-bound guard, would otherwise
turn rows the code never dispatches into cases. The restarting pass still
labels its table, without the model-drop warning, because it is the pass
printed when the drive's restart budget runs out. On that last pass
`decompile_drive.rs (run_pipeline)` keeps the analysis instead of re-following
flow, and adds `Exceeded maximum restarts with more pending` to the header.
This is a correctness repair, without an option: before it, such a switch kept
one case, and its other indexes fell through to the code after the switch.

### The late check: labels, normalization folding, guard folding

A table recovered mid-simplification may disagree with fully-simplified
dataflow, so the model is re-derived late, against the finished function, by
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionSwitchNorm)`: for each unlabelled table, `match_model` saves the
flow-time model and recovers a fresh instance (preferring a variable whose
range size matches the known table size). The fresh model must account for the
table's rows before its labels are used (`jumptable.rs
(JumpTable::choose_label_values)`). Each row keeps the normalized value the
flow-time model gave it; when every such value emulates through the fresh
model's path to that row's recorded destination, and no other value in the
fresh model's range reaches, through a table entry the flow-time model read, a
row's destination that the switch prints as a labelled case (`jumptable.rs
(JumpBasicModel::reproduces_rows)`), the labels come from the flow-time values
as they always have. The second half matters when the table repeats a
destination, as shared case bodies and holes sent to the default do: a mapped
byte can then agree with every index row through the repeat (the index 0 row
reads map byte 4, and table rows 0 and 4 hold the same target), while the map
byte 4 that the code actually dispatches on carries no label. A fresh-range
value outside the row values that reaches a row's destination is such an
unlabelled selector value unless the memory its emulation reads shows the code
never dispatches it (`jumptable.rs (LabelRows::may_be_dispatched)`). An
unlabelled value is printed under `default:`, so one whose destination is the
switch's default block, the block that most rows share when `switch_over`
runs, agrees with the labels (`jumptable.rs (JumpTable::default_addresses)`):
a plain `switch (map[mode])` whose last mode was cut from the rows still
dispatches it to the default. Labels that rely on this keep that default for
the rest of the run (`jumptable.rs (JumpTable::choose_label_values)`), and a
guard whose out-of-range target is any other block is left in place rather
than folded into the switch (`jumptable.rs
(JumpBasicModel::fold_in_one_guard)`), because the fold would make its target
the default and send the unlabelled value there. Flow-time recovery records the entries it
read for the rows the code dispatches, the entries it read for every row it
emulated, and the most loads it performed for one row (`jumptable.rs
(JumpTable::recover_addresses)`). The dispatched rows are the ones the sanity
check kept when the flow-time range spans its variable's full width. When a
guard or a mask bounds that range below the full width (`jumptable.rs
(JumpTable::flow_bounded_values)`), every value in it passes the guard that
bounds it, so a row past a cut can still be one the code dispatches, as when an
earlier row's mapped value fails a second guard further down the path. Such a
cut row counts unless a guard on its own path sends it away
(`jumptable.rs (JumpTable::cut_rows_dispatched)`): its path is emulated again
and each guard recorded while finding the switch variable, whose varnode that
path computes, must hold the computed value in its range
(`jumptable.rs (JumpBasicModel::value_passes_guards)`). Those guards lie on the
single-entry chain into the switch block, so a value outside one never reaches
the table. A cut row whose mapped value fails that second guard reads an entry
past the table, often another switch's table, and is not counted, so a fresh
value that reads the same entry does not reject the labels. The value's
last load, the entry its destination comes from, must be one a dispatched row
read: a value reading past the table end the sanity check found in a
full-width range is not dispatched. When its emulation
performs no more loads than a row, the value starts at or after the flow-time
variable on the path, and each earlier load must read an entry some flow-time
row read, kept or cut: an index past its flow-time range reads map entries no
row read, while an index inside that range whose row was cut, because an
earlier row fell outside a guard further down the path, reads the same map
entries as its row and is still dispatched. A value whose emulation performs
more loads starts in front of the flow-time variable, where nothing was
recorded, and is judged by its last load alone. When nothing was recorded, or
the value loads nothing, every reached row counts. Only destinations are
compared, never the two ranges: a byte index whose guard lies beyond the late
guard search spans the whole byte late, while its flow-time range ended at
that guard or was cut back to the table by the sanity check. Its values past
the guard read entries no row read, even where such an entry leads to a row's
target: an index past the end of the target table reads an unread table entry,
and an index past the end of a short map reads an unread map entry whose
garbage value may select a table entry a row did read. And a late guard can
exclude a row the table still lists. Otherwise, when the fresh
model's own values rebuild the whole table row for row (`jumptable.rs
(JumpBasicModel::rebuilds_rows)`), the labels come from those values; this
covers a fresh normalized variable that is offset from the flow-time one. When
neither holds, the normalized variable first moves away from the branch, to
the first common Varnode behind it whose range is bounded and that labels the
rows (`jumptable.rs (JumpBasicModel::label_by_deeper_variable)`): a guard on a
reloaded map entry can make that entry the smallest range late, while the
flow-time rows were labelled by the selector in front of the map, whose own
guard the late search no longer finds behind the retry loop. When no such
variable exists — typically because the fresh
variable is a mapped selector, an index already looked up in a byte map in
front of the target table — the basic model first tries the guard-bound
recovery paths (`switchmodbound`, `switchguardbound`, `switchsharedcase`,
`switchmultipred`) exactly as an over-sized table does, so that a guarded index
in front of the map can still be found. If none applies, no other model is
tried: JumpBasic2 and the constant-destination model are reached only when the
basic model could not bound the table at all, as on the flow-time path. A
JumpBasic2 model can take the constant input of a loop-carried selector as its
default value, and the printed loop then loses that assignment on its back
edge. The model is dropped with a header warning (`jumptable.rs
(JumpTable::drop_model_for_rows)`) and the trivial model described below
labels the cases by address. Each case is labelled with the flow-time table
values that reach it, the values the printed selector computes, not with its
block's start (`jumptable.rs (JumpTable::label_by_case_values)`): a case body
that takes in lower-addressed code, such as a copy of the shared epilogue it
branches back to, starts at an address no table entry holds, and a case under
that label would never match. A recorded value labels an out-edge only when
that out-edge's block still holds the code the value starts: the block covers
the value itself, or the first op at or after it. A block's cover begins at its
first op, so a case whose first instruction produces no p-code, such as a
`nop`, starts one instruction before its block's cover and is matched through
that op. An out-edge with no such value keeps its block start. A model found through a guard-bound path, or a
JumpBasic2 model after an over-sized basic one, faces the same two tests once
recovery ends and is dropped the same way when it fails both. Flow-time recovery
(including the second stage of a multistage table) checks no rows. Then
`jumptable.rs (JumpTable::recover_labels)` computes the *case labels* by
reverse-emulating the normalization chain from the normalized variable back to
the unnormalized one (`jumptable.rs (JumpBasicModel::backup2_switch)`, exact
inversion of at most 1 add/sub and 1 extension per the table's caps); a
non-reversible value labels `NO_LABEL` (rendered as the default). If no model
can be recovered at all but addresses exist from flow, a trivial model labels
the targets by index (`jumptable.rs (JumpModelTrivial)` — each target labeled
with its own address, its block's start; table size = the block's out-edge
count). `fold_in_normalization` then re-points the BRANCHIND
input at the unnormalized variable — the whole address computation becomes dead
code and the header renders `switch(V)` — and records how many bits of `V` the
switch actually consumes. Finally `jumptable.rs
(JumpBasicModel::fold_in_one_guard)` folds each surviving guard CBRANCH into
the switch: its out-of-range edge becomes the switch's *default* edge (adding
the target as a new label-less destination, or marking an existing destination
as default and collapsing the CBRANCH to a constant predicate). Once a fold
has set the default, a later fold must target the same block, as must every
fold on a table whose labels rely on its current default; a fold clears
the structuring so the new edge is re-structured, and the constant-predicate
residue is severed on the re-run by `ActionDeterminedBranch`.

The default-path model (JumpBasic2) handles surviving guards differently
(`jumptable.rs (JumpBasicModel::fold_in_guards)`). Its final table row is the
constant destination selected on the alternate path, and its `NO_LABEL` means
that destination is the default, not an unresolved user command. The fold
marks that row's existing out-edge as default and clears the guard record
without rewriting the CBRANCH. Normalization and ordinary dead-code removal
can eliminate empty selection blocks, while guarded statements and loop
conditions remain. Sending this shape through the basic guard fold instead
can add another default edge back into the selector block, leaving the real
default row labelled with the sentinel and invalid commands looping or
returning no value. A default that shares an ordinary case body uses that
same out-edge; the most-targeted-edge heuristic is not required to recognize
a distinct default destination.

Flow-time `jumptable.rs (JumpTable::switch_over)` initially chooses the
most-targeted out-edge as default only when at least two rows share it.
Before structuring, `decompiler/crates/kuna-decomp/src/p8_structure/blockaction.rs
(ActionBlockStructure)` calls `funcdata_block.rs (Funcdata::install_switch_defaults)`
to mark the selected default edge in the basic-block graph, from which each
structured `CaseOrder` receives its default classification.

**Table lifetime.** A `JumpTable` is only as alive as the BRANCHIND it points
at, so removing that op has to remove the table. `funcdata_block.rs
(Funcdata::block_remove_internal)` looks up the table of a removed block's
trailing BRANCHIND (`funcdata.rs (Funcdata::find_jump_table_index)`, matched by
op address) and drops it (`funcdata_block.rs (Funcdata::remove_jump_table)`)
before destroying the block's ops; a table that outlived its op would be
re-recovered later against nulled inputs. `ActionSwitchNorm` carries the same
guard `install_switch_defaults` already had and skips any table whose indirect
op is missing, dead, or parentless, and the model walk
`jumptable.rs (JumpBasic::find_determining_varnodes)` reports a stale op as an
error rather than dereferencing it, so a table that slips through abandons its
own recovery instead of the whole function.

### (angr) Lowered-cascade recovery — `option loweredswitch`, default on (DIV-4)

GCC lowers a dense switch over a small variable into a balanced binary-search
tree of compares — no BRANCHIND, so no switch, and Ghidra (like stock angr)
renders a deep if/else chain.
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitch.rs` (port of
SAILR's `LoweredSwitchSimplifier`) detects the cascade and *manufactures* the
artifact. The two halves straddle a restart because the CFG surgery must not
strand phi state:

- **Detect** (`kuna_loweredswitch.rs (ActionLowerSwitchDetect)`) runs late —
  scheduled directly after `ActionSwitchNorm` — on the fully simplified CFG,
  and only reads: it collects the pure-compare blocks, canonicalizes each
  compared variable, groups by variable and takes the most-compared one (tied
  variables are tried in the order they were created and the first whose
  cascade recovers is taken; a Varnode's id is only the arena slot it reused,
  so it cannot break the tie), finds
  the cascade head (skipping a leading getopt-style `V == -1` sentinel guard),
  and walks the compare tree carrying angr's binary-search interval
  (`kuna_loweredswitch.rs (recover_cascade)`) to collect case→target pairs and
  default votes. Acceptance is narrow: the shape of the cascade must pass
  `kuna_loweredswitch.rs (cascade_is_switch)` (described below under *Which
  cascades are switches*: by default three to sixteen cases with two distinct
  bodies, and a linear chain only when each tested value has a body of its
  own), there must be exactly one independent
  default *sink* (candidates that flow into another candidate are paths into a
  shared default, counted by a bounded CFG walk — a hand-written cascade whose
  arms land on independent bodies keeps every arm a sink and is declined), and
  the variable must live in register/stack storage, or be the output of a load
  (below). A hit is recorded in a
  **restart-surviving side store** (keyed by function identity, addresses only
  — no IR handles; the store lives on the Action, outliving the `clear()`) and
  a restart is requested.
- **Install** (`kuna_loweredswitch.rs (ActionLowerSwitchInstall)`) runs on the
  restart, scheduled before `ActionHeritage` and gated to heritage pass 0 —
  the pre-SSA window, where edge surgery needs no phi patching.
  `funcdata_block.rs (Funcdata::kuna_install_lowered_switch)` replaces the
  cascade head's CBRANCH with a synthetic `BRANCHIND(V)`, rewires its
  out-edges to the case targets plus default, pushes a hand-built, pre-labelled
  `JumpTable` (signed labels recorded from the cascade's controlling comparisons)
  carrying a `JumpModelTrivial`, and sweeps the orphaned compare spine via
  unreachable-block removal. Heritage then rebuilds SSA over the corrected CFG
  and the ordinary structurer/printer emit the switch.

  Label interpretation is recovered with the structure rather than inferred
  later from case bits. `INT_SLESS`/`INT_SLESSEQUAL` range nodes prove signed
  labels; `INT_LESS`/`INT_LESSEQUAL` prove unsigned labels. Detection reconciles
  every controlling range node and records the one consistent result in the
  restart-surviving side record. Mixed signed/unsigned evidence, or a range
  without a supported interpretation, declines recovery instead of guessing.
  Equality constants never participate: `0xffffffff` can be either unsigned or
  signed -1, and the case bit pattern alone cannot decide. The
  `kuna_loweredswitchlabels.rs` policy carries this proof to the installed jump
  table.
  The generic P9 numeric printer is unchanged.

  The synthetic BRANCHIND is inserted through `Funcdata::op_insert`, not the
  bare block splice, because a p-code op is born on the dead list and only
  `op_insert` marks it alive. An op left on the dead list is skipped by every
  alive-list pass, and the one that matters here is the dead-code consume
  propagation: it is what records that the BRANCHIND reads its selector. Without
  that record the selector's consume mask stays empty, `ActionVarnodeProps`
  concludes that no bit of it can be observed and replaces it with the constant
  0, and the emitted `switch(0)` takes `default` unconditionally while the
  parameter it dispatched on drops out of the recovered prototype. Where
  heritage had also widened the read, the same collapse swept the input outright
  and printed the un-compilable `switch()`. The case set and the binary-search
  tree shape survive the collapse either way, so only an assertion on the
  scrutinee can see it.

  Install declines whenever the rewiring would take a genuine switch with it.
  Severing the head's out-edges makes everything reachable only through the
  compare spine unreachable, and the trailing sweep deletes it; when one of
  those blocks ends in a BRANCHIND that *already* owns a recovered `JumpTable`,
  the cascade was a guard chain standing in front of a real jump table, not a
  lowered switch of its own. `funcdata_block.rs
  (Funcdata::kuna_lowered_switch_strands_table)` walks reachability from the
  entry over the post-surgery successor relation before any edit and refuses the
  install in that case, so the real table's cases survive instead of being
  replaced by the (much narrower) cascade dispatch. The pre-existing guard —
  a table already registered at the head's own branch address — never fires
  here, because the cascade head and the real BRANCHIND are different
  instructions. Both coreutils shapes are covered: `comm`/`join`/`uniq` `main`
  (a getopt dispatch split between a compare cascade over the short options and
  a PIC relative-offset table over the dense long-option range) declines, while
  `mv`'s `main` — a cascade with no downstream table — still installs.

One repair hook closes the loop: heritage may widen the synthetic BRANCHIND's
storage read and null its input, so `funcdata_block.rs
(Funcdata::kuna_repair_lowered_switch_inputs)` (driven from
`decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs`) re-points
it at the live reaching SSA def of the recorded storage — accepting a
heritage-known input (written, function input, *or constant*) as healthy. The
constant case is load-bearing: `ActionConditionalConst` may legitimately prove
the switch variable constant on a guarded edge, and classifying that constant
as broken made repair and cond-const toggle the same input forever — the fixed
infinite-loop hang on stripped openssh/bash binaries (`tests/hang-repro/`).

### Restricting the re-roll to a locally computed selector — `option switchselector`, default off

The re-rolled `switch` and the cascade it replaces read the same value, so which
is the better rendering is a judgement call. When the switch value is a
*parameter* — a register argument, the slot the prologue spilled it into, or a
stack argument — the compiler's chain names that parameter at every arm and keeps
the compiler's own ordering, where the re-rolled `switch` presents the dispatch
as if the function had derived the selector itself. That is the Win32 callback
shape: a `DialogProc` dispatching on its `uMsg` parameter.

`kuna_loweredswitch.rs (selector_defined_in_function)` is the knob. Turned on, a
cascade is recorded only when its switch variable has a defining op in this
function — a call return, a load, a computed value. Detection runs on the fully
simplified, SSA'd CFG, where that test is exactly `Varnode::is_written`. A
declined cascade renders exactly as `option loweredswitch off` renders it, and
every cascade over a value the function computes still re-rolls, so this is the
per-cascade form of the whole-pass escape hatch. Measured byte-identical on the
675-assertion datatest corpus with the guard forced on.

### The value the switch dispatches on (DIV-181, part of `loweredswitch`)

Detection sees the simplified SSA graph, where every compare in the cascade reads
one value, and records that value's home storage; the install re-lifts raw p-code
on the restart and points the synthetic `BRANCHIND` at storage at the head. The
home storage need not hold the value there. A `gcc -O2` dispatcher compiles its
first parameter once (`mov eax,edi`) and reuses `EDI` as a tail call's argument
(`mov rdi,rsi`) before the compares run; an MSVC `/O2` caller copies `argc` from
`ECX` into `EBX` and loads a byte into `ECX`; a function guards a CMOV whose
result a later pass proves constant. In each case a switch reading the home
storage dispatches on something the cascade never compared, and the parameter it
did compare can drop out of the prototype.

With the option on, the install reads what the head's own compare instruction
reads.
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitchvalue.rs (head_compare_operand)`
walks the branch condition back through the raw p-code of the head block, and of
its single predecessor. Raw reads are not linked to their writes before heritage,
so each read is matched to the last op writing the same location on that path.
Flags, temporaries and one-byte locations are followed to their integer or
boolean writer; a read of a location of the value's size in the home storage's
space that nothing writes before the branch is the operand, as is the output of a
load of that size. A wider location whose low bytes were last written by a zero or
sign extension is followed into what was extended, so gcc -O0's
`movzwl -4(%rbp),%eax ; cmp $0xea60,%eax` over an `unsigned short` reads the
two-byte load. Every path must reach the same operand, or the install reads the
home storage. When detection held the value in a temporary that a load wrote (a
field, a global or a pointed-to byte the compiler loaded once into a register),
there is no home storage to fall back to, and the operand must be that load. No
other temporary then counts as the home, and the walk also follows a register
copy of the value and an extension whose low bytes it is, past a write that
extends a location into itself: x86-64 zero-extends every 32-bit register write
into the whole register, so gcc -O0's `mov eax,[rax+0x48] ; cmp eax,2` lifts to
a load, a copy into `EAX`, `RAX = zext(EAX)` and a compare of a copy of `EAX`,
and reads the load.

Whichever storage it reads, a named switch is then checked. Detection records a
restart-stable *name* for the compared value
(`kuna_loweredswitchvalue.rs (observe)`): the function input at a storage, the
effect of a call or store at an address, or the output of an op of one opcode at
an address — required to be the only such definition overlapping its low bytes,
so a value written twice by one instruction is not named. A value SSA
construction defines (a `MULTIEQUAL`) is not named either: a phi is placed by
heritage, not by an instruction, so a spilled argument's phi on the detected
graph is a raw argument read on the restart. On the restarted run
`kuna_loweredswitchvalue.rs (verify_installed_switch_values)` names the
`BRANCHIND` input the same way, through the copies, casts, extensions,
zero-offset truncations and identity arithmetic (`x + 0`, a Thumb
`adds r5,r2,#0`) that keep every byte, and classifies it
(`kuna_loweredswitchvalue.rs (classify_input)`). The recorded name (or a wider
value whose low bytes are that name) verifies the switch for the read it was made
over; an install that later reads something else is checked again. A provably
different value — another uniquely-defined value, or a constant — is a wrong
dispatch: a switch that read the head compare's operand is installed once more
over the home storage (simplification can fold an addend into the case
constants, so the operand the instruction reads is not the value the labels are
relative to), and one that still differs is withdrawn and renders as
`option loweredswitch off` renders it. A phi input is classified through its
inputs: it is the recorded value only when every input is (a loop's own back edge
adds nothing), and one provably different input is a wrong dispatch on that path.
That is the gcc -O0 shape `if (a & 1) hv(a); else hv(a + 1); switch (x)`, where
the home register reaches the switch as a phi of what the two calls left in it. Detection can look at the same install
again before the restart it requested; a fallback already pending there is not a
second failure. An input that is merely unnameable is
never taken as evidence against the switch. A record without a name reads the
home storage exactly as `loweredswitch` alone does and is never withdrawn, so the
check can only replace a switch over a provably wrong value, never lose one it
cannot judge. A withdrawal or retry takes effect on the restart it requests, so a
function that has already spent the pipeline's cross-flow restart budget
(`run_pipeline`, eight re-flows) keeps the switch it last installed. Measured
byte-identical on the 675-assertion datatest corpus when the check was introduced.

### The switch is the compare tree (DIV-183, part of `loweredswitch`)

Three things made a re-rolled switch a different program from the cascade it
replaced. The install gave each case body one table entry and kept the first
value that reached it, so of two values sharing a body the second lost its label
and took the default. `recover_cascade` drops a range edge the binary search pins
to one value (it is neither a case nor a default candidate) and breaks a tie
between default candidates by address, so a value can reach a body in the tree
and the default in the switch, or the default can be a case body. And the install
removes every block that the new head edges make unreachable, with whatever those
blocks compute for the code after the cascade (a `v = 0x8a;` on one arm before a
shared join).

`funcdata_block.rs (Funcdata::kuna_install_lowered_switch)`
pushes one table entry per case value, so shared bodies keep every label, and
detection keeps a recovered record only when
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitchexact.rs (record_is_exact)`
holds. `kuna_loweredswitchexact.rs (switch_routes_like_cascade)` replays the
compare tree against the switch the install builds. Every node compares the
switch variable, widened only by zero or sign extension (or a same-width copy),
with a constant under an equality or a signed or unsigned threshold, so each
node's outcome only changes at its constant's neighbourhood or at the variable's
signed and unsigned wrap points; the replay evaluates the tree at each of those
values (every constant and its neighbours, 0, the all-ones value and both sides
of the sign boundary, all at the variable's width) and requires the block reached
to be the block the switch dispatches that value to. A narrowed operand, a label
wider than the variable, a duplicate label or a spine that loops declines the
record. `kuna_loweredswitchexact.rs (install_keeps_statements)` computes the
blocks reachable now but not after the head's edges are replaced by edges to the
case bodies and default, and requires every op in them to be a branch or to write
a value read only inside them; a store, call, return, indirect branch or a value
read elsewhere (a phi input at the join included) keeps the compare tree.

Detection judges statements on the simplified graph, where a register a compare
block loads for a case body has been propagated into its reader: gcc -Os puts
`mov esi,7` inside the compare tree for `T: mov edi,esi ; jmp hv`, and on the
simplified graph that is `hv(7)` with nothing left in the compare block. The
install edits raw p-code and would delete the load. So the install itself also
requires `kuna_loweredswitchexact.rs (raw_install_keeps_values)`: every storage
location a deleted raw block writes (temporaries aside) must, on every path from a
case body or the default, be written again (by an op, or by a call when the
prototype model marks it killed by calls) before any op reads it, before a call or
tail call that may take it as a parameter, and before a return that may return
it. A declined record renders exactly as `option loweredswitch off` renders it, so
the gate can only replace an inexact switch with the compiler's own tree.

Labels carry a signedness the install records from the compare tree before any
type is inferred, and over a one- or two-byte selector a label with the sign bit
set names different values signed and unsigned once C promotes the selector
(`case 0x81:` never matches a `char`). The printer
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (lowered_switch_label_form)`)
prints such labels with the signedness of the selector's declared type when it is
an integer of the switch size, and otherwise casts the selector to the recorded
signedness (`switch((unsigned char)a0)`). Measured
byte-identical on the 675-assertion datatest corpus when the check was introduced.

### Every cascade head (DIV-184, part of `loweredswitch`)

A head is any compare on the switch variable that no other compare on it
continues into, and a variable is compared outside its switch as often as inside
it. MSVC `/O2` inlines `and_chain(argc, argc*7)` and `cascade_switch(argc)` into
`main`: the inlined `TEST EBX,EBX; JLE` comes first in block order, recovery from
that single test finds no case, and the fifteen-case tree behind it rendered as a
goto ladder into the shared join, because detection only ever tried the first
head.

`decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitchheads.rs (cascade_heads)`
lists every head in block order and detection tries each (past its leading
all-ones sentinel guards), recording the first cascade that recovers. Every
cascade is recorded only when `kuna_loweredswitchexact.rs (record_is_exact)`
holds for it (the exactness check above); a cascade behind a later head is
additionally recorded only when its head block has a single predecessor,
and when `kuna_loweredswitchheads.rs (case_body_entered_elsewhere)` finds no case
body or default entered from outside the compare tree (another case's body falling
into it, or code after the switch jumping to it). The structurer renders a switch
of either shape with a `goto` to a label it never declares, which is tolerated for
the first head, as before, but never introduced by a later one. A record's
dispatch value is then subject to the value check like any other. Measured
byte-identical on the 675-assertion datatest corpus when the check was introduced.

### Which cascades are switches — `loweredswitch on|auto|linear|tree|all`

gcc lowers every switch below its case-count threshold to compares: a
binary-search tree with range splits once there are enough cases, and below that
a chain of equality tests one after another, on x86-64 and ARM alike. An author's
if/else-if chain on one variable compiles to the same chain, so whether a chain
re-rolls is a judgement call, and it is made in one place:
`kuna_loweredswitch.rs (cascade_is_switch)` over a
`kuna_loweredswitch.rs (CascadeShape)` — the number of distinct case values, the
number of distinct case bodies (values that share a body count once; copies of
one block that do the same thing are one body), and whether the cascade has a
range split. Every value of the option needs two distinct bodies: tests that all
lead to one body are an `||` condition. Under `on` (the default) a range tree
takes three to sixteen cases and a linear chain three to sixteen tests that each
lead to a body of their own. `linear` also takes a linear chain of two tests and
one whose tests share a body; `tree` takes a range tree of two to sixty-four
cases (gcc at -O0 lowers a sparse switch to a compare tree whatever its size);
`all` is both. The sixteen-case cap keeps the structurer from being handed a
switch so wide that some case edges end up as unstructured gotos.

The default was measured on the decbench corpus against the previous default,
which took no linear chain at all: with this recogniser, 45 more functions match
the source's control flow at O2 and 22 more at O0, with gains in both halves of
a project split (the losses are if/else-if chains the author wrote over one
variable, such as `TIM_ICInit` and `mode_to_security_class`). Letting tests share
a body costs 16 at O0 (`if (c == '\n' || c == '\r') return 0;` is an `||`).
Two-test chains would add 26 at O2 and 23 at O0, but they are the ones the author
writes as an `if` about as often as a switch, and a two-case switch inside a loop
whose arms continue the loop can leave the structurer with a switch in a loop
condition. A chain
still needs each case body entered only from the chain, or by a loop back edge
the body itself heads, and dominated by the chain head: a chain the compiler
copied into two paths keeps its ifs, since re-rolling one copy would split what
the two share. A body may not run on into a later test of the chain: a row of
independent tests (`if (x == 0x11) v = A; if (x == 0x1c) v = A;`) is not a
switch, and re-rolled it prints as a switch whose arms jump back into tests the
switch was meant to replace. The install repeats the sharing check on the raw
p-code it edits (`kuna_loweredswitchexact.rs (raw_cases_private)`), where a case
body of a linear chain may be entered only from the compare tree and from the
code the switch's own targets run: a duplicated epilogue can give each case a
body of its own on the simplified graph while the raw body is shared with a
second copy of the chain the compiler threaded into another path. With no range
comparison to prove the signedness of the labels,
an extension on the path to the selector decides it; with none, no case value
may have the sign bit set, so every label prints the same either way. The cap,
the sink, the value check, the exactness check and the every-head rule apply
under each value, and the re-roll is installed through the same restart, so a
switch installed for a function stays if the value is narrowed later in the
session.
In an unoptimized function the default `auto` replaces the shape guess with
what the binary records (next section).

### loweredswitch auto — the switch or if-chain an unoptimized function was written with

In optimized code a small `switch` and an if/else-if chain over one variable
compile to the same compares, so the shape rule above guesses. Unoptimized code
keeps them apart by layout. An unoptimizing compiler emits a `switch` as a run
of tests laid out one after another, each jumping to its case on a match and
falling through to the next test, with the case bodies after the run; an
`if (x == K)` falls through into its own body on a match and jumps to the next
`else if` on a mismatch:

```text
switch (x)          cmp x,1 ; je case1 ; cmp x,2 ; je case2 ; jmp default
if (x == 1) ...     cmp x,1 ; jne next ; <body> ; next: cmp x,2 ; jne ...
```

gcc ends the run with a jump to the default, or reverses its last test so
that it falls into a case body laid out right after it (`cmp x,'N' ; je N ;
cmp x,'n' ; jne end ; <n body>`); clang tests every value as
`sub ; je case ; jmp next`. A switch of three or more values
that gcc lowers to a binary-search tree keeps the polarity on its equality
tests. What the compared value is does not separate the two forms: a switch
over a plain `int` local compares its frame slot in every test as the
if-chain does, and only a selector that needs a temporary (a promoted `char`, a
field, a global, a computed value) is loaded once for the whole run.

`decompiler/crates/kuna-decomp/src/p2_lift/kuna_o0switch.rs (record)` reads
every conditional branch at the first heritage pass of a function the detector
of chapter 03 (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_unoptimized.rs
(is_unoptimized)`) calls unoptimized, before simplification normalizes branch
senses and propagates loads away. For each CBRANCH it records, by the address
of the branch: whether the condition is an equality against a constant
(`x == K`, or the flag form `x - K == 0`, possibly negated or read back through
a copied flag) and, if so, whether the branch is taken when the values are
equal; and the instruction that produced the compared value, followed back
through register moves to the load or computation. The record is kept on the
`Funcdata` for the rest of the decompile.

`kuna_o0switch.rs (verdict)` reads the record for the tests of a cascade
`kuna_loweredswitch.rs (recover_cascade)` found, in address order. A test
without a record, or fewer than two equality tests, decides nothing. An
equality test before the last that falls into its body on a match makes the
cascade an if-chain. Otherwise every equality test but the last jumps on its
match, and the cascade is a switch when the last jumps too, when there are
three or more equality tests, or when one load feeds every test; a two-test
chain whose last test falls into its body is also how an `if (x != K)`
followed by another test, and a two-value `||`, compile, so it is left
undecided. `cascade_is_switch` takes the
verdict before the shape: a switch re-rolls with two to sixteen values and any
two distinct bodies (shared bodies are `case` labels of one arm), an if-chain
never re-rolls, whatever its size or number of bodies, and an undecided cascade
keeps the shape rule. Every other guard of the recogniser and the keep pass
still applies, and neither the retry after a withdrawal nor the keep pass's
exemption from its goto test reads the record: the retry decides by the shape
rule, as the recogniser it retries did, and only a tree the shape rule takes is
exempt. Otherwise a three-case tree the keep pass withdraws would come back as
a two-case switch behind its first test, reached through a goto. On the
decbench corpus's unoptimized functions the polarity separates 841 of 842
x86-64 switch cascades and every Thumb one from the if-chains. `option loweredswitch on` restores the shape rule everywhere, and
`linear`, `tree` and `all` widen the shape rule without reading the record.

### Where a cascade starts and what the install must keep (part of `loweredswitch`)

A cascade head may hold code of its own before its compare — the call whose
result is dispatched on, a load of the selector, stores — because the install
keeps the head block and only replaces its branch. Only blocks that hold nothing
but a compare (`kuna_loweredswitch.rs (is_pure_compare_block)`) continue a
cascade, since the install deletes those. Counting such heads changes which
variable has the most compares and which compare-only block heads a tree, so
detection first tries the variables with the most compares of any kind, then
those with the most compare-only ones; and after the heads of the whole spine it
tries the compare-only blocks that only a head holding code runs into (tar's
`read_next_name` dispatches on a call's result with a loop test `v == 3` in the
call's block ahead of the tree). The every-head rule counts the two kinds of head
apart, so a failed head holding code never makes the compare-only head behind it
a later one. When the cascade chosen this way is withdrawn after the install
(below) or its install declines, and it is not the one the earlier recogniser
would have chosen, detection runs once more as that recogniser did: on the
variables with the most compare-only compares and from compare-only heads only,
skipping the withdrawn cascade's head. openssh's `uncompress_buffer` heads its
cascade with the `inflate` call's block, whose loop test `ret == Z_OK` re-rolled
into a case that continues the loop and printed gotos; the compare-only tree
behind it is the switch it printed before. A selector that the simplified graph
holds in a temporary is the output of a load (an ARM `ldrb r3,[r3]` of
`dev->bus->busType`); the record keeps the load's address and the install reads
the head compare's operand only when that is the output of the same load, and
otherwise declines, because a temporary names no storage the restarted flow could
read.

The raw-value check of the install
(`kuna_loweredswitchexact.rs (raw_install_keeps_values)`) follows a raw read to
what it computes before calling it a use
(`kuna_loweredswitchexact.rs (read_before_written)`): a value is used when an op
with an effect reads it, a call or a return may take it, or a location it was
copied into is used in turn. Raw ARM p-code reads the carry flag into
`shift_carry` for every data-processing instruction with an immediate and
overwrites it at the next one, and counting that read as a use declined every
ARM cascade whose compare blocks set the flags. A case body is also entered
through the raw block the compare tree reaches it by
(`kuna_loweredswitchexact.rs (raw_case_entries)`): when the only way from the tree
into a body is a block that loads a constant (a literal-pool `ldr r2,[pc,#..]` in
front of a polling loop), the simplified graph has folded that block away and
names the loop head, and branching straight to the loop head would delete the
load.

### Installing along the raw paths of the tree (part of `loweredswitch`)

gcc -O2 often loads each case's value before the compare that selects it —
`mov eax,"p384" ; cmp edi,0x2cb ; je R ; mov eax,"p521" ; cmp edi,0x2cc ; je R ;
cmp edi,0x19f ; mov eax,"p256" ; mov edx,0 ; cmovne rax,rdx ; R: ret` — so every
case reaches the one return `R` and only an assignment inside the compare tree
tells the cases apart. The simplified graph shows one return per case (the
epilogue duplicated with each constant), but those blocks share a start address,
which the address-keyed record cannot tell apart, and branching from the head
straight to `R` would lose the assignments. Detection recognises the shape by
case targets that are distinct blocks at one address, counts bodies by what the
blocks do (`kuna_loweredswitchpath.rs (body_signature)`), checks on the
simplified graph that every value reaches a block that does what its label's or
the default's does (`kuna_loweredswitchexact.rs (tree_routes)`), and records the
branch addresses of the tree and the storage the function's returns read.

The install then plans the switch on the raw p-code
(`kuna_loweredswitchpath.rs (plan)`): it runs the raw tree from the head with the
switch value known and everything else unknown, for every value that can change
an outcome (each constant in the tree and its neighbours, and the wrap points of
the value's width), following the raw branches through the recorded compare
blocks until the value leaves them. Values that pass the same compare blocks to
the same block form one arm; every value without a label must take one path, the
default's; a condition that cannot be decided declines the install. An arm
repeats the operations of the compare blocks it passed whose results are read
again, in order, in a block of its own ahead of the block it leaves to
(`kuna_loweredswitchpath.rs (build_arm_blocks)`); "read" counts a return only
for the storage the function was seen to return, so the `edx` a `cmov` reads on
one path is not repeated on the other path, where it would become a phantom
second return register. Arms that repeat nothing and leave to the same block are
one arm. Each value therefore runs exactly the operations it ran in the tree.

### Keeping a re-rolled switch only when the function reads no worse (part of `loweredswitch`)

A re-rolled switch is the same program as the compare tree it replaces, but the
rest of the pipeline sees a different graph, and three things can come out
worse. A switch whose arms continue an enclosing loop can leave the structurer
without the loop: openssh's `colon` scans a string with a chain of tests on each
character, and re-rolled it printed as a switch inside a `label: ... goto label;`
skeleton. The same shape can make the structurer fold the switch into a loop or
`if` condition, which prints `} while switch (...)`, not C. And a register the
compare tree read and the switch does not can be taken for one more argument of
a call or of the function (FreeRTOS `prvDeleteTCB` printed `vPortFree` with four
arguments).

`decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitchkeep.rs (ActionLowerSwitchKeep)`
runs at the end of every pass, once the structure and the prototypes are final.
On the pass that recorded a switch, before it is installed, it records the
function's `kuna_loweredswitchkeep.rs (Shape)`: the `goto`s the structured tree
prints (the print-time census `kuna_gotonext.rs (goto_rewrites)` decides which
jumps print), the loop and `if` conditions that end in a switch, the function's
parameter count and return width, and the argument count of every call. On the
pass with the switch installed it measures again and withdraws the switch,
restarting the function as `option loweredswitch off` renders it, when a
condition ends in a switch, when the parameter list, the width of a value the
function already returned or the arguments of a call differ, or when the
function prints more `goto`s. A loop the structurer loses prints its back edge
as a `goto`, so the count catches `colon`; a loop that only the compare tree
needed (a `do { ... } while (4 <= v)` around the dispatch) may go. The `goto`
count does not apply to the binary-search tree with a compare-only head over a
register selector, on the variable with the most compare-only compares, whose
install enters every case body directly and keeps every value with each raw read
of it counted as a use: the cascade the recogniser always took and installed,
which reads better than its compare tree even with a goto or two.

The switch also reads its selector the way the compares it replaced did. An
equality compare reads its operands as `int`, and a chain of equality tests with
no extension on the path records signed labels; the synthetic `BRANCHIND` of a
switch with signed labels reads its selector as a signed integer of its size
(`decompiler/crates/kuna-decomp/src/p5_types/coreaction_infertypes.rs (input_type_local)`),
so `int nid` stays `int` instead of turning `unsigned int` once the compares are
gone. Over a one-byte character selector, or a one-byte selector of no known
type (a call's result, an untyped structure field), which the equality compares
read as a `char`, the labels print as the character constants the compares
printed (`case 'a':`), through
`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (lowered_char_selector)`.
A chain compared against the addresses of symbols (readline's
`if (f == rl_reverse_search_history)`) is not re-rolled at all: the compares
print the symbols' names, which no case label can spell
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_loweredswitch.rs (case_vals_name_symbols)`).

### Bound extensions: rescuing an unboundable table

Four gated extensions run, in this order, only when JumpBasic's range exceeds
the table cap; each installs a `[0, N)` bound on a chosen index Varnode and
hands back to the enumeration core — at most re-deriving the path meld and
seeding loop-invariant values (`switchsharedcase`); the enumeration core itself
is never changed, only what counts as a bound.

- **(kuna) `switchmodbound`, default off (from Ghidra issue GH-9191) —**
  `jumptable.rs (JumpBasicModel::kuna_try_modulo_bound_table)` (option shell:
  `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchmodbound.rs`). Accepts
  an *in-band* bound: the meld path from the BRANCHIND, through realigning ops
  and exactly one table LOAD, reaches an `INT_REM`/`INT_SREM` by a constant `N`
  or an `INT_AND` with a contiguous low mask (`bound = mask+1`); the index is
  re-bound to `[0, N)`, `N ∈ [2, max_jumptable_size]` (default 1024), starting emulation at the already-
  reduced modulo result. Opt-in: on a program whose indirect jump genuinely has
  no modulo bound it can over-bound an unrelated computed jump.
- **(angr) `switchguardbound`, default off —**
  `jumptable.rs (JumpBasicModel::kuna_try_guard_bound_table)` (option shell:
  `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchguardbound.rs`).
  Accepts an *out-of-band* CBRANCH range guard that guard analysis missed —
  the GCC `sub LOW; ja DEFAULT` dispatch where, on the early partial-function
  run, the guard is still unsimplified x86 flag arithmetic (the pull-back
  extracts no bound) and the index is spilled to the stack between test and
  load (so the guarded Varnode never value-matches). Rather than
  pattern-matching comparison constants, `scan_guard_tree` *evaluates* the
  guard's boolean as a function of a candidate meld index (sibling meld values
  resolved through a linear-offset map) for `v = 0, 1, …` and takes `N` = the
  first value whose routing flips from `v = 0`'s. Opt-in for the same
  over-bounding reason: the guard↔index correspondence is asserted across a
  memory round-trip dataflow cannot prove.
- **(angr) `switchsharedcase`, default on (DIV-14) —**
  `jumptable.rs (JumpBasicModel::kuna_try_loop_carried_guard_table)` (option
  shell: `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchsharedcase.rs`).
  Rescues the GCC PIC relative-offset table (`target = base +
  sext(load4(base + idx*4))`) whose `lea .rodata` base register is set *before*
  a getopt-style loop while the BRANCHIND sits inside it: the base reaches the
  jump through a loop-header phi, so the meld collapses to the final add and
  the index guard never bounds anything. The walk rebuilds a clean single path
  from the BRANCHIND down to a guard-bounded load index, identifies the base as
  the unique read-only-image constant reachable through the COPY/phi tree, and
  re-runs normalization with the base pre-seeded into the emulator
  (`kuna_emulatefunction.rs (EmulateFunction::seed_varnode_value)`). Slower on
  exactly the functions it rescues; declines restore the saved model.
- **(angr) `switchmultipred`, default on (DIV-14) —**
  `jumptable.rs (JumpBasicModel::kuna_try_multipred_guard_table)` (no
  dedicated module; the option row lives in
  `decompiler/crates/kuna-decomp/phases.toml`). Rescues the dispatch whose
  bound guard is duplicated — "unrolled" — across *multiple* predecessors of
  the BRANCHIND block, the per-path indices meeting in a MULTIEQUAL (angr's
  "abnormal switch case", e.g. an MSVC memmove small-count tail). The same gate
  also arms the upstream-faithful `jumptable.rs
  (JumpBasicModel::check_unrolled_guard)` inside guard analysis (a no-op when
  off), whose lockstep walk only fires when the *same* guard is duplicated on
  every path; when the per-path guards are semantically different (entry
  `count <= 16` vs back-copy `count & 7 != 0`) the fallback evaluates each
  predecessor's guard as a function of its MULTIEQUAL input (same
  first-routing-flip evaluation as `switchguardbound`, trampoline blocks
  peeled up to 4 deep) and re-binds the table to the *union* — the max — of
  the per-path prefixes. The lockstep walk also records nothing when the
  copies of one check branch with opposite senses (one `ja default`, the other
  `jbe dispatch`, as in libselinux `getprocattrcon_raw`), and a byte index then
  kept its full 256-row range, which is not over-sized, so the fallback never
  ran. `jumptable.rs (JumpBasicModel::check_unrolled_guard_by_edge)` pulls
  each edge's check back under that edge's own toward-switch sense until it
  reaches the edge's input to one MULTIEQUAL of the dispatch block, and records
  the union of the per-edge ranges as an unrolled guard on the MULTIEQUAL
  output (#1028).

**(angr) `unrolledguard`, default off** — despite the name, not a guard
analysis: a partial-flow tolerance in `flow.rs (FlowInfo::collect_edges)` for
the MSVC optimized-memcpy shape where several *interleaved* tables' case bodies
are only reachable as one another's case targets. With `jtsharepartial` **off**,
kuna recovers tables one at a time, each in a fresh partial clone that re-clones
already-recovered siblings; the clone's edge collection then hits a sibling case
body that was never decoded into *this* partial's `visited` and throws
`"Could not find op at target address"`, demoting a recoverable dispatch. With
the gate on, an unresolvable recovered-table case-target edge inside a recovery
clone is skipped instead (the same "assume no branches out" shape as the no-table
path). Opt-in because on a truly malformed table it would mask a real missing
target instead of declining. Under the shipped `jtsharepartial on` default the
condition it tolerates does not arise at all — there is one partial, built before
any sibling recovered — and the memcpy witness recovers all sixteen dispatches
with this gate off, so the two settings are paired: turn `unrolledguard` on only
together with `jtsharepartial off`.

## 2.4 No-return at lift time

The mechanism is §2.1's halt plant: if `check_for_flow_modification` believes a
call never returns, an artificial noreturn RETURN lands right after the CALL
and flow stops. The *facts* come from
`decompile_drive.rs (ArchFlowEnv::query_call_no_return)` as an OR of three
sources, checked in order:

1. the resolved callee symbol's no-return flag — set by `option noreturn`, by a
   declared prototype, or by the analysis-tier passes (`noreturn_known`, and
   the call-graph fixpoint `noreturn_propagate`) described in chapter
   [01 — Program preparation](01-program-prep.md);
2. **(angr) the vendored-list name match (DIV-13, under `noreturn_known`)** —
   `decompiler/crates/kuna-decomp/src/p2_lift/kuna_noreturn_externmatch.rs
   (is_known_noreturn_name)`: the callee *display name* matched against the
   same vendored list the analysis tier uses
   (`decompiler/crates/kuna-analysis/data/ElfFunctionsThatDoNotReturn`,
   build-time-included so the two matchers cannot drift), with the same
   all-leading-underscore strip, global/`std`-only namespace guard, and
   trailing-`*` wildcard-prefix support;
3. **(angr) the closed-list name match (DIV-14, under `noreturn_known`)** —
   `decompiler/crates/kuna-decomp/src/p2_lift/kuna_noreturnextern.rs
   (matches_noreturn_extern_name)`: an exact-match check against a closed,
   hard-coded ELF no-return name set with the same namespace guard.

Both name matchers exist for the case the address-keyed analysis pass
structurally cannot reach: in an ET_REL `.o`, `__stack_chk_fail` is an
undefined extern — no definition, no address, no PLT — so no address-keyed fact
is ever emitted, and without the match flow runs off the function's end into
inter-function alignment padding (`00 00` decoding as `add byte ptr [rax], al`),
swallowing neighbour functions in garbage. On a normal dynamically-linked ELF
the proto flag is already set and the OR is a no-op. This *removes code* by
design — the fall-through past a matched call is dropped as unreachable — so
the match surface is kept deliberately narrow (exact names, closed lists, no
class methods): the failure mode of a false positive is truncating live code
after a returning callee that happens to share a listed name.

**Proxy stubs (under `noreturn_known`).** A stub that carries a runtime name
behind a prefix (`stub___stack_chk_fail`, an empty `__wrap___assert_fail`
bound by `ld --wrap`) is a returning function by its own body, yet the code
that calls it was compiled for the no-return original and ends at the call;
the three sources above all miss it. One more check therefore answers per call
site rather than per callee:
`decompile_drive.rs (ArchFlowEnv::query_call_no_return_at)`, asked by
`flow.rs (FlowInfo::call_site_no_return)` with the call instruction's address
and fall-through, and decided by
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleenoreturn.rs
(is_proxy_no_return_at)`. The call is no-return when three facts hold
together. The callee's name is `<prefix>__<entry>`
(`kuna_noreturn_externmatch.rs (is_proxy_noreturn_name)`): the text after the
last `__` of the stripped name is an exact list entry holding an `_` of its
own, so `stub___stack_chk_fail` qualifies while `stub__stack_chk_fail_count`,
`machine__exit` and `ui__abort` (single-word entries never take the prefix) do
not. The callee's body is a stub (`kuna_noreturn_externmatch.rs
(is_stub_body)`): its symbol states a size, and those bytes, every one of them
mapped, decode as exactly one unconditional return or unconditional jump with
no control transfer before it. And the call is the last instruction of the
sized function symbol holding it (`kuna_noreturn_externmatch.rs
(call_ends_function)`): its fall-through is at or past that symbol's end, so
the compiler emitted nothing after it. The last condition is what makes the
rule safe. A one-instruction body is exactly what a compiler emits for an
empty function or for a tail call to a returning one, so name and body alone
would read a `hooks__pthread_exit(){}` or a `report__assert_fail` that jumps to
a logger as no-return and drop the live code after every call to it; with live
code after the call inside the caller, the call keeps its fall-through. A
callee whose symbol states no size (an import, a bytechunk image), a body that
runs on past its first instruction, or an instruction that runs past the
mapped bytes is judged by the three sources above alone. Because the decision
belongs to the call site, `is_no_return` (and with it the `bejoin` and
`rustabi` callee queries) never reports a proxy stub as no-return.

### Caller-local PPC32 PIC imports

`decompiler/crates/kuna-decomp/src/p2_lift/kuna_ppc32piccalls.rs (prove)` implements
`ppc32picimports on` (default off). The separate `abi` mode uses the loader
analysis and assumptions in `docs/spec/01-program-prep.md`. After ordinary flow builds raw P-code blocks,
constant propagation follows every reachable CFG successor. It recognizes a
complete short or long r30-relative stub at a direct call, or a four-byte load
from a validated JMP_SLOT at an indirect transfer. Equal facts survive joins;
conflicting slots or unknown bases refuse the entire caller. Only ABI-preserved
registers survive a proved import call. Every returning import also invalidates
further slot reads, including the implicit load in a direct stub: its global
and pointer-mediated writes are unproved. This memory-clobber fact survives
joins even when register values agree. A target already loaded into an
ABI-preserved register remains a value and can still prove a subsequent indirect
call; a reload cannot. Loads from stack or ordinary data never
supply constants, and non-stack stores require an alias proof not provided here.
Unknown local calls, CALLOTHER operations, unresolved transfers and unexplained
exits refuse recovery. Block count, operations, facts and worklist iterations
have fixed limits; reaching a limit also refuses recovery.

Every reachable exit must be a proved no-return import. Returning callers remain
unchanged: a PPC RETURN may implement computed-LR dispatch, which ordinary flow
does not fully represent. The pass does not infer preservation through local
callees or solve that separate flow problem. A closed loop is allowed only if
propagation converges without an unproved exit. No-return names come from the
existing ELF list and require `noreturn_known` to remain enabled.

An accepted proof rebuilds the same entry's flow, installing call-specific
names and contracts before following the call continuation. Proved terminal
indirect jumps become calls in that second flow. The discarded first flow ran
past those calls, so the warnings it buffered (bad instructions or truncation in
the bytes after a terminal call) are dropped with it; comments buffered before
it, such as a restart's, are kept. Slot and stub addresses never
become global FunctionSymbols or externref properties. A refused proof leaves
the original raw flow intact. Clearing or restarting Funcdata discards the
bindings and proves them again; no image cache or process environment switch
participates. Explicit call overrides take precedence and withhold inference.

Native CLI, console and WASM loading share the metadata and flow path. Embedders
can supply `ImportSlot` records through `Architecture::ppc32_pic_imports` and
read `Funcdata::ppc32_import_calls`; a host without validated slot metadata,
including the Ghidra bridge, leaves this option inert. Xrefs add proved call
edges to their relocation slots without aliasing a shared executable stub to
one import. Recovered edges decode their instruction text when the original
walk had no resolved reference at that address. They use the same declared analysis bounds as decompilation, with
unbounded flow when no extent was declared; an inventory estimate clipped at
another entry must not hide a shared suffix. Scoped edges retain the entry
contexts that proved them for caller labels. An incoming query reports no
single owner when multiple entries prove the same edge; an outgoing query uses
its selected entry, and the text and JSON renderers share that owner. Function
inventories and unrelated caller contexts remain unchanged.

An xrefs query proves only entries that can contribute a row, using
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (ppc32_pic_call_bindings)`:
one unpublished flow per entry, under the drive's per-function budget, without
the replacement flow a decompile builds. `--to` an import slot proves every
entry; `--to` any other target proves none; `--from` a function proves that
entry alone and `--from` an instruction proves every entry. Pointer-only and
non-call kind filters prove none. An entry whose flow fails or exceeds the
budget is reported as a coverage note, since its import calls are then missing.

## 2.5 Arch quirks

**Carmel CODE issues.** Raw CODE, read-only XML CODE, and executable regions
of TASKING images are framed in complete six-byte fetches. A sequential
fetch exposes two independent three-byte instructions; a parallel or wide
fetch exposes only its even start. The console stores byte offsets internally
and preserves odd CODE word addresses at the command boundary. It does not
compact omitted slots or decode missing ROM as padding.

The Carmel console listing applies CrossView-style syntax to the framed
issue without requiring a SLEIGH semantic constructor. It uses the complete
fetch even at an odd entry because some compact right-slot operands depend
on the preceding slot's display fields. Unknown text does not invent
execution, and recognizing the syntax of an unimplemented form does not let
flow follow past it.

A sequential right `ADDRUPDATE` takes its unresolved pair from the actual
left CODE descriptor, not from the edge entering the odd slot. The covered
left `NOP` provides zero; the covered `SUB` descriptor contributes one
entry per DATA result or execution qualifier. That count selects the first
address port and the second selects `R0`. Reading this descriptor does not
execute the left issue. The update uses the selected pointer's address mode
and does not access DATA.

The covered sequential compact `SUB` to DATA samples the destination and
indexed source addresses before the following `ADDRUPDATE`. Only the
source reserves a DATA read. The arithmetic instead combines that source
with the retained right ALU input supplied at a proved function entry. A
qualified form can update the source pointer even when execution vetoes
DATA publication. The lift requires drained DATA writeback at entry and
does not admit a younger DATA operation in the result window.
The covered accumulator `SUB` instead reserves two DATA words and reads
both at their old addresses. Its independent odd address update still
takes effect if those reads contend; neither operand nor the result is
published on that path.

A missing left selector paired with the covered parallel `INC` discards
both lanes, but it still advances one issue and publishes CE feedback.

Parallel roots sample both compact lanes before committing their register
effects. A Carmel delay is measured in issues, not fetches. For a one-issue
delay the loader paints the following issue's byte length. For longer delays
the translator counts independently decoded issues. It checks that each issue
is mapped before adding its p-code. Nested transfers and unimplemented delay
effects stop lift instead of introducing a control-flow edge. The translator
keeps the uop range for a memory-bearing slot until the whole instruction is
built. It rejects memory in a multi-issue delay, another memory effect
outside that range, or a local backedge that crosses it.
`kuna_carmel_delay.rs` owns the policy: it applies only to a language with
alignment 3 whose default `code` space has three-byte words and which defines
the `carmel_issue` context field. Every other language keeps the ordinary
byte-budget delay-slot path. The same language check limits the emulator's
conversion of Carmel indirect CODE-word operands to byte offsets: the SLEIGH
translator does not rescale an indirect target for an unrelated three-byte
code space.

Compact `ADD` can use `FF12` as an unsigned 32-bit input or store the
low 32 bits of the sum into it, with `FF1` below `FF2`. Its address-unit
register input is a value, not a DATA access: `Rn` is zero-extended
and `RNn` is sign-extended. The single-word FF and X destinations take
the upper result word and test zero above the low word. The parallel
right slot reverses the X destination selectors and uses its own flag
lane. These register results do not apply the DATA store's `SR1` shift.

The shifted MAC reads the signed upper 24 bits of the 40-bit FF
backing, including the guard above `FF2`. Full-width FF writes replace
the guard; a write to either 16-bit FF register leaves it unchanged.
Compact `NEG` and `ABS` to DATA use the signed 40-bit input. The word
form tests zero above the discarded low word; all forms limit before
applying the store's `SR1` shift.
In the qualified sequential form, the two operand captures can update
`X1` even when their later result gates veto the FF or accumulator
write. The following word `MOVE` samples only `FF2` at execution.
The two-DATA form captures both old addresses before the next sequential
slot stores. Same-parity reads from one interleaved DATA bank stop
before the MAC result. The following word `ADDC` consumes the MAC carry;
it publishes flags before limiting and shifting the value for DATA.
The `R2` and `R3` postmodifiers use the cached `RM2` alignment in implicit
modulo mode. An instruction that writes `RM2` also refreshes that cache.

An unallocated opcode in the second slot of a recognized sequential
fetch can be omitted before issue. It contributes neither effects nor
a clock. The lift handles the unallocated compact arithmetic selectors
in a proved fallthrough region ending at one return. It does not
recover redirects across the displaced issue addresses.

For compact `ADD` with a half result and a first operand selector `30` or
`31`, the unbound input is zero and the other word supplies the result.
The accumulator `ADD` form with a postincrementing DATA input and selector
`30` or `31` in the second position instead sign-extends the DATA word. It
reads the incoming address and updates the pointer without writing X.
In signed compact `MPY`, selectors `30` and `31` in the first position
mirror the other accumulator-half input and do not write X. With a
postincrementing DATA input first, these selectors in the second position
supply zero but do not suppress the first input's DATA read, pointer
update, or X latch write.

These interpretations apply to sequential issues and parallel issues with
a NOP peer; they do not assume a source for tokens in an active pair.
Either sequential slot and the parallel left lane use CE1 and X1. The
parallel right lane uses CE2 and X2. Address enable can reserve DATA and
update the pointer and any connected X latch even when CE vetoes the
arithmetic. Arithmetic updates its own lane's flags and preserves any
already-set L bit.

In the compact `MPYR` and short `ADDC` pairs with a disconnected right shifter,
only the right address phase is active. It can decrement `R1` without reading
DATA or writing a shift result. If the multiply also updates `R1`, the right
decrement wins and the issue stops before either DATA operand is fetched.
The non-updating peer does not reserve a DATA read.

Compact signed half-register `CMP` sets Z and M from the signed comparison
and clears V in its issue lane. It preserves the lane's other arithmetic
bits and the other lane. CE feedback samples the incoming flags before
the comparison replaces Z and M. An unqualified compact `POP EST` or wide
absolute DATA `LOAD EST` instead replaces the low fifteen status bits
with a DATA word. `POP EST` reads at the incremented word-addressed `SP`.
The new flags are visible to a conditional branch in the next issue.

Compact `MOVE PSTATUS,*Rn` uses address enable for the DATA read and
status write. A qualified parallel-right issue uses CE2; either
sequential slot uses CE1. The DATA word replaces the low status bits,
and the instruction restores the live counter and CODE bounds from the
first saved loop frame. Postmodification applies after sampling the
address, even if the result predicate is false but address enable is set.

For the covered wide logic and extract selector-zero routes, the address
reservation and operand fetch sample the same physical issue slot, not
necessarily the same address. Slot four takes the low address from `PSTATUS`.
An immediately older covered compact status load publishes between those
samples: the reservation uses a capture before that load, and the read uses
the newly published status. At an empty slot-zero entry the corresponding
low address requires explicit tracked state (`SELECTOR_LOW_AT_ENTRY`);
there is no implicit reset address. A paired request samples its upper
address separately rather than adding one. At empty slot zero the covered
selector-zero upper word reads `A0L`; an independent encoded upper request
instead requires its own tracked address. Early address admission can let
the pointer updates and reads proceed even when late CE vetoes the result.
The lift requires an issue window that rules out contending writeback.

The covered implicit wide `LOAD` uses separate operand-fetch and
writeback address inputs. The low write takes its tracked ingress word;
the upper write uses the accumulator low word for the physical issue
slot, not the low address plus one. The lift requires empty entry at
slot zero or a proved single idle prefix, explicit address-admission
history and an isolated writeback window. Operand fetch and early AGU
updates still occur when late qualification vetoes the write.

The covered wide indexed `SUB2` updates `R0` by `RN0`, but reads the
DATA pair at old `R0` and its successor. The packed halves do not share
a borrow; only the upper difference is written, to `A4L`. The covered
saved-`LSA1` `ADDC2` uses the full saved address and reads DATA at old
`R4`; its late result replaces the early update to `R4`. The covered
`PSTATUS` subtracts sample status at operand fetch, subtract a signed
DATA word or the whole accumulator, and write the upper result to `RF0`.
These forms require an isolated issue window. Guarded DATA reads retain
the old-writeback arbitration and do not publish operands on a bus stop.

Wide `INSERT` through a displaced DATA descriptor samples its two words
alongside the FF2 operand, then inserts the signed accumulator half. The
full result remains in the selected issue cell independently of the
high-word FF2 write. Status uses the issue's retained input bitmap. DATA
reservation can stop the issue before either result becomes visible.
Detached signed `EXTRACTS` also produces an issue-cell result without an
architectural register destination.
The covered detached shifts likewise publish a full result while using
the selected slot's retained bitmap. Arithmetic carry is independent
of the bitmap's ordinary flag writes. A shift through the open
accumulator port samples its global 40-bit backing instead of a slot.
The disconnected saved-bound word forms still fetch the count from
DATA, but do not run a shifter. Their writeback takes the high word of
the previous result in the same issue slot, to FF1 or to the separate
IOSPACE descriptor word. The connected IOSPACE source reads that word
and shifts it; it does not read USER_IO.

Wide extended and unbound guard-source `CALLABS` reads only DATA word
`0xffff` and zero-extends it to a CODE word address. The encoded literal
and adjacent DATA word do not drive the target. CE1/CE2 address enable
can redirect and decrement `SP` by two without writing a link. Execution
enable also writes the link to old `SP` and `SP-1`. The call retires
at most five exposed issues but saves two CODE words per encoded delay.

Compact `TRAP` in either sequential slot or with an inactive parallel peer
stacks the ordinary next CODE word address, high word at old `SP` and low
word at `SP-1`, then uses the decremented stack pointer. Sources 2 and 3
redirect past the next framed issue without executing it. Source 1 selects
its vector when no trap is active and skips an issue when accepted inside
another trap. Duplicate sources 1 and 2 and nested source 3 are ignored.
Sources 4 through 255 redirect through `INTBASE` without changing the
nesting state. Vectored targets are indirect CODE word addresses, not
assumed fall-throughs.

Block repeat uses four numbered frames. A compact register count is sampled
after the next issue; address-stage counts preserve their DATA read or address
update, and publish the count and bounds at execute. Immediate bounds publish
separately, before any dynamic execute publication at the same issue. The
Carmel loader plans each phase at a physical issue; the lifted frame owns the
pending values. Loop bounds and restart targets remain CODE word addresses.
Immediate `REPEAT` adds the encoded displacement to the issuing CODE word
before clearing the low address bit of the end bound. Either parallel slot
uses the fetch's first word as its origin; a sequential right slot uses its
own odd word.
For `REPEAT R3`, a zero count stops after publishing the bounds. An odd
bound only becomes a terminal issue if it is an actual sequential slot.
The lift admits a following write to `R3` only when classified as a D2
write, before the count is sampled. A write one issue later does not
change the count, and an unclassified write or transfer is rejected.
The wide register-count form reads at OF. That sample excludes the
immediately preceding issue's classified EX write, but includes a
classified immediate D2 write in the following issue. Unproved adjacent
writes and transfers are not treated as sequential register reads.
For wide `REPEAT CE1 *R0++`, the earlier address admission permits the
postmodifier and one DATA word read from old `R0`; that word supplies the
OF count. The later CE update neither cancels that loop nor starts a
loop whose address stage was skipped.
For a paired compact `MPYUS` and `REPEAT R3`, the earlier address gate
reserves `R7+RN7` and old `R3`, applies the R3 postmodifier, and latches
`X1` or `X2`. Only the later result gate can publish `A5H` and the MAC flags;
it cannot revive an operand fetch that was not admitted. The loop count
uses the postmodified pointer without waiting for the MAC result.
At a terminal issue only the active top frame can retire. An already-selected
redirect belongs to that terminal issue; an adjacent terminal issue cannot
consume it. A tail with a single established restart target uses a direct
edge; a saved or ambiguous restart uses the active frame's address.

For covered compact and wide loop transfers, `CONTINUE` decrements the
active numbered count before its exposed issues run. It restarts at that
frame's start only while a count remains; otherwise it branches to the
encoded exit. `BREAK` samples its predicate before its exposed issues and
pops the frame after them only if taken, without decrementing the count.
Wide encodings expose at most three issues for `CONTINUE` and two for
`BREAK`.

For a compact conditional/unconditional direct transfer pair with selector
zero or one, the fixed result picks one branch. It retires the lesser
encoded delay, plus one issue for selector zero with right delay three.
Both encoded targets must be distinct, forward, aligned, backed CODE
fetches past the maximum delay window. The loader admits only NOP and
independent low-accumulator increments in the bounded peer window, and
requires bounded speculative target fetches even on the unselected path.

The zero-delay external-condition `GOTO` and `CALL` forms, in an
unqualified wide issue or compact left slot with a NOP peer, test
`I0`–`I3` or their complements. `carmel_sample_gpp()` is a board
input operation: the low four bits of its byte result supply the pin
levels, with one sample per executed predicate. It is not a read of
`EST` or `CETBL`. An image with no input provider can explicitly set
`carmel_gpp_disconnected=1` on these issues; neither polarity is then
asserted and no callback occurs. Without that context, the sample
remains in the lifted program. Unassigned selectors 31 and 59 do not
sample the board. An untaken conditional `CALL` still stores the
link at old `SP` and `SP-1`; only a taken call decrements `SP` and
transfers. Speculative fetches are not architectural edges.
The compact zero-delay `CALL EQ1` with a NOP peer tests the incoming
lane-1 zero flag and follows the same link-store rule.

The covered CE1 wide `LOAD` execution ports are enabled by the address
stage (`CE1` or `CECFG1.AEN`), not by the late result predicate. This
includes the fixed FF1, X1, MINMAX, CECFG1 and USER_IO ports and the
loop-control ports. PSTATUS loads restore the live counter and bounds
from saved frame 1. Split DATA inputs form an even 24-bit CODE address
from the first word and the low byte of the second; the address updates
the live bound and the saved bound selected by PSTATUS. Neither indirect
input advances its pointer. BTR1 instead needs a true late predicate,
even when AEN permits the PACFG update. The early EST view does not
replace the retired status word: CE feedback and the following compact
INC use the guest flag state, not the debugger-visible EX transient.

The four `LOADCE` routes write the selected configuration registers and
truth-table bytes when address qualification permits it. The complemented
form inverts only the upper truth-table byte. Both banks sample the same
incoming `EST` before either publishes its new CE bit; an unselected
static bank retains its latch. A pure `NOP` takes one further feedback
step for dynamic banks without changing arithmetic flags or static
latches.

Wide signed `EXTRACT` into `CETBL` takes a signed word from `ECFG`,
`CECFG1`, or `FFTV` and writes the low word of the sign-extended field.
It updates Z and M, but both CE banks sample the incoming flags and old
table. The next issue can use the new table.

For the wide long-DATA extract with a word source and a long DATA descriptor,
the three pointers update before bus arbitration. The extract reads both
operands at their old addresses and writes the zero-extended result to the
old destination. A carry-only wide shift can reserve the same number of
DATA words without driving a store. Both operations publish the CE bits
from incoming flags, independently of the arithmetic flags they update.

Unqualified compact `BANKXCHG` swaps selected `R`/`RN` pairs and
their two-bit `PACFG` fields, and selected `RM`/`RL` pairs, with the
shadow bank. It does not access DATA. Bit 1 additionally exchanges the
whole accumulator and `EST` with their shadows: `A3` in the right
parallel lane, `A2` otherwise. The supported parallel peers are NOP
and unqualified register `CMPU`. A result exchange saves the incoming
`EST` and restores the shadow word in place of the same-issue compare
flags. Without a result exchange, the comparison publishes its own
C/Z. Compact `CMPU` updates CE using the incoming feedback, not the
comparison's newly produced C/Z. For the qualified compact form with
address mask `0xd01` and an accumulator/`EST` exchange, the address
dispatch uses the rail and address bypass sampled five issue clocks
earlier. The accumulator and shadow `EST` exchange additionally requires
the current EX rail. On veto the incoming CE bits survive, and a
parallel comparison still publishes its C/Z. The younger address gate
sees the sampled rail, not the restored or retained `EST` bits.
`kuna_carmel_phase.rs` binds the older sample before SSA; it rejects a
qualified read if any incoming path lacks enough modeled issue clocks.
An unqualified wide direct `GOTO` without a delay slot records its own
issue clock and three refill clocks. The phase pass carries those samples
across that modeled redirect instead of requiring adjacent CODE addresses.
The covered compact parallel `GOTO EQ2` with one delay issue shares the
slot clock and three refill clocks on both outcomes. The phase pass
accepts those edges only if the decoder proved one slot clock; otherwise
it discards the branch's samples and retains the existing status effects.
The unqualified absolute DATA `LOAD EST` advances a proved single-read
clock: admission uses the pre-load rails, while the low 15 bits of the
loaded word replace `EST` for subsequent clocks. The marker authorizes
only that one read, not arbitrary DATA effects.

For the compact qualified rounded `FF1`/`FF2` multiply to a DATA word,
admission reserves the old `R7` address, advances the pointer, and
samples the first factor into the lane's X register. The later EX
predicate gates the DATA write. The covered unqualified wide
`MOVE FF2,A0L` supplies its new value to this operand-fetch stage
without an intervening issue. The rounded port uses a 16-bit quantum,
or 17 bits with `ECFG.SR1`, and rounds ties upward.
This store can consume a proved incoming address sample, but does not
contribute to the proof of a later sample.

Parallel compact `MOVE` from two high accumulator halves to DATA samples
each address gate separately from its EX result predicate. Admitted
addresses reserve their ports even when a store is vetoed. Two enabled
stores to the same word, or two reservations on the same interleaved
port, stop before either write commits. Unqualified lanes bypass both
gates; enabled lanes apply the signed `ECFG.SR1` shift before writeback.

In the paired `MPYUS` long and `ADDABS` short store, the long reservation
uses the incoming pointer and its physical successor, regardless of
postmodifier. The multiply reads `X1` and `RN6`, while `ADDABS` reads
its own DATA word. SR1 shifts the complete signed long before its
two-word split. A long and a short can share a flexible-bank word
when the bus has room; the right short retires after the long.

For two compact `MPYSU` long stores, the left DATA operand is sampled
into `X1` from the old `R4` before either write. The right multiply uses
its own two `A0H` inputs. Four reservations need two ports on each bus:
both pairs can straddle the seam, except when both claim the same
interleaved ports.

In the qualified `MAX` and `SUBC` pair, MAX compares unsigned 40-bit
inputs and shifts a strict right selection into `BTR1` before DATA
arbitration. The short subtract uses the incoming right carry and
the DATA word captured before its source postincrement. A port stop
can leave the trace and pointers updated without publishing either
DATA result or the new `EST`.

The mixed signed/unsigned compact multiply fetches a signed word at
old `R7` and an unsigned word at `R2+RN2`. Address admission advances
`R7`, but the later predicate alone writes the product's high word
to `FF1` or `FF2`. A following operand-fetch consumer sees the older
FF value, while an EX consumer sees the completed write. One intervening
idle issue makes the new value visible to operand fetch. Lowering
binds the operand to a proved phase on every incoming path rather
than assuming textual instruction order.

Signed immediate `MOVE` distinguishes the early address-qualified ports
from late DATA or accumulator results. The indexed store captures the old
address and updates the pointer when AEN permits it, even if the late
predicate vetoes the store. `ECFG`, `MINMAX`, CE configuration, `PSTATUS`,
`USER_IO`, and `PACFG` use their connected control ports. `PSTATUS`
refreshes the live counter and bounds from saved frame 1; the immediate
`USER_IO` port writes the full word. `OP3` discards the signed value but
still publishes flags. CE-qualified writes to `A0L` and `A1L` use the
retired result predicate, not AEN. An immediate write to `EST` changes
only the transient EX view.

Qualified compact literal `MOVU` to `RM0`, `RM2`, `RM4`, or `RM6` uses
the five-clock address-admission sample, not the later result predicate.
An admitted issue writes the literal and refreshes modulo alignment.
The parallel right lane selects CE2; the parallel left lane and
the independently executed sequential right slot select CE1.
The issue publishes CE feedback on either path without setting ALU flags.

Accumulator-address `SWAP` samples the decoder's eight-way issue slot.
Its incoming slot is explicit lift state, not derived from CODE alignment.
The phase pass advances the slot at each proved clock, including known
redirect refill clocks. Every path to the sample must prove the same
offset relative to entry; unmodeled clocks and differing offsets do not
become an assumed slot zero.

The address selector picks a word from a padded accumulator bank. The
read uses the pre-result address. The late store writes the incoming
register word through the new address when that word aliases the result.
The CE1 form admits the DATA read using the earlier address sample or
its address override. The later result predicate does not reopen a
vetoed read and suppresses both writes when false.

Physical operand and status cells are indexed by the same eight issue slots.
A cell sampled without a producer in the current issue takes the retained
value in that slot, not a constant implied by the mnemonic. The entry cells
are explicit incoming state. At a control-flow join a cell remains bound
only if its physical slot is proved and every incoming path preserves or
explicitly writes that cell.

For the immediate-first-operand wide `MAC` routes, operand fetch latches
`X1` from DATA: slot four selects `0x0010`, slot five selects `0x0000`, and
the remaining slots select `0xffff`. The signed-by-unsigned route updates
the two-word result low word first. The rounded MINMAX route rounds ties
upward; the FF2 route samples its addend before the previous issue's late
write becomes visible. The scheduled DATA lift refuses an unproved overlap
between operand fetch and an older store rather than reading already-written
DATA.

In a proved straight-line DATA window, operand fetch one or two issues after
a word store still reads the old word. At a distance of two, the read and
write reservations nevertheless share the same physical buses. The lift
checks those reservations before moving the store past the younger read.
At a distance of three, the read observes the published word. The ordering
preserves consecutive stores and suppresses an unpublished write if the
competing operand fetch stops.

A wide DATA XOR samples the original result address and every operand
address before applying its pointer updates. A long operand reserves both
words even though the result commits a single word. The lift checks the
same-issue reservations separately from any overlapping older write.
For the short writeback forms, FFT compares the magnitude of the low
result word's signed upper six bits with the full unsigned `FFTV` word.
The long operand's high word still contributes to the ordinary ALU flags.

The wide DATA-input arithmetic shift reads the signed source word and signed
shift count from separate captured addresses. The count pointer advances
before arbitration; the shift still uses the word at its old address.
The high result word is written to the saved loop count `LC1`, not `LC`.
The word logical shift uses the old DATA count and preserves the live
first carry for a zero count. The saved-count `ADDC2` adds the second
carry to the upper data word, not to the unaligned low bit.

Qualified rounded multiply separates address admission from result enable.
The first five issues use explicit incoming admission samples; after five
proved clocks the sample comes from the preceding issue history. An admitted
connected operand fetch can update `X1` even when the result is disabled.
An operand-token peer redirects the words into prepared inputs instead;
multiply uses the retained cells of that physical slot.

Qualified MAC1 subtraction can advance its DATA pointers and latch `X1`
without publishing the late result. The postmodified pointer and the old
word used by the multiplier are separate values. Long DATA writeback
uses the original address pair; the register-result route can overwrite
its own postmodified pointer only after result enable. An enabled result
targeting `EST` instead raises register-write contention before CE
feedback publishes.

These late routes require a proved straight-line window of idle issues
around the result. A processor specification can set
`carmel_entry_pipeline_empty=1` at an entry known to have no pending
physical issues. It does not initialize the retained cells or CE samples,
and does not waive any checks at successor issues.

The covered compact carry branches read the live execution word, not the
architectural `EST` operand port. The lift uses the explicit `EST_LIVE_IN`
input only on a path from the actual function entry, before a modeled
instruction has published status. It then follows the status produced by
the admitted idle, compare and increment issues. Unknown producers and
unproved edges cannot fall back to the entry input. This input does not
initialize architectural `EST` or the older address-admission samples.

Qualified bank exchange uses the saved address-admission sample for its
pointer, modulo and configuration exchange. The wide late selector tests
the live execution word separately before swapping the accumulators and
saving the outgoing status. The incoming saved `EST` is published after
the first following idle issue's status computation. These forms require
a proved idle window; they do not infer how a busy neighbor would sample
or contend with the individual stage writes.

Signed extraction with an inactive result port can still update flags using
its retained ALU bitmap. The operand and status cells are separate from the
architectural destination; a disconnected result does not imply no state
change.

The covered wide `ADDL` result ports distinguish global retained
accumulator backing from the operands, result, and status bitmap
associated with each issue slot. The covered guard `SUB` uses the full
physical guard word, including its hidden high byte, both when sampling
the operand and when publishing the result. A raw guard byte is not a
substitute for a proved physical word.

A sequential right self-increment writes its high half independently of the
preceding left slot. The separately issued operation uses the sequential
flag lane. Compact field operations keep address modification, bus
reservation, and result writeback distinct: a sequential long descriptor
can consume both words while reserving one, unlike the corresponding
parallel primary port.

Unqualified wide `RESET` applies control-field masks at D2, clearing only
the six low bits of `ECFG`. The retirement check follows decoded issue
boundaries and counts the two slots of a sequential fetch separately.
It proves the four older issues,
or traces their contents back to a function entry. At a nonzero entry
at least two older issues are required to exclude the startup alias. The
physical CODE-zero issue can survive in RA when it immediately precedes
RESET. A covered register-only compact `INC` or signed `CMP` at CODE
zero in RA or already in EX runs after the execution-control reset.
It publishes fresh lane flags after the EST clear; the increment also
uses the new ECFG.
An older literal DATA write already in WB still retires with the old
shift configuration. These execution effects do not move the PACFG
clear ahead of address updates.
An indexed copy already in EX reads the DATA value captured at OF,
before a same-clock older WB store can overwrite it. It uses the reset
shift configuration and publishes after that older store.
An older unqualified indexed DATA copy or signed DATA load in RA or OF
retains its address updates under the old PACFG but does not read DATA or
publish its result. This suppression requires a straight-line path to
RESET; a path bypassing RESET must keep the original operand and writes.
Covered register-only `INC` or signed `CMP` in a canceled RA or OF slot
leaves both the destination and its lane flags unchanged.
A surviving `LOAD CE1,X1,A0L` at EX uses its earlier address admission
with the forwarded accumulator word; RESET still clears the CE feedback.
The first two issues of a proved entry window have no older flag or
static-latch producer: the dynamic LUT selects bit zero and static
admission is closed unless bypass is set. Otherwise the five-clock
admission history must be proved. RESET suppresses both the X1 write
and its feedback when it cancels RA or OF.
An unproved window is not lifted as a serial register clear.

The compact signed DATA load into `A2` postmodifies `R0` or `R1` by
its corresponding `RNn`. Its sign-extended result updates the active
lane's flags without clearing sticky L or the other lane's flags.

The compact signed DATA `MOVE` with indexed destination and fixed
source postincrement captures both old addresses. The address stage
advances the two distinct pointers even if late CE blocks the store.
The stored word is arithmetically shifted by `ECFG.SR1`, and the copy
does not set ALU flags. Two update requests for the same pointer are
not this legal route.

The unqualified compact `MOVE` short literal to `A5H` zero-extends the
five-bit source. It leaves `A5L` and the guard intact and sets zero in
the physical result lane without clearing sticky L. An unqualified
`MOVE FF12,*R0` captures one DATA word without changing `R0` and
forwards it to a following `MOVE *R6+=RN6,FF12`. The idle peer chooses
which physical FF register the active slot uses. The store postmodifies
`R6`, writes its old address with the `ECFG.SR1` word shift, and leaves
the arithmetic flags intact, as does the load.

The qualified sequential right `MOVE` samples `FF2` at operand fetch.
Early CE1 admission captures old `R6` and applies its indexed update;
the later CE1 result gate independently controls the `SR1` DATA store.
The explicit modulo window uses all sixteen bits of `RM6`.
The implicit window uses the saved alignment mask and a signed sum
before truncation. A guest write to active `RM6` refreshes the mask; its
entry value is not inferred from `RM6` alone.

Sequential `ADDABS CE1,A5,*R0--,A3` captures the old DATA address
and decrements `R0` at early admission. The late gate can still veto
the accumulator write. A signed DATA word adds to the magnitude of
the full 40-bit `A3`; `A5` gets the wrapped result even when automatic
limiting suppresses sticky loss.

A compact long `MOVE` from saved `LEA1` addresses DATA at `Rn + RNn`
without modifying `Rn`. `SR1` shifts the zero-extended 24-bit saved
address as one value before storing the low and high words. The two
16-bit word addresses wrap independently.

Sequential `SUBC CE1,*R7+=RN7,A1L,R7` uses old `R7` as both the
right operand and the DATA destination. It subtracts the incoming
borrow, sets flags before limiting, and applies `SR1` to the full
signed result before extracting the stored word. This single DATA
write does not interrupt the established issue history. The next
`MOVE CE1,*R0--,INTBASE` uses its own early admission to decrement
`R0` and the newer flags to decide whether to write. If the two
addresses alias, the right store retires last.

For covered compact long arithmetic with an inactive peer, the widened
result determines status before limiting. A long DATA write publishes two
16-bit words and wraps its second address in the DATA bank. A qualified
`CLRBTR` clears only its physical backtrace port; a veto preserves it.

The wide MAC flag sink computes on a full-width addend of -1, without a
DATA read or write. The fallback word lane sign-extends DATA at `0xffff`
and aligns it to bit 16 when `ECFG.MS` also doubles the product.
For MACR on this lane, rounding ties upward precedes flag calculation;
`SR1` moves the rounding boundary to bit 17. For unrounded operations
`SR1` does not enter flag calculation. Limiting and the final DATA
shift select the stored word separately from the arithmetic flags.
MACSU bypasses DATA limiting.
The unqualified `MSU FF1,*R5++` source pair samples DATA at the
old `R5` and latches `FF1` into `X1` independently of the result port.
The result multiplexer selects a complete `A5` update, the flags-only
lane with addend -1, the fallback DATA word, or the high-word result
into `A0L` without changing its high half or guard.

Wide nonaccumulating multiply has its own result mux. Guard and
disconnected control selectors discard the product without driving
arithmetic status; they do not suppress an enabled first-input fetch or
its `X1` latch. The full flags-only lane uses the product without a MAC
addend. The narrow flags-only lane and the `FF1`, `X1`, and saved `LC1`
word results instead test zero after dropping the low word and report
extension and narrowing loss separately. An explicit `X1` result
supersedes its earlier operand latch. The extra literal connects to the
second input only; the corresponding first-input selector reads DATA
at `0xffff` and latches that word. `MPYR` rounds ties upward. `SR1`
moves the rounding boundary and shifts the stored pair on the long
DATA port only. A qualified long DATA result captures the old pointer
and performs the address update and operand latch when AEN allows
them, even if the execution predicate suppresses the result and flags.

The unqualified `A0` multiply routes with short DATA inputs reserve
the original pointer addresses and postincrement before operand fetch.
When both reads contend for a restricted bank, both address updates
survive but neither `X1` nor `A0` changes. The first DATA input latches
into `X1`; a DATA operand in the second input does not. The mixed
product zero-extends its first word, sign-extends its second, and
bypasses ALIM. The signed accumulating pair uses the full signed `A1`
addend and enables ALIM.

The register forms sample `FF1` at operand fetch. An adjacent early
`MOVE` or `LOAD` forwards its new value; a late `EXTRACTZ` does not.
With one intervening issue, the late value is visible as well. Only
the first multiplier input can latch `FF1` into `X1`.

The short absolute DATA product writes the high word; its EQ test
examines the entire product above the low word, including the guard
bits. A long absolute DATA product tests the full product for zero,
as does the accumulator result. Both DATA ports apply `SR1` after
testing zero; the long port writes the shifted low word first.
`RN5,*R4--` route samples DATA at the old pointer and decrements `R4`;
`RN5`, not the DATA operand, drives the early `X1` latch. The `A1H`
result changes only that half. A connected `FF1` first input loads
`X1`, whereas accumulator halves and the literal square bypass it.
Unqualified register square forms use the same 16-bit word for both
multiplier inputs. The signed and unsigned `A1L` forms leave `X1`
alone; the unsigned `FF1` form publishes that word to `X1`. CE feedback
samples incoming EST, before the product updates its arithmetic flags.
The DATA square reads the word at the old `R0` once, latches it in `X1`,
and advances `R0` by one. Its implicit modulo window is aligned to a
power-of-two span; the explicit window uses `RL0`. The rounded
accumulating form adds signed `A2` to the square and rounds ties upward
at the 16-bit boundary, regardless of the rounding-mode bit.
An unqualified signed `MOVE` from `X1` to `A3` sign-extends the
published word into the whole accumulator.

The unqualified saved-loop `ADDC2` routes zero-extend the full 24-bit
saved address and add a signed word plus incoming carry 2. A word
result tests zero above the low half; a long DATA result tests the
whole sum. The word store samples DATA at `R7+RN7` without changing
either register. DATA destinations are displaced from `R7` and apply
the `SR1` shift after computing flags; a long store writes low then high.
CE feedback uses incoming EST.
An unqualified literal `MOVE` to `RN7` writes the full 16-bit index,
without applying the DATA store shift or changing arithmetic flags.

The supported CE-qualified wide `DIVIDE` forms distinguish a short absolute
DATA operand from a literal and from a long absolute DATA operand. Long
DATA contains the low word first; the second word address wraps. The trial
subtract tests the signed 40-bit dividend after doubling it, before
truncating the result. Low, high and guard accumulator views select different
physical windows. In the admitted A0 views, the result can reach part of A1
without overwriting the remaining halves of A0 or A1. A CE veto suppresses
all of those result writes.

The CE2 address-only destination decrements `R2` by one under CE2 or its
address override; it does not read or write DATA. The disconnected long
result instead reads both DATA words starting at `R2+RN2`, wrapping the
second word address, without modifying `R2` or publishing a result.
Both routes preserve arithmetic flags while advancing CE feedback.

Unqualified wide `DIVTRACE` with word or long DATA selects signed inputs
at the physical port width. Two short DATA ports align their words at bit
16; when a short dividend is paired with a long or accumulator divisor,
the short dividend starts at bit 0. A successful trial subtracts before
doubling and appends one to the selected BTR (including equality); a
failed trial doubles the original dividend and appends zero. The result
port writes either the high word or the low-first long pair. SR1 does
not shift these writes. Both DATA reads must be admitted before the trace
or remainder can be published.

The covered CE-qualified compact register `ADD` and `OR` forms decode
the X source selector separately from the physical ALU. Selector 14
reads `X1` on the primary ALU, including a sequential right issue, and
`X2` on the secondary ALU of a parallel packet. Selector 15 explicitly
reads `X2`. For the covered half-result `ADD`, the signed word sum
drives the selected accumulator half and the physical lane's flags;
the other half and guard are not written. Whole-accumulator `ADD` sign
extends the inputs, while `OR` combines their unsigned bit patterns.
A CE veto preserves the result storage and arithmetic/logic flags
without suppressing normal CE feedback.

The covered wide reversed subtract and add-absolute forms bind the
short right source independently of the full left selector. Short
selectors `0x7d` and `0x7f` supply zero on these operators, but are not
ordinary `ADD` sources. Selector `0x7e` samples signed `FF1`, not the
`FF2:FF1` pair. Reversed subtract swaps the inputs before applying the
borrow from the selected incoming carry bank. Add-absolute takes the
magnitude of the encoded left input. ALU flags describe the unscaled
40-bit result, with a word destination ignoring the discarded low bits
for the zero test. DATA writeback applies `ECFG.SR1`; a word writes the
high half, while a long writes the low word first and wraps the next
DATA address. The postincrement form writes the old pointer's address.
A false predicate suppresses DATA writes and arithmetic flags, but the
pointer still advances when the selected CE address enable is set.

The compact rotate forms with indexed DATA still run their address
generators on the secondary ALU of a parallel packet. A permitted
postmodify updates the source pointer and any encoded destination
pointer, but the secondary rotate reserves no DATA read or write port
and does not replace its arithmetic flags. The primary word rotate
reads the old source address, shifts through the primary carry, and
writes the indirect DATA result only when its CE predicate allows it.

Compact `NEG` and `ABS` with the connected `FF12` input can write indirect
DATA through `R0` with an inactive right lane. `FF2:FF1` enters the
40-bit adder zero-extended. Flags describe the unshifted arithmetic
result; saturation and auto-limit set the loss bit, and `ECFG.SR1`
shifts the limited value before its DATA words are selected. The short
port writes the high word. The long port writes the low word at `R0`
and the high word at the next 16-bit DATA word address. Neither changes
`R0` or `FF12`.

The supported compact signed `MOVE` long DATA selectors use the
nonmodifying `R6 + RN6` address, independent of the encoded upper selector
group. The low word comes first, and the next word wraps in DATA space.
Accumulator input sign-extends the two words to 40 bits; accumulator
output uses the full 40-bit source for shifting and limiting before
storing the two result words. A false CE2 on the covered parallel
store preserves both words. The saved loop-address store zero-extends its
24-bit input to the pair; the reverse route ignores the high byte and
clears the low address bit, updating both live and saved loop starts
even on a CE veto. The separately addressable sequential right store
does not execute its left neighbor; on entry at that left issue, the
qualified indexed ADDC retires as a separate read-modify-write.

The wide signed `MOVE` DATA mux supports the indirect and postincrement
routes with at least one long DATA operand. It samples both old word
addresses. Each postincrement uses its own operand's stride, one for a
word and two for a long, with the selected pointer's address mode.
The source is a signed word or a low-word-first long; the saved loop
start and end sources instead extend their unsigned 24-bit values.
`ECFG.SR1` shifts the sampled value before storing it. A long write
uses the low word at the old destination and the high word at the next
wrapping DATA address. A short destination takes the high word of a
long source. CE can permit address generation and operand fetch while
vetoing the DATA write. Arithmetic flags stay unchanged; CE feedback
is still published. A pair of postincrements of the same pointer
remains unimplemented rather than assuming that both updates retire.

For the signed `MOVE` register result, a whole accumulator supplies its
upper word to the selected accumulator half. The result flags use the
guard byte and upper word together. Saturation mode can suppress a new
limit flag without clamping the word or clearing a prior limit flag.
By contrast, the `X1`/`X2` and `FF1`/`FF2` latches accept an unshifted
half-register or DATA word when the address-generation path is enabled,
even if CE vetoes the arithmetic result. Their DATA routes read the old
pointer, and the latches leave the arithmetic flags unchanged.

The supported compact paired stack routes allocate two DATA words.
`PUSH` writes the first source at old `SP` and the second just below it;
the open second selector supplies `0xffff`. `POP` consumes the top word
for the second selector and the next word for the first. A connected
`ASTATUS` result writes only its low two bits, and an open first selector
discards its word without changing the stack stride. `FF12` on these
routes is `FF1` followed by `FF2`, not a single accumulator write. The
register pairs use `R0` with `R4` or `ASTATUS`, `ASTATUS` with `R4`
or an open second source, and an open first destination with `R4`.
`R0,R4` POP uses the right lane; `FF12` PUSH is a left sequential issue.
The other covered routes use the left lane with an inactive right lane.
These compact ports do not inherit wide-pair `EST` or predication effects.

A compact accumulator `PUSH` stores the high word at old `SP` and the
low word below it. The guard is not stored. FFT mode sets the sticky
request if any of the high word's top six bits are set. Compact
accumulator `POP` reconstructs the two words and sign-extends the high
word into the guard. It sets zero and sign from the complete restored
value. A marked wide `POP` to halves of distinct accumulators leaves the
other halves and guards alone. It computes zero and sign for each word
in its own flag lane. For these accumulator forms, CE samples incoming
feedback, before the new stack flags are published. A wide pair aimed
at two halves of the same accumulator has result contention and is not lifted.

In the covered compact parallel logic routes, a CE veto does not
suppress DATA address generation when the physical lane's override is
enabled. Two postincrements of the same pointer capture consecutive
addresses. Both lanes sample data before publishing results or updating
status. Full accumulator writeback wins over a half of that accumulator,
and two half writes can both land, but both cases stop for contention
when the overlapping result ports are enabled. `X2` has separate
storage but shares `A0`'s contention selector. The paired `FF12` MAC
result supersedes a direct `FF1` or `FF2` write without stopping; the
suppressed word result still contributes its lane's status. Two
enabled paired FF writers contend after the right result lands. The
modeled contention path stops after register writeback and before
status publication; it does not fall through. Two unconditional
writes to the same direct FF word remain unimplemented.

In the covered compact two-DATA MAC and secondary `OP1`/`OP2` packets, the
left reads feed temporary ports rather than the multiplier or `X1`.
The unchanged accumulator drives the first status lane. The secondary
operation sees zero inputs and updates only its status lane, although its
encoded DATA address updates still run when CE2 or its address override
allows them. With the covered inactive left slot, the secondary XOR
instead reads DATA and writes the word to the original destination
address when CE2 permits. Other peer and operand routes can exhaust the
physical read ports and are not inferred from these forms.

For the unqualified primary `MPY` forms with an idle peer, only the
first physical multiplier input can load `X1`. Accumulator halves and
`X1` itself bypass the latch; a second DATA or register input does not
replace it. A second `X1` operand uses the incoming latch. Register
sources and effective addresses are sampled before postmodify, including
when the same address register supplies both a DATA address and a
multiply input. Indexed reads use the sum but do not advance the pointer.
An unbound first `OP3` squares the other source: it fetches and
postmodifies a DATA operand only once and follows that source's latch
rule. A dual DATA fetch stops after address updates if both addresses
request the same single-read bank. An explicit `X1` destination publishes
the product's high word instead of the input latch, with zero and loss
flags for the narrow result rather than the full accumulator.
The corresponding unsigned `OP3` DATA form also fetches once and fills
`X1`. Fractional mode doubles the unsigned product; automatic limiting
does not clamp it. In the mixed-sign primary forms with first-position
`OP1` or `OP2` and an accumulator-half source, the other multiplier
input is disconnected. The whole destination becomes zero, the primary
`Z` flag is set, and the `X1` latch is unchanged.

The covered CE-qualified mixed squares paired with a right `OR` keep
address admission distinct from result publication. An admitted
disconnected DATA input still advances its pointer and reserves a read
port. Read-port contention is checked after both address updates, but before
either result. The right `OR` uses the old register value if the left
address lane also modifies that register. It zero-extends its word inputs,
so bit 15 alone cannot set the secondary negative flag. The two result
gates and flag updates are independent.

The covered compact register-half `MPY` forms select signedness separately
for their DATA input and `RN` factor. The DATA input uses the address before
postmodify and fills `X1` or `X2` according to the physical slot. The result
changes only the selected accumulator half, and `Z` ignores the low 16
product bits but not the guard bits. Each slot updates its own status
bank, preserving the other bank and previously set loss bits. In the
paired form, the rounded primary multiply samples its incoming CE1.
The address override lets it fetch and fill `X1` without writing a result.
Rounding adds a half-word bias, including its carry, even with `ECFG.R`
set. The two lanes reserve the DATA reads before either commits a result;
an oversubscribed bus stops before either result or latch is published.

Covered compact indexed multiply forms select the short DATA pointer bank
opposite the long DATA destination. The physical issue lane independently
selects the `X` latch and the `EST` flag bank. Only the first input loads
that latch, even when a second DATA input is fetched. A qualified veto
suppresses the product and its flags; the address override still permits
operand fetch, the first-input latch, and the encoded pointer update.
Paired operations read their inputs before either lane writes DATA, and
the long result uses the captured destination rather than the advanced
pointer.

In the covered parallel compact routes, a qualified left logical shift
writes the low 32 bits to DATA and derives flags from the full 40-bit
shift. Its unconditional secondary `ADDABS` reads `X2` for either latch
selector and writes a half-register independently of the shift predicate.
The primary `SUBC` high-half `RMW1` route computes flags but has no
register writeback. The paired secondary `MPYUS` writes the high product
word to the selected half, not to the primary RMW register.

An open accumulator input on the covered long `ADDABS` route selects the
unsigned `FF12` pair. The stored sum uses the incoming accumulator even
when the paired secondary multiply replaces that accumulator. Secondary
multiply operand fetch updates `X2` and can advance pointers when the
address override permits fetch even though CE2 vetoes the result. The
latch receives the first DATA word, not the second.
In the covered paired DATA `ADDABS`/`SUB`, both lanes reserve their
qualified addresses before result qualification. The short store uses
the incoming source address despite its postincrement. A conflicting
DATA bus reservation stops before either result or status is published.
In these routes, `ECFG.FFT` tests signed bits 31:26 of each qualified
DATA result. A magnitude strictly greater than the low five bits of
`FFTV` sets sticky `EST` bit 14. The test ignores the accumulator guard
and sees automatic limiting and the DATA right shift where applicable,
but not final DATA saturation. The register-half `ADDABS` and multiply
results do not drive this test.

The unqualified sequential indexed `ADD RMW1` to an address or stride
register writes a word sum without selecting the arithmetic flag mux.
Unrecognized compact selectors remain unlifted rather than being
interpreted as inactive slots.

In the compact `OR` with three indirect DATA operands, the two source
bank bits are independent; the destination uses the opposite bank from
the second source. The left and right packet forms use the same address
selection and update their respective ALU status banks. The covered
compact `EXTRACTZ` reads the descriptor width and offset from consecutive
words. The descriptor bank selects the opposite short result bank:
the result is stored at old `R3` or `R7`, and only that pointer advances
by its own indexed stride.

The covered wide `OR` consumes signed DATA displacements in encoded
operand order, beginning with the destination if it has a displacement:
the first operand of this kind receives the low byte, the second receives
the high byte, and a third receives zero. A displaced read uses base plus
displacement without updating the pointer. A displacement postmodify uses
the incoming base for DATA and separately publishes the pointer update.
Both reads use pre-update inputs even when a read shares the destination
pointer. Two source postmodifies of the same pointer are not lifted.

In the covered dual compact arithmetic packets with `OP1`/`OP2`, both
temporary DATA reads use the incoming addresses. The two AGUs still
advance their pointers. With a secondary accumulator result, neither
temporary drives either ALU; the secondary subtract uses the incoming
carry. With a secondary DATA destination, the first left word also
drives the left ALU. The secondary operation can update its status lane
but does not store to the encoded destination. That route requires
operand-fetch context (`carmel_of_route=2`) establishing the first
address on the low bus at that issue, after any earlier pointer updates.
Without that binding the DATA-destination form remains unlifted: a third
high-bus read can stop at operand fetch after the AGU advances and
before either lane writes back.

A secondary compact `LSHIFT` with an `OP1` or `OP2` selector requests both
temporary DATA words but writes neither its encoded destination nor its
flag bank. The paired accumulator `ADDABS` has only its first direct
input connected; the paired word `ADDABS` has both connected. With `FF1`
the shifter requests no temporary reads, and both direct inputs reach
either left ALU form. These requests use the incoming addresses even
when the AGU updates the pointers. A bus-capacity or single-port conflict
stops after the address updates, before the left result or flags publish.

Covered wide `LOAD` forms distinguish accumulator writeback from pointer
and `PACFG` setup. An operand that initializes a pointer does not also
overwrite the encoded bound register.

Compact register `LOAD` programs the two-bit `PACFG` lane in decode and
writes the corresponding pointer in execute. Both ports use address-stage
qualification, independently of accumulator writeback. Sequential slots
use CE1; parallel slots use their respective CE bank. If both parallel
loads qualify, the right lane's configuration reaches the single decode
port before contention stops the packet, and neither pointer changes.

Wide logical operations on address-register words write the saved counter
`LC1`, not the active counter `LC`. The flag-only long DATA form still
postincrements its address register by two words and computes status from
the complete 40-bit result without writing an operand.

The wide literal `ADD` into `A0` from `GB1` zero-extends the incoming guard
byte and sign-extends the literal. With `A0` as the source, the `A0L` result
writes only the upper word of the 40-bit arithmetic result into `A0L`.
Zero status in this word mode tests the bits above the discarded low word,
including the guard. The `EST` destination uses the same word status but
does not write the arithmetic result word.

Wide `SUB RMW2,A0L,*R4` aligns both signed words in the upper arithmetic
lane and writes to the second input's effective address. DATA saturation
and right shift follow the arithmetic status calculation. The split
long-source `SUB` with implicit DATA reads stays unlifted because its
operand fetch can stop depending on issue history. The guard-byte
read/modify/write `SUB` also stays unlifted: without a new flag mask,
prior issues can change its zero status.

For covered CE2 `LIM8` forms, a signed word outside the unsigned byte range
sets sticky `L1` even when the result port is disconnected. Connected
selectors write the clamped word to the input's `RM6` port, `FF1`, or the
saved counter `LC1`; the listing retains the encoded selector names. A CE2
veto suppresses both writeback and the limit flag update.

The unqualified wide `LIM8` form to `RN4` selects a pointer from `R0`–`R7`
or an increment from `RN0`–`RN7` using the low four bits of its extended
source selector. The upper half aliases the lower. It clamps the signed
input to the unsigned byte range regardless of CE and sets sticky `L1`
for inputs outside that range.

Covered wide `LIM` forms use signed flag and accumulator words directly.
The apparent literal selector reads one DATA word through the implicit
operand-fetch route, not from the encoded extra word. The reset route
reads `0xffff` and the routed zero address reads DATA word zero; an
unknown route remains unlifted. A word destination takes a word input
unchanged but takes the upper word of a limited 40-bit accumulator input.
It preserves the other
accumulator lanes, or writes the saved `LC1` rather than `LC` for the loop
selector. A whole-accumulator destination instead sign-extends a word
input or receives the entire accumulator result clamped to signed 32 bits.
The explicit limit does not depend on `ECFG`. Zero uses the selected
result width; sign and extension come from the pre-clamp input and
clamping sets sticky `L1`. The extended disconnected result clears carry
and overflow and refreshes extension and sticky loss without replacing
zero or sign.
Short DATA addresses use the incoming pointer; their signed byte
postdisplacement updates it once. CE vetoes the result and flags, not
address generation when the address override is set.

An implicit DATA transfer to `*R5+=RN5` copies the low word from `0xffff`.
Its long form captures the high word from the operand-fetch route before either
word is stored. Both forms advance `R5` once by `RN5`; the long form uses the
high word's sign and tests both words for zero. `ECFG` neither scales nor
clamps these DATA transfers.

Covered unqualified wide `ADD` and `XOR` select their operand banks from
the result route. The accumulator ADD route reads signed address and
flag words, saved loop bounds, full accumulators, or constant minus one.
The implicit source depends on the operand-fetch route, not the encoded
extra word. A disconnected route supplies zero; the reset route reads
DATA word `0xffff`; the routed zero address reads DATA word zero. The
whole-accumulator ADD sign-extends the word. The long DATA ADD uses one
unsigned word on the reset route and the same word on both input lanes
on the routed zero address. It stores low then high at consecutive
wrapping word addresses. An unknown route is not guessed from CODE
placement. A long input
to a narrow `XOR` result still determines zero and extension from the
full logical value before the low word is written. The covered guard
selectors discard the result and retain arithmetic flags while the
source DATA access postincrements. For `RMW2` with an accumulator half
on the second input, that half receives the result; the first input's
DATA cell is not written.

Selected wide add/subtract word results take the high result word. A guard
byte can feed the low arithmetic lane without reaching this word; zero
status ignores that discarded low lane. The address-register result bank
also changes source routing, including the `RL6`/`RL0` inputs to the `SP`
result and the `FF1`/`X2` inputs to the `RM6` result. A long result retains
both low words and sets loss of precision when the discarded guard is not
a sign extension.

The covered reversed long subtract captures the original `R1` destination
before its displacement update. On the observed operand-fetch route, its
input combines the encoded DATA word with the high word from DATA address
zero. Its other input comes from DATA address `0xffff`. The covered
absolute word subtract takes its first input from `R4` before postincrement
and its second from DATA address `0xffff` on the same operand-fetch route. Both
forms require established operand-fetch context, not a particular CODE
address. The CE1 veto suppresses the long store and ALU flags but does not
suppress the address update when the override is enabled. The disconnected
`PSTATUS` result still runs its DATA address effect. The covered `MSU`
latches its first input into `X1` and sends the high result word to
`INTBASE` without driving arithmetic status.

Covered wide `ROUND` forms capture the original `R1` DATA address before
the indexed `RN1` update. An explicit long `*R1` source samples that word
and its wrapping successor before either is written. The extended selector
instead takes its low input from `DATA[0xffff]`. For a long result, its high
input needs an established operand-fetch context: the reset route uses
`DATA[A0L]`, and the observed subsequent route uses `DATA[0]`. Neither is
the encoded extra word, and an unknown high route remains unimplemented.
The short result uses only the implicit low input and leaves the second
destination word unchanged.
The `FF1` word form instead reads `DATA[R6+RN6]` without modifying `R6`.
When its CE predicate succeeds it copies that word unchanged and publishes
its zero and sign flags.

The long operation rounds ties upward or to even according to `ECFG.R`.
`SR1` moves the rounding boundary one bit higher before scaling the long
result; automatic limiting or unscaled saturation clamps a positive
extension before the store, while arithmetic status describes the
pre-limit result. The two DATA words are stored at the captured address
and its wrapping successor. Unqualified forms execute independently of the
CE table and still publish CE feedback. A qualifier vetoes the store and
arithmetic flag update, but its AGU override still permits the `R1` update.

The plain indirect `ROUND` source samples the words at `R1` and its
wrapping successor without modifying `R1`. The connected `A2L` route
rounds at bit 16 even when `SR1` is set. `ALIM` clamps a positive
extension to `0x7fff`; saturation mode alone suppresses a new sticky
`L` without clamping the register. The two extended result banks
still read both DATA words when address generation is enabled, but
publish neither a result nor arithmetic flags.

Wide `ABS` binds an extended source selector together with its result
bank. The covered accumulator forms take a signed 40-bit `A0` or the
signed constant `-1`. The covered `FF2` form takes a signed word,
computes the magnitude in the upper word of the 40-bit ALU, and writes
back that word. Flags describe the magnitude before automatic limiting;
an input at the negative 40-bit limit wraps and sets overflow. The
implicit DATA forms remain unimplemented: identical CODE and architectural
inputs can produce different sampled words after older issues have run.

Covered wide accumulating multiply forms distinguish guard and control
writeback. The guard adds its unsigned byte at bit 16, or at bit zero
for the shifted-addend variant, and takes bits 16–23 of the sum. It
leaves the accumulator halves unchanged and bypasses automatic limiting.
The signed, unsigned, and mixed products use their own operand extension
and the incoming multiply scale. The square selector reads its other
operand twice and can feed that word to `X1`. A DATA source samples its
effective word address even when its address generator also updates the
pointer. A first DATA operand feeds `X1`; an accumulator-half first
operand does not.

The connected control results accumulate from the old register word
aligned at bit 16. They write the upper result word without automatic
limiting, even when `ECFG.ALIM` is set. The covered rounded control form
rounds ties upward even when `ECFG.R` is set. The routes include `FF1`
through its alternate selector and full-word
`ECFG`, `CECFG1`, and `PACFG` writes. A zero product can leave a control
word unchanged without disconnecting the port. Neither the guard nor
these control results drive the arithmetic flags; conditional-execution
feedback still publishes.

The printed wide ALU selector does not always identify a write port. Direct
`PSTATUS` and `USER_IO` can discard the result, while the covered SUB aliases
write the upper word of an unaligned difference without driving ALU flags.
The `io_space` selector can drive word flags without accessing IO. The
covered MSU `LC` selector updates the saved `LC1`, not the active counter.
An MSU word DATA result tests for zero without its discarded low bits.

The covered wide `ADD` routes drive the real `INTBASE` result and the
primary arithmetic flags. `LSA1` and `LEA1` contribute unsigned 24-bit
values in the low arithmetic lane; `PSTATUS` and `USER_IO` contribute
signed words there. `LC1`, `INTBASE`, and `PACFG` use the aligned signed
word lane. The mirrored open selector supplies zero, leaving an
accumulator input at its full 40-bit width. The result takes the upper
word after ALU limiting; the flags see the sum before limiting, and
zero tests the bits above the discarded low word. Conditional forms
can veto the register and arithmetic flags without suppressing CE
feedback. The bare DATA selector does not read the extension literal;
its address is not determined by the instruction and its lift remains
unsupported.

Covered wide accumulating multiplier control routes also take the high
result word without driving arithmetic flags or applying ALU limiting.
Rounded control results break half ties upward, regardless of the ALU
rounding mode. A saved-bound result replaces only the low word: `MACHUS`
uses the old `LSA1` upper byte as its addend, while `MACSU` adds the
whole unsigned 24-bit `LEA1`. The counter result updates `LC1`, not `LC`.
The `PSTATUS` result clears depth bit two and clears both remaining
depth bits when repeat is inactive. It refreshes the live counter and
bounds from the selected loop frame, or bank one when no frame has
been activated. Loop activation and retirement change that selection;
the arithmetic `PSTATUS` write does not select a bank using its new
depth. These result routes do not suppress the independent first-input
`X1` latch or the postincrement of a DATA source.

In the covered CE1 `ADD` to `R4`, the DATA input uses the incoming `R4`.
The address unit then applies its displacement, and permitted ALU
writeback replaces that update with the high result word. A veto can
leave the address update in place without writing the arithmetic
result or flags. The `LSA1` and `LEA1` inputs retain all 24 bits;
`PSTATUS` and `USER_IO` are signed words in the low arithmetic lane,
so a zero high word does not imply a disconnected input. The `LC`
selector reads `LC1` and aligns both inputs to the high word.

The compact indexed word `MOVE` from `R0` or `R1` fetches DATA using the
old pointer and then advances it by the corresponding `RN`, including
bit-reversed addition when configured. It sign-extends the word into an
accumulator and updates the issuing lane's zero and negative flags. An
address override can advance the pointer and fetch DATA while the result
predicate suppresses accumulator and arithmetic flag writeback.

The compact indexed long `MOVE` from `PC` stores the low then high word
at `R1+RN1` and leaves `R1` unchanged. The sampled CODE word is the third
physical successor, counting sequential slots individually; it does not
follow a parallel direct branch's target. `ECFG.SR1` shifts the full
value before splitting it. The framer requires a mapped, register-only
sample window and a mapped, forward target for the covered branch peer.

Covered wide address transfers add the low 16-bit displacement to a word
source or the `R3` address unit. Saving a CODE address preserves its upper
byte. The open input supplies all ones; the open result discards the sum.

For the marked displacement `MOVE`, the source word is at the selected
pointer plus the signed low byte of the extension, with 16-bit wrapping.
The pointer result forms deliver that word to a selected register. The
DATA-result form uses a separate write address, the incoming `R0`; it
stores one word, arithmetically shifted by one when `ECFG.SR1` is set. The
address calculation itself does not modify either pointer.

Selected CE2 logical shifts read configuration words, shift right by one,
and take carry from the input's low bit. The status destination discards
the word but still drives carry. The unconnected configuration input
rejects at decode, even when CE2 would veto execution.

For the covered wide `LSHIFT` with a count at `DATA[R1]`, `A1L` goes
into bits 16–31 and the word result writes the high word to `FF1`.
The whole-accumulator `LEA` input selects the saved loop-end bank by
loop depth, with bank one selected at depth zero. It uses the unsigned
24-bit bound without word alignment and writes all 40 bits of `A0`.
Both forms drive arithmetic feedback; a zero count keeps incoming carry,
which is distinct from a disconnected result preserving all arithmetic
flags. Disconnected loop-bound word and flag-only results remain
unimplemented: they fetch the DATA count but do not execute a shift, and
can publish a stale result from a previous issue. The `IOSPACE` input
that can observe such a result is also unimplemented.

Covered wide logical read-modify-write forms send the high result word to
aliased control registers. `PSTATUS` keeps its two depth bits only when the
repeat-active bit is set. A low-word destination instead publishes the
result's zero flag. A postincremented DATA destination stores at the
original address, before the updated pointer is used by another issue.

In the covered three-operand wide logical forms, the result bank also
selects the extended first word input: `RL4` selects the address/flag
bank (`RM4`, `MINMAX`, `FF1`); `ECFG` selects the configuration bank
(`EST`, `CETBL`, `BTR1`). The register-result XOR is unqualified, while
the covered OR reads `RM4` twice and writes `RL4` only when CE1 enables it.
The logic updates zero, minus and extension flags without replacing
carry or loss; CE feedback is published separately.

The indexed DATA-result forms remain unlifted. The extended first
selector can reserve a second operand-fetch word without encoding its
address. A direct `0x8f` selector requests a word, even with a long
result. Neither the first input's address nor whether all requests fit
the available DATA ports follows from the instruction's CODE address.

A compact word `MOVE` through postincremented `R3` addresses the old pointer.
The CE address override can commit the increment without the DATA write;
the result uses an arithmetic right shift by one when `ECFG.SR1` is set.
Two unqualified stores through this port use the old pointer and its
16-bit successor. Only the pointer update to the next pair applies modulo
addressing; it does not wrap the two addresses within the issued pair.

The covered qualified wide `SUB` requires an explicitly established reset
operand-fetch route. The first input reads `DATA[0xffff]`, not the encoded
extension word. The other input reads `DATA[R2]`; a reused DATA result
writes that same word only when CE1 enables it. The word and flag-only
destinations compute extension and loss for the word lane, while a whole
accumulator receives the sign-extended difference. The EST destination
publishes status, not a copy of the result word. The lift does not infer
the reset route from the CODE address; an unknown input route is unimplemented.

The two-operand wide logic form uses a separate result multiplexer. An
accumulator half takes the low word and still computes flags from the full
result. A guard takes the low byte of the high word without publishing
arithmetic flags. Two DATA selectors using the same pointer read the old
address; the covered indexed form advances it only once and writes to the
original cell.

In the covered qualified wide logic forms, the undriven I/O operand is
zero, not `USER_IO`. The CE1 word routes write `INTBASE` or saved `LC1`
only when enabled. Saved loop address inputs participate at full 24-bit
width when computing zero, even though writeback is only a word. The CE2
long DATA route writes neither an ALU result nor ALU flags, but
postdecrements `R6` by two words when CE2 or its address-update override
permits it.

The disconnected binary ports are not interchangeable. The covered
unqualified `SUBRC1` with result selector `0xd3` still fetches two DATA
words at `R + RN` but produces neither a result nor arithmetic flags.
With word inputs and result selector `0xd8`, it discards the result but
computes status from signed words aligned to the high lane, including
the incoming carry. Neither route accesses I/O. For CE1 wide logic with
`0xd8` as the first input, that input supplies zero; the postdecrement
source reads one word at the incoming pointer. The address-update
override can perform the fetch and decrement even if CE1 vetoes the
accumulator-half write and logic status update.

In the covered unqualified wide logic with result selector `0xd8`, no
register or I/O result is written. The DATA input still reads two words
at the old pointer and advances it by the signed displacement. The
logic flags use the long DATA value and the zero-extended incoming
register word, even when that register is the updated pointer. For the
qualified short `XOR`, selector `0x4e` supplies 40 bits of ones. The
absolute DATA word is zero-extended before XOR, so the sign flag is set
even when the low result word is zero. CE2 controls flags and the
single-word store; its address override can still allow the read.

In the covered qualified `MUL` and `MULUS` forms, the address override
allows the DATA fetch, its postincrement, and the multiplier input latch
even when CE vetoes accumulator and ALU flag writeback. A compact right
parallel multiply uses `X2` and the second flag lane. The wide form uses
`X1` and the first flag lane under either qualifier, and its unsigned
first operand bypasses product limiting.

The qualified wide DATA unary forms with a disconnected result still fetch
their operand. The address override can run postincrement without publishing
new arithmetic flags. `ROL` puts the fetched operand's top bit in carry;
`ROR` uses its low bit. `INC` and `NOT` do not replace arithmetic status when
the result is disconnected. The fractional `ADDL`, `SUBH` and `SUBL` forms
instead publish the status of adjusting the implicit all-ones accumulator.

For covered unqualified DATA rotates, operand fetch uses the incoming
pointer. A postmodify reaches the address port even when a later result
overwrites the same pointer. In the long-input, short-result `ROR` forms,
the short writeback is zero and the arithmetic flags are not replaced.
Same-width `ROR` rotates through carry and writes the connected result;
the long `ROL` short result takes the rotated high word with the incoming
carry also OR-ed into its least significant bit.

In the covered CE2 adjustments with a DATA destination, the old effective
address supplies the left arithmetic input but the result does not write
DATA. Address updates still run when the address override is set. When both
operands displace a pointer, the low byte applies to the destination and the
high byte to the source. `ADDH` and `SUBH` shift a signed word source into
the high half but consume a signed long source without a shift. A connected
accumulator receives the entire 40-bit result.

For covered wide immediate `MOVU` forms with a disconnected result, the
literal cannot reach DATA, an address register, or an accumulator half.
An admitted DATA descriptor still updates its pointer, using the indexed
word step or the fixed long decrement. The result ALU sees zero and sets
the primary `Z` flag only if both early admission and late execution allow
it. The CE lookup uses the incoming flags, not the newly produced zero.

Wide immediate `ADDL` and `SUBL` use an unsigned literal in the low word.
`ADDH` and `SUBH` sign-extend the literal and shift it into the high word.
They adjust the full 40-bit accumulator, computing carry and overflow
across that width. Nonzero limiting-mode bits suppress the sticky overflow
update without saturating the accumulator or suppressing the overflow flag.

Wide `ADDL A0,A2` reads both halves and the guards of its accumulators
and writes all 40 bits of `A0` without accessing DATA or advancing `R7`.
It computes 40-bit carry from unsigned inputs, and checks overflow
with a signed left input and a zero-extended right input. Status uses
the wrapped sum. Saturation mode suppresses the sticky overflow update
without clamping this route. Automatic limiting clamps when bits 31 and
32 differ and sets the sticky flag. The indexed short and long `R7` forms
and the disconnected result stay unlifted: their flags can depend on
prior issues even with identical architectural operand state.

For covered qualified compact `ADD` and `SUB` word read-modify-write forms,
the left parallel lane computes flags but cannot write back to the first
accumulator half; the right lane and sequential issues can. Address and
flag-word register results wrap without feeding the arithmetic flags.
The DATA result writes the captured operand address, not the postmodified
pointer. Its width and shift controls apply after the widened status is
computed.

Wide `ADD2` and `SUB2` operate on independent lanes: the lower lane wraps
at 16 bits without carrying or borrowing into the upper 24-bit lane.
Full arithmetic results retain the upper lane's guard byte; narrow
result ports receive only the upper lane, truncated to the port width.
The raw first unbound source reads `DATA[0xffff]`, while that selector
in the second source takes the signed extra literal. A discard port has
no register write. The lifted RMW routes use the selected input as the
destination, including a guard-byte write and the `OP3` alias of input 2.
Two word inputs to the covered short-result form feed the upper lane.

Wide `SETBIT`, `CLEARBIT`, and `CHANGEBIT` to the six accumulator guard
ports operate on zero, not the old guard byte. They replace only that byte
and preserve arithmetic flags. `TESTBIT` reads the actual guard byte and
updates only Z among arithmetic flags; it writes no accumulator lane.
The split eight-bit index is never reduced modulo eight: an out-of-range
index supplies a zero mask. CE1 or CE2 can veto either result, even when
the corresponding address-enable bit is set. Both CE feedback bits sample
incoming `EST`, before the new Z becomes visible. The two unallocated guard
selectors do not lift.

Covered wide `TESTBIT`, `SETBIT`, `CHANGEBIT`, and `CLEARBIT` forms
use the full eight-bit immediate. The bit unit is 40 bits wide: an index
of 40 or higher selects no bit. `TESTBIT` sign-extends the `RN1` word or
the long indirect `R0` value before testing. A long DATA operand uses
the lower 16 bits at the original pointer and the upper 16 bits at the
next word; there is no pointer update. Its mutations use zero-extended
DATA, set the zero flag from the 40-bit result, and store only the low 32
bits, so indices 32–39 can affect the flag but cannot wrap into a DATA
write. `A0` mutations also set the zero flag from the full result; `RN1`
mutations only write the low word and leave the zero flag alone.
Predicated forms sample incoming CE state, and a veto suppresses the
architectural write and zero-flag update. The separate guard byte path
retains its own rules.

Wide `MIN2` and `MAX2` compare their two signed 16-bit lanes independently,
ignoring source guard bytes. Full results take their guard from the sign of
the selected upper word. Strict left wins shift into `BTR1` for the upper
lane and `BTR2` for the lower lane; ties shift zero. CE gates the result
and trace writes in qualified forms. A disconnected extrema result port
can still publish backtraces. The covered displaced long source reads
both words at its captured address and updates the pointer once. Packed
computation preserves the arithmetic flags.
The accumulator-plus-literal `MIN2` sign-extends the literal across both
lanes. A short accumulator destination receives only the selected upper
word; both lane comparisons still update their backtraces.

Covered compact `EXTRACTS` and `EXTRACTZ` use the low five descriptor
bits for width and the low five bits of its high word for offset. The
two flag-word aliases exchange those roles. A primary long DATA descriptor
reads width at its base and offset at the next DATA word, and the short
source is sign-extended before selection. A parallel right issue can
postmodify its short source or its descriptor pointer, but reserves
neither DATA read and cannot write a result or flags. A sequential
right issue uses the primary result path. Read-modify-write stores use
the captured operand address, not the postmodified pointer.

Covered compact logical `RMW1` routes deliver the result to an accumulator
half. Disconnected increment, address, and flag-word ports receive zero
without publishing ALU flags. `RMW2` writes DATA instead of the register.

Primary compact accumulator `MIN` and `MAX` compare signed 40-bit
operands. The backtrace variants shift in one only when the other
operand strictly replaces the destination; ties shift in zero.
Comparison flags describe the wrapped difference of the original
operands. The compact word `MAXM` compares the two signed words,
preserves the other accumulator lanes, and records the old DATA
address only on replacement, even though the pointer always advances.

Compact word `MINMU` can instead take its record from an address
register without reading DATA. It samples that register before the
optional indexed update, and writes the sample to `MINMAX` only when
the unsigned source strictly improves the destination. The indexed
form uses bit reversal or the selected modulo window, including the
full-width explicit bound. On a qualified issue the address stage may
run without the comparison and its writeback.

In the covered wide `MINM` and `MAXM` forms, a strict improvement updates
`MINMAX` from the reference register or the captured DATA address, not the
value stored there. A guard result takes the low byte of the selected
upper word. An accumulator source or a non-word reference can select the
upper word even when the comparison ties or keeps the old operand. Guard,
flag-word and `X1` result ports in these forms preserve comparison flags;
accumulator result ports publish signed or unsigned comparison flags.
An enabled reference address stage still postmodifies the pointer when the
comparison keeps the old value or a qualified result is vetoed.

The wide word form with a `PACFG` reference records the register value,
not the encoded payload or a DATA address. Its implicit destination
word is at `DATA[0xffff]`. The corresponding source selector reads
that same DATA word for signed comparisons but takes the encoded
literal for unsigned ones. The distinct all-ones selector represents
a 40-bit comparison operand, even when its destination drops data
writeback; the comparison can still update flags and `MINMAX`.

The covered stored `MAX`, `MAXU`, and `MINBTR2` forms sample the unbound
word selector at `DATA[0xffff]`, not the encoded literal and not the
adjacent wrapped DATA cell. A separate literal selector still uses its
encoded word. The operation compares word inputs and stores the selected
word at the captured `R7`; long destinations add a sign- or zero-extended
high word at the next wrapped address. `MINBTR2` shifts the comparison
decision into `BTR2`. CE2 can enable postmodify without enabling writeback;
when both stages are vetoed, neither address nor result changes.

Stored unsigned `MINU` with the covered accumulator sources compares
the full unsigned inputs. Its connected `R4` port takes the upper word
when an input is a full accumulator, or the selected word when both
inputs are halves. `C` reports the second input less than or equal to
the first; `Z` reports equality at the input widths. The two extended
result banks drive neither writeback nor `C`/`Z`. CE feedback remains
independent of the result bank.

For the wide traced word extrema, `MINBTR1` and `MINUBTR1` shift a
strict right-hand win into `BTR1`; `MAXUBTR2` uses `BTR2`. The trace
compares full inputs before writeback selects the result lane. A full
accumulator, long DATA operand, `USER_IO`, or `PSTATUS` can select the
upper word even when the left operand wins. The control inputs compare
as words with the operation's signedness. Address, loop, flag-word, and
X-register destinations do not publish new comparison flags. The loop
result is `LC1`, not `LC`.

For the covered stored `MIN` and `MINU`, guard operands are unsigned
bytes even in signed comparisons. The extra literal in the second
source is a word; the all-ones source is 40 bits. Short results take
the upper word when either operand is wider or narrower than a word,
whereas long DATA stores publish the selected low 32 bits, low word
first. A disconnected stored result can still publish comparison
flags. The postdisplacement DATA port writes the captured word address;
its signed displacement updates the pointer at the address stage and
does not depend on whether CE allows writeback.

In the covered split-source `MINM` and `MINMU`, the left input is the
old destination and the right input determines the comparison. The
separate reference supplies `MINMAX` only on strict replacement; its
width can select the upper result word without changing the comparison.
Guard destinations take bits 32–39, and a disconnected word result can
still update `MINMAX`. A `CECFG2` result does not feed its own CE
feedback; the following issue can observe the new configuration.

For covered wide shift routes, the word result uses the upper half of
the low 32-bit lane. The word and long carry taps differ, and the guard
can keep the zero flag clear when the written word is zero.
The supported wide `LSHIFT` long DATA input takes its low word through
`R5` and its high word at the wrapped next address. A flags-only word
result ignores the low half for `Z` and takes right-shift carry from the
upper half. A whole `A0` result includes both halves and the guard and
uses the 40-bit left carry tap. The carry-only result discards the
shifter value, takes left carry at the 32-bit tap and right carry from
the low lane, and does not change `Z`, `M`, or `E`.

The `USER_IO` input to the flags-only word result enters unaligned.
Its count is read from `R4` plus the signed displacement, without
modifying `R4`. A nonzero `USER_IO` can set `Z` at small counts because
the result's low half is not tested; the extra field is not a second
literal input or an unaddressed DATA read.
For positive counts above 32 this input retains the bit-zero carry
tap, unlike the long DATA input.

The `INTBASE` word result takes the upper shifter word. Its `LC1`,
`PACFG`, and `INTBASE` inputs are zero-extended words aligned at bit
16, and the logical operation does not apply arithmetic limiting.

The covered memory-result `EXTRACTZ` takes its field descriptor from
`FF2:FF1`, but the unbound `IOSPACE` source supplies zero. It still writes
zero to the incoming `R0` address, postdecrements `R0`, and sets `Z`
without changing unrelated arithmetic flags.

The covered wide `EXTRACTZ` long descriptor reads the width at the incoming
DATA address and the offset at its wrapped successor; each uses five bits.
Guard sources are zero-extended, whereas the `FF2` source is sign-extended
before field selection. The `R2` long result stores its low word and then
zero at the next DATA address. The flag-word route writes the low word to
`FF1`; the signed displacement postmodifies the descriptor pointer, not the
address used to fetch the descriptor.

The immediate-descriptor `EXTRACTZ` into `A0` reads through the selected
address register without changing it. A short source is sign-extended.
A long source takes its high word from the wrapped next DATA address.
The result is zero-extended from the selected field, and `Z` replaces
the arithmetic flags.

For the long indirect DATA source and `BTR2` result, descriptor selectors
`0x7c` and `0x7e` both take the low five bits of `FF2` for width and
`FF1` for offset; the extra payload is not an immediate descriptor.
The source is the signed word pair at the incoming address register and
its wrapped successor, without postmodify. `EXTRACTS` sign-extends the
selected field and `EXTRACTZ` zero-extends it; an empty field yields zero.
`BTR2` gets the low word, but `Z` and `M` describe the untruncated result,
and both CE banks sample incoming feedback. Selector `0x7d` is rejected
before issue, not treated as an alias of either binding.

The covered CE1 short store uses `FF2` for width and `FF1` for offset, not
`X1`. CE1 enables the store and flag write, while its address-override bit
can enable postmodify alone. The enabled zero-extending forms update `Z`
and clear `M`; the disconnected and saved-loop-start `EXTRACTS` result ports
retain both flags and leave the result destination unchanged despite DATA
operand allocation and postmodify. Both CE banks sample incoming feedback,
not the `Z` flag produced by the same issue.

The covered wide `INSERT` DATA and guard routes use the low five bits of
`FF2` for width and `FF1` for offset. The CE1 indexed result samples the
long word at incoming `R2` and its wrapped successor before any store.
Its CE1 address override can advance `R2` by `RN2` without allowing either
DATA word or the arithmetic flags to be written. The CE1 guard result
reads the long word at `R1` plus a signed displacement without modifying
`R1`; it writes bits 16–23 of the insertion to `GB2`, but tests the low word
for `Z`, leaving the accumulator halves unchanged.

The unqualified long `INSERT` result uses `R1` plus a signed displacement
for the two destination words and samples the short source at incoming
`R2` before `R2` postincrements. The three reads must fit the DATA read
ports before publication. Both long results store the low word first and
test the low 32 bits for `Z`; the FFT magnitude tap can also set its sticky
flag when enabled. Other status bits are preserved, and both CE banks
sample incoming feedback, not the new `Z` from the same issue.

The covered unqualified arithmetic shifts write the upper result word.
The two short stores sample their signed input at `DATA[0xffff]`;
the indexed store takes its count from `RL0`, while the incrementing
store uses `RN2`. The long-source control result reads two words at the
incoming `R7` and its wrapped successor, then postmodifies `R7` by the
signed displacement. The signed seven-bit count comes from `RN5`; the
upper result word goes to the selected `CECFG1`, `CECFG2`, or `CETBL`
port. Both CE banks sample incoming `EST`, configuration, and truth
table before that write and the new shifter flags take effect. If a
configuration write switches a bank to static mode, the sampled bit
is retained; a subsequent issue can evaluate the new table in a
dynamic bank.

The long-source accumulator route uses the same address and count inputs,
but publishes the upper result word into the selected accumulator's low
half, preserving its upper word and guard. For both long-source routes,
`ECFG.ALIM` clamps on the shifter's extension flag `E` and sets sticky
`L`. Carry, zero, sign, and extension describe the pre-limit result.

The disconnected register and long DATA result ports
can still publish carry. The disconnected loop-address route only reads
the count at incoming `R4` and postmodifies that pointer; it leaves the
arithmetic flags and loop address unchanged. The implicit circular window starts
at zero; the explicit window uses the programmed bound. A DATA allocation
or decode stop is not a supported retirement.

Unqualified immediate `ASHIFT` interprets the low seven bits of the
extension word as a signed count and bounds the shift to 40 bits.
The short indirect `RMW1` form captures the incoming `R0`–`R7` address,
aligns the signed DATA word to bits 16–31, and writes the upper result
word back without modifying the pointer. The `A1` to `A0L` form shifts
all 40 source bits but changes only `A0L`. The left carry tap is bit 31
for the aligned DATA word and bit 39 for the full accumulator; right
carry is relative to bit 16 for both. `Z`, `M`, and `E` describe bits
16–39 of the pre-limit result. `ALIM` clamps on `E` and sets sticky `L`.

The wide literal `LSHIFT` with no connected result still fetches one
DATA count word when early CE2 admission permits it. The count routes
use either `R0` plus a signed byte without modifying `R0`, or old `R1`
followed by its configured one-word postincrement. A veto suppresses
the read and the address update. Only carry can change, and only when
the later CE2 predicate executes the shift; count zero holds carry.
Neither route writes DATA.
Implicit modulo uses the saved alignment mask of `RM0` and a signed sum
before truncation. An admitted guest write to `RM0` refreshes the mask
using the value actually written, after any narrowing.

Covered compact word shifts align their input to the upper word of the
40-bit shifter. They publish the selected word but set `Z`, `M`, and `E`
from the entire aligned result, and select carry from the 16-bit input
lane on a left shift. The count is signed: six bits from the word
immediate or seven low bits from the count register. `ASHIFT` applies
`ALIM` after sampling flags. The covered full-accumulator logical form
zero-extends its `RN` source, clips its count to 40 bits, and takes carry
from the 40-bit lane. A qualified shift on the active lane publishes its
result and status only when CE1 is enabled. The same compact opcode in
the parallel right lane of a NOP pair does not shift or write DATA, but
the indexed long DATA form still updates its pointer; a sequential right
slot instead executes its admitted shifter form.

The unqualified compact half-register immediate `ASHIFT` clips a left
shift at 24 bits and a sign-filled right shift at 17 bits. It updates
only the destination half and uses the pre-limit extension flag to
select saturation, retaining the guard, the other half, and the other
ALU's flags. The secondary slot of a parallel NOP pair does not shift;
both positions of a sequential pair execute on the primary word shifter.

For covered wide signed/unsigned multiply-subtract forms, the result bank
selects the extended addend and result width. The first multiplier source
publishes to `X1`. `ALIM` inhibits new loss status without clamping the result.

Lifted compact delayed `EQ` reads the incoming `EST` condition before any
delay issue executes. The delay runs on both paths, including when the
transfer itself is the right slot of a sequential fetch.

Direct-count wide `REP` takes an unsigned 16-bit count from the encoded
literal or one DATA word. The literal form does not access DATA. Both run
three setup issues. The replay endpoint is encoded in fetches, not in
issues. A sequential fetch can put both slots in the replay range or
only its left slot if that fetch is the endpoint. Positive counts repeat
the range only when the endpoint has not already passed; zero skips the
first issue after setup and leaves any following issues to execute once.

The marked R0 address forms use that replay range with the original
pointer as the count; no DATA read supplies it. Their word and long
postmodifiers advance R0 by one and two words respectively, including
when the sampled count is zero. The unmodified form leaves R0 intact.

The CE2 form with a long R4 descriptor uses the same replay range. The
address gate alone admits the access and postmodifier: a veto makes the
body fall through once. An admitted operation reads a single 16-bit
count at the original R4 address, even when the descriptor advances R4
by two words or by a signed displacement.

The marked wide single repeat in family `0x13c`, variant 0, with
encoded delay three and an extended count selector samples one 16-bit
word at DATA `0xffff`; the encoded address field does not name a DATA
access, and no address register is written. The count is independent of
the condition enables. Three following issues execute before the replay
unit acts. The console admits the single-issue layout where those three
issues and the encoded endpoint each occupy an entire fetch. The
endpoint then executes exactly the sampled number of times, including
zero, before flow continues past it. Split-fetch layouts can produce a
different replay range and are not lifted by this constructor.

The guarded compact `RETURN EQ1` and `RETI EQ1` forms count at most six
complete parallel increment issues, including when the encoded delay is
seven. They sample incoming `EST` before the delay and read the two DATA
link words only on the taken path. `RETI EQ1` also changes trap state only
on that path. The mapped CODE guard does not validate a runtime link.
An ordinary compact `RETURN` with an inactive right lane can retire two
or three following issues. In the undelayed CE1 form, either execution or
address enable allows the stack pop and transfer.

Unconditional wide `GOABS A0` samples the 32-bit accumulator payload
before any delay issue can change it. The accumulator guard byte does not
contribute. Encoded delays six and seven both retire five issues. The
indirect operand is a CODE word address; an out-of-range payload does not
wrap into mapped CODE. Stated jump-table destinations can resolve the
computed edge without replacing the operand with a constant.
Compact unconditional `GOABS (R0)` with an inactive right lane samples the
low target word at `R0` and the high word at `R0+1`, without modifying
`R0` or the stack. It admits up to three following delay issues.

Unconditional wide `CALLABS (R0)` takes the low target word from DATA
at `R0` and the high word from DATA at `R0+1`, without changing `R0`.
It pushes a two-word stack link for `inst_start + 2 + 2 * encoded_delay`.
At most five following issues retire before the call; the explicit
continuation follows the pushed link rather than the extent of those issues.
Compact unconditional `CALLABS` with an inactive right lane uses the same
link rule. It admits zero through three delay issues and samples either the
two DATA words at `R0` or the low 32 bits of `A0` before executing them.
In the undelayed CE1 `CALLABS A0` form with an inactive right lane,
execution enable pushes the link and calls. With address enable alone,
`SP` decreases by two and the instruction jumps without writing either
link word. With neither enable it falls through without touching the stack.

Compact `RETI` with an inactive right lane samples the two DATA link words
and admits zero through three delay issues. Undelayed CE1 can veto the pop
and transfer unless execution or address enable is set. A taken `RETI`
releases the newest active trap source without changing `PSTATUS`; with
no active trap it clears bit four of `PSTATUS`. Ordinary `RETURN` does not
consume trap state.
The ordinary stack pop forms both addresses from old `SP`. Its early
stack update does not change either reserved address; the two DATA reads
then supply the low and high words independently of the transfer.
The saved link is a CODE word address: `RETI` loads the low half at
`SP+1` and the high half at `SP+2`, advances `SP` by two, and returns
indirectly to the assembled link. An odd link can name a real sequential
right slot; it is not rounded down to the fetch root.

An admitted compact parallel issue captures its old address before its peer
executes. The indexed lanes preserve the physical DATA fetch order; the ALU
publishes a signed long result as separate low, high, and guard fields.

`TRAPCTX` is lift state, not an encoded register operand. The compact
`TRAP 1` through `TRAP 3` forms with an inactive right lane and a following
complete issue record accepted sources there and push a two-word link.
An already-active source 1 or 2 is ignored, and source 3 is ignored when
any trap is active. Source 1 vectors through `INTBASE` when no trap is
active; accepted non-vectored entries skip the following issue.
An ignored entry leaves both `SP` and DATA alone and flows to the ordinary
next issue. An accepted nested entry writes its own frame below the older
frame, leaving the older return address intact. Skipping an issue never
changes the value written to the link.

A non-vectored source 2 immediately after a proved omitted right slot
stacks the compacted next IP, not the physical CODE word of the next
issue. Its redirect still names the physical issue it enters, including
an odd sequential target. The lift admits this only in a bounded,
increment-and-idle corridor with no intervening DATA dependencies.

Lifted absolute peripheral moves use separate `io` and `ext` spaces
with 16-bit words. Neither aliases a `data` word at the same numeric address.
The covered long-DATA I/O source does not drive a DATA value onto the bus.
It advances `R0` by two, including when only address enable is set. Zero
is written to the I/O word only when execution is enabled.

The wide `0xf0` source drives zero without reading DATA. Its qualified
forms gate that I/O write, not the two condition-enable writebacks.

The covered disconnected wide I/O and EXT load selectors have no register
writeback. The lift retains the bus read and, for the covered qualified
forms, controls it with the selected predicate or address-enable override.
Volatile bus declarations preserve these reads in emitted C.

An I/O word transfer is 16 bits, but its encoded word address is 22 bits;
the high bits of an admitted port must not alias its low 16-bit counterpart.
This address identifies a port, not a guarantee that a device backs it.
Wide indexed I/O/DATA moves access the original DATA word and update its
pointer once. The covered displaced and absolute EXT loads send the word to
DATA; the EXT source's ninth address bit is independent of the DATA address.

The indexed long R1 destination updates R1 with RN1 but has no connected
DATA writeback. The EXT read still takes place at the encoded word address.
The covered signed immediate R0 form accepts only an unsigned 16-bit address
literal. Excess immediate bits are not silently truncated into a register
write or lifted as ordinary fallthrough.

The covered signed immediate absolute DATA form writes word zero. The
stored short word is taken after the signed SR1 shift and participates in
the sticky FFT tap; it does not write an address register.

Covered qualified wide `TRANSFER` forms publish at address generation,
controlled by the early admission sample, not by the later predicate
writeback. The `IOSPACE` selector on their address path reads or writes
a separate 16-bit address latch, not `INTBASE` or the I/O bus. An
unbound register source contributes `0xffff`; an `R3` source applies
the configured modulo window before publishing its address.

The mixed compact MAC and add packets keep each lane’s 40-bit arithmetic
result separate from its physical write port. A narrow destination can
receive the high word or an accumulator guard without changing which
result supplies its ALU flags. Predicate and address enable independently
control result publication and address updates; parallel lanes sample their
DATA inputs before either lane’s stores become visible.

For the lifted `LINK` forms, address enable can update `SP` and the
selected frame register even when the result predicate suppresses the
DATA store. Static CE-table loads that configure both banks sample the
same incoming `EST`; one new latch cannot feed the other within that issue.

`LINK` and compact `LEAVE` publish both CE latches even when the
predicate blocks the frame access. The banks sample the same condition
taps. Address enable can allow `LEAVE CE1` to restore the frame without
forcing the CE1 latch true.

If a wide `LINK` writes `CECFG1`, `CECFG2`, or `CETBL`, the incoming
controls enable the address phase. The store then evaluates the selected
predicate using the updated controls; it still saves the old register
word at the old `SP`. The updated controls also determine the feedback
from both banks. A static predicate samples the incoming CE latch.

For a wide `LINK` with a disconnected frame port, address enable changes
only `SP`. The selected CE bank independently gates a 16-bit all-ones
store at the old `SP`, not the computed one. The store can set sticky
high-word status when `ECFG` bit four is set.

Wide single-word `PUSH` and `POP` publish both CE latches even when
address processing is disabled. Address enable alone can decrement `SP`
for `PUSH`, but the store also needs execution enable. A performed store
can set sticky high-word status. For a direct-register `POP`, address
enable is sufficient to read the word at old `SP+1` and update both the
destination and `SP`.

Covered wide paired `PUSH` and `POP` reserve two DATA words on `SP`
when address processing is enabled, independent of the execution
predicate and of the short or long `R6` postincrement. The disconnected
first `PUSH` register port supplies all ones; the disconnected second
port repeats the first word. A first DATA selector instead displaces
the accumulator word to old `SP` and supplies all ones at old `SP-1`.
The predicated `PUSH` stores require execution enable. With `ECFG` bit
four set, the connected source can set sticky high-word status; the
all-ones open port cannot. The paired `POP` reads its top word at old
`SP+1`: the direct `RN4` port accepts it before writeback predication,
while the `A3L` port and its word flags require
execution enable.

In the covered unqualified paired `POP` forms, the second DATA selector
controls the store width, regardless of the first selector's width. The
address units run on either known route. On the reset route the
fallback store reads `DATA[RL6]`, applies the `ECFG` fractional shift,
and writes its low word at `0xffff`. A long result stores sign extension
at `DATA[A0L]`. The disconnected route suppresses those writes. With
an `X1` or `X2` first selector, the second selector also loads that latch
from its original DATA address. The covered extended second register
selectors instead route the old `SP+1` word to `RN4` or to the 12-bit
`RM2` port. The two-long DATA combinations do not lift.
The qualified `FF1` port instead latches its indexed `R4` input when CE
or AEN admits the address phase, even when CE vetoes
the fallback DATA store. The qualified paired ALU routes keep this
address phase separate from the accumulator, latch, and flag writeback.

In the compact `LSHIFT CE1 ... || POP CE2 RL2,R5` form with an immediate
count of seventeen, the shift publishes the high result word to `FF1`
and takes its flags from the 40-bit result. Address enable alone can let
the parallel `POP` advance `SP` and load `R5` and `RL2` from old `SP+1`
and `SP+2`, respectively. The shift and the stack access qualify
separately; both CE latches update after the packet.

Compact paired register `PUSH` uses the word saved at the old `SP` for
the sticky-status check. Sequential `PUSH FF12` uses two word stores
without that check. The fixed register pairs publish both CE latches.
Compact accumulator `POP` sets zero and negative in the right flag
bank only when it occupies the right side of a parallel issue; a
sequential `POP` uses the left bank. CE feedback for that issue samples
the flags from before the `POP`.

The covered single wide postincrement `POP` advances `SP` and `R7` by
one DATA word or two for a long operand. The fixed stride does not use
`RN7`; the `R7` update still uses its configured address window. In the
qualified forms, address enable can advance both registers even when CE
vetoes the stores. The operands are read from old `R7` and, for a long
result, old `R7+1`. With the reset operand-fetch route established
(`carmel_of_route=2`), CE1 writes to `DATA[0xffff]` and optionally
`DATA[A0L]`, while CE2 writes to `DATA[A0L]` and optionally `DATA[A1L]`.
Other operand-fetch states need not use those addresses: without the
binding the listing is retained but the qualified form does not lift.
The covered unqualified long form instead reads old `SP+1` and
`SP+2`, and writes old `R7` and `R7+1`.

Both source words are sampled before either store. The normal long
writeback requires distinct, available DATA ports; simultaneous writes
to the same address are not a completed `POP`. `ECFG.SR1` does not shift
these words. The enabled store can set sticky high-word status with
`ECFG` bit four set if bits 15:10 of its last word are nonzero.
There is no ALU flag result; both CE feedback bits are recomputed.
The issue falls through by two CODE words.

Only a covered immutable CLIW record in a normalized bank can specialize a
reference. Located TASKING images and XML can supply such a bank. Raw CODE
and writable, partial, or ambiguous banks retain the encoded index in
disassembly and produce `unimpl`.

For the covered register-only CLIW forms, template bits 48:47 jointly
select `RN4`–`RN7` for an ALU1 sign-extending move and the first MAC2
multiplicand. Both lanes sample the same word; MAC2 also updates `X2`
before accumulator writeback. The two lanes update their own status bits.
The MAC1 `FF12` move instead sign-extends `FF1:FF2`, with `FF1` the high
word. The MAC1 word add and subtract use an unshifted signed register
word and a full accumulator, independent of the fractional multiply bit.

The covered standalone MAC1 multiply routes select the two word inputs
before writeback. A first flag-register input loads `X1`; an accumulator
half or `X1` itself bypasses that latch, as does the second input. The
opcode controls each factor's signedness independently. `ECFG.MS`
doubles the product, and plain products with an unsigned factor bypass
automatic limiting. The multiply-add and multiply-subtract read their
own full 40-bit addend, even when it also names the destination.
Subtraction reports carry out of the 40-bit complement adder. Rounded
products and multiply-adds use the upward half-tie bias and clear the low
word after limiting. A high-word result writes only the selected half;
its zero flag ignores the discarded low word but includes the guard.
MAC1 publishes its own arithmetic status and sticky limit, leaving the
other lane's arithmetic status intact.
Dynamic CE feedback samples the incoming flags, not this MAC's result.

The covered ALU1 rounded add and both subtract directions round half
ties upward even when `ECFG.R` is set. The biased adder supplies carry
before the low result word is cleared. The divide forms both read
distinct dividend and divisor inputs, independently of the destination.
Plain divide tests twice the dividend minus the sign-extended divisor
scaled by `2^16`, inserting the successful trial bit in the result.
Divide-with-trace tests the unscaled subtraction before doubling and
shifts the trial bit into `BTR1` instead. These two forms preserve
arithmetic status. The covered invocation refreshes condition feedback;
these routes neither consume DATA operands nor model other lane mixes.

The covered aligned signed-by-unsigned MAC uses two captured short DATA
addresses and publishes the destination postdecrement and signed source
displacement before the read arbiter. The old destination word supplies the aligned addend and
the old source word supplies the unsigned multiplier. With multiply
scaling disabled, only the sign of the destination word contributes;
with scaling enabled, its signed word contributes to the doubled product.
The high word is taken after SR1 without ALIM or DATA saturation changing
the stored value. Arithmetic flags are based on the unshifted sum.

The covered CLIW DATA templates bind MA1 and MA2 to the independent R0
and R4 address generators, or combine MA1 and its continuation into a
two-word operand. The ALUs and MACs sample the incoming accumulator and
DATA values, even when another lane publishes a new value to the same
register. A predicate inhibits its execution lane, not operand fetch or
the independent LOAD lane. In the four-port postincrement form, MA3 and
MA4 use the next physical R4 and R0 addresses respectively; consecutive
calls to the same template see the published updates. The covered
`MAXM` form records the effective DATA word address in `MINMAX` on
replacement. These routes do not invoke peripheral plug-ins.

The covered bank-15 word operands are read by the template even when the
invocation has zero DATA access qualifiers; their distinct pointers step
by one. MA23 uses the MA2 base for a two-word indirect access without
updating either pointer. A long MA34 or MA12 postincrement uses its base
once and steps by two. The low DATA word becomes FF2 and the next word
becomes FF1; an ALU in the same issue reads the old FF1:FF2 pair.
Inactive address selectors, including the alternate unbound encoding,
do not introduce DATA effects.

With a MAC1 short input on the continuation of a long access, the
invocation reserves the short read as well as the whole long pair. The
two-word address update precedes arbitration. The short continuation word,
not the low word of the pair, feeds the selected MAC input. `X1` captures
the first factor; the second can come from an independently sampled register.
In the bank-15 single-read form, the other pointer still postincrements
without reserving a DATA read.
In implicit modulo mode, the update uses the same cached alignment as
other native R4 address generators. A compact RM4 write or a bank
exchange that replaces RM4 recalculates that alignment.

Bank-14 CLIW terminal addressing separates the template's DATA source from
the terminal selector. A normal MA4 suffix completes the long MA3 input
at MA3's base; a long MA4 prefix supplies its own base. The admitted ALU1
moves read the low word and its wrapping successor, then sign-extend into
the accumulator guard. MA2 postincrement still runs. An indexed MA3 also
reads at its incoming pointer before publishing its pointer update.

Some bank-15 templates reserve a long operand while assigning only one of
its address cells. The other cell is an explicit incoming value or is
bound to a proved writer in the same physical issue slot. Templates with
only one assigned ALU operand use the same rule. The lift does not infer a
zero address or operand.

A declared function entry has no in-flight older DATA writeback. Native
witnesses with a store in the last transfer delay issue show the target's
first DATA issue reading the newly stored word; a GOTO target sees the same
retirement. The rule therefore rests on the delay-issue store retiring before
the target's first read, not on anything special about CALL. Raw-image
declared entries assert `carmel_entry_wb_empty=1` accordingly, and a processor
specification may set the same assertion at a known entry. A phase-checked
operand fetch before the ordinary writeback window has elapsed is then permitted.
Without the assertion at an internal edge the incoming writeback window is unknown.
The assertion does not seed issue cells, remove port-conflict checks, or
apply at an internal edge or to later writebacks.

The covered unqualified indexed moves read one word from the incoming
pointer, apply the corresponding `RN` update, and sign-extend the word
into the full accumulator and guard byte. The update precedes the read
port check. A same-clock older store can reserve a port before its value
becomes visible; the first two younger issue positions still read the
old word when both accesses fit. Sequential slots count separately.

The isolated compact DATA `OR` captures two independent word addresses
before either postincrement. Its `CE1` form can veto both reservations
and updates before a separate result gate is reached. The isolated wide
DATA `OR` combines the low and wrapping high words of one long operand
with a zero-extended word at a separate address. It reserves all three
words before publishing the full accumulator and flags. These forms do
not cover read/modify/write or mixed writeback schedules.

For the covered parallel `ADDRUPDATE` with an idle peer, an assigned low
pair also supplies an unassigned high pair. Otherwise the mapped CODE
boundary binds the low pair to `R0` and the accumulator 5 guard byte.
The guard byte wraps at eight bits and takes its indexed step from `R7`,
not `PACFG` or `X2`. A preceding parallel NOP fetch binds both ports to
`R0`; a sequential NOP pair binds `R4` and `R0`. The mapped descriptor is
independent of where execution starts. Unknown bindings and duplicate
active receivers remain unlifted.

The covered split stack stores use both reserved addresses even when
arithmetic is vetoed. A stack address update alone does not imply a DATA
read or store.

The covered PowerPlug-marked route requires explicit `carmel_powerplug_absent`
target context. Without an installed provider, the core still consumes the
MA3 and MA4 words, and undriven MA1 and MA2 writes publish zero. With a
configured or unknown provider, the lift does not assume those outputs;
they depend on the installed slot mask and the phase-specific callback
results.

A register-MAC template takes both operands from registers. It can still
issue DATA reads for bound MA3 and MA4 ports. Terminal selectors 24 and 27
leave MA4 unbound; 25 and 26 read one word at incoming `SP+1` and then advance
`SP` by two and one word respectively. An unconsumed DATA read does not feed
the product. Nonvolatile DATA reads whose values are discarded can be removed
from emitted C. A missing, writable, or unsupported template still stops lift.

The supported dual destinations write a DATA operand and the physical
accumulator for the producing lane. Short MAC1 drives only A0H and one
DATA word; long MAC2 drives A1 and both DATA words. Register limiting,
DATA saturation and the DATA-only right shift are independent. The
ALU1 full-accumulator move copies the low and high words into the
addressed pair; the continuation qualifier does not create another
store. An execution predicate vetoes both writebacks of a dual
destination, not an independently configured address update or LOAD.

For the covered CLIW address layouts without a left wide marker, MA1's
first immediate is replaced by the encoded byte length of the trailing
address records. An indirect MA1 uses this length as a DATA displacement;
a postmodified MA1 keeps its incoming effective address and uses the
length as its update. Marked layouts keep the ordinary immediate, even
when an unused trailing port changes from indirect to indexed. The
address pass is independent of the immutable template's execution
predicate. Write-qualified ports without a template result clear their
addressed words, including the two words of a long port or stack push.

When two short CLIW address operations chain through R2, both reads use
the incoming pointer and the merged update is applied once. Without a
left wide marker the first read is displaced by the width of the next
address record; the second read keeps its original offset. Opposite
steps cancel, two forward steps add two, and the indexed update uses RN2.
Neither of the bound move results is predicated in these layouts.

In the merged R7 writeback layout, MA1 clears a word at the old R3
address. An unmarked issue uses the eleven encoded trailing bytes as
a DATA-word displacement; the MAC1 condition includes the final
four-byte immediate or three-byte indexed writeback record. The R7
update and MA1 store are unconditional. The bound `A1 + A2` result
is gated by late CE1 independently.

For the short postmodify MA1 and MA2 routes with only a register
accumulator add active, each write-qualified port independently
stores zero at its incoming DATA address. Read qualifiers do not
feed the add or emit a DATA read. All configured address updates run
even when neither port writes, including the long MA34 postincrement.

The marked CLIW register-product form with unqualified MA1 and MA2,
MA2 `R4++`, and MA3 `R3+=RN3` retains both address updates alongside
the signed MAC1 result and its status and condition feedback. MA4
selector 8 updates `R0++`; 14 updates `R2--`; 25 and 26 advance `SP`
by two and one DATA words respectively. Selectors 24 and 27–31 have
no terminal writeback. `CETBL` contributes to condition feedback but
does not gate the MAC or these updates. The MAC samples register halves,
not MA4 or any other DATA port. The address updates do not introduce a
p-code DATA load or store.

**(kuna) SPARC struct return — `option sparcstructret`, default on, SPARC-gated,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_sparcstructret.rs
(kuna_sparc_struct_ret_trap_producer)` (from Ghidra issue GH-6882).** The SPARC ABI
places an `unimp <structsize>` word after a call to a struct-returning function.
SLEIGH lifts this marker to an `IllegalInstructionTrap` CALLOTHER feeding a
BRANCHIND. Flow classification recognizes the named
trap within the same instruction and removes the branch so execution falls
through. When the producer has an output, it becomes an inert COPY, retaining
its instruction-start operation until SSA so raw flow targets remain valid.
If the producer cannot be rewritten, the branch is still removed, preserving
the previous drop-only behavior. The user-op exists only in the SPARC SLEIGH, so
the pass is inert on every other language; on SPARC, `off` keeps a genuine trap's
effect, since the marker test cannot tell an ABI word from a real `unimp`.

**Emulate-function hooks.** `kuna_emulatefunction.rs (EmulateFunction)` is the
lightweight emulator behind every address enumeration in §2.3: a memory state
keyed by Varnode, constants read off the IR, RAM/register reads pulled from the
load image, and exactly *one* execution path — MULTIEQUAL inputs are selected
by which block the previous op came from, LOADs optionally collected as table
records, and any CALL/CALLOTHER is ignored while a nested branch op aborts the
path (the meld guarantees straight-line evaluation). Its one (kuna) extension
is the pre-seeding hook (`seed_varnode_value`) that lets `switchsharedcase`
inject the loop-carried table base — a register value that exists in no load
image — before each path walk.

## 2.6 Cleanup-call removal

**(oxidizer) `option cleanupcode`, default on (DIV-81),
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_cleanupcode.rs
(ActionRemoveCleanupCode)`.** Rust's automatic resource management emits a
drop-glue call at every scope exit and every `?` early return. None of those
calls is in the source, none carries meaning for a reader, and on a real binary
they are the single largest source of emitted lines in a Rust function — the
showcase `FakeCrypt::fileops::encrypt_file` carries eight of them. This pass
deletes them, following SEFCOM Oxidizer's `CleanupCodeRemover`.

**What is deleted.** A *direct* CALL whose recovered callee display name
normalizes to one of exactly five paths: `core::ptr::drop_in_place`,
`core::ops::drop::Drop::drop`, `alloc::raw_vec::RawVecInner::deallocate`,
`__rust_dealloc`, `__rustc::__rust_dealloc`. Oxidizer's list also carries
`free`, `close` and `_close`; those are **deliberately not ported**, because
kuna's primary corpus is C binaries and deleting `free()` from C output would
be a catastrophically wrong answer. What remains cannot occur in a C program,
which is what makes the pass *structurally inert* on a C binary — the reason it
can default on without a compiler-detection channel from the loader to the
engine (there is none).

**Matching is normalize-then-compare-exactly, never `starts_with`.** kuna's
demangler leaves a legacy-mangled Rust symbol with its generic arguments in
escaped form, so the names that actually arrive look like
`core::ptr::drop_in_place$LT$std..fs..File$GT$`,
`alloc::raw_vec::RawVecInner$LT$A$GT$::deallocate` and
`_$LT$alloc..vec..Vec$LT$T$C$A$GT$$u20$as$u20$core..ops..drop..Drop$GT$::drop`.
`kuna_cleanupcode.rs (normalize_rust_name)` reproduces Oxidizer's
`normalize(monopolize=True, use_trait_name=True)`: strip a trailing
`::h<16 lowercase hex>` disambiguator, un-escape the `$LT$`/`$GT$`/`$C$`/`$uXX$`
sequences and the `..` path separator, then repeatedly collapse the *innermost*
angle-bracket group — deleting a plain generic argument list (with the `::` of a
turbofish), and replacing a `<T as Trait>` qualified path with the **trait**
name. The three examples above reduce to the first, third and second list
entries. Innermost-first is what makes the ` as ` split safe: the inner groups
of a nested qualified path are already gone when it runs.
Uppercase or mixed-case hash-shaped final components remain user names. A call
whose name ends in such a component must not become a cleanup victim merely by
removing that component; the same exact lowercase rule governs loader names.

Normalization only ever shrinks a name and the comparison is exact, so nothing
outside those five paths can be reached. `FakeCrypt::fileops::drop_ransom_note`
is untouched (the reason a prefix test would be wrong), and so is
`<T as crossbeam_epoch::atomic::Pointable>::drop`, which normalizes to a
*different* trait's `drop`. Oxidizer's `smallvec::deallocate` is not carried:
no available binary witnesses that path, and an unverifiable entry in a delete
list is worse than a missing one.

**The seam is pre-SSA, and that is the whole point.** The Action is registered
at the top of `mainloop` (`infra/universalaction.rs (universal_sched)`) in the
`deadcode` group and self-gates on `get_heritage_pass() == 0` — the same
pre-SSA window `kuna_loweredswitch`'s install half and `kuna_outline` use, and
the analogue of Oxidizer's `STAGE = BEFORE_VARIABLE_RECOVERY`. Before heritage
there are no INDIRECT call-effect ops to unpick and no MULTIEQUAL to patch;
CALL is not a control-transfer op, so no edge moves and the CFG is untouched.
The payoff is dead code: the register and stack writes that existed only to set
up the drop's arguments lose their last reader and are collected by the ordinary
`ActionDeadCode` fixpoint, so the setup goes with the call instead of being left
behind as unexplained assignments. Removing the call after SSA would keep all of
it.

Each victim is removed with the stock pair `Funcdata::delete_call_specs` then
`Funcdata::op_destroy` — what `Funcdata::block_remove_internal` already does for
a CALL inside a deleted block. A call whose output Varnode still has a reader is
skipped rather than destroyed (a cleanup routine returns `()`, so in practice
none does); declining is always safe, freeing a read Varnode is not.

This *removes code with real side effects* — the drop really did release the
resource — which is why the option is marked destructive. Turn it off to audit
when a value is actually dropped or freed; with it off the rendering is
byte-identical to a build without the pass.

## 2.7 Linux `int 0x80` syscall naming

**(kuna) `option linuxsyscall off|auto|on`, default `auto`,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_linuxsyscall.rs
(ActionLinuxSyscall)`.** x86 SLEIGH lowers `INT imm8` to a black-box userop
feeding an indirect call —
`tmp:1 = imm8; intloc:4 = swi(tmp); call [intloc];` — which is the honest
lifting of a *general* software interrupt: the spec cannot know which operating
system is behind the vector. Left alone it renders as
`(*(void *)swi(0x80))();`, a call through a pointer nothing assigns. The damage
is not only the missing name. The call has no recovered parameters, so the
register writes that set the syscall up have no reader, and the ordinary
dead-code fixpoint collects them: on a hand-written `int 0x80` program the
number *and* every argument leave the output together. The Linux i386 ABI is
fixed both in a 32-bit image and through the compatibility entry from long mode:
the number is in `EAX`, the arguments are `EBX`, `ECX`, `EDX`, `ESI`, `EDI`,
`EBP` in that order, and the result comes back in `EAX`. In particular syscall
number 1 remains i386 `exit`, not native x86-64 `write`.

**Recognition is structural, not dataflow.** The Action runs in the pre-SSA
window (registered in `infra/universalaction.rs (universal_sched)` immediately
after `ActionConstbase`), where the `swi` output is a *free* Varnode with no
def-use edge to follow. So the lowering is identified by adjacency inside one
instruction: walking the op bank's CALLOTHER list, a two-input CALLOTHER whose
second input is the one-byte constant `0x80`, whose next op in the same block
and at the same instruction address is a CALLIND, and whose output storage is
that CALLIND's target. Nothing else in the x86 lifting has that shape.

**The number comes from a bounded backward walk.**
`kuna_linuxsyscall.rs (syscall_number_before)` walks the CALLOTHER's basic block
backwards and accepts exactly one thing: a constant COPY into the whole storage
that supplies `EAX`. In x86-32 that is the four-byte `EAX` storage. In long mode
SLEIGH normalizes `MOV EAX,imm32` into an eight-byte, zero-extending constant
COPY to `RAX`; the scan accepts that exact form and takes its known low four
bytes. It stops — declining — at the first op that writes any part of `EAX` by
any other means, at any call or branch (whose effect on `EAX` it cannot see),
and at the top of the block. `xor %eax,%eax; inc %eax; int $0x80` is therefore
*declined*, not folded: the fold would need the constant propagation that only
exists after SSA, and by then the argument setup this pass exists to save has
already been collected.

**The table is a subset by construction.**
`kuna_linuxsyscall.rs (SYSCALL_TABLE)` maps a number to a name *and an argument
count*; a number with no entry is declined. Names and numbers come from the
kernel's `asm/unistd_32.h`; the argument count is the arity of the syscall's
documented prototype read from its section-2 manual page, kept only where that
reading is unambiguous — 332 of the 438 `__NR_` names. Four numbers whose i386
entry point takes a different register set than the documented wrapper are
removed by hand (`select` and `mmap`, whose i386 entry points take one pointer
to an argument struct; `sigsuspend`, which carries two unused history words;
`ipc`, a multiplexer), and nineteen are set by hand from the kernel entry point
where the manual page documents the wrapper instead (`exit`, `open`, `ioctl`,
`clone`, `rt_sigaction`, the `*64` stat family, `openat`, …). The arity is not
optional detail: printing a known name with a *guessed* argument count states
something false about the call, where declining states nothing.

**The rewrite retargets the CALLIND in place.** It already owns a
`FuncCallSpecs` slot and a block position, so the pass sets its opcode to CALL,
replaces input 0 with a fresh fspec annotation, names the spec `sys_<name>`
(`FuncCallSpecs::set_funcdata`) and destroys the now-unread `swi` CALLOTHER. The
name carries the `sys_` prefix deliberately: the raw syscall returns `-errno`
where the libc wrapper returns `-1` and sets `errno`, so rendering it as
`write(...)` would assert a call that is not being made — and on a dynamically
linked image the real `write` PLT stub is in the same output.

Two properties of the synthesized prototype are load-bearing:

- **The inputs are locked** to the first N argument registers
  (`FuncProto::set_param` + `set_input_lock`). A locked prototype is what makes
  `ActionFuncLink` materialize the argument Varnodes itself, exactly as it does
  for a declared callee — which is why the `mov $1,%ebx` feeding the call keeps
  a reader and survives to the output. This is also why the Action is scheduled
  *before* `ActionFuncLink` rather than in `mainloop`.
- **`extrapop` is zero** (`FuncProto::set_extra_pop`). `int 0x80` pushes no
  return address, where a normal x86 `CALL rel32` lifts as `push &next; call
  target` and the default `__cdecl` `extrapop` of 4 is what
  `ActionExtraPopSetup` uses to hand `ESP` those four bytes back. Applying it
  here — which is what the plain indirect call gets today — moves `ESP` across
  every syscall and shifts every later `ESP`-relative reference in the function.
  With `extrapop == 0` `ActionExtraPopSetup` emits no adjustment at all.

**The language gate** is `kuna_linuxsyscall.rs (resolve_abi)`. A four-byte code
space must expose the full `EAX`..`EBP` registers at four bytes. An eight-byte
code space must expose the full `RAX`..`RBP` registers at eight bytes; the pass
then uses the low four-byte storage at each same offset, which is the i386
compatibility ABI the kernel reads. This is deliberately not the native
x86-64 `SYSCALL` ABI (`RAX`, then `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`) and
does not match that instruction's different CALLOTHER-only lift. Every non-x86
language is excluded because the register set does not resolve. Resolution is
the speculative probe of §0, not the exact lookup, so in ghidra mode the gate
sees only names the register cache already holds; the seven it needs are there
because the compiler spec's `<prototype>` elements are decoded during
`registerProgram`, before the first function is lifted.

**The image gate.** `auto`, the default, acts only on an image the loader
identified as a Linux ELF
(`decompiler/crates/kuna-analysis/src/loader/format/elf_userland.rs (is_linux_image)`:
an `EI_OSABI` of GNU, or System V with no FreeBSD/NetBSD/OpenBSD ABI-tag note),
carried as `Architecture::image_linux_elf` and resolved into the per-function
flag in `build_arch_handle`. Naming the call asserts that the operating system
behind vector `0x80` is Linux; the vector alone does not prove it (on the
original IBM PC the `0x80`–`0xF0` range was reserved for BASIC) and a BSD
`int 0x80` takes its arguments from the stack, so a BSD or Solaris OSABI, a PE,
a Mach-O and a raw image are left alone. `on` drops the image test for
shellcode and raw dumps; `off` keeps the `swi` rendering.

## 2.8 Inlined MSVC `std::string` appends

**(kuna) `option msvcstrappend`, default off,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_msvcstrappend.rs
(ActionMsvcStrAppend)`.** MSVC inlines `std::string::push_back` — which is what
`operator+=(char)` calls — and the literal form of `append(const char *,
size_t)` at every call site. The x64 string object keeps its buffer or heap
pointer at `+0`, `_Mysize` at `+16` and `_Myres` at `+24`, and each append lands
as the same capacity diamond: a head that loads `_Mysize` and `_Myres` and
branches on room; a fast arm that stores `_Mysize + n`, selects the buffer with
`_Myres > 15 ? _Bx._Ptr : &_Bx._Buf` (a `CMOVA`, which SLEIGH lowers to its own
two-block sub-diamond) and writes the bytes and a terminating zero at
`ptr[_Mysize]`; and a grow block that calls `_Reallocate_grow_by`. Structured,
every append prints as its own five-to-ten-line `if`/`else`, so a password built
from four appends reads as four identical blocks whose count is the fact a
reader needs.

**The match is a proof over the raw p-code.** The Action runs in the universal
group beside `ActionLinuxSyscall`, before `ActionDefaultParams` and
`ActionFuncLink`, where every value is still register- or `LOAD`/`STORE`-level.
Candidates are direct calls whose block has one predecessor ending in a
`CBRANCH` and one successor (the join), with nothing after the call. `Engine`
symbolically executes the head (from after its last call, which clears every
register), the grow block, and every path through the fast arm — a single-entry
DAG of at most six blocks and eight paths ending at the join
(`kuna_msvcstrappend.rs (fast_paths)`). Values are linear combinations of
opaque atoms modulo their width (`Val`): a register or temporary never written
since the head or the last call, a `LOAD` tagged with the memory version it read
at, or an opaque operation. Linear arithmetic folds, so `lea rax,[rcx+1]` and a
store address `rax+rcx+2` compare exactly, and a narrow register read looks
through the zero extension that wrote it. `kuna_msvcstrappend.rs (try_match)`
then declines unless all of these hold for one object address `A`:

- the fast arm stores, to its own load slot, `_Mysize + n` where `_Mysize` is a
  head `LOAD` taken after the head's last store; that fixes `A` as the slot
  minus 16, and `_Myres` must be the head's `LOAD` of `A + 24` at the same
  version;
- the head's branch takes the fast arm exactly when `_Mysize < _Myres`
  (`push_back`, `n == 1`) or `_Myres - _Mysize >= n` (`append`). Conditions are
  decided, not pattern-matched: `Syms::lang_ok` admits only boolean connectives
  over 0/1 constants and comparisons that relate the two loads to each other, or
  one value to constants, and for those languages evaluation at every ordering
  of the two loads (`Syms::decide_two`), or at each constant and its neighbours
  (`Syms::classify_one`), is complete. An `INT_SLESS`, an offset ordered compare
  or a register from outside the head declines;
- on every feasible fast path (`prove_fast_path`) the only stores are that size
  store and exactly `n` bytes plus a zero at `ptr + _Mysize`, where `ptr` is `A`
  on every path whose `_Myres` range lies at or below 15 and is one `LOAD` of `A`
  (read with at most the size store before it) on every path whose range lies
  above 15. A path whose range straddles 15 declines, and both kinds must exist
  — that is `_Myptr()` with 15 as the small-string capacity. Every path must
  store the same bytes;
- the grow block's only effect before its call instruction is register writes
  (and, for `append`, the fifth-argument count at `RSP + 0x20`), with `A` in
  `RCX` and, for `push_back`, the stored character in `R9B` and `RDX` untouched
  or 1; for `append`, `n` in `RDX` and in `R9` a constant pointer into read-only
  memory whose image bytes are the stored bytes;
- no register either arm writes is one the default model preserves. The Win64
  cspec kills only `RAX` and `XMM0` and leaves the other volatile registers and
  the flags unmentioned, so every register an arm may write is already one the
  grow arm's call can clobber on its own path; a callee-saved write in either arm
  declines, because a later call would carry it past the join;
- nothing after the join reads a register byte the rewrite changes
  (`kuna_msvcstrappend.rs (read_after_join)`): every byte either arm or the
  rewrite writes, less `RAX` when the call returns `this`, must be overwritten
  on every path before any op reads it, until the path reaches a call or a
  return. A call ends the walk because each of those registers is one its callee
  may clobber; a return ends it because the only one a caller reads is `RAX`.
  An op that combines a register with itself into a value independent of it
  (`xor ecx,ecx`, `sub eax,eax` and their flags) is not a read, and an indirect
  branch or a walk longer than 4096 ops declines.

The grow call's own body is never read: a call handed exactly the append's
arguments on the capacity-exhausted edge is taken to be the library's
reallocating append. A helper of the same shape that does something else on
that edge would be misnamed; that trust is the reason the option ships off.

**The rewrite keeps the grow call.** `kuna_msvcstrappend.rs (rewrite)` removes
the head's fast-arm edge with `remove_branch`, destroys the grow block's ops
before the call instruction, and inserts `RCX = <base> + k` and `DL = <char>`
(or `RDX = <literal>`, `R8 = n`) re-derived from registers live at the head's
exit — never `RCX`, `RDX` or `R8`, which it writes. The call instruction's own
return-address push, and so its stack effect under the model's `extrapop`, is
untouched. The call gets a fresh `FuncCallSpecs` with an invalid entry address,
because it stands for no single body (so no callee-body probe answers for it),
named `std::string::push_back` or `std::string::append` and carrying a locked
`void (void *this, char c)` or `(void *this, char *s, size_t n)` prototype that
returns `void *` in `RAX` only when every fast path left `A` there — the
reference an `operator+` chain uses after the join. Its effect records are the
model's, except that a register the model kills at a call and no fast path
writes is declared unaffected: on the deleted path it keeps its value, and a
definite kill on every path erases that value from the data flow parameter
recovery reads at later calls — measured to drop a real argument from a later
call whose first argument slot the callee ignores. `ActionFuncLink` materializes
the arguments as for any declared callee, and the fast arm, now unreachable, is
collected. A run of appends then prints one call per append:
`std::string::push_back((void *)v1,'k');`.

**Scope.** Inert unless the code space is eight bytes wide, the x86-64 register
names resolve, and the default model preserves `RSI` and `RDI` (a Win64-shaped
convention): the 32-bit MSVC layout and `__thiscall` argument passing are not
matched, and neither is libstdc++, whose buffer pointer is loaded on every path.
An `append` whose count the grow arm takes from a register set outside the head
(`mov rdx,rsi`) is left unrolled, since nothing local proves it equals `n`.
**Why it ships off:** it deletes the fast arm's stores and renames a call to a
library name the image does not contain, on the strength of the grow call's
argument shape alone, and no MSVC C++ corpus in the tree can measure it;
`msvcstrappend` is on the `EXCLUDED_ON_PURPOSE` list in `p0_knowledge/modes.rs`,
so `--mode aggressive` does not turn it on either. Exercised by `tests/stages/kuna-msvcstrappend.xml`: four constant appends, a loop
appending a register-carried byte through a specialized grow helper, a two-byte
literal append whose returned reference is used, an unprovable register-count
append, a collapse whose continuation zeroes the changed registers, and 29 near
misses, one defect each, that must stay unrolled in both passes.

### ARM CPSR control fields (GH-848)

ARM-state `MRS CPSR` combines modeled NZCVQ flags with
`readCPSRControl()` state. Before ARMv6, the helper supplies bits 0 through 26,
including the architecturally reserved status bits 19:16. On ARMv6 and later,
`GE1` through `GE4` supply bits 19:16 directly and those bits are excluded from
the helper value. `MSR CPSR` sends selected non-flag control bits to
`writeCPSRControl(value, mask)`; on ARMv6 and later, selected GE bits update the
modeled `GE1` through `GE4` fields instead. The helper accesses explicit
architectural state, including the IRQ/FIQ and processor-mode control byte; it
does not change the host process interrupt state. An execution adapter must
provide processor-version and privilege-appropriate reads and masked writes.
Register and immediate MSR update NZCVQ only when the flag byte is selected,
preserving arithmetic flags across control-only writes.

### RISC-V Zcmp and Zcmt (GH-1630)

The Zc code-size extensions (`specs/Ghidra/Processors/RISCV/data/languages/riscv.zc.sinc`)
put `cm.push`, `cm.pop`, `cm.popret`, `cm.popretz`, `cm.mvsa01`, `cm.mva01s`
(Zcmp) and `cm.jt`, `cm.jalt` (Zcmt) in the `c.fsdsp` encoding space
(op=10, funct3=101), so they exist only where Zcd does not. The `Zcmp` context
bit (`riscv.reg.sinc`) selects between the two readings: `c.fsdsp` decodes at
`Zcmp=0`, the Zc instructions at `Zcmp=1`, and the default RV32/RV64 processor
specs leave the bit 0, so every existing RISC-V language decodes byte-identically.
The `RISCV:LE:32:Zcmp` and `RISCV:LE:64:Zcmp` language variants
(`riscv.ldefs`, `RV32zcmp.pspec`, `RV64zcmp.pspec`) share the `.sla` files
and set the bit; the ELF loader picks them from `Tag_RISCV_arch` (§1).

The register list `rlist` (bits 7:4, values 4..15) is a prefix of
`{ra, s0, s1, ..., s11}`: `rlist - 3` registers, except 15, which is the full
list of 13 (`s10` is never saved without `s11`). The stack adjustment is the
list's byte size rounded up to 16 plus `16 * spimm` (bits 3:2), so one
constructor per `rlist` value carries the base and a per-base operand
(`zcadj16` ... `zcadj112`) adds `spimm`. `cm.push` stores the highest-numbered
register at `sp - XLEN/8` and each lower one `XLEN/8` below it, `ra` lowest,
then subtracts the adjustment; `cm.pop` loads the same registers from
`sp + adjustment` downward and then adds the adjustment; `cm.popret` returns
through the reloaded `ra`; `cm.popretz` also writes `a0 = 0`. `cm.mvsa01`
copies `a0`, `a1` into two `s0..s7` registers, `cm.mva01s` copies them back.
`cm.jt index` loads the jump target from the `jvt` CSR (0x017) table at
`(jvt & ~0x3f) + index * XLEN/8` and jumps; `cm.jalt` (index 32..255) sets
`ra` and calls. Displays print the register list and the adjustment as
`cm.push {ra,s0-s1},-0x10`. Before this the issue's `-Os` prologue decoded as
`c.fsdsp fs8,0x30(sp)` and its epilogue as a float store followed by a jump
through whatever `ra` held, so the saves, the stack adjustment and the return
were lost. Exercised by `tests/stages/kuna-riscv-zcmp.xml` (the issue's
`keep`, hand-written `swapcall`/`zret`/`popsep`, the raw push/popret p-code)
and `kuna-cli/tests/riscv_zcmp.rs` (one decode per encoding shape against
LLVM's names, RV32 and RV64). Zcb, Zicond and the T-Head vendor extensions
the issue also lists are not decoded.

### RISC-V moves and conversions from FP to integer registers (GH-831)

`fmv.x.d` copies the 64-bit pattern of its FP source into the integer
destination. `fmv.x.w` copies the low 32 bits of the FP register and, on RV64,
sign-extends them to the register width. `fcvt.w.d`, `fcvt.wu.d`, `fcvt.w.s`
and `fcvt.wu.s` write their 32-bit result the same way. The unsigned forms
convert to a 64-bit integer and keep its low 32 bits, so a source in
[2^31, 2^32) gets its unsigned value, which a 32-bit signed conversion cannot
represent.
The FP operand is read as a value. Reading it through a register-space pointer
to the operand's address would read the temporary that the operand table
exports, at register offset 0x900, which prints as `dat_900`. The result is
written to `rd` with `assignW`. A destination table that exports a temporary
copy of the register would drop the write, which made these conversions
produce no value at all. The fix is in the RISC-V SLEIGH sources, so
`riscv.lp64d.sla`, `riscv.ilp32d.sla` and `andestar_v5.sla` must be rebuilt.
Exercised by `tests/stages/gh831-riscv-fpmove.xml` (RV64: a call result moved
by `fmv.x.d` and `fmv.x.w`, and all four conversions) and
`tests/stages/gh831-riscv32-fpmove.xml` (the RV32 forms).

The x87 `FIST` and `FISTP` lifts preserve integer conversion as width-specific
`x87_float_to_int16`, `x87_float_to_int32`, or `x87_float_to_int64` user operations.
Each receives the full 80-bit operand and control word, retaining rounding-mode
dependence and masked-invalid conversion behavior symbolically. A generic
round-then-cast would incorrectly impose half-away rounding and discard the
control word. `FISTP` retains its stack pop; `FIST` does not pop. `FISTTP` remains
the separate truncating conversion. These operations do not add modeling of
x87 status updates or unmasked exceptions that suppress writes and pops. When
the control word provably selects round-toward-zero, as in compiled C
conversions, `x87truncate` (§3.5) turns the operation back into `FLOAT_TRUNC`.
That proof reads the control word's dataflow, so every instruction that
replaces the control word defines it: `FLDCW`, `FLDENV`, `FRSTOR`,
`FINIT`/`FNINIT`, and the reinitialization after `FSAVE`/`FNSAVE`. `FXRSTOR`
loads it from the first word of its area. `XRSTOR` and `XRSTORS` load it the
same way when `EAX` bit 0 and the area's `XSTATE_BV` bit 0 are set, reset it
to `0x037f` when only `EAX` bit 0 is set, and leave it unchanged otherwise.

The x86 `BOUND` lift loads adjacent signed lower and upper limits at the
operand width and passes the index and both limits to the side-effecting,
outputless `x86_bound_check16` or `x86_bound_check32` user-op. Its contract is to
continue normally exactly when `lower <= index <= upper`, with all comparisons
signed at the named width, and otherwise raise the vector-5 bounds-range
exception (#BR) associated with the faulting instruction. Normal completion
preserves registers and flags. The user-op introduces no ordinary-call
arguments, clobbers, or stack adjustment, and avoids adding control-flow
diamonds around every check. The abstraction does not specify OS handler
dispatch or resumable exception state. Both operand widths preserve the checks
instead of lifting to an empty operation list.

In 64-bit mode the x86 spec decodes the user-interrupt group (`uintr.sinc`):
`SENDUIPI r64` is the `F3`-prefixed register form of `0F C7 /6` (a `66` or
`REX.W` prefix does not change its 64-bit operand), so it is no
longer lifted as `RDRAND`, and `UIRET`, `TESTUI`, `CLUI` and `STUI` are the
`F3`-prefixed `0F 01 EC..EF` forms (`CLUI`/`STUI` were `RDPKRU`/`WRPKRU`). Each
lifts to a user-op of its own name; `UIRET` pops `RIP`, `RFLAGS` and `RSP` and
returns, and `TESTUI` writes `CF` from its user-op and clears the other
arithmetic flags. `PREFETCHIT0`/`PREFETCHIT1` are the RIP-relative `0F 18 /7`
and `/6` encodings, lifted as the other prefetch hints are (no operations);
every other `0F 18 /4..7` encoding stays a reserved NOP. The AVX-512PF
`VGATHERPF0/1{D,Q}P{S,D}` constructors take their VSIB operand (`vm32z`,
`vm64z`, `vm32y`) like the `VSCATTERPF` family, so the index is the ZMM or YMM
register the SIB names and the user-op receives the gather address; the lift
loads nothing. Outside 64-bit mode `z_vm64z` is the 32-bit-address form of
the same operand (`vMem32z`), so the qword-index gathers still decode in
32-bit code, while the other qword-index EVEX scatters (`VSCATTERPF*Q*`,
`VPSCATTERQ*`) are still built for 64-bit mode only. An index in
`ZMM16`..`ZMM31` (`EVEX.V'`) still reads as `ZMM0`..`ZMM15`, as for every EVEX
VSIB operand. Exercised by
`tests/stages/gh1627-x86-senduipi-gatherpf.xml`.

The x86 VMX lifts report the instruction's outcome the way the hardware does
(Intel SDM 31.2, "Conventions"): each of `VMLAUNCH`, `VMRESUME`, `VMXOFF`,
`VMXON`, `VMPTRLD`, `VMCLEAR`, `VMWRITE`, `INVEPT` and `INVVPID` is a user-op
of its own name whose 4-byte result is the status, 0 for VMsucceed, 1 for
VMfailValid and 2 for VMfailInvalid (the values the `__vmx_*` compiler
intrinsics return), and the `vmxflags` macro writes `ZF = status == 1`,
`CF = status == 2` and clears `OF`, `SF`, `AF` and `PF`, so a following
`setna`/`jbe` tests that status and a `jz`/`jc` picks one failure kind.
`VMREAD` keeps its value output and takes the status from the input-less
`vmx_status` user-op that follows it; `VMPTRST` stores the result of `vmptrst`
to its operand (it no longer passes the loaded qword to the user-op) and
always succeeds. In 64-bit mode `VMREAD r/m64, r64` and `VMWRITE r64, r/m64`
decode whatever `REX.W` says, since their operand size is fixed at 64 bits
there and compilers encode them without the prefix. `VMFUNC` and `VMCALL`
write no flags: `VMFUNC` leaves them unchanged, and the flags after a guest's
`VMCALL` are whatever the hypervisor returns. Exercised by
`tests/stages/gh1628-x86-vmx-decode-flags.xml`.

For the bounded local policy (`kuna_localstackviews.rs`), the `FlowEmit::dump` seam in
`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs` records original STORE and
persistent memory COPY identities for the bounded P6 policy. Register COPYs do
not contribute. Generational operation identity and original receiver storage
are retained separately from instruction-start flags, which clones can copy.
The callback changes neither lifted P-code nor flow; it supplies provenance
before optimization can create indistinguishable same-address reconstructions.

## 2.9 Go stack-growth prologue folding

**(kuna) `option gomorestack off|auto|always`, default auto,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_gomorestack.rs
(ActionGoMorestack)`.** Every non-leaf function the Go compiler emits opens
with a stack-growth guard: compare SP against the goroutine's stackguard
(`0x10(%r14)` under the amd64 register ABI, the TLS-reached `g` before it), on
failure call `runtime.morestack`/`runtime.morestack_noctxt`, and **loop back to
the function entry** to re-run the prologue on the grown stack. The check is
runtime machinery — the function's own semantics are the fall-through path —
but the back-edge makes the entry a loop head: every live argument register
joins its incoming value with its after-growth value, so parameter recovery
sees phi-fed arguments on every non-leaf Go function and the body renders
wrapped in a loop whose latch calls the runtime. The fold restores
straight-line entry flow.

**Matching is a shape, not a name.** The matcher is the first shared
entry-guard-loop shape in `decompiler/crates/kuna-decomp/src/infra/idiom.rs
(match_entry_guard_loop)` (the language-runtime idiom vocabulary of
`docs/multilang.md` W2): the cold arm is a basic block whose ONE predecessor
and ONE successor are the same block — the guard — which itself ends in a
CBRANCH and sits directly on the inserted empty entry block
(`FlowInfo::generate_blocks` inserts one whenever the start address has an
incoming edge, which the loop back-edge guarantees here). Only inside that
shape is the callee name consulted (`kuna_gomorestack.rs (is_morestack_name)`:
`runtime.morestack` and its `_noctxt`/`c`/`.abi0` spellings — names only the
Go runtime package can define, supplied by the pclntab on a stripped binary or
the symbol table on an unstripped one). A coincidental `runtime.morestack`
call in straight-line flow therefore cuts nothing, and a name-free guard
cuts nothing either.

**The edit and the window.** One `remove_branch` on the guard's cold edge plus
`remove_unreachable_blocks` — the `securitycheck`/`stackguard` primitives —
performed **pre-SSA** (`get_heritage_pass() == 0`, registered at the top of
`mainloop` directly after `cleanupcode`, which owns the same window), so the
entry phi never forms and the guard's compare and stackguard load lose their
readers and die to the ordinary dead-code fixpoint. Deleting the edge asserts
what the runtime guarantees: the function body runs on a stack that holds its
frame.

**The truncated form.** On an unstripped image the discovered no-return
propagation reaches `runtime.morestack*` through its `newstack` tail, marks it
diverging, and flow then HALTS at the prologue's call: the back-edge is never
lifted, no entry block is inserted, and the loop shape above cannot exist —
which silently kept the guard on every function of such an image while its
stripped twin folded. The matcher therefore accepts a second, equally tight
sub-shape (`decompiler/crates/kuna-decomp/src/infra/idiom.rs
(match_entry_guard_halt)`): the cold arm is a basic block with no out-edges
whose ONLY call is the matched runtime routine, its one predecessor ends in a
CBRANCH, and that predecessor is the function start (a block nothing enters —
without the back-edge there is no inserted entry block). The edit is the same
guard-edge cut. The no-other-call refusal is what keeps a real panic arm —
also diverging, also guarded — out of reach: a genuine runtime prologue arm
contains nothing but the growth call.

**Modes.** `auto` (shipped default) acts only when the image's source language
is Go — the `sourcelang` fact (chapter 01), so the pass is a structural no-op
on every non-Go binary and the XML datatest corpus cannot see it; `always`
drops the language test for corpora with no detection signal (the stage test's
bytechunk); `off` keeps the guard for auditing a hand-patched stackguard.
Pinned by `tests/stages/kuna-gomorestack.xml` (four passes: off/always over
the loop form, then `option noreturn runtime.morestack_noctxt` reproduces the
truncated form and off/always pin it) and by the kuna-console
`verify_go_morestack` gate, which builds a real stripped Go binary and proves
the detection-driven `auto` path end to end.
Pinned by `tests/stages/kuna-gomorestack.xml` (two-pass, off = the `while` loop
and the `morestack_noctxt()` call render, always = both gone and the body
survives) and by the kuna-console `verify_go_morestack` gate, which builds a
real stripped Go binary and proves the detection-driven `auto` path end to end.

## 2.10 Go write-barrier folding

**(kuna) `option gowritebarrier off|auto|always`, default auto,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_gowritebarrier.rs
(ActionGoWriteBarrier)`.** Every pointer store the Go garbage collector must
see compiles to a flag-test diamond: when `runtime.writeBarrier` is set, a
`runtime.gcWriteBarrier<N>` thunk hands back the GC pointer buffer (R11 on
amd64) and the cold arm records the old and new values in it; both paths then
perform the program's own stores at the join. The cold arm is GC bookkeeping,
and worse than noise in the output: the thunk's buffer register is not a
modeled return, so the recording stores read an undefined local, and the
value split can mangle even the real store's address expression.

**The second shared idiom shape.** The matcher is
`decompiler/crates/kuna-decomp/src/infra/idiom.rs (match_guarded_cold_call)`:
a one-block cold arm holding exactly one call (`block_has_other_call` refuses
an arm with a second transfer — that is a real `if` body), whose guard ends in
a CBRANCH and whose other out-edge closes the diamond in ONE hop. Either
branch polarity is accepted — Go emits the barrier arm as the fall-through —
because the cold arm is identified by what it contains, and the callee name
(`kuna_gowritebarrier.rs (is_write_barrier_name)`: `runtime.gcWriteBarrier`,
`gcWriteBarrier1`–`8`, their `.abi0` spellings, and the bare assembly thunk
`gcWriteBarrier`, whose pclntab name carries no package path) is only
consulted inside the shape. `runtime.wbBufFlush*` is deliberately not
matched: user code never calls it inline — it is the thunks' own slow path.

**The edit and the window.** One `remove_branch` on the guard's cold edge
plus `remove_unreachable_blocks`, pre-SSA, registered directly after
`gomorestack` (the same window, for the same reasons: no INDIRECT effects to
unpick, no MULTIEQUAL to patch, and the loads feeding only the GC buffer die
to the ordinary dead-code fixpoint). The program's stores live at the join,
which both arms reached, so nothing the program performs is deleted — the
stage test pins the store surviving once per pass, never duplicated, never
dropped.

**Modes.** `auto` (shipped default) acts only when the image's source
language is Go (the `sourcelang` fact, chapter 01); `always` drops the
language test for no-signal corpora (the stage test's bytechunk); `off` keeps
the barrier for auditing GC behavior. Pinned by
`tests/stages/kuna-gowritebarrier.xml` (two-pass, hand-assembled diamond in
the compiler's own polarity) and by the kuna-console `verify_go_writebarrier`
gate, which builds a real stripped Go binary and proves the detection-driven
`auto` path end to end.

### Early Go jump chains (`kuna_gojumpchain.rs`)

`kuna_gojumpchain.rs (ActionGoJumpChain)` runs before Go write-barrier
recognition, while heritage has not yet built SSA. Unoptimized Go builds place
unconditional forwarding jumps between the flag test and runtime bookkeeping.
Later branch cleanup is too late to expose these shapes to the early pass.

It runs whenever `gowritebarrier` is enabled on a Go image.
It matches a conditional whose two forwarding paths lead to a single-entry
block with exactly one recognized barrier call and its common join. It removes
only forwarding blocks in those paths, including any between the call and join;
unrelated control flow is unchanged. Each removable block must be non-entry,
have one predecessor and successor, and contain exactly one unconditional branch.
Self-loops, two-block cycles, duplicate-edge cases, and blocks with assignments,
loads, stores, calls, or conditional branches are excluded. The existing
block-removal primitive redirects the edge and resets structure.

This normalization removes no computation or memory effect. The existing
`gowritebarrier` pass independently removes the exposed runtime bookkeeping.

## Octeon integer targets

Explicit BE Octeon/Plus/II/III language variants share the MIPS core while replacing the four CP2 load/store opcode meanings with bit-test branches. Their conditions are sampled before delay-slot execution. Integer extension arithmetic, comparisons, population counts and bitfield operations use ordinary p-code; II/III additionally expose indexed loads with exact width and signedness. Generic MIPS retains its opcode meanings and SPECIAL2 fallback; Octeon has no wildcard SPECIAL2 success.

On Octeon II and III, CP0 register 31 selectors 2 through 4 name independent
64-bit kernel scratch registers, `KScratch1` through `KScratch3`. Octeon III
also exposes selector 5 as `KScratch4`. Both `mtc0`
and `dmtc0` write the full GPR to these registers. A subsequent `mfc0`
sign-extends the low word, while `dmfc0` reads all 64 bits. The processor
profile marks each supported slot volatile so each transfer remains observable across
calls and repeated writes.

Both 64-bit address and 32-bit address (N32) variants have explicit soft-float compiler specifications; III also offers hard-float models. ELF selection and compiler conventions are described in chapters 01 and 04. System and crypto coverage remain separate from the integer and memory operations described here.

The generic MIPS `save`/`restore` constructors and their helper tables are also
excluded from every Octeon variant. Their SPECIAL2 function 0x1f overlaps the
Octeon II/III load-and-atomic instructions. Disabling only the wildcard SPECIAL2
constructor is insufficient: an unsupported atomic must fail assembly decoding
and p-code lifting without emitting stack effects. Original GNU-assembled atomic
probes cover both colliding constructors; generic MIPS retains them unchanged.

`specs/Ghidra/Processors/MIPS/data/languages/octeonAtomics.sinc` models
SAA/SAAD on Plus and later, and the twelve LA forms and ZCB/ZCBT on II/III.
Read-modify-write instructions use one width-specific stateful user operation,
with their address and value captured before any aliased register is replaced.
Word results sign-extend to 64 bits. A zero destination discards the result while
retaining the operation; zero sources supply literal zero. Reserved fields and
generation exclusions remain decoding failures. These operations require an
execution model; replacing them with ordinary load/add/store is not equivalent.
They decode on the generations that define them in every `octeoneffects` mode:
upstream lifts them only through generic MIPS's SPECIAL2 catch-all, which
Octeon excludes, so there is no upstream lifting for `off` to restore. Cavium's
binutils moved SAA/SAAD to Octeon I in 2012, but Linux's Cavium-written feature
check enables SAA only from CN58XX, so Octeon I still rejects them.

Octeon LL/LLD establish reservation state through user operations. SC/SCD return
a runtime success byte and conditionally update memory through the same state,
instead of inheriting generic MIPS's unconditional store-and-success p-code.
An executor must specify its memory mapping, interference and reservation rules.
In particular, flat ordinary RAM execution does not model Octeon III's extended
128-bit scratch/LMT operation, MMIO, cache state or TLB exceptions.

SYNC, SYNCW, SYNCWS, SYNCS and SYNCIOBDMA (selectors 0, 4, 5, 6 and 2, as the
CN50XX hardware manual defines them) retain distinct ordering operations.
Repeated barriers remain observable. Every other selector, including 1 and 3,
which Cavium's assembler alone aliases as `syncio`/`syncioall` and its SDK
deprecates as no-ops, disassembles as `sync 0xN`, as upstream GNU binutils
prints it, and lifts as `octeon_sync_unknown(N)`; decoding does not establish
its execution semantics. A single-thread executor may record
barriers without proving device completion or inter-core ordering. The
decompiler's memory guards and pointer roles are described in chapter 03.

## Verified Rust stack-probe summaries

`rustprobestack` ships off in every preset: its predeclared default comparison
exceeded the 5% wall-time confidence bound. When enabled, it runs before
ExtraPopSetup, FuncLink and SSA. At explicit `auto` it
requires Rust source-language evidence; `always` permits the same proof on other
images, and `off` retains the helper. The action in
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_rustprobestack.rs` matches the
complete 57-byte AMD64 page-probing helper, canonical x86-64 register storage,
a direct relative CALL and its raw stack push/return-address store, and an
immediately following `sub rsp,rax`. The full RAX frame-size constant must reach
the call within 48 raw operations in the same block, with no intervening call,
branch or overlapping unknown write, and be at most 16 MiB. Unavailable bytes,
changed helper bodies, interior targets, injected/inline/nonreturning call facts,
and intervening flag observations decline the summary.

The summary preserves the existing return-address store, writes saved RBP eight
bytes below the call-time SP, restores SP by eight bytes for RET, and writes R11
as zero for a zero frame or `((frame - 1) % 4096) + 1` otherwise. Other general
registers retain their values; the next SUB kills the helper's arithmetic flags.
Ordinary SSA and dead-store analysis decide which scratch writes remain. The
option deliberately abstracts page-touch reads and their fault behavior and is
therefore destructive. It never suppresses a call by its name or in the printer.

The live shared image must prove mapped coverage of every helper and call-site
byte. Direct reads leave the loader prefetch window unchanged; frontends without
that coverage interface retain the call. An overlay participates through the live
image, so stale file bytes cannot establish the helper identity.

The saved-RBP store carries transient callee-spill provenance so P6 does not
reserve its bytes as a caller callee-save slot. This affects storage ownership,
not the store's value or observability.

The summary declines when `stackviews` or `stackalias` is enabled. Those policies
retain transient physical stack writes, which can create an independent scalar
in the tail of a later buffer. Their original call representation remains until
that overlapping ownership can be represented without shrinking the buffer.

## arm64e pointer-auth failure checks (`ptrauthtrap`)

**(kuna) `option ptrauthtrap on|off`, default on,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_ptrauthtrap.rs
(ActionPtrAuthTrap)`.** The AArch64 SLEIGH spec gives every pointer-auth
instruction a `ShowPAC` context, off in `AARCH64.pspec`, and with it off the
instruction lifts to no p-code, except that a form writing a general
register passes it through unchanged (the SLEIGH repairs at the top of this
chapter). `paciasp`, `pacibsp` and
`autibsp` vanish; `pacia`, `pacda` and `xpaci` leave their register as it
was. `retab` is a plain return. `braa`, `blraa` and
`blraaz` branch to their first register exactly like `br` and `blr`, so a
call target the decompiler resolves through `blr x8` resolves the same way
through `blraa x8, x9`. `ldraa` is a plain load. The decompiler therefore
treats every signed pointer as already authenticated.

One construct survives that. A CPU without `FEAT_FPAC` does not trap on a
failed `aut*`: it returns the pointer with an error code in its top bits, and
the fault only comes at the next use. So Apple's clang checks the result
inline and branches to `brk #0xc470 + key` when it is bad. LLVM reserves
those four immediates for this trap. There are two forms:

- Before a tail call, `eor x16, x30, x30, lsl #1; tbz x16, #62, ok` tests that
  bits 62 and 61 of the authenticated return address agree.
- After a data `aut*`, the result is compared with its `xpac`-stripped copy.

The second form folds by itself, because the hidden `xpac` leaves the copy
equal to the original. The first reads the incoming `x30`, which nothing can
fold. It printed `if ((v1 ^ v1 << 1) >> 0x3e & 1) { (*SoftwareBreakpoint(0xc471,..))(); return; }`
before nearly every tail call of an Apple binary: 205 times in an iOS system
daemon, 1,017 times in a system framework. (`brktrap` above now ends the flow at
the `brk` itself, so a check this pass keeps prints as
`if (...) SoftwareBreakpoint(0xc471,..);`.)

**Matching.** The trap block is the anchor. It is a basic block whose ops
all come from one instruction, and that instruction's `SoftwareBreakpoint`
`CALLOTHER` carries an immediate in `0xc470..=0xc473`. The immediate alone is
not evidence: any AArch64 code can branch to a `brk #0xc470` on a condition of
its own, and cutting that edge would delete a real check. So an in-edge that is
one arm of a CBRANCH is removed only when the guard's condition is the bit
test of the return address, `((x30 ^ x30 << 1) >> 62) & 1` compared with 0 or
1. The shape is what LLVM emits and nothing else does: no image-format gate is
kept, so the pass runs the same under every front-end (object loader, XML
`<binaryimage>`, Ghidra, web). Before SSA the reads are not linked to their
writes, so the test is followed back through the guard block's own ops by
storage: the CBRANCH condition to the `INT_AND` with 1, the `INT_RIGHT` by 62,
the `INT_XOR` of `x30` with an `INT_LEFT` of `x30` by 1. The `x30` read must
see the return address, either unwritten anywhere in the function or reloaded
from the frame (a `LOAD` whose address is `sp` or `x29` plus constants, directly
or through one copy of a temporary, as `ldp x29, x30` lifts): a value the code
itself put in `x30` (`mov x30, x0` in that block or an earlier one,
`ldr x30, [x0]`) is some other value. The edge cut must be the arm taken when
the two bits disagree, the failed check; the polarity is followed through the
`INT_EQUAL`/`INT_NOTEQUAL`/`BOOL_NEGATE` chain and the CBRANCH's boolean flip,
so a guard that traps when the bits agree, which on any authentic return
address always traps, keeps its trap. On arm64e hardware a forged `x30` fails
authentication, so that test only fires on a pointer-auth failure. A trap block entered any other way
keeps that entry, and so does a CBRANCH whose both arms trap: no arm would be
left to fall through to.

**The edit and the window.** `remove_branch` plus `remove_unreachable_blocks`,
pre-SSA, registered after `gowritebarrier` in the same window. The `eor` and
the `x30` read lose their only reader and die to dead-code elimination.
`off` keeps the checks, to audit where the compiler authenticates. Pinned by
`tests/stages/kuna-ptrauthtrap.xml` (two passes over the `macho_arm64e_auth`
fixture, one over `macho_arm64e_brk`, whose `brk #0xc470` and `brk #0xc472`
traps sit behind a `w0` compare and an `x0` bit test and stay, and plain-AArch64
bytechunks of the real check, the same compare, a `mov x30` forgery in the
guard block and in an earlier block, an `x30` load from a non-frame address, and
a guard that traps when the bits agree).

## 2.11 Recovered bodies

Before the `FlowInfo` is built, `decompile_drive.rs (generate_flow_once)` asks
the deobfuscation plane whether the function is lifted from a recovered body
instead of its bytes, and after the plain flow `generate_flow` asks it once
more (chapter [10](10-deobfuscation.md), §10.1). When a body is recovered, the
flow follower lifts its overlay through the ordinary translator calls, its
mapped-byte checks accept overlay addresses, and the instruction bound is at
least 4,000,000. VM devirtualization (the `devirtualize` technique of `option deobfuscate`) is the plane's first
deobfuscator (§10.2).

## Darwin AArch64 stack probes

Apple clang calls `___chkstk_darwin` before it allocates a frame larger than a
page or a variable-length array, with the byte count in `x9`. The probe touches
each page below the stack pointer and returns. It writes no register but `x9`,
the `x16`/`x17` call scratch and the flags, and the code after it reads the
argument registers it was entered with. The AArch64 prototype model kills `x0`,
`x1` and `x8`-`x18` at every call, so such a read became the call's return value
or a value nothing assigns: `int big_frame(int k)` printed as
`int _big_frame(void)` with `v2 = __chkstk_darwin();`, and a variable-length
array was sized from an unassigned `x1`.

With `option chkstkdarwin` on (the default), the action in
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_chkstkdarwin.rs` removes those
calls from the raw p-code. It runs right after `rustprobestack`, before
ExtraPopSetup, FuncLink and SSA, and only on a Darwin AArch64 image: an AArch64
language and an Apple container (Mach-O, fat Mach-O or dyld shared cache,
`Architecture::image_apple`, which the console sets at `load file`; the XML
`<binaryimage>` bootstrap never does). A direct `CALL`
matches when its callee is named `__chkstk_darwin`, as the Mach-O loader names
the import (one leading underscore stripped), or `___chkstk_darwin`, as an image
that defines it does. A `CALLIND` matches when a backward walk of at most 32 raw
operations in its block finds its target loaded from a constant address built
only from `COPY` and `INT_ADD` of constants, as in
`adrp x16; ldr x16,[x16,#off]; blr x16`, and a function symbol of either name
starts at that address. The walk declines at a call, at a partial write of the
storage it follows and at any other producer. A call whose prototype carries an
inject id, the inline flag or the no-return flag is left alone, and so is a call
followed by a `RETURN` at its own address: a jump the flow turned into a call,
such as the `br x16` of the probe's own `__stubs` entry, has no code after it
that could read what the probe preserves.

The match is by name because the probe is an import: the image holds no body to
check, and the dynamic linker binds the slot by that name. A call-fixup, which is
how Ghidra removes the Windows `__chkstk`, is woven in when flow follows a direct
call; this call stays indirect until ActionDeindirect resolves the slot, so a
fixup would cost a restart of every function with a large frame. The probe's page
touches, and the stack-overflow fault they turn into, are not modelled. On
x86-64 the probe takes its size in `RAX` and its `CALL` pushes a return address,
so that target is not served, and an ELF or PE function that happens to carry
the name keeps its calls. The option is destructive by declared intent: it
deletes a real call and the stack-overflow fault its page touches can raise.
Through an arm64e `__auth_ptr` slot (`adrp x16; ldr x16,[x16,#off]; blraaz x16`,
named by `authptrcall`) the same walk matches, since the slot carries the
import's function symbol. `off` keeps the call.
