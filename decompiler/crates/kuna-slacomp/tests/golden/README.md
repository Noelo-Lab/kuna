# Compiler oracle

`compiler.sha256` pins the SHA-256 digest of each decompressed `.sla` element
stream produced by Ghidra's C++ `sleigh_opt` at revision
`cef869af04c4740a71ad31a55704045b1b0d1644`. Compression bytes are excluded because
flate2 and zlib can compress the same stream differently. The manifest covers
53 specs, including both endiannesses, Toy variants, major processor families,
Hexagon's named sections and crossbuilds, and inherited context assignments
across nested `with` blocks. The named-bitrange fixtures exercise reads and
writes of one-bit, nine-bit and byte-aligned aliases in both endiannesses.
The terminal-pattern fixture covers overlapping patterns resolved by their
intersection, disjunctions and nested specializations.

The Rust test compiles the listed sources and compares directly with these
digests. It needs no prebuilt `.sla` files, Ghidra installation or C++ toolchain.
The other golden text files pin scanner, parser and macro-expansion traces.

The two SuperH4 entries include the `fipr` and `ftrv` vector lane offsets.
The little-endian formulas changed; the big-endian stream records the new
source lines. `slacomp` reproduced both previous digests on the previous
sources before generating these entries.

The Octeon integer variants were added using the recorded C++ compiler. The
generic MIPS32/MIPS64 entries were regenerated because the conditional Octeon guards
move source line numbers stored in the element stream. That compiler reproduces
the old MIPS digests on the previous sources; the generic constructors retain
their meanings. The Rust compiler matches all six new element streams.

The Octeon save/restore exclusion updates these six entries again: the generic
MIPS streams reflect moved source locations, and the Octeon streams exclude the
colliding constructors. The recorded native compiler reproduces all six prior
digests on the prior sources and supplies all six replacement digests. The
atomic-refusal and generic save/restore tests also run against its output.

The Octeon atomic memory operations update these six entries again. The pinned
native compiler reproduces all six previous digests and matches the Rust
compiler on the updated sources. Comparing its generic MIPS XML outputs before
and after the change finds only constructor `line` attributes changed by the
conditional guards; their instruction semantics are unchanged. The Octeon
streams include the generation-specific atomic and ordering operations.
Removing the `syncio`/`syncioall` names for SYNC selectors 1 and 3 updates
the four Octeon entries only. The pinned native compiler reproduces their four
previous digests on the previous sources and matches the Rust compiler on the
updated ones.

The generation-specific Octeon II/III kernel scratch selectors update the six MIPS entries. The
pinned C++ compiler reproduces the prior hashes on the base and yields the
same six updated element streams as the Rust compiler. The generic MIPS32
and MIPS64 XML outputs differ only in constructor source line numbers.

The four Octeon digests include the saved-PC transfers, the Status word write,
exception-level selection and the Octeon III ERETNC constructor. The native
Ghidra SLEIGH compiler reproduces the previous digests on the base sources
and agrees with Rust `slacomp` on all four updated streams.

The SPARC entries include kuna's destination corrections for `fdtoi`, `fqtoi`,
`fstox` and `fqtox`. The first three were regenerated with Ghidra's C++
compiler on the corrected sources, which reproduces the previous hashes on the
unmodified sources; the `fqtox` correction was regenerated with `slacomp`,
which reproduces those C++ digests. The current digests also cover the branch
conditions sampled before a delay slot (`icc`/`xcc` `cs`, `neg` and `vs`, and
the non-annulled register branches). They were regenerated with the recorded
C++ compiler, which reproduces the previous SPARC digests on the previous
sources; `slacomp` produces the same digests.

The AArch64 entry includes kuna's write of the whole 64-bit register by the vector
instructions with a 32-bit general destination, the scale of the half-precision
fixed-point conversions, the bit copy of the half-precision `FMOV` and the unsigned
conversions of a single or a double to 32 bits. It was regenerated with `slacomp`, which
reproduces the previous digest on the previous sources.

The x86 entries include the width-specific x87 integer-conversion operations,
the control-word writes of `FXRSTOR` and `XRSTOR`/`XRSTORS`, and the signed
BOUND operand loads and bounds-check user-ops.
They were regenerated with the recorded C++ compiler after checking that it
reproduces both unmodified x86 hashes; kuna’s compiler produces the same changed
element streams.
The combined digests were produced with `slacomp`, which reproduces the
pinned C++ digests for each of those changes applied alone.
The three x86 digests were regenerated with `slacomp` again for the UINTR
group (`uintr.sinc`), the RIP-relative `PREFETCHIT0/1` constructors and the
VSIB-operand `VGATHERPF` constructors; `slacomp` reproduces all three
previous digests on the previous sources.
The three x86 digests were regenerated with `slacomp` again when the VMX
instructions gained their status flags (and VMREAD/VMWRITE their REX.W-free
64-bit decode); `slacomp` reproduces all three previous digests on the
previous sources.
`x86-16.slaspec` (16-bit x86 with the real-mode code segment in the decode
context) was added with a digest from the recorded C++ compiler, which
`slacomp` matches. Its `ia.sinc` hook replaces three blank lines, so the
`x86.slaspec` and `x86-64.slaspec` digests are unchanged, source lines
included.
Its digest was regenerated with the recorded C++ compiler, which `slacomp`
matches, when 16-bit x86 gained the 8087-emulator decode: the x87 ESC
constructors moved into an `x87` table there. Their `ia.sinc` lines changed
in place (each quoted mnemonic and `X87_Dn` macro expands back to the old
text outside 16-bit x86, and the table's `with` block is under `@ifdef IA16`),
so the `x86.slaspec` and `x86-64.slaspec` digests are again unchanged.
The `x86-64.slaspec` digest was regenerated with `slacomp` when the decode began to
ignore a REX prefix that comes before a legacy prefix, as the CPU does. `slacomp`
reproduces all three previous x86 digests on the previous sources. The recorded C++
compiler also reproduces them, and it gives the same new `x86-64.slaspec` digest on
the updated sources. The constructor
replaces two blank lines under `@ifdef IA64`, so the `x86.slaspec` and
`x86-16.slaspec` digests are unchanged, source lines included.
The three x86 digests were regenerated with the recorded C++ compiler when the
VEX and EVEX element extracts (`VPEXTRB/W/D/Q`) took their general register
from the ModRM field that names it and their element from the low bits of the
immediate. That compiler reproduces all three previous digests on the previous
sources, and `slacomp` produces the same three new digests.
They were regenerated again when the EVEX memory forms of those extracts gained
their Tuple1 Scalar displacement scale, with Ghidra 12.1's C++ `sleigh_opt`. It
reproduces the previous three digests on the previous sources, and `slacomp`
produces the same three new digests.
They were regenerated again when the EVEX inserts, extracts and broadcasts
from memory (`VPINSRB/W`, `VEXTRACTPS`, `VPBROADCASTB/W`, the 32x2, 32x4,
64x2, 32x8 and 64x4 broadcasts, inserts and extracts) took the tuple type of
their memory operand. Ghidra 12.1's C++ `sleigh_opt` reproduces the previous
three digests on the previous sources, and it and `slacomp` produce the same
three new digests.
They were regenerated again when the VEX element extracts and inserts
(`VPEXTRB/W`, `VPINSRB/W`) began to ignore VEX.W, and the VEX and EVEX
`VPEXTRD`/`VPINSRD` began to ignore W outside 64-bit mode. Ghidra 12.1's C++
`sleigh_opt` reproduces the previous three digests on the previous sources,
and it and `slacomp` produce the same three new digests.
They were regenerated again when the AVX512-FP16 forms, `VPCOMPRESSB/W`,
`VPEXPANDB/W`, `VPMOVSX/ZX` `BD/BQ/WQ` and `VCVT(T)SS2(U)SI` took the tuple type of
their memory operand, and the VEX and EVEX forms whose W selects a 64-bit
general register began to ignore W outside 64-bit mode. Ghidra 12.1's C++
`sleigh_opt` reproduces the previous three digests on the previous sources,
and it and `slacomp` produce the same three new digests.
They were regenerated again when the EVEX `VPBROADCASTB/W/D/Q` forms that read
a general register gained that register as an operand, and the 256-bit byte
merge mask `YmmOpMask8` gained lanes 30 and 31. Ghidra 12.1's C++ `sleigh_opt`
reproduces the previous three digests on the previous sources, and it and
`slacomp` produce the same three new digests.
They were regenerated again when the VEX and EVEX prefixes outside 64-bit mode
began to ignore VEX.B, EVEX.B, EVEX.R' and bit 3 of vvvv, to reject EVEX.V'=0,
and the is4 register began to ignore imm8[7] there. Ghidra 12.1's C++
`sleigh_opt` reproduces the previous three digests on the previous sources, and
it and `slacomp` produce the same three new digests.
They were regenerated again when the EVEX 0x7F stores began to apply their
opmask, the EVEX `VPBLENDM*`/`VBLENDMP*` blends began to take masked-off lanes
from their first source, the EVEX `VMOVSD` 0x11 forms began to write their
destination under mask bit 0, and the 512-bit `VMOVUPS`/`VMOVUPD` 0x11 register
forms began to name ZMM registers. Ghidra 12.1's C++ `sleigh_opt` reproduces
the previous three digests on the previous sources, and it and `slacomp`
produce the same three new digests.
They were regenerated again when the gathers, scatters and gather prefetches
began to index with the vector register SIB.index and EVEX.V' name, to pass
their address to the user-op and to print their element size, the EVEX gathers
and scatters began to clear their opmask, the qword-index forms began to decode
outside 64-bit mode, `VGATHERQPS` began to merge by dword, the gathers of two
dwords into an XMM register began to zero it above them, the VSIB displacement
began to sign-extend, and an FS or GS override began to add its segment base.
Ghidra 12.1's C++ `sleigh_opt` reproduces the previous three digests on the
previous sources, and it and `slacomp` produce the same three new digests.
They were regenerated again when the EVEX compresses began to pack the elements
their opmask selects and to store only those elements, the 512-bit
`VPCOMPRESSD/Q` register forms began to name ZMM registers, the VEX.128
`VCVTPS2PH` began to store its qword and zero a register destination above it,
and the EVEX 256-bit `VCVTPS2PH` register form began to write all eight halves.
Ghidra 12.1's C++ `sleigh_opt` reproduces the previous three digests on the
previous sources, and it and `slacomp` produce the same three new digests.
They were regenerated again when the EVEX scatters began to store each element
the opmask selects at its own address, through the new `vsibIdxX/Y/Z`,
`vsibScale`, `vsibBase` and `vsibWrap` tables. Ghidra 12.1's C++ `sleigh_opt`
reproduces the previous three digests on the previous sources, and it and
`slacomp` produce the same three new digests.

The AArch64 entry includes kuna's rounding-mode corrections for the
`FCVT{A,M,N,P}{S,U}`, `FRINT*` and `FRINT32/64*` constructors, their four
rounding user ops, and the `FRINT32/64*` zeroing of the register bits above
the result. Its digest was regenerated with the recorded C++ compiler,
which reproduces the previous AArch64 digest on the unmodified sources;
`slacomp` produces the same digest.
It also includes the pass-through copy (`Rd = Rd`) the `ShowPAC=0` forms
of the pointer-authentication instructions that write a general register
now lift to. The digest was regenerated the same way: the recorded C++
compiler reproduces the previous digest on the previous sources and
`slacomp` matches it on the updated ones.
It also includes the memory-tagging constructors under `ShowMemTag=1`, whose
tag operation is now a user op producing the tagged pointer (`AddPtrTag`,
`ExcludePtrTag`, `LoadPtrTag`, `StorePtrTag`), without the alignment-fault
branch. That digest was regenerated with `slacomp`, which reproduces the
previous AArch64 digest on the previous sources.
It also includes the `W`-destination sign-extending loads (`ldrsb`, `ldrsh`,
`ldursb`, `ldursh`, `ldtrsb`, `ldtrsh`), which now sign-extend to 32 bits and
zero bits 63:32. The digest was regenerated with `slacomp`, which reproduces
the previous AArch64 digest on the previous sources and reports the same
compiler warnings on both.
The SVE2 three-input XOR constructor also changes the AArch64 entry.
Ghidra's native SLEIGH compiler reproduces the previous digest on the
original sources, and `slacomp` agrees on the updated digest.

The scalar SVE count instructions change the AArch64 entry again. The native
compiler reproduces the previous digest on the original sources and agrees
with the Rust compiler on the updated two-input count operations.

The single-predicate WHILELO constructors update the AArch64 entry for
predicate and NZCV writes. The pinned native compiler reproduces the base
digest and agrees with the Rust compiler on the changed spec.

The contiguous SVE word loads and scalar word broadcast change the AArch64
entry. The pinned native compiler reproduces the base digest and agrees
with the Rust compiler on the updated spec.

The X-register CASP constructor changes the AArch64 entry for register-pair
order and XZR handling. The native compiler reproduces the prior digest
on the base and agrees with the Rust compiler on the corrected spec.

The `addv` constructors into a byte register change the AArch64 entry again: the rest
of the vector register is cleared. The digest was regenerated with `slacomp`, which
reproduces the previous AArch64 digest on the previous sources.

The RISC-V entry includes the Zcmp/Zcmt constructors (`riscv.zc.sinc`), the
`Zcmp` context bit and the `c.fsdsp` guard on it. Its digest was regenerated
with `slacomp`, which reproduces the previous RISC-V digest on the unmodified
sources.
It was regenerated again when `c.jalr ra` and the `fscsr`, `fsflags` and `fsrm`
forms with one register twice began to read their source before they write.
Ghidra's C++ `sleigh_opt` reproduces the previous digest on the previous
sources, and it and `slacomp` produce the same new digest.

The ARMv8 little-endian entry includes the Thumb `stmia` base writeback that
applies when the base is in the register list. Its digest was regenerated with
`slacomp`, which reproduces the previous ARM digest on the previous sources.

The ARMv8 little-endian entry includes the carry-out the Thumb-2 `ands`,
`bics`, `movs` and `mvns` constructors now set from their shifter operand. Its
digest was regenerated with `slacomp`, which reproduces the previous ARM
digest on the previous sources.

The ARM entry includes the carry of the VFP compares (`FloatVectorCompare` in
`ARMneon.sinc`), set for unordered operands as `!tNG`, the negation of the
macro's own `op1 f< op2`. The edit replaces one line and adds no temporary, so
no source line and no unique offset moves. Its digest was regenerated with
`slacomp`, which reproduces the previous ARM digest on the unmodified sources.

The Hexagon entry includes the `vhist` constructors and the bit 27 that the
set-and-jump compounds require to be clear. It also includes the p-code of
`vrmpyweh` and `vrmpywoh`. The pinned C++ compiler reproduces
the previous digest on the previous sources and matches the Rust compiler on
the updated ones.
The TriCore entry includes the `DVSTEP.U` destination pair and unsigned
comparison corrections, the `DVADJ` adjustment as the manual writes it and the
overflow flags of `DIV` and `DIV.U`. `slacomp` reproduced the previous digest on
the unmodified sources and generated the replacement.
The TriCore entry includes the signed circular step and the result of
`SWAPMSK.W`. `slacomp` reproduced the previous digest on the unmodified sources
The TriCore entry includes the exact flags and saturation of its sums and
differences. `slacomp` reproduced the previous digest on the unmodified sources
and generated the replacement.
The TriCore entry includes the interrupt enable bit and priority that `BISR`
sets. `slacomp` reproduced the previous digest on the unmodified sources and
generated the replacement.
The Hexagon entry includes the `vhist` constructors, the bit 27 that the
set-and-jump compounds require to be clear, and the register shift counts,
rotates and bitfields. The pinned C++ compiler reproduces the previous digest on
the previous sources and matches the Rust compiler on the updated ones.
The Hexagon entry includes the `vhist` constructors, the bit 27 that the
set-and-jump compounds require to be clear, and the ends and starts of hardware
loops. The pinned C++ compiler reproduces the previous digest on the previous
sources and matches the Rust compiler on the updated ones.
set-and-jump compounds require to be clear, the ends and starts of hardware
loops, corrected results of scalar instructions, and instructions that were
missing, and corrected
memory forms, predicates, operands of named operations and vectors loaded
in a packet. The pinned C++ compiler
loops, corrected results of scalar instructions, traps, and instructions that were
missing. The pinned C++ compiler
reproduces the previous digest on the previous sources and matches the Rust
compiler on the updated ones.
loops, corrected results of scalar instructions, instructions that were missing,
corrected memory forms, predicates and operands of named operations, and names
for the two `sfmpy` forms with `:lib`. The pinned C++ compiler reproduces the
previous digest on the previous sources and matches the Rust compiler on the
updated ones.
differences, and its packed shifts. `slacomp` reproduced the previous digest on
the unmodified sources and generated the replacement.
differences, and its full-width products. `slacomp` reproduced the previous
digest on the unmodified sources and generated the replacement.
The TriCore entry includes the results of its float conversions. `slacomp`
reproduced the previous digest on the unmodified sources and generated the
replacement.
The TriCore entry includes the results of its float conversions, `QSEED.F` among
them. `slacomp` reproduced the previous digest on the unmodified sources and
generated the replacement.
sets, and the registers that the context instructions reload. `slacomp`
reproduced the previous digest on the unmodified sources and generated the
replacement, which the pinned C++ compiler matches.
The TriCore entry includes LHA, SHUFFLE, POPCNT.W, CRC32.B and CRC32L.W. `slacomp`
reproduced the previous digest on the unmodified sources and generated the
replacement.
The two `toy_wsz` variants save return addresses in words, including the
word after the delay slot for `callds`. The pinned C++ compiler reproduced
both previous digests and supplied the two new ones.

`xml_ops.xml` is the same pinned C++ compiler's `-y` output for
`snips/xml_ops.slaspec`. The CLI test compares XML output byte-for-byte in both
single-file and recursive modes, including the `BUILD` and `INT_ADD` opcode
names.

## Regeneration

Regenerate only for a reviewed compiler or upstream-spec change. Build
`sleigh_opt` from the recorded Ghidra revision using its C++ directory's
`make sleigh_opt` target. From the kuna repository root, run the following with
that executable's absolute path. Do not generate expectations with kuna's own
compiler.

```bash
oracle=/absolute/path/to/sleigh_opt
python3 - "$oracle" > /tmp/compiler.sha256 <<'PY'
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import zlib

manifest = Path("decompiler/crates/kuna-slacomp/tests/golden/compiler.sha256")
with tempfile.TemporaryDirectory() as scratch:
    output = Path(scratch) / "compiled.sla"
    for line in manifest.read_text().splitlines():
        if line.startswith("#"):
            print(line)
            continue
        _, source = line.split("  ", 1)
        subprocess.run(
            [sys.argv[1], str(Path(source).resolve()), str(output)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        encoded = output.read_bytes()
        assert encoded.startswith(b"sla\x04")
        digest = hashlib.sha256(zlib.decompress(encoded[4:])).hexdigest()
        print(f"{digest}  {source}")
PY
diff -u decompiler/crates/kuna-slacomp/tests/golden/compiler.sha256 /tmp/compiler.sha256
```

Review the differences before replacing the manifest. Record a changed oracle
revision in both this file and the manifest header.

Regenerate the XML fixture with the same compiler:

```bash
"$oracle" -y decompiler/crates/kuna-slacomp/tests/golden/snips/xml_ops.slaspec /tmp/xml_ops.sla
diff -u decompiler/crates/kuna-slacomp/tests/golden/xml_ops.xml /tmp/xml_ops.sla
```
The three x86 digests come from `slacomp`. They changed when 29 SSE and MMX
instructions that only write their destination (`PABSB/W/D`, `PSHUFHW/LW/W`,
`RCPPS`, `RSQRTPS`, `SQRTPD/PS`, `ROUNDPD/PS`, `PMOVSX/ZX`, `MOVMSKPD/PS`, `LDDQU`,
`MOVNTDQA` and `MOVDQ2Q`) stopped passing it to their user op as a source. `slacomp` reproduces the previous three digests on the
previous sources. No line of `ia.sinc` moved.
