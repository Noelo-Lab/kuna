# Stage-model issue testcases

`kuna-arm-cps-hyp.xml` checks A32 CPS in BE8. The Hyp requests and
selected interrupt masks survive lifting, and flow reaches SETEND and
the return in the same function.

`kuna-ppc64-loaded-selector.xml` checks a six-way switch on a word
loaded from memory. It uses the ELFv1 dispatch from `selector_cases`
in `xrefs_ppc64_toc.rs`, which checks the jump targets with and without
`switchextent` and refuses a second load.

`kuna-ppc64-entry-offset.xml` checks the load after a PowerPC64 global
entry rewritten by the linker. On the same executable, the CLI test
in `xrefs_ppc64_toc.rs` checks which instructions reference a mapped
low half of the TOC offset.

`kuna-ppc32-shared-loop.xml` checks a raw caller whose return site also
has an independent caller. The loop stays in the inventory and the first
caller reaches it. Regenerate the original fixture from the repository root
with LLVM.

```sh
printf '%s\n' '.text' 'start: bl helper' 'park: b park' \
  'helper: li 3,1' 'blr' 'other: bl park' |
  llvm-mc -triple=powerpc-none-eabi -filetype=obj -o - |
  llvm-objcopy -O binary -j .text - tests/fixtures/kuna-ppc32-shared-loop.bin
```

`kuna-ppc64-toc-switch.xml` checks that an ELFv1 low-word comparison
bounds the full-width index of an inline table under `switchextent`.
Turning the option off keeps the guarded computed call. The CLI tests
check both byte orders, the six case bodies and the reference rows.
`kuna-wordelement.xml` uses Toy's two-byte address unit. A four-byte load
or store steps by two addresses. An offset of one address or an index
scaled by four addresses is not a whole-element walk.
`structsynth-handle.xml` loads a record pointer through a parameter and
uses one of its fields as a pointer. Scalar-only reads and a variable
index do not qualify for this recovery.

`kuna-relocobj-arm-thumb.xml` loads a synthetic Thumb ELF object and checks
that literal loads, `MOVW`/`MOVT`, `ADR.W`, and forward and backward narrow
branches reach the same addresses as in the GNU-linked image. The assembly
and linker recipe are in `decompiler/crates/kuna-analysis/tests/fixtures/`.

`kuna-kernlog.xml` loads a synthetic ARM object with a `.modinfo` section and
checks that a `printk` format opening with `KERN_SOH` and a level prints as
`KERN_WARNING "..."` by default and as its address with `kernlog off`, while an
unprefixed format and a stray 0x01 print the same in both passes. An `int` whose
value is 0x3401, the bytes of `KERN_WARNING`, keeps its name, the same word in a
table stays an address, and so does the middle of a byte table that reads as a
message. A loop over a table that ends where a message starts compares with the
address, for words, halfwords and records.

`kuna-wordpointerwalk.xml` fills a local array through a pointer on a processor
whose addresses name two bytes. The loop ends at the array's own end, `&v[4]`, and
a walk that steps over every other element is not bound to it.
`kuna-latestackread.xml` reads a local through two, four and nine pointers that
are themselves locals in the frame, as unoptimized code does. The value survives,
and an argument on the stack read the same way stays the argument.
`kuna-mergedframestore.xml` stores through a pointer that merges a frame address
with a parameter behind a branch the decompiler proves dead. The load of the slot
reads the stored value, whole or in part, a partial store keeps the other bytes,
and stores that miss the slot or go through the parameter leave it alone. A pointer
to one of two locals, spilled and reloaded, makes both be read again.
`kuna-mergedframestore-be.xml` repeats the partial store in big-endian order.

`kuna-relocobj-arm-abs.xml` loads a synthetic A32 ELF object and checks that
`MOVW`/`MOVT` pairs carry the absolute address of a data word with a positive
and a negative addend, and of a Thumb function with its state bit in the low
half only. The assembly recipe is in the same fixtures directory.

`kuna-mips-weak-data.xml` checks nullable data pointers in O32, N32 and N64
objects, including a read-only pointer with a relocation addend, a guarded
load, a store, a callable import and a colliding data symbol.

`kuna-slotbarrier-x64.xml`, `-aarch64.xml` and `-riscv.xml` check option
`slotbarrier` (default `poll`) on a local whose address was handed out. A loop
that waits for it behind a `dmb` or `fence` keeps its test by default and with
`sync`, and the failure path of a compare-and-swap on it, `lock cmpxchg` or
`lr.w`/`sc.w`, keeps its call. A loop with no barrier keeps its test only by
default. `off` prints the loops endless and drops the call. An AES instruction or
a counter read between a store and a read changes nothing, and neither does an
atomic add beside a local whose address never escapes, or is only kept in
another local.

`kuna-slotbarrier-wait-riscv.xml` and `-wait-x64.xml` check the same option on
what surrounds such a wait. An acquire load, `lw` with a `fence` behind it, keeps
the first test of its loop; a result stored next to the flag is read again behind
the wait; a flag cleared by a wider store is still polled; and a flag tested
behind a `lock add` on another object keeps the test. A pointer that a call
filled in, followed to count down a reference, prints the same in every pass.

`kuna-armshiftguard.xml` checks option `armshiftguard` (default `wide`) on
clang -O2 Thumb code. A register LSL whose count is masked with `& 0x1f`, or is
a four-bit field, prints the plain `1 << (pin & 0x1f)` because its count cannot
reach 32; an unbounded count prints the plain `value << (count & 0xff)` too.
clang's inline 64-bit left and right shifts split the count into `n`,
`n - 32` and `32 - n` and rely on the machine's 0 for a word shift by 32 or
more, so their LSLs keep the `n < 32u ? x << n : 0` guard. `needed` guards the
unbounded 32-bit count as well, `never` drops the 64-bit shifts' guards,
`always` restores all three 32-bit guards, and with `armconstshift on` a
guard-free shift of a signed literal keeps its unsigned conversion.

`kuna-resizelocal-x86_64.xml`, `-aarch64.xml`, `-arm.xml` and `-mipsbe.xml` check a `retype`
that changes a stack local's width in gcc -O0 code: four adjacent bytes a loop updates
become one word, each update a use of its byte, and a slot written whole becomes a byte
whose neighbours are the locals the code uses there. The big-endian case checks that byte
0 is the most significant. The source is `resizelocal_x86_64.c` in the fixtures directory.
`kuna-resizelocal-crossing-x86_64.xml` and `-crossing-ppc.xml` narrow a local to two bytes
where another two-byte store crosses its new end: each side of the store keeps its byte.
`kuna-resizelocal-index.xml` resizes locals beside indexed arrays in clang code, where the
constant of an index is folded into the local before the array: a resize that leaves the index in
the array holds, one that would move it to another local is undone, and so is a type no variable
is left to show. `kuna-resizelocal-array.xml` resizes a local of a gcc frame with an array of
records, which keeps its extent.

`kuna-lockedalias-ppc.xml` retypes locals in a realigned PowerPC frame, once at the same
width and once at twice the width. The address the call takes is known only after the
frame's alignment folds, and the stores that only the call reads stay.

`kuna-elfv1-symbolextent.xml` checks that the gap walk (`aif`) names no function
inside the code of a sized PowerPC64 ELFv1 symbol, 28 or 24 bytes long, in both byte
orders. It keeps a routine with no symbol, a symbol, a call target and a descriptor's
code inside other functions, and a routine behind a descriptor symbol that states the
descriptor's size beside a `.name` symbol.

`kuna-spilled-callback-argument.xml` checks option `spillargtrial` (default
`sibling`) on x86-64 assembly after gcc -O2: a loop that saves `&next` around
`in(desc, &next)` keeps the argument because the other call through the pointer
passes it, and loses it under `off`. A cursor saved around a one-argument
callback, one saved around a variadic callback whose other calls disagree, and
one saved around a call through a Control Flow Guard style dispatch pointer, add
nothing. Neither do two variadic callbacks called with one short and one long list:
clang -O0 code whose stale `rdx` is stored to an unrelated local, and a value saved
around `log(ctx, 1)`. A tail call `jmp rcx` takes the third argument it shares with
the other call and not `rcx` itself. `reload` invents an argument for the
one-argument callback. `kuna-spilled-callback-argument-arm.xml` checks the same option
where the convention does not mark variadic calls: `log(ctx, fmt[x])` with an
unrelated local saved in `r2` around it keeps two arguments beside
`log(ctx, fmt[x + 1], x)`, and a spilled first argument still comes back.

`kuna-selfcopysplit.xml` and `kuna-selfcopysplit-be.xml` check that an 8-byte
move from a pointer back to itself, which covers two `int` fields, prints as one
assignment per field (`p->a = p->a; p->b = p->b;`) instead of failing the
function. The pointer is a parameter plus an offset, an indexed record, a loaded
global or a nested record; loads and stores that share only part of the pointer
print as before.
`kuna-syscallregs-hexagon.xml` checks option `syscallregs` on clang -O2 Hexagon code:
`trap0(#1)` prints the system call number and arguments and returns the kernel's
result. Without the option, and for `trap0(#9)` always, a trap stays an unknown call.
`kuna-tricore-context.xml` checks TriCore's context instructions: a register that `rslcx`
or `ldlcx` reloads no longer keeps the caller's stale value, nested pairs read
separate areas, and an interrupt handler that ends in `rslcx; rfe` returns nothing.

`kuna-tricore-context-pairs.xml` checks that an eight-byte result computed before `svlcx` keeps
both halves on every returning path, and that a D3 used as scratch is no high half.

`kuna-tricore-context-arguments.xml` checks that a call after `rslcx` passes only the registers its
callee takes, and that saving the upper context keeps no argument or result.
`kuna-tricore-context-forwarding.xml` checks a callee that only jumps to the one that reads it.

`kuna-tricore-context-external.xml` checks the same call where the callee is unknown: it passes what
it would without the save and the restore.
`kuna-tricore-saved-pairs.xml` checks that D8-D15 values written as a pair stay known across
ordinary calls, including a pair whose upper half is rewritten before the call.
`kuna-tricore-fast-call.xml` checks `FCALL` against ordinary `CALL` and branches in repeated helpers.
`kuna-xtensa-movsp.xml` checks that Xtensa `MOVSP` writes its source to its destination, for
a destination other than A1 and for the stack pointer GCC moves to make room for `alloca`.
`kuna-tricore-saved-pairs.xml` checks that D8-D15 values written as a pair stay known across
ordinary calls, including a pair whose upper half is rewritten before the call.
`kuna-tricore-fast-call.xml` checks `FCALL` against ordinary `CALL` and branches in repeated helpers.
`kuna-outgrowncall.xml` checks, on PowerPC64, a call through a register that each
case of a switch loads, where the first pass recovers one case of the table. With
a different function in each case the call stays indirect after the restart adds
the other cases; with the same function in each it is direct, and a target the
user states is kept.

`kuna-forstep.xml` checks option `forstep` (default `wide`) on gcc -O2 x86-64:
`kuna-testsink.xml` checks option `testsink` (default `step`, which includes `on`) on gcc -O2
`kuna-forstep.xml` checks option `forstep` (default `mid`) on gcc -O2 x86-64:
a counted loop whose step gcc schedules ahead of a call, and a pointer loop
whose step runs ahead of a test and a call, print as `for` with the step as
the update under every value but `off`, and as `while` with the step where the
binary computes it under `off`. A step that is already the body's last
statement prints as the update only under `on`. A step followed by a return of
the stepped value (which then prints the step's expression), and an inner
loop's step through a temporary copied back at the latch, print as `for` by
default and under `on` and stay `while` under `mid` and `off`.

`kuna-testsink.xml` checks option `testsink` (default `on`) on gcc -O2
x86-64: a list reversal whose latch holds only the copy the merge put on its
back edge runs the copy ahead of the test, becomes a do-while and prints as
`while (v1)` without its guard; under `option testsink off` it prints
`while( true )` with the copy after the break. A latch that loads the next
node, a loop whose header also exits, and an outer step that follows an inner
loop's bottom test (an assembly function) keep their form under both values.

`kuna-threadguard.xml` checks option `threadguard` (default `on`) on gcc -O2
x86-64: three list walks whose `p != NULL` guard's skip edge gcc threaded past
the test after the loop (a sum before `s == 0`, a length before `n > 10`, a
search index before `i > 3`) print as `while` or `for` loops with no guard,
and the sum and the return share one variable. Under `option threadguard off`
each keeps its guard.

`kuna-skipvalue.xml` checks the same option on a gcc -O2 function that copies a
list through a pointer to its tail: the head, in memory, is passed on after the
loop, and 0 around it, and the loop prints as a `while` with no guard. A loop
whose skip edge passes another value, one with a call between the loop and the
use, one whose memory was written before the guard, and one whose value is held
over a later write of the memory keep theirs.
`kuna-edgeofframe.xml` stores the address of the last four bytes of the frame as a
pointer to eight: they get a variable instead of an undeclared `&Stack` name. An
address whose eight bytes fit keeps its type, and one on the caller's side gets no
local.

`kuna-volatileshape.xml` checks option `volatileshape` (default `on`) on
Thumb-2 code with its device registers declared volatile: a function whose
arm writes a register keeps its one merged `return status;`, and a guard
clause in front of register writes stays `if (!line) return;`. Under `option
volatileshape off` the writes count as calls with no result, so the first
function returns early and the second is wrapped. Every register write prints
once, in binary order, under both values.

`kuna-framelesshome.xml` checks option `framelesshome` (default `on`) on a
hand-written Thumb-2 copy of gcc -O0 -fomit-frame-pointer code: a void function
with no frame pointer that reloads its parameter from the frame is unoptimized
and keeps its source's early `return;`; under `option framelesshome off` it is
called optimized and its body nests under the negated test.

`kuna-outline-report.xml` checks option `outline` (default `off`) with the
value `report` on gcc -O2 x86-64: a static helper inlined at four sites, one
copy contiguous and three with caller instructions interleaved by the
scheduler, is named in each site's header as the twin the region repeats, with
the region's range, op count and agreement. The helper itself and four
unrelated functions of the same size report nothing, and under `off` no
header carries a report.

`kuna-haltloopguard-call.xml` checks x86-64 functions that store a register to a global, call a
function and then loop forever. The store is kept, as it is in front of a return.
`kuna-haltloopguard-read.xml` checks that a read whose value such a store keeps stays in
its branch, in RAM and in a volatile range. `kuna-haltloopguard-narrow.xml` checks that a narrowed
value is no such copy.

`kuna-headsink.xml` checks option `headsink` (default `on`) on gcc -O2 x86-64:
a loop whose first load gcc folded to a constant in front of the loop, and two
assembly loops that load their first element in front of the loop and again
after the exit test (one top-tested), run the load once at the loop top by
default; under `option headsink off` they print the binary's schedule. A loop
whose first load sits in front of a store that may change the loaded element
keeps its form under both values.

`kuna-testjoin.xml` checks option `testjoin` (default `entry`) on gcc -O2 x86-64:
two `while (*s == ' ' || *s == '\t')` loops whose `' '` test gcc copied in front
of the loop join the copies and print as one `while` with an `||` condition;
under `option testjoin off` each is entered past its first test with a goto. A
range test whose copies branch with opposite senses stays apart under both values.

`kuna-testjoin-entry.xml` checks option `testjoin` (default `entry`) on gcc
-O2 x86-64: loops gcc enters at their bottom test from a path that skips
earlier work get one entry. `free_lists` frees three lists in turn and each
guard jumps to the next list's bottom test; by default it prints three
`while (p = l[..], p)` loops, and under `option testjoin on` its second loop is
entered through a goto. `attach`'s last loop tests `*name` by default and a
copy of it under `on`.

`kuna-teststep.xml` checks option `testsink` value `step` (the default) on gcc
-O2 x86-64: three loops whose latch tests the count before its step (the borrow
of `sub $1`, a pointer compared before `lea -1`) test the stepped value, so two
of them print top-tested and the third keeps its guard; a wait that also
returns from inside the loop keeps its flag, and `option testsink on` keeps
every flag.

`kuna-voidtailloop.xml` checks option `voidtailreturn` (default `break`) on gcc
-O2 x86-64: a loop that leaves through its body for the end of a void function,
in the middle of the body or at the top, prints that exit as `break;` where the
source wrote it; under `option voidtailreturn on` both print `return;`. A loop
followed by a store keeps its `return;` under both values.

`kuna-looplead.xml` checks option `loopexitcond` (default `tail`) with
`voidtailreturn break` on gcc -O2 x86-64: the last loop of a void function
whose test leads straight to the return prints as `while( true )` opening with
`if ((!a) && (!b)) break;`, and by default prints the source's
`while (a || b)` instead. The same loop followed by a store already prints its
condition; under `option loopexitcond off` the first loop prints `while( true )`
again.

`kuna-typemerge.xml` checks option `typemerge` (default `evident`) on x86-64: a
gcc -O2 function with two counting loops and a sum, all `int`, and a gcc -O0
function that keeps two call results in one frame slot. Under
`option typemerge on` (upstream) the first loop's counter and the sum print as
one variable, because their live ranges do not overlap; under
`option typemerge off` the sum and each loop's counter keep their own
variables, and so do the frame slot's two values. Under `evident`, the
default, the frame slot is one variable again while the -O2 function prints as
under `off`.

`kuna-returndup-auto.xml` checks option `returndup` (default `auto`) on gcc -O0
x86-64: a guard clause `if (!c) return 0;` keeps its own return, a body that
shares the epilogue's `return 3` prints one return, a void `if (c) return;`
keeps its bare return and `if (c) return a; return b;` returns each
parameter. Under `option returndup on` both guard clauses print wrapped by the
size rule and the two parameter returns merge into one variable.

`kuna-exitjoin-three.xml` checks a loop three conditional returns leave, on an
ARM object: all three bare epilogues join into one and the exit that stored
`state + 7` before returning keeps its store.

`kuna-exitjoin.xml` checks option `exitjoin` (default `on`) on gcc -O2
x86-64. `emit` is `while (n--) { ... }` after an optional `strlen`-like call:
its guard and both latch tests reach one epilogue, which prints as
`while (a0 != v1)` with no guard. `walk` returns from its null test before the
prologue and through the epilogue at the loop's exit; the two returns join and
the loop prints as `while (a0)`. `drain`'s retry exit returns through a copy
gcc made of the epilogue; joined, the loop is a `for` over the count. Under
`option exitjoin keep` only `emit` changes, and under `off` the guards return
and the loops print as `while( true )` and `do`.

`kuna-exitthread.xml` checks option `exitthread` (default `on`) on gcc -O2
x86-64. `fill`'s `len == 0` exit runs `if (insize == 0)` after its loop, but
gcc sends the `insize < 16` exit past that test. That exit decides the test,
so it moves to it; the `len == 0` exit then prints as a `break` and
`if (insize)` follows the loop once. `reap`'s
`pid == -1` exit runs a copy gcc made of `mask(2); *slot = 0; return -1;`;
moved to the shared code, the loop leaves on its two tests and `mask(2)` prints
once. `recv_pkt` (clang -O2) returns 0 from inside its loop when a call
fails; that exit moves to the test after the loop, which the call's zero
result decides, and prints as a `break`. Under `off` the loops keep the code
after them inside.

`kuna-gotoreduce-auto.xml` checks option `gotoreduce` (default `auto`) on gcc
-O0 x86-64: a `goto out;` from inside a loop that skips `r = 0;` stays a goto
into its `out:` label, a `break` out of a `for (;;)` whose last statement is
`if (c) { S; break; }` returns through a copy of the tail as under `on`, the
inner loop's `break` stays a `break`, and a function with early `return`s
prints them as written. Under `option gotoreduce on` the goto out of the loop
becomes a second release and return.

`kuna-iteregion-auto.xml` checks option `iteregion` (default `auto`) on gcc
-O0 x86-64: a conditional value that each arm loads into a register before one
store after the join prints as `?:`, also when one arm is computed, and an
if/else whose arms each store 1 or 0 keeps its `if`. Under `option iteregion on`
the first prints as an `if` without an `else`, the stores fold into a
conditional and the computed arm keeps its `if` (`option iteexpr off` too).

`kuna-iteexpr-samevar.xml` checks option `iteexpr` (default `on`) on clang 14
-O2 x86-64: an if/else that assigns one variable a load, a sign-extended load,
a byte or `-1` prints as one `?:`, also when one arm builds the value in `al`
and the other in `bl`. Under `option iteexpr off` each keeps its if/else.

`kuna-storesink.xml` checks option `storesink` (default `on`) on Thumb-2 in
the shape gcc -O2 gives an `if`/`else` that stores a computed value in each
arm: when the function returns right after the one store the arms meet at,
both arms print the store and the select's variable is not declared, also
through an address read from memory when the arms read none. A store followed
by a call, a store whose address and arms both read memory (through a load
or a global), and a parameter updated in each arm keep their single store.
Under `option storesink off` the arms assign the variable and one store
follows them, and Rust output keeps the select as an `if` expression.

`kuna-iteregion-chain.xml` checks option `iteregion` (default `auto`) on gcc
-O0 x86-64: a conditional value whose test is a `&&` or `||` chain prints as
one `?:` over the whole test, as an assignment and as a call argument, and the
two conditional values of `use2(c ? 10 : 20, c ? 1 : 2)` print as two `?:`;
the same functions written with if/else keep their branches. Under `option
iteregion on` the chains print as branches and the two selects on one test
merge into one if/else.

`kuna-iteregion-truthselect.xml` checks option `iteregion` (default `auto`) on
gcc -O2 x86-64: a flag choosing between two strings, and a test that reads
neither of two strings it chooses between, print as `?:`; a choice between two
numbers whose test compares against one of them, a clamp `if (x > max) x =
max;` and a lone conditional update keep their `if`. Under `option iteregion
on` the two selects print as the copy of one value and the `if` that replaces
it.

`kuna-iteregion-twovariables.xml` checks option `iteregion on` on clang -O0
i386: an if/else whose arms assign two parameters, both through EAX, keeps its
branches, and the one whose arms assign one parameter prints as `?:`.

`kuna-nullelse.xml` checks option `nullelse` (default on) on gcc -O2 x86-64: a
pointer the compiler set to null before a test and the test's one clause
overwrote with a call prints the null as the `else` arm, and an integer zero
set the same way stays before the test. Under `option nullelse off` the null
is assigned before the test again.

`kuna-loopcontinue-auto.xml` checks option `loopcontinue` (default `auto`) on
gcc -O0 x86-64, and `kuna-loopcontinue-auto-thumb.xml` on gcc -O0 Thumb: in a
`for` loop whose first two tests share one bare `continue;` and whose third
has its own, the two print as one `if (...) continue;` and the third as
another, and the plain `if` after them stays an `if`; a loop test and a bare
`break;` test stay apart, so the loop keeps its `for` header and prints the
`break`; a `continue;` in a `do` loop prints as written. Under `option
loopcontinue on` the four tests fold into one chain, the break test folds into
the loop condition and the `do` loop nests its call.
`kuna-loopcontinue-head.xml` checks the same default on a gcc -O0 `while`
loop, whose test gcc lays out after the body: an `||` group and a call test
that each `continue;` into that test print as two `if (...) continue;`
statements. Under `option loopcontinue autolatch` they fold into one.

`kuna-loweredswitch-auto.xml` checks option `loweredswitch` (default `auto`)
on gcc -O0 x86-64: a two-case `switch`, whose tests each jump to their case on
a match, re-rolls, and an if/else-if chain of three tests that each fall into
their own body keeps its tests. Under `option loweredswitch on` the two-case
switch prints as two tests and the three-test chain re-rolls. An installed
switch stays for the session, so the second pass reads a second copy of the
bytes. A three-case switch over a struct field that gcc loads into a register
once re-rolls too: the install reads the switch value from that load through
the register copy and its zero extension.

`kuna-loweredswitch-bits.xml` checks option `loweredswitch` (default `auto`)
on gcc x86-64: in two -O0 functions a switch gcc lowered to a range check and
a test of one bit of a constant mask per body re-rolls, `ecdsa`'s labels the
four bits of 0xc44 and `vowel`'s the bits of 0x104111 and 0xe counted from
`'a'`, as two arms, and nothing else; `skipws`, compiled at -O2, keeps its
`bt` test. `still_open`, openssh's `channel_still_open` shape, tests each
pointer for null and continues through the block its switch's `continue` arms
reach; it prints `if (!a0[v1]) continue;` in front of its re-rolled switch.
Under `option loweredswitch on` the -O0 functions print their bit tests, on a
second copy of the bytes.

`kuna-restartproto.xml` checks that a function prints the same whether or not
its analysis restarted, on gcc -O0 x86-64. `pick`'s three-case `switch`, whose
cases jump to an epilogue that loads the returned frame slot itself, re-rolls
by restarting; the restarted pass prints the cases breaking to one
`return v1;`, as the copy decompiled under `option loweredswitch off` (no
restart) returns once too. It used to see the prototype store the first pass
attached and split the epilogue into one `return K;` per case.

`kuna-loopcondhoist.xml` checks option `loopcondhoist` (default `on`) on
gcc x86-64. In three -O0 functions the loop's condition, read from the layout,
is the loop's exit: a `for` whose `break` carries two stores keeps them in the
break arm, a `while` with an early `return` prints as a `for` with the return
inside, and a `break` to the return after the loop stays a `break`. The -O2
build of the third prints as a `while` on its bottom test. Under `option
loopcondhoist off` the first two and the -O2 one are `while( true )` with the
condition inside (the third keeps its loop through `loopcontinue auto`); under
`auto` only the -O2 one is.

`kuna-latchjoin.xml` checks option `dedupitetail` (default `thread`) on gcc
-O2 x86-64. gcc copies `p = p->next; if (p) goto top;` into both paths of a
`while (p) { if (p->cls == cls) ...; p = p->next; }` loop; by default the
copies are joined and `visit` and `count` print that one loop, with `count`'s
sum (which gcc scheduled between the load and the test of one copy) left in the
`if`. A busy-wait inside a `for` loop shares the outer loop's header but has a
latch of its own, and stays a loop inside the loop. Under `option dedupitetail
on` the two copies print as a `while` loop inside a `do` loop.

`kuna-latchthread.xml` checks option `dedupitetail` (default `thread`) on gcc
-O2 x86-64. In `skip_lines` the path that refills the buffer leaves the line
count alone and jumps back to the body without testing it, and in `count_amp`
the path that counts an `&` skips the `*s != 0` test that `*s == '&'` answers.
By default the test is put back on the path that skipped it, the two latches
join, and each prints as one loop with an if/else (`skip_lines`) or an `if`
(`count_amp`) inside. Under `option dedupitetail latch` each prints as a loop
inside a loop.

`kuna-latchthread-inner.xml` checks option `dedupitetail` (default `thread`) on
a hand-assembled x86-64 `prev_word` whose blank-skipping inner loop shares the
outer loop's head: the inner step and the outer latch both jump to the inner
test. The step leaves the outer count alone, but no path to it leaves the outer
loop and it repeats none of the outer latch's statements, so by default the test
is not put back and the inner loop prints as a `while` loop inside the `do`
loop. Under `option dedupitetail threadall` the step becomes the else arm of
one loop.

`kuna-guardauto.xml` checks option `guardarm` (default `auto`) on two x86-64
functions. In a gcc -O0 `unget`, whose parameters live in frame slots, the
default prints the source's flat guard `if (c == -1 || ...) return -1;`, and
`option guardarm off` nests the body under the negated guard instead. A gcc
-O2 `backup` is not called unoptimized, so the default keeps its out-index arm
order, and only `option guardarm on` lets its layout put the else arm first.

`kuna-stackalignbuf.xml` checks a buffer rounded up to 64 bytes inside the
frame (`(sp + 63) & ~63`, U-Boot's `ALLOC_CACHE_ALIGN_BUFFER`): the call
argument and the load keep the `& 0xffffffffffffffc0`, and no address is
printed as if the entry stack pointer were 64-aligned. Its control realigns
`rsp` itself in the prologue and keeps its 64-byte local a frame variable. A
third function returns `rbp - rsp` across a realignment, which is 0x20 or
0x30 by the entry stack pointer; it keeps the mask instead of `return 0x38;`.
A gcc `va_arg` loop over a realigned frame keeps the register save area's
stores before the loop, and an MSVC-shaped frame realigned through `rbp`
(`lea rbp,[rsp+0x20]; and rbp,-0x20`) keeps its locals.
`kuna-stackalignbuf-i386.xml` keeps the realigned frame's locals when a
function chooses between an argument's address and a local's, compares them,
or subtracts them, and when clang-cl realigns a copy of `esp` in `edi`.
`kuna-stackalignbuf-thumb.xml` does the same for Thumb-2's
`mov r4,sp; bfc r4,#0,#6; mov sp,r4`. Both x86 files also pin a state loop
whose index register held a stack address before `xor eax,eax`: its table
keeps all 12 cases rather than the multiples of the stack's alignment.
The x86-64 file's `salloca` rounds a constant `alloca(16)` with
`and rbx,-16`, which x86-64's 16-aligned calls make exact: the struct stays
typed at `stack - 0x38`. Its `goalign` makes the same rounding twice: as
C it lands at `stack - 0x38`, and under `option sourcelang go`, whose stack is
only 8-aligned, at upstream's `stack - 0x40`. `padup` and `paddown` are
MSVC's pads computed in `eax` (`neg rax; and eax,0xf` and `and eax,0x3f`).
The pad up to 16 folds exactly, and the low bits subtracted down to 64 stay
an expression, since the call fixes them only mod 16. For the same reason
`mis32` and `pad32` return `&v1 & 0x1f` and `-&v1 & 0x1f`, not the constants
a 32-aligned frame would give. The i386 file's `round16` rounds to
16 from gcc's `esp + 4` at entry, and its `pad8` pads `entry - 0x4a` up by 6
to `entry - 0x44`. Its `midsym` is a block that leaves through its caller's
frame (`leave` with `ebp` never set), so it rounds from the body's `esp` to
`stack - 0x10`, not `stack - 0xc`.
`kuna-stackalignbuf-jump.xml` names its functions with symbols. Its
`coldpart` is the block of gcc's `coldf` that only a jump enters. Its
buffer is the body's 16-aligned `rsp`, `&Stack0000000000000000`, not
`__builtin_dwarf_cfa()`, 8 bytes above it. `salloca`, which a symbol names,
still rounds from the call's residue to `stack - 0x38`, as does `sallocb`,
the same code with no symbol, which starts `push rbp; mov rbp,rsp`.
`midsym` has a symbol, but only a jump inside `framed`'s frame reaches it,
and its `leave` restores that frame, so its buffer is at `stack - 0x10`.
`lbl8c` is the label in gcc's `once8c` that pushes two stack arguments as
an entry saves registers. Its buffer is at `stack - 0x20`, and not in the
return-address slot of the call to `f8` (no `CONCAT71`).
`kuna-stackalignbuf-ppc.xml` is clang's PowerPC frame realigned with
`rlwinm r0,r1,0,26,31; subfic r0,r0,-0xc0; stwux r1,r1,r0`, which takes the
stack pointer's low bits off it with no AND into `r1`. It reads as realigned,
so its `char v1 [112]` stays a frame variable and no `Stack00000000 & 0x3f`
is printed. The Thumb file's `big` is gcc's `_Alignas(32)` array
at a constant offset, rounded inside 31 spare bytes: it stays one `int4 [68]`
local, not a smaller one read through `& 0xffffffe0`.

`kuna-o0detect.xml` checks the unoptimized-function detector
(`p3_dataflow/kuna_unoptimized.rs`, no option of its own) on four x86-64
functions. A gcc -O0 `-fzero-call-used-regs=used` `unget`, whose epilogue
zeroes its parameter registers with an exclusive or of each with itself, and a
gcc -O0 `onsig`, which stores its parameter without reading it and only sets up
a frame pointer, are unoptimized: by default they print their source's guard
clauses, and under `option returndup on` with `option guardarm off` (how an
optimized function prints) unget nests its body and onsig wraps its call. A
gcc -O2 `mode`, whose parameters live in frame slots across a `sigsetjmp` but
which loads the call's zero argument with `xor esi, esi`, stays optimized: it
keeps the optimizer's arm order, which only `option guardarm on` changes. A
clang -O0 `pick` switches on a parameter its compare tree reloads from the
frame; the switch `loweredswitch` re-rolls reads the incoming register
instead, and the pass over it keeps the verdict of the pass that read the tree,
so its arms assign the result and break rather than each return.

`kuna-boolbranch.xml` checks option `boolbranch` on gcc -O0 x86-64: a `jle`
over `mov $1`/`mov $0` returns through a kept `if` (fold: `return 0 < x;`), an
if/else assignment of 1 and 0 keeps its branch, and a flag whose arm also
updates memory stays a flag. A `cmovg` and an `__builtin_add_overflow` flag
that is set by a jump and only tested still fold. `kuna-boolbranch-thumb.xml`
checks the same on Thumb: an `ite gt` block folds under both values, a `ble`
over two `movs` keeps its `if` under `keep`.

`kuna-boolret.xml` checks option `boolbranch` (default `return`) on gcc -O0
x86-64: a function that only returns `p != 0 && p[0] == '/'` prints one return
of the condition, and one whose guard returns 0 returns the condition's
negation, where `keep` prints a guard and two returns; a simple condition, two
guards and a guard after a store keep their `if`s. `kuna-boolret-thumb.xml`
checks the same on two hand-assembled Thumb functions in gcc -O2's layout, one
return per path. `kuna-boolrettree-thumb.xml` checks the default value `tree`
on two hand-assembled Thumb functions in gcc -O2's layout: guards that return 0
and a final `return 1;`/`return 0;` print one `return` of the `&&` of their
tests in order, a call in front of the first test stays a statement, and
`return` keeps the guards.

`kuna-flagwidth.xml` checks option `flagwidth` (default `on`) on gcc 11 -O2
x86-64: an `int` run flag and an `int` first-word flag, both tested with
`test %eax,%eax`, stay `int` in `eax`, and an `int` flag gcc spills to a stack
slot stays `int` in `eax` and the slot. Under `option flagwidth off` the `int`
flags are upstream's one-bit `bool` in `zf` or a temporary. Three `_Bool`
flags are `bool` under both values: the first-word flag written as a `_Bool`
(gcc, `test %al,%al`) and two clang 14 -Os flags it zero-extends with `movzbl`
or writes a byte at a time and tests with `test $0x1,%sil`.

`kuna-selectarith.xml` checks option `selectarith` (default `auto`) on gcc -O2
x86-64: a `cmp; sbb; and` that computes -10 or 0 returns them as two returns,
an `sbb` from a constant that stores 1 or 2 to a global prints as `?:`, a
64-bit `sbb; and; add` returns 16 or 24 as two returns, an unsigned borrow
with its low byte cleared returns 0xffffff00 or 0, and the sum of two
comparisons, which takes three values, keeps its arithmetic. Under `option
selectarith keep` the first three print their arithmetic.

`kuna-ptrchain.xml` checks option `truthycond` (default `loadchain`) on gcc
-O0 x86-64: a pointer parameter tested as an operand of `&&` or `||` prints
`p != NULL`, or `p == NULL` for `!p`, in an `if` and in a returned chain, while
the `int`, the call and the field `s->next` beside it, a stand-alone
`if (p)` and a chain that is a loop's condition stay truthy. Under `option
truthycond on` every test is truthy.

`kuna-valuechain.xml` checks option `truthycond` (default `loadchain`) on gcc
-O0 x86-64: an `unsigned long` tested as an operand of `&&` or `||` prints
`n != 0`, or `n == 0` for `!n`, beside a pointer in an `if` and in a loop's
condition, where the pointer stays truthy. The `int` flags and the `bool` stay
truthy. Under `option truthycond ptrchain` the `unsigned long` is truthy too.

`kuna-loadchain.xml` checks option `truthycond` (default `loadchain`) on gcc
-O2 x86-64: `while (*s && *s != c)` keeps the byte it reads in a temporary that
every definition loads, and the loop's condition prints it as `v != '\0'`. A
`char` parameter decremented in an -O0 loop's condition stays truthy. Under
`option truthycond valuechain` the loaded byte is truthy too.

`kuna-ptrfromuse-faroffset.xml` checks option `ptrfromuse` on a parameter
read only at field offsets of 0x1000 or more, in an x86-64 shared object, the
same object stripped, an x86-64 non-PIE executable and an AArch64 shared
object (`tests/fixtures/field-offset-pointers/`). Reads at 0x1000 and at
0x48a0 make the parameter `void *`, as reads at 0xff8 always did, and the field
at 0x1000 in the x86-64 shared object, whose first function also sits at
0x1000, prints through the parameter instead of as `&near_leaf[a0]`. A
parameter that indexes a `.data`, `.bss` or `.text` table, named or not, stays
an integer. A fifth object has no data section at all, and its one function,
at 0x1000, reads its own record at that offset. Two more images
(`absolute.c`) pin the limits of the reading: a read of the absolute address
0x40020000 at an offset in the parameter, a byte table at the start of
`.rodata` indexed from a character (`letters[c - 'a']`), and a relocatable
object's extern table each keep an integer parameter.

`kuna-rangetest.xml` checks option `rangetest` (default `auto`) on gcc -O2
x86-64, which folds two comparisons of one value into one unsigned comparison
of a subtraction. By default an inside range on an `unsigned char` (95
values), an outside range on an `int` (30 values), a range test that is an
operand of `&&` and a returned one print as their two comparisons, while a
stand-alone test of ten values and a loop condition stay merged; `option
rangetest split` splits those two as well. `x >= -16 && x < 16`, whose range
wraps past zero, stays merged under every value, and `option rangetest merged`
prints every test as compiled. A split `||` that heads an `&&` chain nested as
the second clause of an `||` keeps its own parentheses, since that clause
prints none. `kuna-rangetest-thumb.xml` checks clang -O2
Thumb: the bound check that clang emits before a `tbb` switch table prints
before the recovered `switch` and keeps its one comparison under every value.

`kuna-chainassoc.xml` checks option `chainassoc` (default `flat`) on gcc -O0
x86-64, with two functions compiled optimized. A chain of five `&&` tests
whose last two kuna recovers as a condition of their own, the same chain of
`||` tests, and a loop's `if` of six `&&` tests whose last three nest a pair
of their own each print as one flat chain, as does the right operand of an
optimized `&&` expression, a split range test; under `option chainassoc tree`
each keeps the right-nested operand's parentheses. A `||` whose right
operand is an `&&`, and a chain whose nested clause starts with an assignment
and so prints as a comma expression, keep their parentheses under both
values. In an optimized `if (... || ((c == ':' || c == ' ') && k != 3))` the
`||` of the two characters heads the `&&` that is the second clause of the
outer chain, where it prints with no parentheses of its own, and it takes
them under both values (they were missing, so C read it as
`c == ':' || (c == ' ' && k != 3)`).

`kuna-loopexitcond.xml` checks option `loopexitcond` (default `tail`) on gcc -O0
x86-64. A loop whose head calls `next` and tests its result, then tests it
again with `stop`, prints `while ((c = next(k)) != -1 && !stop(c))`, a loop of
one such test prints `while ((c = next(k)) > 0)`, and an empty loop of a call
test and a parameter test prints as one top-tested condition. A head of two
statements, and a test that compares the call's result with a variable, keep
`while( true )` and their `if (...) break;` under both values, and a head kuna
already prints as a comma condition keeps it. Under `option loopexitcond off`
the first three print as structured.

`kuna-busywait.xml` checks option `loopexitcond` (default `tail`) on gcc -O2
x86-64. A `do` loop whose one statement calls `poll2` on a local whose address
escaped, and whose test alone reads the result, prints as the busy wait
`while (0 < (v1 = poll2(v2))) {}`. A loop whose test compares the result with
a parameter, and one whose result is returned after it, keep their `do` under
both values. Under `option loopexitcond off` the busy wait keeps its `do`.

`kuna-nesteddo.xml` checks option `loopexitcond` (default `tail`) on gcc -O2
x86-64. A retry `do r = poll2(k); while (r == -11 || r == -4);`, which gcc
lays out as an inner `do` loop of the call and the first test inside an outer
`do` loop of the second, prints as one `do { v1 = poll2(a0); } while (v1 ==
-0xb || v1 == -4);`. A second test comparing the result with a parameter, and
an inner body of two statements, keep both loops under both values. Under
`option loopexitcond off` the retry keeps both loops too.

`kuna-loopexittail.xml` checks option `loopexitcond` (default `calltail`) on gcc
-O0 x86-64. The exit tests that end a `do` loop's body print in its condition:
`do { c = next(k); } while (c != 10 && c != -1);`, a decrement before
`while (x >= s && *x == ' ')`, a counter's break before a bottom test that
calls `next`, and the later of two exit tests split by a store, while the
earlier stays in the body. A test of two conditions joined by `||` and the exit
test before a bottom test that a `continue` reaches stay in the body. A
function built with `optimize("O2")` keeps its break under `tail` and folds it
under `alltail`; under `on` the four folded tests print as structured.

`kuna-loopcalltail.xml` checks option `loopexitcond` (default `calltail`) on
two functions of the same image built with `optimize("O2")`. drained's loop,
`do { n++; c = next(k); if (c == k + 'a') break; } while (c > 0);`, which gcc
rotates so `c > 0` ends the body, prints `} while (v1 > 0 && v1 != k + 0x61);`
by default because its exit test directly follows the call; polled's exit
test follows an addition and keeps its break. Under `tail` drained keeps its
break too.

`kuna-nestand.xml` checks option `condfold` (default `auto`) on gcc -O2 and
-O0 x86-64: `if (a) { if (b) S }`, neither `if` with an `else` and nothing
printed before the inner test, prints as `if (a && b) S` when the second test
is a call or a load inlined into its comparison, and a nest under a chain
`if (a1 && a2) { if (b) S }` extends the chain in the optimized image but stays
in the unoptimized one. An `else` on either `if`, a second statement in the
outer body and an inner test that assigns its call's value first keep their
`if`s. Under `option condfold noreturn` every nest prints as before.

`kuna-sdivpow2.xml` checks signed divisions by a power of two whose
correction of a negative dividend gcc x86-64 emits as a conditional move
(`lea; test; cmovs; sar`): `x / 8` at -O0 and `x / 1024` of a `long` at -O2
print with no branch, as do `(bytes + 512) / 1024`, whose offset gcc folds
into both values, `x / 8 * 8`, which gcc rounds with `and $-8`, and a store of
`x / 256` through `mov %ah`. An add of 7 before a shift by 2 is not a division
and keeps its `if`. `kuna-sdivpow2-thumb.xml` checks gcc's two Thumb forms: an
`it lt; addlt` and an add taken out of line by `blt`.

`kuna-smodpow2-thumb.xml` checks gcc's Thumb signed remainder by a power of
two, `rsbs; and; and; it pl; rsbpl`: `x % 128`, `(x + 1) % 16` and a byte
stored back as `*p = (*p + 1) % 4` print with no branch, while the same code under `it mi`, or with a different mask on the
negated arm, computes something else and keeps its `if`.

`kuna-wsignload-a64.xml` checks that an AArch64 sign-extending byte or
halfword load into a `W` register (`ldrsb`, `ldrsh`, `ldursb`, `ldursh` in
the unsigned-offset, register, unscaled, pre- and post-index forms)
sign-extends to 32 bits and zero-extends to 64: a result read as 64 bits
prints `(uint4)p[2]`, not `(int8)p[2]`, and `ldursb w` is no longer a zero
extension. The `X`-destination forms still sign-extend to 64 bits.

`kuna-calleepreservesargs.xml` checks registers a leaf callee leaves alone:
an argument register set once before two calls of a leaf that reads it, and a
killed-by-call register kept across a leaf that only reads memory. Its control
leaves a stale register off a callee that never reads it.

`kuna-ppc32-computed-lr.xml` follows a local target stored in LR rather than
returning the input argument. Its CLI companion covers both byte orders,
conditional transfers, joins, stack reloads and ordinary ABI returns, and
compiles and executes the emitted C at O0/O2.

`kuna-stated-jump-placement.xml` checks stated computed-jump destinations
whose case labels the jump's value could never equal. A real-mode `jmp ax`
takes an offset in its code segment, a `jmp far [bx]` takes an offset in the
segment it loads, whether or not the destinations fit 16 bits, and DOS picks
the segment an MZ executable runs at. Each rejects its `override jumptable`
and keeps the unresolved jump.

`kuna-stated-jump-owners.xml` checks which stated destinations stay in the
function that holds the jump. A GCC-style `.cold` part of the jumping
function is a case, in a loaded ELF and in an XML image whose symbols are
named as written, and so is the entry of a caller-declared extent that
holds the site, beside a size-less inner symbol. A size-less exported symbol
holds no site, so a jump to its entry from an unsymbolized function is
refused, as is the entry of `ordinary` from `dispatch`. A later `function
bounds` that would make an installed destination another function's entry is
refused, and the installed set and its identical restatement stay in use.

`kuna-glibcvoidimport.xml` checks MIPS PIC wrappers that pass their pointer
to `free` without touching the argument register. Where the image's symbol
version binds `free` to glibc (`free@GLIBC_2.0` from `libc.so.6` or
`libpthread.so.0`), the N32, O32 and N64 wrappers forward the pointer, as they
do when a console declaration names the stub `free`. An unversioned `free`, one
versioned by another library or by `GLIBC_PRIVATE`, and a caller's
`void free(void)` declaration pass nothing. A console declaration naming the
stub `exit` prints `exit(a0);` and does not end the flow: the loader still binds `free` there. The same glibc image keeps
`strlen(a0) + 1`, and `sincos`, which no table declares on MIPS, keeps today's
recovery.

`kuna-gotslotimports.xml` loads GCC x86-64 shared objects whose `-fno-plt`
code calls and tail-jumps through each import's `GLOB_DAT` slot. Where a PLT
caller in the same link gives the import a `.plt.got` stub,
- `first`'s `strlen(a0)` keeps its argument, as do `release`'s `free(a0)`,
  `length`'s `strlen(a0)` and `same`'s `memcmp(a0,a1,a2)`;
- `check`'s `exit(2)` is no-return, and so it is where no stub exists.

Main printed `strlen()`, `free()` and `memcmp()`, and ran past `exit` into the
next function or unmapped memory. The PLT callers and the no-stub image's
calls stay unchanged. So do the slot calls of a last load with `option
importdata off`: there no symbol sits at a slot, so its facts park nowhere. A
strict fix with one pass. The fixtures and their recipe are in
`tests/fixtures/got-slot-imports/`.

`kuna-gotslotnoreturn.xml` loads two GCC x86-64 builds of one source, with
`-fno-plt` and with the PLT, and turns on the listing so that no-return
propagation runs. Through GOT slots:
- `die` (`exit(1)`), `die2` (`exit` on both paths) and the exported `vanish`
  are no-return to their callers;
- `g`'s `error(1, …)` ends its path, as does an `error(8, …)` whose floating
  arguments are set up after the status.

Main left all of them returning, so callers ran on into the next function.
The PLT build and two returning wrappers stay as they were: `maybe`, which
exits on one path only, and `drop`, a tail jump to `free`. A strict fix with
one pass. The fixtures and their recipe are in `tests/fixtures/got-slot-noreturn/`.

`kuna-ppc64-plt-stubs.xml` checks PowerPC64 ELFv2 shared objects whose
wrappers call `free` and `strlen` through each linker stub form: GNU ld's
TOC stub with and without the `r2` save, its pc-relative stub for Power10
callers and its `pld` stub, lld's `addis` and `pld` stubs, big-endian
ELFv2, and GNU ld's stubs for an import that both TOC and pc-relative code
call, which pc-relative callers enter one word in. Every wrapper prints
`free(a0)` and `strlen(a0) + 1`. In the assembly
fixture, `outer` calls `free` through a real stub, then an exported function
shaped like a `pld` stub, which keeps its name, and a local one that loads a
GOT entry instead of a PLT slot, which stays `sub_`. The fixtures and their
recipe are in `tests/fixtures/ppc64-plt-stubs/`.

`kuna-ppc32picimports-aggressive.xml` loads a small PPC32 secure-PLT PIC
image twice. With the catalog defaults its PIC stub stays `sub_1800`; after
`mode aggressive`, which sets `ppc32picimports abi` and which `auto` selects
for files under 500 KiB, the same call prints as the import `extra`.

`kuna-regionedgeorder-preset.xml` checks that `mode aggressive` leaves option
`regionedgeorder` off. A gcc -O0 x86-64 `set_exit_status` prints the source's
`else if (!x) x = 1;` with the catalog defaults and after `mode aggressive`;
`option regionedgeorder on` cuts the edge from that test into the function's
exit and prints `if (x) return; x = 1;`, as the preset did while it carried
the option.

`kuna-mips-float-arguments.xml` loads GCC 7.3 PIC images for N32 (both byte
orders), MIPS32r6 O32 and O64. It uses `map prototype` to check declared
arguments against GCC's registers and stack slots. On N32,
`intdbl(2,3.125,91)` passes `3.125` in `f13` and `91` in `a2`. On O64,
a double after an integer occupies `a1`. N32's ninth `float` sits at its stack
slot's low address. R6 O32 passes a float after an integer in a GPR word, and O64 puts a
variadic call's named double in `a0`. Structure and union result pointers consume
`a0` on both old ABIs. O64 wrappers also forward one or two FP registers to
undeclared sinks. The declared callees read the same positions. Main
read `a0`, `a1` or an unset slot for each of these. An N64 build of the N32
source and two controls already right on main stay unchanged. A strict fix with
one pass. The fixtures and their recipe are in `tests/fixtures/mips-float-arguments/`.

`kuna-mipsimportdecl.xml` loads original GCC O32 PIC callers and DWARF call
sites with retained ELF relocations. It checks forwarding through a linked
C declaration, a nested C++ namespace, lvalue and rvalue references and
a typedef of void. An assembler-renamed reference and a discarded caller
leave unrelated imported results intact. Other controls cover legacy MIPS
linkage names, an unterminated parameter list, floating and multiword inputs,
versioned imports, a class member and two GOT slots sharing a destination.
A Debian N64 C library calls `memcpy` and `strlen` through GCC's builtin
declarations, filed under `<built-in>` at line 0. They keep their library
arguments, while prototyped declarations on real lines in the same image bind.
The source and build recipes are in `tests/fixtures/mips-import-flow`.
The C source-name case forwards two arguments. A CLI probe links the same
objects without call relocations and checks that the declaration leaves
arity open. A profiling-only unit in the linked image preserves the
arguments and results of two returning imports, including a call inlined
into a typed caller. A C23 variadic declaration keeps all three call arguments
when another unit gives the same import a fixed prototype. A Debian N64 C
library calls `errx` and `err` through their variadic C declarations. The
library prototypes keep the format arguments, while a fixed declaration in the
same image binds.

`kuna-mips-octeon-elf32-o64.xml` loads big-endian Octeon ELF32 images without a
target: one declaring O64, one declaring no ABI with GCC's `.mdebug.abiO64`
marker, and one declaring no ABI at all. Each now loads with the Octeon O64
model, so `bbit0` keeps the CRC's bit-15 test and `describe` passes its five
arguments, the fifth from the stack slot at SP + 32; they used to load as
generic MIPS32, which read `bbit0` as a COP2 load and stopped at `sd ra`. A
generic MIPS image with the same encoding keeps its COP2 load. A strict fix
with one pass. The fixtures and their recipe are in
`tests/fixtures/octeon-elf32/`. A little-endian N32 object from
`tests/fixtures/mips-weak-imports/` exercises a refused load. Its diagnostic
names both the ELF machine field and the generation in the ABI record.

`kuna-narrowed-call-input.xml` checks a call through a typed field whose
argument was narrowed to two bytes before the field's prototype was forced on
the call: the function decompiles and passes the sum widened to the parameter.

`kuna-expandload-opsize.xml` checks the final IR of a byte flag test that is
widened into a test of a declared record's 4-byte field: the AND and the compare
it feeds are 4 bytes wide, both for `cmp al` after `and eax` and for `testb`.

`kuna-calleefilledarg.xml` checks that a call to a stub that loads one of its
own argument registers (`adrp x1; ldr x1,[x1]; ... br x16`, the Objective-C
selector-stub shape) keeps the receiver, a stack address, a buffer and a count
the caller staged after that register, and that the stack object's loads after
the call are not folded. A stub that does not fill the register keeps the
one-argument positional rendering, and `option calleefilledarg off` restores it.

`kuna-calleefilledarg-ctramp.xml` checks that a C function that fills `rdi`
and `rsi` and tail-calls through a function pointer keeps the positional rule:
the `idiv` remainder a clang -O0 caller leaves in `rdx` is not passed to it.
Only an `objc_msgSend$<sel>` selector stub steps over the register it fills.

`kuna-pacmodifier-arg-a64e.xml` checks that the blended modifier an arm64e
caller builds in `x8` for a hidden `pacda` is not the next call's first
argument, with the modifier computed and folded to a constant. A tagged
address and a result buffer in `x8` are the controls.

`kuna-aif-slot-edges.xml` compares stock and section-relative AIF inventories
on stripped x86-64 and MIPS32 ELFs. The six-byte x86 grid covers padded
entries, section boundaries, overlapping decodes and terminal padding before
zero fill. The four-byte MIPS grid checks both direct and padding-adjusted
entry candidates with delay slots. The fixture languages reuse the stock
decoders and calling conventions through the stage corpus's `specs/` directory.

`kuna-gapwalk-callee.xml` checks that a function called directly only from
functions the gap walk (`aif`) finds is in the inventory too, on a stripped
static AArch64 image without `.eh_frame` whose two callers are reached only
through a function-pointer table.

`kuna-gapwalk-switch.xml` checks that the case blocks the gap walk takes for
functions do not turn their switch into a call table, on a stripped i386 image,
and that the `pop` after a function's opening `call .+5` is no function.

`kuna-gapwalk-loop.xml` checks the same for a switch without a stack frame, whose
case blocks go back into the loop around it.

`kuna-gapwalk-tailtable.xml` is the counterpart of both: six functions reached only
through a range-checked table of tail calls, on a stripped x86-64 image, stay
functions, because nothing shows that they are blocks of the dispatcher.

`kuna-gapwalk-backtable.xml` checks the same for handlers that tail-call their
dispatcher when the dispatcher is in no function list, so that the jump back looks
like a loop of the function before it.

`kuna-gapwalk-misread-thumb.xml` checks that a call spelled by a Thumb function the
gap walk read as A32 adds no function to a stripped interworking image.

`kuna-thunkentry-next-function.xml` checks that a function whose whole body is a
call to the function right after it is a thunk and not a program-counter read.

`kuna-falseentry-pic-pool.xml` checks that a number in the literal pool of a
position-independent Thumb image is not read as a code pointer, which cost the
function behind the address it spells its entry.

`kuna-falseentry-relocated-pool.xml` checks that such a word is a code pointer
when a dynamic relocation covers it, packed (`.relr.dyn`) or not.

`kuna-sparc-call-continuation.xml` checks that raw-image discovery follows
the continuation of a SPARC delayed call inside its caller, without adding
it as a third function beside the caller and callee.

`kuna-sparc64-large-frame.xml` checks that AIF can find a large frame
without a matching trained fingerprint. Mismatched temporaries and an
uncorroborated frame-shaped byte sequence are not entries.

`kuna-sparc32-call-gap.xml` checks that a terminating call in a speculative
gap body does not consume the following independent entry.

`ghangr-rustfmtconstructor.xml` checks one exact Rust Arguments constructor
return to stderr, preserves its once-only producer and constructor, and retains
stdout, option-off, body/version refusals and ordinary optimized formatting.
The fixtures are independently authored, non-executable static input.

`ghangr-go-paniccheck-return.xml` checks that a returning Go panic helper
falls through to the terminal `runtime.gopanic` call. It also checks the
helper's conditional throw and shows the caller's sentinel with the known
no-return analysis disabled.

`ghangr-go-mcall-resumption.xml` checks the continuation after a Go scheduler
switch, independent terminal propagation through a lookalike wrapper, and
explicit function and call-site overrides.

`kuna-go-atomic-return.xml` checks exact AMD64 Go direct-return atomic additions,
including old-value, flag, branch, memory-effect and width refusals. The same
bytes retain C/Rust rendering and the non-Go source control.

`ghangr-go-abi0-model.xml` checks recovery of a Go stack-input leaf and the
arguments passed by both call orders. It also checks the disabled option,
an ordinary name lookalike, a wrapper with stack results, the signal
trampoline and two linked runtime functions with private or foreign exits.

`kuna-extrapop-function.xml` checks that `option extrapop 12 g` makes a caller
of the `ret 8` function g see both pushed arguments popped, so a later `[esp+4]`
reads the caller's own argument. A second caller reaches g through a register
and sees the same pop. A third calls h, declared with `parse line extern int
h(int a);` and then given `option extrapop 12 h`, and sees both popped, since
the declared prototype carries the extrapop set on it, as upstream's does.

`kuna-dwarfpop.xml` checks a MinGW GCC i386 PE whose DWARF declares
`__cdecl` callees without naming a convention. A call to `clear` (`ret`, and a
call to the import `puts` that leaves its stack pointer unproven) on one of two
paths that merge before a call to `copy` leaves `copy` its caller's own `ptr`,
and a local struct cleared by `fill` and handed to `query` is read back
as the fields `query` wrote, with no outgoing argument stored into it. Before
the fix the declaration's arity was taken as bytes the callee pops.

`kuna-dwarfpopsettle.xml` checks the same kind of PE where a corrected pop
would sit among guessed ones. `smtp_send` calls `lstrcpyA` and `htons`
through registers and two GCC-local functions that take their arguments in
registers, and keeps `lstrcpyA(rcpt_domain,&rcpt[1])`. `setfuncs` calls
`checkstack`, written in assembly without debug information, between
declared callees, and keeps its three arguments. Before the fix `lstrcpyA`
lost both arguments and `checkstack` read its last two as one.

`kuna-varargstale.xml` checks a MinGW i386 PE whose calls line up only once
every pop is right. `setfuncs` keeps `error`'s argument written over the
`double` an earlier call took, `errorfb` and `lexerror` (both -O0) give each
variadic call only the arguments their formats take instead of an earlier
call's, and `conv`, which frees its call's argument with `pop edx`, returns
its pointer instead of `CONCAT44`, as do `next1` and `pcallk`, whose epilogue
pops their last call's argument slot into EDX. `tempo` passes the variadic
`trace` two pointers in slots its next call writes a `double` across; they stay
two arguments and the `double` stays one. `wide` passes `trace` a `double` and
a `long long` (`%lld` and `%I64d`) from a struct in the slots an earlier call's
`double` covered, and each stays one argument. `setloc` (-O0) calls the
`setlocale` import through EAX after two declared callees whose returns prove
their pops, and passes it `locale`, not the earlier call's last argument.
`wide_ld` passes `trace` a `long double` (`%Lf`) after a `double` call, and it
stays one argument instead of a 4-byte and a 6-byte piece. `strlist` passes
`vjoin`, which walks a NULL-terminated list of strings and has no format, the
strings `"%lld"`, `s` and `NULL`; `s` and `NULL` stay two arguments. The last
assertion loads an x86-64 ELF, `varargstale_ld_x86_64`, whose `human` passes
`sprintf` a stack `long double` like coreutils `human_readable`, and checks that
each `sprintf` there takes it as one argument: the rules are x86-32 only. Every assertion but the eighth, which
pins the `double`, fails without the guards.

`kuna-sehthiscall.xml` checks a clean-room PE written after MSVC 8's `/GS`
SEH prologue and epilogue. Five `__thiscall` methods link an SEH frame, call
`__thiscall` helpers that end in `ret 8`, and call a destructor that reaches
an import. The first three free through `operator delete` (`__cdecl`) or
`?Release@@YGXPAX@Z` (`__stdcall`). The purge walk reads each import's pop
from its declaration, so the destructors settle and the methods' calls use
proven pops. Each method keeps its stack parameters, reads them instead of
the SEH state slot, restores `fs:[0]` from the saved link and passes no
`/GS` cookie (GH-2121). The other three destructors are framed. One reaches
`std::_Throw_C_error`, which the PE no-return list names; one reaches
`?Fail@@YAXH@Z`, which does not return and is on no list; the third reaches a
`__fastcall` import with a `float` parameter. In no case may the declared pop
make the helper a stack mover (#8-#10). Main fails #1-#6, and a walk that
takes a declaration for proof fails #9 and #10.

`kuna-gscookie.xml` checks a clean-room PE written after the x86 CRT's `/GS`
cookie check and `std::thread`'s launch helper. The check's failure jump goes
to `__report_gsfailure`, which records the caller's context after an unread
Win32 call, so a walk through it stated no stack extent and the trial test
took the caller's lowest local as a second argument. The purge walk now
recognizes the check by shape and ends the path at that jump. The launch
helper's `std::_Throw_Cpp_error` calls print `// no-return` (#1), and both
the launch helper and a plain `/GS` function pass the check only the cookie
(#2, #3). A function calling the check through an incremental-link stub does
too (#4), and a look-alike whose jump goes to a function that reads its stack
argument keeps that argument (#5). Main fails #1 to #4; listing the throwers
without the shape fails #2 to #4; matching the shape only at the walk's entry
and taking any jump target for the report fails #4 and #5.

`kuna-varargsave.xml` checks option `varargsave` on gcc -O2 x86-64 variadic
functions. `report` and `scaled` hand their `va_list` to a callee, so the
register-save prologue folds: they print `...` after their named parameters
(`scaled` keeps its named `double`) and no `if (al)` block. `firstd` reads its
saved `xmm0` slot itself and `dsum` indexes the save area through a register,
so both keep the stores. The off run prints `report` with fourteen parameters.

`kuna-homespill-win64.xml` checks that a Windows x64 function keeps the
parameters it spills to their home slots in MSVC /Od's prologue. `caller`
stores `ecx`, `edx`, `r8d` and `r9b` and reloads only the `r9b` slot, to pass it
fifth of nine arguments; it keeps four parameters, also after `map prototype`
declares the callee with four and the reload is dead (it printed `void` then).
`unused2` spills two parameters and reads neither. `negatives` stores `rbx`,
`r8` into `rcx`'s slot and a zeroed `r9`, and `reused` spills `rdx` and then
keeps a local in its slot; both stay `void`. `vararg` (MSVC /Od, taking the
address of `rdx`'s slot for `va_start`) and `spillhigh` (gcc -O2, saving `rdx`,
`r8` and `r9` without one) keep only their named `char *` parameter.

`kuna-condexe-heritage.xml` checks that conditional execution removes a re-test
whose block holds unread flag writes once the register space has had a heritage
pass (`deadcode delay register 50` keeps those writes alive). Before the fix the
second `if (x)` stayed.

`kuna-spillptr-loadguard.xml` checks a stack array element written directly
and read only through a pointer the function keeps in a local (gcc -O0 stores
`p = &st[0]` and reloads it for each `p[i]`). Before the fix the indexed
LOAD got no guard on the stack's first heritage pass, so the store and the
`if` around it were removed from the two functions that read through `p`,
and a gcc -O0 `va_arg` loop lost the prologue's stores to the register save
area it reads through the `va_list`. All of them are now kept, and `p` does
not survive as a variable.

`kuna-piececover.xml` checks a gcc -O0 byte swap inside a stack `long`: the
old byte 5 is read after a 6-byte write that replaces it. The merge tested the
copy that keeps that old byte against the slot's byte pieces using Covers that
were never rebuilt after the pieces were created, so the copy was merged back
into the slot and the printed C read byte 5 after the write. It is now saved
before the write and byte 7 takes the saved value.

`kuna-inflatecover.xml` checks a gcc -O0 halfword swap inside a stack `long`:
an expression over halfwords 3 and 1 is used after a write of the low half that
replaces halfword 1. `ActionMarkImplied` tested the expression against the
slot's pieces with Covers it did not rebuild, so the expression was printed at
its use and read halfword 1 after the write. It is now saved before the write.

`kuna-looptest-order.xml` checks the ordering test of option `looptest` on four
x86-64 counted loops whose latch tests `!=` behind a guard that tests an order.
A count down to zero prints `while (n > 0)` and a byte walk to `&p[n]` with a
signed `n` prints `while (p < end)`, both without the guard. A step of 2 against
`n` (an odd `n` is never met) and an end pointer computed as `a + (n - 1) + 1` in
32 bits (far past `a` at `n == 0`) stay guarded do-while loops.
`option looptest binary` restores the guards and `!=` tests.

`kuna-looptest.xml` checks option `looptest` on six x86-64 loops laid out as
gcc -O2 rotates them. A pointer loop whose `n == 0` guard returns separately, a
counted loop wrapped in `if (n > 0)` and a list walk whose test reads the copy
of the next pointer print `while (c)` with the guard gone; `i = 0; do ...
while (i != 16)` prints `while` because its entry test folds to true. A guard
`n > 0` in front of a `!=` latch prints `while (i < n)` (the ordering test), and
a retry loop whose test reads a body value stays do-while. `option looptest
binary` restores every do-while and guard.

`kuna-looptest-zerotrip.xml` checks the guard drop of option `looptest` on gcc
-O2 x86-64 loops whose skip path has its own copy of the code after the loop.
A sum that returns `0.0` when skipped, a byte comparison that returns `0`, a
list count whose skip path calls `report(NULL, 0)` and a bucket walk whose
else arm sets its counter to 0 print `while (c)` without the guard, as does a
pair of counted loops sharing one counter register: each skip path is the exit
path with the carried variables at their start values. Controls whose skip
path returns `-1`, calls `report(head, 1)`, sets `-1`, or keeps a parameter the
loop would overwrite keep their guards. `option looptest binary` restores every
guard.

`kuna-looptest-init.xml` checks the initial values of option `looptest` on gcc
-O2 x86-64 loops whose guard's skip path delivers the value the loop
overwrites. `eof = 1; while (!st[0]) eof = step(st);`, rotated into `if
(st[0]) return 1; do ... while (!st[0]); return v1;`, prints `v1 = 1;` and
`while (!*st)` without the guard, and a list walk whose skip path stores 0 and
returns 0 where the exit path returns the last call's result prints `v1 = 0;`
ahead of `while (p)`. A sum the loop carries is unchanged, and a loop whose
body stores the variable before its first write keeps its guard. `option
looptest binary` restores the guards.

`kuna-looptest-entry.xml` checks the top tests of option `looptest` that need
no guard drop, on gcc -O2 x86-64 (one function at -O0). A polling loop with an
empty body prints `while (poll_busy()) {}`; counted loops whose guard reads a
field loaded in the `&&` block before it, or loaded before a store to the field
next to it, and one whose counter lives in the frame because its address is
taken, lose their guards; a walk from `s + 8` to `s + 0x48` tests at the top;
and a loop whose test recomputes the next row pointer prints the carried
pointer. A test of a body value, an unoptimized function's frame counter and a
walk to a pointer argument stay do-while loops. `option looptest binary`
restores every do-while.

`kuna-looptest-address.xml` checks clang -O1 x86-64 loops whose test reads through
the stepped pointer: a first field, a first field compared with 0 and an element of
an array that is the first field. Each keeps its bottom test (`while (v1->k)`),
where the plan printed the pointer itself (`while (p)`). A test that compares the
pointer prints at the top.

`kuna-switchmerge.xml` checks option `switchmerge`: two AArch64 range-checked
jump tables on one selector, the second reached when the first's range check
fails, print as one `switch` whose holes take the one `default:` arm. In `f`
the first table's holes jump to the default code (`case 0x43: case 0x46:` and
an inner `default: goto` before); in `g` they go to the second table. The off
run keeps the nested form.

`kuna-switchmerge-values.xml` checks two rules for jump tables. Under option
`switchmerge`, an AArch64 table whose holes go where its `default:` code sends
them (through `x == 0x60` and `x == 0x70` tests that fail for the hole values)
prints no label for the holes: in `f` the holes jumped to a block the default
code also reaches (`case 0x43: case 0x46: goto`), in `g` they left the switch
(`break;`). The off run keeps `f`'s labels. `h` checks that `jumptablemax`
caps a guarded table's distinct arms, not its entries: an 1100-entry
range-checked table with four arms prints as a switch, not as `jump-as-call`.
`p` (clang -O2) keeps its hole labels: the arm before them ends in a jump to
the code after the switch that prints as nothing, so it runs into them.

`kuna-switchmerge-split.xml` checks two more `switchmerge` rules on AArch64
tables. In `k` a range test splits the selector between two range-checked
tables whose defaults both jump to the same code; it prints as one switch with
both tables' labels and one `default:`. In `m` the default arm starts with
`if (x == 0x60) return ...;`, which prints as `case 0x60:`. The off run keeps
the `if` forms.

`kuna-switcharmorder.xml` checks the order a switch prints its arms in and the
`default:` arm of a void function's tail switch. `force_str`'s `default:` arm
ends in a call to the no-return `die` and prints after the cases, with nothing
after it; it used to print between `case 0:` and `case 1:` and fall into
`case 1:`. `enable` ends with a switch the source gave no `default:`, so the
`default: return;` the duplicated epilogue leaves is not printed; `option
voidtailreturn off` keeps it.

`kuna-loweredswitch-small.xml` checks that small compare-lowered switches
re-roll by default. `nid_name` loads each case's string before the compare that
selects it and shares one `ret`; the switch is installed along the raw paths of
the compare tree and every case returns its own string. `enable`'s chain of
three tests with a body each re-rolls; the two-test chain in `two` stays an
`if` unless `option loweredswitch linear` is set, and `option loweredswitch
off` keeps the compiler's chain. `colon` (openssh `misc.c`) keeps its loop: re-rolled,
its arms continue the loop and the structurer lost the loop to gotos, so the
switch is withdrawn. The selector stays `int`, and `kind`'s labels over a
`char` print as character constants.

`kuna-switchcond.xml` checks that a folded switch is never printed where a
condition belongs. In gcc -O0 x86-64 `scan`, a jump-table switch inside a
loop, every case continues the loop except one that runs an inner loop first.
The region structurer folded the switch before that inner loop and printed
`if` on its own line followed by the whole switch a second time. The inner
loop now prints inside its case and the switch prints once.

`kuna-dropjump.xml` checks that a loop's null test in front of a switch is
printed. In gcc -O0 x86-64 `fd` (sparse cases, a compare tree that
`loweredswitch` re-rolls) and `fg` (dense cases, a jump table), the null test
jumps to the loop increment that the `continue` arms run, and no arm leaves the
switch otherwise. The region structurer folded the increment into the switch as
a case entered only from it, which moved the null test's jump onto the switch,
and both functions printed the switch with no null test. Each function now
tests the entry before reading it, and since the `loweredswitch` keep pass
counts a switch's own arms once, as arms, `fd` keeps its re-rolled switch: both
print `if (!a0[v1]) continue;` in front of a switch with a `default:` arm.

`kuna-callkeep.xml` checks values gcc -O2 keeps in EAX across a call to a
local function it knows never writes EAX (`-fipa-ra`). The callee writes only
memory and the flags (`w_mem`), calls such a function (`w_outer`) or calls
itself (`w_rec`); the read after the call printed as the void callee's
result and lost the caller's sum. Each caller now doubles the sum it kept.
The controls write EAX on every path (`w_quot`), through the function they
call (`c_wrap`) or on one path (the hand-written `a_maybe`), and their
callers keep reading what they read before. `k_keep` returns the value it
kept across `call w_mem; ret`; at a tail call no value is kept.

`kuna-floatlane.xml` checks clang and gcc -O2 x86-64 functions that return a
`float` the last instruction writes to the low lane of `xmm0` above bytes left
over from before: a `double` converted in place (`cvtsd2ss xmm0,xmm0`), on one
path or both, beside a path that returns the float argument untouched, and
gcc's `pxor xmm0,xmm0` before `cvtsd2ss`/`cvtsi2ss`. Each returns `float4`; a
`double` and a two-float aggregate one `cvtpd2ps` writes keep their 8 bytes.
A function that tail-calls such a function returns its float only in a
`decompile-all`, which knows what each callee returns; the console decompiles
one function at a time, so the kuna-cli test
`a_tail_call_returns_a_float_callee_result_in_the_low_lane_of_xmm0`
(`floatlane_calls_x86_64.s`) checks it.

`kuna-signmask.xml` checks clang and gcc -O2 x86-64 functions that negate a
`float` or a `double`, take a float's magnitude or copy a sign onto it with
`xorps`/`xorpd`/`andps`/`orps` and a 16-byte mask in read-only memory, the
sign or magnitude bits in every lane (clang) or in the low lane only (gcc):
each returns `float4` or `float8`, and the loads and the negated sum print
`-*a0` and `-(a0 + a1)`. gcc's two-lane `_Complex float` negation keeps its 8
bytes, and an integer vector sign flip (`pxor` before `pcmpgtd`) its integer
return. With the mask's range marked volatile, `neg_c` reads it and nothing
folds it.

`kuna-indexedfloat.xml` checks clang -O2 x86-64 functions that return a
`float` they load by index through a parameter (`movss xmm0,[rdi+rax*4]`), a
member of a record's float array among them: each indexes a `float *` (a
`double *` for a `double`) and returns the float its load reads, with no union
reinterpretation of an `unsigned int` element, while an
element returned in `eax` (an `unsigned` array, the integer member of a
union, a function that leaves a float dead in `xmm0`) keeps its element
pointer. `kuna-indexedfloat-a64.xml` checks the same on AArch64
(`ldr s0,[x0,w1,uxtw #2]`).

`kuna-preparedreturn.xml` checks calls on the other arm of a branch a return
value was placed before, where the first argument register is the return
register. GCC's PPC32 stack-protector epilogue printed
`__stack_chk_fail_local(v3)` for the hidden handler the image defines; a call
takes nothing once the callee's body shows it takes no argument register.
The authored PPC32 and AArch64 callers pin that and its limits: a callee that reads
the register, an undeclared external, a callee whose result the caller reads,
one that reads a later argument register, one that hands the register on to a
local function, a value computed or copied into the register on the calling arm, and a double
the callee stores from `d0` all keep theirs. Two
ARM functions that return `r0` conditionally ahead of a tail call to a callee
that overwrites it printed `void`; each returns its value or the callee's.

`kuna-argkeep.xml` checks argument registers gcc -O2 loads once and keeps
across a call to a local function it knows never writes them (`-fipa-ra`).
The later call lost the register and every argument after it, and the earlier
call printed it as its own (`tally(v2,7,9); take3(v2)`). The earlier callee
is a leaf that writes memory directly, stores, or computes only, or calls
another function; the reader's walk may be abandoned after it reads the
register. Each later call now gets its arguments and the earlier call loses
the ones it only carried; a value gcc keeps across the later call for itself
is not that call's argument. The controls are a callee that writes the
register through the function it calls, and a variadic reader, which only
stores the registers past its count and keeps today's output for them.

`kuna-jumptableslots.xml` checks the slot bound on a guard-bounded table past
`jumptablemax`. gcc -O2 guards `x <= 0x28ff` and indexes a 41-entry table with
`x >> 8`, so the guard admits 0x2900 values over 41 slots. The table stays a
computed call instead of a switch with a `case` label for each value of `x`.

`kuna-bytemap-noguard.xml` checks MSVC-style two-stage jump tables in four x64
functions (kuna #1157): a byte map names a row of image-base-relative offsets
that lie directly before it, and the first three repeat their bounds check on
both arms of a branch before the dispatch, so no guard bounds the map's index.
The table used to keep all 256 values of the map byte, and row 3, read from the
map's own bytes, sent the flow to code elsewhere in the image; each table now
ends at its map. `cmp_nodes` has a second dispatch that reuses the index
unchecked. `cmp_folded` reads its map at `map - 2 + tag` and keeps its last real
row, which lies past that folded base, because it lands in the function's own
code and holds an offset rather than map bytes. `cmp_bytetag` indexes a 16-byte
map with a byte tag, whose values are proven over all 256 tags and so take in
the byte after the map. `cmp_coldrow` reads a 28-row table at `map - 0x61 + c`
with no bound, and its row 10 lands in a part split off below the entry, as gcc
places a `.cold` block: that row is real, so the table keeps it and ends at row
28, the first read from the map. One pass, no option. Source:
`fixtures/kuna-bytemap-noguard.asm`.

`kuna-switchfirstslot.xml` checks a switch in a loop that is entered with a
constant index: the word of the table that index selects is followed first, and
the case it leads to brings flow back to the dispatch with the whole range.
`kuna-switchfirstfar.xml` checks the same switch with its cases out of a table's
reach: the jump stays unresolved and says so. `kuna-switchfirstfarword.xml` checks
it with a table of addresses, and `kuna-switchfirsttag.xml` where only the alignment
of the destination puts the case out of reach.

`kuna-parttable.xml` checks a jump through a table of functions with an entry
inside the index's bound that is not in the file: filled by a relocation of an
import, by a store, or a null between two functions. It stays a call through the
table, where it was a call of the one entry that was read. A table whose rows end
in nulls and a switch whose mask is wider than its table are still switches.
`kuna-parttable-labels.xml` checks that two more such tables stay switches: the
labels of a computed `goto` in writable memory, and an object file's constant
table in `.data.rel.ro`. `kuna-labeltabletail.xml` checks that such a table ends at
its last label where a dynamic section follows it, whose small numbers were read as
addresses, and that a table whose index the code checks keeps every row.

`kuna-hiddenret-negative-a64.xml` checks that a small negative number left in `x8`
is not the first argument of a call to an unknown function, while the address of a
global there still is.

`kuna-switchsingle.xml` checks that a jump table whose four entries all name one
block becomes straight-line code with the "all go to same destination" warning
instead of a `switch` with only a `default` arm.
The conditions around a one-destination jump, and the code behind them, are still
printed (#4, #5).

`kuna-switchlooptop.xml` checks that the top of a loop does not become a case of the
switch at the loop's bottom when a goto took the loop's other entry. Before, the
decompiler ran until memory ran out.

`ghangr-call-argument-extensions.xml` checks explicit and missing parameter
contracts. The CLI companion executes complete emitted C, Go and Rust callers
and callees, covering zero extension, sign extension, signedness and store canaries.

`ghangr-rust-boolean-expressions.xml` checks bitwise expressions over merged
Boolean locals. Its CLI companion executes complete emitted C and Rust functions
against independent result formulas, callback traces and store canaries at O0/O2.

`ghangr-scalar-call-results.xml` checks the no-record and explicit-prototype
controls for narrowed scalar calls. The CLI probes exercise callee-first recovery;
the native companion compiles and executes complete emitted C, Go and Rust callees
and callers across signed, unsigned, Boolean and full-width results.

`ghangr-rust-boolean-conversions.xml` checks byte-to-Boolean casts, masked values
and narrowed callback results. Its CLI companion compiles complete C and Rust
output under the same asserted prototypes and checks every byte value and call
counts. The original fixture is only decompiled.

`kuna-arm-stored-double.xml` checks ARM hard-float double parameters that a
gcc -O2 function only stores to a global, in ARM and Thumb. `vstr d0,[r3]` to
the global's address becomes a copy of `d0` into it, the only read of the
register; that copy reads the whole double, so `put_g`, `put_gv` and `put_two`
take their doubles instead of reading an uninitialized `d0`, and the float
control `put_gf` is unchanged. `put_ref` stores its double to a stack slot whose
address it passes on, `sel` and `zero_if` store a double that a select or an if
merges first, and an authored `put_mmio` writes `d0` to a range the script marks
volatile; each keeps its double. An authored `scaled`, glibc's `printf_size`
shape, writes `d5` only in a loop and stores it only on the paths where the loop
ran, so it takes no double parameter.

`kuna-arm-opaque-double.xml` checks option `armfloatargs` at gcc -O2 calls whose
callee nothing describes: undefined symbols in ARM and Thumb objects, imports
behind PLT stubs in a linked shared object, and a function pointer. A double the
caller computes, loads, converts or moves into a `d` register for the call is
passed, which `armfloatargs off` drops with the computation, and the AAPCS-VFP
back-fill slot below such a double is not filled. An earlier call's result, an
entry `d0` the caller only forwards and a stored double are not passed, as for
`s0` and `r0`, and a callee whose body never reads `d0` receives nothing. Authored
glibc shapes keep their prototypes: a float computed into `s0` beside the
caller's `s1` is no double, and a double the function returns is no argument of
the no-return call it makes on another path. gcc -O0 objects compute their
arguments in scratch registers that still hold values at the call, and those
leave `s1` the back-fill slot, so no call takes it and no caller gains a float
for it. Authored glibc strtod shapes share one `__stack_chk_fail` call between a
path that leaves the entry `d0` and one that leaves the result; a call that does
not return takes no double.

`kuna-calleefloatreads.xml` checks calls to callees with no prototype that
read a float argument register: an x86-64 `xmm0` written after a `pxor`, an
ARM hard-float double forwarded or computed in `d0`, and a variadic callee
that must not receive a leftover `xmm0`.

`kuna-revisitcalls.xml` loads the committed gcc -O2 -mavx2 `floatcalls`
fixture and decompiles `kills`, whose four float call results each reach a
store of a global. A later heritage pass revisits the eight-byte `XMM0_Qa`
after the first narrowed each call's creation of `xmm0` to the four bytes the
store reads; each call keeps that creation, joined into one write of the range
after it, so no store reads the value from before its call and every result is
stored or summed. Its CLI companion,
`tests/cli/floatcalls-stated-float-results-reach-their-readers.json`, checks the
same fixture under the default callee-first `decompile-all`, where stated float
returns reach callers that move `xmm0` whole.

`kuna-guardrunjoin.xml` loads the committed gcc -O2 `guardrunjoin` object and
decompiles `ach`, whose tail call reads the eight-byte `XMM0_Qa` after the
function wrote its low lane apart from the rest. Heritage joins the two halves
for that read in front of the call's guard INDIRECTs, not between them and the
call, so the call keeps its output and the function returns it instead of a
variable nothing assigns.

`kuna-flexarray.xml` declares `struct Packet { int4 len; char data[]; }`, whose
trailing flexible array member the C grammar once refused, and a prototype taking
a `Packet *`. gcc -O2 x86-64 code that reads the byte past the header prints as
`p->data[0]` under the declared signature.

`kuna-arrayparam.xml` states three prototypes whose parameters are arrays of
unknown size, which the C grammar once refused: `char *const v[]` through
`map prototype`, `int4 m[][4]` and an unnamed `char *[]` through `parse line
extern`. Each is the pointer C adjusts it to, so gcc -O2 x86-64 code reading
`v[1]`, `m[i][2]` and the third pointer prints under the declared signatures.

`kuna-callproto.xml` checks a tail jump through a variadic function pointer with
nothing stated, with a call-site prototype, and with one parameter placed in a
register. Its CLI companion covers both decompile surfaces and the rejection of
an address that is not a call.

`kuna-e500-call-slots.xml` checks the first stack argument at `8(r1)` after
`stwu` allocates the frame. It compares disabled and automatic call-overlap guards
`kuna-callprotocast.xml` states a prototype at a call through a slot declared as
another function pointer: that call casts the slot, and a slot that already has
the stated type is called without a cast.

`kuna-e500-call-slots.xml` compares disabled and automatic call-overlap guards
for scalar arguments and results inside e500's wide registers, and decompiles a
conditional tail-call wrapper with `exclusivecallret` off and on. The CLI tests
cover both byte orders and execute the recovered wrappers.

`kuna-stackalloc.xml` contrasts the raw dynamic-frame reference with allocated
backing storage. Its CLI companion covers 32- and 64-bit Windows compilation,
conditional and repeated allocation, scoped VLAs, and page-probe loops, with
native Linux comparisons of recompiled C at O0 and O2.

`kuna-callwide.xml` loads the committed sealed MIPS32-BE ELF and checks the
four-byte OFF result against the proved eight-byte result and high-piece callers.
Its CLI companion executes the original bytes and untouched emitted C/header
under MIPS QEMU at O0/O2, including selected exports, workers and streaming.

`kuna-maxlinewidth.xml` checks that `option maxlinewidth 40` breaks a long
prototype and return statement at 40 columns, while the default prints each on
one line.

`kuna-stack-byte-copy.xml` checks pushed scratch bytes, partial reads and a
saved snapshot under the stack store guard. Its CLI companion compiles
and executes the exact C at O2 in default, stackviews and stackalias modes, and checks
that larger and data-dependent loops retain their control flow. The authored
assembly also includes a sequential overlapping-copy control.

`kuna-stackpointerfields.xml` checks that naming a logical frame object preserves
pointer-field dereferences. Its CLI companion executes the native fixture and the
unnamed and named C with GCC and Clang.

`kuna-stackversions.xml` checks conditional frame-pointer publication, a four-byte
seed and a real cached word. Its CLI companion executes an aliasing counterexample,
fast/growth branches and the cached return with GCC and Clang at O0/O2.

`kuna-stack-float-snapshot.xml` checks cached float lanes consumed by integer
bit operations and native float arithmetic. Its CLI companion executes both
Point lanes and a numeric conversion against the emitted C with GCC and Clang.

kuna-owned datatests derived from **real, open decompiler issues** (sourced from the
PHADE issue dataset), each demonstrating that the issue is fixable through the kuna
stage model (`docs/phases.md`): a named sub-stage decision point,
controlled by a durable P0 assertion, instead of a hardcoded heuristic.

These run with the same upstream harness as `tests/datatests/` but from a
separate directory so the upstream baseline (`docs/baseline.json`) is never touched:

```bash
make test-stages
# or, directly:
decompiler/target/release/kuna test --datatests --datatests-dir tests/stages \
    --baseline docs/baseline-stages.json
```

After adding a testcase, re-record the stages baseline (never `docs/baseline.json`):

```bash
decompiler/target/release/kuna test --datatests --datatests-dir tests/stages \
    --save-baseline docs/baseline-stages.json
```

## Testcase conventions

Each `.xml` is a standard `<decompilertest>` (bytechunks + console script +
`<stringmatch>` assertions) and must document in a leading comment:

- the **upstream issue** it derives from (`GH-<n>`),
- the **stage / sub-stage** (new model) that owns the decision,
- the **P0 assertion** exercised (e.g. an `option ...` command),
- which asserts prove the **bug reproduces** (default pipeline) and which prove the
  **stage-level intervention fixes it**.

A testcase that can only be made to pass by patching decompiler *behavior* (rather
than exposing a decision) is a negative result for the stage model and belongs in the
writeup, not here.

## Current testcases

| File | Issue | Stage / sub-stage | P0 assertion |
|---|---|---|---|
| `gh558-compareform.xml` | [GH-558](https://github.com/NationalSecurityAgency/ghidra/issues/558) | S3 simplification quiescence (`canonicalcompare`) → S9 presentation (`presentcompare`) | `option compareform canonical\|original` |
| `gh558-arraynotation.xml` | [GH-558](https://github.com/NationalSecurityAgency/ghidra/issues/558) (secondary) | S9 literal/format policy (pointer notation) | `option arraynotation on\|off` |
| `gh2786-unaryspacing.xml` | [GH-2786](https://github.com/NationalSecurityAgency/ghidra/issues/2786) | S9 surface (adjacent sign tokens) | default-flip (DIV-1, `docs/history.md`) |
| `gh8471-thumbfuncptr.xml` | [GH-8471](https://github.com/NationalSecurityAgency/ghidra/issues/8471) | S5 const-pointer (Thumb mode bit) | always on |
| `gh6930-inferfuncentry.xml` | [GH-6930](https://github.com/NationalSecurityAgency/ghidra/issues/6930) | S5 const-pointer (single-bit image base) | always on |
| `gh6990-returnpair.xml` | [GH-6990](https://github.com/NationalSecurityAgency/ghidra/issues/6990) | S4 trial finalization (return-register join) | `option returnpair pair\|single` |
| `gh1282-boolsignshift.xml` | [GH-1282](https://github.com/NationalSecurityAgency/ghidra/issues/1282) | S3 simplification quiescence (boolean sign mask) | always on |
| `gh7190-ovlesssimplify.xml` | [GH-7190](https://github.com/NationalSecurityAgency/ghidra/issues/7190) | S3 simplification quiescence (V850 OV-flag compare) | always on |
| `gh8817-v850indbranch.xml` | [GH-8817](https://github.com/NationalSecurityAgency/ghidra/issues/8817) | S2 flow classification → switch model | `option v850indirectbranch on\|off` |
| `gh8913-addcarrychain.xml` | [GH-8913](https://github.com/NationalSecurityAgency/ghidra/issues/8913) | S5 value recovery (carry-chain wide add) | always on |
| `gh9230-memsetseq.xml` | [GH-9230](https://github.com/NationalSecurityAgency/ghidra/issues/9230) | S5 const-sequence (constant-fill run) | `option memsetrecover on\|off` |
| `gh1537-simd-memset.xml` | [GH-1537](https://github.com/NationalSecurityAgency/ghidra/issues/1537) | S5 const-sequence (same sub-stage, global/SIMD form — pure routing, zero new code) | `option memsetrecover on\|off` |
| `gh9001-hcs12brn.xml` | [GH-9001](https://github.com/NationalSecurityAgency/ghidra/issues/9001) | S1 decode-table (HCS12 spec-fix, no option) | SLEIGH `:BRN rel8` consumes its operand |
| `kuna-noreturnloop.xml` | a function whose only way on is an endless loop, musl's `_Exit`, was read as returning, so `exit` and each function ending in `call exit` ran past the call into padding and the next function with a funcboundflow warning (assembly, the fixture `noreturn_loop_x86_64` loaded whole) | P1 no-return family (`noreturn_propagate`: the reachability walk concludes no-return when no path returns; `hlt; ret`, a loop exit, a conditional tail call out of the loop, an unresolved indirect jump and `ud2` are the controls) | none: a strict fix |
| `kuna-noreturnpads.xml` | a C++ function that calls a throwing function inside `try` and returns from its `catch` was stated no-return, so its caller and the program's `_start` lost their code after the call (authored C++, clang -O2, the fixture `noreturn_landingpad_x86_64` loaded whole) | P1 no-return family (`noreturn_propagate/kuna_resume.rs`: each FDE's LSDA landing pads are walked as roots; a pad no flow decoded is read from the image; a cleanup pad that resumes unwinding keeps its function no-return; an endless loop an exception can leave keeps returning in a file that catches, on the fixture `noreturn_caughtloop_x86_64`, and behind wrappers with an exit, through a pointer, through the GOT on MIPS and AArch64, on PE x64 and 32-bit x86 PE, and past a static key, on `noreturn_caughtwrap_*`) | none: a strict fix |
| `kuna-retpoline.xml` | a retpoline thunk (`call 2f; 1: pause; lfence; jmp 1b; 2: mov %r11,(%rsp); ret`) was stated no-return, because the walk followed its call to the loop only speculation runs, so every caller lost its code after the call (assembly, the fixture `retpoline_x86_64` loaded whole) | P1 no-return family (`noreturn_propagate/kuna_returnsite.rs`: a callee that replaces or drops the return address its call pushed does not come back, so the code after the call proves nothing; a loop after an ordinary callee, or after one that reads its return address, writes the same value over it, or carries it in a register across a branch, is the control) | none: a strict fix |
| `kuna-aiflinear.xml` | the gap walk stated a function at the 4-aligned byte inside a `push r14` of a function nothing calls, where `56 41 55` reads as the common pair `push rsi; push r13`, and its body swallowed the rest of the function (assembly, the fixture `aif_inside_insn_x86_64` loaded whole, after musl's `pthread_create`) | P1 code/data partition, AIF candidate filter (`aif/kuna_aiflinear.rs`: no candidate inside an instruction of the linear decode from the hole's last known boundary; the unreferenced function at an instruction boundary is the control) | none: a strict fix, so `aif strict` and `aif on` both list no entry inside the instruction |

| `gh1243-8051-addc.xml` | [GH-1243](https://github.com/NationalSecurityAgency/ghidra/issues/1243) | S2 pcode-lift (8051 spec-fix, no option) | SLEIGH ADDC carry-in computed in a 2-byte temp (`do_addc`) so the carry-out survives |

| `gh7418-x86-call-rel16-mask.xml` | [GH-7418](https://github.com/NationalSecurityAgency/ghidra/issues/7418) | S1 decode / S2 p-code lift (x86 spec-fix, no option) | SLEIGH `rel16` masks tempEIP to low 16 bits (32-bit code, 0x66 prefix; 16-bit code: kuna-x86-16-real-rel16.xml) |
| `kuna-x86-16-real-rel16.xml` | kuna [#1288](https://github.com/Noelo-Lab/kuna/issues/1288) (a DOS program loaded at segment 0x1000: the GH-7418 mask sent every real-mode `CALL rel16` above linear 0x10000 into the first 64 KiB, so discovery found 12 of 330 functions) | S1 decode / S2 p-code lift (x86-16 spec, no option) | x86-16.sla keeps the code segment `realCS` in the decode context: a near branch wraps IP inside its segment and passes `realCS` on, a far CALL states its target's, every CALL pushes IP in its own segment, and code outside the segment takes the linear sum |
| `kuna-x86-16-protected-rel16.xml` | kuna [#1288](https://github.com/Noelo-Lab/kuna/issues/1288) (companion: a 16-bit protected-mode branch lost its selector to the same mask) | S1 decode / S2 p-code lift (x86-16 spec, no option) | SLEIGH `rel16` keeps the selector and wraps the offset in 16-bit protected mode |

| `gh7139-x86-16-disp16-signed.xml` | [GH-7139](https://github.com/NationalSecurityAgency/ghidra/issues/7139) | S1 decode / operand rendering (x86 spec-fix, no option) | SLEIGH 16-bit disp16 (modrm mod=2) uses signed `simm16` |

| `gh8790-x86-prefetch-regform.xml` | [GH-8790](https://github.com/NationalSecurityAgency/ghidra/issues/8790) | S1 decode-table (x86 spec-fix, no option) | SLEIGH prefetch `0f 0d`/`0f 18` gain a mod=3 register-form variant |

| `gh1627-x86-senduipi-gatherpf.xml` | [Kuna #1627](https://github.com/Noelo-Lab/kuna/issues/1627) | S1 decode-table / S2 p-code lift (x86 spec-fix, no option) | `F3 0F C7 /6` reg-form is `SENDUIPI r64` (was RDRAND), with `UIRET`/`TESTUI`/`CLUI`/`STUI` in `uintr.sinc`; RIP-relative `0F 18 /7`,`/6` are `PREFETCHIT0/1`; `VGATHERPF*` use the VSIB operand tables so the index is a ZMM/YMM register and the user-op takes an address |

| `gh1628-x86-vmx-decode-flags.xml` | [Kuna #1628](https://github.com/Noelo-Lab/kuna/issues/1628) | S1 decode-table / S2 p-code lift (x86 spec-fix, no option) | `VMREAD`/`VMWRITE` decode without REX.W in 64-bit mode; every VMX user-op returns its status (0/1/2) and `vmxflags` sets ZF/CF from it, so `setna` after `vmlaunch` reads the VMX outcome; `VMPTRST` stores the VMCS pointer |

| `kuna-x86-vector-extract.xml` | Authored x86-64 element extracts | S1 decode-table / S2 p-code lift (x86 spec-fix, no option) | EVEX `VPEXTRB` and `VPEXTRW` (`0F3A 14`/`15`) write the register `ModRM.r/m` names (were the `ModRM.reg` one, so `{evex} vpextrb $9,%xmm1,%eax` wrote `ECX`); a 32-bit destination clears the upper half of its 64-bit register; `imm8` selects an element by its low 4, 3, 2 or 1 bits (VEX `vpextrb $9` read byte 1, `vpextrd $6` read 0); VEX `VPEXTRW` and `VPEXTRQ` are shifts instead of user-ops; an EVEX memory destination scales its 8-bit displacement by the element size (`{evex} vpextrw $5,%xmm1,2(%rsi)` stored at `RSI + 0x10`) |

| `kuna-x86-evex-tuple-disp8.xml` | Authored x86-64 EVEX memory operands | S1 decode-table (x86 spec-fix, no option) | the EVEX inserts, extracts and broadcasts from memory scale an 8-bit displacement by the size their tuple type gives: 1 for `VPINSRB`/`VPBROADCASTB`, 2 for `VPINSRW`/`VPBROADCASTW`, 16 for the 32x4 forms and 32 for the 32x8 and 64x4 forms (`vpbroadcastb 3(%rsi),%zmm0` read byte 0xc and `vinserti64x4 $1,0x20(%rsi)` read at 0x10); `vpbroadcastd` is the control |
| `kuna-formatstring-android.xml` | kuna PR 2170 review: the format-string resolver declared an Android x86-64 `%Lf` as the x87 `float10` in a 16-byte stack slot, but Android passes its binary128 `long double` in an XMM register, so `ratio` read the unassigned `stack + 0x8` and the unoptimized `ratio0` printed `CONCAT28` pieces | P1 format-string resolution (`p1_partition/kuna_formatstring.rs` `long_double_vararg` declines where `Architecture::image_android`, the loader's Android-note fact, is set) | `option formatstring off\|static\|full`: every mode prints no `float10` and no `CONCAT` (2 of 5 assertions failed in the default and full before the fix), and the default and full still type `plain`'s `%d %f` |

| `kuna-x86-vex-w-ignored.xml` | Authored x86-64 VEX.W1 element extracts and inserts | S1 decode-table (x86 spec-fix, no option) | VEX `VPEXTRB`, `VPEXTRW` (`0F C5` and `0F3A 15`) and `VPINSRB` ignore VEX.W in 64-bit mode, as the CPU does (`c4 e3 f9 14 c8 09` was bad instruction data and is `vpextrb $9,%xmm1,%eax`); VEX.W1 `0F3A 16` stays `VPEXTRQ` |

| `kuna-x86-vex-w-ignored-32.xml` | Authored i386 VEX.W1 and EVEX.W1 element extracts and inserts | S1 decode-table (x86 spec-fix, no option) | outside 64-bit mode VEX and EVEX `VPEXTRD`/`VPINSRD` and VEX `VPEXTRB` ignore W (`c4 e3 f9 16 c8 02` was bad instruction data and is `vpextrd $2,%xmm1,%eax`); the EVEX.W1 dword store scales its 8-bit displacement by 4 |

| `kuna-x86-evex-fp16-disp8.xml` | Authored x86-64 EVEX FP16, compress and widening memory operands | S1 decode-table (x86 spec-fix, no option) | AVX512-FP16 forms scale an 8-bit displacement by 2 for a scalar or 16-bit broadcast and by a quarter vector for `VCVTPH2PD`; `VPCOMPRESSB` scales by 1, `VPMOVZXBD` by a quarter vector and W1 `VCVTSS2SI` by 4 (`vaddsh 6(%rdi)` read word 0x18, `vpcompressb %zmm0,5(%rdi)` stored at 0x14) |

| `kuna-x86-w-ignored-gpr-32.xml` | Authored i386 VEX.W1 and EVEX.W1 GPR-size forms | S1 decode-table (x86 spec-fix, no option) | outside 64-bit mode BMI1/BMI2, `VMOVD`, `VCVTUSI2SS`, `VCVTTSS2USI` and `VCVTTSH2SI` ignore W (`c4 e2 f9 f7 44 24 04` was bad instruction data and is `shlx %eax,4(%esp),%eax`); the EVEX.W1 dword read scales its 8-bit displacement by 4 |

| `kuna-x86-w-ignored-gpr-compat32.xml` | Authored x86-64 compatibility-mode VEX.W1 and EVEX.W1 GPR-size forms | S1 decode-table (x86 spec-fix, no option) | under `x86:LE:64:compat32` W1 `VMOVD`, `KMOVD`, `VCVTUSI2SS` and `VPBROADCASTD` decode as their 32-bit forms, not `VMOVQ XMM0, qword ptr` with RAX, and `BLSR` with a VEX.vvvv destination decodes under 32-bit addressing |

| `kuna-x86-evex-gpr-broadcast.xml` | Authored x86-64 EVEX broadcasts from a general register | S1 decode-table (x86 spec-fix, no option) | `vpbroadcastd %esi,%zmm0` printed as `vpbroadcastd_avx512f()` and is `vpbroadcastd_avx512f(a1)`; the B, W and Q forms, R8D through EVEX.B and the masked byte form also read their register, and a masked YMM byte broadcast merges lanes 30 and 31 under the mask instead of copying them |

| `kuna-x86-high-bits-ignored-32.xml` | Authored i386 VEX/EVEX forms with vvvv bit 3, is4 bit 7 or EVEX.V' set | S1 decode-table (x86 spec-fix, no option) | outside 64-bit mode the CPU uses only the low three bits of vvvv and is4: `andn` and `shlx` with vvvv bit 3 set were bad instruction data and are `~a1 & a0` and `a0 << (a1 & 0x1f)`, `vpaddd` reads XMM2 instead of XMM10, `vpblendvb` takes XMM4 instead of XMM12, and EVEX.V'=0 (#UD) is bad instruction data instead of a read of XMM18 |

| `kuna-x86-high-bits-ignored-compat32.xml` | Authored x86-64 compatibility-mode VEX/EVEX forms with B, R', vvvv bit 3, is4 bit 7 or V' set | S1 decode-table (x86 spec-fix, no option) | under `x86:LE:64:compat32` VEX.B, EVEX.B and EVEX.R' no longer select R9D, `[R9D]`, ZMM11 or ZMM17, vvvv bit 3 no longer selects XMM10 or R10D, is4 bit 7 no longer selects XMM12, and EVEX.V'=0 is bad instruction data |

| `kuna-x86-evex-masked-store-blend.xml` | clang x86-64 masked `vmovdqu8`/`vmovsd` stores and authored `vpblendmd` and 512-bit `vmovups` 0x11 | S1 decode-table (x86 spec-fix, no option) | `_mm_mask_storeu_epi8` printed as `*a0 = vmovdqu8_avx512vl(v1);`, a write of all 16 bytes, and is now one merge of the vector into memory through a byte mask widened from the opmask (a read-modify-write of the whole vector); the masked `vmovsd` store wrote its source only when mask bit 0 was clear and is now `if (a2 & 1) *a1 = a0;`; `vpblendmd` filled masked-off lanes from its destination and now fills them from its first source; `vmovups %zmm1,%zmm3` (0x11) printed as `VMOVUPS XMM3, XMM1` |

| `kuna-x86-vsib-index.xml` | clang x86-64 `_mm256_i32gather_ps`, `_mm512_i32gather_ps` and `_mm256_i64gather_epi64`, and authored EVEX gathers, scatter and gather prefetch | S1 decode-table (x86 spec-fix, no option) | the VEX gathers printed `vgatherdps(0,mask)`, losing the base and index, and now pass `base + index * 4`; the EVEX gather indexed with a general register (`a0[v1]`, RAX for ZMM0) and now with the ZMM register; `[RDI + RDX*0x4]` for ZMM18 is `[RDI + ZMM18*0x4]`; scatters and prefetches print `dword ptr`/`qword ptr` instead of the vector width, and the YMM VPSCATTERDQ indexes with XMM2 instead of YMM2 |

| `kuna-x86-vsib-index-32.xml` | clang i386 `_mm256_i64gather_epi64`, `_mm256_i64gather_ps` and `_mm512_i64scatter_pd` | S1 decode-table (x86 spec-fix, no option) | the qword-index VEX gathers and EVEX scatter were bad instruction data under `x86:LE:32:default` and now decode and pass `base + index * scale` |

| `kuna-x86-vsib-index-compat32.xml` | The same bytes under `x86:LE:64:compat32` | S1 decode-table (x86 spec-fix, no option) | the qword-index VEX gathers were bad instruction data in compatibility mode and now decode and pass `base + index * scale` |

| `kuna-x86-evex-scatter-store.xml` | clang x86-64 `_mm512_i32scatter_epi32`, `_mm512_mask_i32scatter_epi32` and `_mm512_i64scatter_pd` | S2 p-code lift (x86 spec-fix, no option) | every scatter was an opaque user-op of the whole index register that wrote no memory, and now each selected element is stored at its own index in element order, which types the pointer the scatter stores through |

| `kuna-x86-evex-compress-cvtps2ph.xml` | clang x86-64 `_mm512_mask_compressstoreu_epi32/epi8`, `_mm512_maskz_compress_epi32`, `_mm_cvtps_ph` stored with `_mm_storel_epi64`, and `_mm256_maskz_cvtps_ph` | S2 p-code lift (x86 spec-fix, no option) | the compress store merged each element in place and the register compress masked its result lane by lane, and now both loop over the source and pack the selected elements; `vpcompressd zmm0{k1}{z},zmm0` printed XMM0; the VEX.128 `vcvtps2ph` to memory stored nothing and now stores its qword; the EVEX 256-bit `vcvtps2ph` dropped its upper four halves (`field_0x8 = 0`) |

| `kuna-rex-before-prefix.xml` | Authored x86-64 prefix order | S1 decode-table (x86 spec-fix, no option) | a REX prefix that a legacy prefix follows is ignored, as the CPU ignores it (`f3 48 67 ab` is `rep stos` of dwords with a 32-bit address; `48 67 f3 48 a5` keeps the last REX.W), instead of the legacy prefix decoding as a bad opcode |

| `gh1674-subpiece-shadow-wide-const.xml` | [Kuna #1674](https://github.com/Noelo-Lab/kuna/issues/1674) | P6 merge (cover intersection, partial copy shadow; no option) | a constant truncated by 8 or more bytes reads 0 instead of shifting a 64-bit offset by 64 or more bits, so the function decompiles in a build with overflow checks |
| `gh1793-outparam-argslot.xml` | [Kuna #1793](https://github.com/Noelo-Lab/kuna/issues/1793) | P6 variable naming (an address-taken incoming stack slot that the final prototype does not claim is mapped as a local before naming, `kuna_paramareaslot.rs`; correctness fix, no option) | default, single pass on hand-assembled Win64: the out-parameter `&slot` and the loads after the call print as one `v2`, including a slot cleared before the call and one refilled in a loop; a slot the prototype takes as a parameter keeps `&a4`, and two ints set by one store or a slot whose address is indexed are not mapped as one scalar |

| `gh9184-x86-fma-ymm256.xml` | [GH-9184](https://github.com/NationalSecurityAgency/ghidra/issues/9184) | S1/S2 decode + pcode-semantics (x86 spec-fix, no option) | SLEIGH YMM FMA uses 256-bit `local tmp:32` (was `tmp:16`) |

| `gh5897-arm-cpy-mov.xml` | [GH-5897](https://github.com/NationalSecurityAgency/ghidra/issues/5897) | S1 decode-table (ARM spec-fix, no option) | SLEIGH reg-to-reg move constructor renders UAL `mov`, not pre-UAL `cpy` |

| `gh8456-arm-mrs-banked.xml` | [GH-8456](https://github.com/NationalSecurityAgency/ghidra/issues/8456) | S1 decode-table (ARM spec-fix, no option) | SLEIGH MRS (Banked register) constructor added |

| `gh8391-arm-thumb-mrrc.xml` | [GH-8391](https://github.com/NationalSecurityAgency/ghidra/issues/8391) | S1 decode-table (ARM spec-fix, no option) | Thumb `mrrc`/`mcrr` un-guarded from `@ifndef CDE` so v8-m (CDE) decodes them |

| `gh7890-arm-vcvt.xml` | [GH-7890](https://github.com/NationalSecurityAgency/ghidra/issues/7890) | S2 p-code lift (ARM scalar VFP vcvt, spec-fix, no option) | SLEIGH `vcvt.*32` lifts to native `int2float` (no `VectorSignedToFloat` pseudo-op / fpscr read) |

| `gh1951-avr-rcallwrap.xml` | [GH-1951](https://github.com/NationalSecurityAgency/ghidra/issues/1951) | S1 decode-table / 02 P-code lift (avr8 SLEIGH spec-fix, no option) | SLEIGH rel12addr masks RJMP/RCALL target `& 0x0FFF` (4 KiW wrap) |

| `gh4788-v850-bcond-disp17.xml` | [GH-4788](https://github.com/NationalSecurityAgency/ghidra/issues/4788) | S1 decode-table (V850 spec-fix, no option) | SLEIGH adds the RH850 Bcond disp17 branch (`f9 07 49 fe` -> `bnc`, not `ld.hu`) |

| `gh6389-8085-undoc.xml` | [GH-6389](https://github.com/NationalSecurityAgency/ghidra/issues/6389) | S1 decode-table (8085 spec-fix, no option) | Nine undocumented 8085 instructions (DSUB/ARHL/RDEL/LDSI/SHLX/LHLX/RSTV/JNK/JK) now decode |

| `gh7451-riscvzfaflis.xml` | [GH-7451](https://github.com/NationalSecurityAgency/ghidra/issues/7451) | S1 decode-table (RISCV spec-fix, no option) | SLEIGH adds Zfa `fli.s` (constant table + `fli` pcodeop) |
| `gh831-riscv-fpmove.xml`, `gh831-riscv32-fpmove.xml` | [Kuna #831](https://github.com/Noelo-Lab/kuna/issues/831) | P2 p-code lift (RISCV spec-fix, no option) | `fmv.x.d`/`fmv.x.w` read the FP register itself, and `fmv.x.w`/`fcvt.w*` write the integer register (sign-extended on RV64) |
| `kuna-riscv-samereg.xml` | [Kuna #2463](https://github.com/Noelo-Lab/kuna/issues/2463) | P2 p-code lift (RISCV spec-fix, no option) | `c.jalr ra` calls the pointer that was in `ra`, and `fsrm`, `fscsr` and `fsflags` with one register twice write its old value to the CSR |
| `kuna-ppc-byte-reverse-le.xml`, `kuna-ppc-indexed-access.xml` | [Kuna #2464](https://github.com/Noelo-Lab/kuna/issues/2464) | P2 p-code lift (PowerPC spec-fix, no option) | little-endian `lhbrx`/`lwbrx` reverse the bytes; the ISA languages' `lbarx`, `lharx`, `l*cix` and `st*cix` access the bytes their mnemonic names and leave `rA` unchanged |
| `kuna-fcvtround-a64.xml` | [Kuna #1535](https://github.com/Noelo-Lab/kuna/issues/1535) | P2 p-code lift (AArch64 spec-fix, no option) + P5 typing of its rounding user ops (`p5_types/kuna_roundingops.rs`) | `fcvt{a,m,n,p}{s,u}` and `frint*` round in their own mode (`FLOAT_FLOOR`/`FLOAT_CEIL`/`FLOAT_ROUND`, typed `FLOAT_ROUNDEVEN`/`FLOAT_TRUNC`/`FLOAT_RINT`/`FLOAT_NEARBYINT`), so the issue's floor/ceil interpolation branch survives; `frint32/64*` zero the register bits above the result |
| `kuna-pacflow-a64.xml` | [Kuna #1621](https://github.com/Noelo-Lab/kuna/issues/1621) | P2 p-code lift (AArch64 spec-fix, no option) | with `ShowPAC=0` a `pac*`/`aut*`/`xpac*` that writes a general register lifts to a pass-through copy (`Rd = Rd`) instead of nothing, so a function whose only write to `x0` is the signing returns its pointer instead of decompiling as `void`; the `x30`/`sp` and branch forms stay empty |
| `kuna-rustversion-commit.xml` | [Kuna #1639](https://github.com/Noelo-Lab/kuna/issues/1639) | P0 knowledge (loader image facts, Rust compiler version; no option) | a Rust image without a `.comment` record takes its stable release from the commit in its `/rustc/<commit>/library/...` source paths, so the 1.93 `rustfmt` argument recovery still applies |
| `kuna-acleintrinsics.xml` | [Kuna #1626](https://github.com/Noelo-Lab/kuna/issues/1626) | P9 naming-policy + P2 context paint (`option acleintrinsics`, AArch64 only, default on) | pass 1 (`off`): `irg`/`addg` return the argument unchanged, `stg` leaves nothing, barriers and hints print as `DataMemoryBarrier(2,3)` / `WaitForInterrupt()`; pass 2 (default): `__arm_mte_create_random_tag(a0,0)` produces the returned pointer, `__dmb(11)`, `__dsb(15)`, `__isb(15)`, `__wfi()`, `__arm_mte_increment_tag`, `__arm_mte_exclude_tag`, `__arm_mte_get_tag`, `__arm_mte_set_tag`; a tag load or store of another granule keeps `LoadPtrTag` / `StorePtrTag` |

| `gh6904-ppc-e500-concat44.xml` | [GH-6904](https://github.com/NationalSecurityAgency/ghidra/issues/6904) | P-code lift (PowerPC e500 spec-fix, no option) | `or`/`or.` (`mr`/`mr.`) zero-extend their 32-bit result on the 64-bit-register e500, killing spurious CONCAT44 at function boundaries (partial) |

| `gh1276-flagcompare-boolsign.xml` | [GH-1276](https://github.com/NationalSecurityAgency/ghidra/issues/1276) | S3 simplification quiescence (boolean-into-sign-bit compare) | always on |

| `gh8777-flagcompare-sborrow.xml` | [GH-8777](https://github.com/NationalSecurityAgency/ghidra/issues/8777) | S3 simplification quiescence (N==V SBORROW signed compare) | always on |

| `gh9191-switchmodbound.xml` | [GH-9191](https://github.com/NationalSecurityAgency/ghidra/issues/9191) | S2 switch model (modulo/and-mask LOAD-table index bound) | `option switchmodbound on\|off` |

| `re-constselectjump.xml` | RE-friction need `conditional-indirect-branches-hide` | S2 switch model (destination selected between constant addresses by a conditional move) | `option constselectjump on\|off` |
| `kuna-entryretdispatch.xml` | RE-friction need `entry-point-ret-dispatch` | S2 flow classification (proven entry `push continuation; push target; ret` links become calls) | always on (P2 `flow-classification`, `kuna_entryretdispatch.rs`) |
| `kuna-extent-fallthrough.xml` | [Kuna #850](https://github.com/Noelo-Lab/kuna/issues/850) | S2 flow classification (caller-declared extent vs discovered interior entry) | `option funcboundflow on\|off` |
| `kuna-extent-direct-branch.xml` | [Kuna #850](https://github.com/Noelo-Lab/kuna/issues/850) | S2 flow classification (in-extent direct and recovered indirect branches vs tail-call inference; out-of-extent veneer control) | `option tailcalljump on\|off` |
| `kuna-conditional-tail.xml` | Authored bounded conditional forwarding | P2 flow classification (a known out-of-extent entry is called only on the taken path) | `option tailcalljump on\|direct\|off` |
| `kuna-conditional-tail-stub.xml` | Authored conditional jumps into import stubs | P2 flow classification (an unbounded function's conditional jump to a stub, one jump through a fixed slot, is called on the taken path, and a value left in rax is not kept across the call; one to code keeps its flow) | `option tailcalljump on\|off` |
| `kuna-slotdeindirect.xml` | Authored calls through a register loaded from an import slot | P9 `ActionDeindirect` with P4 call prototypes (an x86-64 or i386 import called through a register its IAT slot was loaded into takes the import's declared parameters when the call resolves; a call that writes fewer argument slots than the declaration states keeps its own) | always on |
| `kuna-swiftdemangle.xml` | Swift name demangling | P1 environment-binding (the loader's symbol-name demangle seam + the ObjC pass's class-name rendering) | always on |
| `kuna-itaniumvfunc.xml` | Authored Itanium slot naming | P1 external-refinement (a virtual slot is named `<C>::vfunc_<i>`, or `<C>::vfunc_for_<Base>_<i>` in a secondary sub-vtable, never after its vtable) | `option itaniumrtti off\|on` |
| `kuna-swiftmetadata.xml` | Authored Swift runtime-metadata recovery | P1 external-refinement (the `swift5_*` reflection-section walk names accessors, vtable slots, witnesses and descriptors) | `option swiftmetadata on\|off` |
| `kuna-itaniumctors.xml` | Authored Itanium constructor/destructor naming | P1 external-refinement (a function storing a class's vptr through `this` is `C::C`, or `C::~C` in the class's own vtable; a class without a virtual destructor, an inlining factory and optimized helpers a constructor or destructor was inlined into are left alone) | `option itaniumrtti off\|on` with `option listing on` |
| `kuna-itaniumclasses.xml` | Authored Itanium class types | P1 external-refinement (a single-inheritance class gets a `<C>_vtbl` and, sized by its deleting destructor's `operator delete(this, N)`, a layout from the accesses through `this`; its members take an unlocked `C *this`; multiple inheritance, an unsized class's type and a by-value return slot are left alone; `names` keeps the names and none of the types) | `option itaniumrtti off\|names\|on` with `option listing on` |
| `kuna-itaniumrtti-gotslot.xml` | Authored ARM32 GOT slot beside a typeinfo | P1 external-refinement (a sub-vtable header word a dynamic relocation writes is no offset-to-top, so a GOT slot holding a typeinfo address names no slots; a real vtable in the same library is still recovered) | default `itaniumrtti on` with `option listing on`, one pass (a strict fix) |
| `kuna-swifttypes.xml` | Authored Swift type layouts | P1 external-refinement (struct and class layouts from static type metadata; the `self` of getters pinned to the `swiftself` register) | `option swifttypes on\|off` |
| `kuna-swifticf.xml` | Authored Swift names on folded code | P1 external-refinement (a function several metadata records claim is named after what they agree on, or not at all, and takes no type's `self`) | `option swiftmetadata on\|off` |
| `kuna-swiftcall.xml` | Swift calling convention | P1 external-refinement (methods, initializers, accessors and witnesses bound to the `__swiftcall` model derived from the compiler spec's default with a typed `self` hint; P4 throwing calls hand back the `swifterror` register) | `option swiftcall on\|off` |
| `kuna-thunkentry.xml` | [Kuna #992](https://github.com/Noelo-Lab/kuna/issues/992) | P1 code/data partition (the target of a walk entry that is one direct `jmp` becomes a function; MSVC `/INCREMENTAL` thunk table) | always on |
| `kuna-unwindstarts.xml` | Measured: a 249 MB third-party iOS app with no `LC_FUNCTION_STARTS` yields 23 real `__text` functions of the 204,800 its `__unwind_info` records | P1 code/data partition (a stripped Mach-O's `__TEXT,__unwind_info` second-level pages seed the function inventory) | `option unwindstarts on\|off` |
| `kuna-aifbracket.xml` | [Kuna #299](https://github.com/Noelo-Lab/kuna/issues/299) | P1 code/data partition (an AIF gap candidate whose own flow rejoins the known function around it is refused without boundary evidence) | always on with `option aif on` |
| `kuna-aifnoppad.xml` | [Kuna #299](https://github.com/Noelo-Lab/kuna/issues/299) | P1 code/data partition (no AIF gap entry starts on nop padding: padding in front of a known function is not probed, and an accept behind padding moves to the code after it) | always on with `option aif on` |
| `kuna-condcall.xml` | [Kuna #299](https://github.com/Noelo-Lab/kuna/issues/299) | P1 code/data partition (a predicated call's skip to the next instruction is its fall-through, not a second call target, so the next instruction is not a function and the callee is not no-return) | default correctness fix (no option) |
| `kuna-thumbswitch.xml` | [Kuna #299](https://github.com/Noelo-Lab/kuna/issues/299) | P1 code/data partition (the Listing walk reads a range-checked Thumb `tbb`/`tbh` offset table and decodes the case bodies as the dispatcher's own code, so no gap entry lands on a case) | always on |
| `kuna-x86listingswitch.xml` | [Kuna #299](https://github.com/Noelo-Lab/kuna/issues/299) | P1 code/data partition (a locally proved i386 switch decodes exactly four cases before the gap walk; the independent function between cases remains and a case's real callee is recovered) | `option x86listingswitch off\|on` |
| `kuna-switchcount.xml` | [Kuna #1824](https://github.com/Noelo-Lab/kuna/issues/1824) | P1 code/data partition (the Listing walk reads a `cmp $c; jae` table as `c` cases, so the routine the word after it names is listed) | always on |
| `kuna-aifpoolslide.xml` | [Kuna #299](https://github.com/Noelo-Lab/kuna/issues/299) | P1 code/data partition (an AIF gap candidate on a word a PC-relative load reads is pool data: its accept moves to the code after the pool) | `option aifpoolslide on\|off` |
| `kuna-pushimmediateret.xml` | RE-friction duplicate needs `entry-point-push-return` + `push-immediate-ret-transfer` | S2 flow classification (a proven one-store `push immediate; ret` becomes a terminal branch; no target function is synthesized) | always on (P2 `flow-classification`, `kuna_pushimmediateret.rs`) |
| `kuna-subcommuteshift.xml` | RE-friction need `cancelling-byte-arithmetic-splits` | S3 simplification quiescence (exact modulo-256 multiply/shift cancellation) | always on |
| `kuna-wideslice.xml` | clang x86-64 `-O3` byte-sum regression | P3 SSA reduction (push demanded slices through 9..15-byte `PIECE`, byte shifts, and bitwise operations; the artificial aggregates heritage and the rule pool leave behind, without recognizing the source algorithm) | always on |
| `kuna-divnarrow.xml` | hand-written x86-64 `div`/`idiv` functions | P3 rule pool (a 16- or 8-byte division whose operands fit half the width divides at that half; `INT_MIN / -1`, a real 16-byte dividend and a long division step keep theirs) | always on |
| `kuna-devectorize.xml` | clang x86-64 `-O3` byte-sum regression (follow-up to `kuna-wideslice.xml`) | P3 SSA reduction (a proven vectorized integer reduction: guard, stride loop with one accumulator per lane, fold and scalar remainder loop, re-rolled into its scalar loop by removing the guard's vector edge) | `option devectorize on\|off` |
| `kuna-devectorize-effects.xml` | hand-written x86-64 byte sums whose exits disagree on a global store | P3 SSA reduction (`devectorize` refuses a reduction whose arm, remainder loop or exits write global storage) | `option devectorize off\|on` |
| `re-checker-stack-aggregate.xml` | RE-friction need `checker-uses-stack-aggregate` | P9 declaration emission (constant address-reference highs are not whole storage representatives) | default correctness fix (no option) |
| `ghdec-unsigned-byte-vm-selector.xml` | RE-friction need `unsigned-byte-vm-selector` | P2 switch model (range-comparison signedness carried through lowered-switch recovery) | always on (P2 `switch-model`, part of `loweredswitch`: `kuna_loweredswitchlabels.rs`) |
| `kuna-msvcstrappend.xml` | GH-468 finding 6 (inlined MSVC `std::string` appends) | P2 flow classification (a proven capacity diamond collapses to one `push_back`/`append` call; 29 one-defect near misses stay unrolled) | `option msvcstrappend on\|off` |
| `kuna-loweredswitchvalue.xml` | GH-468 finding 4 (scrutinee soundness) | P2 switch model (a re-rolled lowered switch dispatches on the compared value, or is withdrawn) | always on (P2 `switch-model`, part of `loweredswitch`: `kuna_loweredswitchvalue.rs`) |
| `kuna-loweredswitchexact.xml` | GH-468 finding 4 (install soundness) | P2 switch model (every case value keeps its label; a switch that differs from its compare tree is declined) | always on (P2 `switch-model`, part of `loweredswitch`: `kuna_loweredswitchexact.rs`) |
| `kuna-loweredswitchheads.xml` | GH-468 finding 4 | P2 switch model (a cascade behind a later head on the switch variable is re-rolled) | always on (P2 `switch-model`, part of `loweredswitch`: `kuna_loweredswitchheads.rs`) |
| `kuna-switchguardreload.xml` | [Kuna #1028](https://github.com/Noelo-Lab/kuna/issues/1028) | P2 switch model (a guard on a byte in memory bounds the index read by a second load of the same address; the adjacent table is not read) | default correctness fix (no option) |
| `kuna-lanedivide-terminator.xml` | [Kuna #1157](https://github.com/Noelo-Lab/kuna/issues/1157) | P3 laned-register split (a SUBPIECE narrower than a lane, read from a piece holding only upper lanes, terminates in the lane its byte offset reaches from the start of the whole register; upstream GP-7434) | default correctness fix (no option) |
| `kuna-lanedivide-trial.xml` | kuna (clang copies two 8-byte stack parameters to a call's slots through `xmm0`, and both lost their upper halves) | P3 laned-register split (`coreaction_render.rs (is_only_a_trial)`: a piece that only a call's undecided arguments read does not choose the lane size of a register that is also read whole) | default correctness fix (no option) |
| `kuna-duplabels.xml` | kuna (a block cloned by return splitting printed `label_<addr>:` once per copy in liblua5.3, libsqlite3, e2fsck, bash, ssh) | P9 emission (label naming: copies of one block that are all goto targets print `label_<addr>`, `label_<addr>_2`, ..., and each goto names its own copy) | default correctness fix (no option) |
| `kuna-swiftstrobj.xml` | kuna (a Swift string literal's object word, the literal's address minus 0x20 tagged in bit 63, printed as the text of the literal stored 32 bytes earlier) | P9 emission, const-pointer typing (`ActionConstantPtr` leaves a constant as a number when every use ORs in bit 63 and the bytes 32 past it open a large literal) | default correctness fix (no option) |
| `kuna-retcopyclone.xml` | [Kuna #1355](https://github.com/Noelo-Lab/kuna/issues/1355) (a store before a `cmp; cmov; ret`, or before a shared `leave; ret`, printed a second time on one return path) | P8 structure (a return block cloned per predecessor keeps each global's `return_copy` guard flag, and a phi on address-tied storage leaves no `g = g` copy, so neither is rewritten into a second store; the order the split prints stores its phis absorbed) | default correctness fix (no option); the clone's global phis print in address order |
| `kuna-spillptr-loadguard.xml` | kuna (Tigress `Virtualize` sample `script_0_57` lost a live `if`: a store read only through a pointer spilled to a stack slot) | P3 heritage, LOAD guards (discovery follows a stack pointer through the slot it is spilled to) | default correctness fix (no option) |
| `kuna-piececover.xml` | kuna (Tigress `Virtualize` samples, and the same functions unprotected at gcc -O0, printed a half or byte swap of a `state[]` element reading bytes a wider write had already replaced) | P6 merge, Cover intersection of overlapping pieces (member Covers of every overlapping piece are rebuilt before the test; a data-flow edit dirties the member's variable) | default correctness fix (no option) |
| `kuna-inflatecover.xml` | kuna (unprotected Tigress samples at gcc -O0 printed a halfword swap of a `state[]` element reading a halfword a wider write had already replaced) | P6 `ActionMarkImplied`, `Merge::inflateTest` (stale member Covers of the operand's variable and its overlapping pieces are rebuilt before the test) | default correctness fix (no option) |
| `kuna-switchunrolledsense.xml` | [Kuna #1028](https://github.com/Noelo-Lab/kuna/issues/1028) | P2 switch model (copies of the bound check on each predecessor of the dispatch, with opposite branch senses, bound the merged index) | `option switchmultipred on\|off` |
| `kuna-switchcond.xml` | kuna-owned (bash `man2html` `scan_format`, invalid C) | P8 region structurer (a folded switch keeps one successor; no statement in a condition slot) | default correctness fix (no option) |
| `kuna-dropjump.xml` | kuna-owned (a null test before a switch whose `continue` arms run the loop increment printed nowhere; channel_still_open's shape) | P8 region structurer (a continue case is entered only from the switch; a fold that moves a jump off a component other than its first is not kept, `kuna_foldentry.rs`) | default correctness fix (no option), single pass |
| `kuna-callkeep.xml` | kuna-owned (a value gcc -O2 keeps in EAX across a call to a void local function printed as that function's result: bash `v2 = rl_activate_mark();`) | P3 heritage call guards, P4 callee-body proof for the return storage (a memory write is evidence of a body; a callee's call tree is read as one walk, `kuna_callkeep.rs`) | default correctness fix (no option), single pass |
| `kuna-x86-one-source.xml` | kuna-owned (29 SSE and MMX instructions that only write their destination also read it, so a `void` call before a `pshuflw` was given a result: libpng `png_init_read_transformations`) | P2 lift, the x86 description (`ia.sinc`) | default correctness fix (no option), single pass |
| `kuna-callkeep-long.xml` | kuna-owned (the same as `kuna-callkeep.xml` for a callee of 301 instructions: zlib's `send_tree`) | P4 callee-body proof for the return storage (the walk that stops at the first write reads up to 1,024 instructions, `kuna_rustabi.rs`) | default correctness fix (no option), single pass |
| `kuna-argkeep.xml` | kuna-owned (an argument register gcc -O2 keeps across a local callee that never writes it, lost at the later call: bash `sh_xfree();` after `set_posix_options(p)`) | P4 argument recovery for a register kept across a call (the earlier callee's call tree never writes it, the reader reads it; `kuna_argkeep.rs`), P3 heritage call guards for a killed argument register | default correctness fix (no option), single pass |
| `kuna-floatlane.xml` | kuna [#1969](https://github.com/Noelo-Lab/kuna/issues/1969) part 4 (a float returned in the low lane of `xmm0` above a converted double's high half or gcc's cleared register printed as an 8-byte integer: `unsigned long narrow(double *a0) { return CONCAT44(..,(float)*a0); }`) | P4 return recovery, the float output entry's low lane (`kuna_floatlane.rs`) | default correctness fix (no option), single pass |
| `kuna-signmask.xml` | kuna [#1969](https://github.com/Noelo-Lab/kuna/issues/1969) part 5 (a float negated or masked by a sign mask in read-only memory printed as an 8-byte integer built from the mask's lanes: `unsigned long neg(unsigned int *a0) { return CONCAT44(dat_2004,*a0 ^ dat_2000); }`) | P3 read-only folding of float masks (`kuna_signmask.rs`), P4 return recovery through logical operations (`kuna_floatlane.rs`), P5 the float-register vote through a sign mask (`kuna_floatreg.rs`) | default correctness fix (no option), single pass |
| `kuna-indexedfloatbytes.xml` | kuna-owned (after a byte store through an index, `h[n & 7] = c`, a float read from the same bytes printed the bytes from before the store) | P6 stack layout, the reach of an indexed store (`kuna_storereach.rs`), and the drive's second analysis | default correctness fix (no option), single pass |
| `kuna-readbeforestore.xml` | kuna-owned (a local array read ahead of a store through an index, `t = y[1]; y[a & 3] = b; ext(y); return t;`, printed the read behind the store) | P6 merge and implied values (`kuna_slotloadorder.rs`), and P3 heritage's guard of every frame slot (`kuna_stackstoreguard.rs`) | default correctness fix (no option), single pass |
| `kuna-foldedindex.xml`, `kuna-foldedindex-a64.xml` | kuna-owned (a store whose index has a constant added to it, `h[(n & 3) + 8] = c` without optimization, had no bound, and the array was read as before the store; a byte converted to a double was kept in a local of nine bytes) | P3 the guard's base and P6 the store's bound (`kuna_storereach.rs`, `store_base`, `pieces_step`), and the implied values (`kuna_slotloadorder.rs`) | default correctness fix (no option), single pass |
| `kuna-arraycounter.xml` | kuna-owned (a loop fills an array whose counter lies directly behind it, as in `-O0` code: the store's guard reached into the counter, and the function lost its guard) | P3 store guard (`kuna_stackstoreguard.rs (last_pointer)`) | default correctness fix (no option), single pass |
| `kuna-latestore.xml` | kuna-owned (a store through a pointer kept in the frame, `*q++ ^= 1` at `-O0`, is found after the array was renamed; a read behind it must not move ahead of it) | P3 store guard (`kuna_stackstoreguard.rs (store_inside)`, `LoadGuard::slots`) | default correctness fix (no option), single pass |
| `kuna-reloadedindex.xml`, `kuna-reloadedindex-a64.xml` | kuna-owned (at `-O0` the index `k` of `y[k] = c` lies in the frame; a read of `y[6]` ahead of the store printed behind it) | P3 store guard (`kuna_stackstoreguard.rs (prune_indexed)`, whose bounds are taken after the pass has renamed) | default correctness fix (no option), single pass |
| `kuna-remainderindex.xml`, `kuna-remainderindex-a64.xml` | kuna-owned (the bound of `y[a % 15]` from GCC -O2 shows only once the remainder is recovered; reads of `y[7]` and `y[5]` behind the store must not move ahead of it) | P3 store guard (`kuna_stackstoreguard.rs (prune_indexed)`) | default correctness fix (no option), single pass |
| `kuna-storebelowarray.xml` | kuna-owned (two byte buffers side by side: a store into the lower one through an unbounded index was named from the upper one, `v1[a2 - 8] = a3`, and the lower one read as before the store) | P6 the check of the final layout (`kuna_storereach.rs`, `named_address`), and the warning of `decompile_drive.rs` | default correctness fix (no option), single pass |

| `kuna-signed-literal.xml` | a product by the `long` constant -0x8c000000 printed `x * -0x8c000000`, which C reads as a product by `0x74000000` (authored bytes) | P9 emission, the suffix of a negated literal past `int` (`kuna_wideliteral.rs`) | default correctness fix (no option), single pass |
| `kuna-indexedfloat.xml`, `kuna-indexedfloat-a64.xml` | kuna [#1969](https://github.com/Noelo-Lab/kuna/issues/1969) part 3 (a float loaded by index through a parameter and returned in `xmm0`/`s0` printed as an `unsigned int` element, and a whole-binary run returned it in `eax`/`w0`) | P5 type recovery, the element pointer rule (an element returned as a float is a float use, `kuna_elemptr.rs`) | default correctness fix (no option), single pass |
| `kuna-preparedreturn.xml` | kuna-owned (a return value placed in the first argument register before a branch printed as the argument of a call on the other arm: GCC PPC32 `__stack_chk_fail_local(v3)`) | P4 active-input trial scoring, callee-body evidence (a callee that takes no argument register, `kuna_preparedreturn.rs`) | default correctness fix (no option), single pass |

| `gh8017-stackprobeloop.xml` | [GH-8017](https://github.com/NationalSecurityAgency/ghidra/issues/8017) | S2 stack-pointer normalization (stack-probe loop) | always on (P2 `stack-pointer-normalization`, `kuna_stackprobeloop.rs`) |

| `gh8467-dynamichashmax.xml` | [GH-8467](https://github.com/NationalSecurityAgency/ghidra/issues/8467) | S6 alias-facets (dynamic-symbol DynamicHash collision budget) | always on |

| `gh8500-stackalias.xml` | [GH-8500](https://github.com/NationalSecurityAgency/ghidra/issues/8500) | S6 alias-facets / heritage ordering (store-through stack-pointer-alias) | `option stackalias on\|off` |

| `gh8724-arraystride.xml` | [GH-8724](https://github.com/NationalSecurityAgency/ghidra/issues/8724) | S3 simplification quiescence (strided-induction array index → counter*stride) | `option arraystride on\|off` |

| `gh6882-sparcstructret.xml` | [GH-6882](https://github.com/NationalSecurityAgency/ghidra/issues/6882) | S2 flow classification (post-call `unimp` terminator) | `option sparcstructret on\|off` |

| `gh9203-condexe-loopcopy.xml` | [GH-9203](https://github.com/NationalSecurityAgency/ghidra/issues/9203) | S3 simplification quiescence (ActionConditionalConst const-COPY block placement) | always on |

| `gh9218-inputvarnodeadjust.xml` | [GH-9218](https://github.com/NationalSecurityAgency/ghidra/issues/9218) | S6 storage reconciliation (`stack-frame-layout`, overlapping input varnodes) | always on |
| `ghangr-ite-region-converter-missing-5db28e.xml` | angr `test_ite_region_converter_missing_break_statement` (StackCanarySimplifier) | S7 region recovery (`edge-virtualization`, strip the -fstack-protector canary epilogue so the shared-return goto is eliminated) | `option stackguard on\|off` |
| `ghdec-whiledo-complex.xml` | decbench `O0-iproute2-ip-lookup_flag_data_by_name` (invalid C: statement inside `while(...)` parens) | S8 structure recovery (whileDo overflow-syntax decision; `FlowBlock::isComplex` virtual-dispatch parity, porting-divergence correctness fix, no option) | default (upstream `isComplex`: BlockList/BlockIf unconditionally complex) |
| `ghdec-spacebase-unnamed.xml` | decbench `O2-noinline-mydoom-mydoom-scan_textfile`, NOVEL pool (invalid C: internal `PTRSUB(ESP,8)` p-code operator and raw register in the body) | P9 emission, leaf naming (symbol-less SPACEBASE `PTRSUB` takes the `PrintC::pushUnnamedLocation` stack-location leaf, correctness fix, no option) | default (DIV-46: `&Stack00000008`, never the functional render) |
| `ghdec-opcode-seam.xml` | decbench cases-missing pool (coreutils `timeout`/`split` main, bash, tar, grep, openssh: no output at all, one error record per function) | P3 simplification quiescence (the `glb->inst[opc]` opcode -> TypeOp seam is now total, resolved through `p5_types/typeop.rs (seam_type_op_for)`; correctness fix, no option) | default (the seam answers for every op-code instead of `panic!`-ing on an unlisted one) |
| `ghdec-isamode-inject.xml` | decbench `O2-noinline-betaflight-...-accDetect` + `O0-libopencm3-sdram-main` (ARM `setISAMode(1);` bookkeeping user-op emitted as a C statement inside jump-table-reachable blocks) | S2 lift/flow (`<callotherfixup>` injection drain in `generate_ops_with_jumptables`; porting-divergence correctness fix, no option) | default (upstream `flow.cc:819` drains `injectlist` on every jump-table round) |
| `ghdec-realtypes-pointee.xml` | decbench `O2-noinline-libacl-libacl.so.1.1-set_acl_fd`, NOVEL pool (invalid C: `void *a3` declared alongside `a3[1]`, which the expression built for byte offset 8; a 4-byte store rendered width-less as `*(void *)`) | P9 emission, type rendering (the `realtypes` relabel applies the scalar size table to a `TYPE_UNKNOWN` pointee, so `void` is only the residual-size fallback; correctness fix, no option) | default (DIV-47: `unsigned long *a3`); pass 2 pins the untouched `option realtypes off` path |
| `ghdec-stalejumptable.xml` | decbench cases-missing pool (coreutils `comm`/`join`/`uniq` main at -O0 and -O2: no output at all, a `JumpTable` outliving the BRANCHIND swept out from under it) | P2 switch model (`blockRemoveInternal` drops a removed BRANCHIND's jump table, and the `loweredswitch` install declines when its rewiring would strand a recovered table; correctness fix, no option) | default (`loweredswitch` on; pass 2 sets it off as the reference rendering) |
| `ghdec-finalorder-entryfirst.xml` | decbench `O0-libopencm3-sdram-main`, NOVEL pool (function entry emitted after an unconditional `goto`, i.e. as unreachable code; witness carried is diffutils `lines_differ` -O2) | P8 structure recovery, final component ordering (`BlockGraph::orderBlocks` port: entry component first, RETURN-terminated last, else by index; correctness fix, no option) | default (`ActionFinalStructure` sorts the root component list) |
| `ghdec-symbol-keyed-local-decls.xml` | decbench `O2-noinline-betaflight-betaflight_STM32F405-applyLedFixedLayers`, NOVEL pool (invalid C: one 4-byte stack slot declared twice under one name, `unsigned int v12;` and `uint4 v12;`, both `// stack - 0x24`) | P9 emission, declaration emission (the scalar declaration collapse is keyed on the ScopeLocal Symbol, as upstream `emitScopeVarDecls` is, instead of on the rendered line; correctness fix inside the default-on `dedupvardecls`, no new option) | default (DIV-52: one declaration per symbol, at least as wide as every access); pass 2 (`option dedupvardecls off`) confirms the unconditional unique-overlap-owner invariant still prevents a same-name shadow |
| `ghdec-subright.xml` | decbench `novel-concat-subpiece-soup`, NOVEL pool (invalid C: every SUBPIECE with a nonzero byte offset printed as the raw p-code operator `SUB41`/`SUB81`/`SUB84`, an undeclared identifier, where upstream and the source both have a shift) | P3 simplification quiescence, cleanup pool (`RuleSubRight`'s rewrite tail `sub(V,c) => sub(V>>c*8,0)` was a port stub returning 0; correctness fix restoring upstream, no option) | default (the fix); pass 2 (`option togglerule subright off`, the rule's own name in the action pool) pins the pre-fix rendering |
| `ghdec-returncopysplit.xml` | decbench `O2-noinline-iproute2-ip-netns_add`, NOVEL pool (a block of per-byte assignments **storing into a `.rodata` string literal** on a return path where the binary performs no store at all) | P3 simplification quiescence, cleanup pool (`SplitDatatype::testCopyConstraints` declines a copy split whose OUTPUT varnode is read-only; a cloned heritage return-copy carries neither `return_copy` nor its own address, so upstream's two guards miss it; correctness fix, no option) | default (the fix, DIV-55); pass 2 (`option togglerule splitcopy off`, the rule's own name in the action pool) pins the unsplit rendering |
| `ghdec-peimportcall.xml` | decbench `O0-mydoom-mydoom-mmsender_th`, ida pool (a Windows `call dword ptr [IAT slot]` kept no name, no prototype and no no-return flow effect, so a function ending in `ExitThread` absorbed the whole of the next function; IDA/Ghidra/angr all GED 0, kuna 37) | P1 program-prep, external-refinement (`kuna-analysis` `loader/kuna_peimportcall.rs` paints `Varnode::externref` over the IAT slot ranges, and `Architecture::query_function` carries the resolved callee's no-return flag onto the prototype `ActionDeindirect` merges) | always on |
| `ghdec-undefname.xml` | decbench `O2-tar-tar-xstrcat` (filed as `O2-noinline-iproute2-ip`), NOVEL pool (invalid C: an identifier containing `$$`, and one stack Symbol split across two identifiers so the body reads a name nothing writes) | P6 variable & storage model, local naming (the `ActionNameVars` tail wires upstream's `assignDefaultNames` catch-all and re-reads the Symbol names the HighVariable caches froze too early; correctness fix, no option) | default (DIV-58: no `$$undef` placeholder survives the naming pass); pass 2 (`option dedupvardecls off`) pins that neither witness depends on the P9 declaration collapse |
| `gh180-implied-cover-scarry.xml` | kuna [GH-180](https://github.com/Noelo-Lab/kuna/issues/180) (grep -O2 `nlscan`: `v3 = v3 + v1; if (SCARRY8(v3,v1))` tested the POST-add value; the pre-add SCARRY input and the ADD output merged into one HighVariable) | P6 variable & storage model, explicit/implied marking + merge legality (`ActionMarkImplied` goes through `Merge::mark_implied` so implied-marking dirties the operand Covers and the pre-add/post-add merge is illegal; correctness fix restoring upstream, no option, shipped with DIV-47) | default, single pass: the SCARRY8/CARRY8 guards keep their PRE-add operands and the collapsed self-update-then-test rendering does not appear |
| `gh181-snipreads-indirect.xml` | kuna [GH-181](https://github.com/Noelo-Lab/kuna/issues/181) (libselinux -O2 `lsetfilecon_raw`: the out-parameter copy `v1 = v4;` printed ABOVE the `lgetfilecon_raw(a0,&v4)` call that fills the slot, so `freecon(v1)` freed the pre-call NULL) | P6 variable & storage model, cover-trim insertion + foldcallret order-safety (`Merge::snip_reads` places an INDIRECT-defined value's trim COPY after the op CAUSING the effect per upstream merge.cc:461, and `foldcallret` refuses to sink a call past a read of its own INDIRECT output; correctness fixes, no option) | default pass proves both fixes; pass 2 (`option foldcallret off`) isolates the p-code-level snipReads fix |
| `kuna-callretmulti.xml` | RE-friction need `call-result-folding-duplicates` (one call result is narrowed and consumed twice, either in one block or across a loop; the old implied-expression multiplier printed the call at both sinks) | P6 variable & storage model, explicit/implied marking (`foldcallret` keeps a derived fan-out explicit, preserving one evaluation) | pass 1 (`option foldcallret off`) pins the conservative form; pass 2 (`option foldcallret on`) proves the shipped fold also evaluates each call once |
| `kuna-foldcallret-shortcircuit.xml` | kuna [GH-684](https://github.com/Noelo-Lab/kuna/issues/684) (a call combined with a comparison by a non-short-circuit `&` was folded into the right-hand operand of the `&&`/`||` the printer emits, so the printed C skipped a call the binary always makes) | P6 variable & storage model, explicit/implied marking (`foldcallret` declines a fold whose value reaches input 1 of a `BOOL_AND`/`BOOL_OR` on its way to the print point; correctness fix, no option) | default only: gcc -O0 and clang -O2 keep the spill, clang -O0 (call on the left) still folds |
| `kuna-msvcstackguard.xml` (long chain extension) | RE-friction pointer-return regression: a 271-call cookie chain lost the factory pointer held in RAX after the checker | P7 cookie provenance -> P0 exact-site restart -> P3 return-storage preservation | `msvcstackguard off/on`; exact preservation keeps the checker, and removal and preservation both keep the factory result |
| `kuna-msvcstackguard-return.xml` | RE-friction need `msvc-cookie-removal-changes` (P7 removal exposed one constant return at both arms of a shared `/GS` epilogue) | P7 exact cookie recognition -> P0 restart seed -> P3 call guard replay | `msvcstackguard on|off`; the checker tail reaches a nested ordinary call before fast-fail |
| `kuna-tiedphitrim.xml` | kuna [GH-468](https://github.com/Noelo-Lab/kuna/issues/468) follow-up (MSVC `/O2` `ab_o2.exe main`: a byte-sum loop over a stack buffer printed `while (v10[0]) { ... v10[0] = v10[v6]; }`, a store into the buffer the binary never performs; the gcc and clang-12 `-O2` builds print the same store as `v2 = *v1;`) | P6 variable & storage model, forced merge (`Merge::merge_op` trims a loop head's direct read of an aliased location, and `merge_opcode`/`merge_adjacent` do not fold the loop variable back) | `option tiedphitrim on\|off`, default on (DIV-182): pass 1 (default) pins the entering-edge copy for the MSVC, gcc and clang loops and gcc `outparam_walk`, pass 2 (off) pins the stores; a live store in a loop, a store after a join, an if/else join, a computed loop value, and gcc `xa11`/`xa13` (an in-loop value stored into the buffer after the loop) print as upstream does; gcc `t8`/`t1`/`t1b` pin the exit byte stored into a neighbouring slot only after the loop |
| `kuna-stackguard-tailcall.xml` | kuna [GH-866](https://github.com/Noelo-Lab/kuna/issues/866) (gcc `-O2`/`-Os` `-fstack-protector`: a canary checked right before a tail call kept `v1 = *(unsigned long *)(fs_offset + 0x28); ... v4 = v1;`) | P7 regions, stackguard (`ActionStripStackGuard` also resolves the canary slot forward from the `FS_OFFSET + 0x28` LOADs the compare reads) | `option stackguard on\|off`: pass 1 (default) pins t2/t2s/k2/w3 with no canary load and no `fs_offset`, pass 2 (off) keeps every check; t3 (check after a call, GH-183 shape) is the control; h6/h7 (no canary, a struct-field compare at offset 0x28) keep their stack stores and call arguments in both passes |
| `kuna-declaring-double-score-return.xml` | RE-friction need `declaring-double-score-return` (locking a later `/GS` checker void disconnected an earlier `double` accumulation from XMM0) | P7 exact cookie recognition -> P0 restart seed -> P3 locked-void exact-slice return-storage preservation | always on; loop-carried cookie proof, an XMM0 write before an unresolved nested call, and a real 16-byte XMM overlap whose low output lane survives while its upper scratch lane stays killed |
| `kuna-declaring-double-score-return.xml` (refined cells) | RE-friction need `explicit-double-score-prototype` (low-dword traffic refined one declared `double` return into two 4-byte cells across the `/GS` checker) | P3 exact-cookie unjustified-cell preservation, gated by the caller's locked declared output | inferred/unlocked caller remains truncated; upper XMM scratch stays killed |
| `gh182-loadguardrange.xml` | kuna [GH-182](https://github.com/Noelo-Lab/kuna/issues/182) (betaflight `cliServo`: `int16_t arguments[6]` written by one indexed `strh` printed as `int2 v5 [4]` subscripted at [0,5], with elements 4/5 split off as never-assigned scalars that are range-checked and stored into the servo config) | P3 SSA guards + P5 value sets + P6 variable & storage model (the LoadGuard/StoreGuard ValueSet range refinement: `Heritage::analyzeNewLoadGuards` runs `ValueSetSolver` over each new indexed-stack guard pointer, `LoadGuard::establishRange`/`finalizeRange` lock the real `[min,max,step]`, and `MapState::addGuard` turns a locked guard into the open hint bound `highind = ((max-min)+1)/step - 1`) | always on (DIV-77): asserts one in-bounds `int2 v8 [8]` and no split-off never-assigned tail scalars |
| `gh468-nulterminator.xml` | kuna [GH-468](https://github.com/Noelo-Lab/kuna/issues/468) (MSVC `/Od` `canary_check`: `char buf[64]` terminated by `buf[sizeof(buf) - 1] = 0` after `strncpy(buf, in, 63)` printed as `uint1 v3 [63]` plus a separate never-read `char v8 = 0` at stack - 0x19) | P6 variable & storage model, stack-frame layout (`ScopeLocal::restructure` closes an open integer array exactly one element after an unread zero store at its end; nothing after that element joins it) | `option nulterminator on\|off`: on = `uint1 v [64]` with `v[0x3f] = 0`, off = the `[63]` array beside the split-off char. Hand-assembled neighbours pin the extent: `pad_after` and `wide_str` gain only the terminator (`[34]` not `[40]`, `uint2 [15]`); a second zero two elements past the new end, a byte after alignment padding, a zeroed local read later, a slot read directly, a non-zero store, a zeroed int after an `int4` array, a two-byte zero after a `char` array and an address-taken byte all stay separate in both passes |
| `gh510-phiopflags.xml` | kuna [GH-510](https://github.com/Noelo-Lab/kuna/issues/510) (an 18 MB Windows PE: six functions produced no output at all, each one a `LOSS-131` record carrying `index out of bounds: the len is N but the index is N`) | P3 SSA construction, the op-property triple heritage caches on the ops it creates (`glb->inst[opc]`): the phi carries `special|marker|nocollapse` as upstream's `TypeOpMulti` does, so the raw-stack-pointer `PTRSUB(sp,#0)` placeholder is not spliced into a block's leading phi run and `ConditionalJoin::cutDownMultiequals` cannot stop short of a phi it has to cut; correctness fix, no option | default, single pass: 0 of 5 assertions pass pre-fix (the error stub `void scan_list(void)`), 5/5 post-fix |
| `kuna-floatgrouping.xml` | kuna [GH-641](https://github.com/Noelo-Lab/kuna/issues/641) (two x86-64 functions multiplying the same three floats in opposite orders decompiled to the same C, because `CPUI_FLOAT_MULT`/`CPUI_FLOAT_ADD` pushed the associative integer `*`/`+` tokens and the printer dropped the parentheses around a same-token right operand; one of the two renderings computed a different value than the function it came from) | P9 emit, the operator-token table and the `parentheses` binary case: the two float opcodes get their own singletons carrying `left_to_right_only`, which leaves a same-token left operand bare and parenthesises a right one; correctness fix, no option | default, single pass: the right-grouped product and sum keep `a * (b * c)` / `a + (b + c)` and the flat chain matches exactly one function of each pair, where pre-fix it matched both |
| `kuna-arm-register-shift.xml` | kuna [GH-849](https://github.com/Noelo-Lab/kuna/issues/849) (a variable ARM LSL can emit undefined C shifts for low-eight-bit counts 32 through 255) | P9 C emission, a guarded `CPUI_INT_LEFT` with unsigned shiftee, restricted to repeatable ARM operands; option `armshiftguard` (its counts are unbounded and no 64-bit shift's complement) | default: the plain shift and an in-place `<<=`; `needed`: preserves `count & 0xff`, checks `< 32`, emits an unsigned shift plus zero fallback, and avoids compound assignment when the guard applies |
| `kuna-arm-register-shift-signed.xml` | kuna [GH-849](https://github.com/Noelo-Lab/kuna/issues/849) follow-up (the shift's unsigned C repair must retain the signed value consumed by ARM signed compare and ASR) | P9 C emission, signed true/false conditional arms around the guarded unsigned LSL | default (unguarded) and `armshiftguard needed` (guarded): output retains signed comparison and arithmetic shift behavior |
| `kuna-call-array-extent.xml` | Synthetic call-escaped frame storage | P6 stack-frame-layout | `option callarrayextent on\|off` |
| `kuna-arrayextent-long.xml` | gcc -m32 -O0 table of 270 string pointers a loop walks to its null entry | P6 stack-frame-layout (an indexed array grows over every following write-only slot, not 256 at most) | `option arrayextent off\|on` |
| `kuna-arraysize.xml` | decbench type_match census: stack buffers declared with the alignment padding below the next object | P6 stack-frame-layout (an escaped buffer ends at the byte count its library call states) | `option arraysize off\|on\|calls` |
| `kuna-arraysize-fill.xml` | A `memset` or `memcpy` longer than the local at its start: `char root[260]` cleared whole printed as `char v1; char v2 [259];` with `memset(&v1,0,0x104)`, a record cleared before its fields are set printed each field as a local assigned once and never read, a byte read at a buffer's start hid it from the bytes a call writes there, and a clear of a packet's first 8 bytes, or of a table a loop reads from its second element, must not end the buffer the loop reads (authored C, gcc 11 -m32 -O0 and -O1) | P6 stack-frame-layout (`ScopeLocal::restructure`, `kuna_arraysize.rs` `exact_end`) | `option arraysize on\|off` |
| `kuna-arraysize-fill-x64.xml` | A loop over a hash context's block that indexes one element past it, with the digest behind the context: the context and digest must stay two objects, each with its own clear, and a clear of a context's first 0x50 bytes must not end the context a loop indexes (authored C, clang 14 -O2) | P6 stack-frame-layout (an index the count joined reaches past the count, a hint with an exact count of its own starts another object) | `option arraysize` (on) |
| `kuna-splitinit.xml`, `kuna-splitinit-regs.xml`, `kuna-splitinit-apart.xml` | gcc string initializers (-m32, and x86-64 with two buffers passed in registers) and hand-written `rep stosd` forms; gcc -Os char arrays packed at odd addresses and an -O0 array read in place | P6 stack-frame-layout (a string buffer its initializer writes as text, a zero fill and a tail is one array; a second array behind a text stays apart) | `option arraysize off\|on` |
| `kuna-narrowret.xml`, `kuna-narrowret-x86.xml` | decbench type_match census: a local holding a call result declared `unsigned int`/`unsigned long` beside a callee the listing declares `unsigned char`/`bool`/`unsigned int` (authored C, clang Thumb-2 and gcc x86-64 -O2) | P4 output-prototype (a call reads the narrow value its callee states, `decompile-all` only) | `option narrowret on\|off`; negative controls, both passes alike; positive witnesses in `tests/cli/narrowret-*.json` and `kuna-cli/tests/narrow_ret.rs` |
| `kuna-keptcompare.xml` | A 16-bit argument whose low bit is added to a comparison of that bit was narrowed to a byte, and the comparison read a local nothing sets (authored C, clang -O0) | P3 simplification (03, section 3.3) | default correctness fix (no option) |
| `kuna-stackstruct.xml` | A local record read through `read(fd,&h,8)` printed its byte and short fields as `v1._4_2_`, which is not C, and no record type was declared (authored C, gcc/clang -O0/-O2) | P6 stack-frame-layout + P9 pointer-notation | `option stackstruct on\|off`, `option partialaccess on\|off` |
| `kuna-declorder.xml` | A function with ten or more locals declared them in string order, `v1, v10, v11, v2, ...` (authored C, gcc -O0) | P9 naming-policy, local declaration order | `option declorder natural\|name` |
| `kuna-switch-inlinedhash.xml` | A switch on the low bits of a hash inlined into its index (six xorshift rounds, 2^19 paths from the jump to the hashed value) must keep its table under the limit on that walk (authored C, gcc -O2 -funroll-all-loops) | P2 jump-table recovery, switch variable search | none (always on) |
| `kuna-stringcalls.xml` | MSVC expands `strlen`, `strcmp`, `strcpy` and `strcat` inline, which printed as byte loops, `-(unsigned int)v3 \| 1` and `builtin_memcpy(a0,(void *)0x401200,0xc)`; a string moved inside its own buffer, a masked index, two copies that would overlap as one, two fills side by side and the body of `strlen` stay as they are (hand-written i386 in the compiler's instruction shapes, nasm) | P3 simplification-quiescence, inlined string routines | `option stringcalls off\|auto\|on` |
| `kuna-strlenscan.xml` | gcc 9 expands `strlen` inline as `repnz scasb`, which printed as a do/while over the string and `~count - 1` (authored C, Ubuntu 20.04 gcc 9.4 -O1) | P3 simplification-quiescence, inline string length | `option strlenscan on\|off` |
| `kuna-highbyteret.xml` | a call result read only from its second byte (`movzbl %ah,%eax`, `(u8)(f() >> 8)`) printed the call without a value and then a local that nothing assigns (hand-assembled x86-64) | P4 return recovery from call output trials (04) | default correctness fix (no option) |
| `kuna-opaquepredicate.xml` | a branch on a comparison that is constant for every input (`x * (x + 1) & 1`, `x * x & 3`, `(x \| y) - (x & y) != (x ^ y)`) kept its dead arm (authored C, clang -O0) | P3 simplification-quiescence, constant comparisons | `option opaquepredicate on\|off` |
| `kuna-opaquepredicate-auto.xml` | with `--deobfuscate mba` a branch on a comparison that is constant for every input (`x * (x + 1) & 1`) kept its dead arm unless `opaquepredicate` was set by hand (authored C, clang -O0) | P3 simplification-quiescence, constant comparisons | the default, then `option deobfuscate mba`, then `option opaquepredicate off` |
| `kuna-opaquepredicate-realigned.xml` | in a function that realigns its stack (`and esp,-32`) a comparison of an argument's address with a local's was folded as always false, although it depends on the caller, and the arm was lost; the same test in a frame of fixed layout still folds (authored C, clang -m32 -O1) | P3 simplification-quiescence, constant comparisons | `option opaquepredicate on`, then `auto` with `option deobfuscate mba` |
| `kuna-mba.xml` | mixed boolean-arithmetic printed as it was obfuscated: `(x ^ y) + (x & y) * 2` for `x + y`, a product split over `x & y` and `x \| y`, a second layer over the first, a masked constant (authored C, clang -O0); a sum that masks and scales without hiding anything prints alike | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-mba-stackaddress.xml` | a value with a stack slot's address or a rolling key added and taken away again, under a 32-bit mask or beside a flipped top bit, printed with all of it although it cancels (authored C, clang -O0); a signed comparison spelled `x + k < k`, an address that would stay and the distance to a buffer rounded up to 64 (clang -O1), which depends on the caller, print alike | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-deflatten.xml` | a function whose control flow was flattened printed as a loop over a chain of comparisons or a `switch` on a state variable, or lost its body with the jump table: a compare chain, and two nested jump table dispatchers whose counters share a register with the state (authored C, clang -O0 and -O2); a tokenizer that is a state machine in the source stays as it is | P2 flow-follow (10, section 10.4) | the default, then `option deobfuscate deflatten` |
| `kuna-deflatten-switch.xml` | `deflatten` refused a flattened function whose blocks hold a `switch` of their own: two of the three switches depend on constants and disappear, the third keeps its rows (authored C, GCC -O0) | P2 flow-follow (10, section 10.4) | `option deobfuscate deflatten` |
| `kuna-mba-maskspread.xml` | the first function of `kuna-syscallregs-ppc-cr0.xml` with `mba` on never finished: `RuleAndDistribute` spread the tested bit over the condition register's fields and `RuleMba` joined them again | P3 simplification (10, section 10.3) | `option syscallregs on`, `option deobfuscate mba` |
| `kuna-mba-consumed.xml` | `mba` printed `x * 9 \| 1` for a value that also depends on `x << 3`: a rewrite read in all its bits a value read only through `& 1` until then, and its stale consume mask let the next clean-up replace it by 0 (authored C, clang -O0) | P3 simplification (10, section 10.3) | `option deobfuscate mba` |
| `kuna-mba-jumptable.xml` | with `mba` named, a switch stays a switch with its case bodies and values: an index shortened during table recovery, a row number and table address computed again before the cases have labels, a range check before the labels, and a zero polynomial on the index (authored assembly, i386) | P3 simplification (10, section 10.3), P2 jump-table recovery | the default, then `option deobfuscate mba` |
| `kuna-mba-zerobits.xml` | `mba` printed `~(x ^ x * 3)` for a function that returns only its low byte: the clean-up took the upper bits, known to be zero before the rewrite, as not needed and dropped the operand that clears them (authored C, clang -m32 -O0) | P3 simplification (10, section 10.3) | `option deobfuscate mba` |
| `kuna-mba-unusedparams.xml` | with `mba` on, the parameters whose reads a rewrite removed ended the argument list before the used one: `void f(void)` with a store through an unset pointer, and a returned fourth parameter printed as an unset local (authored C, clang -m32 -O1 and -O0) | P4 input-prototype recovery (04) | the default, then `option deobfuscate mba` |
| `kuna-mba-sharedterms.xml` | a value read at two depths was opened in one place and left whole in the other, so `(p \| q) - (p & q)` over `p = a & b`, `q = c \| d` and three like it printed as they were obfuscated (authored C, clang -O0) | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-mba-shifts.xml` | shifts and rotates printed as they were obfuscated: `((x \| y) >> 5) - ((x & y) >> 5)` for `(x ^ y) >> 5`, and a key left in a rotate, below an addition too; a shifted sum, a truncated wide shift and a byte swap print as they should (authored C, clang -O0) | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-mba-hiddenfactor.xml` | `mba` kept a product by a constant split as `(v & 5) * (v \| 5) + (v & ~5) * (~v & 5)` when `v` is `~a & (b ^ c)`: the mask sat inside the factor and the complement was spelled out (authored C, clang -O0) | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-mba-lowbits.xml` | `mba` kept a sum whose low bit was cut off and added back, `((a + 2 * b - 1) \| 1) + ((a - 1) & 1)` for `a + 2 * b`, and one whose low bit is a masked byte; a sum with the low bit of another value stays (authored C, clang -O0) | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-mba-opaquepredicate.xml` | `mba` printed `y + (x * x & 2)` for `y` although bit 1 of a square is never set; `opaquepredicate off` keeps the term, and `x * x & 4`, which changes, stays under every setting (authored machine code) | P3 simplification (10, section 10.3) | `option deobfuscate mba` with `option opaquepredicate auto\|on\|off` |
| `kuna-mba-kept.xml` | `mba` printed `(x < 0x1001) - 1U & 0x16` for `~-(x < 0x1001) & 0x16`: a function that prints longer with its rewrites keeps the text it has without them, one that prints shorter keeps the rewrites (x86-64 assembly of a compiled function, and authored C, clang -O0) | P3 simplification (10, section 10.3) | `option deobfuscate mba` |
| `kuna-mba-spelling.xml` | of two forms with equally many operations `mba` printed the longer one: `x * y + (w - x * z)`, `(x & y) * 3 + 3`, `x ^ (x \| y)` and `(x << 1 & x - 1) - x`; a constant that is not the multiplier, an array index and a function that was never obfuscated keep their form (authored C, clang -O0) | P3 simplification (10, section 10.3) | `option deobfuscate mba` |
| `kuna-mba-nullpolynomial.xml` | a polynomial that is zero for every input, added to a value and printed with all of it: `(x * x + x) * 0x80000000`, also below an exclusive or, three consecutive values under the top bit, and two consecutive pairs under the second bit; the same sum with one bit less in the coefficient prints alike (authored C, clang -O0) | P3 simplification (10, section 10.3) | the default, then `option deobfuscate mba` |
| `kuna-mba-devirtualize.xml` | a function recovered from a virtual machine still printed the mixed boolean-arithmetic it was respelled with, before virtualization or in the handlers afterwards (the ELF fixture `devirt_mba_x86_64`, authored C, clang -O0) | P3 simplification of a recovered body (10, section 10.3) | the default and `option mba off`, then `mba on`, `deobfuscate devirtualize` and `devirtualize,mba` |
| `kuna-mba-activation.xml` | when `mba` runs: a respelled sum in a function that is not virtualized stays under the default, `deobfuscate auto`, `deobfuscate off` and any list with `mba off`, and prints as `x + y` under `deobfuscate mba`, `deobfuscate devirtualize` and `mba on` beside any list (authored C, clang -O0) | P3 simplification (10, section 10.1) | `option mba auto\|on\|off` with `option deobfuscate auto\|off\|mba\|devirtualize` |
| `kuna-returnreg-lowhalf.xml` | a function that receives an argument in the register it returns in, and reads its low half (`x0`, `w0`), printed a local for the half that nothing assigned (authored C, clang -O1, AArch64) | P6 merging of address-tied storage (06) | default correctness fix (no option) |
| `kuna-returnreg-lowhalf-x64.xml` | the low half of a call's result, tested or kept in part while the function joins its return values in the same register, printed as a local nothing assigned (`rax`, `eax`; authored C, clang -O1) | P6 merging of address-tied storage (06) | default correctness fix (no option) |
| `kuna-wideleftshift.xml` | the low 4 bytes of a 64-bit `x << (n & 63)` printed as a 4-byte shift by the same count, which C leaves undefined from 32 on where the code gives 0 (clang -O2 x86-64); a count masked to 31 keeps the 4-byte shift | P3 simplification (03, section 3.2), `RuleSubCommute` | default correctness fix (no option), single pass |
| `kuna-signform-width.xml` | sign bits of another width than their source vanished: ored into a wider word, shifted right by 4, `v \| b` printed as `b >> 4`; cut to a byte and shifted right by 3 they printed as `return 0` (authored x86-64 bytes) | P3 simplification (03, section 3.2), `RuleSignForm` | default correctness fix (no option) |
| `kuna-leftover.xml` | a call through a pointer took what an earlier call left in `rdx`, a `printf` whose format has no conversion took a remainder, and a function returned the `rax` it was entered with (hand-assembled x86-64 PE) | P4 active-input-trial-scoring, output prototype (04) | `argclobber` (default on); the return is a default correctness fix |
| `kuna-leftover-packformat.xml` | a call whose `format` parameter is not printf's (`PyArg_ParseTuple(args,"ii",&a,&b)`) keeps the arguments after a format without a `%` (hand-assembled x86-64) | P4 active-input-trial-scoring (04) | `argclobber` (default on) |
| `kuna-keptarg.xml` | a function that leaves its argument in the return register on one path and calls on another printed `void` beside callers that use the result (`x0`; authored C, clang -O1, AArch64) | P4 return recovery from caller reads (04) | default correctness fix (no option) |
| `kuna-keptarg-arm.xml` | the same functions on ARM, where every `bx lr` copies `r0` onto itself | P4 return recovery from caller reads (04) | default correctness fix (no option) |
| `kuna-loopcondhoist-held.xml` | the condition of a loop around loops whose jumps back all became gotos printed as the statement `(!step(4));` with no jump, and the code behind it after an endless loop (hand-assembled x86-64) | P8 structuring, loop conditions in `CollapseStructure` | default correctness fix (no option) |
| `kuna-opaquepredicate-range.xml` | a loop left with `(int)i > 4` was followed by a test `i <= 4` on the same value, and a signed test `(x \| 0x80) <= 0x7f` that no value passes kept its dead arm; a test `i <= 5` behind the same loop stays (authored C, clang -O0) | P3 simplification-quiescence, constant comparisons | `option opaquepredicate on` |
| `kuna-opaquepredicate-reread.xml` | a global tested, read again and tested again keeps its second test, since another thread may write it between the reads (hand-assembled x86-64) | P3 simplification-quiescence, constant comparisons | `option opaquepredicate on\|off` |
| `kuna-rettriangle.xml` | `returndup` split the shared return after a one-block `if`, printing `if (c) f(); return 0;` as `if (!c) return 0; f(); return 0;` (authored C, gcc -O0, stack-protected) | P8 goto-quality, return duplication | `option rettriangle on\|off` |
| `kuna-retshape-guards.xml` | an optimized function printed its source's `if (a \|\| b \|\| c) return 0;` as three guards with the same `return 0` (authored C, gcc -O2, the fixture loaded whole); two guards each checking a call's result stay two | P8 goto-quality, print-tree edit after final structuring | `option returndup auto\|record` |
| `kuna-guardfold.xml` | an optimized function printed its source's `if (bits > 16 \|\| s->bits + bits > 32) return -2;` as two guards with the load and the sum between them (authored C, gcc -O2, the fixture loaded whole); a test comparing a named entry with a parameter keeps its own guard, and Rust output (no comma operand) keeps both guards | P8 goto-quality, print-tree edit after final structuring | `option guardfold on\|off` |
| `kuna-errtail.xml` | an optimized function printed its source's chain of `if (!step(p, k)) { free(p); return 0; }` guards as nested ifs over the one `free; return 0` block gcc shared between them (authored C, gcc -O2, the fixture loaded whole); an if/else whose arms share a tail call and a `\|\|` guard keep their one tail | P8 goto-quality, node split in the returnsplit group before final structuring | `option errtail on\|off` |
| `kuna-retshape-arms.xml` | an optimized function printed `if (c) v = f(); else { ...; v = -1; } return v;` where the source returns in each arm, the arms joined by the stack-protector check (authored C, gcc -O2, the fixture loaded whole); a one-armed update keeps its one return | P8 goto-quality, return-block split before the final structuring | `option returndup auto\|record` |
| `kuna-tailform.xml` | the function-tail `if` printed in the form the return layout picked: `if (a0) return; note();` for `if (a == 0) note();`, a guard and a second `return 0` for a wrapped two-call body, the arm repeating the final `return 0`, a six-statement void body wrapped, and a list walk whose guard `looptest` owns (authored C, gcc -O2) | P8 goto-quality, print-tree edit after final structuring | `option tailform off\|on\|<n>\|<void>,<value>` |
| `kuna-tailform-noreturn.xml` | a function ending in a call that does not return printed with that call last and the other side's return inside the `if`: `if (v2) return v2 + 7; __fprintf_chk(..); exit(2);`, a merged two-test `abort` and the test after a loop the same way, and a void store-and-return arm before `abort();` (authored C, gcc -O2, the fixture loaded whole) | P8 goto-quality, print-tree edit after final structuring | `option tailform off\|on` |
| `kuna-tailform-model.xml` | the C runtime's `__do_global_dtors_aux` (`if (completed) return; ...`) printed as the guard clause by the default `model`, which still wraps a one-call tail; `option tailform on` keeps the four-line tail wrapped by the size threshold (authored C, gcc -O2, the fixture loaded whole) | P8 goto-quality, print-tree edit after final structuring | `option tailform model\|on` |
| `kuna-tailform-voidreturn.xml` | a void function's last statement `if (!completed) { ...; completed = 1; return; }` printed with the arm's redundant `return;` (the C runtime's `__do_global_dtors_aux`, gcc -O0 fixture loaded whole) | P8 goto-quality, print-tree edit after final structuring | `option tailform off\|on` |
| `kuna-armtail.xml` | an optimized function printed its source's nested `if (m != 3) { note(..); work(m); } return -1;` as the guard `if (a1 == 3) return -1;` and a second `return -1` (authored C, gcc -O2, the fixture loaded whole); the function's top-level guards stay `tailform`'s | P8 goto-quality, print-tree edit after final structuring | `option armtail on\|off` |
| `kuna-forstep.xml` | an optimized function printed its source's `for (i = 0; i < n; i++) sink(8, 0);` as `while (n > i) { i += 1; sink(8,0); }` because gcc scheduled the step ahead of the call (authored C, gcc -O2, the fixture's code loaded as bytes); a step followed by a return of the stepped value prints the step's expression in that return, and a step through a temporary prints as the update | P8 goto-quality, print plan beside looptest | `option forstep off\|mid\|wide\|on` |
| `kuna-countedstoreguard.xml` | kuna [#2192](https://github.com/Noelo-Lab/kuna/issues/2192) (clang -O2 sets bits through `nx[i >> 3]` in a counted loop over a zeroed stack array, then copies it out with 16-byte moves; the copy printed as stores of 0: `*(unsigned long *)out = 0;`, and a round loop reset its state to 0; the same for a loop counting down) | P3 stack STORE guard and P6 store reach (a counted loop's counter is bounded by its exit test, `kuna_counterbound.rs`, through `kuna_storereach.rs (index_bound)`, so the array is one local and the guard is not withdrawn; a clang -O0 loop body sees the counter below its limit, so `key[i]` does not reach the spilled argument after `key`; clang -O2's count-down `for (i = 127; i >= 0; i--)`, two counters stepping by -2 and one tested, bounds both) | default correctness fix (no option), single pass |
| `kuna-storereach-constabsorb.xml` | gcc -O0 `-fstack-protector-all` `int seen[10] = {0}` indexed by a digit beside a kept canary check printed as `int v3 [4]` plus three `unsigned long` scalars | P6 store reach (`kuna_storereach.rs (extend_over_zeros)` runs the array on over the zero stores that follow the dropped ones; with the canary check removed, and where a counter, a scalar or a second array owns some of the touching zeros, the layout is the one without it) | correctness fix, single pass; acts only under `option stackguard off`, both settings checked |
| `kuna-storereach-constabsorb-a64.xml` | aarch64 gcc -O2 `int a[6] = {1}`, which the layout sizes exactly, must keep its last element beside that run | P6 store reach (`kuna_storereach.rs (joined_end)`: the run acts only where the layout would end the array inside it) | correctness fix, single pass, `option stackguard off` |
| `kuna-storereach-zerorun.xml` | x86-64 gcc -O0, a zeroed array whose run over the next zero stores spoils the store guard; without a retry `return last + c[3] + t[15] + a[0]` prints without `c[3]` and `a[0]` | P0 drive (`decompile_drive.rs`, a spoiled function is analyzed again without runs first) and P6 store reach (`kuna_storereach.rs (extend_over_zeros)`) | correctness fix, single pass, `option stackguard off` |

`kuna-minss-nan.xml` pins an authored scalar MINSS and ratio/clamp probe.
P3 and P9 preserve the negation of an ordered float comparison as `!(a < b)`
so the source wins for NaN and equal operands. This is an unconditional
correctness fix, exercised with defaults and `nanignore none`.
`kuna-cli/tests/sse_minss_cli.rs` compiles the emitted bodies with GCC and Clang
at `-O0` and `-O2` and checks NaN payloads, signed zeros and finite controls
against the original assembly.

`kuna-ucomiss-unordered.xml` pins x86 COMISS/COMISD flags read by `seta`,
`setae`, `setbe`, `setb`, an `sbb` borrow and a `jbe` branch, with a memory
operand. Each flag includes the unordered case, so `x > one` prints as
`one < x` and `setbe` as `!(one < x)`. A second image of gcc and clang -O2
`isnan`/`isunordered` idioms and a `jp`+`jbe` pair pins that a separate NaN
test beside such an exact comparison is kept, also after a conditional move
clones the comparison out of the guarded branch (gcc -O1 and -Os). This is an unconditional
correctness fix, exercised with defaults and `nanignore none`.
`kuna-cli/tests/float_unordered_compare.rs` compiles the emitted bodies with
GCC and Clang and checks NaN, signed zeros, infinities and finite values
against the original functions.

`kuna-fcmp-unordered.xml` pins every AArch64 condition read after `fcmp`, six
ARM branches after `vcmp` and `vmrs`, and three compiled functions. The flags
are NZCV=0011 for unordered operands, so `gt` prints as `b < a` and `le` as
`!(b < a)`, never `a != b && !(a < b)`, which a NaN makes true. A strict
correctness fix with one pass.

`kuna-framepublish-seh.xml` pins an MSVC SEH prologue that links its
registration record into `fs:[0]` and allocates a local below it with
`push ecx`. The frame publication holds the record's handler and state
stores, while the garbage ECX store to the local below the record, which the
`and` overwrites with only the `fs:[0]` link STORE in between, is still dead
and does not make ECX a parameter. It also pins a pointer into the middle of
a local array whose reader indexes below it: all four element stores print. A
strict fix with one pass.

`kuna-globalorder.xml` pins issue [#871](https://github.com/Noelo-Lab/kuna/issues/871)
and case-local global stores at the `indexaliasguard global` default: a
computed global update stays after an aliasing load, and a switch's stores
stay within its cases. This is a single-pass strict fix in P3 copy preservation
and P6 variable merging. `globalorder_cli.rs` additionally rebuilds printed C
with GCC and Clang and compares native values and hardware access traces.

C-surface normalization testcases (`kuna-cnorm-*.xml`, no GH issue; user-driven
readability defaults measured on the angr `fmt` corpus binary, DIV-34+ in
`docs/history.md`):

| File | Normalization | P0 assertion |
|---|---|---|
| `kuna-cnorm-protogap.xml` | no blank line between a function prototype and its `{` (DIV-34) | `option braceformat function skip\|next` (upstream option, kuna default flip) |
| `kuna-cnorm-nullprint.xml` | zero pointer constants render as `NULL`, not `(type *)0x0` (DIV-35) | `option nullprinting on\|off` (upstream option, kuna default flip) |
| `kuna-cnorm-compoundassign.xml` | `out = out OP y` statements render as `out OP= y`, `x += -c` folds to `x -= c` (DIV-36) | `option inplaceops on\|off` (upstream option, kuna default flip + ported `emitInplaceOp` consumer) |
| `kuna-cnorm-truthycond.xml` | boolean-context zero compares render truthy: `if (x)` / `if (!p)` (DIV-37) | `option truthycond on\|off` (new kuna settable, P9 `condition-form`) |
| `kuna-cnorm-braceelide.xml` | single-statement if bodies drop their braces (statement indented) (DIV-38) | `option braceelide on\|off` (new kuna settable, P9 `brace-form`) |
| `kuna-unsetreads.xml` | one header warning names the locals that are read and never set | `option unsetreads on\|off` (default `on`, P9 `warning-style`) |
| `kuna-cnorm-warnstyle.xml` | warnings render as terse `// slug` end-of-line comments (DIV-39) | `option warnstyle inline\|banner` (new kuna settable, P9 `warning-style`) |
| `kuna-outlang-rust.xml` | the same recovered function rendered as Rust: `unsafe fn` shell, `let mut n: T` declarations, Rust primitive spelling, postfix `as` casts, `match` with a synthesised `_` arm | `option setlanguage c-language\|rust-language` (upstream option, newly live) |
| `oxidizer-securitycheck.xml` | SEFCOM Oxidizer `SecurityCheckRemover`: rustc emits a diverging `panic_bounds_check` branch in front of every checked slice index, string slice and non-constant `/`/`%` (DIV-82) | `option securitycheck on\|off` (new kuna settable, P7 `edge-virtualization`) |
| `kuna-varargstackargs.xml` | a variadic call on an ABI that passes varargs on the stack (Apple arm64) loses them: `fillinMap`'s positional section rules read the structurally empty `x1`-`x7` as the end of the argument list (DIV-101) | always on (P4 `active-input-trial-scoring`, `kuna_varargstackargs.rs`) |
| `kuna-calleearity.xml` | one callee, two arities: the call site whose argument is also the operand of an overflow check loses it to `onlyOpUse`'s branch rejection, while its sibling keeps it (DIV-102) | always on (P4 `trial-finalization`, `kuna_calleearity.rs`) |
| `kuna-rodatastring.xml` | a string block-copied out of read-only memory into the frame renders as invalid C: `v1[0] = (char[8])msg._0_8_;` (there is no array cast) and the literal never appears (DIV-113) | `option rodatastring on\|off` (new kuna settable, P5 `constsequence`) |
| `kuna-calleenamedlocals.xml` | kuna [#762](https://github.com/Noelo-Lab/kuna/issues/762): two distinct pointer locals passed to one `consume(Node *object)` both took the name `object`, `dedupvardecls` kept one declaration, and the store after the inner loop cleared the last member's flag instead of the representative's; the same defect through a struct-by-value argument (its fields stored into another struct, or into a same-named global), a user rename (`&v2` printed as the other slot's address), and a slot named like a global (its narrow views read the global), plus a global array a suffixed local must not capture | P6 local naming (a callee-parameter name is made unique against names already bound to other highs; struct roots share only among themselves) + P9 declaration emission (the identical-line collapse only merges lines of one Symbol, and every high printed through another declaration follows its final name); correctness fix, no option. Passes 2 and 3 pin `option dedupvardecls off` and `option namestyle ghidra` |
| `kuna-stacksolver-unsolved.xml` | kuna [#1288](https://github.com/Noelo-Lab/kuna/issues/1288) (a PKLITE-packed DOS executable decompiled as a raw real-mode image grew memory without bound: `DEC SP` in its packed body solved a stack variable to 65535, the `StackSolver` sentinel for "unsolved", and two such variables re-pushed each other forever; where the solve did finish, the genuine 65535 still read as unsolved and the function kept a raw stack-pointer local) | P6 variables, `ActionStackPtrFlow` extra-pop solve | none (strict fix): the solve terminates and the loop around the call is emitted; `h` reads its return address at entry + 2 with no raw stack-pointer local |
| `kuna-prefixed-noreturn.xml` | a defined stub named `<prefix>__<runtime name>` (`stub___stack_chk_fail`) read as returning, so flow ran past the caller's last call into padding: AArch64 printed a bogus `UndefinedInstructionException` jump-as-call and x86-64 tripped `funcboundflow` | P2 flow (`is_proxy_no_return_at` ends a call to `<prefix>__<entry>`, for an exact list entry holding an `_`, only when the callee's body is a lone return or one jump and the call is the last instruction of its sized caller; `machine__exit`, `mystack_chk_fail_count`, `handle_exit`, a `session__pthread_exit` with a real body and an `obj__stack_chk_fail` stub called with code after it stay returning) | `option noreturn_known on\|off` |
| `kuna-prefixed-unsized.xml` | a defined stub named `<prefix>__<runtime name>` whose `FUNC` symbol states no size read as returning, so flow ran past the caller's last call into padding as in `kuna-prefixed-noreturn.xml`, which covers the sized stub | P2 flow (`is_stub_body` takes an unsized callee whose first instruction is an unconditional return; an unsized `hop___assert_fail` whose entry jumps into its own body, `mystack_chk_fail_count`, `machine__exit` and a `stub___stack_chk_fail` called with code after it stay returning; a Thumb caller and callee are found by their instruction addresses, so a Thumb `probe` ends at its unsized `tstub___stack_chk_fail` and a sized 8-byte Thumb `wide___stack_chk_fail` stays returning) | `option noreturn_known on\|off` |
| `kuna-importdata.xml` | a data import read through its `__got` slot prints as a dereference of the anonymous slot (`*dat_100004000`; 921 such reads in an arm64e iOS system daemon, `*dat_1041cc6c8` for the stack guard in a large third-party iOS app) although the slot is named for the import and painted externref | P9 naming-policy (`PrintC::op_load` resolves a LOAD through an externref import slot as `ActionDeindirect` resolves a call through it) | `option importdata on\|off` (kuna settable, default on) |
| `kuna-objcrefs.xml` | A large third-party iOS app (84 MB arm64, Swift + ObjC): every message send read `objc_msgSendSuper2(&super, dat_1045b76f0)` even with `objc on`, and 274 of 1,622 calls in a 500-function sample were `sub_1034xxxxx(obj)` through an anonymous `__objc_stubs` entry. P1 external-refinement (`analyzers/objc/kuna_objcrefs.rs` names `__objc_selrefs` / `__objc_classrefs` / `__objc_superrefs` slots and the `objc_msgSend$<sel>` stubs with a pinned prototype; `loader/kuna_dynrelocs.rs (macho_chained)` unpacks the chained-fixup rebases under `dynrelocs`) → P3 fold of the constant slots | `option objc on\|off` (names and the slot fold) |
| `kuna-ptrauthtrap.xml` | An arm64e iOS system daemon: 205 functions printed `if ((v1 ^ v1 << 1) >> 0x3e & 1) { (*SoftwareBreakpoint(0xc471,..))(); }` before a tail call, the compiler's inline check of an `autibsp` result that SLEIGH hides. P2 flow-classification (`p2_lift/kuna_ptrauthtrap.rs` removes each CBRANCH edge into a `brk #0xc470..0xc473` trap block whose guard is the return-address bit test, pre-SSA) | `option ptrauthtrap on\|off` (new kuna settable) |
| `kuna-authptrcall.xml` | An arm64e iOS system daemon: three `___chkstk_darwin` calls through `__auth_ptr` rendered `(*dat_1000716c0)(...)` while every `__auth_got` call was named; `__auth_ptr` has no indirect-symbol entries. P1 external-refinement (`loader/kuna_authptrcall.rs` names each `__auth_ptr` bind slot from its chained bind and paints it `externref`) | always on |
| `kuna-cfstrings.xml` | a Mach-O `__cfstring` constant prints as its entry address (`NSLog(0x1044376b0)` in a large third-party iOS app): code references the CFString struct, and the constant-string route reads the bytes at that address | P1 external-refinement (the Mach-O `cfstrings` analysis pass; the commit types the entry an opaque `struct __CFString`, spelled `CFStringRef` through a pointer, and seeds the StringManager with its resolved string); `option cfstrings on\|off\|annotate` (kuna settable, default on; carried by `--mode aggressive`); on renders `CFSTR("...")`, annotate adds the entry address |
| `kuna-elfgotimports.xml` | an ELF `-fPIC` read of data another object defines (`stdout`, `environ`, a library global) loads a `GLOB_DAT` GOT slot and then loads through it, and printed as `*dat_<slot>`: PE/Mach-O import slots were painted externref but an ELF GOT slot never was | P1 environment-binding (`kuna_elfgotimports`: the undefined-symbol `GLOB_DAT` slots are import slots, named and painted externref) + P9 naming-policy (`importdata`) | `option importdata on\|off` (default on); x86-64 and AArch64 shared objects, with a defined-symbol control |
| `kuna-objcmeta.xml` | A third-party iOS app (1.9 MB arm64 ObjC): with `objc on` every category method stayed `sub_<addr>` (77: categories extend classes of other images, out of the class walk's reach), every ivar access read `*(long *)((long)self + dat_1001aea74)` (505 sites: the offset variable's 1-byte label never matched the 4-byte load) and a protocol-declared selector typed nothing. P1 external-refinement (`analyzers/objc/kuna_objccats.rs`, `kuna_objcprotos.rs`, `kuna_objcivars.rs`: `-[Class(Category) sel]` renames, `_OBJC_PROTOCOL_$_` names + declared encodings for the stubs, a struct per class from `class_ro_t.ivars` typing `self`) → P3 fold of the offset variables | `option objc on\|off` (names), `option objcivars on\|off` (new kuna settable; struct + typed self + offset fold) |
| `kuna-dyldcacheobjc.xml` | Foundation out of an iOS 16.4 dyld shared cache (Noelo-Lab/kuna#1623): `objc on` typed no `self` and every `objc_msgSend$<sel>` stub stayed `sub_<addr>`. A cache's small method lists hold selectors and type strings as offsets from the cache's selector base (`0x40000000`/`0x20000000`) and carry two flags in the low bits of the entry size, the strings and selector reference targets live in libobjc's `__OBJC_RO` outside the image, and `baseMethods` with its low bit set is a relative list of lists. P1 external-refinement (`loader/kuna_dyldcache.rs`: the base from the ObjCOptimizationHeader, else libobjc's `objc_opt_t`; `analyzers/objc/kuna_objccache.rs` reads through the cache; `methods.rs`/`classt.rs` decode the flags and the list of lists) on the synthetic caches of `dyld_cache_objc.py` | `option objc on\|off` (no new settable) |
| `kuna-objcdirect.xml` | UIKitCore out of an iOS 16.4 dyld shared cache: `-[UILabel _setAllowsDefaultTighteningForTruncation:]` printed its receiver as `objc_object *a0` and an ivar as `((objc_object **)a0)[0x56]`, where `objc off` at least showed `_OBJC_IVAR_$_UILabel._configuration`. The method is `objc_direct`: no method list names it, it takes no `_cmd`, and only its symbol says it is a method, so the pass never typed its `self` while still folding the offset variables it loads. P1 external-refinement (`analyzers/objc/kuna_objcdirect.rs` hints the first argument register of every method symbol no method list gave as `self`, typed `<Class> *` for an instance method under `objcivars`; the hint is unlocked, the other parameters are recovered) on `macho_objc_direct.m` | none (a correctness fix, always on under `objc`) |
| `kuna-objcsdk.xml` | A 1.9 MB third-party iOS app: 2,897 of 25,084 `objc_msgSend$<sel>` calls rendered with no argument (`setHidden:();`), `setAlpha:` showed `0x3ff0000000000000`, `setFrame:` one word for a CGRect — a framework selector is declared nowhere in the image. P1 external-refinement (`analyzers/objc/kuna_objcsdk.rs` reads `@interface`/`@protocol` methods, `@property` getter/setter pairs and `typedef`s from a user-named SDK or header directory into runtime-style encodings; the stub prototype path pins scalars to x/d registers, spreads an HFA `CGRect` over `d0..d3`, returns the flat struct) | `option objcsdk <directory>\|off` (new kuna settable, env-bridged load-time) |
| `kuna-objcforin.xml` | Perplexity iOS 26.46 (`-[SentryScope setAttributeValue:forKey:]`): every `for (x in c)` loop printed its `NSFastEnumerationState` as eight unrelated locals and read `state.itemsPtr[i]` as `*(objc_object **)(v6 + v5 * 8)`, because the header reader spelled `(NSFastEnumerationState *)` as a class pointer, could not spell the `(id [_Nonnull])` buffer or `NSDictionary`'s generic `(K [])`, and the decoder made any `^{...}` a `void *`, so the selector had no prototype. P1 external-refinement (`analyzers/objc/kuna_objcsdk.rs` lays out a pointer to a `typedef struct` with member names, an array parameter is a pointer, a generic parameter is `id`; `analyzers/objc/encoding.rs` decodes `^{Name=...}` to a pointer to that struct) → P6 `gatherOpen` types the stack object passed to the typelocked pointer | `option objcsdk <directory>\|off` (no new settable) |
| `kuna-objctypes.xml` | with the `objcivars` structs only `self` was typed: a getter returned `objc_object *`, an ivar of a local class was `objc_object *`, and a field read through either stayed `*(int *)((long)v + 8)` although the property attribute (`T@"Base"`) and ivar encoding (`@"Base"`) name the class. P1 external-refinement (`analyzers/objc/kuna_objcprops.rs` reads every `property_list_t` into class-naming getter/setter encodings; `Selectors::record` keeps the class-naming spelling of agreeing declarations; the decoder resolves `@"Base"` to the layout's struct, declared-record completion included) → P5 field resolution through the typed pointer | `option objc on\|off`, `option objcivars on\|off` (no new settable) |
| `kuna-devirtualize.xml` | A VM-protected function decompiles to the stub that enters its interpreter (an empty body). The synthetic `devirt_vm_x86_64` fixture runs `arg0 == 0 ? 7 : arg0 + 5` as bytecode in a push/ret-dispatched interpreter in its own 64 KiB `.vmp0` | P2 flow-follow (VM devirtualization) | `option deobfuscate off` vs the default `auto`, then the technique named (`option deobfuscate devirtualize`) |
| `kuna-devirtualize-interp.xml` | A function that is its own bytecode interpreter (the shape Tigress `Virtualize` gives it: the virtual PC a local, the bytecode in the image) decompiles to the interpreter loop. The `devirt_interp_x86_64` fixture (gcc -O0 from `devirt_interp_x86_64.c`) runs one virtual program with a loop and a branch through switch dispatch from writable and read-only bytecode, threaded code copied by `memcpy` into a stack-probed local or by an inline `rep movsq`, two programs interleaved through `pc[sel]`, and bytecode patched with the argument, which is reported incomplete; a Tigress-style interpreter (every variable reached through its slot's address on the virtual stack) keeps the stores and the branch that only an indexed loop reads, a second one returns slots its indexed stores wrote, not their earlier values, and a third keeps a loop's update of a slot only an indexed load reads | P2 flow-follow (VM devirtualization) | `option deobfuscate off` vs the default `auto` |
| `kuna-devirtualize-sound.xml` | A devirtualized function must not print anything false about its program: loops whose exit tests need more than two observed counter values, branches on memory, globals and pointer arguments, two branches to one label, values across System V calls, two virtual exits into one native epilogue that must run once, a virtual branch decided by a flag a join merged, memory a call writes through a stack-passed pointer and past the first 16 bytes behind a pointer argument. The synthetic `devirt_vm2_x86_64` fixture runs twenty hand-written bytecode programs through one interpreter; three of them report an incomplete program in the header | P2 flow-follow (VM devirtualization) | the default `auto`, one pass (strict correctness fixes) |
| `kuna-devirtualize-frame.xml` | A read through a computed frame address in a devirtualized function is printed ahead of every direct write of frame storage it may read. The `devirt_frame_x86_64` fixture (gcc -O0 from `devirt_frame_x86_64.c`) is a hand-written Tigress-style interpreter whose program reads `st[i]`, stores the sum to `st[2]` and reads `st[i]` again; the first read printed inside both sums, so the one after the store read `st[2]` back for `i = 2` | P6 implied expressions (`p6_variables/kuna_stackloadcover.rs` `crosses_write`, body policy `loads_before_frame_writes`) | the default `auto`, one pass (strict correctness fix) |
| `kuna-devirtualize-slot.xml` | A value stays out of a frame slot that a read through a computed frame address may still see. The `devirt_slot_x86_64` fixture (gcc -O0 from `devirt_slot_x86_64.c`) is a hand-written Tigress-style interpreter whose program computes `st[0] & st[1]` and then reads `st[i]`; the AND took `st[1]`'s variable and printed as `v2[1] &= v2[0];` ahead of the read, which returned 8 for `a = 7` where the program returns 16 | P6 merge (`p6_variables/kuna_slotloadorder.rs` `keeps_apart`, in the copy and adjacent merges) | the default `auto`, one pass (strict correctness fix) |
| `kuna-devirtualize-bitscan.xml` | a VM handler that runs `bsr` or `bsf`, which SLEIGH writes as a loop inside the instruction: the branch back was read without its sign and left the instruction, so the result register kept its old value and a branch on the scan printed one arm (`devirt_bitscan_x86_64`) | deobfuscation (`kuna_symemu/oploop.rs`) | `option deobfuscate devirtualize` (strict correctness fix) |
| `kuna-devirtualize-condwrite.xml` | a `cmov` in a devirtualized body was taken for a certain write, so the value it may not replace was dropped: `pick` in `devirt_condwrite_x86_64` selected 9 over 0 in place of 5 | devirtualizer emission (`deobf/kuna_devirtemit.rs`) | the default `auto`, one pass (strict correctness fix) |
| `kuna-devirtualize-alias.xml` | a devirtualized body took two pointer arguments to point apart, so `*p` read after a store through `q` kept the value stored through `p`: `two_pointers` in the `devirt_alias_x86_64` fixture printed `return 0xb;`, wrong when `p == q` | P2 flow-follow (`deobf/kuna_devirtalias.rs` `AliasRule`) | the default `auto`, one pass (strict correctness fix) |
| `kuna-devirtualize-floatcalls.xml` | a Windows x64 function that sets XMM1, calls out and tests XMM1 printed `return 1;` without the test, because calls were taken to keep every vector register, and a call that passes a float in XMM0 lost it (`devirt_floatcalls_x86_64.exe`) | deobfuscation (`kuna_devirtualize.rs` `outside`) | `option deobfuscate devirtualize` (strict correctness fix) |
| `kuna-devirtualize-slotchoice.xml` | A VM handler that stores to one of two neighbouring stack slots, the second when 12 comparisons hold, printed as a store to the first one: `keep` in the `devirt_slotchoice_x86_64` fixture came out as `return a0 * 0x2e + 7`, wrong for every argument below 100 and without a warning | deobfuscation (`deobf/kuna_symexpr/certain.rs`) | `option deobfuscate devirtualize` (strict correctness fix) |
| `kuna-devirtualize-store.xml` | A store into a devirtualized frame through an address the program keeps XOR-ed or offset had no guard, so a later read of the slot kept the value from before it: `store_through_a_keyed_address` and one path of `store_on_each_branch` in the `devirt_store_x86_64` fixture printed `return a0;` where the program returns `a0 + 5` | P3 heritage (`p3_dataflow/kuna_framestores.rs` `mark`, body policy `guard_stack_stores`) | the default `auto`, one pass (strict correctness fix) |

| `kuna-deobfuscate-again.xml` | Setting `option deobfuscate` again and decompiling the same function again printed the raw interpreter: the second recovery read its instructions from the body the first one had installed, and the header of the first result stayed on the page, after `off` too. `sw_writable` of the `devirt_interp_x86_64` fixture is decompiled six times in one session, with the technique named four times and off twice, with and without a new `load function`; two comments the user attached, one the recovered body prints and one the interpreter prints, have to survive all of them | P2 flow-follow (`kuna_deobf.rs` `front` and `clear_stale_warnings`) | `option deobfuscate devirtualize` vs `option deobfuscate off` in one session (strict correctness fix) |
| `kuna-riscv64-int-float-struct.xml` | RISC-V lp64d passes and returns `struct { long a; double b; }` in a0 + fa0, `{ float, int }` in fa0 + a0 and `{ float, double }` in fa0 + fa1; riscv64-fp.cspec joined all three into a1:a0, so callees read the floating field from an unnamed fa0 and callers stored a stray a1 into it | P4 calls (riscv64-fp.cspec `float-field-struct` and `float-integer-struct` rules, `p4_calls/kuna_aggregateabi.rs` `assign_fields`) | none, one pass (strict correctness fix) |
| `kuna-riscv32-int-float-struct.xml` | RISC-V ilp32d passes and returns the padded `struct { int a; double b; }` in a0 + fa0; riscv32-fp.cspec passed it through a pointer, so `take_id` subtracted the address of `s` | P4 calls (riscv32-fp.cspec direct-field rules) | none, one pass (strict correctness fix) |
| `kuna-riscv-narrow-float-struct.xml` | the direct-field rules of the hard-float RISC-V models also reached soft-float (lp64) and single-float (lp64f) images, which pass `struct { long a; double b; }` in a0 + a1, so `put_ld` stored an unnamed a1 into `gd` | P4 calls (`p4_calls/kuna_riscvfloatabi.rs` `apply` drops the rules when the ELF header states a float ABI narrower than double) | none, one pass (strict correctness fix) |
| `kuna-arrayelementretype.xml` | ARM32 and big-endian PowerPC32 `probe` keep `&frame[1]` in a saved register. Retyping it to a pointer to a record wrapping one element used to split the array and lose its name. P6 `funcdata_spacebase.rs` (`gather_open`) keeps the original element for frame layout and prints the pointer cast. | always on (`retype` directive) |
| `kuna-opaquepointerretype.xml` | `probe` keeps `&frame[1]` in a saved register (ARM32 r4, PowerPC32 r29); `retype` to a pointer to a bodiless `struct Opaque` added a default one-byte frame range that split the array, the copy holding the address was propagated away, and the retype was refused with `int4 *v3` printed instead. P6 frame layout under the stable-names replay (`p6_variables/funcdata_spacebase.rs` `gather_open`): a value carrying a replayed retype's lock whose pointee has no size lays its range out by the pointee it was printed with (`kuna_stablenames.rs` `printed_pointee`) | always on (`retype` directive) |
| `kuna-stackpointerretype.xml` | `probe` keeps `&frame[1]` in a saved register (ARM32 r4, PowerPC32 r29); `retype` to a 16-byte `Probe *` re-laid the frame as a `Probe` record, which turned the pointer's definition into a copy that was propagated into its readers: the C printed `consume(&v4)` and the retype was refused. P3 copy propagation (`p3_dataflow/ruleaction_3.rs` `RulePropagateCopy`) keeps a copy that is a definition the replayed retype's lock matched (`p6_variables/kuna_stablenames.rs` `is_retyped_definition`) | always on (`retype` directive) |
| `kuna-poolfallthru.xml` | ARM32 `probe` (little- and big-endian) ends in a call kuna cannot prove no-return, followed by its PC-relative literal pool; the walk took the call's fall-through, decoded the constants as instructions and printed `halt_baddata(); // warn: Bad instruction` after the call. P2 flow classification (`p2_lift/kuna_funcboundflow.rs` `kuna_should_bound_at_pool`): a call's fall-through onto a literal pool the Listing's trusted loads prove (`kuna-analysis` `listing/kuna_poolextents.rs`) ends the function | `option funcboundflow off\|on` |
| `kuna-chkstkdarwin.xml` | Apple clang calls `___chkstk_darwin` before a frame larger than a page or a variable-length array, and reads the argument registers after it; the AArch64 model kills x0, x1 and x8-x18 at the call, so `_big_frame`, `_vla_last` and `_probe_stub` printed `(void)` and assigned the probe's result | P2 flow classification (`p2_lift/kuna_chkstkdarwin.rs` removes the probe call from the raw p-code of a Darwin AArch64 image, through the GOT slot, an arm64e `__auth_ptr` slot or the `__stubs` entry; an AArch64 ELF function merely named `___chkstk_darwin` keeps its call) | `option chkstkdarwin on\|off` (destructive, default on) |
| `kuna-typevote.xml` | `put_u32_be` shifts its `uint4` parameter through merge copies that type inference never saw, so each read printed a cast back to the declared type, `(uint4)a1 >> 0x18` | P5 type propagation (`p5_types/kuna_typevote.rs` types a variable left `undefinedN` by a vote over the ops on its instances) | `option typevote on\|off` (default on) |
| `kuna-gotonext.xml` | gcc and clang `-O2` switches whose cases fall through printed `goto label_X;` directly above `case 1: label_X:`, clang's chain printed `case 3:` first, and a loop exit printed `goto` where `break;` goes there | P8 goto quality (`p8_structure/kuna_gotonext.rs` censuses the final structured tree at print time; `Funcdata::chain_fallthru_cases` re-derives the fall-thru chains before the case sort) | `option gotonext on\|off` (default on) |
| `kuna-panicloc.xml` | A Rust panic site passes `&'static core::panic::Location`, which printed as a bare address: `panic_fmt(..,0x2002c0)` | P1 external refinement (`kuna-analysis` `strings/kuna_panicloc.rs` finds the records by shape, types them `core::panic::Location` and names them after file, line and column) | `option panicloc on\|off` (default on, Rust images only) |
| `kuna-brktrap.xml` | AArch64 SLEIGH lifts `brk #imm` to a jump through `SoftwareBreakpoint`, which flow truncated to a call that returns, so a function whose overflow or bounds check ends in a compiler trap printed as `void` and passed the value it returns to the trap, or returned a value fabricated from a call through it | P2 flow classification (`p2_lift/kuna_brktrap.rs` matches the lowered `brk` with a compiler trap immediate, `#1`, `#1000`, `#0x5500`-`#0x55ff`, `#0xc470`-`#0xc473` or `#0xf003`, and `flow.rs` ends the flow there with a no-return halt; `#0xf003` also reads its `__fastfail` code from `w0`, so the code prints; `brk #0xf000`, `brk #0` and `brk #0x800` are controls) | none (strict fix): one pass at the default |
| `kuna-udtrap.xml` | x86 SLEIGH lifts `ud2`, `ud1` and `ud0` to a jump through `invalidInstructionException`, which flow truncated to a call that returns, so a function whose overflow check ends in a compiler trap returned a value fabricated from a call through the trap, and `free(p); __builtin_trap();` read as a free followed by a call to somewhere unknown | P2 flow classification (`p2_lift/kuna_udtrap.rs` matches the lowered undefined instruction, and `flow.rs` ends the flow there with a no-return halt; a `ud2` that opens Xen's or KVM's forced-emulation prefix, `ud2` followed by `xen` or `kvm`, resumes and is a control) | none (strict fix): one pass at the default |
| `kuna-ebpf-elf-map-reloc.xml` | kuna [#1652](https://github.com/Noelo-Lab/kuna/issues/1652): a `clang --target=bpf -c` object did not load (EM_BPF 247 had no language), and with `--target` the `R_BPF_64_64` map reference was written as one 64-bit word over the start of the 16-byte `lddw`, so `prog` printed `halt_baddata()` | P1 loader (`kuna-analysis` `loadimage_object.rs` maps EM_BPF to `eBPF:LE\|BE:64:default`; `loader/reloc_apply.rs` patches `R_BPF_64_64` into the two `imm` halves at +4 and +12, `R_BPF_64_32` into the call `imm` as `(S + A - P) / 8 - 1` with the REL addend `(imm + 1) * 8`, so a static callee named by the `.text` section symbol is the one its `imm` selects, in either byte order, and `R_BPF_64_ABS64/ABS32/NODYLD32` as data words; a pspec `<default_symbols>` label outside the default code space at a call target names the callee, so `call 1` prints `bpf_map_lookup_elem`) | none (strict fix): one pass at the default |
| `kuna-boundschecked.xml` | GCC passes a size given as both capacity and count to a C11 Annex K function by copying x3 into x1 (`mov x3,#64; mov w2,#0; mov x1,x3`), and call recovery dropped the later register, so `memset_s(p, 64, 0, 64)` printed `memset_s(v1,0x40,0)`; a Thumb `memcpy_s` also took its caller's pushed `r3` as a fifth argument (GCC 15 -O2 -fPIC shapes, AArch64 both byte orders and Thumb-2) | P1 external refinement (`kuna-analysis` `protos/kuna_libcsigs.rs` seeds the Annex K rows onto the imports) | none (always on) |
| `kuna-importslotvalues.xml` | `-fPIC` code that stores an import's address loads it from the import's ELF `GLOB_DAT` slot, and the slot's own value printed as the slot (`g_read = dat_2530`) | P9 emission (`p9_emit/printc.rs` `import_slot_address` prints the value of a slot whose symbol `elfgotimports` found typed a function as the import and one typed data as `&import`; an untyped weak import keeps its slot and is the control) | `option importdata off` = the bug, the default = the fix |
| `kuna-vcallthis.xml` | a virtual call loads its target from a slot of a table the object's first word points to and passes the object in rdi; rdi is read by that load too, so only_op_use rejected its trial and `obj->vfn(obj)` printed with no arguments | P4 active-input trial scoring (`p4_calls/kuna_vcallthis.rs` activates the first argument register's trial at a CALLIND whose target is two loads rooted at the value it holds; a first register holding another value and a one-load call are controls) | `option vcallthis off` = the bug, the default = the fix |
| `kuna-vcallthis-a64.xml` | the AArch64 twin of `kuna-vcallthis.xml`, with the object in x0 | P4 active-input trial scoring (`p4_calls/kuna_vcallthis.rs`) | `option vcallthis off` = the bug, the default = the fix |
| `kuna-dataname.xml` | naming a global took `data <addr> <decl>`, which also states and locks a type; `map data-name` states the name alone, and `dat_f00` prints as `ticks` with the rest of the C unchanged (hand-assembled x86-64) | P9 naming-policy (`p9_emit/printc.rs (global_data_name)`, `kuna-console/src/kuna_dataname.rs`) | the first decompile, before the directive |
| `kuna-keeps.xml` | a value kept in a scratch register across a helper that calls through a pointer was lost, since no body shows that the helper keeps it; `map keeps` states it, and the same pair without the directive still loses it (hand-assembled x86-64) | P4 call effects (`p4_calls/kuna_calleepreserves.rs`, `kuna-console/src/kuna_keeps.rs`) | the second pair |
| `kuna-entry-register.xml` | a register value known at one function's entry could be stated only through `set track`, in the database every function's analyses read; `map entry-register` states it for the named function, and a second function with the same body keeps its read of the register (hand-assembled x86-64) | P3 entry values (`p3_dataflow/kuna_entryregister.rs`, `kuna-console/src/kuna_entryregister.rs`) | the second function |
| `kuna-entry-register-calls.xml` | a register with a stated entry value was unknown behind every call; it keeps its constant if nothing the call runs writes it, through the callee's own calls too, and not where one of those writes it (hand-assembled x86-64) | P3 entry values (`p3_dataflow/kuna_entryregister.rs`) | the function whose call writes the register |
| `kuna-entry-register-every.xml` | a register that a whole program keeps at one value had to be stated function by function; `map entry-register *` states it for all, and a function's own value wins (hand-assembled x86-64) | P3 entry values (`p3_dataflow/kuna_entryregister.rs`, `kuna-console/src/kuna_entryregister.rs`) | the function with a value of its own |
| `kuna-dataname-alias.xml` | an authored SPARC function that walks a structure passed by value through its pointer; `map data-name` gives data the name that pointer's local would take (`node_addr`), so the local is `node_addr_1` | P9 emission (`p9_emit/printc.rs (emit_indirect_input_aliases, global_names_taken)`) | always on |
| `kuna-restart-mints.xml` | a function restarted to recover a lowered switch typed its first parameter with the structure the restarted pass minted after the one the discarded pass left (`struct_1 *`), where a decompile with no restart typed it `struct_0 *` | P5 structure synthesis across a restart (`p5_types/kuna_structsynth/shard.rs (discard_since)` destroys the discarded pass's structures before the re-flow, `infra/decompile_drive.rs (run_pipeline)`) | the first decompile before the fix = the bug; `option loweredswitch off`, which needs no restart, gives `struct_0 *` |
| `kuna-openparams.xml` | `extern int scale();` was refused as bad syntax; it states the return type alone, so a caller that passes its own second parameter on keeps it (`scale(a0 + 1,a1)`), the function keeps the parameters its body reads, and a list stated before it stays (hand-assembled x86-64) | P4 prototype-source (`kuna-console/src/kuna_openparams.rs`) | the first decompile, before the declaration |
| `kuna-deepshift.xml` | a logical right shift of a signed `long` sum nested past eight operations printed as a signed shift, which copies the sign bit (authored C, clang -O1) | P9 emission (`p9_emit/kuna_unsignedread.rs`) | none (strict fix): one pass at the default |

`kuna-storecopyeffects.xml` pins the AArch64 address-spill store across calls,
repeated stores, a load between calls, and a truly dead-store control. The
compiled round trips in `kuna-cli/tests/store_copy_effects.rs` also exercise
aliasing and distinct pointers on AArch64 and x86-64 at `-O0` and `-O2`.

`kuna-varsources.xml` pins register and stack source comments after copy
elimination, PHI and CMOV merging, byte narrowing, and paired-register returns.
It also checks explicit names, the absence of parameter source comments,
outgoing call copies versus genuine local definitions, and the `namestyle
ghidra` control. Its x86-64 instructions are independently
assembled synthetic examples; it contains no bytes from the reported binary.

`kuna-parameter-alias.xml` checks that a name/type assertion on a later EDX
local preserves the incoming parameter, its entry comparisons, and the value
passed to a callee across repeated decompilation. Its instructions are synthetic.

`kuna-custom-call-storage.xml` checks an authored MSABI caller whose getter
return is passed in EDX to a callee with one explicit formal. Repeated builds
retain that value and the one-formal signature; the ordinary two-slot prototype
passes the same value as argument two. The assertion API and callable-type
interning controls are in `kuna-console/tests/verify_assertplane.rs`.

Infrastructure testcases (no GH issue; they regression-test the kuna stage machinery
itself): `kuna-console.xml` (registry + `stage list/map/status`), `kuna-assert.xml`
(`kassert` routing + reported rewind scopes), `kuna-restarts.xml` (restart-reason
observability on the switchmulti multistage restart), `kuna-pipeline-quality.xml`
(reduced-pipeline sub-queries + the goto-quality metric), `kuna-regions.xml`
(S7 region-identification observability: `region tree/blocks/walk` from the angr
RegionIdentifier port over the REAL `bblocks` CFG — `build_from_block_graph`, the
W7 block-graph adapter closed in regionstructure Inc 0, including the per-block
`endsWithBranchindOrCbranch` `lastOp` probe — on a loop+diamond CFG;
`docs/spec/07-regions.md`), `kuna-listing-flag.xml`
(the Listing/xref disassembly tier flag `option listing on|off`, default-off: parses,
round-trips, and is inert on the XML path — PR1 of the Listing/xref tier).
`ghdec-fast-funcdisc.xml` clears that wrapper architecture and loads a real PE
twice: option off reproduces the missing direct callee, and option on discovers
and decompiles its body.

`kuna-initarray-relative.xml` uses
`<decompilertest fid_db="tests/fixtures/fid/initarray.fid">` to supply a FID
database for all `load file` commands in that test file. Like the image
path, it is relative to the working directory. With FID off the constructor and
destructor have their array names. With strict FID both names still work and
the signature names select the same bodies.

A script command may use `<com expecterror="true">...</com>` when failure is
the regression witness (for example, the option-off pass). Its actual console
error is included in the matchable output, and the next command runs. The
command must fail; success is a file error. Unexpected errors still abort.
Output and expected diagnostics remain matchable if the script closes its
output redirect; capturing them does not reopen it.
Use direct commands rather than nested `source` scripts with this attribute.

`kuna-calleeretpreserves.xml` also covers a declared-void direct helper with a
terminal failure call: marking and unmarking the leaf refreshes the cached body
summary.
`kuna-cli/tests/direct_call_return.rs` checks native and recompiled emitted C
at `-O0` and `-O2`, real return-register writes, unknown returning calls and an
incomplete helper. These are authored MSABI probes in an ELF container.

`kuna-floatprecision.xml` pins authored scalar and packed SSE binary32 inputs
widened for binary64 subtraction/addition before one final narrowing, plus
widened multiplication/division and float-only/conversion-only controls.
`kuna-cli/tests/float_precision.rs` recompiles the emitted C with GCC and Clang
at `-O0` and `-O2` and compares its bits against the assembly for cancellation,
subnormals, overflow, signed zeros, infinities and individual NaN payloads.

`kuna-arm-conditional-switch.xml` pins authored A32 `SUBS`/`ADDPL PC`
branch tables, including case bodies that share a saved-frame epilogue, with
`tailcalljump` on and off. Unconditional `ADD PC`, healthy `ADDLS PC`, and a
real indirect function-pointer call are controls. `kuna-cli/tests/arm_conditional_switch.rs`
compiles the untouched emitted bodies with GCC and Clang at `-O0` and `-O2`
with undefined-behavior checks and exercises every case and signed boundaries.

- `kuna-sparc-double-abs.xml`, `kuna-sparc64-double-abs.xml`: binary64 absolute value from a high-word `fabss`, without a numeric high-word cast.

- `kuna-sparc-double-sign.xml`, `kuna-sparc64-double-sign.xml`: binary64 negation from a high-word `fnegs`, without a numeric high-word cast.

- `kuna-sparc-register-pair.xml`: a SPARC32 register pair loaded whole by `ldd` on one path and set as two 32-bit values on the other keeps a loop index and a counter as separate locals (always on; without it they fuse into one 64-bit local updated with `CONCAT44`).

- `kuna-sparc64-registerpair.xml`, `kuna-sparc32-registerpair.xml`: `ldd`, `std`, `ldda` and `stda` move both registers of their pair: two zero-extended words in the 64-bit language, 8 bytes in the 32-bit one, `%g1` alone for a load to `%g0`, 0 and `%g1` for a store from it, and two 64-bit words for `ldda` with a twin ASI, immediate or in `%asi` (always on; one pass, a strict fix).

- `kuna-sparc-trap-resume.xml`: a `ta 0x10` in the delay slot of `ba` lifts to the trap's `call` followed by the branch's `goto`, and a function is declared at the branch target. The `goto` is where the trap resumes, so the function prints the trap once and returns the resumed code's `3`, with no call to the declared function (always on; one pass, a strict fix).

- `kuna-integer-float-rounding.xml`, `kuna-integer-float-rounding64.xml`, `kuna-integer-float-rounding-x87.xml`: an integer-to-float conversion keeps its rounding through a later float conversion or a narrower float trace (always on), while exact intermediates, x87 extended conversions and `fld1` still combine.

`kuna-global-load-call-order.xml` keeps a post-call memory-loaded global write after the getter, including a later call, a loop marker and a no-final-call control. The CLI roundtrips check an impure getter, a computed-value reload control and overlapping x86-64 SIMD reads using GCC/Clang at O0/O2.
- `kuna-register-pair-call-args.xml`: overwritten wide-return register components at an undeclared call, with single-half and unchanged-pair controls.

`kuna-pointer-storage-literal.xml` publishes a pointer through a mapped byte frame
and checks that its compound initializer converts the integer carrier back to a
pointer. The CLI companion compiles fresh PE32/ELF64 examples with Clang and runs
the Linux native/recompiled functions at O0/O2. Source: `src/pointer_storage_literal.c`.

`kuna-ppc32picimports.xml` changes the live option off/on/off after loading one
PPC32 ELF. Only the enabled pass names its proved terminal call and removes the
unreachable continuation. The shared stub remains anonymous. The CLI companion
covers both byte orders, both stub forms, direct and indirect calls, entry
contexts, returning callers and unproved memory or control flow.

`kuna-ppc32picimports-indirect.xml` checks an indirect caller selecting a returning
slot through the same stub as a terminal direct caller. Its return is preserved.

`kuna-ppc32picimports-runtime.xml` loads images with different relocations in one
process. Each caller uses its own image's metadata; returning callers keep their
original calls and continuations. Other PPC32 stages exercise callback entries,
spills, computed transfers, packed pointers and executable mapping boundaries.
All retained ELF fixtures are generated by `ppc32_import_fixture.rs` and checked
byte-for-byte by the CLI integration suite.

`kuna-ppc32picimports-reversed-save.xml` preserves the returning continuation
when an unaligned reversed store overlaps the saved PIC base. Its CLI companion
covers both byte orders and a neighboring-store control that still recovers
the terminal import.

`kuna-ppc32picimports-slot-clobber.xml` retains a return after an imported copy
overwrites a writable relocation slot, across off/on/off option toggles.

- `kuna-ppc32picimports-abi.xml`, `kuna-ppc32picimports-abi-indirect.xml`, and
  `kuna-ppc32picimports-driver.xml` exercise explicit `ppc32picimports abi`
  recovery, including ordinary returning callers and compiler start files.

`ghangr-godwarfsig.xml` checks opt-in Go DWARF scalar/pointer signatures,
compressed cross-unit references, result roles, caller propagation and a wrong-register
control. Its console companion executes hermetic and native recovered Go bodies.

`ghangr-go-dwarf-string-inputs.xml` checks the two physical Go string input
words, the ABI slot after an earlier scalar, numeric byte iteration, a retained
bounds branch, and explicit prototype precedence. The stage also exercises
malformed pairs and a word-identical scalar signature.

`ghangr-go-pair-results.xml` checks opt-in paired 64-bit Go integer results,
ordinary local struct storage, destructuring calls and nested result selection.
Its console companion covers the option gate, malformed cross-unit DWARF,
metadata collisions, indirect calls and complete emitted native Go bodies.

`ghangr-go-string-pointers.xml` exercises internal byte-string arguments in C and
Go output, including escapes, UTF-8 and the data-pointer conversion. Its emitted
Go bodies also compile and execute against a byte-checking sink.

`kuna-ppc32picimports-runtime.xml` covers both caller-local `on` bindings and
ABI-mode reloads of images whose legacy fingerprints collide, plus a TAR helper
whose skipped assignment must not become a no-return import contract.

`ghangr-joined-callback-return.xml` covers late typed callbacks returning an
integer pair: either component, a narrowed high component, both components,
whole forwarding, and scalar and void callback controls.

`ghangr-integer-field-extract.xml` checks narrow, narrow-then-widen, and shifted
integer fields in C, Go and Rust. Native CLI tests execute the complete emitted
callers against boundary values and check that each helper is called once.

`ghangr-go-store-value.xml` checks Go integer destination conversions for fields,
plain/indexed pointers and a side-effectful call, with all integer widths and
complete native bodies covered by the CLI integration fixture.
`kuna-kernelcache.xml` loads a synthetic arm64 kernel collection three ways: the
bare MH_FILESET with `kernelcache off` (one image, no symbols), its kext out of an
IMG4(IM4P(LZFSE)) wrapper, and its kernel out of a bare IM4P(complzss). The
fixtures and their generator live in
`decompiler/crates/kuna-analysis/tests/fixtures/kernelcache/`.
`kuna-kernelcacheboot.xml` loads the kext of a synthetic Auxiliary collection
twice: with `kernelcache-boot off` its calls into the kernel go through
unresolved slots, and by default they are named from the boot collection that
sits beside it (`linked/` in the same fixture directory).

`ghangr-go-pointer-arithmetic-32.xml` and `ghangr-go-pointer-arithmetic-64.xml`
check live pointer bases through constant, negative and signed dynamic byte
offsets in Go loads, stores and returns. Integer-address reconstruction remains
a control. The CLI companion builds both authored assembly fixtures and runs
the complete emitted functions with Go pointer checks and full-array canaries.

`kuna-elf-unwind-pcread.xml` checks an authored PowerPC PC-relative literal read.
Between `mflr r9` and the literal load, `lfsux` writes f9 and updates r31.
The complete body returns `a0 * 3 + 7`. A second image reads LR twice and
returns 7 through the second copy, across an `ori` and a four-byte `lswi`.
A third has the first computation and a sized function symbol but no
unwind record. All three images are authored by
`decompiler/crates/kuna-cli/tests/fixtures/elf_unwind_fixture.rs`.

`kuna-assert-callee.xml` checks `override indirect`: an indirect call and an
indirect tail jump each print as a direct call to the stated function, and the
tail call to a callee marked no-return ends the function with no return. The CLI
companion covers `--assert callee` on both surfaces and every refusal. The
fixture source is `decompiler/crates/kuna-cli/tests/fixtures/assert_callee.c`.

`kuna-rust-process-exit.xml` preserves exit status and preceding stores while
removing dead trap flow after a known Rust standard-library process exit.
Different namespaces and a longer similarly named function retain their callers.

`kuna-piecepathology.xml` checks that a function handing back a call declared
`int` returns 4 bytes on x86-64, not the whole of rax: `next_byte` inlines
`getc_unlocked` and refills through `int __uflow(FILE *)`, whose upper half of
rax is undefined. `kuna-regpiece.xml` pins the same fix on `sh_openpipe`.

`kuna-tailcycle-intreturn.xml` checks the same width when the declared `int`
is returned beside another call's result: two functions that tail-call each
other and a declared `int forward_byte`, the shape of readline's
`rl_forward_char`. The partner's call output narrows with the RETURN, so both
return `int4` and the declared call is not zero-extended. A second chunk
covers an indirect tail call and a signed and an unsigned declared result side
by side. `kuna-tailcycle-pairreturn.xml` pins the i386 case that does not
narrow: a declared `long long` in `edx:eax` keeps the whole pair.

`gh1922-declared-caller-readarg-thumb.xml` checks Thumb callers with declared
fixed parameter lists that save `r3` as gcc's alignment pad (`push {r3, lr}`):
a newlib-shaped copy keeps the size the caller also multiplies with, and the
`data` and `len` a caller passes on untouched. A callee that reads only `r0`
and `r1` still gets two arguments.

`gh1922-pushpad-caller-readarg-thumb.xml` checks the same alignment pad with
no declaration: a Thumb caller whose `push {r3, r4, r5, r6, r7, lr}` stores
`r3` beneath `lr` keeps the length it also stores, a callee that reads only
`r0` and `r1` still gets two arguments, and a caller that saves `r0`-`r3` in
a push of their own (a variadic register save) still loses it, as does one
that pads with `push {r3, ..., lr}` and saves `r1`-`r3` with `stm` (clang
-Oz).

`kuna-calleereadarg-calleepad-thumb.xml` checks the pad in the callee's
entry: NuttX `env_removevar` opens with `push {r3, r4, r5, lr}` and reads the
index its caller tests (`subs r1, r0, #0; blt`), so the call passes it. A
callee with the same pad that never reads `r1` gets one argument, and one that
saves `r2` and `r3` with `push {r2, r3}` for `va_arg` still declines.

`kuna-calleereadarg-zeroing.xml` checks that a zeroing idiom in a function's
entry block (`xor %eax,%eax`, iproute2 `print_fou_mapping`'s `pxor
%xmm0,%xmm0`) does not make the function variadic, so a call keeps the length
its callee reads and the caller tests (`sub $0x14,%ecx; js`). A function with
a SysV register save behind `test %al,%al` still declines.

`kuna-retvalue.xml` checks that a function its callers read a result from
returns it though it also stores or loads through it, and that zero stores into
globals do not make a returned zero look like a `-fzero-call-used-regs`
epilogue. gcc -O2's `make_cell` stores through what `malloc` returned,
`skip_blanks` loads through the pointer it advances, and `lookup` walks a list
through its cursor, each read by `main`: they print their return, where they
printed `void`. `reset` (`movl $0,gi; xor %eax,%eax; movl $0,gj; ret`) returns
its zero. `push_cell`, whose result `main` ignores, stays `void`. A strict fix
with one pass.

`kuna-vcmp-carry.xml` checks the ARM conditions that read the carry after
`vcmp`/`vcmpe` and `vmrs APSR_nzcv, fpscr`. The hardware sets C for unordered
operands, so `hi` and `cs` are taken for a NaN and `ls` and `cc` are not; each
printed test is false exactly when its branch is taken, NaN included.

`kuna-epiloguepop.xml`, `kuna-epiloguepop-sysv.xml` and
`kuna-epiloguepop-x87.xml` check float functions whose eight-byte (i386:
four-byte) frame is a `push rax` / `pop rax` and whose spill overwrote the
pushed slot (GH-1969). The register the epilogue pops is not the return value
beside the float in `xmm0` or `ST0`: the Win64 half selection
`((float *)&d)[i]` keeps its index parameter and indexed read, a Win64 float
array is returned by index, clang's System V `float twice(float x) { g(); return
x * 2.0f; }` returns `a0 + a0`, the issue's function without a red zone reads as
its red-zone build, and the i386 `twice` returns `ST0`. A `pushfq; pop rax`
still returns the flags, a pop beside an `xmm0` that is only stored still
returns the popped argument, an eight-byte `struct { float f; int i; }`
built in the frame and popped into `rax` keeps its `rax` return, and clang
`-Oz`'s `push 5; pop rax` beside a discarded float read still returns 5.

`kuna-passthrough-filegap-arm.xml` and `kuna-passthrough-filegap.xml` check a
tail-call wrapper that forwards a double and a pointer untouched, on ARM
hard-float and SysV x86-64. The callee's stated prototype names the double's
VFP or XMM register first, as an integer `passthrough` does not forward,
or as a register its body only stores. The wrapper still takes the pointer in
`r0` or `rdi` and passes it on, because those conventions fill float and core
argument registers apart. Before, it printed `bits_tail(void)` and
`sst_tail(void)` and passed nothing, with one pass.

`kuna-passthrough-overstated-arm.xml` checks two Cortex-M wrappers of a callee
whose recovered prototype names four registers, of which its body reads two:
a tail call and ChibiOS's lock, call, unlock shape. The callee's alignment pad
is read as a stack argument of a call it makes, and that gives it r2 and r3.
Its list fills the register file and names registers the body does not take,
so `passthrough` refused all of it, and both wrappers printed `(void)` with
`waitS();` once the callee was stated. They now take and pass the two
registers the callee's body reads, as for a callee that stated nothing, with
one pass.

`kuna-casp-pairs.xml` and `kuna-casp-pairs-be.xml` check the comparison,
replacement and observed values of AArch64 doubleword pairs in both byte
orders, including XZR in either pair.

`kuna-sve-scalar-counts.xml` checks all four SVE scalar count widths.
It covers a scratch destination, a live argument used beside a count, and
the incoming values consumed by the neighboring increment and decrement.

`kuna-sve-xor-three.xml` checks the destructive SVE2 `EOR3` operand order,
the three-input XOR reaching a predicated store, and the scalar return after
it. Repeating a source preserves the old destination. The neighboring
unallocated encoding still stops its function.

`structheadless-any.xml` checks option `structheadless` (default `any`) on gcc
-O2 x86-64: a parameter read at 0x8, 0x10, 0x14 and 0x19 and never at 0 is a
`struct_N *` whose reads print as fields in a function no caller set vouches
for, while a `qsort` comparator that reads the same two members of both
parameters keeps `void *` for both. Under `off` every read is an element of a
cast `void *`.

`elf-export-jumps.xml` checks the separate names of an exported x86-64 GOT
jump and a PLT entry using the same slot, with and without ELF sections.

`kuna-tailmerge.xml` checks option `tailmerge` (default `on`) on gcc -O2
x86-64, where gcc copies each function's final call into every path. Three
`jmp unlock` copies print as one `unlock(a0);` after an `if` / `else if`; two
`report` calls with different arguments keep a call per path; and
`if (!table) table = make(8); add(v, table);` prints as written, its merged
argument read from `table`. Under `off` every copy is its own call and
return; under `all` the two `report` calls merge too, over a local that each
path sets. Ten callees that each pass different arguments per path are kept
apart in one restart, within the function's restart budget, and eighteen
copies of a variadic call behind a join too wide to check keep a call each.
Two `__printf_chk` copies, only one of which passes a third value, stay
apart so that path keeps it, and a no-argument call after sixteen global
updates stays one call. `extra`, declared to return `int8` over a void tail
callee, still has its two copies with different arguments kept apart.
`unl`'s two `unlock(p)` copies, one reached with `p` untouched in `rdi`,
stay one call, and `f_fp` and `f_flt` keep the declared `x` and double `d`
that only their first path passes on to a variadic callee.

`kuna-mips-exception-pc.xml` checks Octeon EPC readback, the sign-extended
word and full doubleword stores, consecutive writes, and a write from zero.
The exception-return paths check both saved PCs, the two Status write widths,
an intervening store and a local continuation. A second dispatch bypasses the
initial EPC write and can resume at a different address. Address zero is a
valid continuation when backed by code. XML decoder padding keeps its
indirect transfer.

`kuna-mips-exception-pc-n32.xml` recovers a local continuation when both
saved PCs contain its canonical sign-extended N32 address and the exception
level is unknown. A zero-extended PC with the same low word stays indirect.

`kuna-macho-rust-names.xml` loads a linked x86-64 Mach-O Rust image whose
crate is mangled v0 and whose `core` is legacy. Mach-O prepends `_` to every
symbol, so the v0 names read `__R…`; they print demangled
(`macho_rust_names::sum_points`, `__rustc::rust_begin_unwind`) beside the
legacy `core::panicking::panic_fmt`, and the C name `_start` keeps its
spelling.

`kuna-c-pragma-pack.xml` asserts two records through `parse line` with a
leading `_Pragma("pack(push, 1)")` and `_Pragma("pack(2)")`, and one ending in
GNU's zero-length array `char data[0]`, over clang's x86-64 getters for them:
the reads at offsets 5, 2 and 4 + i print as `h->port`, `p->b` and
`m->data[i]`. On main the grammar refuses the `_Pragma` string and `[0]`.

`kuna-framepointee-alias64.xml`, `kuna-framepointee-alloca32.xml`,
`kuna-framepointee-elements64.xml` and `kuna-framepointee-mix32.xml` check
option `framepointee` (default on). Their sources and recipes are in
`tests/fixtures/framepointee/`. Each file decompiles its function three
times: with the default, with the option on and with it off.
- In the hand-assembled Windows x64 function, MSVC's alias checks compare
  `out` and `in` with a frame buffer of `unsigned int`. With the option off,
  `in` takes the buffer's element type and `out` stays an integer. With it
  on, both are byte pointers, and the check casts the buffer to `out`'s type.
- In the hand-assembled i386 function, gcc's `alloca` block sits below an
  `unsigned char` local. With the option off, the block is that local's
  `unsigned char *`. With it on, it is the `int *` its stores give it.
- The clang Windows x64 `ovl_same` reads its `int *dst` as `dst[i]` and
  copies over it with an inlined byte `memmove`. `dst` and the return keep
  the `int` from the local `int` array they are compared with in every pass.
- The gcc i386 `mix_ovl` compares a local `int` array with a struct pointer.
  The array keeps `int` in every pass.

`kuna-noreturnnames.xml` checks that a listed no-return name yields to the body the
image gives it. The program's own `panic`, `err` and `verr` return, so their callers
go on (#1 to #3), called directly and through PLT stubs; before, each caller ended
at the call. Its `errx` loops and keeps its name (#4), and so does an import whose thunk
has a symbol (#5).

`kuna-c-bitfield-layout.xml` asserts three records through `parse line` over
gcc's x86-64 getters for them: `struct X { char a; int4 b : 3; int4 c; }`, one
with an unnamed `int4 : 3` and one with a zero-width `int4 : 0`. GCC puts `b`
in the byte after `a`, `c` at 4, and the members after the unnamed and
zero-width bitfields at 2 and 4, so the getters print `p->c`, `p->b`, `p->u`
and `p->z`. On main `struct X` is 12 bytes with `c` at 8, and the grammar
refuses the unnamed bitfields.

`kuna-passthroughretcall.xml` checks gcc and clang -O2 x86-64 forwarders whose
stack argument makes the call no tail jump: a single-function decompile
returns `internal`'s result, while the same wrappers of a void callee, of one
that returns a value on one path only and of one that does not return get no
result. Under `option passthrough off` `getopt_long` is void. Its gcc -O0
wrappers that end `call g; nop; leave; ret` or `call g; nop; pop %rbp; ret`
stay void, and the one that ends `call g; leave; ret` returns `g(a0)`.

`kuna-passthroughstrstack-arm.xml` checks gcc -O2 Thumb-2 forwarders that pass
stack arguments with `str` of registers they loaded or zeroed: a
single-function decompile passes all seven arguments to `internal` and all
eight to `internal_r`. Under `option passthrough off` the call has none.

`kuna-passthroughstrstack-ppc.xml` checks 32-bit PowerPC gcc -O2 `wrap7`,
which zeroes a dead local at `8(r1)` through `r10` before calling the
seven-argument `adv7`: the call keeps `adv7(a0,a1,a2,a3,a4,a5,&v1)`, where
counting the stored `r10` as a stack argument gave it `,0,0,0,0` more.

`kuna-pushedjump.xml` checks a jump to an address the function itself pushed, how
32-bit Delphi leaves a `finally` block, on i386 PE assembly in the fast mode. By
`pop eax; jmp eax`, by `ret`, with two exits and with one block inside another the
function goes on to its end (#3 to #6), and no pushed address is a function (#1);
before, they were listed as functions and the function ended at the jump or the
`ret`. After a cleanup that calls through a pointer, in a switch case, and where the
walk never reaches it, the function goes on too, with a warning that the target is
assumed (#7, #9, #10). A callback whose
address is pushed for a call stays a function (#2), and so does the target of a
`push; ret`. A call after a block and after a call through a pointer keeps the two
arguments its callee pops, by a `ret 8` past a block of its own (#11). Of two words pushed together, the one the first call
pops is not printed for the next call too (#12, #13).

`kuna-pushedjump-gaps.xml` checks where such a jump is not followed. In a function
nothing calls, neither the cleanup of a `finally` block nor the code after it is a
function, in the reliable mode and in the aggressive one (#1), and the function goes
on after its blocks (#2, #6); before, the search of the gaps took them for functions,
as they open like known ones or like the code after known ones' blocks. A pushed
address replaced through the frame register is followed to both values (#3), and one
that a jump to another function returns to is a function of its own (#4, #5). In the
reliable mode, code that opens only like functions that nothing but the code after a
block calls is not listed for it (#7, #8).

`kuna-pushedjump-switch.xml` checks that a `switch` inside such a block is still
recovered when the flow finds the block's `ret` first.

`kuna-returnfilledslot-arm.xml` checks a Thumb tail forwarder (`get_id`, which
forwards `r0`) of a callee that returns a buffer slot its own call filled
(`spi_read32`): the callee states its return, so `get_id` returns the tail
call's value.

`gh2180-data-symbol-demangle.xml` loads a linked gcc -O2 C++ image and two
x86-64 Rust objects, one mangled legacy and one v0, from
`tests/fixtures/data-symbol-names`. Their data objects print demangled the way
their functions do: `ns::counter`, `get_static::guarded` and its guard variable
`get_static::guarded_guard_variable`, read and by address,
`anonymous_namespace::hidden`, and `names::startup::allocator::ALLOCATOR` and
`names::TABLE` under both schemes. Inside `ns::Foo::f` the namespace variable
and the static member read `counter` and `sval`. Two static locals of `pick`
that both reduce to `pick::n` keep their symbol-table names. On main every one
of these objects prints its mangled name.

`kuna-importslot.xml` loads a hand-assembled x86-64 PE whose unbound IAT slots
for `terminate` and `__std_terminate` hold hint/name RVAs that decode as
`and [rcx],ah` and `xor [rcx],ah`. A call bound through a slot names the slot
as its callee, and the callee-body probe decoded it, so `passthrough` gave the
`terminate` thunk a parameter and passed `crash`'s zero to `terminate(0)`. The
probes skip an import slot now, so both thunks take nothing and the call takes
nothing (#1 to #3), and `__std_terminate` is no-return (#4). Without that
evidence the trial of a value passed through unchanged stays inactive, so
`wndproc`, which hands its four inputs to `DefWindowProcW`, gets them from the
Win32 table's row (#5). Main fails #1, #3, #4 and #5.

`kuna-stdiomacro.xml` checks option `stdiomacro` (default `on`) on gcc 11 -O2
glibc code. Inlined `putchar_unlocked`, `putc_unlocked`, `getchar_unlocked` and
`fgetc_unlocked` fast paths print as the call, including a tail call and a
tested result. Under `off` each keeps its buffer-pointer diamond around
`__overflow` or `__uflow`, and a loop-carried `getc_unlocked` keeps it under both
values.

`kuna-libcslot.xml` checks option `libctypes` (default `glibc`) on gcc -O2
x86-64 code where `fstat` or `stat` fills a `struct stat` on one branch and
another object takes the same frame slot on the other: words `memcpy`, `read`
or a helper fill, pairs handed on through a join, a struct member or a variable
element, a pair read at a variable element, and the `int[2]` a helper fills
(gnulib's `make_dir_parents`). A third pass loads the clang -O2 build of the
same source, and the loops `lo_fill`, `lo_read`, `lo_vol`, `lo_seq` and
`lo_memset` (`fstat` on odd turns, a pair filled or written on even ones) and
`s_before_vol` (a pair written before `fstat`) are decompiled from the build
that shares their slot. None of them names a `stat` member and the slot
prints at byte offsets, while a record `stat` takes by name keeps the members
it hands `show_ts` and `utimensat`. Under `off` no record is laid out.

`kuna-gotimportcalls.xml` checks calls that a `-fno-plt` build makes through an
import's GOT slot on x86-64, i386 and AArch64, which behave as calls through
the import's PLT stub do. On x86-64 `later` keeps the two values it tests and
passes to the undeclared `elapsed` under `option importtestedarg on`, and
`fmod` and `difftime` return their declared `double` with no cast. On i386
`fmod` takes two doubles instead of four stacked words. On AArch64 `twice`
passes the 64 that GCC sets once and copies into an earlier register
(`copiedconst`), `ext4(a0,0x40,0,0x40)`.

`gh2193-postloop-stackstore.xml` checks three gcc -O2 x86-64 functions whose
variable-step pointer walk leaves the frame unguarded, each storing a register
into `buf[1]`: `f` after a loop that writes the whole array, `g` before a loop
that may overwrite it, and `h` after a call that fills the array. Each store
prints on the binary's side of that loop or call. Main merged the register
into `buf[1]` in `f` and `h`, so the C assigned `buf[1]` above the loop or call
that overwrites it; testing the merge's STOREs alone then printed `g`'s store
after its loop.

`kuna-selectcse-run.xml` checks that `RuleSelectCse` merges a whole run of equal
truncations of one register (gcc -O1 PowerPC64 LE), not only the pairs its first
scan takes: the parameter keeps its 4-byte width and nothing prints `& 0xffffffff`.

`kuna-rulecache.xml` decompiles a small flattened loop (gcc -O2 PowerPC) with
option `rulecache` `off` and `far`: the C, the live IR and the number of ops
created are the same.

`kuna-pushedslot.xml` checks that a store into the upper half of a frame slot, which a
wider write filled before, stays when that half's address goes to a call, and that a
slot `push rax` only made room with is cut into the locals stored in it, which have no
value before their own first store. A value stored there and read stays, and so does a
register that a `mov` stored: it made no room. A pair whose first half's address goes to a
call is one object and is not cut.

`kuna-pushedvalue.xml` checks that a double stored in a 32-bit stack slot reaches the reads
of its halves, and a callee, where a later push or store covers a part of the slot. #2: a
`regparm` parameter whose stated prototype has it on the stack is stored for its two calls.

`kuna-anddistribute.xml` checks `RuleAndDistribute` on gcc -O2 x86-64: a mask over
an OR of three bit fields moves onto the one field that needs it.

`kuna-delphiregister.xml` checks that a 32-bit Delphi program is read under
`x86delphi.cspec`, on i386 PE assembly in the fast mode. A `register` function shows
its parameters in EAX, EDX and ECX and those on the stack, an Int64 result in EDX:EAX
and a Double in ST0; its callers pass them. A `stdcall` function and an import take
the stack alone. Before, the registers read as unset variables and
the calls passed none.

`kuna-delphistack.xml` checks the calls of the same model on assembly in the shape
Delphi compiles: a nested routine that takes its parent's frame on the stack and the
call after it, a stack argument after a loop of pushes that clears locals, two calls
that pop an Int64 above a local, two calls through a class's table that pass their
object, a call through a pointer between two saved registers, a constructor with a
`try`, a call through a class's table with a stack argument before a `finally`, a nested
routine that calls through EBP, a value saved around a call that can pop its own
return address, and a nested routine that takes the result of a virtual call.

`kuna-crtnames.xml` checks option `crtnames` on two clean-room PE files, i386
and x64, whose runtime helpers have no symbols. With the option off the i386
function calls the stack probe and the cookie check by address and its call to
`Fill` prints without arguments (#1, #3). On, both calls go, `Fill` has its
three (#2), and the function returns its value past the check (#7). The check
itself has its name (#5), and a function that compares another global the same
way keeps its `sub_` name (#4). On x64 the probe call goes (#6). A probe call of a
computed size, through a jump thunk, stays and prints the size (#8), so the call
after it has its arguments (#9). Main has no such option and fails all but #1.

`kuna-sizedend.xml` checks option `sizedend` (default `on`) on a stripped AArch64
shared object whose exported functions are sized. Two end in a call nothing proves
no-return, each followed by a function with no symbol and no direct caller: off,
their C runs on into the function after them; by default it stops at the call, where
that function begins. Three near misses keep the code after their stated end as
their own under both values: a branch of the symbol lands in it, it branches back
into the symbol, or the symbol's last instruction runs on into it. A Thumb function's
literal pool, left out of its size, does not become a function.

`kuna-crtbehave.xml` checks the value `on` of `crtnames` on two more clean-room PE
files, whose string and memory routines are of their own writing, so no fingerprint
knows them. With `table` they are `sub_`s (#1). By default `memcpy`, `strcpy` and
`strcmp` have their names and prototypes in the i386 file (#2 to #4) and `memset`,
`strcspn`, `memmove` and `strchr` in the x64 one (#10 to #13). Functions that differ
in one way (a null check, the end returned, a key that is 0 in the file, letter case, a
factor that is 1 in the file) keep their `sub_` names (#5 to #8, #14). A third file
holds functions that are a routine on short calls only: a copy that stops at a
buffer's size, a count in 16 bits, a byte changed by a variable compared four
instructions after it is read, case folded by a variable, the Latin-1 capitals folded
and an x87 path chosen by a variable. Each keeps its `sub_` name (#15 to #20). Of its two
copies the one that handles overlap is `memmove` and the other `memcpy` (#21, #22);
`table` names neither (#23). A `wcslen` whose other path, chosen by a variable,
starts with a VEX instruction keeps its `sub_` (#24); a `strnlen` whose VEX path is
chosen by a variable written after `cpuid` is `strnlen` (#25), and a `sub_` with
`table` (#26).

`kuna-sehentry.xml` checks an x86 program entry that calls an init function and
then opens an `_SEH_prolog4` frame. The frame's size is loaded back from the
stack behind a call whose pop is unknown, so the stack-pointer pass repaired it
only before it could be seen. Main leaves every later push a store through the
stack pointer and the calls without arguments, and fails all three. A second
function opens an `_EH_prolog3` frame of size 0, after which the stack pointer the
first call gets is a temporary the solve did not take for one.

`kuna-cexitreturns.xml` checks that a call to `_cexit`, the C runtime's
exit-time cleanup, returns: the function keeps its `return 7` after it (#1, #2).
A call to `exit` still ends its caller (#3). Main took `_cexit` for no-return
from Ghidra's ELF list and fails #1 and #2.

`kuna-wintypes.xml` checks calls into Windows libraries on i386 and x86-64. Under
`off` `GetVersionExA` is handed an array and `CreateProcessA` untyped storage. By
default the first fills an `OSVERSIONINFOA` whose members `is_nt` tests, and
`launch` clears a `STARTUPINFOA` member by member and waits on a
`PROCESS_INFORMATION`'s handle. `total` keeps its `DWORD` array, `window` its
`WNDCLASSEXA` although later stores replace some of the zeros it begins with, and
`seed` reads a `FILETIME` by its halves on i386 and as one number on x86-64.
`report` fills an `EXCEPTION_RECORD` and a `CONTEXT` whose addresses an
`EXCEPTION_POINTERS` carries to the call.

`kuna-fileptr.xml` checks option `libctypes` on PEs that take their streams
from `msvcrt.dll`, built from `fileptr.c` for i386 and x86-64. Under `off`
`fprintf` writes to `(void *)(__iob_func() + 0x40)` and a flush-style helper
takes an `int4 *` and reads words at offsets (#1 to #3). Under `opaque` the
streams are elements of the runtime's table, `&__iob_func()[2]`, and the helper
takes a `FILE *` with no members (#4 to #7). By default it reads `_flag`, `_ptr`
and `_base` by name, and the x86-64 build's four-byte reads of the two pointers
stay reads of those members (#8 to #11). `next` uses one pointer as a stream on
one path and a string on the other. The string path reads it a byte at a time, so
`fgetc`'s vote declines and the pointer stays a `char *` with a cast at the call,
never a byte of the `_ptr` member (#12 to #14, #19 under `opaque`). An image built
against the Universal CRT prints as under `off` (#16 to #18). A control call whose
one `void *` is a stream, the address to write the stream to, or a file name
(`fileptr_ctrl.c`) hands it to `_fileno` and `fopen`, which disagree, so both calls
cast it and the stream written back is a store through the pointer, never `_ptr`
(#20 to #24).

`kuna-sdkrecord.xml` checks two Windows records on the stack. In an i386 directory
walk (assembly), `FindFirstFileA` or `FindNextFileA` fills one `WIN32_FIND_DATAA`
on each turn of a loop, the function reads `cFileName` and `dwFileAttributes` and
hands the record to a helper: it prints as one record read by member (#1 to #8),
though the merge copies the members it reads where the two calls join. On x86-64
a `MEMORY_BASIC_INFORMATION` cleared member by member goes to
`VirtualQuery(&r,&r,sizeof r)` and prints as one record with no cast (#9 to #12).
Main printed `char FindFileData [320]` read through casts and eight scalars, and fails
all but #2.

`kuna-callerbalance.xml` checks a clean-room i386 PE whose functions call imports that
nothing declares, through a thunk or through the slot. In four functions the stack pointer
at the `ret` proves what each callee pops, so the locals and arguments after the call are
read at the right depth (#1 to #4). In the eight others it proves nothing, and they keep
the text the solver's guess gave (#5 to #11).

`kuna-popmix.xml` checks a clean-room i386 PE whose `msvcr80.dll` imports no
table declares. Each pops nothing, so `srand` keeps `GetTickCount()`'s result
(#1, #2) and no slot after the call is read 4 bytes high (#3 to #5). Main guessed
those pops and fails #1 to #4. `kuna-popmix-gcc.xml` checks a GCC frame whose
image function, declared as `mbrtowc`, keeps a 20-byte pop its plain `ret`
contradicts: `localeconv`'s pop goes back to the guess there, and the buffer `puts`
prints stays at `stack - 0x1c` (#2, #3). `kuna-popmix-near.xml` checks the same
frame calling `localeconv` through a register loaded from its slot (#1 to #3),
and ESP frames calling `msvcr90.dll`'s decorated `___fls_getvalue@4` and a
`__thiscall` member `msvcp60.dll` exports by ordinal, which pop their argument
(#4 to #7).

`kuna-varhomes-copy.xml` checks the storage comment of a variable that copies
another one. In `drives` (gcc -O0 i386) the copy of a buffer's first byte is
kept in `[ebp-0xd]` and named `stack - 0x11` (#1); main named the buffer's slot,
`stack - 0x115`, the copy is made from and fails #1 and #2. In `pushed`
(hand-written i386) the copy's only own location is the argument pushed for a
call, so it keeps the slot of the variable it copies, `stack - 0x8` (#6).
`option varhomes all` lists every location for both (#4, #7).

`kuna-cse-self-match.xml` checks that a signed shift of a value by itself
decompiles: the shift reads one value twice and was merged with itself, a change
that never ended.

`kuna-countedwalk.xml` checks option `countedwalk` (default `off`) on ChaCha20
built for AArch64 Android, whose 64-byte keystream block at `sp + 0x40` an
8-byte loop and a byte loop walk with post-indexed loads, each ended by a
counter stepped to zero; the walks end at `sp + 0x40 + n` and below, with `n =
max(min(len, 64), 1)`. Off, the block is upstream's four 8-byte elements, `int4
[8]`, and its other half eight `int4` scalars (#1, #2). On, and with
`arrayextent off` too, it is one `int4 [16]` (#3) whose second half the stores write
as elements (#4, #5). A walk that starts below its block, with no bound on its
count (glibc's `_dl_runtime_profile_avx` in `mcount_x86_64`), leaves the block
at upstream's four elements (#6). Two walks over an `int [8]` with three more
`int` locals after it, whose counts only a byte's width and a mask of 7 limit,
leave the array at eight (#7).

`kuna-countedwalk-near.xml` turns the option on for five ARM walks over an `int
[8]` that must keep eight elements: a read behind the exit test (#1), a read under
a condition (#2), a loop with a second way out (#3), and a count that only a byte's
width bounds or that is clamped past everything the function stores (#4).

`kuna-signedchar.xml` checks option `signedchar` (default `on`) on the same functions
built for AArch64 Android, whose plain `char` is unsigned, and for Apple arm64, whose
plain `char` is signed. Off, the Android build reads each byte the binary sign-extends,
compares signed or shifts arithmetically as plain `char`, which its own ABI
zero-extends (#1, #8). By default each such read is a read of kuna's signed byte,
`int1` (#2, #4 to #7, #10), `signed char` under `ctypes` (#3), and a constant with the
top bit set prints as its negative value (#7). Bytes compared only for equality keep
plain `char` (#9), and the Apple build prints as it does with the option off (#1, #8,
#9, #10). The test's own image is a Hexagon byte load, a target only its compiler
spec's `<char_type signed="false"/>` marks: it returns plain `char` off and the signed
byte by default (#11).

`kuna-signedchar-switch.xml` checks the same option on two ARM functions. A `switch`
over a plain `char` has `case -4:` off (#1) and `case 0xfc:` by default (#2), since the
selector is never negative there. The signed low bytes of two loaded words compare as
`(char)*a0` off (#3) and take one cast to the signed byte by default (#4, #5).

`kuna-a64lowregister.xml` checks that `fcvtzs` and `umov` into `w0` leave the pointer
whole that the function passes on in `x0` on its other path, and that `fmov w1,s0`
leaves the parameter in `s0` a `float`.

`kuna-a64halffixed.xml` checks that the four half-precision conversions to a fixed-point
number with 4 fraction bits multiply by 16.

`kuna-a64halfmove.xml` checks that `fmov` between a half-precision register and a general
one copies the 16 bits.

`kuna-a64unsignedconvert.xml` checks that each unsigned AArch64 conversion of a single or
a double to 32 bits prints as the low half of a signed 64-bit one in its own rounding mode,
and that the signed forms stay 32-bit conversions.

`kuna-ppc-vector-compare-cr6.xml` checks that a PowerPC `vcmp*.` sets CR6, so the
`vec_all_*` and `vec_any_*` predicates test the compare instead of an uninitialized
register, in a value and in a branch.

`kuna-ppc-isa-arithmetic.xml` checks the high-half dividend of `divwe` and `divweu`, that
`divdeu` is not a 64-bit divide, that `friz` gives a float, and that `lxsdx`, `xsadddp`
and `xscvdpspn` use the half of the VSX register that `f0`-`f31` name.

`kuna-dwarfframebase.xml` loads a clang -O0 x86-64 image whose DWARF locates the
locals from RBP: an array and an integer have their names and types at their own
slots, 16 bytes below where they stood when RBP was read as the call frame address.

`kuna-loopbodytest.xml` checks that a loop around a switch keeps the test at its top. Before,
the test was printed as a bare statement inside `while( true )`.

`kuna-splitparam.xml` checks that a structure copied into a parameter field by field
keeps the parameter's name: `v.a = p->a;` (#1), the field read on the other path (#2),
the fields after the join (#3), a constant (#4) and the structure passed on (#5). No
second variable of the structure is declared (#6).

`kuna-x87moved.xml` checks that a double copied through the x87 stack behind a call makes no
result of what the call left in ST0, and that a double loaded before the copy stays one, as
do a maximum, a post-increment, a value before three copies and the float of a callee. A
float the function reads after a call to an unknown callee is a result too when it stays in
ST0 (#5), and an argument when it is stored for the next call (#6).

`kuna-zerofillbesidecall.xml` checks that an AArch64 function that returns a double in `d0` on
one path and a call's result on another returns a double, and that one that writes all of `q0`,
that starts a vector with a load or a move, or whose callee returns 16 bytes, keeps 16.
`kuna-unsignedelement.xml` checks that an unsigned shift, division and remainder of an array
element keep their sign when a loop makes the array signed, and that the signed ones stay
compound assignments.

`kuna-widesigneddivide.xml` checks that both operands of a signed 16-byte division are cast to
`__int128` where the dividend comes in two registers, and that an unsigned one has no cast.

`kuna-copiedargument.xml` checks that a structure `rep movsq` copies to the stack for a
call with a locked prototype is that call's argument, and that the copy is printed as
one when the callee has none.

`kuna-reusedargument.xml` checks two copies to the same bytes of the stack for two calls:
both are read or neither is, and a copy that walks down is not read.

`kuna-pointerfieldlow.xml` checks that the low four bytes of a pointer field are cast to
an integer and the high four are shifted out of one; `kuna-pointerfieldhigh.xml` checks
the high four bytes on a big-endian target.

`kuna-movedvalue{,-a64}.xml` checks a local whose value goes into another local before a
call gets its address: the other local's slot is stored, also behind a branch that stores
only one of two values. `saved` needs no store.

`kuna-readbeforecall{,-a64}.xml` checks a local that is read before a call gets its address and
changes it: the read stays in front of the call. `after` reads it behind the call.

`kuna-latecallread{,-a64}.xml` checks a value that starts from a local and changes in a
register, while a later call still reads the local: it gets a variable of its own.

`kuna-loadswap{,-a64}.xml` checks a swap through two chosen pointers: both locals are read
before one is written. `single` reads one.

`kuna-oldback{,-a64}.xml` checks a store that puts the value from before a call back into a
local that the call may change. `kept` puts nothing back.

`kuna-loadcross{,-a64}.xml` checks a load through an index or a chosen pointer ahead of a write
of a slot it may read: it gets a statement of its own. In `apart` the write is to another local.

`kuna-mips-fp-condition-codes.xml` checks that a MIPS compare, branch and conditional move
use the flag of the condition code they name, so selects and branches on several codes keep
their own comparisons, including code 7 (#7). `c.ueq` (#4) and `c.ult` (#8) keep the NaN
case, `clz` counts a 32-bit word (#5), and `drotrv` shifts left by 64 minus the amount (#6). A NaN test before `c.ule` stays (#9).

`kuna-loongarchvalues.xml` checks the values of eight LoongArch instructions: `fmax.d`
returns the number beside a NaN, `fmadd.d` adds its third register, `fcmp.cne.d` is false
for unordered operands and `movcf2gr` returns the flag alone, `bytepick.d` and `revh.d`
place every byte, `ldle.d` loads eight, an `ll.d`/`sc.d` retry loop is one store, and
`sc.w` returns whether it stored.

`kuna-loopcondwait.xml` checks that the condition of a loop keeps its `if` when gotos took
the loop inside it apart. Before, the condition waited for that loop and was printed as a
bare statement.

`kuna-structunfinished.xml` checks that blocks which cannot all be folded are printed with
gotos, and not as the unfinished structure, where two tests had lost their jumps.
`kuna-word-frame-guard.xml` checks that a CP1600 pop reads the second stack
word after a masked index can overwrite it.
`kuna-pointerstep.xml` checks that a pointer declared `struct record *` that code moves by 8
bytes is stepped by 8 bytes in C too, not by one record.
`kuna-pointer-compare-reversal.xml` checks that a test which structuring reverses keeps
the type of its limit: `(char *)0x10000 <= p` for a pointer, `0x10000 <= n` for a number.
`kuna-choicestore.xml` checks that a value is read behind a store that may change it,
where two choices in a row move the store's pointer.
`kuna-truncated-write.xml` checks that a parameter declared `int` gets an integer when half
of a wider value that also serves as an address is written to it, and one declared `char *`
a pointer.
`kuna-zero-shift.xml` checks on x86-64 that functions with a declared prototype
return 0 for zero shifted left, right or arithmetically right by an unknown count,
and that one shifted by the same count keeps its shift.

`kuna-zero-shift-effects.xml` checks that a call and a volatile read stay when the
count they made is no longer used, and that a zero stored through a declared
`int4 *` keeps that type.

`kuna-zero-shift-prototype.xml` checks that a shift of zero stays when it shows an
undeclared prototype: its count is a parameter, directly, derived or spilled to the
frame, or its result reaches the return through a merge, a copy, the frame or an
op that would fold with it. One that shows neither folds, also when the return
reads it through an op that stays.
`kuna-zero-shift-sub.xml` checks on MIPS, where `$zero` is a constant from the start,
that one subtracted from the returned value stays too.
`kuna-pushedarray.xml` checks that an indexed array in the eight bytes of a `push rax` is one
array and that no value of the pushed register is printed.
`kuna-cutconstant.xml` checks that a part of a zeroed vector register is zero where gcc -O2
takes the signs of eight shorts from a comparison with it.


`kuna-movedstart.xml` checks a walk over an array that starts where an earlier loop stopped: the store of
the first element, which only the walk may read, stays.

`kuna-movedstart-a64.xml` checks the same function on AArch64, where the array also keeps its length.

`kuna-insideslot.xml` checks a stored word of which a declared callee gets the address of the
second byte: the word stays stored and the call gets the address inside it.


`kuna-copiedrecord.xml` checks a record that is copied whole, changed in one member and filled by a
call: it stays one local, and its other members are read from it after the call. Where the call gets
the address of the other member alone, the slot stays as it was.

`kuna-copiedrecord-a64.xml` checks the same record on AArch64.


`kuna-callorder.xml` checks that a local or memory that a call may change is read in a statement behind
the call, and that a read through the call's own result stays in the call's statement.

`kuna-callorder-a64.xml` checks the same on AArch64.


`kuna-oldvalue.xml` checks a local whose old value the function adds after a call that gets the local's
address: the old value is copied out in front of the call.

`kuna-oldvalue-a64.xml` checks the same functions on AArch64.

`kuna-keptvalue-a64.xml` checks the same where GCC leaves the old value in a register that the callee
does not use.
