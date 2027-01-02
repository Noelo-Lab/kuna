# 02 — Lift & flow recovery

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p2_lift
```

A SLEIGH `crossbuild` can use a named section of another instruction.
For example, the last word of a Hexagon packet runs the earlier words'
conditional operations and register commits in the order given by the spec.
`decompiler/crates/kuna-sleigh/src/sleigh.rs (append_cross_build)` resolves
each referenced instruction once using the context at its address.
It does not run that instruction a second time, replay context
changes or include its bytes in the length of the current instruction.
Named sections cannot themselves issue `crossbuild`. Starting a fresh decode
in the middle of a packet does not reconstruct context from preceding bytes.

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

For large single-root acyclic graphs with long joins,
`substrate/block/kuna_dag_dominators.rs` processes predecessors in topological
order. A binary ancestor table finds the common dominator at each join.
Small graphs, cycles, multiple roots and cheap joins use the iterative solver.

Instruction and byte queries over a headerless raw image use the caller's
SLEIGH language and file mapping without adding function entry points. Their
walks and mapping checks use byte offsets; input and reported CODE addresses
use the language's address units. Byte counts and lifted varnode offsets are
not rescaled.

`Carmel:LE:24:default` maps each little-endian triple to one CODE word.
At an even PC, bit 23 of the following word selects a full instruction
when set. Otherwise bit 23 of the first word selects two sequential issues
when set, or one parallel issue when clear. Direct entry at an odd PC
decodes a single left operation. Neither a previous visit nor a context
commit is needed. Relative jumps count CODE words from the issue address.
An unconditional call saves the word address of the next pair plus twice
the encoded slot count, high half first, in the separate 16-bit DATA space.
A return reads both halves above `sp` and uses the low 24 bits. Both adjust
`sp` before running their delay issues. A call resumes at the saved address,
not necessarily the end of the lifted group: a three-byte slot can leave
its sequential partner behind. The jump to the continuation is explicit.
An absolute jump or call takes the low 24 bits of a DATA long or an
accumulator. In the latter case it sees the accumulator from before the
preceding issue. A full encoding reads `a0` even if it names another
accumulator. Up to five delay issues run, three for the first of two
sequential words. In full conditional mode a false `ifexe` on `goabs`
suppresses both the jump and the pointer step, not the following issues.
Register moves into accumulators, `inc` and `dec` take their inputs before
either parallel word writes. A following issue reads the result, including at an odd entry or
in a delay slot. Parallel reads of the same address-register data port
both see zero. Parallel writes to one accumulator combine their write
masks using the right-hand result. The two sides update separate flag
banks. The arithmetic limit applies to the destination, not the zero
and sign tests. The preserved `ecfg` register supplies that mode if the
function does not set it. A register move bypasses limiting. A whole
accumulator copy carries all 40 bits and sets extension when the guard
differs from the sign of bit 31. An unsigned word moved into a whole
accumulator is zero-extended before the sign test.
Narrow sums and logic use registers or DATA. A compound assignment samples
one word and stores through the same address two issues later, stepping
as a store. `subb` subtracts one more if the carry on its side is clear.
Two sums in a pair read before either writes. A guard stops the accesses
and steps in D1, and tests the result and flags again in EX.
See `tests/stages/kuna-carmel-memory-sums.xml`. Sums of
words limit at 16 bits, sums with an accumulator among the sources at 32.
In wide arithmetic, a destination half takes bits 31-16. Zero, sign and
extension describe the result before limiting. The sticky limit flag also
records a lost result if no limiting mode is active. Logic preserves carry,
overflow and limit. Two operands of one full instruction from the same
address-register port both read the second register, unlike two sides, which
both see zero. A right-hand wide result into a half has no p-code if the
left side writes other bits of that accumulator, since the bits that the
shared write would store are not known.
Signed comparisons set overflow, zero and minus; unsigned comparisons set
carry and zero. A full comparison can read two DATA words. Each uses
its own displacement, low byte first. If both use a single pointer, a
first unit step carries into the second address before window correction.
See `tests/stages/kuna-carmel-compare-full.xml`. One operand can be a
long beside a whole accumulator. A signed comparison extends
the long by its sign, an unsigned one by zeros. The register operand
is sampled before the memory operand steps a pointer, even if both
name the same register. A literal store can step the pointer, but cannot
also encode a direct address or displacement. It bypasses the accumulator
scaler and the FFT threshold test. Register shifts take a signed seven-bit count. Both condition
tables sample the preceding flags once per issue, including a delay issue.
Each dynamic channel sees the other channel's old bit. Static and full
channels keep their stored bits.
Narrow loads, stores and repeat counts through `*(rN+rnN)` sample both
registers before either side writes. The sum wraps at 16 bits, ignores
the window and reverse mode, and leaves the pointer unchanged.
A store of `r` or `rn` reads its data through the pointer group's data
port before applying the step, even if the same register supplies the address.
Narrow loads and moves into `r` and `rn` write in OF. A source accumulator
therefore needs two issues of separation, and the destination becomes
visible to an address calculation at distance three. Two OF writes to
the same pointer group in a pair give zero to both destinations.
`minmax` shares the lower group's data port. A move into it or a load
into `ff1`, `ff2` or the side's `x` is visible at the next OF without
changing the accumulator flags. Only D1 can stop such a write. The side's
`btr` takes a half or a word of DATA in EX, also without flags, so a
condition that fails in EX keeps it. The two sides share one path for
writes of `x` and `minmax`; a pair that needs it twice has no p-code. See
`tests/stages/kuna-carmel-history-moves.xml`.
The minimum and maximum instructions compare signed or unsigned values.
They keep the first on a tie. A `minm` or `maxm` that takes the second
operand records its address before the step. This write is in EX, so an
OF read in the next issue still gets the previous `minmax`. An unfilled
transfer clock between them makes the address available. See
`tests/stages/kuna-carmel-choice-narrow.xml` and
`tests/stages/kuna-carmel-choice-full.xml`.
A separate DATA destination reverses the comparison: a tie keeps the
second input, and the flags describe the first minus the second. The
narrow and full forms halve a long before the FFT test and apply the
signed store limit only without halving. See
`tests/stages/kuna-carmel-choice-stores.xml`.

A narrow choice whose first operand is a word of DATA replaces that word
in place. Unlike a separate destination it keeps the order of the
operands: a tie keeps the first one, and the flags are those of second -
first. The changed word takes its address as a store and the other operand
as a read, so two steps of one pointer collide. See
`tests/stages/kuna-carmel-choice-change.xml`.
Full unary operations into accumulators accept register, immediate and
DATA inputs. All-word sums align at bit 16. A word rotated into a whole
accumulator exchanges its sign with carry. `rol` inserts the incoming
carry at bit 16 and `ror` at bit 31.
A false EX condition cancels the accumulator and flag writes, not a
pointer update already admitted by D1.
Literal and DATA moves into `ecfg` and `fftv` keep six and five bits,
respectively. Only D1 gates these writes; the next issue sees them.
`pop(ecfg)` and bit writes to `ecfg` update the six mode bits before
the other side evaluates its arithmetic, in either order of the pair.
A `push(ecfg)` beside a bit write takes the word from before it: the push
reads `ecfg` as data in OF, at whose end the bit is written. In either order of the
pair, changing bit 2 leaves the old bit on the stack. A push in the next
issue takes the new bit. The order for the other bits is inferred. With
`ifexe` only full mode stops the bit write, by the condition from five
issues before.

In a half-word sum or difference of a register and a DATA word, a
conflict on the register port zeros the register operand, not the load.

For two narrow reads or two narrow writes through the same pointer,
a first `++` or `--` advances the second address without wrapping it
in the window. Two unit steps get one window correction on their sum.
For a conditional pair we infer the step from the D1 gate. If D1 stops
the access, the step is absent. If only EX stops the result, the second
access still sees the step. Two reads on the right still chain when the
left side stops or uses another pointer. An in-place change steps as a
write, so a paired read sees the old address.
See `tests/stages/kuna-carmel-movepred.xml`.

A conditional move initializes its own result at operand sampling, before
either gate can suppress the write. A loop through a delay slot therefore
needs no incoming value for the lane temporary. See
`tests/stages/kuna-carmel-loop-guard.xml`.
A sum of two DATA operands tracks each pointer separately, including
when its partner reads both pointers again. More than two word reads
from one DATA zone (address bit 15) in one issue signal `dataPortError(2)`.
This stops ordinary emulation rather than computing with unreliable
operands. It does not simulate the vector handler.
Two word stores to the same address leave the right side's
value. A word store beside a two-word stack save is not lifted.

`load` changes only the destination pointer's two mode bits. The
literal form supplies the pointer in the next issue. For a DATA or
half-word source the new mode is available next issue but the pointer
takes three issues. A source half still has its old value at distance
one from a write, and the new value at distance two.

A signed load into a whole accumulator sign-extends the DATA word. A
guard load replaces only bits 39:32 with the low byte and keeps the
flags. A store of the guard sign-extends it to a word. Narrow long
accesses use both address units of the pointer bank and step by two for
`++` or `--`. The high word follows the low word even across a window
boundary and wraps at `0xffff`. Both words have the usual store latency.
The issuing side supplies the limit flag. A third stored word in the
same issue, counting the call link or a push, has no p-code.
A pointer copy uses a unit of its source's bank, so `r2 == r5` can join
a long through `r0` (`carmel-data-long.sinc (LongUnits)`). See
`tests/stages/kuna-carmel-long-copy.xml`.

`clr` clears the side's `btr` or selected whole accumulators. `clrr`
sets a whole accumulator to `0x8000`. Neither changes the flags.
A partner reads the previous value. Pairs that also write the same
accumulator, or request two accumulator clears, have no p-code.
A predicated literal also excludes a second write to the same
accumulator. Whole-accumulator increments and decrements use the
same carry and limiting rules as addition and subtraction.
A narrow register product pairs a general factor with a low or high half
of `a0` through `a3` on the right, or `x` or `ff` on the left. The latter
form also takes a stepped or indexed DATA word on the right. Even when the same word supplies
both signed and unsigned factors, the pointer steps only once.
A narrow square of `x` leaves the right port empty: it contributes zero,
except for signed unrounded multiply-add, where it contributes one.
A pointer, memory word or `ff` as the first factor also updates
the issuing side's `x`. On a conflict the product sees zero; the same
value reaching `x` is inferred. Fraction mode doubles the product before the
addition or subtraction. An unsigned factor disables saturation, not
the extension flag. A half destination takes bits 31 through 16.
Rounded products add half a word unit to the sum and its carry word,
then clear the low half again after limiting. A shifted addend drops
its low half with sign extension before the addition.
A division step compares the signed operands before subtracting, but
takes its quotient bit from the sign of the wrapped 40-bit difference.
A word divisor is shifted left by 15 and the bit enters the dividend.
An accumulator or long divisor shifts the bit into the issuing side's
`btr` instead. Neither step writes the arithmetic flags. On a narrow
`ifexe` divide the D1 condition admits the read and any pointer step, as on
a move. EX tests the condition again for both the dividend and the quotient
bit. A false EX condition leaves the issuing side's `btr` unchanged.
Arithmetic limits select a value without branching on the accumulator.
In a repeated instruction the accumulator can feed its next iteration
and still be the return value. The selection itself is not a loop exit.
`exp` counts redundant sign bits, less the eight guard bits for
an accumulator. Zero gives zero. Only Z and M change. `testbit`
on an accumulator changes only Z and reads the pre-issue value.

A condition load names three flags and an eight-bit truth table.
The first flag selects the high bit of the index. Static and full
loads update the selected CE bits immediately, dynamic loads on the
next issue. A dual load can invert the table for CE2. Both channels
read the same old flags, including CE1 and CE2 themselves. The selector
order is V1 V2 C1 C2 L1 L2 M1 M2 Z1 Z2 E1 E2 CE1 CE2, then two zeros.
Selectors 14 and 15 do not read FFTS or the marker on a saved snapshot.
For a predicated DATA word load the early gate uses the mode and CE
from five clocks before the issue. Full mode can suppress the access
and pointer step. Static and dynamic modes still perform both. An
accumulator result also needs the current CE, while an address register
receives its load on the early decision alone. Empty transfer clocks
age the early gate without writing CE. For mode zero the gate looks up
the flags of the last slot once their delay has elapsed.

A load or pop of `ccfg1` or `ccfg2` keeps 14 bits. As for `ctbl`, the next
issue uses the new word. D1 sees it at distance five, as after a condition
instruction: a guarded pointer step one to four issues behind the write
still follows the old mode and table. This was measured on silicon for loads
and pops of both conditions, for a new mode and for a table in mode zero. A
bank stall behind the write does not count. The assembler has no literal
form such as `ccfg1 = 0x1888`. Kuna still decodes that word and lifts it like
the load. What the chip does with it was not measured. See
`tests/stages/kuna-carmel-condition-literals.xml`.

D1 takes the CE bits that `est` had one clock before, whoever wrote them, so
a write of `est` counts for a pointer step at distance six. Only a condition
instruction goes past this, at five (`carmel-pipeline.sinc (ceNext)`). This
was measured in full mode for a load, a pop, an exchange, `setbit`,
`clearbit`, `changebit` and a `cliw`. When two issues in a row write a CE bit,
a step obeys the first value for exactly one issue. A condition instruction
right behind a pop hides the popped bit. Results see each bit in the next
issue. See `tests/stages/kuna-carmel-est-gate.xml`.
A callee can leave other CE bits behind. `ceNext` and `gateHistory` are
therefore killed by a call like `est`: a guarded step in the first five issues
behind the call obeys a condition that the caller does not know, not the one
it had before. Nor do the flags of a word loaded in a slot of the call reach a
branch behind it, which would count as another use of an argument. See
`tests/stages/kuna-carmel-gate-call.xml` and
`tests/stages/kuna-carmel-gate-behind-call.xml`.

A callee that changes no mode, table or CE bit leaves the CE bits of its
caller. The lift writes `ceWritten` beside each such change, and
`kuna_loopkeep.rs (keeps_conditions)` accepts a direct callee whose tree, read
like one for the loop registers below, never names it. `kuna_carmeleffects.rs (keep_conditions)`
then gives `ceNext` and `gateHistory` their values behind the call, from `est`
and the modes in front of it. `est` itself stays killed, so a guard from the
sixth issue on is unknown until a CE bit is written. So is one behind
a second call, if no CE bit was written since the first. A callee with a repeat
block is not read, because its jump through `lsa` has no fixed target. The modes themselves are not marked
as unaffected: the callee reads them, and a write of the caller in front of
the call would look dead. A channel with bit 13 of its
configuration set keeps its CE bit. Any other channel looks it up in every
clock, so a flag of the callee counts and the bit stays unknown.
The history is not the one before the call. It is that of the bits and modes
as they are now, also for a CE bit written in the last slot of the call.
`return {n}` is one issue, has n more in its slots and loses 5 - n clocks, so
six clocks pass from it to the first issue behind the call, for each n, while
a guarded step looks back at most five. See
`tests/stages/kuna-carmel-gate-kept.xml`.

Mode zero, which a condition instruction cannot write, looks the condition
up in every issue like the dynamic mode but stops the access like the full
one. A new table counts at distance five there too, a new flag at six. When
a load or pop begins mode zero, the table decides from distance five on, not
the CE bit held until then.
`carmel-pipeline.sinc (loadedGate)` looks the condition of the writing
issue up again and corrects the gate entry of the next clock. Whether a word
beside the pop already obeys the new condition is not established: the
issue is listed but not lifted if the other side asks for the same
condition. See `tests/stages/kuna-carmel-stack-state.xml`.

`repeat (n) single` with a nonzero immediate loops over one complete
following issue. Each pass samples operands again and ages the pipeline.
The successor is the next pair, even if the repeated issue occupies
only its first word. The block counter is unchanged.
A register or DATA count is sampled before three filled slots.
Those slots run once even for count zero. Zero skips the body but runs
its odd partner if it is a separate instruction. A nonzero count skips
that partner.
A register block count sees an accumulator result at distance two,
a pointer load at distance three. A full word can also count from DATA,
as in `repeat (*r1++) block`: the address follows the pointer rule, the
word is read before the slots, and a store reaches it at distance two.
Without the star, `repeat (r1++) block` counts with the old pointer. The
bits of a displacement, a direct address or a constant hold the end, so
those operands have no lift.
A block repeat starts at the first pair after its filled
slots. The final pair can contain two sequential instructions. Only
after the second does the counter advance, without an extra clock.
The opener marks that pair, and only a marked pair has p-code for the end. When a
path enters the block behind the opener and flow reads the pair first, flow notes the
late mark and follows the function again with all marks in place
(`kuna_latemarks.rs`). Each further pass needs a mark that was never late before. A
function that shares the pair but does not reach the opener sees the mark only if the
function with the opener was read before it. The lift refuses a transfer at the
end. The fetch stage (PA) tests the counter two clocks before D1.
A count from a register or DATA reaches D1 at distance four and PA at
six, including the filled slots. At distance five the body runs once and
the new count stays in `lc`; the fetch was too early to count the pass.
This was observed with the old count zero. Applying that timing to even
shorter bodies or a different old count is an inference. A sequential pair
counts only at the second word: the first must not add a second indirect
branch to the flow graph. See `tests/stages/kuna-carmel-loop-fetch.xml`.
See `tests/stages/kuna-carmel-late-end.xml` for blocks entered behind the opener.
For a nested
one-pass block of one issue, the inner start overwrites the outer
start. The next pass skips the earlier part of the outer body.
`continue` counts and changes the level before its slots, then goes to the
start of the block or, behind the last pass, to its own target. Both ways
share the slots. On exit the restored level keeps their writes. On the
back edge `carmel-continue.sinc (rewindBlock)` counts from the original
registers and adds what the slots changed. Otherwise the jump back would
appear to depend on the start of the outer block.
See `tests/stages/kuna-carmel-continue.xml`.
`break` is decided in EX, when its slots have already read the loop registers
in D1, so `carmel-continue.sinc (leaveBlock)` runs behind them and only on the
path that jumps. See `tests/stages/kuna-carmel-break.xml`.

`disi` sets and `eni` clears `vecm`, bit 4 of `pstatus`, and keeps the loop
level and the bit of a waiting request. The next issue reads the new bit, the
other side of the same issue the old one. An issue holds one of the two, on
either side, also beside a transfer or in a delay slot. The lift has no
interrupt of its own. It also writes the bit to `interruptMask`, which the
processor spec marks volatile: C keeps every change, in order, even when only
another change follows. A status word that a function saves without having
changed the mask does not come from that variable.
A variable masks nothing, so `kuna_carmelmask.rs (apply)` puts the user
operation `_disable()` or `_enable()` beside each such write. They are the
compiler's names for the two instructions. The p-code of the instruction itself
has none, since an execution would stop there. `_disable()` follows the issue
of `disi`, or stands at its start if that issue loads. `_enable()` follows the
stores that were under way at `eni`: they land up to two issues later, but
before a handler can look. No load moves across either.
That place can lie behind a join with a path that ran no `eni`. A flag then
records the change, false at the entry of the function, and decides there:
`if (v1) _enable();`. A mask that is not a constant uses such flags for both
operations. One case has no exact order in C: a store beside `eni` when the
next issue is `disi` beside a load. The load follows the interrupts that enter
between the two, but reads the word from before the store. It is printed inside
the new section, and the store after it.
`tests/stages/kuna-carmel-interrupt-mask.xml` shows a critical section.

An empty vector can use TASKING's interrupt epilogue instead. State a
`void handler(void)` prototype and `entry-register handler intbase 0` for a
table at CODE zero. Vector `n` starts at `(intbase << 11) + 8*n` in words.
`kuna_carmelmask.rs (empty_vector)` requires an `iret` beside a `nop`,
with only parallel NOPs in any filled slots inside the vector, and no
known caller. The declaration and definition then use `_interrupt(n)`.
Portable C keeps the explicit effects. A table-wide default alone does
not identify a handler.

An exported project declares the volatile mask in the header and defines
it once in the C file, also when only that function is selected.
`tests/stages/kuna-carmel-repeat-ports.xml` shows a pending port write
reaching the first pass of a repeat but not the second.

`bankxchg` collects the names of both sides in context and makes one exchange,
placed last in the issue but before a transfer and its slots. It samples the
visible words with both sides, so a pointer load still on its way does not
reach the shadow. The other bank lands below such a load, except one that
lands in the same clock. The shadow of `est` takes the word from before the
dynamic conditions of the issue are looked up, for which the lift keeps one
copy of `est` per issue. The second set lives in shared registers such as
`r1s`.
See `tests/stages/kuna-carmel-bank-exchange.xml`.

`update_sr1` reads FFTS from the status snapshot of the preceding issue,
which a move of `est` to DATA keeps already, and writes SR1 and `est`
behind both sides. Empty transfer clocks age that snapshot. An exchange of
`est` in the same issue comes last. `carmel-sr1.sinc` lists the partners
that are refused. See `tests/stages/kuna-carmel-update-sr1.xml`.

A conditional `goto` samples those bits or the previous flags before its
partner writes. Taken or not, it executes up to two filled slots and spends
the rest of its four clocks after issue without sampling operands. Pin
conditions and reserved slot counts have no executable lift.
A conditional call writes the link even when not taken. Only the
taken path adjusts `sp`, after the slots, for both calls and returns.
The slots see the old `sp`. A conditional return reads the saved PC
before its slots and allows up to six filled issues.

An address calculation samples the source pointer and its window before
either side writes. The next issue sees the new pointer. A regular window
starts at the aligned power-of-two boundary that encloses its length;
a special window starts at the limit register `rl`. A step outside the
window corrects by one length, not by a general modulo. Stack offsets
are linear. The address units do not consume an ALU data port.
An ordinary literal move leaves the mode alone. A write to `rm`
keeps the low twelve bits, while `rl` and `rf` keep all sixteen.
A group step selects two registers from each bank of four pointers.
Only enabled positions step. They sample the same pre-issue state as
the other side, even when the other side writes an index.
An `ifexe` before a group or an address such as `r5 == r5+rn5` asks in D1
only, like a move into a pointer: full mode can stop the write, the other
modes cannot. A guarded group on the left records which pointers it moved,
so that a second step on the right ends as `0xffff` only if both took place.
See `tests/stages/kuna-carmel-guarded-address.xml`.
A guarded half-word move uses a temporary private to its side of the issue.
When the condition fails the destination keeps its value; the temporary
is not an input to the function, even inside a loop.
`link` saves the old frame pointer at the free stack word. It sets the
pointer one word below the save and includes the save in the negative
stack adjustment. As with a call, the new stack pointer is available
to the next issue. The stored words reach DATA two clocks after issue.
Unfilled transfer clocks advance pending stores after the last slot.
A word copy uses separate read and store steps. It bypasses the scaler
and FFT detector. A move from a half or DATA into `rl`, `rm` or `rf`
reaches the address unit three issues later. `minmax` instead changes
in the next issue. See `tests/stages/kuna-carmel-wordmoves.xml`.
A paired `leave` needs a `nop` on the right. A frame save beside a
data read of the same pointer bank is listed but not lifted: the read
port used by the save is not established. A pointer calculation on
the other side still sees the pre-issue value.

A push puts the first of two operands at `sp` and the second at `sp-1`,
wrapping each DATA address separately. A long accumulator push takes the
low 32 bits without store limiting. A pop reverses the order and sign
extends an accumulator from bit 31. Restored address registers, including
window registers, are visible to a reader three issues later. An accumulator
or ordinary data register is visible to the next issue. Neither delay
changes the stack pointer's own one-issue latency.

A narrow push from DATA or pop to DATA uses the same pointer and index
sample as a load or store (`carmel-pushfull.sinc`). A long steps once.
The copy does not apply accumulator scaling. For a pop to DATA this is
inferred; the effect of SR1 has not been measured. The lift refuses such a
pop beside `update_sr1`. As for a register push, a pop in the next issue
still reads the old stack word. See
`tests/stages/kuna-carmel-pushfull.xml`.

`lc`, `lsa` and `lea` exist once for each of four block levels, and
`pstatus` selects one. The lift keeps the newest values of that level in the
plain names and the others in `lc1` to `lea4`, so a pop of `pstatus` moves them
at once (`carmel-loop-state.sinc (popStatus)`). What a stage sees of it depends
on the distance. A push reads in D1: for three issues it finds the word from
before a pop, and `lc`, `lsa` and `lea` of the old level. A pop selects its
level in D2, one clock later, so the third issue behind a pop of `pstatus`
already restores the new level. The words before the last three pops of each
register are kept with their levels, and one age per register counts every
clock. A pop of `pstatus` keeps the level and the mask: without bit 3 the level
is 0, and 5 to 7 act as 1 to 3. It also writes `interruptMask`.

A narrow move of an accumulator half into `pstatus` or `intbase` lands like a
pop (`carmel-state-moves.sinc`). It reads the half in OF, so it misses a result
of the preceding issue. See `tests/stages/kuna-carmel-state-moves.xml`.
A narrow load of `pstatus` or `lc` through a plain pointer lands like the pop of
the same register. For `lc` this was also measured near the end of a block.
Loads with a pointer step or a condition are not measured and not lifted. See
`tests/stages/kuna-carmel-loop-level.xml`, which has a read and a write on each
side of the change of level.

`push(lsa)` and `push(lea)` store 24 bits as a long with zeros above.
A full store of either to long DATA uses the same D1 sample. The low word
comes first and the high word wraps at the end of DATA. Both become visible
together two issues later. Applying the ordinary long store scaling to these
sources is inferred. See `tests/stages/kuna-carmel-loop-long-store.xml`.
A pop drops bit 0 and the top eight bits. In the filled slots of a block opener
`lea` and a constant count are new, while `lsa` still holds the start that the
last block of that level left. A count from a register or DATA reaches a push
in the fourth issue.

A `goto` or `call` in the last issue of a repeat block, or with a slot
there, is not lifted: the listing shows the words, and a lift that reaches
them stops with an error.

`loopStateError` stops the emulator where no result is established. The stop
is a choice of the lift and models no trap. Reason 1 is the
end of a block less than six issues behind a pop of its state, including a
pop of `pstatus` that leaves the block. If `lc` gets the word 1 that late, by a
pop or a load, the processor runs one more pass than with six issues between them.
So the end still tests the old count. Whether the word then replaces the count, or
the end still takes one from it, is not known. Reason 2 is a read of `lsa` in the first two
issues of a body (the third reads the new start), and reason 3 a read of `lsa` or `lea` in the last two issues of a
nested block's last pass, when `pstatus` already shows the outer level. In the
outermost block both levels name the same registers. Reason 4 stops a
`continue` within three issues of a pop of `lc`, `lsa` or `pstatus`.
A count loaded from a register or DATA has the same restriction. This is
an early D1 decision and its exact response to a pending write is unknown.
An immediate count is ready at once. The branch is assumed to know the
new start even when a push cannot yet read it; a block opener assumes a
preceding level write has landed. Neither exit has p-code beside a pop
of one of the four loop registers. Only a pair marked by a block opener has
an end check. A popped `lea` that names an unmarked pair does not install one.
See `tests/stages/kuna-carmel-slot-history.xml` and
`tests/stages/kuna-carmel-slot-pushes.xml` for the ages across returns.
If only one path saves a word, the other path through a common return keeps
the previous contents of that slot, even if its age was zero at entry
(`tests/stages/kuna-carmel-slot-history-join.xml`). The same holds on return
from a call (`tests/stages/kuna-carmel-slot-history-call.xml`).

The other side cannot use a bus that the word needs: a push of an address has
no p-code beside a move from `minmax` or `intbase`, its pop none beside a write
of `minmax` or `x`, and no pop of loop state has any beside `goabs`, `eni`,
`disi` or a block opener. See
`tests/stages/kuna-carmel-loop-addresses.xml` and
`tests/stages/kuna-carmel-loop-restore.xml`.

`astatus` keeps two bits of a popped or loaded word and pushes them with zeros
above. Its new value reaches a push or a store in the next issue; no reader of
DATA looks at it. In `push(astatus, r5)` it takes the higher address, and a pop
of the pair delays `r5` but not `astatus`. With bit 0 set the hardware stops at two reads of one
bank, which normally only cost a clock, and what bit 1 watches is not known.
The lift has no such check, so an access that sets a clear bit calls
`portTrapArmed` with the new bits (`carmel-pipeline.sinc (setAstatus)`), which
stops the emulator. Restoring or clearing the bits does not. The word shares a
bus with `minmax`, `x`, `lsa` and `lea`, so a pair that needs it twice has no
p-code, and neither has one that also reads or writes `r0` to `r3` or their
companions, as nobody has seen whether `astatus` uses their data port. See
`tests/stages/kuna-carmel-astatus.xml`.

Full DATA moves use the old pointer for both a post-stepped address and
a stored register. A long load reads the low word first, wrapping the
second address at the end of DATA. Its unit step is two words. A loaded
pointer has the same delay as a popped pointer. A store becomes visible
two issues later.

A store of a whole accumulator selects the high word or saves both
words, low first. S limits to signed 32 bits and sets L on overflow.
SR1 instead halves the 40-bit accumulator before taking the low 32
bits. A word store takes the high half of that result; an explicit
`a1h` source shifts the signed 16-bit half alone. Thus a long move of
`0x0080000000` stores `0x40000000`, not `0xc0000000`. This includes
moves in both the multiplier and arithmetic slots of a CLIW. The accumulator itself does
not change. On a move, sum, signed product, arithmetic shift or signed
minimum or maximum, FFTC tests the high word **before** store saturation
but after any arithmetic limiting and scaling. For example, an overflowing
sum with high word `0x0001` can store `0x7fff` without setting FFTS.

An OF read in the first issue after a filled transfer can still need an
accumulator half or `minmax` from before the last issue. Each of those
thirteen words has its own bit in `ofValid`, low half before high half,
`a0` through `a5`, then `minmax`. In C, `next_ofValid` selects the saved
words. If no path has written a word since capture, its live value already
is the saved word. Passing it as a separate local could read an uninitialized
variable in a callee that preserved the register. See
`tests/stages/kuna-carmel-slot-state.xml` and
`tests/stages/kuna-carmel-slot-preserved.xml`.

A late pointer write in either of the last two issues can hide the
architectural register from a reader. The register's latest saved value
crosses a function boundary when either mask names it. The older value
crosses only when both masks name it. An unknown mask may name any
pointer. A transfer with empty clocks advances the masks in the lift,
not in the analysis of calls.
For `sp` the newest value crosses too, as `landedSp`. A function takes its
entry `sp` for its own frame, but with a load in flight the register holds
the address that the caller loaded. An early write of `sp` that such a load
overtakes leaves this word, so `d2Early` names it. In
`tests/stages/kuna-carmel-live-frame.xml` a later pop then reads
`landedSp + 1`, not the return address above the frame. The word is `sp`
itself on that path. `d2Late` sets `landedNow` with `sp`. A live entry
with that write in flight has to supply both, as well as the old pointer.
The encodings of a late load of `sp` are not lifted yet.
A literal assignment at entry does not by itself establish a constant:
a load issued two clocks earlier can land on the same pointer and leave
`0xffff`. `tests/stages/kuna-carmel-history.xml` contrasts a live entry
with one that executes two NOP pairs first. Where the caller establishes
no incoming pointer writes, `set track d2P0 0` and `set track d2P1 0`
express just that fact, independently of pending DATA stores.

A caller can leave a store pending on entry, and so can a returning
callee. `kuna_carmeleffects.rs (apply)` carries the occupied words and
counts between functions. It follows the count assignments and branches
in the lift, retaining only facts common to all incoming paths. For a
direct call it can prove the counts on return from a bounded callee lift.
A call within that lift clears every known count. The proof does not follow
it, but the remaining issues can establish new counts before the return.
Otherwise the receiver reads the shared counts, not assumed zeros.
`--option carmelc tasking` has a contract for this instead (§9, `kuna_carmelqueues.rs`).
Callee summaries do not assume a particular caller's tracked entry values.
The third issue after a write to EXT is the first to read the new word,
so three such writes can be in flight, each a marked port and a word. They
follow the same rules across a call or return. A write to IO takes the same
queue (`carmel-pipeline.sinc (extBegin)`): bit 31 marks its 24-bit address,
bit 15 a port of EXT. An issue writes one of the two spaces at most. See
`tests/stages/kuna-carmel-port-writes.xml`.
The proof evaluates comparisons and Boolean operations on known values.
A register access through a proven address names just the words it touches
(`kuna_returnbranch.rs (Prefix::indexed)`). A store still ends any constant
facts in that space. A saved word never written in the function still equals
its shared copy, so it need not be stored back. A word neither written nor
read need not be loaded (`kuna_carmeleffects.rs (Uses)`). The others are
initialized at entry and again after calls: at a join, one path can copy a
word only the other path wrote. An operand word is needed only if its bit
can be set on arrival. The next capture replaces the whole set.
When the proof exceeds its work bound the lift keeps every path. A count
can still be known empty through clears, copies and shifts. Only a test
that is constant within its own block can rule out a path when deciding
which words to carry (`kuna_carmeleffects.rs (fallback)`). In this case
all fields count as used. Flag snapshots and early condition
history do not cross calls and returns in C. Behind a call the early
conditions are unknown, and no snapshot is valid (`kuna_carmeleffects.rs
(SNAPSHOTS)`): a move of `est` to DATA in the first two issues reads what the
callee left in `est`, not a word of the caller. See
`tests/stages/kuna-carmel-est-behind-call.xml`. At entry both are read as the
caller left them, and C has no value for them.
The ages of loop writes advance with the issues. A set bit in the low
three bits means a write can still affect a push after the transfer. The
corresponding old words travel with their levels, newest first. A write
on another level cannot change which word the push reads. For `pstatus`
the low five bits also carry the words that an end check can still need
on the next clock.
A mode or interrupt-base load can also survive a transfer. The tagged
word moves through four stages; a consumer sees the old value until the
fourth clock. The same proof carries the occupied stages across a call
or return. `tests/stages/kuna-carmel-full-moves.xml` puts such a load
in the final return slot. `tests/stages/kuna-carmel-mode-entry.xml` checks
that an incoming update takes effect on the correct path and is consumed
once. `tests/stages/kuna-carmel-pushfull.xml` checks
that a pop does not forward the preceding push.
The modulo windows, `rf0`, `rf4`, `ecfg`, `ccfg1`, `ccfg2`, `ctbl`,
`minmax`, `pstatus`, `astatus`, the shadow bank and the loop
registers are shared in place. A function
reads what its caller left there, and a write stays visible after the return
(`kuna_carmeleffects.rs (install)`). Neither a clobber nor an unchanged
value is assumed: a caller can set a window, call and restore it, and the
callee still reads the window the caller set.
`x1`, `x2`, `btr1`, `btr2` and `user_io` keep their value across a call,
because the compiler's calling convention preserves them.

A nested block repeat saves the outer start and end at a level selected by
`pstatus`. Even when the incoming level is unknown, the restore can select
the same pair. Before treating an unresolved jump as a call,
`kuna_carmelloops.rs (targets)` follows the lifted branches from entry with
every initial level and activity bit. It keeps the current start and end
and the four saved pairs separate. Both arms of an unknown test are possible,
including a zero count or a count that has not landed. Each jump through
`lsa` must go to instructions already in the function, including after
following every backedge. `repeat (n) single` with a count from a register or
DATA ends in a computed jump of its own, to the pair behind its body. The
walk resolves it too, following the passes until another one adds no new
state. A literal count is at least one, so its block closes on every path. For a
count of one the walk also follows a second pass, which proves the start of that
block like any other. A
`continue` behind a nested block with any other count can have several targets: a
count of zero leaves the inner level open, and then it goes to the inner start.
A guarded one tests its condition before and behind the slots, and the walk takes
both tests the same way. A single destination becomes a direct branch. When several starts reach
the jump, it selects among them by the address in `lsa`, with at most eight entries. None of the counts is assumed.

At a direct call inside a block with a known start the proof walks the callee in the same way, from
the level of the call (`Callees`). Its delay slots, end checks and direct calls
are part of the walk. For an indirect call in a selected function, a qualified
`--assert 'callee sub_50::0x50 0x54'` can supply the destination before the
caller is analyzed, in either selection order. The walk still requires a direct
call to that exact entry in the lifted flow and checks the destination's body.
A prototype alone does not establish a destination. A nested walk cannot replay
a `flow` or `callproto` statement on the owner, so it declines that proof.
All callees together have 512 instructions, 16 bodies and
one limit on steps. Past a limit the callee is not followed.
The walk assumes a return goes back to the caller. It does not prove the saved
return address was left intact. The caller goes
on with every state that a return can leave. Most are the state of the call. A count of
zero leaves a block of the callee open one level up, and a block of one issue can
overwrite the outer start. From the fourth level a block in the callee makes the chip
lose the one of the caller, and no block is active then. An end check of the caller
that such a state reaches does not go round, or the proof fails on its start.

The states of the walk are kept apart by the level and by the start and end of
every open block. Those that differ only in the counts of outer blocks and in
the ages are joined once there are more than four. A joined age keeps every bit
that one of them could have, so a count on its way still lands within the same
number of issues and is not taken for one that never does. What a saved register holds
for the current level or one above it is never read again and is forgotten.
A passed block keeps its level but not its start, end or count (`Ahead`). A block is
passed when no instruction ahead can tell its start or end from another address: none
compares a loop register with either constant, and none uses one in another way than such
a comparison, a move between loop registers or the jump of an end check. `continue` and the
copies that measure the distance to the end are such other uses, so nothing is forgotten
ahead of them. Otherwise a row of blocks that a count of zero can leave open gives a state
for each combination.
What is ahead depends on the jumps that the walk finds. It is repeated until it takes
none that it did not know, and only that last walk counts. If that walk fails, or 16 are
not enough, one more walk forgets nothing. This is for the function itself,
not for its callees, since the caller can share code with them.

A callee that shares the last pair of a block can have been read before the opener
marked it. The p-code of that pair has no end check. The proof fails if an
open block of the function ends there, and a callee with such a pair is not followed.

At any other call, direct or computed, the proof discards all loop and
scratch values and starts again at the continuation with every possible
level. A repeat opened after the call can therefore close without relying
on what the callee preserves. A computed call inside a block still leaves that
block open. An unknown start, too many destinations, an explicit override or an incomplete walk leaves recovery
unchanged.
The end check belongs to an address, so the opener of another function can put
one inside this one, whichever is decompiled first. When the walk closes the
function's own loops and never takes the jump of such a check, that jump is
dropped with the tests that rule it out. An entry value stated for `pstatus`
limits the initial levels. Without one a caller's block can still end behind
the function's own loops, and the jump stays computed, as it does when no loop
closes. `tests/stages/kuna-carmel-foreign-end.xml` checks both.
`tests/stages/kuna-carmel-nested-block.xml` contrasts a restored start with
one replaced by a pop on the other side of a pair.
`tests/stages/kuna-carmel-nested-single.xml` does the same with a counted
single repeat in the outer body.

The loop registers are the exception, because the end of a block jumps
through `lsa` and a call in the body would leave that jump without a target.
In a function with such a jump, `kuna_loopkeep.rs (seed)` reads each direct
callee to its returns, at most 512 instructions. One that neither reads nor
writes `pstatus`, `lc`, `lsa`, `lea` or their copies for the four levels leaves
these values as they were. A callee that restores what it changed does not
qualify here, only in the walk above. A computed
call or jump or a register address that is not fixed declines too. A nested
direct call is read the same way, up to 16 bodies (`leaves_alone`).
The count can still be any number: from a register, zero runs the block once
and leaves the level open.
The body can also call through a register, as in a routine that calls a
function for each element. When the finished function still has an open jump
and such a call has a constant target that leaves the registers alone, or runs
blocks of its own and leaves only known states (`kuna_carmelloops.rs (has_known_exits)`),
`kuna_loopkeep.rs (settle)` assumes that target and has the function followed
again. The open graph held just the first pass, so the target is compared
again once the loop is closed. Every assumed call must still be in the function
and go to that target only (`holds`). If one is gone, goes elsewhere or can have
another target on some pass, all
assumptions of the function are withdrawn and the jump stays open. The call
itself stays computed. A target that is not constant is never assumed.
`ActionDeindirect` does not turn a constant target into a direct call while a
block's jump is open (`holds_back`). It would close the loop around the target
of the first pass and leave no pointer to compare. When nothing more can be
assumed and a jump is still open, constant targets that are known functions
become direct calls. Nothing is assumed after that, so no other loop can close
and give such a call a second target.
The ages take their own proof (`kuna_carmeleffects.rs (quiet)`). If an age is
empty at the call and such a callee only shifts it, also in its own calls
(`quiet_through_calls`), it is empty behind the
call, so the end check has no pop to stop for. In a function with such a call
the known ages also outlast a store to another proven register address. A pop
in the slots of the call or in the callee keeps the check and its
`loopStateError`. See `tests/stages/kuna-carmel-block-call.xml`.

A move to `(ext)n` lands later than a store. The next two issues still
read the old port and the third reads the new word, also when a transfer
with empty clocks comes between. EXT is volatile, so every access that
runs stays in the C, in order. Its 512 ports are apart from DATA.
See `tests/stages/kuna-carmel-ext-ports.xml`.

A move to or from `(io)n` has a 24-bit address in a volatile space of its own,
which shares no word with CODE, DATA or EXT. The other operand is half of an
accumulator, `r`, `rn` or a word of DATA without a displacement; anything else
has no p-code. The timing is modeled from the documented stages, OF for a read
and WB for a write, and has not been verified on hardware. The model lets the
whole pipeline wait for a device, so that the word that it reads is as old as
one from EXT. The flags of a load and the gate of a write are inferred, as for
EXT. See `tests/stages/kuna-carmel-io-words.xml`.

`round` and `lim` read a whole accumulator. A full `round` can also read
a long in DATA. `round` sets the flags before ALIM, uses the next higher
bit for SR1 on a store and clears the low word after limiting or scaling.
FFTS checks the high word after ALIM and SR1, before S clips a rounded
store. A write of `fftv` immediately before the issue applies; one
immediately after does not, even though WB is still pending.
`lim8` clips two signed words separately into the range 0 through 255.
`lim` compares all nine sign bits, sets E and sticky L if it clips, and
takes Z from the destination width. The new word or long still goes
through WB. See `tests/stages/kuna-carmel-limits.xml`.

Full `extractz`, `extracts` and `insert` can address a source, a destination
and a long control in DATA. The control supplies five bits of length and
five of position. An insertion shifts the source by seven signed bits of
the position but places its mask with the low five. It also uses a read
port for the previous destination. A signed extraction extends from the
bit just below the end, even for a zero length. If the field extends past
bit 39 its sign is one. See `tests/stages/kuna-carmel-fields-full.xml`.

A narrow extraction or insertion uses the left side and takes its control
from an accumulator, `ff12` or a long word in DATA. An extraction can
write back to the word it reads. The two sides sample their operands before
either writes. The second read of a pointer takes the first read’s unit
step only if D1 admitted it. See `tests/stages/kuna-carmel-field-lanes.xml`.

A shift can read its source or count from DATA and can store the
result, including in place. A negative seven-bit count shifts right.
Every count, and the position of an insertion, is sign-extended to a whole
word before use. The C compiler has no type below 16 bits, so a cast to
`char` could not cut a count to eight. See
`tests/stages/kuna-carmel-shift-counts.xml`.
A word from a wide source takes bits 16 to 31. Carry depends on the
source and destination widths. A signed store applies the arithmetic
limit before halving or clipping. D1 admits the addresses and steps,
EX admits the result and flags. `tests/stages/kuna-carmel-shiftdata.xml`
shows both an immediately following load and one after an intervening issue.

A bit change samples the entire operand, including the accumulator guard
bits for the zero test. `testbit` tests only the selected bit. An update
of DATA uses a write address but also takes a read port. Its unscaled result
is visible at distance two, even to another bit change at the same address.
D1 controls the pointer step; EX controls the operation, Z and the store.
A right side that would chain to the step of a guarded change on the left has
no p-code.
See `tests/stages/kuna-carmel-bitops.xml`.

A bit change of `est` writes only that bit. It samples the D1 gate of
its side but does not test the condition again in EX. Both sides read the
old flags; the bit lands after ordinary arithmetic flags, before a pop of
the whole word or a bank exchange. Priority over an arithmetic write of
the same flag is inferred. `update_sr1` clears FFTS before a bit operation
on it. Bit 15 always reads zero. See `tests/stages/kuna-carmel-est-bits.xml`.

Narrow comparisons and products can each read two DATA words. Through
one pointer, a unit step changes the second address, but an indexed
address still uses the original pointer and index. A long comparison
extends the two words together, with zeros for `cmpu`. With `ifexe`, D1
admits the reads and the steps of a comparison and EX its flags, so a false
result condition leaves only the steps
(`tests/stages/kuna-carmel-cmpif.xml`). A pair of products
can walk two vectors, taking two words of each in one issue. Both sides
keep their first factor in `x` when it came from DATA. When the addresses
are variable, C retains the `dataPortError(2)` check for a third read of
one zone, and a warning ([emission](09-emission.md)). The emulator stops
there; the chip enters vector 2. The check does not change which stores
a normal return must pass to the caller. See
`tests/stages/kuna-carmel-cmpmem.xml` and `tests/stages/kuna-carmel-macmem.xml`.

A narrow product stores a long or rounds to a word. An in-place product
replaces the first or second factor and steps like a store. A second
store through the same pointer sees the first store's unit step, not a
read's. A full condition can stop the left product in D1; the right side
then starts at the old pointer. The result condition in EX suppresses the
flags and write, not a step or an `x` update already admitted in D1.
See `tests/stages/kuna-carmel-mac-lanes.xml`.

Narrow `add2` and `sub2` compute both halves of a long word without a
carry across bit 16. Bits 39 to 32 belong to the high half. They have no
flags and no limits; SR1 and the FFTC detector act on a stored result.
D1 admits the read and the step, EX the result, as for a narrow sum.
Two conditional writes to one accumulator have no p-code. See
`tests/stages/kuna-carmel-halfpair.xml`.

The full forms do the same with a long word or an accumulator in each
place. They sample addresses and count reads as a full sum does. The next
issue sees the pointer steps but not a stored result, which arrives one
issue later. See `tests/stages/kuna-carmel-fullpair.xml`.

Full add, subtract and logic instructions sample their operands in
address order, including for reversed subtraction. An update uses its
source address and step once. A separate write through the same pointer
uses the old address; two updates in opposite access directions collide.
A sum into DATA applies the arithmetic limit before the store scaling.
A logical result bypasses both. See `tests/stages/kuna-carmel-binary.xml`.

A full product takes two word factors from DATA, registers or a literal
and writes an accumulator, a half, or one or two words of DATA. It can accumulate into
its destination or take a separate addend. A word addend counts from bit 16
in fraction mode and from bit 0 otherwise. A whole accumulator or long
addend keeps its scale. Every DATA factor is read before a pointer steps.
If both factors use one pointer, `++` or `--` in the first moves the second
access by one and the steps add up under one window correction. An indexed
step before another step leaves `0xffff`; these rules were observed for two
accesses in one issue, not in this word alone. Two registers of one
port both read the second register, and `x1` taking that value is inferred.
D1 admits the reads, the steps and `x1`. EX alone admits the result and flags.
A product into DATA uses the same store path as a full sum. An unsigned
factor disables arithmetic and store limiting, but not scaling. A rounded
long clears the low word after scaling. Rounding adds half a unit to the
40-bit sum. `C` and `V` belong to the exact rounded sum, so a second carry or
overflow from that half cancels the first. No step needs a wider value, and
the C has none (`tests/stages/kuna-carmel-rounded-products.xml`). The
destination takes its address
before the factors, and a separate addend takes its address last. A third
address in one bank, two different registers on the same port for an
addend and a factor, or a shifted addend of one word of DATA has no lift.
See `tests/stages/kuna-carmel-full-products.xml` and
`tests/stages/kuna-carmel-product-data.xml`.

A `cliw` reference fetches four CODE words from the definition table, not
from the next instructions. The fetch must succeed for every word, even a
zero. The reference supplies the address modes and condition channels;
the definition supplies four arithmetic units and two moves. All six share
one issue. They sample the operands before any unit writes. After `++` or
`--` a later plain or stepping port in the same direction uses the new
address. Other ports start at the old pointer; two updates that cannot
chain leave `0xffff`. For `ff` and DATA, the MAC addend and the ALU's
first operand share a path on each side. Two different word sources
give both units `ff1` if both name `ff`, otherwise `0xffff`. The factors
and the ALU's second operand are independent. Kuna assumes a false
condition leaves the selector alone. Conflicts involving a long, a
`nop` or a MAC `clear` have no lift. The ALU supplies its side's flags and the MAC can
add L and FFTS. If the ALU is idle the MAC supplies its flags. This
assumes a false ALU condition counts as idle. For `minm` and `maxm`,
Kuna assumes a false condition also prevents an update of `minmax`,
as for those instructions outside a `cliw`. An unsupported unit
or a conflict between destinations stops the lift of the whole reference.
See `tests/stages/kuna-carmel-cliw.xml`.

`movp2d` and `movd2p` sample the CODE address, the pointer and its window at
once, then run two counted slots, then copy (`carmel-program.sinc`). The third
issue waits for the copy, which takes more clocks than the pipeline holds, so
the lift lets five empty clocks pass and then writes memory directly. All
checks for `programCopyError` stand between the slots and the first write.
They remain in the IR. Like `loopStateError`, the operation itself changes no
pending write, so the proof may continue on the path past it. The stores of the slots are the only ones still pending there. Intersect their
addresses with the DATA words of either copy, including window steps. Compare
only the stepping pointer's two mode bits, both in `pacfg` and in a load still
in flight. A block opener marks the pairs from which a `movp2d` can approach
the last issue. Only a marked copy checks `pstatus` and `lea`. This counts
pairs in address order rather than following jumps or counting two serial
issues separately. One pair in program RAM stopped at distances two and
three, ran at four and five. Zero and one are refused too.

A `repeat (n) single` in the first slot joins the copy in one instruction of
two pairs, as a counted slot cannot repeat another. Treating its first pass
as the second slot and later passes as extra distance after the copy is
inferred from startup code. CODE stores change what copies read back but
not the decoded instructions or `cliw` definitions. Emulation and lifted C
can silently use stale code or definitions after those writes. See
`tests/stages/kuna-carmel-program-copy.xml`.

`trace` reads the same condition as a transfer, before either side writes
its flags. The next issue can read the updated `btr1` or `btr2`. A trace
in a slot leaves the pending transfer decision intact. Two unguarded
traces share the bitwise AND of their condition codes. See
`tests/stages/kuna-carmel-trace-condition.xml`.

For a unary operation D1 admits the operand and the steps; EX gates the
result, flags and store. A change in place needs just one address. A sum
into a DATA word keeps the seventeenth bit through arithmetic limiting and
halving. FFTC samples before store limiting. `not`, `rol`, `ror` and `exp`
skip the limiters and scaling. See `tests/stages/kuna-carmel-memunary.xml`.

A narrow move or half sum takes its addresses in D1. EX gates the value,
flags and store, not the pointer step. A parallel `pop(est)` replaces the
flags after both results. Its condition reaches EX in the next issue but
D1 only at distance six. `addl` and `subl` use all sixteen bits without a
sign; `addh` and `subh` use a signed word starting at bit 16. A field test
compares the masked bits with zero or with the full mask. See
`tests/stages/kuna-carmel-movepred.xml` and `tests/stages/kuna-carmel-halfops.xml`.
A full divide step by a word puts the quotient bit into bit 0 of the dividend
(`tests/stages/kuna-carmel-divide-full.xml`). One by a long or an accumulator
shifts it into the named history register, independent of the condition bank.
Following the general rule for full instructions, the early condition gates
address updates; both conditions gate the remainder and quotient. Neither changes
the arithmetic flags.
See `specs/Ghidra/Processors/Carmel/README.md` for the covered operations.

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
not run. A build with debug assertions that runs the engine in-process, with no
remote host, runs it all the same for each such function with an LR return and
requires it to find no site.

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

Canonical PowerPC `bcl 20,31` PC reads into the current function's
accepted single-function body follow the taken edge while preserving
the LR write. The destination must be forward, skip at most three
words, lie strictly inside that body and not be a known function.
A branch to the next instruction cannot be a call.

For PPC32 ELF, a sized function symbol can also bound this local
check if no frame overlaps it. It must describe aligned, backed
code in a single executable section. Conflicting sizes, other
function entries and linker stubs disqualify it. The symbol does
not suppress any entries. A placeholder discovered from the
`bcl` itself is not independent evidence of a call. Image names,
caller seeds and other known call sites still take precedence.

On PPC32, a branch skipping data must read LR within 32 instructions
and load from the skipped bytes through a live copy in the next 32.
Another `mflr` can supply that copy while the same link is live.
It does not restart the window. A D-form load with a zero base
field is absolute. A fixed-length `lswi` can overwrite several
consecutive GPRs, including a partial register and wrapping at r31.
A runtime-length `lswx` can overwrite any of them. The data source
of an `ori` or an `add` can still supply the load. Indexed floating
loads with update write the base register and an FPR.

Direct relative branches can lead to the load. A taken conditional
edge can join another PC read at the same destination. Each read
uses its own link address. A full-word load at offset zero can
read a displacement to the GOT with a reserved primary opcode or
a branch encoding that points into the non-executable dynamic
table. Neither word provides an executable continuation.

For other literals the fall-through path usually settles it: after
the load it calls, jumps away or restores LR from another register
before it returns. Otherwise check possible returns on both edges,
even when the load was the last instruction in the search. Preserve
a call if a return could resume in the skipped bytes. A temporary
`mtlr` can itself be replaced by the caller's saved LR before a
return. Check the register definitions and possible spills at
the restore. Keep the call on an unresolved exit or if the
return check exhausts its shared budget of 4,096 steps.

Wider PowerPC targets keep the linear search along fall-through
and direct unconditional jumps. The rewrite uses the same
CALL-to-BRANCH conversion as the call-trampoline rule.
See `decompiler/crates/kuna-decomp/src/p2_lift/kuna_ppcpcread.rs (is_pc_capture)`.

On the other processors whose calls keep the return address in a register, a call
of the next instruction is followed as a branch when the address is only data.
Code uses this form to read the PC. The machine only jumps, so the branch is exact
unless a later return takes the address: then the code after the call runs as a
callee first, and the call is real. The SLEIGH files of
MIPS and SPARC already lift such calls as branches. This rule covers the
processors where they lift as `CALL`.

The instruction must be one unconditional call of its own resume address, after
the whole packet and any delay slots. It must leave that address in a register
(the one `<returnaddress>` names, if any) and store nothing, which excludes calls
that also save a link or a context in memory. A known function at the target keeps
its call, whether a symbol, a relocation, another call or the user states it.

The proof then marks the address and follows every way from the target through
registers and stack words. At least one return must be reached, and none may take a
marked value. The call stays as it is behind a computed jump, a marked value that is
stored outside the stack, passed to a user operation or called, code that does not
decode, a backward branch inside one instruction, and more than 512 instructions.
When a nested call may have seen the address, any memory, the caller's stack
included, may hold it afterwards, and so may every register that the prototype
does not preserve. In a packet, a register that the call's instruction sets from
an earlier word may hold it too.

When the address is used for more than control flow, the C carries one warning: the
number is an address in the original image and is not relocated. A call whose
address nothing reads has no warning.

The Listing walk, the raw sweep and `kuna xrefs` ask the same question, so the
target does not become a function of its own. The recognition lives in
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_pcread.rs (inspect)`.

The A32 single-register `POP {pc}` alias (`ldr pc,[sp],#4`) lifts as a return,
including its conditional forms. Its address mode still advances SP by four
bytes and its PC write preserves interworking. Other PC loads retain their
existing branch behavior; an explicitly prepared LR retains the indirect-call
form. This is a SLEIGH correctness repair, without an inference option.

On the A32 v7 and v8 targets, including BE8, `CPS #26` names Hyp mode.
The lift emits `requestHypMode()` and continues at the next word. The
request is opaque because the image supplies neither the current privilege
level nor the availability of Hyp. CPS can retain Hyp when already there,
but cannot enter it from another mode (Arm DDI 0406, B9, restrictions on
updates to CPSR.M). The mode operand itself changes no interrupt masks.
`CPSIE` and `CPSID` with this operand also emit the existing operations
for the selected A, I and F bits.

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

SPARC `ldd`, `std`, `ldda` and `stda` move a pair of integer registers. The
word at the address goes with the even register and the next word with the odd
one. In the 64-bit language a load zero-extends each word and a store writes
the low 32 bits of each register; upstream loaded and stored the even register
as one 64-bit value and left the odd one alone. In the 32-bit language the pair
is one 8-byte register, and `ldda` and `stda` move 8 bytes as `ldd` and `std`
do. Of the pair that starts at `%g0` a load writes `%g1` only, and a store
writes 0 and `%g1`. An odd register number is an illegal instruction and does
not decode. A load to `%sp` also writes `%o7`, so it sets `didrestore` as every
other write of `%o7` does. In the 64-bit language an `ldda` with a twin ASI
(0x22-0x24, 0x26, 0x27, 0x2a-0x2c, 0x2e, 0x2f, 0x34, 0x3c, 0xe2, 0xe3, 0xea
and 0xeb) is `ldtxa` and loads two 64-bit words. An immediate ASI is matched at
decode; the `%asi` form tests the register in p-code, and the test folds after
`wr %g0,0xe2,%asi`. Not modelled: the byte order of the little-endian ASIs, a
twin load in the 32-bit language, and a twin ASI on `stda`, which the manual
does not define. This is a SLEIGH correctness repair, without an inference
option.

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
vector register above the result. An unsigned conversion of a single or a
double to 32 bits is the low half of a 64-bit `TRUNC`, exact when the rounded
value is at least zero and below 2^32: p-code has no unsigned conversion, and
the signed `TRUNC` to 32 bits was wrong from 2^31 up. It prints
`(unsigned int)(long)x`, or `(long)x & 0xffffffff` where the whole register is
used. Outside that range the instruction saturates, to 0 for a negative value
and NaN and to 2^32 - 1 above, and the lifted value is the low 32 bits of the
64-bit one instead. The other unsigned conversions, those to 64 bits, of a
half, over lanes, and to a fixed-point number within a vector register, keep
the signed `TRUNC` of the destination width, exact below half of the unsigned
range. The SVE forms stay user ops. Subtables beside the mnemonic tables
decode the mode (`fcvt_srnd`, `fcvt_vrnd`, `fcvt_vlanes`, `frint_s` and
`frint_vlanes` in
`specs/Ghidra/Processors/AARCH64/data/languages/AARCH64neon.sinc`); every
encoding decodes and disassembles as before, and `FCVTZS` lifts to the same
p-code. This is a SLEIGH correctness repair, without an inference option.

AArch64 `addv` into a byte register clears bytes 1 to 31 of the vector register. The
vendored spec cleared only the bytes above 16, so a population count (`cnt`; `addv`;
`fmov w0,s0`) kept the per-byte counts above its low byte.

An instruction of `AARCH64neon.sinc` with a 32-bit general destination (a float
conversion, `UMOV`, `SMOV`, `FMOV` from a half-precision register) ends in one
write of the 64-bit register, `Rd_GPR64 = zext(Rd_GPR32)`, as the integer
instructions do. A second write of the upper half alone would split the register
into two values of 4 bytes, and a pointer passed in it on another path would lose
its upper half. `FMOV` from a single-precision register keeps the two writes: the
zero-extension of a vector register's low word becomes a mask of its low
doubleword (`RuleSubZext`), and a `float` parameter whose bits a function takes
apart would print as an `unsigned long`.

The half-precision fixed-point conversions multiply by two to the power of their
fraction bits (`FBits16`), as the single and double ones do. `FMOV` between a
half-precision register and a general one copies the 16 bits and converts nothing.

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

Contiguous single-register `LD1W {Zd.S}, Pg/Z` defines the full modeled Z
register. Both word-load user ops take the governing predicate, scalar base
and displacement separately. `SVE_ld1w_s_vl` scales its sign-extended
displacement by the current vector length in bytes. `SVE_ld1w_s_index`
scales its 64-bit index by four. Both add the offset modulo 2^64 and zero
inactive lanes. `SVE_dup_s` broadcasts one W register or WSP into all
modeled word lanes. Its result can be discarded when overwritten.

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

LoongArch `ll.w` and `ll.d` set the link flag (`LLbit`). `sc.w` and `sc.d` write the
flag to `rd` and store the value `rd` held only while it is set, so a retry loop
decompiles to its single store and a lone `sc` returns whether it stored. This is a
SLEIGH correctness repair, without an inference option.

The other LoongArch constructors follow Volume 1 of the reference manual as well.
`fmax`, `fmin`, `fmaxa` and `fmina` return the number when one operand is a NaN;
their NaN test is a branch of its own behind the comparison, because
`RuleIgnoreNan` drops a test joined to it. `fcmp.cne` and `fcmp.sne` are false for
unordered operands. `fmadd`, `fmsub`, `fnmadd` and `fnmsub` read `fa` as a register.
`movcf2gr` clears the bits above the flag, `amswap_db.w` sign-extends the old word,
`ldle.d` loads eight bytes, and `bytepick.w`, `bytepick.d`, `revh.2w` and `revh.d`
place each byte as the manual does. These are SLEIGH correctness repairs too.

The generic 64-bit PowerPC constructors (the languages without the `IS_ISA`
instruction set, including e500) decode extended opcode 21 of primary opcode
31 as `ldx` and opcode 84 as `ldarx`, matching the ISA languages. Both lift to
an indexed doubleword load. `ldarx` also sets the reservation, as in the ISA
languages, so a following `stdcx.` stores unconditionally rather than testing
an uninitialized reservation flag. Encodings with the exclusive-access hint bit set remain
undecoded there. This is a SLEIGH correctness repair, without an inference option.

A PowerPC vector compare with the record bit writes CR6 (#2464): the 22
AltiVec `vcmp*.` forms (`altivec.sinc`) and the 8 VSX `xvcmp*.` forms
(`vsx.sinc`) set it to all elements true || 0 || all elements false || 0,
computed from the opaque result vector. `vcmpbfp.` sets only the third bit,
when every element is within its bounds. The result is tested as two
doublewords, since a constant holds 64 bits: `vec_all_gt(a,b)` tests both
halves of the compare against -1 and `vec_any_gt(a,b)` tests them against 0.
A scalar VSX double is doubleword 0 of its register, the most
significant half, which `f0`-`f31` name for `vs0`-`vs31` in both byte orders:
`xsadddp`, `lxsdx` and `lxsd` use that half, and `xscvdpspn` reads it and
writes the single into its two words, as the hardware does. The other scalar
VSX arithmetic is opaque and most of it names no result. `divwe` and `divweu`
divide the low word of `rA`, shifted up by 32 bits, by the low word of `rB`
and extend the 32-bit quotient; their `o` forms set the overflow bits when the
divisor is 0 or the quotient does not fit. `divde` and `divdeu` are opaque
values of `rA` and `rB`, because their dividend has 128 bits. `friz` is the
`FLOAT_TRUNC` user op, which chapter 05 types as a float, as for AArch64's
`FRINTZ`. These are SLEIGH correctness repairs, without an inference option.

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

TriCore `DVSTEP.U E[c], E[d], D[b]` reads the partial dividend from `E[d]`
and writes the updated quotient and remainder to the low and high halves of
`E[c]`. Each of its eight steps compares the shifted remainder with the
divisor as unsigned values. The sign bit of a wrapped 32-bit difference
does not tell whether the subtraction would borrow.
`DVADJ` corrects a signed sequence as the manual writes it: it adds one to the
quotient when the operand signs differ and the remainder is not `-divisor`, or
when a negative remainder equals the divisor, and clears a negative remainder of
the divisor's size. Any other remainder is kept, whatever its size.

`DIV` and `DIV.U` set `PSW.V` for a zero divisor and, signed, for the most
negative word divided by -1. They collect `V` in `SV`, clear `AV` and leave `C`
and `SAV`. The quotient and remainder of such operands stay those of the p-code
division, which the hardware does not follow: it limits the quotient and returns
a zero remainder.

TriCore circular addressing adds a signed ten-bit offset to the unsigned 16-bit index in
32 bits, so buffers of more than 32 KiB also wrap at the right end. `SWAPMSK.W` returns the
old word in the register that held the new one.

TriCore additions, subtractions and absolute values set PSW.V and saturate from the
exact result, not from the sum after it was cut to 32, 16 or 8 bits. `CADD`, `CADDN`,
`CSUB` and `CSUBN` leave the flags alone when their condition does not hold. `SUBX` and
`SUBC` set C when there is no borrow.

The TriCore core special function registers are volatile, so `MTCR`, `DISABLE`, `ENABLE`
and `RESTORE` stay in the output and each `MFCR` reads again. PSW and the context
pointers (PCXI, FCX, LCX) are not: arithmetic and every call touch them. The TC172x and
TC176x targets are unchanged.

On the TC29x target the peripheral register blocks its processor spec lists are volatile
too. Data RAM, program RAM and flash are not.

TriCore `SH.H` and `SHA.H` take a signed five-bit count for both halves, and `SHA`
sets C when it shifts a one out. `BMERGE` and `BSPLIT` are opaque, but their result is
the output of the operation. A variable
shift computes both directions, each with a count from 0 to 31, so the printed C never
shifts by a negative count or by 32.

TriCore `MUL`, `MADD` and `MSUB` extend both factors before they multiply. Shift,
rounding, accumulation and saturation then work on the exact value: 64 bits for a word
product, 32 for a halfword product. In a fractional product (`n` = 1) only -1 times -1
saturates. `MSUB.Q` with a 32-bit result subtracts before it shifts, as the 2017 revision
of the manual states.

TriCore `ITOF` and `UTOF` are float casts. The conversions to an integer are not casts:
`FTOI`, `FTOIZ`, `FTOU` and `FTOUZ` give 0 for a NaN and the nearest limit for a value out
of range, and `FTOI` and `FTOU` round as PSW.RM says, ties to even after reset. They stay
opaque, as do `FTOQ31`, `FTOQ31Z`, `Q31TOF`, `PACK` and `UNPACK`, with their result as output.
`QSEED.F` is opaque too: it gives an estimate of the reciprocal square root, which code
refines with further products.

`LDLCX` and `LDUCX` load the registers of a TriCore context from the area they
address. `STLCX` and `STUCX` stay named operations on their area: sixteen visible
stores would make every argument register a parameter. `SVLCX` and `BISR` take their area from
a free list, and `RSLCX` returns one to it, so those areas have no address in the
function: `restoreLowerContext()` stands for the released area, and each register
is a load at its place in it. A load that nothing reads disappears.

Unlike `CALL`, TriCore `FCALL`, `FCALLA` and `FCALLI` push only A11. The callee
can change D8–D15. A short direct block that returns through `FRET` is lifted
at its call site so that the caller sees those changes. Two calls of the same
block have separate branch destinations and fall-throughs. When the block
cannot be followed, the `__fcall` convention does not assume that the data
registers survive (`kuna_fastcall.rs`).

The TriCore language decodes `LHA`, `SHUFFLE`, `POPCNT.W`, `CRC32.B` and `CRC32L.W`,
which upstream's lacks. `SHUFFLE` is lifted as shifts and masks, and the CRC
instructions are named operations.

On AVR, relative jumps, branches and saved return words wrap at the end
of the selected flash, not at the end of the file. The decode context
`flashMask` gives the last word, `0xfff` through `0x1ffff` for powers of
two from 8 through 256 KiB. With no device selected (zero mask), only
`RJMP` and `RCALL` on two-byte PCs default to wrapping at 4 Kiwords
(GH-1951, GH-8844). On a 32 KiB device a call two words
past the next word at `0x3800` reaches word `0x3803`, not `0x803`. The
assembler spelling is the byte offset `0x7006`. See
`tests/stages/kuna-avr-flash.xml`.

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

Twenty-nine SSE and MMX instructions only write their destination: `PABSB/W/D`,
`PSHUFHW/LW/W`, `RCPPS`, `RSQRTPS`, `SQRTPD/PS`, `ROUNDPD/PS`, `PMOVSX/ZX`,
`MOVMSKPD/PS`, `LDDQU`, `MOVNTDQA` and `MOVDQ2Q`
(`specs/Ghidra/Processors/x86/data/languages/ia.sinc`). Their user ops take the
source and the immediate alone, as the VEX forms do. With the destination among
the inputs, an instruction after a call read the register's old value, and the
call was given a result (`tests/stages/kuna-x86-one-source.xml`).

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
(`delete_remaining_ops`). When the target is just past the last op, the
branch goes to the next instruction. `flow.rs (FlowInfo::xref_relative)`
binds that edge to the next address before a comparison or a no-return
halt can take the same sequence number. A halt planted after a call is
newer than the ops behind it. It can discard them only if no branch
skips the call to reach one of them, as in a nullified PA-RISC call with
a delay slot (`tests/stages/kuna-parisc-nullify-transfer.xml`).
The op-creation and classification order here is
observable — it fixes the SeqNum allocation every later phase keys on.

The operand of a BRANCHIND, CALLIND or RETURN counts addressable units of the
code space, while an `Address` and the target of a direct BRANCH or CALL hold a
byte offset. On AVR8, `ijmp` with word `0x1234` in `Z` goes to byte `0x2468`.
Jump-table recovery (§2.3) scales the operand, and so does the raw p-code
emulator
(`decompiler/crates/kuna-sleigh/src/emulate.rs (execute_branchind)`,
`decompiler/crates/kuna-sleigh/src/emulate.rs (execute_callind)`).
A saved link needs the same units. In the AVR8, PIC12/16/17, CP1600 and
word-addressed Toy specs, the `returnWord` operand takes `inst_next` from
**pattern** arithmetic, which counts words. P-code `inst_next` is a byte
offset; narrowing it to PC width before dividing loses the top bit. The
fixed-width Toy delayed call adds one word for its slot, which the pattern
has not counted yet. Byte-addressed Toy keeps p-code `inst_next`.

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

(kuna `flowgraph`) Beside the decoded ranges, the drive keeps on request the
control-flow graph the flow's instructions form (`kuna_flowgraph.rs (capture)`,
`Funcdata::flow_graph`), read from the same `visited` map right after
`generate_blocks`. Flow's blocks are p-code blocks, and one can start inside a
machine instruction: an x86 `REP` prefix branches back to its own first op, and
a conditionally executed ARM instruction branches over its own effect. So the
graph is projected onto instructions, the steps the decoded ranges count, a step
with delay slots being one instruction and an op a fixup replaced still being its
instruction's first. A block starts at the entry, at an
instruction with other than exactly one predecessor, and after an instruction
that does more than fall into the next one; a call ends no block, and neither
does an instruction whose p-code branches only within itself or only to the next
instruction. An edge is named only where the p-code proves its kind: `True` and
`False` for the two ways out of one conditional branch, `Indirect` for a case of
a recovered jump table, `Unconditional` for an instruction's one way out. A
block's exit says how control can leave the function there: a return, a halt (a
call that does not return, or the edge of a function the flow stopped at), a
decode that failed, or a computed jump with no recovered table. Where
`funcboundflow` cuts a fall-through at the next function's entry after padding,
the halt it plants on the last no-op, which starts no instruction, ends that
no-op as the block's exit. A dispatch that can return to its caller has a
synthetic return one byte past its jump, where no instruction is decoded: it is
the jump's own exit, not a step. A flow the projection cannot read as
instructions, such as a branch into the middle of another instruction's p-code,
keeps no graph rather than a partial one. Nothing
prints the graph, and it is built only on a thread that asked for it with
`kuna_flowgraph::keep(true)`. A decompile made on one reports it as `FuncResult::flow` in the target's
address units (`kuna_coverage.rs (output_flow)`), across the `--jobs` wire and
the result store as the ranges go, and keeps it when only the C failed to render.
It keeps it too when the decompile fails after its flow: the failure drops the
function's `Funcdata`, so the driver watches the entry
(`kuna_flowgraph.rs (Watch)`) and takes the graph of the last flow followed for
it, whose instructions were decoded all the same. The decoded ranges of a failed
decompile stay empty, so coverage counts none of it.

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
instruction spanning a gap is not.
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
instruction-local context evaluation. When a large instruction grows the
arena, a pending `globalset` still resolves its target operand in the
constructor that requested the change. Simultaneously
live main-instruction, `inst_next2`, and delay-slot resolutions hold distinct
contexts, and a guard returns each context after successful translation or an
error. The pool keeps each context in a box, transferring ownership through
pointer moves while retaining its address and scratch allocations. The engine
stores no instruction-result cache; ordinary translations
resolve the bytes and painted context on every call.

When computing an instruction mask, the decoder borrows each matched leaf
and combines its fixed instruction bits at the constructor's byte offset
before applying context changes. The mask belongs to that decode alone.
Its final length is the decoded instruction length, and operand masks
complement the combined bits inside each operand's span. Ordinary translation
keeps no pattern or mask in the parser nodes.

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

A context assignment can read a token field directly or through an operand.
The high bit of the next word, for example, can select a subtable without
consuming that word. The image must supply the bytes through the field:
decoder padding, holes and zero-filled memory with no backing bytes do not
count. A checked map can rule out bytes, not provide missing ones.
`ImageBytes::mapped_covers` still governs the instruction's own span;
`supplied_covers` governs the selector. The extra bytes do not advance
`inst_next` or enter the instruction mask. A lift that reads past its own
length gets no reuse key: its encoding and incoming context alone do not
determine its meaning. A missing selector stops that decode path as a bad
instruction, leaving the function's other paths available.

A SLEIGH `delayslot(n)` folds whole following instructions until they cover
at least `n` bytes. Thus `delayslot(1)` covers one MIPS16 instruction,
whether it occupies two or four bytes. `delayslot_issues(n)` instead
selects exactly `n` instructions, even when each has a different length.
Consecutive counted directives in one template consume successive
parts of the same group, at most 15 instructions in total. Operations
between directives execute between the parts. A byte directive
cannot be mixed with an issue count.
A counted slot cannot transfer control to another instruction, even
when that transfer has no slots. Local p-code branches are allowed.
Both modes check each encoding before emitting any p-code. A truncated
slot cannot supply a padded immediate, and rejecting the group undoes its
context writes. The transfer's p-code sees `inst_next` after the group.
A template can jump to that address, but not to one computed from it, such as
the group's end rounded up to a pair of words, except through a temporary:
`goto [to]`. Where a counted group ends in such a jump and the temporary comes
from constants alone, the jump is emitted as a direct `BRANCH`
(`decompiler/crates/kuna-sleigh/src/kuna_issuetarget.rs (finish)`), so that a
reader which follows only direct branches finds the target. The operations in
front of it stay, and relative branches keep their distances. The jump stays
indirect if it reads a register, memory or a user operation's result, if a relative
branch enters behind the first operation of the computation or at the jump itself,
or if the target, scaled from addressable units to bytes, lies past the end of the
space.
The listing still measures the transfer's own encoding.

A `fetch` context action selects a noncontiguous part of an encoding by
its word address in the current instruction space. The same address in a
different space cannot supply the entry. Only a span backed in full by
the image can set its presence bit. An absent span clears all its fields, so a
specification can print the reference without claiming a lift. Neither
outcome admits reuse keyed only on the primary instruction. Instruction masks
and function fingerprints describe the primary bytes, not the referenced table;
they do not distinguish two images that differ only in the table.

Constructor matching and operand-expression evaluation retain the concrete
walker type when available, allowing direct instruction and context reads.
Symbol validation, context operations, assembly rendering and handle templates
retain that type through their calls as well. Runtime walkers lend resolved
handles to scalar template reads instead of cloning the handle and all its
address-space references. Exports and emitted varnodes still own the spaces
they retain. Other walker implementations can supply owned handles through the
same interface (`decompiler/crates/kuna-sleigh/src/kuna_handleview.rs`).
For a template that selects space, offset and size from one operand,
the p-code builder reads the handle once. Dynamic operands use the
temporary space and offset and still issue the load or store. Mixed
templates resolve each field separately. The builder applies the same
constant mask, unique-space offset or address wrap in both paths.
Erased walkers still use the same interfaces. Decision branches and terminal
patterns retain their original order, and matching captures the same pattern
leaf before any later context changes. Expression leaves evaluate directly;
compound expressions retain left-to-right evaluation and wrapping arithmetic.

Structured disassembly (`Translate::print_assembly_structured`,
`Sleigh::print_assembly_structured`, and `ConsoleProgram::disassemble_structured_at`)
returns the same length, mnemonic and body text as text disassembly alongside
typed operand pieces (`decompiler/crates/kuna-sleigh/src/kuna_operandpieces.rs`).
The piece walk mirrors `Constructor::printBody` (descending flow-through
wrappers and keeping the 64-bit code-address formatting flag), emits non-empty
pieces whose spans tile `body`, coalesces adjacent literal text within one
root-constructor operand, and classifies each leaf from its resolved handle and
enclosing subtable handles as literal text, a register (with register-space
storage), a constant, or an address (`space`, byte `offset` scaled by space
word size for `inst_start`/`inst_next`/`inst_next2` expressions, `code` from
SLEIGH's unbracketed flow-target operand mark, and `deref` when a non-code
memory-space handle addresses the location rather than a flow target or
un-dereferenced PC-relative value). Classification uses resolved handles rather
than inspecting parent p-code ops, and `OTHER`-space handles remain text.
Synthetic p-code overlays, unresolvable handles, and structured-walk errors
fall back to text rendering with one text piece for a non-empty body.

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
always terminates cleanly and the printer can attribute the truncation. The
function keeps whether its flow met either decode error
(`decompile_drive.rs (generate_flow_once)`), as C++ `followFlow` does.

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

(kuna `elfgotimports`) A CALLIND through an ELF import's `GLOB_DAT` slot is
made direct there as well when the FunctionSymbol at the slot is no-return
(01, `noreturn_known`)
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_msvcimportcall.rs
(noreturn_import_slot)`). The match is the same one: the target is the word the
call's own instruction reads from a constant address, and that address is in the
set the analysis commit recorded after it committed the no-return facts
(`noreturn_import_slots`) and is painted external. In an x86 shared object or
PIE, the call's own instruction must not read the slot by an absolute address
(`kuna_x86gotslot::can_bind_import`): an absolute word with the slot's
link-time VMA is a different word once the image loads elsewhere. The
instruction is decoded past its prefixes (`bnd`, `notrack`, REX). A
RIP-relative operand must resolve to the slot, and a register-based one (i386
PIC's `call *exit@GOT(%ebx)`, a slot loaded into a register first) moves with
the image and binds. The later indirect-call resolution applies the same check
before adopting an external function's no-return prototype. `ActionDeindirect` restarts
the function for every no-return callee it resolves. A `-fno-plt` x86-64 image
calls `__stack_chk_fail` through its slot (`call *__stack_chk_fail@GOTPCREL(%rip)`)
in nearly every function that has a stack protector, so that restart doubled the
work on such an image. Made direct here, the call ends the flow the way a call to
the import's PLT stub does, and the function's other calls are decompiled as they
are without the no-return fact. A call whose slot address is not a constant of its own
instruction (an AArch64 `ldr` and `blr`, clang's `-O0` `mov` and `call *%rax`,
an i386 `call *f@GOT(%ebx)`) is not matched and is still resolved at
`ActionDeindirect`.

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

A recovered table belongs to one BRANCHIND and is found by that operation
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (find_jump_table_index)`).
The address alone finds it only where the instruction has no other computed jump or
call. What a restart remembers by address, a second recovery stage, the callee a
computed call resolved to or the prototype it was given, is not recorded for an
instruction with several. Where such a prototype cannot be applied without the
restart, the output has a warning.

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
at the next instruction, named by its address rather than by a relative
label past the call. Each path keeps its own register state, so argument
swaps on the false path cannot change the taken call's inputs. The local taken
block has a stable, effect-free COPY before the call so its relative branch
target survives explicit callee inlining or call-fixup injection; ordinary
dataflow cleanup removes that unused copy.

An entry inside the asserted extent stays local, and a target that is unknown,
mid-function, self-directed, or a relative p-code destination is never recovered
by this rule. It does not infer conditional tails from frame teardown. A
conditional with remaining p-code in its instruction keeps the original flow,
as does an unbounded conditional, except into an import stub (below). `off`
retains clipping for an out-of-extent conditional even when its target is
declared. A false edge that itself crosses the bound still receives the missing
halt and out-of-bounds warning.
`tests/stages/kuna-conditional-tail.xml` pins argument order, both direct modes,
backward value-returning tails, no-return callees, inlining, and these refusals.

**Conditional tails into import stubs.** Discovery can name an address-taken
block inside a function as an entry, so without an extent a conditional jump to
an entry may stay within the function, which is why an unbounded conditional
keeps its flow. An import stub is never the function's own code: a known entry
whose first instruction, after an optional `endbr`, is an indirect jump through
a slot at a fixed address, read directly or loaded from a constant address, as
a PLT entry's `jmp *slot(%rip)`, a `.plt.sec` entry's `endbr64; bnd jmp
*slot(%rip)` or a PE thunk's `jmp [iat]`. A conditional jump to one is
therefore recovered as a conditional tail even in an unbounded function, under
`on` and `direct` alike, so `jne free@plt` calls `free` instead of following
the jump into the stub and printing its jump through the slot as an unnamed
indirect call. The stub is recognised from the instruction's raw p-code,
decoded out of band only under `on` and `direct`, so a stub that loads its slot
through more than one instruction, as an AArch64 PLT entry does, is not
recognised. The call and the return planted after it share the jump's
address, as they do for a bounded conditional, so a later pass that asks
whether a call is a tail call (a live RETURN at the call's address) sees one,
and a value left in the return register before the jump is never printed as
surviving the import call. `tests/stages/kuna-conditional-tail-stub.xml` pins
the call, the flow under `off`, the refusal of a non-stub entry from an
unbounded function, and a value left in `rax` before the jump.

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
  earlier and filed (`kuna_gottailcall.rs (callable)`);
- the function is a PLT stub that `pltlocal` binds to the destination
  (`kuna_gottailcall.rs (callable)`, `kuna_pltlocal.rs (target_of)`): an image
  linked `-z now` has the loader fill the stub's read-only slot with the
  destination, so the table has that one entry, and following it would print
  the destination's whole body at the stub's own address. The stub is a tail
  call to the destination, `export_it(a0); // tail-call`, as it already was
  where the destination stated a prototype. An image linked `-z lazy` has a
  writable slot that leads to the lazy resolver until the first call binds
  it, so recovery reads no table from it, and the stub printed as a jump
  through the slot that takes nothing, `unsigned int export_it_plt(void)`
  with `v1 = (*dat_35e8)(); // jump-as-call`. Before any table is read,
  `flow.rs (FlowInfo::bound_stub_dest)` asks for the definition the stub is
  bound to (`query_stub_definition`), also where the stub declares a prototype
  of its own, as every stub does in a library with debug info, where a call
  through it stays at the stub (`query_call_definition`). It hands the
  definition to the same tail-call test, so a lazily bound stub is the same
  tail call, on AArch64 as well, `return export_it(a0); // tail-call`. Of the
  checks a table's sole destination gets, only a declared extent covering the
  definition and `tailcalljump`'s table option can refuse it there:
  `callable` accepts a stub's own definition outright. The binding is
  evidence of the destination and nothing more: the call is not filed as one that loses
  nothing. What it passes and returns is the stub's own arguments and the
  destination's result, which only the destination's prototype states, so the
  call takes that prototype whole where it is proven, and is otherwise
  left to recovery with a warning that says why.
  `kuna_protoorder.rs (seed_protoorder_types)` marks the stub's own tail call
  from the same binding (`kuna_gottailcall.rs (mark_bound_tail)`), and
  `coreaction_protos.rs (ActionDefaultParams)` locks it to
  `kuna_gottailcall.rs (bound_tail_pieces)`: a declared fixed prototype with
  its return (an `--assert prototype`, a library signature, DWARF or a
  demangled name), or else the destination's `protoorder` statement, when
  `passthrough` proves it complete (`arity_sound`: every parameter a
  register, the slot after the last neither read nor past the register file,
  and no parameter fed only to a variadic tail), the destination's own
  decompile proves it takes nothing past the list
  (`kuna_gottailcall.rs (takes_nothing_else)`, stated as
  `kuna_protoorder.rs (RecoveredTypes::takes_nothing_else)`), and it states
  the value the destination returns. `arity_sound` asks only of the next slot
  of the integer file, and `pltstub_handed_x86_64.so`'s `mix` is recovered
  `(int)` while it hands its `double`, unread, in `XMM0` to an import no
  table states. So every register of the convention's input list outside
  the list, in both files, must be one the entry walk, complete and decoded,
  proves never taken: never read before it is written, conditionally
  written, left to an indirect call or jump or reached by a system call
  unwritten, and handed unwritten only to direct callees that do not take it
  either: the destination's decompile calls each with a locked fixed
  prototype that passes nothing there (a declaration, a library table's, or
  the closed prototype of a format string: `printf("%d\n", x)` takes `RDI`
  and `RSI`), or one is declared so, or its own walk proves the same, at
  most four calls deep and sixteen bodies wide. A tail jump to a PLT stub
  reaches the stub as a call does: the walk follows it into the stub, whose
  `jmp *GOT` it records with its address
  (`kuna_calleedeadarg.rs (never_takes_but_handed_bound)`). A call or a
  tail jump to a stub the image binds to its own definition reaches that
  definition, so `pltstub_alone_x86_64.so`'s `count`, which jumps to
  `length@plt`, hands its other registers to `length`, whose body takes
  none of them. An open `printf` refuses: on AArch64 the load-time format
  resolver does not run by default, so `pltstub_bindnow_aarch64.so`'s
  `export_it` hands `printf` registers past `w1` that nothing proves it
  leaves unread, and its stub is unproven until `formatstring full` closes
  the call. GCC keeps a value in a call-clobbered register across a call to
  a local function whose clobbers it knows (`-fipa-ra`), so the walk this
  proof reads is carried past every call that returns
  (`kuna_calleedeadarg.rs (probe_through_calls)`): after the call the path
  goes on with what the callee writes on every path, and only a call to a
  thunk the dynamic linker resolves ends it. A register still holding the
  caller's value after a call meets every later read, call, tail jump or
  system call under the same rules. `pltstub_ipra_x86_64.so`'s `fb` reads
  its `double` in XMM0 after `barrier` returns and printed `double
  fb_plt(unsigned long a0)`, and `pltstub_later_x86_64.so`'s `l3` keeps it
  across the call and jumps to `use@plt`, and printed `long l3_plt(unsigned
  long a0)` without a warning; both are unproven, as are the other hand-offs
  of that fixture (a later call, a jump to a local function, `syscall`) and
  their AArch64 build, while `fx` and `fz`, which hand nothing on after
  `helper`, still print. No stack slot from the first argument up may be an
  input, and a tail call, which hands the stack on as it came in, must leave
  for a callee proven to read no stack argument, by a locked fixed prototype
  or its own statement (`kuna_gottailcall.rs
  (tail_calls_read_no_stack_argument)`, stated as
  `RecoveredTypes::no_stack_argument`): `pltstub_sibstack_x86_64.so`'s `fs`
  jumps to `g`, which reads `fs`'s stack argument, and printed `long
  fs_plt(unsigned long a0)`; it is unproven, and so are `mix`'s stub and
  `return_hint_caller_x86_64.so`'s stubs of `alloc_node` and
  `alloc_sub`, which hand theirs to `get_mem`, an import no table states.
  The walks run only for a destination a stub is bound to, and each body is
  walked once (`Architecture::kuna_carried_walks`), so an image with no such
  stub pays nothing for them.
  An empty list is no such claim, since a body that
  hands its registers on to a call reads none of them itself. It is the
  destination's whole list only where the destination's own decompile proves
  that it takes nothing (`kuna_gottailcall.rs (takes_nothing)`, stated as
  `kuna_protoorder.rs (RecoveredTypes::takes_nothing)`, which no other reader
  of `arity_sound` sees). That proof needs every entry of the convention's
  input list to be a register or the stack (x86-64 System V: `RDI`..`R9`, the
  low 8 bytes of `XMM0`-`XMM7` and the stack from `[RSP+8]`; AArch64: `x0`-`x7`,
  `q0`-`q7`, the hidden-return `x8` and the stack from `[SP]`; a list with no
  register, such as x86-32's cdecl, is not modeled), no call spec,
  and an entry walk that completed and found every path ending at a return,
  with no call, indirect jump or user op on the way. On those paths no
  register of the list may be read before it is written or left to a system
  call, and no stack slot from the first argument up may be an input.
  `pltstub_leaf_x86_64.so`'s `answer`, `push %rbp; mov %rsp,%rbp; mov $7,%eax;
  pop %rbp; ret`, proves it (`%rbp` is no input of the convention, so its read
  in the prologue is no argument), and its stub prints `answer`'s whole
  statement, `unsigned long answer_plt(void)`. Its `shut` takes nothing a
  recovery lists but hands `%rdi` to `syscall`, so its stub is unproven. A
  destination that calls anything proves nothing by
  its empty list, and a convention with other storage is not modeled. Either
  way the calling convention must put the list
  where the prototype says, and the stub must be a pure thunk: it writes no
  argument register, stack pointer or memory before its jump
  (`kuna_gottailcall.rs (hands_on_unchanged)`; a compiler spec's injected
  no-op, ARM's `r0 = r0` for `setISAMode`, writes nothing). Every parameter
  then reaches the destination as the stub received it, and the destination's
  result reaches the stub's caller, so the stub takes the same prototype as
  its own (`kuna_gottailcall.rs (take_export_prototype)`, in the same step):
  `int export_it_plt(int a0)` with `return export_it(a0); // tail-call`.
  Recovery would not find it. The stub's return value comes straight from the
  call, which upstream never takes as evidence of a return (`ancestorOpUse`),
  so a stub no caller read came out `void export_it_plt(unsigned int a0)`
  while its call returned `int`. The rule holds however the call got its
  prototype. An `--assert prototype` at the destination locks it on the
  destination's symbol, so flow seeds the call with it
  (`flow.rs (FlowInfo::build_call_specs)`). The call keeps that prototype,
  and the stub is held to the same proof and takes the same prototype.
  A prototype the stub already has, its own
  declaration or the one `thunknames` copies from a declared destination, is
  kept. Anything else is unproven:
  a variadic or open-ended list, no statement (`protoorder` never states a
  recovery that takes and returns nothing), a statement `passthrough` does
  not prove complete (`export_stack`'s seventh parameter is on the stack), one
  that states no returned value, or a stub that is no pure thunk (the
  PowerPC64 call stub's TOC save, `std r2,24(r1)`, is a store). A recovered
  `void` is no proof of one: a function that ends `call g; ret` is recovered
  `void` whether or not it hands `g`'s result back, until its callers settle
  it (`kuna_voidret.rs`), so only a declaration gives a stub a `void` return.
  An unproven stub keeps its tail call with the arguments and the return
  recovery and `passthrough` find, which are right far more often than not,
  and `kuna_gottailcall.rs (note_unproven)` warns at the call, `gottailcall:
  unproven tail call: WHY`. Two things are still taken from the destination,
  under the same warning. A list that reaches the stack is given to the call
  whole, since recovery forwards no stack argument and would leave an i386
  stub none. And where the destination's last decompile returns a value, the
  stub hands the same registers back, or those the convention returns the
  value in where the destination converted it as it returned it
  (`kuna_voidret.rs (handed_back)`). A proven list is warned
  about too when a caller passes the destination fewer arguments than it
  names (`kuna_voidret.rs (forget_stubs)`): the body can hand on a register
  it was never given. A stub without a warning states what its destination
  states, so a mistake in the destination's recovery is repeated there.

  A callee-first run decompiles every bound stub this way last, once all its
  functions have settled (`kuna-cli/src/decompile_all/callee_first.rs
  (decompile_bound_stubs)`), whatever its place in the image (GNU ld puts
  `.plt.sec` ahead of `.text`). Nothing needs it earlier: a call through a
  stub is built at the destination (`kuna_pltlocal.rs`), so no function reads
  a stub's prototype. In the rounds before that (`kuna_gottailcall.rs
  (Ledger::rounds)`) a stub is decompiled as any other function is, without
  the destination's prototype and with a tail call only where the read-only
  slot already names the destination. A round does read a stub: `voidret`
  decompiles a stub recovered `void` again once a caller reads its result, and
  then every reader of it, which is how a caller planned before the
  destination comes to read the destination's `double`. So what the rounds see
  of a stub, and which other functions they decompile again, does not depend on
  this rule. When they end (`kuna_gottailcall.rs (end_rounds)`), what they said
  of a stub is dropped, but not the return its callers read, which a stub hands
  back when its destination states none, as a C++ name does. One return is
  still lost: that of a stub whose destination the image wrongly marks
  no-return, which ends the stub at its jump. A destination whose statement
  the `structsynth` sweep forgot, and whose redo it could not afford, is stated to its stub
  by the statement parked before the sweep. An ARM stub's Thumb entry comes
  last, after the stub it goes to. `--jobs` workers state nothing, so every
  stub of an undeclared destination is unproven there.
  The rule is per path: a stub prints the
  statement its destination's own decompile gives on the same path, so a
  consumer gets one answer about one prototype whenever it asks. After a whole
  run, both come from the run. Decompiled alone or in a selection (`kuna
  decompile`, a server request, `--addr`), the stub's destination is stated by
  the destination's own decompile on that surface (`decompile_drive.rs
  (recover_own_export)`, from `bootstrap_tail_callees`, chapter
  [04](04-calls-and-prototypes.md)). That is the single-function or batch
  drive at depth 0, with the callee-contract arming and the tail-callee
  bootstrap the destination's own decompile has, no instruction bound but the
  run's, and the format sites the loader parked for the destination and those
  the format loop finds under `formatstring full`, so a `printf("exported
  %d\n",x)` types `x` `int` there as in the whole run. libpng's `png_malloc`
  takes its `void *` from the contract of the function it calls, so its stub
  prints the same type alone. Where that decompile fails or states nothing,
  the stub is unproven, as under `--jobs`. A request mints its own records,
  numbered in the order it makes them, so one record can carry another number
  in another request's answer: decompiled alone, libtiff's `TIFFFlushData`
  takes `struct_1 *`, its decompile having minted `struct_0` for
  `TIFFFlushData1` first, and its stub, which states it, takes `struct_1 *`
  too, while after a whole run one process numbers every record and both take
  `struct_42 *`. The destination's
  statement is the one the decompile the run keeps parked, or none. A park
  that declines (`void f(void)`, a `...`, a hidden return parameter) takes an
  earlier decompile's statement off (`kuna_protoorder.rs (declined)`); a
  declared prototype is left as it is, and `lock` parks on the symbol. And a
  round that drops a redo, because it moved the arity or the narrow return or
  because its C failed after it parked, puts back what the function had stated
  before it (`kuna_protoorder.rs (Statements)`,
  `kuna-cli/src/decompile_all/callee_first.rs (Redo)`): its rows in every
  table a decompile files under the function's own key. They are its prototype,
  its return (`kuna_callrettype.rs`), its narrow return, its `kuna_voidret.rs`
  rows (whether it returns and where, each parameter's class, a float return's
  bits and sources, a zero-extended word, and how it holds and hands on what
  its callees return), its element pointers (`kuna_elemptr.rs`), whether a tail
  call to it loses nothing (`kuna_gottailcall.rs`), its member flows
  (`kuna_structflow.rs`), its callback facts (`kuna_callbacktype.rs`) and the
  registers past the convention it reads (`kuna_calleereginputs.rs`). A stub, a
  caller decompiled after the drop and a round's vote then read what the
  printed body states. Only those rows are copied, so a redo costs the same
  however many functions the image has. What a dropped redo filed under other
  functions' keys, its reads of its callees and the call sites a vote counts,
  stays, and so does a record `structsynth` minted during it, which a kept
  result can already name.

  The jump of an ARM stub's Thumb entry goes to the stub and not through a
  slot, so the rule for a bound stub does not apply to it
  (`kuna_pltlocal.rs (is_thumb_entry)`). It warns, `gottailcall: arguments of
  this tail call are unknown`, where its call passes less than the export's
  prototype or statement names, and otherwise repeats the stub's own warning
  (`kuna_gottailcall.rs (note_short_entry)`).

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
independently discovered interior entry in the same flow. Flow also admits
a shared epilogue when the complete instruction at the foreign entry describes
an unconditional `CPUI_RETURN` with no other control transfer. That instruction
has no successor.

In flat raw `PowerPC:BE:32:default` and `PowerPC:LE:32:default` images, a
separate call can make the caller's own spin loop an inferred entry. A direct
`bl` or `bla` sets LR to the next instruction. If that instruction is `b .`
and the leaf returns through the unchanged LR, the caller reaches the loop.
The probe accepts at most seven `addi`, `addis`, `ori`, `oris`, `xori` or
`xoris` instructions followed by `blr`. All words must be aligned and entirely
in the image. The caller keeps the loop's back edge through tail-call recovery
and the loop retains its own function entry. Explicit entry points, declared
functions, caller extents and flow overrides take precedence. Other branches,
conditional returns and inconclusive probes keep the conservative bound.

The truncation lives at the fall-through push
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

**(kuna) Jumps to an address the function pushed — always on
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_pushedjump.rs`).** 32-bit
Delphi leaves a `finally` block by pushing the address of the code after it,
running the cleanup and jumping there, by `pop eax; jmp eax` or by `ret`. On
x86-32 under a model that leaves the callee's pop unknown (the Windows models),
the first computed jump or RETURN of a function, and the first after each round
of recovered jump tables, walks it from its entry
(`kuna_pushedjump.rs (of_function)`), through the tables known so far, and keeps
for each instruction the constants every stack slot up to 0x100 above the stack
pointer and every register popped from one can hold, up to 16 for each. Paths
that meet keep a slot only when all of them know it, with the constants of all.
A call moves the stack pointer by what `kuna_calleepurge` proves; one it proves
nothing for, an indirect one included, forgets every slot. A register that holds
a stack address keeps its distance from the slots, so a store off the frame
register replaces the slot it goes to. Once such a call has lost that distance, a
store below the frame register may have gone to any slot held, and what a jump then
takes is not proven. A jump to another function's entry is a tail call and ends the
path.
Copying a stack address to another register or to memory forgets the slots from
that address up. A site is proven when it takes such constants, each of them
the address of code, on every path, and the walk read every path of the function:
no other computed jump, a known switch included, no `ret` below, no code that does
not decode, no path that runs into another function, and no end of the walk's
budget. The walks of one function also share a budget (`FLOW_BUDGET`): once it is
spent, the last walk's answer stands and the sites found later go by the handler
after them, as the next paragraph says. The function then has a header warning that
code after such a jump may be missing. `flow.rs (take_pushed_jump)` then makes a site with
one address a BRANCH inside the function and gives a site with several a jump
table of exactly those addresses.

A site the walk does not prove is followed too, with a warning, where every path
read brings it an address, or where it leaves a `finally` block, whose exception
handler starts right after the site: a jump out, a jump back to the cleanup, and
then the address that the instruction before the cleanup, or any other the walk
read, pushes. It becomes a computed jump, a RETURN too, whose jump table holds
the addresses the paths bring and the one after the handler. Any other site that
some path brings no address, or whose addresses are all other functions'
entries, is left as it was: a RETURN is the function's, and a jump is recovered
or left unresolved as any computed jump is. A cleanup that is the function's own
entry returns to its caller, so its RETURN stays one. When the flow followed
since brings such a site another address, `flow.rs (requeue_pushed_jumps)` adds
it. In a batch of jump tables these come after the others, which are read off a
copy of the flow that has no code at an address the batch adds. A site whose
table holds one address at the end of the flow becomes a BRANCH to it with a
warning that the target was assumed, and one with several gets a warning that
these are the ones found (`settle_pushed_jumps`). A known function's entry is no
target. A flow override stated at the site wins: the flow is then run again, and
the first run's warnings about the site go (`clear_stale_warnings`).

What the walk does not settle: a RETURN whose address it lost, with no such
handler after it, reads as the function's normal return. So does one read before
a round of jump tables shows the case that pushes its address. So does a jump or
RETURN that one path brings an address and another something unknown: the address
may be a message's still on the stack (`push offset message; call fatal`, where
nothing says that `fatal` does not return). An `except` body, which only the runtime
enters, may push another address and jump to an outer cleanup: the walk does not
see it, so the cleanup's jump is given only the addresses of the normal paths.
A site with a flow override or stated targets is left to them. The listing uses
the same walk ([01](01-program-prep.md)).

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
table does not name (an `__builtin_trap`, a KGDB or kprobes breakpoint) is left
to `brktrap` on AArch64 and to `udtrap` (next paragraph) on x86, and an image
with no `__bug_table` pays one empty-list test per BRANCHIND. The AArch64
`#0x800` the previous paragraph leaves alone is matched here only through a
table entry. Exercised by `tests/stages/kuna-kernelbug.xml`.

**(kuna) A compiler's x86 `ud2` or `ud1` trap ends the flow — always on,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_udtrap.rs
(is_ud_trap_branchind)`.** x86 SLEIGH lowers each undefined instruction as
AArch64 lowers `brk`: `target = invalidInstructionException(); goto [target];`
(`ia.sinc`, `:UD0`, `:UD1`, `:UD2`). A trap the `__bug_table` does not name
therefore took the jump-as-call path, and its function returned whatever the
call leaves in `rax`: clang -O2's `add edi,esi; jo 1f; mov eax,edi; ret; 1: ud2`
(an `__builtin_add_overflow` checked add ending in `__builtin_trap`) returned
`(*v1)()` on its trap path, and `free(p); __builtin_trap();` read as a free
followed by a call to somewhere unknown. That return is false: the processor
raises `#UD` at the instruction, and the process dies with `SIGILL`. A compiler
emits an undefined instruction only where control must not continue: `ud2` is
`llvm.trap` (clang's `__builtin_trap`, Rust's `abort`) and GCC's
`__builtin_trap`, and `ud1` is `llvm.ubsantrap` (`-fsanitize-trap`). So the fix
carries no option. Decision rule, asked in `FlowInfo::xref_control_flow` after
the `kernelbug` and `brktrap` matches: a BRANCHIND that jumps through exactly
the storage an `invalidInstructionException` CALLOTHER with no operand wrote in
the same instruction, with no other write of that storage in between
(`kuna_brktrap.rs (trap_producer)`). The one exception is a `ud2` followed by
the bytes `xen` or `kvm`
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_udtrap.rs
(is_emulation_prefix)`): that is Xen's `XEN_EMULATE_PREFIX` or KVM's
forced-emulation prefix, after which the hypervisor emulates the next
instruction and resumes, so it keeps the jump-as-call. The matched BRANCHIND
becomes the artificial no-return halt a call that never returns gets, as for
`brktrap`; the CALLOTHER stays and prints as an `invalidInstructionException();`
statement, and the trap path contributes no return value. A kernel can also
resume past a `ud1` sanitizer trap (`CONFIG_UBSAN_TRAP`) or a kCFI `ud2` under
`CONFIG_CFI_PERMISSIVE`, which no `__bug_table` names; those end the flow here
too. Only the x86 specs define `invalidInstructionException`; elsewhere the
lookup of its user-op index fails before any op is walked. Exercised by
`tests/stages/kuna-udtrap.xml`.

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

**(kuna) The system call of ARM, AArch64, RISC-V, MIPS, PowerPC and Hexagon —
`option syscallregs`, default `auto`,
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_syscallregs.rs
(ActionSyscallRegs)`.** `svc` (ARM and AArch64), `ecall` (RISC-V), `syscall`
(MIPS), `sc` (PowerPC) and `trap0` (Hexagon) lift to a `CALLOTHER` with no register inputs and no
output, so the same two halves of damage follow as for x86-64. The Linux and BSD
kernels these instructions trap into return a result in a register (`r0`, `x0`,
`a0`, `v0`, `r3`), and kuna, told that nothing changes, hands later readers the
value the function put there to set the call up: a wrapper that swaps its
arguments into `r0`/`r1` returns them as a register pair, a MIPS wrapper returns
the syscall number it loaded into `v0`, and a test of the result tests the
argument instead.

On AArch64 NSO images `auto` uses the selected Horizon service table.
The SVC immediate selects the service; there is no Linux `x8` input.
A recognized call reads its declared register slots, excluding output
pointers saved by the wrapper. A non-void call defines `x0`. Each additional
result, `svc_result(status, register_index)`, defines a fresh register value
from that same call before any wrapper stores. It is not a second trap.
The kernel clears every other register in `x0`..`x17` on return. That zero is
visible to a later read, but it is a clobber to argument and return recovery:
it is neither an argument of a later call nor half of a returned pair.
Unknown immediates retain the opaque instruction rather than acquiring
Linux argument registers. `off` disables this rewrite.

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
(`software_interrupt`, `CallSupervisor`, `ecall`, `trap0`, or `syscall` on MIPS and
PowerPC) is resolved to its index at seam time, leaving out one a compiler spec
has specialized with a `<callotherfixup>`. A matching `CALLOTHER` (the index, at
most the instruction's immediate, no output) is rewritten in place. On
Hexagon only `trap0(#1)` has the user-op. The compiler spec expands it into the unknown call
that every other trap is, and `is_injected_userop` leaves that out where this pass acts.
It writes the
result register. After its existing inputs it reads the number register (`r7`
on ARM, `x8` on AArch64, `a7` on RISC-V, `v0` on MIPS, `r0` on PowerPC, `R6` on Hexagon) and then
the argument registers in order (`r0`–`r6`, `x0`–`x7`, `a0`–`a6`, `a0`–`a3`
plus `t0, t1` for the 64-bit MIPS ABIs, `r3`–`r8`, `R0`–`R5`), each only while the function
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
The rule checks the output register and width before looking up the stack
input. Both must match the architecture's spacebase register exactly.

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
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_returnbranch.rs (return_target)`.**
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

On 32-bit ARM without declared return storage, `kuna_thumbreturn.rs`
also checks a 16-bit indirect transfer with the Thumb interworking mask.
A bounded walk of the partial SSA must reach the incoming `lr` through
word copies or merges whose inputs all agree. A private partial checks
the full source register again before alignment to catch changes to the
instruction-set bit. A call can carry an aligned, private saved word under
the ordinary ABI. In functions with calls, the original lift must keep
stack addresses local to stack updates and memory accesses, since the
reduced pipeline can drop an address passed to a callee. Escapes across
calls, unknown definitions and mixed targets leave dispatch recovery in
charge. Direct returns, indirect calls and explicit table overrides bypass
this additional check.

When every live exit returns through the same proven carrier, return
recovery excludes that word from inferred result candidates. This matters
when the compiler restores the link into the normal result register.
Locked outputs and other result registers retain their usual handling.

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
   from the branch backwards. (kuna) A value that several inputs share is walked
   once for each of them, so a chain of such values multiplies the paths. After
   1,048,576 paths (`MAX_DETERMINING_PATHS`) the walk fails, and the jump keeps no
   table. The limit is far above what a hash inlined into the index needs: six
   xorshift rounds take 2^19 paths and keep their table
   (`tests/stages/kuna-switch-inlinedhash.xml`).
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
   ranges still larger than 0x10000 are assumed positive. (kuna) A shift or a division
   by a constant bounds the Varnode as well when it leaves fewer than 256 values
   (`jumptable.rs (JumpBasic::cut_down)`): gcc checks no bound for the eight cases of
   `switch (x >> 29)`, and the table was not recovered
   (`kuna-cli/tests/shifted_index_cli.rs`). A check of the shifted value bounds it further
   (`jumptable.rs (JumpBasicModel::cut_by_guard)`): behind `x <= 0xb3`, `x >> 4` has 12 rows. After that existing
   domain narrowing, matching guards are intersected again by
   `decompiler/crates/kuna-decomp/src/p2_lift/kuna_switchguardrange.rs (intersect)`.
   Two circular guard ranges whose first intersection needed two intervals may
   now intersect as one interval. This retains both bounds of a guarded A32 `ADDPL pc,pc,index,lsl #2`
   table instead of dropping its branch bodies into an unresolved interior call.
   ARM's lifted PC+8 base, the predicate's fallthrough, and actual indirect calls
   retain their existing flow semantics.
   Both this stride and the guards' pull-back read an `x ^ x` not yet folded
   to zero, through copies, as all ones (`jumptable.rs
   (JumpBasic::switch_nz_mask)`): its non-zero mask is its operand's, such as
   the stack address an x86 `xor eax,eax` clears, which is 4-aligned on i386
   and 8-aligned on x86-64 (chapter 03, §3.2), and kept only every fourth or
   eighth case of a state loop guarded by `cmp eax,0xb`.
   `find_smallest_normal` picks the candidate with the smallest reaching range
   as the normalized variable — refusing a 1-byte, 256-value candidate unless a
   table LOAD lies between it and the branch (a bare byte is not evidence of a
   switch). (kuna) Upstream takes an index behind a signed check for positive.
   Where the index is masked, the mask gives the rows: for `x <= 5`, `x & 7`
   has 8, and -1 takes the last (`kuna-cli/tests/negative_index_cli.rs`), also where
   clang extends or checks the masked index again. The
   counter of a loop is taken for positive as before. One special case: if the meld is a single read-only Varnode, the
   "switch" is a jump through a read-only pointer; its value is read from the
   load image and the table has one entry. (kuna) So does a single Varnode
   computed from read-only words and constants alone (`jumptable.rs
   (fixed_destination)`): a table of offsets while flow has found one index
   only, as in a loop entered with a constant state. The case it leads to brings
   flow back to the dispatch, and multistage recovery finds the other rows. A
   computed value more than 0xffff bytes from the jump, scaled to bytes and
   aligned as the table holds it, is no destination: the one-address check would
   call it a thunk, whose jump prints with no warning. Nor is a read-only word
   that names the function's own code that far away.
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
   dispatches therefore keeps its table over `mode`. If a rejected map
   value would read outside the image, the original index range can still
   be used: `JumpBasicModel::exclude_guarded_rows` proves each rejected
   value branches away using only the index, constants and immutable data.
   It keeps the exact indices, including those following a hole. A missing
   word that the code can read still prevents recovery. A mapped zero is a
   different case: it can end the table at the sanity check below.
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
   recorded as `jumptable.rs (LoadTable)` entries. Emulated image loads
   (`decompiler/crates/kuna-sleigh/src/loadimage.rs (LoadImage::load_value)`)
   read exactly the operand's bytes in the addressed space's byte order. A
   complete entry can end at a gap. When the loader reports coverage, no part
   of an entry may come from instruction-fetch padding, and mapped zero-filled
   memory supplies no entry either. A sanity pass
   (`jumptable.rs (JumpTable::sanity_check)`) truncates the table at the first
   null target or far target (> 0xffff from the first) with no memory
   behind it (its first byte decides, so a one-byte `ret` may end the image), or
   (kuna) at the first one whose segment is not executable
   (`jumptable.rs (JumpBasicModel::code_rows)`). Such a row is what follows the
   table, as the small numbers of a dynamic section do behind an interpreter's
   labels. Only a table that no guard bounds ends there (`unguarded`): a row that
   the code's own check lets through is an entry, and its code can lie in a segment
   that is made executable at run time. Where the code segment also maps the file's
   headers, a small number still passes for code. The pass rejects the table outright if the *first*
   entry is bad, and classifies a
   1-entry table whose target is null or > 0xffff from the branch as a thunk
   (`"Likely thunk"`). A BRANCHIND sitting behind an already-collapsed constant
   guard is marked *partial* — recovered as far as flow allows, revisited by
   `jumptable.rs (JumpTable::recover_multistage)` (re-recover, restoring the
   saved model and addresses on failure).
   Whether a target exists is a separate question from what its bytes are
   (`decompiler/crates/kuna-decomp/src/substrate/context.rs
   (ArchContext::is_mapped_target)`): its first byte must be mapped in the
   target's own address space, as upstream requires. Zero-filled memory
   qualifies, because startup code can copy instructions there. An instruction
   that then runs past the mapped bytes ends only its own path.

   **A table read in part (always on).** (kuna) The code's own bound can admit
   more rows than the sanity pass keeps. That is normal where a mask is wider than
   the table (`switch (x & 7)` over six cases): the words after a read-only table
   are no entries, and the cut is the table's end. A table of functions is
   different: in `static rel_t rel[2] = { keep, free }` the word of the imported
   `free` is empty in the file, and the one row left made `rel[w & 1](p)` a call of
   `keep`. `jumptable.rs (JumpTable::refuse_part_of_a_table)` therefore fails the
   recovery, so that the jump stays an unresolved indirect call, when a cut row is
   one the bound and the guards let through
   (`jumptable.rs (JumpTable::cut_rows_dispatched)`) and one of these holds:

   - a load-time fixup writes the word of the first such row and the image does not
     hold its value (`kuna-sleigh`'s `LoadImage::is_unresolved_fixup`: an import, or
     a relocation kind kuna does not apply, in the ELF and chained-fixup Mach-O
     images `kuna_dynrelocs.rs (resolve)` reads);
   - the table's first word is not in read-only memory while the jump itself is,
     so a store can fill the cut word at run time. An image that marks no code
     read-only says nothing about its data either, and keeps the cut. A table in
     `.data.rel.ro` is constant also where the image leaves the section writable,
     as an object file does;
   - the first row and a cut row are both entries of known functions, so the word
     between them is a hole and not the end.

   A table with one of the function's own labels in a kept row (`goto *t[x & 7]`)
   is complete wherever it lies, as no store puts anything but a label there; it is
   refused by the same tests only when a cut row is a label too, a hole in the table.

   Null entries at the end of a read-only table of functions are cut as before. The
   check needs a bound: a table with one row for every value of its index's width
   (a byte index with no guard) is cut as before, and so is one whose rows run on
   into other functions, described next.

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

   **PowerPC64 word arguments (`switchextent`, default on).** GCC can
   guard a switch with `cmplwi` but scale the whole argument with
   `sldi`. The guard bounds only the low word. For an incoming r3 through
   r10 the decompiler can assume the caller extended a word argument.
   A signed word passing the unsigned upper bound is nonnegative too.
   The basic model records the range on the same SSA input before it
   selects a switch variable, so the ordinary model recovers the labels
   and folds the guard into the default edge. This does not change the
   argument type or its range at any other use.

   Require a single entry guard and a TOC-relative table immediately after
   the jump. Four times the input indexes a signed word added to that
   same table address. Verify the TOC-relative address calculation before
   trusting the folded constant in a shared image. Check the RX pages, loader
   fixup coverage and every target before admitting the range. A locked
   wider input, an unrelated guard, an intervening definition or a target
   inside the table defeats this inference. The usual guarded-table limit
   applies to distinct destinations. A case that jumps back into the
   guard or dispatch can supply a new register value. When flow discovers
   such an edge it keeps the known targets and an indirect fallback.
   Turn `switchextent` off for hand-written dispatches that do not
   follow this convention. A full-width guard works independently.
   See `decompiler/crates/kuna-decomp/src/p2_lift/kuna_ppc64guard.rs
   (argument_guard)` and `tests/stages/kuna-ppc64-toc-switch.xml`.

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

(kuna) A range check is not folded into the switch where its way out brings a value of its own to
a block that a row leads to as well (`merges_apart`). Folding drops that edge and the value with
it: `v = 0; if (x <= 5) { v = y; switch (x) ...` read `v = y` throughout. A table base left in a
register is no such value, at a low address too. `kuna-cli/tests/default_value_cli.rs` pins it.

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
  and the ordinary structurer/printer emit the switch. The record also keeps the
  `kuna_unoptimized` verdict of the pass that read the compare tree, and the
  install hands it to the restarted pass before heritage (chapter 03), since
  that pass's own evidence would describe the rewrite.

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

### A switch lowered to a bit test (part of `loweredswitch auto`)

gcc lowers a switch whose cases share a few bodies to one unsigned range check
of `x - min` and a test of one bit of a constant mask per body, at `-O0` as
well as optimized; with two or three bodies `1 << (x - min)` is computed once
and masked once per body, the last test's clear edge going to the default:

```text
switch (t) { case 2: case 6: case 10: case 11: return 1; } return 0;
cmp eax,11 ; seta dl ; test dl,dl ; jne D ; mov edx,0xc44 ; shr rdx,cl ; ... ; je D
```

Bit `i` of a mask sends `min + i` to its body, so the mask lists the case
values. An unoptimizing gcc tests a value against a mask only when it lowers a
switch, so in a function the detector of chapter 03 calls unoptimized the bit
test is the source's switch, and under `auto` it re-rolls there.
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_bitswitch.rs (recover)` runs
when detection records no other cascade, and once more on the pass over an
installed switch of another cascade. A node is a conditional branch whose
condition is computed from one value `x` and constants alone, through copies,
extensions, truncations, arithmetic, logic, shifts and compares, which
`kuna_bitswitch.rs (eval)` computes exactly; a bit node shifts a constant by an
amount computed from `x`. The tree at a head takes every node over `x` that a
node of the tree branches to and that computes nothing else, and a tree with a
bit node is evaluated at every value of `x` that can change an outcome: all
256 for a one-byte `x`. For a wider one `kuna_bitswitch.rs (breakpoints)`
reduces each compare to an affine map of `x` (an extension of `x` plus a
constant, at some width) against a constant, whose outcome can change only where
the map reaches the constant, its neighbours or a wrap point, and each shift to
the window of values whose amount is below 64, where the 6-bit mask and a byte
truncation change nothing. Those values, the windows and `x`'s own wrap points
are evaluated; a value outside a window that reaches its shift refuses the
tree, because there the shift repeats every 64 values, and every other value
goes where the evaluated value below it goes. The default is where the values
no test singles out go (for a byte, where most values go), and every value sent
elsewhere is a label of the body it reaches, at most 64 and none with the
selector's sign bit set. The labels are read off the tree rather than the mask,
so the equality and range tests of a binary-search tree whose leaf is a bit
test fold into the same switch.

A case body or default that code before the switch also jumps to stays a case.
openssh's `channel_still_open` continues its loop when `c == NULL` through the
block its switch's `continue` arms reach; the structurer leaves a case with a
predecessor outside the switch to the exit rule (chapter 08, continue cases),
so the null test prints in front of the switch as `if (!c) continue;`, and the
fold-entry check there keeps any fold that would move that jump from printing.
The re-roll refused such a tree while the structurer dropped the jump instead;
admitting it matched 10 more functions of the decbench unoptimized corpus
(`channel_still_open` and three others of its kind in `ssh` and `sshd`).

The record installs straight to its bodies
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_block.rs (Funcdata::kuna_install_lowered_switch)`),
where two out-edges suffice (one shared body and the default), the head
compare's operand is followed back through the subtraction of the minimum
(`kuna_loweredswitchvalue.rs (head_compare_operand_through_offset)`, which also
follows copies and passes x86-64's extension of a 32-bit write into its
register), so the switch reads `x` and its labels are the case values. The
bit test leaves the mask and the shift in `RDX` and `RCX`, which can return a
second value or pass a third and fourth argument, so the raw value check
(`kuna_loweredswitchexact.rs (raw_install_keeps_values_as_seen)`) takes a
return to read only what the detection graph saw the function return, and a
call to take a register only when it is among the first `n` parameter
registers of its class in the prototype model, `n` the arguments the call
passed on the detection graph; it also follows a value byte by byte, since
`mov eax,...` writes the low half of `RAX` before extending into the rest.
After the rewiring `kuna_bitswitch.rs (prune_condition)` deletes the head's ops
that computed only the replaced branch, the `seta dl ; test dl,dl` an
unoptimizing gcc materializes for the range check and what reads it, when
nothing reads what they wrote; left in place, `DL` became a ninth byte of the
returned value and a third argument of the calls after the switch.

The raw value check reads every call of the raw p-code, and a call the
detection graph no longer has, one simplification found unreachable, takes
every parameter register. gnulib's `__strftime_internal`, behind `date`, `ls`,
`du`, `find`, `tar` and a dozen more programs of the corpus, re-rolls the flag
loop of its directives, and the shift amount left in `RCX` reaches a `fputc`
the simplified graph dropped, so the install declines. Its restart computed the
first pass again, on the program's largest function: 6.8% of gcc -O0 `tar`'s
instructions. So when detection records a function's only switch, a bit test,
on a pass that dropped a call and requested no other restart, the driver
decides the install first
(`decompiler/crates/kuna-decomp/src/p2_lift/kuna_installprobe.rs (declines)`):
it lifts the function again on the side, as a nested drive that publishes
nothing, on the function's override, with its prototype cleared as the restart
clears it and the same seeds, runs the decompile root to a start break on the
install, and installs the record there with the install's own code
(`kuna_loweredswitch.rs (install_records)`). When that declines, the function
keeps the pass it has, which is what the restart printed; otherwise it
restarts as before. The side lift matches the restart's p-code at the install
slot but for the call-spec ids its annotations count from, on every bit-test
record of the decbench unoptimized corpus. There exactly the 16 copies of
`__strftime_internal` are decided this way, all declined, and no switch that
installs pays for a side lift.

A declined or withdrawn record renders as `option loweredswitch on` renders
it, and no other cascade stands in for it. The keep pass judges the latest
record first and counts a switch's own goto block once, as its arms
(below). `option loweredswitch on` keeps the
bit tests everywhere. In optimized code gcc also makes bit tests of `||`
chains and character-class tests; forced on there, the re-roll matched 4 more
functions on the decbench O2 corpus while changing 212, 180 of them only
through the `int` a re-rolled callee's selector gives its callers' parameters,
so optimized functions keep their bit tests. On the unoptimized corpus it
matches 42 more functions and loses none.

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

A bit-test switch is recorded beside a switch already installed, so a function
can hold two records. The latest is judged first and a withdrawal ends the
pass, so the bit test goes without taking the earlier switch with it. The
census leaves out a switch's own goto block: its edges are the switch's arms,
which print once, as arms (an arm that really jumps is counted as the switch's
`goto` case). Counted there too, every `case ...: break;` arm read as one more
`goto`, and a correct switch printed as its compare tree instead: openssh's
`mac_init`, or a loop whose `if (p == NULL) continue;` stands in front of a
switch whose arms continue, return or do not return. Counting the arms once
matched 8 more functions of the decbench unoptimized
corpus and 4 more of the optimized one, lost none, and added no printed `goto`
to any of the 116 functions it changed.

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

Neither match applies at an address in `Architecture::returning_names`, where the
analysis saw the listed function return ([01](01-program-prep.md) §1.7, *A name
against its body*).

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
(is_stub_body)`): where its symbol states a size, those bytes, every one of
them mapped, decode as exactly one unconditional return or unconditional jump
with no control transfer before it; where it states none (a hand-written or
patched-in stub whose `FUNC` symbol has size 0), its first instruction, every
byte mapped, is an unconditional return, so nothing else runs from the entry
whatever follows it. An unsized entry whose first instruction jumps does not
qualify: without a size the jump may lead into the function's own body. And
the call is the last instruction of the sized function symbol holding it
(`kuna_noreturn_externmatch.rs (call_ends_function)`): its fall-through is at
or past that symbol's end, so the compiler emitted nothing after it. Both
lookups clear the ISA bit a Thumb or MIPS16 function symbol's address carries,
so a sized Thumb stub is judged by its size and a Thumb caller ends where its
symbol does. The last condition is what makes the
rule safe. A one-instruction body is exactly what a compiler emits for an
empty function or for a tail call to a returning one, so name and body alone
would read a `hooks__pthread_exit(){}` or a `report__assert_fail` that jumps to
a logger as no-return and drop the live code after every call to it; with live
code after the call inside the caller, the call keeps its fall-through. A
callee that has no body in the image or no function symbol (an import, a
label without a function type), a body that runs on past its first
instruction, or an instruction that runs past the mapped bytes is judged by
the three sources above alone. So is a stub whose return also switches the
ISA mode (`bx lr`, MIPS `jr ra`): the mode-switch user op before the return
counts as a transfer, and only a plain return (`mov pc,lr`) is taken. Because the decision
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

### SH-4 vector lanes

`fipr` pairs corresponding lanes of two vectors and writes the fourth lane of
the destination. `ftrv` multiplies each matrix row by the same four input
lanes before replacing all four outputs. `SuperH4.sinc` addresses `fr0` through
`fr3` at offsets 0, 4, 8, 12 within `fv0` on big-endian SH-4, but 4, 0, 12, 8
on little-endian SH-4 because each double has its halves reversed. The same
layout applies to the other three vectors. The matrix registers `xf0` through
`xf15` are addressed by name. See `kuna-sh4-vector-le.xml` and
`kuna-sh4-vector-be.xml`.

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

### NDS32 EX9.IT tables

The `ex9` language variants use the same 32-bit rows for words in the stream
and words from the instruction table. Set `ex9_known` and `ex9_base` where the
base is known and fixed. An indexed jump takes bits 31 to 25 from the address
of the two-byte instruction, bits 24 to 1 from the entry and a zero low bit.
A call saves the address after the two-byte instruction, not after the entry.
An unavailable or 16-bit entry stays opaque. See `tests/stages/kuna-nds32-ex9.xml`
and the NDS32 example in `docs/sleigh-specs.md`.

### AndeStar V5 EXEC.IT tables

`exec.it` and `nexec.it` execute the 32-bit word at `(uitb.ADDR + index) << 2`
as if it stood at the site, two bytes long. The rows in
`specs/Ghidra/Processors/RISCV/data/languages/andestar_v5.exectable.sinc` read that
word with `fetch` into the `xtword` context bits and decode it in the `xinsn`
subtable. They apply only when the processor spec sets `xtable=1` and `uitb`, because
the table address is known only to the program. With `xtable=0`, the default, the three
rows in `andestar_v5.instr.sinc` still jump to the `ExecTable` overlay.

PC-relative results use the address of the site and links use the site plus 2.
A table `jal` is **not** PC-relative: its target is `PC[31:21]` joined with the
21 low bits held in the word. A missing entry, or a word with no row, is `unimpl`.
Covered by `kuna-sleigh/tests/andes_instruction_table.rs`, which compares each
form with the ordinary decoding of the same word at the same address.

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

### RISC-V instructions that name one register twice (#2463)

`c.jalr rs1` writes the return address to `ra` and jumps to `rs1`; `fscsr`,
`fsflags` and `fsrm` with `rd, rs1` write the old CSR value to `rd` and `rs1` to
the CSR. Each reads its source before it writes, so `c.jalr ra` calls the
pointer that was in `ra`, and `fsrm a5,a5` swaps `a5` with the rounding mode.
A constructor for the case of equal registers copies the source first. The
constructors for different registers keep their p-code, which writes the
destination first. The uncompressed `jalr` computes its target before it writes
`rd`. No option gates this.

### PowerPC indexed loads and stores (kuna #2464)

`lhbrx` and `lwbrx` reverse the bytes relative to the language's byte order: the
byte at the address is the least significant one on a big-endian language and
the most significant one on a little-endian language. In the ISA languages
(`ppc_isa.sinc`), `lbarx`, `lharx` and the cache-inhibited `lbzcix`, `lhzcix`,
`lwzcix`, `ldcix`, `stbcix`, `sthcix`, `stwcix` and `stdcix` access the number of
bytes in their mnemonic. A load zero-extends, a store writes the low bytes of
`rS`, `rA` keeps its value, and an `rA` field of 0 means a base of 0, not `r0`.
Exercised by `tests/stages/kuna-ppc-byte-reverse-le.xml`,
`tests/stages/kuna-ppc-indexed-access.xml` and
`kuna-sleigh/tests/ppc_indexed_load_store.rs`.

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

The x86 element extracts `VPEXTRB`, `VPEXTRW`, `VPEXTRD` and `VPEXTRQ` lift
alike in their VEX and EVEX encodings, as the SSE forms already did. The
`0F3A 14`, `15` and `16` encodings name the vector in `ModRM.reg` and the
general register or memory destination in `ModRM.r/m`; only the `0F C5` word
extract names its general register in `ModRM.reg`. The element index is the
immediate's low four bits for a byte, three for a word, two for a doubleword
and one for a quadword, and the remaining bits are ignored. The lift shifts
the 128-bit source right by the index times the element width and writes the
low element, zero-extended, to a register destination; in 64-bit mode a
32-bit destination clears the upper half of its 64-bit register. A memory
destination receives exactly the element; in the EVEX encoding an 8-bit
displacement is scaled by the element size (Tuple1 Scalar), not by 16. None of
these is a user-op.
`EXTRACTPS` is still one in every encoding. Exercised by
`tests/stages/kuna-x86-vector-extract.xml`.

An EVEX memory operand with an 8-bit displacement scales it by the size N
that the instruction's tuple type gives (Intel SDM Vol. 2A, 2.7.5,
"Compressed Displacement"); each constructor names its type in its
`evexD8Type`/`evexTType` context assignment. The element inserts, extracts
and broadcasts from memory use the operand's own size. `VPINSRB` and
`VPBROADCASTB` scale by 1, `VPINSRW` and `VPBROADCASTW` by 2, and
`VEXTRACTPS` by 4 whatever its `EVEX.W`. The 32x2 broadcasts scale by 8, the
32x4 and 64x2 broadcasts, inserts and extracts by 16, and the 32x8 and 64x4
ones by 32. Exercised by `tests/stages/kuna-x86-evex-tuple-disp8.xml`.

The VEX encodings of `VPEXTRB`, `VPEXTRW`, `VPINSRB` and `VPINSRW` ignore
VEX.W, as the CPU does, so a W1 spelling decodes as its W0 twin. `VPEXTRD`
and `VPINSRD` need W0 in 64-bit mode, where W1 selects `VPEXTRQ` and
`VPINSRQ`. Outside 64-bit mode their VEX and EVEX encodings ignore W, and the
EVEX memory forms scale an 8-bit displacement by 4 for either W. Exercised by
`tests/stages/kuna-x86-vex-w-ignored.xml` and
`tests/stages/kuna-x86-vex-w-ignored-32.xml`.

The AVX512-FP16 forms scale an 8-bit displacement by their own element size.
A packed form broadcasts a 16-bit element, so it scales by 2 under EVEX.b and by
its Full, Half or Quarter vector size without it. A scalar form scales by the
size it reads: 2, or 4 or 8 for the complex and wider-type scalars and for a GPR
source. `VPCOMPRESSB/W` and `VPEXPANDB/W` scale by their element size, 1 or 2.
`VPMOVSX/ZX` `BD` and `WQ` scale by a quarter of the vector length, and `BQ` by
an eighth. `VCVT(T)SS2(U)SI` scales by 4 for either W.

The VEX and EVEX forms whose W selects a 64-bit general register follow the same
rule as `VPEXTRD`: W1 picks the 64-bit form only in 64-bit mode, and outside it
W1 decodes as the W0 twin. These are BMI1, BMI2, `KMOVD`, `VMOVD`,
`VCVT(T)SS/SD/SH2(U)SI`, `VCVT(U)SI2SS/SD/SH` and `VPBROADCASTD` from a GPR. The
EVEX forms with a dword GPR or memory operand scale an 8-bit displacement by 4
there. The `BLSI`, `BLSMSK`, `BLSR` and `MULX` destinations in VEX.vvvv decode
under 32-bit addressing too, that is in compat32 or after an address-size prefix.
Exercised by `tests/stages/kuna-x86-evex-fp16-disp8.xml`,
`tests/stages/kuna-x86-w-ignored-gpr-32.xml` and
`tests/stages/kuna-x86-w-ignored-gpr-compat32.xml`.

The EVEX `VPBROADCASTB`, `VPBROADCASTW`, `VPBROADCASTD` and `VPBROADCASTQ` forms
in 66.0F38 7A, 7B and 7C read a general register named by ModRM.rm, and the
broadcast takes that register as its source operand. Only mod=3 encodes them,
and B and W require W0. The memory spellings and W1 B and W raise #UD and do not
decode. The 256-bit byte merge mask `YmmOpMask8` covers all 32 lanes, so a masked
byte operation on a YMM register keeps lanes 30 and 31 when their mask bits are
clear. Exercised by `tests/stages/kuna-x86-evex-gpr-broadcast.xml`.

Outside 64-bit mode, in x86-32 and in x86-64 compatibility mode, a VEX or EVEX
prefix cannot name registers 8 to 31. The CPU ignores VEX.B, EVEX.B and EVEX.R'
and uses only the low three bits of a vvvv register and of an is4 register in
imm8[7:4]. The 32-bit prefix constructors therefore leave `rexBprefix` and
`evexRp` clear and keep three bits of vvvv, and `XmmIs4`/`YmmIs4` read imm8[6:4].
VEX.R/X and EVEX.R/X must be 1 there, because clear bits make the bytes LES, LDS
or BOUND. EVEX.V'=0 is #UD outside 64-bit mode, so the 32-bit EVEX prefix
requires V'=1. An instruction that does not use vvvv still raises #UD when vvvv
is not 1111b; kuna does not check that in any mode. Exercised by
`tests/stages/kuna-x86-high-bits-ignored-32.xml` and
`tests/stages/kuna-x86-high-bits-ignored-compat32.xml`.

An EVEX store under an opmask changes only the elements whose mask bit is set.
The 0x7F `VMOVDQA32/64` and `VMOVDQU8/16/32/64` stores split into register and
memory forms like `VMOVUPS`. The register form merges or zeroes through the mask
and clears the bits above the vector length. The memory form is modelled as a
read-modify-write of the whole vector: it reads the old memory and writes it
back with the selected elements replaced, so a masked-off element appears as a
rewrite of its old value. The CPU does not access masked-off elements and does
not fault on them, which the lift does not model. The merge is one AND/OR of the
whole vector through a mask that widens each opmask bit to its element, a few
multiplies and masks per qword (the `StoreMask` tables in `avx512.sinc`), so a
64-byte byte store prints as eight mask lines and one merge rather than 64
per-byte merges. Without a mask the memory form lifts as a plain store of the
whole vector. The EVEX `VMOVSD` 0x11 memory form stores its source only when
mask bit 0 is set or there is no mask, as a branch, and its register form
writes ModRM.rm.
`VPBLENDMB/W/D/Q` and `VBLENDMPS/PD` take masked-off lanes from their first
source (vvvv), not from the destination. The 512-bit register forms of `VMOVUPS`
and `VMOVUPD` 0x11 require mod=3, so they no longer resolve to the 128-bit
constructor, which also matches L'L=10 because `VEX_L128` tests only EVEX.L.
Exercised by `tests/stages/kuna-x86-evex-masked-store-blend.xml`.

A gather, scatter or gather prefetch addresses memory through a vector of
indices (VSIB): ModRM.rm is 100, and SIB.index names a vector register, with
VEX.X or EVEX.X as bit 3 and EVEX.V' as bit 4. A dword index with qword elements
uses the register half the data width (XMM for YMM data, YMM for ZMM data), and
a qword index with dword elements the register twice the data width. The VSIB
operand exports `zext(base) + sext(disp) + index * scale` over the whole index
register (a displacement without a base zero-extends), the expression the
scalar address tables use, plus the segment base under an FS or GS override. It names the registers and the scale a gather reads
but is not a per-element address. Every gather passes it to its user-op, and the
operand prints the element size (`dword ptr` or `qword ptr`), as objdump does. An EVEX gather merges its result into the destination under one
opmask bit per data element, so `VGATHERQPS` merges by dword. A gather of two
dwords into an XMM register (`VGATHERQPS` and `VPGATHERQD` with a 128-bit index)
zeroes the destination above them. On completion an EVEX gather or scatter
clears its opmask, and a VEX gather clears its whole mask register. A qword
index needs no 64-bit mode, so every qword-index form decodes in x86-32 and in
compatibility mode. A form without a SIB byte raises #UD and does not decode. A
gather, scatter or prefetch with k0, a gather or scatter with {z}, and a gather
that names one register twice among its destination, index and mask, also raise
#UD but still decode.
Exercised by
`tests/stages/kuna-x86-vsib-index.xml`,
`tests/stages/kuna-x86-vsib-index-32.xml` and
`tests/stages/kuna-x86-vsib-index-compat32.xml`.

A scatter (`VPSCATTERDD/DQ/QD/QQ`, `VSCATTERDPS/DPD/QPS/QPD`) lifts as a loop
over its elements. The loop stores each element its opmask selects, in element
order, at `((base + disp + index * scale) & wrap) + segment base` for that
element's index. The `vsibIdxX/Y/Z`, `vsibScale`, `vsibBase` and `vsibWrap`
tables in `ia.sinc` supply the terms. A dword index is sign-extended, and a sum
wraps to the address size before an FS or GS base is added, so a 32-bit address
zero-extends. An 8-bit displacement uses the N that its VSIB operand set, because
reading `evexDisp8N` a second time can change N. Elements whose addresses are
equal or overlap are stored lowest first, so memory ends as the CPU leaves it.
The lift writes only the selected elements, never the whole vector. It assumes
that no element faults. On a fault the CPU has completed the elements below the
faulting one and cleared their mask bits, which p-code does not express, so the
lift clears the whole opmask on completion. Exercised by
`tests/stages/kuna-x86-evex-scatter-store.xml`.

A compress (`VPCOMPRESSB/W/D/Q`, `VCOMPRESSPS/PD`) packs the elements its opmask
selects, in element order, into the low elements of its destination. The
register form keeps the destination's elements above the packed ones, or zeroes
them under {z}, and clears the bits above the vector length. It lifts as a loop
over the source elements (the `XmmCompressNN`, `YmmCompressNN` and
`ZmmCompressNN` tables in `avx512.sinc`), so it prints as a `while` loop. The
memory form is a loop that stores each selected element to the next element of
memory and writes nothing else. It takes its address from the `m128addr`,
`m256addr` and `m512addr` tables in `ia.sinc`, which print like `m128`, `m256`
and `m512` and export the operand's address. The 512-bit `VPCOMPRESSD/Q`
register forms require mod=3 and name ZMM registers. A compress with {z} and no
opmask, or with {z} and a memory destination, raises #UD but still decodes. The
VEX.128 `VCVTPS2PH` writes its four halves to the low qword. A register
destination is zeroed above it, and a memory destination receives the qword.
The EVEX 256-bit register form writes all eight halves of its XMM destination.
Exercised by `tests/stages/kuna-x86-evex-compress-cvtps2ph.xml`.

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

## MIPS floating-point condition codes

Before release 6 a MIPS floating-point compare writes one of eight condition
codes and `bc1f`/`bc1t`, their likely forms, `movf` and `movt` read one.
Condition code 0 is bit 23 of the FCSR and code n (1 to 7) is bit 24+n.
`specs/Ghidra/Processors/MIPS/data/languages/mipsfloat.sinc` and, for
microMIPS, `mipsmicro.sinc` build the bit number from the instruction's field:
a compare clears and sets only that bit, and a reader tests only that bit, so
compares on different codes stay independent. A paired-single instruction uses
code n for the lower half and n+1 for the upper half; its compares and moves
are ordinary p-code on the two halves, and `movn.PS`/`movz.PS` test the general
register they name.

A reader of a nonzero code masks the FCSR and compares with zero rather than
shifting. The shifted form of code 7 is a test of bit 31, which simplification
turns into a sign test, and the shifted forms of the others survive into the C
when the FCSR stays live. The masked form prints the comparison for every code,
as code 0 does.

The predicates that are true for a NaN have no NaN test. "Unordered or less" is
`!(ft <= fs)`, "unordered or less or equal" is `!(ft < fs)`, and "unordered or
equal" is `!(fs < ft || ft < fs)`. The equivalent `fs < ft || nan(fs) ||
nan(ft)` loses its NaN case to `nanignore` (chapter 03) while the flag is packed
into the FCSR, which printed `c.ueq` as `==`. Release 6 `cmp.ueq`, `cmp.ne` and
their signalling forms use the same expressions. A NaN test is then always an
instruction the program contains, such as `c.un`, and `nanignore compare` keeps
it on MIPS (chapter 03).

On a 64-bit processor `clz` and `clo` count the low 32 bits of the register and
sign-extend the count, and `drotrv` by s ORs the value shifted right by s with
the value shifted left by 64-s.
`decompiler/crates/kuna-sleigh/tests/mips_fp_condition.rs` executes these
instructions on both byte orders and in both encodings, and
`tests/stages/kuna-mips-fp-condition-codes.xml` checks the C.

## CIP-51 external data

The CIP-51 reads and writes external data through `MOVX` in the `EXTMEM` space,
as the 8051 does, and its compiler spec (`keil-cx51.cspec`) lists that space
as global. Without it every `MOVX` store looked dead at the function's return
and was removed.

## Octeon integer targets

Explicit BE Octeon/Plus/II/III language variants share the MIPS core while replacing the four CP2 load/store opcode meanings with bit-test branches. Their conditions are sampled before delay-slot execution. Integer extension arithmetic, comparisons, population counts and bitfield operations use ordinary p-code; II/III additionally expose indexed loads with exact width and signedness. Generic MIPS retains its opcode meanings and SPECIAL2 fallback; Octeon has no wildcard SPECIAL2 success.

On the four Octeon profiles, CP0 register 14 selector 0 is EPC and register
30 selector 0 is ErrorEPC. Both hold 64-bit exception addresses on N32 and
N64. Both `mtc0` and `dmtc0` write the full GPR to either saved PC.
A `dmfc0` reads all 64 bits and a `mfc0` sign-extends the low word.
The profiles mark both saved PCs and Status volatile so successive writes
and changes across calls remain observable. Both write widths mask Status to
its implemented word fields. On II and III, Config1 controls the optional
floating-point and coprocessor 2 bits.
The register forms of `di` and `ei` use one Status sample for the returned
value and the interrupt-enable change. On `eret`, the sampled Status selects
ErrorEPC and clears ERL if ERL was set. Otherwise the instruction samples EPC
and clears EXL.
Octeon III also accepts `eretnc` with the same return-address selection.

The four profiles share
`specs/Ghidra/Processors/MIPS/data/languages/octeonSystem.sinc`.
DEPC (24,0) follows the same width rules as EPC. `deret` samples DEPC,
clears Debug.DM and Debug.IEXI and returns without a delay slot. The execution hazard
barrier `octeon_ehb()` remains visible after CP0 writes. Only the
zero-argument, output-free operation without a compiler fixup preserves
known registers in the bounded return-prefix evaluation. An unknown user
operation still ends the proof.

System transfers use the following successful-access contracts. The
processor specification marks the affected registers volatile so repeated
observations and writes remain distinct.

* Each selected root register occupies one 64-bit slot. MFC0 samples the
  slot once and sign-extends the low word. DMFC0 samples the whole slot.
  Reads into zero still sample the register. A slot describes storage in
  the lifter. It does not guarantee that a doubleword transfer to a word
  register is valid on hardware.
* MTC0 and DMTC0 save the full GPR in DESAVE (31,0) and, on II and III,
  UserLocal (4,2). RDHWR 29 reads UserLocal on those profiles. This assumes
  the register is present and access is enabled. A write to EBase (15,1)
  updates bits 29 through 12, keeps the low ten CPU-number bits and fixes
  the segment to the sign-extended kernel base. This models the standard
  layout with Status.BEV set for a base change.
* Writes to Random, BadVAddr, PRId, Config1, Config3 and the III BadInstr
  registers emit `octeon_cp0_readonly_write(rd, sel, value)` without reading
  or assigning the destination. This records the attempt without deciding
  whether the implementation takes an exception.
* For other controls, `octeon_cp0_write(rd, sel, value)` returns the value
  the implementation accepts. The hardware model owns field masks, watch
  acknowledgements, counter progression, interrupts and cache state.
  Status, saved PCs, kernel scratch, EntryHi and CVMMemCtl keep their
  dedicated write rules.
* Selects 6 and 7 of register 9 are CVMCount and CVMCtl. Hardware register
  31 samples the same CVMCount as CP0. Selects 6 and 7 of register 11 are
  PowThrottle and CVMMemCtl. Register availability depends on the part.
  The dedicated EntryHi and CVMMemCtl writes expose changes to memory
  visibility.
* TLBP probes EntryHi and writes Index. TLBR samples Index once for
  EntryHi, both EntryLo values and PageMask. TLBWI passes those four
  values with Index and TLBWR passes them with Random. The TLB is external
  state. WAIT keeps its 19-bit code. CACHE, PREF and SYNCI pass the full
  effective address, with signed displacement and a literal zero base
  when selected. The cache and prefetch operations also carry their
  five-bit selector. Chapter 3 describes their memory guards.
* Only DMFC2 and DMTC2 use CP2 transfer ports. Each passes an unsigned
  16-bit selector and transfers 64 bits. A command can consume a value
  or produce a result independently of an earlier write. Reading into
  zero still consumes a result. Generic CP2 word, control, branch and
  function forms are unavailable on these profiles.
* On III, guest CP0 operations address an independent bank by register and
  select. The guest TLB operation carries its function field, including
  TLBGP at function 16 in place of the obsolete RFE. HYPCALL carries
  its ten-bit code. Guest state, privilege checks, exception delivery,
  CP2 computations and device completion require an external model.
  The instruction contracts describe successful execution only.

The table lists root CP0 selectors as `register.select`. Each column
adds to the preceding profiles. Unlisted pairs keep the generic MIPS
transfer, even where MIPS already supplies a name. Availability of each
optional register depends on the processor. In particular, keeping the
existing PowThrottle port on earlier profiles does not assert its presence.

| Register group | Octeon and Plus | II adds | III adds |
| --- | --- | --- | --- |
| Address translation and hardware access | 0–7 select 0, 5.1, 10.0, 20.0 | 4.2 | |
| Exceptions, identity and interrupts | 8.0, 12.0–2, 13.0, 14.0, 15.0–1, 30.0 | | 8.1–2 |
| Count, compare and implementation controls | 9.0, 9.6–7, 11.0, 11.6–7 | | 22.2 |
| Configuration and root VM controls | 16.0–3 | 16.4 | 10.5, 12.6–7, 16.5–7 |
| Watchpoints, debug and scratch | 18.0–1, 19.0–1, 22.0, 23.0, 24.0, 31.0 | 23.6, 31.2–4 | 31.5 |
| Performance controls and counters | 25.0–3 | | 25.4–7 |
| Cache error, tag and data ports | 27.0–1, 28.0–3, 29.1–3 | | 26.0, 27.2, 28.4 |

With `returnbranch` on, the bounded straight-line entry prefix may supply
one or both saved PCs. The flow follower compares the single architectural
sample with each candidate that maps to a complete local instruction. An
unknown ERL can still select a known address. A canonical sign-extended N32
PC uses its low word for lookup and its original value for comparison. A
saved PC of zero can name code in an image based at zero. Targets require
a decodable entry block through its first transfer, including its delay
slot. The probe is bounded to 64 instructions and 256 p-code operations.
Each byte must be supplied by an executable load segment when the image
has one. Allocated sections covering a byte must also permit execution. Decoder padding and
zero-filled segment tails cannot supply an instruction.
Outside a declared extent the ordinary singleton-jump distance limit and
function boundaries apply. Other sampled values keep their indirect transfer,
including when a later entry to the instruction bypasses the prefix.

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

## x86 stack probes of a run-time size

The x86 `_chkstk` and `_alloca_probe_16` lower ESP by EAX, and the compiler
specification's `alloca_probe` call-fixup says so. Where a prologue calls one after
`mov eax,0x2004`, the fixup gives the frame its size. `_alloca` calls the same
function with a computed size. ESP is then unknown to the end of the function, and
every argument pushed after it prints as a store through a pointer. For a probe
`crtnames` (chapter [01](01-program-prep.md)) named, or a jump thunk to one, the
flow follower therefore asks
`decompiler/crates/kuna-decomp/src/p2_lift/kuna_stackprobecall.rs (size_is_constant)`
whether the straight-line code before the call sets EAX to a constant: at most 32
p-code operations back, stopping at a call, a branch or a partial write. If it does
not, the call keeps the prototype `void (unsigned int size)` with the size in EAX
and pops its return address alone, so the frame keeps its offsets and the size is
printed. A probe a symbol names takes the fixup at every call.
