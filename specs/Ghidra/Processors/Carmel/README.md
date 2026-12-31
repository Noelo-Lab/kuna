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

The constructors cover issue boundaries, NOP, literal
moves to address registers, accumulators and their halves, register
moves into accumulators and halves, `inc` and `dec` into an accumulator
half, arithmetic, comparisons, shifts, stack operations, full DATA
moves, relative and absolute jumps and calls, and returns. A full comparison can read
a DATA word, or a long beside a whole accumulator. A literal store uses a
pointer without a displacement. Full DATA word loads, comparisons, unary
operations, narrow accumulator moves and literal stores accept `ifexe`.
A number in braces is
the encoded number of delay issues. A relative jump or call runs up to
three, an absolute one or a return up to five. A conditional jump samples
flags before its partner writes and runs up to two slots on either path.
A conditional call stores its link on both paths. It and a conditional
return adjust `sp` on the taken path after the slots. A conditional
return takes up to six slots. Pin conditions have no p-code.

`iret` takes the link and advances the stack as `return` does. When
`insideException` is set (handlers for vectors 1 to 3), it clears that
latch and leaves the interrupt mask alone. Otherwise it clears the mask.
A false conditional `iret` changes neither. The conditional form's mask
and latch behavior is inferred. An unconditional `iret` without slots
has five measured empty clocks. Filled-slot timing is inferred from
`return`. The model clears the latch or mask after the slots; the order
against `disi`, `eni`, `push(pstatus)` and `pop(pstatus)` in a slot is
unmeasured.

External interrupt entry and the end signal to the controller are not
modeled. Set `insideException` on entry to a handler for vectors 1 to 3:
its zero initial value in C would cause the return to clear the mask.
An ordinary C return cannot end an interrupt, and `_enable()` can open
interrupts before the handler returns.

`trace(c)` shifts such a condition into `btr1` on the left or `btr2` on the
right. It sees the flags of the issue before, and a false `ifexe` stops it.
Two traces in one issue share the condition whose code is the AND of both
codes, so `trace(neq2) || trace(neq1)` records `neq1` twice. A trace of a pin
or beside a conditional transfer, a guard on one of two traces and an `ifexe`
before `ce1 = ...` have a mnemonic only. See
`tests/stages/kuna-carmel-trace-condition.xml`.

A call at word `0x100` with `{1}` saves word `0x104` even when the slot
at `0x102` is only three bytes. Word `0x103` still decodes on direct entry.
See `tests/stages/kuna-carmel-call.xml`.

`goabs(x)` and `callabs(x)` go to the CODE word in the low 24 bits of a
long. An accumulator written by the preceding issue still supplies its
old value. A full word always jumps through `a0`, even if it names
another accumulator, so `goabs(a2)` in a listing can be such a word. In
`a1 = 8 || goabs(a1)` the jump uses the old `a1`. An `ifexe` in full mode
stops the jump and the step of its pointer; the other modes do not. An
`ifexe` before `callabs` has no p-code. See
`tests/stages/kuna-carmel-absolute.xml`.

A block takes its count from a constant, an accumulator half, `r` or
`rn`. A full word reaches a farther end and can also count from DATA, as
in `repeat (*r1++) block`, or from a pointer that it steps, as in
`repeat (r1++) block`. Counting with the pointer itself is inferred.
The lift accepts all three slot bits, including counts above the four
specified for a register count. See `tests/stages/kuna-carmel-block-count.xml`.
Decode the block opener before its final pair. The lift does not
recover a loop entered in the middle with preloaded loop registers.
It rejects a transfer in the final pair, including a block end that would
branch out of a filled slot. A register or DATA count reaches fetch only
on the sixth issue, including the filled slots. A five-issue block runs
once and keeps the count. A sequential pair takes two issues, not one.
See `tests/stages/kuna-carmel-loop-fetch.xml`. A nested one-issue, one-pass
block changes the next outer restart to the inner body, as on silicon.

`continue 0x78 {1}` ends a pass early. With passes left it counts one and
goes to the start of the block. Otherwise it clears the count, leaves the
block and goes to `0x78`. Without an active block it only jumps. Its slots
see the new count and level, and it takes as long as `goto`. An `ifexe` in
full mode stops it: nothing is counted, the slots still run and no clock is
lost. In the other modes it goes even if the condition is false.
Neither exit has p-code beside a pop of `lc`, `lsa`, `lea` or
`pstatus`, nor has `continue` in the last pair of a block or in a slot.
A `continue` one to three issues after a pop of `lc`, `lsa` or `pstatus`
stops at `loopStateError` rather than trusting a value still in flight.
The same applies to a count from a register or DATA, but not a literal. See `tests/stages/kuna-carmel-continue.xml`.
`if (c) break` jumps and waits like a conditional `goto` and closes one level
if it jumps. The count stays in `lc` if no other block is open. Its slots
still see the block that closes, which follows from the stages and has not
been measured. An `ifexe` before it has no p-code. Both words have a 48-bit
form with a farther target. See `tests/stages/kuna-carmel-break.xml`.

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

`a0 = (unsigned)*(r1+=rn1)` fills the upper 24 bits with zeros, and so
does a move from `rl`, `rm`, `rf`, `minmax` or `intbase`. A literal such
as `rm2 = (unsigned)0x79` applies to pointer steps from the next issue.
`clr(a0), clrr(a3)` writes 0 and 0x8000 without changing flags, and
`clr(btr)` clears the register of its own side. The other side still
reads the old values. Two sides can clear different accumulators. These
words accept `ifexe`: a false condition stops the writes to accumulators
and `btr` in every mode, but a pointer step or a literal only in full
mode. Two writes to one accumulator, or two clears with `ifexe` on either,
have no p-code. See `tests/stages/kuna-carmel-moveu-clear.xml`.

A full comparison takes two words, or an accumulator beside another
accumulator or a long. Both words can come from DATA: in
`cmp(*r0++,*(r5+0x1))` they are read before `r0` steps, and the first
displacement is the low byte. A word can also be `rm`, `rl`, `rf`,
`minmax`, `ecfg`, `fftv` or `pacfg` where the two operands use different
register ports. The age of `est`, `ccfg`, `ctbl` and the loop and
interrupt registers in a comparison is not known, so those are named but
have no p-code. See `tests/stages/kuna-carmel-compare-full.xml`.

A narrow comparison can take two words of DATA, a register and a word,
or an accumulator and a long word, in either order. In
`cmp(a0l,*r0++) || cmp(a0h,*r0++)` the right side reads the next word.
Two pointers may step, but a long word takes both address units of its
bank. An indexed first word beside a register, as in `0x2096ee`, has a
decoding but not the result it names. It stays a `.word`. See
`tests/stages/kuna-carmel-cmpmem.xml`. All the others accept `ifexe`: a
false condition keeps the flags, and only full mode stops the steps too. See
`tests/stages/kuna-carmel-cmpif.xml`.

In `a0 += *r0++ * *r4++ || a1 += *r0++ * *r4++` the right side reads
the next word of each vector, and both pointers advance by two. A window
corrects that combined step once, after both reads. The left factor stays
in the `x` of its side. A product whose two factors use one pointer steps
it in the same order. See `tests/stages/kuna-carmel-macmem.xml`.

A narrow product can also go to DATA: `*(long*)r0 = *r4 * *r6++` stores
32 bits, `round(*r1 = x * *r5)` a word. In `round(rmw1 = *r1++ * *r4)`
the result replaces the word of the first factor, in `rmw2` that of the
second. `ecfg.ALIM` and `ecfg.S` limit a stored product of two signed
factors; `ecfg.SR1` halves any, and rounds a word one bit higher. With
`ifexe` a false result condition stops the result and the flags, but not
the read, the step or `x`. Only full mode stops those, and a step of the
right side then starts at the old pointer. In `a0 = (unsigned)*r5 * x` the
product is zero, whatever `x` holds, and `x` then takes the word at `r5`.
Recorded pairs show a zero product for each mix with an unsigned factor,
and for `+=` with an unsigned first factor and signed `x`, beside `nop`.
The other unsigned mixes for `+=` and other partners are inferred.
With two signed factors, `-=`, rounding, `ifexe` or
a first factor that is not in DATA, `x` as the second factor has a listing
but no p-code, except in its own square. Nor have `op1` and `op2`. See
`tests/stages/kuna-carmel-mac-lanes.xml`.

In `a0 = add2(a0,a1) || a1 = sub2(a0,a1)` each half is a sum of its own,
without a carry between them, and the right side reads the old `a0`. The
high result keeps its bits above 31 in the guard byte. One operand can be
a long word of DATA, as in `*(long*)r0 = sub2(a5,a0)`. These words change
no flags and `ecfg.ALIM` and `ecfg.S` do not limit them, but `ecfg.SR1`
halves a stored result as one number. See
`tests/stages/kuna-carmel-halfpair.xml`.

A full word can have a long word in all three places, as in
`*(long*)(r5+=-0x11) = add2(*(long*)r3++,a0)`. Each long takes both
address units of its bank. `rmw`, `op3`, constants, words and other
registers have no known result there and stay a `.pair`. A fixed address
beside longs in both banks has a listing but no p-code. See
`tests/stages/kuna-carmel-fullpair.xml`.

`round(a1)` adds half a unit at bit 16. With `ecfg.R` ties go to the
even unit. For a store with SR1 the unit starts at bit 17 and the
result is halved. `lim(a1)` instead compares all 40 bits with the
signed long bounds. A store of either result reaches a load two
issues later. See `tests/stages/kuna-carmel-limits.xml`.

On a watched store, the FFT test sees the high word after ALIM and
SR1 but **before** `ecfg.S` clips it. A literal or popped `fftv` changes
the test from the next issue. A store of `lim` uses the limited word,
without another shift for SR1.

`update_sr1` moves the result of that test, FFTS, into `ecfg.SR1` and
clears it. The next store obeys the new SR1. A store directly in front is
too late: its FFTS is cleared but not copied, and two `update_sr1` in a row
both copy the old bit. Beside `setbit`, `clearbit` or `changebit` of `ecfg`
SR1 becomes 1, and beside `bankxchg(a2,est)` FFTS is 1 afterwards. A store
to DATA beside `update_sr1` has no p-code, nor has a word whose order with it
is not known, such as `pop(est)` or `testbit(ecfg,0)`. C does not carry FFTS
between functions. See `tests/stages/kuna-carmel-update-sr1.xml`.

`push(ecfg) || setbit(ecfg,2)` saves the word from before the change, in
either order, so a later `pop(ecfg)` restores the caller's mode. A push
in the next issue takes the new bit. For bits other than 2 the ordering
is inferred. A
`pop(ecfg)` beside a bit instruction on `ecfg` has no p-code. After `ifexe` the
bit still changes in static and dynamic mode; only full mode stops it. See
`tests/stages/kuna-carmel-saved-mode.xml`.

Both sides accept `ifexe` on `round` and `lim`. D1 admits the step,
EX the value and the flags. A full `round` can read a long and store
the result in DATA. `lim8` clips each signed half separately to 0..255
and stores the pair as a long. A word input to `round` or a word or
long input in DATA to `lim` is listed without p-code.

`extracts`, `extractz` and `insert` take a length and a position as two
literals, or from the low and high half of an accumulator, `ff12` or a
long in DATA. They use five bits of the length, so 32 names an empty
field. In `*r1++ = extractz(*r4, 0x8, 0x4)` the field moves from DATA to
DATA. An `insert` into DATA also reads the old word. As in a sum, the
first displacement is the low byte, and literals leave no room for one.
See `tests/stages/kuna-carmel-fields-full.xml`.

Only the left side can execute a narrow field operation, as in
`*r0++ = extractz(*(r1+=rn1), *(long*)r4)`. The control comes from an
accumulator, `ff12` or a long word in DATA. `rmw1 = extracts(*r0, a1)`
writes to the word it reads. In full mode, a failed condition can also
stop the step that a read on the right would have used. See
`tests/stages/kuna-carmel-field-lanes.xml`.

Shifts take operands from DATA: `a0 = *(long*)r2 << a4l`,
`*(r1+=rn1) = (unsigned)a2l << a0h`, and in a full word also
`a0l = a1l << *r2` or `*r1++ <<= 3`, which reads and writes at the old
pointer. A full word can combine them, as in `*r4++ = *r1++ << *r2`: all
operands read before the first step. If one pointer steps both for a read
and for a write, it becomes `0xffff`. A negative count shifts to the
right. A word takes bits 16 to 31 of a wide operand. A signed result obeys `ecfg.ALIM` everywhere, and
`ecfg.SR1` or `ecfg.S` on its way to memory; an unsigned one stays as it
is. Shifts accept `ifexe`. Only full mode stops the step of the pointer
too, so a conditional narrow shift that steps, or that reads an address
register, has p-code only beside `nop`.
See `tests/stages/kuna-carmel-shiftdata.xml`.

Narrow sums and logic take DATA for either source, for the result, or for
both: `*r4 = a0l + *r0++`, `*(long*)r4 = a0 - a1`, `a0 = *r0 & *r5--`. In
`*r0++ += a0l` the word is read, changed and stored at one address, and
the next issue still reads the old word. The step counts as that of a
store. In a listing, `rmw2 = a0l - *r0` stores into the place of the second
source, here `r0`. `borrow` stands for a clear carry on that side. A
sum passes the store limiter and scaler of `ecfg`; a logical result does
not. Beside `ifexe` the pointers still step in static and dynamic mode when
the condition is false. We infer that only a D1 stop cancels the step.
A pair whose right side needs a register port or accumulator
that such a condition can stop has no p-code.
See `tests/stages/kuna-carmel-memory-sums.xml`.

Full sums and logical operations can read DATA, update it in place, or
store to a separate address. For example, `*r2++ += 1` reads one word
and advances `r2` once. A second operand with a displacement takes the
high displacement byte. A word result from a wide input takes bits 31:16.
In a sum of words into a word, carry and borrow enter at bit 16. With
`ifexe` a false result condition can suppress the store but keep the step.
See `tests/stages/kuna-carmel-binary.xml`.

A full multiply can add or subtract its product, round it, or square a
single operand. A square such as `a0 = sqr(*r4++)` reads and steps once.
Two factors use the pointer before any step, except that a first `++` or
`--` moves the next indirect read of that pointer by one. A word addend
is shifted by 16 in fraction mode. A long addend occupies both address
units in its bank.

The result can also go to a word or a long of DATA: `*r1 += *r4 * a1l`
reads and writes at one address, and `*(long*)r0 = a0l * a1l + a2` stores
the low word first. An issue that directly follows the store still reads
the old value. A word takes the high half of the sum. `ALIM` or `S`
limits a signed result and `SR1` halves it. An unsigned factor turns off
both limits, but not the halving. With `SR1`, `round` works at bit 17.
The address of the destination comes first, then those of the factors and
of a separate addend. A long destination fills its bank,
so `*(long*)r2 = sqr(*r2)` has no p-code. Two different address registers of one group
as factors both read the second one. Such a register as the addend beside
another of its group has no p-code, nor has `(*r0>>16) += a0l * a1l`,
where the addend is a word of DATA.
See `tests/stages/kuna-carmel-product-data.xml`.

`setbit`, `clearbit`, `changebit` and `testbit` take an accumulator or a
word of DATA. The full words also take a half, a long word and, for
`testbit`, an address register. They change one flag, Z of their side.
A changed word is stored whole: in `setbit(*r4, 1)` followed directly by
`setbit(*r4, 4)` the second one starts from the old word and the first
change is lost. A false `ifexe` always stops the result, the flag and the
store, but it stops the step of `*r4++` in full mode only. An issue has one
bit unit. `ifexe(ce1) clearbit(*r0++, 0) || *r1 = a2l` stores the right word in
any case. A right side that would need the step of `r0` has no p-code.
See `tests/stages/kuna-carmel-bitops.xml`.

`setbit(est,2)` sets L1; `clearbit(est,8)` clears L2, even though arithmetic
can only set a limit flag. A condition sees the new bit in the next issue,
a push or store of `est` in the third. A false static or dynamic `ifexe`
still lets the change through. In full mode it takes the condition of five
issues before. Beside `update_sr1`, `changebit(est,14)` leaves FFTS set.
See `tests/stages/kuna-carmel-est-bits.xml`.

`inc`, `dec`, `neg`, `abs`, `not`, `rol`, `ror` and `exp` take an operand
from a register or DATA. `inc(*r1++)` changes a word in place with one
address and one step. Two such increments of the same word in consecutive
issues leave it one higher: both read the old value. In `*r1++ = inc(*r1++)`
the load and store use the same address and `r1` ends as `0xffff`. The
right side has no `rol`, `ror` or `exp`. See `tests/stages/kuna-carmel-memunary.xml`.

Address calculations use `==`. In `r6 == r0+1 || r0 == r6` both
sides read the old pointers. The first side applies the window of `r0`
without updating it. Only a step by the matching index register can
reverse the carry direction.
`load(value, mode)` accepts a literal, an accumulator half, `*(r+rn)` or
a word through a pointer with an optional step. The mode applies from
the next issue. A literal pointer arrives then too; the other sources
take three issues. A half written in the preceding issue still supplies
its old value. Literal moves can also set `rm`, `rl`, `rf` and `pacfg`.
A full move from DATA or a half to `pacfg` or `intbase` takes effect
four issues later. A previous flag result reaches a move of `est` to DATA
on the third issue; a loaded condition reaches full `ifexe` on the sixth.
Empty transfer clocks count. A load in the last slot can remain pending
on entry to a function or on return to its caller.

The two issues after a write to `(ext)n` still read its old word. A
function in C therefore starts by finishing up to three writes of its
caller. Where none can be pending, `set track extReadyAt 0`,
`set track extMiddleAt 0` and `set track extYoungAt 0` remove them.
See `tests/stages/kuna-carmel-port-writes.xml`.

A call or return does not drain the pipeline. C carries pending stores,
port writes, pointer and mode updates, loop writes and their ages. A
filled transfer can also leave a prior accumulator half or `minmax` for
the first OF read. `next_ofValid` tells which saved words to use instead
of the live registers. Flag and condition history still cross function
boundaries only in the emulator. Check early reads in C.

A narrow or full `push` or `pop` can transfer a word or long through a pointer.
`push(*r5--)` reads before decrementing; `pop(*(r1+rn1))` leaves `r1` alone.
A narrow long accepts the pointer or an update by its index. Kuna assumes
that a pop to DATA copies the word without scaling. It has no p-code
beside `update_sr1`.
A push reads before its partner writes. A pop sees an adjacent push's old
stack word. A push of `lc` or `pstatus` includes a block pass the fetch
has already counted. A pop of `ccfg1`, `ccfg2` or `ctbl` applies to results
in the next issue. Kuna assumes the same for a full load and a literal. The
effect on pointer steps from the fourth issue is inferred for all. A pop has no
p-code beside a word that asks for the same condition. See
`tests/stages/kuna-carmel-pushfull.xml`,
`tests/stages/kuna-carmel-stack-state.xml` and
`tests/stages/kuna-carmel-full-moves.xml`.

`push(astatus)`, `astatus = *r0` and their reverses carry two bits that turn
conflicts at a data port into a trap. Kuna does not model the trap: a word
that sets one of the bits calls `portTrapArmed`, while saving and restoring
the word goes through. See `tests/stages/kuna-carmel-astatus.xml`. To link a project
that calls it, supply `void portTrapArmed(unsigned int bits)` to stop there.

`pstatus = a0l` selects a loop level as a pop of the word does, and
`intbase = a2h` moves the interrupt vectors. Both take the half from before
the preceding issue and reach a push in the fourth issue. For `intbase` this
is inferred from its pop. They have no p-code
beside another write of the loop or interrupt registers, a return or an
absolute jump. The same move into `lc` or `user_io`, one from `ff`, `btr` or
`x`, and `trap(n)` are listed only. See
`tests/stages/kuna-carmel-state-moves.xml`.

A routine can save `pstatus`, `lc`, `lsa` and `lea`, run blocks of its own
and pop the four again. An address takes a long with zeros above. A full
store like `*(long*)0x260 = lsa` reads the address at the same time as a
push: in the first three issues after a pop, both still find the old value.
See `tests/stages/kuna-carmel-loop-long-store.xml`. After
`pop(pstatus)` the third issue pops into the new level, but only the fourth
pushes from it. The last six issues of a block must not pop its state, and
the first two issues of a body cannot read `lsa`: the lift calls
`loopStateError` there, as it does for a read of an address at the very end of
a nested block. To link a project that calls it, supply `void loopStateError(unsigned int reason)`
to stop there. The third issue can already read the new start. The end check
requires a block opener in the decoded code. A pop that moves the end to a
pair not marked by an opener is not modeled. See `tests/stages/kuna-carmel-loop-restore.xml` and
`tests/stages/kuna-carmel-loop-addresses.xml`.

`(ext)0x46 = 0xffff` writes a port of EXT, a space of 512 words outside
the core, and `a0l = (ext)0x46` reads one. The other operand can be a
word of DATA, half of an accumulator, `r` or `rn`. A literal has 24 bits
in the listing, but the port takes the low 16. The two issues after a
write still read the old word. A load reaches an accumulator half in EX
and writes the flags of a move, reaches `r` and `rn` as late as a load from
DATA, and goes to DATA without the scaler. An `ifexe` stops a port write
like a store. The flags, the gate, the low half of a literal and the
unscaled copy to DATA are inferred, not measured.
A long or a whole accumulator gives its high half, as its tools describe;
their assembler refuses that operand. Other registers and set reserved
bits have no meaning here. See `tests/stages/kuna-carmel-ext-ports.xml`.

`a0l = (io)0x64026c` and `(io)0x404702 = a2l` read and write IO, a volatile
space with 24-bit addresses of its own. The other operand is half of an
accumulator, `r`, `rn` or a word of DATA through a pointer. A displacement, a
direct address, a literal, a long and a whole accumulator have no form here.
The timing is modeled from the documented stages and has not been verified on
hardware: a read leaves in OF, a write in WB, so the two issues after a write
still read the old word, and a word that was read can be used like one from
EXT. What a device answers, and how soon, is not known. See
`tests/stages/kuna-carmel-io-words.xml`.

A list such as `r0++, r1--, r4+=rn4` updates up to two pointers in
each bank. The listing omits disabled positions. A pair that requests
a third address in either bank has no p-code.

An `ifexe` before such a list or before an address such as `r5 == r5+rn5`
stops the write in full mode, by the condition from five issues before, and
in mode zero, set by moving a word to `ccfg1` or `ccfg2`. In static and
dynamic mode the pointer changes even if the condition is false. That a write
of `sp` follows the same rule is inferred. If both sides step one
pointer, it ends as `0xffff`, or with the step of the other side where the
condition stopped one of them. A guarded address on the left beside a second
write of the same pointer has no p-code.
See `tests/stages/kuna-carmel-guarded-address.xml`.

`a0 = *(long*)r0++ || *(long*)r4 = a0` loads and stores two words,
low word first; the store takes the old `a0`. A long access occupies
both address units of its pointer bank. A copy uses a unit in the bank of
its source, so `r2 == r5` can stand beside `a2 = *(long*)r0++`. Another
address in the bank of the long, a literal, `sp` or a frame written there, a
copy into the pointer of the long and a third stored word have no p-code.
See `tests/stages/kuna-carmel-long-copy.xml`.

`disi` masks interrupts from the next issue on and `eni` admits them. In C
they are `_disable()` and `_enable()`, which the target's compiler turns into
the same instructions, and also write `interruptMask`, a volatile variable.
Nothing models a request or its handler. See `tests/stages/kuna-carmel-interrupt-mask.xml`.

`bankxchg(r1,a3,est)` exchanges registers with a second set that no other
instruction reaches. `r0`, `r1`, `rm0`, `a2`, `a3`, `est` and `ecfg` have such
a shadow. `r` takes its `rn` and its pointer mode along, `rm0` takes `rl0`.
Other names are listed but have no effect. Two exchanges side by side are
one, and a register that both name is exchanged once. The next issue uses the
new bank, except that a full `ifexe` goes by the old condition for five
issues where it stops a pointer step. A result beside the exchange is lost,
and so is a load that lands in a pointer with it; a later one reaches the new
bank. These orders were measured only for a result on the left, for an
accumulator, and for a load; Kuna assumes the same for the right side, `est`,
a step beside the exchange and the modes of a loaded `pacfg`. An exchange of
`est` beside a pop of `ccfg1`, `ccfg2` or `ctbl` has no p-code, nor has one
under `ifexe`.
The registers `r0s`, `r1s`, `rn0s`, `rn1s`, `rm0s`, `rl0s`, `pacfgs`, `a2s`,
`a3s`, `ests` and `ecfgs` hold the second set. A new load of the chip clears
`ests` and `ecfgs` and keeps the others; after power-up all are unknown, so
an emulator has to set them. C shares the second set between functions,
but not the active `est`. A swap that takes `est` or a whole accumulator
as an input can save an uninitialized local. Check such entries before
using the C.
See `tests/stages/kuna-carmel-bank-exchange.xml`.

`addl` and `subl` use an unsigned word at bit 0 of an accumulator;
`addh` and `subh` use a signed word at bit 16. `testbf0` sets Z when
none of the masked bits is set, `testbf1` when all of them are set.
With `ifexe`, a move, half sum or test can still step its pointer when
the result is suppressed. Only a false condition in full mode stops the
address unit. A `pop(est)` beside one of these instructions replaces
its flags but does not supply its condition.

Narrow moves transfer a word between `rm`, `rl`, `rf` or `minmax` and an
accumulator half or memory. A bound or offset written this way is still
old in the next two issues; `minmax` is new in the next one. A whole
accumulator takes such a word with its sign. `btr` accepts a half or DATA,
`x` and `ff` only DATA; the next issue reads the new word. On the left
these are `btr1` and `x1`, on the right `btr2` and `x2`.
A `minm` or `maxm` that takes its second operand writes its DATA address
instead. It keeps the address from before a step. A reader of `minmax`
in the next issue still gets the old address, one issue later the new.
`minbtr` and `maxbtr` shift the choice into the indicated history.
A narrow minimum or maximum can also go to a separate word or long in
DATA. Then a tie keeps the second operand, and the flags are those of
first - second. `ecfg.SR1` halves the stored number; without it `ecfg.S`
limits a signed one. The FFT threshold sees the number between these two.
The first operand itself can be a word of DATA, as in
`min(*(r5+rn5),*(r1+rn1))`. The result replaces it, with the tie, flags and
history of a choice in a register. It is stored, scaled and tested even if
it does not change, and its pointer steps like that of a store. See
`tests/stages/kuna-carmel-choice-change.xml`.
A pointer that `a2 = minm(a0,(r6+=rn6))` steps while the other side copies
into it ends as `0xffff`, and `minmax` gets the old address if the second
operand was taken.
All narrow minima and maxima accept `ifexe` in the way of a move: a false
condition keeps the result, `minmax`, the history and the flags.
`*r4++ = *r0++` copies a word without the scaling of `ecfg.SR1`. If both
places step the same pointer, it ends as `0xffff`.
Each place of a copy, and the memory side of a register move, can also be
`*(r+rn)`: it uses the pointer from before any step in the same issue.
These copies, and moves of a bound, an offset or `minmax` from or to
memory, accept `ifexe`. Full mode stops the read and the steps. A false
condition at the result stops a store, but not a load of a register.
This timing is inferred for conditional copies and register stores.
See `tests/stages/kuna-carmel-data-copies.xml`.
A move between two address registers, or into `ff1` or `ff2` from one,
has no p-code.

Each half of DATA has two read ports. Two reads of the same bank can
stall the pipeline without advancing it. Three word reads in one half
in a single issue raise vector 2. The lift marks that path with
`dataPortError(2)` and the default emulator stops there. It does not
predict the corrupted operands or execute an exception handler. Stores
do not count as reads. A long read counts its two addresses separately.

`movp2d(d, s, n)` copies `n` pairs of CODE words to DATA, `movd2p(d, s, n)`
the other way. A pair is an even word and the odd one behind it, three words
of DATA: the low 16 bits of the even word, its top byte below the low byte of
the odd word, and the rest of the odd word. The CODE address is an accumulator
from before the preceding issue or a long in DATA; bit 0 and the top byte do
not count. With `*rN++` the pointer moves by three for each pair, in its
window by a long word and a word. The next two issues still run before the
copy with the old memory and pointer. In startup code `repeat (2) single`
stands there. Kuna lists and lifts it together with the copy. Counting the
first pass as the second slot and the others after the copy is inferred,
not measured. Crossing CODE word `0xffffff` wraps to zero in the lift;
that wrap is unmeasured. Timing for 17 to 63 pairs and for more than 64
pairs is inferred.

In C, `code_read(n)` reads one CODE word. `code_write_pair(n, even, odd)`
writes a pair. `code_write(n, v)` keeps the other word of the pair. None
uses the DATA address `n`. A project for the target compiler supplies these
functions. Supply `void programCopyError(unsigned int reason)` to stop on a
refused copy.

`programCopyError(n)` stops the emulator before the copy where no result is
established:

1. A slot stores a DATA word of the copy, in either direction.
2. A `movp2d` is near the end of its running block. With one pair in program
   RAM, two or three intervening issues stopped and four or five ran. Kuna
   also stops at zero or one. It counts pairs in address order, so it can
   stop early with serial issues and miss a jump towards the end. Counting
   extra passes of a repeated slot as more distance is inferred.
3. The stepping pointer, its mode in `pacfg` or its window changes in the slots.
   This includes a load issued before the copy that changes a sampled value.
   A change undone before the check at the end of the slots is not detected.
4. The CODE address reaches a mirror of the `cliw` table.

Other steps, a count of zero and an `ifexe` have no p-code. `movd2p` writes
CODE and another copy reads it back. Overwriting the last issue of the running
block takes a pass off `lc`. Kuna still decodes the loaded image, including
`cliw` definitions at `0xe80000`–`0xe803ff`. Executing or decompiling code
that uses a changed instruction or definition can silently give a wrong result.
See `tests/stages/kuna-carmel-program-copy.xml`.

A `cliw` reference occupies two CODE words. With the complete definition
in the image, the listing shows the index, ports and six operations:
MAC1, ALU1, MAC2, ALU2 and two moves. They execute in one issue.
The four definition words start at CODE word `0xe80000 + 4 * (index & 255)`,
least significant first. This treats bits 9 and 8 as mirrors of the table;
their effect on execution is inferred from the memory map. A reference
with bit 10 set is not resolved. If only the MAC runs on a side, it
supplies that side's flags. This is inferred when a false condition
stops the ALU, rather than a `nop`. Kuna also assumes that a stopped
`minm` or `maxm` leaves `minmax` alone, as it does outside a `cliw`.

On each side, the MAC addend and the ALU's first input share a path for
`ff` and DATA words. If they name different words both get `ff1` for a
choice between `ff1` and `ff2`, otherwise `0xffff`. Kuna assumes that a
false condition does not change this choice. A conflict with a long,
a `nop` or a MAC `clear` has no p-code.

If the definition is missing or incomplete, the listing retains the index,
frame, two address and read/write pairs, the last two addresses and the
condition bits (ALU1, MAC1, ALU2, MAC2 from high to low). Unresolved
references, unidentified operations and unsupported combinations have no
p-code. A listing is not evidence that the entire program can be lifted.
See `tests/stages/kuna-carmel-cliw.xml` for an image and its C result.

## Functions entered as compiled code

A function can be entered with stores, pointers and mode words of its caller
still on their way, and in any mode. The C of each function therefore starts by
landing them (`pendingP0`, `pendingReadyN`), and its sums ask for `ecfg` and its pointer steps for
`activeMode`. Code from the TASKING compiler leaves nothing in flight at a call or a
return. If that is so for the callers of all functions, say it. It is never so for an interrupt handler,
which starts in whatever state the interrupted code had:

```sh
kuna decompile-project carmel.bin --raw-image --target Carmel:LE:24:default --base 0 \
    --addr 0x100 --assert @specs/Ghidra/Processors/Carmel/compiled-entry.assert -o out
```

`compiled-entry.assert` has one `entry-register * <register> 0` for each. The
header of the project lists them, because kuna cannot check them. Hand-written
code can break them. The file says nothing about `ecfg` and `pacfg`: a program with
hand-written coders enters many routines with saturation on, and their C would be wrong with
a 0. TASKING C (`--option carmelc tasking`) follows both through all known calls. If you state one for
every function all the same, it is not applied where a known caller passes another value, and
the outcome of the directive counts these functions. State what a function is entered with instead, and that
holds for it: `--assert 'entry-register 0x100 ecfg 13'`. To leave its entry
open, decompile it without the file. What a function changes itself, and what a
call may change, is not stated: behind an indirect call `ecfg` is unknown again.
