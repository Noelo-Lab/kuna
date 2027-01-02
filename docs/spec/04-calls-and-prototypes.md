# 04 — Calls & prototypes

`armfloatargs` (on by default, with `armfloatreturn`) recovers scalar ARM32 VFP
inputs only when
the container states the hard-float ABI and `armfloatreturn` is on. Alone it
changes nothing: the inputs it recovers rely on that option's widened
d-register model and on its rule that keeps an unused VFP parameter in its
slot. Floating operations and proven callee contracts supply the type evidence:
a value passed to a call takes the type the callee states for the slot it is
passed in, so a wrapper that moves its double from d2 to d1 for its callee still
reads one double. Same-width copies, contiguous pieces and truncations of a
right shift by whole bytes can carry that evidence back to an input. A double
consumed as a whole
stays one eight-byte input, including when an overlapping call result is only
four bytes. Unknown calls and ambiguous ABI attributes do not establish scalar
floating parameters; a floating aggregate or vector is seen only as the scalar
words or doubles its reads show.

A d-register input that the function reads only as its two words, each of
which a floating operation consumes, a callee states as a float, or the code
moves as a single-precision value (copied into another s-register, or stored or
spilled to the stack from one), becomes the two s-register inputs: heritage
joined two single-precision parameters because another access covers the whole
register. libvorbis's `setup_tone_curves` copies `s1` into `s22` and spills
`s0`, so it takes three floats rather than a double and a float. A word that
moves as a single is also typed `float`. Words read only as integers, such as a
double handed to a base-AAPCS helper in core registers, are left as
`armfloatreturn` alone leaves them (`kuna_armfloatargs.rs (single_move)`).

A double the code hands on whole in a core register pair is one input typed
`double` (`kuna_vfpcorepair.rs`). The doubleword `vmov r2,r3,d0` reads `d0`
whole to give a variadic callee or a base-PCS helper its double in `r2:r3`, but
heritage refines `d0` into `s0` and `s1`, and copy propagation leaves the call
reading the two words as its arguments. Two floats moved one by one, or with the
two-singles `vmov r2,r3,s0,s1`, end in the same IR, so `ActionFuncLink` notes,
from the raw p-code, each instruction that writes a core register's word pair
from one d register read whole (`kuna_vfpcorepair.rs (note_moves)`). When the
two words of a noted d register are read only by one call, as the low and high
registers of an aligned pair (`r0:r1` or `r2:r3`) that the noted instruction
wrote, they are joined into the d register, and the rule that splits a
d-register input read only in halves keeps that input whole.
`show2(int n, double d) { consume("%d %lf", n, d); }` then takes
`(double, unsigned int)`, and a caller that forwards both passes both. The call
keeps its two words, because the same instructions hand a double's bits to a
64-bit integer parameter (`hash64(bits(d))`). Little-endian images only.

A whole d-register input that a printf-style call takes in a stack argument
slot for a floating conversion is one input typed `double`
(`kuna_vfpstackvararg.rs`). The base standard passes a variadic double on the
stack when the core register its aligned pair would start at is taken:
`show(int n, double d) { printf("n=%d v=%lf\n", n, d); }` stores `d0` with
`vstr d0,[sp]` for `__printf_chk(2, fmt, n, d)`. That 8-byte store is the
input's only use, so it took the integer type of the store. The store does not
say the register held a double, since a NEON vector or a double's bits handed
to `%llx` reach the slot the same way; the call's format string does. The call
is read as `varargformat` reads one: a locked `...` prototype whose last named
parameter is a `char *`, not a scanf, and a constant format whose bytes cannot
change, so a format in writable data is no evidence. Its conversions are laid
out by the soft-float model after the named parameters, and the input is a
double when the conversion that lands on its slot is `%a`, `%e`, `%f` or `%g`.
A format with positional `%N$` or a conversion the reading does not know says
nothing. The slot must take one 8-byte input: two floats packed into it stay two
parameters. A register the function also reads in part as a float keeps that
reading. A caller that computes the double then passes it; a callee nothing
describes does not take the stack slot at all.

An 8-byte VFP input that no reader takes as a double is not a parameter
(`kuna_armfloatargs.rs (stray_vector_input)`): followed through copies, merges
and bitwise lane edits, its value reaches only its own low word and vector user
operations, never a floating operation on the whole register, a store, a call
or a return. NEON lane loads (`vmov.16 d0[0],r12` inside a loop) and predicated
loads (`it ls; vldr.ls s0,[r2]` beside a call that writes `d0` on the other
path) leave such a read of the incoming register on paths the code never runs:
libwebp's NEON transforms and `GetEntropyUnrefined_C` otherwise take an
`unsigned long long` first parameter.

A copy of the incoming value into memory is a store of the whole double, for
this rule and for the rule that takes a d-register read only through its two
words as two words (`kuna_armfloatreturn.rs (in_memory)`). A store to an
address the function resolves, such as `vstr d0,[r3]` with r3 the address of a
global, becomes a copy of the register into that global or into an
address-taken local, and nothing in the function need read that location
again. `void put_g(double v) { g = v; }` keeps its parameter instead of reading
an uninitialized `d0`, and glibc's compatibility `totalorder(double, double)`,
which stores both doubles to the stack and passes their addresses to a call,
keeps both: the call's effect on that memory still carries the copied value.
So does a volatile write of the incoming value, and a store after a forward
merge, such as `g = c ? a : b` or `if (c) v = 0.5; g = v;`, where the incoming
double reaches memory on the path that keeps it. A store reached only through
a lane edit, or through a merge around a loop (a merge whose block dominates
one of its predecessors, `kuna_armfloatreturn.rs (loop_merge)`), is no such
store: glibc's `printf_size` writes `d5` only in a loop and stores it only on
the paths where the loop ran, so the incoming `d5` reaches the store only on a
path that never runs, and is not a parameter. A symbol mapped onto a register
is not memory.

The AAPCS-VFP back-fill slot is not a parameter. When a single-precision
parameter fills the low half of a d-register and every later VFP parameter is a
double, the high half is the slot the convention skips: `f(float, float, float,
double)` passes the double in d2 and leaves s3 empty. Recovery leaves that slot
out instead of filling it with an unused `float`, so the recovered list is the
one the convention assigns and a caller has no reason to read s3. A slot the
function's own body reads before writing is a parameter all the same: at -O0,
`f(float a, float unused, double d)` spills `unused` from s1, and a bounded
decode of the body from its entry sees that read, so s1 stays in the list and
its callers pass it.

At a call, the callee's stated single-precision parameters are taken word by
word out of a d-register range the call may not take whole, so values written
into s0 and s1 after an earlier double result reach the call as written. When
the callee's recovered contract is arity-sound, the call takes the VFP inputs
that contract states up to the last one the caller wrote for the call or the
callee's body, followed through its own calls, is seen to read, so caller and
callee agree on every VFP position in front of it. A contract that the callee's
own body contradicts shapes no call, and the call keeps the arguments it
recovered: when the body reads the high word of a d-register parameter slot but
not its low word, and the contract states neither, the convention allocated the
low word first, so the contract misses an input. A stated double that the call
holds as its two s-register words, because heritage split the d-register where
the caller writes only a single-precision half of it, is passed as one value
built from those two words where the callee's body, followed through its own
calls, reads both words: a float-returning wrapper that hands its double to its
callee in d0 and uses it again after the call passes one double, not two integer
words. Where the callee provably ignores a stated double the call holds, whole
or as words, and passing the caller's value would make the caller read an entry
register it does not itself use whole (its own float in s0 beside an s1 it never
writes, or two floats it reads apart), the argument is zero and the caller keeps
its float parameters: `float w(float a) { return f(8.25, a, a, 5.25) * 3 + a; }`
calls `double f(double, float, float, double)`, which never reads its first
parameter, as `f(0.0,a0,a0,5.25)`, not with a double `w` would then take. A
stated input the callee never reads is zero as well where the caller's value for
it is part of an earlier call's result left in the register, such as the s1
above a float an earlier call returned in s0: passing that word would turn the
earlier call's float result into a double. This holds for a whole earlier result
too, since a callee that never reads the register cannot tell, and the result
would otherwise take the slot's stated type: a float result in d0 handed to an
ignored stated double became 64-bit integer bits. A double the caller computed,
forwards untouched or also reads whole is passed as it is. Where the callee
never reads one word of a stated double and the caller left an earlier call's
leftover in that word, that word alone is zero: an -O0 callee that only spills
its leading float can be recovered as taking a double there, and its caller then
holds its own float beside the high word of a double an earlier call returned,
which would turn that result into integer bits. The callee never reads a
register when every path writes it first, or when it is a leaf that returns
without touching the register and every part of it inside the storage of the
callee's recovered result, whether or not every return computes that result, is
written on every path first. A leaf that returns early with its first parameter
untouched, `float f(float a, float b, int c) { if (c > 3) a = b * b; return a;
}` (`cmp r0,#4; bxlt lr; ...`), hands the caller's s0 back and so reads it: a
caller passing an earlier call's result there keeps it. Where the callee reads
the double but the caller's two words are not one double it forwards or reads
whole, the call's arguments stay as recovered. A stated input there is an
argument even where the positional rules ended the list before it: a constant
the caller left in d1 for its own arithmetic is the argument for an ignored
`double` the callee states there, and the used double after it stays in place. A
stated input there that the caller never wrote is passed as whatever value
reaches the call, which is how a wrapper forwards its own inputs, unless the
callee never reads that register: the argument is then zero, because a fresh
read of the register would only give the caller a parameter it never uses or
turn an earlier call's float result into a double. Stated inputs past that point
stay as the call recovered them, so a contract that lists more registers than
anything is seen to use adds no argument. A positional filler the contract skips
while stating a later VFP input, such as the back-fill slot, is dropped. Any
other unstated VFP input is dropped only where the callee's body, followed
through its own calls, neither reads nor forwards that register: an s-register
in which the caller happens to leave a value, such as a constant it used for its
own arithmetic or a stale half of an earlier double, is then not an argument,
while a callee whose body is cut short or reaches code no walk accounts for
keeps every argument its callers recover. A leaf callee that only returns
forwards nothing, including when its return switches the instruction set through
a user operation as ARM's `bx lr` does, so a register it never reads is dropped
there unless part of it lies in the callee's result storage and some return
leaves that part untouched: a direct caller does not pass the back-fill slot it
never wrote, and that slot does not become a parameter of the caller. A stated
input the caller's own scoring ruled out has already lost its value, so it is
kept, as zero, only where the callee's body provably ignores the register; where
the callee reads it, or where the call holds a stated input only in part or
under an unstated argument it keeps, the call's arguments stay as recovered. A
call that recovered no argument at all, to a callee that also states
core-register inputs, is left to the rescue that recovers both banks. A word the
caller forwards is never passed as the callee's stated double.

Every rule above reads the callee's body through the bounded decode from its
entry, which credits a conditionally executed write (ARM's `vmovgt s0,s1`, a
Thumb IT block) only on the path that runs it, and ends the path at a
conditional return such as `bxlt lr` without decoding the code after it. With the option on, the
paths that skip such a return are decoded too, separately and each from the
registers written before the return's condition, and only the leaf rule reads
them, so every other rule sees the decode as before. A register counts as
written on every path only where an instruction that always runs is the first
to write it on that path, so `vmov.f64 d0,d2` followed by `vmoveq.f64 d0,d1`
still writes d0 first, and the leaf rule needs a decode that, past every
conditional return as well, left no path behind, called nothing, and saw no
read of the register and no conditional first write to it. `float f(float a, float b, float c, float d, int k) { if (k > 6) c
= a; else if (k < 4) c = (d + a) / 2; return c; }` compiles to `cmp r0,#6;
bxgt lr; ...` and reads `b` on no path, so a caller that holds nothing of its
own in s1, only what an earlier call left beside its float result, passes zero
there (`f(5.5,0.0,v1,...)`) and that earlier call still returns a float.
`float pick(float a, float b, int c) { if
(c > 3) a = b; return a; }` compiles to `cmp r0,#3; vmovgt.f32 s0,s1; bx lr`,
which leaves s0 untouched when the move is skipped, so a caller's
`pick(v,2.5f,n)` keeps `v`. `calleedeadarg` asks the same question of a VFP
register with the option on, so it does not clear `v` before these rules see
the call. With the option off the decode and `calleedeadarg` are unchanged.

Declared prototypes keep their parameter order. For stripped functions whose
core and VFP banks do not reveal source order, recovery uses the model's VFP
then core order consistently. Whole-program callers use the established
`protoorder types` and `passthrough on` contract propagation; a single-function
run that stated no contract for the callee recovers an untouched forwarded
integer argument from the callee's body (*A callee that stated nothing*, under
`passthrough`), and the split-trial bootstrap below is what gives it a split one.
Forwarding and wrapper-return claims are established before synthetic narrowing
inputs are inserted. If heritage splits a forwarded double around a float result,
same-width copies and contiguous incoming pieces still establish the original
input for call recovery. A computed value or an earlier call's result does not.
Resolved variadic format calls use explicit base AAPCS storage, including
their floating arguments, rather than the non-variadic VFP convention.
`formatstring off` disables that source of type evidence.

Nine call shapes stay incomplete. A double that the caller forwards untouched,
but of which only one word is live in the caller, is omitted from the call. A
wrapper that forwards a single-precision argument from the upper half of a
d-register without touching it, such as the third float of `w(float, float,
float)`, recovers none of its VFP arguments. When a call site recovers its
core-register arguments but not a forwarded VFP argument that the callee's
prototype lists first, the recovered arguments print from the first position, so
a core argument can stand in a VFP parameter's place. A floating argument that goes on the stack because the VFP
registers are full, such as the ninth parameter of `f(double, ..., double,
float)` after eight doubles, is not recovered on either side. A double that a
callee reads only as two integer words is outside this option. Single-precision
FPUs such as the Cortex-M4F hand every double to base-AAPCS helpers this way, so
such a callee and its callers keep what `armfloatreturn` alone recovers for
them. An unused trailing single-precision parameter that an -O0 body only
spills to its frame is left off the callee's recovered list, because the spill
is a dead store, while each caller still passes the value the callee reads
there, so such a call has one more argument than the callee lists:
`f(double, float, float, float)` with its last float unused is one. A function
whose only read of a d-register before writing it whole is the high word, such as
`f(double, double, float, float)` at -O2 when it ignores the first float and
then reuses `d2` as scratch, recovers neither word: the used float is read from
an uninitialized local, as with `armfloatreturn` alone, and its callers pass
it, since that contract shapes no call. A callee that returns a two-float aggregate in s0 and s1 is recovered as
returning one float, so a caller that reads the second member takes the call's
result as a 64-bit integer and converts its high word by value, as with
`armfloatreturn` alone; with the call's arguments now complete, that caller
compiles and computes the wrong member. A float-returning callee that computes
in d0 as a double on some path before narrowing into s0, such as `float f(float
a, double b, int k) { if (k > 4) { a = b * b + 1; a = a * b - 2; } return a;
}`, is recovered as taking and returning a double, as with `armfloatreturn`
alone, so its callers now compile and compute the wrong value.

A single-function run has no callee-first order behind it. Where the target's
compiler spec states preferred register splits (AArch64's `q` registers), the
drive states the `protoorder` types of the direct callees its own call sites pass
preferred-split storage to — at most 32 per drive, deadline-bounded and without
recursing. The fact that selects a callee is the call's **active-input trial
storage**, the verdict `ActionActiveParam` already reaches by data flow: an
active trial whose range is the whole `<prefersplit>` register, one of the
pieces heritage pass 0 replaced it with, or a narrower scalar inside one of
those pieces (a single-precision `float` in `s0` inside `d0`). A range that
crosses the split is not a scalar the split creates and selects nothing. A value
merged through a `MULTIEQUAL`
(`if (c) q0=x; else q0=y; call f(q0)`) is one such trial, so this is not a
dominance test; a body that merely loads a `q` register but passes only integers
selects nothing. A direct callee that lies on a call cycle with the root or with
another direct callee states nothing. Each callee runs against a snapshot of the
statements that existed before the bootstrap, and the new statements are merged
only at the end, so one callee never reads another's partial answer.

The trials exist only after heritage and trial scoring, so the bootstrap cannot
run before the pipeline. `ActionActiveParam` scores the pass's calls and collects
all ready split-storage callees before finalizing any argument list. This keeps
deferred argument repairs intact across the pause and lets sibling callees be
checked together for cycles against one snapshot. It pauses before binding
the argument lists (a partial-completion return that the action
tree resumes with its state intact), the drive runs the callee recovery against a
detached action root, copies the new statements onto the paused `Funcdata`, and
re-runs the three `ActionFuncLink` seams that read them (the passthrough claim,
the VFP input link, the variadic read record) — otherwise a register forwarded
untouched would have lost its claim before the facts existed. It then resumes the
same pass at the same call. No arity is locked, and the bootstrap is inert under
`protoorder off`, on a spec with no split records, and on every surface but the
single-function drive; whole-binary, `--jobs`, `decompile-project` and browser
schedules are unchanged.

The pause itself is the framework's partial-completion contract, not a drive-private
signal: `ActionGroup::apply` records `status_mid` on the group whenever a member
returns a partial completion, so every caller resumes at that member — including
`ActionRestartGroup`, which drives its inner group through `apply` rather than
`perform`.

A nested drive is likewise a scope, not a second owner of the `Architecture`:
`Architecture::kuna_drive_publishes` is false below the outermost drive, so the
callee's flow and pipeline comments never enter the program-wide comment database,
and the one-shot staged prototype list was already consumed by the outer drive.
What the nested drive states is handed back explicitly as the caller's parameter
types; nothing else survives it.
Nested recovery shares the enclosing drive's memory accounting and takes the
earlier of the enclosing and requested deadlines, so calling a helper cannot
renew either watchdog allowance. Recovery and statement publication are caught
within the same state-restoration boundary.

With `stackaddrargtrial on` (default off), an existing register input trial can
use a bounded same-width copy/displacement chain to a specific stack-pointer
value as argument evidence. This retains a passed local address despite other
uses of the frame. The proven register trial also survives the inactive-prefix
length heuristic; normal ABI hole filling supplies its earlier register slots.
Known dead callee inputs, definitely-unused slots, non-register entries, unknown
bases, phi merges, width changes and call-clobbered pointer chains keep their
existing treatment. Ordinary call alias handling then preserves output loads
and their dependent conditions. A stack address may be incidental, so a known
interface should use a declared prototype instead of this inference.

With `calleefilledarg on` (default), the selector register is not a parameter
slot of an Objective-C selector stub. `ParamListStandard::forceNoUse` applies
the positional rule of every register convention at each call: the first
register nobody fills ends the argument list, so a trial scored
definitely-not-used turns every trial after it inactive. A Mach-O image linked
with `-objc_stubs_fast` sends each message through an `objc_msgSend$<sel>` stub
(the linker's name for it, which the `objc` analyzer also gives it in a stripped
image) that loads the selector into `x1` (`rsi`) and jumps through a GOT slot to
`objc_msgSend`; the caller leaves that register alone and stages the method's
real arguments in `x2` (`rdx`) onward. At a direct call to a callee so named
whose body agrees -- the entry-liveness probe `calleedeadarg` caches for every
direct call shows every path leaving through an indirect jump, none returning,
calling or running a user op, nothing read on entry, and the register written on
every path before anything could read it -- a definitely-not-used register
trial, and a hole `buildTrialMap` backfills on such a register, are stepped over
by `forceNoUse` and never materialised by `forceInactiveChain`'s hole filling:
the slots after it are scored on their own evidence. The chain rule is
untouched. The name is what keeps a C callee out: `void tramp2(void) {
g_fp(g_x, 1); }` also fills `rdi` and `rsi` and jumps through a register, but a
C callee takes its parameters in order, so the `idiv` remainder a clang -O0
caller leaves in `rdx` is no argument of it, and the cascade is what keeps it
off the call. A trial the caller's evidence scored anything else, a stack trial,
an indirect call, every other callee, and a stub the probe could not cover keep
the positional rule; outside Objective-C images the option is inert.


```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p4_calls
```

This phase computes the **interface contract of every call**: which storage
locations carry parameters into each sub-function call, which location carries
each call's return value, and what the analyzed function's *own* prototype is.
Its artifacts are one `FuncCallSpecs` per CALL/CALLIND site and one `FuncProto`
for the function itself (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(FuncCallSpecs, FuncProto)`). Everything runs in two directions over the same
storage model: the **assignment** direction (a declared prototype's data-types
are mapped to registers/stack per the calling convention, §4.1) and the
**recovery** direction (data-flow *trials* observed at the call are scored
against the convention until a parameter list emerges, §4.1–§4.2). Untagged
prose describes the Ghidra-derived port; scheduling is chapter 00 §0.6 — the
setup passes run once in the outer restart group, the trial passes co-evolve
with SSA/dead-code/types inside mainloop (Band B), and the one-shot prototype
fixation runs in the tail. Option metadata lives in the generated catalog,
[`docs/options.md`](../options.md), and is not repeated here.

## 4.1 Prototype models

### The model

A `ProtoModel` (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(ProtoModel)`) is one named calling convention: an input and an output resource
list (`ParamListStandard`), the *extrapop* (how far the callee moves the stack
pointer past the return-address pop; `EXTRAPOP_UNKNOWN = 0x8000` means
"callee-cleanup, amount unknown"), the side-effect lists (§4.3), the
likely-trash and internal-storage register lists, the local/parameter stack
ranges, and optional entry/return p-code injections. Models are decoded from
the compiler spec at engine build: `decompiler/crates/kuna-decomp/src/infra/architecture.rs
(decode_default_proto, decode_pentry_list, decode_effect_block)` parses the
cspec's `<default_proto><prototype>` — its `<pentry>`/`<group>` storage
entries, `<rule>` model rules, a synthetic pointer-conversion rule when the
list carries a `pointermax` attribute, and the
`<unaffected>`/`<killedbycall>`/`<returnaddress>`/`<internal_storage>` effect
blocks — and registers the result as the default model
(`Architecture::register_model`).

Compiler-spec prototype p-code is registered before snippet compilation by
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callmechanisms.rs`. Default and
named models resolve distinct entry/return payload identities from the shared
call-mechanism namespace. A model resolves only payloads that have a locally
compiled body: a `dynamic` payload with no `<body>` (the JVM and Dalvik
`uponentry` models) and every payload in ghidra mode, where there is no local
`.sla` to compile against, stay unresolved, so those models apply no boundary
effects. Unknown boundary names are rejected rather than
silently interpreted as a different boundary. Registration retains the compiler
spec's declared operations; it does not identify helpers by runtime names.
Compiled call mechanisms are snapshotted once per architecture and shared with
function analysis. Emission first collects the whole payload, so missing compiled
bodies, invalid storage, and unsupported control flow fail before installation.
Straight-line installation retains operation order and memory effects. Each
invocation reserves a fresh contiguous unique-space range, preserving overlaps
and partial temporary references within the payload without sharing temporaries
between calls.
Installing them is option `callmechanisms` (`off|auto|on`, default **auto**);
when it does not fire, models still carry their payload identities but no
effect is installed and late restrictions behave as before. `on` installs the
payloads on every image and `off` on none. `auto` acts only when `load file`
found validated PowerPC64 ELFv1 function descriptors in a linked image's or a
relocatable object's `.opd`, the same evidence that seeds each entry's TOC
register; the XML bootstrap never records that fact. Even then it installs no
entry payloads, and applies a return payload only at a call whose next
instruction loads from a slot the payload stores: the same base register,
constant offset and address space. Ops placed at the call's own address are
skipped when finding that instruction. When the payload is that one store of a
register as wide as the load, plus the temporaries naming its address, `auto`
forwards it instead of installing it: the load becomes a COPY of the stored
register, and no store is left in the frame. Any other payload is installed as
written. The stock PPC64 default models store `r2Save` to
`0x28(r1)` after every call. Under ELFv1 that is the TOC save doubleword in
every frame's linkage area. A linker-generated call stub saves the caller's
TOC there, and the caller reloads it with `ld r2,40(r1)` after the call.
`r2Save` is assigned by `bl` and by the `std r2,40(r1)` that precedes an
indirect call, so the reload reads back the TOC the caller held instead of a
stack slot the function never wrote. TOC-relative addresses after the call
then keep their constant value, including a jump table's base. A call with no
reload, such as a same-module `bl` the linker left a `nop` after, is left
alone, and a forwarded reload whose `r2` is never read is dead code: an unread
store after each call would otherwise sit in each condition block and keep a
short-circuit `a() && b()` from forming. `auto` treats every other image as
`off` does. Every little-endian PPC64 binary, and some
big-endian ones, use ELFv2, where the TOC is saved at `0x18(r1)` and
`0x28(r1)` is ordinary frame storage, so the store would replace a local the
function keeps there with the TOC pointer after each call. The big-endian
ELFv2 model (`elfv2`, selected by the image's ABI version) stores `r2Save` to
`0x18(r1)` instead; the little-endian default model still uses `0x28(r1)`.
When it fires,
`ActionDefaultParams` installs return-boundary effects after each modeled call;
`ActionConstbase` installs entry-boundary effects before the entry block's first
operation. A per-function ledger prevents duplicate insertion and is discarded
with lifted IR during reanalysis. A late prototype restriction that adds,
removes, or changes return-boundary effects requests the existing full reflow
path. Unsupported mechanisms stop analysis and propagate as function errors.
Entry emission uses the same effective evaluation model selected by
`ActionPrototypeTypes`, including ordinary functions with no prototype
assertion. Locked models retain priority. Compiler-mechanism templates that
reference instruction-specific placeholders such as `inst_next` are rejected;
these boundaries do not supply an instruction-length context.

When a stack register is wider than its logical stack address (chapter 03),
prototype setup
seeds the narrow input register and the remaining physical upper bytes as
separate inputs, reconstructing the full register with PIECE at function entry.
This links lifted full-register arithmetic to the modeled stack base before
SSA recovery without assuming zero or sign-extended upper bits. For example,
BE N32 uses the low four bytes of its eight-byte SP as its stack address while
an integer read of SP retains all eight physical bytes. Equal-width stack
registers receive no synthetic reconstruction. Upstream instead defines the
full register as `INT_ZEXT` of the logical stack pointer, which invents zero
upper bits. Declared pointers matching a truncated
code space also seed pointer flow; chapter 03 describes address-use trimming.
With the option off neither input is seeded, the stack register stays one wide
input, and no parameter starts with pointer flow.

The AArch64 Go ABIInternal input stack starts at `SP+8` in the decompiler's
entry-relative frame. Adjacent spilled eight-byte scalar arguments occupy
`SP+8` and `SP+16`. The input model uses eight-byte slots, matching these
arguments' adjacency even though the machine stack pointer is aligned to a
16-byte boundary. The register inputs, result stack model and other compiler
conventions keep their own allocation rules.

The model's stack ranges come from the spec too, as upstream `ProtoModel::decode`
takes them (§6.2): the parameter range is every stack `<pentry>` of `<input>` plus any
`<paramrange>`, and the local range is the `<localrange>` element
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (decode_proto_ranges)`).
Only a spec that states neither keeps `defaultParamRange` (stack 0..511) and
`defaultLocalRange` (the million bytes below the return address). The
difference is visible: x86-64-win.cspec declares the caller-allocated home
area (stack 8..39) a local range and its stack parameters as starting at 40,
and the default parameter range swallowed the home area, so no local was ever
mapped over a home slot. A value MSVC spills into one and passes by reference
printed as a store to one variable and a call on `&Stack0000000000000018`;
with the spec's ranges it is the local array the stock decompiler prints. MIPS
o32 says the same of its 0..15 register backup area, so a spill there that
nothing reads is dead and no longer makes an unused argument a parameter.
SparcV9_64.cspec spelled its below-the-frame local range in 32 bits
(`0xfff0bdc1..0xffffffff`), which in a 64-bit stack space is a range near
4 GiB, so the frame's only local range ended at the window save area and an
open array there ran on through the parameter range. kuna's copy sign-extends
it, as x86-64-gcc.cspec does; an array at `fp+0x7fb` now ends at the frame.

The spec's **named** models are registered alongside it, in document order
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (decode_named_protos,
decode_resolve_proto)`, mirroring the `<prototype>`/`<resolveprototype>`/
`<modelalias>` arms of the C++ `parseCompilerConfig` dispatch). A top-level
`<prototype>` decodes through the same body as the default one, so a named
model carries identical storage and effect fidelity; it additionally reads the
`hasthis` and `constructor` attributes, and the name `__thiscall` forces
`hasThisPointer` whatever the attribute said. A `<resolveprototype>` builds a
`ProtoModelMerged` by folding in each `<model name=…>` constituent and
finalizing the merged input list; a `<modelalias>` registers a named copy of an
already-registered parent, which stays `isCompatible` with it. Unlike the C++,
which aborts the whole spec on a malformed element, a named model that fails to
decode (an unknown strategy, a `<pentry>` naming a register the language does
not have) is skipped: the vendored cspec corpus spans every processor, and one
undecodable named model must not cost the architecture its default one.

Upstream's post-parse invariant is honored at the tail: **every language has a
`__thiscall` model**. Most specs do not declare one (only the x86 family and a
handful of others do), so when the pass ends without one it is cloned off the
default under that name — and the name rule then gives the clone
`hasThisPointer`. Aliasing a merged model, or an alias of an alias, is refused
exactly as upstream refuses it.

Registration selects nothing by itself. Which model a function is evaluated with
is unchanged by the presence of the named ones; three things read the registry.
The first is a **declaration that names its convention** — `--assert 'prototype
<func> void * __stdcall f(...)'` and the console `map prototype` / `parse line
extern` behind it (00 §0.2). The parser only classifies an identifier as a
convention because the registry names it, so the resolution cannot fail: the
resolved `ProtoModel` is recorded against its entry, or by name while unresolved
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(Architecture::set_explicit_prototype_model_at)`) and used in both directions. The
function's own prototype is seeded under it rather than under `defaultfp`, and
the prototype-bearing `TypeCode` the declaration locks onto the symbol is built
under it too — which is the copy a CALLER reads (`ArchContext::query_callee_proto`
/ `ArchContext::callee_proto_model`,
`decompiler/crates/kuna-decomp/src/substrate/context.rs`), so declaring a callee
`__fastcall` moves where the caller's arguments come from. Without that second
half the keyword would parse and change nothing, which is the failure mode the
directive exists to avoid. The other two are
`option defaultprototype` / `option protoeval`
(`decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs (OptionDefaultPrototype,
OptionProtoEval)`) — the ABI-trust knob of the `abi-trust` sub-phase row in
`decompiler/crates/kuna-decomp/phases.toml`. Those options are what the registry
makes usable: on an x86 PE target `option defaultprototype __thiscall`
resolves and recovers the ECX `this` pointer as the first parameter, where
before it failed with "Unknown prototype model". The demangler assigns a model
automatically only for an MSVC name, which states its convention (`msvcsig`,
01): the model is recorded against the function's entry ADDRESS
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(Architecture::set_function_prototype_model_at)`), because an MSVC import set can carry
overloads (`Arr::Arr()` and `Arr::Arr(class Arr const &)`); a name-keyed
declaration takes precedence over a demangled model. An explicit convention at the entry takes precedence over both. Its `TypeCode` lock may
declare the inputs only — a constructor states no return type — and such pieces
(no `outtype`, no explicit output storage) build a prototype whose output is laid
out as `void` and left unlocked, the same reading `seed_locked_from_pieces` gives
them, rather than aborting the storage assignment. Assigning `__thiscall` from
DWARF `DW_AT_object_pointer` is not wired.

Registration is not the whole story, because a spec can also **nominate** one of
its registered models for evaluating a function's own unlocked prototype:
`<eval_current_prototype name=…>` (always honored;
`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_evalcurrentproto.rs
(eval_current_model_name)`). The nominated model is looked up at
`<default_proto>` time and handed to each function through the arch handle, where
`ActionPrototypeTypes` installs it on any prototype that is not model-locked —
the C++ `evalfp_current` slot. Seven vendored specs nominate one, always a merged
model: `x86win` (`__fastcall/__thiscall/__stdcall`), `x86borland`, `x86delphi`
(`__stdcall/__register`), `x86gcc` (`__cdecl/__regparm`), `CR16`, `HCS12` and
`HCS12X`; every other language leaves the slot empty and evaluates with
`<default_proto>` as before. Nominating a model outranks `option defaultprototype` for an unlocked prototype (that option sets
the *default* model, which the nomination replaces); an explicit
`option protoeval` outranks the nomination in turn, since both write the same
slot.

What the nomination buys is the **merged-model machinery** — a
`ProtoModelMerged` union whose `FuncProto::resolveModel` picks the constituent
best fitting the observed trials via `ScoreProtoModel`
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (ProtoModel::select_model,
ScoreProtoModel)`) — which was fully ported but had no live producer: `resolve_model`
short-circuits on a non-merged model, and the default model is never merged, so
before the nomination was read the union only ran when a merged model was named by
hand. That is what left an x86 Windows `__fastcall`/`__thiscall` function rendering
as `(void)` with its `ECX`/`EDX` arguments surviving as locals read before they are
written: `__stdcall`, the `<default_proto>`, has stack-only `<input>` entries, so a
register argument is not a *possible* parameter and never becomes a trial.
Resolution is per function, so a function that touches neither register still comes
out `__stdcall`.
The scorer itself is simple:
each trial is mapped to a resource slot; holes in slot coverage are penalized
16/10/7/5 for the first four missing slots and 3 thereafter, a duplicated slot
or an unmappable trial costs 20, lowest total wins, starting threshold 500
(`ScoreProtoModel::do_score`).

### ParamEntry: the storage atoms

A `ParamEntry` (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(ParamEntry)`) is one range of memory usable for parameter passing. Two shapes:
an **exclusion** entry (`alignment == 0`) holds exactly one parameter (a
register — using EAX consumes the whole RAX group), and an **aligned resource**
is carved into slots (the stack parameter area). Each entry carries a storage
class (`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (type_class)` —
general/float/pointer/hiddenret/vector, plus the reserved class1–class4), the group(s) it occupies, minimum and
maximum value sizes, endian-aware justification, and the extension the model
assumes for undersized values (zero/sign/float/int-dependent). The
output-determining queries are containment and justification: does a given
range lie in an entry covering the least-significant bytes
(`ContainsJustified`), cover more-significant bytes only
(`ContainsUnjustified`), contain the entry outright (`ContainedBy`), or miss
(`Containment::NoContainment`)? Entry lookup goes through a range-map resolver built once per
list (`ParamListStandard::populate_resolver`).

A named register can be wider than its ABI slot. For an exclusion entry with
an explicit `sign` or `zero` extension, decoding retains both extents: `maxsize`
still controls argument assignment, and the slot occupies the register's low
bytes in either byte order. Before SSA, `ActionConstbase` defines the whole
incoming register by extending that slot
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_registerslots.rs`) for each
such register the function reads. This lets
full-register reads recover the same argument as word reads, including when
no prototype is declared, without enlarging argument pairs or stack slots.
A register the function never reads stays undefined, so a call does not
appear to pass it.
Entries with overlapping alternative storage, aliases no wider than the slot,
and conditional or unspecified extensions do not supply this fact. Explicit
custom parameter storage takes precedence over the model. The effect
is installed once per analysis and reset when the function is cleared.
Wide-register MIPS O32 uses this for the sign extension of each four-byte
integer argument word into its eight-byte register. Its compiler specs keep the
whole 64-bit `sp` as the stack pointer, as the N32 and N64 specs do, because
code addresses the stack through `sp`: an outgoing store such as
`sw a0,16(sp)` is then a call's fifth argument. The FP32 languages' default
compiler is O32 too, so `narrowext` applies the same type-aware argument rules
as the explicit `o32` compiler name.

`registerextension="sign|zero"` can state just the slot-to-register extension,
separately from how a smaller C type fills the slot. It requires a named register
wider than a single exclusion slot. Wide O32 return entries use this declaration:
a four-byte scalar result uses the existing assumed-extension query; a joined
result extends each returned word in its own register. A smaller result extends
into the word only when the existing type-aware rule supplies that fact, before
the word extends into the full register. This preserves unsigned-byte extension
under `narrowext compiler` without inventing the word's otherwise unspecified bits.
The call linker handles declared results; output heritage uses the same physical
extent to recover a four-byte trial for an inferred result read as a whole
register. Neither path enlarges the return slots or enables generic call-overlap
recovery. Overlapping alternative entries do not supply an unconditional extension.

The `ParamListStandard` kinds (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(ParamListKind)`) collapse the upstream subclass tree into one struct: `Standard`
(ordered input resources), `StandardOut` / `RegisterOut` (return-value storage),
`Register` (unordered register sets — order-free conventions), and `Merged`.

### Assignment: declared types → storage

`ProtoModel::assign_parameter_storage` maps a declared prototype
(`PrototypePieces`) to concrete storage: the output list first, then the input
list, each walk threading a per-group `status` array so an exclusion group one
parameter consumes blocks every later parameter in that list
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(ProtoModel::assign_parameter_storage, ParamListStandard::assign_map)`); the
output hands its verdict to the input walk through the result list itself (a
hidden-return marker there claims the first input slot). Per
parameter, `ParamListStandard::assign_address` tries each decoded `ModelRule`
in order — first non-fail response wins — and only when every rule fails falls
back to the classic algorithm: map the type's metatype to a storage class and
take the first unconsumed entry of that class (or a general one) that fits
(`assign_address_fallback`). When a declared value uses only part of a
joined entry, its storage names just those bytes after justification
(`ParamEntry::get_addr_by_slot_justify`). A six-byte result in two four-byte
registers uses the low register and the low two bytes of the high register:
at offset zero on little-endian machines, two on big-endian machines.
An implied floating-point extension still uses the entire physical register.
A too-big return value degrades to the
**hidden-return** protocol: the output is rewritten as return-by-pointer
(`INDIRECTSTORAGE`) and a synthetic pointer parameter is prepended to the input
list, drawn from the dedicated hidden-return class or the normal pointer slots
(`assign_map_standard_out`, response codes `hiddenret_*`). A `__thiscall`-style
model then marks the right input as the `this` pointer, swapping markup when
the hidden-return pointer bumped it. Failure mode: an unassignable *input*
raises a hard error; an unassignable *output* is only survivable where the
caller opted into `ignore_output_error`, which degrades the return to `void`.

Explicit input storage participates in assignment before default slots are chosen
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_inputstorage.rs (assign)`).
An overridden argument consumes its stated physical storage, including register
aliases and the components of joined storage, instead of consuming its former
model-assigned slot. Remaining arguments and synthetic return pointers use the
normal model rules while avoiding all explicitly reserved ranges. Logical
argument indices remain unchanged for positional and variadic rules. Explicit
arguments retain their declared order, types and flags; conflicting explicit
placements remain the caller's asserted contract. An impossible automatic
placement raises a parameter-assignment error.

The rules themselves live in
`decompiler/crates/kuna-decomp/src/p4_calls/modelrules.rs (ModelRule,
AssignAction, DatatypeFilter, QualifierFilter)`. A `ModelRule` is a data-type
filter (size bounds, a metatype, or a homogeneous float aggregate of up to 4
primitives), an optional prototype qualifier (varargs position range, absolute
position, a data-type at a fixed position, or an AND of these), one primary
`AssignAction`, plus *precondition* actions applied to a scratch copy of the
group-status array (discarded if the primary fails) and *side-effect* actions
applied on success (`ModelRule::assign_address`). The ten `AssignAction`
variants cover the modern cspec vocabulary: `GotoStack`, `ConvertToPointer`,
`MultiSlotAssign` (join several registers, optionally spilling to stack),
`MultiMemberAssign` (one register per primitive), `MultiSlotDualAssign` (two
storage classes), `ConsumeAs`, `HiddenReturnAssign`, and the resource-burning
side-effects `ConsumeExtra`, `ExtraStack`, `ConsumeRemaining`.

Primitive classification includes bitfields as integer storage, including a
struct consisting only of bitfields. `kuna_aggregateabi.rs (primitive_fields)`
minimizes their containers to occupied bytes, merges overlapping ranges and
splits them into naturally aligned integer chunks. These bytes participate in
dual-class joins alongside ordinary members, so a whole-field `unsigned short`
argument uses the integer register class and a later double keeps its floating
class. Bitfield positions do not impose ordinary-member alignment; ordinary
members still undergo the existing alignment and padding checks. Direct-field
classification uses the same occupied ranges without flattening nested members.
This preserves bitfield-only GPR arguments in the Octeon direct-field models.

When a `MultiSlotAssign` takes no register and spills the whole argument to the
stack, upstream rounds its slot up to the data type's alignment. The kuna
`<join stackalign="false"/>` attribute skips that rounding, so the argument
takes the next free stack slot (`modelrules.rs (AssignAction::assign_address)`).
`SparcV9_32.cspec` sets it: SPARC32 passes arguments as consecutive words, while
its data organization aligns eight-byte objects to eight for structure layout.

The fallback walk rounds the same way: an aligned stack `<pentry>` wastes slots
until the argument's offset from the entry's base is a multiple of its data type's
alignment (`fspec.rs (ParamEntry::get_addr_by_slot_justify)`). The kuna
`<pentry stackalign="false">` attribute skips that rounding too, so each slot
keeps only the entry's own `align`
(`p4_calls/kuna_stackparamalign.rs (effective_alignment)`). `x86win.cspec` sets
it on the stack entry of `__stdcall`, `__cdecl`, `__fastcall` and `__thiscall`:
Windows i386 passes every stack argument in four-byte slots, while its data
organization aligns `double`, `long long` and a structure holding one to eight.
A `double` or `struct { double re, im; }` after an `int` or the hidden return
pointer therefore sits at entry ESP+8, where the callee reads it, not at ESP+12.
The data type's own alignment, and so its field offsets, are unchanged. An
absent attribute or `true` keeps the rounding; `false` on a register entry or a
single-slot entry, or any other value, fails the `<pentry>` decode
(`kuna_stackparamalign.rs (decode)`), which drops the model like any other
malformed `<pentry>`. Every other cspec keeps the upstream rounding.

On a big-endian stack slot wider than the value, upstream right-justifies the
value. The kuna `<pentry floatleft="true">` attribute instead puts a
floating-point value at the slot's low address in either byte order
(`fspec.rs (ParamEntry::justify_right_for)`). The attribute applies to the
fallback walk, direct stack assignment, and stack spills from both
single-class and dual-class joins.
Integers keep the entry's justification. Like `stackalign`, the attribute is
valid only on an aligned stack entry; `false` is the default, and any other
value fails the decode (`kuna_stackparamalign.rs (decode)`).
`mips64_32_n32.cspec` sets it. GCC stores a `float` that N32 passes on the
stack at the start of its eight-byte slot in both byte orders, and an `int`
after it at SP+12 on big-endian.

Generic R6 O32 and O64 pass structure and union results through a pointer
in `a0`, including results smaller than one register. The pointer consumes
the leading integer slot. Following floats use the integer sequence, with
an O32 double aligned to an even word. For scalar returns, O64 groups
`f12/a0` and `f13/a1` as alternative locations at the same positions.
An undeclared callee can therefore recover a forwarded float from either
leading FP register. A declared variadic O64 callee takes its fixed and
optional floats in the integer sequence.

The bundled AArch64 cspecs (`AARCH64.cspec`, `AARCH64_apple.cspec` and
`AARCH64_win.cspec`) never split an argument wider than one general register
between x7 and the stack. AAPCS64 passes such an argument wholly in registers
when enough are left; otherwise it goes wholly on the stack and no later
argument uses a general register. Two rules ahead of the general
`<join align="true"/>` fallback say so for arguments of 9 bytes and up: a join
with `stackspill="false"`, then `<goto_stack/>` with
`<consume_remaining storage="general"/>`. With only x7 left, a 16-byte struct
therefore occupies the first two stack doublewords and a later `long` the
third, at the call site as in the callee. Arguments of 8 bytes or less, float
and homogeneous-float-aggregate arguments, and arguments that fit in the
registers left are assigned as before. The Windows variadic exception is kept:
Microsoft's ARM64 ABI lays out every argument of a variadic function as if on a
stack whose first 64 bytes are x0–x7, so a `<varargs/>` join ahead of the
no-spill rule still splits a composite between x7 and the stack there.
These rules model the C ABI only: a Rust-ABI two-scalar pair, which rustc may
split between x7 and the stack, is not modelled, as on x86-64.

Scalar floating parameters assigned to an exclusive floating resource in the
register space occupy their payload size. Object alignment padding does not
consume register storage: an x87 value has ten meaningful bytes even when its
stack object occupies twelve or sixteen bytes. Stack resources, general
register resources and aggregate types retain their aligned object size.
The declared datatype and its alignment remain unchanged.

The explicit `MIPS:BE:64:octeon-32addr:o64` target pairs the original Octeon
decoder with the soft-float O64 compiler model. Floating-point arguments in
registers and floating-point results use GPRs. Pointers are four bytes wide.
The first four argument slots use `a0` through `a3`. The fifth slot starts at
entry SP + 32. A four-byte scalar occupies SP + 36, while a four-byte struct
or union occupies SP + 32. Aggregate arguments likewise occupy the leading
bytes of a register slot. An aggregate result reserves `a0` for the result
address, moves the first explicit argument to `a1`, and returns the address
in `v0`.
The default compiler for this language remains N32.

The Octeon N32 and N64 soft-float models pass small structs and unions in the leading
bytes of each eight-byte GPR or stack slot, for both fixed and variadic
arguments. A scalar `float` instead occupies the low four bytes of a GPR, but
the leading four bytes of a stack slot. Its input rules therefore try an
ordinary GPR join with `stackspill="false"` first, then a left-justified join
when no register remains. A failed first rule consumes no slots. Ordinary
32-bit integers keep low-word placement in registers and at stack-slot offset
four. Scalars up to eight bytes return in v0 (using its low bytes when smaller);
small aggregate results use its leading bytes. These distinctions are exercised by the GCC/DWARF fixture and
storage assertions in `decompiler/crates/kuna-console/tests/octeon_n64_arguments.rs`.
Removing hard-float register rules must preserve aggregate placement and must
not turn the hard-float stack fallback into a GPR allocation rule.

Both models join aggregate arguments across consecutive eight-byte registers,
including a final register plus a stack tail when registers run out. A two-word
aggregate with eight-byte alignment can start at an odd argument register.
Sixteen-byte scalars and aggregates containing them have sixteen-byte alignment
in type layout and argument allocation: aligned joins skip an odd register and
align stack slots, preserving the position of later arguments. Quad scalar
results use the soft-float GCC v0/a0 pair, selected by a sixteen-byte floating
type rule. Sixteen-byte integer and aggregate results keep v0/v1; this includes
a struct containing one long double. The joined quad output entry follows its
overlapping v0 resource so the compiler-spec decoder can resolve the overlap.
`decompiler/crates/kuna-console/tests/octeon_abi.rs` checks the actual models,
register exhaustion, following arguments, type layout and original GCC DWARF.

Octeon III's BE N32/N64 `hard` models share eight argument slots between
a0..t3 and f12..f19. Fixed float/double arguments use the corresponding FPR;
quad scalars consume an aligned pair. The variable tail uses GPRs, with float
register values in the low bytes and stack values at the leading slot bytes.
Fixed structs place full aligned direct double fields in FPRs and other eight-byte
chunks in GPRs. Nested structs and arrays are not recursively classified as
floating fields, and a quad field does not prevent a later direct double from
using its FPR slot. `join_dual_class directfields="true"` selects this
field-based classification, including padding and primitives spanning multiple
tiles. Their dual-class join explicitly requests alignment; this
`join_dual_class align` extension requires shared register groups and skips
unaligned slots in both classes together. Existing dual-class rules retain
their previous behavior when the attribute is absent.

Hard-float scalar quad returns use f0/f2, while a struct containing one quad
returns in f0/f1. Structs of at most 16 bytes with one or two direct floating
fields use f0/f2 even when the field precisions differ; nested, array-containing,
integer and float/integer structs use v0/v1. Larger structs require a hidden
return pointer. The `float-field-struct` filter applies field-count and size
limits without recursive flattening and excludes structs containing integer
bitfields. Their ordinary direct double fields still use FPR argument slots;
the mixed aggregate return uses GPRs. `join_per_primitive directfields="true"`
allocates each direct field its own register and preserves its declared offset,
including internal and trailing padding. A floating field takes the floating
class and any other field the action's `storage` class, general when absent
(`kuna_aggregateabi.rs (assign_fields)`). The join succeeds only when every field
gets a register: a field no free register of its class can hold, or one the
fallback would place on the stack, fails the rule without consuming anything, so
the next rule applies. Zero join pieces represent unspecified padding without
inventing a physical register dependency; heritage discards writes to them and
reads them as constants, so the form serves argument and output resources alike.
The opt-in implementation is in
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_aggregateabi.rs`. N32 preserves even f20..f30 and N64 preserves
f24..f31; other FPRs and v0/v1 are call-clobbered. Original GCC 7.3 and 4.7
fixtures cover both hard-float ABIs without a compiler dependency in CI.
The selected Octeon compiler ID also supplies the floating-point convention to
typed-call recovery. An explicit `default`, its N32 `n32` or N64 `n64` alias, or
`hard` override remains authoritative when container attributes are missing or
contradictory. Typed-call recovery and the narrow-extension rule classify these
compiler IDs through one table
(`decompiler/crates/kuna-decomp/src/p1_partition/kuna_octeonid.rs (hard_float)`),
so two IDs naming the same compiler spec cannot disagree.

The RISC-V hard-float models (`riscv64-fp.cspec` for lp64d, `riscv32-fp.cspec`
for ilp32d) follow the psABI hardware floating-point convention for small
structures, which classifies a structure field by field rather than by
register-sized chunk. After the homogeneous-float-aggregate rule, both list two
direct-field rules for arguments and results alike. `float-field-struct` with
`maxprimitives="2"` passes two floating fields of differing precision,
`struct { float a; double b; }`, in fa0 + fa1. The kuna `float-integer-struct`
filter selects a structure of exactly one direct floating field and one direct
integer field (`int`, `uint` or `bool` metatype), in either order, with no
bitfields (`kuna_aggregateabi.rs (float_integer_fields)`). Its
`join_per_primitive directfields="true"` passes each field in its own class, in
field order: `struct { long a; double b; }` in a0 + fa0, and
`struct { float a; int b; }` in fa0 + a0 although it fits one GPR. A
field wider than its class's registers (an ilp32d `long long`, a `long double`),
or no free GPR or FPR, fails both rules and the structure takes the integer
convention, as the psABI requires: with fa0..fa7 taken, a `{ long, double }`
argument uses a0 + a1. On ilp32d the rules precede the by-reference rule for
structures over eight bytes, so `struct { int a; double b; }` is passed and
returned in a0 + fa0, its padding bytes 4..7 a constant piece. The generic join
had placed every such structure in GPRs on lp64d (a0, or a1:a0) and behind a
pointer on ilp32d, so a callee read the floating field from an unassigned FPR
and a caller stored a stray a1 into it. Pointer and union fields keep the integer convention, as in
the psABI. Nested structures, arrays and bitfields also keep it, although the
psABI flattens nested structures and arrays and counts a bitfield as an integer
field. Variadic arguments match the earlier `varargs` join and keep the integer
convention. `tests/stages/kuna-riscv64-int-float-struct.xml` and
`tests/stages/kuna-riscv32-int-float-struct.xml` pin both models.
The RISC-V language definitions name only these hard-float models, so a
soft-float (lp64, ilp32) or single-float (lp64f, ilp32f) image is laid out
under them too. When an ELF header states such a float ABI, the loader drops
both direct-field rules from the image's models
(`kuna_riscvfloatabi.rs (apply)`), and these structures keep the integer
convention they had before the rules: a soft-float image passes them in
integer registers, and a single-float one passes a `double` field there. A
single-float `{ int, float }`, which that ABI passes in fa0 + a0, is not
modeled. An image with no ELF header keeps the rules.
`tests/stages/kuna-riscv-narrow-float-struct.xml` covers lp64, lp64f and lp64d
images.

Both models declare the entire v0/v1 return registers call-clobbered. A caller
may use v0 for an indirect-call target before the call and then read its new
64-bit result; that pre-call pointer is not a preserved return value. Declaring
the physical clobbers lets heritage create fresh output trials before a typed
indirect prototype is recovered. The N32 stack fixture covers both inferred
and declared calls at the 32-bit pointer / 64-bit result boundary.

The generic hard-float MIPS models number arguments by position, as GCC does.
- **N32 (`mips64_32_n32.cspec`).** Each of the first eight positions is a
  `<group>` of `f(12+n)` and the n-th GPR, as in the N64 spec. A double at
  position one is therefore in `f13`, and the integer after it is in `a2`.
- **R6 O32 (`mips32_fp64.cspec`).** The first eligible float or double takes
  `f12` and consumes its GPR words. A second takes `f14` after a leading FP
  argument. Any later float is passed in the integer sequence, including the
  last register (`boundary(1,2,3,4.5f,5)` puts `4.5f` in `a3`). Its 64-bit
  values are aligned to an even register pair.
- **Hard-float O64 (`mips64_32_o64.cspec`).** Up to two leading fixed FP
  arguments take `f12` and `f13`, each reserving one eight-byte GPR position.
  A double after an integer, and every variadic value, takes the GPR sequence.

`tests/stages/kuna-mips-float-arguments.xml` checks GCC 7.3 callers and callees
under declared prototypes against these registers. N64 and the Octeon N32 models
already paired the banks; they serve as controls. A variadic call's named double
on R6 O32 still loses its value: GCC passes it in `a0`/`a1`, and the rules do
not yet reach it.

### Recovery: trials → parameters

The recovery direction runs on `ParamTrial`/`ParamActive`
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (ParamTrial,
ParamActive)`): one trial per storage location that *might* be a parameter,
carrying its life-cycle flags (checked, active, used, definitely-not-used,
unreferenced) and its evidence bits (killed-by-call — set heuristically at
registration for any non-stack location, since register contents rarely
survive a call; formed-by-remainder; formed-by-indirect-creation;
conditional-execution-affected; ancestor-realistic; ancestor-solid). Trials
are gathered by heritage (§4.2), then `fillin_map`
(`ParamListStandard::fillin_map`) converts the unordered set into a formal
parameter list. For the standard input list the decision sequence is:

1. **`build_trial_map`** — bind each trial to its justified containing entry
   (no entry → definitely-not-used), then *plug the holes*: a group no trial
   referenced gets a synthetic **unreferenced** trial (a formal parameter list
   cannot skip a slot), choosing a float or general entry by whichever class
   has more active trials; likewise unused slots inside a partially-used
   aligned entry. Trials then sort into formal parameter order
   (`ParamTrial::cmp` — group, then entry, then justified offset/address).
   (kuna) An entry that covers several groups counts for all of them. Upstream
   counts its first group only, so a `double` in Hexagon's R3:R2 left R3 looking
   like a hole. The synthetic trial there clashed with the pair, and every
   argument behind it was dropped (`tests/stages/kuna-pair-arguments.xml` and
   `kuna-pair-arguments-hexagon.xml`). Floating entries count this way only for
   the hard-float ARM lists.
2. **`force_exclusion_group`** — inside one exclusion group an *active* trial
   evicts every overlapping trial. If a group has only inactive candidates,
   `mark_best_inactive` keeps the most plausible one: +5 for a realistic
   ancestor, +5 more for solid movement, +1 for the preferred storage class;
   multi-group entries are never chosen.
3. **`force_no_use`** (per resource section, after `separate_sections`) —
   parameters are allocated in order, so once an entire exclusion group is
   definitely-unused everything after it in the section is demoted to
   inactive: a hole proves the list ended before it.
4. **`force_inactive_chain`** (`maxchain = 2`) — the converse repairs: an
   active trial that sits past a run of more than two inactive slots is
   demoted (an isolated far register is more likely local state than a
   parameter), and during sub-call recovery an *unreferenced stack* slot ends
   the chain immediately (the callee never touched the stack area, so nothing
   beyond it is a parameter); finally every inactive slot *before* the last
   surviving active trial is promoted — interior holes are filled, because
   the list must be contiguous. (kuna) The own-input gap tolerance exempts an *active
   register* trial from that demotion when the trials are the function's
   **own** inputs rather than a call's, and (kuna) the call-site gap veto ends a call
   site's chain at an *unreferenced register* slot whose next credible slot is
   on the stack — both below.
5. Whatever is still active is marked **used**.

Steps 3 and 4 both read a hole in a section as evidence that the argument list
ended, which is what makes a section the unit of scoring. That inference is
sound only while the arguments really do fill the resource in order, and at a
**variadic** call site on an ABI that passes the variable arguments on the stack
it does not. Apple's arm64 ABI is the case in point: a fixed parameter takes
`x0`, the varargs start at `[sp+0]`, and `x1`–`x7` are structurally empty —
seven slots, longer than either rule tolerates. Since AArch64 puts the general
registers and the outgoing stack area in **one** section, a stack trial
`check_input_trial_use` had already scored active is deactivated again here, and
the argument is dropped; whatever computed it then dies to dead-code
elimination, so the destination of a `scanf` is not merely unprinted but
unwritten. (kuna) The variadic stack-section split
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargstackargs.rs`, always on) cuts such a
section in two at its first stack trial, so the register prefix and the stack
tail are scored independently and the ABI's hole stops being evidence about the
stack argument. The cut also keeps step 4's hole-filling promotion inside the
half that produced it — promoting across the boundary would fabricate `x1`–`x7`
as six invented register arguments. `ActionActiveParam` sets the flag on the
call's `ParamActive` and only for a callee whose prototype is variadic
(`FuncProto::is_dotdotdot`): with a fully known prototype a register hole *is*
evidence, and only `...` makes the hole a property of the ABI rather than of the
recovery. Nothing about trial scoring changes — a stack trial still has to reach
`fillin_map` active on its own evidence — so the option can keep an argument the
recovery already believed in but never invent one.

The same two rules are also what `ActionInputPrototype` runs the function's
**own** input Varnodes through, and there the premise behind step 4 does not
hold. At a call site an active trial is a caller-side inference — an argument
register holding a value the caller wrote and does not otherwise use — which is
genuinely ambiguous, so a long run of empty slots is fair evidence that the
recovery has walked past the end of the argument list. For the function's own
inputs an active trial is a fact about the body: this function reads that
caller-saved register before any definition of it, which on an argument register
has one explanation. The gap slots meanwhile carry no counter-evidence at all,
since an untouched argument register is exactly what an ignored parameter looks
like — and a callback whose signature is fixed by the API it is registered with
ignores parameters as a matter of course. So step 4 trades a fact for a
heuristic, and it fires hardest on the functions that need recovery most: a
handler reached only through a function-pointer table has no call site anywhere
in the image, so its body is the only evidence there is. The Wayland
`wl_keyboard_listener` key callback is the witness — `data` in `rdi`,
`wl_keyboard`/`serial`/`time` ignored, `key` and `state` arriving in `r8d`/`r9d`
behind a three-register hole, one past `maxchain` — and kuna rendered it as
`void sub_6500(long a0)` whose first statement branches on a local nothing ever
assigned. (kuna) The own-input gap tolerance
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_inputparamgap.rs`, always on) stops a gap
slot from ending the chain when the `ParamActive` is the one
`ActionInputPrototype` built, so the active trials past the hole survive and step
4's own promotion fills the interior with the unreferenced trials
`build_trial_map` had already synthesized — the full ABI signature, positions and
all. A two-slot hole was always tolerated, so the rule moves only where the
limit sits.

Three clauses bound it, and the second was settled by measurement rather than
argument. The flag is carried on that `ParamActive` and nothing sets it at a call
site, so argument recovery everywhere else is untouched. Only an **active
exclusion (register)** trial is protected — a stack trial's fate is left exactly
to `seenchain`, because the evidence the option rests on is a register's: a
caller-saved argument register read live-in can only be carrying what the caller
placed there, while a positive-offset stack slot read live-in is much weaker,
since a Win64 home slot used as scratch and an over-wide or aliased read look the
same. A first design exempted any register *gap slot* instead; it fixed the
witness and left the datatest corpus byte-identical, and it also let one Win64
`sub_140010a57` span its four-register hole into the stack resource and promote
eleven scratch slots of the caller's argument area into a fifteen-parameter
signature. Because trials sort into formal parameter order, protecting only
register trials additionally keeps step 4's hole-filling inside the register file,
which is what bounds the recovered list to the ABI — six parameters on x86-64
SysV, four on Win64. And it never makes a trial active that was not already
active, so a register the body does not read before writing is still not a
parameter.

Step 4's *promotion* half has a boundary problem of its own, and this one is a
statement about the ABI rather than about evidence. The rule fills interior holes
so that the recovered list is contiguous, which is right inside the register
file: a caller can pass an argument in `rdx` and leave `rcx` looking empty, and
reading that hole as the end of the list is how a call loses arguments the
disassembly plainly passes. It is not right across the register/stack boundary,
because a `ParamListStandard` model allocates in resource order and reaches the
stack only once the register file in front of it is exhausted. A Win64 call has a
fifth argument at `[rsp+0x20]` only if it has a fourth in `r9`; an x86-64 SysV
call spills only past `r9`/`xmm7`. So an argument-register slot with **no
Varnode at all** — one of the unreferenced fillers step 1 synthesized, meaning
nothing in the caller ever wrote that register — is not a hole in the middle of
an argument list but the end of one, and whatever sits in the outgoing-argument
area behind it is the frame's scratch.

The witness is a body-less IAT import in a Windows PE, which is the shape where
this bites hardest: with no body the callee cannot answer for its own arity, so
the call site's leftover state is all the recovery has. `EVP_DigestFinal_ex`,
whose signature takes three arguments, is called with `rcx`/`rdx`/`r8` loaded,
`r9` never written, and a `1` left in the fifth-argument slot by the frame's own
bookkeeping; the stack trial scores active, step 4 promotes the unreferenced
`r9` filler to reach it, and `build_input_from_trials` materializes the Varnode
that trial never had by reading `r9` at the call — which resolves to the
*caller's* untouched incoming `r9`. kuna emitted
`EVP_DigestFinal_ex(v3,v9,v7,a3,1)`: five arguments, of which the fourth is the
reader's own parameter and therefore looks load-bearing. (kuna) The call-site
gap veto (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_stackarggap.rs`, always on)
sets `seenchain` at such a slot, so the chain ends there, the stack trial behind
it is deactivated with everything else past the cut, and the hole is never
filled. This is the same conclusion step 4 already draws one slot to the right,
where an unreferenced *stack* trial in sub-call recovery ends the chain
immediately; the option extends it to the register slot in front of the stack.

Four clauses bound it. It reads `ParamActive::is_recover_subcall`, so the
function's own input recovery — where an untouched argument register is an
ignored parameter, which is the own-input gap tolerance's whole premise — is untouched. It
fires on **unreferenced** trials only: an inactive register trial still has a
Varnode, meaning the caller put something there and trial scoring merely could
not prove it was for the callee, and that ambiguous case still fills, so a
wrapper forwarding its own fourth parameter is unaffected. It fires only when the
next non-eliminated trial in the section is a stack slot, so a hole in the middle
of the register file with a written register behind it keeps the upstream fill.
And it only stops a trial from being marked active, never marks one — an argument
list can lose an invented tail, never gain a member. A variadic call site reaches
none of it, because the variadic split has already cut its stack tail into its own
section and the register prefix is never scored against it. Nor does a register
the callee is known to read (`calleereginputs`): its trial is active before the
chain is scored, an unreferenced one included, because the callee receives the
caller's own value.

(kuna) Step 4 also fires on a function whose own inputs a deobfuscation rewrite has
stopped reading. `mba` turns `(x ^ y) + 2 * (x & y) - x - y` into zero and the
opaque-predicate rule turns a comparison into a constant; when the leading
parameters were read only there, their trials are inactive, the chain ends, and a
later parameter that the body does use is lost, leaving a store through a local
that nothing sets. The recovery therefore keeps what was read
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_foldedreads.rs`). Before `RuleMba`
or `RuleOpaquePredicate` replaces an operation (`kuna_foldedreads.rs (record)`), the
data flow behind the replaced value is walked while it still exists and every input
Varnode reached is noted. A LOAD from the entry stack pointer plus a constant notes
that slot if some path from the entry reaches the LOAD with no write to the whole
slot, and follows the stored values, because at the first rewrite a stack local may
not be in SSA form yet. Once a function has had such a rewrite, the operations of
blocks removed as unreachable are walked too
(`kuna_foldedreads.rs (record_removed_blocks)`), calls, returns, markers and a
`COPY` onto its own storage, which moves no value, excepted.
`ActionInputPrototype` then calls `kuna_foldedreads.rs (mark)` after the prototype
model is resolved, so the model is chosen without these locations: where the model
accepts the storage, the trial over a noted location becomes active, or an
unreferenced active trial is registered, and the unnamed registers of a variadic
function stay unused.

These do not count as a read: a dead value; the result of a call; `x ^ x` or a
comparison of `x` with `x`, also where one side is a copy (the SSE save of a
dynamic-loader trampoline compares a register with its own copy); a term of a sum
whose net coefficient is zero (`x - x`, the `(x + y) - x` of a borrow idiom); an
operand of `AND` or of a multiplication with zero, or of `OR` with all ones; the
upper bytes of a register that a partial write leaves in place on every path
(`kuna_foldedreads.rs (stays_in_place)`). An upper byte that lands anywhere else, such
as `ah` moved into `cl`, is read. Where
`mba` does not run nothing is noted, also when `opaquepredicate on` folds a comparison,
so the output does not change. Nothing is noted
in a devirtualized body either: the protector's entry and junk code read registers
the program does not take as parameters, and counting them gave a Themida sample
three parameters its VMProtect build does not print. A parameter the code never
reads is still dropped by step 4. A read that the default rules would also have
removed is counted, so with `mba` on a function can list a
parameter the default omits.

### `build_input_from_trials` — writing the argument list

Whatever is still `used` becomes the CALL op's input list, in prototype order
(`funcdata_callsite.rs (build_input_from_trials)`), a spacebase parameter's stack
range is marked unmapped, and the trials are dropped. What is written are the
argument *values*: after constant propagation a size argument is a constant
Varnode, not the register the ABI passes it in — so the storage each argument
occupied survives only if something records it. (kuna) The call-site
argument-list reconciliation
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleearity.rs`, always on)
records exactly that, on the call spec, and uses it for one thing: when the same
callee is called more than once in the function, a call whose list is not yet
written is reconciled against a sibling whose list already is.

That reconciliation exists because nothing else in P4 does it. With an unlocked
callee prototype every call site recovers its arguments alone, so one allocator
wrapper renders as `sub_140008160(0x28)` at one site and `sub_140008160()` thirty
bytes later — the second site being the one where the argument is *also* the
operand of an overflow check, which `only_op_use` rejects on its `CPUI_CBRANCH`
descendant. Relaxing that rejection is not an option: `test rcx,rcx; jz; call` is
structurally identical and would gain an invented argument everywhere. The
sibling call is the only local evidence that settles it. The reconciliation is
register-storage only (a finalized call's stack arguments sit at caller-relative
addresses that differ per site), never promotes a synthetic unreferenced trial,
is all-or-nothing (parameters are positional), and never removes an argument.
`ActionActiveParam` finalizes each spec as soon as that spec is fully checked, so
that rule alone reconciles a call against the sites *before* it, and a callee
whose first call site is the broken one stays broken.

That direction is not a detail, because the shape the reconciliation exists for
routinely puts the loser first. MSVC's aligned `operator new` calls one allocator
from two arms of the same test: the large arm writes a fresh argument register
(`lea rax,[rcx+0x27]; cmp rax,rcx; jbe abort; mov rcx,rax; call`) and keeps its
argument, while the small arm passes the register live-in
(`test rcx,rcx; jz; call`) and loses it to the very `only_op_use` rejection
above. Flow order reaches the small arm's call spec first, so at the moment it
finalizes its witness is still `input_active` and has recovered nothing yet.
(kuna) The forward retry
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleearityfwd.rs`, always on)
closes that direction. Reordering the finalization would be the obvious way and is the wrong
one: `check_call_double_use` asks whether *another* call spec is still
`input_active` while scoring a trial, so deferring a spec past its neighbours'
`check_input_trial_use` changes argument recovery on every binary and not just
where two sites disagree. Instead a call that finalizes with an **empty**
argument list is set aside — together with the Varnodes its still-promotable
trials point at, read before `op_set_all_input` drops them, which is the only
moment they are reachable — and retried once at the end of the same
`ActionActiveParam::apply`, when every spec in the pass is final. The witness
search and every refusal are the reconciliation's, unchanged, so the retry adds no new
way to promote a trial: it only lets the existing one see the sites that come
after. Two limits are its own. A captured Varnode wider than its trial is
declined rather than truncated, because the `SUBPIECE` the normal path would
insert needs the trials the retry no longer has; and nothing crosses an `apply`,
because the slot numbering the captured Varnodes came from does not survive
`delete_unused_trials`.

Both of those refuse a call that recovered *any* argument, and that refusal is
measured rather than cautious: without it the rule reads "same callee, same
arity", which the whole-corpus sweep showed is false for a variadic callee and
for a witness that itself over-recovered — `Sleep(200)` became `Sleep(200,0)`,
and a variadic internal logger `sub_1b11c(5,0,"Zip: empty archive?")` gained two
arguments its format string has no conversions for. A sibling call is simply not
evidence that a shorter argument list is a broken one. But a partial list can
still be wrong: one helper called fifteen times in one function renders eleven
times with five arguments and four times with three, from
instruction-for-instruction identical code, because `only_op_use` rejects the
last recovered trial on a competing use elsewhere in the function — a `CBRANCH`,
a `LOAD`, a `STORE` — and `fillin_map` then drops that argument and every
argument behind it.

(kuna) The partial-list extension
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleearitylive.rs`, always on)
extends a partial list, and pays for the relaxation with evidence the sibling does not
carry. Its usual evidence is the **callee's own body**. It reuses the bounded entry decode
`calleedeadarg` takes for the subtractive direction
(`kuna_calleedeadarg.rs (probe_callee_entry_dead)`), which already records which
register bytes some path reads before writing, and asks two things of it. Every
register the witness claims beyond this site's own list must be read before
written by the callee, so it genuinely carries an input; and **no other argument
location of the prototype model may be**, so the witness's list is the callee's
whole register argument list and not a prefix of it. The second half is what
refuses the two shapes the sweep found: an import has no body to decode and
declines outright, while a variadic register-save prologue (`str x3,[sp,#136];
stp x4,x5,[sp,#144]; stp x6,x7,[sp,#160]`) reads argument registers a
five-argument witness does not claim. A fixed-arity callee reads exactly the
registers its prototype names.

A stripped printf-like callee is the useful exception to that body test. Its
variadic register-save prologue reads every argument register, but two calls
with the same format still have a fixed arity. `kuna_formatwitness.rs` accepts
that alternate evidence only when both calls pass the same nonzero constant as
their first argument, the pointed-to bytes parse as a conservative printf
format, and the sibling recovered exactly one argument plus every conversion
and `*` operand in the format. Positional and malformed formats, unreadable
strings, different pointers, and mismatched arities decline. This recovers the
case where argument values are also stored to program state immediately before
the call and `only_op_use` rejects their trials for those stores.

Two limits are this rule's own, on top of the reconciliation's. The site's own
recovered list must be exactly the **leading run** of the witness's, because
parameters are positional and a site whose arguments disagree with the witness
*in place* is a different call rather than a shorter one. And it is always
deferred, never in-order: on the witness the four short sites are the first four
and the first five-argument site is the fifth, so an in-order rule has no witness
at any of them. Like the forward retry it captures its candidate Varnodes in
`build_input_from_trials` and replays them at the end of the same
`ActionActiveParam::apply`, rather than moving when a spec finalizes.

All three of those rules are *sibling* reconciliation: each needs another call to
the same entry address in the same function. That leaves the callee called
exactly **once** with nothing to compare against — a thread entry point, a
one-shot payload, a handler reached from one place — and the family is inert
there by construction, not by choice. On a Win64 image a caller that passes its
own first parameter straight through (`mov rbx,rcx; cmp dword[rcx+0x238],edi;
je payload_call`, with `rcx` untouched to the `CALL`) renders `payload();`, while
decompiling that same callee on its own recovers `payload(unsigned int *)`. The
only other mention of the callee in that function is an address-taken `lea` for a
`CreateThread` argument, and an address-taken `lea` is not a call site, so the
witness search has nothing to find.

(kuna) The callee-body recovery
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleearitybody.rs`, always on)
lets the callee-body evidence stand **alone** as the witness in that quadrant, rather than
only extending a sibling's list. It takes the same summary
the partial-list extension reads (`kuna_calleedeadarg.rs (probe_callee_entry_dead)`) and
walks the call's trials in prototype order: the recovered list is the leading run
of argument registers the callee is proven to **read before writing**, and that
run must end at a register the callee is proven to **overwrite before ever
reading**, on every path. The second half is the whole safety of the rule.
"Some path reads this register" is an existential and would happily run to the
end of the argument registers on its own; what bounds an argument list is a
register the callee is *proven* not to consume. It is also what refuses the shape
the family's sweep found — a variadic register-save prologue reads every argument
register there is, so no dead one follows the run and the rule declines rather
than inventing an argument per register. An import, a thunk, and a body past the
decode budget answer neither and decline the same way.

Everything else is the reconciliation's, unchanged: register storage only, real
Varnodes only, all-or-nothing, never subtractive, and only a call that recovered
**nothing at all** — a site with a partial list is the extension's. It
captures its candidate Varnodes in `build_input_from_trials` like the other two
deferred rules and replays them at the end of the same `ActionActiveParam::apply`,
after both of them, so a site any sibling can speak for is already non-empty and
is left alone. Because its whole
subject is the callee called once, it is also the one reader for which
`seed_callee_entry_dead` probes a function with fewer than two calls.

(kuna) The cut-boundary rule
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleearitycut.rs`, always on)
widens that dead-boundary test, because the boundary is unavailable far more often than the
run is. `probe_callee_entry_dead` ends **every** path at the callee's first
nested call, so a register the callee clobbers past that call is invisible to it,
and an entirely ordinary body proves a read run and no boundary at all. On an ELF
x86-64 image a caller that passes its own `rdi`/`rsi`/`rdx` straight through and
writes `mov ecx,0x1` before the `CALL` renders `sub_875e0();`, while its callee's
prologue reads all four (`lea rax,[rsi+rdx]`, `mov eax,ecx`, `add word ptr
[rdi+0x30],1`) and only then calls; `r8` is clobbered 0x33 bytes past that call.
The caller side cannot rescue it either, and for a reason that is upstream policy
rather than a gap: `AncestorRealistic::execute` refuses an input Varnode outright
— *if the parameter itself is an input, we don't consider this realistic, we
expect to see active movement into the parameter* — so the three pass-through
registers score inactive and `fillinMap` reads the hole in front of the one
written register as the end of the list.

A boundary the callee proves dead is not the only way to know a run is the whole
list; it is the only way to know it when the run reaches the **last** argument
register. When the run stops short, the register it stops at is itself the
boundary, and what has to be ruled out is that the register carries an argument
the cut walk could not see. Three conditions, and the rule is only as safe as
their conjunction. The run must be **contiguous** — no skipped register inside
it, so every emitted argument sits at the position the ABI assigns it and the
only reachable error is a *missing trailing* argument, never a misplaced one. It
must **stop short** — at least one register argument location must follow it,
unclaimed; a run that consumes every argument register has no boundary and is
refused, which is the variadic register-save prologue again. And the boundary
must be **quiet** — the caller must not have placed a value in that register,
neither a computed one nor a constant, since a caller that does is passing a
further argument whatever the callee decode can see. All of the callee-body
recovery's own guards still answer first.

(kuna) The caller-scratch boundary
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleearityscratch.rs`, always
on) widens the last of those three, the **quiet** boundary, because "the caller wrote it"
and "the caller is passing it" are not the same claim and a register allocator
does not respect the difference. An ELF x86-64 crackme decodes a string with an
unrolled XOR loop and hands the buffer to its hint printer: `lea rdi,[rbp-0x30]`
sets up the argument, `movzx esi,byte ptr [rbp-0x1a]` puts the XOR key in the
*second* argument register, `xor byte ptr [r8+0x6],sil` consumes it, and the
`CALL` follows. The callee reads `rdi` at its first instruction, so the run is
`{rdi}`; its decode is cut three instructions later at a nested call, so nothing
proves `rsi` dead; `rsi` is the register the run stops at, the caller wrote it,
and the whole one-argument list is dropped.

Argument setup is a value the caller computes and then uses for **nothing but the
call**, which is `Funcdata::onlyOpUse` — and that question has already been asked
by the time the rule runs. `check_input_trial_use` puts every trial through
`ancestor_op_use` and marks it **active** only when the answer is yes, so the XOR
gives `rsi`'s trial an *inactive* score. An inactive boundary is scratch and is
quiet enough to end the run; an active one is upstream saying the value reaches
the call and nothing else, which is exactly the further argument the cut-boundary
rule refuses to hide, and it stays refused. So does a **constant**, however the trial
scored: materializing a constant into the next argument register right before a
`CALL` is argument setup in its most literal form. The other two conditions are
untouched, so the reachable error is still a *missing trailing* argument and
never a misplaced one — and the site the rule fires on rendered no arguments at
all, so it trades an empty list for a prefix the callee's own body proves it
reads.

Every rule above is additive: each one can only put an argument back. The
opposite error is just as real, and its evidence is already on the trial.
`Heritage::guard_calls` plants an INDIRECT *creation* for a killed-by-call
register that is also a possible **output** location of the callee's model — on
x86-64 `rdx` is one, because a 16-byte value returns in `rax:rdx` — and
`AncestorRealistic::enter_node` answers realistic for exactly that op, recording
`set_ind_create_formed` on the trial as it passes. With `only_op_use` satisfied
the trial scores active and `fillin_map` marks every active trial used, so a
register the caller never wrote for this call becomes its trailing argument and
the local it reads is assigned nowhere in the function. coreutils `fmt` -O2
renders `sub_3700(stdin,"-",v10)` against a DWARF prototype of two parameters,
with `unsigned long v9; // rdx` and `unsigned long v11; // rdx` never written;
stock Ghidra emits the same three-argument call and names the phantom
`extraout_RDX`. The `ind_create_formed` bit is read back on the **return** side
only (the remainder-formed and indirect-creation-formed rejection in
`fillin_map_standard_out`, below): the input list has no such test, so the
evidence that disqualifies a return value is ignored for an argument.

(kuna) `argclobber` (default **on**,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_argclobber.rs`) applies that
same sentence to the input list, bounded by eight clauses.

The trial must be a **register** trial carrying `is_ind_create_formed` — the
upstream return-side test, read on the input list.

The clobber must reach the call **directly** — the trial's defining op is the
indirect creation, or a MULTIEQUAL one of whose immediate inputs is one — because
a clobber that merges in behind a further join says nothing about the argument:
tar's `str_days(pc,buffer,n)` is called with `n` live from a dominating block and
a clobber joining in one phi deeper, and that argument is real.

Every one of those indirect creations must be a creation of **the argument
register itself**. This is the clause that separates a clobber from a *return
value*, and the distinction is not visible in the bit: on every ABI the first
return register is also killed-by-call and a possible output location, so until
the output seam resolves it a preceding call's result is an indirect creation
exactly like a clobber is. When the caller then moves that result into an
argument register, copy propagation puts the creation straight into the
argument's join — at its own address, not the argument's. u-boot -O2
`sub_60827fa4` is that shape: `r0` holds
`ofnode_read_u32_default(dev->node,"bus-width",1)`, three `cmp`s test it, and a
pair of predicated `mov r3,r0` carry it into
`printf("%s %s: Invalid \"bus-width\" value %u!\n",dev,name,width)` as the value
`%u` prints. A register the caller wrote is a register the caller is passing,
whatever the value in it came from.

Every **other input of that join** must be a **division by-product** — the value
an `idiv` leaves in the remainder register while the caller goes on to use only
the quotient, reached through the width adjustments a compiler puts between the
`INT_REM` and the register (a `SUBPIECE` of the low half, a zero or sign
extension, a constant mask) and nothing else. This is the same statement as the
clause above, applied to a join rather than to a single def: one clobber among a
phi's incoming values says nothing about the other paths, so each of them has to
be positively classified as a value nobody placed either, and the by-product is
the only class that qualifies. Upstream is the authority for treating it that
way, on the return side: `fillin_map_standard_out` rejects a remainder-formed
piece exactly as it rejects an indirect-creation-formed one. Without this clause
a caller that forwards its own second parameter on the non-clobber path
(`mov %r12,%rdx`, joined with a clobber) loses both the argument and the
parameter, and `void caller(long,unsigned long)` renders as `void caller(long)` —
a deletion that reaches the JSON `variables[]` surface as a missing `kind: arg`
row, not just the C text.

The **callee's own recovered prototype** must exist, must have no parameter
overlapping those register bytes, and must *account for every argument the drop
leaves behind* — each recovered parameter covered by a surviving argument and
each surviving argument covered by a recovered parameter. This is the clause the
rule rests on, and the reason it can be a default. Nothing on the caller's side
can say whether the callee wanted the register; the parameter list kuna gets from
decompiling that function can, and `protoorder` (above) states exactly that list
for every callee it decompiles before the caller.

The second half is not bookkeeping. A recovery *short* of what the call passes is
not a statement that the tail is unwanted — it is a statement that the recovery
did not reach the tail, and from the caller's side the two read identically. A
forwarding thunk is the sharp case: `mov (%rdi),%rax; jmp *%rax` never names the
registers it passes through, so kuna recovers one parameter for it while the
function it tail calls consumes three, and `protoorder` states that short list in
*both* its modes. With only the free-bytes test the drop is admitted and a
forwarded argument is deleted; requiring the recovered list to account for the
two surviving arguments declines it, because one parameter cannot be two
arguments.

Requiring the prototype to **exist** carries the rest, because `protoorder`
states nothing for a callee with no recovered body such as a PLT import, one that
recovered no parameters at all (its statement, when it makes one, carries only the
return value, and an empty list is declined here), one whose prototype is already *declared* — that
case input-locks the call spec, which this rule declines at its first line — and,
under `types`, one inside a recursive component. Under the default `cycles` a
recursive callee states its list like any other; a member whose list is short
because it hands a register on to a partner is answered by the callee-body walk
below, which follows the partner's body and proves nothing about a cycle it
re-enters. "Nothing parked" and "cannot tell" are
therefore the same answer and both decline, which also makes the rule inert
wherever no callee was decompiled first: a single-function `kuna decompile`
except for the direct callees its split-trial bootstrap states (above), a
`decompile-all` narrowed by `--addr` or `--functions`, a `--jobs N` run, and
`--option protoorder off`.

`protoorder` does **not** decline a variadic callee, and this rule must not be
read as resting on that. The variadic guards described above — the under-recovery
walk and the register-file boundary — belong to the branch that parks a prototype
in the symbol table, and the stating modes (`types` and the default `cycles`),
which are the ones this rule reads, return before them. The declared-`...` decline cannot fire on a stripped
image at all, because a declared prototype is rejected one branch earlier. A
stripped SysV variadic is therefore *stated*: `long vlog(int,long,...)` built
with `gcc -O2` and stripped states three parameters, and `KUNA_PROTOORDER_TRACE=1`
prints `state sub_11d0 params=3` for it. What declines the drop there is the list
itself — a register-save prologue reads every argument register the convention
has, so the recovered list carries the register the drop would take. Where a
variadic recovers short instead, the surviving-argument accounting and the
callee-body veto below are what answer for it.

The **callee's own body** is read twice more, and both readings are required.
Both come from the per-image entry-liveness summary `calleedeadarg` (below)
already builds. A bounded entry walk that positively sees those register bytes
read before they are written declines the drop (`proves_input`), and it settles
a parameter the callee's own recovery missed — bytes the callee reads at entry
are a parameter however the value got into the register. It is also what answers
for a callee kuna never recovered as variadic: u-boot's `printf` is called from
1,924 sites, and its prologue spilling `r1`–`r3` into the `va_list` save area
speaks for all of them at once, which no per-function sibling scan can.

The second reading is the one a prototype cannot give, and it does not stop at
the callee's own body. The entry walk ends every path at the callee's first
call, so what the register meets past one has to be asked of that call's target
(`resolve_forward_transfer`). Two answers let it through: a **declared,
non-variadic** prototype — a library signature, DWARF, a console declaration —
which is authoritative about what the target reads and is the only answer
available for a target with no body to read; or the target's own body, with the
same question put to it recursively. Everywhere else the callee must already
have written the register itself before control leaves, and the register is not
free if it has not: an indirect call or tail call, a `CALLOTHER`, an indexed
register-file access, an undecodable instruction, a recursive component, a walk
that ran out of budget, and an import whose PLT stub jumps through its GOT slot.

Naming a target is not accounting for it, and the difference is what two plain-C
programs are made of. `long fwd(struct box *o,long a,long b) { if (!a) return 0;
return o->fn(o,a,b); }` compiles under `gcc -O2` to `test %rsi,%rsi; je; jmp
*(%rdi)`, so kuna recovers `(rdi, rsi)` — honestly, the two registers the body
touches — while the function it jumps to consumes three. `long wrap(void *o,long
a,long b) { if (!a) return 0; return ext3(o,a,b); }` has no function pointer at
all, but `ext3` is an import nothing states a signature for, so nothing at that
call site reads `rdx` and kuna recovers two parameters again. In both, two
recovered parameters are exactly the two arguments a drop would leave behind, the
accounting above is satisfied, and the third argument is deleted although the
program reads it. `rdx` is unwritten at the `jmp` in the first and at the `call`
in the second, and that is what declines them — in the second only because the
call's target is asked and cannot answer. The programs are
`docs/features/argclobber/ce-forward-thunk-2param.c` and `ce-import-forward.c`
(with `ce-forward-thunk-2frame.c` putting an ordinary direct call in front of the
first), and `tests/cli/argclobber-keeps-an-argument-a-thunk-forwards.json` and
`…-an-import-reads.json` pin them. Neither reading can admit a drop the clauses
above refused.

The trial must be **trailing**, so the list keeps its positional shape and no
other argument moves. At least one argument must remain, since an empty list is
`calleearityfwd`'s failure shape and not this one's. And no already-final call to
the same callee entry in this function may have passed an argument in that
storage — the subtractive twin of `calleearity`'s witness rule, and the statement
of how this pass is ordered against the additive family: it runs immediately
after `unify_with_sibling_call` in `build_input_from_trials`, and a slot the
sibling rule promoted outranks the clobber evidence here. The drop is
`mark_no_use`, which every deferred member of the family reads as
definitely-not-used, so none of them puts the argument back.

Dropping the argument also **narrows the preceding call's return value** wherever
that call was the register's only writer: the `SUB168(v,8)` that extracted the
`rdx` half of a 16-byte return loses its only reader and goes with the argument.
No drop in the 770-binary corpus does that under the shipped rule. The witness
for it is `docs/features/argclobber/ce-forward-thunk-2param.c`, whose third
argument is real: the forwarding clause declines it here, and with that clause
ablated the drop takes the producing call's `SUB168(v,8)` with it. It is the
same mechanism that would delete a real struct half at a callee whose own
prototype is under-recovered.

What no clause can see is that the evidence is a *recovery*. A callee whose own
parameter list kuna under-recovers states a prototype that admits the drop, and
the argument goes. Two things bound how far that can reach. The
surviving-argument accounting requires the under-recovery to be exactly one slot
deep, at exactly the register the clobber wrote, with every other argument still
accounted for. And the forwarding reading requires the register to be dead at
every control transfer that cannot be followed or resolved through its target,
which is what closes the case where the recovery is short *because* it never saw
the code that reads the register.

The prototype clause and the body walk cover different halves of that, and
neither covers it alone. What the prototype clause removes is the class a bounded
body walk cannot see at all: a read past a jump table, a read beyond the walk's
instruction budget, and a callee that really returns a 16-byte value in
`rax:rdx` and forwards the high half as the next call's trailing argument — in
each of those the recovery reached far enough to name the parameter, so the
recovered prototype carries it and the drop is declined. Where the recovery does
*not* reach that far — a register forwarded to something the recovery could not
read, whether through a pointer, through an import, or through a chain of
ordinary calls ending in one of those — the prototype says nothing useful and the
forwarding reading is what declines the drop.

Together the clauses are narrow. Over 770 stripped decbench binaries (O0, O2 and
O2-noinline) the rule changes 19 functions, one per binary, and each loses
exactly one trailing argument at exactly one call site. Every drop lands on the
callee's true arity, checked against the unstripped twin: `__addvsi3` and
`__mulvsi3` at 15 openssh sites, `fmt(FILE *, char const *)` at the two coreutils
`fmt` mains, `ext2fs_dblist_sort2(dblist,sortfunc)` in `e2fsck`, and
`efi_create_handle` in u-boot. Two call sites *gain* an argument — the
under-recovered sibling site in each `fmt` main, which is what turns its 1/2/3
into 2/2/2. Every hunk in that sweep falls in one of seven documented classes;
`docs/features/argclobber/sweep-2026-09-20-forwarding.txt` has the
classification, and the two `bash` `xrealloc` drops it no longer takes: there the
callee reaches `call sbrk@plt` with `rdx` unwritten and kuna has no signature for
`sbrk`, so the import answers nothing and a correct drop is given up.

A call through a pointer has no callee to ask, so the same option judges it on
the caller alone (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_leftover.rs
(drop_leftover_arguments)`). Every byte of the trailing register argument is
followed back through copies, joins, pieces and stack saves, and each value it can
come from has to be one the caller did not place for this call:

* what an earlier call left in that same register, in a convention that never
  returns anything there. `rdx` on System V may be the second half of the earlier
  call's result, so it is kept;
* a constant that an earlier call, on every path to this one, took in the same
  register;
* the remainder of a division.

One of them must be what a call through a pointer left. A compiler cannot know
which registers an unknown callee keeps, so on that path the argument would have no
value at all. What a direct call left does not count for this, because gcc's
`-fipa-ra` keeps a value in a register across a callee it has seen. A value written
on any path (another constant, a load, a parameter, a call's result) keeps the
argument, and at least one argument remains. A handler recovered from a virtual
machine shows the difference to compiled code: the machine saves every register
around a call and loads it again, which looks like a value moved into the
argument register, so `(*close)(p)` printed `(*close)(p,v5)` with `v5` either the
1 an earlier call took or an `rdx` nothing assigned.

A declared `...` callee whose format converts nothing takes no register argument
past its named ones (`kuna_leftover.rs (drop_unformatted_arguments)`). A call that
also has a trailing stack argument is left as it is: a slot one call gives up is
offered to the next, and `tests/stages/kuna-formatstring-static.xml` shows three
calls of gnulib's `version_etc` gaining the slots a fourth lost. The callee must be a
`printf` by name, or name its last parameter `fmt` or `format`, as for the format
of a variadic tail above; `scanf` is excluded. The format must be a constant
pointer to text in which every `%` is doubled. Where the text is read-only and the
callee is a `printf` by name, that settles it. Text in writable memory may be
different at run time, and a parameter named `format` need not hold `%` conversions
(`PyArg_ParseTuple(args,"ii",&a,&b)`), so in both cases each argument must also be, on
some path, what an earlier call left in its register. An
empty string in writable memory is taken for a buffer and proves nothing.
Both are pinned by `tests/stages/kuna-leftover.xml`, and the format without a `%` by
`tests/stages/kuna-leftover-packformat.xml`.

The `Register` (unordered) variant skips all ordering logic: every active
trial that lands justified in an entry is a parameter
(`fillin_map_register`). The output variant first lets the model rules claim
the trials (`ModelRule::fillin_output_map` — how a cspec `<join>` output rule
keeps a register *pair* alive as one return value), and otherwise runs the
fallback: try each output entry as the candidate return location, keep the one
where **all** active trials form a contiguous least-significant cover of at
least the entry's minimum size — rejecting remainder-formed and
indirect-creation-formed pieces at the positions the entry flags for extra
checks — kept when it has an earlier storage class *or* a wider cover
(`fillin_map_standard_out`, `fillin_map_fallback`). Failure mode: no candidate
survives → every trial is marked no-use and the call recovers as returning
nothing.

**The trial budget.** A `ParamActive` freezes when `numpasses > maxpass`.
`maxpass` is 0 (one look) unless the model's parameter registers have a
non-zero heritage delay, in which case it is fixed at 3 (a delay of 1 or 2 is raised, not capped)
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(FuncCallSpecs::init_active_input)`,
`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::init_active_output)`). This is the `trial-budget` sub-phase of
`decompiler/crates/kuna-decomp/phases.toml` — recorded there as LATENT: no
user surface sets it today.

## 4.2 Recovery passes

All drivers live in
`decompiler/crates/kuna-decomp/src/p4_calls/coreaction_protos.rs`; the
call-site trial mechanics they invoke are in
`decompiler/crates/kuna-decomp/src/p4_calls/funcdata_callsite.rs`. Placement
in the schedule is `decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`: setup before fullloop, the trial passes inside mainloop,
finalization in the one-shot tail (00 §0.6).

### Seeding: the prototype the function is decompiled against

Everything below is *recovery* — what runs when the function's prototype is
unknown. Before any of it, the drive
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs`) asks whether the
signature is already known, and locks it if so
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::apply_locked_prototype)`). The model it is locked under is the one the
declaration named when it named one (§4.1), else the architecture default, with
two exceptions: on an ARM image that states the soft-float convention and no
floating-point hardware, a declaration whose default layout would put a
parameter or the return value in a VFP register is laid out under the soft-float
model instead (see "Declared prototypes on a soft-float image" in §4.3), and on
an ARM image that states the VFP variant a variadic declaration returns under
the base standard (see "Declared variadic prototypes on a VFP image"). Two
sources, in precedence order: a
prototype the operator declared for this run (`parse line extern …` /
`map prototype <func> …`, 00 §0.2), then the
prototype parked on the function's own global `FunctionSymbol` — which is where
the DWARF pass's recovered `DW_TAG_subprogram` signature lands (01 §1.4) and
where the library-prototype table lands for a named libc function. The
function's own `map param <i>` locks are folded into that prototype's explicit
input storage before it is locked
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_inputstorage.rs
(merge_mapped)`), so its remaining arguments are laid out around them exactly as
for a callee declared with `map param <func>::<i>`. The locks are then set on
the locked prototype by slot index once more, which is what still carries a
host's committed parameter storage verbatim in Ghidra mode.

The parked prototype used to be read only by a *caller*: `ActionDefaultParams`
copies a callee's pieces into the call site, so a DWARF-described callee typed
its arguments correctly at every call while its own decompile ignored the
signature and re-derived it from data flow. Applying it to the function itself is
the difference between `undefined16 main(uint4 a0, void *a1)` and
`int main(int argc, char **argv)` on any `-g` binary. Storage assignment that
hits an unported seam degrades gracefully — the prototype is dropped and the
function decompiles unlocked, exactly as before. A library caller that parked a
prototype with `Architecture::set_function_prototype_pieces_at` (or wants to
withdraw a parked DWARF, library-table, or stated-entry prototype) takes it back
with `Architecture::clear_function_prototype_pieces_at`
(`Database::clear_function_proto_pieces`) using the function's canonical entry
byte-offset `Address`. Clearing removes the parked pieces, any stated
`PrototypeSource`, `stated_entries` marks on the symbol's mapped entries,
attached prototype metadata (such as Go string-input and pointer-receiver
metadata), and cached callee forward/purge summaries, so both the function's own
decompile and its callers' `ActionDefaultParams` treat the entry as unparked;
calling-convention model tables (`declared_proto_models*`,
`explicit_proto_models_at`, `loader_proto_models`), prototype-bearing
`Symbol::dtype` values, and prior decompile-learned side tables stay intact
(pair with `Architecture::kuna_forget_decompiles` when discarding earlier drive
history).

Locking the output is also what collapses the bogus wide return described under
`ActionReturnRecovery` below: with no locked output, return recovery registers a
trial for every output register the model characterizes (x86-64 SysV: `RAX` *and*
`RDX`), the cspec's `join_dual_class` output rule accepts the consecutive pair as
one 16-byte return, and the result is a `char[16]` whose high half is whatever
uninitialized value `RDX` happened to hold. A known `int` return never enters
that machinery.

### Setup (once, before fullloop)

- **`ActionPrototypeTypes`** (`coreaction_protos.rs (ActionPrototypeTypes)`)
  attaches the evaluation model to the function's own prototype (the
  current-function evaluation model, falling back to the default), resets the
  local-variable discovery window from the model's stack ranges, replaces the
  non-constant first input of every RETURN with a constant 0 (the raw
  return-address reference never reaches high-level output), and starts
  return-value recovery (`Funcdata::init_active_output`) — or, for a locked
  output, plants the declared output Varnode on every live RETURN. Locked
  inputs are forced into existence as typed input Varnodes, with the model's
  assumed extension op materialized at the entry block (`extend_input`), so a
  partially-used wide parameter still exists to take a SUBPIECE. (kuna) Where
  the calling convention states the extension, `narrowext` (§4.4) supplies it
  in place of the model's.
- **`ActionDefaultParams`** (`coreaction_protos.rs (ActionDefaultParams)`)
  gives every call spec a model: a callee with a source-declared prototype
  gets a locked copy re-built from the pieces parked on its global symbol
  (`decompiler/crates/kuna-decomp/src/infra/architecture.rs
  (Architecture::callee_proto_pieces)`); everything else gets the
  called-function evaluation model with a void internal store. (kuna) A
  callee whose parked pieces contain *only* custom return storage — what the
  console `map return` plants — keeps model-driven input recovery and locks
  just the output on top. (kuna) The parked pieces describe *types*, and
  storage is otherwise re-derived from the model, so the two spellings that
  state storage explicitly carry it alongside: `output_storage` for the return
  and `input_storage` for individual parameter slots. `FuncProto::set_pieces`
  re-applies the output storage after the model-driven assignment, while the
  input storage takes part in that assignment (explicit input storage, §4.1),
  which is what lets a caller declare a non-default convention for a callee —
  the console `map param <func>::<i> <storage> <decl>` and `map return
  <func>::<storage> <decl>`, reached from the CLI as
  `--assert 'param <func>::<i> …'`. A slot no
  directive named is `undefined` of pointer width, so slots may be declared in
  any order. (kuna) Explicit return storage also keeps the return out of that
  model-driven input assignment (`kuna_customreturn.rs`): the inputs are laid
  out against a temporary `void` result before the stated output is installed.
  A return the model cannot place in a register (a ten-byte x87 `float10` under
  the x86 models, which the model returns through a hidden pointer) therefore
  no longer adds a hidden return-pointer input that survives the override,
  takes the first stated slot, and shifts the stack-pop inference. Inputs no
  directive overrides keep the slots the model assigns with every stated input
  in the list, so a stack input that follows one overridden to a register keeps
  the stack offset it would have had. Pieces without explicit return storage
  allocate an indirect return as before.
  A CALLIND through a literal global slot has one additional early
  source: when input 0 is either the unwritten memory Varnode at that exact
  address or the result of exactly `LOAD(constant-space, constant-address)`,
  the slot is queried before generic recovery. (kuna) Input 0 may also be the
  temporary the call's own instruction fills from the slot, by a `COPY` of the
  memory word or a `LOAD` through a constant pointer
  (`decompiler/crates/kuna-decomp/src/p2_lift/kuna_msvcimportcall.rs
  (loaded_slot)`): that is x86's `call [abs32]` and `call [rip+disp]` before
  heritage links the temporary, so an IAT call (or an ELF `-fno-plt` or Mach-O
  GOT call) reaches the import's parked `win32sigs` or libc pieces here.
  Before, it reached them only on a restart some other change forced, so one
  import was declared in one function and guessed in the next, and on x86-64
  never (`LoadLibraryW()` lost its argument). A call through a register the
  slot was loaded into takes the same declaration at de-indirection (*De-indirection
  and the proto-change restart*). Two limits keep that declaration
  to what the caller's code shows
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_slotargs.rs`). Only the
  parameters are locked: the pieces are seeded input-only, so the result stays
  the one the caller's use recovers, except at an ELF code import's GOT slot,
  whose PLT stub's callers take the whole declaration, so a `-fno-plt` call
  takes it too (`fmod(a0,a1)` returns its `double` with no cast). A locked result made a function returning
  `al` beside a pointer-returning import's value in the rest of `rax` return
  all of `rax` (`CONCAT71`), and a 4-byte one left the upper half of a
  returned `rax` an unwritten register. A declared pointer result still types
  a recovered register result of its width, as the call output's local type
  (`declared_result_type`, the vote `TypeOpCall::getOutputLocal` otherwise
  casts only for a locked output), so `hModule = LoadLibraryW(a0)` needs no
  cast. In Ghidra mode the host maps an import's slot as an external reference
  and resolves the import's own function at the slot (getExternalRef), so in
  a snapshot the host built (`GlobalQuery::from_host`) a slot with both is the
  import's, as the loader's import symbol at the slot is, rather than an
  untyped pointer
  (`decompiler/crates/kuna-decomp/src/substrate/context.rs (indirect_slot_type)`):
  before, every `call [slot]` there kept an unknown pop until de-indirection,
  and a function calling an import never counted its pops as settled. And
  every declared stack parameter has to be a slot
  the caller wrote for this call (`backed`): a walk back from the call over the
  raw p-code, through blocks entered from a single predecessor, tracks the
  stack pointer; a push or a store through the stack pointer writes a slot, a
  call whose pop is stated (or a direct callee whose own returns pop only the
  return address, which is also the solver's guess for it) moves the pointer by
  that pop and owns the slots it pops, a cleanup owns the slots it frees, and a
  call whose pop is only a guess, any other write of the stack pointer or a
  join ends the walk. A walk that reaches the entry also knows the slots from
  the return address up are the caller's, and that a callee-saved register
  pushed there before anything wrote it is a save. A declaration a walk cannot
  back is not given to the call, which keeps the default-model recovery: a
  synthetic `call [VirtualAlloc]` after two pushes keeps its two arguments
  rather than reading the saved frame pointer and the return address as the
  other two, and MSVC's `CompareStringW(LocaleNameToLCID(name,0),...)`, whose
  five trailing arguments are pushed before the internal `__stdcall` helper
  whose pop the solver only guesses, does not read the helper's two arguments
  as its own. A jump to the slot passes the function's own arguments and is
  not walked; register parameters need no walk. An exact data symbol contributes
  a prototype only when its full storage is a pointer to a prototype-bearing
  code type. Otherwise a loader FunctionSymbol at that exact address may supply
  its address-keyed parked pieces (its synthetic code-symbol size is one byte,
  so the LOAD is instead checked against the address-space pointer width).
  Scalars, pointers to data, code/code pointers without a prototype, interior
  aggregate addresses, truncated/wide loads, COPY chains, and computed addresses
  all stay generic. A later exact data declaration shadows loader metadata even
  when it is non-callable. The priority is call-site override, explicit typed
  data slot, loader FunctionSymbol prototype, then generic recovery; copying the
  current function's own prototype is never a fallback. A `FuncProto` taken
  from a typed data slot is copied intact, including its calling-convention
  model.
  (kuna) The MSVC x86-32 one-operand x87 math intrinsics (`__CIsqrt`,
  `__CIsin`, `__CIcos`, `__CItan`, `__CIexp`, `__CIlog`, `__CIlog10`,
  `__CIasin`, `__CIacos`, `__CIatan`, `__CIsinh`, `__CIcosh`, `__CItanh`;
  imported from `msvcrt.dll` as `_CIsin` and so on) take their operand in `ST0` and return
  in `ST0`, and no `x86win.cspec` model has an `ST0` input: a call to one
  recovered no argument, nothing read `ST0`, and the expression that computed
  the operand was dead-code eliminated. A model of their own,
  `__kuna_x87unary`, is registered after the spec's named models on x86-32
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_x87intrinsic.rs
  (prototype_xml)`): one floating-point input and one output in `ST0`,
  `extrapop` 4, the `__cdecl` unaffected set. A shared model cannot take the
  `ST0` input without inventing it on every other callee (§2,
  `kuna_msvcftol`). The analysis tier binds the model to each intrinsic by
  address and parks the locked signature `long double name(long double)`
  there too, so `ActionDefaultParams` seeds the call from that signature under
  that model. An imported intrinsic is exempt from the rule that a C runtime
  import is `__cdecl` (step 5d of the engine's analysis commit): seeded under
  `__cdecl`, the locked `long double` operand would be read as ten bytes of the
  caller's stack, taking the argument pushed for an earlier call with it. The lock matters: with the model alone, an operand the caller
  also spills to the frame and reloads after the call (`fst qword [esp+c];
  call __CIcos; ...; fld qword [esp+c]`, the common `cos`-then-`sin` shape)
  failed the input trial and the call printed without it. The operand stays
  where the result returns, so the x87 stack depth is unchanged across the
  call. The two-operand helpers (`__CIpow`, `__CIatan2`, `__CIfmod`) get a
  second model, `__kuna_x87binary`: the first operand in `ST1` and the second
  in `ST0`, which is the order the source loads them (`atan2(y, x)` pushes `y`
  first), the result in `ST0`, and `ST1` killed by the call. They pop one x87
  slot, which a model cannot state; it does not matter because MSVC calls them
  with only their two operands on the x87 stack, spilling anything else first,
  so no value the caller keeps there sits below the popped slot.
  (kuna `calleereginputs`, default `auto`) What `auto` is depends on the image
  and on the run, never on the function. On an x86-32 PE with the Rich header
  Microsoft's linker writes it is `usercall` (below) for a whole-binary
  callee-first run (`decompile-all`, `decompile-project`) and for a run that
  selects its functions (`kuna decompile`, `--addr`, `--functions`)
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleereginputs.rs
  (resolve_auto)`). Everywhere else it is `on`: an image without that header
  (MinGW, Delphi and Borland, clang-cl with lld), a raw image, and a run that
  neither sees the whole image callee first nor decides a selection (`--jobs N`,
  `--stream`, `decompile-graph`, `protoorder off`, `kuna decompile` with
  `--kassert`, Ghidra, the browser build). The load records
  the header as an image fact (`Architecture::image_rich_header`), beside the
  one `pebnames auto` tests. A value the user names, `on` and `off` included, is
  taken as written, and only a named value makes a run that cannot decide refuse
  or warn: `auto` is `on` there and says nothing.

  (kuna `calleereginputs on`) On x86-32 Windows, under a compiler spec
  whose default model leaves extrapop unknown (`x86win.cspec`), a direct call with no
  declared prototype takes the spec's own `__thiscall` model instead of the
  default when its callee reads ECX before writing it, and `__fastcall` when it
  reads ECX and EDX
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleereginputs.rs
  (callee_register_model)`). The default `__stdcall` has no register
  parameters, so a `this` passed in ECX was dropped at every such call, and
  the caller's own stores below the call were offered to the callee as stack
  arguments in its place: a constructor run on one local was handed another
  local's fields. Flow reads the callee when it builds the call spec, because
  only flow holds the instruction decoder. The callee's p-code is followed
  along the straight line its first instructions run, through direct `jmp`s
  (so an incremental-link stub reaches the body), until a conditional branch,
  a call, a return, an indirect jump or 64 instructions. A register read before
  any part of it is written is an input; once `mov cx,[eax+0xa]` has set its low
  half, a read of all of ECX takes upper bytes no caller sets (the CRT's float
  formatter masks them off), and counting it gave such a callee a `this` its
  callers never load. The exceptions are a register a `push` saves (SLEIGH lifts it
  as a copy into a temporary that only the stack store reads), a copy of a
  register onto itself (the `mov edi,edi` hot-patch prologue, the
  `lea ecx,[ecx]` padding nop), and a result the old value cannot change
  (`xor`/`sub` with itself, `or` with all ones, `and` with zero). A callee that
  also reads EAX, EBX, ESI or EDI keeps the default: no spec model states that
  convention (Borland `register`, an MSVC whole-program custom convention,
  `_chkstk`), or the routine captures every register (`__report_gsfailure`,
  `_invoke_watson`), and an ECX parameter would steal a value the call does not
  take. The import table is never walked, and the answer is cached per callee
  on the architecture. In Ghidra mode the cache is dropped at each flush, so a
  patched callee is read again, and the callee's instructions come from the
  callee walks' decoded instructions, used only while the host's bytes under
  them are unchanged (*Pop evidence from the callee's code*, below). Arguments in a callee-saved register (a static function
  MSVC `/O2` passes a count in EDI, a buffer in ESI or EBX) are recovered only
  under the `custom` and `usercall` values (below): reading EBX, ESI or EDI on entry is as often
  a frame or funclet convention as an argument and no spec model states one, so
  a second, whole-image piece of evidence is required.

  (kuna `calleereginputs custom`) The `custom` value adds the callee-saved
  registers EBX, ESI and EDI as custom arguments where a two-sided rule holds,
  and it acts in a whole-binary callee-first run (`decompile-all`,
  `decompile-project`), which holds both halves, and for a selection, which
  looks its half of the callers up (below). The callee half is
  the register's entry value being genuinely read before it is written: the
  post-heritage entry reads `passthrough` records (`kuna_entryreads.rs`), filed
  per function after each decompile (`kuna_calleereginputs.rs (record)`) together
  with every direct call the decompile printed. These see a value the
  straight-line decode above cannot (one read past the first branch, or pushed to
  a sub-call and compared after it), while a value only saved in the prologue and
  restored, or only stored, does not count. A read the finished decompile no
  longer makes is dropped as well (`kuna_calleereginputs.rs (used_inputs)`): the
  entry value must still reach a reader other than a `RETURN` in the final body,
  through copies, merges and a call's indirect effect, so the merge a partial
  write (`mov bh,1`) makes with the rest of the entry EBX does not count. Before
  the pass, while the call graph is alive, each eligible callee's direct call
  sites and the functions they sit in are listed
  (`kuna-cli decompile_all/custom_reg_callers.rs (analyze)`). A callee
  is not eligible when its complete caller set is not a list of direct calls: its
  address is a 4-byte word anywhere in a data section or an aligned word of a code
  section, or a Data reference in code; it is exported or the entry point; another
  function branches to it; a call to it comes from no known function; or it is an
  interior chunk inside another function's extent. A `--raw-image` dump has no
  sections, so there a word at any offset of the loaded bytes counts, an
  `--entry` address is the entry point, and the vendor strings alone mark a
  Borland image (`custom_reg_callers.rs (headerless_address_taken)`). After the pass
  (`custom_reg_callers.rs (decide)`) only the callees whose own reads include a
  custom register are examined. A callee is left alone when it also reads ECX or
  EDX on entry, by its own post-heritage reads, the opening-line decode or its
  finished decompile, which also counts a register handed on only as a call's
  stack argument in front of another (`kuna_calleereginputs.rs (used_inputs)`;
  a `push edx` for an import, which the opening-line decode takes for a save).
  Such a callee keeps the ordinary `__thiscall`/`__fastcall` resolution, whose
  register parameter a synthesized model would drop, and with it the stack
  arguments behind the register's slot. A call's last stack argument does not
  count: the slot a prologue `push ecx` reserves lands there when copy
  propagation folds it into the call, and the model costs the call only that
  slot. A callee is also left alone when it is a stack-moving CRT helper
  (`_chkstk`/`__SEH_prolog`), or when some decompile printed a call to it from a
  site the call graph does not attribute to that caller (a `__finally` funclet
  two functions' flows reach, a call trampoline). Its callers are then decoded by
  recursive descent inside their extents (`custom_reg_callers.rs (scan_caller)`),
  and at every call site, every path from the caller's entry must write every
  custom register the callee reads before the call, with no call between that
  write and this one that may change it. This is a forward must-analysis over the
  decoded instructions: at a join or a loop head it keeps the registers every
  incoming path has written, so a loop counter counts when both the write before
  the loop and the one at its back edge do. A call may change a register when its
  model (the `__thiscall`/`__fastcall` the opening-line decode gives, else the
  default) does not list it as unaffected, when it is a stack-moving CRT helper
  (`__SEH_epilog4` pops the caller's saved registers back), and when the callee
  itself reads that register on entry, since the decision can make the register
  its input, which takes it out of the callee's `<unaffected>` set
  (`custom_reg_callers.rs (Kills)`). The caller's own entry value never counts,
  nor does a write a branch can bypass. "Every path" means every path the decode
  reaches: it follows direct branches only, not a jump table's targets or an
  exception handler's entry, so a case or handler that joins the call without
  writing the register goes unseen. A callee is trusted to keep what its model
  says it keeps, so one that overwrites ESI without saving it, against the ABI,
  does not count as a change. A register one site does not set
  disproves the callee for every site (no partial models). A synthesized model
  carrying the decided registers as leading parameters, in the order EBX, ESI,
  EDI before the stack arguments, is built once per register set
  (`architecture.rs (kuna_build_reginput_model)`, a register that is an input
  removed from the model's `<unaffected>` set as `__thiscall`'s ECX is) and
  applied both at every call site (`callee_register_model`) and, so its printed
  parameters match what its callers pass, as the callee's own evaluation model
  (`callmechanisms.rs (evaluation_model)` via `own_register_model`). Each decided
  callee is decompiled again together with all its callers, a whole group at a
  time, within the line budget the other caller-side rounds use: first the groups
  whose every call site writes the registers in the call's own basic block, then
  the rest, shortest first in each (`callee_first.rs (custom_reg_round)`); a
  callee whose group does not fit is dropped from the decision before any redo,
  so a callee and its callers never disagree about the argument. A decision that
  takes an argument away from a call is undone, and its group decompiled once
  more without it (`custom_reg_callers.rs (lost_arguments)`). A call has lost one
  when it prints fewer than before, plus the registers its callee was given, and
  fewer than its callee has parameters. An import, its `jmp [iat]` stub and a
  pointer have no parameters to compare with, and a callee can pop more than it
  reads, so there the count is the stack slots the callee's returns or the
  caller take off after the call, or every argument where neither shows (an
  `int3`, which prints as a call to its handler, is pushed none); the junk
  of a slot the caller reserved with `push ecx`
  (`kuna_calleereginputs.rs (reserved_slots)`) is no argument. It happens where the
  stack solver guessed a callee's pop: a register reloaded from the frame is then
  read from a slot an earlier call's argument was pushed to, and that read takes
  the argument from its call. A decision is undone as well when a member of its
  group could not be decompiled again within `--max-fn-seconds`: that function
  keeps the body it had before the round, which prints none of the round's
  registers. A function no decision is left for, and whose last decompile still
  lost an argument, gets that body back too. A streamed
  export and `decompile-graph` (which warn) decide nothing, and naming `custom`
  alongside `--jobs N` is refused, since the decision does not cross a worker
  process.

  (kuna `calleereginputs custom`, selection) A run that selects its functions
  (`kuna decompile`, `--addr` or `--functions` on `decompile-all` or
  `decompile-project`) decides them and their direct callees after the
  selection's first decompile (`decompile_all.rs (decide_selected)`). Most
  selections have nothing to decide, so the plan asks the cheapest question
  first (`custom_reg_selection.rs (plan_selection)`). A direct callee is a
  candidate only where its code shows that it reads a custom register every site
  inside the selection sets (`kuna_mayread.rs (reads_on_entry)`, a bounded walk
  that errs towards no read and looks through one level of calls), and where
  those sites set all it uses; a selected function is one where its own
  decompile recorded a read, or where its code may read a register and one of
  its callees is a candidate. With no candidate the first decompile stands and
  nothing else of the image is read.

  Either way a function is decided only on registers its code may read
  (`kuna_mayread.rs (may_read)`, the same walk erring towards a read), on a
  whole-binary run too, since a finished body can show a read the code never
  makes. A local placed in the slot a saved register was pushed to is one; code
  past a call that does not return is another. The walk ends a path at such a
  call: one whose callee is known not to return, or one of a callee that has
  `int3` padding right after another of its calls in the same function, where
  the compiler left out the code a return would need. `mov edi,edi`, a register
  only saved and restored, and `and r,0` or `or r,-1` read nothing.

  For the candidates the image's call graph is not built: one pass over the
  sections lists every byte pattern that spells a call, a jump or the address of
  one (`custom_reg_selection.rs (References)`). An image with no object file to
  scan uses the call graph. The list of sites is therefore complete however few
  functions the run discovered (`fast_funcdisc off`, as `reliable` and an address
  selection have it): a function the inventory lacks is never a caller that goes
  unseen, only a site whose caller is still to be found. What the caller wrote
  is a question of the paths from its entry, so a site counts only with an
  entry whose code reaches it. That is the inventory's function where it does,
  and else the nearest start below the site that the bytes show (`Starts`): a
  call's target past a return, a jump or padding, an aligned address past
  `int3` padding, or a `push ebp; mov ebp,esp` past a return, a jump or a jump table. Without one the callee is barred, as is one whose address is
  stored anywhere, and one a jump may reach from a function that is not its own.
  A caller that leaves a register unset bars the callee as well, unless nothing
  in the image refers to that caller: MSVC keeps the unused copy of a function
  it inlined everywhere, and what never runs decides nothing.

  Each selected function has a decision of its own, and it is the one the
  function gets when it is selected alone: what else is selected, and in which
  order, changes nothing in it. Its work is fixed (`custom_reg_callers.rs
  (Work)`), counted in instructions the function's flow reaches
  (`kuna_mayread.rs (code_size)`) and never in time, so the output does not
  depend on the machine: 1,000 instructions for everything decompiled besides
  the run's own first pass. Printing the function again is paid for first, so a
  selected function larger than that keeps its first output. The callees that
  remain are decompiled once for their reads, the smallest first and each only
  while it can be paid for; a larger one, or one that jumps where the count
  cannot follow, is left undecided. Reading callers has a bound of its own
  (`SCANNED_MAX`), and does not ask at first whether a call in between changes
  more than its model says, which takes a walk through the callee's own callees:
  that only ever takes a register away, so it is asked where the rest holds. A
  call may change every custom register the code of the function it reaches may
  read, whether or not the run decompiled that function.

  Then the function and those callees are decided (`custom_reg_callers.rs
  (decide_selection)`). Under `usercall` a function that calls one the first
  decision named is decompiled again under it, where the work lasts, and decided
  once more (`SELECTION_ROUNDS`). Two selected functions share what was read for
  either: the pass over the sections, what each caller writes, the decompile of a
  callee, and its decision where both list the same sites for it (`Verdicts`).
  Each still pays for it in full, or the bound would depend on the list.

  Only the functions something was decided for are decompiled again, each with
  its own decision in place (`kuna_calleereginputs.rs (enter)`), since one of two
  callers of a callee may have been unable to pay for it. A decision that costs
  such a function's call an argument is undone here too, for which that function
  may be decompiled up to twice more. What a list still prints otherwise than a
  run of one function is what it did before: an array global is typed only in a
  run of one function or a whole callee-first one (`elemptr`), an argument is
  cast to the parameter type another function of the list prints, and `struct_N`
  counts over the run.

  A selection can differ from the whole-binary run in either direction: it
  decides a group that run's budget drops, or one a caller that never runs bars
  there, and it misses a large callee and a register a callee hands on through
  more than one undecided call.

  `kuna decompile` takes its default decision inside the console it drives, so
  that run keeps its own light function discovery: the script prints the
  function, asks `registers decide` (`kuna-console/src/kuna_registerargs.rs`),
  and decompiles and prints it again only where something was decided
  (`decompile_all.rs (decide_printed)`). A directive (`--assert`, and the
  declarations of `--types` or `--svd`) that the drive after it consumes, or that
  names a local of it, is stated again after the function is loaded again, and
  its outcome is read off the drive whose text is printed
  (`decompile/script.rs (decide_registers)`), so a name taken from the output
  without directives is one a directive can use. A `--kassert` counts events of
  one drive, so a run that states any keeps its first. Naming
  `custom` or `usercall` runs in process instead, on an image the value can act
  on (an x86-32 Windows language, else a 32-bit x86 PE or COFF image:
  `decompile_all.rs (custom_may_apply)`), and an address selection then keeps the
  preset's function discovery, which costs more than the decision does. A
  narrowed callee-first run (`--option protoorder` named) limits the plan the
  same way. A whole-binary run outside the callee-first order says on stderr
  that it decides nothing.

  (kuna `calleereginputs usercall`) The `usercall` value adds the scratch
  registers EAX, ECX and EDX to the same two-sided rule: the further inputs an
  MSVC whole-program custom convention passes (clang gives an internal function
  ECX and EDX). A scratch register's entry value is often junk the code never
  meant to read, so the callee half follows it more strictly
  (`kuna_calleereginputs.rs (reaches_use)`): a call reads the input only as its
  target or a register parameter, and one that reaches a call only as a stack
  argument is not counted here (`SCRATCH_STACK_ARGUMENT`), since copy
  propagation folds the slot a prologue `push ecx` reserves into a later
  call's stack arguments just as it folds a register pushed for the call (the
  instructions decide that one, below); a
  value merged into a stack local (`mov byte [ebp-1],al` over that slot) is
  followed through the local, which is not followed past a call that may
  write it through its address; the bytes a partial write leaves above it
  (`mov al,[esi]` then `push eax`) are not a use; and once an op has dropped
  the low byte, the rest only counts where it reaches memory, a call or a
  branch, not the undefined bytes of a narrow return (EAX over a `bool` in
  AL). Where that finds no use of an input the finished body still prints, the
  callee's own instructions decide, up to the first call on each path
  (`kuna_calleereginputs.rs (entry_reads)`). An instruction reads a register
  only where the value reaches something (`value_reads`): a store that is not a
  push (`mov [esp+14h],edx` into a structure a callback gets), a load's address,
  a branch, a call or another register. Padding reads nothing: an address no op
  uses (`nop dword [eax+eax]`) or a register given its own value (`add eax,0`,
  `lea ecx,[ecx+0]`). A compare reads its register where a later instruction
  uses the flags it set. A push below a frame `sub esp,N` already made reads its
  register too, since MSVC reserves a local's slot with `push ecx` in place of
  that `sub`, but only where a load reads the slot back or a call takes it
  (`slot_read`). A slot written or addressed first holds no argument: the one
  MSVC reserves for a by-value argument and builds in place (`push ecx; mov
  ecx,esp`, `push ecx; fstp [esp]`). Nor does one a callee pops (`ret 8`) past
  the parameters it recovered (an empty tag); a callee that pops nothing may be
  variadic and still takes it. On the caller side a call's result is a write of EAX (not after a
  stack-moving helper), and every call clears ECX and EDX
  (`custom_reg_callers.rs (Kills)`). A callee the opening-line decode already
  gives `__thiscall` or `__fastcall` keeps that model; one whose opening line
  reads ECX or EDX after a call to a stack probe or a frame prologue (`_chkstk`,
  `__SEH_prolog4`), which hands both on as the caller set them, or from there
  hands them on to a callee whose own opening line reads them, takes both
  (`kuna_calleereginputs.rs (ecx_edx_key_past_helper)`), since its finished body
  loses ECX at that call and keeps EDX; an SEH helper (its body
  reads or writes `fs:[0]`) or a stack probe (it compares EAX with the page size,
  as `___chkstk_ms` and `_alloca` do) takes only what `custom` gives it
  (`custom_reg_callers.rs (frame_helper)`); and a Borland or Delphi image (a
  `CODE` or `.itext` section, the `DVCLAL` string or the vendor's name, and no
  MSVC Rich header) that is read under `x86win.cspec`, whose `register`
  convention passes EAX, EDX and ECX to every function, takes `custom` alone
  (`custom_reg_callers.rs (borland_image)`). A
  callee every site of which writes every register it reads takes them all;
  otherwise it falls back to the callee-saved registers `custom` would give it
  (none when its finished body uses ECX or EDX, or hands either on in front of
  another stack argument, as above), and the callees
  `custom` alone decides are budgeted first, in its order. The registers lead
  the parameter list in the order EAX, EDX, ECX (ECX before EDX without EAX, as
  `__fastcall` has them), then EBX, ESI, EDI. A second round
  (`callee_first.rs (custom_reg_round)`) decides a callee that only hands its
  EAX, ECX or EDX on to a callee the first round decided, once its redo shows
  the call taking the register.

  A register the callee only pushes for a call (`push eax; call f`) is the one
  the finished body cannot place: it prints the same as a reserved slot, or is
  dropped from the call as unset. The instructions tell them apart
  (`kuna_pushedentry.rs (pushed_arguments)`). A walk over every path from the
  entry tracks the stack pointer and the slots that still hold an entry value,
  and a pushed register is an argument only where a call takes that very word:
  the callee's own code loads it before writing it (`words_read`), or the import
  it reaches declares a parameter there. A slot that is written first, lies at or
  above an address the code forms (`lea eax,[ebp-4]`, `mov ecx,esp`), is popped by a
  callee that never reads it, or that no call takes, is none; and where the walk
  loses the stack pointer it claims nothing further. A call to a callee that pops
  nothing takes at most the words an `add esp,N` right after it removes
  (`words_removed`), so a slot below the caller's own arguments is not one of them. Such a register still needs
  every call site to set it. Two more rounds decide these after the two above,
  on a budget of their own (`PUSHED_ARGS_BUDGET_PCT`), so they never take a redo
  from a decision the run makes without them.

  A register the callee reads is an argument whatever the caller's own data
  flow says, and the trial scoring that would let it veto the stack slots
  behind it is told so (`kuna_calleereginputs.rs (reads_register)`). Taken
  from the upstream rules alone, the model's register would head the argument
  list and decide the stack's fate: a caller that never wrote ECX (it passes
  its own `this` through) leaves an unreferenced trial, which the `stackarggap`
  veto reads as the end of the list; an ECX copied from a callee-saved register
  the caller only inherited (an EH funclet's ESI) has no realistic ancestor, and
  `forceNoUse` then marks every stack trial behind the definitely-unused one
  inactive; and a value pushed for one call and passed as another call's
  `this` fails `onlyOpUse`, since `checkCallDoubleUse` gives it to the call
  whose register trial is active. So in `checkInputTrialUse` a read register's
  trial is active with a realistic, solid ancestor; in `fillinMap` an
  unreferenced trial of a read register is active, and one with no trial at all
  is registered active, so the call reads the caller's own value
  (`fspec.rs (activate_register_entries)`); and `checkCallDoubleUse` treats the
  other call's read register as a legitimate double use. The last effect is on
  aliasing: a `this` the caller forms with `lea ecx,[esp+N]` is an escaping
  stack address, and the call-site alias test (`hasLocalAlias`, chapter 06)
  takes every slot at or above the lowest such address as a local. Where the
  function's stack solution is exact (every call's pop is stated or proven,
  `kuna_calleepurge.rs (every_pop_settled)`), that is the evidence that keeps a
  constructed local's field stores from being read as the next call's stack
  arguments. Where it rests on a guessed pop, offsets on the two sides of the
  guess are not comparable (an internal `__thiscall` callee guessed to pop
  nothing drifts every later offset down by its arguments), so the call-site
  alias scan passes over the read register operands, as it did while they were
  dead (`kuna_calleereginputs.rs (skips_read_operands, is_read_operand)`).
  Measured base vs default over 224 i386 PEs (MSVC 6 to 2019, MinGW, Delphi,
  packed and AutoIt images), call by call: about 41,700 calls gain `this` and
  2,400 gain ECX and EDX, every one at a callee whose opening code reads them
  (each callee's opening code read again from its disassembly); no call loses a
  stack argument, and the one call whose stack arguments shrink is the
  fixture's constructor, no longer handed a neighbouring local's fields. Two
  limits remain. A caller whose earlier call the model says clobbers ECX, but
  which the compiler knew keeps it (`_chkstk`, a leaf in MSVC whole-program
  code), passes the clobbered value, printed as an uninitialized `// ecx`
  variable. A Delphi program the loader does not recognize passes EAX, EDX and
  ECX but is read under `x86win.cspec`; a callee that reads EAX on its opening
  line keeps the default, and one that does not shows only the ECX (and EDX) it
  reads, in `__fastcall` order. In one the loader recognizes the option does
  nothing (`kuna_calleereginputs.rs (custom_target)`): the default of
  `x86delphi.cspec` already passes the three registers.

  An indirect call takes `__thiscall` too when it is MSVC's
  virtual dispatch (`kuna_calleereginputs.rs (virtual_call)`, chosen in
  `ActionDefaultParams` beside the Swift indirect-call hook): the target is
  loaded from a slot of a table that is itself loaded from where ECX points
  (`mov eax,[ecx]; call [eax+k]`, through copies and a zero offset), no other
  call comes between that load and the call, and ECX holds the object from the
  load to the call: a write to ECX in between must copy the object back, as
  MSVC sets ECX last (`mov eax,[ebx]; mov eax,[eax+k]; push 6; mov ecx,ebx;
  call eax`), and one that loads anything else keeps the default. The object, the pushes and EAX are compared as values over the ops
  since the previous call in the block (at most 128), carried forward through
  copies (`Values`): a call clobbers ECX, so a register copied from ECX
  before it (`mov esi,ecx; call f; mov eax,[esi]; push esi; call [eax+k]`)
  is not the object, and such a call keeps the default, while ECX copied from
  the register the table is then loaded from (`mov ecx,esi; mov eax,[esi];
  call [eax+k]`) holds it. A COM method has the
  same dispatch but is `__stdcall` with the interface as its first stack
  argument, so a call whose last push before it stores the object (ECX, or a
  register holding the same value) keeps the
  default; a `push ecx` that only reserves a slot a later store fills
  (`push ecx; fstp [esp]`) is not that push. A call that stores the object at
  `[esp+4]`, the stack pointer unchanged up to the call, keeps it too: GCC
  before 4.7 (MinGW) passes a member function's `this` on the stack as a
  `__cdecl` argument, second behind the hidden pointer of a returned class
  (`mov ecx,[ebp+0xc]; mov eax,[ecx]; mov [esp+4],ecx; mov [esp],edx;
  call [eax+k]`), and ECX only held it on the way. A `__thiscall` callee removes its
  own stack arguments, so a call the caller cleans up after (the
  `kuna_calleepurge.rs (own_cleanup)` scan, read at flow time:
  `add esp,4`, a C table of `__cdecl` function pointers reached through ECX)
  keeps the default too, and so does one that also holds the object in EAX
  (Delphi's `register` convention passes it there). Past a later call, that scan
  counts only a run of pops that
  starts below where the virtual call returns, one that removes the later
  call's pushes and the virtual call's together (`push 6; call f; add esp,8`,
  MSVC deferring both cleanups). The `calleeargs` scan credits more, which is
  not evidence here: it takes the virtual call to pop only its return
  address, so after a later call the frame teardown (`pop ecx` freeing a slot
  before `pop edi`) can read as a cleanup, and a later callee that pops
  pushes made before the virtual call (`o->child()->take(1, 2)`: MSVC pushes
  `take`'s arguments, then calls `child()` for its object) lifts the scan
  above the call. A deferred cleanup whose run starts where the virtual call
  returns, after a later call that leaves no pushes of its own
  (`push 5; call [eax+8]; call g; pop ecx`), reads as the frame teardown, so
  such a C table call still gets ECX as its receiver. The chosen model is recorded as the call's read-register model,
  so ECX is an argument with the same standing as a direct callee's read
  register: a receiver whose definition the caller's data flow cannot see
  (ECX set in an earlier block) no longer ends the argument list and costs
  the call its stack arguments. Gated like the direct case to x86-32
  Windows, under `on` and `custom` alike: `custom` decides its registers only
  for direct callees, and a function reached through a vtable has its address
  stored in the image, so it states none. Not
  recognized: a COM interface pushed by reloading it from memory
  (`push dword ptr [esp+8]`), which still prints it twice. The stack arguments
  of `o->child()->take(1, 2)` are still offered to `child()`, which has no way
  to say it takes none.
- **`ActionExtraPopSetup`** (`coreaction_protos.rs (ActionExtraPopSetup)`)
  models the stack pointer across each call: a known extrapop becomes an
  explicit `INT_ADD sp, #extrapop` after the call; an unknown one becomes an
  INDIRECT, deferring the answer to the stack-pointer flow solver
  (`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
  (ActionStackPtrFlow)`, its home by port history) and, per-function, to
  `option extrapop`
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/options.rs
  (OptionExtraPop)`). With a function name, `option extrapop <n> <name>`
  parks `n` on that FunctionSymbol
  (`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
  (Database::set_function_extra_pop)`). `ActionDefaultParams` copies it into
  every call spec that targets the function, as upstream copies the callee's
  own prototype, and the function's own prototype takes it when it is
  decompiled (`tests/stages/kuna-extrapop-function.xml`). The prototypes
  `ArchContext::query_function` and `ArchContext::query_callee_proto` return
  carry it too, so a call through a register or an import slot that resolves
  to the function pops the same bytes, and so does a call to a declared
  function, whose locked prototype flow copies into the call spec before
  `ActionDefaultParams` runs. In ghidra mode the host's `<prototype extrapop>`
  for a function is parked the same way (see
  [the overview](00-overview.md) on the Ghidra front-end), marked as the
  host's (`FuncProto::set_host_extra_pop`), and kept only as a fallback
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_hostpop.rs`). Ghidra's
  purge analysis reads the first `ret` it reaches, which in a Delphi
  try/finally is a pushed continuation's `ret`, not the exit; an applied
  library signature pads a by-value argument (`SetFilePointerEx` pops 20 and
  is sent 24); and a callee whose purge was never measured is sent its
  model's fixed pop (`__cdecl`'s 4). `ActionExtraPopSetup` settles each host
  pop first (`kuna_hostpop.rs (settle_all)`): the pop `kuna_calleepurge`
  proves, or reads off every return the walk reaches, replaces it. It is
  exact where every pop in the caller is then settled, as with a proven pop
  standalone; next to a call the solver guesses it is that call's first
  guess (`FuncProto::set_host_guess`), so the guesses stay coherent with each
  other. Ghidra hands a tail jump it overrode to CALL_RETURN as `CALL t;
  RETURN 0`, which the walk follows into `t` as it follows the jump
  standalone, and a far return (`retf`, which writes `CS`) ends the walk's
  path unread: junk `retf` in an anti-disassembly function is no `ret 4`. A
  callee the walk finds moving the caller's stack, or reaching a `ret` after
  pushing an address in its own code it never reached
  (`kuna_calleepurge.rs (Summary::continues)`, Ghidra mode only; such a
  callee states no return-immediate pop either), keeps the pop its prototype
  had without the host's, or else the one its locked parameter list implies
  (`FuncProto::drop_host_pop`). Otherwise the call takes the stack-pointer
  INDIRECT, and `StackSolver` tries the host's pop as the call's first guess
  (chapter [06](06-variables-and-merge.md)), so an exact equation of the
  caller's own stack overrules it; such a pop does not count as settled or
  exact for the passes that need every pop known (`every_pop_settled`,
  `every_pop_proven`, `kuna_calleeprotostack.rs (pop_exact)`).
  On x86-32 under a compiler spec whose default model leaves extrapop unknown
  (`x86win.cspec`'s `__stdcall`, and with it `__thiscall`/`__fastcall` callees
  the image does not declare), a direct call whose prototype states no extrapop
  can take the one its callee's own code proves before the INDIRECT is chosen
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepurge.rs
  (callee_extra_pop)`). Flow asks for it as it builds the call spec, because
  only flow holds the instruction decoder. The callee's p-code is walked from
  its entry along every path, through fall-through and direct branches, so a
  call routed through an incremental-link `jmp` thunk reaches the body. The
  walk tracks the stack pointer and the general registers as entry-relative
  stack addresses (exact, a bounded range, the caller's frame pointer, or
  unplaced). A return states an extrapop only when the stack pointer is exactly
  back at its entry value as the `RET` starts; the extrapop is then the
  constant the `RET` adds (`RET 0x14` lifts as `ESP += 4; ESP += 0x14;
  RETURN`, extrapop 0x18), and it has to be a multiple of 4 and at most 0x404.
  A direct call inside the callee moves the stack pointer by that callee's own
  proven extrapop, read the same way three levels down; a call to a function
  the image names as not returning ends the path. A call through an import's
  address-table slot (`call [slot]`, which i386 SLEIGH lifts as a copy out of
  the slot rather than a load) moves it by what the import's declaration pops
  (`kuna_calleepurge.rs (declared_import_pop)`): the pop of the convention it
  names when that convention fixes one (`__cdecl`, which C runtime imports and
  MSVC-mangled `__cdecl` names carry), or the size of its declared parameter
  list under a convention that leaves the pop to the callee (`__stdcall`,
  `__thiscall`, `__fastcall`). A variadic `__cdecl` import pops what
  `__cdecl` fixes. A declaration states nothing when it names no convention,
  when a callee-pops convention meets an open `...` tail, or when it has a
  floating-point parameter that the spec places in a register: MSVC's
  `__fastcall` passes floats on the stack, but `x86win.cspec` gives them ECX
  and EDX. A direct call to an import thunk, a function whose first
  instruction jumps through such a slot (`jmp [slot]`, which MSVC emits for an
  import called without `__declspec(dllimport)`), pops what the import's
  declaration pops (`kuna_calleepurge.rs (thunk_extra_pop)`). That is the
  call's own pop only: a walk through a caller of the thunk still states
  nothing past it, as before. Without it, a call to `SetLastError` through a
  thunk left every pop in its caller unsettled, and in Ghidra mode a helper's
  proven `ret 8` under a host prototype listing the one parameter it reads
  went back to that prototype's pop: the caller read its float parameters one
  slot low (GH-2119, `thunkpop_pe_i386.exe`). Without this, a destructor that frees through `operator
  delete` stays unsettled, so every method that calls it keeps the solver's
  guesses for all of its calls (see `every_pop_settled` below). In an MSVC
  `__thiscall` method under an SEH frame whose helpers end in `ret 8`, those
  guesses drop the stack parameters, read them from the SEH state slot, and
  restore `fs:[0]` from the wrong slot (GH-2121,
  `tests/stages/kuna-sehthiscall.xml`). A declaration does not prove that
  the import returns. An MSVC STL thrower that no no-return list names, such
  as `std::_Throw_C_error`, leaves its argument on the stack, so a walk that
  continues past it reaches the return 4 bytes low. The walk marks each path
  that took a pop from a declaration. If such a path reaches a return with
  the stack pointer off its entry value, or climbs above that value, the
  declaration is refuted, and the walk is redone with every declared pop left
  unknown, as before declarations were read. The callee is not marked a stack
  mover, whose register writes would unsettle every framed caller. Any other
  call (an indirect call, an
  import whose declaration states no pop, a callee the walk cannot settle)
  leaves the stack pointer bounded but unplaced, so the callee's returns are then proven only by
  restoring it from a frame pointer the callee set itself (`mov esp,ebp`,
  `leave`). Where none restores it, the `RET`'s own constant still states
  the extrapop under `option retpop on` (default off): the *return
  immediate* evidence of `kuna_calleepurge.rs (PopEvidence)`, recorded on the
  call spec at flow apart from a *proven* pop and weaker than it. A callee
  returns to its caller only once the stack pointer is back at the return
  address, so `push [esp+4]; call [p]; add esp,4; ret 4` pops 8 whatever `p`
  does. That reading needs every reached return to add the same constant,
  every path followed, and no path that ran into a software interrupt (`int3`
  padding after a call that does not return) or fell through into another
  known function, where the return it reads could be the next function's.
  Without it, the solver's guess for such a `__stdcall` callee ("pops only
  the return address") leaves every later stack offset in the caller four
  bytes per argument low, so a parameter read after the call reads the slot
  below it, except where the caller's own stack balance proves the pop
  (`kuna_callerbalance.rs`, below). The option is off by default because the right offsets drop
  arguments that the guessed ones keep: in a GCC SjLj function the stack
  pointer the unwind context stores (`mov [ebp-0x24],esp`) puts every
  outgoing argument slot at the frame bottom inside the local-alias range,
  and in an MSVC function that passes a double (`sub esp,8; fstp [esp]`) the
  double's 8-byte slots take in other calls' 4-byte arguments at the same
  offsets. The guess's drift keeps those slots apart. The CRT helpers that move their caller's stack
  (`_chkstk`/`_alloca_probe`, `__SEH_prolog4`/`__SEH_epilog4`,
  `__EH_prolog3`/`__EH_epilog3`) return with the stack pointer moved by their
  own arithmetic (`sub esp,eax`, `xchg esp,eax`) or loaded from the caller's
  frame pointer, or pop their own return address; they are recorded as
  stack-moving, and a call to one leaves the caller's stack pointer and the
  callee-saved registers the helper writes unplaced. That imprecision stays the
  call's where a path through it meets one that did not take it, so the caller
  itself is not recorded as stack-moving. Every reachable return
  has to agree. An indirect jump, an undecodable instruction, a call target
  that is an import's address-table slot, or a walk past its
  2048-instruction budget states nothing. The `ret` or jump that leaves a
  Delphi `finally` block is no return: the walk goes on at the address pushed
  for it ([P2](02-lift-and-flow.md), `kuna_pushedjump.rs (leaves_block)`), so
  the callee's own `ret 8` after the block is what it pops. In Ghidra mode the local database
  holds no import slots, so the slot test asks the host's symbols
  (`kuna_calleepurge.rs (is_import)`); without that, a `call [slot]` walked the
  slot's bytes as code and took a pop of 160 from whatever `ret` they decoded
  to. The pop a slot's import declares is then read off the function the host
  resolves at the slot (`kuna_calleepurge.rs (declared_import_pop)`). `int3` falls through and `ud2` ends
  its path. Walks are cached on the architecture: one whose nested calls fit
  within the depth it was asked for is the answer at every greater depth, and
  one the depth limit cut short is kept per depth, so the answer never depends
  on which function asked first. The walks are dropped when an option they
  read changes (`calleeargs`, and the gates of the no-return names that end a
  path: `noreturn_known`, `gobounds` with `sourcelang`, `securitycheck`), so a decompile after a
  toggle in one session reads what a fresh session would, and when a host
  front-end flushes the names and no-return facts they read (Ghidra's
  `flushNative`, sent after every function), so a rename or a no-return mark
  made in Ghidra reaches the next decompile. The console does not watch its
  symbol table: a `map function` after a decompile is read by a walk only after
  `clear architecture`. Decoded instructions are shared between walks in a
  bounded cache, which a flush keeps.

  In Ghidra mode each instruction a walk decodes is a getPcode round trip and
  each callee's no-return fact a getMappedSymbols one, and the flush after every
  function would make each decompile walk its callees again. A flush therefore
  keeps each walk's trace (`kuna_calleepurge.rs (traced_walk)`): the bytes of
  the code it decoded and of the ones it read without decoding (the `/GS`
  cookie check's and its report's opening, below), and the reads it made of
  what it does not decode itself
  (a callee's no-return fact, a nested walk, what a call through an import slot
  does, whether a known function starts where a path falls through), each with
  its answer, in order. After a flush a trace is taken again only if those
  bytes are the host's now and each read, made again in its order, answers the
  same; otherwise the callee is walked afresh. The reads made again are the
  ones a fresh walk makes first, so they leave the symbol table as it would.
  A decoded instruction kept across a flush is likewise used only while the
  host's bytes under it are unchanged, read a 4 KiB page at a time once per
  flush. The p-code of unchanged bytes is taken to be the same, so a flow
  override or a context value set in Ghidra on unchanged code is not seen by a
  kept walk.

  A proven extrapop, or under `retpop` one the returns' constants state, is
  applied only in a function where every call then has one, stated by its
  prototype or proven or stated by its callee's returns
  (`kuna_calleepurge.rs (every_pop_settled)`), so the solver is left nothing
  to guess. The solver's guesses for the calls it cannot read are coherent with
  each other rather than with the truth: an import's guess counts the pushes in
  front of it, which for `WinMain(GetModuleHandleA(0), 0, cmd, show)` include
  three of the outer call's, and an internal callee's guess of "pops only the
  return address" is short by exactly what the import over-counted. Making one
  of those calls exact moves the stack offsets of the guessed calls around it,
  and their arguments drop, so a function with any guessed call keeps the
  solver's answer for all of them. Where the proof applies it fixes the
  solver's "pops only the return address" for every `__stdcall` and
  `__thiscall` callee, which shifts each later stack offset by the arguments
  the callee popped, so later calls lose stack arguments and locals whose
  address is taken alias outgoing-argument slots. Under `retpop`, a pop only
  the returns' constants state does not settle a function in which some direct call's
  callee pops above its return address and the caller then removes more
  right after the call (`kuna_calleepurge.rs (shares_cleanup)`, from the
  cleanup `FuncCallSpecs` records at flow time). Delphi passes a nested
  routine its parent's frame that way (`push ebp; push x; call f; pop ecx` to
  a `ret 4`), and GCC before 4.7 a hidden return pointer (`ret 4`, then `add
  esp,4`). With every pop exact the solve gives such a call only the slots
  its callee pops, and the slot the caller removes is dropped from its
  arguments, so such a function keeps the solver's answer unless its pops are
  all stated or proven.

  (kuna) Under `x86delphi.cspec` (chapter 01) three habits of Delphi's code hid the
  arguments of its calls, and
  `decompiler/crates/kuna-decomp/src/p4_calls/kuna_delphiregister.rs` reads them; no
  other compiler spec is affected and no option gates it. **Each call's pop is settled
  by itself** (`settle_pops`, at the start of `ActionExtraPopSetup`). Every callee
  releases its own arguments in this convention, so the constant its returns state is
  taken even where another call of the function, through a class's table, states none. A
  call that states none gets the pop that the function's own balance leaves for it
  (`balanced_pops`): the stack pointer is followed through the blocks forward from the
  entry and back from each `ret`, where it has the entry's value again, and where the
  two meet at one call the difference is its pop. A difference that leaves some of the
  words pushed for the call to an `add esp,n` behind it is not taken, and two paths that
  disagree refuse the whole function. The `ret` that ends a `finally` part is not a
  return: it goes to the address pushed before that part (`after_finally`, known by the
  handler right behind the `ret`), which the walk of a callee follows too, also where a
  call of a constructor's leaves its stack pointer unknown. Where the flow has not
  reached that address yet, the `ret` still leaves the stack as it was before the `try`
  pushed its frame (`push ebp; push handler; push fs:[eax]`), which settles the calls
  inside. A string helper that moves its return address down a word to pass an argument to the
  routine it jumps to (`xchg [esp],ecx; push ecx`) releases one word less than that
  routine's `ret` states. A call whose caller removes
  more after it keeps its pop open in its prototype, which bounds its arguments, unless
  the callee releases every stack word it touches
  (`kuna_calleepurge.rs (releases_all_it_touches)`): then the pops free locals. A word that a call releases is its argument though the slot was part of a
  `try` frame, whose address escapes (`checkInputTrialUse`).
  **A nested routine's frame** is a stack argument its caller removes into ECX (`push
  ebp; call f; pop ecx`). ECX is an argument register, so the next call seemed to take
  the frame, and a value two calls seem to take is an argument of neither. The call
  spec records the pops that remove its arguments (`argument_pops`: as many as the
  words the callee touches and leaves), and `checkInputTrialUse` gives a register trial
  that holds such a word no use (`holds_removed_argument`), and the call the words its
  callee releases and those its caller removes, and none above them (`removed_end`). An
  entry found in the middle of the callee does not end the callee, and what an error
  exit reads after it popped its own return address is no argument. A call that has its
  stack argument still gains the registers its callee reads (`calleereadarg`): in this
  convention a stack argument does not mean that the registers are full. **A loop of pushes** clears
  many locals in a prologue (`mov ecx,15; L: push 0; push 0; dec ecx; jnz L`). The
  stack pointer has no one value in it; the solver gives the merge at its head the last
  round's value (`last_push_round`, in `StackSolver::build`), so the frame below the
  loop is right. The clears of the earlier rounds do not print.

  On 22 Delphi programs, against an argument count from the machine code, 92.5% of the
  direct calls of functions with stack arguments print the right number of arguments
  (51.0% without these rules).

  (kuna) A pop a call through a pointer takes from its declaration (an import
  slot's library declaration, §4.1, `kuna_slotargs`), under a model that leaves
  extrapop unknown, is not written as the `INT_ADD` either when the function
  has a guessed pop (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_declaredpop.rs
  (deferred)`). The call takes the INDIRECT the other calls take and keeps the
  pop on its prototype, so `StackSolver::build` gives it the exact equation
  (rhs = the pop) and the solve writes it into the IR with every other stack
  reference. The `INT_ADD` joined the stack pointer after the call to the one
  before it before anything was solved, and term collection then rewrote a
  pointer difference after `GetModuleFileNameA` (`end - (path + 1)`) as minus
  the stack pointer at the import's last push. The local-alias boundary (§4.3,
  `checkInputTrialUse`) took that slot as an escaped address, and every
  outgoing argument above it was refused for the rest of the function. Where
  the solve cannot place the stack pointer, the INDIRECT is written as the
  `INT_ADD` after the solve (`write_unplaced`): a frame sized at run time, or a
  stack pointer an exception handler loads from its frame. A direct call's
  declared pop (a DWARF or demangled declaration of the image's own function)
  keeps the `INT_ADD`, and so does every pop in a function whose pops are
  all stated or proven (`kuna_calleepurge.rs (every_pop_proven)`). A function
  that `retpop` settles only because some callee's returns' constants state
  its pop still defers: its pops are written exactly, but the declared import's stays
  the solver's equation, since the early `INT_ADD` breaks the local-alias
  boundary there just as it does next to a guess.

  The two forms are solved alike only where nothing in the solve reads the
  form (`kuna_declaredpop.rs (allowed)`), so a function keeps every `INT_ADD`
  in two more cases. One is a guess that reads the caller's stack: the
  push-run guess (§6, `kuna_calleepopslot`) of a call into an import or
  through a pointer counts the slots pushed in front of it. With the `INT_ADD`
  folded in, every reference after the declared call is an offset from one
  before it, and the walk reads whichever reference sits at a slot's offset,
  often one of another call's slots; with the INDIRECT it reads the call's
  own. GCC's alignment padding (`call [GetLastError]; push ecx; push ecx; push
  ebx; push eax; call [f]`), a `__cdecl` import's cleanup merged into the next
  call's reservation, and arguments written with `mov [esp+k]` in the block
  before the call are where the second reading is wrong and the first right by
  accident, and the reverse holds for others. So a function defers only when
  every pop it guesses is a direct call's into the image's own code, guessed
  to pop the return address or read off a fixed frame, either way the same in
  both forms; a call through a pointer may still resolve to an import before
  the solve and counts as one. The other is an exact equation that is false:
  a direct call's pop stated under that model is computed from its declared
  parameters as if the callee popped them, which a GCC `__cdecl` or `regparm`
  callee does not, and its own `RET` says so (`callee_purge`). That leaves the
  system without a consistent solution, a merge's two paths disagree, and which
  one the solve takes depends on its order, which the form changes. A function
  defers only when every such stated pop is the one its callee's returns prove.
  A function that keeps the `INT_ADD` still collects a pointer difference
  after the call against the stack pointer at its last push, and the
  local-alias boundary does not take that for an address
  (`kuna_directalias.rs (frame_address)`, under `ActionActiveParam` below).
- **`ActionFuncLink`** (`coreaction_protos.rs (ActionFuncLink)`) arms each
  call site. Unlocked or varargs prototype → input recovery on
  (`init_active_input`). Locked prototype → one pre-marked trial per declared
  parameter plus a stub input Varnode: plain register inserted directly, stack
  parameter materialized as a stack LOAD, and a stack+register `join`
  parameter reassembled with a PIECE. Output side: locked non-void output
  builds the output Varnode (plus the model's assumed extension after the
  call, or (kuna) the one `narrowext` states); a locked *stack* output is
  deferred to heritage
  (`set_stack_output_lock`); unlocked → `init_active_output`. When stack
  parameters may exist but the call-time stack offset is unknown, a
  **spacebase placeholder** input is appended
  (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
  (FuncCallSpecs::create_placeholder)`), resolved later in §4.3. The
  `jumptable` root variant swaps this for **`ActionFuncLinkOutOnly`** (group
  `noproto`): outputs are still guarded — otherwise callee return registers
  mis-heritage as locals — but no input recovery runs inside the reduced
  sub-decompilation.

### Trials are populated by heritage

The trial containers fill during SSA construction, not in P4 passes: when
heritage processes an address range, `decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs
(Heritage::guard_calls)` asks each call spec how the range relates to the
model. A justified input candidate registers an input trial *and appends the
Varnode to the CALL op*; an output candidate registers an output trial and —
where the effect says killed-by-call — seeds an INDIRECT *creation* whose
output is the would-be return value; the function's own RETURN sites get
output trials symmetrically (`Heritage::guard_returns`). Chapter 03 owns the
guard machinery; what matters here is that a CALL op's input list grows
speculatively during Band B and is *rewritten to the truth* by the passes
below.

(kuna) **A variadic argument in the return register.** The guard skips a range
the call's own output covers exactly (chapter 03), so a variadic call that
passes an argument in the register it returns in lost that argument.
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargretreg.rs
(argument_in_own_output)` decides when the input trial is registered anyway. It
appends one variadic argument to the call's declared pieces, a `double` when the
range lies in a floating-point entry of the model and an integer of the range's
size otherwise, and asks the model where it goes. The trial is registered only
when that storage is the range itself. The model's own `<varargs>` rules keep
the floating-point registers out where a variadic value travels in integer
registers or on the stack (ARM, RISC-V, MIPS, Windows, Apple arm64). Three
conventions the models do not describe come from the language id
(`image_vararg_floats`). 64-bit PowerPC passes a variadic floating-point value
in general registers and only copies it to an FPR, so its FPRs are refused.
x86-64 SysV puts the number of vector registers that carry arguments in `al`,
and 32-bit PowerPC sets CR bit 6 when any FPR carries one (`crset 6`, cleared
by `crclr 6`). A constant zero written in the call's block (`xor %eax,%eax`,
`mov $0,%al`, `crclr 6`) refuses `xmm0` or `f1`. When the block does not state
a count, the model decides, as it always does on AArch64, which has none.
The trial then goes through the `ActionActiveParam` checks below like any
other.

A count above zero is also evidence for those checks. `ancestorOpUse` never
accepts a value that is another call's output ("a call is never a good
indication of a single op use"), so `vr(k, g(k))`, which leaves `g`'s result in
`xmm0` and passes it on, printed as `g(k); vr(k);`. That is the safe reading
when nothing says otherwise (on AArch64, `g(k); vr(k);` compiles to the same
instructions), but on x86-64 the `mov $1,%eax` before the call says otherwise.
`counted_float_arguments` lists the first `n` floating-point entries of the
model for a count of `n` (one for `crset 6`, which says only that some FPR is
used), and `check_input_trial_use` marks an 8-byte trial on one of them active
without the ancestor checks. This holds for any variadic call, not only one
whose own value returns in the register: `printf("%f", g())` keeps its `g()`
the same way. Such a trial exists only where the guard registered one, so a
counted register written whole (`pxor`, `movq`) or in 4-byte lanes (`movaps`)
gets its 8-byte trial from the guard in chapter 03
(`counted_float_entry`). Without a count (any AArch64 call, or a block that does not set
one), the ancestor checks still decide: a discarded call result or a parameter
the caller reads again after the call stays out, and so does a call result the
call really takes, which the instructions cannot tell apart. Only a declared
prototype settles that case: see the forwarded-value rule (`kuna_varargforward.rs`) in §4.4.

(kuna) **A stated return in an argument register.** An output-only declaration
(`return f::<storage>`) locks the call's output while its inputs stay
recovered, so the output covers the return register when the guard runs and
the guard's skip drops that register's input trial. On AArch64, 32-bit ARM and
PowerPC the return register is also the first argument register, and the
argument the caller set up there was lost.
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_lockedreturnarg.rs
(argument_in_locked_output)` keeps the trial for a non-variadic call whose
output is locked. The guard still plants it only where the model takes the range
as an input, so it is the trial the undeclared call has, and
`ActionActiveParam` decides it the same way. A value the caller only passes
through stays out: `return f() + a;` keeps `f()` when `a` is still in `x0` at
the call, because `AncestorRealistic` fails a caller input that is not directly
written, with or without a declared caller prototype. A variadic call is decided by `argument_in_own_output` above alone.

### `ActionActiveParam` — does this argument exist?

Per call with active input recovery
(`coreaction_protos.rs (ActionActiveParam)`, mechanics in
`funcdata_callsite.rs (check_input_trial_use)`), each unchecked trial is
classified:

- **Stack trial**: aliased by local pointer arithmetic → no-use (a callee
  argument slot nobody else may touch); outside the caller's local stack range
  (the model's `localrange`, `FuncProto::get_local_range`) → no-use. If the
  callee demonstrably pops its own parameters (model extrapop unknown but the
  prototype's working extrapop, `get_extra_pop`, exceeds the return-address
  slot, > 4), the popped byte range is *hard evidence*:
  trials below it are active, at-or-above it no-use. Otherwise fall through
  to ancestor analysis.

  (kuna) The MSVC frame cookie is scored like any other stack trial and
  leaves the argument lists afterwards
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_stackcookie.rs
  (shed_frame_cookies)`). An x86-32 MSVC function with an EH frame pushes the
  cookie below its saved registers (`mov eax,[___security_cookie]; xor
  eax,esp; push eax`) and links the registration record above it into
  `fs:[0]`; only the epilogue pops the slot. Sitting right below the frame,
  it was handed as a trailing stack argument to the first call that takes
  more than its own pushes (a function pointer, a `this`-only method, a
  callee whose extent is not stated), with the frame slots above it. Marking
  the trial no-use while scoring is not the fix: the slot is the active trial
  that `fillinMap` fills the holes below up to, so a push the upstream test
  refused on its own (the stack model is off after a callee whose pop is not
  known) was lost, and a slot the call that took it no longer holds becomes
  free for the next call, whose stale slots it then anchors. So the trials
  are scored as before, and at the end of the `ActionActiveParam` pass that
  finalizes the last call, every call loses its lowest stack argument that
  holds the cookie and every stack argument above it: a call only ever loses
  frame slots. An argument holds the cookie when, on every path, it is an
  `INT_XOR` of a value read from a fixed address of the default data space
  with the stack pointer or an offset from it, reached back through register
  copies, the INDIRECTs of earlier calls and joins, and never through a copy
  of another stack slot (`push dword ptr [esp+k]` of a slot the model maps
  onto the cookie is a pushed argument). The op that stores it into the slot
  must be the prologue's: in the block of a store of a stack address to
  `fs:[0]` (the link of the registration record), before it (`holds_cookie`,
  `seh_links`). So `key ^ esp` pushed outside an SEH frame, or in the body of
  one (after the link), stays an argument, and an argument the direct callee
  reads or its proven `RET n` pops stays too. A cookie in a function without an EH
  frame (`/GS` alone keeps it at `[ebp-4]`, above the locals) is not touched.

  The local-range test probes **two different addresses for two different
  questions**, and the distinction decides whether stack-passed arguments are
  recovered at all. `guard_calls` registers the trial at the *callee*-relative
  address (`addr - stackoffset`, the callee's parameter frame) while creating
  the argument Varnode at the *caller*-relative one. `localrange` belongs to the
  caller's prototype, so the range test takes the **argument Varnode's**
  caller-relative address; only the `callee_pop` byte-range comparison, which
  reasons in the callee's frame, takes the trial's. Probing the callee-relative
  address against a caller-frame range rejects every outgoing-argument slot on a
  downward-growing stack — the offsets are positive, the range negative — so
  every call whose callee prototype is unlocked truncates at its register
  budget, and because a definitely-unused trial has its CALL input replaced by
  constant 0 (below), dead-code elimination then reaps whatever computed the
  argument. That is visible as deleted basic blocks, not merely as a shorter
  argument list. (kuna) The caller-relative Varnode address is the one probed
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callsitestackargs.rs`, always on).

  **Direct accesses alias only their bytes** (always on, kuna): a gathered
  pointer that is the stack-pointer input plus constants, through copies and
  frame slots only, and is used solely as the address of `LOAD`s and `STORE`s
  (`kuna_directalias.rs (aliases)`) aliases a trial only when the bytes it
  touches overlap the trial; every other pointer keeps the boundary above
  (`varmap.rs (AliasChecker::split_direct)`, which classifies the gathered
  pointers once per gather, and again when the pass drops or adds one of them
  as a call input and that changes its class,
  `varmap.rs (AliasChecker::refresh_split_for)`: a pointer a call stops taking
  may be left only a store's address). Until its last trial is scored, the
  only uses the pass adds are new `SUBPIECE`/`PIECE` reads of values that
  already had a non-address use (the arity fixups that restore dropped inputs
  run after that), so a pointer can only turn direct, never back, and a change
  the refresh missed keeps the boundary. Such a pointer is an
  access heritage has not converted yet: a stack pointer restored from the
  frame slot it was saved in after an `alloca` is still one when call inputs
  are scored, and the call after the restore storing its argument at -0x2c
  dropped an earlier call's argument at -0x28 (`reg(1)` for `reg(1, n)`).
  The rule is not specific to x86; it applies wherever stack trials are
  scored. A pointer that is also the base of a further offset
  (`mov [esp],a; mov [esp+4],b`) is not direct, and a later store that
  overlaps an earlier call's slot still aliases it, so those shapes keep the
  upstream verdict. A gathered value that is no frame address reaches no byte
  (`kuna_directalias.rs (frame_address)`): a sum from which the stack-pointer
  input cancels out, counted through copies, sums, differences and products by
  a constant, and the stack pointer itself where every use either adds to it,
  which the gather follows, or subtracts it. A value the sum reads through any
  other operation counts as no stack pointer, since the gather already took a
  stack pointer that entered that operation as an address. Term collection
  writes an inline `strlen`'s `end - (start + 1)` as `end + sp * -1 - c`;
  upstream takes `sp` as a pointer for the `INT_MULT`, and the character read at
  `sp' + (end + sp * -1 - c)` as one at `sp'`'s offset less `c`. Where `sp` was
  the stack pointer at the push before a declared import whose pop is an
  `INT_ADD` (`kuna_declaredpop`, above), both fell on the outgoing argument
  slots, and the argument an earlier call had pushed at that depth was refused
  (`GetTickCount(); srand();` for `srand(GetTickCount())`,
  `tests/stages/kuna-popmix.xml`).
- (kuna `calleeargs`, default on) **Callee stack-argument extent.** On
  x86-32 under a model that leaves extrapop unknown (`x86win.cspec`), a direct
  call whose callee's own code can be read takes its stack arguments from what
  that code touches
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleestackargs.rs
  (callee_stack_arg_bytes)`). The walk that proves the callee's pop (chapter
  text above, `kuna_calleepurge.rs (callee_arg_bytes)`) also records the
  highest byte at or above the first argument slot that a load or store
  touches, through the stack pointer or any register holding a stack address
  the walk placed exactly (a `mov esi,esp` copy, a frame pointer the callee set
  with `mov ebp,esp`), rounded up to the 4-byte slot. A nested direct call
  whose own extent is known touches its arguments in the callee's frame; one
  whose extent is not known is taken to read only the arguments pushed for it.
  A pointer into the callee's locals, however it is indexed or stepped, is
  taken to stay among them while the walk can see it. A stack address the
  walk loses sight of is followed as lost: one stored in a stack slot and
  loaded back by any access that overlaps the slot (`push esp; pop eax`, a
  `movq` copy), and one a nested call leaves in a caller-saved register (a
  helper that hands back `lea eax,[esp+4]`); a load or store through a lost
  address leaves the extent unstated, and so does a stack address written
  outside the general registers (parked in `xmm0`), into part of one, or to a
  stack location whose slot is not followed (an argument's own slot, a slot
  deeper than the 64 below the return address). Slots are followed
  flow-sensitively, so a plain value stored over a slot clears it, and a lost
  address that is never dereferenced (the `pop ecx` that cleans a pushed
  local's address) costs nothing. A stack address stored through a pointer
  the walk cannot place leaves the extent unstated as well, except the
  caller's frame pointer, which the CRT's `_NLG_Notify` records in a global; a
  local's address handed to a call is still taken to stay among the locals.
  This bookkeeping runs only with the option on and never changes
  a value the pop proof reads; turning the option on or off drops the walks
  already taken, so a walk is never reused with the other setting. A nested call to a function recorded as
  stack-moving (above) whose own extent is not stated leaves the extent
  unstated: it can read anywhere in its caller's frame. The extent is stated only when the walk saw every
  path and placed every access: an indirect jump, a budget overrun, an access
  through an unplaced stack address (the frame pointer the caller left, one a
  helper such as `__SEH_prolog4` set, a stack pointer moved by a call the walk
  cannot read, an argument address indexed at run time), or an address at or
  above the return address that is stored, returned or live in a register at a
  call (`va_start`, a by-value `this` in `ecx`) states nothing. The x86 `/GS`
  cookie check is read by its shape instead
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepurge.rs
  (cookie_check_report)`): `cmp ecx,[cookie]`, a `jne` over a plain `ret` and a
  `jmp` to `__report_gsfailure`, each with the `bnd` or `rep` prefix MSVC's CRTs
  may emit, found at the call's target or past up to two `jmp rel32` stubs an
  incremental (`/INCREMENTAL`) link puts in front of it, as debug builds do.
  The jump counts only when its target, past such stubs too, is a CRT's report
  (`is_gs_report`): a function of that name, or one opening as a CRT's does
  (VS2005 and later reserve an exception record and a CONTEXT, `push ebp;
  mov ebp,esp; sub esp,0x324` or `0x328`; VS2002 and VS2003 call
  `__security_error_handler(1, 0)` under an SEH frame; a fast-fail CRT opens
  with `__fastfail(2)`). The same bytes jumping anywhere else are walked like
  any code, so a look-alike whose jump reads a stack argument keeps it. That report is declared no-return and
  takes nothing on the stack, so the walk ends the path at the jump and the
  check states an empty extent.
  Walked, the report's unread Win32 calls and its record of the caller's flags
  and stack pointer left the check unstated, and the upstream test then took
  the caller's lowest local as a second argument wherever every path to the
  check had stored it: `sub_408947(cookie, h)` for the thread handle a
  `std::thread` launcher keeps there, once its `std::_Throw_Cpp_error` calls were
  known not to return. The bound a call site uses widens the extent to what the callee's returns pop (`ret 8` takes
  two slots whether or not both are read) and to what the caller removes in the
  run of instructions right after the call (`pop ecx`, `add esp,8`: a `__cdecl`
  cleanup covers the arguments pushed for that call). The run ends at the
  first pop into a callee-saved register: that is the epilogue, and a frame
  teardown after it is not a cleanup. Counting it went wrong whenever a later
  call in the run pops more than the scan takes it to (a virtual `__thiscall`,
  taken to pop only its return address), since the scan's stack pointer then
  sits low by those bytes and the teardown seems to lift it above the call. A
  pop right after a push is a move (`push 3; pop ebx`, MSVC `/O1`'s
  `mov ebx,3`), not the epilogue, and the run goes on past it. A move into
  FS memory ends the run as well
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepurge.rs
  (stores_through)`): `mov fs:[0],ecx` unlinks an MSVC SEH frame, and the
  `pop ecx` that follows it frees the frame's own slot (the `/GS` cookie or
  a local) before the callee-saved registers are restored. A pop into FS
  memory (Delphi's constructor epilogue, `pop dword ptr fs:[0]; add esp,0xc`)
  does not end it and still reads as a cleanup. A frame torn
  down with no callee-saved register restored first (`sub esp,0x10` and no
  pushes) still reads as a cleanup. Where the extent is
  stated, a stack trial starting at or past the bound (or past what the callee
  pops, if that is more) is no-use, and a trial within the touched extent
  skips the local-alias test, because the callee reads that slot whatever a
  pointer elsewhere in the caller may reach; a trial straddling the bound is
  left to the upstream test. No call takes an extent in a function that calls
  a stack-moving helper (`_chkstk`, `__SEH_prolog4`): the solver can only
  guess what such a call does to the stack pointer, so the trial offsets there
  are guesses too, and dropping a trial that carries a local's address would
  hide that the callee writes through it (the local then folds to a constant
  and the code reading it disappears). The first rule tells the pushes for an
  outer call from an inner call's: an argument pushed for a virtual call before
  an inner `this`-only method call is not the method's. The second keeps the
  flow-insensitive alias test from refusing every pushed argument of a function
  whose by-value struct copy (`sub esp,0x80; mov edi,esp; rep movsd`, one too
  large for chapter 03's `rep movs` expansion) keeps a bottom-of-frame pointer
  alive. Upstream marks the stack range of every
  argument a call takes as unmapped, so a store to that range that no call
  takes is dead; a call whose extent is not stated (an import, an indirect
  call, a callee framed by `__SEH_prolog4`) keeps the upstream test, and stores
  a refused call reads but does not take can drop where another call in the
  same function takes the same slots. That test takes a pushed value no other
  call holds, so a value the bound frees moves to it: correct where it is that
  call's argument (the outer virtual call above), a stray argument where it is
  a local of the caller (a pushed `/GS` cookie, a zero-initialised buffer)
  past what the call's callee pops or its caller removes. So a trial past the
  bound is still dropped unless a direct call in the same function whose
  callee states no extent but whose window is known (the most its reached
  returns pop, or the caller's cleanup after it) would take the same stored
  value, on some path through the INDIRECTs and MULTIEQUALs on it, from a slot
  past that window (`kuna_calleestackargs.rs (contested)`); then the trial is
  left to the upstream test, as with the option off. An indirect or import
  call has no window and never holds a trial back, so a stray store can still
  attach to one. An unread trailing parameter of a
  `__cdecl` callee whose cleanup the compiler deferred past a later call is
  dropped with an outer call's pushes, which is why this is an option. The call
  whose by-value argument the pointer builds still fails the trial on its first
  slot and takes nothing.
- **Arguments after a pushed address** (kuna, always on): in a 32-bit Windows
  function whose flow goes on at an address it pushed
  ([P2](02-lift-and-flow.md)), a stack trial that lies within what the callee
  reads or its returns pop is the call's argument, and neither the alias test
  nor `onlyOpUse` refuses it (`kuna_calleestackargs.rs (takes_own_push)`). A
  call through a pointer before it can leave the stack depth a guess, and the
  code after the block then restores its registers from the argument's slot,
  which reads as a second use of the pushed value. A word that a call in between
  took keeps both tests, and so do the slots above it (`taken_before`): its callee
  pops or declares it, or pops others and was given this one with them. Where a
  callee pops one of two pushed words, the solver gives the call both or none, and
  the next call's slot is the one already taken.
- **Jump-target register** (kuna, `tailcalljump on`): a tail call that flow
  recovered from a veneer's computed jump (chapter 02) records the register the
  jump read its target from (`fspec.rs (FuncCallSpecs::carries_jump_target)`).
  A register trial overlapping it is no-use: at the call it holds the callee's
  own address, so `ldr r1,=f; bx r1` never prints `f(a0,f)`.
- **Ancestor analysis** (`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
  (AncestorRealistic, Funcdata::ancestor_op_use)`): the trial is *active* only
  if the value reaching the call has a realistic def chain (not an INDIRECT
  fabrication, not uninitialized junk) **and** the Varnode's only role (within
  a recursion budget, `trim_recurse_max`, default 5 —
  `decompiler/crates/kuna-decomp/src/infra/architecture.rs
  (reset_defaults_internal)`) is feeding this call. A read by *another* call
  is admitted when that call provably takes the same value as the same
  parameter (`funcdata_varnode.rs (Funcdata::check_call_double_use)` — same
  direct target, or same function-pointer Varnode for CALLINDs; (kuna) two
  *sibling* CALLINDs through distinct function pointers are also admitted
  when the matched trial addresses agree, replacing an upstream
  restart-driven recovery whose override path is not ported — a documented,
  datatest-neutral divergence in that function's comments). Register trials
  that fail realism but are function inputs stay *inactive* (maybe a
  pass-through parameter); everything else is no-use.

  "Only role" is judged by `funcdata_varnode.rs (Funcdata::only_op_use)`, which
  walks every descendant of the value and classifies each use. A branch, a LOAD,
  a STORE, a non-matching call or a persistent output all mean *not exclusively
  a parameter*, and the trial goes inactive — permanently, because
  `mark_inactive` also sets CHECKED, so no later pass re-scores it and the
  argument's producer is reaped.

  (kuna) The ancestor recursion is upstream's: it tries every input of every
  MULTIEQUAL it passes, and only the MULTIEQUALs on the current path are
  marked, so it walks paths, not Varnodes. Through phis that join hundreds of
  edges it can walk millions of paths for one trial, with an `only_op_use`
  walk at the top of each. In CPython 3.11's `_PyEval_EvalFrameDefault`, each
  of a few stack trials walked 14-16 million paths and took 12-35 s, and
  `ActionActiveParam` was still running after 35 minutes. One call to
  `ancestor_op_use` now keeps a memo of the steps that found no use
  (`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
  (AncestorMemo)`). A step's key is the Varnode plus the offset and flags it
  is reached with. With the answer, the memo records which marked MULTIEQUALs
  above the step cut off a path below it, and the level, if any path ended at
  the level bound. A later step with the same key reuses the "no" while every
  recorded MULTIEQUAL is still marked, at a level no higher than the recorded
  one, or at any level when none was recorded (no path reached the bound, so a
  higher level walks the same paths). Each path that step could walk is then
  one the first step walked, or the start of one, so the first step found no
  use on it and also set the same trial flags (`rem_formed`).
  At the last level an unmarked MULTIEQUAL has no use above it. Its
  first present input proves the level bound was reached, since each input
  would stop before touching a mark or trial flag. A MULTIEQUAL with no
  inputs leaves the answer unbounded. An existing mark still cuts the walk
  before this check.
  On revisiting a MULTIEQUAL with at least 32 inputs, the memo can
  remember each input's slot for this offset and set of flags. A slot
  identifies the current answer, so the walk checks the level and the
  marked operations again on every visit. This index covers at most
  65,536 input slots per trial. Further merges look up each key directly.
  A "yes" ends the call, so it is never stored. A step with no MULTIEQUAL above
  it is reached by one path only, so it skips the memo. The answers, and so the
  output, are the same as the walk over every path. On the CPython function,
  13 passes now take 15 s in all.

  *(kuna decompile-all watchdog)* Every `ancestor_op_use` step and every step
  of an `only_op_use` walk also probes the drive's budget through
  `decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (budget_probe)`;
  once it is spent the walks answer *not a parameter* at once, and
  `check_input_trial_use` asks the clock before each trial, so it stops at the
  next one and names `action activeparam` as the budget's site. The drive then
  reports the budget and prints nothing of the cut-off scoring. Without a
  budget no probe answers spent.

  (kuna) A system call that `syscallregs` rewrote
  (`decompiler/crates/kuna-decomp/src/p2_lift/kuna_syscallregs.rs
  (reads_as_argument)`) is treated as a call site, not as an op the value flows
  through. The walk does not follow it to its output, because that output is the
  kernel's result. When the trial is a RETURN's, a value the system call reads as
  an argument is not exclusively a return value: the kernel preserves its
  argument registers, so after `svc; mov r0,#7` the argument still in `r1`
  reaches the RETURN, and the pair rule would join it. When the trial is
  another call's, the system call's read does not count against it, so an
  argument kept in `r1` across the `svc` stays the next call's second argument.
  The cost is a function that really returns, as the high half of a 64-bit
  value, a register it also handed to the kernel: that half is dropped.

  (kuna) Upstream marks every register trial *likely killed by call*, so a
  register value that reaches the call through an earlier call's INDIRECT fails
  realism: by the convention, nothing in a register survives a call. gcc's
  interprocedural register allocation breaks that for a leaf it compiled
  alongside the caller: it sets `esi` to 0 once and passes it to two calls of
  `reg`, which reads `rsi` and never writes it. Such a value passes the earlier
  call when two decoded bodies agree
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepreserves.rs
  (preserved_for_reader)`): the earlier callee proves it never writes the
  register, under the same evidence and gate that narrow a killed-by-call effect
  in heritage (chapter 03), and the callee of the call being scored reads the
  register on entry before writing it (`kuna_calleedeadarg.rs
  (CalleeEntryDead::proves_input)`). The second half keeps a stale register off
  a call that does not take it: a helper that stores through `rdi` and returns
  leaves `rsi` alone as well, and the value left there for an earlier call is
  not an argument of the next one. Only direct calls on both sides qualify, and
  the RETURN reader of return recovery is unchanged.

  (kuna) That gate declined most of the shape gcc actually emits, and the later
  call lost the argument and every one after it (bash `sh_xfree();` after
  `set_posix_options(p)`, iproute2 `strxf_xfrmproto()` after
  `xfrm_xfrmproto_is_ro(id->proto)`), while the earlier call printed the
  register as one more argument of its own. A second reading of the same two
  bodies now also lets the value through
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_argkeep.rs (leaves_alone)`,
  `kuna_argkeep.rs (reader_reads)`). The earlier callee never writes the
  register: a leaf whose one-body walk completed and did work no stub does (at
  least two instructions, and a store or a write of a register other than the
  stack pointer and the program counter, so a leaf that only computes counts),
  or, for a callee that calls others, its call tree, read as the return-storage
  proof of chapter 03 reads one, every body of it complete, none writing a byte
  of the register and each doing such work. The later callee reads the register:
  its entry walk reads the low byte before writing it, by an op that consumes the
  value and not by a store (a variadic callee's register save stores every
  argument register for its `va_list`, and a push the walk could not follow is
  counted as a read only by the absence claims), or, reading nothing of it
  itself, it hands it unwritten to a direct call whose target takes it on the
  terms `passthrough` reads a forwarder by. That read may come from a walk the
  probe abandoned (bash `sh_xfree` tests `rdi` and then tail-jumps into the
  allocator, past the budget): the walk follows each path from the entry with
  the bytes that path has written, and a read of a byte not written on its own
  path is a read of the caller's value on a path the callee really takes. The
  "prefix" is exactly the set of instructions the walk decoded before it gave
  up, and the reads it recorded are kept (`kuna_calleedeadarg.rs
  (CalleeEntryDead::prefix_reads_low_byte)`); a path the walk never reached can
  only add reads, so it cannot contradict one. A walk that met an undecodable
  instruction keeps nothing.

  (kuna) Where both bodies speak for a value, the other call that uses it does
  not count against it in `checkCallDoubleUse`
  (`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
  (check_call_double_use)`, via `kuna_argkeep.rs (carried)`): `f(x); g(x)`
  with `x` loaded once is a value both callees read, and upstream gives it only
  to the call scored first. Only the second reading answers there and below,
  not the shipped one, whose read counts a store. After a call's trials are
  scored, the registers at the end of its list that its callee never takes go
  (`kuna_argkeep.rs (release_carried)`): its own complete walk, or that walk
  with each direct call it hands the register to answered by the callee's body
  in turn, reads no byte of it before writing it and leaves for no code it did
  not read with the register unwritten. They go when the value is carried to a
  later call that reads it and that call has a value for every argument register
  before it, so that its list reaches the register (`sub_2dab0(a2,a1,v1,v4,"...")`
  printed the register the next call took), or when the call's own list is one
  this reading extended past
  where it ended before: a list that was cut at a register lost across an
  earlier call ends there no more, and the register after its last argument may
  hold what gcc keeps across the call for itself (`mov %eax,%ecx; call take3;
  add %ecx,%eax`). Registers go from the end only, so no argument moves.

  (kuna) The MIPS `a3` / PowerPC `cr0` error flag that `syscallregs` defines
  after a system call with `syscall_error()` (chapter 02) is the kernel's write,
  so `AncestorRealistic` treats it like a register value carried through a call:
  a killed-by-call trial whose value is the flag fails
  (`funcdata_varnode.rs (AncestorRealistic::enter_node)`, via
  `kuna_syscallregs.rs (is_error_flag)`). Without this, gcc's `if (a3) return
  fail(v0) * 3;` handed `fail` a fourth argument `syscall_error()`, the flag
  still in `a3` at the call. A value the function writes to `a3` itself after
  the system call stays an argument.

  The blanket STORE rejection exists to stop a value the caller writes to its
  own frame before a call from being mistaken for an argument. It also rejects
  the mirror-image idiom. On x86-64 SysV **no** xmm register is callee-saved, so
  a floating-point value that is both an argument and live across the call has
  to be spilled by the caller — and that spill is a second descendant of exactly
  the Varnode the trial is scoring. The argument is then dropped, and the
  producer with it. (kuna) `spillargtrial` (default `sibling`, described below,
  `decompiler/crates/kuna-decomp/src/p4_calls/kuna_spillargtrial.rs`) can narrow
  the STORE arm: at `reload` a store stops rejecting when it writes the walked
  Varnode's own value — operand 2, never the pointer — into a caller-frame slot
  *and* a later LOAD reads that slot back at the same width, which is a genuine
  caller-save spill/reload pair; at `spill` the reload requirement is dropped and
  any caller-frame store of the value is tolerated.

  Two constraints shape how the frame slot is recognised. `ActionActiveParam`
  runs before `ActionStackPtrFlow`, so `RuleStoreVarnode` has not yet folded the
  frame STORE into a direct stack-space write and the pointer is still the raw
  `INT_ADD(<stack pointer register>, #const)`; and a caller-save reload by
  construction straddles the call, which re-defines the stack pointer, so the
  reload's constant is not directly comparable to the store's. The search
  therefore walks *forward* from the store's own base Varnode over the
  value-preserving and constant-displacing ops (INDIRECT, COPY, INT_ADD,
  INT_SUB), carrying the running offset delta; a pointer whose delta equals the
  store's offset addresses the same slot. MULTIEQUAL is not followed, since a
  phi's other arm may carry a different frame. Frame-pointer aliases are resolved
  backwards through at most 64 same-width copies and constant additions or
  subtractions to a particular SP value. Both walks wrap offsets at pointer width,
  so a 32-bit subtraction and an addition of its two's-complement displacement
  identify the same slot. Unknown bases, width changes, and phi merges are declined.

  Both levels are a deliberate **divergence from upstream**, not a port repair:
  `only_op_use` is faithful to `funcdata_varnode.cc:1891`, and relaxing its
  STORE arm admits non-arguments. A value the callee does not take, kept in a
  caller-saved register across the call, is saved and restored by the same
  instructions as an argument that is. The failure mode is a *spurious trailing
  argument*, which no gate observes — the datatest corpus is prototype-declared
  and GED scores topology, not arity — which is why neither level is the
  default and why `reload` is the recommended level over `spill`: on a clang
  `-O2` inlined 64-byte `memcpy`, the four `movaps` stores that fill the local
  buffer are never read back, so `reload` declines them while `spill` turns them
  into four invented leading arguments.

  At the default `sibling` every STORE still rejects, and the other calls through
  the same pointer decide
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_siblingspill.rs (note, capture, extend_pending)`).
  zlib's `inflateBack` calls its input callback at fifteen places as
  `in(in_desc, &next)`. gcc `-O2` keeps `&next` in `rsi` through three of the
  loops and saves the register around the call there
  (`mov [rsp+0x88],rsi; mov rdi,r12; call rax; ... mov rsi,[rsp+0x88]`), so those
  three calls printed `in(in_desc)`. A register trial of a `CALLIND` that
  `only_op_use` refuses is scored once more with stores of the value itself into
  the caller's frame left out, and marked when it then passes. It stays inactive,
  so nothing changes for the other calls being scored. Once every list in the
  pass is final, the lists of the calls through the same pointer are compared. A
  call with a shorter list and no marked trial, or with a different list, is a
  disagreement and nothing is added. Otherwise a short call whose missing
  registers are all marked takes them in order, up to the first that nothing ties
  to this call. Two things tie it: the register holds
  the value a call with the full list passes in it, or the caller stores the value
  after the last call before this one and loads the slot again on a way on from
  here (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_heldvalue.rs (Held, saved_around)`).
  A frame store elsewhere is not enough: clang `-O0` stores each assignment to a
  local, and the register it used is still marked at the next call. A register
  that holds the call's own target is never taken; gcc saves the target of
  `jmp rcx` around an earlier call in the register of the fourth argument.

  A leading run does not show that the short call is wrong: for
  `log(ctx,"start"); log(ctx,"%d",x)` both lists are right. Neither tie settles it
  there: `x` can still be in its register, and a compiler saves any local it needs
  after a call the way it saves an argument, so a save and restore says nothing
  about the callee. Past the first argument a register is therefore taken only when
  the pointer cannot be variadic. x86-64 System V callers set `al` for a variadic
  callee, so there the calls say which it is. No other convention marks the call,
  and nothing is taken. A missing first argument needs only one of the two ties,
  since every variadic function has one. What stays undecidable is a pointer cast
  to function types of different arity: with
  `((int (*)(int,int))f)(1,a); ((int (*)(int,int,int))f)(2,a,b)` the first call can
  gain a local that is saved in the register of the third argument.

  The same step runs at `reload` and `spill`, after the trials those levels accept
  by themselves.

  A pointer counts as the same when copies, the INDIRECTs calls leave and
  merges lead both targets back to one value; two LOADs through one address do
  not count, because the memory can hold another function each time. A pointer in
  read-only memory does not either: a Control Flow Guard build makes every
  indirect call through one, `__guard_dispatch_icall_fptr`, whose function jumps
  to the real target in `rax`, so those calls share no prototype. When every
  call through the pointer lost the register, no call speaks for it and the
  argument stays lost: a clang `-O2` build of the same function stores the length
  it passes to the output callback in `rdx` into the state record first, at every
  call.

  The descendant walk follows the value through arbitrary arithmetic, which is
  right for anything that can carry it and wrong for the one shape that cannot:
  a self-cancelling operation. `xor esi,esi` is how x86 clears a register, and
  after heritage it is `INT_XOR(SUBPIECE(rsi,0), SUBPIECE(rsi,0))` — a live
  descendant of whatever `rsi` last held. Inside a loop that puts a *fake*
  competing use on every call: the value passed at the bottom of the body
  reaches the next iteration's clear through the killed-by-call INDIRECT and the
  loop-head MULTIEQUAL, and from there the call that follows the clear, whose
  own trial for that register is active. `check_call_double_use` then rejects,
  both of the bottom call's arguments go inactive, and it renders `f()` while
  the two instructions before it plainly load its argument registers.

  (kuna) The self-cancelling-operand test
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_zeroidiomuse.rs`, always
  on) skips such an op entirely — neither a rejection nor a step the walk continues through —
  when it is an `INT_XOR` or `INT_SUB` whose two operands are the same value.
  `INT_XOR(v,v)` is `0` whatever `v` is, so nothing downstream of it can observe
  the value being scored and the use it would veto on does not exist. Sameness
  has to be judged structurally rather than by Varnode identity: the two
  operands are still two distinct `SUBPIECE` Varnodes at this point in the
  schedule, because the common-subexpression elimination that would merge them
  (and let the constant fold fire) runs after `ActionActiveParam`. The test
  accepts identical Varnodes, equal constants, or the same pure reshaping op —
  `COPY`, `SUBPIECE`, `PIECE`, `INT_ZEXT`, `INT_SEXT` — over operands that are
  themselves the same value, to a depth of two. `INT_AND` and `INT_OR` are
  deliberately not in the set: `v & v` is `v`, so the value does survive them.
  The rule is one-directional, promoting no trial by itself and admitting no
  storage the upstream walk would not have admitted.

  The LOAD/STORE rejection asks the right question of the wrong set of ops. It
  is asking whether the value is used for something other than this call *on the
  execution that reaches this call*, and the walk has no notion of execution at
  all: it counts every descendant anywhere in the function. A container `append`
  compiled with the one-element fast path inlined and the grow path left as a
  call sets both of the call's arguments up **before** the capacity test,
  because both arms need them, and the fast path then dereferences exactly those
  Varnodes — `mov rdx,[rbx+8]; lea r8,[rsi+rdi]; cmp rdx,[rbx+0x10]; jz slow`,
  then `movzx eax,[r8]; mov [rdx],al` on one arm and `call append_slow` on the
  other. Both trials sink, and `append_slow(container, end, src)` renders
  `append_slow(container)` — the callee's own recovery having meanwhile settled
  on three parameters.

  (kuna) The mutually-exclusive-path test
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_exclusivearguse.rs`, always on) skips a
  `CPUI_LOAD`/`CPUI_STORE` descendant when the matched op is a `CALL`/`CALLIND`,
  the walked Varnode is the **address** operand of the access rather than the
  stored datum, the walked Varnode is **defined in a block that both the
  access's block and the call's block are immediate successors of**, and the
  access and the call sit in distinct basic blocks with neither reachable from
  the other. The reachability test is the whole soundness
  of the rule: an execution path is one walk from the entry block, so a path
  holding both blocks would make the later one reachable from the earlier, and
  mutual unreachability therefore means no path holds both. It is conservative
  around loops for the same reason — two arms of an `if` inside a loop body do
  reach each other through the back edge, so the rule declines them.

  The definition test is what keeps the rule from inventing arguments, and it was
  written against a measured false positive rather than out of caution. Without
  it a register the compiler picked as a long-lived scratch copy qualifies:
  `phantomgate.exe`'s `random_device` constructor opens `mov r8,rcx` and then
  dereferences `r8` on the arms that succeed, so every `throw` call on an arm
  that fails gained a third argument the disassembly does not pass. The witness
  shape is the opposite of that — the pointers are computed in the two
  instructions before the test — and requiring the definition to sit in the very
  block that branches says exactly that: the value was set up *for* this branch,
  not merely still live when it was taken. A function input, which has no
  defining op at all, is declined for the same reason.

  The remaining restrictions keep it disjoint from its neighbours rather than
  merely narrow. The address-operand test hands the `STORE` value slot to
  `spillargtrial` and takes only the pointer slot, so the two options never
  decide the same descendant. The `CALL` match restricts it to caller-side input
  trials, leaving the function's own output trial to the no-return tolerance. And
  `BRANCH`/`CBRANCH`/`BRANCHIND` keep the upstream rejection outright: the
  `calleearity` family below was built for a `CBRANCH` use in a block that
  *dominates* the call (`test rcx,rcx; jz; call`), and a dominating block always
  co-executes with the call, so relaxing that shape is the fabrication the
  family's own design notes warn against.

  (kuna) The mutually-exclusive call/return test
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_exclusivecallret.rs (applies, skips_use)`,
  always on) applies the same mutual-exclusion argument to a call and a return. GCC
  compiles `return a(x) ? b(x) : x` with a tail call to `b`, so on e500 the same
  scalar is the tail call's argument on one arm and the function's return on the
  other. Each use vetoes the other's trial although no execution reaches both,
  and the function was recovered `void`. The rule skips a `CALL`/`CALLIND`
  descendant while scoring a `RETURN` trial, and a `RETURN` descendant while
  scoring a call's input trial, when the two ops sit in distinct blocks, neither
  reaches the other (the bounded walk above, which declines once its bound is
  exceeded), the `RETURN` is a normal return and the use reads the value as data
  rather than as a call target or return address. An input trial also requires
  the value to be produced in a block that both uses follow through
  single-entry, single-exit chains, so it was prepared for the branch; this
  admits a split epilogue between the branch and the return. Co-executing uses
  and loop-connected arms keep ordinary scoring. The register alone cannot show
  whether a call on the other arm reads the value. When the compiler sets the
  returned value before the branch, a call that takes no arguments gains that
  value as an argument, such as a stack-protector failure call after the result
  is computed; the generic PowerPC decoder renders these calls the same way.
  The rule is limited to the
  narrow scalar shape `calloverlap auto` recovers (chapter 03): a four-byte
  trial in the low word of a named eight-byte register on a truncated 32-bit
  address target, such as an e500 GPR. Whether a trial has that shape does not
  depend on the use being scored, so it is decided once per walk.

  (kuna) The shared-push rule
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_sharedpush.rs (declared_arm_shares)`,
  always on) covers a stack argument that MSVC pushes once above a branch because
  both arms need it: `push 0x14; jz L; call [malloc]; jmp M; L: call _emalloc;
  M: pop ecx`. Both calls are entered with the same stack pointer and read the
  same slot, so both receive `0x14`. `check_call_double_use` refuses a trial whose
  value another call reads unless that call's own trial is still open, and a call
  with a declared parameter list has no trial, so the declared call always kept
  the push and the other printed `_emalloc()`. The refusal exists for the stale
  slot: a `__cdecl` argument the caller has not popped is still on the stack when a
  later call runs, and that call must not take it. That is a question of order,
  and the rule accepts the declared call's read when order cannot arise. The
  trial is a stack trial read as the slot's own Varnode, which the declared call
  reads directly or through the copy it makes for its parameter, so no write of
  the slot comes between. The declared call has a parameter at the trial's
  call-relative address and size, and both calls sit at the same stack offset, so
  the push is an argument the declared callee takes, at the same position as the
  other callee is entered with it; a push that sits deeper in one call's area than
  in the other's does not qualify. That parameter is evidence only where the callee
  can take a stack argument at the slot. Every x86-32 convention passes the leading
  parameters in registers (`regparm` in `EAX`, `EDX`, `ECX`; `__fastcall` in `ECX`,
  `EDX`; `__thiscall` in `ECX`), so when the declared list places every parameter on
  the stack while the direct callee's own entry reads `r` of `EAX`, `ECX` and `EDX`
  before writing them (the straight-line walk of `kuna_calleereginputs`, x86-32
  Windows), its stack arguments are at most the declared parameters after the first
  `r`, and a slot above them is not one. GCC passes a static function's arguments in
  registers while its debug information lists them as ordinary parameters: wine's
  `MSVCRT_longjmp` calls `msvcrt_local_unwind2` (frame, trylevel and ebp in `EAX`,
  `EDX`, `ECX`) on one arm, after `push edx; push edx` re-reserves the outgoing area,
  and an indirect `__stdcall` call on the other arm read the padding slot the
  declared list put the second parameter on, printing
  `(*jmp->UnwindFunc)(jmp,frame)`. A MinGW `__thiscall` member declared from its
  mangled name with `this` on the stack reads only `ECX`, so its one real stack
  argument still qualifies, and the virtual call GCC's speculative devirtualization
  leaves on the other arm keeps it. The declared call's own line still reads the
  slots its declared list names. The slot is written by an operation that is not a
  `MULTIEQUAL` or an `INDIRECT`, which is the push; the push and the two calls sit
  in three distinct blocks, and neither call's block reaches the other's without
  passing through the push's block. A path that avoids the push's block would run
  the second call on the slot the first one already consumed. A path through it
  pushes the value again, so two arms inside a loop body that loop back through
  the push still qualify. Every other call reading the slot, a copy of it, or its
  continuation through a merge or a call, must also sit apart from the scored
  call in that sense: when two calls on one arm read the slot, the stack cannot
  show which of them the push was for. A control-flow guard check runs on the slot
  before the guarded call and takes its target in `ECX`, so it must not be handed
  the argument. Two undeclared calls on exclusive arms keep upstream's
  first-scored-wins answer: neither states its arity, so the push may be a later
  call's deeper argument. The rule does not read the undeclared callee's own
  arity. A compiler hoists a push above a branch only when both arms begin with
  it, so on this shape the push is that callee's argument, the same inference
  that prints `f(0x14)` for a lone `push 0x14; call f`. Hand-written code that
  pushes for one arm only, or a wrong declared parameter list on the other arm,
  hands the undeclared call a stray argument just as a lone push would. A push
  one arm keeps for a later call's deeper argument (`if (c) free(p); else
  k(h(), p);`) leaves `k` reading the slot on `h`'s arm, so `h` gains nothing.

  (kuna) The frame-reload rule
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_reloadarg.rs (note, recheck)`,
  always on) judges a register reloaded from the caller's own frame again once the frame is
  heritaged. Register trials are scored on `ActionActiveParam`'s first pass,
  before `ActionStackPtrFlow` and the stack heritage, and a checked trial is
  never scored again. At that point a value popped off the stack is a raw
  `LOAD [rsp]`, and the ancestor walk takes any LOAD as solid movement. clang
  `-O2` aligns the stack around a single call with `push %rax` and takes the
  slot back with `pop %rcx` before a variadic tail call, so `rcx` was active and
  `fillinMap` filled `rdx` in beneath it: `pr("%d",v1,v3,v2)` for a call that
  passes one value. The walk records the LOADs it stopped at as solid. When the
  trial goes active and one of them reads through the stack pointer
  (`kuna_spillargtrial.rs (frame_slot)`), the trial is flagged and its call asks
  for a final check.

  When the call is finalized, before `fillinMap`, each flagged value is traced
  back through COPY, SUBPIECE and PIECE, and through a call's INDIRECT on a stack
  slot that the alias checker says no pointer reaches. The value is junk only
  when every leaf is a register input that the function's own prototype kills
  across calls and cannot take as a parameter. Under SysV that is `rax`, `r10`
  and `r11`. A callee-saved input is a real value: `__builtin_frame_address(1)`
  reads the caller's saved `rbp` (AArch64 `x29`) from the frame the same way.
  So is a parameter, a stack input such as an incoming stack argument, a computed
  value, a merge, an indirect store, a slot reached through a pointer, and a LOAD
  the heritage left in place. Any of these ends the trace and keeps the first
  verdict.

  Junk trials are dropped (no-use) only from the top of the call's order in the
  callee model (`possible_input_param_with_slot`). The walk stops at the first
  active trial that is not junk. The order matters because `fillinMap` cuts every
  trial above a definitely-unused one. A junk `rdx` below a real `rcx`
  (`mov $10,%ecx; pop %rdx; jmp q`) therefore stays the hole the ABI fills, and
  dropping it would have taken the real argument with it. A trial that the
  call's resolved format string names is kept. A Go image
  (`Architecture::source_lang`, the loader's language verdict with any
  `option sourcelang` force applied) is left alone, because Go passes arguments
  in registers the cspec calls scratch. `off` restores the first-pass verdict.

- (kuna) **A stated parameter the caller hands on whole is passed whole**
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_wholeinputarg.rs (widen)`,
  always on). When an 8-byte incoming register also has a 4-byte reader, such as
  the `w0` of a stated `unsigned int` return on AArch64, heritage splits it, and
  a call's trial there covers only the low piece, read as heritage's own
  `SUBPIECE(x0(i),0)`. An input at the call slot fails the realistic-ancestor
  test, but that read is an op and passes it, and a piece the test refuses is
  still filled in by `fillinMap` when a later argument is active. Either way the
  callee was handed the caller's pointer cut to the return width: a PLT veneer
  stated as `unsigned sample(struct Item *p)` printed `(*dat_20000)((int)p)`, as
  did the stubs kuna's built-in libc prototypes state (`open`, `__snprintf_chk`)
  and `int f(char *p, void *fp)` tail-calling `fp`, on AArch64, PowerPC64 and
  RISC-V64. Once `fillinMap` has mapped a non-variadic call's trials, and before
  its inputs are built, a used trial whose value is that low piece of an unwritten
  input is widened to the input when the caller's locked prototype states a
  pointer, an integer or a word of stated size alone (`undefined8`) in exactly
  that register, the register is exactly the general-purpose entry the trial was
  mapped to, the piece is that entry's
  least significant part, no other trial overlaps it, and the callee's own
  recovered prototype (`protoorder`) states no narrower parameter there. The call
  then passes `p`. A stated struct passed in the register keeps its field
  (`fp(s.a)`), and a call to `int g(int)`, recovered before its caller, keeps
  `g((int)n)`. A zero or sign extension the code performs before the call
  (`mov w0,w0`, `sxtw x0,w0`) writes the register, so its value is no piece of
  the input and is passed as it was. Which trials are arguments is unchanged:
  with an 8-byte return nothing is split and the forwarded pointer stays no
  argument, as above. A variadic call keeps the width its format gave (x86-64
  `__printf_chk(1,"%*lu ",w,n)` passes the `int` width in `edx` while the
  function writes all of `rdx` elsewhere), a recovered or 32-bit parameter keeps
  its piece, and float entries and stack slots are not widened. A word stated by
  its size alone reaches this step whole because sub-variable flow leaves a
  stated input at its stated size (see its refusals in the simplification
  chapter), as it does a typed one.
  The rule names no target. In x86-64 C code the return register `rax` is not
  an argument register, so a narrow return splits nothing a call reads, but a
  32-bit read of an incoming `rdi` or `rsi` (`cmp edi,5`) splits it the same
  way and `fillinMap` fills the piece below a later argument (`ext(n,7)` printed
  `ext((int)n,7)`); Go's register ABI passes its first argument in `rax`. The
  widened value is what the register holds at the call; the cut width came from
  an unrelated read in the caller, not from the callee. A callee nothing
  describes that takes an `int` gets the same untouched register on AArch64 and
  x86-64, so `ext_i2((int)n,7)` now prints `ext_i2(n,7)`, as AArch64 already
  printed it when the caller returned a `long`. PowerPC64 and RISC-V64 callers
  extend an `int` argument themselves, so there the call writes the register
  and keeps `ext_i2((long)(int)n,7)`.

- (kuna) **A register read in part and handed on is passed whole**
  (`kuna_wholeinputarg.rs (widen_to_callee)`, always on). A caller that only reads `si`
  and calls a function recovered to read `esi` passed `(unsigned short)a1`. Once the
  argument lists are final, such an argument takes the width of the callee's parameter,
  and so does the caller's own parameter (`kuna-cli/tests/handed_on_register_cli.rs`).
  Where another part of the register is read as well, the call takes the low part of the
  whole register, also where heritage already cut off the low byte or two. Only the register of the argument itself is
  widened: `f(p,(unsigned char)a0)` reads `r0` for the parameter in `r1`.
  A comparison of the low part, `(short)x == 0`,
  puts no 0 in the call (`callee_reads_more`, `kuna-cli/tests/tested_part_cli.rs`).

- **Callee-body evidence** (kuna, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleedeadarg.rs`):
  every test above reasons on the *caller's* side of the call, and on that side
  a live argument register at an unprototyped callee is exactly what a real
  argument looks like. Where the return register and the first argument register
  coincide — `x0` on AArch64, `r0` on ARM — the previous call's result is
  therefore recovered as the next call's argument, and the same output that
  declares `int f(void);` calls `f(v3);`. That does not recompile, and it leaves
  the reader unable to tell whether the callee consumes the value.

  The callee-body probe (always on) supplies the one piece of evidence the caller
  does not have: the callee's own body. Before the ancestor analysis runs, a
  bounded decode starting at the callee's entry answers, per register range,
  whether the callee **overwrites** those bytes on every path before ever
  reading them. Each path carries the register bytes already written on it; a
  read of a byte not in that set vetoes the range for the whole callee. Every
  path *ends* somewhere — at a `RETURN`, at a nested call, at a `CALLOTHER` with
  no output or a system call's, at an unresolved `BRANCHIND`, at a
  `LOAD`/`STORE` naming the register space, or at an undecodable instruction —
  and the range must already be written when it does, because past that point
  the walk is not reading the code that runs. A `CALLOTHER` that computes a
  value runs no other code, so the walk reads through it: AArch64's fixed-point
  `scvtf s1, s1, #8` is one, and libtiff `TIFFCIELab16ToXYZ` stores through the
  `x4` and `x6` it is handed only after it, so its wrapper `TIFFCIELabToXYZ`
  handed on `x5` alone and the call refused it (`kuna_calleedeadarg.rs`,
  `step_instruction`). That is
  what lets a body which overwrites `x0` and *then* calls `printf` still prove
  `x0` dead, while a body whose first act is a call proves nothing. A walk that
  records *no* terminator at all proves nothing either, and that case has to be
  named separately because the "written before every terminator" test is a
  conjunction and holds vacuously over an empty list — for every register at
  once. It arises whenever every path closes back onto an address the walk has
  already visited: a body that is one endless loop. An import's address slot
  (a PE IAT entry, an ELF GOT or Mach-O bind slot the loaders paint
  `externref`) is the callee of a call bound through it, but it holds the
  loader's pointer, so it is never decoded: its probe proves nothing, like a
  body that does not decode
  (`decompiler/crates/kuna-decomp/src/infra/architecture.rs (Architecture::kuna_is_import_slot)`).
  Decoded, an x64 IAT entry still holding its hint/name RVA reads argument
  registers (RVA `0x2120` is `and [rcx],ah`), which `passthrough` made a
  parameter of the import's `jmp [slot]` thunk and an argument at each
  `call [slot]`: `void terminate(unsigned long long a0)` and `terminate(0)`.
  The return-write, callee-memory, wide-return and `swiftself` probes skip
  the slot the same way. An
  instruction whose p-code branches inside itself is scored against the set it
  was entered with and those of its writes none of its branches may skip, so a
  conditionally-executed write cannot hide a later read and AArch64's `sdiv`,
  which skips only the division by zero, still writes its result
  (`kuna_calleedeadarg.rs (skip_end)`). ARM's conditional execution, a Thumb IT
  block and x86's `cmov` branch to the next instruction instead (`CBRANCH
  inst_next`, then the write), and the path that takes that branch starts from
  the registers written before it, so the write counts only on the path that
  runs it (`kuna_calleedeadarg.rs (step_instruction)`). `int pick(int a, int b,
  int c) { if (c > 3) a = b; return a; }` (`movgt r0,r1`) reads `a` on the path
  that skips the move, and gcc -O2's `free_one_of(p, q, c)` (`test
  %edx,%edx; cmovne %rsi,%rdi; movsbl (%rdi),%eax`) reads `p`: a caller that
  holds an earlier call's result there keeps it as the first argument, where
  the walk once credited the write on both paths, proved the register dead and
  dropped it, and a use-after-free test's call lost all three arguments. With
  `armfloatargs` on, a VFP range that some path writes that way before any
  instruction that always runs is not proven dead firmly either. Each side of
  a conditional branch also knows the condition from there on, as the values of
  the one-byte flags it was computed from that it allows, until one of them is
  written, and only where the instruction has not rewritten one since the
  condition read it: SPARC's `be` tests the flags its delay-slot `cmp` replaces
  (fixture `callargs_delayslot_sparc64`)
  (`kuna_calleedeadarg/flagpaths.rs (FlagPath)`): Thumb's `ite ne; movne r3,#1;
  moveq r3,#0` always writes `r3`, and no path skips both moves (jansson armhf's
  `json_real_set(json, value)`, whose call lost its `json_t *` to an `r3` the
  callee never reads; fixture `callargs_ite_arm`). A write an instruction makes
  before its own first branch does count: `mrs r0,IPSR` clears `r0` and then
  ors the mode into it (fixture `callargs_mrs_arm`). A register filled piece by
  piece is written, not read, where the pieces after the first replace all it
  kept before anything reads that
  (`kuna_calleedeadarg/bitinsert.rs (fills)`): gcc -O0 returns box2d's `b2Vec2`
  with `bfxil x0,x1,#0,#32; bfi x0,x1,#32,#32`, and every call of `b2Sub` took
  the pointer its caller had left in `x0` (fixture
  `callargs_replacedreg_aarch64`). A walk that runs out of budget reading
  through a `CALLOTHER` that computes a value is made again ending there
  (`probe_walk`), since box2d's `b2UpdateBodyMassData` is complete only so. One
  that meets an undecodable instruction is made again without the flag values,
  whose answer stands where that walk meets none.
  AArch64's `csel` branches inside itself, and was scored against the set it was entered
  with all along. With `armfloatargs` on, the paths that
  skip a conditional return are also walked, separately, for that option's leaf
  rule alone; no answer described here reads them. A proven-dead register trial
  is scored `no-use` like any other definitely-unused trial, unless the callee's
  own `protoorder` statement names the register, and does not name it only as
  part of a variadic save area: a call binds its arguments by
  slot, so leaving that one out would refuse every argument behind it. libtiff
  arm64 `_TIFFfreeExt(tif, p)` is `mov x0,x1; b _TIFFfree`, and
  `TIFFGetConfiguredCODECs` passes NULL as `tif` in the `x0` its failed
  `_TIFFreallocExt` returned; the call keeps it, `_TIFFfreeExt(0,v7)`, where it
  once refused the `x1` behind it (`kuna_calleedeadarg.rs
  (trial_is_dead_in_callee)`). Without a statement the same holds for a register
  in front of one of its file the callee reads (`registers_behind`), since no
  trial behind an unused one is an argument: mujs's `jsV_numbertostring(J, buf,
  f)` never reads `J`, and with `protoorder off` its calls lost `buf` (fixture
  `callargs_unreadlead_aarch64`).

  The same walk records a second, narrower fact for `argclobber` to read: for
  each terminator that leaves the callee, what was written on the way to it, and
  where it leaves for — a target the walk could not **name** (an indirect call or
  tail call, a `CALLOTHER`, an indexed register-file access, an undecodable
  instruction), or a named one, kept with its entry address. Naming a target is
  not accounting for what is forwarded there, so `argclobber` resolves each named
  one in turn (`resolve_forward_transfer`): a declared, non-variadic prototype
  answers for it, and so does its own body, walked the same way. A register
  written before every terminator that cannot be answered for cannot carry the
  caller's value out of the callee, and that is the one thing a recovered
  parameter list cannot say about a callee that forwards registers it never
  names.

  Requiring the *write* rather than merely the absence of a read is the whole
  safety margin. A callee whose entire body is `ret` reads nothing at all, so a
  "never read" rule would call every register dead there and delete the
  arguments of every stub and thunk in the image — which is precisely what the
  `stackreturn` datatest (three callees that are one `c3` byte each) catches.
  The claim the pass makes is the positive one: the callee demonstrably
  clobbers the register, so the value the caller left there cannot be reaching
  it. Only the `register` space is answered; a `ram`-space global trial would
  need the walk to model memory. Like `rustabi`'s call-*output* probe, the walk
  is taken from the driver right after the flow build — the per-function
  architecture handle the pipeline runs against carries the load image but no
  translator — and cached per callee entry, so each distinct body is decoded
  once per run. A cached summary lives for the rest of the run, so its byte
  sets are stored as the runs of consecutive bytes they cover
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleedeadarg/byteset.rs (ByteSet)`)
  rather than one set entry per byte: a register write covers its bytes in one
  stretch, so a path that wrote several hundred bytes is a few dozen runs. The
  forward-transfer answer `argclobber` caches keeps only the meet of its
  terminators' written sets (`kuna_calleedeadarg.rs (ForwardTransfer::cut)`),
  since a range is free exactly when every one of them contains it. Both are
  storage only and answer every query as before; kept as one tree entry per
  byte and one set per terminator, the summaries of a whole-binary run grew its
  heap by tens of KiB to megabytes per probed callee, which a `--max-fn-memory`
  limit then charged to whichever later function crossed it. `off` restores the
  pre-option rendering.
- **A value prepared for the return** (kuna, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_preparedreturn.rs`, always on):
  where the first argument register is also the return register, a compiler
  places the return value before a branch whose other arm calls. GCC's PPC32
  stack-protector epilogue does it in every protected function: `add r3,r3,r9`,
  the canary test, and on the failing arm `bl __stack_chk_fail_local`, a hidden
  function the image defines. While return recovery is under way `onlyOpUse`
  steps over the RETURN that also reads the value, so the trial is active and
  the call printed `__stack_chk_fail_local(v3)`; where the handler followed the
  function, the call took the return value away from it (`void twice(..)`).
  The callee-body veto above does not apply: the caller computed the value, and
  the handler does not overwrite `r3`.

  The trial is scored `no-use` when two things hold. The callee **takes no
  general-purpose argument register** of the call's convention: its body is in
  the image, and the entry-liveness summary shows no path reading one before
  writing it (`never_takes_but_handed`, `returns_untouched`). A callee
  declared without parameters is taken at its declaration instead of its body
  where it is known not to return or its body only jumps on (`classify`). Every argument
  register is asked, not only the trial's, because a callee that ignores its
  first parameter and reads its second would lose both once the first is scored
  unused. And the value is **what the function returns on a path the call is
  not on**: the function wrote it, and through copies, extensions, low pieces
  and merges it is the data input of a normal RETURN whose block, or the
  predecessor a merge takes it from, the call's block does not reach (a merge
  that leads to the call does not count). The value is also followed back
  through the truncation that hands a word of a wider register to the call (an
  e500 GPR), through a copy within one register, and through a copy from
  another register only where that copy runs on the returning path too (GCC's
  Thumb `mov r0,r2; cmp r3,#0; blt`): `mov w0,w19` on the calling arm places
  the value for the call, and the argument stays. A merge of such values is
  one too, for a failing arm several checks share.

  Two limits come from what the walk cannot see. It ends each path at the
  callee's first call, and a register handed to that call unwritten may be read
  after it: with `-fipa-ra` GCC keeps a value in an argument register across a
  call to a local function it knows leaves the register alone (`void late(int
  x) { tick(); g = x; }` compiles to `bl tick; ...; str r0,[r3]`). Such a path
  counts only where nothing of the caller's can come back in the register: the
  target is declared without parameters and is external (no body, or a stub
  that only jumps on) or known not to return, is a body known not to return,
  or writes the register on every path; and the target must take none of it in turn, at most four calls
  deep. And a callee that leaves a register alone hands the caller's value
  back, so a caller that reads the register after the call is using an identity
  function: nothing is decided at a call where some register trial may come
  back that way, for any of its registers, since the caller's scoring of one
  trial can rest on the trials around it. An undeclared external has no body to
  read and keeps its argument, as does a callee the decode cannot finish, such
  as one past the instruction budget. Only trials in the general-purpose
  argument registers are decided: `d0` is AArch64's floating-point return
  register and its first floating-point argument register, and a callee that
  stores it (`str d0,[x1]`) reads no general-purpose one.
- **Hidden-return register** (kuna, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_hiddenretarg.rs`):
  every AArch64 cspec (Linux, Apple, Windows) lists `x8`, the indirect-result
  register, as the `hiddenret` input entry, and trial scoring treats it like
  any argument register. A value the caller wrote to `x8` and did not read
  again is active, and because the entry is its own resource section it sorts
  ahead of `x0` and prints as the call's first argument. `x8` is also an
  ordinary scratch register, so `mov x8,#0x38; mov x0,#3; bl foo` printed
  `foo(0x38,3)` for a one-argument `foo`, and every glibc syscall wrapper
  passed its syscall number to the helper it calls after the `svc`.

  The hidden-return veto (always on) rescores that trial no-use once scoring has
  made it active. A trial scoring left inactive keeps that answer, because
  freeing its dataflow as well would only reshape the caller's variables: a
  zlib loop flag kept in `w8` across a `memset` call changed its storage
  comment that way.

  The callee's own body decides first, read through the entry walk
  `calleedeadarg` caches. The callee never *takes* `x8` when no path reads it
  before writing it and no path leaves for code the walk did not read (a call,
  a `CALLOTHER` such as `svc`, an indirect branch, an undecodable instruction)
  with it still unwritten, and then the trial is vetoed. A path may also hand
  `x8` unwritten to a direct call, where the walk continued through the
  target, and every target it reaches, shows no read of it and the callee's
  own statement does not take it, as `passthrough`'s trailing drop asks
  (`kuna_passthrough.rs (callee_never_reads)`): musl's `__copy_tls` hands the
  mmap syscall number its caller left in `x8` to `memcpy`, which writes `x8`
  before reading it. That proof is never taken at a callee another object can
  interpose. Unlike
  `calleedeadarg`, a `RETURN` needs no write first. That rule exists so that a
  stub's ignored source-level argument survives, and `x8` is no source-level
  argument. A callee whose walk shows it reading `x8` keeps the argument
  whatever the value: a struct return storing through it (`mov x8,sp; bl mk`),
  a tail call into one, or a hand-written helper that loops on it. So does a
  callee whose walk reaches a system call with `x8` still holding the caller's
  value (`helper: svc #0; ret`, or dietlibc's `__unified_syscall`), because
  the kernel reads it as the syscall number. The walk records those system
  calls by the user op the language's `svc` lowers to, the one `syscallregs`
  names.

  Where the body does not settle it, a locked prototype can. A callee whose
  stated return comes back in registers, or that returns nothing, has no
  result buffer, so `x8` carries nothing it takes, and the trial is vetoed
  (`kuna_hiddenretarg.rs (returns_without_buffer)`). That is the variadic
  import an AArch64 `-fno-plt` build reaches through its GOT slot:
  `ldr x8,[x8,#slot]; mov w1,w19; blr x8` leaves `printf`'s own address in
  `x8`, and `printf`'s body is not in the image, so the variadic tail's trials
  printed it as one more argument, `printf("exported %d\n",printf,a0)`. A
  locked return too large for the output registers keeps the trial: the
  prototype model returns it through the buffer (its output is indirect
  storage), so that callee does take `x8`.

  Where neither settles it, facts about the value do. First, a
  value already vetoed from another call is vetoed here too. clang -O0
  computes a comparison into `w8` ahead of two calls on different paths
  (`if (pg < 1) return corrupt(4321); if (pagecount(bt) == 0) ...`). The value
  reaches both calls, so the double-use rule in trial scoring keeps it off
  each. Once the veto frees it at `pagecount`, `corrupt` becomes its only
  reader and would print `corrupt(0xffffffff,0x10e1)`. The vetoed value is
  recorded on the function as its leaves, through copies, zero extensions,
  phis and non-creation `INDIRECT`s, and a later trial whose value shares a
  leaf is vetoed as well. A leaf that is an address in the caller's frame is
  not recorded: a hoisted `add x8,sp,#16` can be a leftover at one call and the
  real result buffer at a later one it reaches through a phi. The record is
  cleared with the Varnodes on a restart. Second, a value whose every leaf is a constant below `0x1000` is in
  a page no operating system maps for a program, so it cannot be a result
  buffer. Neither can a negative number that small, in four bytes or in eight
  (`is_small`): gcc sets up a `va_list`'s `__vr_offs` with `mov w8,#-128`, and
  the call that hands the list on printed `vsink(0xffffff80,a0,a1,v2)`
  (`tests/stages/kuna-hiddenret-negative-a64.xml`). That answers for callees the walk cannot cover, such as an import or
  a glibc helper that reaches an `ldaxr`/`stxr` pair before it writes `x8`. It
  is also what keeps glibc `getcwd`'s syscall number off `__assert_fail`, whose
  body the walk cannot cover. A larger constant, such as the address of a
  global that a C++ static initializer constructs in place with
  `adrp x8,g; add x8,x8,:lo12:g; b make`, is left to the body evidence. The
  null-page rule cannot see a callee that takes a small number in `x8` by its
  own convention behind an import, such as the OCaml runtime's `caml_allocN`
  reached through a PLT stub. That number is dropped (`caml_allocN()`).

  On arm64e (the `AARCH64:LE:64:AppleSilicon` language) a third fact answers:
  a value that is not an address is not a result buffer. The processor ignores
  the top byte of a pointer, and bits 48..55 extend bit 55 with the
  pointer-authentication code kept in them, so in an address a store can go
  through they are all clear (user) or all set (kernel). A value whose every leaf
  has those eight bits known, through copies and ANDs and ORs with constants,
  and neither all clear nor all set, is vetoed. This is the blended modifier
  of a signing. clang builds it in `x8` and moves it to `x16`
  (`mov x8,x19; movk x8,#0xaea0,lsl #48; mov x16,x8; pacda x17,x16`), and the
  hidden `pacda` lifts to a copy of `x17` that does not read `x16`
  ([02](02-lift-and-flow.md)). The call that follows is then the modifier's
  only reader, and a three-argument `OSCompareAndSwapPtr` printed as
  `OSCompareAndSwapPtr(0xaea0fff00a64e488,0,v1,&gAKS)`. `x8` is the only
  register this reaches: `x16` and `x17` are not input entries. A modifier
  whose discriminator has a low byte of `0x00` or `0xff` has the bits of a
  tagged address and is left to the other rules, as is one made of the
  storage address alone. The rule is not applied to other AArch64 languages,
  where a 52-bit address space gives bits 48..51 to the address.
  `tests/stages/kuna-pacmodifier-arg-a64e.xml` covers both forms of the
  modifier and the two controls.

  Dropping the entry leaves no hole in `x0..x7`. Only a register entry is
  vetoed: not SPARC's `[sp+64]` stack slot, and not one that shares storage
  with an ordinary input entry, as tricore's `a4` does. `off` restores the
  upstream scoring.
- **Callee-read argument** (kuna, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleereadarg.rs (extend_pending)`):
  the same summary also answers the opposite question. `onlyOpUse` refuses a
  trial whose value the caller also branches on, stores, dereferences or
  returns, and with nothing active behind it the trial ends the argument list.
  gcc -O2 computes `x = *p + 2` straight into `edi`, tests it there and calls
  `ext`, so `if (x) return ext(x) + 1;` printed `ext() + 1`; its `int fwd(int
  *p) { int x = *p; if (x > 5) return x; return getk(x); }` loads `x` into
  `edi`, compares it, returns it on one path and tail-calls `getk` on the
  other, and printed `getk()`. The callee-read rule (always on) keeps such an
  argument when the callee's body is seen consuming the register: the walk
  shows some path reading the register's low byte before writing it, for a
  value that can reach something.

  Behind a full row of argument registers the list goes on in the stack slots in
  which the callee's own `protoorder` list states parameters
  (`kuna_calleereadarg.rs (stack_row)`). Three refused registers in a row end the
  list before any stack slot, and gcc takes a pushed argument back with `pop %rdx`,
  a second use of the slot itself: libpng's `png_get_IHDR` passed seven of the
  eight arguments of `png_check_IHDR`.

  A variadic callee states every slot its `va_arg`s can reach, and what lies in
  one past the arguments of this call is something else: what an earlier call was
  handed (libedit's `rl_initialize` calling `el_set` and `history` on 32-bit ARM),
  the caller's own locals, or the `gp` that MIPS o32 code saves at `16(sp)`
  (sqlite's `sqlite3_initialize` calling `sqlite3_config`). So a callee whose entry
  saves its last argument register adds no stack slot, except under the x86-64
  System V convention, whose callers mark a variadic call. A callee with every
  register named saves none, and there only a slot the caller stored after the call
  before counts (`kuna_stackargstores.rs (read)`).

  That read is narrower than the one `calleearitybody` takes, in five ways.
  The low byte matters because the walk records a read whole when any byte of
  it is unwritten, and a clang -Os callee that loads a byte into `cl` and then
  computes `lea -0x4(%rcx),%edx` reads the upper bytes of `rcx` without taking
  an argument there. A register compared with itself is no read: x86 `sbb
  %ecx,%ecx` computes its flags from `ecx < ecx` and `sborrow(ecx,ecx)`. A
  register stored by an instruction that stores several is no read either: gcc
  reserves stack with dead registers (`push {r0, r1, r4, lr}`), and a callee
  that takes `r0` also reads it some other way (`mov r4, r0`). Where the
  convention returns in no register that carries no argument, as on ARM and
  AArch64, a register the callee only stores is no read either: callers there
  mark no variadic call, and gcc bounds a variadic callee's save to the
  `va_arg` it can reach, so `openish(const char *, int, ...)` stores `x2` alone
  (a real third argument it only stores stays out with it). On x86-64 the
  caller's `xor %eax,%eax` marks those calls, and a store counts. And a walk
  that met an undecodable instruction proves no read at all, because a body
  decoded in the wrong instruction set (an ARM function decoded as Thumb) reads
  registers at random before it breaks.

  It applies only to a general-purpose register trial the ancestor analysis
  accepted as a value the caller wrote, at a direct `CALL` to a known entry
  whose prototype is neither locked nor variadic. Three things decline it. The
  callee reads the last general-purpose argument register (`r9` on x86-64
  SysV, `x7` on AArch64, `r3` on ARM): a variadic register-save prologue reads
  every one through the last, and an LLVM `-Oz` prologue that reserves stack by
  pushing dead registers (`push {r2, r3, r4, lr}`) takes them downward from
  the first saved register, so it reaches `r3` first. gcc's alignment pad
  is no such read: it pushes `r3` alone beneath a higher register (`push
  {r3, r4, r5, lr}`), which no save does (see the calling function's
  entry below), and NuttX `unsetenv` printed `env_removevar(v1)` without
  the index `env_removevar` reads in `r1` straight after that push
  (`kuna_calleereadarg.rs (reads_last)`). An `-Oz` pad of two or more
  dead registers stores `r2` beneath a higher register as well, and
  still declines. A callee takes that register as a parameter when its own list
  states it and its walk uses the value, on any path it decoded, without also
  saving it (`kuna_calleereadarg.rs (takes_last)`): zlib's `inflate_table`
  keeps its sixth with `mov %r9,%r13`, and its calls printed without it while
  any read counted. A variadic callee can do both, because clang computes with
  the `va_arg` still in the register that it has just saved, and its recovered
  list states that register although a call need not pass it. A use of a register
  the list lacks is no parameter: PowerPC's `subfe r10,r10,r10` reads no value.
  A callee that stated no list answers when its walk finished and uses the
  register, and the caller passes the same value in an earlier register too
  (`passed_twice`): `mix(ctx,16,buf,buf)` sets `r9` and copies it to `r8`, and
  the trial of `r9` is refused only for that other argument.
  This weighs only the entry walk's own reads: a list
  `protoorder` states for a padded callee is the callee's own recovery,
  which takes the pushed `r3` as a parameter (cleanflight's two-argument
  `i2c_OLED_send_byte` recovers four), and a read only that list shows
  still declines. Nor does the rule take a register `passthrough` forwards
  to a padded callee (the caller's own value there, which the callee's
  stated list takes), with that option on or off (with it off, ChibiOS
  `chCondWaitTimeout` passes `chCondWaitTimeoutS` neither of its two
  arguments, as without this rule, rather than only the first):
  `passthrough` forwards the float registers beside
  it as well, and cleanflight's `biquadFilterUpdate` printed three of the
  five arguments it hands `biquadFilterInit`, two of them in `s0` and `s1`,
  when this rule added the integer ones first. The pushed `r3` itself is no
  argument where the callee's body reads it no other way and overwrites it
  before every call it makes, so at a call this rule extends `passthrough`
  does not forward the caller's own `r3` to it
  (`kuna_calleereadarg.rs (pad)`): sqlite's `sqlite3KeyInfoAlloc(db, N, X)` sets `r3` for
  `sqlite3DbMallocRawNN` yet recovers four parameters, and once this rule
  passed `X`, `multiSelectOrderByKeyInfo` printed
  `sqlite3KeyInfoAlloc(db,N,1,a3)` and took two parameters it does not have.
  gcc pads with `r3` whether or not it is an argument, and a callee that
  still holds it at a call may hand it on there: `fwd4(e, a, b, c)` calls
  `inner4(e[0], a, b, c)` with `r3` untouched, so `cf4` keeps passing its
  own `w`. The caller set the call
  up as variadic (SysV's `xor %eax,%eax`, recorded before heritage): gcc saves
  only the registers `va_arg` can reach when it can bound them, and gnulib
  `open_safer` reads `rdx` alone. The calling function is or may be variadic
  itself, which is a read of `al` before it is written in its entry block other
  than by a store (clang's alignment `push %rax` is a store, `test %al,%al` is
  not) or by an op whose result does not depend on it (`xor %eax,%eax`,
  and `pxor %xmm0,%xmm0`, with which iproute2's `print_fou_mapping` zeroes
  a local and then printed `parse_rtattr(&v7,0xb,&a0[2].field_0x4)`
  without the length its 56 other callers in the binary pass), or
  its own entry reading its last argument register only to store
  it: an argument supplied there can be the `va_list`, and once the
  register-save area escapes through it the function's own recovery takes
  every saved register as a parameter (`cliPrintf(fmt, ...)` handing
  `cliPrintfva` its saved `r1`-`r3`). A walk of the entry that stops early
  answers too where the callee takes the last register
  (`kuna_calleereadarg.rs (only_saves_last)`): mujs `js_error` on Windows x64
  ends in a call that does not return, and with its `va_list` passed on in
  `r9`, `js_pop` printed as a function of four parameters. A register-save prologue only stores
  the registers, so an entry that reads the last one some other way takes it
  as a named parameter and the function is not variadic on that account:
  clang keeps a sixth `int` parameter with `mov %r9d,%ebx`, and the function
  that later tests a byte it loaded into `edi` and calls `ext` with it
  printed `ext()` while any read of `r9` counted. A function whose own
  prototype is locked with a fixed parameter list (DWARF, a header,
  `--assert prototype`, the library-prototype table or a demangled name, each
  of which states a `...` where there is one) is not variadic on that account
  either: it has no register-save area, so a store of its last argument
  register is a spill or a pad. gcc keeps a Cortex-M stack 8-byte aligned with `push {r3, lr}` and
  `push {r3, r4, r7, lr}`, and in Betaflight every such caller of newlib's
  `memcpy` lost the size it computes into `r2` and also multiplies with
  (`pidCopyProfile` printed `memcpy(dst,src)`), and with it the `data` and
  `length` a caller hands on untouched (`sx1280WriteCommandBurst` printed
  `memcpy(&v2[v1 + 1])`), while its DWARF prototype was applied. Nor is a
  function variadic on that account, declared or not, when the instruction
  that stores its last argument register also stores a register above it in
  the register file: that is the same pad. A variadic register save stores
  the argument registers in a store of their own, the last one highest,
  directly beneath the incoming stack arguments `va_arg` walks on into
  (`cliPrintf`: `push {r0, r1, r2, r3}; push {lr}`; `tfp_sprintf`: `push {r1,
  r2, r3}; push {r4, lr}`), so `push {r3, r4, r5, lr}` is never one. The entry
  walk (`CalleeEntryDead`) records the register bytes such a store writes
  beneath a higher register, and apart from them the bytes a multi-register
  store writes as its highest register. The pad counts only where the entry
  stores the register no other way: clang -Oz reserves stack by pushing dead
  registers (`sub sp, #12; push {r3, r4, lr}`) and then saves `r1`-`r3` with
  `stm r0!, {r1, r2, r3}`, or `r3` alone with `str r3, [sp, #20]`, so a store
  of the register alone or as the highest register of a store still makes the
  function a possible variadic save (clang -Oz's `sqlite3_mprintf` otherwise
  hands `sqlite3_vmprintf` its save area and takes `r1`-`r3` as three more
  parameters). Read with the DWARF ignored, Crazyflie's
  `syslinkSendPacket` printed `memcpy(&sendBuffer[4],&a0[2])` without the
  length it also stores into the packet header, and Betaflight printed
  `strlen()` for a pointer it also keeps and `ledSet(0)` for `ledSet(0,
  false)`; every such call across Betaflight, cleanflight and Crazyflie now
  passes only arguments its DWARF prototype states. A single store of the
  register (mavlink's `str r3, [sp, #0xc]` spill of a real fourth parameter)
  still declines the rule without a declaration.
  Floating-point registers are left alone, because a callee that only moves
  its `double` (`lua_pushnumber` stores `xmm0`) is recovered with an integer
  parameter, and handing it a `floor()` result made the caller read that result
  as an integer, which turned `floor` itself `void`.

  The trial is not re-scored. `forceInactiveChain` reads a run of inactive
  trials as the end of a list, so a trial turned active there can unblock a
  spurious later one and drag it in with every hole before it: on Cortex-M a
  `movs r3,#128` the caller feeds to `msr basepri`, and the slot its own `push`
  wrote, made a one-argument call five arguments long. Instead
  `buildInputFromTrials` records each general-purpose register trial with the
  value the CALL carried there, and the extension runs at the end of
  `ActionActiveParam`, after the sibling and body rules have settled every list,
  and before `passthrough`. A final list whose general-purpose registers are a
  leading run of the model's gains the entries after it up to the last one the
  callee reads, each as wide as the callee reads it (`edx`, not `rdx`). An
  entry in between is a parameter of the callee too, because the callee reads a
  later one, but its value must be one the caller wrote, or the caller's own
  incoming register where the callee reads it: clang drops an argument its
  callee never reads (`g3(1, 0, x)` leaves `esi` holding the caller's own
  second parameter), so that register is a leftover, and the call keeps the list
  it had. No more than two such entries may stand in a row, the chain upstream's
  positional rule tolerates. The function's own incoming register is
  otherwise `passthrough`'s; a callee with no decodable body (an undefined
  extern in a relocatable object, a PLT import with no library prototype) gives
  no evidence and changes nothing. `off` leaves every list as the other rules
  settle it.

  Where the walk cannot finish -- a callee too large or too branchy for its
  bound -- the summary proves nothing, and under `decompile-all` the rule reads
  the callee's own body instead: the registers its first heritage saw it read,
  recorded with its `protoorder` statement while `passthrough` is on (*What a
  body takes*, under `passthrough` below). The same tests decline the read as
  above, the last argument register included, and a register the statement does
  not list as a parameter is not taken from that record. Beside a complete
  summary the statement also adds what the walk cannot see past a call: a
  register the callee hands untouched to a declared parameter (`fcntl`'s `fd`)
  or to a callee that takes it. A function calling itself reads its own record:
  bash `dispose_cond_node` loads `cond->left` into `rdi`, tests it and recurses
  with it, and printed `dispose_cond_node()`. A list only that record extends
  takes no earlier call's leftover result (`is_leftover_call_result`) in any of
  its slots: gcc -O2 keeps a value in `rdx` across a call its IPA-RA knows
  leaves `rdx` alone, the register then reads as that call's clobber, and the
  argument would print as an uninitialised local.

  A register the callee only pushes above a call's stack arguments -- an
  alignment pad -- is no read either
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleedeadarg.rs (at_call)`, always on).
  x86 compilers align an odd number of stack arguments by pushing whatever
  register is at hand before them: gcc 9 at -O2 and gcc 11 at -Os push an `rdx`
  the body never set ahead of three bytes for `__snprintf_chk`. The push copies
  the register, so the walk recorded a read of `rdx` and every caller's call
  gained a third argument, whatever the caller last left in `rdx` (a loop bound,
  an end pointer); where that was the caller's own incoming `rdx`, the caller
  gained a parameter too. A push alone cannot be told from a real forwarded
  argument, though -- gcc forwards a register as a stack argument with the same
  `push %reg` then `add $N,%rsp`. So the discriminator is POSITIVE evidence of
  how many stack arguments the nested call takes: a push BELOW that count is a
  real argument the callee reads and is kept; only a push ABOVE it is the pad.
  The evidence is the format resolver (chapter 1): for a printf-family call with
  a constant format it already recovers the full argument list, and the number
  of 8-byte slots the ABI puts those arguments in on the stack (one each, but
  two for an x86-64 `long double`, which sits at a 16-byte boundary, so an
  argument pushed after it is not taken for the pad) is parked by the call's VMA
  (`Architecture::format_stack_args`), so the probe, reaching that call in the
  callee's body, reads the count straight off. The walk follows each push as a
  stack slot at its offset from the stack pointer; at the call the slots rising
  without a gap from the return address are the arguments, and the lowest `N` of
  them (the call's stack arguments) count as reads while any above `N` do not.
  `show`'s pad lies above `__snprintf_chk`'s three; `report` forwarding its
  third argument as the sixth of `printf`'s variadic arguments (its seventh counting the format) lies below. A read of the slot through the
  stack pointer before the call (a `pop`, a `mov` from the stack), a use of the
  stack pointer the walk cannot place (copied into another register, offset into
  one, realigned), or a call whose stack-argument count is UNKNOWN -- a
  non-format callee like a nine-parameter `nine`, an indirect call, or any call
  when the Listing (and so the resolver) is off -- leaves every slot a read.
  That is the conservative answer: without positive evidence a push is a read,
  so the rule never drops a real argument and a phantom is the worst it can
  leave. Only this rule's question changes; the dead-argument veto and every
  other reader of the walk see every push as a read. `off` counts every push
  again.
- **Tested import argument** (kuna, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_importtestedarg.rs (capture)`,
  `importtestedarg`, x86-64, default off): an import's PLT stub has no body to
  read, so a call to an undeclared import whose list came out empty takes the
  leading argument registers the caller loads, tests and passes (§4.4). It can
  invent arguments, since a compiler also tests a value where it sits.
- **Callee-read float argument** (kuna, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleefloatreads.rs (read_width)`, always on):
  the callee-read argument rule above leaves floating-point registers alone, and
  this rule takes them on narrower evidence. A trial at the low end of a model
  float slot (`XMM0_Qa`, ARM `s0` or, under `armfloatreturn`, `d0`) is active
  when the call's callee stated nothing (no `protoorder` statement, an unlocked
  and non-variadic prototype) and the same entry walk shows the callee reading
  the register's low byte before writing it, for a value that reaches something
  other than a store of the register itself. A `protoorder` statement counts
  only where the image states its float convention (x86 and AArch64 always, an
  ELF by its attributes): a raw ARM image states none, so `armfloatargs` cannot
  pass a stated callee's `s` or `d` registers there and the body answers as for
  a callee that stated nothing. Crazyflie's `kalmanCorePredict` kept the
  argument of `sqrtf` on a raw dump only while the run stated no callee. An
  active trial is the callee's argument whatever the caller's data flow says,
  so it skips the realism and only-use scoring: gcc -O2 `main` loads `-7.5f` with `movss` and calls
  `set_gi_bits`, which stores `xmm0`, and printed `set_gi_bits()`; a caller that
  forwards its own `d0` (`double a3(double x) { if (x > 1.0) return half(x);
  ... }`) scored that input as no argument and printed `half()`. Where the model
  also has a narrower float slot at the same address (ARM `s0` inside `d0`) the
  callee must read the whole slot, so two floats read as the halves of `d0` stay
  two words. A callee that only stores the next float slot of the same width
  is left to the other rules too: newlib's ARM `__ieee754_fmodf` spills `s1` with `vstr` and reloads it
  as an integer, a read the entry walk does not count, and activating `s0`
  alone would have turned `fmodf`'s `__ieee754_fmodf(a0,a1)` into
  `__ieee754_fmodf(a0)`. One shape still loses arguments to the early
  activation: a call whose every trial the caller's scoring refuses (each the
  caller's own incoming value) is one `calleearitybody` plans whole off the
  callee's body, and an activated float makes it a call that recovered
  something, so crazyflie's `plan_current_goal` passes
  `piecewise_eval_reversed` only `t` in `s0`, not the struct-return pointer in
  `r0` or `traj` in `r1`. A variadic callee is left alone: one that reads the model's last
  float argument register (a register-save prologue saves `xmm0`-`xmm7`) or that
  reads, on entry, a general register that carries the return value and no
  argument (SysV `test %al,%al` on the vector-register count). A callee that
  states its list answers for its float slots by that statement, and where the
  caller wrote the slot inside a wider register, which heritage then guards as
  that register, the statement registers the slot's trial itself
  (`kuna_calleefloatreads.rs (stated_slot_width)`): gcc's `pxor %xmm0,%xmm0`
  in front of `cvtss2sd 4(%rdi),%xmm0`, `movapd %xmm7,%xmm0` and `movq
  %rax,%xmm0` all write the whole `xmm0`, and libtiff `L16fromY` printed
  `LogL16fromY(em)` against `int LogL16fromY(double a0,int a1)`, the `em`
  bound to the `double`; libpng's `png_set_cHRM` passed none of its eight
  doubles to `png_fixed`. A SysV variadic callee, which states no float slot,
  answers for as many of them as the call counts in `al` (`kuna_calleefloatreads.rs
  (counted_slot_width)`): gcc -O0 passes a variadic `double` with `movq
  %rcx,%xmm0` (fixture `callargs_countedxmm_x86_64`). Two other gates
  take the same evidence. The ARM hard-float model refuses a `d`-register call
  trial without a callee contract (`kuna_armfloatreturn.rs (call_input_allowed)`),
  and a body that reads the whole `d` register is one, so `twocalls` passes the
  computed `d8 * 3.0` to `scale`. Under `calloverlap auto` the call guard
  registers the trial of the one float slot inside a wider heritaged register
  (chapter 03), as wide as the callee reads it: `movss %xmm0,g` takes four
  bytes of an `xmm0` the caller zeroed whole with `pxor`, and the call prints
  `setf((float4)a0)`. A register the caller never touches gets no trial to
  score; forwarding one untouched is `passthrough`'s.
- **Register of a shared slot** (kuna,
  `decompiler/crates/kuna-decomp/src/p4_calls/kuna_sharedslot.rs (settle)`,
  always on): Windows x64 passes its first argument in `rcx` or `xmm0`, by its
  type, the second in `rdx` or `xmm1`, and so on; the MIPS 64-bit conventions
  pair their registers the same way. The model states such a slot as one group,
  and upstream's `ParamListStandard::forceExclusionGroup` keeps one trial of it
  by what the caller does with each value: an active trial over an inactive one,
  and a value the caller computed over one it was itself entered with. MSVC
  copies a structure through `xmm0`, so `void struct_copy(Obj *o, Quad *q)`
  printed `notify(v1,3)`, `v1` being the first word copied, though nothing
  writes `rcx` and `notify` reads it; raylib's `GetCameraMatrix` passed
  `MatrixLookAt` a local for the result pointer it forwards. A slot holds one
  parameter, so where the callee's body reads exactly one of the two registers
  before writing it (its entry walk, or its own calls' recovered arguments), the
  trial in the other is marked no-use before `fillinMap` chooses. A read that
  only stores the register answers where no other read does. A push alone is no
  read (`reads`): `push rcx` makes room on the stack or aligns it, whatever
  `rcx` holds. Neither is an operand whose value reaches nothing outside its
  instruction: no register the instruction leaves written, no memory and no
  branch (`kuna_calleedeadarg.rs (ops_that_need_values)`, a backward walk over
  the instruction's ops and its internal branches). So an AVX-512 instruction
  reads its old destination with a merging mask `{k1}`, and not with `{z}`,
  which overwrites the copy set aside for the mask with zero. Without a mask it
  does not either, where its p-code drops the old value or multiplies it with a
  zero computed from constants: EVEX `vmovsd`, `vcvtss2sd` and `vcvtps2ph`
  select their lanes with a constant mask of all ones. The engine's evaluator
  folds the ops whose inputs are all constants (`zero_products`), except float
  ops, arithmetic wider than 8 bytes, and any instruction that branches inside
  itself. So some instructions still count as reading a register they
  overwrite: unmasked `vcompresspd` and `vpcompress*` between registers, and
  `vinsertf128` or `vinserti128` from memory into their own source register.
  The target of an indirect call or branch is needed, except in `jmp *reg`,
  which branches to the register itself. A register combined with itself so
  that the result is fixed reaches nothing either (`result_is_fixed`), also
  through a temporary: `vxorps xmm1,xmm1,xmm1` copies `xmm1` aside and then
  xors each lane with the copy. An operand of a user op, such as `vpcmpeqd
  ymm0,ymm0,ymm0`, may not be needed and does not count. Nor is a register x86
  `bsf` or `bsr` has written behind the loop in its p-code. If the trial that
  loses was active, or the one that wins is a float register whose value the
  caller wrote and the callee's recovered list holds (its body computes with,
  where it stated none), the winner becomes active: the slot is filled, and the
  arguments behind it are counted. A callee known to be variadic is left alone,
  and so is a slot its prologue may save for a `va_list`, the run of general
  registers it stores on entry up to the last (`saved_tail`), because a caller
  passes a variadic `double` in both registers. A callee whose own list is a
  sound claim of arity saves none. `passthrough` claims no register for a
  callee that reads all four, since such a run is no claim of arity, so an
  untouched `rcx` had no trial to choose there. Where the caller writes the
  float register of the slot and the callee's body reads the general one,
  `kuna_passthrough.rs (claim_shared_slots)` claims it, at a call no other call
  precedes: `ImageDrawLineV(dst,start,end,color)` hands its `dst` to the
  six-parameter `ImageDrawLine`. It claims none behind a slot that has no trial
  and no claim: in `take4(3,x,p,m)` with `x` still in `xmm1`, where
  `passthrough` claims nothing because the caller overwrote its own `rcx`, the
  `p` in `r8` would print as the second argument, so the call keeps `take4(3)`.
  A function that zeroes `eax` in its entry block still claims nothing, as
  `passthrough` takes it for variadic.
- A definitely-unused trial has its dataflow **freed immediately** — the CALL
  input is replaced with constant 0 so dead-code elimination can reap the
  producer. This is why P4 must iterate with DCE inside mainloop.
- **Unset argument slot** (kuna,
  `decompiler/crates/kuna-decomp/src/p4_calls/kuna_unsetarg.rs (keeps_place)`,
  always on): a compiler that sees a callee ignore a parameter need not load its
  register. `mix(ctx, n, src, dst)` reads `edx`, `r8` and `r9`, and `if (flag)
  touch(buf); mix(ctx,16,buf+16,buf)` leaves `rcx` as `touch` left it.
  `AncestorRealistic` refuses that value, since the earlier call may have
  overwritten it, and `forceNoUse` took the slot for the end of the list, so the
  call printed `mix()` on Windows x64 and System V alike. Where the callee's
  entry walk finished and proves this register unread (and no other register of
  a shared slot read), and the callee demonstrably uses a register of a later
  slot (`uses`), the trial is scored inactive and marked unset instead of
  no-use. Reading the later register is not enough, or a call that prints what
  the callee takes would gain arguments: gcc aligns the stack with `push rdx` in
  front of `__assert_fail`, a path to a variadic function stores every argument
  register, and an instruction may name one whose value reaches nothing outside
  it: no register it leaves written, no memory and no branch
  (`kuna_calleedeadarg.rs (ops_that_need_values)`, a backward walk over the
  instruction's ops and its internal branches). So an AVX-512 instruction uses
  its old destination with a merging mask `{k1}`, and not with `{z}`, which
  overwrites the copy set aside for the mask with zero. Without a mask it does
  not either, where its p-code drops the old value or multiplies it with a zero
  computed from constants: EVEX `vmovsd`, `vcvtss2sd` and `vcvtps2ph` select
  their lanes with a constant mask of all ones. The engine's evaluator folds
  the ops whose inputs are all constants (`zero_products`), except float ops,
  arithmetic wider than 8 bytes, and any instruction that branches inside
  itself. So some instructions still count as using a register they overwrite:
  unmasked `vcompresspd` and `vpcompress*` between registers, and `vinsertf128`
  or `vinserti128` from memory into their own source register. The target of an
  indirect call or branch is needed, except in `jmp *reg`, which branches to
  the register itself. An operand of a user op, such as `vpcmpeqd
  ymm2,ymm2,ymm2`, may not be needed and does not count. One that combines a
  register with itself so that the result is fixed does not use it
  (`result_is_fixed`), also through a temporary: `vxorps xmm2,xmm2,xmm2` copies
  `xmm2` aside and then xors each lane with the copy. A register x86 `bsf` or
  `bsr` has written behind the loop in its p-code, which the walk credits to no
  path, is not read either. A callee that stated its list has to hold the later
  register there and compute with it once decompiled (`RecoveredTypes::used`);
  one that stated none has to compute with it in its body
  (`CalleeEntryDead::uses_low_byte`) and store it nowhere. It is then a hole
  the arguments behind it fill, and no link of the chain `forceInactiveChain`
  counts. Where `forceNoUse` leaves no filled slot behind it, it is given up
  again (`release_unfollowed`). A locked or variadic prototype, an indirect
  call and the hidden-return register are left alone. No value of the caller's
  is in the register, so the call passes one that nothing defines, an
  `INDIRECT` creation in front of it (`value`), and prints a local with no
  assignment: `mix(v1,0x10,buf + 0x10,buf)` with `unsigned long long v1; //
  rcx`. The constant 0 would read as a null pointer the source passes, and the
  register's incoming value would give the caller a parameter for the path that
  makes no earlier call. A Windows x64 slot is one of two registers. Its
  general one is kept, and `xmm0` in its place where the call has no trial for
  that one and `xmm0` holds no argument (`keep_shared`); the value passed lies
  in the general register either way. What `xmm0` holds is not passed either
  where another slot of the call is unset too and the value is an earlier
  call's result or one the caller uses elsewhere (`holds_nothing`). A register
  of the same call that the function never touches and the callee ignores too
  holds nothing either (`holds_nothing`): MSVC's
  `basic_string::_Reallocate_grow_by` leaves one or two such slots at most of
  its calls. A callee that ignores its last parameters says nothing of them, so
  those stay unprinted.

Conditional-execution-affected actives set a *final-check* flag; when the
container freezes, `funcdata_callsite.rs (final_input_check)` re-runs realism
once more, since the condexe pass may have rewritten their ancestry. A
CALLIND's trials are deliberately not finalized on the container's first
frozen pass (`trimmable` requires a prior pass for CALLIND), giving
de-indirection (§4.3) one mainloop iteration to land the real callee's
prototype first. Finalization resolves the model, runs `fillin_map`
(§4.1), and `funcdata_callsite.rs (build_input_from_trials)` rewrites the
CALL's inputs to exactly the used trials in prototype order — truncating an
oversized Varnode with a SUBPIECE, translating stack trials into the caller's
frame and marking those ranges not-mapped, and materializing recovered but
unreferenced parameters as fresh Varnodes. For a locked varargs prototype the
fixed arguments sort to the front first (`ParamActive::sort_fixed_position`).

### Status-only Go channel receive

`kuna_gochanrecv`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_gochanrecv.rs`)
uses the address-scoped `godwarfsig` proof from §1 for a direct blocking
receive. The exact amd64 Go stack-guard hot path preserves the full RAX
channel handle, provides an aligned private eight-byte destination in RBX,
and returns with AL unchanged after the call. The verified channel element
width fits that storage. The caller and call use the ordinary ABI input and
output assignment, with an opaque channel pointer, a pointer to an eight-byte
scratch word, and a one-byte boolean result. The normal call pipeline retains
the receive's memory and blocking effects. The proof stays local to this call
site and survives a flow restart. An existing caller or callee contract that
conflicts with this proof, or an explicit call-site override, takes precedence.
Callers without the owned boolean result keep their ordinary recovery.

### Go string arguments

With `gostringargs` on, a verified amd64 Go string input is one locked
parameter in joined storage (§1). P4 adds nothing for it: heritage splits
the join into its length and data registers at the function entry and at
every call to the function, so a caller passes one 16-byte argument built as
`PIECE(len, data)`, and a function that forwards its own string passes the
same joined value on. A call whose callee has no grouped prototype keeps its
two words. An explicit function or call-site prototype keeps precedence and
the arity it declares.

The words of such an argument still carry their fields' classes when
`protoorder` weighs a callee's recovered type for one of them
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_protoorder.rs
(family_refuses)`). A word read by the string's `PIECE` is read as the length
integer or the data pointer, as a stated parameter would read it, so a
pointer vote from another callee does not turn a forwarded length into
`*[32]byte`. A zero length simplifies the `PIECE` to a 16-byte `INT_ZEXT` of
the data word, which is read as the data pointer.

A register inside a piece of a joined string parameter is a possible input of
the prototype, as it was when the words were two parameters
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (possible_input_param)`,
through `kuna_gostringpiece.rs (string_piece_holds)`). Without that, `RAX`
read as a register only the result comes back in: a call whose string
argument was just moved into `RAX:RBX` read as set up variadic, so a function
forwarding its own registers into such a call stated them as a variadic tail
and its callers dropped them, and a grouped function's own data word failed
`passthrough`'s check that the register it forwards is one of its inputs.
The data word of a joined argument, in its `PIECE` or the zero extension of
an empty string, is a pointer the declaration proves for
`callerptr` (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callerptr.rs
(declared_pointer_argument)`), as a declared `*byte` parameter proved it
before. `string_argument` sees through the cast emission puts between the
string and the call, which is where that vote is recorded. The same holds for
a data word split out of a string by `SUBPIECE`, whether the string is the
function's own joined input or a value a declared string parameter reads
whole (`kuna_gostringpiece.rs (string_word_field)`): with the option off that
word reached the declared `*byte` of the callee that now takes the whole
string, and the pointer a second callee is handed stays proved.

Inside a function whose own string is joined, heritage splits the input into
its words with a `SUBPIECE` each. Such a word reaching a call is still the
function's incoming register (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_gostringpiece.rs
(own_string_word)`): the input trial test treats it as an input Varnode, which
shows no movement into the argument
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
(AncestorRealistic::execute)` and `p4_calls/funcdata_callsite.rs`), and
`passthrough` forwards it as the function's own value
(`kuna_passthrough.rs (forwarded_own_input)`). A callee that reads only the
data word is therefore handed `unsafe.StringData(s)` alone, not the length
that happens to sit in the next register.

### Caller-proved big-endian pair returns

The `callwide` option (`off|on`, default **off**) adds positive caller evidence
to `bejoin evidence` and `callers`. It is inert with `bejoin off` or `bejoin on`, and no mode
preset enables it. A producer's own declared output takes precedence. The
feature addresses a narrower ambiguity than instruction-shape recovery: the
same big-endian machine instructions can compute a 64-bit result or only its
high word. A declared eight-byte consumer parameter can distinguish those
uses, provided the producer actually defines both words and every caller is
accounted for. A consumer's type alone is insufficient.

`kuna_callwide::publish_mips`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callwide.rs`) freezes one
address/model ledger before rendering. Declaration ingestion records the
origin of explicit assertions, parsed declarations and enabled DWARF; an
inferred prototype lock is not positive evidence. The preflight uses the full
image inventory, before selecting functions or worker chunks. Missing complete
container facts, unresolved declarations or unsupported storage keep the
ordinary result. Project bodies and headers use the same frozen facts.

Declarations are staged until a producer is accepted. Only contracts used by
accepted producers, their direct callers and typed sinks are then bound; failed
candidate dependencies are discarded. A zero verdict parks nothing. Binding
may revoke the first proof, so preflight performs at most one bounded replay
and requires the identical producer/declaration sets and model before rendering.
A new DWARF declaration narrower than the return register additionally requires
the current `narrowext` rule to define its full four-byte return storage. On this
MIPS ABI that requires the user's `narrowext compiler` policy. With `abi` or
`off`, such candidates decline without publishing those DWARF contracts; the
feature does not silently enable compiler-specific extension assumptions.
New subregister input contracts likewise require the current extension rule to
define their complete model word. Used integer contracts have only canonical
one-, two-, four- or eight-byte widths, and a boolean occupies one byte.

Prototype assignment for the proof uses a private JOIN table with the same
physical spaces and models. Existing model JOIN addresses are resolved against
their original table by address-space identity; newly assigned JOIN addresses
use the private table. Neither virtual JOIN identities nor proof-local storage
escape into the ledger. A rejected candidate cannot reorder later recovery by
allocating entries in the drive's JOIN pool.

Initial admission is restricted to fixed-address, non-PIC, legacy-delay-slot
MIPS32 big-endian executables. ARM and other architectures decline unchanged:
the existing ARM CLI caller scan does not establish this feature's complete
executed transfer set or canonical return-token provenance, and remains
unchanged. The bounded MIPS whole-image
proof (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callwide/mips.rs
(closed_image)`) covers every executable byte, including unowned gaps and
delay words. Unowned words must be NOPs. Its sole external ELF entry is exactly
one owned 16-byte `JAL known_coordinator; NOP; J self; NOP` stub: the self-jump
at root+8 uses the machine's actual pseudo-direct PC rule, and all root bytes
belong to one immutable region. No other transfer enters the root, and it
never returns outside the image. The root is not a promotion candidate.
Initializer/finalizer entrypoints, imports, exports, dynamic loading and other
external communication refuse admission. Ordinary functions reject unknown,
indirect, opaque, recursive and tail transfers. Each direct-call DAG function restores its entry
return-address token, frame pointer, stack pointer and ABI-unaffected integer
registers; stores are aligned words
in one private frame, and loads require same-function initialized private cells.
The effective return address after a JAL delay word must
still be that call's link, and stack restoration is checked after the complete
return bundle. Merely decoding `jr ra` as RETURN is not a return-token proof.
This establishes the executed caller set. It does not claim that integer
arithmetic cannot produce a code address: numeric values cannot become
indirect transfers, external publications, external call arguments or an
external root return. Returnable/open MIPS images decline. The native replay
harness retains the same unused root and all matched function bytes, but its
separate runtime entry is outside this proof.

Only `kuna_callwide::publish_mips` can authorize the fixed-language JR-ra
mode operation; it recomputes the entire sealed proof from immutable bytes and
the complete observed call set. The raw walk matches native `03e00008`, the
eight-byte bundle, named `setISAMode` index, exact `ISAModeSwitch`/ra/pc storage,
and its mask/switch/PC dependency sequence. Every proved internal return link
is aligned, so this mode is zero. It omits only that CALLOTHER, retaining all
delay instructions and the final RETURN. ARM, unsealed images, other modes,
extra opaque operations and malformed raw sequences have no such authority.

Loader replacement, mutable translator access and the mutable Architecture
context accessor revoke existing Funcdata views immediately. A separate read-only
context adapter keeps ordinary per-drive and lazy-analysis reads from revoking
a shared batch verdict. Direct writes through raw translator/loader interior
handles are a trusted embedding responsibility: clear the proof or reload the
image before reusing facts. Unsupported frontends receive no initial facts;
this feature does not observe arbitrary external raw-handle mutations.

The raw-pcode walk in
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callwide/proof.rs` requires both
full return words to be producer-written at every return. Carry dependencies
between those words are allowed; an entry leftover or partial word is not.
At least one direct caller must forward both unchanged words, in ABI order,
to one explicitly declared eight-byte integer formal with the exact model and
storage. All other sites must satisfy that same forwarding contract, use only
the supported first-register high piece, or prove the result ignored. An
unknown boundary, unsupported low-word use or conflicting caller vetoes the
whole producer. Sites are never sampled.

Hard limits are 64 KiB and 16,384 aligned words for MIPS closure, 256 sites per
producer, 32 instructions and 1,024 p-code operations per forwarding walk, and
512 instructions and 20,000 operations per producer. An aggregate operation
budget bounds all candidates. Exhaustion publishes no partial traversal prefix.
Unique temporary facts expire at a complete machine-instruction bundle, so a
delay word participates in its branch's bundle without leaking facts into the
next instruction.

Return recovery retains only the still-present exact pair at every live RETURN,
after ordinary trial scoring and before deriving the output map. The same
verdict controls existing big-endian pair ordering and high-piece extraction at
calls. A restart copies frozen facts; it does not discover a positive after an
artifact has rendered. Replacing or clearing the architecture ledger revokes
already copied drive views. Byte, declaration, model, inventory and control-flow
changes cannot reuse an older positive. Ordinary inference does not become new
declaration evidence.

Project export also carries the proved return into a named callee declaration
when the ordinary complete locked-prototype path has none. It copies the live
post-drive operands and finalized storage, even when the recovered call-prototype
store is empty. Arguments must be exact four-byte integer model words, with no
recovery, regrouping or input locking. Present results must match the proved pair
and integer representation. A canonical eight-byte unknown uses the existing C
speller's unsigned representation; an ignored result takes only its width and
physical pair from the live proof. These checks construct a local prototype
without parameter assignment or allocation in the drive's JOIN table.

Private ABI descriptors survive worker transport and streaming. The selected
producer's own prototype is authoritative: four-byte signed and unsigned input
words have compatible ABI bits, while result signedness, entry and arity must
agree. Without that selected definition, differing external declarations fail.
A stream may defer a conflicting record only when the exact producer entry is
in its complete preknown selection. It retains subsequent records in order,
within fixed bounds, until the actual definition resolves the conflict; a
missing or incompatible definition leaves an explicit failed export. Selection
never creates proof facts. Unsupported live contracts, conflicting definitions
or type-name collisions fail before publishing a body with an implicit wide
call. Ordinary locked-prototype conflict handling is unchanged, and declaration
capture retains its original position after temporary C rendering.

This option covers one closed caller-evidence family. Missing proof preserves
ordinary output; open/PIC/indirect consumers and ambiguous body-only inference
remain outside it. Default-on requires unchanged upstream parity, sound
cross-function C/header replay and the measured speed budget.

### `ActionActiveReturn` / `ActionReturnRecovery` — return values

For each call with active output (`coreaction_protos.rs (ActionActiveReturn)`,
fullloop tail): the INDIRECT-creation outputs planted by `guard_calls` are
collected (`funcdata_callsite.rs (collect_output_trial_varnodes)`), a trial is
active iff its Varnode exists, the model's output `fillin_map` picks the
winner, and `funcdata_callsite.rs (build_output_from_trials)` promotes the
single surviving Varnode to the CALL op's formal output, destroying the
scaffolding INDIRECTs. Documented seam: the multi-register call-return join
(two used output trials at one call site) currently leaves the trials in place
rather than building the concat — the shipped models recover single-register
call outputs; only the *function's own* return supports the join below.

**A result read only from its second byte** (`p4_calls/kuna_highbyteret.rs`).
When the one use of a call's result is `movzbl %ah,%eax`, dead-code removal has
narrowed the creation to the byte at offset 1 of the return register by the time
it is collected. The model characterizes that byte as `ContainsUnjustified`, so
`fillin_map` rejects it, and the value printed as a local that nothing assigns.
Before the map is derived, a lone trial of that shape on a little-endian target
is widened back to the two low bytes: the CALL takes those as its output and a
`SUBPIECE` after it defines the byte, so `(u8)(f() >> 8)` prints as such. It is
always on, since the undefined local is wrong output.

That collection walks *backwards* from the CALL and stops at the first op that
is not a `CPUI_INDIRECT`, so it is exact only while the guard INDIRECTs form one
unbroken run immediately before the CALL. Upstream keeps that run whole from both
sides: `op_insert_before` skips back over it, and `op_insert_after`
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_op.rs (Funcdata::op_insert_after)`)
redirects — asked to insert after an INDIRECT marker it decodes the iop annotation
in the marker's second input and inserts after the CALL (or STORE) that marker
speaks for. kuna carried that redirect as a stub, so an op inserted after a guard
INDIRECT landed between the guards and their CALL, the backward walk stopped
there, every output trial was marked no-use, and the call lost its return value
while its INDIRECT creation stayed behind as a local the emitted C reads and never
assigns. The (kuna) anchor
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_indirectanchor.rs (anchor_of)`)
completes the redirect.
The shape that reaches it is `RulePullsubIndirect` pulling a SUBPIECE through the
guard INDIRECT of a frame slot whose upper half is read after the call. A `prev`
that is not an INDIRECT marker, an INDIRECT whose second input is not an iop
annotation, and an iop that decodes to a dead op are all left where they were
going. Heritage's refinement keeps the run whole too: the PIECE that joins a
refined read by the CALL goes in front of the run (chapter 03, *The join of a
refined read stays in front of a guard run*).

The function's own return runs in mainloop
(`coreaction_protos.rs (ActionReturnRecovery)`): every live RETURN op's trial
Varnodes go through the same realism + sole-use tests, the container freezes
on the §4.1 budget, the output map is derived, and
`ActionReturnRecovery::build_return_output` rewrites each RETURN: zero or one
used trial passes through; **two pieces** are concatenated with a PIECE whose
output sits at the constructed join address (falling back to the first piece
if no join can be built); more pieces chain PIECEs over contiguous trials.
The (kuna) `returnpair` gate intercepts this join — §4.4.

A wider heritaged register range can contain several separate output entries.
On a model whose four-byte register pair returns the high word first
(`kuna_bejoin`'s `wide_pair`: 32-bit SPARC, PowerPC, MIPS and ARM big-endian),
`Heritage::guard_returns_overlapping` keeps the extra entries as inactive
candidates instead of dropping their bytes or treating the range alone as
evidence that the caller returns every word. Every other model keeps
upstream's single biggest contained entry: there `whole_pair` never applies,
and an inactive leftover word would make `voidret`'s whole-or-none rule drop
an ARM `d0` or `r0:r1` return the caller still reads. With a declared wide callee,
return scoring lets frame slots materialized by spacebase simplification
receive stack SSA before finalizing. A wide load alone is not proof, since it
can reload unused incoming arguments.
This also preserves a narrow frame read beneath a phi or extension until
the standard spacebase-load rule can materialize it for the following
heritage pass; resolving only the final eight-byte reload is insufficient.
The spacebase-load consumer also recognizes a constant OR displacement, such
as `(spacebase - 32) | 4`, only when existing nonzero masks prove its set bits
disjoint from the base. Overlapping or unknown bits do not establish an
additive frame offset.
Before deriving the output map, `kuna_retcallhalf::whole_pair` can retain a
high-first pair when at least one path returns corresponding slices of one
locked, same-convention eight-byte integer call result. Corresponding phi
inputs are checked together; a phi in only one word is checked against the
other word on every incoming edge. Other paths may replace either word with
a literal, including constant-only expressions not yet folded by the
simplification pool and the upper zero word of a zero-extension. A lower word
inside an extension keeps its source provenance. Unrelated live values do not
establish a pair, and at least one path must return a whole wide value.
Every reader of that call result, through moves, slices and phis, must be a
RETURN or an input that a later call's parameter recovery has not made an
argument: a caller that stores, passes or tests the result consumed it, so a
void `*p = f(x);` or `G = f(x);` that leaves the words in the return
registers is not a return. The ABI supplies the join order. Explicit
caller outputs and competing output classes are unchanged. Provenance rejects
single-word truncations that move a different word into the return storage,
including the SPARC register-window controls in the regression.

This does not prove an unknown caller's C return width from its callee's width.
On a high-first ABI, returning the whole result and returning only its high
word can have identical machine instructions: authored PowerPC32 callers
compiled with sibling-call optimization disabled exhibit exactly that case.
Recovery then retains the wide result; an explicit scalar caller prototype
is needed to state the otherwise indistinguishable narrow contract.

The pair proof does not follow arithmetic. A caller that returns a value
computed from the call's words (`a / b + 1`, `-(a / b)`, an absolute value, a
shift) or a phi of the call's words and an incoming argument
(`f ? a / b : c`) leaves the second word inactive, so its return keeps only the
high word or none. That is why the SPARC32 `__divdi3` contract (`libgccsigs`,
§1) is off by default: without it the helper is an unknown callee, and such a
caller returns every word in the first-register-low join. With a declared wide
callee from DWARF or `--assert prototype`, the same limit applies.

The authored `kuna-cli/tests/libgcc_divdi3.rs` round trips cover direct,
saved-across-call, guarded, nontrivial-constant and one-word-replaced quotient
returns at compiler `-O0` and `-O2`,
both with `libgccsigs` on and with an explicit wide prototype. They also
check single-word truncations, call effects, and
that the default (`libgccsigs` off) leaves a low-word store as before.

After native return trials are finalized, an otherwise unknown ten-byte scalar
result in the full x87 ST0 register receives an extended floating type when the
active convention explicitly classifies that exact output storage as floating.
The seed precedes normal type propagation, allowing a raw eighty-bit memory
load's type to reach its stack argument too. Every live return must agree on an
unknown, unlocked scalar value; explicit output declarations and typed values
are preserved. A value a call left in ST0 (the call's output or the INDIRECT
it creates) keeps the type its callee's prototype gives it, so a forwarding
stub does not cast its own result. Partial register results, multiple selected outputs and SIMD
resources do not establish this x87 scalar protocol. Value width remains ten
bytes; stack slots retain the architecture's aligned object size.

A push or pop moves every x87 register, so copies between them are bookkeeping.
The 32-bit x86 processor specification says so in `<incidentalcopy>`
(`infra/architecture.rs (decode_property_ranges)`). A load and a store of a double
behind a call therefore do not turn what that call left in ST0 into a result: return
recovery follows the copies back, and ST0 is a result only where one path ends in a
value the function made or in a callee that returns a float
(`kuna_x87return.rs (holds_result, left_by_call)`), because a caller pops a float it
does not want. A callee returns a float where its prototype or its own recovery says
so, and where the function itself reads what the call left in ST0, by storing it,
comparing it or computing with it (`len = length(v); if (0 < len) ..; return len;`),
because nothing stands there behind a callee that returns none.
Where neither holds, the function prints as `void`, as it does without the load and
the store, unless its own callers read a float from it. A call of the function in itself decides
nothing there: its other paths do (`kuna_voidret.rs (returned_by_the_call)`). Two functions
that only call each other still print as `void`. A result is then judged at its
last copy, which upstream walks past: the copies count toward no depth limit, and the
store of `o = *p; *p = o + 1; return o;` or the compare of `a > b ? a : b`, which read
the same value, do not count against it.

Upstream looks through these copies when it scores the arguments of a call, too. kuna
does so only on the way to a RETURN (`funcdata_varnode.rs (moved_result)`): an x87
argument is popped into its stack slot, so a call's float that is stored there is one
(`g(ldexpl(x, 2))`), and the exchanges between several of them would reach the depth
limit.

A RETURN reached only along branch edges whose conditions literals already
decide the other way is not scored
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (never_reached)`).
SPARC's `call` pcode keeps one for a `restore` in its delay slot
(`didrestore = 0; call; if (didrestore == 0) goto next; return`), and return
recovery runs before the rule pool folds it away. What it reads in `%o1` is the
call's clobber, so scoring it would fail the `%o1` trial of a function that
returns a `long long`. It is still rewritten with the other RETURNs.

Which of the two pieces is the high half is the ABI's answer, not the trial
order's. The trials sort in storage order, first register first, and the output
rule that matched them records whether it consumes the most significant piece
first. A `<join>` rule does by default on every big-endian target, because a
register pair holds a wide value the way a load from memory would put it there,
lower address (the high word) in the first register. PowerPC returns a `long
long` in `r3:r4` with the high word in `r3`, MIPS o32 in `$2:$3`, SPARC in
`%o0:%o1`, ARM big-endian in `r0:r1`, and AArch64 big-endian an `__int128` in
`x0:x1`, each with the high half first. The flag is the rule's, not the target's
endianness: `reversesignif` flips it, and AVR's gcc spec, little-endian, lists
`R25` first and joins with `reversesignif="true"`, so its `int` comes back with
the high byte in `R25`, the first register, too
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (ParamActive::join_pair_order)`).
Upstream joins the first register low everywhere, so on those ABIs a genuine
`long long` printed its halves swapped (`wide_mul` as `CONCAT44(low,high)`). A
little-endian rule without `reversesignif` never sets the flag, so its joins are
exactly upstream's. A cspec whose single join entry names the pieces itself (the
68000's `D0:D1`) never reaches the flag: its trials sort by their justified
offset, which already puts the low half first. Two-register *parameters* are
never joined at all (`ActionParamDouble` below is a no-op), so a `long long`
argument prints as its two registers in the ABI's order and no order assumption
applies there.

On those ABIs the (kuna) `bejoin` option decides the order
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (join_order)`):
`off` joins every pair first register low, as upstream does; `evidence` joins
in the ABI's order only on proof, from the function's own instructions, that
the RETURNs hand back one value twice a register's width; `callers`, the
default, also takes as proof a caller that reads the second register after
the call (below); `on` joins in the ABI's order when the second register holds
a low word the function seems to return on purpose.

With `evidence` (and `callers`)
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin/evidence.rs (seed, proven)`)
the order is a fact about one function that its own RETURN and every call to
it must agree on, in any order and in any run: a whole `decompile-all`, a run
narrowed by `--functions` or `--addr`, `--jobs N`, a single `kuna decompile`,
a Ghidra or web session. So it is decided from that function's instructions
alone. Before any pipeline runs, the driver walks the raw p-code of the
function and of every function it calls directly. Each function is walked
at most once per image (the verdicts are cached on the `Architecture`, and,
like the other per-image callee probes, kept for the session: a host that
patches bytes does not retake them), and return recovery and the call-output
seams both read the verdict for the entry they concern. A call
`ActionDeindirect` resolves only mid-pass (a constant-propagated function
pointer, a `-mlong-calls` call through a register) asks about a callee with
no verdict at hand and reads it as not proven; after the pass the driver
takes that callee's verdict, and if it is proven runs the pass again with it
(`missed_proven`), so the call still reads the verdict of its callee alone.
The model's pair is
the first two general registers of its output list when its `<join>` rule
puts the first one high (`r3:r4`, `$2:$3`, `%o0:%o1`, `r0:r1`, AVR's `R25:R24`,
AArch64 big-endian's `x0:x1` for a 16-byte value); on any other model nothing
is walked and nothing changes.

The walk follows every path from the entry to a RETURN, to a branch into
another function's entry (a tail call), or to a call that does not return,
over symbolic values (a register's value at the entry, a literal, an
operation on values, a load named by its address and size, what a direct or
indirect call left in one of the pair's two registers, or an opaque value:
another register's clobber, a partly written register), taking a branch whose
condition folds to a literal one way only (SPARC's `call` p-code keeps a
RETURN for a `restore` in its delay slot behind `didrestore == 0`, never
taken) and starting from the processor's tracked register values. A call
keeps the registers the model says it leaves alone. A store into the
function's own stack frame (an address that is the entry stack pointer plus
a literal, also through a frame pointer copied from it) is remembered on its
path, and a later load of exactly that slot names the value stored there, so
a value spilled across a call and reloaded is still that value; a store
through any other pointer leaves the remembered slots alone.
An `int` worked out from the high half of a 64-bit temporary can leave the
temporary's low half in the second register, and then compiles to exactly the
bytes of the `long long` that returns the temporary whole: `umull r1,r0,r1,r0`
on ARM big-endian is both `((u64)a * b) >> 32` and `(u64)a * b`, and `addc
4,4,6; addze 3,3; add 3,3,5` on PowerPC is both `(a + b) >> 32` and `a + b`.
No reading of those bytes tells the two apart. So the pair joins in the ABI's
order only when every path's RETURN holds, in the pair, with both registers
written by the function and neither read again before the RETURN by another
instruction, one of:

* a sign extension: the first register is the second register's value
  shifted right arithmetically by all but one of its bits (`mr 4,3; srawi
  3,3,31`), the shift instruction (with the carry it computes for nothing) the
  value's only reader;
* a zero extension: the first register is a literal zero, and nothing reads
  the value;
* the two halves of one product of two extended words: the first register the
  product's high half (`SUBPIECE(p, 4)`, or `SUBPIECE(p >> 32, 0)`), the
  second its low half made by an instruction of its own and read by nothing,
  either a separate low product of the same two words (PowerPC's `mullw`
  beside `mulhw`) or a move out of the register the multiply left it in
  (MIPS's `mflo` beside `mfhi`, ARMv6's `umull r2,r3,r1,r0` then `mov
  r1,r2`). A low half the multiply itself writes into the second register
  (ARMv7's `umull r1,r0`, SPARC's `umul %i1,%i0,%i1`), or that only a
  register window's `restore` carries there, proves nothing: the instruction
  writes it whether or not the function returns it;
* the two words of one object read from memory: two loads of adjacent words
  of one base (`lwz 4,4(3); lwz 3,0(3)`, `ldmia r0,{r0,r1}`, a field, a
  global, an array element), the high word's at the lower address, or the
  two halves of one load twice a register's width (SPARC's `ldd [%i0],%i0`),
  the low word read by nothing but moves and stores into the stack frame,
  where a load of a slot such a store filled is the low word too, so an
  instruction that reads the reload reads the low word (gcc -O0 keeps
  `int lo = v` in a stack slot and passes it on from there). An `int` that
  returns one word of a 64-bit object loads only that word (the other load is
  dead, and gone at -O1 and up), and an `int` truncation that reloads a stack
  temporary loads the words the other way round (clang -O0's `lwz 4,12(31);
  lwz 3,16(31)` for `(int)t`). A volatile object is the exception:
  `return *(volatile long long *)p >> 32` must load both words and compiles
  to the bytes of `return *p` with gcc and clang at -O1 and up, through a
  pointer or of a global, as does `a = r[0]; (void)r[1]; return a;` over two
  volatile words (ARM big-endian clang, MIPS gcc); both read as the `long
  long`, and their callers that read only the first register still read the
  high word;
* the pair one direct call handed back, the call's first register in the
  first and its second in the second, the second moved back into place by the
  function itself after the call, through another register or a stack slot
  (`bl wid; mr 30,3; mr 31,4; bl ext; mr 3,30; mr 4,31`), on condition that
  the call's callee is proven: an `int` that returns the call's high word
  keeps only the first register across the next call, and one that returns
  it at once (`return wid(x) >> 32`) leaves the second where the call put it,
  the code of `return wid(x)`.

Some path ends need not prove the value wide but must not contradict it: a
pair one direct call left where it put it, on the same condition that its
callee is proven, and two literals (`return p ? *p : 0`). A tail branch to a
function's entry proves the value wide when its callee is proven (a compiler
emits a sibling call only when the caller returns the callee's value
unchanged). A function is proven when every path end proves or fits, at least
one proves, and every callee those ends depend on is proven; the driver takes
those verdicts first, walking each function still once per image, and a
function whose verdict depends on its own, through any chain of callees, is
not proven, whichever function of the cycle is asked about first. When the
high register's latest writes moved in the value it already held, directly or
out of a stack slot it was stored to, more times in a row than the low
register's, or only the low register's did, the RETURN proves only by the
first three shapes: gcc -O0 lowers `(u32)(v >> 32)` of a reloaded 64-bit
temporary as `ldmia r1,{r0,r1}; mov r3,r0; mov r0,r3` on ARM big-endian, or,
with the `int` kept in a local, `mov r3,r0; str r3,[fp,#-20]; ...; ldr
r3,[fp,#-20]; mov r0,r3`, which leaves both loaded words in the pair, the
second where the reload put it. A RETURN whose two registers were otherwise
both moved back hands back the pair the function held, and is judged by what
that pair holds: gcc -O0 returns a `long long` local it spilled a call's pair
to as `str r0,[fp,#-12]; str r1,[fp,#-8]; ...; ldm r3,{r2,r3}; mov r1,r3; mov
r0,r2`, and `return g()` as `mov r3,r1; mov r2,r0; mov r1,r3; mov r0,r2`, and
clang keeps the pair in `r4:r5` across a call only one path makes (`if (v < 0)
ext(); return v;`), and clang -O0 first copies a call's low word out and back
(`mov r2,r1; mov r1,r2`) before it stores a `volatile long long` local it
returns. An `int` that returns the high word has no reason to move the low
word back, except as part of the whole pair: gcc -O0 moves a libcall's pair
back whole the same way before it works on it, so on ARMv5, which calls
`__atomic_load_8` for it, `(u32)(__atomic_load_n(p, 0) >> 32)` moves `r0` back
once more than `r1` (`mov r1,r3; mov r0,r2; ...; mov r3,r0; ...; mov r0,r3`).

Every read counts, on every path, a path that ends in a call that does not
return included: gcc -Os hoists an error path's computation into a branch
delay slot (`beqz a0; addiu v1,a1,1` before `jal exit`), so the RETURN of
`return 0` finds a value in `$3` that only the path calling `exit` reads, and
that value is no zero extension. An extended value must be made on purpose:
computed by the function, or another register's argument moved there, read
through zero and sign extensions; not a literal, not the second register's own entry value
(`srawi 3,4,31` is both `(long long)b` and `b >> 31`), not a load (a volatile
read, `(void)*p; return 0;`, leaves what it read in `r4` beside the zero on
PowerPC -O2 and in `$3` on MIPS gcc -O2), not a call's result or clobber, not
a piece of a wider value. A call reads every argument register holding a
value the function put there. A loop on the way to a RETURN, an indirect
jump, a branch into another function's entry (a tail call), an operation
given no register inputs, an undecodable instruction, or a walk over its
budget (64 paths, 20,000 p-code operations) proves nothing, and so does an
"entry" whose first instruction calls itself, the placeholder an unrelocated
call in an object file leaves behind (stopping there keeps the walks of an
object full of them cheap). Every other pair
keeps the first-register-low join, which C's truncation reads as the right
`int`, and a genuine `long long` there still prints with its halves swapped:
a 64-bit sum or difference (`addc 4,4,6; adde 3,3,5` on PowerPC, `adds
r1,r3,r1; adc r0,r2,r0` on ARM big-endian and `addcc`/`addx` on SPARC are
both `a + b` and `(a + b) >> 32` at -O1 and up), a product the multiply writes
whole (`umull r1,r0,r1,r0`), a value a call of an unproven callee hands back,
and one a proven callee's call leaves in place on every path.

A load of a frame slot a store on the same path filled is the value stored
there, not a load, so a sign or zero extension of an argument the function
spilled and reloaded is made on purpose. That is how gcc and clang -O0 widen
an argument after a call: `long long widen(int x) { ext(); return x; }` is
`stw r3,8(r31); bl ext; lwz r4,8(r31); srawi r3,r4,31` from clang on
PowerPC (`lw $3,..; sra $2,$3,31` on MIPS, `ldr r1,..; mov r0,r1,asr #31`
on ARM big-endian, `lduw [%fp-4],%i1; sra %i1,31,%i0` on SPARC, #815), and
gcc moves the reload through other registers first; its `unsigned`
counterpart is the reload beside `li r3,0`. clang's shift reads the reloaded
second register after it is written, which otherwise refuses the RETURN: a
read of the low register by the one instruction that last wrote the high
register is allowed when the low register holds such a reload and the high
register is its sign. A `long long` local the function keeps in two frame
slots and reloads to return (`long long t = x; ext(); return t;`, both
words reloaded at -O0) proves by the same two shapes over the values the
slots hold, the low word read by nothing but the extension, stores into the
frame and the argument registers of a call. An `int` at -O0 reloads a
spilled value into the first register (`lwz r3,8(r31); srawi r3,r3,31` for
`ext(); return x >> 31;`, and `(int)(t >> 32)` of the same local reloads only
its high word), and gcc -O0's `(u32)(v >> 32)`, which reloads both words and
moves the first back, still proves nothing (the moves above).

Two shapes leave such a reload in the pair of a function that returns no
`long long`, and the walk refuses both. A store of a register pair reads
both of its registers: clang -O0 on SPARC builds `long long t = y;` in
`%i0:%i1` and stores it with `std %i0,[%fp-16]`, which stores the eight-byte
register `i0_1`, so `void keep(int x) { int y = x; ext(); long long t = y; }`
returns with the reloaded extension in the pair and its low word read by the
store. Before, that store's read went unseen, and it also proved `void f(int
x) { long long t = x; ext(); g = t; }` at -O1 and up (`std %i0,[g]`) and two
SQLite `int` stubs at -O0 (`sqlite3_memory_alarm`, whose `std %i0` stores its
`long long` argument before it returns 0), which printed an argument as the
value; they now keep the first-register-low join. And a reload proves nothing once a load into either
register of the pair, since the last call, was overwritten before anything
read it, a read the function throws away: gcc reloads a discarded `volatile
long long t = x;` into `$2:$3` on MIPS and then sets `$2` (`lw $3,20($sp); lw
$2,16($sp); move $2,$zero` for `(void)t; return 0;`). A `void` function that
discards such a local and returns at once (`lw $3,..; lw $2,..; jr $ra`) has
the bytes of `return t;` and reads as the `long long`, as the volatile read of
memory above does. Built with gcc and clang for all four targets at -O0 to
-Os (gcc 10, 12 and 13, clang 14; PowerPC, MIPS, SPARC, ARM and Thumb big-endian),
the reloads newly prove none of 75 `int`, pointer and `void` look-alikes (a
spilled argument or a 64-bit temporary's high half shifted, stored, passed
on, widened into a local first, kept in an array or a struct, read through a
pointer, stored on one path, read after `setjmp` or `va_arg`, copied to
another local) but that `void`; the measurements are with the defaults'
summary below.

A call's two-register output joins in the ABI's order when its callee
is proven (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs
(call_join_order)`), so the call reads the value the callee's printed C
returns; a self-recursive call reads the function's own verdict. The one
other case is a pair the calling function hands back (`bejoinpass`, below):
the call also joins in the ABI's order when the function's own RETURN,
joined high word first, reads its two registers untouched in the same
places. A caller of a proven callee that reads only
the first register reads the value's high word, so the call is given the pair
as its output and the read becomes its high piece, `(int)((uint8)g() >>
0x20)`, rather than the whole of a narrower result, which C's truncation would
read as the low word
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin/evidence.rs (build_high_read)`).
A caller that reads only the second register goes through the arm below
(`build_partial_pair`), which needs more evidence about the callee and may
still print the register as a local nothing assigns, as before. A callee
whose bytes are not there (an import) is not proven, and a call kuna does not
resolve to its callee (an indirect call through a value it cannot follow, a
MIPS PIC call to a preemptible function through its GOT slot in a shared
object) reads no verdict, so both sides keep the old join.

A declared return type needs no proof: a DWARF, library or `--assert
prototype` 8-byte return locks the output, and the model places it in the
ABI's order in every mode (DWARF-described ARM big-endian and MIPS gcc
objects print every such `long long` right).

Against `off`, the default changes no function whose DWARF or source return
type is narrower than eight bytes over 698 objects of bash, cronie,
diffutils, dpkg, findutils, grep, kmod, libbsd, libedit, Lua, openssh, shadow
and sysvinit built for PowerPC, SPARC and ARM big-endian with clang and for
MIPS with gcc at -O0 and -O2, SQLite and zlib for the same four targets, and
every shape GH-904 lists built for each target at -O0 to -O3 and -Os, ARMv6,
Thumb-2 and MIPS PIC, with the callers placed before or after their callees
and decompiled whole, narrowed, with `--jobs 2` or one at a time; the
functions it changes return a 64-bit value and print it right, and their
callers read it right. Little-endian output is byte-identical. The memory and
call-pair shapes, measured the same way against the sign, zero and product
shapes alone, change 37 64-bit returns over the 20,759 functions of those
objects (getters such as kmod's `kmod_module_symbol_get_crc`, diffutils'
`file_position` and SQLite's `sqlite3_changes64`) and 6 `int` callers that
now read such a getter high word first, and no other function; over 32
builds each (PowerPC, MIPS and ARM big-endian with gcc and clang, ARMv7 and
SPARC with clang, -O0 to -O2 and -Os) of loads, struct copies, stack
temporaries and call results kept across calls, returned as a `long long` or
as one of its words, the only `int` that moves is the volatile read above.

With `callers`, the default
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin/callers.rs`), the
callers settle what the callee's bytes cannot. A call clobbers the second
return register, so a caller compiled against `int f()` never reads it after
the call; one that reads it before writing it reads the value's low word. A
function is also proven when one of its direct callers, on some path after the
call and before anything writes the register or another call clobbers it,
reads it in an instruction of its own: a move, a store, an operation, a
compare (`c_add` on PowerPC stores `r4` as the low word of a `long long`
global), or a call or tail branch to a compiler-runtime routine whose first
parameter is a 64-bit integer: libgcc's DI-mode routines (`__floatdidf`,
`__floatundidf`, `__divdi3`, `__udivdi3`, `__moddi3`, `__umoddi3`,
`__ashldi3`, `__lshrdi3`, `__cmpdi2`, `__clzdi2`, `__bswapdi2` and the rest
named in `kuna_bejoin::callers::PAIR_ARG_ROUTINES`) and the ARM run-time
ABI's `__aeabi_l2d`, `__aeabi_ul2d`, `__aeabi_ldivmod`, `__aeabi_uldivmod`,
`__aeabi_llsl` and their kin, found by the names in the image's symbol table
(an object's undefined symbols included). PowerPC, SPARC and ARM pass that
argument in the two return registers, high word first, so `(double)add64(a,
b)` is `bl add64; bl __floatundidf` and `add64(a, b) / c` is `bl add64; mr
5,..; mr 6,..; bl __udivdi3`, with the pair untouched: the routine reads the
second register as its argument's low word, which a caller compiled against
an `int add64()` could not pass. MIPS o32 passes it in `$4:$5`, so the
caller there moves the pair, which is a read already, and the routines are
not looked up. Any other call (an argument the next callee may not take,
including a function of the image or an import taking a `long long`, whose
parameter types the scan does not know), a RETURN, a
branch, a register window's copy of every register, a register XORed with or
subtracted from itself do not read it, nor does an instruction none of whose
writes outside its temporaries, stores, loads or branches depends on the
register's value:
the dependence follows each of the instruction's operations, except that one
over the same varnode twice (`x - x`, `x < x`) depends on nothing and a sum
keeps the register's multiple, so terms that cancel depend on nothing. gcc's
PowerPC `subfe 4,4,4` makes `xer_ca - 1` and only names `r4`, and SQLite's `int
sqlite3FindInIndex` and `growOp3` read as wide that way, with the `int` and
pointer callers whose own proof waited on them. Neither does a store of two or
more registers or of a register pair once the path has taken a branch: gcc
merges two stack stores into SPARC's `std %o0,[%fp-0x138]` (or ARM's `stm`)
at a join where the second word is dead on the path from the call, and
SQLite's `int pager_write` read as wide that way. Right after the call such a
store is a read (`call f; nop; std %o0,[%fp-16]` at -O0). The delay slot of a
conditional branch (SPARC, MIPS) does not read it either, unless the branch's
own condition does (`bnez $3`): the delay slot filler moves an instruction
there from the branch target, so what it reads holds on that path only (gcc
fills `bne` with the target's `std %o0`, whose `%o1` is dead on the path that
falls through, and SQLite's `int sqlite3VdbeCheckFk` read as wide that way).
A call that kuna does not know never returns is followed by unrelated code,
which may read the register for a value of its own: gcc compiles `if (c == 5)
{ f(a, c); __builtin_unreachable(); } return b + c;` on PowerPC as `bl f`
followed at once by the `add 3,5,4` that the `bne` reaches, where `r4` is `b`
(gnulib's `error` with a constant status compiles the same way), and on ARM a
literal pool laid out after such a call decodes as `andeq r0,r1,..`. So a site
gives no evidence when its fall-through reaches, before any branch, an
instruction another branch of the caller targets, when a branch after the
call tests a flag that nothing set since the call (a call clobbers the flags),
or when the caller jumps through a register (a jump table may reach the code
after the call; Lua's `luaV_execute` and bash's `param_expand` give no
evidence this way). Nor does a site whose walk reaches a word the caller loads
as data (its PC-relative literals: on big-endian Thumb the literal pool after
such a call holds `0x00080123`, whose first halfword decodes as `movs r0,r1`),
or whose fall-through reaches, before any branch, the target of a direct call
anywhere in the image (with the local symbols discarded, `strip -x` or
`-Wl,-x`, a static function's entry lies inside the extent of the function
before it, and its first instructions read its second argument; a path that
branches to such a target is a tail call and ends there), nor any site in a
symbol named `f.cold` or `f.cold.N` (gcc's hot/cold partition,
`-freorder-blocks-and-partition`, puts the rare blocks there and enters each
from the hot part, so the block after a call need not follow it). A
function's extent also ends where the size its symbol table states for it
does (`st_size`, which the object bootstrap hands over beside the symbols),
so a walk never leaves the function the call is in: with the local symbols
discarded, the static function after `bl hi; __builtin_unreachable()` that
only a pointer or another function's tail call reaches (`add 3,3,4`, its
second argument), and the rare part of a hot/cold split whose `f.cold`
symbol went with them (`mr 3,4`), lie past the size, and a site in such a
part lies in no function at all. A symbol with no stated size runs to the
next symbol, as before. Nor does a
site whose walk reaches a C++ landing pad on any path: gcc and clang lay the
`catch` block out right after `f(); __builtin_unreachable();` inside a `try`,
and the unwinder enters it with the exception's selector in the second return
register (`bl hi; cmplwi 4,2` on PowerPC, `bl hi; cmp r1,#1` on ARM). The pads
come from the image's exception tables, which the object bootstrap hands over
as the sections `.eh_frame`, `.gcc_except_table*`, `.ARM.exidx*` and
`.ARM.extab*` at the addresses the loader maps them to, an object's relocated
layout included
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin/landing.rs`): each
FDE whose CIE carries an `L` augmentation points at an LSDA whose call-site
records give the pads, as offsets from the function or from the LSDA's own
base; on ARM each `.ARM.exidx` entry whose `.ARM.extab` data opens with a
personality routine has its LSDA after the unwind opcodes, compact entries have
none, and one whose descriptor list is not empty (another compiler's handler
table) is not understood. A caller whose own LSDA does not decode, or names a
pad outside the code, gives no evidence. No caller gives any in an image that
has C++ exception tables (an LSDA, a `.gcc_except_table` or `.ARM.extab`
section, or a symbol such as `__gxx_personality_v0`, `_Unwind_Resume` or
`__cxa_begin_catch`) this cannot place: an FDE with an LSDA for an address
outside the code (an object whose FDE relocations the loader cannot apply),
tables that do not parse, no `.eh_frame` or
`.ARM.exidx` section at all, a front end with no section table, or `setjmp`
unwinding (`_Unwind_SjLj_*`), whose pads a dispatch the tables do not name
reaches. A zero length word inside `.eh_frame` (the terminator of one linked
object's records, when another object's follow it) is skipped, not taken for
the section's end, since the unwinder's binary-search table still finds the
FDEs after it. An ARM compact entry kept in `.ARM.extab` counts as having no
pads only when its descriptor list is empty (a zero word right after its
unwind opcodes, for `__aeabi_unwind_cpp_pr0` as for `pr1` and `pr2`). The
LSDAs' call-site tables are read within a budget of eight times the
exception-table sections' size plus 1 MiB; tables that declare more make the
image blind, so lengths a hostile image declares cost time linear in its
tables, not in its tables times its functions. A caller whose RETURN the register
reaches untouched (`return f();` in a function that keeps a frame, so it is no
tail call, and SPARC's `call f; restore`) proves `f` once that caller is
proven itself, which for such a caller means by its own callers: the path
that hands the pair back leaves its own proof waiting on `f`. The first 16
call sites of a callee, by address, are read. So a 64-bit sum (`addc 4,4,6; adde 3,3,5` on PowerPC, `addu`
and `sltu` on MIPS, `addcc`/`addx` on SPARC, `adds`/`adc` on ARM big-endian),
ARMv7's single `umull r1,r0,r1,r0`, `smull` or `umlal`, and a wrapper that
returns a callee's `long long` through its frame join high word first wherever
a caller stores, compares, adds or moves both words, while the `int` that
returns their high word, whose callers read only the first register, keeps the
first-register-low join.

The read is evidence only if the call clobbered the register. gcc's IPA-RA
lets a caller keep its own value there across a callee in the same unit that
never touches it (ARM gcc -O2 compiles `int c(int a, int b) { return keep(a,
b) + b; }` as `bl keep; add r0,r1,r0`), so the callee must write the register:
in an instruction of its own, through an indirect or unknown call (which the
ABI lets clobber it), or through a direct callee or a function it branches
into that does, searched to 32 functions. A function with a register window
writes it as its caller sees it only by writing the register its `restore`
moves there (`%i1`), and its calls do not count. A function whose first
instruction stores the register (one that saves the argument registers to give
them back, as `__gnu_mcount_nc`'s `push {r0-r3,lr}` does) proves nothing. The
callee must also start a symbol of the image's own symbol table and its
instructions must reach a RETURN or a branch into another function (a caller
of a function that does not return lays out unrelated code after the call),
and a callee kuna knows does not return is not asked.

Mode independence needs the callers to be found the same way in every run, so
neither the symbols discovery added nor the Listing are used: the call sites
come from one scan of the image's executable read-only bytes, once per image,
for the direct-call encodings (PowerPC `bl`/`bla`, MIPS `jal`/`bal`, SPARC
`call`, ARM `bl`/`blx` and the Thumb pair, both byte orders on a `LEBE`
image) whose target starts a symbol, and each site is decoded again before it
is read, so a data word that happens to encode such a call is dropped. The
function holding a site is the symbol whose extent (to the next symbol)
contains it, and the walk after the call stays inside it. MIPS PIC code (gcc's
and clang's default, `-mabicalls`) calls through the GOT instead:
`lw $25,%call16(f)($28); jalr $25`, or for a local function a page entry that
an add completes (`lw $25,%got(f)($28); addiu $25,$25,%lo(f)`, clang's
`lw $1,%got(f)($17); addiu $25,$1,%lo(f)`). Such a `jalr $25` is a call to
the function the GOT entry names when the load is the nearest earlier
instruction that writes `$25` (or the add's source), within eight
instructions with no control transfer between, and its base register holds
the GOT pointer: the value the caller's prologue, read over literals and
`$t9` (the entry, on a PIC call) up to its first control transfer, leaves in
`$gp` (`lui $28,%hi(_gp_disp); addiu $28,$28,%lo(_gp_disp); addu
$28,$28,$25`) or, for clang, in the register its first sum of a literal and
`$t9` writes. The register may be written again only by a load from a
frame slot the function saves it to: `$gp` (gcc's `.cprestore` slot)
anywhere, another such register only where the function then returns before
any other control transfer; a store conditional into it (`sc`) is a write
like any other.
The entry is read from the image at the GOT pointer plus the load's offset (a
linked image's GOT, or the one an object's layout makes), and the site gives
no evidence when a branch of the caller lands between the load and the call.
MIPS has one more instruction that names the second register without reading
its value: an unaligned word load is a pair (`lwl $3,0($2); lwr $3,3($2)` on a
big-endian target), each half merging memory into the register, and the two
together overwrite it. A `lwl` or `lwr` whose other half follows it, before
any control transfer, from the same base three bytes along, writes the
register and reads none of it (gcc copies an unaligned struct field into `$3`
right after a call; SQLite's `int sqlite3PagerWrite` and `void
vdbeMemClearExternAndSetNull` read as wide that way in a PIC build). The walk keeps, on
each path, what the branches it took decided about the one-byte flag registers
and the conditions it tested, so instructions that one condition skips are
skipped together: ARM's `cmp r3,#0; ldrne r1,[sp,#0x1c]; orrnes r2,r1,r0`
never reads a stale `r1`, and SPARC's `call` p-code reads `didrestore`
written in its own delay slot. An image without a symbol table (or an XML
image, which has no section table) proves nothing this way, and only 32-bit
big-endian PowerPC, MIPS, SPARC and ARM are scanned (AVR's and AArch64's pairs
are left to `evidence`). The register-window test counts copies of registers
of the pair's width, so ARM's flag-setting instructions, which copy four
one-byte flags, are no window. The verdict is the least fixed point of the
three rules (proven on its own once the callees it waits on are, a caller's
read, a proven caller handing the pair back) over the functions it reaches, up
to 32 functions and 48 call sites, following a pair back through at most two
callers in a row
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin/evidence.rs
(by_callers)`). Each fact it reads is a function of the image alone, cached
per image, and only the function asked about keeps its verdict, so a whole
`decompile-all`, `--functions`, `--jobs N`, a single `kuna decompile` and a
project export print every function the same way.

Against `evidence`, every function the callers newly prove over 2,241
objects returns eight bytes by its DWARF or source type (1,570 of them), and
no function's own return type changes width. Over the same 813 big-endian
objects (20,759 functions) 250 functions in 44 objects change: those whose
DWARF return is eight bytes now return or read a 64-bit value high word first
(Lua's `posrelat` and `luaV_div`, bash's `expr.c` evaluators, grep's
`add_count`, kmod's `elf_get_uint`, diffutils' `file_position`), and the `int`
functions that call them read their words the right way round. In two static
PowerPC SQLite shells linked with glibc (`-O2` and `-Os`, 8,117 functions)
the 75 functions the callers prove return eight bytes by their DWARF type or
are libgcc's and glibc's 64-bit routines (`__divdi3`, `strtoull`, `lseek64`,
`__time64`). The four SQLite objects (6,010 functions) change the same way
(`sqlite3VdbeIntValue`, `memIntValue` and
`sqlite3BtreeOffset` return high word first, and `sqlite3_column_int` returns
`(unsigned int)memIntValue(v)` where it lost the word). Reading MIPS PIC calls
through the GOT, over 16 gcc PIC shared objects (SQLite, Lua, zlib and the
authored shapes, -O0 to -O2 and -Os), every function the callers newly prove
(47) returns eight bytes by its DWARF type, as Lua's `lua_tointegerx` and
`luaL_checkinteger` do, and the three SQLite functions an unaligned load had
proven (`int sqlite3PagerWrite`, `int sqlite3VdbeMemFinalize`, `void
vdbeMemClearExternAndSetNull`) no longer are. Over 1,428 authored objects (sums,
differences, negations, shifts, `umull`/`smull`/`umlal` products,
accumulations, loads, wrappers and chains, each beside the `int` over its high
word, constant divisions, volatile high-word reads, MIPS -O0 `>> 32` and
IPA-RA callees, at -O0 to -O2 and -Os with gcc and clang, as objects and
linked) no function whose source return type is narrower than eight bytes
returns more, and the 64-bit ones that change print their value high word
first. A caller that passes the pair straight on to a compiler-runtime
routine proves it (above); one that passes it to any other function (`bl f;
bl use64`), and a `long long` none of whose callers reads its second
register, stay as `evidence` prints them.

A pair proven either way is the function's output even where return recovery
alone would leave its second register out
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (keep_proven_pair)`).
Upstream's `onlyOpUse` takes a register whose value also reaches another of
the RETURN's output registers for a temporary of that one, and on MIPS that
is how clang builds a 64-bit value: `addu $3,$7,$5; sltu $2,$3,$7` computes a
sum's low word in `$3` and its carry from it, and `addiu $3,$4,1; sra
$2,$3,31` widens `x + 1` from `$3`. Both printed as an `int` that dropped the
low word, though their callers store both words. Once the trials are checked,
a function that `evidence` or `callers` proves keeps both registers of the
model's pair when each is one trial and every live RETURN reads both as values
the function wrote. A register that holds what a call left there (an indirect
creation, which the output model never joins into a pair), or that some path
brings to the RETURN still holding its entry value, keeps the old outcome
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (written_on_every_path)`);
`callwide`'s retained pair goes through the same test without that
restriction. A function no proof covers keeps the `int`: its bytes are those
of an `int` that leaves a scratch value in the second register, which `int`
functions often do: over the 355 images below, keeping every pair whose two
registers the function writes would turn 2,321 `int` and 1,325 `void`
functions into 8-byte returns for 155 real ones. Over 355 gcc and clang MIPS
images with their DWARF stripped (zlib, Lua and authored shapes, -O0 to -O3
and -Os, big- and little-endian PIC shared objects and big-endian non-PIC
objects) and four SQLite builds, 219 functions whose DWARF type is eight bytes
now return it where they printed an `int` or a `bool`, two SQLite functions
that printed `void` return their `int`, four that printed `unsigned int` for
a `void` return nothing, and no return moves away from its DWARF type.
PowerPC has the same shapes (`addi 4,3,1; srawi 3,4,31` for `x + 1` from gcc
and clang): over 250 gcc 13 and clang 14 PowerPC images (the same sources,
-O0 to -O3 and -Os, PIC shared objects and non-PIC objects), 54 functions now
return the eight bytes their DWARF type says where they printed four, and
none moves away. Little-endian MIPS, ARM, SPARC and x86 images, and the
big-endian MIPS and PowerPC glibc and `ld.so` and MIPS busybox among angr's
test binaries, print byte-identically.

A function that hands such a pair back from a call is judged on both sides
of the pair, and the (kuna) `bejoinpass` option makes the two agree
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoinpass.rs`). Return
recovery joins a function's pair by that function's own verdict and the call's
output by its callee's, so a pair passing from one to the other unchanged
could be joined in both orders at once. `u64 w(..) { return add64(..); }` on
MIPS o32 is `jal add64; nop; lw $31,..; jr $31` (on PowerPC `bl add64; ..;
blr`): `passthrough`'s tail-return claim gives `w` the callee's two
registers, the call reads proven `add64` high word first, and `w`, with no
proof of its own, joined its RETURN first register low, printing
`CONCAT44((int)v1,(int)(v1 >> 0x20))`, the callee's value with its halves
swapped. The other way round, a function its callers prove, or one declared
eight bytes, that returns what an unknown callee left in the pair (a MIPS PIC
call through the GOT, a call through a function pointer, a PowerPC tail call
into an unproven callee) joined the call first register low under a RETURN
joined high word first, and printed the same swap.

A side with a proof now fixes the order of both. When the calling function's
RETURN is joined high word first and reads a call's two output registers
untouched, through moves and phis, as its own high and low words, the call's
pair joins in the ABI's order too
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoinpass.rs (call_order)`):
the bits are the same, and the function returns the call's value as it came
(`v1 = (*hook)(); ext(); return v1;`). When a function with no proof of its
own hands back, at every live RETURN, the pair a call to a proven callee left
there untouched (the call's two indirect creations, or the most and least
significant words of the eight-byte output it was already given), the pair
is the callee's value
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoinpass.rs (settle_return)`).
Its bytes are also those of `u32 hi(..) { return add64(..) >> 32; }`, which
compiles to the identical instructions, and nothing in the function tells the
two apart. `whole`, the default, reads the function as the callee's whole
value joined high word first, `return add64(..);`, which is right for the
wrapper and too wide for `hi`. `high` keeps the function's first register
alone, the callee's high word, `return (int)((uint8)add64(..) >> 0x20);`,
which is right for `hi` and too narrow for the wrapper. Under `whole` too, a
RETURN whose first register went through more moves than its second keeps
the first register alone: that is gcc -O0's lowering of `(u32)(v >> 32)`
after it moves the call's pair back (`mov r3,r0; mov r0,r3` on ARM
big-endian), the same signal that keeps such a pair from proving the function
above. A caller that reads
the second register (`bejoin callers`), or a declared, DWARF or `--assert
prototype` 8-byte return, proves the function and joins its pair whole, high
word first, in either mode.

Under `whole` (with `bejoin callers`) the settled function is also proven
for its callers, so the two sides cannot disagree: the evidence walk counts a
function every path end of which hands back the pair a direct call to a
proven callee left in place, or two literals, with at least one such call, as
proven once those callees are and one of its direct callers reads its first
register after the call, read the way the second register's readers are
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin/evidence.rs
(hands_back_whole)`, `callers.rs (reads_first)`). The read is what tells it
from `void f(..) { g(..); }`, which compiles to the same bytes and whose
callers read nothing; such a function with no reader stays as `bejoinpass`
settles it from its own return. The read does not tell it from `u32 hi(..) {
return add64(..) >> 32; }`, whose callers read the first register too:
`whole` reads `hi` as the callee's whole value, as before, and its callers
now read that value's high word, `(int)((uint8)hi(..) >> 0x20)`, the bits
`hi` returns, where they printed `hi(..)`, which C reads as the low word. An
`int` wrapper that truncates (`int w(..) { return add64(..); }`) moves the
low word into the first register (`mr 3,4`) and hands back no pair. A caller
in the image that reads only the function's
first register (a sign test, `if (w() < 0)`) then reads the value's high
word, `(long long)w() <= -1`, as it does for any proven callee. Before,
it joined that call first register low and printed `(int)w()`, which C reads
as the low word of the value `w` returns, while the machine tests the high
one (clang -O2 on MIPS o32 and PowerPC, which keep a frame for `return
add64(..)` instead of a tail call). For a function proven either way whose
RETURN hands back a proven callee's pair, the two registers stay the
function's output even when they reach it as the call's indirect creations,
which the output model otherwise never joins (an -O0 wrapper that reloads its
arguments, `ldr r0,..; ..; bl add64; mov sp,r11; ldmia sp!,{r11,lr}`, which
no tail-return claim covers, printed `void w(..)`, or under a whole-image run
`unsigned int w(..)` with its caller's read), unless its first register went
through more moves than its second. Under `high` and `off` the function stays
unproven: `high` prints the whole `int` `w` returns, which its callers read
as such, and `off` leaves each side to its own verdict, as before. The
verdict depends on the mode, so changing `bejoinpass` mid-session drops the
verdicts taken (the call-site facts stay). Only a pair of two four-byte
registers is judged (PowerPC, MIPS o32, SPARC and ARM big-endian), and only
under `bejoin evidence` or `callers`.

Over the 359 MIPS images above (SQLite included) and the 250 PowerPC images,
with their DWARF stripped, functions printing the swapped
`CONCAT44((int)v,(int)(v >> 0x20))` fall from 22 to 4 on MIPS and from 16
to 0 on PowerPC. Most were the second kind, a proven or declared function
returning an unknown callee's pair (`intarith`'s tail calls in Lua,
`sqlite3_column_int64`), which now return the call's value. The four left
join a 64-bit temporary of the function's own (gcc -O0 `umla_hi`) or a call's
pair the function keeps rather than returns (SQLite's `sqlite3VdbeExec`).
Every function `whole` and `high` print differently is one of the first kind
whose DWARF return is eight bytes: 22 wrappers with no caller in the image
(`i64 p8(int x) { return fw(x); }`, `u64 ret_g(u64 a) { return add64(a, 3);
}`), and 13 more in compiler-rt's builtins and 64 SDL3 sources built for MIPS
and PowerPC with clang 14 and gcc 12 and 13 (-O0 to -Os, PIC and non-PIC,
soft-float): `SDL_TellIO`, which returns `SDL_SeekIO(context, 0,
SDL_IO_SEEK_CUR)`, the `SDL_IOStream` size and seek callbacks, and soft-float
`__floatdidf`. `whole` prints all 35 at their DWARF width and `high` prints
each as `unsigned int`; no `u32 hi()` shape occurs in any of these images. In
big-endian MIPS and PowerPC glibc, libm, libgcc_s, libatomic, libgomp,
libstdc++ and `ld.so` from Debian 12 and Ubuntu 24.04, and angr's MIPS and
PowerPC test binaries, 59 images, the two print byte-identically. x86-64,
i386, AArch64, little-endian ARM, MIPS and PowerPC64 images print
byte-identically, as do 51 ARM big-endian objects.

What the defaults (`bejoin callers`, `bejoinpass whole`) join high word
first, in one place. A pair joins in the ABI's order only on positive
evidence that it is one 64-bit value:

* a declared, DWARF, library or `--assert prototype` return of eight bytes;
* the function's own instructions: a sign or zero extension of a value it
  made (also spilled and reloaded at -O0), the two halves of one product
  whose low half has an instruction of its own, two adjacent words of one
  object it loads, or the pair a proven callee handed back that it moved
  back into place or branches to;
* a direct caller that reads the second register after the call (a move,
  a store, an operation, a compare, or passing the pair to a compiler-runtime
  routine that takes a 64-bit first argument), or a proven caller that hands
  the pair back;
* under `whole`, handing back at every RETURN the pair a proven callee left
  in place, once a direct caller reads the first register.

Three shapes have the bytes of one of these and read as the `long long`
although the source returns less: `u32 hi() { return g() >> 32; }`, which
is the whole wrapper's code (its callers read the high word, the value it
returns); `void f() { g(); }` compiled as a tail branch to a proven `g`; and
a `void` function that discards a `volatile long long` local it reloads
into the pair just before it returns.

Everything else keeps the first-register-low join, which is C's truncation
to the `int` in the first register, and a genuine `long long` among them
prints its halves swapped. These have no evidence by construction, because
an `int` compiles to the same bytes or nothing outside the function reads the
pair: a 64-bit sum, difference, negation or shift (`addc`/`adde`,
`addu`+`sltu`, `addcc`/`addx`, `adds`/`adc`) and a product the multiply
writes whole (`umull r1,r0`, SPARC's `umul`), all of which are also the `int`
over the temporary's high word; `x + 1` widened (`addi 4,3,1; srawi 3,4,31`,
whose shift reads the low register, as an `int`'s scratch can); a value built
from both words (`(u64)x << 32`, `(u64)hi << 32 | lo`, a swap of the words,
two literals); an argument pair handed back after a call (`ext((int)a);
return a;`); and any of these in a function no direct caller reads both words
of: one only exported, called through a pointer or a PIC call kuna does not
resolve, whose callers pass the pair straight on to a function whose 64-bit
parameter the scan does not know (`bl f; bl use64`, an import or a function of
the image), or that only an unproven caller hands back. Images without a
symbol table, or calls in a fully stripped image, give no caller evidence.
SPARC -O0 keeps a `long long` local in one eight-byte slot (`std %i0`;
`ldd`), which the reload shapes do not follow. gcc -Os on PowerPC ends a
function with a branch to `_restgpr_31_x`, which return recovery reads as a
tail call, so a `long long` there prints as that call. A wrapper no caller
reads at all is settled from its own return alone, because `void f() { g();
}` compiles to the same bytes: with a tail-return claim it returns the
callee's value, and without one (gcc and clang -O0 on PowerPC and ARM) it
prints `void`.

The reload, runtime-routine and whole-wrapper evidence, measured with DWARF
stripped against the rules before it: over SQLite built for PowerPC (gcc 12
and clang 14), MIPS (gcc 12, and clang 14 PIC), SPARC and ARM big-endian
(clang 14) at -O0, -O2 and -Os, five functions change, all eight bytes by
DWARF (`sqlite3_value_int64` at -O0 on PowerPC and ARM, which printed `void`,
the soft-float `sqlite3_value_double` beside it, and SPARC -Os `filterHash`,
whose caller hands its value to `__umoddi3`, which now also reads its
argument high word first); over 64 authored objects (the shapes above and
their `int` look-alikes, gcc and clang, -O0 to -Os, all four targets) the 53
functions that change return eight bytes; and 90 big-endian and 400
little-endian and 64-bit test fixtures print byte-identically. With the
register-pair store and the discarded load counted, SQLite's SPARC -O0
`sqlite3_memory_alarm` and `sqlite3_enable_load_extension`, both `int`, which
main proved through an unseen `std`, keep the first-register-low join; over
Lua 5.3 built for the same targets (gcc 10 and 13, clang 14, ARM and Thumb,
-O0, -O2 and -Os, 24 objects) only `luaL_len` changes, from `void` to its
eight-byte DWARF return; and over 300 authored objects of 156 shapes and
look-alikes for PowerPC (gcc 12 and 13, clang 14), MIPS (gcc 10 and 12, clang
14), SPARC (clang 14) and ARM and Thumb big-endian (gcc 12, clang 14) at -O0 to
-Os, every function newly proven returns eight bytes by DWARF except the `u32
hi()` wrappers, which `whole` already printed as the whole value, and the
`void` that discards a `volatile long long` local (two of the three shapes
above).

With `bejoin on`, the pair joins in the ABI's order only when its second
register holds a low word the function returns on purpose.
Ancestor realism makes a pair of any function whose second register reaches the
RETURN holding something, and a function returning one register often leaves
something there: SPARC's `restore` copies `%i1` back into `%o1` on every function
that opened a window, so `%o1` arrives holding the second argument, a scratch
value, or a byte the function stored; MIPS clang -O0 materializes a zero in `$3`
that nothing reads. Joined first register low, such a pair narrows back to the
first register wherever a later pass drops the phantom half (the
uncomputed-half repair below, a boolean or byte return, C's own truncation in a
narrow prototype), which is the right value. Joined in the ABI's order, every one
of those keeps the wrong register. So once the output map is derived, return
recovery walks the second register back at every live RETURN, through copies,
phis, indirects and the pieces heritage splits a register pair into (following
the byte offset of the low word), to where its value was made
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (classify)`):

* both registers the halves of one wider value (an 8-byte load, a product split
  by `mflo`/`mfhi`), which heritage did not merge from two: a wide value,
  whatever else the function does with it at that RETURN;
* the register's own entry value reached without an instruction that moves it,
  untouched or carried only by a register window's copies (a copy at an
  instruction that copies every general-purpose argument register, `save` and
  `restore`; `moves_register_window`): a leftover;
* a value also used for anything but the pair's RETURN slots (a store, a call's
  settled argument, a branch, an address, the stack pointer), one that reaches
  the first register
  other than through its sign (`sra 31`, the high half of its extension), a
  comparison (a carry or borrow) or as the other half of a wider value, or the
  first register's own value: scratch;
* what a comparison left behind: the first register holds a computed 0 or 1 (a
  comparison, a carry or borrow, a sign bit, a leading-zero count shifted down
  to its top bit, or 0s and 1s chosen between, by its possibly-nonzero bits), or
  a literal 0 or 1 at a function whose live RETURNs hold both (a boolean a
  branch chose), or the low word is a sum or difference (not a move spelled as
  adding zero, like SPARC's `restore %i0,%g0,%o1`) and the first register is
  more than one literal while no comparison, carry or borrow and none of the low
  word's own values reaches it. A 64-bit comparison computes the low words'
  difference or sum for its flags: ARM big-endian `return x >= 0x80000000ULL`
  leaves `0x7fffffff - lo` in `r1` beside the flag in `r0`, and a saturating
  `int` its clamped value in `r0` beside the same difference. SQLite's `v ==
  (int)v` on SPARC -O2 is `addcc %i1,%i2,%i1; addxcc %i0,0,%i0; cmp %i0,0; be`
  and then `restore %g0,1,%o0` on one path and `restore %g0,%g0,%o0` on the
  other, so `%o1` keeps `lo + 0x80000000`; PowerPC computes the same flag with
  `li 3,1` and `li 3,0` on two paths, or as `cntlzw 3,3; srwi 3,3,5`. The
  same check returns any literal, or a flag negated, shifted or offset, just as
  well: `if (v < INT_MIN || v > INT_MAX) return ERANGE; return 0;` on SPARC -O2
  is `addcc %i1,%i2,%i1; addxcc %i0,-1,%i0; cmp %i0,-1; bne` and then `restore
  %g0,34,%o0` or `restore %g0,%g0,%o0`, and PowerPC -O1 turns `v == (int)v ?
  -1 : 0` into `addc 4,4,5; addze 3,3; cntlzw 3,3; srwi 3,3,5; neg 3,3`. So a
  low word that is a sum or difference (`0 - x` counts; `x + 0` and `x - 0` are
  moves) is also a comparison's leftover when its carry or borrow -- a
  comparison of nothing but its operands and itself, through copies and
  truncations (`addcc`'s carry of `op1:4` and `op2:4`, MIPS's `sltu` of the sum
  against an operand) -- reaches a conditional branch or the first register,
  and the first register is worked out from comparisons and literals alone: a
  literal, a value with at most one bit that can be set, or such values
  negated, inverted, offset, shifted, masked, added or chosen between. A
  choice's input that the branch on its edge has just tested equal to a
  literal counts as that literal (ARM big-endian `adds r1,r1,#0x80000000; adcs
  r0,r0,#0; movne r0,#22` returns the `adcs` result only when it is zero). The
  sum's own carry is never one of those flags: a real 64-bit sum adds it into
  its high word (`(u64)n + ((n + 7) >> 3) + 5` is the sum of two carries
  there), while the range check only tests it. The halves of a real 64-bit sum
  or difference are tied by its carry, and a `long long` whose high word is
  only a carry (`(u64)a + b`, the same code as the `int` carry test) reads as
  the comparison
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (computed_flag,
  carry_free, carries_of, tests_carry, of_flags)`);
* an `int` truncation of a stack temporary: both registers loaded from
  adjacent words of one stack object (the entry stack pointer plus literals,
  through a frame pointer), the first from its less significant word. clang
  -O0 spills a 64-bit value to two stack words and reloads both for `(int)(c ?
  a : b)`, `(int)MIN(len, INT_MAX)` or an absolute value truncated to `int`,
  the low word into the first register (`lwz 4,12(31); lwz 3,16(31)` on
  PowerPC); the `long long` reloads the same words the other way (`lwz
  3,12(31); lwz 4,16(31)`). Two words that are each the home a register's own
  argument was stored to and is reloaded from are two values, not one object:
  -O0 `((u64)a << 32) | b` reloads `a` and `b` from their homes, `b` below `a`
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs
  (loads_low_word_first)`). This and the comparison tests apply only where one
  register holds a whole `int`, so AVR's byte pairs never take them;
* a division by a constant: the low word is the low half of a product at least
  two words wide, and the product's high half reaches the first register
  through a right shift by a literal on some path. A compiler divides by most
  constants by multiplying by a magic number and shifting the product's high
  half down, and ARM's `umull` and `smull` write the low half too: big-endian
  `a / 10` at -O0 is `umull r1,r0,r2,r3; lsr r0,r0,#3`, `a / 7` on ARMv6 and
  v7 is `umull r1,r2,r0,r1; sub r0,r0,r2; add r0,r2,r0,lsr #1; lsr r0,r0,#2`,
  and the signed `a / 3` is `smull r1,r0,r2,r3; add r0,r0,r0,lsr #31`. A
  remainder or any other value built from such a quotient counts the same. A
  `long long` product returns its high half as it is or with more terms added
  (`(i64)a * 3` adds the high word's own product), never shifted down
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (divided_down)`).
  A divisor whose magic number needs no shift (`a / 641` and `a / 6700417` are
  a bare `umull r1,r0,r0,r1`) leaves exactly a product's registers and is not
  told apart; it is one of the shapes listed below that read as the `long long`;
* the high half of a 64-bit temporary held the reverse way round: the low word
  is a right shift by a literal of a value whose dropped bits reach the first
  register. ARM big-endian computes an `int` that is a 64-bit sum, difference
  or product shifted right by one in the reverse register pair, low half in
  `r0`: `(u32)(((u64)a + b) >> 1)` is `adds r0,r1,r0; adc r1,r2,#0; lsrs
  r1,r1,#1; rrx r0,r0`, `((u64)a * b) >> 1` is `umull r0,r1,r1,r0; lsrs
  r1,r1,#1; rrx r0,r0`, and clang -O0 shifts a 64-bit argument the same way
  (`movs r1,r1,lsr #1; mov r0,r0,rrx`). Bit 0 of `r1` moves into `r0` and the
  stale `r1 >> 1` stays behind. A `long long` shifted right moves the bit the
  other way, from the first register into the second, so its low word is never
  the bare shift. The first register reads a dropped bit when it reads the
  shifted value (or a copy or the same truncation of it) other than shifted
  right by at least as much; the walk back from it follows a stack reload to
  every value the function stores at that offset (-O0 keeps the result in a
  local). A shift that leaves only the top bit or the sign (`x >> 31`) is a
  value of its own: a saturated `long long` fills its low word with it beside
  the high word it came from
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (shifts_into_first)`);
* an `int` worked out from the high half of a 64-bit temporary, its low half
  left in the second register. When the low word is a sum or difference
  (through moves; MIPS's `move` is `or $3,$5,$zero`) whose carry or borrow
  reaches the first register, the first register must be that sum's high word
  itself: additions and subtractions of values no flag reaches and of no
  literal but zero (where the low word adds a literal too, the 64-bit
  literal's high half, as long as it is not added on top of a word that
  already holds the carry: `li 5,7; addic 4,4,5; adde 3,3,5` is `x +
  0x700000005`, `addic 4,4,5; addze 3,3; addi 3,3,7` is `(u32)((x + 5) >>
  32) + 7`, and a loop's accumulator, which holds an earlier turn's carry,
  may add one: coreutils dd's `records--`), each flag entering with the sign
  the low word's
  operation gives it, a carry added and a borrow subtracted (MIPS tests a
  difference's borrow as `a < a - b`, and a negation's may be spelled `b !=
  0`), read through copies, zero extensions, truncations (SPARC's `smul`
  truncates a 64-bit product), negated flags and the choices of a loop's
  accumulator. A shift, mask, product, literal or flag of the wrong sign on
  the way is a rework; a flag that reaches the first register only through
  a piece of a wider value counts for nothing. A flag is a comparison of nothing but the sum's operands and
  itself, read through copies and the pieces of a register pair heritage splits
  and joins (SPARC -O0 reloads a `long long` with `ldd` and adds its halves out
  of `%i2:%i3`). `(u32)((x + y) >> 48)` on PowerPC is `addc 4,6,4; adde 3,5,3;
  srwi 3,3,16` and leaves the low sum in `r4`; `-(int)((x + y) >> 32)` negates
  `adde`'s result, while a 64-bit `-x` (`subfic 4,4,0; subfze 3,3`, ARM's
  `rsbs; rsc`) negates a sum whose flag is a borrow and so keeps the sign
  right. With no carry between the two registers, the first register may not
  be a literal operation (a shift short of a sign fill, a mask, an offset, a
  negation, a product, an `or` or `xor` with a literal) on a value the low word
  never reads, nor on anything that value is worked out from by literal
  operations, rotates and stack reloads (PowerPC's `srwi` is `rlwinm`, a rotate
  then a mask; the first register's own value is followed into a stack slot
  only when the slot is stored once, not into an accumulator's earlier
  values): gcc -O0 on MIPS computes `(u32)((x ^ y) >> 32) & 0xffff` in
  `$2:$3` and masks `$2` alone, and ARM's `umull r1,r0` leaves the low half of
  `(u32)((x * k) >> 32) & 0xff` in `r1`, while `((u64)(v & 0xff) << 32) |
  (u32)(v * 7)` reads `v` in both words, and a complement or a mask, `or`
  or `xor` with a literal the low word gets too is one 64-bit operation
  (`~v`). Moves include PowerPC's `mr 3,5` (`or 3,5,5`). A first register that is the clean
  high word of a sum or difference the low word holds through moves, choices
  or stack reloads is not judged this way either (-O0 `i64 tabs64(i64 a)`
  returns from two locals, storing `a` and `-a`), nor is a literal low word
  (`((u64)(a ^ K) << 32) | K`). The two registers are followed through
  moves and through choices made in one block together, input by input, so a
  loop's 64-bit accumulator pairs its sum with the sum's own high word. When
  the low word is a choice the first register's value does not follow
  (choices in different blocks, an expression evaluator's operator cases),
  each sum the choice can return is judged against the first register, and a
  sum whose own high word it is counts as a 64-bit value
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (reworked,
  carried_into, works_over)`);
* the high half of a product beside a first register that reads the product's
  low half, the reverse of a `long long`'s layout: clang -O0 on MIPS spills the
  `mfhi` of a 64-bit hash, reloads it into `$3`, and builds `$2`, `(u32)x`, from
  the `mflo`. The walk back follows stack reloads, and a stack address may come
  through a frame pointer set by `mr 31,1` or MIPS's `move $fp,$sp`, or
  SPARC's `%fp`, which a `save` that spills the window reaches through a
  chain of indirect effects and choices of the same address
  (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (product_high_half,
  reads_low_half)`);
* a literal zero, which clang -O0 leaves behind and `(u64)x << 32` returns alike:
  proof of nothing;
* a callee's clobber or a location never written: nothing;
* anything else, a value or a nonzero literal nothing but the RETURNs read:
  returned on purpose.

A RETURN reached only along branch edges literals decide the other way is
skipped: SPARC's `call` pcode keeps one for a `restore` in its delay slot
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (never_reached)`).
A function with an indirect jump flow could not follow (`Treating indirect jump
as call`: a CALLIND and the artificial RETURN after it) has code return recovery
does not see, and a user-defined operation given no register inputs (an inline
system call kuna does not model: PowerPC's `sc` lifts to `syscall()`) may read
any register. A low word nothing visible reads is not returned on purpose there
when such a reader can read it: when one of the values the walk back reaches is
an input, a literal, or made in a block that dominates the reader. It then
vetoes the join like scratch; a value made after the reader, on the path that
returns it, still counts
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs (hidden_readers,
reaches_jump)`). With `syscallregs` off, PowerPC `pair`'s argument registers
set up for `sc` come back as a pair joined first register low, as on main. gcc copies an argument into `$3` before a switch for the case
that passes it on (`move v1,a1`), and when the jump table is left to
relocations, as in an object file, that case is not part of the function:
iproute2's `rt_addr_n2a_r` on MIPS -O2 returns `"???"` in `$2` on the default
path with the copy beside it, the registers a `u64` function returning its
argument zero-extended leaves on purpose, and it printed `return a3;`.
The pair joins in the ABI's order when some RETURN holds a wide value or returns
its low word on purpose, and none holds a leftover, scratch, a comparison's
leftover, a truncation, a quotient's, a shift's, a reworked temporary's or a
product's leftover there. Otherwise it joins first register low, exactly as
upstream, and the
function's calls then join their own output pairs that way too
(`Funcdata::kuna_pairs_first_low`), so a pair a call hands back and the function
returns stays one value. An argument the function moves into the low word
itself is a value, not a leftover (ARM big-endian's `mov r4,r1; bl ext; mov
r1,r4` carries the second argument across a call into it), and so is the
function's own input read by a call whose inputs are still undecided trials: a
callee without a known prototype may not take it at all.

The rule is a prior, not a proof, which is why it is an option, and off by
default. The same registers can hold a `long long` or an `int`, and with the
option on each shape is read one way:

* read as the `int`, as upstream does, and still wrong for the `long long`:
  `(u64)x << 32` beside an `int` with a dead zero in the second register;
  `((u64)(x ^ K) << 32) | K`, whose `K` also builds the first register, beside
  `x ^ K`; a `long long` whose low word also feeds a call beside an `int` keeping
  scratch there; `(u64)a + b`, whose high word is only the carry, beside the
  `int` carry test; a `long long` whose high word is a literal 0 or 1 a branch
  chose, beside the boolean; a `long long` whose high word is a literal or a
  flag beside a low-word sum whose carry a branch tests (`u32 s = a + b; return
  s < a ? 0 : s;` returning `u64`), beside the `int` range check that leaves
  the same registers; -O0 `(v << 32) | (v >> 32)` of a 64-bit local,
  which reloads the local's two words in the same order as an `int` truncation
  of it; a `long long` whose low word is a right shift of a value whose
  dropped bits also build its high word, beside the reverse-pair `int`; a
  `long long` whose high word is a literal operation on a value its low word
  does not read (`*p | 0xffULL << 32`), or a reworked high word of the sum in
  its low word (`((s >> 33) << 32) | (u32)s`), beside the `int` worked out from
  the high half of a temporary; and a
  `long long` returned in a function with an indirect jump flow could not
  follow, whose low word nothing visible reads;
* read as the `long long`, and wrong for the `int`: an `int` holding the high
  word of a 64-bit temporary itself, whose stale low half stays in the second
  register, in the same registers the `long long` uses (one that goes on to
  shift, mask, offset, negate or multiply that word reads as the `int`,
  above, and so does gcc -O0 on MIPS, which moves the high word down with
  `srl $17,$2,0` for `>> 32`). `(int)((a + b) >> 32)` on PowerPC -O2 is
  `addc 4,4,6; addze 3,3; add 3,3,5`, the code for `a + b`, and
  `((u64)a * b) >> 32` leaves both halves of the product, on ARM big-endian at
  every optimization level (`umull r1,r0` writes both registers) and on MIPS
  gcc at -O0 (`multu` with `mflo`/`mfhi`), as does an unsigned division by a
  constant whose magic number needs no shift (`a / 641` is `umull r1,r0,r0,r1;
  bx lr` and prints as `a * 0x663d81`), `(u32)((x + K) >> 32) + M` on ARM
  big-endian, which folds the literal into the carry add (`adds r1,r1,#K; adc
  r0,r0,#M` is the code for `x + (M << 32 | K)`), and MIPS gcc -O0
  `(u32)(*p >> 32)` loads both words of `*p` into `$2:$3`, as `return *p`
  does. These print right by default and print the whole 64-bit value with
  the option on.

`on` is not the default (GH-904). The second kind is rare in real code and
the first is common, but the rule decides from the instructions alone, and the
`int` that works over the high half of a 64-bit temporary is a family, not
one shape: each new look at it found another arithmetic form that compiles to
the `long long`'s registers. A default must not turn a correct `int` into a
wrong `long long`, so the default, `evidence`, takes only the proofs above,
and `on` is for a reader who has checked a big-endian or AVR function's
return against its disassembly. Callers that read both registers after the
call as one value would be a fourth proof; it needs every caller decompiled
before its callee, the reverse of `decompile-all`'s order, and is not taken.
With `on`, over 24,257 functions of nine corpora (e2fsprogs, coreutils and
gnulib, libexpat, libbsd, dpkg, diffutils, findutils, sysvinit, Lua,
libselinux, iproute2, rsyslog, openssh, bash, cronie, libedit, grep, kmod,
shadow, zlib, dash, gnutls, base-passwd and gzip) built with clang for
PowerPC, SPARC and ARM big-endian (its default architecture, ARMv6 and ARMv7)
and with gcc for MIPS big-endian at -O0 to -O2 and -Os, 1,707 change, and
every 64-bit return among them that returns both words comes out in the right
order (`docs/features/bejoin/record.json`). No function there whose DWARF
return type is `int` or a pointer changes value, but that is a measurement on
these corpora, not something the rule proves: an earlier form of it changed
one, iproute2's `rt_addr_n2a_r` (the unrecovered switch above), which now
prints as on main. A SPARC `int` function whose `return 0` folds into the
pair before the uncomputed-half repair runs (the second argument still in
`%i1`) is narrowed by that repair in either mode (*A literal zero folded into
the pair*, below).

When the two registers are contiguous in the joined order, the whole is built at
their parent register rather than in the join space (`constructJoinAddress`).
AVR maps its register file into data memory, so that parent, `R25R24`, is a
global: a value built there merged with the argument bytes it is made of, the
PIECE became internal to one variable, and `negate` printed `return R25R24;`, a
read of a register the printed C never assigns. With `bejoin` on, a pair whose parent
register is global storage therefore still gets a join record over its two
registers, which keeps it a value (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_rustabi.rs
(pair_join_address)`); the call-output pair builds its whole the same way.
Register-space parents (`r3:r4` is not a named register, `EDX:EAX` is not
contiguous) are unaffected.

The sole-use check has one narrow terminating-path exception, the (kuna)
no-return tolerance (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_noreturnretuse.rs
(call_cannot_reach_return)`, always on). When the use being matched is a RETURN, a candidate
return register may also feed a CALL/CALLIND whose immediately following and
block-final op is an artificial halt marked no-return. That call consumes the same
ABI register as its first argument on a failure path but cannot reach the RETURN,
so it does not disqualify the normal path's output trial. An ordinary call, a
non-adjacent halt, or a halt that may return still rejects the trial. The shape
needs the return register and the first argument register to be the same storage,
so it is an ARM/AArch64 finding in practice.

A second exception, the (kuna) re-tested-condition rule (`kuna_condexeretuse.rs`),
covers uses that sit on a branch no execution carrying the scored value can
take. It is described with the retry pass in §4.4, because both come from the
same merge blocks.

The output container normally gets a single pass (its budget is 0 unless the
model has a delayed heritage space), and that pass runs before
`ActionConditionalExe` in the same mainloop iteration. The (kuna) retry pass
(`kuna_condexeret.rs`) adds at most one more pass for trials that failed only on
a path that pass can remove — §4.4.

### Fixating the function's own prototype

In the one-shot tail, after merge has built HighVariables:
**`ActionInputPrototype`** (`coreaction_protos.rs (ActionInputPrototype)`)
re-derives the function's own parameter list from its input Varnodes — each
input that the model admits as a possible parameter becomes a trial, active
iff it has readers (or, on Windows x64, the body spilled it to its home slot:
see the (kuna) home-slot section in 4.4); `fillin_map` orders them (with the (kuna) own-input
gap-tolerance above, which applies only to this call of it); recovered-but-unreferenced
parameters get fresh input Varnodes unless something already overlaps the
slot; and the store is rewritten with each parameter typed from its
HighVariable (`update_input_types`). A locked parameter list is left alone,
except for a parameter whose size alone is declared (a locked undefined type,
as `undefined8` in a prototype): its Varnode was never locked to a type, so inference has typed
the body by its uses, and `refine_size_locked_inputs` declares it with that same
type. Upstream does this in `ActionNameVars::linkSymbols`, through
`Scope::overrideSizeLockType` on the parameter's Symbol; the port keeps
parameters in the prototype's own store, so it is done here. Its storage, size
and lock stay, and `Funcdata::clear` takes the type back before a restart. A type
a directive states for it is no longer a size alone, and stays. A
parameter inference learned nothing about keeps the undefined type.
**`ActionOutputPrototype`**
(`coreaction_protos.rs (ActionOutputPrototype)`) sets the return storage and
type from the first RETURN's recovered value. (kuna `signedness`) A four-byte
integer result whose returned values are negative numbers is made signed there
(09 §9.3). Earlier, inside mainloop
between return recovery and dead-code elimination, **`ActionRestrictLocal`**
(`coreaction_protos.rs (ActionRestrictLocal)`, transcribed on the IR side as
`Funcdata::restrict_local`) marks locked callee argument stack ranges and
unaffected-register save slots as not-mapped so the local-variable phase
(chapter 06) cannot claim them.

Two registered passes are **documented no-ops** in the current port, kept in
the schedule so the materialized tree stays byte-equal to the upstream oracle
(00 §0.6): `ActionParamDouble` (double-precision split/join of call arguments;
its `apply` carries the transcribed upstream body as pseudocode and performs
no rewrites — the ported `FuncCallSpecs::check_input_join`/`do_input_join`
surface in `decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs` waits on this
driver) and `ActionPrototypeWarnings` (prototype-error headers; the warning
channel exists but nothing is emitted). Failure modes: a genuinely split
two-register argument is passed as two separate arguments, and a prototype
whose storage assignment failed degrades silently instead of warning. Two
S4-grouped passes live outside this folder by port history:
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionDirectWrite)` — the `protorecovery_a` paint of Varnodes reachable from
legal parameter sources that ancestor realism consumes (the `decompile` root
enables the INDIRECT-propagating variant, `decompiler/crates/kuna-decomp/src/infra/action.rs
(build_default_groups)`) — and `decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionUnjustifiedParams)`, the fullloop-tail repair that re-justifies an
input recovered off-center in its containing entry.

`coreaction_render.rs (directwrite_apply)` computes the initial marks in
arena order. The seed tests read storage, prototypes and definitions, so
no seed depends on another mark. After resetting the flags, one stack
holds the readers of the propagating seeds and of each newly marked
assignment. A locally marked INDIRECT stays out of the stack when
INDIRECT propagation is disabled. A cycle ends on an already marked output.

## 4.3 Call-site ops

### How a CALL op carries its spec

Call specs are born at lift time: `decompiler/crates/kuna-decomp/src/p2_lift/flow.rs
(FlowInfo::setup_call_specs, FlowInfo::setup_callind_specs,
FlowInfo::build_call_specs)` creates a `FuncCallSpecs` per CALL/CALLIND and
pushes it onto the function's spec list (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::num_calls)`, the upstream `qlst`). A direct CALL's input 0 is
replaced by an **fspec annotation**: a Varnode in the reserved fspec address
space whose offset is a process-unique handle into a side table mapping back
to the spec (`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs
(next_fspec_handle)`, `decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(FuncCallSpecs::register_in_fspec_space)`) — the arena-safe replacement for
the upstream pointer-cast-into-offset trick. A CALLIND keeps the computed
target Varnode in slot 0, which is exactly what the printer renders as
`(*fptr)(...)`. Spec construction consults P0 immediately: a call-site
prototype override is copied on first (before the callee-name query, so
inline/inject effects are not clobbered), then the callee symbol's
inline/no-return flow effects — inline queues the site for body injection, and
no-return plants an artificial halt after the call plus the "Subroutine does
not return" warning (`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs
(FlowInfo::check_for_flow_modification)`; the fact-producing analyses are
chapter 01 §1.7, the lift-time behavior chapter 02 §2.4). Because that override
already gives the call spec a model, the later exact-slot query in
`ActionDefaultParams` declines, preserving the per-call-site priority for both
direct and indirect calls.

### Effect lists

Every call's data-flow shadow is the effect list: address-sorted
`EffectRecord`s of type **unaffected**, **killedbycall**, or
**return_address** (`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(EffectRecord, effect_type)`), decoded from the cspec per model, overridable
per call site (`FuncProto::effect_list` prefers the prototype's own list and
falls back to the model's; lookup is `ProtoModel::lookup_effect` — a
zero-size record blankets its whole space, and unique-space temporaries are
always unaffected). Heritage consumes the verdicts
(`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs
(Heritage::guard_calls)`): *unaffected* ranges flow through the call
untouched; *killedbycall* ranges become INDIRECT creations (fabricated-value
markers — and return-value seeds when the range is an output candidate);
*unknown* and *return_address* ranges get a plain INDIRECT guard tying the
value across the call, so anything the callee might touch through a pointer
keeps a call-crossing cover. The wrong-list failure mode is structural: a
missing `<unaffected>` stack-pointer record makes every call guard the stack
pointer, skewing the entire frame layout.

The mirror failure is an output register missing from the killed set. A model
whose `<output>` carries no `<rule>` kills its output registers on its own
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(ParamListStandard::initialize)`); one with rules relies on its `<killedbycall>`
list. The vendored SPARC specs have output rules (the `%o0:%o1` and float joins)
and listed no killed registers, so `%o0` crossed every call as an unknown
effect: no output trial was seeded, every call's result was dropped, and the
caller read the argument it had passed in its place. `SparcV9_32.cspec` now
kills `o0`, `o1` and `fd0` and `SparcV9_64.cspec` kills `o0`, `fd0` and `fd2`,
the registers each output list returns in. The other `%o` and float registers
are scratch too, but nothing reads them after a call expecting a value, and
they stay unknown effects.

(ida) One record kuna adds that the vendored specs leave implicit: the **x86
direction flag** (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_dfunaffected.rs`).
Every x86 string instruction scales its pointer step by `1 − 2·DF`, and SLEIGH
lowers that faithfully, so the flag reaches emitted output as a live variable and
a `(uint8)df * -2 + 1` stride on every inlined `strcmp`/`memcpy`. The flag is not
unknown — the processor spec pins it to 0 at function entry (§1.3's tracked-value
seeding) and `ActionConstbase` materializes that — but the gcc prototype's
`<unaffected>` list omits `DF`, so a *call* forces the unknown-effect INDIRECT
guard and the constant never reaches the stride. Both x86 ABIs require the
direction flag clear at every function boundary, and the Microsoft prototype in
the same spec already records it, so kuna states the same guarantee for the models
that are silent, at model-decode time. A spec that mentions `DF` either way has
made a deliberate statement and is left alone, and a language with no such
register is a structural no-op — the assertion is keyed on the SLEIGH register
name and a lookup miss is the exit. That miss is a *speculative* question, so
the assertion takes a probe (`Option<VarnodeData>`) rather than the exact
by-name lookup: on a front-end that resolves register names by asking a host,
asking for a name the language does not define is an error the host reports
(§0's probe seam), and every non-x86 language would take that path on every
decoded prototype.

### The spacebase placeholder

A call that may take stack arguments cannot find them until the caller's
stack-pointer value *at that site* is known. `ActionFuncLink` appends a
placeholder input (§4.2); once simplification collapses the placeholder's
pointer to `spacebase + constant`, the rule-pool hook
`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_4.rs
(RuleLoadVarnode)` fires `decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs
(FuncCallSpecs::resolve_spacebase_relative)`: the spec records the relative
stack offset, and stack trials can from then on be translated between callee-
and caller-relative addresses (`build_input_from_trials`,
`Heritage::guard_calls` both read it). The placeholder strip
(`FuncCallSpecs::abort_spacebase_relative`) happens on the *success* path of
`resolve_spacebase_relative` — the offset is recorded first, then the redundant
placeholder input is removed. When recovery ends *unresolved*, the placeholder
is silently dropped by the final input rewrite (`funcdata_callsite.rs
(build_input_from_trials)` via `op_set_all_input`), and stack arguments were
never registered as trials at all: `Heritage::guard_calls` skips spacebase
ranges while `get_spacebase_offset()` still reads `OFFSET_UNKNOWN`.

The bounded Rust formatting-constructor consumer additionally requires
`FuncCallSpecs::verified_spacebase_offset()`. This fact is set only after
successful resolution in the caller's canonical stack space. An error or a
non-stack reference does not establish it, even if the legacy raw offset was
recorded. A call-spec clone must resolve its own fact. The existing raw-offset
consumers and their behavior are unchanged; P9 uses the stronger fact to compare
the constructor's exact scratch ranges with the live descriptor and payload.

That final rewrite only runs where the call spec recovered its own arguments. A
call whose callee carries a **declared** prototype is input-locked before
`ActionFuncLink` ever registers a trial (§4.2), so no later pass rewrites its
input list, and a placeholder that was never resolved would stay on the op
forever — rendering as a trailing argument past the declared arity, reading the
very stack slot the `call` pushed its return address into, and contradicting the
prototype the same output declares. The unconditional strip is therefore the
stack space's own heritage step: once
`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs (Heritage::heritage)`
reaches a spacebase space it flagged `has_call_placeholders`, it calls
`abort_spacebase_relative` on **every** call spec in the function before
heritaging that space, whether or not the site resolved. The placeholder has
done its work by then — the offset, if it was recoverable, was recorded on the
success path above — and the LOAD it hung off is destroyed with it when nothing
else reads it.

### De-indirection and the proto-change restart

`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionDeindirect)` (group `deindirect`, inside stackstall) watches every
CALLIND whose target Varnode — chased through COPYs — resolves to a known
function: an external-reference symbol, or a constant converted to a code
address (masked by `funcptr_align` when the architecture encodes bits in
function pointers). On a hit,
`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (FuncCallSpecs::deindirect)`
rewrites the op to a direct CALL with a fresh fspec annotation and immediately
persists the lesson into P0:
`decompiler/crates/kuna-decomp/src/p0_knowledge/overrides.rs
(Override::insert_resolved_call)` keyed by the site address, so a restart
re-lifts the site as a direct call from the start
(`FlowInfo::setup_callind_specs` consults the override before building specs).
(kuna) The lesson holds for the paths the resolving pass had. A multistage
jump-table restart adds the other cases of a switch, and one of them can load a
different function into the same register, while a direct call no longer reads
the register that would show it. The re-flow after such a restart therefore
starts without the resolved targets
(`overrides.rs (Override::drop_outgrown_calls)`), and the next pass resolves
each call again with every case in the graph, or leaves it indirect. A target
the user stated (`override indirect`, `--assert callee`) stays, and so does a
resolved one when a restart adds no path.
(kuna) The discovered prototype is the callee symbol's, and a symbol whose
declaration is parked only as pieces holds an unlocked one; a call whose inputs
the early slot query above already locked keeps its own declaration as the
prototype to merge, so de-indirection never trades a declared parameter list
for a recovered one. (kuna) A call through a register that a load from an
import slot filled (`mov rbx,[__imp_VirtualProtect]; call rbx`, MSVC's
`mov esi,[__imp_X]; call esi`, gcc -O0's `mov eax,[__imp_X]; call eax`, Rust's
`mov r12,[rip+read@GOT]; call r12`: the shape a compiler gives an import it
calls more than once) is invisible to the early slot query, which sees only
the register, so it first resolves here, where the symbol's prototype is the
unlocked one. The parked declaration then reached the call only when
something else restarted the function and the re-flow built the call direct:
one `VirtualProtect` took the declaration and the next, in a function nothing
restarted, lost its fourth argument. When the resolved target is an external
import slot whose exact symbol is the import's FunctionSymbol (a data
declaration at the slot shadows it, as it does for the early query) and that
holds parked pieces, the merge now takes the prototype the early slot query
gives `call [slot]`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_slotdeindirect.rs`): the
declared parameters, locked, the result left to recovery, seeded as
`ActionDefaultParams` seeds a declared callee (the two share
`kuna_slotdeindirect::seed`). (kuna) An ELF code import's GOT slot, which is
in `Architecture::loader_call_imports`, takes the whole declaration instead,
result included, as a direct call to the import's PLT stub does; so does the
early slot query's `call [rip+f@GOTPCREL]`. Every declared stack parameter must be a slot
the caller wrote for this call, the `backed` test of the early query; that
walk reads raw p-code, which heritage has rewritten by now, so
`ActionDefaultParams` records its answer for each call through a register
(`kuna_slotargs::Backing`, kept on the call spec, with which of the slots were
pushed) and a declaration with a stack slot outside it is not merged: a call
that pushes two of `VirtualProtect`'s four arguments keeps its two. (kuna) It
also records it for a call through a word its own instruction loads at an
address a register holds, as i386 PIC code calls an import through its GOT
slot (`mov eax,[esp+0x1c]; call [eax-0xf8]`, `call *f@GOT(%ebx)` under gcc
`-fno-plt`), following the instruction's temporary copies back to the `LOAD`
(`kuna_slotdeindirect::loads_through_pointer`). Without it the resolved call
had no backing to test its declared stack parameters against and kept none:
`fmod(a0,a1,a2,a3)` for two doubles, `strlen()`, `memcpy(v1)`.

The declared pop becomes the call's where the caller pushed the arguments,
since the solver reads an unresolved call's pop off the push run in front of
it and so credits a `__cdecl` callee with popping them (msvcrt's `free` called
twice through ESI before one `add esp,8` read the second call's argument from
the slot above), and where the declaration's model states its pop itself
(`__cdecl`, every x86-64 and RISC model). In a gcc fixed frame that stated
`__cdecl` pop still takes part in the solver's reading of the frame's other
unresolved pops, so an undeclared call in the same function can read its
arguments differently than before: gcc -O0's `isalnum` calls through EAX read
theirs only with it, and in a few large gcc -O2 frames an undeclared call
loses one. A `__stdcall` pop computed
from the parameter list of a call whose caller writes its arguments into a
fixed frame with `mov [esp+k]` is not taken: the solver already reads that pop
off the `sub esp,n` re-reservation after the call (`calleepopframe`, §6), and a
stated pop there changes its reading of the next undeclared call, which moved
every later frame offset of a gcc -O2 function by 16 bytes; such a call keeps
the pop it has. A declaration under another model whose effects and parameter
and return storage match the call's own model (x86-32's `__cdecl` against the
default `__stdcall`) is laid out under the call's model with the declared pop,
so resolving it does not restart the function; one whose storage differs
(`__thiscall`, `__fastcall`) keeps its model and restarts it, as any
incompatible locked callee does. An import with no parked declaration is
unchanged.

`ActionDeindirect` then tries to merge the discovered callee prototype **in place**:
`FuncCallSpecs::late_restriction` accepts when the site has no model yet, or
when the models are compatible (same or aliased `ProtoModel`, `is_compatible`),
varargs only while input recovery is still active, and — for locked callee
prototypes — when the existing argument Varnodes can be re-mapped onto the
locked storage (`transfer_locked_input`/`transfer_locked_output`). (kuna) An
argument Varnode is re-mapped only if it is still at least as wide as the
parameter it would become. A trial keeps the width it was recorded with, but
subvariable flow may since have narrowed the Varnode a call reads (an unlocked
call lets a zero-extended 16-bit sum replace the 64-bit register it filled), and
`build_param` can only truncate: upstream re-maps the narrow Varnode anyway and
emits a `SUBPIECE` whose output is wider than its input. Such a site fails the
restriction and restarts, and the restart builds the call with its inputs
locked, so nothing narrows them. Success
commits the new input/output lists directly. For a locked variadic prototype,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargtransfer.rs
(pending_trials)` preserves existing trials outside the fixed parameters before
`commit_new_inputs` rebuilds the fixed head. Their existing Varnodes, widths and
scoring flags survive, with slots remapped and model-entry associations cleared
for the new prototype. Unreferenced trials and the old stack placeholder are
excluded. This preserves an already active variadic argument and leaves an
inactive stored integer available for later format evidence; resolving an
imported target must not erase its unfinalized variadic trials. Ordinary trial
scoring still controls which preserved values become arguments. This also keeps
an already recovered promoted double copied from an XMM register to its variadic
GP slot; it needs no integer-format fallback and does not depend on the
forwarded-value rule. The format evidence parser remains restricted to promoted integers.
Failure sets the restart-pending
flag — the P4 → Band B feedback edge of 00 §0.7, bounded and executed by the
drive — (kuna) recording `ProtoDeindirect` in the restart log
(`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_restartlog.rs
(RestartLog)`). The reasoning: by the time the target resolves, heritage has
already committed guards and trials under the wrong prototype; edits cannot be
made backwards, but the Override survives `Funcdata::clear`, so the re-run
lifts the truth.

`ActionDeindirect` has a second arm for a CALLIND whose target does not
resolve to a function but whose *type* says what it calls. Once type recovery
has started, if the target Varnode's read-facing type is a pointer to a code
type that carries a prototype — a function-pointer struct field, local or
parameter declared through the C grammar — and the call site's inputs are not
yet locked, the arm forces that prototype onto the site with
`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (FuncCallSpecs::force_set)`.
The lock test is what makes the arm fire at most once per site, and it is also
why an existing lock wins: a user `override prototype` at the call address, or
a prototype an earlier pass already forced, is never replaced. A target with no
declared prototype (an untyped `void *` field, or a code type without one)
leaves the site on its model-recovered argument list.

On an Android ELF, a typed call through the GetEnv field of JNIInvokeInterface
still carries the header's generic output parameter, `void **`. When the
version argument is a constant JNI version supported by Android, the call site
refines this parameter to `JNIEnv **`. A successful call then leaves an
environment pointer in the caller's output slot. Loads through that pointer
can identify fields such as FindClass and RegisterNatives and apply their
declared parameter types. A call requesting another interface, such as JVMTI,
keeps the generic parameter. When another indirect call passes the same output
address without a known JNI version, the shared location retains its generic
type. The receiver type and field must both agree with the loaded JNI declaration (`kuna_jnigetenv.rs`).

For Android native-to-Java invocations the NDK slot establishes the dispatch
and argument form. A method reference records the class used for lookup, name,
complete JVM descriptor and lookup instruction. Only compatible staticness,
method-return family and constructor semantics support a named invocation.
An unknown argument in a `jvalue` array or `va_list` does not invalidate a
separately proven method ID. Method annotations preserve the native indirect
call and its actual operands. Binder callback prototypes at loader-proven entries
use the NDK service ABI, including the transaction code and input/output parcels.

A prototype whose storage puts a parameter or the return value in one of its
model's floating-point entries is forced only where the image states a
convention that keeps such values, doubles included, in floating-point
registers
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_typedcallabi.rs`). A
declarator that names no convention gets the default model, which passes
floating-point values in floating-point registers where it can. A soft-float
image passes them in integer registers, and a single-float one passes doubles
in integer registers, so forcing the default storage there would print
uninitialized floating-point register locals as the arguments and drop the ones
the caller set. A floating-point value the default model already places in
integer registers or on the stack (a MIPS `double` after an `int`, a variadic
argument) has the same storage under every convention, so such a prototype is
forced as declared everywhere. The loader reads what the container states
(`decompiler/crates/kuna-analysis/src/loader/kuna_floatabi.rs`): ARM's
`Tag_ABI_VFP_args` (an `aeabi` subsection without it means the core-register
base variant) or a linked EABI5 header's float flag, MIPS `.MIPS.abiflags` and
`Tag_GNU_MIPS_ABI_FP`, PowerPC `Tag_GNU_Power_ABI_FP`, and the RISC-V header's
float-ABI bits; x86 and AArch64 always use floating-point registers. Only a
double-precision hard-float convention counts as hard: MIPS `fp_abi` 1, 5, 6
or 7, PowerPC hard double, RISC-V lp64d/ilp32d, ARM's VFP variant. A hard-float
image gets the prototype as declared. A soft-float image gets it rebuilt from
the same types under the spec's soft-float model (ARM's `__stdcall_softfp`), or
not at all where the spec has none (MIPS, PowerPC, RISC-V), which leaves the
recovered arguments. A single-float image (RISC-V lp64f/ilp32f, MIPS `fp_abi`
2, PowerPC single-precision) and an image that states nothing (a raw image, a
clang PowerPC or attribute-less ARM object, a Mach-O, the Ghidra front-end)
keep the recovered arguments too. The instructions a function executes do not
decide it: ARM `softfp` and single-float code compute with floating-point
registers yet pass doubles, or every value, in integer registers. A
non-variadic prototype that names its own convention is forced as declared on
every image. A variadic prototype is forced only when its return value and
every fixed parameter each sit in one location outside the floating-point
entries; one with a floating-point entry or a join (a register pair such as
`long long` in `r0`/`r1`) is not forced on any image, whatever convention it
names, and the call keeps its recovered arguments. ARM's VFP variant passes
every value of a variadic call, the return value included, in core registers,
and a locked variadic prototype misreads the arguments past such storage: a
floating-point return drops the floating-point arguments recovered past the
fixed ones (x86-64 `xmm0`, AArch64 `d0`), and a register-pair parameter prints
a stale value for one of its words (32-bit ARM, PowerPC, RISC-V and MIPS).
A return value narrower than the register entry that holds it (a `char`,
`short` or `bool`, or an `int` on a 64-bit RISC-V) is forced only where the
caller extends it itself (x86, and AArch64 other than Apple's), the model's
output entry extends it by its type (`extension="inttype"`: ARM, PowerPC), or
`narrowext` states its extension (§4.4): RISC-V and LoongArch by default, MIPS
and Apple arm64 under `narrowext compiler`. An
Apple arm64 callee extends a return value narrower than 32 bits to 32 bits and
its caller reads `w0` as it is, so there only an `int` or wider return counts
as caller-extended. The loader reads the platform from the container
(`decompiler/crates/kuna-analysis/src/loader/kuna_returnext.rs`): a Mach-O
arm64 image is Apple's, and an ELF or PE one follows AAPCS64, whose caller
extends. The `AppleSilicon` language, and an arm64 image whose container says
neither (a raw image, the Ghidra front-end), are treated as Apple's, since the
same bytes are correct there only if the callee extended. Elsewhere (a plain
`char` or an undefined type, which `narrowext` leaves alone, or with it off)
the callee's extension is modelled wrongly and the recovered call is kept: a
MIPS model states no extension, so the rest of `v0` would print as an
unassigned piece of the result, and the RISC-V model and Apple's AArch64 one
state zero extension, which turns a negative `signed char`, `short` or 64-bit
RISC-V `int` result into a large positive one.

**Declared prototypes on a soft-float image.** A declaration that names no
convention — a `--assert prototype` / `map prototype` / `parse line extern`
directive, or a DWARF `DW_TAG_subprogram` — describes a function the image
calls with its own convention, and the default model is ARM's VFP variant. On an
image without floating-point hardware that states the base (soft-float)
convention, every function passes floating-point values in core registers, so
such a declaration is laid out under the soft-float model whenever its default
layout would put a parameter or the return value in a VFP register
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_typedcallabi.rs
(undeclared_model)`). Laid out under the default model, a `double` parameter
would be read from a VFP register the caller never set, and the core registers
that carry it would print as unassigned locals or as stray arguments. The same
choice is made wherever the pieces become storage: the function's own
decompile (`decompile_drive.rs`), a caller's copy in `ActionDefaultParams`, the
prototype-bearing code type the console locks onto the symbol (which flow reads
at a direct call and de-indirection reads at a resolved one), and the
canonical-storage checks `protoorder` and `callbacktype` compare a recovered or
declared list against, so a list is only stated to callers where they will
read it back at the same storage. A prototype without a floating-point or
aggregate type keeps the default model, whose storage for it is the same.

Floating-point hardware comes from the same attributes: `Tag_FP_arch`,
`Tag_Advanced_SIMD_arch` or `Tag_MVE_arch` naming an architecture
(`decompiler/crates/kuna-analysis/src/loader/kuna_armfloatabi.rs
(fp_hardware)`). An image that states an FPU next to the base convention
(`-mfloat-abi=softfp`) keeps the default layout: GCC and clang pass a static
function's floating-point values in VFP registers there when they see every
call, so the image's convention does not decide the function's. An image whose
attributes say nothing about hardware keeps it too. Neither case changes from
before this rule, and an exported function on a softfp image is still laid out
in VFP registers. MIPS, PowerPC and RISC-V specs have no soft-float model, so a
declaration on their soft-float images keeps the default layout as well.

The soft-float model is the spec's `__stdcall_softfp` with the default model's
`extension` copied onto its core-register input entries: the base standard
extends an argument narrower than a word as the VFP variant does, and the
spec's entries leave it unstated, which made a `bool` tested as a whole
register print as `CONCAT31` of an unassigned piece. Typed indirect calls above
use the same model. A declaration that names `__stdcall_softfp` itself gets the
spec's model unchanged.

**Declared variadic prototypes on a VFP image.** AAPCS-VFP applies only to a
function with a fixed parameter list: a variadic function is called under the
base standard, its result included, so `double vr(int n, ...)` returns in
`r0:r1`, a `float` in `r0`, a homogeneous floating-point aggregate of four bytes
in `r0` and a larger one in memory through a hidden pointer in `r0`. The spec's
default model already sends every argument of a variadic prototype to core
registers (its `<varargs/>` input rules), but its output list has no such rule,
so the declared return was read from `d0`: the call printed with no result, and
the caller's `vmov d0,r0,r1` read `r0` and `r1` as if the call had left them
alone. On an ARM image whose attributes state the VFP variant
(`Tag_ABI_VFP_args` = 1), a declaration that names no convention, has a variadic
tail and returns a floating-point value or an aggregate is laid out under the
default model with three output rules in front of its own: a `float` from the
core registers, a structure over four bytes through a hidden pointer, and a
homogeneous floating-point aggregate from the core registers
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_vfpvariadic.rs (model)`). The
derived model is chosen at the same four places as the soft-float one, so the
function's own decompile, its callers and the console's code type agree. A
non-variadic declaration, and a variadic one returning an integer or nothing,
keep the default model, whose storage for them is the same.

An image that states the base standard with an FPU (`softfp`), or no
convention, keeps the default layout. There a function's own declared
floating-point return is still laid out in a VFP register, so moving only its
variadic callee's would break the tail call `return vr(k, 2);` (`b vr`), which
prints right today because both sides read `d0`. The `protoorder lock` park
gives every recovered list a variable tail that is a floor for argument
recovery, not a variadic signature; on a VFP image those pieces state the
default model's return storage (`kuna_vfpvariadic::parked_output`), so a
recovered `float` return is still read from `s0` at its callers.

`force_set` first saves a copy of the full `FuncProto` — model, storage, locks
and all — into the function's Override store keyed by the call address
(`decompiler/crates/kuna-decomp/src/p0_knowledge/overrides.rs
(FuncProtoOverride::prototype)`). It then tries `late_restriction`, the same
in-place merge as above. A locked output in join storage requires a
restart unless the call already defines that exact address and full size (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_joincalloutput.rs
(needs_reflow)`). The late output transfer compares physical addresses and
cannot rebuild a joined result from a surviving call output or INDIRECT
creation in just one component register. Accepting that transfer can discard
the other component and leave its uses reading an undefined value. Rebuilding
flow with the saved full prototype installs every return component before
heritage; a caller that reads only the second component, or a narrowed part of
it, then receives that value from the same call. Scalar and void outputs retain the
existing in-place transfer path; void has no storage address to inspect. On success it commits the new input and output lists
to the CALL op straight away, and the arm reports a change so the enclosing
stackstall loop runs its rules again over the new inputs. On failure it sets
restart-pending ((kuna) reason `ProtoForced`). Either way the site's input is
locked afterwards. On the re-run, `FlowInfo::build_call_specs` reads the saved
`FuncProto` before it looks for a parsed-pieces override, so the restarted call
site starts under the declared storage rather than one rebuilt from the bare
types under the default model, which would lose a non-default convention.

That is why the code type keeps what the declaration said. The grammar's
function modifier builds the pointed-to prototype under the calling convention
its declarator names (`void (__stdcall *cb)(int)`, or `MSABI` on a SysV image),
resolved through the model registry the architecture shares into the type
factory, and falls back to the default model when the name is not registered,
as upstream's `TypeDeclarator::getModel` does. A `...` in the field's parameter
list marks the prototype varargs, so trailing arguments the binary passes are
kept. Parameter names are not carried into the code type, as upstream: code
types compare equal regardless of names, so a name would be borrowed by
whichever matching pointer type was built first. Because the forced prototype
is locked, it also overrides the argument count the binary sets up, as in
Ghidra: a call that casts the pointer to a wider signature prints with the
declared arguments.

This does not include the literal import-slot case above: `ActionDefaultParams`
consumes that already-present global type before input trials start and needs
no target rewrite or restart. Restarts triggered here are refused during
jump-table sub-decompilation like every other feedback edge (00 §0.7).

**The prototype wire encode.** The recovered prototype marshals out for the
ghidra-mode `decompileAt` response through the `FuncProto::encode` port
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (FuncProto::encode)`):
the model name (a model-less fixture degrades to the `"default"` spelling
Java maps onto the program default), the extrapop (the reserved
`EXTRAPOP_UNKNOWN` spells the string `"unknown"`), the eight boolean flag
attributes, and the REQUIRED `<returnsym>` — the output parameter's sized
storage `<addr>` (blank for void) followed by its type reference.  Effect and
likely-trash overrides encode as model-diffs only
(`encode_effect`/`encode_likely_trash` + `EffectRecord::encode`, the
fspec.cc:3589/3631 ports); Java's `FunctionPrototype.decodePrototype` skips
them, so they matter only to a native decoder.  Input parameters are
deliberately NOT here: on the wire they travel as `<localdb>` category-0
symbols (chapter [06](06-variables-and-merge.md) §6.2), matching upstream's
symbol-backed `ProtoStoreSymbol::encode`, which writes nothing.

## 4.4 kuna extensions

### (kuna) `narrowext` — a narrow argument or return value extended as the ABI states

A compiler spec states one extension per register entry: `zero`, `sign`,
`inttype` (by the value's type) or none. The extension is applied in three
places: after a call whose return value is locked narrower than its register
(`ActionFuncLink`), when a return value committed from trials is narrower than
the register the caller reads (`FuncCallSpecs::commit_new_outputs`), and at the
entry of a function whose locked parameter is narrower than its register
(`extend_input`). One attribute per entry cannot say what the RISC-V and
LoongArch procedure-call standards say. RISC-V widens an integer narrower than
XLEN by the sign of its type up to 32 bits, then sign-extends it to XLEN, and
returns a value as it would pass the first argument of that type. LoongArch
zero-extends an unsigned integral value and sign-extends a signed one, except
that LP64 keeps an unsigned 32-bit value sign-extended, and returns a value the
same way. The RISC-V specs state `zero` and the LoongArch ones nothing, so on a
64-bit image a call to `int fi(int)` read as a 64-bit value printed
`(unsigned long)(unsigned int)fi(k)`, a callee that used its `int` parameter as
an index printed `(unsigned long)(unsigned int)x`, and a narrow LoongArch value
printed as `CONCAT44(v1,fi(k))` with an unassigned `v1`.

`narrowext` replaces the spec's answer with the convention's
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_narrowext.rs`). The value must
sit in the least significant bytes of a register entry (not a join, not a
floating-point entry, not the stack) and its type must state its sign: a signed
integer or enum is sign-extended, an unsigned one, an unsigned enum or a `bool`
is zero-extended. Under the rule for RISC-V, LoongArch and MIPS a value
narrower than 32 bits takes that extension to the whole register, and a 32-bit
value in a 64-bit register is sign-extended whatever its sign. Under Apple's
rule a value narrower than 32 bits takes it to the low 32 bits only, and the
rest of the register is left as the call or the entry leaves it. Plain `char`
keeps the spec's extension, since its sign is the platform's (unsigned on Arm,
AArch64 and RISC-V) while kuna's `char` is one signed type everywhere, and so
do the wide character types, an undefined type, a pointer, a float, a
structure, and every value on any other processor. `signed char` and
`unsigned char` are character types too, but not the target's own (core) one:
they state their sign, and the DWARF reader keeps them apart from plain `char`
(01). A typed
indirect call whose return value the rule extends is forced as declared (§4.3).
The rule is only as right as the sign the type states, so the type sources give
a narrow type the sign its source declared (01, DWARF and `cppsig`): `char16_t`
is unsigned whether DWARF (`DW_ATE_UTF`) or a mangled name (`Ds`) states it,
where it used to read as `short` and the rule sign-extended a value the caller
zero-extends; an enum takes the sign of the integer its `DW_AT_type` names when
it has no `DW_AT_encoding`, as clang emits it; and an anonymous enum narrower
than 32 bits falls back to an integer of its own sign, unsigned when DWARF
states none.

The Octeon N32/N64 soft- and hard-float compiler IDs participate in the MIPS
argument rule. Their spelling does not change the ABI's integer promotions;
32-bit unsigned integers are sign-extended and unsigned bytes and halfwords
are zero-extended. The `compiler` policy remains necessary to infer the same
extension for narrow MIPS return values.

The value says which rules apply. `abi`, the default, applies a rule wherever
an ABI document states it: RISC-V and LoongArch arguments and return values,
the arguments of MIPS o32 (the System V MIPS supplement promotes every integer
argument to a 32-bit word) and n32/n64 (SGI's handbook promotes them to 64 bits
and sign-extends a 32-bit one whatever its sign), and the arguments of Apple
arm64, whose caller extends a value narrower than 32 bits to 32 bits. None of
those documents says how a return value is extended, nor how an EABI or o64
argument is. `compiler` adds those, as GCC and LLVM implement them: their MIPS
callees widen a return value like an argument and their callers read it as
it is, and Apple's clang callee extends a return value narrower than 32 bits
to 32 bits. A MIPS caller that reads such a result as a whole register printed
`CONCAT31(v1,fc(k)) * 3` with `v1` unassigned, and an Apple arm64 one
`(unsigned int)(unsigned char)esc(k) * 3`. `compiler` also gives the x86-64
System V arguments (compiler id `gcc`, which clang images load as) Apple's
argument rule. The psABI says nothing about the bits above a narrow argument,
but GCC and clang callers extend it to 32 bits by the sign of its type, and
clang callees rely on it: `long widen(unsigned char c) { return c; }` is
`mov eax,edi; ret`, which printed `(unsigned long)CONCAT31(v1,c)` with `v1`
unassigned and prints `(unsigned long)c` under `compiler`. A GCC callee extends
the value itself, so there the stated extension is almost always dead.
x86-64 return values, the Windows and Go conventions, and i386, whose arguments
travel on the stack, keep the spec's extension. `off` keeps every spec's
extension.

An extension the rule supplies is marked on its op. The spec's zero extension
was trimmed where an unprototyped call or the function's own return read it,
because dead-code analysis counts only the possibly-nonzero bits of such a
read as consumed (`ActionDeadCode::markConsumedParameters`,
`gatherConsumedReturn`) and sub-variable flow then narrows it. A sign extension
has no known-zero bits, so a marked one, or a copy or merge of marked ones of
the same value, counts only the value it widens as consumed
(`kuna_narrowext::implied_sign_extension`). An unprototyped call forwarding a
declared `int` parameter therefore still prints `rsc(k)` and a function
returning an `int` call's result still returns `int`. A compiler's own
sign-extending instruction is not marked and keeps upstream's treatment. A
narrow value the function compares or computes with as a whole register prints
the extension it performs, `(long)k` or `(int8)token`, where a zero extension
used to fold away.

The same rules answer the reverse question for a return value the function
recovers rather than declares: whether the convention extends a value of its
width by the sign of its type (`kuna_narrowext::extends_by_sign`), under the
rule where it speaks and otherwise where the spec states `inttype`. Where it
does, a return the function zero-extends is unsigned (chapter
[05](05-types.md), `kuna_zextreturn`). Where the rule sign-extends a value of
that width whatever its sign (`kuna_narrowext::sign_extends_any`: a 32-bit value
in a 64-bit register), a zero-extended return whose sign bit may be set is no
32-bit value at all, and the RETURN keeps its whole register (chapter
[03](03-ssa-and-simplification.md)).


### (kuna) `narrowargs` — a register parameter at the width its body reads

An ARM AAPCS or x86-64 caller passes a `uint8_t`, a `uint16_t` or an `int` in a
whole register, and a callee is free to compute with that register at full
width: `and.w r2, r1, #7`, a `uint16_t` split into two `strb` stores through
`lsrs r3, r1, #8`, an `int` read as `%edi` beside the whole `%rdi` forwarded to
another call. Heritage then makes the input Varnode register-wide, and the
recovered parameter is `unsigned int` or `unsigned long` however few of its
bits the body can observe. `ActionDeadCode` already computes exactly that: the
consume mask of every input Varnode is the set of bits any use reads.

`narrowargs` (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_narrowargs.rs`)
reads that mask. When it fits the low 1, 2 or 4 bytes of the register and
reaches the top bit of that part, the input is replaced by the part, and an
`INT_ZEXT` at the top of the entry block writes the register-wide value every
old reader now reads (`narrow_inputs`). The readers see the same consumed bits
as before, so every value the function computes is unchanged; `ActionInputPrototype` then recovers the
parameter at the narrow width, typed from the narrow input as any other. Only an
input that is a whole integer argument register of the function's model
qualifies: never a float register, a stack slot, an input a `PIECE` joins
into a wider value, or an input of a locked prototype. Two sources of a narrow mask
are not evidence about the value and stop the rewrite: a left shift, which
drops the high bits of a value of any width (`priority << 24`, and a multiply
by a multiple of 256 likewise), and a register shift amount, which ARM reads
through its low byte (`lsl r6, r7, lr` is `r7 << (lr & 0xff)`). The input is
followed to them through copies, merges, casts and the operations whose low
bits depend only on its low bits (`(a0 ^ 0x8000) << 0x10`), and the walk stops
at a mask no wider than the narrow part, which is evidence of its own. A mask that stops below the part's top bit (`flags &
0x10`, a PLL field `pllm & 0x3f`, `x & 7`) is left alone too: over the decbench
firmware those are as often `int` flags as narrow values.

The rewrite runs once the simplification loop has settled, in `fullloop`'s
`ActionDeadCode` pass (`ActionDeadCode::boxed_narrowing`); a rewrite makes
`fullloop` repeat, so `mainloop` folds the new extension into the readers that
only took the low bits back out (`a1 & 0xff` becomes `a1`). Rewriting inside
`mainloop` instead perturbed idioms it was still recognizing: a `cdq`-based
signed remainder of a narrowed `%rdi` printed as `CONCAT44(a0 >> 0x1f,a0 >> 4)
% 0xc`.

In the callee-first `decompile-all` run the narrow parameter a callee states
through `protoorder` also says how much of an argument the callee reads. Where
argument `i` of a call is passed in an integer register, and the callee's
stated parameter `i` is the low part of that same register,
`ActionDeadCode::markConsumedParameters` caps the argument's consume at those
bytes, as upstream's `FuncCallSpecs::getInputBytesConsumed` channel does for
the analysis of a sub-function (`stated_bytes_consumed`). A caller that only
forwards its own parameter there then narrows it in turn, and the argument
expression drops the bits its callee never reads: `v2 + 5` and `v2 - 8 & 0xff`
passed to the same byte parameter both print as `(unsigned char)(v2 + 5)`,
`(unsigned char)(v2 - 8)`. A stated parameter is narrow only because the
callee's own body reads only those bytes, by heritage or by this rewrite, so the
cap holds for every caller. A float parameter is never one.

What the metric sees: on decbench's ARM firmware (96 slices) the option moves
a `uint8_t` parameter from `unsigned int` to `undefined1` or `unsigned char`,
and a `uint16_t` to `unsigned short`, and an x86-64 `int` parameter read as a
32-bit value from `unsigned long` to `unsigned int`. A parameter whose type is
`int` but whose body reads only its low byte (`(unsigned char)c` stored into a
buffer) narrows as well; the C is still exact, but the declared type is not the
source's.

### (kuna) `narrowargs callers` — a 32-bit ARM parameter its callers extend

The AAPCS has the caller extend a `uint8_t`, `int16_t` or `_Bool` argument to
the whole register (`uxtb r1, r4; bl f`), and the callee relies on it: its body
reads the register at full width, every bit is consumed, and the body rule
above never fires. On ARM firmware these are the parameters decbench's
type_match finds typed `unsigned int` or `int` most often. The evidence is at
the call sites, so `narrowargs callers` (the option's default) gathers it in a
whole-binary `decompile-all` of a 32-bit ARM image
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callerargs.rs`).

After every decompile of the callee-first pass, `record` notes what each direct
CALL passes in each argument register: whether the value fits a byte or a
halfword unsigned (its nonzero-bit mask, or an argument the trimming cut from a
zero-extended register), whether it is the sign extension of one (a sign
extension, a zero extension of a byte, a constant that is one, or a copy or
merge of such values), whether it is 0 or 1, and whether the caller extended it
itself: a mask by exactly `0xff` or `0xffff` (the lifted `uxtb`/`uxth`) or an
extension of a value it computed, not of a load, a call's result or its own
input. A compiler emits that last kind for a narrow parameter and not for an
`int`, so it is what a statement needs; a constant or a byte load alone is as
often passed to an `int`.

A function is a candidate only when its callers can all be listed, which is
checked from two sides, each erring toward leaving the function open. The image
is scanned once (`arm_closure.rs (scan)` in the CLI): no 32-bit value at any byte
offset of a loaded section is the entry or the entry with the Thumb bit (a vector
table, a literal pool, a pointer in a packed record) or the entry less the
word's own address (a self-relative table), no dynamic relocation targets it,
no `movw`/`movt` pair could
build it (the halves are not matched), no PC-relative build lands on it (an
`adr`, or a literal `ldr rX, [pc, #]` followed within 64 bytes by `add rX, pc`:
the Thumb-2 and A32 PIC idiom of Linux and Android shared code), it is not
exported or the entry point, and every instruction that decodes as a direct
branch or call to it (decoded at every offset an instruction could start at) is
a call or tail jump the cross-reference walk attributes to a known function,
the function itself included (`CallGraph::arm_closed_sites`). And no decompiled
body holds the entry as a value (`taken_entries`): any constant the analysis
resolved, whatever idiom built it, equal to the entry or the entry with the Thumb
bit anywhere but as a direct call's target, nor resolves an indirect call to it,
nor flows into its code through an indirect branch. When the first pass is over,
`decide` requires the recorded CALLs to be exactly the listed references,
including a function's calls to itself; a tail jump decompiled as a branch, a
caller that failed or a call through a register leaves the list incomplete and
nothing is stated. An image whose dynamic relocations cannot be read (Android's
packed `DT_ANDROID_REL`/`DT_ANDROID_RELA` tables, where an address may exist only
as an encoded delta) closes no function at all.

What remains unseen: a table of offsets relative to the table or to another
function, read through an index the analysis cannot resolve, holds the address
in no form a byte scan can recognize. C compilers do not emit such tables on
32-bit ARM (hand-written assembly can); where kuna resolves the indirect call,
the function is left open as above. For each of the function's own register-wide
integer parameters, every call must pass a value of one narrow kind in that
same register: all 0 or 1 with one of them computed (`bool`), or zero-fitting
with one caller zero-extending (`unsigned char`/`unsigned short` at the widest
width any call needs), or sign-fitting with one caller sign-extending (`char`/
`short`). A caller that zero-extends and another that sign-extends, or one that
passes a value wider than the width, states nothing.

The function is then decompiled again (`caller_args_round`, plan order) with
the statement seeded (`seed`), and `narrowargs`' rewrite replaces the stated
input by its low part extended by `INT_ZEXT` or `INT_SEXT` at the entry
(`narrow_stated`); type inference gives the narrow input the stated type
(`input_vote`). Every call passes a value that fits, so every value the body
computes is unchanged; every caller's C passes an argument the narrow parameter
holds without loss. The redo pass may reprint 5% of the lines the first pass
printed (a function of at most 32 lines is always redone), and a redo that
fails or moves the arity keeps the first body and drops the statement. The
callers are not decompiled again. Under `on` the body rule alone runs; any other
architecture, a relocatable object, and the single-function `kuna decompile`
are unaffected. Tests: `tests/cli/arm-parameter-every-caller-extends-is-narrow.json`
and its `narrowargs on` twin, on the fixture `callerargs_thumb`.

### (kuna) The declared callee's stack contract (`kuna_calleeprotostack.rs`)

A locked prototype says two things about the stack, and until this rule
existed the pipeline acted on neither.

**How much the callee pops.** `FuncProto::resolve_extra_pop` turns a locked
parameter list into the `4 + <stack argument bytes>` a callee-cleans convention
removes, and it is the only answer available for a model whose
`<prototype extrapop="unknown">` declines to state one — which on x86 Windows is
every call, because `x86win.cspec`'s default proto is `__stdcall`. Nothing called
it, so a locked prototype still reached the stack solver as extrapop-unknown and
the push-run guess (§6) read the cleanup off the push run in front of the call.
That run is not always the callee's: an image that stages one API's arguments,
calls a second argument-less API in the middle of the run, and pushes the rest
afterwards has its staged pushes credited to the wrong callee, and the solver
latches a stack pointer too high into every later reference. The rule asks
`resolve_extra_pop` for the answer whenever the prototype is input-locked and
the model states no extrapop of its own; a model that states one already has the
exact value and is left alone, so `__cdecl`, x86-64 and every RISC spec are
inert.

A call to a function whose symbol carries a whole declaration (a `prototype`
directive, `parse line extern`, a demangled or host-declared signature) never
reaches the arm that rebuilds a prototype from parked pieces: the flow has
already copied the declaration into the call. `ActionDefaultParams` resolves
such a copied prototype too, but only when the declaration named its convention
(`ArchContext::callee_proto_model` answers for the callee). A declaration that
names none is laid out under the default model, which on x86 Windows is
`__stdcall`, yet the convention MSVC gives an undecorated helper is `__cdecl`;
reading that arity as bytes the callee pops would move every later stack
reference in the caller, so the solver keeps such a call. A call to
`void __stdcall fill(pair *p)` takes the callee's `ret 4` from the declaration;
a call to `void observe(float,float)` keeps the cleanup the solver reads off the
caller.

A declaration states a parameter list, not what the callee's code does with the
stack, so at a direct call whose callee's own returns prove its pop (the walk of
`kuna_calleepurge.rs`, recorded on the call spec at flow) the proven pop is taken
instead of the one the parameter list implies
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(resolve_declared_extra_pop)`). This matters for the parked pieces the DWARF pass
gives a MinGW i386 PE's own functions: GCC's DWARF names no calling convention,
so a `__cdecl` function is laid out under the default `__stdcall` model, and
reading its three parameters as twelve popped bytes moves every later stack
reference in the caller by twelve. A `memset` called on one of two paths that
merge then leaves the merged block reading a `memcpy` source from a slot nothing
wrote, and the outgoing arguments and return addresses of later calls print as
stores into a local struct. The `ret` of such a callee proves a pop of 4, and the
call takes it. A callee that itself calls an import (`call puts`, through its
`jmp [IAT]` thunk) cannot be read that far: the import's pop is unknown, so a
callee built without a frame pointer reaches its `ret` with the stack pointer
known only as a range, and nothing is proven.

The pop is therefore taken by the strength of what states it
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepurge.rs (PopEvidence)`),
strongest first. *Proven*: the walk found the stack pointer exactly at its entry
value at every return. *Return immediate*: every return the walk reaches adds the
same amount (`ret` is 4, `ret 0xc` is 16), the walk followed every path, reached
no `int3` and fell through into no other function, and the stack pointer at each
return is imprecise only through calls the walk could not read. If the
imprecision is the callee's own doing (`sub esp,eax`, a stack pointer loaded from
memory, a return reached at a known offset other than entry), the callee is a
stack mover and states nothing. *Declared*: what the parameter list implies.
A proven pop is taken for every declaration. A return immediate is taken only for
a declaration that names no convention, whose default-model layout says nothing
about cleanup, and is read for it with `retpop` off as well
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepurge.rs (of_declared)`):
the call then has a declared pop either way, so the solver guesses nothing
more. A declaration that names its convention, `__stdcall` included, keeps its
declared pop (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(resolve_declared_extra_pop)`). A callee whose returns disagree, or whose walk
ran into an indirect jump (a return through a popped return address included),
keeps the declaration's pop, and a model that states its own extrapop is left
alone as before.

A declaration that names no convention, for a callee that reads EAX, ECX or
EDX before writing them, keeps its declared pop
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleepurge.rs
(of_declared_call)`). It lays the register parameters out on the stack: GCC
passes a local function's arguments in registers (`regparm`), and with the
callee's true pop those phantom slots line up with another call's outgoing
arguments.

A pop taken over a declaration then stays only where it leaves the caller's
stack model exact
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(settle_declared_pops)`): every other call has a locked prototype that does
not return, or whose pop its model, an import's or a pointer's declaration, an
`extrapop` option, or its callee's agreeing returns state. Otherwise every
call that took its callee's pop gets the declared one back. The solver's
guesses for the other calls, and the arguments an undeclared callee reads,
were made against the declared pops: a GCC frame writes outgoing arguments at
fixed offsets, so one corrected pop among guessed ones moves where their
arguments are read. In a MinGW function that calls `lstrcpyA` and `htons`
through registers, `lstrcpyA` lost both its arguments, and a callee without
debug information read the last two of its three as one. This is the rule
`calleepurge` already applies to its own proven pops (`every_pop_settled`).
A call through a register that its own block loads from an import's slot
(gcc -O0's `mov eax,[__imp_X]; call eax`) counts as exact when the import's
declaration, which `ActionDeindirect` gives it later, states its pop
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(declared_import_pop)`, `decompiler/crates/kuna-decomp/src/p4_calls/kuna_slotdeindirect.rs
(register_slot)`). Without it lua's -O0 `os_setlocale` gave
`luaL_optlstring` its declared 20-byte pop back, while the slots `setlocale`
reads had been judged under the returns' pops, and the call read
`luaL_checkoption`'s `2` as its `locale`. Wherever a declared pop that its
callee's code contradicts stays, given back here or kept by its named
convention (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(keeps_contradicted_pop)`), a C runtime import that takes its pop only from
the `__cdecl` the analysis tier bound it to (Chapter 01) goes back to the
guess (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(bound_runtime_pop)`): before that binding, the guess at the import is what
absorbed the declared pop's error. In a MinGW `printf` helper that calls
`localeconv` and the image's own `mbrtowc`, declared under `__stdcall` and so
credited with popping its 16 bytes of arguments, an exact `localeconv` pop on
the same path moved every slot after the join by 16 bytes, and the count
`mbrtowc` returns was stored to the wrong field of the format state
(`tests/stages/kuna-popmix-gcc.xml`). A call through a register loaded from
the import's slot takes the bound pop only when `ActionDeindirect` resolves
it, after this pass; in such a function it keeps the guess there too
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_slotdeindirect.rs
(bound_pop)`). Before, gcc -O0's `mov eax,[__imp_localeconv]; call eax` in the
same helper took the exact pop the direct call had given back, and the buffer
`puts` prints was read 16 bytes high (`tests/stages/kuna-popmix-near.xml`).

A guessed pop does not send the declared ones back when the caller itself proves it
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callerbalance.rs
(state_every_pop)`). A `ret` finds its return address only when the stack pointer is
back at its value on entry, and two paths that meet hold the same stack pointer. The
walk follows the stack pointer from the entry over the raw p-code as a constant plus one
unknown for each callee that states no pop, so each `ret` and each join gives an
equation, and each is read alone (`solve`). Unknowns of one sign that add up to nothing are
each nothing, because no callee pops less than its return address. This is the usual case
in a GCC frame, which removes its arguments itself. A single unknown at a `ret` is a
division, taken only where every path to the `ret` calls that callee. The path past a call
that never returns seems to reach the `ret` too, and the bytes pushed for that call, or left
by a callee before it that pops nothing, would become a pop. For the same reason a join
alone proves no pop of arguments.

`push x; call f; ret` has two readings: `f` pops `x`, or `f` takes nothing and the `ret`
jumps to `x`. The stack pointer does not tell them apart, so the function keeps its guesses
unless something else does (`may_jump`). A callee-saved register that the last block loads
back comes from its own slot only with the right pop. And no jump is possible where the
`ret` could only read a slot that nothing wrote through the stack pointer, or that holds a
saved register. So a wrapper that saves no register and pushes its arguments on to an import
proves nothing.

The answers count only where all of these hold. Every equation is satisfied, also where
every pop was known before, and no block is reached with a known stack pointer on one path
and an unknown one on another. The stack pointer never stands above the return address, as
it would before the `push eax` of a `push eax; ret` that jumps to a register's value. And an undeclared callee takes off nothing,
or all that was passed to it and no less than its code reads or its caller removes afterwards
(`takes_all`): GCC's callee with a hidden result pointer pops only that pointer (`ret 4`),
a nested Delphi routine leaves its parent's frame to its caller, and a stated pop would
take the other arguments from the call. The count of what was passed ends at the first
block with two ways in, as a `cmov` makes one, so every way back from the call is also read
for an argument stored above that count (`kuna_slotargs.rs (stored_before)`). Then all pops
of the function are stated, and the calls keep their callees' own pops. An undeclared
callee's pop that only the constant of its returns states is not taken as known here unless
`option retpop` is on.

The proof is as good as the pops it takes as known. False facts need not contradict each
other: a library's own function under the name of a declared import can shift its error to
a neighbour's pop. A slot written through another register than the stack pointer is not
seen as a jump's target. Code from the middle of a function, listed as a function of its
own, does not start at the return address, so its `ret` can prove a false pop. The path past
a call that never returns can join another where a callee before that call pops its arguments
and nothing lowers the stack again; the callee then seems to pop nothing. Compilers lower it.
And a callee-saved register that the function stores after giving it another value passes for
its save, so a `ret` that jumps can read as one that returns.

The same proof replaces a guess that `StackSolver` would make wrong (`correct_guesses`, for
a function without a declared pop to settle). The solver takes a direct callee to pop
nothing, which is false for a `__stdcall` import without a declaration that is called
through its thunk (`jmp [slot]`), and takes an import called through its slot to pop what
the caller wrote in front of the call, which is false for a `__cdecl` import called from a
GCC frame. The solver also takes a pop that a direct callee's own code states only where no other call
in the function is a guess. So one callee without a stated pop makes such a callee's pop a
wrong guess too, and proving the first, even as nothing, replaces both.

The declared pops still come back, and the guesses stay, where one pop is open. The `ret` of
a function that leaves through a frame pointer (`mov esp,ebp`, `leave`) says nothing of the
calls, so there only joins can prove a pop, and only that a callee pops nothing. A pop also
stays open where two unknown callees share one equation; where a callee that pops
arguments is not called on every path to a `ret`; and where a register-argument callee keeps its
declared pop. So they do where a declared callee takes a stack parameter of more than 4
bytes, because it covers two of the slots an undeclared callee's arguments are read from one
by one, and with every pop right that callee loses an argument.

With every pop right, a GCC frame's outgoing slots line up from one call to
the next, and two readings of a variadic call depend on that. A stack slot
past a locked variadic call's named parameters is not this call's argument
when, on some path back from the call, its value reaches the call through an
earlier call's INDIRECT and that call owns the slot: it is one of the earlier
call's named stack parameters, or the earlier call is variadic too and the
caller wrote the slot for it after the call before it
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargstale.rs (stale)`). A
call without a locked prototype owns nothing here. The walk reads the slot at
its own offset through the wider ranges heritage joins it into, and both
readings apply only in a function whose every pop is exact
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleeprotostack.rs
(every_pop_exact)`); where one pop is guessed, one path's slots can sit against
another's and a slot the caller wrote would read as stale. lua's
`luaO_pushfstring(L,"%s near %s",msg,tok)` after
`luaO_pushfstring(L,"%s:%d: %s",buff,line,msg)` no longer reads the first
call's fifth argument as its own, nor `lua_pushfstring(L," in main chunk")`
an earlier call's third argument. And where heritage joins a
slot past the named parameters with a named one into one range (an earlier
call's `double` was written across both), the range yields a trial for each
whole slot past the named ones, the SUBPIECE of the range
(`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs
(guard_vararg_tail_input)`). Without it `luaL_error(L,"stack overflow
(%s)",msg)` after `luaL_checkversion_(L,502.0)` lost `msg`, which overlaps the
`double`'s upper half. The same join leaves a tail trial wider than a slot when the
range lies wholly past the named parameters. `ActionParamDouble` splits such a
trial at its low piece when its value is a PIECE of what the caller wrote
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargstale.rs
(split_tail_pieces)`), the first arm of upstream `ActionParamDouble` limited to
a locked variadic call's tail: wine's `TRACE("%p, %p\n",iface,stream)`
printed the two pointers as one `CONCAT44` once a later call's `double` joined
their slots. The other way round, heritage refines a `double` or a 64-bit
integer into two slot-sized writes when an earlier call's `double` covered one
of its slots, and the call gets a trial per slot. `ActionParamDouble` joins two
such adjacent tail trials back into one
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargstale.rs
(join_tail_halves)`), the join arm of upstream `ActionParamDouble`. Where the
call's format is a constant, immutable printf string, its conversions decide
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargstale.rs
(format_layout)`): `%f`, `%g`, `%lld` and msvcrt's `%I64d` take 8 bytes, the
join is made at those, and the split is not made inside them. The last named
`char *` is read as a format only on evidence: the callee's name contains
`printf`, or its declaration names the parameter `fmt` or `format`. An
`execl`-style `vjoin("%lld",s,NULL)` walks a list of strings, and reading its
first one as a format printed `s` and `NULL` as one 64-bit argument. A format
that may name a long double (`%Lf`) is not read, since its size depends on the
C library. Without a format to read, only consecutive pieces of one value
(SUBPIECEs of it at consecutive offsets, of any size) join, and they do not
split; a `%Lf` long double arrives as a 4-byte and a 6-byte piece. The slot
rules (`stale`, the heritage guard, the split and the join) run only on x86-32
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargstale.rs (lined_up)`),
where callee pops decide whether the slots line up. On x86-64 every pop is known
already, and joining a stack-passed long double's 8- and 2-byte pieces changed
coreutils `human_readable` (`sprintf(buf,"%.1Lf",v14,v16)` at -O0). There the
format-string resolver declares the `%Lf` as one 10-byte argument instead
(chapter [01](01-program-prep.md), `formatstring`).
`mylog(0,"%f %d\n",s[k].d,k)` after `takes_d(k,s->d)` printed the `double` as
`SUB84(s[k].d,0)` and its shifted high half, and `sprintf(buf,"%I64d|%d",x +
1,a)` printed `x + 1` as two words.

The same park is read a second time, at de-indirection. `ActionDefaultParams`
runs once at the head of the function, when a `call dword ptr [IAT slot]` is
still a CALLIND with no callee to ask about, so a parked signature reached such a
call only when something else forced the action list to restart. Asking again in
`ActionDeindirect`, where the callee has just been resolved, makes the delivery
deterministic rather than incidental.

**How much of the caller's stack it can reach.** `Heritage::guardCalls` (§4.3,
*Effect lists*) asks the prototype what the call does to every heritaged range
and gets `unknown_effect` for the whole stack, so an INDIRECT guard is planted
over each of the caller's slots. That is the honest answer for an unknown callee.
For one with a locked, non-variadic prototype it is not: the callee owns the
return-address slot and its own parameter area, and nothing above them. A range
wholly above that floor — the prototype's extrapop, read as a signed offset in
the stack space's own width — is left unguarded, so a value staged before the
call reaches the call it was staged for as the constant or address-of the source
wrote, instead of a local assigned on the line before.

The claim is declined wherever it is not evidence: the prototype must be locked
and non-variadic, the floor must come from the rule above, and the range must be
one no pointer in the caller can reach. That last test is
`AliasChecker::has_local_alias` — the same one `FuncCallSpecs::checkInputTrialUse`
applies before it will call a stack slot a parameter. It is what keeps
`ReadFile(h,&buf,…)` correct: `buf`'s address is taken, the callee writes it
through the pointer, the guard is what models that write, and it stays.
`has_local_alias` answers only for locals below the return address, so the
same question is asked of the caller's own parameter area
(`AliasChecker::has_parameter_alias`): a slot there is reachable once any
address at or below it in that area is taken. MSVC x64 spills a value into the
home slot its caller allocated and passes the slot by reference (every Qt
`connect(sender, &Class::signal, …)` does), and without that test the store
before the call was dead. Both are asked of the range's last byte too, because the address may lie inside it:
`v = p; n = strlen((char *)&v + 1);` stored a word of which the call gets the second byte, and the store was removed.
The gather is deferred and cached for the length of one heritage pass, so a function
that never reaches the locked branch never pays for it.

The alias walk is additive from the stack base. A function that saves its frame
pointer, rebinds it to the stack pointer around a call, and restores it from
memory gives every later `&local` a base that the walk cannot follow, and the
floor rule would drop the guard that models a declared callee's write through
that pointer. Heritage therefore records, at the head of every pass and before
SSA simplification can fold the nested setup away, whether the same register
captures the stack base more than once. The evidence is read off raw storage,
because register reads are not yet linked when the guards are planted, and it
is kept for the rest of the function. When it is present, the floor rule also
asks each declared pointer argument of the call to prove it is disjoint from the
range, and it keeps the guard when one cannot. Ordinary argument staging never
captures the stack base twice and keeps the plain rule.

`RuleIndirectCollapse` trusts a cached `nolocalalias` mark on an INDIRECT's
output. For a call with a locked input list and a store effect, it first checks
every declared pointer argument that normalizes to a concrete frame range. If
the pointee's range overlaps the INDIRECT's storage, the mark is stale and the
INDIRECT stays. This keeps `q[0] = 0` across `fgets(q, …)` when the alias mark
missed the buffer. In a function with the rebound-frame evidence above, a
pointer that is still an unresolved frame-derived expression keeps the INDIRECT
too, until the merge resolves. Elsewhere such a pointer is usually a cursor into
a local buffer, and it defers to the mark.

### (kuna) `swiftcall` — Swift's `self` and error registers

Swift's convention adds registers the C model has no row for: `swiftself` (x20
on arm64, r13 on x86-64) carries a method's `self` when it is one pointer, and
`swifterror` (x21 / r12) carries a throwing function's error back to its caller,
which zeroes the register before the call and tests it after. Two more models
describe them, derived when the compiler spec is read from its own default
model on any language with those registers (x20/x21 at eight bytes, AArch64;
R13/R12, x86-64) unless the spec declares models of the same names
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_swiftcall.rs (derive_model)`,
the way a spec with no `__thiscall` gets one cloned off its default), so a
vendored spec stays as Ghidra ships it and a spec a Ghidra host sends carries
them too. `__swiftcall` is the C model with one more input entry ahead of the
others,
`swiftself` with `storage="class1"`: a storage class of its own opens its own
resource section (§4.1), so the register is a parameter exactly when the body
reads it, a body that reads only `x1` does not grow a `self`, and one that reads
only `x20` does not grow `x0`; no declared type is ever assigned to it. Ghidra's
`AARCH64_swift.cspec` instead lists x20 first among the integer registers of a
`__thiscall`, so any argument in x0 forces a `self` before it. `__swiftcall`
keeps x20 and x21 among the preserved registers, as a non-throwing callee
keeps them; `__swiftcall_throws` moves the error register to the killed ones,
so the value a caller tests after the call is the callee's.

A convention can be bound to a function without a signature: the analysis
tier's `(addr, model)` facts land in `Architecture::loader_proto_models` and
reach every function's handle as `ArchContext::bound_proto_models`
(`decompiler/crates/kuna-decomp/src/substrate/context.rs
(ArchContext::bound_proto_model)`). The function's own decompile, when no
prototype is declared for it, sets the model on its prototype and locks the
model alone, so `ActionPrototypeTypes` keeps it and input recovery runs under
it; a parameter lock (a class getter's pinned `self`) is applied on top and
does not displace the model; `ArchContext::callee_proto_model` answers the
bound model for a callee with no declared pieces, and `ActionDefaultParams`
gives a call to it that model instead of the evaluation default, so the
caller's argument recovery sees the callee's `swiftself`.

What the binding cannot do is type the parameter, since a declared parameter
fixes the arity. An input hint names and types one input storage without
locking anything (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_inputhints.rs`,
`Architecture::loader_input_hints`, seeded onto the `Funcdata` with the model):
when recovery finds the body reading the hinted register at the hinted size,
type inference gives that input the hinted type, as it gives `elfmain`'s
runtime arguments theirs, and propagation and record synthesis leave it in
place; the recovered parameter takes the hinted name. A hint with no type
names the parameter only. A body that never reads the register declares
nothing.

Two call-site rules read the image's Swift registers
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_swiftcall.rs`,
`ArchContext::swift_abi`, present only when the pass bound the convention).
A call whose block writes zero to the whole error register as its last write
before the call — a constant copy, the register `xor`ed with itself, or the
zero extension of either — and whose next read of the register compares it
with zero is a throwing Swift call, direct or indirect, and
`ActionDefaultParams` gives it `__swiftcall_throws` (`throwing_call`): the
test after it reads the callee's error, so `try?`'s fallback and a `catch`
block survive, and the call passes the `self` the caller set. The test is
what tells the error register from an ordinary callee-saved variable: the
register is one in every Swift function that does not throw and in any C or
C++ code linked in, and a zero written there before a call and read back as
a value (a loop counter, a sum) is still that zero after the call
(`tested_after` keeps the register and up to three copies of it in view,
follows a store of one of them to a stack slot (a base register plus a
constant) into a later load of the same slot while the base register is
unchanged, so a caller that spills the error register, reuses it and tests
the reloaded value is still a caller of a throwing function, passes over any
other store of them, and takes a zero the instruction
first loads into a temporary as the constant: the arm64 `-Onone` caller
copies x21 and stores the copy before its `cbnz x21`, and arm64 compares a
register with an immediate zero through such a temporary). And a struct or
enum member found by symbol may take `self` exploded into its trailing
arguments rather than in `swiftself`, so a call to one keeps a `swiftself`
argument only when the caller set the register for that call: a value that
reaches the call through an `INDIRECT`, or past another call on the dominator
path from its definition (or from the entry, for the caller's own input), is
scored no-use in `ActionActiveParam` (`stale_self`). A call to a C function
does not count (`may_take_self`): one under a non-Swift model whose callee
has a C name (`swift_retain`, `objc_msgSend`, a `@_cdecl` export, not an
engine `sub_`/`FUN_` placeholder) preserves the register and reads none of
it, so a value set before it is still set for the call that follows. Nor
does a direct callee whose body leaves the register unread: on its one
straight path from the entry, before any branch or call out of it, it writes
the register first or returns without touching it (`seed_self_readers`, read
in the decompile drive while the translator is reachable and cached per
image, and again after a restart re-flow; the probe is `first_touch`'s linear
scan, which passes over a store of the register through the stack pointer and
a load back into it, but counts a store of it anywhere else, and the copy a
`push` or `stp` makes first, as a read). A Swift leaf such as
`tick(x) = x * 3 + 1` called between the caller setting r13 and a mutating
call so leaves that call its `self`. Nor does a callee a symbol names as a
Swift function of a module rather than a member of a type
(`SwiftAbi::no_self`, from the analysis tier's `swift_types.no_self`): such a
function takes no `self` and preserves the register whatever its body does,
so `spin(_:)`, whose loop puts a branch on its first path, leaves the call
after it its `self` too. Any other Swift function, unnamed callee or
indirect target may read it.

A method passes its own `self` on without touching the register: `settle`
calls `fee(for:)` and its own getter with x20 / r13 exactly as it received
them. That value is the function's input, and an input in a register the
model preserves across calls reads, to the realistic-ancestor walk, as no
argument at all, so every such call dropped it. A `swiftself` trial whose
value is the caller's own input, at a call under a Swift model in a function
decompiled under one, is scored active at a direct call (`passes_own_self`),
through copies too (a `self` saved in another callee-saved register and moved
back is still the caller's own), after `stale_self` has had its say for a
callee that may not take `self`. A call that then passes nothing but that
`self` is, for the callee-body and sibling rules (`calleearitybody`,
`calleearity`), still a call that recovered nothing, so the arguments they
would have found for it are found after the `self`. An
indirect call takes `__swiftcall` too when its block loads the target from
memory and the call shows it is Swift's (`indirect_call`): the slot is
reached through another loaded pointer (an isa's vtable, a witness table
read out of a container), or the caller writes `swiftself` after the
previous call (a method's `self`, a witness's, a closure's context). A C
function pointer loaded from a global or from a field of a pointer the caller
holds, with `swiftself` left alone (`h.hook(x)` for a `@convention(c)`
field), keeps the C model; so does a trap's target or a coroutine
continuation returned by the previous call, which is not a load. Whether such a call passes
`swiftself` is decided by its target alone (`indirect_self`): the register is
an argument exactly when the target is loaded through the isa of the value
the register holds (`obj->isa[k](obj, …)`, a method dispatched on that
object, copies seen through), and no argument otherwise. The compiler also
reloads the callee-saved register for its own reasons before a call that
does not read it — a value witness's `destroy`, called with the value and
its metadata in the argument registers — and that value is no `self` there.

### (kuna) An MSVC by-value class sized at the call (`kuna_msvcbyval.rs`)

An MSVC name states every parameter's type but not the size of a class passed by
value, so `msvcsig` (01) applies a `__cdecl` import's parameters up to the class
and leaves the rest of the list open, as for a variadic call. The open tail is
then left to the trials, and the trials cannot take it: MSVC reserves the class's
outgoing slot (`push ecx`, or `sub esp,n`), copy-constructs the argument into it
through a pointer (`mov ecx,esp; call ??0`), and `checkInputTrialUse` refuses
every stack trial at or above an address the caller takes. So
`?MakeStack@@YA?AVArr@@V1@AAV1@1@Z` (`Arr MakeStack(Arr, Arr &, Arr &)`) kept only
its hidden return pointer, and the pushes for the class's slot and the two
references rendered as stores before the call. `msvcsig` therefore also parks the
whole declaration of such an import — every parameter, the class as a
placeholder — when that class is the one thing it does not state (no second
by-value class, no `...`).

The caller pops a `__cdecl` callee's arguments, so where the next instruction
after the call is a single `add esp,k`, `k` is the argument bytes. A `pop` raises
the stack pointer the same way but also reads the stack, and a run of pops (MSVC
`/O1` cleanup) cannot be told from a `pop ebp` epilogue locally, so only an
`add esp,k` is read and a pop cleanup is declined. So is one followed by another
bare `add esp` before the next call, branch or return
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_msvcbyval.rs (split_cleanup)`):
the cleanup may be split (`add esp,8; add esp,4`), and its first half is not
all of it. At the end of
`ActionDefaultParams`, once every call has its prototype and its pop, each call
to a parked declaration whose prototype is still the open one is read this way
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_msvcbyval.rs (size_slots)`):
the call takes the full declaration, the class an `undefined` of the slot's width
(an `undefined1` array past 8 bytes), locked under the call's own `__cdecl`
model, before `ActionFuncLink` reads it. The size is the call site's, not the
import's; a call with no such cleanup keeps the open tail.

`k` by itself over-counts: a compiler may fold padding above the arguments, a
local, or an earlier call's deferred pop into the same `add esp`, and any of
those would over-size the class and shift the parameters after it. So the raw
p-code of the call's block is walked back from the call, tracking the stack
pointer by its constant adjustments to the top of the argument area, and the
class's size is taken from the stack itself, not from `k`, in one of two ways:

- **A class with a copy constructor** (and the `GetArr()`-style by-value return)
  is built through a pointer, not pushed, so its slot is exactly the one
  reservation the builder captured — the `push ecx` (4 bytes) or `sub esp,n` (n
  bytes) the builder's `this` or return pointer sits at the bottom of. The sizing
  is accepted only when the declared parameters plus that reservation account for
  the whole cleanup (`known + reservation == k`); a padding `sub esp` or a local
  released by the same `add esp` makes `k` larger and is declined. This is what
  keeps `Take3(5, x)` with 8 bytes of padding, or `MakeStack` with 8 bytes of
  dead `push ecx` locals, from absorbing those bytes into the class.
- **A trivially copyable aggregate** has no constructor and is stored directly,
  so every byte of the argument area is a push: the slot is `k` less the declared
  parameters only when no byte of `[4, k+4)` is a reservation nothing wrote (a
  padding or local gap), which is declined.

Either way, once the slot is placed, an address formed from the stack pointer
into a still-live byte of the argument area outside the slot declines the
sizing: that byte is a local the same `add esp` releases (its address handed to
a call such as `Fill(&r)`, or a value read through it), not an argument.

Known limits, where the stack carries no evidence that tells the shapes apart
and the feature prints a wrong size: a single reservation larger than the class
(`sub esp,12` for a 4-byte class, its padding folded into the same instruction)
reads as a 12-byte class, since MSVC reserves exactly the class's 4-byte-aligned
size and nothing else bounds it; and for a trivially copyable aggregate, a value
pushed above the arguments that the function never reads or addresses (a dead
`push 0` local) and that the same `add esp` releases reads as part of the
aggregate. An 8-byte class reserved by two `push ecx` is declined rather than
sized, since only the one reservation the builder captured is counted.

The walk declines, too, when an earlier call on the way pops an amount its model
or locked prototype does not state exactly (a deferred pop), when the stack
pointer is written as anything but itself plus a constant, when a reservation
straddles the top of the area, or when the walk leaves the block. And the full
declaration must lay out under the `__cdecl` model exactly as the walk placed it,
which declines an 8-byte class after an odd number of 4-byte slots, where the
model aligns the 8-byte parameter to a boundary the stack does not use.

**The object.** A slot whose address the caller forms during the walk is an
object as well as an argument, so `ActionRestrictLocal` leaves it mapped instead
of marking it as the call's parameter storage
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_msvcbyval.rs (keeps_slot_mapped)`),
and whatever fills it through that address prints as the same local the call is
passed. The walk also finds the call that builds the object: for an earlier
call whose MSVC name makes it a `__thiscall` constructor (`??0`), the latest
write of `ecx` before it is the `this` it receives; for one whose applied MSVC
declaration returns a class by value, the latest push to its first stack
argument is its hidden return pointer (both recorded at the analysis commit).
That value is traced back through register copies to the stack pointer, and
when it is the start of the class's slot while the slot is still unreserved
further back, that call builds the argument. `Heritage::guardCalls` (§4.3,
*Effect lists*) then gives the builder a `killedbycall` effect on every range
inside the slot instead of `unknown_effect`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_msvcbyval.rs (constructed_ranges, constructs)`):
the slot's value after the call is one the call creates, not one it may modify,
so the `ecx` value `push ecx` stored to reserve the slot is dead, and the
function no longer gains `ecx` as a parameter it only pushed. `Build` becomes
`Arr::Arr((Arr *)&v1,a1); MakeStack(a0,v1,a1,a2);` with three parameters, and
`MakeStack(GetArr(), x, y)` becomes `GetArr((Arr *)&v1); MakeStack(a0,v1,a1,a2);`.
Where no builder is found, the slot is still mapped and keeps the value pushed to
reserve it, which is what the machine code passes.

Inert while `cppsig` is off, and a class passed by value to a callee-pops convention
is still refused there (its pop would depend on the missing size).

### (kuna) A program's call of its own entry function (`kuna_statedcall.rs`)

A PE's `main`, `wmain`, `WinMain` and `DllMain` are declared with what the C runtime
or Windows passes them (`entrymainproto`, chapter 1), and the function is marked as a
*stated entry* (`Architecture::set_stated_entry_prototype_at`, read through
`ArchContext::is_stated_entry`). The startup's call sets every declared argument. A
program that calls `main` to start over sets none: `std::cout << "Try again\n";
main();`. Seeded with the locked declaration, as any declared callee is, that call took
whatever its argument registers or stack slots held, and on i386 those are the slots of
the call before, which then printed without its own arguments:
`std::operator<<(); _main((int)v1,(char **)v2,v3);`.

`ActionDefaultParams` therefore asks `kuna_statedcall::at_call` about each call of a
stated entry. The whole declaration stays where the caller passes every parameter:

- a register parameter is written on every path from the call before, or from the
  function's entry, to this one (a bounded backward walk of the raw p-code);
- a stack parameter is written for this call and no earlier one
  (`kuna_slotargs::set_for_call`): after the call before, or, ahead of it, by a push, as
  `push 10; push eax; push 0; push 0; call [GetModuleHandleA]; push eax; call _WinMain`
  does, with one slot at least written after it;
- a jump thunk, whose first instruction is the call, hands on its own arguments.

Any other call keeps the declared result and convention, and its arguments are recovered
as for a callee with no declaration.

Two more seams read the mark. A wrapper that ends in a jump to `main` returns its result
(`returns_result`): upstream takes no return value straight from a call, and
`passthrough`, which takes one from a callee recovered in the run, leaves a declared
callee out. It is taken where every live RETURN hands back the result of a call that
took the whole declaration, in the declared storage, and nothing else reads it. The
`main()` of a program that starts over says nothing about its caller, which is `void` as
often. And in the entry function itself, the `PIECE` of a declared 32-bit argument under
the rest of its register, which nothing writes, is a zero-extension of the argument
(`above_argument`, in `RulePiece2Zext`), since the runtime fills `ecx` with a 32-bit
load: `say(argc,argv)`, not `say(CONCAT44(v1,argc),argv)`. A Mach-O `main` takes the
same rule. It waits until every call's arguments are settled, because a trial reads an
extension as a value computed for the call.

### (kuna) What a Mach-O `main` hands on (`kuna_mainargs.rs`)

`int main(int argc, char **argv) { return run(argc, argv); }` reads neither argument: both
are still in their registers at the call. Recovery finds no input, so a `main` seeded as
`machomain` seeds it (chapter 1) printed `int main(void)` and `return run();`. With the
declaration locked, both are values every call may be handed, so a `main` that calls
`hello(void)` and then reads `argv[1]` printed `hello(argc)`.

The callee answers both. Right after the flow build, `kuna_mainargs::seed` walks the raw
p-code forward from the entry for the calls a runtime argument's register reaches with no
write and no other call before it (the AArch64 stack probe is none). For each it asks
whether the callee takes the register:

- A declaration takes its named parameters' registers and no others. A variadic one also
  takes as many registers after them as its constant format converts, and an unknown
  number where the format is not a read-only constant. Apple's AArch64 convention puts
  every variable argument on the stack, so there it takes none.
- Without a declaration, the callee's instructions are read from its entry along every
  path, up to a write of the register or a return. A read takes it. A call or a jump to a
  declared function asks the same question of the target, with the registers still
  unwritten there. An indirect call or jump, a system call or an undecodable instruction
  leaves the answer unknown, as does a body that reads the last integer argument register:
  a variadic function saves them all whatever its caller set. So does a question that needs
  more than 4096 instructions, or that comes after the questions of this `main` have read
  32768 together.

The walk also notes the argument registers `main`'s own instructions read before they are
written. `main` is declared, before its pipeline runs, through the last argument some call
takes or an instruction reads (chapter 1). An unknown answer counts for `argc` and `argv`,
which nearly every `main` declares, and not for `envp` or `apple`. Where no call takes one
and the reads are the first arguments, or there are none, nothing is locked.

In the recovery of a call's arguments (`checkInputTrialUse`), a trial that holds
`main`'s own argument in a register the callee takes is active (`hands_on`). Before the
list is laid out, `shed` drops the trailing trials that hold `main`'s own argument in a
register the callee does not take. An untaken register ahead of a taken one stays, since a
list has no holes: `run(argc,argv)` where `run` reads only `argv`.

`shed` also drops the variable arguments past those a constant format converts, on Apple's
AArch64. An unoptimized `main` spills its arguments right above the outgoing ones, and once
declared they are values: `printf("%s %s\n",v2,v1,apple,envp,argv,argc)`.

The pass has no option of its own. It runs only for the entry `machomain` names in a Mach-O
image. The tests are `tests/cli/mach-o-main-*.json`.

### (kuna) A call's own return-address push (`kuna_callpush.rs`)

An x86 `call` lifts as three p-code ops at one instruction address: the stack
pointer steps down one word, the fall-through address is STOREd at the new
stack pointer, and the CALL transfers. In a frame whose stack pointer stays a
constant offset from its entry value, `RuleStoreVarnode` (chapters 03 and 06) turns that STORE
into a COPY to a stack slot nothing reads, and dead-code elimination removes it,
so no push is ever printed. After an `alloca` (`sub rsp, rax`) the stack pointer
is the entry value minus a run-time size: the STORE keeps its pointer, and every
later call in the function printed its push as a statement of its own,
`*(unsigned long *)&v28[-8] = 0xbc79;` before `fstatat(...)`. Over the cast
census's 45 binaries at three optimization levels these were 1,607 statements
in 75 functions; on the functions kuna and IDA both emit they carried 856 of
the 1,252 `(unsigned long *)&v` casts kuna printed, and IDA prints no statement
for them.

`RuleCallPush`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callpush.rs (RuleCallPush)`,
always on) deletes such a STORE. It runs in `oppool2` directly after `RuleStoreVarnode`, so
a push in a tracked frame is that rule's COPY before this one sees it, and it
matches only when every one of these holds
(`kuna_callpush.rs (is_call_push)`): the stored value is a constant one
pointer word wide lying at most 15 bytes (the longest x86 instruction) past the
instruction's own address; a CALL or CALLIND follows the STORE in the same
basic block at the same instruction address, so both came from one `call`; that
call's destination is not the stored address (`call 1f; 1: pop` reads the
pushed word back, and is the one idiom whose caller does); the pointer, through
COPY and CAST, is the stack pointer register as that same instruction wrote it;
and `RuleLoadVarnode::check_spacebase` cannot place the pointer on the stack. A
callee that pops its return address as data is lifted as a BRANCH by
`callpopret` (chapter 02), so no CALL remains for the rule to match.

The deleted store writes the slot below the stack pointer that only the
callee's `ret` reads, which the C call already performs, so no value any printed
statement computes changes. What follows from the deletion is the ordinary
pipeline reacting to one fewer may-alias STORE, and each of these was read in
the whole-corpus diff: the INDIRECT guards the STORE planted over the stack
collapse (`RuleIndirectCollapse`, whose causing op is now dead), which also frees
tracked return-address slots those guards alone kept alive; a load or call
result held in a temporary across the push now prints at its use; a block that
held only the push beside a condition merges into the condition; a tail block
the push kept large is duplicated into its predecessors instead of reached by
`goto`; and a stack array whose lowest slot was the push is declared from its
next slot, with every reference shifted by the same amount. Stores of
stack-passed arguments through the same pointer, and a stack probe's
`*p = *p` touch, are not the call's push and stay.

### (kuna) `returnpair` — the register-pair return split

Provenance: upstream issue GH-6990, implemented kuna-side
(`decompiler/crates/kuna-decomp/phases.toml` records the row against P4 /
`trial-budget`). On ABIs whose output list joins a register pair (SPARC
`o0:o1` and relatives), a void or single-register function can *passively*
keep its second output register alive — a prologue value rides the
save/restore window to the RETURN untouched, its trial passes ancestor realism
(the movement is real, just not a return value), and §4.2's
`build_return_output` dutifully emits `return CONCAT44(...)` with a
double-width return type. The extension is a one-line gate at the join point:
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_returnpair.rs
(keep_single_return)`, read in `coreaction_protos.rs
(ActionReturnRecovery::build_return_output)` — when `option returnpair single`
is set, a gathered multi-register return is truncated to its first
(least-significant) register instead of joined. The flag rides
`decompiler/crates/kuna-decomp/src/infra/architecture.rs (Architecture)`
(`return_single`, default `false` = upstream `pair` behavior) and is copied
into the per-function snapshot per 00 §0.5.

It is a **destructive opt-in**, deliberately not flipped in the default-on
sweeps: the gate cannot distinguish a passively-live pair from a genuine
128-bit two-register return, and the DIV-2 ablation (`docs/history.md`)
found 3 of the 675 upstream assertions legitimately need the join — a global
`single` default would truncate real wide returns. Flip it per function on the
CONCAT-return symptom; the symptom table and flip guidance live in
[`docs/options.md`](../options.md#returnpair).

### (kuna) A return register tested on the same condition twice (`kuna_condexeret.rs`)

`AncestorRealistic` fails a return trial as soon as one MULTIEQUAL input is
the function's own register on entry and not directwrite, so one path that
leaves the register untouched is enough to make the function `void`. A register
written under a condition and then branched on by the same condition again has
such a path — the first branch taken, the second taken too — that cannot run:

```text
twice:  cmp rdi,rsi; jae 1f; mov eax,0; 1: jb 2f; lea rax,[rdi+rsi]; 2: ret
```

`ActionConditionalExe` threads the merge block at `1:` and the path is gone,
but it runs at the end of mainloop, after `ActionReturnRecovery` has already
spent the output container's only pass, so `twice` printed `void twice(void)`
while the one-branch spelling of the same logic returned a value. Upstream has
the same order.

When the walk fails at a non-directwrite
function input read by op `m`
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
(AncestorRealistic::input_fail_reader)`), and `m` is a MULTIEQUAL in a block
`ActionConditionalExe` could thread — two in-edges that lead back through
straight-line blocks to one block ending in a CBRANCH, two out-edges, and a
CBRANCH on the same condition as that block or its complement
(`BooleanExpressionMatch`), i.e. `ConditionalExecution::verify` short of its
op-removability test
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_condexeret.rs
(threadable_block)`) — a second walk runs from the same RETURN
(`kuna_condexeret.rs (remember)`). That walk is put in *collect* mode
(`funcdata_varnode.rs (AncestorRealistic::collect_inputs)`): a non-directwrite
function input is recorded and passed instead of failing there, so one walk
reaches the end and sees every such input on every path. The trial is
remembered — with the merge blocks that read those inputs, and the inputs'
storage — only if that walk otherwise succeeds and every input it recorded is
read in a threadable block. So a failure that is *not* a same-condition merge,
anywhere on any path, stops the trial from being remembered at all: in the
counterexample below the sfp body's writes sit behind merges on unrelated bit
tests, so `comp` is never remembered.

At the end of the last normal pass (`kuna_condexeret.rs (end_pass)`), if a
remembered trial is still unchecked, the budget grows by one and the container
stays open into the next mainloop iteration
(`kuna_condexeret.rs (remembering)` marks that one pass). That pass re-walks a
remembered (trial, RETURN) pair only once *all* of its merge blocks are gone
from the graph (`kuna_condexeret.rs (check)`), and the re-walk runs in *strict*
mode: every function input overlapping the recorded storage fails the walk
whether or not it has become directwrite in the meantime
(`funcdata_varnode.rs (AncestorRealistic::forbid_inputs)`). Everything else the
first walk met already passed it, and the recorded inputs are exactly the
places it would have to pass now, so the re-walk can succeed only where
threading has left no path from the register's entry value to the RETURN. It
cannot pass for an unrelated reason — a later rewrite that makes the register
directwrite does not help, because the strict mode ignores directwrite on the
recorded storage. This is why a bare merge-gone gate is not enough: a fresh
whole-graph walk on the later IR can pass this function for a reason unrelated
to the removed path (kuna's own `__sfp_handle_exceptions` did), and the
collect/strict pair ties the retry to the threading itself.

The container then closes, so the extra pass happens at most once per recovery.
Call-site trials never get it. With the gate off the container closes after
its normal budget, as upstream.

Holding the container open one iteration longer means the mainloop tail runs
while every RETURN still reads all output trial registers. `ActionConditionalConst`
assumed a RETURN's slot 1 is its value and wrote a constant known for another
trial register there; that is fixed at its root in chapter 03 (Conditional
constants), for every open container, not only this one.

`passthrough` (§ above) claims a tail call's result before the ancestor walk
and skips the walk for that trial, so a claimed trial never reaches the
remember step; in the extra pass only remembered (trial, RETURN) pairs are
looked at, and `keep_tail_return_whole` still runs once, just before
`derive_output_map`, which with a pending retry happens after the extra pass.

### (kuna) A use the re-test rules out (`kuna_condexeretuse.rs`)

The retry pass covers a return trial whose ancestor walk fails at an input. The
same merge blocks also fail return trials through the sole-use check. ARM
conditional execution writes the return value and returns under one
condition, and tail-calls under the other:

```text
pick:   cmp r0,#0; moveq r0,#7; bxeq lr; b getv
```

The `moveq` becomes a block that writes 7, the `bxeq` a merge block that
branches on Z again. In the graph the 7 flows through the merge's MULTIEQUAL
into both the RETURN and the tail call's `r0` argument slot, though the
execution that wrote it always takes the return. `ActionReturnRecovery`
scores output trials before `ActionConditionalExe` removes the merge, the
CALL counts as a competing use, and `int pick(int a) { if (a) return getv();
return 7; }` printed `void pick(int a0)`.

A sole-use walk matched at a RETURN
that fails, and that passed through a MULTIEQUAL in a merge block of the shape
the retry pass uses, is walked once more
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
(Funcdata::only_op_use)`). In the repeated walk, a value that enters such a
MULTIEQUAL through exactly one in-edge fixes the merge's branch for that
execution: the edge leads back through straight-line blocks to one out-edge of
the init block, and the merge tests the same condition or its complement.
`ConditionalExecution::forced_out_block`
(`decompiler/crates/kuna-decomp/src/p3_dataflow/condexe.rs
(ConditionalExecution::forced_out_block)`) names the out block, using the
control-flow tests of `ConditionalExecution::verify` without its
op-removability test. The MULTIEQUAL's output carries the merge and that out
block, and so does every value computed from it inside the merge block
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_condexeretuse.rs (carried)`).
A use of such a value outside the merge block is skipped when the forced out
block cannot reach it (`kuna_condexeretuse.rs (cannot_arrive)`). The
reachability walk follows only the forced out-edge at any other such merge it
enters through one in-edge, so a 64-bit `moveq r0,#7; moveq r1,#0; bxeq lr`,
whose first value passes two merges that re-test Z, is handled too. Past 4096
visited (block, in-edge) states every block counts as reachable.

A skipped use is one the value being scored cannot reach. Skipping uses is
only half of the argument, though: the repeated walk passes only if it also
reaches the RETURN slot being matched through a use it did not skip
(`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs
(Funcdata::only_op_use_walk)`). Without that, a value whose forced branch
leads away from the RETURN would pass with nothing checked: in
`cmp r0,#0; moveq r0,#7; beq 1f; str r0,[r1]; bx lr; 1: b 1b` the 7 goes
into the spin loop, the STORE and the RETURN are both out of its reach, and
the function must stay void; the same holds when the 7 is passed to a call
that does not return (`bleq exit`). With both conditions, the repeated walk
answers upstream's question for the executions that exist: the value reaches
the RETURN, and every use it can reach on the way was checked. It keeps the
upstream rejection when a value is reached both through such a merge and
along another route, since the uses it skipped would then be real.
Uses the scored value can reach still reject the trial: in `differ`
(`cmp r0,#0; moveq r0,#7; cmp r1,#0; bxeq lr; b getv`) the second test is on
r1, the 7 reaches `getv` when `a1 != 0`, and the function stays void. A STORE
of the value on the returning path (`streq r0,[r1]`) still rejects too. The
repeated walk runs only when the first walk fails after entering such a merge.
Call-site input trials are untouched, so the tail call still shows the phantom
`getv(a0)` argument the infeasible path gives its `r0` trial. With the gate off
the check is upstream's.

### (ida) The uncomputed half of a recovered return pair

The same passive-pair symptom, decided on evidence instead of by fiat, and
therefore default and unflagged
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_returnuncomputed.rs`). Two
shapes reach a RETURN carrying a register the function never meant to return: a
**callee-saved restore**, where the epilogue reloads a register from a frame slot
the function only ever read, and a **clobber at a synthesized return**, where the
flow model turns a call that never returns into one and the output registers hold
the callee's INDIRECT creations. Both are movement ancestor realism is right to
call realistic — it is asking whether a value could legitimately *reach* the
RETURN, not whether the function meant to return it — so the pair forms, and on
x86-64 SysV the result is `undefined16 main(…)` whose emitted body writes
`v[8] = <uninitialized stack slot>`: output that reads memory the function never
wrote.

The rule is that a half carrying no value the function computed is not a return
value. "Computed" is a bounded walk back through the operations that only *move* a
value — copies, phis, indirects, piece/subpiece reshaping — stopping at the first
one that produces one. An unwritten Varnode and an INDIRECT creation are
uncomputed; a constant is computed, because returning a literal is a real return;
an unwritten global (a persistent RAM Varnode) is computed too, because a value
read out of the program's own data is one the function chose to return —
`mov ax,[g]; mov dx,[g+2]; ret` returns `CONCAT22(dat_g2,dat_g)`, where taking
the global for a leftover kept `AX` alone, and an i386 `mov edx,5; mov eax,[g];
ret` lost the whole return under the `EDX:EAX` rule below. That holds only in a
pair joined in its ABI's order. On an ABI that returns the first register high,
a pair `bejoin` does not prove to be one value is joined first register low
(`kuna_pairs_first_low`), on the reading that the second register is a leftover
this repair drops, so there a global in the second register stays uncomputed:
SPARC's `restore` copies `%i1` into `%o1` whatever it holds, and an `int` that
read a global into `%i1` for a store would otherwise come back as a swapped
`CONCAT44` (`tests/stages/kuna-returnglobal-sparc.xml`). Anything the walk cannot
classify is computed, so an unfamiliar shape keeps today's answer. The RETURN is
then rewritten to the surviving half and the dead concatenation destroyed.

(kuna) A RETURN that leaves both registers of a little-endian pair as they came in is
`return x;` of 8 bytes where another RETURN works its upper half out from the same
argument (`kuna_returnuncomputed.rs (depends_on)`), and keeps the pair.
`kuna-cli/tests/pair_in_place_cli.rs` pins it.

Timing is the load-bearing detail. At recovery time the restore is still
`COPY(LOAD(sp − k))` and indistinguishable from `return *p`, so there is nothing
to decide on; the repair therefore runs in the one-shot tail, just before
`ActionOutputPrototype` reads the storage and type off the RETURN, by which point
heritage has resolved that load into a bare unwritten Varnode. A genuine wide
return is safe from it twice over: both halves of a real struct return are
computed (built from constants, arithmetic, or loads through a pointer — a LOAD
is not a move, so the walk stops there), and the rule only ever edits a value
concatenated from two halves, never a lone recovered return register. Where every
half is uncomputed — the synthesized-return case — the low, first-in-class
register is kept so the function's output storage still agrees across every
RETURN. A pair joined first register high is left alone: return recovery joins
one that way only when its low word is part of the value, and a declared
return is placed that way by the model (see the join order above; `decompiler/crates/kuna-decomp/src/p4_calls/kuna_bejoin.rs
(first_register_holds_high)`).

When only the high half carries a value and it is the second register of an
i386 `EDX:EAX` join (`kuna_retcallhalf.rs (in_pair_second)`), the RETURN keeps
neither half: the model never returns `EDX` on its own, and keeping it printed a
dead byte write after a call (`movb gc1,%dl; xorb $0,%dl; ret`, or `setne %dl;
ret`) as `unsigned int f(...)` returning the call's leftover `EDX`. The function
then returns `void`, as it does when no pair forms.

A high register the function set to zero is computed too, so the pair of a
zero-extended 64-bit return survives this repair. The earlier trim that narrowed
it to its low register, and printed `unsigned long long` as `int`, refuses a pair
no wider than eight bytes (chapter [03](03-ssa-and-simplification.md) §3.3).

#### A literal zero folded into the pair

The rule pool runs before the repair and can rewrite its concatenation. A
literal zero low half is the shape it changes: `RuleConcatZero` turns
`PIECE(hi, 0)` into `ZEXT(hi) << 32`, which is no longer a `PIECE` of two
halves. On SPARC that is every `return 0` of a function that opened a register
window, because `restore` copies `%i1` back into `%o1` and the pair forms with
whatever `%i1` held as its high half: the second argument, or a global the
function loaded. `int keep_zero(int *p, int b) { *p = b; return 0; }` printed
`long long keep_zero(...)` returning `(unsigned long long)a1 << 0x20`, while the
same function returning 5 kept its `PIECE` and was repaired to `return 5;`.

So on a pair joined first register low on an ABI that returns the first
register high (PowerPC, MIPS o32, SPARC and ARM big-endian, wherever return
recovery keeps the old join: `Funcdata::kuna_pairs_first_low`, recorded in
every `bejoin` mode), the repair reads `ZEXT(hi) << 8k` as the pair of `hi` and
a `k`-byte zero and decides it as it decides any other: when the high half is
uncomputed by the placement test above and was not moved back, the RETURN
returns a `k`-byte zero, the low register's width
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_returnuncomputed.rs
(zero_low_pair)`). On such a pair the folded value is never a 64-bit value the
function returns: a `long long` there holds its high word in the first
register, which is the zero, so the folded form prints its words swapped, and
narrowing it replaces only a wrong value. It does not tell an `int` from the
`long long` that compiles to the same instructions: `unsigned long long f(unsigned
a, unsigned b) { return b; }` is `save; ret; restore %g0,%g0,%o0` on SPARC -O2,
the code of `int f(int a, int b) { return 0; }`, and now prints as that `int`,
as the same function with a nonzero high word already did. On a little-endian
ABI the first register is the low word, the folded form reads the words in the
ABI's order and can be the value, and the repair leaves it as it was.

Over 25 userland projects (bash, coreutils, e2fsprogs, gnutls, openssh, zlib
and others) compiled with clang 14 for SPARC (-O0, -O2, -Os) and for PowerPC,
MIPS and ARM big-endian (-O0, -O2), 1,272 of 90,049 functions change, all on
SPARC (833 of 8,402 at -O2, 182 of 11,959 at -O0, 257 of 8,920 at -Os), and
none has an eight-byte DWARF return type: they return `int`, a pointer, an
enum, `_Bool`, a character or nothing. Their `long long` headers drop from 1,064 to 172, and the number that
print the DWARF parameter count rises from 775 to 943, as the phantom second
parameter only the return read goes away.

This subsumes `returnpair` on the GH-6990 case it was written for (`tests/stages/
gh6990-returnpair.xml` now records both passes agreeing); the flag remains as the
blunt per-function instrument for a pair this rule judges genuine.

The same walk answers a second, stricter question for `passthrough`:
`every_return_computes` asks it of the whole function and of a lone return
register, where this repair cannot act, and requires *every* input of a phi or a
`PIECE` to be computed rather than any one of them, so a value merged from one
path that computes it and one that does not is not computed. It is what decides
whether a callee's recovered return may be stated to its callers at all; see
*The register a function forwards to a callee that reads it* below. It runs once
per decompiled function and only when that option is on, as a worklist over the
reachable move-only closure -- the recursive "every input" form revisits the same
Varnodes exponentially on a phi-rich -O0 body.

#### (kuna) The half that is an input parameter (`kuna_retinputhalf.rs`)

The "unwritten means uncomputed" terminal is too coarse in one direction: a
**formal input parameter is unwritten by definition**. A returned pair whose high
half is a plain copy of an argument therefore looked exactly like the restore
phantom, and lost the half — and then the argument, which had no reader left,
disappeared from the recovered signature too. Two functions differing only in
whether the second returned half is `x` or `x*3+7` came out with different
arities: `unsigned long wide(long a0)` against `undefined16 w2(long a0,long a1)`,
for the same two-argument source (`tests/stages/kuna-retinputhalf.xml`).

kuna (DIV-85, always on) supplies the missing exception, on
storage evidence the prototype model already holds. An unwritten terminal is a
real return value when both of the following hold:

* **it is parameter storage.** `FuncProto::possibleInputParam` answers for the
  resolved model, and it is the same question input recovery itself asks — so the
  argument registers and the stack region above the return address qualify, while
  a *local frame slot*, the storage a callee-saved restore reads, does not. The
  clobber shape never reaches the test at all: an INDIRECT creation is rejected
  earlier in the walk.
* **the function put it there.** Parameter storage alone is not enough, because on
  most conventions an argument register is also a return register. The terminal's
  address is compared with the storage the half occupies in the returned value
  (see *A value built in one return register* below): a *different* address means
  the function executed an instruction to move the argument into the return
  register, while the *same* address means the register was never touched and the
  caller's value is passing straight through — leftover, which is precisely what
  the sibling rule exists to drop, unless the function moved it out to another
  register and back (below).

A weaker version of the placement test was tried and rejected. It also rescued
the pair when *every* half was an untouched incoming argument, on the theory that
`double f(double x) { return x; }` on ARM returns its argument in the registers it
arrived in; that recovered three betaflight soft-float helpers and simultaneously
resurrected the GH-6990 SPARC symptom, because a *void* `main` that touches
nothing leaves `o0:o1` passing through and SPARC passes arguments in those same
registers. Nothing local to the pair separates the two, so the placement test is
applied per half with no exception.

One shape does reach the same address with the function's hand on it: an
argument carried across a call in a callee-saved register and moved back into its
own register to be returned. `unsigned long long own(unsigned a, unsigned b) {
ext(); return (unsigned long long)b << 32 | a; }` on ARM keeps `a` in `r5` and `b`
in `r4` across `bl ext`, then ends `mov r0,r5; mov r1,r4`. Once copy propagation
has collapsed the moves, `r1` reaches the RETURN as the caller's own `r1`, the
placement test read it as leftover, and the function printed `unsigned int
own(unsigned int a0) { ext(); return a0; }`: the high word and the parameter `b`
were gone. On AArch64 the high half was sometimes the one kept, returning `b`
alone in place of the whole value.

The moves are still in the IR when return recovery builds the pair, so it
records then (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_retinputhalf.rs`,
`note_moved_back_returns`) each used output register whose value at some RETURN
walks back through moves, phis and non-creating indirects to its own input by way
of another register. The repair skips the placement test for a recorded register
at every RETURN; the half must still be parameter storage. The record is per
register because a function returns in one storage: once one path moves the
argument back to return it, the same register left untouched on an early return
is that argument passing through, and keeping the pair at one RETURN but not the
other would give the function two return widths. A move is a COPY, or the `or`
or `add` with zero and the self-`or` that MIPS, SPARC, RISC-V and PowerPC's `mr`
lift to before the rules reduce them.

Three kinds of copy are not moves. An incidental copy (Xtensa's register-window
swap around a `call8`) is walked through without counting. A move to another
storage made by an instruction that also writes the stack pointer ends the path:
SPARC's `save` and `restore` copy every `%o` register to its `%i` register and
back, so a SPARC function that never touches `%o1` has the moved-out-and-back
shape on every return, and both instructions move the stack pointer, as does the
`pop` of a pushed register. And a move back that a call or a CALLOTHER can follow
on some path to the RETURN ends the path too. An inline system call reads its
arguments from registers its p-code does not show: ARM `svc`, AArch64 `svc`,
RISC-V `ecall` and PowerPC `sc` lift to a CALLOTHER with no register inputs. So
`int sys2nr(int a, int b) { ext(); r0 = a; r1 = b; svc 0; return r0 + 1; }`
moves `b` back into `r1` for the kernel, not for its caller, and stays an `int`
function. The reachability is block-level: the move's block after the move, every
block reachable from it, and only those from which the RETURN's block can be
reached (the RETURN's own block counts up to the RETURN).

Moving a register back proves that the function returns it, not that it
returns that register alone. The high register can be moved back while the
low one is left untouched: compiler-rt's `__ashrdi3` on RISC-V 32 copies the high word aside at entry (`mv a3,a1`) and, when the shift is zero,
returns `a` with `mv a1,a3; ret`, leaving `a0` as it arrived. The recorded high
half is real and the low half fails the placement test, which would send the
RETURN down the keep-the-high-half arm and hand back the high word as the whole
value. Instead, when the high half is real only through the record and the low
half at that RETURN is the function's own argument passing through (real once
the placement test is dropped), the pair stays: the function returns the
argument whole. Any other low half takes the answer the strict rule gives, so
the record never returns the high register alone. A low register moved back
needs no such rule: the repair keeps the low half whenever the high one is not
real anyway.

`tests/stages/gh6990-returnpair.xml` keeps the SPARC function returning one
register, and `tests/stages/kuna-ownreturn.xml` pins the ARM shapes, the `svc`
control and a hand-written `__ashrdi3` shape; `kuna-cli/tests/own_register_returns.rs`
compiles the ARM, Thumb and RISC-V 32 output back and runs it against the
source. The same functions on a big-endian target keep both halves, in the
order the pair is joined in, which is swapped on big-endian until that join is
fixed.

The same keep-the-high-half arm met the low register holding the function's own
argument after a spill. clang `-O0` builds `u64 kc(unsigned a) { return a |
(5ULL << 32); }` as `str r0,[sp]; ldr r0,[sp]; mov r1,#5`: at recovery time `r0`
is a load and both trials are active, but by the repair heritage has resolved the
load to the caller's own `r0`, the placement test reads it as untouched, and the
function printed `unsigned int kc(void) { return 5; }`. A high register of a
little-endian pair is the second of its class and never a return value alone, so
when the low half is the function's own argument (real once the placement test is
dropped) the pair stays and `kc` returns `CONCAT44(5,a0)`. The function returns in
one storage, so this holds only while no other RETURN of the function is narrowed
to a single register; when one is, the argument is the return value at this
RETURN too. u-boot's ARM `memcpy` is that case: one exit leaves the advanced
source pointer in `r1` and `dest` untouched in `r0`, the others return `r0` alone,
and the exit that printed `return v2;` (the source pointer) now returns `a0`. On a
big-endian pair the high half is the first register, and the arm is unchanged.

The predicate runs inside `ActionOutputPrototype`, which is scheduled *before*
`ActionInputPrototype`, so the proto's own parameter list is not fixated yet and
the question goes to the model — the same fall-through
`possible_input_param` takes when no locked parameters exist.

#### A value built in one return register

A `PIECE` at the RETURN is not always the pair return recovery joined. The function
itself builds one when it assembles a value in its single return register:
`((u64)hi << 32) | lo` folds into `RAX = PIECE(ESI, EDI)`, whose halves are the
argument registers themselves, and heritage refines a partly written register into
`RAX = PIECE(RAX[4:4], EAX)`. The repair handles both with two rules.

* **Placement is measured against the bytes the half occupies.** For a pair each
  half occupies one register of the join, read from the join record; in a single
  register the low half sits at the register's address and the high half above it
  (the other way round on a big-endian register file). Measuring against the
  half's *own* address, as the repair once did, makes any argument folded straight
  into the value "arrive" where it already is, so `ESI` in RAX's high half read as
  the caller's leftover: the half was dropped, the return narrowed to four bytes,
  and the argument lost its only reader — `unsigned int join_lo_hi(unsigned int
  a0) { return a0; }` for `((u64)hi << 32) | lo` at -O0. The same measurement keeps
  a pair half the function moved from an argument register after copy propagation
  has replaced the move with the argument itself (two argument registers swapped
  into `r0:r1` on ARM).
* **The high half of one register is never returned alone.** Rewriting the RETURN
  to the high half of a single-register value hands back those bits as the whole
  value: `((u64)(a + 1) << 32) | b` at -O2 printed `return a0 + 1;`, and on AArch64
  a low half that is the first argument left in `w0` sits at its own slot and must
  read as untouched. So in one register only the low half can survive, and a value
  whose high half is computed keeps all its bytes. In a pair each register is its
  own location, and either half may survive as before.

A high half that really is leftover still goes: the upper half of RAX after a
callee that returns `int` in EAX sits at its own slot and carries nothing the
function computed, and the return narrows to EAX exactly as before. Over the
castbench corpus and 98 further binaries (60,037 functions) the change moves no
function; the shape it corrects is pinned by `tests/stages/kuna-returnpiece.xml`
and by the compiled round trip over the `piecehi_*` fixtures in
`kuna-cli/tests/decompile_all_cli.rs`.

#### (kuna) A call's result beside a computed second register

`unsigned long long full_or(unsigned a) { return full(a) | 0xff00000000ULL; }`
is, on 32-bit ARM, `bl full; orr r1,r1,#255; pop {r11,lr}; bx lr`: `r0` comes
back from `full` as it is and only `r1` is written. It printed as `void
full_or(int a0) { full(a0); }`, in `kuna decompile` and in `decompile-all` alike,
and so did a soft-float `double` negated (`eor r1,r1,#0x80000000`), an `int`
call result sign-extended (`bl g; asr r1,r0,#31`) and `((u64)7 << 32) | g(a)`.
At the RETURN `r0` is the call's INDIRECT creation, which upstream's
`ancestorOpUse` refuses as a return value; `r1` passes, but the output model
never returns the second register of a pair without the first, so the function
gets no output at all. The
`passthrough` tail claim does not help: it is made only when the function touches
neither register of the callee's stated result.

A register that is not the first of its class is never a return value of its own,
so a function that computes one and hands it only to the RETURN returns the pair
it belongs to. `kuna_retcallhalf::accept`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_retcallhalf.rs`) runs once
`ActionReturnRecovery` has scored every trial for the last time, before the output
map is derived, and makes an inactive trial active when all of these hold:

* the model derives nothing from the trials as they stand, and exactly one trial
  is active;
* at every live RETURN the inactive trial's value is a call's untouched result:
  the INDIRECT creation of a CALL or CALLIND, read directly, through the injected
  no-op of an ARM or MIPS return, or through a phi of such values;
* the active trial's value was computed on purpose at every live RETURN and is not
  zero at all of them;
* both trials are the same width, the register file is little-endian, and the
  model, given the candidate, returns exactly those two registers with the
  candidate first.

"Computed on purpose" rules out the four kinds of write that reach a RETURN in a
function returning one register or none. The other output of an instruction that
writes two registers: an ARM `smull r1,r2,r2,r3` whose high word is a division by
a constant leaves the low word dead in `r1`, and cleanflight's `sub_802f412`
became `return CONCAT44(v2[0] * 0x51eb851f,v1)` without this limit. So the
instruction producing the value, and every instruction on a phi path to it, must
write no register wider than a flag besides its own output. A restore from the
frame: gcc's `pop {r1,r2,r4,pc}` releases stack space, and an `-O0` reload
`ldr r1,[sp,#4]` of a spilled argument is a half the late repair above drops
again, which would leave `int` where `void` was. So an instruction that writes the
stack pointer, a copy from a frame slot and a load through a stack-relative
pointer do not count. An argument set up for a later call or system call: an
inline `svc` lifts to a CALLOTHER that does not show which registers it reads, so
`bl g; mov r1,#5; mov r7,#4; svc #0; bx lr` would otherwise return
`CONCAT44(5,g())`, and the same holds for a call whose recovered arity is short.
So no call, CALLIND or CALLOTHER may be able to run between the producing
instruction and the RETURN, by the block-level reachability the
`kuna_retinputhalf.rs` moved-back test uses. And the zero `-fzero-call-used-regs` leaves in every
call-used register a function does not return in, seen through the `PIECE` and
`SUBPIECE` heritage splits a 32-bit `xor` into before copy propagation runs:
x86-64 `long f(long a) { return g(a); }` built that way by gcc at `-O0` would
otherwise come back sixteen bytes wide. The equal-width rule keeps out
`or $0xff,%dl`, whose one-byte trial would join `RAX` into a nine-byte value with
the upper bytes of `RDX` missing; on x86-64 that write still prints as before,
and on i386 the plant below makes the trial the whole of `EDX` first (GH-852).

Two shapes stay as they were. A function that changes the low word and leaves
the high one untouched (`bl g; orr r0,r0,#255`) is byte for byte `int f(void) {
return (int)g() | 255; }` as well, and keeps upstream's answer. And on a big-endian target the pair is still joined
in little-endian order, so the rule refuses it there rather than return the
halves swapped. gcc's `-fipa-ra`, which can set `$3` in a `jal`'s delay slot
because it knows the callee leaves it alone, is outside what any per-function
rule can see. The second register's value is only as good as the call's own
output: when it is computed from a narrower piece of the call's second register,
as a Cortex-M `uxtb r1,r1` is, the call can still lose that register and leave it
an uninitialized local (GH-851).

A first register the RETURN already takes is held to the same terms. Once a
callee states its result, as `protoorder` makes it do in `decompile-all` and a
single-function run does for a callee whose result the function hands back, the
call's output reaches the RETURN as a value upstream accepts, and the second
register is still scored on its own. `kuna_retcallhalf::drop_stray_second` runs
once the `passthrough` claim has settled. When exactly two trials are active, of
one width, in little-endian registers, and the model returns one of them alone
and not the other, the first's value at every live RETURN is a call's result (its
output, its INDIRECT creation, or a phi of those) and the second's is not, the
second is dropped only in two cases. In the first, at every RETURN, it is the unused
word of a widening multiply (`dead_multiply_word`): its instruction's p-code multiplies
into a product twice its width and writes another register the function reads,
and nothing but a RETURN reads the word. `bl g32s; smull r1,r3,r2,r4; ...; pop
{r4,pc}` then returns `g32s`'s result alone, not `CONCAT44(junk,g32s(a0))`. Any
other second word stays. A pair load writes two registers as well, and its
second is the high half the function returns: gcc's Thumb `bl g; ...; ldrd
r2,r1,[r1]; pop {r3,pc}` and AArch64's `ldp x3,x1,[x1]` return
`CONCAT44(hi,g())`. A zero stays: `bl g; mov r1,#0` is a zero extension as well,
and by then dead code has removed the rest of a `-fzero-call-used-regs` scrub
that would tell the two apart.

In the second case, at every RETURN, some bytes of the second register are what a callee
left alone (`keeps_leftover`): they come from the INDIRECT creation of a call whose
decoded body never writes that register. i386 `call g32; movb gc1,%dl; ret` sets one byte
of `%edx`, and the other three are older than the call, so the function returns `g32`'s
result alone.

`tests/stages/kuna-retcallhalf.xml` pins the ARM callers and the controls in
single-function mode: the dummy pop and the `svc` argument stay `void`, and the
callers holding the `smull` word and the hardening zero return the result `g32s`
states, without the `smull` word, while `ldpair` (`ldm r3,{r1,r2}`) returns the
loaded high word beside it. And `kuna-cli/tests/call_result_pair_returns.rs` compiles
the ARM, MIPS and i386 output of `decompile-all` back with gcc and clang and runs
it against the source.

#### (kuna) A pair the function names only in part

gcc's i386 code pushes a call's argument, so a caller that changes the high word
of a callee's 64-bit result names `%eax` nowhere: `u64 f(unsigned a) { return
full(a) | 0x1234500000000ULL; }` is `sub $8,%esp; push 12(%esp); call full; add
$12,%esp; or $0x12345,%edx; ret`. Heritage registers a return trial only for a
range some op reads or writes, so `EAX` had no trial to accept and the function
printed `void` in single-function mode (GH-853). `decompile-all` was right only
when the callee's stated `int` let the `passthrough` tail claim plant `EAX`; a
callee recovered as `unsigned long long`, whose stated pair the function touches,
left it `void` there too. A byte write is narrower still. `or $0xff,%dl` names
only `DL`, so the trial was one byte and the output model joined it with a
planted `EAX` into `undefined5 f(int a0) { return CONCAT14(0xff,full(a0)); }`,
losing bytes 1 to 3 of the high word (GH-852); the `DH` of `or $0xff,%dh` or
`xor %dh,%dh` is a byte the join cannot place, and the change was dropped.

`kuna_retcallhalf::plant` runs at the end of `ActionFuncLink`, after `voidret`'s
plant and before the first heritage. The pairs it considers are the output model's
two-piece join entries whose low piece the model also returns on its own and whose
high piece it does not (`kuna_retcallhalf.rs (join_pairs)`): `EDX:EAX` beside the
lone `EAX` entry of the i386 cspecs. ARM and MIPS o32 return a pair through a
`<join/>` rule over two register entries, as x86-64 does, so they take no part;
the lone-entry test also keeps out a cspec that names the low register as the
join's first piece (LoongArch `piece1="a0" piece2="a1"` beside a lone `a0`,
likewise V850, PIC24 and the MIPS `fp64` and `mips64_32` specs), which would
otherwise read as `a1` low and `a0` high.

From each live RETURN the plant walks back along single-predecessor blocks, at
most four, to the nearest direct CALL; a CALLIND, a CALLOTHER or a merge on the
way ends the rule. The last instruction on that path that writes a byte of a pair
must write its second register and not its first, and every RETURN must find the
same pair (`kuna_retcallhalf.rs (tail_pair)`). That instruction must not also
move the stack pointer (gcc releases an argument slot with `pop %edx`), and no
later instruction on the path may read a byte it wrote: `mov gc1,%dl; mov
%dl,gc2` copies a global through the register, and the value left in `%dl` is
not returned. The first register may be read by nothing but a RETURN input
another rule planted, and written by nothing; `push %eax` of a `regparm` argument
names it and ends the rule. Then, when no Varnode names the first register, each
live RETURN gets a read of it, and when no Varnode covers the whole second
register, each gets a read of all of it, with a return trial for each, through
`voidret`'s `plant_piece`; heritage's `guardReturns` leaves the planted ranges
alone.

Heritage then gives the call an `EAX` result for the planted read and builds the
planted `EDX` from the call's `EDX` and the function's byte, `PIECE(SUBPIECE(EDX,1),
DL | 0xff)`. With the computed byte at offset 0 upstream's scoring accepts `EDX`,
and the rule above takes `EAX` beside it as the call's untouched result. Upstream's
`ancestorOpUse` follows a PIECE only through its low part, though, so a computed
byte above offset 0 (`DH`) leaves the `EDX` trial inactive: its low byte is the
call's. `kuna_retcallhalf::accept` first takes such a pair
(`kuna_retcallhalf.rs (accept_pieced)`) when, for one of those pairs, the second
register's value at every live RETURN is a PIECE of parts that are each a call's
untouched result (or a SUBPIECE of one) or a computed value, with at least one of
each (`kuna_retcallhalf.rs (pieced_call_result)`); the first register's value is
a call's untouched result at every live RETURN; and the model returns exactly the
two registers. A computed part is a constant or the output of an arithmetic or
logical operation (`kuna_retcallhalf.rs (computes)`): an input register, a global
the function copies or loads and a byte range of another value are only moved
there. It must also be computed on purpose, judged against the whole second
register since heritage splits `EDX` around `DH` at the instruction's address
(`kuna_retcallhalf.rs (computed_within)`), and read only on its way to a RETURN,
through the PIECE.

Both this rule and the read-only test of the rule above let a value also reach a
flag, which a one-byte register is; a one-byte global in RAM is not one
(`kuna_retcallhalf.rs (is_register)`). gcc `-Os` findutils' `get_new_pred` stores
a byte through `%dl` into the block it allocated, and clang's MSVC-target
`gflag = gflag2 && gi1` makes it in `%dl` and stores it; both returned
`unsigned long long` before these limits.

x86-64's `RDX` beside `RAX` stays out on purpose: there the call does not yet get
a sixteen-byte result, so a planted `RDX` printed its upper bytes as locals nothing
assigns, and those callers stay `void`. A write of the first register keeps its
narrow answer: `or $0xff,%al` after the call is also `char f(void) { return g() |
0xff; }`, and `sete %al` stays a byte. The value printed for a byte change is the
heritage join, `CONCAT44(CONCAT31((undefined3)(v1 >> 0x28),0xff),(int)v1)`, where
clang's full-width `or $0xff,%edx` prints `full(a0) | 0xff00000000`; both compute
the binary's value, and folding the join back into the `|` is left for later. A
high word loaded from a global beside a call's result (`mov gi,%ebx; call g32;
mov %ebx,%edx`) now reads `unsigned int` with the call's word, where it printed
`void`: the loaded high word is dropped after return recovery, as it is for the
clang, ARM and MIPS builds of the same function. `full` itself (`mov 4(%esp),%edx; lea
(%edx,%edx,2),%eax; ret`) still prints `int`, because the `lea` also reads `EDX`;
its callers in `decompile-all` now read all eight bytes of its result.

`kuna-cli/tests/call_result_pair_returns.rs` builds gcc's `-O2`, `-Os` and `-O0`
shapes of these callers, checks that each returns eight bytes in `decompile` and
in `decompile-all`, that `or $0xff,%al` and `sete %al` stay narrow, and compiles
the `decompile-all` output back with gcc and clang and runs it against the source.
It also checks that `gc2 = gc1;`, the MSVC-target `gflag = gflag2 && gi1;` and
the `get_new_pred` shape keep returning the call's `int` (or nothing kuna sees)
rather than `%edx`.

#### (kuna) The argument left in place, or a low word that also makes the high word

Two more first halves are refused by upstream's scoring while the function
computes the second register for the RETURN alone. `long long sx(int a) { return
a + 3; }` is ARM `add r0,r0,#3; asr r1,r0,#31`, i386 `add $3,%eax; mov %eax,%edx;
sar $31,%edx` (gcc: `cltd`) and MIPS `addiu $2,$4,3; jr $ra; sra $3,$2,31`: the
low word is read by the RETURN and by the shift that makes the high word, and
`onlyOpUse` takes the second read for a competing use. `unsigned long long
zx(unsigned a) { return a; }` is ARM `mov r1,#0; bx lr`: the low word is the
caller's own `r0` passing through, which ancestor realism refuses. Both printed
`void f(void)`, losing the return value and the parameter, as did a constant or
copied high word beside the argument (`mov r1,#5`, `mov r1,r0`) and a sign
extension after a conditional move or a merge (`cmp r0,r1; movle r0,r1; asr
r1,r0,#31`, i386 `cmovl` then `cltd`, MIPS `movz` then `sra`).

`kuna_retcallhalf::accept` takes these too. At every live RETURN the first
register's value must be one the function produced or was handed: walked back
through phis, value-preserving INDIRECTs and the injected no-op of an ARM or MIPS
return, every value it merges is the function's own argument in that register,
a constant, a call's result, or the output of an operation other than a CALLOTHER
or a clobber. And at one RETURN at least there must be a sign the pair belongs
together: the first register is a call's untouched result (the rule above), the
function's own argument in place (`kuna_retcallhalf.rs (is_own_input)`, sharing
`kuna_retinputhalf.rs`'s test), or a value that, followed forward, is read only by the RETURN in
its own slot and by operations that turn it into the second register's value
there (`kuna_retcallhalf.rs (feeds_second)`): no branch, call, load, store or other
RETURN, nothing written to global memory. That walk starts at the merged value
itself and, when the merge comes after the high word is made (two `lea`/`cltd`
exits joining at one `ret`), at each computed value it merges.

Beside the argument in place the second register is the only evidence, so it
must also have been set by the function on every path
(`kuna_retcallhalf.rs (set_by_function)`): a constant, a computation, or a move
from another register. A load does not count. crazyflie's USB code reads a
peripheral register into `r1` for its side effect and returns nothing; with a
loaded high word allowed it became `unsigned long long f(int a0,unsigned int a1)`
returning the dropped read. A zero counts only when the function names the second
register nowhere else (`kuna_retcallhalf.rs (only_read_as_zero)`) and the pair is
no wider than eight bytes: `-fzero-call-used-regs` zeroes a call-used register
the body used, or every call-used register, and the latter would also scrub the
first register of a function that returns nothing. A function returning only
`int` that is scrubbed with `all-gpr` keeps its argument in `r0` and now reads
`unsigned long long`, the zero extension of the same word, where it printed
`void`.

Wherever the pair rests on anything but a call's untouched result, the second
register's value must also be read by nothing but the RETURN
(`kuna_retcallhalf.rs (read_only_by_returns)`): every value it merges, followed
forward through phis, INDIRECTs, the injected no-op and temporaries, may reach
only a RETURN or a flag. A register the function hands to anything else was set
for that use. Hand-written `mov r1,#0x3000000; vmsr fpscr,r1; bx lr` or `mov
r1,#0x13; msr cpsr_c,r1; bx lr` leaves the caller's `r0` in place and a constant
in `r1`, and without this test printed `CONCAT44(0x3000000,a0)` for a function
that returns nothing.

For both rules, "computed on purpose" judges the instruction that makes the
second register by the other registers it writes, and some ops sharing its
address are not its writes: the MULTIEQUALs and INDIRECTs heritage places at a
block's start, a write nothing reads (the program counter a MIPS `jr` sets beside
its delay slot), the injected no-op of the return's mode switch, and the
tracked-register values `ActionConstbase` copies in at the function's entry (ARM's
`spsr`, at the address of a leaf function's first instruction). These no longer
make the second register another instruction's by-product.

Not fixed here. A first register no instruction names gets no return trial unless
a call's result reaches the RETURN (the plant above), so
RISC-V's `li a1,0; ret` still prints `void`; ARM's `bx lr` and `pop {...,pc}`
name `r0` through their injected no-op. A loaded high word beside the argument
(`ldr r1,[r1]; bx lr` for `((u64)*p << 32) | a`) stays `void`. A high register
that feeds the low one (`lea 1(%eax),%edx; mov %edx,%eax` for a duplicated word)
is also an `int` division by a constant (`asr r1,r0,#2; add r0,r1,r0,lsr #31`)
and keeps upstream's answer. gcc `-O0` leaves the sign of a 64-bit intermediate in
`%edx` after an `int` function's `>> 32`, which now reads `long long` with the
same low word where it printed `void`. On 64-bit targets the same shapes make a
16-byte pair, printed `undefined16` (`SEXT816(a0 + 3)`) where it printed `void`.

`tests/stages/kuna-retpairhalf.xml` pins seven ARM functions (`sx`, `zx`, `sxa`,
`kc`, `dupc`, `sxsel` and the spilled `kc0`) and seven controls (`int div7`, a
stored sign word, a scrubbed `r1` the body used, an `svc` argument, and an `r1`
written to `fpscr` or `cpsr`), and
`kuna-cli/tests/pair_return_halves.rs` compiles the ARM, MIPS and i386 output of
`decompile-all` back with gcc and clang at `-O0` and `-O2` and runs it against
the source. Over 28 stripped decbench binaries (ARM firmware at O0 and O2, i386 PE,
x86-64; 26,103 functions) `decompile-all` changes 18 functions: libgcc's
`__aeabi_dadd` and `__aeabi_ddiv` in seven firmware images, where an exit that
hands back the argument's low word with a new high word printed the high word
alone; u-boot's `memcpy` and `__of_translate_address`, both right now; and two
copies of a `tbb` jump table decoded as code in betaflight. Lua 5.4 built for ARM,
Thumb, i386, MIPS and RISC-V 32 by clang and gcc at O0 and O2 (12,503 functions)
changes none.

#### (kuna) A reloaded register is not a result (`kuna_restoredreturn.rs`)

`decompiler/crates/kuna-decomp/src/p4_calls/kuna_restoredreturn.rs (drop_restored)` runs
beside `drop_set_aside` below. TriCore's `RSLCX` reloads D2, D3 and A2 with
thirteen other registers. Where every RETURN is an exception return
(`returnFromException()`, from `RFE`), a value that comes straight from such an
instruction belongs to the interrupted code and is no result. At an ordinary return
D2 and D3 may hold a result from before the context was saved. A register is dropped only
where no write of the function can have set it before a context save (`drop_unwritten`),
since it still holds what the caller left there. For the high half of a pair such a write
counts only if it covers the low half too or leaves a value nothing reads, because D3 may
have been scratch. A register written after the reload stays.

The same reload fills the argument registers, so a call after it would seem to pass them all.
`reloaded_argument` scores such a trial as usual where the function set the register before the
save, or the callee takes it. It drops the trial where the callee's body, followed on every
path, never takes the register. Where nothing is known about the callee, the register counts
for no more than an incoming one that the function never touched. A save counts only for the
reload of its own kind: `SVLCX` for `RSLCX`, `STLCX` for `LDLCX`.

#### (kuna) A register set for a system register is not a high word (`kuna_retsysreg.rs`)

`int f(void) { int r = g(); __asm volatile("vmsr fpscr, %0" :: "r"(0x3000000));
return r; }` is, on 32-bit ARM, `bl g; mov r1,#0x3000000; vmsr fpscr,r1; pop
{r11,pc}`, and printed `unsigned long long f(void) { return
CONCAT44(0x3000000,g()); }` (GH-885). The call's result is the low word through
the rule above; the high word is the `fpscr` operand. The rule above is not the
whole story: `r1` is scored as returned by upstream's own scoring, because
`onlyOpUse` takes a COPY into a register other than a temporary, and any
CALLOTHER, for an alternate path rather than a competing use. So `int f(int a) {
r = a * 3; vmsr fpscr,K; return r; }` printed `CONCAT44(0x3000000,a0 * 3)`
without any call, FreeRTOS's `ulPortRaiseBASEPRI` (Thumb `mrs r0,basepri; mov.w
r1,#0x50; msr basepri,r1; isb; dsb; bx lr`) returned `CONCAT44(0x50,v1)`, and the
same happened to MIPS `mtc0 $3`/`ctc1 $3`, PowerPC `mtmsr r4` and an AArch64
`msr fpcr,x1` beside the value in `x0`, printed `undefined16`.

`kuna_retsysreg::drop_set_aside`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_retsysreg.rs`) runs after the
last scoring pass, before `kuna_retcallhalf::accept` and the output map, and makes
an active trial inactive when all of these hold:

* at every live RETURN, every value the trial's register merges (walked back
  through phis, value-preserving INDIRECTs and the injected no-op) is written
  to a processor-state or system register (`kuna_retsysreg.rs (sinks)`):
  followed forward through phis, INDIRECTs and temporaries, but not through a
  load or another user op, it reaches either a user op that sets processor
  state from its operands, or a write to a register the prototype model names
  nowhere, neither as parameter or return storage nor as unaffected or killed
  by a call, whose value the function then only turns into flags (`vmsr fpscr`,
  PowerPC `mtmsr`/`mtspr`; Thumb `msr cpsr_c` writes `cpsr` and unpacks it
  into the flags) (`kuna_retsysreg.rs (only_flags)`);
* the user ops that set processor state are named
  (`kuna_retsysreg.rs (STATE_USEROP_NAMES)`, resolved to ids when the
  function's architecture handle is built, `kuna_retsysreg.rs (sets_state)`):
  ARM's interrupt enables (`msr primask`, `cpsie`), `setBasePriority` (`msr
  basepri`), `writeCPSRControl`, the banked stack pointers and stack limits,
  the CP15 control-register writes (`mcr p15,0,r,c1,c0,0` and the access,
  domain, translation-control and context-ID registers), PowerPC's `wrtee`,
  and AArch64's `UnkSytemRegWrite` (`msr` to a system register the language
  has no name for); MIPS `setCopReg`/`setCopRegH`/`setCopControlWord` count
  only for coprocessor 0 (`mtc0`) and 1 (`ctc1`), as coprocessor 2 takes data;
  and a volatile write of a register the model names nowhere counts too
  (AArch64 `msr fpcr`, `msr daif`, which the AArch64 pspec marks volatile).
  Every other user op is no such write. A preload, prefetch, cache, TLB or
  barrier op (`pld`, `pli`, `prfm`, MIPS `pref`/`cache`/`synci`, AArch64 `dc
  civac`/`dc cvau`/`tlbi`/`ic ivau`, CP15 cache maintenance, PowerPC
  `dcbf`/`icbi`, x86 `clflush`) takes an address, and a returned high word can
  be one: `long b = p[n]; __builtin_prefetch((void*)b); return (struct
  pr){p[0], b};` keeps its pair;
* none of those writes reads, directly or through temporaries, another value a
  RETURN reads (`kuna_retsysreg.rs (alone)`): a 64-bit system register takes
  both words in one write, as x86's `wrmsr` reads `edx:eax` and ARM's `mcrr`
  reads `r0` and `r1`, and that function returns the 64-bit value it wrote;
* no other value a RETURN reads is itself handed to the machine, as a 64-bit
  value written in halves would be;
* the value is not computed from a call's result in that same register or from
  a call result wider than it (`kuna_retsysreg.rs (from_call_result)`): `bl g64;
  orr r1,r1,#255; vmsr fpscr,r1` still returns `g64() | 0xff00000000`;
* the model, given that trial alone, returns nothing
  (`kuna_retsysreg.rs (returned_alone)`): the trial is the second register of a
  pair, never a return value of its own.

The first register then stands alone: `int f(int a0) { return a0 * 3; }`,
`unsigned int ulPortRaiseBASEPRI(void)`. When it was refused too, as a call's
untouched result is, nothing is left to return, and `bl g; mov r1,#K; vmsr
fpscr,r1; pop {r11,pc}` is what `bl g; pop {r11,pc}` is: `void` in
single-function mode, and in `decompile-all` the call's result once `g`'s
prototype is recovered (`passthrough`) or a caller reads it (`kuna_voidret`).
A first register handed to a system register by itself (`mov r0,#0x20; msr
basepri,r0; bx lr`) is upstream's single-register question and still prints
`return 0x20;`.

The register test leans on the prototype model's lists to tell a system
register from a data register, so where a cspec leaves a data register out of
them, a write to it that nothing reads counts as well: MIPS o32 names no `$t`
register and no `$f2`-`$f11`, so an inline-asm `mtc1 $3,$f2` that nothing
reads drops `$3` as `vmsr fpscr` does. MIPS `hi`/`lo` (`mthi`, `mtlo`) and
PowerPC `CTR`/`XER` (`mtctr`, `mtxer`, and `mtspr 272` for `SPRG0`) are named
nowhere either, so a write of the second return register to one of them that
nothing reads afterwards drops it the same way. Compiled code does not leave
such a dead write.

The rule is always on. Bytes cannot settle it: `add
r1,r1,r0; add r0,r0,r0,lsl #1; vmsr fpscr,r1; bx lr` is an `int` function that
used `r1` as the scratch for the write, and also a 64-bit function that writes
its own high word to `fpscr`. The first is what clang emits whenever `r0` holds
the result, so kuna reads it that way. Over 46 stripped decbench binaries (ARM firmware at O0, O2 and
O2-noinline, x86-64, i386 and PE) and 204 Lua, zlib and SQLite objects built for
ARM, Thumb, Cortex-M4, AArch64, MIPS, PowerPC, PowerPC64 and i386 (59,478
functions) one function changes, ChibiOS's `chEvtGetAndClearEvents` (`movs
r1,#0; msr basepri,r1` before the return), to the 32-bit result it has, and its
four callers' result variables follow.

`tests/stages/kuna-retsysreg.xml` pins ARM `vmsr fpscr`, `msr cpsr_c` and an
SCTLR write beside a call's result and a computed `r0`, Thumb
`ulPortRaiseBASEPRI` and `msr primask`, the `g64` high word and `mcrr` controls,
`pld`, `pli` and CP15 cache-line controls that keep their pair, and the pair
again with the option off, in single-function mode;
`tests/stages/kuna-retsysreg-a64.xml` does the same for AArch64 `msr
ICC_PMR_EL1`, `msr fpcr` and `msr daif` against `prfm`, `dc cvau`, `dc civac`,
`tlbi` and `ic ivau` controls (a 16-byte struct and an `__int128`), and
`tests/stages/kuna-retsysreg-mips.xml` for MIPS `mtc0` against `pref`, `cache`,
`synci` and `mtc2` controls. `kuna-cli/tests/sysreg_return_halves.rs`
decompiles the ARM and Thumb issue shape whole-binary.

#### (kuna) The register that was only ever pushed (`kuna_retpushedhalf.rs`)

The placement test asks whether the terminal arrived from a *different* address
than the half it reaches, and reads a different address as "the function executed
an instruction to move the argument here". A stack-alignment `push` in the
prologue paired with a `pop` into another register in the epilogue satisfies that
reading by accident. A four-argument XOR decryptor returning the buffer it
allocated pushes `R8` to realign the stack and pops that slot into `RDX`; `RDX`
at the RETURN therefore traces back to `R8` at entry, the half is kept, keeping
the half is what gives `R8` a reader, and `R8` having a reader is what makes it a
parameter — so the function recovers `undefined16 f(long,int,long,int,unsigned
long)` with `v._8_8_ = a4`, a fifth argument that exists only to be the high half
of a return that does not exist either.

The evidence that separates the accident from a deliberate `mov %r8,%rdx` does
not survive to the repair. Copy propagation collapses the store and the load long
before `ActionOutputPrototype` runs, and what is left — `RDX = COPY(R8)` at the
RETURN — is byte-for-byte what the deliberate move leaves behind. So it is
gathered during the flow build instead, while the instructions are still being
lifted: a register is **push-only** when some stack-adjusting instruction stores
it to memory and no instruction in the function ever writes it. A push-only
register (DIV-156, always on) fails the
input-parameter terminal test, so the half is uncomputed and the pair collapses
to the register that carries a value.

The rule reaches nothing that has no stack-adjusting store: a genuine returned
fifth argument moved with `mov %r8,%rdx`, and the untouched `RAX:RDX` of a real
128-bit return, are decided exactly as before. The ordinary callee-saved
save/restore is excluded by the write test, because the pop writes the register
it pushed. What it cannot separate is a function that pushes an argument register
purely to preserve it across a call and pops it into a *different* register that
it then returns; nothing local distinguishes that from the alignment idiom, and
this rule reads it as maintenance.

The same record holds the registers the function writes only with pops, none
directly after a push, and never pushes
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_retpushedhalf.rs
(is_cleanup_pop)`). Such a pop frees stack space: GCC frees a four-byte argument
with `call f; pop edx`, and `-Os` frees its frame with `pop edx; pop ecx` before
`ret`, so the register holds whatever the slot held. A returned high half in
such a register is not placed, and neither is one read back from a stack slot
that some call in the function takes as a named stack parameter, which the
callee owns (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_returnuncomputed.rs
(strip_uncomputed_return_piece)`). An old MinGW
`std::messages::_M_convert_from_char` calls `std::string::string(this)`, pops
`edx` and returns `this` in `eax`; once the constructor's pop is right, the
popped `edx` is `this` as well and the function returned `CONCAT44(this,this)`
as an `unsigned long long`. lua's regparm `check_next1`, whose `edx` is also
written before the call, popped the slot that held `luaZ_fill(z)`'s argument
and returned `CONCAT44(z,1)`. A `push 1; pop edx` sets its register and keeps
its value. The rule is a heuristic and reads only the function itself: a
hand-written `push ecx; call g; ...; pop edx; ret` whose caller reads EDX as
the high half of a 64-bit result is the same instructions, and it loses that
half and the parameter that fed it. No compiler output in the corpora has
that shape, while Delphi's and GCC's 32-bit functions use it to free stack
space, so the rule takes the common reading.

#### (kuna) The register an epilogue pops to release the frame (`kuna_epiloguepop.rs`)

`float f(void *p, unsigned i) { double d = *(double *)((char *)p + 0x108);
return ((float *)&d)[i]; }` is, from clang for Win64 (and for x86-64 System V
without a red zone), `push rax; vmovsd xmm0,[rcx+0x108]; vmovsd [rsp],xmm0; mov
eax,edx; vmovss xmm0,[rsp+rax*4]; pop rax; ret` (GH-1969). The `push rax` and
`pop rax` are the function's eight-byte frame, and the spill overwrote the
pushed slot, so at the RETURN `rax` holds the double's bits and `xmm0` the
selected float. Both trials pass ancestor realism and `ancestorOpUse`, and the
output model's fallback prefers the general class, so the function printed
`unsigned long long f(void *a0) { return ((unsigned long long *)a0)[0x21]; }`:
the index parameter and the indexed read were dead. The same happens to every
float function clang gives an eight-byte frame and a call: `float twice(float x)
{ g(); return x * 2.0f; }` is `push rax; movss [rsp+4],xmm0; call g; movss
xmm0,[rsp+4]; addss xmm0,xmm0; pop rax; ret` and printed `unsigned long
twice(unsigned int a0)` returning the spill slot, and i386's `push eax` ...
`pop eax` around an x87 result returned the argument's bits from `eax`.

GCC and LLVM pop into a register to release stack, and choose one that is dead
there. The one pop they aim at a live register is clang's minimum-size (`-Oz`)
constant, `push imm8; pop rax` for `return 5`. `kuna_epiloguepop::note_pops`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_epiloguepop.rs`) runs right
after `ActionReturnRecovery` scores the output trials for the first time, while
each RETURN still reads the register the instruction wrote, and marks a trial
when:

* its value at every live RETURN is the write of a single-register pop: copied
  out of the instruction's temporary, or written directly, by a LOAD whose
  address is the stack pointer, in an instruction that also adds the loaded
  width to that same stack pointer (`kuna_epiloguepop.rs (popped)`), and that
  stack pointer was not set by a `push` of an immediate, an instruction that
  STOREs a constant through it (`kuna_epiloguepop.rs (pushed_constant)`); and
* another trial, in an output entry of a different storage class (`xmm0`,
  `ST0`), is already active on that pass (`kuna_epiloguepop.rs (rival)`).

The first pass still sees the frame's stores. A float the function stores into
the slot the pop reads, as when an eight-byte `struct { float f; int i; }` is
built in the frame and returned in `rax`, has a STORE among its uses and is not
active yet, so nothing is marked and the struct keeps its return.

After the last scoring pass, before the output map,
`kuna_epiloguepop::yield_to_other_class` makes a marked trial inactive when its
rival is still active and the output model, given the trials without it,
returns something. The float then stands alone: `unsigned int f(void *a0,unsigned
int a1)` returns `((unsigned int *)&v1)[a1]`, as the red-zone build of the same
function always did, `twice` is `float twice(float a0) { g(); return a0 + a0; }`,
and the i386 one returns `ST0`.

A pop with no rival is unchanged: `pushfq; pop rax; ret` still returns the flags,
and a function that only moves a double through `xmm0` to memory before `pop rax`
keeps `rax`, since that `xmm0` is not active. A popped second register of an
`edx:eax` or `rdx:rax` pair with no float beside it is left to the pair rules
above. Beside an active `ST0`, the popped `edx` of MSVC's x87 CRT helpers (`push
edx; fstcw [esp]; ... pop edx; ret`) is dropped as well, and `eax`, which those
helpers set as a status, still outranks `ST0` in the model's fallback. The rule
is always on. A constant popped into `rax` stays the return beside an active
`xmm0`: clang `-Oz` builds `int f(volatile float *p) { (void)*p; return 5; }`
as `movss xmm0,[rdi]; push 5; pop rax; ret`, and the discarded read leaves an
active `xmm0` that would otherwise take the return. What the rule cannot
separate is hand-written code that leaves a dead float in `xmm0` while returning
a register value it pushed and popped back into `rax`.

GCC keeps its frames with `sub`/`add`, so over the decbench x86-64 binaries at
O0 and O2 and the ARM firmware at O2 (497 images) the rule never fires. Built by
clang, zlib, SQLite and SDL's libm (shared objects, Win64 and i386 COFF objects)
change nothing; 83 SDL sources at O2, O1, Os and O2 without a red zone change 24
functions, all float returns that printed the popped slot (`SDL_acos`,
`SDL_round`, `SDL_GetDisplayContentScale`, `SDL_GetSurfaceHDRHeadroom`, i386
`SDL_sqrtf`), and the parameter lists of the 22 System V ones match their DWARF
before and after. Over 240 PE images (148,269 functions) 22 functions change in
four i386 images, all MSVC x87 CRT helpers: the `fprem` and truncation helpers
now return `ST0`, and the `cos`-style helpers drop the popped `edx` half. Where
`ST0` becomes the return, the helper's `edx` flag argument, which the `ST0`
result depends on, becomes a parameter, and the `__fastcall` model puts the
`ecx` the helper only saves before it.

`tests/stages/kuna-epiloguepop.xml` pins the issue's function, a Win64 float
array returned by index, the two controls and the frame-built struct; `kuna-epiloguepop-sysv.xml` pins
`twice`, the issue's function without a red zone, which must read as its
red-zone build, and the `-Oz` constant beside a discarded float read;
`kuna-epiloguepop-x87.xml` pins the i386 `twice`. In
`decompile-all`, clang's `float v1(void) { return (float)geti(); }`
(`floatparam_retreg_clang_O2`) printed `unsigned long sub_11c0(void)` returning
the popped slot and now prints `float sub_11c0(void)`.

#### (kuna, rustc) The two-register `ScalarPair` return (`rustabi`)

rustc returns a `Result`, an `Option`, a slice or a fat pointer whose layout it
classifies as **`ScalarPair`** in *two* registers — the variant discriminant in
the first return register, the payload in the second. On x86-64 that is
`RAX:RDX`, and the total size does not predict the choice: `Result<u32,u32>` is
8 bytes and is a pair, while `Result<Box<u64>,u32>` is 16 bytes and goes through
memory. The discriminator is the variant layout, which no compiler-spec rule
can express.

It does not have to. The storage rustc picks is exactly what the x86-64 cspec's
`<join_dual_class/>` output rule already describes, so kuna **already recovers
the pair**: both trials go active, the rule matches, and
`ActionReturnRecovery::build_return_output` builds the `join`-space
concatenation. Two later seams then throw it away, and both are invisible to a C
corpus, because a C function whose *first* returned register holds a one-bit
value is rare and a Rust `Result` is nothing else.

* **On the producer**, subvariable flow narrows a RETURN to the logical width of
  the value it is tracing (§03, `SubvariableFlow::tryReturnPull`). rustc
  materializes a two-variant discriminant as `xor %eax,%eax; setb %al`, so `RAX`
  is a *one-bit* logical value — and truncating the RETURN to it does not narrow
  the returned value, it deletes the other register. `Result<u32,u32>` recovers
  as `bool prod(uint4)` with no payload at all.
* **On the consumer**, `FuncCallSpecs::buildOutputFromTrials` handles one used
  output trial and returns early on two or more. A call whose model asked for a
  register pair therefore gets **no output at all**; the INDIRECT creations that
  stood for "the callee wrote something here" survive, and every read of the
  payload register after the call renders as a local the function never assigns
  — the phantom `int4 v3; // edx` that a `Result` guard tests.

`option rustabi off|auto|always`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_rustabi.rs`) acts at both
seams. It does **not** answer them with one classification, because they are not
looking at the same thing, and a shared verdict would be a claim about evidence
that only one of them has.

**The producer's classification.** Here the concatenation's halves are values
*this* function computed, so their shape answers the question — taken from the
**observed register writes** rather than from a size. `classify_return_pair`
looks at the concatenation the ABI already built and reports:

* **`ScalarPair`** when the least-significant half is *discriminant-shaped* — a
  value whose known non-zero bits fit in a byte. That covers both forms rustc
  emits for the same source: the branchy `mov $0`/`mov $1` tag and the
  branchless `setCC`, which is the common one at `-C opt-level=2`. Asking about
  known bits rather than about "a constant per path" is what makes the
  recognition survive the optimizer's branchless lowering.
* **`Memory`** when that half traces back, through move-only operations, to the
  function's own incoming pointer argument — the sret epilogue, where the first
  return register carries the hidden result pointer and is not a tag. A veto,
  not an action: the pair must not form.
* **`Scalar`** otherwise, which is today's answer unchanged.

That verdict is what `holds_scalar_pair` reports to `tryReturnPull` before it
narrows, and it looks *through* the reshaping the rule pool applies to the
concatenation: `RuleConcatZext` rewrites `PIECE(ZEXT(V), W)` as
`ZEXT(PIECE(V, W))` as soon as the payload register is written 32-bit
(`lea 0x7(%rdi),%edx`), which is the overwhelmingly common rustc case, so
matching only a bare PIECE would miss it.

**The consumer's classification, and what it cannot prove.** At a call there are
no callee values in the IR at all: both halves are INDIRECT creations standing
for "the callee may have written this", so their shape says nothing and
`classify_return_pair` has nothing to read. `classify_call_output_pair` is a
different predicate over the three pieces of evidence a call site actually has:

1. **The prototype model** — the `join_dual_class` output rule already matched a
   justified, consecutive, first-in-class register pair, which is what put two
   *used* trials here rather than one.
2. **The caller's reads** — both halves are read out of the call, they are
   distinct non-overlapping registers, and the payload half has a descendant.
3. **The callee's body** — `probe_callee_return_writes` decodes the resolved
   direct callee, bounded, following fall-through and resolved machine branches
   until each path reaches a `RETURN` or a direct call known to never return,
   and records the processor-space writes it observes. The no-return query is
   shared with flow construction (`kuna_calleenoreturn.rs (is_no_return)`), so
   explicit marks, loader facts and enabled name rules have the same meaning.
   The probe stops at that call without decoding its callee or fall-through.
   A jump or `RETURN` that a branch inside the same instruction can skip, as in
   Hexagon's `if (p0) jumpr r31`, does not end the path (`internal_target`).
   A returning or unknown nested call, an unresolved indirect branch, a user op
   other than the `setISAMode` an ARM or MIPS return runs, an undecodable
   instruction or the instruction budget makes the summary *incomplete*, which
   proves nothing. A summary completed only by reading through `setISAMode`
   proves nothing about a register the call's model passes arguments in. A p-code-relative branch in the call
   instruction also makes the summary incomplete: a predicated call may be
   skipped and does not establish terminal machine-level flow. On a complete
   summary that never touches the payload register, the caller's read is a clobber and the pair is **vetoed**.

Evidence 3 is the only one that looks at the callee and it is one-sided: it can
refute a pair, never confirm one. So `ScalarPair` at the consumer means *no
counter-example*, not *the callee returns a pair* — that positive fact is not
derivable here. A recovered prototype is never written back to the symbol table,
so a caller has no recovered callee signature to consult, and what remains after
the veto is exactly the evidence upstream Ghidra ships this branch on unguarded.
The honest reading of the consumer half is: **complete the stubbed multi-trial
branch, and refuse it where the callee refutes it.**

The probe is the reason `Funcdata` carries a per-callee write summary at all. The
per-function `ArchContext` the pipeline runs against carries the load image but
no translator, so the callee's instructions cannot be read at the seam itself;
the driver takes the probe once the flow build has produced the call specs, and
caches it on the `Architecture` so each distinct callee body is decoded once per
run rather than once per caller. Cached summaries retain the no-return verdict
for each encountered direct call; reuse rechecks those facts and repeats the
bounded decode if a verdict changed. Marking or unmarking a leaf therefore cannot
reuse an absence claim made under a different flow contract. Writes recorded
before a terminal call remain conservative veto evidence, and explicit call
effect overrides still take precedence. No no-return fact is inferred from a
void declaration. Nothing is probed unless the rule is live.

The callee walk (`kuna_rustabi.rs (walk_body)`) limits distinct writes, not
assignments. Repeated flag writes need only one record per range. A register
`STORE` usually rules out preservation throughout the space. Where the preceding
op adds two literals into the address temporary and no local branch can enter
at the store, only that byte range is written. For example, SH-4 `fipr` writes
the fourth vector lane, not every integer register. A computed index still
rules out the whole bank. Memory stores are not narrowed by this rule.

A body that ends the walk at its bounds (192 instructions, 512 writes) is walked
once more, up to 1,024 instructions and only to the first write of the register an
integer is returned in (`kuna_rustabi.rs (probe_long_body)`). Read whole, it answers
as a short body does. The other return registers do not stop that walk: `EDX` is a
scratch register of a long x86 function, and `x1` of a long AArch64 one.

A walk that stopped at a returning direct call or at its bounds, and nowhere else, records that it did
(`CalleeReturnWrites::stopped_short`), and for such a callee the
driver also reads its call tree (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callkeep.rs
(seed)`): each body of the tree is decoded once more, past its returning
direct calls (`kuna_rustabi.rs (probe_body_through_calls)`), and the union of
their writes is cached per image beside the walk. A complete tree is
rechecked against the no-return verdicts of every call it read before it is
reused; an incomplete one proves nothing whatever those verdicts are now, and
is reused as it is. The tree is not read when the walk
already wrote some of the call's return storage, and a body's decode stops,
incomplete, at its first write to that storage (`kuna_callkeep.rs
(return_storage)`): the only rule that reads the tree needs all of it
untouched, and most callees return a value. As it stops so early, it may read
1,024 instructions of a body (zlib's `send_tree` has 343). The walk's own summary is unchanged,
so every rule that reads it answers as before; only the return-storage proof
of chapter 03 reads the tree.

The argument registers have trees of their own
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_argkeep.rs (seed)`), read
only where a later call could take the register: from each direct call, the
raw p-code after it is scanned forward, each block's own ops and then every
block after it, nearest first, for a path on which no op writes the register
before a direct call whose callee reads it. A path goes on past such a call, as
the value may cross it to the next reader, and ends at an indirect call, a user
op, a return, an indirect jump or its fourth direct call; the scan stops after
160 ops and 12 blocks. Every proof above is asked only for a register and a
reader the scan recorded past the earlier call (`kuna_argkeep.rs
(scanned_to)`), which keeps the bodies out of every call that carries nothing.
For each register so
carried, the tree of a callee whose walk stopped short is read
with its decode stopping at the first write of that register
(`kuna_callkeep.rs (read_register_tree)`), and cached per image by callee and
register apart from the return-storage trees. The scan also records which call
reads the register. x86-64 gcc's `RDX` is killed at every call by the
convention, being the second half of a returned pair; the heritage guard keeps
it across a call whose callee never writes it when the scan found such a
reader (`kuna_argkeep.rs (keeps_for_reader)`), which the value-returning arm of
the return-storage proof refuses for want of one. Whether a callee's tree never
takes a register is read only where the callee's own walk hands the register,
unwritten, to a direct call: for the registers the scan carried past the callee,
and for the argument registers after the one a reader it found reads.

**(kuna) The function itself as the reader** (`kuna_argkeep.rs (keeps_for_itself)`).
The scan also records an ordinary op that reads such a register before anything writes
it: gcc compiles `mix(mix(a,b),c)` to `call mix; mov %rdx,%rsi; call mix`. If the
callee leaves the register alone, the call neither kills it nor files an output trial
for it. It gets the INDIRECT that a register the convention does not mention gets. The
function reads its own value, and a later call still takes the register as an argument
only when its body reads it. This covers every register the
convention gives up at a call, also one that passes no argument, as i386 `ECX` and `EDX`.
A register that
both passes the first argument and returns a value by itself, as AArch64 `X0`, is left to
the call's result, since a callee that leaves it alone may return its argument. `EAX` and
`RAX` pass none, so there the value is kept if the callee makes no call of its own.
A value kept there is still the function's result when the RETURN is what reads it
(`kept_for_return`): `mov $2,%eax; call get_pc_thunk; ... ret` returns 2, so return
recovery follows it through the INDIRECT instead of rejecting it as killed by the call.

When the classification says `ScalarPair`, `build_call_output_pair` completes the
stubbed multi-trial branch: the CALL gains the `join`-space output covering both
registers and each half becomes a `SUBPIECE` of it, inserted after the call, with
the INDIRECT creations destroyed. The stub's recorded blocker — no
`constructJoinAddress` on the merged arch handle — was stale; the sibling
`build_return_output` calls it today.

Keeping the pair alive does not disable the phantom-killer above it. The
uncomputed-half repair still runs, later, on the pair this rule preserves, so a
half that is genuine leftover is still dropped — by the rule that can tell,
instead of by a width heuristic that cannot.

The gate is three-valued because the language fact and the forcing switch are
different questions. `auto` acts only on an image the loader's source-language
detection reported as rustc-produced (`Compiler::Rustc`, recorded on the
`Architecture` at `load file` and copied into the per-function snapshot per 00
§0.5); the XML `<binaryimage>` bootstrap never runs the analyzer tier, so `auto`
is inert on the datatest corpus **by construction**, not by luck. `always` drops
the language test, which is what `tests/stages/kuna-rustabi.xml` needs — a
`<bytechunk>` carries no `.comment` record to detect. The shipped default is
`auto`: the pair this keeps alive is rendered as a raw fixed-size container until
a later pass gives it an enum type, so on a Rust image the option buys
information at the cost of polish; `off` restores the one-register rendering.

What this deliberately does **not** do: it does not name anything `Result` or
`Option`, does not synthesize a union, struct or enum type, and does not touch
emission. Its entire deliverable is that the payload exists as a variable and is
connected to its producer. Spelling that value as a Rust enum is a chapter
[05](05-types.md) decision that cannot be made until the value survives to be
spelled.

#### The two-register CALL output on any image (`kuna_callretpair.rs`)

**(kuna)** The consumer half above is not about Rust and neither is the gap it
closes. A sixteen-byte aggregate return in `RAX:RDX` is ordinary System V C — a
QuickJS `JSValue` is `{ JSValueUnion u; int64_t tag; }` and comes back in exactly
that pair — and `option rustabi auto` cannot see a GCC image at all, so on every
non-Rust binary the stubbed multi-trial branch stayed stubbed. The visible
consequence is the strongest argument against it: ask kuna about the callee and
it answers `undefined16 sub_875e0(int8,char *,int8,uint4)`; ask it about the
caller and the same call has no output, with both halves rendered as locals the
function never assigns.

The language-agnostic arm
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callretpair.rs`, always on)
opens the same arm with the language test dropped, and nothing else: the
classification is `classify_call_output_pair` unchanged, the callee-body veto is
the same one, and `build_call_output_pair` is the same code — `rustabi` simply
also reaches it. `rustabi` keeps the producer-side pair (`holds_scalar_pair`,
which the call-side arm does not touch), so a rustc image behaves identically
whichever is set.

Both classifiers reason about registers, not significance: the callee veto asks
about the *second* register, and the producer's tag test about the *first*,
where rustc puts the discriminant. `build_call_output_pair` alone decides which
register is the high half, from `ParamActive::join_pair_order` as return
recovery does, so a big-endian call output reads `r3`/`$2`/`%o0`/`r0` as the
high word, except in a function whose own return pair was joined first register
low (see the join order in §4.2), where its calls' pairs are joined that way too;
`holds_scalar_pair` maps the PIECE's halves back to register order with
`first_register_holds_high` before asking for the tag.

The reach is whatever the cspec's output model asks for, not an architecture
list: two used output trials arise wherever a convention describes its return
storage as two consecutive register pentries with a join rule over them. That is
`<join_dual_class/>` on x86-64 System V and MIPS64, and the plain `<join/>` rule
over `r0`/`r1` on 32-bit ARM, where it is how every soft-float `double` comes
back from `__aeabi_dmul`.

The shipped default is **on**, which is upstream's behaviour for this branch and
the reason the option is a completion rather than a feature. Its evidence is that
it only ever adds a definition: the arm replaces two INDIRECT creations — values
standing for "the callee wrote something here" — with two `SUBPIECE`s of a value
the CALL now produces, so no statement is removed that was not a read of an
undefined local, and no call can lose an argument. Set it off to restore the stub.

**(kuna) A callee that returns only the first register** (`returns_first_alone`,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_rustabi.rs`). The caller reads both
registers after the call, and the veto shows that the callee never writes the second.
There is no pair then, but the callee still returns the first register, if it does not
leave that one alone as well. The call gets it as its output. The second register keeps
its INDIRECT creation: what the caller reads there is older than the call.

**A caller that reads only the second register.** `unsigned hib(unsigned a) {
return (unsigned char)(full(a) >> 32); }` compiles on 32-bit ARM to `bl full;
uxtb r0,r1`: `r0` is overwritten unread, so its output trial finds no Varnode,
and only the `r1` trial is active. No output rule returns the second register of
a pair without the first, so the model used nothing, the call kept no output, and
`r1` printed as a local nothing assigns. i386 reads `DL` (`movzbl %dl,%eax`),
which heritage plants as a killed INDIRECT creation with no trial at all because
it is narrower than the `EDX:EAX` entry's minimum; a Cortex-M `uxtb r1,r1` beside
a read of `r0` leaves the model returning `r0` alone and `r1:1` unassigned.

`build_partial_pair` (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callretpair.rs`)
runs first in `build_output_from_trials`, while the unused trials are still
present. A read register value the model left unused (an unused trial, or such a
killed creation) that lies in a general-purpose register the model never returns
a value in alone — `r1`, `EDX`, `$v1`, `RDX`, big-endian `r4` — names a pair: the
two pieces of the join entry holding it, or the first-in-class register entry of
its class beside it. A probe `ParamActive` holding just those two full registers
is run through the model's own `derive_output_map`; the pair is taken only when
the model uses exactly both, and the probe's join order says which is the high
half. A shift by 32 names the half it reads, so the pair is formed only when the
call's join order is the ABI's: on a big-endian ABI (`r3:r4`, `$v0:$v1`) that
takes `option bejoin on`, or, with the default `callers` (or `evidence`), a callee whose own
recovery returned the pair high word first, because the first-register-low
join would print a read of the low word `r4` as the high one. The CALL then
gains the pair as a `join` output, each read becomes a `SUBPIECE` of it at its
own byte offset (`DL` is byte 4, `r1:1` byte 4, `r0` byte 0), and the INDIRECT
creations are destroyed. When one trial was already used, as in the Cortex-M
case, the pair replaces that single-register output.

The evidence here is stricter than the two-trial arm's, because a value the
callee leaves alone reads the same way: gcc's `-fipa-ra` keeps a caller's pointer
in `$v1` or `r1` across a static callee it knows never touches that register,
including through the `lw $t9,%got(f)($gp); jalr $t9` a MIPS PIC call to a static
function is. The callee-body decode does not prove that absence for ARM's `r1`:
a walk on ARM or MIPS completes only by reading through the `setISAMode` every
return runs, and such a walk answers for no argument register. MIPS `$v1` is no
argument register, so there the call guard keeps the caller's value
(the return-storage proof, chapter 03) and no `$v1` trial reaches this arm. The pair
is therefore formed only when that decode *recorded* a write to the
register the caller reads (the piece holding the read, whichever piece of the
join entry it is). An indirect call has no decoded callee and keeps the old
rendering. A write is still not a return value: a `void` helper's scratch
register, a get-PC thunk's `EDX`, the remainder an `idiv` leaves in `EDX` beside an
`int` result. So where the run holds the callee's own recovery — `decompile-all`
files it callee-first in `voidret`'s ledger (`kuna_callee_returns`,
`kuna_callee_return_storage`) — the callee must be recovered returning a value
whose storage, or a piece of whose join, holds that register; a callee recovered
`void` or returning only its first register declines. Every surface without
the callee-first pass has no such recovery and relies on the decode alone:
`kuna decompile`, `decompile-all --jobs N`, a run narrowed by `--filter`,
`--functions`, `--addr` or `--limit`, `--option protoorder off`,
`decompile-project --stream` and `decompile-graph`. There a get-PC thunk's `EDX`
or an `idiv` remainder read after the call still takes the pair: `decompile-all
--jobs 4` of a gcc `-m32 -fPIC` image prints `(int)((unsigned long long)
sub_10d3() >> 0x20)` for its get-PC thunk, beside `void sub_10d3(void)`. And an
op of the function itself must read the register — not a CALL or CALLIND, which may be a later call's phantom
argument, and not a RETURN or the PIECE return recovery joins a returned pair
with, which are the function's own unsettled return trial; phis, INDIRECTs and a
return's injected no-op copy are looked through. The search starts at all unassigned return
pieces together and follows at most eight forwarding operations. It visits
each value at the shortest distance from any piece, so cycles and repeated
phi inputs cannot multiply the work. A caller whose second-register
read stays unexplained keeps the old rendering: the uninitialized local. The
shape is pinned by `tests/stages/kuna-callretpairhalf.xml` (ARM and Thumb, with
controls for a callee that never writes `r1` and for an indirect call) and by the
compiled round trip in `kuna-cli/tests/call_result_high_word_reads.rs` (ARM,
MIPS, i386, with a `void` callee and an `idiv` remainder as controls).

### (kuna) A resolved format call's open tail (`formatstring`)

**(kuna)** When the format string of a printf/scanf-family call is resolved
(chapter [01](01-program-prep.md), `formatstring`), the call gets a prototype
override with exactly the arguments the format consumes. How that override is
installed matters to every other call in the function, because of the veto in
`ActionActiveParam` above: a trial is kept only while its value is used by
nothing but its call, and a use by another call counts against it unless that
call is still recovering its own arguments and has not taken the value. An
open printf that claims a leftover stack slot as a phantom therefore also keeps
the slot away from the calls after it. Closed from the start, the resolved call
claims nothing past its declared arguments, and the slot goes to whichever open
call is scored next: in gnulib's `version_etc` the `va_list` in the lowest
outgoing stack slots became three extra arguments of each `"Written by ..."`
call whose format is not resolved. With the call closed, a local that clang
keeps in its `push rax` slot, the first outgoing argument slot, was also folded
across a `sscanf("%d", &a)` to the value stored before the call.

So the override is installed as its declared arguments followed by `...`
(`first_var_arg_slot` is the declared count; the flow build marks the call point
in the `Override` store and the call spec records the count). The call is then
offered the same trials past its declared arguments that it is offered without
the override, they are scored the same way, and the calls around it see the same
competition. Two steps in
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_formattail.rs` finish the
call. When it finalizes, `keep_declared_trials` marks every declared
(fixed-position) trial active and used, because `fillinMap`'s positional rules
can end a list at a gap the ABI makes on purpose: a ninth `double` goes on the
stack behind the four integer registers a `"%f ... %d"` call leaves unused, and
the chain rule reads that run as the end of the arguments. Then, once no live
call in the function has trials left, `shed_format_tails` removes every input
past the declared ones and clears the `...`. It runs at the end of the
`ActionActiveParam` pass that finalizes the last call, before the
`calleearity` retries, so those see the declared list. The call spec's
recorded storage is truncated to match.

The effect is that a resolved format call changes its own arguments and types,
and a neighbour only where a declared argument, now certain, vetoes the same
value at that neighbour. Calls without a resolved format never take this path.

### The ABI seam (`kuna_langabi.rs`)

**(kuna, output languages)** How a recovered calling convention *appears* is a
property of the output language, so it is a seam rather than a constant:
`p4_calls/kuna_langabi.rs` defines `LangAbi`, reached through
`OutLang::abi()`, with one method — the `extern "..."` marker a function's
signature must declare.

The axis is thin on purpose. The other two output-language axes are thick
because they have to be (every statement has a shape, every value has a type);
this one is thin because **`extern "Rust"` is unspecified**, and for the scalar
arguments a decompiler actually recovers it is System-V-shaped — the same
convention the cspec already describes. A `build_param_list("rust")` strategy
would encode a guess as an engine fact, which is precisely what `fspec.rs`'s
strategy allowlist (`""`/`"standard"`/`"register"`, error otherwise) exists to
prevent. Rust's genuinely distinct ABI surface — a niche-optimized
`Option<&T>` that is a nullable pointer, a `Result<T, E>` tagged across
`rax:rdx`, a slice passed as a `(ptr, len)` register pair — is an **enum and
discriminant inference** problem belonging to chapter [05](05-types.md), not a
convention problem belonging here. Modelling it as a convention would be
modelling the wrong thing. Measurement has since sharpened where the `rax:rdx`
half of that sits: the *storage* is not a Rust-specific convention at all (the
cspec's `join_dual_class` rule already describes it and kuna already recovers
it), so what P4 owns is keeping the recovered pair alive and connecting it at
the call — `option rustabi`, §4.2 — while naming and typing the value stays a
chapter 05 problem.

The one decision the seam does own is load-bearing rather than decorative: Rust
declares `extern "C"` exactly when the recovered prototype is variadic, because
a C-variadic parameter is only legal on an `unsafe extern "C" fn` and rustc
rejects it anywhere else. Every other function declares nothing, which means
`extern "Rust"` — the default, and unspellable. That is the honest answer rather
than a conservative one: marking every recovered function `extern "C"` would
assert a convention the recovery cannot support, and a Rust binary's own
functions are exactly the ones that are *not* `extern "C"`. C declares no
`extern` at all; its convention, when shown, is the `option conventionprinting`
keyword (`__cdecl`), a different token in a different position.

Nothing in this phase's recovery changes: the seam is consulted by the P9
prototype emitter (chapter [09](09-emission.md) §9.6), and no pass here reads it.
A third language is what would make it thicker — Go's ABI genuinely differs
(a register ABI since 1.17, multi-value returns, a two-word interface and slice
representation), and would add a preferred prototype model consulted where
`ActionPrototypeTypes` picks one, plus a multi-return form consulted where the
`RETURN` op is emitted. Neither is added ahead of a consumer: the `ArchContext`
that P4 action reads carries only `defaultfp`/`evalfp_current` and no named-model
registry, so a `preferred_model` hook today would be plumbing in service of a
function that returns `None` for both languages kuna emits.

### (kuna) `protoorder` — callee-first prototypes

Every prototype a caller can read about its callee is a **declared** one.
`TypeOpCall::getInputLocal`
(`decompiler/crates/kuna-decomp/src/p5_types/coreaction_infertypes.rs`) already
types a call argument from the callee's parameter, and `ActionDefaultParams`
already gives a call site its callee's whole signature — but both read the
`PrototypePieces` parked on the callee's `FunctionSymbol`, and the writers of
that slot are all statements of fact from outside the decompile: a libc table
entry, a DWARF or demangled signature, a console `parse line extern`, a CLI
`--assert prototype`. What a *recovery* found about a function has never been
written anywhere a caller reads, so an internal callee tells its callers nothing
and each caller types the call from its own local evidence alone. That is the
shape of `fmt -O2`: the callee at `0x3700` renders
`unsigned long sub_3700(FILE *a0, unsigned long a1)` where the ground truth is
`int fmt (FILE *fp, char const *file)`, and the `char *` its own callees already
proved never arrives.

The option closes that gap without adding a pass. `kuna decompile-all` already
loads and analyzes once and then loops over the entries; with the option on it
orders that loop by the program's call graph — the `kuna_analysis::listing::xrefs`
edges `kuna xrefs` answers with, not a second graph — so each callee is
decompiled before its callers, and after each function completes what its own
recovery found is recorded for the callers still ahead of it
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_protoorder.rs`). Results are
buffered and emitted in address order, so the ORDER of the run changes and the
order of the output does not.

Ordering is Tarjan's strongly-connected components over the direct-call edges,
whose output order is already reverse-topological. A component with more than one
member — and a function that calls itself — is recursion, where "callees first"
has no meaning. Under `types` and `lock` those functions decompile with nothing
stated; under `cycles` (the default, below) they state their types in an order of
the driver's own.

The callee-first loop ends with the same `structsynth` convergence sweep as an
address-order batch (chapter [00](00-overview.md), synthesized structures across
a batch): the results that name a structure a later, larger one superseded are
decompiled once more (`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs
(converge_callee_first)`). The redo walks the same plan, callees first, and each
function states its recovered types again where the plan let it, so a callee
moved onto the surviving structure states that one before its redone callers
read it. Without the sweep, a function kept the structure it was first given
even where the surviving one was in reach, which an address-order run would
have replaced. `lock` runs no sweep: a prototype it parked is declared, and a
second decompile would read that function's own first answer back.

Before it decompiles anything again, the sweep takes every type that names a
superseded structure, at any pointer depth, out of the stated lists
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_protoorder.rs
(forget_statements_naming)`). The parameter keeps its storage and size, and has
no type until the callee states again: which registers the callee takes was read
off its body, not off the structure. mujs's `jsV_tointeger(J, v)` is redone
before `jsV_tonumber`, which it calls in one cycle, and lost both arguments of
that call where the sweep forgot the whole list. A redone callee states again
before its redone callers read it, so a callee planned first loses nothing, and
a type that is still stale when a redo reaches the call is not read at all.
Under `types` a
function's callees are planned before it (a call the graph misses is the
exception), so on the corpus measured this changes nothing there. Under `cycles`
it is what keeps a redo from reading a stale answer made after its own first
decompile: a function that calls itself, and a cycle member that calls a partner
planned after it, would otherwise type the argument with the structure the redo
exists to replace. On tar -O2 the recursive `make_hol` (`sub_3b0c0`) was redone
onto the survivor `struct_59 *a0` and still passed its child as
`(struct_54 *)*v22`, from its own first answer. A later partner's statement that
names no superseded structure is still read by the redo: it states a current
type, as any callee's does. A function is never offered its own statement
(`seed_protoorder_types`), so its call to itself reads nothing on any pass.
The types a function's callers stated for it (`calleevote`, below) are forgotten
input by input rather than as a whole: an input whose stated type names a
superseded structure loses its statement, and the function's other inputs keep
what their callers passed
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleevote.rs (forget_naming)`).
Forgetting the whole list made tar's `exclude_add_pattern_buffer (struct exclude
*, char *)`, redone for its record, print the buffer its callers pass as `char *`
as `unsigned long`. On the 45 castbench binaries at the defaults no function is
redone with such a list, so the output there is unchanged; `fieldtype on`, which
moves which records are superseded, reached the tar case.

The option has three live values, because there are two different things a
recovered prototype can be asked to say and only one of them is safe to say by
default, and one question the safe one can answer two ways: whether a function
in a recursive component says anything at all.

#### `types` — the callee's parameter types, never its arity

A recovered prototype is not a fact about the program; it is a summary of what
one decompile managed to recover, and recovery is wrong in both directions. It
under-counts on a variadic and on any function that forwards its arguments
without naming them; it over-counts wherever an argument register an earlier call
left live looked like a parameter. The types it recovered are a judgement about
values the program really passes. The COUNT it recovered is a claim about the
program's shape, and stating a wrong one rewrites what the emitted C says the
machine code does.

So `types`, like the default `cycles` below, states only the parameter types. Nothing is written to the
symbol table: the recovered parameter types and the storage they were recovered
in go into `Architecture::kuna_protoorder_types`, keyed by the callee's entry.
The type-inference seam that reads them cannot reach the `Architecture`
(`Funcdata::get_arch` is the per-function `ArchHandle`), so they are copied onto
each caller's `Funcdata` once after its flow build — the bridge `calleedeadarg`
and `rustabi` already take for their own callee-body probes, at the same two
points in `decompile_drive.rs`.

At the call site, argument `i` takes the callee's recovered type for parameter
`i` when the two recoveries agree about **where that argument lives**. The
caller's side of that agreement is `FuncCallSpecs::final_input_storage`, which
`build_input_from_trials` records as it writes the argument list — the storage
each recovered argument was passed in, in argument order, kept because the
written inputs hold values and not locations. Position and storage must both
agree: position alone would re-bind every later type whenever the two recoveries
disagree about how many arguments there are, and storage alone would let a
register the convention reuses carry a type across a slot boundary.

What arrives is a **vote** about the value, not a declaration the value must be
converted to. `Varnode::getLocalType` folds it against every other reader of the
Varnode by `Datatype::type_order`, type propagation afterwards replaces it with
any strictly more specific type the value carries, and a declared (type-locked)
parameter answers before it is asked. Casts are measured against the declared
answer only (`declared_input_type_local`): the vote is never the type a call
argument is *required* to have, so where it loses, the argument renders exactly
as it does with the option off — `sub_16da9(stderr)`, not
`sub_16da9((long)stderr)` — and where it wins, the value already carries it.
Winning still changes spellings, so a changed function has to be read rather
than assumed cosmetic: a constant the vote types a pointer prints with its cast
(`caller((unsigned char *)0x402000,3)`); a character pointee guessed for a
pointer can split one wide constant store through it into character stores of
the same bytes — the same memory contents at a different access width, which
matters on memory-mapped I/O, and printed as `builtin_strncpy` where the bytes
are text (a pointee of any other primitive type narrower than a constant
stored through it at a fixed place is refused, below); a pointee guessed for a
pointer can widen a narrow load into a read of the
wider element and a truncation (`*(short *)(a0 + 0xc)` becomes `(short)a0[3]`,
`*(char *)&v4[2]` becomes `(char)v4[2]`) — the same value, read at a different
width, again a difference on memory-mapped I/O; and an unsigned vote can make a caller's parameter
unsigned, with casts keeping its signed uses correct (`(int)a0 >> 2`).
"More specific" is the lattice's order, not a judgement of quality: a pointer
outranks an integer whatever the integer's source, so the fold alone would let a
recovered pointer overwrite an integer the caller had right. That is why a vote
is refused outright wherever the caller holds evidence the fold cannot weigh
(`kuna_protoorder::call_argument_vote`):

- **The argument is the address of a frame object**, a value computed from the
  stack pointer. `gatherOpen` turns a pointer's pointee at a frame address into
  a range hint, so a vote there re-lays the frame instead of typing a value: a
  `char buf[256]` whose elements are handed to `int *` and `short *` callees
  rendered as `char [20]` plus `unsigned int [61]` while the loop still wrote all
  256 bytes into the first.
- **The value is frame memory or declared.** The value is taken as its family:
  every varnode joined to the argument by COPY, CAST, MULTIEQUAL or INDIRECT in
  either direction — the edges type propagation crosses, and at -O0 the stack
  slot's phi-nodes that one parameter is reloaded through for every call. The
  vote is refused when a member is type-locked (a declared parameter) or global
  (`is_persist`); is itself a frame address (a phi that also carries `&buf`,
  through which the vote would reach the frame after all: dash's `int pip[2]`
  turned into a `long` read as `(int)v15`); is loaded from or stored to memory
  through a frame address; starts at a frame address the function takes; lies
  inside a stack struct or array the frame already holds; or lies in an indexed
  frame region: at or above a frame address the function indexes with a
  non-constant, below the next frame address it takes. That region is the open
  range `gatherOpen` builds an array from, and one typed element inside it cuts
  the array short: firmware's `char *argv[13]` split into a scalar, an
  `int [10]` indexed with `v4 - 1`, and a tail local nothing writes.
- **The value is loaded through itself** — `p = *p`, `p = p->next` — which is
  `T == ptr(T)`, the equation `ptrdepthcap` exists for: no finite type satisfies
  it, and a pointer vote seeds it, so every inference pass adds a level (tar's
  regex routines rendered `uint8 *******a0`). A vote deeper than the inferred
  cap `kuna_ptrdepth::MAX_INFERRED_PTR_DEPTH` is refused for the same reason.
- **A pointer vote lands on a constant inside a function's code.** A Thumb
  function address handed over as data — `target|1` — resolves, through the
  same global container lookup `ActionConstantPtr` uses, to the function's own
  symbol and prints as `&sub_8130[1]`: a subscript of a function, which is not
  C. The literal stays a number.
- **Another call reads or writes the same value as a different kind of thing**
  — pointer, integer or float — through a declared parameter, a declared return,
  or another callee's stated parameter. This is coreutils `tail_bytes`:
  `dump_remainder` recovers its byte count as `void *` (it is compared with the
  constant 0x2000, which is also the address `_DT_INIT`), `lseek` declares the
  same value `off_t`, and the pointer, had it won, would have reached
  `end_pos = stats.st_size`, split `struct stat` in two, and left the output
  reading an `st_blksize` local nothing writes.
- **Under `structheadless`, the vote is a synthesized record and a declared call
  gives the value a pointee.** When a call that returns the family's value, or
  takes it, is declared with a pointer to anything but `void` that the
  synthesizer did not mint -- a named record (`libctypes`' `group`, a DWARF
  struct), a `char *`, a `char **` -- a callee's `struct_N *` is refused
  (`kuna_structheadless::yields_to_a_declared_pointer`). shadow's `newgrp` holds
  `getgrnam`'s `group *` and hands it to a function that reads the group past its
  start, and coreutils `tail`'s `main` hands `getopt_long` the `char **argv` it
  also passes to `parse_obsolete_option`, which reads only `argv[1]` and
  `argv[2]`; either callee's own record otherwise retyped the caller's variable
  (`struct_2 *group`, `struct_19 *argv`). The rule is gated on the option
  because headless records are what made it reachable on the campaign corpus.
- **Under `structheadless`, the vote is a headless record that types as a word
  a member the caller reads through.** A load through the family at an offset
  where a record synthesized from reads past its start has a pointer-width
  integer or undefined word, whose value the function then loads or stores
  through, refuses the record (`kuna_structheadless::types_a_pointer_as_a_word`,
  checked where `pointee_refuses` walks the members). Such a record is another
  reader's partial view that only moved or compared the member: `tar`'s
  `wsnode_remove` copies `ws_head` as a word, and `wordsplit_varexp`, which walks
  the node list from it, took that record at the call it makes and declared its
  node pointer `int8`. The refusal is kept to headless records: applied to every
  synthesized record it also refused offset-0 records a function was right to
  take (grep `-O2` `kwsprep` printed eight more casts).
- **Under `structheadless`, the caller reads bytes a headless record leaves as
  filler.** An access through the family that overlaps an `undefined1` filler
  member of a callee's headless record refuses the record
  (`kuna_structheadless::reads_filler`). A one-byte read there lands on one
  element of the filler array and passes the member rule above, but the record
  never claimed those bytes -- most often they are the first member, which no
  headless record has -- and taking it printed betaflight's `SCSI_ProcessCmd`
  `switch(*a2)`, on the command byte its handlers read past, as
  `switch(a2->field_0x0[0])`.
  The same option adds the one fallback in this list: a callee's headless
  record refused for any reason is offered again as `void *`, held to every
  refusal above (`kuna_structheadless::bare_pointer_for`). A headless record is
  the callee's partial view of what it was handed, and the caller's reads often
  disagree with it -- five of `fts_build`'s callees each read their own part of
  one `FTSENT` -- so refusing it outright left the caller's value, which the
  same callees state as `void *` when the option is off, with no pointer
  evidence at all: `v21 = a0->field_0x0` turned from `void *` into `long`. Any
  other refused record is refused with the option off too, and says nothing.
- **Float-ness disagrees**: the family is produced or read by a float op and the
  vote is not a float; a pointer vote on a value the caller multiplies, divides,
  shifts, masks or reads as a float; or an integer or pointer vote in a
  float-class argument register. `fabsf` recovered as `unsigned int` (it masks
  the sign bit) would otherwise print `(unsigned int)v7` on a float — a value
  conversion spelling a bit reinterpretation.
- **A float vote meets anything but a float or a copy of the bits.** Every other
  reader and writer of the family has to be a float op or pass the bits through
  untouched — a copy, a phi, a load. The vote is refused when any integer op
  computes with the family, including the ones a pointer vote ignores (addition,
  subtraction, the comparisons, the carry and borrow tests, zero or sign
  extension, truncation or byte extraction, concatenation), because a pointer is
  added to, compared and truncated but a float is not. It is also refused when
  the family is stored, or — outside a register the calling convention assigns
  to floats — returned by a function whose result is not declared a float,
  passed to another call that states no class for it, or produced by a call
  whose result is not declared. Each hands the value to a type decided
  elsewhere, and the printer bridges a float to an integer there with a value
  conversion; a float register is itself the float declaration, so `s0` on
  hard-float ARM or `xmm0` on x86-64 keeps the vote (the fixture
  `protoorder_floatreg_armhf.o` prints `1000.0f`, not its bits `0x447a0000`).
  The case is an ABI that
  passes a float in a general register (MIPS
  o32, ARM soft-float, RISC-V ilp32): the caller hands a word's bits to a
  `float` parameter and also adds, compares, truncates or stores the same word as
  an integer, and the float vote printed `(int)v1 + 3`, `v1 == 1.5000001`,
  `(short)((unsigned int)v1 >> 0x10)` and `a2[1] = (int)v1` — value conversions
  where the machine works on bits, which compute different numbers (the fixture
  `protoorder_floatgpr_mipsel`). The store is not particular to those ABIs: on
  x86-64 a float loaded, passed in `xmm0` and stored beside an int in a struct
  kuna types as `int *` printed `v1[1] = (int)v3` (the fixture
  `protoorder_floatstore_x86_64`). Two more sources refuse a float vote: a
  constant whose bits are a NaN, because every NaN prints as `NAN` whatever its
  payload, and a parameter of the caller's own in a register the convention
  would not give a float at that position. The model answers that question
  rather than a register table: a float after an integer goes to `xmm0` on SysV,
  so `rsi` never holds one, while MIPS o32 passes it in `a1`.
- **What the caller does through a pointer disagrees with the pointee.** A
  pointer vote whose pointee is a float, a structure, an array or a union is
  checked against every load and store the caller makes through the value's
  family, following constant offsets, indexing (multiply, shift, `PTRADD`,
  subtraction or `PTRSUB`), a pointer stepped around a loop and copies.
  Index displacement and stride are tracked together through distributed sums,
  transparent constant operands and negation, with a shared 32-node expression
  budget. Scalar merges are unconstrained index leaves, like scalar inputs.
  Unknown index operations or an exhausted expression budget do not
  establish the absence of a whole-element access and cannot activate the
  refusal for a mutable cursor that steps one address at a time. Offsets and
  strides count bytes after conversion by the word size of the accessed space.
  Accesses through spaces with different word sizes refuse the vote.
  Arithmetic narrower than an address includes its wraparound in the stride. An access
  outside a composite pointee refuses the vote, and so does an address the
  caller derives outside it: a callee's `struct_N` is only the part of the
  object that callee touched, and a caller that reads offset 0x19c of it printed
  `*(int **)&a0[0x33].field_0x4`, the array subscript of a structure that is not
  an array. So does a pointer the caller steps or indexes by other than exactly
  one element: grep's loop over 0x48-byte records printed `a0 = (unsigned long
  *)&a0[4].field_0x8` for a callee's 16-byte view, and sort's 32-byte records
  printed `v18[-2].field_0x8`. An index into an array member inside the
  structure is refused the same way, which costs a vote and prints what main
  prints. A pointer member the caller loads or stores through the pointee is
  checked against the caller's uses of it in turn, two levels deep. When the
  value itself was loaded from memory, every other load of the same field (the
  same base, offset and width) is checked with it: the vote types the field it
  was loaded from, and the field types those loads, so e2fsck's `getblk` printed
  `*(int8 *)&v2[4].field_0x4c[0x1c]` for a `v2 = a0->field_0x0` the call never
  saw. An access that is not exactly one member, whether it spans two
  members or part of one, refuses it: a 4-byte load over four byte members
  printed as four piece assignments (`v6._0_1_ = a4[1].field_0x0; ...`), and an
  8-byte struct copy over an `int` and a `float` was split into two 4-byte
  stores. One read inside a member is allowed: the low bytes of an integer
  member of a libc record `libctypes glibc` laid out
  (`kuna_libcfit::tests_a_member`), a test of its flags that prints as the
  member. `join`'s `get_line` inlines `ferror_unlocked`, one byte of `FILE`'s
  `_flags`, and kept `unsigned char *` for its stream, which it then hands to
  `readlinebuffer_delim`, declared with `FILE *` in the export. The vote now
  holds, as the fieldless `FILE` of `opaque` let it hold before the layouts,
  and the test prints `*(unsigned char *)&a0->_flags & 0x20`. An access
  landing on a float element or member is then held to the
  float-vote rule one level down: the value stored there, or the value loaded
  from there, is refused if any integer op computes with it, if it is a NaN
  constant or a caller parameter in a register no float arrives in, if it is
  handed on outside a float register, or, for a stored value, if it was loaded
  through another pointer and nothing reads it as a float. Without that, integer
  bits moved into memory a callee reads as floats printed as value conversions:
  `*a0 = (double)(a1 + 1)` for `u->l[0] = v + 1` through a union a callee sums
  as doubles, `a0[1] = NAN` for a signalling NaN's bits, `a0->field_0x4 =
  (float)v2` for a plain `*dst = *src`, and `double` parameters in `rsi` and
  `rdx` for a `memcpy` from two `long`s (the fixture
  `protoorder_floatpointee_x86_64`, whose six callers are compiled from the
  printed C and compared with the source). A pointee that is a non-character
  integer, a `bool` or a pointer refuses any constant the caller stores through
  the family wider than itself, wherever it lands: `SplitDatatype` reads such a
  pointer as an array of its pointee and splits a constant store into one store
  per element, so a callee's `unsigned char *` printed gzip's `".tar"` suffix as
  five byte stores, betaflight's `1.0f` in a 0x14-byte record as four and, with
  `ptrfromuse` on, bzip2's field write `*(unsigned long *)(a0 + 0x5c) = 0x100`
  as eight (the fixture `protoorder_narrowvote_x86_64` stores `"ustar  "` the
  same way). A buffer filled a word at a time is no exception: betaflight's
  sector fill `*(unsigned int *)(a1 + v1 * 4) = 0xefbeadde` printed as four byte
  stores per word, and a loop storing an eight-byte constant per word as eight
  (`fill_words` in `protoorder_widefill_x86_64`). A store of a computed value
  of another width prints a cast, not a conversion, and is not checked. Neither
  is a character pointee: the byte stores it produces are what the string-copy
  idiom prints as `builtin_strncpy`. The walk over the addresses derived from
  the family gives up after 511 steps, and every pointee check refuses the vote
  when it does, rather than taking one it could not check: `fill_many` in
  the same fixture stores 520 eight-byte constants, and a vote let through
  there printed 4,160 byte stores.

  A wider non-character integer, boolean, or pointer-element vote is also
  refused when the caller both reads and writes bytes through a cursor whose stride is not a multiple of
  that element's width, without an on-grid access spanning whole elements.
  Read-only byte views, write-only byte copies and these whole-element accesses keep the vote:
  inspecting or copying an object's representation does not establish a
  smaller element type. A scalar merge's step is not modeled, so it shows a byte
  cursor but never places a wide access off-grid: an element-multiple access
  whose index includes a merge counts as whole when its displacement is on the
  grid the merge's scale leaves. A word loop over a loop-carried offset followed
  by a byte tail (`*(uint64_t *)(b + i) ^= k` stepping `i` by 8, then `b[i] ^= 1`)
  keeps the vote; refusing it printed the buffer as a `long`.

These refusals are asked again for every stated call input on every pass of the
type inference, and many of them walk the same values: at -O0 one stack
variable's phi web is the family of every call it is passed to, and a stated
call result (`callrettype`) takes its family three times. Inside one pass of
`build_localtypes` the data-flow graph and the local scope cannot change: every
vote reads the function through a shared reference, and the pass writes only
temporary types. So within the pass a varnode's family, whether it is a frame
address, the frame regions, and whether a frame varnode lies inside an
aggregate or an indexed region are each computed once and then reused
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_votememo.rs`). Nothing is
remembered from one pass to the next, so every vote gets the answer the walks
would give it.

The callee's recovered RETURN type is not stated. It has no competing evidence at
the caller — the call's result is a new value — so a wrong one spreads through
every comparison it meets into the caller's own parameters: expr's `mbslen`
recovered as `char *` turned both `size_t` parameters of its caller into
`char *` and printed `&v3[1 - (long)a1]`. Over the 444-slice campaign corpus it
was worth one perfect function and accounted for four of the eight that scored
worse, `grep`'s `memchr_kwset` family among them.

No call spec is input-locked, so `ActionFuncLink` runs the caller's own argument
recovery at every call exactly as it does with the option off, and nothing about
the call's shape can move by this option. The one rule that reads a stated list as
evidence about arity is `argclobber` (above, on by default), which drops a
trailing argument only where the callee's stated list and its body both prove the
register free; the counts that follow were taken before it was on. That the
option itself moves no arity is checkable rather than merely arguable, and it
is checked: over 46 stripped binaries (25,038 functions, x86-64 userland
at -O0, -O2 and -O2-noinline plus ARM Cortex-M firmware) the two arms render
**the same 209,487 call arguments**, no function gains or loses a
`variables[]` argument row, no call is made or lost, and no `goto` or `return`
moves (`docs/features/protoorder/callsite.json`, `invariants.json`). Every
changed function is classified by `corpus-diff.py`, which also checks the frame
of every one of them for a split or merged stack object and for a stack local the
output reads without writing (`corpus-report.json`, `analysis.md`).

It is also why this value is cheap. Parking a prototype bumps
`Database::kuna_generation`, which drops the memoized
`build_callee_proto_pieces` snapshot that every later function rebuilds; this
table is the module's own and the symbol table does not move.

What the vote can still get wrong is a type the callee's own recovery got wrong,
where nothing at the call site contradicts it. Over the 444-slice campaign corpus
that costs three functions a lower score against 851 that gain, and
none that leave a perfect score against 115 that reach one.

#### `cycles` (the default) — recursive functions state their types too

Under `types`, a function in a recursive component states nothing, and that
stops the chain at the first recursion. Much of the character-level work in
coreutils and gnulib bottoms out in recursive functions — `quotearg_buffer_restyled`
calls itself, `copy_internal` and `copy_dir` call each other — so on cp -O0 the
quoting helper is recovered as taking `char *`, and every function that hands it a
file name keeps an integer: `emit_verbose` renders
`void sub_a6db(unsigned long a0,unsigned long a1,long a2)`.

`cycles` is `types` with one change: a member of a recursive component states
its recovered types too, as every other function does, through the same table
and the same refusals. What stays open is the order, because inside a cycle there
is no callee-first one (`decompiler/crates/kuna-cli/src/callgraph/plan.rs
(plan_from_components)`). A function that only calls itself is decompiled once,
like any other function, and its own call to itself reads nothing, in the
`structsynth` sweep's redo as well (above). The members of
a larger component are decompiled once each in a depth-first order over the
component's own edges (`cycle_order`), which emits each member after the partners
it reaches and starts from the members something outside the component calls.
Each member states its types as it finishes, so a member decompiled later reads
every partner decompiled before it, and a member called from outside — the one
the component's callers read — is decompiled after the partners it reaches. A
member decompiled before a partner it calls does not read that partner's
statement: what it states was recovered from its own body and the callees outside
the component, which is the same evidence a function whose callees all declined
has. The component's callers come after every member, so they read all of them.
The order is a function of the program alone (roots and edges in address order),
so the output is deterministic. On cp -O0 `emit_verbose` becomes
`void sub_a6db(char *a0,char *a1,char *a2)`.

A second round — decompiling each member that called a later partner once more,
after the whole component, so it too reads that partner — was measured and is not
taken: over the 444-slice corpus it adds 0.39 to the aggregate `type_match` (5
more functions improve, no more reach a perfect score), and on bash -O2 it costs
about +35%, because the parser and the command executor are the two largest members of
one component and each is decompiled twice.

`lock` keeps declining a recursive component: a parked prototype is declared, so
a member decompiled first would lock its partners' calls to a list recovered
without them, and a redone member would read its own first answer back.

`cycles` locks nothing, exactly as `types` does, so no call gains an argument and
no call spec is decided by a statement. One arity can move, and only by
`argclobber` (above, on by default), which reads the stated lists: a call to a
recursive callee can now lose a trailing clobbered argument where it could not
before, and only where the callee's stated list accounts for every surviving
argument and its body neither reads nor forwards the register. The body walk is
what answers for a member whose recovery is short because it hands a register on
to a partner: `resolve_forward_transfer` follows the partner's body, and a cycle it
re-enters proves nothing, so a register the callee has not written before its
recursive call can still reach a read and the drop is declined. The fixture
`protoorder_cycles_x86_64` shows both sides: `rtarget` writes `rdx` before calling
itself and its caller's clobbered third argument is dropped, `rkeep` forwards
`rdx` into its own recursion and its caller keeps it; C counterexamples where a
recursive forwarding thunk, and a two-member cycle feeding one, recover short keep
the argument too (`docs/features/protoscc/`).

Measured against `types` over the 444-slice campaign corpus: 46 functions reach a
perfect `type_match` and none leave it, 116 more improve, and one gets worse
(coreutils -O2 `install_file_in_file`, whose `to_relname` takes `stat *` from
`copy_internal`'s own recovery of the same argument — a wrong recovered type, the
known cost of any vote). The class that moves is `char *`. Over fifteen binaries
(x86-64 -O0, -O2 and -O2-noinline userland and three ARM Cortex-M images) both
values render the same 90,420 call arguments and 18,556 argument rows, no call is
made or lost, no `goto` or `return` moves, and no stack object is split, merged
or read without a write (`docs/features/protoscc/`).

#### `lock` — the arity claim, opt-in

The other value parks the recovered prototype in the symbol table, where
`ActionDefaultParams` reads a declared one from. That does decide the call's
arity, which is the point where a caller over-recovered — `ext2fs_mmp_start`
renders three arguments and takes one — and a defect where the callee
under-recovered. It gains 818 call arguments at 418 sites over the x86-64 half of
the corpus above and loses 28 at 21. It also FABRICATES parameters: 155 of 7,553
x86-64 functions and 630 of 6,589 ARM Cortex-M ones gain an argument row nothing
sets, which `type_match` cannot see at all, because a decompiled variable with no
ground-truth counterpart is never a false positive. It is therefore never the
default; the rest of this section is what makes it safe enough to offer at all.

The under-count is the dangerous direction, and it is dangerous because of what a
lock does. `ActionFuncLink::func_link_input` turns on a call site's own argument
recovery only when the call spec is *not* input-locked; a locked spec is answered
entirely from the parked list. So a callee parked with a list shorter than the
arguments its callers really pass does not merely fail to describe them — it
**deletes** them from the emitted call. Measured over twelve stripped binaries, a
closed parked list deleted 639 arguments at 216 call sites.

The shape of the park is what answers it: **the parked list is a floor, not a
ceiling.** The pieces name the first slot past the recovered parameters as the
start of a variable tail (`PrototypePieces::first_var_arg_slot`), which is the
one shape `func_link_input` treats as locked *and* input-active (`if !inputlocked
|| varargs`). A MIPS model whose variadic rules would move one of the recovered
parameters (O64 passes every float of a variadic call in the GPRs) marks the
prefix with `PrototypePieces::RECOVERED_INPUT_TAIL` instead
(`kuna_protoorder.rs (parked_tail)`): the call spec keeps the same locked and
variadic shape, but the model rules read the prefix as fixed arguments, so a
recovered `double` stays in `f12` during storage validation and at every call. The recovered types bind the slots that were recovered and the
caller's own recovery still runs for everything past them, so no call is
truncated to the parked list any more; over the same twelve binaries that class
goes from 639 arguments at 216 sites to zero.

It does not follow that an argument can no longer be lost. A parked prototype
still changes the caller's own dataflow, because every parameter it states is a
register the call site now reads: state a parameter the callee does not have and
the caller materialises a live-in that is nothing, which competes with the
caller's ordinary argument recovery — at a *different* call, earlier in the same
body, to a callee that has no prototype of its own. That is the residual: 28
arguments at 21 sites over twenty x86-64 userland binaries, each enumerated in
`docs/features/protoorder/deleted-arguments.json`. The open tail has a second
cost besides: a list with a variable tail makes the call spec variadic, and
`FuncProto::characterize_as_input_param` sends a variadic spec straight to the
model, so every argument register the convention has becomes a candidate at that
site again and a caller holding a live value in one of them renders it as an
argument the machine code never passes. How much that costs is a property of the
convention — AAPCS has four argument registers and firmware keeps all four busy,
which is why the ARM column is five times the x86-64 one. On an ARM image that
states the VFP variant a variable tail would also move a floating-point return
value to the core registers, so there the parked pieces name the return storage
themselves (see "Declared variadic prototypes on a VFP image").

The over-count is answered with evidence rather than with shape, because there is
no shape that expresses "this parameter may not exist". Both rules read the
callee's own machine code, through the entry-liveness walk `calleedeadarg`
already takes (`probe_callee_entry_dead`), which answers one question per
register range one-sidedly: does every path from the entry write these bytes
before reading them, or does some path read them first?

- A **trailing** parameter is stated only when the body reads the register it
  would arrive in, for a value that can reach something (the register-zeroing
  idiom `xor esi,esi` is a read in the p-code and not a use). The burden of
  proof is on the tail, not on the trim: a parameter the body neither reads nor
  writes is only *possible*, and `save_cwd` in `findutils/find -O2` — one
  parameter in the DWARF — is recovered with three exactly that way, because a
  nested call reads an `rdx` the body never writes. Under-stating a tail is the
  cheap direction and only because the parked list is a floor: the caller still
  passes what it passes, so the cost is a type on that slot, where an
  over-stated tail fabricates an argument and disturbs the caller's other
  calls. A stack parameter is dropped for the same reason — the entry walk
  cannot speak about it at all. Only the tail is trimmed: removing an interior
  parameter would leave a hole the convention re-packs, silently re-binding
  every later type.
- A callee that provably **reads** the register its next argument would arrive
  in — the storage the model assigns to one more parameter than were recovered —
  has under-recovered, and is declined outright. This is the rule that catches
  what the variadic test cannot: `FuncProto::is_dotdotdot` is set only from a
  *declared* signature, which never reaches the policy at all (the declared
  check fires one branch earlier), or from a prologue `varargsave` folded. A
  SysV register-save prologue that stays in the body (one that reads its own
  save area) reads every argument register there is, and that read is visible
  in the body whether or not anything declared the function variadic.

Everything the walk cannot see — an incomplete walk, a register space it cannot
name, a body that is one endless loop — answers `false` to both, so both rules
decline to act rather than guess.

One case the walk cannot see at all is the one where it matters most. Asking
whether the callee reads its *next* argument register presumes there is a next
register to ask about. A recovered list that fills the convention's argument
registers — six on SysV, four on AAPCS, eight on AArch64 — has its next slot on
the stack, at an offset the entry walk never speaks about, so the question comes
back `false` for a variadic exactly as it does for a real six-argument function.
That is not evidence; it is the absence of a witness, and the population sitting
on that boundary is not neutral: a variadic that calls `va_start` spills the
argument registers past its named ones into the register save area, so every one
of them is read before it is written and recovery reports exactly as many
parameters as the convention has registers. So **a recovered list that ends on
the convention's last argument register is declined**, asked of the model (the
last parameter must be in a register and the next slot must not be) so that a
convention passing everything on the stack never trips it. The cost is the
genuine six-argument SysV function and the genuine four-argument AAPCS one,
which keep the option's off behaviour at their call sites.

None of these four rules applies under `types`, where a stated list cannot
fabricate an argument at all: a short list states fewer types, and a long one
states types for slots the caller does not have, which match no argument.

Closing the tail where the entry walk decoded the callee's whole body — every
path ending at a `RETURN`, so "no other argument register is read" is a
statement about the body rather than about its first few instructions — was
measured and rejected: over twenty-two binaries it left the fabricated-parameter
counters unmoved (785 functions gaining `variables[]` argument rows either way)
and deleted nineteen more arguments. The callees that fabricate are the ones
that call something, which is exactly where that walk stops.

#### What every value declines

Every value declines when

- the function's decompile errored, or left no parameter store;
- it says nothing: no parameters and no return value to state. Under `types`
  and `cycles` the return value is recorded only while `passthrough` is on, and
  then a function with no parameters states that value alone: an empty list is
  no arity claim (`arity_sound` is false), so the only reader it reaches is
  `passthrough`'s tail-call arm;
- model selection did not settle on a known model;
- a parameter is a hidden return pointer, an indirect-storage parameter or a
  `this` pointer, or carries no type or no real storage;
- under `types` and `lock`, the function is in a recursive component (a
  call-graph cycle of more than one member, or a function that calls itself);
- a prototype is already **declared** for that entry. A `--assert prototype`, a
  libc/`libctypes` signature, a DWARF (`cppproto`) or demangled (`cppsig`) one
  are all stated facts that outrank anything recovery found — and under `types`
  a type-locked parameter answers before the recovered vote in any case.

`lock` declines one thing more: **recovered parameters that are not where the
convention would put those types**. A parked prototype is re-bound from the model
(`set_pieces` → `update_all_types` → `assign_parameter_storage`), so a prototype
the model would re-bind cannot be parked faithfully at all. This catches the
variadic whose register-save prologue also spilled the XMM registers: recovery
reports fourteen parameters, the model would put the last eight on the stack, and
the mismatch declines it. `types` does not need the rule, because it round-trips
nothing through the model: it matches the recovered storage against the caller's
own recovered storage directly.

`types` states no return type at all. Under `lock`, a recovered **void return**
is never stated: `set_pieces` output-locks whatever the pieces name and
`call_output_type_local` then removes the call's result at every site, so a
caller reading the return register would lose the definition and go on reading a
value nothing writes. A recovered non-void return is parked, where it can only
type a result the caller already has.

Under `lock`, parameter names are carried as recovered (`a0`, `a1` on a stripped
image), which is what the callee's own decompile chose; on a `-g` binary that is
the DWARF name, and a caller's local can take it. `types` carries no names.

Two consequences are worth stating plainly. What is stated is a **caller-side
fact only**: the locked-input branch of `ActionPrototypeTypes` is stubbed, and
the callee has already been decompiled when its types are recorded, so nothing
re-reads it about itself. And `kuna decompile` — which forks one `decomp_dbg` per
function — cannot see what another function's decompile stated, so the two
surfaces may disagree about a call's argument types; the whole-binary surface is
the one that has the callee. `decompile-project` takes the same order, because
it keeps a `structsynth` ledger too and the ledger numbers a layout in visit
order: an export on its own schedule put a different record under the same
`struct_N` than `decompile-all` did (chapter
[00](00-overview.md), synthesized structures across a batch). A streamed export
and `decompile-graph` have their own schedules and are not callee-first; both
warn on stderr when the option is asked for explicitly, rather than producing
identical output silently.

A run that selects part of the program — `--functions`, `--addr`, a triage
filter — or a single function decompiles in address order and builds no call
graph, since the callees it would order are mostly not in it; naming the option
explicitly orders the selection anyway and says on stderr that a callee outside
it states nothing. An explicit `--option protoorder` is refused alongside
`--jobs N`, exactly like `--assert`: each worker process loads the binary into
its own `Architecture`, so a statement could not cross a chunk boundary and the
output would depend on how the chunks fell. A `--jobs` run under the default is
not refused; it states nothing and says so on stderr, since its call-argument
types can then differ from the serial run's, and `--option protoorder off` on
both makes them byte-identical.

A single-function `kuna decompile` does state two kinds of callee before its own
pipeline finishes. The callees its call sites pass preferred-split storage to are
described with `option protoorder`'s use guidance. The other kind is the callees
it tail-calls. For a thunk that is all tail call (`xor esi,esi; jmp target`)
nothing in the function reads the return register after the call, so the call
kept no output and the thunk printed `void thunk(a0) { target(a0,0); }`, while
every caller used the value and `decompile-all` printed `return target(a0,NULL)`.
A forwarder (`add esi,1; jmp helper`) lost the third argument it passes through
untouched in `EDX` the same way. Before the pipeline runs, the drive finds each
CALL the flow made from a tail jump (a CALL with an artificial `RETURN` at its
own address), decompiles those callees in a nested drive
(`decompile_drive.rs (bootstrap_tail_callees)`), and states each one's recovered
prototype as a callee-first run parks it: the types, the arity where it is
sound, the output and the forwarded inputs. A nested drive installs the format
sites the loader parked for its callee (`formatstring static`), withdraws those
the console's audit finds contradicted, adds those the console's format loop
finds in that drive (`formatstring full`) and drives the callee again, as the
callee's own decompile does (`decompile_drive.rs (recover_isolated_callee)`,
`Architecture::format_site_audit`, `Architecture::format_site_discovery`):
without them a `printf("%d", x)` in the callee typed `x` `unsigned int` where
its own decompile says `int`, and a format only the loop finds left the
callee's argument `unsigned long` where its own decompile says `char *`. At most four callees are tried, and
a callee of more than 512 instructions stops while its flow is followed and
states nothing, which bounds the cost: over 40 tail-calling functions of gawk,
decompiled one at a time, the bound costs 2.0% more user-mode instructions and
keeps 261 of the 265 output lines the unbounded bootstrap changes, where no
bound costs 11.0%. The nested drives do not recurse, and declared or
already-stated callees are skipped. The one exception is the export a PLT
stub is bound to, whose statement is the stub's whole prototype (chapter
[02](02-lift-and-flow.md)). It is decompiled the way its own decompile on the
same surface is: the drive at depth 0, with its own callee-contract arming
and tail-callee bootstrap and no instruction bound but the run's
(`decompile_drive.rs (recover_own_export)`). Only its statement is kept, and
that drive starts no other: a call through a stub in the export's body is a
call to the stub's export, stated as any tail callee is. `protoorder off`
decompiles the function from its own body alone.

The bootstrap also states, after the tail callees and within the same four, the
direct callee of the CALL just before each tail call whose callee it stated
with a first parameter in a register no op of the function touches
(`producing_call`: no join, indirect call or user op in between;
`untouched_register`). Only then can that callee's result be what the tail
call passes on. A tail call that takes nothing, such as a call to
`__stack_chk_fail`, or one whose first argument register the function sets
itself (x86-64 `call h; mov edi,eax; jmp g`), states no such callee, so a
statement that could not pass a result on does not retype the rest of the
function or cost a nested drive.
arm64e `_tail_auth` is `bl _helper; ...; b _helper2`, which is
`return _helper2(_helper(a0))`: stating only `_helper2` gave the function
`_helper2`'s return value, and `_tail_auth` printed `int _tail_auth(unsigned int
a0) { _helper(a0); return _helper2(); }`, a return value computed from no
argument. With `_helper` stated as well, `passthrough` passes `_helper`'s result
to `_helper2` (*A result handed to the next call*, below), and `_helper`'s
stated `int` parameter types `a0`.

A call whose result a RETURN hands back is not always a tail jump. A forwarder
that passes a stack argument keeps its frame across the call (clang -O2
`getopt_long` is `push %rax; push $0; push $0; call internal; add $0x10,%rsp;
pop %rcx; ret`), so nothing stated `internal` and the function printed `void
getopt_long(...) { internal(a0,a1,a2,a3,a4,0,0); }` while `decompile-all`
printed `return internal(...)`. With `passthrough` on, the bootstrap also
recovers, within the same four, the direct callee of each CALL that produces a
RETURN's value with nothing between them touching the convention's first
general output register (`returned_calls`; gcc's `pop %rdx` after the call
touches only the pair's high half). It keeps only that callee's output
(`Architecture::kuna_returned_outputs`, read through
`Funcdata::kuna_stated_output` by the passthrough return claim, *The tail
call's result* below), not its inputs or types, so the call site recovers its
arguments exactly as before. A raw Thumb image skips these callees: there a
caller that reads the return register decides whether a wrapper returns
(`with_caller_return_types`), which bounds each callee by its declared extent
and declines one whose directives cannot be replayed alone. A whole
`decompile-all` of a raw image takes the callee-first order instead, where each
callee's `protoorder` statement carries its output. A callee recovered `void`, one that returns a value
on some paths only and one that ends in a call that does not return state no
output, and the function stays `void`. So does an x86 function whose call is
followed by gcc's `-O0` end of a `void` function (`void_call_end`: `call f;
nop; leave; ret`, or `pop %rbp` for `leave`), in either mode: gcc emits that
`nop` after the last call of a function that returns nothing, and `return
f();` ends `call f; leave; ret`. A `void` function whose last act calls a
value-returning callee gains that value, as it already did in `decompile-all`.
Over the decbench x86-64 programs at O0, O2 and O2-noinline, the 32-bit ARM
firmware and two AArch64 programs (81,738 functions decompiled one at a time),
1,009 functions DWARF declares returning a value gained it and 120 declared
`void` did, every one as `decompile-all` prints it. Such a function also prints
its call the way `decompile-all` does: an argument read from memory, or the
result of an inner call, is assigned to a local before the `return`
(`v1 = sub_401190(0); return sub_4011b0(v1);`).

A `decompile-all` that selects part of the binary (`--addr`, `--functions`,
`--limit` and the triage filters) and `kuna decompile --json` have no
callee-first order behind them either: `callee_first_decision` takes that order
only for a whole-program run, and only a callee inside the batch can state
anything. Their batch drive ran without this bootstrap, so a tail call to a
callee with no declaration lost every argument it forwards: for an AArch64
forwarder `ldr x8,[x3]; cbz x8,L; b target` the selected function printed
`target(); // tail-call` while `kuna decompile` printed
`target(a0,a1,a2,a3,a4); // tail-call`. Such a batch now runs the same
bootstrap for each of its functions (`Architecture::kuna_tail_callee_batch`,
set around the loop by `decompile_selected`, and around a selection's export by
`decompile_project.rs (decompile_project)`), under the same two bounds, and a
callee stated for one function of the batch is not decompiled again for the
next. A whole-program run, callee-first or not, does not run it. Over the first
3000 functions of git 2.54 (x86-64, `decompile-all --limit 3000`) the bootstrap
changes 133 of the 703 tail-call lines and costs 2.8% more user-mode
instructions; with no instruction bound it costs 5.0% and changes one line more.

### (kuna) `passthrough` — the register a function forwards to a callee that reads it

(kuna) `passthrough` (default `bodies`: on except the declared-import result,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_passthrough.rs`) reads the
statement `protoorder` makes in the one direction `types` never takes: it lets a
callee's recovered parameter list add an argument at a call site, and so a
parameter to the function making the call.

**The gap.** A call's argument trials exist only for storage heritage visits
(§4.2, *Trials are populated by heritage*), and heritage visits a range only when
some op of the function reads or writes it. A function that hands its own
incoming register straight to a callee names that register nowhere: gzip -O2
`gzip_base_name` is `endbr64; jmp last_component`, the call gets no `rdi` trial,
and kuna printed `void sub_d290(void) { sub_dfd0(); }` while printing the callee
in the same output as `char *sub_dfd0(char *a0)`. coreutils df `dir_name`
(`call mdir_name; test %rax,%rax; ...`) is the same shape without the tail call.
Where the register *is* heritaged — the function also reads it — upstream's
`AncestorRealistic::execute` refuses a trial whose Varnode is the function's own
input outright, because it expects to see a value moved into the register.

**The evidence.** Only the callee can say it wanted the register. A register `R`
at a direct, unlocked, non-variadic CALL is an argument when all of these hold:

- the callee's recovered prototype (`RecoveredTypes`, stated by `protoorder` for a
  callee decompiled first) has a parameter starting at `R`;
- that list is one `lock` would accept as an **arity claim**, or every register
  it names in `R`'s register file is one the callee's body takes (*What a body
  takes*, below; *Arguments bind by position* says what a file is)
  (`RecoveredTypes::arity_sound`, computed only while the option is on): every
  parameter is in a register, the callee's body does not read the register its
  next parameter would arrive in (a variadic's register-save prologue does,
  however much of it recovery kept — gnulib `rpl_fcntl(int,int,...)` recovers
  three parameters and saves three more registers), the list does not end on the
  last argument register, and the model would put those types where recovery
  found them. The next-slot read is asked without the register-zeroing idiom:
  `xor %esi,%esi` writes a constant;
- the callee's body reads `R` before writing it on some path, for a value that
  reaches something (`calleedeadarg`'s `proves_input`), or hands it on to
  something that does (*What a body takes*, below), so the parameter is not an
  artifact of the callee's own recovery. A callee that forwards by a call rather
  than a jump (`sub $8,%rsp; call narrow; add $8,%rsp; ret`, or a tail call the
  spec models as a call) reads nothing before that CALL, where the walk ends, so
  the read is also looked for in the target: `reads_through_calls` adds to the
  callee's reads what each direct call's target takes, for the register bytes
  nothing on the callee's path wrote before that call, following direct calls up
  to three deep. A target takes a read only where its own statement would pass
  this list's callee-side tests: an arity-sound list with a parameter the read
  overlaps, not as a variadic tail. Without that, a forwarder whose target calls
  a variadic function on an error path inherits the register-save prologue's
  8-byte reads of every argument register: dash's `or(int,union yystype *,int,
  int)` calls `and`, whose `binop` calls `sh_error(const char *,...)`, and
  `or`'s fourth parameter came out `unsigned long` with `(unsigned int)` casts at
  its uses. A read overlapping a byte written first is dropped whole, and so is
  one overlapping a byte the callee reads itself: that register is already
  proven an input, and a deeper read could only change how wide it is taken.
  openssh `channel_by_id` pushes all of `rsi` for a variadic `%d`, and without
  this `channel_send_open(ssh, int id)` and every other caller of
  `channel_lookup`, which reads `esi` itself, took a 64-bit `id`. A target the
  walk cannot fully cover, or an indirect call, adds nothing; a target that
  stated nothing adds the run of argument registers its own body takes (*A
  callee that stated nothing*, below). Only this check reads the widened set; `calleedeadarg`,
  `calleearitybody` and the arity claim above see the plain walk. The probes are
  cached for the run; the fold reads statements, which accumulate as the run
  goes, so it is memoized for one caller at a time, and a call cycle ends when
  the depth runs out. Over 266 stripped x86-64 -O2 binaries of 25 projects
  (92,275 functions) this gives 111 functions 179 parameters, every one with a
  DWARF twin confirmed (110; one has none), and 163 calls arguments their
  callee's DWARF prototype takes; nothing loses an argument. Parameter widths
  move toward DWARF's in 28 places and away in 2: gnulib `mkstemp_len` and
  `mkdtemp_len` hand their `size_t suff_len` to `gen_tempname_len`'s `int
  suffixlen`, and the argument is the `int` the callee reads;
- the caller did not set the call up as variadic. A register that carries no
  argument but the return value, written and not read again between the call and
  the call or block start before it, is SysV's vector-register count (`xor
  %eax,%eax`), and a variadic callee may state an optional tail register it saves
  (gnulib `open_safer(char const *,int,...)` saves only `rdx`). The count is an
  integer, so only a register of a general output entry is taken for it
  (`kuna_passthrough.rs (vector_count_register)`): an AArch64 `fmov d0,#9.0`
  also zeroes the rest of the SVE register `z0` eight bytes at a time, and the
  last of those writes, a piece of a float return register no parameter holds,
  read as the count, so every call after a `double` the caller loads was taken
  to be variadic and passed nothing it forwards (an x87 `fadd` that leaves
  `ST0` for the call did the same on 32-bit x86). Nor is a piece of an
  argument register the count: where a call's trial reads all of AArch64 `x0`
  and the tail claim the `w0` inside it, heritage joins the halves with a
  `PIECE` that reads the upper four bytes, and the function was taken to test
  the count (`fwdwidth_a64`'s `keep`, which then passed `setk(v * 2.0)`
  without the `base` it hands on);
- the calling function is not variadic itself: its entry block does not read that
  return-only register before writing it or calling anything (`test %al,%al`). Its
  own recovery would read every register its prologue saves, and one argument
  supplied here is enough to tip the saved tail into its list. A read that only
  stores the register, directly or through the temporary an instruction copies
  it to, is no such read: clang's `push %rax` (`tmp = RAX; RSP -= 8; *RSP =
  tmp`) reserves an aligned stack slot, and counting it left every clang
  function that opens with one, Rust `cons` among them, without its forwards.
  A zeroing idiom (`xor %eax,%eax`) still counts here, unlike for the
  callee-read rule: a wrapper that zeroes `eax` for its own variadic call
  (gnulib `dup_safer`, `return fcntl(fd, F_DUPFD, 3)`) would otherwise state
  its `fd` as a variadic tail, which the vararg-tail rule below reads every
  argument of such a call as, and every caller would drop it;
- the callee's read of `R` is for something other than a **variadic tail**
  (`kuna_varargtail.rs`). A stated parameter whose value, through
  value-preserving operations (copies, phis, width changes, a mask by a
  constant), only ever reaches an argument slot of a variadic call — one the
  callee set up as variadic, or a declared `...` prototype past its named
  parameters — is recorded on the statement and never claimed: the ABI lets a
  caller leave that register unset, so the callee's read of it says nothing
  about what its callers put there. openssh `xcalloc(size_t,size_t)` is
  recovered with a third parameter because the call to the variadic `sshfatal`
  is set up with `push %rdx; …; xor %eax,%eax`, and that push is gcc's
  stack-alignment filler; gnulib `open_safer` reads `rdx` only to pass it to
  `open`'s `mode`. A float register is never such a parameter: a caller passes
  a float in a variadic tail only where it states so (SysV counts the vector
  registers it fills in `al`), and no compiler pads a variadic call with one.
  jansson `jsonp_dtostr(buf,size,value,prec)` hands `value` to
  `snprintf(buf,size,"%.17g",value)` with `mov $1,%eax`, and taking that `xmm0`
  for a tail value bound the buffer to the `double` at every call;
- where the function touches the register nowhere, so that this pass has to
  claim it into existence (*The claim*, below), the claim does not fill a
  **hole** (`no_hole_before`). Parameters are positional: a claim at the third
  stated register gives the function three parameters. Every earlier stated register must be one the function could be
  carrying — claimed here too, or one its own entry walk (the same
  `calleedeadarg` probe, asked of this function's entry) does not prove it
  WRITES before reading. Otherwise the register becomes a parameter nothing
  sets: the `protoorder` fixture's `overrec` sets `rsi` to 16 and forwards
  `rdx`, and rendered `void overrec(unsigned long *a0,unsigned long a1,long a2)`
  with `a1` in no statement, against the call site `overrec(v1)`. The function's
  own list is positional within one register file, so only the earlier stated
  registers of the claimed register's file count: a `double` the function loads
  into `xmm0` for the call is no hole in front of the `edi` it hands on
  (`halve(a, 9.0)`);
- the value at the call is the function's own input Varnode for exactly the
  trial's storage, or that input put back together from the pieces heritage
  split it into around a narrower read of the same register (`reassembled`,
  through copies, `PIECE`s and low `SUBPIECE`s of inputs). An AArch64 wrapper
  `b geti` to `int geti(int *a0,int a1,int a2)` reads the callee's `w0` at its
  RETURN beside the incoming `x0` it forwards; heritage splits `x0` into `w0`
  and its high word, the call's argument is their `PIECE`, and kuna printed
  `int wi(void) { return geti(); }`. A callee returning a full `x0` (a `long`)
  left the register whole and was forwarded already. The value may also reach
  the call past earlier calls that leave the register alone
  (`forwarded_own_input`): through copies, phis and the non-creating INDIRECTs
  of those calls, every source must be that one input Varnode. gcc keeps an
  argument in `rdi` across a call to a function it knows does not write it
  (bzip2 `generateMTFValues` calling `add_pair_to_block(s)` in a loop); inside
  a loop heritage joins the incoming `rdi` with the `rdi` carried back past the
  call. `AncestorRealistic` reads that INDIRECT as a register killed by a call
  and marks the trial definitely not used, which frees its data flow before this
  rule sees it, so `check_input_trial_use` scores such a trial inactive, as it
  scores the plain input, when the callee's statement has a parameter there.
  The call printed `add_pair()` while `add_pair(S *)` was recovered in the same
  run (fixture `passthrough_loopfwd_x86_64`). Each INDIRECT on the way must
  guard a direct call, not a PLT stub, whose decoded callee body is proven never
  to write the register (`call_leaves_alone`, the callee-write probe
  `calleepreserves` reads). The convention lets any other call clobber an
  argument register, and the cspec gives that clobber an unknown effect, so the
  non-creating INDIRECT says nothing about whether the value survived. Without
  the proof, AArch64 C code gained parameters nobody passes: dash `killcmd`
  became `killcmd(int, void *, unsigned long a2)` forwarding `x2` past `kill`
  and `strerror` to `sh_warnx`, whose `va_start` save reads `x2` (fixture
  `passthrough_clobbered_aarch64`). The register the call reads may also be a
  part of a wider value, followed by its bytes through a `SUBPIECE` and the half
  of a `PIECE` that holds them: x86-64 `movapd %xmm0,%xmm7` at entry and
  `movapd %xmm7,%xmm0` before the call copy the incoming `double` as the low
  halves of whole `xmm` registers, which heritage joins with a `PIECE` because
  `pxor %xmm0,%xmm0` reads all of `xmm0`. libtiff `DoubleToRational`'s first
  call printed `ToRationalEuclideanGCD()` with its four integer arguments
  refused; it passes `a0` now (fixture `callargs_vecpiece_x86_64`). An
  INDIRECT on the way is asked of the register it carries, which a copy may
  have changed.

  A float argument slot the callee's statement names and its body reads is the
  call's argument when the register holds a realistic value there, whatever
  else the value does (`kuna_passthrough.rs (stated_taken)`). Trial
  scoring takes such a register only where the call is the value's one use,
  and a float slot is its own resource section, so an inactive float trial is
  never brought in by the integer arguments after it, which the stated list
  then binds to the slot in front of them. jansson `pack` loads a `double`
  into `rbp`, calls `json_real`, then `movq %rbp,%xmm0` for
  `json_real_set(json, value)`; that callee leaves `xmm0` alone, so the value
  merges on past the call, and `json_real_set()` refused the `json_t *`
  (fixture `callargs_floatpast_x86_64`). The callee reads the register at its
  entry, so what the register holds there is its argument: gcc's IPA-RA sets
  `d0` for `i_mixed(g_buf, 1, 1.0, 2)` before two calls it knows leave it
  alone, and the call passes the `d0` it reaches with as an unknown, its other
  three arguments in their own slots. It is no argument where the list is no
  arity claim and the register may hold only what an earlier call left in it, on
  some path (`left_by_call`): mujs armhf `jsY_next(J)` is recovered with a
  `double` in front of `J` that no caller passes. A float register past the
  first of a struct an earlier call returns is that call's result, not what it
  left: where the callee reads two or more vector registers in a row that the
  body of the call in front of it all wrote, each is passed as an unknown the
  call returned (`returned_member`), and clang AArch64's `create(b, id, def,
  type)`, `make(b, id, get(b), def, type)` in the source, prints four floats and
  its four integers (fixture `callargs_structfloats_aarch64`). A general register of an arity
  claim that the body reads is taken the same way (`read_general`), as wide as
  the callee states it: sqlite's `sqlite3ExprListDup(db, p, 0)` passes a zero it
  also stores, and cephes's `ldexp(x, -e)` on Windows x64 four bytes of `rdx`. For a
  constant it is enough that the finished callee uses the register, since the
  entry walk counts no store as a read and `sqlite3ExprListDup` only stores `r2`
  in its frame there.

The variadic-call test itself reads the writing instruction's own ops as its own:
`xor %eax,%eax` reads the register it zeroes, as its operand and again in `ZF =
(EAX == 0)`, so counting every read as a competing one made the test answer `no`
for the idiom gcc actually emits (0 calls recognized over ssh-keygen). A read at
the same instruction address as the write is that instruction's. Both tests
also step over an injected no-op (`kuna_passthrough.rs (is_injected_noop)`):
MIPS lowers the mode switch of every `jr` and `jalr` to `v0 = v0`, which reads
and writes the return-only register and made both tests answer `yes`. A MIPS
function whose entry block jumped or called before writing `v0` counted as
variadic, and so did its call, and passthrough gave it nothing. `c_add(u64,
u64)`, which only forwards `a0`..`a3` to a `jalr`, printed `void c_add(void)`,
and zlib `adler32`'s `jr $t9` tail call printed no arguments. ARM's `r0 = r0`
is no return-only register, so nothing else moves.

The argument is as wide as the callee's body reads it — the narrowest of the
trial, the stated parameter and the widest body read starting at `R` — so a
parameter recovered as `rdi` but read as `edi` is passed, and becomes the
caller's parameter, as an `int`, through a truncating `SUBPIECE`.

**Go stack-growth spills.** On AMD64 Go ABIInternal, a stack-growth arm can
mention a forwarded register only to spill and restore it. The initial
passthrough claim sees those mentions, but removing the arm before heritage
would leave the register with no reader and therefore no call trial. When
`gomorestack` successfully removes this arm and exactly one call remains, P4
offers the ordinary input claim again before heritage. A removed input use can
leave an unreferenced Varnode in the bank, so only nodes with a definition or
remaining readers count as touches for this retry. It requires the existing
callee statement and first-call checks, a full-width general-purpose register
and an unlocked ABIInternal caller and callee. Existing claims and live
register touches are kept. The retry adds argument trials only.

**What a body takes.** The entry walk ends at the first CALL and gives up on a
body too large for its bound, so on its own it answered "not read" for most of
what a forwarder hands on: grep -O2 `bmexec` printed `bmexec_trans()` for
`bmexec_trans(a0,a1,a2)`, and bash `xtrace_set` printed `sh_validfd()`, whose
only read of `fd` is the `fcntl` call the walk stops at -- about 2,900 functions
over the decbench corpus drop a forwarded argument their callee's DWARF
prototype takes. `decompiler/crates/kuna-decomp/src/p4_calls/kuna_entryreads.rs`
records, once per decompile right after the first heritage, which incoming
registers the body takes, from their input Varnodes' readers. A register is
*read* when some op computes with it for a result that reaches something,
followed through copies, phis and low `SUBPIECE`s; as wide as the low bytes that
result needs (`lea 0x19(%rdx),%ecx` feeding a byte store reads four bytes, the
32-bit result, not `rdx`); and not as a call's argument, across a call's side
effect (an `INDIRECT`), as a value stored into the function's own frame (a
register-save prologue, an alignment push: an address the incoming stack pointer
gives, moved by constants), as the preserved high part of a partial write
(`PIECE`), or in an op whose result does not depend on it (`xor %esi,%esi`, `sbb
%ecx,%ecx`'s compares, `and $0`, `or $-1`, matched through the separate pieces
heritage gives two reads of one register). A store anywhere else consumes the
value: libtiff `TIFFWriteDirectoryTagData` uses its `datatype` only by storing
it into `dir[m].tdir_type`, and with that store left out its statement named a
register its body did not take, so `TIFFWriteDirectoryTagLongLong8Array`'s call
passed none of its eight arguments (`kuna_entryreads.rs (in_own_frame)`). A register handed untouched to a named parameter
of a declared prototype (an import's library signature) is taken there; one
handed untouched to a direct call is taken if that callee takes it. With each
callee's types `protoorder` states what the body reads and the part it reads
only by handing it on -- to a declared parameter, or to a callee that takes it,
including the forwards `passthrough` added to the function's finished argument
lists -- so the hand-off is followed through any number of wrappers at the cost
of one lookup per forwarded register.

Only a general-purpose argument register, or one the callee's statement types
as a float, is answered this way; any other floating-point register keeps the
arity-claim rule above. A callee that only moves its `float` in `xmm0`
(`xorps` with a sign mask) is recovered with an integer parameter, and a
forward of that register made gcc -O2's `jmp negf` wrapper a `void` function
taking an `unsigned int` instead of returning `negf()`'s bits; Cortex-M
`invSqrt` and `biquadFilterUpdate` hand on an `s0` their callee types as
`float`.

The read test is asked of the best evidence the caller holds. A **complete**
entry walk decides, because it follows constant branches (betaflight's
`microsISR` reads `r0` only past a `movs r1,#1; cbnz r1` that always branches,
and its callers would otherwise all gain the argument), with the statement's
hand-offs added for what it cannot see past a call. An arity-sound list asks the
walk's `proves_input` as before; any other list must have every register it names
in `R`'s register file taken by the body, read on its low byte other than by a
store or an alignment push -- a list with a register the body never takes in the
middle (`microsISR`'s recovered `r1`) or at the end is not evidence. A register of
another file is not asked: Debian 12 armhf libasan's
`__interceptor_modf.part.0` hands the `d0` it is recovered with to an indirect
call, or saves it around one, so its entry walk sees no read, and that says
nothing about the `r0` the convention fills apart from it; and glibc MIPS
o32 libm's `lgamma_r` hands its leading `$f12` to `__lgamma_r_finite`,
whose recovered list also names the `a0` and `a1` the double consumes, which
its body never reads. Where the walk is
incomplete, the first-heritage record answers. A function **calling itself**
asks its own record and its own entry walk; there is no statement yet, and the
registers its call can take are the model's argument registers up to the
first its body does not take. grep -O2 `treenext` recurses with its second
parameter untouched in `rsi` and printed `treenext(*v4)` beside
`treenext(v4[1],a1)`. The argument is as wide as the narrower of the walk's
read and the record's.

The record is taken only while `passthrough` is on, so `--option passthrough
off` leaves every list as before; a single-function `kuna decompile` states no
callee, and reads the callee's body instead (*A callee that stated nothing*,
below). Over fourteen binaries (x86-64 gcc -O2 and -O0, clang,
Cortex-M firmware, an ARM library) this adds 222 call arguments; of the 167
whose callee has a DWARF prototype, 156 match it in count and the other 11 are
register-level arguments DWARF does not count (a hidden struct-return pointer,
a 64-bit integer in two registers, libgcc's assembly soft-float compares with
no DWARF parameters). Call sites passing fewer arguments than the callee's
DWARF prototype fall from 251 to 130, and no function loses an argument or
gains an uninitialised local. A hole is still declined (`no_hole_before`), and
two functions calling each other state nothing for the one decompiled first.

**A statement that names a core register its body does not take.** Under the
rule above, such a list gives no core register at all when it is no arity
claim. The callee is then read as one that stated nothing for its core
registers (`refuses_core_registers`): its body run (below) is the list, and
a register of another file is still asked of the statement. A register the
statement's body only feeds to a variadic tail (`vararg_tail`) is refused
before the body is asked. ChibiOS -O2
`chCondWaitTimeoutS(cp, timeout)` saves `r3` as an alignment pad, which its
call to `chSchGoSleepTimeoutS` reads as a fifth, stack argument, so it is
recovered with four parameters, the whole Cortex-M register file, of which
its body reads two. Its wrapper `chCondWaitTimeout` (`chSysLock();
chCondWaitTimeoutS(cp, timeout); chSysUnlock();`) forwards `r0` and `r1`
untouched. In a callee-first `decompile-all` it printed `void
sub_80021b4(void)` and `sub_8002168();`, and `--option protoorder off`
printed both arguments. Over 96 debug-stripped Cortex-M firmware binaries
(decbench O0, O2 and O2-noinline: betaflight, cleanflight, ChibiOS,
crazyflie, FreeRTOS, libopencm3, NuttX, RIOT), 527 functions change:
- 61 functions reach the parameter count of their DWARF prototype, and 133 call
  sites reach the argument count of their callee's.
- 3 functions and 42 call sites move closer without reaching it.
- No function or call site moves away from DWARF.

Over 167 x86-64 and x86 binaries one function changes: iproute2 -O2-noinline
`bpf_program_load` takes its six DWARF parameters. Over ARM u-boot O2 and
O2-noinline, 33 functions change, and none moves away from DWARF.

**A callee that stated nothing.** Without a statement -- a single-function
decompile, a stage test, a callee `protoorder` did not reach -- the callee's
own body stands in for it, on the evidence `calleearitybody` reads. Its list is
the leading run of the call model's general-purpose argument registers whose
low byte the complete entry walk reads for a value that reaches something
(`reads_low_byte`, a store and an alignment push left out), or, for a register
the body leaves untouched before a direct call, one that call's target takes:
`reads_through_calls` is taken for an unstated callee too, and an unstated
target's take is the same run of the default model's registers read off its
own body. A register the body only spills with a single ARM or AArch64
store, in a multi-register store on ARM, or in an AArch64 `stp` pair at an
address the instruction computes from the stack pointer, ends the run (a
pair filling a record, `stp w2, w3, [x0, #4]`, is a read). An AArch64
variadic register save stores in pairs, gcc's as `stp x1,x2,[sp,#0x178]` ..
`stp x5,x6` then `str x7`: counted as reads, its pairs made a run of
`x0`..`x6`, one short of the full file, and a single-function decompile of
a gcc sqlite3 shell's `tryToCloneData(p, newDb, zTable)` printed seven
parameters and `sqlite3_mprintf("SELECT * FROM \"%w\"",a2,a2,a3,a4,a5,a6)`.
A pair ends only this run (`only_paired`): every other reader of the entry
walk still counts it as a read, since a pair before a call can be a spill
the walk never sees reloaded (sqlite3 `windowCodeRangeTest` saves its fifth
and sixth arguments with `stp w5, w4, [sp, #0x60]`, and `calleereadarg`
still passes its sixth). A run that reaches the model's last
general-purpose argument register is no list at all, the `RegisterFileFull`
decline a stated list gets: gcc's x86-64 variadic register-save prologue
(`mov %rsi,0x28(%rsp)` .. `mov %r9,0x48(%rsp)`) and clang's AArch64 one,
which stores at the frame pointer (`stp x1,x2,[x29,#-120]` .. `stur
x7,[x29,#-72]`), read every register after the named ones, and so does,
through the call, every function that reaches such a callee on an error
path: without the decline gcc -O2's `int g(long x) { return f(x) + 3; }`,
whose `f` calls a variadic `err` when `x > 5`, printed `f(a0,a1,a2,a3,a4,a5)`, and a single-function
decompile of x86-64 and AArch64 dash gave `stalloc`, `growstackblock` and
`setstackmark` six or eight arguments. The decline is lifted at one call: where
the caller stores a value into the callee's first stack-argument slot between
the call and the call or block start before it (`stores_first_stack_arg`, asked
once, of the raw p-code before the first heritage: `push $0`, or clang's `mov
$0,(%rsp)` after an aligning `push %rax`, with the stack pointer's constant
moves followed back and the call instruction's own return-address push
skipped). The convention passes an argument on the stack only past a full
register file, so there the whole run is the list. A store of a register
(`mov %rbx,(%rsp)`) is no such argument. Before heritage a temporary is not
yet linked to the op that wrote it, so on x86 a store through an address
computed into one (`mov $0,0x8(%rsp)`) is not seen. A `push`
counts unless it is a prologue's push of a register that is no argument
register of the callee's model (`prologue_push`: the instruction COPYs the
register into the temporary it stores, and nothing back to the function's
entry writes it or calls; the start of an entry block nothing jumps back into
counts as the entry, since an `endbr64` lifts to no p-code): gcc's `push %rbx`
and clang's aligning `push %rax`
just before a call save or pad. Counted, they gave a glibc-`syscall()`-style
body that reads every argument register `sys1(0x27,a1,a2,a3,a4,a5)` from
`long pid_plus(long x) { return sys1(39) + x; }` and six parameters to the
caller. A pushed argument register is an argument: gcc passes a forwarded
parameter on the stack that way (tar's `_getopt_long_r` is `push $0; push
%r9; xor %r9d,%r9d; call`), as is a register the function computed. clang -O2's
`getopt_long(argc,argv,opts,longopts,index)`, which forwards five registers to
a seven-parameter `internal` and passes `0, 0` in `r9d` and `[rsp]`, printed
`internal();`. The decline is lifted the same way one call further in, at a
call the callee's body makes: the entry walk follows the stack pointer from
the callee's entry and records each store it can place against it, through
the stack pointer or a temporary computed from it
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleedeadarg/stackargs.rs
(Stored)`), and at a direct call whose first stack-argument slot of the
default model the path stored into, the target's run stands whole for the
reads `reads_through_calls` takes from it. The store is told apart on the
terms above: a register stored as it stands is a spill, whether the store
names the register or the temporary a 64-bit move copies it into, so of a
register's value only a push passes an argument; a pushed register the
path never wrote that is no argument register of the model is a save or an
alignment pad, and a format call the resolver says reads no stack argument
has none. gcc -O2's tar
`rpl_getopt_long` is `sub $0x10,%rsp; xor %r9d,%r9d; push $0; call
rpl_getopt_internal`, and `rpl_getopt_internal` reads none of the argument
registers before it pushes its own stack argument and `&getopt_data` and
calls `_getopt_internal_r`, whose body reads all six; that run was no list,
so the forwarder took nothing through its call and a single-function
decompile printed `return rpl_getopt_internal();`, while `decompile-all`,
which states the callees first, printed all seven arguments. A forwarder
whose pushed `%rbx` sits in that slot (`pid_plus` above, called through
`twice_pid`) still takes only its own `rdi`, and so does one that stores
clang's stack canary there (`push %rax; mov %fs:0x28,%rax; mov %rax,(%rsp)`
before the call): were the canary a stack argument, the forwarder's run would
be the whole register file, which its caller declines, and `twice_cnt` would
call `cnt_plus()`.

ARM, AArch64, PowerPC and RISC-V have no push to pass an argument with: their
compilers store every stack argument from a register, so on those targets
(`stores_registers_as_arguments`) a register the caller wrote since the last
call, branch or block start is an argument in that slot (`written_before`),
and the address a store goes through is followed back through the temporaries
its own instruction computes (`stack_offset`: ARM's `str r4,[sp]` adds 0 to
`sp` in a temporary, `strd r4,r4,[sp,#4]` copies the sum once more). The
entry walk counts a register the path wrote the same way. gcc -O2's Thumb
`getopt_long` is `ldr r4,[sp,#24]; str r4,[sp]; movs r4,#0; strd
r4,r4,[sp,#4]; bl internal`, and `internal` stores four registers into
`internal_r`'s stack arguments before its `bl`; a single-function decompile
printed `internal();` and `internal_r() + 1`, and `decompile-all`, whose
forwarded registers then needed the caller's own store in the slot to keep a
stack argument, printed four of the seven arguments. Both now print all of
them, and `getopt_long` returns `internal`'s result (*returned callees*, in the
bootstrap above), as do AArch64, PowerPC and ARM-mode builds of a
nine-argument chain. A
register the caller did not write since the last call (an incoming value
saved in the slot) is still no argument, and neither is any register stored
for a callee that declines the convention's last argument register, by a
`protoorder` statement that names only other registers or a complete body
decode that never takes it (`takes_short_of_stack`): a stack argument is
passed only past a full register file, so the slot is then the caller's own
local. PowerPC gcc zeroes a struct
at `8(r1)` through `r10` before zstd's seven-argument
`ZDICT_addEntropyTablesFromBuffer_advanced` call (`li r10,0; stw r10,8(r1)`),
which otherwise read as an eighth register and three stack arguments. The entry walk also passes the mode
switch a Thumb `bl` makes before a CALL it hands a stack argument (a user op
with no output, no trap, and a direct CALL after it in its own instruction),
where it used to end the path and lose the call. MIPS stays on the x86 terms: o32 code saves
the global pointer it computed into the first stack-argument slot around each
call (`sw gp,16(sp)`), which a written register would count.

A body the walk cannot finish --
an import, a thunk, a body past the budget -- states nothing, as before. The argument is as wide as the body reads
it on a little-endian register file; on a big-endian one it is the whole
register. All of the evidence above applies unchanged, with two additions,
because the run is bounded only by what the walk saw. The finished list must
reach the end of the run: a caller that loads one of its registers itself
(`mov $1,%ecx` between forwarded `rdx` and `r8`) is passing more than it
forwards, and a list cut in front of it is no better than none. And where the
walk does not prove the register after the run dead (it was cut at a nested
call), a caller that loads it with a constant, or with a value used for
nothing but the call, may be passing a further argument, so the call is left
as it was -- the terms `calleearitycut` and `calleearityscratch` bound a
body-read run on. `twice(a, b) { return ins16(a, b) * 2; }` on ARM is `push
{r11,lr}; bl ins16`, and kuna printed `twice(void) { v1 = sub_400020(); ... }`;
gcc -O2's x86-64 `returns_word` passes `edi` to `whole` the same way, a PowerPC
caller forwards `r3`..`r6` to `add64`, and a PowerPC `c_pass` hands them to a
`pass` that hands them to `add64`. A MIPS caller forwarding `a0`..`a3` fills
the o32 register file and is left as it was, as are an ARM caller forwarding
`r0`..`r3` and the `__sread`/`__sseek` newlib wrappers that do.

**The rule only adds.** Every other rule decides a call's argument list first,
exactly as with the option off, and `passthrough` extends the result. That order
is the design, not a detail: the list upstream scoring settles on is often
finished by a later rule — a call left empty because `onlyOpUse` rejected a
value that also feeds a sibling call is filled by `calleearityfwd` from that
sibling — and an argument supplied during scoring makes the list non-empty and
turns that rescue off. tar `sysinttostr` (`mov %rcx,%rsi; cmp %rdx,%rdi; ja;
jmp umaxtostr; jmp imaxtostr`) lost `buf` at its first tail call that way, and
the gnulib `xpalloc` copies lost `xrealloc`'s size. So the scoring of every
heritaged register is upstream's (the function's own input at a call slot is
*inactive*: a candidate for `forceInactiveChain` to fill a hole before a later
argument, never an argument on its own), and the pass acts twice outside it:

- `build_input_from_trials` first asks the pass which unused register trials
  stand on the function's own input Varnode for exactly the trial's storage and
  satisfy the evidence, and keeps those Varnodes;
- at the end of `ActionActiveParam::apply`, after `calleearityfwd`,
  `calleearitylive` and `calleearitybody`, each such call's final list is bound
  to its callee's stated list by position (*Arguments bind by position*,
  below): the stated registers in the stated order, each the call's own
  argument or one the function forwards, up to the first that is neither. A
  list holding a stack argument is left alone.

**Arguments bind by position.** An argument binds to the parameter at its
position in the call's list: in the C, in a unit's declaration of the callee and
in the facts' argument index alike (`kuna_passthrough.rs (positional_plan)`).
AAPCS-VFP, AAPCS64 and SysV x86-64 allocate float and core argument registers
apart, but the list prints the float registers first, so a call that loses a
float the callee states moves every core argument into a float slot, and one
that keeps a float the callee does not state moves them the other way. A
wrapper that hands its own `double` on in `xmm0` and loads an `int` into `edi`
(`double call_scale(double x) { return scale(x, 7) + 1.0; }`) printed
`scale(7)` against `double scale(double a0,int a1)`, the `7` bound to the
`double`; `int call_mix(int a) { return mix(a, 2.5) + 1; }` printed
`mix(dat_2f8)` against `int mix(int a0)`, whose `double` goes unread to an
import, the `2.5` bound to the `int`. So a forwarded register goes where the
stated list has it, in front of the call's own arguments too, and a stated
register the call neither passes nor forwards ends the list: an argument past
it would bind to the parameter in front of its own. Of the call's own
arguments the stated list does not name, one the model's fill order puts after
every argument kept, once the whole stated list is kept, follows it, and then
the others the callee may read, which its definition prints no parameter for. One
the callee never reads, and every argument past the end of the kept run, is
refused, except that one past the whole stated list the callee's entry walk
proves it never reads is dropped, with the same warning, where the register only happens to hold a value
(`kuna_passthrough.rs (leftover_register)`): something past the call reads it
(gcc's IPA-RA sets `rdi` and `esi` for the next call before calling
`fscale(float)`, which leaves them alone), it is the second result of an
instruction run for its first (`idiv` leaves a remainder in `edx` beside the
quotient a caller passes), or the function neither writes nor reads it and hands
it to no callee that reads it, so passing it on would give the function a
parameter too. Any other value is the caller's argument as far as
the caller shows, and the call keeps it: bash's `hash_remove(name, functions,
0)` ignores its flags, and u-boot's `ubifs_debugging_init(c)` its `c` (fixture
`callargs_unreadarg_x86_64`). A path may also hand the register unwritten to a direct call: it is
dropped there only where the walk continued through that call's target, and
every target it reaches in turn, shows no read of it (the forward summary
`argclobber` reads, `ForwardTransfer::transfer_free`, in which a recursive
component, an import, an indirect transfer or a body the run did not decompile
is a hole), and the callee's own statement neither names, reads nor hands it
on. musl's `__copy_tls` reaches `memcpy` with the syscall number its caller
left in `x8`, and its `vsnprintf` reaches `vfprintf` with a `va_list` word
there; neither takes it (`kuna_passthrough.rs (callee_never_reads)`). The
hidden-return veto takes the same proof. Only the body that runs proves
anything: a shared library's function exported with default visibility is the
body a call through the dynamic linker reaches only until another object
interposes the symbol, so nothing is dropped at a call built past its PLT stub
or at such a callee reached through its GOT slot (`-fno-plt`'s `call
*f@GOTPCREL(%rip)`, AArch64's `adrp; ldr; blr`), and the argument is kept
(`kuna_passthrough.rs (interposable)`, `LoadImage::is_interposable_function`;
`FuncCallSpecs::through_slot` marks a call the decompile turned direct from an
indirect transfer: a destination override, an import slot, a computed jump's
one table destination).
A protected or hidden function, and an executable's own, binds where it is
defined, and a direct branch runs the body it names: a linker branches
straight to a symbol another object can interpose only through a PLT entry,
so a direct call to the definition (`-Bsymbolic-functions`, as Ubuntu links
libjansson, or gcc's `-fno-semantic-interposition` alias) still drops (fixtures
`callargs_unreadarg_x86_64`, whose `rem` keeps the remainder where it is linked to call `half`
through its PLT stub, and `callargs_interpose_<arch>`). Only a trailing run of them is dropped, since dropping one moves every
argument after it a slot forward: `count(seed, kind, id)` never reads `seed`,
and `count(2, id)` would bind the `2` to it. libpng 1.6.43's `png_write_tEXt`
(a hidden symbol) reassigns `text_len` before reading it (`pngwutil.c`
1543-1547), and `png_write_zTXt`'s `png_write_tEXt(png_ptr, key, text, 0)` keeps the
`0` it computes for it. A forwarded register past a stated
register the call neither passes nor forwards is refused at the call with a
warning, as the call's own arguments are (`kuna-passthrough-filegap.xml`). An insertion in front of the call's own arguments moves them, so it is made only
where the model assigns the kept list (the settled list included) to exactly
its stated storage at the callee's stated types. Where a float slot also
consumes a core one, the register sits elsewhere once a gap is removed, and the
insertion is not made: MIPS o32 rules make a leading float consume `a0`/`a1`.
Windows x64 groups `xmm0` with `rcx`, so either register is the callee's first
argument (`kuna_passthrough.rs (model_rank)`): a wrapper recovered taking its
untouched `double` in `rcx` passes it to a callee that states `xmm0` (fixture
`callargs_slots_pe_x86_64`).

A stated list may name a parameter its callee does not have. Where the list is
no sound claim of arity (`RecoveredTypes::arity_sound`), it orders a call's
arguments, but a plan that would refuse one the list names, for a parameter in
front of it that the call does not pass, is not applied, and the call keeps the
list its own scoring gave it (`kuna_passthrough.rs (refuses_stated)`). clang's
AArch64 prologue of a variadic function stores `q0`, which jansson's
`error_set` recovers as a first `double`; each `error_set(error, lex, code,
msg)` keeps its four arguments (fixture `callargs_unprovenlist_aarch64`). A register file is the type class of
the model input entries the register overlaps, with grouped entries one file,
as upstream's resource sections count them.

This reverses an earlier rule that let a gap stop only its own file. Debian 12
armhf libasan's `__interceptor_modf` is `b __interceptor_modf.part.0`, the
callee recovered as `double part.0(unsigned long long a0,unsigned int a1)`
(`a0` in `d0`), and the pass declines to forward `d0` because a float-register
parameter of integer type is no claim about its kind. Kept past that gap, the
wrapper printed `__interceptor_modf.part.0(a0)`, the wrapper's `r0` bound to
the callee's `d0` parameter; now the call passes nothing it cannot bind.

A register the function forwards includes the result of an earlier call handed
on in the storage it came back in, with no move between (`kuna_passthrough.rs
(handed_call_result)`): libpng `png_get_sCAL_fixed` calls `strtod` and passes its
`double` in `xmm0` straight to `png_fixed(png_ptr,fp,text)`, and the caller's
own scoring left that trial inactive.

**Every call binds to its callee's statement.** The same positional plan is
applied, last in `ActionActiveParam::apply`, to every unlocked, non-variadic,
direct call whose arguments are registers, or registers followed by stack
slots, and whose callee states a list in registers or stack slots, whether or
not the pass captured anything for it (`kuna_passthrough.rs
(bind_to_statement)`), under the one policy the extension above binds by
(`fixed_plan`). It is part of `passthrough`: with
the option off, a call's list stays as upstream's scoring left it. An argument
no slot binds truthfully is refused, and a warning at the call names it:
`argument in d0 not printed: sub_10748's recovered parameters do not take it`,
or `... take XMM0_Qa in front of it, which this call does not pass`.

An argument the callee's list does not name, which its body may still read, has
no parameter to bind to in the printed definition. It goes last, behind every
argument the list names, stack slots too, a float behind the general ones, so the
named ones keep their places and nothing is left out. gcc -O0's `f0(long,int,int,double,double,
double unused)` stores `xmm2` and never reads it again, and its definition prints
five parameters; a call passes all six arguments, the unread one last; printed third,
it moved every integer a parameter on. `forward(k, 2.5, 7)`,
whose `double` the callee only hands on, prints `forward(k,7,2.5)` (fixture
`callargs_forwarddouble_x86_64`). One the callee provably never reads is refused.

AArch64's `x8` is no argument register, so a call that shows none in it still
places every argument behind it: a wrapper that returns the struct its own callee
writes through `x8` leaves its caller's `x8` alone, and a function's own list has
no `x8` to state. A caller of such a wrapper passes the buffer in `x8`, and the
call keeps it, behind the arguments the wrapper's list names, where a body the
wrapper hands it to reads it (`ForwardTransfer::reaches_read`; fixture
`callargs_hiddenret_aarch64`).

A stated register the body never reads makes no gap (`positional_plan`): mujs
armhf `jsY_next(J)` is recovered as `double jsY_next(double a0,struct_40 *a1)`,
and its calls keep `J` (fixture `callargs_phantomfloat_arm`). A list that is no
arity claim makes none for any parameter the call lacks, since the list is in
doubt as much as the call (`unproven_plan`): the call keeps its own arguments,
less those the callee provably never reads, and the forwarded registers the body
reads go in between by the convention's order (fixture
`callargs_mixedvec_x86_64`). A call that only forwards registers loses none
of its own, so it ends its list at a gap the body shows is real, by reading the
register or storing it: `bits_tail`, a wrapper of `bits(xmm0, rdi)` that cannot
forward an `xmm0` the list states as an integer, refuses its `rdi`
(`body_proves`). A list that
fills an argument register file whose last register its body only spills
(`spilled_inputs`) is the save area of a variadic function
(`states_save_area`), no arity claim either: clang AArch64's
`logf_(o, "%.16g", x)` prints the `double` its format names. Nor does the
slot of a general register there type the argument in it, since `va_arg` reads
some other one through it (`stated_argument_type`, fixture
`callargs_savedslot_aarch64`): `take(k, "ii", 2021, v)` printed the `2021` as
`9.98506670245159e-321`.

A register the finished callee no longer uses is not read, whatever its first
instructions did with it (`kuna_entryreads.rs (live_inputs)`). A body cut short
at bytes that are no instruction, or at the instruction limit, shows no such
thing (`kuna_entryreads.rs (cut_short)`). Its list still says which registers a
wrapper hands on, but binds, reorders and removes no argument (`funcdata.rs
(kuna_binding_statement)`): libcares ppc64el's `ares_streq` keeps
`ares_strcmp(a0,a1)` (fixture `callargs_cutforward`), and libnghttp2 armhf's
`nghttp2_pack_settings_payload2` uses its `r0` only for a last call into code
kuna decodes in the wrong instruction set, and every call of it keeps the `r0`
(fixture `callargs_badtail_armhf`). Nor is a store into the function's own
frame a use, also where the offset was moved through a register, as gcc's Thumb
stack probe does (`in_own_frame`). A general one an arity claim names and the
finished callee computes with (`used_inputs`) is taken even where the entry
walk proved nothing, and a wrapper hands it on (`stated_width`): sqlite's
`fts5ExprSynonymList` saves its last two parameters in its frame and reads them
back behind a loop. What only a join reads is no such use: the value may belong
to a path that never runs, as in betaflight's `microsISR()`. A general register
an arity claim names in front of an argument the call passes is forwarded even
where nothing shows yet that the callee uses it (`hole_width`): mujs's
`jsV_tonumber` is in a call cycle, and lua's `luaK_dischargevars` on PowerPC
only hands `fs` to the targets of its jump table.

Each
refused argument is also recorded with its CALL
(`Funcdata::kuna_refused_arguments`), so a host that reads the analysed
function knows the call's list is incomplete. A list with a parameter joined from several
registers is left alone, since position says nothing about its pieces. A
stack argument binds to the stated parameter at its position too
(`bound_plan`): the registers in front of it are planned as above against the
stated list's registers, and a stack argument is kept where every stated
register is kept, the call passes each stated stack parameter in front of it,
and it holds part of a stated one (a callee may state a narrower parameter in
the slot, as libtiff's `TIFFWriteDirectoryTagData` states a `uint32` at
`stack:8`) or lies past the whole stated list. The bytes decide, not the count:
a 32-bit callee may read a `double` as two words, which its caller passes as
one, and every argument behind it still follows in the stated order (fixture
`callargs_words_i386`). Any other stack argument is refused and named (`argument in stack slot 0x8 not
printed: ...`), and a register past the stated registers is refused where a
stated stack parameter follows them, since it would bind to that one. Nothing
is dropped from such a list. Both paths skipped a call with a stack argument
before, so a missing leading float still moved every integer argument behind
it: `call_sc9(x)` hands its `double` on and loads nine integers, the last ones
on the stack, and printed `sc9(1,2,3,4,5,6,7,8,9)`, the `1` bound to the
`double` (fixture `passthrough_stackargs_<arch>`). A rewrite whose inputs do not
relink puts the call's old inputs back and says so in a warning at the call
(`rebind`). A
callee whose recovered prototype is variadic states no types, but files its
named parameters' storage and what it returns, for a tail call that hands it
back (`kuna_protoorder.rs (state_variadic)`): a call's
arguments in them go first, in their order, and every other argument follows
as a variadic one, a `double` in `xmm0` too. A function that hands a register on
to such a callee takes it only where it is a named one: the prologue saves the
others whatever the call passed (sqlite's `deleteCell` reaches `sqlite3_log`, and
its calls gained two arguments nothing sets). A PLT stub's own jump hands on
every argument register, whatever the export's body does with it, so one bound to
a variadic export passes the whole general register file, and one whose export
only spills a parameter passes that too (`Funcdata::kuna_passthrough_stub_jump`,
fixture `callargs_varstub_aarch64`).

**A forwarded register fills its slot.** A register trial the scoring leaves
inactive because it stands on the function's own value -- its input Varnode, or
that value carried past calls, reassembled or handed on from an earlier call's
result, the same tests `build_input_from_trials` applies -- and that the
callee takes by the evidence above is marked *forwarded* at the end of
`check_input_trial_use` (`kuna_passthrough.rs (mark_forwarded)`). Past two
inactive slots in a row the upstream `forceInactiveChain` rule marks every
later trial inactive, active or not, so a caller that forwards three or more
registers and loads the next one itself lost that one too, and with the
loaded register gone the forwarded ones had no list to extend. clang -O2's
`w5(a,b,c,d) { return in5(a,b,c,d,0) + 1; }` printed `in5() + 1`, and
`get_int`'s `getprop(blob,node,prop,&len)` printed `getprop()` (U-Boot's six
`fdtdec_*` callers of `fdt_getprop` were that shape) where `stackaddrargtrial`,
off by default, was the only thing that kept `&len`.

So a run of inactive slots that holds a forwarded register, and otherwise only
registers the callee takes (`kuna_passthrough.rs (forwarded_evidence)`, the
same statement or body run), is a filled run, not a chain: the active trial
after it keeps its place, and the rule's own hole filling makes the run's
registers arguments in front of it, as upstream already does for a run of up
to two. Any other run longer than two is a chain exactly as upstream counts
it, because a register past the callee's run, or a stack slot, is nothing the
callee was seen to take. ARM Thumb code shows both: gcc's `push {r3, lr}` alignment pad reads r3, and
ChibiOS's `chMtxLock(mp)` loads `r3 = 0x30` for `msr BASEPRI` around a call
of `chMtxLockS(mp)` whose body reads only r0; read as filled whatever else
the run held, betaflight's `sbufFill` printed `memset(*buf,c,n,a3,a3)` and
`chMtxLock` printed `chMtxLockS(a0,a1,a2,0x30,a3)`, each caller gaining
parameters to match. A stack slot past a filled run is an argument only where
the caller stores into the first stack-argument slot something other than a
register as it stands (`stores_first_stack_arg`, above), since the pad register
a prologue pushes lies in that slot at the call: betaflight's
`strtol(s,end,base)` is `push {r3,lr}; movs r3,#1; bl _strto_l`, and its r3
read as a fifth argument. Past a filled run, a register the callee's complete
decode shows it never takes (`never_takes`, or `returns_untouched` for a leaf,
which reads a Thumb `bx lr`'s mode switch as the return it is) also ends the
list: gcc -O2's IPA-RA keeps `a` in ecx across `h3(a,b,c)`, and clang's
`lock3` loads r3 for `msr BASEPRI` before `inner3(p,b,c)`, which printed
`h3(a0,a1,a2,a0)` and `inner3(a0,a1,a2,0x30)`. A register the callee may still
read past a call it makes is kept, as `kuna-calleearitycut`'s caller3 r8d is.
A filled run with no active trial after it stays inactive and is left to the
extension above. The mark needs the callee's
evidence, so with nothing stated and no body run, or with the option off, the
chain is counted as before.

A call that fills every stack parameter the callee states passes the registers in
front of them too (`passes_last`), forwarded or not and however many in a row the
caller leaves alone. This covers a callee whose list is no arity claim, for example
because it only stores one parameter in its frame: the wrapper then lost everything
from the first untouched register on. The callee has to read or store each register
of the run. One it never touches may be the padding in front of an aligned 64-bit
argument, and one it only saves to align its stack is no parameter. The rule does
not apply if the call has another stack slot in front of the last parameter, which
may be padding or scratch space of the caller. A register the
callee's decode shows it never takes still ends the list, and so does a stack slot
past the callee's last parameter if no other rule fills the run. The rule needs the callee's
statement, so it works in a callee-first `decompile-all`, and in a drive of one
function only for a callee it decompiles first
(`crates/kuna-cli/tests/passthrough_overstated.rs`).

A pair entry over registers the list already has, TriCore E4 after D4 and D5, is
no further register for any of these rules (`general_arg_entries`). Counted as
one, it passed the value of D4 twice (`tests/stages/kuna-pass-last.xml`).

**Making the register visible.** At the end of `ActionFuncLink`, before the
first heritage, a register no Varnode of the function touches gets a trial and a
read on the CALL — the same thing the locked-prototype branch of `funcLinkInput`
does for a declared parameter — at each call whose callee satisfies the evidence
and that no other CALL or CALLIND can precede: the first call of a block every
path from the entry reaches without passing one. There heritage can only link
the read to the function's input; after another call the register may be that
call's clobber or its return value, and claiming it there gains nothing and
costs the claimed range's heritage everywhere else. The claim is recorded on the
`Funcdata`. Heritage then registers the visible range at every other call as it
would any heritaged range, argument and return-value trials alike, and only
`guard_returns` is kept off it, so the function gains no return value in a
claimed argument register. Registering rather than suppressing is what the
option-off run does one heritage pass later whenever a hole fill reads the
range, and it matters twice. An earlier call keeps the return value a later read
asks for: suppressing it cut a Cortex-M `double` returned in r0:r1 to r0.
And a later hole fill finds the trial already there instead of adding a read to
a range dead-code removal has visited, which forces a restart with a longer
dead-code delay and a different result.

**A result handed to the next call.** One later call is claimed as well: a call
whose previous direct CALL (`producing_call`: the last CALL before it in its
block or its chain of single predecessors, with no join, indirect call or user
op in between) has a callee that states a return value in a register
(`RecoveredTypes::output`), when the later callee's stated parameters up to and
including the claimed one all lie inside that register. On a convention that
returns in its first argument register (AArch64 `x0`, AAPCS `r0`, RISC-V `a0`),
a register no op touches reaches that call holding the earlier callee's result:
`bl h; b g` is `return g(h(a0))`. The claim gives the later CALL a read of the
register before the first heritage, as above; heritage links it to the INDIRECT
creation the earlier call plants for the register, so the earlier call's output
trial is found and becomes its output. `capture` and the extension at the end of
`ActionActiveParam` accept that creation (read whole or as its low piece) as
they accept the function's own input, but only at a call this pass claimed and
only when the creation belongs to that previous call (`forwarded_call_result`).
Only the pre-link claim makes this one; the mid-pipeline re-run, which can only
reuse the function's input Varnode, does not. Without it the arm64e
`_tail_auth` above printed `_helper(a0); return _helper2();`, also in
`decompile-all`, where both callees are stated.

A trial on a claimed range, at any call, is never scored: `check_input_trial_use`
marks it inactive, which is where the option-off run's trial for that slot
starts (an unreferenced one `fillinMap` adds to fill a hole before a later
argument, whose fresh Varnode heritage links to the same value). Scoring it
would be wrong in both directions. Marked active, it would pre-empt the rescues
above. Left to `AncestorRealistic`, a register that reaches the call through an
earlier call fails as "killed by call" and is marked definitely-not-used, and
`forceNoUse` then drops every argument after it: gcc -O2 does not re-save `rdi`
around a callee its IPA-RA knows leaves it alone, so `noop(); glob =
twoarg(p,3);` rendered `sub_11a0()` for `sub_11a0(a0,3)` and the function lost
`a0`. When the trial ends unused it is retired (marked definitely-not-used after
`fillinMap` has run, where that no longer propagates) before the sibling and body
rescues read the trials, so they see the candidates the option-off run gives
them and nothing more; the extension above then adds the register if the
function forwards it.

**The tail call's result.** When every live RETURN of the function is reached
from a direct CALL with no join, indirect call or user op in between (walking at
most four single-predecessor blocks back), every such callee states a non-void
return in the same register, the function's own output is not locked and no op
of the function touches that register, each RETURN gets a read of it and the
function's return trial is registered for it. Upstream's `ancestorOpUse` refuses
an INDIRECT creation at a RETURN ("an indication of an output trial"), so
`ActionReturnRecovery` marks the trial active when its Varnode is the creation
planted at one of those calls; that call keeps its return-value trial, and its
output takes the callee's recovered return type in `call_output_type_local`.
`gzip_base_name` becomes `char * sub_d290(char *a0) { return sub_dfd0(a0); }`.
This is the claim a declared callee already gets whenever the caller names the
return register; its cost is a void wrapper that tail-calls a value-returning
function, which is handed that value.

A parameter whose storage is locked is not an op of the function touching the
register (`kuna_passthrough.rs (touched_by_code)`). `ActionPrototypeTypes`
builds each one as an input Varnode on its storage before the body is linked to
it and, where the model assumes an extension, an `INT_ZEXT` or `INT_SEXT` at the
entry that fills the register from it (`extendInput`). On AArch64, ARM and
PowerPC the first argument register is also the return register, so both sat on
the register the claim tests and the claim refused: with `map param` locks, or
in the replay a `type aN T` or `name aN` assertion runs with every parameter
carried as locked storage, `unsigned enabled(struct node *base, unsigned id) {
return flag_of(base, 1, id); }` (`mov w2,w1; mov w1,#1; b flag_of`) printed
`void enabled(node *a0,unsigned int a1)` with the call's result dropped, so
retyping or renaming a parameter changed the return type. A locked input no op
reads but its extension, and an extension output no op reads, now count as the
function's input (`locked_parameter`). The same Varnodes do not make the range
one the body touches when the claim asks whether it is made for the result
alone (`touched_past_parameters`, `result_alone`): otherwise the producing call
got no read of the whole register, so an 8-byte `x0` forwarded around a 4-byte
result printed `flag_of((unsigned int)a0,1,id)`, and a big-endian one-byte
result lost its trial and the function returned an unset local. A body that
writes the register still refuses the claim: `return flag_of(base + 1, 1, id)`
(`add x0,x0,#0x18`) stays `void` with and without the locks, though its source
returns a value. Stage test `tests/stages/kuna-passthrough-lockedparam.xml`.
On x86-64 `rax` is no argument register and never refused; `xmm0`, like
AArch64 `d0`, carries the first `double` argument and the `double` result, and
refused as `x0` did.

A register a locked parameter lies inside carries that argument
(`kuna_passthrough.rs (holds_locked_parameter)`). The pass asks which registers
hold a return value and no argument (`return_only`): a read of one at the
function's entry is a variadic prologue's test of the vector-register count
(`test %al,%al`) and holds the function variadic, with nothing claimed; the
same question relaxes the claim above for a register the body writes before
the call, and decides whether a caller set a call up as variadic. A locked
prototype answers "no argument" for any range that is not exactly inside one
of its parameters, and PPC32 `r4` is the second register of a returned pair.
So `unsigned char mixed_b(unsigned char seed, unsigned id) { return
mix_b(seed, 1, id); }` (`mr r5,r4; li r4,1; b mix_b`), whose second parameter
an assertion replay locks as a `char` in the low byte of `r4`, was held
variadic for reading all of `r4`, and printed `void mixed_b(char a0,char a1)`.
A range that contains a locked parameter's storage is now never return-only.
Assert #10 of the stage test above.

Under `narrowret` the callees' statements may differ in width at the same
register on a little-endian image: a callee whose own calls now read a narrow
result can be recovered returning `eax` where its sibling still returns `rax`
(lz4's `LZ4_compressHC2_continue`, one path to each). The claim then takes the
widest of them, as both were before, instead of refusing and leaving the
wrapper `void`, but only when that is at least four bytes and every narrower
callee states, under `narrowret`, that it zero-extends its value: a wrapper
that tail-calls a `uint8_t` callee on one path and a sign-extending `int16_t`
one on the other is not declared to return either half-word, which its callers
would then extend as the binary does not.

When a narrower callee does not state that it zero-extends, the claim takes the
**narrowest** stated width instead (`narrowest_tail_width`). A tail jump hands
back what its callee leaves, so statements that differ mean either that one of
them is wrong or that the function is `void`. The usual cause is a wider
statement read from a zero-extending 32-bit write: `mov $-1,%eax` leaves
`0xffffffff` in `rax`, and the callee is recovered as an `unsigned long`
beside a sibling stated `int`. openssh `globexp1` tail-jumps to `glob0` and to
`globexp2` (which calls it back), one stated `int` and the other `unsigned
long`; it printed `void` (DWARF `int`) and now returns `int`, as do iproute2's
`do_iprule` family (whose `iprule_list_flush_or_save` returns `0xffffffff`),
openssh `channel_setup_local_fwd_listener` and readline
`rl_delete_or_show_completions`. Like the rest of this claim it is a judgement,
and it is wrong in two cases. A `void` function whose callees do return
different widths is handed the narrower: perl's `Perl_write_to_stderr`
tail-calls `Perl_magic_methcall` (an `SV *`) and `PerlIO_flush` (an `int`) and
prints `unsigned int`. And a 64-bit callee whose value is a zero-extended 32-bit
result (`long f(long *g) { return (unsigned)g[1]; }`, `mov 8(%rdi),%eax`) is
stated four bytes, so a `long` function that tail-calls it and a `long` callee
prints `unsigned int`, where the refusal left it `void` for `voidret` to type
`long` from its callers' reads.
Two conditions keep the claim conservative. The narrowest width must be at
least four bytes, an integer (a `float` beside a `double` narrows only by a
conversion, which is code after the call) and a single register. And the
convention must leave the bytes above that width to the caller
(`caller_extends_returns_from`, which at four bytes and more holds on x86 and
AArch64, Apple's included). Where the callee extends a narrow
return into its whole register (RISC-V, LoongArch, MIPS64 and PowerPC64
sign-extend a 32-bit `int`), the narrow callee already hands back a valid wide
value, a wide function may tail-jump to it, and the claim is refused as before.
The narrowest width is no claim on bytes a callee does not write, since every
callee states at least that much; it can be wider than the source's type when
the callees compute a truth value in a whole 32-bit register (findutils
`print_name` tail-jumps to two `bool` functions that write `eax` with `shr
$31` and `mov $1`, and prints `unsigned int` where `voidret` had read its
callers' `char`).

A claimed result narrower than its register can lie in a register that also
carries an argument. On AArch64 a callee stated `unsigned int` returns in `w0`,
the low half of the `x0` that holds the first argument, and `mov w2,w1; mov
w1,#1; b flag_of` names `x0` nowhere: the RETURN's read of `w0` is the only
thing that makes heritage visit the register, and it visits four bytes of it.
`guardCalls` would register an argument trial for those four bytes at the call,
left inactive as above, and `fillinMap` would keep it as the argument below the
two the function loads. The function then printed `unsigned int enabled(unsigned
int a0,unsigned int a1)` for a pointer it hands on whole, and refused a pointer
type asserted for `a0` as the wrong size, where the same instructions around an
`unsigned long` callee, or with the option off, give `unsigned long a0`. So
when the claim is made, and no call can precede any of the calls that produce
the claimed result, each of those calls is given a read of the whole register
and its argument trial together with the RETURN's read (`whole_register`).
No call may own an argument trial on any part of the range (narrow, or the
whole register already), no RETURN may hand it back as the function's own
value, no op of the function may touch the
register, and the range must be the low part, of any width, of a single
general-purpose argument register of the function's model (a joined register
pair is not one). Behind a callee stated `bool` or `unsigned char` the
forwarded pointer printed one byte wide (`bool has_one(char a0,unsigned int
a1)`) and refused a pointer type. Heritage refines a register that is read
whole and in part into the part and the rest, and gives the call an output
trial for each in address order. Upstream's `whichTrial` returns from inside
its loop for a one-byte range, after comparing it with the first trial alone,
so on big-endian AArch64, where the seven-byte rest of `x0` stands before the
result byte, the result matched no trial and the call lost it (`has(a0,1,a1);
return v1;`). For a call whose result the pass claimed, a range that
lookup misses is matched to the output trial standing on exactly that range
(`claimed_result_trial`); the upstream lookup itself is unchanged, because
`kuna_callretpair` builds on what it misses. One byte of a four-byte register
is the split heritage does not make:
the call kills the whole of `r0`, the RETURN reads its low byte through a
SUBPIECE, and once `ActionActiveReturn` has given the call its one-byte output
`RulePullsubIndirect` has left a COPY of it in the same storage for the RETURN
to read. Copy propagation never enters a RETURN, so the COPY would stay. Where
such a COPY is the only reader of the result of a call that was given the
whole register, its readers read the result itself and the COPY goes
(`return_result_directly`). That changes only how the statement is laid out:
the type the function returns comes from the hand-off described below, with
the COPY or without it.
The register then reaches every producer as the function's own input,
heritage visits it whole in the pass that first sees it, the trial is the one
the call gets around an 8-byte callee, left inactive as above, and the
parameter is as wide as its register. Planting the read while heritage guarded
the call, after the range was already visited, made the next pass revisit the
register and restart the function. A function with a producing call that
another call can precede is left exactly as it was, because there the register
may hold that call's result (`bl get; mov w1,#1; mov w2,#7; b fwd_u` hands on
get's `unsigned int`) and is where `capture` reads a value forwarded past an
earlier call (`bl lock; b flag_at` still prints `lock(a0); return
flag_at((int)a0);`, the cut that `kuna_wholeinputarg` removes only under a
stated prototype). That holds for the whole function, so the defect remains
where one path forwards the register to the producing call and another reaches
its producer through an earlier call (`if (id) return flag_of(b,1,id);
setk(b, v*2.0); return get();`, and `if (id > 4) return flag_of(b,1,id);
return twice(get());`): both still print the parameter at the result's width.
A call that does not produce the result, such as the `setk` of `fadd d0,d0,d0;
bl setk; b get`, keeps the narrow trial that a callee stated after the first
heritage is given its argument from, so a pointer forwarded there still prints
at the result's width (`setk(a0 + a0,a1)` with `unsigned int a1`). A callee
that states a parameter of that same narrow width (`unsigned mix(unsigned
seed, ...)`, whose body adds `w0`) owns an argument trial for the range, and
the forwarded parameter stays four bytes.
The call need not have been given the register. A callee that reads the
forwarded argument (`_Bool chk(struct node *b, ...) { return b->kind == ...;
}` behind `mov w2,w1; mov w1,#1; b chk`) owns an argument trial for it, the
pass plants no read, and the call reads the register as the argument it is:
the split, the trial order and the COPY are the same. `chk_one` lost its
result on big-endian AArch64 and, decompiled alone, printed `char` on ARM,
Thumb and PPC32, and so did a wrapper that hands on a narrow first argument
(`return below(x, 7)`), on AArch64 too. The lookup therefore serves any result
the pass claimed for the call, since it only finds a trial the upstream one
misses. The COPY is not taken away for these calls. It is what lets a call
print inside the return statement after a store to a global or beside a read
of one (`touched = 1; return flagged(base);`, `return same(step(base, pool +
11))`), and taking it away wherever the register reaches the call as the
function's own input printed a temporary and a second statement for each such
tail call on ARM, Thumb and PPC32, whatever the callee returns. A COPY of a
claimed tail call's result into the same storage instead has the callee's
return type as its local type (`copied_result_type`), as the CALL's output
has, so the function returns `bool` where the register was not split, where
another call can precede the producer (`same_step`), and on x86-64, where the
result lies in no argument register.
Both hand-offs give `bool` only where every producer of the claim states it.
A producer on a path removed as unreachable has no call left and no say
(`dead_arm` in `fwddead.c`, pinned by
`tests/cli/claimed-bool-result-beside-an-unreachable-tail-call-stays-bool.json`).
It is the one type that says more than the result's width and it outranks the
others where the paths meet, so a function that tail-calls `_Bool same()` on
one path and `unsigned char uc()` on the other (`pick`) was declared `bool`
and printed `return (bool)uc(a0);`. There the `bool` call's result is left
untyped, the other producers hand on their types as before, and `pick` prints
both calls in their `return` statements: as `unsigned char pick` on ARM, Thumb
and PPC32, as it did, and as `char pick` on AArch64 and x86-64, where the
`bool` reached the RETURN through the CALL's own output before this rule and
on big-endian AArch64 both results were lost.
The float registers are left as they were: a `double` handed on in `d0` beside
a claimed `float` result still prints at the result's width (`float
fthird(unsigned int a0,double a1)`). The rule has no target gate: it applies
wherever a return register is also an argument register and a callee states a
result narrower than it. That is a 32-bit or a `bool` result on AArch64, a
32-, 16- or 8-bit one on PowerPC64 (r3), and a 16- or 8-bit one on ARM, Thumb
and PPC32 (`unsigned short flag_s(...)` behind `mov r2,r1; mov r1,#1; b
flag_s` gave `enabled_s(unsigned short a0,unsigned int a1)` and now gives
`unsigned int a0`). An AArch64 callee that extends an `unsigned char` or
`short` result states it at four bytes. The x86-64 and i386 stack conventions
return in a register that carries no argument. A RISC-V callee states a
`bool` or `unsigned char` result at one byte of `a0`, which is also the first
argument register, so the rule's conditions are met there too; no test pins
that target. Pinned by
`tests/stages/kuna-passthrough-narrowret.xml` on AArch64 and ARM for a result
of half the register, by `tests/stages/kuna-passthrough-byteret.xml` on
AArch64 in both byte orders, ARM and PPC32 for one byte, by
`tests/stages/kuna-passthrough-readret.xml` on the same targets, Thumb and
x86-64 for a callee that reads the forwarded argument, and by
`tests/cli/forwarded-parameter-keeps-an-eight-byte-register-behind-a-two-byte-result.json`
on PowerPC64 for one and two bytes of eight. A type asserted for the widened
parameter locks it into the register, and the result is claimed there as
before (*The tail call's result*, a locked parameter).

A callee with **no parameters** states its return the same way: `protoorder`
records the return value of a function whose list is empty, where it used to
decline the whole statement as saying nothing, so `int f(void) { return getv();
}` -- `jmp getv` -- no longer prints `void f(void) { getv(); }` beside `int
getv(void)` in the same output, on x86-64, ARM, AArch64, PowerPC or MIPS.

"No op touches the register" is asked of the whole function, but only the path
from each producing CALL to its RETURN can change what the RETURN reads; the
call overwrites the register, so a write before it does not. A register that
carries **no argument** under the function's own model (x86-64 and i386 `eax`,
MIPS `v0`) is therefore taken when it is written before the call -- gcc -O0
loads every argument through `rax`, and gcc -O2 `quotearg_buffer` saves `errno`
through it -- provided no op between the call and its RETURN reads or writes it
(`touched_after`, walking the same single-predecessor chain as
`producing_call`). Heritage then visits the wider range the function wrote, and
the RETURN's `eax` is the low SUBPIECE of the call's `rax` creation, which
`returns_tail_result` follows. An argument register is not relaxed: on
ARM `mov r0,#5; b g` is how a `void` function calls `g(5)` as often as how an
`int` one returns it. Over 24 debug-stripped decbench binaries (x86-64 O0, O2
and O2-noinline; ARM firmware at O2) the two changes give 126 functions a
return: DWARF confirms 97, says `void` for 4 and has no entry for 25; the
relaxation alone, tried on ARM `r0` as well, was confirmed for 31 of 97 there.
The claim takes the width the callee's recovery states, so two O0 wrappers that
`voidret` had returned as `unsigned int`, the width their callers read, now come
out `unsigned long` like their callees (gnulib `set_binary_mode` around a
`return 0;` the callee writes with `mov $0,%eax`). Taking a declared
callee's locked output the same way (`return strlen(s);`) was measured at 43 of
54 and is not done: a `void` wrapper ending in `putc` or `clock_gettime` is the
common shape there.

A return the callee's recovery put in a register pair (x86-64 `rdx:rax`, i386
`edx:eax`, ARM `r1:r0`) is stated as a join, and is claimed register by
register: every register of the pair must be one the function never touches,
each gets its own RETURN read and return trial, and return recovery joins the
trials again, as it joins the pair heritage would have registered. The high
register is not the first of its storage class, so `fillinMap` refuses a trial
for it that is formed by an INDIRECT creation; `ActionReturnRecovery` therefore
scores a claimed trial before the ancestor walk that sets that mark, and skips
the walk for it. Without this an x86-64 `jmp wide` to an `undefined16 wide(...)`
rendered `void fwd_wide(a0,a1) { wide(a0,a1); }`; it now renders `undefined16
fwd_wide(a0,a1) { return wide(a0,a1); }`, and a caller of `fwd_wide` reads the
pair it always read.

A pair is taken whole or not at all (`keep_tail_return_whole`, run once the
trials are scored for the last time): if any register of it was not accepted as
the call's result, none is. The x86-64 gcc model kills `rax`, `rdx` and `xmm0`
at a call but not `xmm1`, so the `xmm1` of a `struct { double, double }` return
reaches the RETURN through an ordinary INDIRECT, not the call's creation; keeping
`xmm0` alone rendered `unsigned long fwd_mkd(double a0,double a1)` -- half of the
callee's value, as an integer -- and spread to its callers. Such a forwarder
keeps the option-off `void`.

**A value the function computes itself is its return value.** The claim rests
on the function computing nothing of its own, and "no op touches the return
register" only says that for the claimed register. `float f(int x, float y) {
g(x); return y * 2.0f; }` leaves `g`'s result untouched in the integer return
register and computes its own in the float one: x86-64 gcc `call g; movss
4(%rsp),%xmm0; addss %xmm0,%xmm0; ret`, ARM hard-float `bl g; vadd.f32
s0,s16,s16; pop {r11,pc}`, MIPS `jal g; ...; add.s $f0,$f0,$f0; jr ra`. With
both trials active `fillinMap` finds no rule that joins two storage classes,
and its fallback prefers the more general entry, so the function rendered `int
f(int a0) { return g(a0); }` and lost its float parameter. At the same point as
the pair check, `returns_own_value` runs the output model's `fillinMap` on a
copy of the trials with the claimed ones inactive, which is the return value the
option-off run would give the function. Upstream accepts a trial there only for
a value the function wrote and hands to the RETURN alone (a float temporary
also stored to memory fails `ancestorOpUse`), and a convention returns a value
in one class, so when that derivation uses a register of another storage class
than a claimed one, the claim is dropped and the function returns what it
computed. Three things keep the claim. The zeroed upper lanes a `movss` load
leaves in `xmm0` are accepted trials but derive no return value. A register of
the same class can be the rest of the claimed value: ARM `bl g; mov r1,#0; pop
{r11,pc}` still returns `g`'s result. And a value that is zero at every RETURN
(`is_zero`: a zero constant, `x ^ x`, `x - x`, or a copy, extension,
truncation, concatenation or conversion of zeros) is not evidence, because it
is also what `-fzero-call-used-regs` writes into every call-used register the
function does not return in: openssh's forwarders end `call f; ...; pxor
%xmm0,%xmm0; ...; ret`, and `sshkey_certify` would otherwise lose the `int` it
forwards. The cost of that is a function that calls and then returns `0.0`,
which keeps the callee's result as it did before. The x86-64 `struct { long;
double; }` that the gcc model's `join_dual_class` rule returns in `rax` and
`xmm0` is the one shape the class test reads wrong; it is left as the
option-off run renders it. The rule composes with `armfloatreturn`, which only
adds the float entries the output model derives from. The witness is
`decompiler/crates/kuna-cli/tests/passthrough_own_return.rs`, which builds ARM, AArch64,
x86-64 and little- and big-endian MIPS objects in the test: a float computed
from the function's own float parameter after the call, a float constant
loaded after it (ARM, with `armfloatreturn` off and on) and an x86-64 double,
with a plain wrapper, the ARM `r1` write and an x86-64 forwarder ending in the
`-fzero-call-used-regs` scrub as controls that keep their callee's result.
Base against head `decompile-all` over the 274 ELF fixtures and 562
debug-stripped decbench binaries (98 ARM firmware images at O0, O2 and
O2-noinline, run again with `armfloatreturn on`, and 464 x86-64 binaries at O2
and O2-noinline) changes no function. Without the zero test the same run turned
the nine copies of openssh's `sshkey_certify` into `return 0;`.

**An injected no-op is not a touch of the returned register.** The ARM compiler
specs stand in for the `setISAMode` user op, the mode switch of every `bx lr`
and `pop {...,pc}`, with a p-code injection whose body is `r0 = r0`, marked
`incidentalcopy`; the MIPS specs do the same with `v0 = v0` for `jr ra`. That
COPY reads and writes the return register at every return, so by the test above
an ARM `push {r4,lr}; bl provider; pop {r4,pc}` touched `r0` and stayed `void
wrapper(unsigned int *a0) { provider(a0); }` while the x86-64 `call provider;
ret` it compiles from got `return provider(a0);`. Upstream marks an injection's
COPYs incidental so that parameter recovery walks through them, and a COPY of a
storage range onto itself moves nothing, so the tail-return rule does not count
either of its Varnodes, and `returns_tail_result` follows the RETURN's Varnode
back through it to the call's creation. Both architectures now take the
callee's result on the same terms as x86-64, with no caller involved.

The argument side keeps counting the no-op, and a returned register the body
touches, if only through it, does not hold call-site trials as a claim
otherwise does (`body_touches`): heritage visits it with the option off as
well, so its trials exist there, and they are scored as they are there. On ARM
`r0` is both the return register and the first argument, and in `bl g; bl f; pop
{r4,pc}` the `r0` at `f` is `g`'s result: it prints `v1 = g(a0); return
f(v1);`, where leaving that trial unscored printed `g(a0); return f();`. A wrapper that writes the
register itself before its call (`mov r0,#5; bl f; pop {r4,pc}`) still touches
it and stays `void`: `r0` is an argument register, which the before-the-call
relaxation above does not take. The witness is
`decompiler/crates/kuna-cli/tests/arm_wrapper_returns.rs`, which builds its ARM
object in the test: a wrapper ending in `pop {r4,pc}`, one ending in `bx lr`,
one whose caller ignores the result and a three-deep chain of them return their
callee's result, and `return provider(provider(a0))` keeps its inner call's
argument. Its controls keep `void`: a void callee, a two-function cycle, and a
declared `void` prototype on the wrapper or on its callee; a write after the call
returns what was written, and `store(provider(a0))` keeps its argument. An
indirect call and the argument write above are not this rule's evidence, but the
fixture's `consumer` reads `r0` after calling the wrapper, so `decompile-all`'s
`voidret` redo (below) returns `(*a3)()` and `provider((unsigned int *)0x5)`
there, and returns `provider(a0)` with the option off as well; a wrapper whose
result no caller reads stays `void` without the option. Thumb (`pop {r4,pc}`, `pop.w
{r4,lr}; bx lr`) and little- and big-endian MIPS (`jal provider; ...; jr ra`)
wrappers have their own cases there, the MIPS ones in a linked image because
kuna does not apply a MIPS object's relocations. The measured rates are under
**Default** below. Over the 272 ELF fixtures one function changes, the synthetic
Cortex-M reset handler of `cortexm_aifcorroborate_le32`, which ends in `bl` to a
helper recovered as returning `r1:r0`.

The witnesses are `passthroughpair_x86_64` and `passthroughpair_le32` under
`tests/cli/passthrough-returns-a-register-pair-a-tail-call-leaves.json` and its
ARM twin; a forwarder that writes `rdx` after the call and the `xmm0:xmm1`
forwarder are their controls. Over the decbench O2 and O2-noinline corpora (500
binaries, x86-64, i386 and ARM) the pair arm changes two coreutils wrappers,
each in three binaries (6 functions). `get_stat_btime`, a `jmp get_stat_mtime`,
now returns the `struct timespec` DWARF gives it. `strintcmp`, a `jmp
numcompare`, goes from `void` to the `undefined16` its callee is recovered
with, where DWARF says `int`: the callee's own recovery invents the `rdx` half,
and the wrapper repeats it, as it repeats any stated return. The bytes cannot
tell a second limit apart either: a wrapper that truncates the pair its callee
returns -- `int lo(int a,int b) { return (int)wide(a,b); }`, or `return
mkp(a,b).a;` -- compiles to the same `jmp` or `call; ret` as a real forwarder,
and is given the whole pair.

A callee states a return at all only where its own body computed one. `protoorder`
passes the callee's `Funcdata` to `recovered_output`, which asks
`kuna_returnuncomputed::every_return_computes`: each live RETURN must hand back a
value produced in every byte and on every path -- no terminal reachable through the
move-only operations may be an unwritten Varnode at the return register or an
INDIRECT creation standing for a callee's clobber. A slot of the function's own
frame (below the entry stack pointer) that a call's INDIRECT guards before
anything wrote it counts as computed (`filled_by_call`): heritage guards a slot
at a call only where its address may reach the callee, and the callee fills it. Crazyflie's `dwSpiRead32` passes
`&buf` to `dwSpiRead` and returns `buf`; read as an unwritten slot it stated no
return, and `dwGetDeviceId` (`movs r2,#0; mov r1,r2; b.w dwSpiRead32`, which
forwards `r0`) printed `void` in `decompile-all`. The pair repair of §4.9 asks the
relaxed form of the same question, computed if *any* input of a phi or a `PIECE` is,
because it is choosing between two halves of a wide return and must keep a genuine
one; a caller about to adopt the whole value needs the strict form. gnulib's `void
version_etc_arn` ends its fallthrough path in a `__fprintf_chk` and keeps that
call's `RAX` clobber, so kuna recovers it as returning `long`; the relaxed question
calls the `CONCAT44(<leftover>, __fprintf_chk(...))` it returns computed and the
strict one does not. Without the gate every `version_etc_ar` wrapper inherited that
wrong return: 212 of 4,267 gained returns over 444 decbench slices, against 6 of
4,087 with it (`docs/features/passthrough/dwarf-confirmation.md`). The walk's node
budget answers `false` when it runs out, because `true` there states a return on a
body it never finished reading.

Where a callee stated nothing -- a single-function `kuna decompile`, a
narrowed or sharded `decompile-all`, `--option protoorder off`, and under
`--option protoorder types` a callee in a recursive component -- its body
speaks for its arguments (*A callee that stated nothing*, above) and nothing
for its return; an import, whose body the walk cannot read, adds nothing. Under the default
`cycles` a recursive callee states its list like any other, and this rule reads
it on the same terms. `tests/stages/kuna-passthrough.xml` covers the body
reading (the console states no prototype); the statement's positive witness
is `decompiler/crates/kuna-analysis/tests/fixtures/passthrough_x86_64` under
`tests/cli/passthrough-gives-a-forwarding-function-its-parameter.json`, with a
clobbered forward and a variadic callee as its controls, and the three shapes
above (`noop(); twoarg(p,3)`, `vout(p); twoarg(p,3)` as a tail and as a plain
call, and `sysinttostr`) as controls that must keep every argument the
option-off run gives them. The vararg tail has its own fixture,
`varargtail_x86_64` under
`tests/cli/passthrough-declines-a-vararg-tail-parameter.json`: `xfail` pushes an
unloaded `rdx` as gcc's alignment filler before a variadic-style call and so
recovers a third parameter in every arm, and the function that forwards `rdx` to
it must keep two, while the `jmp`-forwarding control beside it still gains its
`char *`. The forwarder that calls its target has
`decompiler/crates/kuna-analysis/tests/fixtures/passthrough_callfwd_x86_64`
(generated by the `.py` beside it) under
`tests/cli/passthrough-a-caller-passes-its-inputs-to-a-call-forwarder.json` and
its option-off arm: the callers of a one-deep and a two-deep call forwarder pass
`rdi` and `rsi` on, the caller of one that writes `esi` first passes `rdi` alone,
and the callers of an indirect-call forwarder and of a two-function call cycle
gain nothing. `passthrough_widthfwd_x86_64` (built from the `.c` beside it) under
`tests/cli/passthrough-a-call-forwarder-keeps-the-width-it-reads.json` is the
openssh shape above: `send_open` and `use_send` gain the structure pointer their
chain of call forwarders hands to `by_id`, and keep `int id`.

**Default.** On, on the strength of the parameter arm. Every function that gains
something was checked against its unstripped twin's DWARF prototype over two
corpora: the 444-slice decbench corpus (8 GNU projects) and 130 slices of 17
projects disjoint from it (openssh, e2fsprogs, dpkg, kmod, dash, iproute2,
gnutls, zlib, …), 574 slices in all. **4,107 of 4,346 gained parameters are
confirmed, none contradicted, and the remaining 239 belong to forwarding thunks
the toolchain emitted with no debug entry at all**; no function and no call site
loses an argument, and nothing moves at -O0, where the register is already named
by an op. The two refusals above are what that costs: measured on the disjoint
corpus first, the rule contradicted DWARF on 159 of 1,691 checkable parameters
(9.4%, every one the openssh `xcalloc` shape), and removing them costs 208
confirmed parameters, 5% of the gain.

The **return** arm is a judgement rather than a proof, and it is where the
default costs something. 5,458 of 5,615 gained returns are confirmed, 157
contradicted — 6 on the decbench corpus but 151 on the disjoint one, all of one
shape: a source-`void` wrapper that tail-calls a value-returning function
compiles to exactly the `jmp` a wrapper that returns what it calls does, and
`rax` holds the callee's result at the RETURN either way
(`ext2fs_fast_mark_block_bitmap` is DWARF `void` and gets `unsigned long`;
gzip's `char *gzip_base_name` is the same code and is right). The rate follows
the project's style, not the optimisation level. The evidence is
`docs/features/passthrough/dwarf-confirmation.md`; set `off` to get upstream's
reading back, for the returns as much as the arguments.

On ARM and MIPS the return arm also takes a wrapper that calls and then returns
(`bl f; pop {r4,pc}`, `jal f; ...; jr ra`; the injected no-op above). Over 92
debug-stripped ARM firmware binaries of the decbench O0, O2 and O2-noinline
corpora, 223 functions gain a return that way: DWARF confirms 182 and says `void` for 39,
and 2 are entries kuna finds 0x12 bytes into nuttx's `vsyslog`, which has no
subprogram of its own there (182 of 221 checkable, 82.4%). Two projects carry
most of the misses: betaflight (49 of 74) and cleanflight (28 of 34) are built
with `-Og`, which turns off sibling calls, so each of their one-line `void`
wrappers ends in `bl f; pop {..,pc}` rather than a tail `b f`. Without them it is
105 of 113 (92.9%); the same corpus's tail-jump returns are 157 of 164 (95.7%),
and on 64 x86-64 binaries the tail and `call; ret` returns are 93.4% and 94.6%.
The misses are the one shape above: nuttx's `*outstream_putc` end in a call to
the matching `puts`, libgcc's `_Unwind_SetGR` in `_Unwind_VRS_Set`. A wrapper
also repeats its callee's recovered type, so the nuttx callers of `getopt`
compare against `0xffffffff` because `getopt_common` is recovered as returning
`unsigned int`. No MIPS corpus with DWARF was measured.

For a wrapper exported by the linked ELF dynamic symbol table, with one call
and one normal RETURN, the final trial can read the declared scalar result of
an import whose input list and result are both locked. A PLT stub or literal
import slot must bind an undefined dynamic symbol. MIPS uses the external GOT
entry's dynamic symbol and the matching executable resolver sequence for a
lazy stub. Two GOT symbols claiming the same stub preclude this inference.
PowerPC code stubs carry their decoded relocation slot. When section headers
are absent, a dynamic hash table bounds the ELF symbol table used to identify
exports and the bindings of relocated slots. A jump at a known function
definition in an executable-segment scan belongs to that function. A format call remains variadic after
the format fixes its argument count. If the import takes arguments, the
wrapper must forward at least one of its own. An unchanged incoming stack
slot can feed a register, remain in place or reach the outgoing slot through
a same-width copy. The bounded walk examines each load at the operation that
captured its bytes. An unknown store or a control-flow join ends the search.
Dead returns and recognized no-return halts contribute no normal return.
Other unresolved exits preclude the inference.

The trial must read the call's own value in its declared register and width.
An intervening instruction that consumes that register, including a memory
address calculation, precludes forwarding.
An injected self-copy preserves it, including the MIPS return-mode switch.
A join, a post-call conditional or computed branch, an intervening store or
user operation, a locked wrapper result, or
an independently active return trial precludes this fallback. A source-void
wrapper that discards the result can have identical code. Its own declaration
takes precedence. The inference runs only under `passthrough on`; the default,
`passthrough bodies`, applies every other rule here without it, and
`passthrough off` turns them all off. It is the least certain of the passthrough
rules and so not in the default: over 126 x86-64
libraries and `-rdynamic` executables it changed 91 of 96,394 functions, and
of the 72 distinct wrappers checked against DWARF or a public header 50 return
the import's value while 22 are source `void`, most of them `memcpy` or
`memset` wrappers whose callers already hold the destination; on the decbench
corpus it changed 10 functions, 3 right and 7 source `void`.

### (kuna) `vcallthis` — the object an indirect call dispatches on

(kuna) `vcallthis` (default `on`,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_vcallthis.rs (receiver)`) gives
an indirect call the object it dispatches on. A virtual call, or a C ops-table
call, loads its target from a slot of a table the object's own first word points
to, and passes the object as the first argument: `mov rax,[rdi]; call
[rax+0x10]` on x86-64, `ldr x8,[x0]; ldr x8,[x8,#16]; blr x8` on AArch64, and
the same with a tail `jmp`/`br`. The first argument register is read by the
table load as well as by the call, so `only_op_use` (`funcdata_varnode.cc`
`onlyOpUse`) rejects its trial, and a register the function only hands on is
rejected by the ancestor walk anyway; with no active trial the call takes
nothing, and `obj->vfn(obj)` printed as `(**(code **)(*a0 + 0x10))()`. Decision
rule, asked in `check_input_trial_use` before the ancestor walk: at a CALLIND
whose target is loaded, through copies, additions and pointer arithmetic, from a
slot of a table that is itself loaded from exactly where the call model's first
general-purpose argument register points at the call (`kuna_swiftcall.rs
(dispatches_on)`, the walk `swiftcall` uses for `obj->isa[k](obj)`), that
register's trial is active, realistic and solid. The register is the first entry
of the model's general-purpose input list (`kuna_passthrough.rs
(general_arg_registers)`): rdi under SysV and x0 under AAPCS64, which
`tests/stages/kuna-vcallthis.xml` and `tests/stages/kuna-vcallthis-a64.xml`
cover, and by the same rule rcx under Win64 and r0 under AAPCS. The registers
after it are scored as before: a later argument the caller sets is kept once the
object is (`xRead(fd,buf,n,off)`), and one the function only hands on is still
dropped (`xSync`'s flags). Not matched: a call through one load (`s->cb()`), and
a call whose first register holds something other than the object the table is
loaded from (`o->vt->a(db)`, sqlite3's `pMod->pModule->xCreate(db,...)`). A
convention with no register parameter is inert; an x86-32 call that
`calleereginputs` gave `__thiscall` (above) takes ECX the same way it already
does. It is its own option rather than a `calleereginputs` value because it
works on the trial, under any convention that passes arguments in registers,
where `calleereginputs` assigns a model on x86-32 Windows. It is a judgement: a
two-level table of callbacks that take no argument, called while the object
happens to sit in the first argument register (`o->ops->reset()` with `o` in
rdi), gains an argument the callee does not read, and on PPC64 ELFv1, where an
indirect call loads its entry from a function descriptor, a one-level `s->cb()`
whose pointer sits at offset 0 has the same two-load shape. On by default
because it moves no datatest or stage assertion, and on a stripped -O2 x86-64
sqlite3 build it changes 18 of 1,585 functions: 17 calls through
`sqlite3_io_methods` and one (`callFinaliser`) through an `sqlite3_vtab`'s
`sqlite3_module`, whose methods all take their object first. `option vcallthis
off` restores upstream's scoring.

### (kuna) A call through a stub the image binds to its own definition (`kuna_pltlocal.rs`)

A shared library calls its own default-visibility functions through
`name@plt`, so that another object loaded first can interpose them. The PLT
decoder (`decompiler/crates/kuna-analysis/src/loader/elf_plt.rs
(resolve_plt_imports)`) names each stub after its GOT slot's relocation symbol
and registers it as an import, so a direct `bl timer_helper@plt` had the stub
as its callee entry. Every callee fact this chapter keys by entry address was
then about a body that is one jump through the GOT: the `protoorder` statement
`passthrough` reads, the bounded callee-body probes (`calleedeadarg`,
`calleereadarg`), a declared or DWARF prototype on the definition, and the
callee-first order itself. GH-1342's AArch64 `timer_wrapper` forwards its own
x0, x1, w2 and w3 to a helper that reads all four and rendered `timer_helper();`
under `decompile-all`, where the `-Bsymbolic` build of the same object renders
`timer_helper(a0,a1,a2,a3)`. x86-64 and ARM builds of the equivalent C behave
the same; only the tail call `b send_helper@plt` kept its arguments, because the
wrapper reloads x0/x1 there, which the caller's own trial scoring accepts.

kuna follows the binding the image itself states (always on).
At load the loader records, for each decoded stub whose slot carries a
symbol-bearing dynamic relocation naming a defined `STT_FUNC`, the pair
(stub, definition) (`decompiler/crates/kuna-analysis/src/loader/kuna_pltlocal.rs
(bind)`). The join is the relocation's symbol index, never a shared name (two
versions of one symbol are two definitions), and an `STT_GNU_IFUNC` is skipped
because its value is the resolver. The PowerPC 32-bit PLT and PIC call stubs
and the 64-bit ELFv1 stubs carry the slot they load, so they bind the same way;
an ELFv1 definition in `.opd` is a function descriptor, and the pair names the
code entry the descriptor holds (a descriptor whose entry cannot be read binds
nothing). The pairs reach the engine as
`Architecture::plt_local`. When flow builds the call spec of a direct call
(`decompiler/crates/kuna-decomp/src/p2_lift/flow.rs (build_call_specs)`), a stub
in that table whose definition is a known function and which declares no
prototype of its own (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_pltlocal.rs
(definition)`) has its `FuncCallSpecs` built at the definition's entry. The
printed name and the flow effects (no-return, inline, call-fixup injection)
are still queried at the stub, so the call reads exactly as before, and a
prototype the flow-time copy finds on the stub still wins over one on the
definition. A stub that does declare one (a `libcsigs` signature seeded on the
import, an `--assert prototype` at the stub address) keeps its call where it
was: the declaration already says what the call passes, and building past it
would trade a stated signature for a recovered one. The call spec remembers the
stub (`FuncCallSpecs::plt_stub`).

Everything downstream then sees a call to the definition, as it would in a
`-Bsymbolic` build: the callee-first plan orders the definition before its
callers through the stub (`decompiler/crates/kuna-cli/src/callgraph.rs
(CallGraph::call_target)`), `--reachable-from` reaches it, `passthrough` and
the body probes read its body, and its recovered return and parameter types
type the call. One kind of fact is not carried across a stub. The definition's
body answers what it reads and returns, never what it leaves alone: a compiler that
emits `bl name@plt` cannot keep a value in a call-clobbered register across it
(the lazy resolver runs first, and another definition may win), so the
callee-body preservation proofs (chapter 03) are not taken for
such a call. `voidret` files a caller's read of the call result against the
stub as well as the definition, so the stub's own decompile keeps the return
its callers read.

Single-function `kuna decompile` builds the call at the definition too, which
is what lets a prototype declared there reach the call (the
`tests/stages/kuna-pltlocal.xml` passes); without one, a forwarded register is
still recovered only from a callee-first run, exactly as for a direct call.
Over 67 shared objects (the 18 decbench x86-64 `.so` files, 13 x86-64 system
libraries, 13 AArch64 and 9 ARM Thumb-2 Debian bookworm libraries, and 14
fixtures and reproducers), 46 change. The call sites the change touched gained
808 arguments, each within the definition's own recovered arity, and lost 7
down to it. The 14 that exceed it are behaviors a direct call shows as well:
`calleereadarg` reading a register
an instruction with an internal p-code branch writes (AArch64 `cneg` in
libgcc's `__floatsitf`), libgcc's unwinder saving the EH data registers, and a
definition kuna under-recovers.

### (kuna) `mixedtailret` — a value returned beside a tail call

(kuna) `mixedtailret` (default **off**,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_mixedtailret.rs`) extends
`passthrough`'s tail claim to a function that returns a value of its own on one
path and tail-calls on another:

```text
int keep(int *p) { int x = *p; if (x > 5) return x; return getv(); }

mov (%rdi),%eax; cmp $5,%eax; jle L; ret; L: jmp getv        (clang -O2)
```

prints `void keep(int *a0) { if (6 <= *a0) return; getv(); }`. The `ret`
path's `eax` is also compared, so `ancestorOpUse` refuses it as a return value,
and the tail claim above requires every live RETURN to be a tail call. A
caller that reads the result lets `voidret` force it, but only when the value
is not also a call argument (clang's `fwd`, which hands `x` to `getk` on the
other path, stays `void` even then), and a function nothing calls has nothing
to force it.

**Why it is opt-in.** The same bytes are a `void` guard. clang's ARM builds
of `void thr(int *p) { if (*p > 5) return; work(); }` and of `int keep` above
are identical (`ldr r0,[r0]; cmp r0,#5; bxgt lr; b work`; on PPC64LE `keep`
only adds an `extsw`), and on x86-64 lazy initializers, reference-count puts, once-guards and range
checks that return early on a value they loaded in `eax` take the shape too:
in gcc and clang -O1 to -Os builds of a file of 18 such `void` guards (`if
(__sync_lock_test_and_set(&flag, 1)) return; work();`, `if (q > 5) return;`
after a division, `if (st - 3 < 10) return;`), 9 gain a return with the option
on, 37 times over their eight builds. No rule local to the function separates
them; its callers do. The value printed is always the one the register holds,
so nothing printed is wrong but the return type. Set the option on when the
function's callers read the return register after calling it, or when the
source or another build says it returns a value; with it off, and wherever
`passthrough` is inert, `stated_tail_return` refuses a RETURN reached from no
call at once, exactly as before.

With the option on, `stated_tail_return` sorts the live RETURNs: one reached
from a direct call is a tail return on the same terms as before (any refusal
there still refuses the whole claim), and one reached from no call is the
function's own. When there is at least one of each, the claim is made only if
the storage is a single register and every own RETURN passes
`returns_decided_value`, which reads the raw p-code before the first heritage:

* the function itself writes the register last on every path into the RETURN
  (`last_write_is_own`): walking back over every predecessor, the first write
  must cover the register with a value no wider than the callee states (one
  extension deep, so `RAX = zext(EAX)` is four bytes and an `int` extended to
  a `long` callee's `rax` qualifies), and a call, a CALLOTHER, a partial write
  or the function's entry met first refuses;
* the nearest conditional branch on the RETURN's single-predecessor chain whose
  other side reaches a claimed tail call within 16 blocks tests that value
  (`decided_origin`): the returned value is followed back through register
  copies and extensions, so gcc's `cmp $5,%edi; jg L; jmp getk; L: mov
  %edi,%eax; ret` tests the `edi` it returns, and the branch's condition is
  traced to its flag computations by storage (`condition_feeders`). The RETURN
  must not be on the side where that test found the value equal to a constant
  (`returns_the_constant`): `if (!flag) return; ...; clear();` leaves the `0`
  it tested in `eax`, and a `void` function does that as readily as one that
  returns `0`. `equality_test` and `pins` read these forms as an equality: x86
  `test %eax,%eax`, `test $-1,%eax` and `cmp $K,%eax` (also on a 32-bit copy,
  `mov %eax,%ecx`, which lifts to `rcx = zext(eax)`) with `je`/`jne`, a
  `sete`/`setne` byte tested with `test %dl,%dl`, and AArch64 `cbz`/`cbnz` and
  `cmp w0,#K` (the `K` in a temporary set just before) with `b.eq`/`b.ne`.
  Other equality tests are not read, and with the option on a `void` guard
  using one gets `return 7;` or `return 0;`, as part of the misfire class
  above: a truth byte compared with `cmp` (`sete %dl; cmpb $1,%dl; je`), a
  value tested after `movzbl`/`movsbl`, a constant held in a register (`movl
  $7,%ecx; cmpl %ecx,%eax`), and PowerPC condition-register tests. A test
  that is no equality (a bit test, a `ccmp` chain, a range) is not refused;
* from the op that computed it, the value only decides branches, moves between
  registers and reaches the claimed tail calls (`only_decides`): anything
  computed from it may only reach a CBRANCH, and a load or store through it or
  of it (a `mov %eax,g(%rip)` lifts to a COPY into the global's varnode and
  counts as one), a CALLOTHER or BRANCHIND reading it, or another call while
  it sits in an argument register refuses.

The last two turn away some of what a `void` function leaves in its return
register, not all of it. A first version of the rule had only the first
condition and gave 29 functions of 40 decbench x86-64 binaries a return, 28 of
them DWARF `void`. In 21 the stack-protector check `mov 0x48(%rsp),%rax; sub
%fs:0x28,%rax; jne fail` leaves `0` in `rax` before every `ret` of an iproute2
printer; its branch leads to `__stack_chk_fail`, not to a tail call. iproute2's
`print_flag` tests the pointer `tb[i]` and then loads through it, dpkg's
`cu_postrmupgrade` counts the recursion guard it tests (`if (guard++)
return;`), and tar's `arg` keeps its first argument in `rax` to address
through. Letting a value narrower than the callee's return through (an `int`
returned by a `long` function) brought in a second shape, 11 functions of
bash, rsyslog and iproute2, all DWARF `void` and all `if (!flag) return;`
beside a tail call, which the equal-side refusal removes; `return x;` under
`x == -1` goes with them.

Where the return register is also the first argument register (ARM, AArch64,
RISC-V, PowerPC), the claim also needs every claimed tail callee's stated
prototype to take no parameter there (`feeds_tail_call`): `ldr x0,[x0,#8]; cbz
x0,L; b release; L: ret` is how a `void` function forwards a pointer it
null-checked. So AArch64 `keep` (`ldr w0,[x0]; cmp w0,#5; b.le L; ret; L: b
getv`) returns its value, and AArch64 `fwd`, whose `getk` takes `w0`, stays
`void`.

The claim then runs as the tail claim does, with one difference in
`keep_tail_return_whole`: a claim that covers an own RETURN
(`claimed_beside_own`, recorded on the claim as `beside_own`) does not yield to
a value of another storage class (`returns_own_value`). gcc's
`-fzero-call-used-regs=all` zeroes `xmm0` before `keep`'s `ret`, and `getv`
leaves it untouched on the tail path, where it is not zero; yielding to it
returned `xmm0`. With the option off `keep` returns that `xmm0` still, the only
value upstream accepts there, and with it on it returns `eax`.

Nothing changes where `passthrough` is inert (no callee decompiled first,
`--option passthrough off`), so a single-function `kuna decompile` of `keep`
still prints `void`, and a declared callee's locked output is not taken, as for
the tail claim. Over 54 decbench x86-64 binaries (O2, O2-noinline and O0;
39,323 functions), 10 ARM firmware images of the same corpus (17,332) and 813
objects built with `clang -O2 -g` for AArch64, ARM, RISC-V 64, MIPS32, i386 and
PPC64LE from its sources, `decompile-all` changes no function with the option
on. The witness is `decompiler/crates/kuna-cli/tests/mixed_tail_returns.rs`,
run with `--option mixedtailret on` against the default: gcc and clang -O2
`keep`, clang `fwd`, two `long` variants (a `long` load and a sign-extended
`int`) and the `-fzero-call-used-regs` build return their value in
`decompile-all` with no caller, and the printed C, compiled against the
fixture at -O0 and -O2, returns what the binary returns; a function whose tail
callee is `void`, one that loads through the pointer it tests, three that
return only where they found `eax` zero or equal to a constant (directly,
through `sete`, and through a copy) and one that leaves `eax` unwritten on its
other path stay `void`. The default run prints them all as before: `void`, and
the scrubbed build's `xmm0`. An AArch64 object built in the test covers `keep`,
`fwd` and a `cmp w0,#7; b.eq` return there.

### (kuna) `cachereturn` — a function that returns its cache cell

(kuna) `cachereturn` (default **on**, Swift images only,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_cachereturn.rs`) takes a
return trial that `ancestorOpUse` refuses because the value is a memory cell's
contents on every path:

```text
void *get(void) { void *v = g; if (v) return v; v = make(); g = v; return v; }

ldr x0,[x19]; cbnz x0,L; bl make; str x0,[x19]; L: ...; ret     (clang -O2 arm64)
```

At the RETURN, x0 is the load of `g` on one path and `make`'s result, stored
into `g`, on the other. The load also feeds the branch and the result also
feeds the store, so upstream scores both as incidental and the function prints
`void get(void) { if (!g) g = make(); }` while its callers use the result.
Swift's lazy protocol-witness-table accessors, its type-metadata caches and its
mangled-name type cache have this shape (`ldr x0,[cell]; cbz x0,1f; ret; 1:
... bl swift_getWitnessTable; stlr x0,[cell]; ret`).

In `ActionReturnRecovery`, beside `passthrough`'s tail-call arm, on an image
whose source language is Swift (the `sourcelang` fact), a trial in an output
register of the model whose output is not locked is marked active when, at
every live RETURN, every value reaching the trial's input through MULTIEQUAL,
COPY and an INDIRECT that does not create it is either

- the output of a LOAD of the trial's size, or
- a call's result of the trial's size (the CALL's output, or the INDIRECT the
  call creates for an output not yet recovered) that a STORE writes as its
  value,

at least one of each, every LOAD and STORE in the same space and through one
pointer: the same Varnode once COPYs are stripped, the same constant (also an
INT_ADD or PTRSUB of constants not yet folded, the `adrp` page plus its
offset), or the same INT_ADD, PTRSUB or PTRADD of such pointers. A cell behind
a parameter (`*slot`) qualifies; a pointer computed from the stack pointer
does not. The two refusals keep the rule to a cache: a value updated in place
(`x = *p; if (x) *p = x - n;`, its stored value an arithmetic result) leaves
the cell's value in the register of a `void` function, and so does a register
spilled to the stack and reloaded (Go's `morestack` path spills `x0` to
`[sp+8]` and reloads it before re-entering the function).

**What it costs, and why only Swift.** The bytes cannot tell the accessor from
a `void` function that tests the cell in the return register and leaves the
stored value there. LLVM AArch64 tests a `void` function's cell in a scratch
register (`ldr x8,[g]`), which does not match, but gcc AArch64, clang ARM32 and
gcc MIPS compile `void init(void) { if (!g) g = make(); }` to the accessor's
exact bytes: in gcc -O2 AArch64 builds of bash and coreutils, 10 of the 11
functions the rule would change are `void` initializers and grow-on-demand
helpers (`initialize_aliases`, `add_temp_dir`). A Swift image is LLVM-compiled,
and its accessors are the compiler's own, so the rule acts there only; force
`option sourcelang swift` on a Swift binary whose language signals were
stripped. Only a cell read through a LOAD counts: x86-64 reads a global
straight from its address (`mov rax,[g]` lifts to a COPY of the global's ram
Varnode), so x86-64 accessors of a global keep upstream's reading.
`option cachereturn off` restores upstream's reading everywhere.

Stage test `tests/stages/kuna-cachereturn.xml`: with `option sourcelang swift`,
clang -O2 arm64 `get_cached` and `get_slot` and a hand-written two-RETURN
accessor print `void` with the option off and return the cell with it on; with
`option sourcelang c` they print `void` at the default; `void ensure(void) {
if (!g) g = make(); }` stays `void` in every pass.

### (kuna) A declared value forwarded in its own register to a variadic call (`kuna_varargforward.rs`)

(kuna) The forwarded-value rule
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargforward.rs
(forwards_declared_value)`, always on) keeps a variadic argument that the caller does not
move at all. `int d2(const char *f, int a) { return pr(f, a); }` with
`pr(const char *, ...)` compiles to `xor %eax,%eax; jmp pr` on x86-64: `a`
arrives in `esi`, the first variadic integer register, and stays there. On
AArch64 `double c2(int k, double x) { return vr(k, x); }` is a bare `b vr` with
`x` in `d0`, and `vr(k, g(k))` leaves `g`'s result in `d0`. Upstream refuses
all three. `AncestorRealistic::execute` fails a trial whose value at the call
is the function's own input, because it expects to see a value moved into the
argument register, and `ancestorOpUse` fails one whose value is another
call's output. The trial is inactive, and with nothing active after it,
`fillinMap` drops it: the calls printed `pr(f)`, `vr(k)` and `g(k); vr(k)`.

The instructions are the same when the source did not pass the value: when
`a` is a parameter nothing uses, `pr(f)` compiles to the same `jmp`, and so does
`g(k); vr(k)` when `g`'s result is discarded. The rule therefore asks for a
declared prototype and a value nothing else reads. In `check_input_trial_use`,
next to the `al`/CR6 count, a trial in the variable part of a call whose
prototype ends in `...` is marked active when:

* the value at the call slot is the calling function's own input, that
  function's input is locked, and one of its declared parameters starts at the
  same storage (justified either way, so an `int` in `esi` matches an `rsi`
  trial); or the value is the output of a call whose return type is locked and
  not `void`, at exactly the storage of that output;
* the call slot is the value's only reader. An INDIRECT for some call's
  possible effect on the register does not count as a reader as long as
  nothing reads its own output;
* a floating-point trial is on an image without a count: where the caller
  states how many floating-point registers it filled (x86-64 SysV `al`, 32-bit
  PowerPC CR bit 6), the counted registers are the arguments and the others
  are not, and on 64-bit PowerPC the FPR only shadows a general register;
* the call's last fixed argument is not a printf format that consumes fewer
  arguments than the trial's place among the variadic slots of its class.
  The place is found by appending variadic arguments of the trial's class and
  size to the call's declared pieces until the model assigns the trial's
  storage. The format is read when the argument is a constant, a COPY or
  INT_ADD of constants, or a LOAD from read-only memory (an ARM literal pool),
  and a string with no `%` consumes nothing. This keeps
  `sqlite3_mprintf("... %s ...", zName)` from taking the `NotUsed2` that an
  sqlite callback declares but never uses in the next register.

A value with another reader normally remains ambiguous: `if (a > 5)
return 0; return pr(f, a);` with a dynamic `f` compiles the same with or without
`a`. `double a = g(k); return vr(k, a) + a;` on AArch64 is ambiguous too.
The exclusive-reader path still requires a declared caller prototype.

An immutable constant integer format gives separate evidence for a value with
another reader. `kuna_varargformat::arguments` requires a locked variadic callee
whose last fixed parameter is a character pointer. A callee name containing
`scanf` declines the proof because its conversions consume pointers. It resolves
the constant pointer through the bounded constant-value walk above and checks
memory-range read-only properties one byte at a time, including the NUL
terminator. A covering array symbol inherits properties at its first address;
its flags cannot establish that every byte is immutable. Named formats therefore
use the range property map independently of symbol flags. A
whole-range property query can fall back to properties at the starting address,
so it cannot prove that a writable conversion or terminator is immutable. It
accepts ordinary promoted integer conversions (`d/i/u/o/x/X/c`), `h/hh` integer lengths, star width and precision
operands, and literal percent escapes. Other classes, lengths, malformed or
positional conversions decline the entire proof; at most sixteen arguments are
assigned. The complete fixed prefix plus the format's integer types is assigned
through the call's model with its variadic slot preserved. This is storage
evidence for each consumed argument, not a conversion count applied to every
register class.

`kuna_varargformat::activate_trial` is a fallback after the existing declared-value
and ancestor-use paths reject a trial. Arguments those paths already retain keep
their original storage and scoring. A later pass can retry a checked inactive
trial when a variadic prototype or constant format becomes available after its
initial scoring. Definitely unused, unreferenced and passthrough-claimed trials
remain excluded; their inputs cannot supply new argument evidence.
It matches only an existing processor-register trial containing the assigned
argument. Its value must have realistic defined ancestry on every incoming path
(the ancestor walk disallows a failing path) or be a declared incoming parameter/return on the terms above. The declaration
must cover the consumed source bytes at their incoming storage, even if the
value now feeds a different argument register. Extensions can supply the other
bytes of a promoted integer.
A second bounded walk proves the consumed bytes through copies, concatenations,
subpieces, extensions, integer arithmetic, comparisons, carry/overflow flags,
boolean operations and all phi inputs. The consumed low bytes of addition,
subtraction, multiplication and negation depend only on the same low operand
bytes: unknown upper bytes of a wider temporary cannot change them. Bitwise
operations require the matching slice. Left shifts require all shift-count bytes
and the source bytes below the consumed end; right shifts and comparisons require
complete operands because upper bits can affect the result. Boolean expressions
require every consumed operand byte to be defined, just as arithmetic does.
An integer XOR with identical SSA operands defines zero without depending on
those operands' previous bits, including a register cleared after a call.
This covers a stored integer selected from a tag comparison and then clamped;
an undeclared comparison operand or an unknown phi arm still declines the proof.
Constants, loads and declared call returns provide defined values; undeclared input bytes decline
the proof. The walk stops after sixty-four visited nodes, which also bounds its
recursion. Copies, slices and extensions can form more than sixteen ancestry
levels before simplification; they share the node budget with the computations
instead of imposing a separate shorter depth limit.
A declared byte alone does not prove the other bytes of an integer. Assignments
with hidden or indirect parameter pieces are declined. The ancestor flags and
conditional execution recheck are preserved. The trial shrinks to the promoted
integer width and is marked active, so a store of
`*value + 1` does not hide the same value in EDX at `render_value("%i", ...)`.
Before activating a later argument, the consumed bytes of every preceding
format-assigned trial must also be defined. A missing, definitely unused,
unreferenced or passthrough-claimed predecessor declines the proof, including a
trial replaced by a synthetic zero.
This prevents parameter hole filling from inventing an uninitialized earlier
argument. No register past the format's argument list is supplied; an undeclared
live-in or call clobber is not supplied either. Computed and loaded values do not need
a declared caller prototype on this path. A dynamic, writable or unsupported
format leaves the exclusive-reader rule unchanged.

The upper half of a register the caller never received is a separate case,
issue 876. `int d4(const char *f, int a) { pr(f, a); return pr(f, a); }` keeps
a copy of `a` for the second call, and gcc and clang -O2 pass it to the first
call in `esi`, unmoved. Heritage pieces the 8-byte `rsi` trial together from
the declared 4-byte `esi` input and the undeclared upper half of `rsi`.
`AncestorRealistic` accepts a concatenation as wide as the trial without
looking at its pieces, and `ancestorOpUse` accepts a copy whose only use is the
same slot of another call to the same callee. The trial was active at 8 bytes,
and the call printed `pr(f,CONCAT44(v1,a))` with `v1` never assigned.

`int u5(const char *f, int a) { pr(f, a, a); return pr(f, a); }` is the same
call with a second reader: gcc also copies `a` into `edx` for the third
argument. `ancestorOpUse` then leaves the `rsi` trial inactive, and because the
`rdx` trial after it is active, the inactive-chain pass later fills the gap with
the 8-byte trial, which printed `pr(f,CONCAT44(v1,a),a)`.

`narrow_undeclared_upper`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargforward.rs`) runs at
both points: right after the ancestor-use path activates a register trial in the
variable part of a `...` call, and right after it leaves one inactive where the
format proof does not activate it either. Shrinking an inactive trial that is
never filled in changes nothing; one that is filled in later keeps the narrowed
size. It shrinks a processor-register trial wider than an int to the int width,
keeping the register's low-order end on a big-endian image, when two bounded
walks agree. The low int bytes must pass the defined-bytes walk above. Every
byte above them must come, through copies, concatenations, subpieces and phi
nodes whose inputs all qualify, from incoming processor register bytes the
caller cannot take as a parameter: bytes no input entry of its prototype model
reaches (RAX under System V), or bytes no parameter of its locked prototype
overlaps. Under the caller's own prototype those bytes hold no value the source
could have passed, so the argument is the int and the calls print `pr(f,a)` and
`pr(f,a,a)`. The rule declines floating-point registers and callees without
`...`; the locked-prototype reading also declines callers with a parameter in
join storage. A declared `long` or pointer, or any value whose upper
bytes are computed, keeps its full width. A `char` or `short` that clang
forwards without extending it is not narrowed either, because bytes inside the
int are undeclared too.

What remains ambiguous is a declared parameter nothing uses that sits in a
variadic register, with no constant format to bound the call: `int d6(const
char *f, int a) { return pr(f); }` prints `pr(f,a)`, and an unused `double` in
`d0` joins an AArch64 variadic call. The register holds that value when the
callee starts, so the printed call compiles back to the same instructions.

### (kuna) The pad above an argument in its stack slot (`kuna_stackpadarg.rs`)

clang -O2 aligns the stack for a call with `push %rax` and then stores an `int`
argument that goes on the stack over the low four bytes of the pushed slot:
`int k7(void) { return in7(1,0,0,0,0,6,7); }` is `push %rax; movl $7,(%rsp);
...; call in7`. Under System V every stack argument fills an 8-byte slot, so
the stack trial is 8 bytes and heritage pieces it from the stored `7` and the
upper half of the caller's incoming RAX. `AncestorRealistic` accepts the stored
piece, and the call printed `in7(1,0,0,0,0,6,(unsigned long)v1 &
0xffffffff00000000 | 7)`, or `CONCAT44(v1,7)` with debug information, with `v1`
never set. A wrapper that declares `int ns` in `r8d` and passes it on the stack
with `push %r8` pads the slot with the upper half of its own `r8` the same way
(tar's `fprintftime` printed `CONCAT44(v1,ns)` once its forwarded registers fill
their slots). gcc's `push $7` stores the whole slot and is unaffected.

`narrow_pad_upper`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_stackpadarg.rs`, always on)
runs right after the ancestor-use path marks a stack trial active or inactive.
It applies only to a trial that fills exactly one slot of a stack input entry of
the callee's model (its size is the entry's alignment) and is wider than an
int. Every byte from the int width up must pass the undeclared-bytes walk of the
forwarded-value rule: through copies, concatenations, subpieces and phi nodes,
from incoming processor register bytes the caller cannot take as a parameter.
The rule then keeps the low bytes up to the first undeclared one, when that is
1, 2 or the int width, and shrinks the trial to them (at the slot's high end on
a big-endian image). Those bytes hold no value the source could have passed, so
the calls print `in7(1,0,0,0,0,6,7)` and `pr("...",1,2,3,4,5,6)`. A declared
`char c` that clang stores with `movl %edi,(%rsp)` has undeclared bytes 1-3 too
(the rest of `rdi` above `dil`), so its trial keeps one byte and the call prints
`ic7(1,0,0,0,0,6,c)`. Where heritage cut the slot at the stored int (chapter 03,
`kuna_pushedroom.rs`), the trial is that int alone, and the bytes above the `char`
go the same way. A slot whose upper bytes are computed, constant (gcc's
`push $0`, a zero-extending `movl %edi,%eax; push %rax`) or a register the
caller may take as a parameter keeps its full width, as does a stored `long`.
On a 32-bit target a 4-byte slot is never wider than an int, and an 8-byte trial
spans two slots, so the rule does not apply.

### (kuna) `varargsharedfloat` — a variadic double that also feeds an earlier argument

(kuna) `varargsharedfloat` (default off,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargsharedfloat.rs
(feeds_earlier_argument)`) keeps a 32-bit PowerPC variadic double whose value
also feeds an earlier argument of the same call. `int a9(double x) { return
sumi(2, x * 2, x); }` with `sumi(int, ...)` compiles at clang -O0 to
`lfd 2,16(31); fadd 1,2,2; li 3,2; crset 6; bl sumi`. `x` is loaded once into
f2, the second variadic double, and `x + x` is computed from it into f1. The
walk `only_op_use` reaches the same CALL at f1's slot, and `checkCallDoubleUse`
(`check_call_double_use`) refuses a value that also feeds another active
argument. The f2 trial is inactive, and as the last one it is dropped, so the
call prints `sumi(2,x + x)`. Optimized code copies the value instead
(`fmr 2,1; fadd 1,1,1`) and prints correctly.

The same instructions are what a scratch register looks like. clang compiles
`sumi(1, *a * *b + *c)` to `lfd 0; lfd 1; lfd 2; fmadd 1,0,1,2; crset 6`, with
`*c` in f2 and only f1 passed. CR bit 6 says only that some FPR is passed
(`kuna_varargretreg` counts it as one), so the evidence is the register choice:
a compiler gives a scratch double the lowest free FPR, f0 first, and a value
held in f2 while a lower register was free was put there for the call. In
`check_input_trial_use`, when `ancestor_op_use` leaves a trial inactive, the
option keeps it when:

* the call's prototype ends in `...` (the callee is declared variadic, by
  DWARF or `--assert prototype`), the image passes variadic doubles under
  CR bit 6 (32-bit PowerPC), and the call's block sets the bit;
* the trial is an 8-byte floating-point entry of the model past the first, and
  every earlier floating-point entry is an active trial;
* the value at the call slot is written in the call's block by an op that is
  not an INDIRECT or MULTIEQUAL, and every reader other than the call is in
  that block before it;
* f0 or one of those earlier floating-point registers is free over the value's
  life as a scratch: from the instruction after the one writing it to the last
  instruction before the call that reads it. A register is busy when an op in
  that stretch writes it before the last reading instruction, or when an op
  after the writing instruction, the call included, reads a value of it written
  before the last reading instruction (an input, or a write in an earlier
  block, counts as before). A write by the last reading instruction itself does
  not count, since the scratch's last use and that write can share a register;
* and `ancestor_op_use` passes when it is run again with the call recorded
  (`Funcdata::kuna_set_shared_float_call`), so `check_call_double_use` accepts
  a use that reaches another active slot of that same call. Any other
  competing use, such as a store, a branch or another call, still refuses it.

A trial kept this way is active, so `sumi(2,x + x,x)` and `sumi(3,x + x,y,x)`
print. `sumi(2, x * 2, x * 3, x)` at -O0 (`lfd 3; fadd 1,3,3; lfs 0; fmul
2,3,0`) is kept through f2, which the last reading instruction writes. The
fmadd shape keeps its single argument, since f0 and f1 are both live while
`*c` is.

The register-choice reading holds only when nothing moves instructions after
register allocation. clang's scheduler does so at -O1 and above, so a scratch
value's readers can move until f0 or f1 looks free. On 1,200 random clang calls
of a non-format variadic double function the option restores 91 dropped
arguments at -O0 and adds none, and at -O2 and -Os restores 11 and adds 23
arguments the source never passed (`sumi(2, x, 2.5 * (y + y + (y - x)))` with
`fadd 3,2,2` scheduled above `lfs 0` prints a third argument `y + y`). It is
therefore off by default and in no mode preset, and is meant for code built
without optimization. With it off, upstream's refusal applies.

### (kuna) `copiedconst` — a constant an import takes in two argument registers

(kuna) `copiedconst` (default on for AArch64 and 32-bit ARM, inert elsewhere,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_copiedconst.rs (mark)`) keeps
the later of two argument registers that carry one constant at a call to an
undeclared import. GCC compiles `ext_fill4(p, 64, 0, 64)` for AArch64 and 32-bit
ARM at -O1 and above to `mov x3,#64; mov w2,#0; mov x1,x3; bl ext_fill4`: it
sets the shared value once, in the later register, and copies it down. Walking
on from x3, `only_op_use` reaches the call's x1 slot through the copy, and
`check_call_double_use` refuses a value that also feeds an active argument of
the same call. x1 was scored first and is active, so the x3 trial is inactive
and, as the last one, dropped: `ext_fill4(v1,0x40,0)`. With the copy the other
way round, x3 is unscored when x1's value reaches it, and both are kept.

The refusal is right when the later register is scratch, and then the callee
does not take it. Unoptimized code stages a load through it (`ldr r3,…; mov
r0,r3; bl f1`). A parallel move breaks a cycle with it (`mov r3,r0; mov r0,r1;
mov r1,r3` for `f2(y,x)`). Tail duplication copies a join block that took a
merged value from it into each predecessor, leaving `mov x2,#64; mov x0,x2; bl
ext2` on one path and a load into x2 on the other for `ext2(c ? *p : 64, 7)`.
And `-fipa-ra` keeps a value in it across a call whose body the compiler saw,
for a later call. A constant has no home register to protect, so the first two
cannot produce it, as long as its own instruction states it: unoptimized code
stages a literal-pool word the same way (GCC Thumb-1 at -O0 writes `ldr r2,=0x12345;
ldr r3,=0x12345; movs r1,r2; movs r0,r3; bl ext2`), so a constant kuna folds out
of memory does not count, and neither does an address two instructions build.
`-fipa-ra` never applies to an import, since a compiler calls
it through a stub it cannot see past, and the lazy resolver runs first. Tail
duplication leaves a sibling call to the same callee that takes the same
register by a copy from the same register.

Unoptimized code is left alone. GCC at -O0 builds an argument that needs a
conversion in a scratch register first, even an immediate: glibc declares
`accept`'s address parameter as the transparent union `__SOCKADDR_ARG`, and GCC
-O0 compiles `accept(fd, NULL, NULL)` for Thumb to `movs r3,#0; movs r2,#0; mov
r1,r3`. Clang's -O0 instruction selector, in turn, reuses a constant it already
set in the block (`mov w1,#7; mov w0,w1` for `ext2(7,7)`), a true double use.
Nothing in the instructions tells the two apart, so a function
`kuna_unoptimized::is_unoptimized` judges unoptimized keeps upstream's answer.
The rule serves AArch64 and 32-bit ARM (`kuna_copiedconst.rs (applies_to)`, read
when the architecture builds its context). On x86-64 a constant one instruction
states can be an address unoptimized code stages: GCC -O0 compiles `open("f", h)`
to `lea rdx,[rip+…]; mov esi,eax; mov rdi,rdx`, and a function it compiles
without a frame pointer, storing its parameter but never reading it, escapes the
detector. Every call the rule completed in the generated batches was on AArch64
or ARM, apart from 11 on x86-64.

The rule must decide the same way on every pass of a function: `loweredswitch`
withdraws a re-rolled switch when a call prints differently on the pass over
the switch than on the pass that read the compare tree, so the verdict holds
across those passes (chapter 03).

So before `fillinMap` the pass activates one trial of a call to an ELF import
(`kuna_slotdeindirect::elf_import_callee`) whose input list is still being
recovered (no declared prototype, or past the
fixed parameters of a variadic one such as libc's `ioctl`), when:

* the model's general register entries up to the last active one all hold a
  trial the positional rules keep (scored and not definitely unused, so an
  inactive one among them is a slot the list fills anyway), the trial for the
  next entry was scored inactive but not definitely unused, and no trial outside
  those entries is active;
* its value is a constant written in the call's block by a COPY or extension the
  flow marked `kuna_liftconst` when it lifted the instruction (only while the rule
  applies, so other targets skip the marking; an output and a
  single constant input, so a load folded to a constant later, or an `adrp` and
  `add` pair collapsed into one, is not marked; an address one instruction
  states, as AArch64 `adr` or an x86-64 `lea` from `rip`, is),
  read only by the call at that slot and by one copy in the same block (a COPY,
  or an extension of a low SUBPIECE for a 32-bit `mov w1,w2`) of a part the
  constant extends, whose output only the call reads, at an active slot. GCC
  copies a low part only when the wider register holds the same integer: for
  `ext4(p, 5, (unsigned)e, (unsigned long)e)` where `e == -3` it sets -3 in x3
  and copies w3 into w2, while the low half of 1 << 32 (`mov x3,#0x100000000;
  mov w1,w3`) is another value, 0. An op with no call in it whose output is a
  register or temporary that nothing reads, or only other such ops, does not
  count: the INDIRECT that guards the register at the call, and the flags a Thumb
  `movs` computes and the next `movs` overwrites. A write to memory does;
* nothing reads or writes the copy's register between the constant and the op
  that writes it. Clang for Thumb-1 compiles `ext3(b, 1, g)` to `movs r3,#1; mov
  r0,r1; mov r1,r3`: the constant waits in r3 while r1 still holds `b`, a
  parallel move;
* and no other call to the same callee takes that copy's register by a copy out
  of the candidate's register, or reads the candidate's register there once the
  rules have propagated such a copy.

A call to an ELF import is a direct CALL whose callee is in
`Architecture::loader_call_imports` (an ELF image's PLT stubs, the GOT slots of
its code imports, and a relocatable object's undefined functions at their
synthetic addresses), or a call through a register loaded from one of those
GOT slots. AArch64 `-fno-plt` code makes that call with `adrp x4,:got:ext4;
ldr x4,[x4,:got_lo12:ext4]; blr x4`, and its trials are scored before
constant propagation folds the slot's address and `ActionDeindirect` makes the
call direct, so the address is read off the `LOAD` as a constant or a sum of
copied constants. Without it `twice` printed `ext4(a0,0x40,0)` through the GOT
and `ext4(a0,0x40,0,0x40)` through the PLT.

The value is read while the trials are scored (`kuna_copiedconst::note`, from
`check_input_trial_use` when `ancestor_op_use` leaves the trial inactive), since
by the time the input list is finalized the rules have folded the constant into
both slots and the copy is gone. The trial is flagged there with the register
the copy writes, and activated in `mark` only while that register's trial is
still active.

Activating the trial after every trial is scored leaves the positional rules
unchanged: the list grows by one slot after the run of entries those rules keep,
and no inactive run is shortened. A loaded value, an address two instructions
build, a value with another reader, an in-image callee, an indirect call to
anything but an import's GOT slot, a callee whose declared prototype fixes every argument and a call with an entry
before the candidate the positional rules drop keep upstream's answer. With the
option off, upstream's refusal applies.

### (kuna) `importtestedarg` — an argument an undeclared import takes that the caller also tests

(kuna) `importtestedarg` (default off; x86-64 only, inert elsewhere,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_importtestedarg.rs (extend_pending)`)
keeps the arguments of a call to an ELF import with no declared prototype when
the caller also tests them. gcc -O2 findutils `pred_newer` loads the two
`tv_sec` fields into `rdi` and `rsi`, compares them, and on the unequal path
calls `difftime@plt`. `onlyOpUse` refuses both trials, since a `CBRANCH` reads
the values too, and with nothing active behind them they end the list:
`difftime()`. For an in-image callee the body answers (*Callee-read argument*,
`calleearitybody`), but a PLT stub is one jump through the GOT and reads
nothing, and with no declared prototype nothing else speaks for the import.

The caller's code is the only evidence left, and it does not prove the value
is passed. A compiler calls an import through a stub it cannot see past, so a
value it wrote into an argument register is passed or is a leftover whose last
use came before the call, and a leftover that was only tested looks the same
as an argument that was also tested. GCC tests a global flag in the first
argument register, `mov flag(%rip),%edi; test %edi,%edi`, right before `call
g_io_error_quark@plt` (Ubuntu 22.04 `/usr/bin/gio`) and `call
BIO_ADDR_new@plt` (`/usr/bin/openssl`), and clang compares a value it loaded
over its dead pointer register, `mov (%rdi),%rdi`, before `call rand@plt`; all
three callees take no argument. So the option is off by default. Turned on, at
a direct `CALL` whose callee is in `Architecture::loader_call_imports`, with no
locked input and no `...`, whose input list came out empty once every other
rule settled it, the leading run of general register trials is kept while each
trial:

* was refused by the scoring although `ancestor_op_use` accepted a value the
  caller wrote, and is not an earlier call's output left where that call put
  it (a result the caller moved there counts as written);
* was made, through copies, extensions, truncations and merges, from values
  the caller computed or loaded: not its own incoming register, a constant or a
  register a call left alone (an `INDIRECT`). A copy out of memory, a global or
  a frame slot a callee filled through a pointer (`DH_get0_pqg(dh,&p,..);
  if (p) BN_num_bits(p)`), is a load and counts;
* reaches, from those values forward through comparisons, flag arithmetic,
  integer arithmetic, extensions, copies and merges, nothing but this call's
  slot and the condition of at least one branch: no store, load, other call,
  return or other argument slot, no persistent or address-tied storage, and no
  call settled earlier was offered it (`Funcdata::kuna_note_offered_args`, filed
  as each call's inputs are set). The last makes the answer independent of the
  order calls are settled in: a value loaded into `rdi` that one path passes to
  one import and another path to another proves neither.

The capture runs while the call's trials are built
(`kuna_importtestedarg::capture`, beside the callee-read capture), and the
extension after the other pending extensions and before `passthrough`
(`coreaction_protos.rs`), only on a list still empty, so no run of inactive
slots the positional rules count is shortened. Extending a list that already
has arguments was measured and rejected: over decbench x86-64 O0, O2 and
O2-noinline it gained 25 arguments and invented 16, as a loop bound GCC left in
`rdx` (`lea 0x80(%rsp),%rdx` bounding a fill loop) read as a third argument of
`signal`. Measured against DWARF and header prototypes, the empty-list rule
restores 56 arguments at 52 calls over that corpus (696 binaries, 207,136
functions, all GCC 11) and invents none, but over generated clang-12 and
clang-14 -O2 callers that test more loaded values than they pass it invents
arguments at 36 to 43 of 132 calls per build (`imp0(v1)` for `long
imp0(void)`), and on the
Ubuntu binaries above it invents the arguments shown. Calls to declared imports
never change.

The rule serves x86-64 only (`kuna_importtestedarg.rs (applies_to)`, read when
the architecture builds its context): on AArch64 and ARM compilers allocate a
test-only value from `x0` and `r0` up, where it would invent more. A call
through a `-fno-plt` GOT slot (`call *elapsed@GOTPCREL(%rip)`) is made direct
by `ActionDeindirect` before its trials are scored, at the import's
FunctionSymbol on the slot, and the slot is in `loader_call_imports` (the GOT
slots of the image's code imports are, beside its PLT stubs), so it is treated
as the call through the PLT is. The caller's own incoming register forwarded
untouched (`passthrough`'s), a value also stored, returned or passed elsewhere,
and a register behind a gap are left alone. With the option off, upstream's
refusal applies.

### (kuna) `varargsave` — the System V and AAPCS64 variadic register-save prologues

(kuna) `varargsave` (default on, x86-64 System V and AArch64 (not Apple's, not Windows) only,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargsave.rs (fold)`) folds
the prologue a variadic function that calls `va_start` opens with. The callee
stores the argument registers a caller may have filled past the named
parameters into a register save area `R` in its frame, so `va_arg` can read
them through the `va_list`: the general registers from the first unnamed one
(`rdi`..`r9` are 0..5) at `R + 8*k`, then, guarded by `test %al,%al; je`, the
vector registers from the first unnamed one at `R + 48 + 16*j`. Printed as
code this was an `if (al) { … }` the source does not have, with every `xmm`
and every general argument register as a parameter, so `mprintf(const char
*fmt, ...)` decompiled with fourteen.

A named register the function only hands on is named by no instruction, so a call
got no trial for it: jansson's `json_unpack_ex(root, error, flags, fmt, ...)`
printed `json_vunpack_ex()`. The `gp_offset` that `va_start` stores is eight bytes
for each named general register (`kuna_varargsave.rs (sysv_named_general)`). Each
of those in which the callee's own list states a parameter becomes an argument at
a call that no other call runs before (`kuna_varargnamed.rs (hand_on)`, System V
only).

The fold runs from `ActionHeritage` right after the first heritage pass, when
the registers are in SSA form and the stack is not yet: every save is still the
raw `STORE` of an incoming register to the entry stack pointer plus a
constant. It matches a `CBRANCH` on `(al & al) == 0` of the incoming `al` (the
input itself or the low byte of the incoming `rax`, also when a `push %rax;
pop %rax` in front of the prologue reloads it, as gcc emits for a no-return
variadic function) whose false successor
holds nothing but stores of incoming `xmm` registers and rejoins the jump
target. The stored registers must be a contiguous run `m..m+c-1` at the slots
`R + 48 + 16*j` of one area `R`, and the general-register saves are the stores
of incoming `rdi`..`r9` to `R + 8*k` in the guard block or the straight line of
blocks before it, again a contiguous run. Frame offsets come from one forward
walk (`frame`) of the entry stack pointer through copies, constant additions
and subtractions, phis and indirect effects, which also records every other op
that reads such a value.

The fold is meant for a function whose own body never reads the save area, one
that hands its `va_list` to a callee (`vfprintf(f, fmt, ap)`), and
`body_reads_save_area` refuses it otherwise: a load from a saved slot (gcc folds
a `va_arg` whose offset it knows into `mov 0x28(%rsp),%eax`); a pointer into a
saved slot, or `R` itself, loaded through, passed to a call or returned, or
turned into another 64-bit value (`carries_pointer`; a flag, a comparison,
the `eax` half `xor %eax,%eax` reads, or a mask by a constant below `0x10000`
is none of these: clang's frame puts the save area at the stack pointer itself,
and the parity flag of `sub $0xd0,%rsp`, `popcount(rsp & 0xff)`, is no use of
the area), except `R` stored as a
value into a frame slot, the `va_list`'s `reg_save_area` field (a `va_arg` loop
that keeps `R` in a register and adds `gp_offset` to it is refused); a load
from a `va_list` whose `reg_save_area` field holds `R` (an unoptimized
`va_arg` reloads `gp_offset` and `reg_save_area`, whose stored constants would
resolve the read to a saved slot); and a realigned stack pointer.

When it matches, the guard's edge into the `xmm` block is removed (the block is
unreachable and goes with its stores) and the general-register stores are
destroyed. The flag computation and the stored registers then have no reader,
so `al`, the saved `xmm` registers and the unnamed general registers are not
parameters, and `ActionInputPrototype` gives the recovered prototype its `...`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_varargsave.rs
(mark_variadic)`); a prototype with no named parameter prints `(...)`. The
`va_list` field initialisations stay as assignments (`v1 = 8; v3 = 0x30;
v4 = __builtin_dwarf_cfa(); v5 = v2;`), and `va_arg` in a function's own body
is not recognised. `protoorder` still declines to state the types of a
variadic recovered prototype (`Decline::Variadic`), but files its named
parameters' storage, and a call binds its first arguments to them (*Every call
binds to its callee's statement*, under `passthrough`).

**A prologue that matches but cannot be folded** still makes the function
variadic (`kuna_varargsave.rs (mark_unnamed)`): the saves stay in the body,
reading the registers past the named ones as unnamed inputs (`in_XMM0_Qa`),
and the recovered prototype is the named parameters and `...`, never the eight
`xmm` registers first. The compiler starts each save area at the first unnamed
register of its file, so the registers below it are named, and they stay
parameters whether or not the body reads them (`mark_named`): an `-O0`
`first0(int n, ...)` that never reads `n` keeps it. A file with no save area
proves nothing (gcc saves none of a file `va_arg` never reads there), and none
of its registers is made a parameter. libtiff `TIFFErrorExtR(tif,module,fmt,...)` builds the
save area's address in `rcx` for its `va_list`, leaves it there at its error
handler's call, and no callee read can prove the handler ignores `rcx`; it
printed fourteen parameters, the `xmm` registers first, and each of its 417
calls bound `tif` to a `double`. The same holds for an AArch64 prologue whose
fold is refused for the body's reads (`find_aapcs64`), unless the prototype is
locked or a `<stdarg.h>` name refuses it. Where its `va_list` initialisation
stores `__stack` above the entry stack pointer, beside a `__gr_top` that is the
entry stack pointer (`named_stack_bytes`), a named argument is on the stack,
and the named list is not all of it: gcc's `ninth(double, ..., double, int n,
...)` passes eight doubles in `d0`-`d7`, which no save area shows and its body
never reads, and the ninth on the stack, so its prototype prints `n` and
`...` only. The refusal says so in a warning (`a named argument is on the
stack (__stack is the entry stack pointer plus 0x8), so the named parameters
printed are not all of them`). A System V prologue, folded or not, shows the
same in `overflow_arg_area`, the entry stack pointer plus 8 plus the named
stack arguments' bytes, beside a `reg_save_area` that is the save area
(`sysv_named_stack_bytes`): gcc's `f7(long a, ..., long f, long g, ...)` passes
`g` on the stack and prints `a0`-`a5` and `...` with the warning `A named
argument is on the stack (overflow_arg_area is the entry stack pointer plus
0x10), so the named parameters printed are not all of them` (fixture
`varargsave_namedstack_x86_64`).

The named list a variadic function files for its callers
(`kuna_protoorder.rs (state_variadic)`) says what it proves: whether a named
argument lies on the stack, and, for each register file, whether the list may
lack a named register there (`kuna_varargsave.rs (unproven_files)`: the file's
named registers are the ones below the first its save area stores, and the
file is whole where the prototype takes each of them, or every register of the
file; a file with no save area proves nothing). A call binds its first
arguments to the list, and the rest follow as variadic ones, only where each
one's place is proven (`kuna_passthrough.rs (close_variadic_tail)`). The named
parameters print first, in storage order, and the variadic ones after them,
and within one register file the named registers come first, so an argument
past the list holds its place unless a named argument lies on the stack (every
argument behind the list would take its place); or the call passes fewer
registers of a file than the prologue proves named there (a named argument it
does not pass goes in front of every variadic one); or it is, or may be, a
named parameter the list lacks (one the prologue proves named, or any argument
of a file the prologue proves nothing about) and it is ranked in front of the
list's last parameter, or prints behind an argument of the other file, in front
of which a named one belongs; or the call passes no argument in a lower
register of its file, or a lower stack slot (`lost_below`: the call lost an
argument there); or an argument in front of it was refused. For a file with no
save area the list stands as a fixed list stands for its callee: an argument of
that file holds its place where nothing in the call contradicts it, named or
variadic (`v_sum(3, a, a + 1, a + 2)` on AArch64, whose body reads no float
`va_arg`, binds).
Where some argument's place is not proven, the ones in front of it that hold
theirs whatever the list lacks are kept: with no `double` in the call and no
vector register proven named, the general registers in their order and then,
once all of them are passed, the stack slots. OpenSSH's `sshlog(file, func,
line, showfunc, level, suffix, fmt, ...)` has `fmt` on the stack and prints
`(...)`, and its calls keep every argument. Every one from the first in doubt on
is refused and named at the call
(`argument in XMM0_Qa not printed: sub_12b0's recovered named parameters are
not all of them, so nothing places it`), and listed among the call's
incomplete arguments. `f7(q, 2, 3, 4, 5, 6, 7, 2.5, 9L)` printed
`f7(a0,2,3,4,5,6,dat_400120,7,9)`, the `2.5` in `g`'s place; it prints
`f7(a0,2,3,4,5,6,7)`, the first stack slot being the named argument, and
refuses the `2.5` and the `9`. jansson's `jsonp_error_set` prints
`(...)`: a call that passes its six named integers in the general registers
binds them, since they hold their places named or variadic. One that also passes
a `double` prints it last (fixture `varargsave_gap_x86_64`'s `eset`): where the
call passes every register the prologue proves named, none is named on the stack
and it lost no argument, only the list lacks one, so the named registers go
first, then the other general ones and the stack, then the variadic floats. `vfd(double d, int n, ...)`, whose body never reads `n`, prints
`(double a0,...)`, and `vfd(1.0, 5, 2.5)` printed `2.5` in `n`'s place; it
refuses the `5` and the `2.5`; clang does not even set the `5` its callee
never reads, and the call refuses the `2.5`, since the prologue proves one
general register named and the call passes none. `ninth`'s callers refuse every argument past
`n`. Where the body reads the named stack argument, the prototype holds it,
the named list is whole, and no warning is given (`judge_named_stack`, run
once the prototype is recovered, each stack parameter taking its whole
eight-byte slot, System V's eightbyte and AAPCS64's rounded stack argument):
`f7` that reads `g` prints `a6` at `stack:8`, and a call binds `7` to it, and
so does one whose `g` is an `int`. `tests/stages/kuna-varargsave.xml` checks two folded functions, the two refused
shapes and the option off. Windows x64 and every other target are untouched.

On AArch64 (`kuna_varargsave.rs (fold_aapcs64)`, an `AARCH64:`
language under no Windows compiler spec, whose image is not Apple's) the
prologue has no guard. gcc's `va_start` (`aarch64_setup_incoming_varargs`)
stores the incoming general registers from the first unnamed one to `x7` into
slots that end at the entry stack pointer (`__gr_top`), `x(k)` at
`-8*(8-k)`, and, when the prologue has them, the
vector registers from the first unnamed one to `q7` into 16-byte slots that
end where the general area, rounded up to 16 bytes, begins (`__vr_top`), `q(j)`
at `__vr_top - 16*(8-j)`, as one 16-byte store or two 8-byte halves (gcc
stores halves when it addresses the slot through another register, as jansson's
`error_set` does): gcc's `report(int tag, const char *fmt, ...)` stores
`x2`..`x7` at `-0x30`..`-0x8` and `q0`..`q7` at `-0xb0`..`-0x40`. The stores are
looked for in the entry block and the straight line of blocks after it, and
both runs must be contiguous and end at `x7` and `q7`. gcc adds an immediate to
the stack pointer through a temporary it copied the immediate into, so here the
frame walk also takes a constant through a copy or an extension
(`copied_constant`). The fold is refused when a load reads a saved slot, or a
pointer into a saved slot or at either area's top (the entry stack pointer, or
`__vr_top`) is put to any use but one: storing exactly a top into a frame slot
outside the areas, the `va_list` field it fills (an inline `va_arg` adds
`__gr_offs` to `__gr_top` and loads through the sum). A pointer into the middle
of a saved slot is refused wherever it is stored, because the reload of the
slot it was spilled to is not followed. A load of such a field is a raw top:
it may be stored again or returned, it is followed past a call's INDIRECT
whatever the call's effect, since heritage gives a register the model says
the call kills an INDIRECT creation that reads nothing, so an INDIRECT that
reads the value is an effect nobody stated and the value may reach a later
reader (jansson's `error_set` copies its `va_list` through `q0` and `q1` for
`vsnprintf`, whose model kills `q0` but not `q1`, and the `q1` past the call
reaches the next call's trial, so its fold is refused, fixture
`varargsave_vacopy_aarch64`; `varargsave_vrtop_aarch64` hands that `q1` to a
helper that loads the `q7` save slot below `__vr_top`, which a fold would
have deleted), and a call that takes it needs the proof
below, stored or not, so a `va_arg` that reloads `__gr_top` (at `-O0`, or after
passing `ap` to a call) is refused. A call that takes a `va_list` and another
frame address may write that address (a `va_copy` done by a helper), so the
span from that address up to the next save slot or field, and at least 32
bytes (a tracking rule, not a claim about what the callee writes; it can end
above the entry stack pointer), counts as fields too, wherever in the object
the copied `va_list` sits, and a `va_arg` on them is refused. A store that is
not one of the matched register saves and can overlap a saved slot, whether
its address is a constant offset or one the frame walk cannot resolve (an
index added to the stack pointer), refuses the fold, because the printed
`va_start` builds a new save area that would not take it. A load through an
address the walk cannot resolve refuses it too, since it may read a saved slot. The
body must store `__gr_top` into a field, as `va_start` does. Two uses stay
allowed, because a register still holds the value when the first heritage pass
lists every argument register as a call's trial input: a top (the value the body
stored into a field, computed for the call or reloaded from a field) may be the
input of a call in a general argument register only where that register is
proven no argument of the call, and a top may be returned. The proof (`leftover_proven`) needs a
direct call whose callee has an arity-sound recovered prototype with no
parameter at the register, a body whose entry decode never reads the register
(nor hands it on to a direct call whose callee, in turn, states that it takes
none of it), and a first-pass trial for it that the fold then marks inactive,
since the store of the top that kept it from looking like an argument is gone.
Anything else is refused and the fold with it: a call through a pointer
(libtiff's error handlers), a callee whose prototype is only recovered without an arity claim, a
variadic callee whose register save stores the register, a callee that reads
it, a body the decode cannot answer for, and any callee decompiled after its
caller. Folding without the proof would leave a call that may read below the
top as its argument with its save area deleted from the facts. The fold is also refused when the stack pointer is
realigned. A `va_list` handed to a callee (`vsink(tag, fmt, ap)`) is not a read
the body does: the recovered `...` stands for what `va_start` saved, as on
System V. The five `va_list` fields gcc's `aarch64_expand_builtin_va_start`
stores (`__stack` at `f`, `__gr_top` at `f+8`, `__vr_top` at `f+16`,
`__gr_offs` and `__vr_offs` at `f+24` and `f+28`, the last two as two 4-byte
stores or one 8-byte one) would point the tops at save slots the folded C no
longer writes, so a `va_list` forwarded to a callee would read garbage when
the C is recompiled. In each block that stores all five at one frame object
(a `va_start` may follow an early return, and a function may start several
lists), `__stack` the entry stack pointer (a positive offset means a named
argument on the stack, which the recovered prototype does not account for, so
that block is not matched and the fold is refused), `__gr_top` zero,
`__vr_top` the value the layout gives, and the offsets the constants the saved
registers give (`-8*(8-n)`, and `-16*(8-m)`, or zero with no vector save; gcc
moves each offset into a 32-bit register first, which the matcher sees through),
and no other operation may read or write any byte of the 32-byte object between
the first and the last of the five stores (a load or a store at a frame offset
that overlaps the 32 bytes, a load or a store through an address that is
neither a frame offset nor a constant, such as `ap+24+index`, and a call there
all refuse; a load or a store at a frame offset outside the object, or at a
constant address, does not), since the rewrite moves them all to the `__stack` store, the fold
destroys the four stores after the first and turns the `__stack` store into a `CALLOTHER` of the built-in `va_start` user-op (`BUILTIN_VA_START`)
that writes the 32 bytes of the object, so the copy gcc makes to hand the list
to a callee still reads it. It prints as the statement
`va_start(*(va_list *)&v1,a1)`: the `va_list` object and the last named
parameter. The recovered prototype holds the layout's named registers, `x0` to
`x(n-1)` and `v0` to `v(m-1)`, even where the body never reads one, so a
recompiling compiler, which counts the prototype's registers, rebuilds the same
`__gr_offs` and `__vr_offs` and the save area itself; the project header
includes `<stdarg.h>` for `va_list` only in an export whose printer emitted a
folded `va_start` initializer (a flag the printer sets, not a search of the C
text), and no fold happens in an AArch64 export that holds a function named
like a stdarg macro or type (see the emission chapter). The object and each copy of it are each
one 32-byte frame variable (`kuna_varargsave.rs (coalesce)`; every 32-byte run of
copied words is one, so a list copied to two places, or a copy copied again,
gets one per run), and the type pass
types the op's output as the symbol already at the object, so a debug-info
`va_list` needs no cast. The fold is refused when a store of
`__gr_top` into a field stays outside a matched site (a shape the matcher does
not know, or two objects matching in one block), since it would point at a save
slot the fold no longer writes. When it
matches, the save stores are destroyed, so the unnamed general and vector
registers are not parameters, and the prototype ends in `...`:
`int report(int a0,unsigned char *a1,...)` where it printed eight parameters,
whose callers then failed with too many or too few arguments. Apple's arm64
ABI passes variadic arguments on the stack, so its images are left alone. The
fold also keeps the stores, with a warning that names the reason, when the
prototype is locked without `...` (the printed `va_start` needs a variadic
function, and a locked input list cannot gain the `...`), and when the function
or one of its callees is named `va_start`, `va_arg`, `va_end`, `va_copy` or
`va_list`, which the header the fold needs would turn into a macro or type; both
are decided before any store is removed.
AAPCS64 leaves the frame layout open, and clang allocates both save areas as
ordinary stack objects, which this does not match, so a clang build keeps its
parameters. A `va_copy`'s destination is a `va_list` field too: a value loaded
from a field and stored into another frame slot makes that slot a field, so a
`va_arg` on the copy that reloads its `__gr_top` is refused like one on the
original.

### (kuna) A Windows x64 argument register spilled to its home slot (`kuna_homespill.rs`)

(kuna) On Windows x64, an `x86:LE:64` language under the `windows` or
`clangwindows` compiler spec, a function that stores an argument register's
incoming value into the home slot the convention reserves for that register
takes that argument. This is always on and inert on every other target
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_homespill.rs (record)`).
Every Windows x64 call leaves 32 bytes above the return address, one 8-byte
slot per argument register: `RCX`/`XMM0` at entry `RSP+0x8`, `RDX`/`XMM1` at
`+0x10`, `R8`/`XMM2` at `+0x18`, `R9`/`XMM3` at `+0x20`. Unoptimized MSVC, gcc
and clang store each declared parameter there at its declared width (`mov
byte ptr [rsp+0x20],r9b` for a `char`) and read it back from the slot. The
slot is in the caller's frame and nothing reads it after the return, so a
parameter the body never reloads leaves only a dead store, which is gone
before `ActionInputPrototype` scores the inputs: `int f(int a,int b) { return
0; }` printed `f(void)` while its callers printed `f(1,2)`. How many
parameters survived also depended on which reloads stayed live, so a fact
about another function could take them away: a caller that reloaded its
home-slotted `char` only to pass it as the fifth of nine arguments printed
`void` once a `prototype` assertion declared that callee with four.

`record` runs from `ActionHeritage` right after the first heritage pass, when
the registers are in SSA form and the stack is not: a spill is still the raw
`STORE` of an incoming register, or of its low piece (`SUBPIECE` at offset 0,
through copies), to the entry stack pointer plus a constant, which is read back
through copies and constant additions and subtractions, so `push rbp; mov
rbp,rsp; mov [rbp+0x10],ecx` reaches `RSP+0x8`. It notes the register and the
stored width when the constant is that register's own home offset and no other
store of the function writes any byte of that slot; a slot the function also
uses for something else says nothing (MSVC /O2 keeps locals in home slots, and
one such function in a C++ crackme spills `rdx`, which its only caller never
sets, and then keeps a local in the same slot). `mark` (`kuna_homespill.rs (mark)`), called by `ActionInputPrototype`
once the input Varnodes are registered as trials, makes the trial covering each
noted register active, or registers an unreferenced active trial at the stored
width when none does; `fillin_map` keeps it and the unreferenced-trial path
gives it a fresh input Varnode. The parameter takes the stored width, so four
spills of `ecx`, `edx`, `r8d` and `r9b` print `(unsigned int a0,unsigned int
a1,unsigned int a2,char a3)` where the unreferenced fillers printed eight-byte
integers. A store of one argument register into another's slot (the CRT's
`_NLG_Notify` lays a record over the home area), of a value the function
computed, or of a callee-saved register (MSVC /O2 saves `rbx` and `rsi` in home
slots) is not noted, the function's model must still accept the storage
(`possible_input_param`), and a declared prototype for the function itself
skips the recovery as before. A variadic function's register save is not noted
either (`kuna_homespill.rs (vararg_save)`). Every compiler stores the whole
registers that may carry varargs, from the first unnamed argument's slot
through `R9`'s, and `va_start` takes the address of that first slot; gcc also
stores them in a variadic function that never calls `va_start`, leaving the
named parameters' slots unwritten when it optimizes. So when the address of a
home slot is used other than to load or store through it (`va_start`, or an
out-parameter pointer into the slot), the run of whole-register spills that
starts at such a slot and reaches `R9`'s slot is a save of varargs, and when no
slot's address is taken, so is a run that reaches `R9`'s slot above slots the
function never writes. A narrower spill, such as zlib's `uncompress` storing
`r9d` and passing the slot's address as `&sourceLen`, stays a parameter.
Without this, `int f(const char *fmt,...)` printed four parameters, and gcc's
`snprintf.constprop.0` filled `r8`, which it never reads, below the `r9`
vararg. An unoptimized variadic function that never calls `va_start` still
shows its four registers: its prologue is that of a function declaring them.
Call sites are untouched, except where a rule
that reads the callee's recovered parameter list now finds the register in it:
`protoorder` states the spilled parameter's type to callers, so a constant
passed in it prints as that type (`__DestructExceptionObject(a0,1)` where the
low byte of a leftover register was merged in before). `tests/stages/kuna-homespill-win64.xml`
checks the spills, the refusals, both variadic saves and an asserted callee;
`decompiler/crates/kuna-cli/tests/homespill_assert.rs` checks that a
`prototype` assertion repeating the callee's own declaration changes only that
call on `decompile-all` and in the `decompile-project` header.

### (kuna) `callbacktype` — the prototype of the slot a callback is passed to

`protoorder` carries a callee's types out to its callers and `calleevote`
carries the callers' types back in. Neither reaches a function that no call
site names. A `qsort` comparator, a `signal` handler, a `pthread_create` start
routine is reached only through a pointer, so its own body is all it has, and
the body of a comparator that never dereferences past the first word gives
`int sub_3a72(unsigned long *a0, unsigned long *a1)` where the program declares
`int (const void *, const void *)`; a handler that ignores the signal number
gives `void sub_1100(void)` where the program declares `void (int)`.

The library declares both, and kuna already resolves the library's own
prototype at the call site — the call renders `qsort(dat_d148, dat_d150, 0x10,
sub_3a72)`. `callbacktype` (values `on|off`, default `on`;
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callbacktype.rs`) reads the
argument in that fourth slot as what it is: a declaration of `sub_3a72`. The
driver is `callback_park_round` in
`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs`, and like `protoorder` and
`calleevote` it lives only on the callee-first whole-binary pass.

**The slot table.** `SLOTS` names 23 library entry points that declare a
function-pointer parameter (`qsort`, `bsearch`, `lfind`, `lsearch`,
`signal`, `__sysv_signal`, `bsd_signal`, `sigset`, `atexit`, `on_exit`,
`pthread_create`, `pthread_once`, `pthread_key_create`, `pthread_atfork`,
`scandir`, `scandirat`, `ftw`, `nftw`, `tsearch`, `tfind`, `tdelete`,
`tdestroy`, `glob`), each with its OWN parameter list and which of those
parameters is the callback. The entry point's list is what the prototype model
is asked for storage (`kuna_protoorder::model_storage`), so the argument
register of the callback slot comes from the program's calling convention
rather than from an architecture table. Three names are deliberately absent:
`sigaction`, whose handler is a structure member and not an argument;
`__cxa_atexit`, because glibc's `<stdlib.h>` rewrites `atexit(f)` into
`__cxa_atexit(f, 0, __dso_handle)` with `f` cast from `void (*)(void)` — taking
that slot's declared `void (*)(void *)` literally would give every `atexit`
handler in a glibc program a parameter its source never wrote; and `qsort_r`,
whose C libraries disagree about where the callback goes. glibc and musl pass
the comparator fourth and its data pointer fifth, while macOS and FreeBSD
before 14 pass an opaque `thunk` fourth and the comparator fifth. The imported
name does not say which library the image links, and a declaration taken from
the wrong one would land on whatever the caller passed as its data pointer.

**Recording.** During the callee-first pass the driver sets
`Ledger::recording`, and after each decompile `record` files, per caller, every
constant a declared callback slot carried: the CALL's input at the slot's
storage, resolved through the forms a global address takes on the way to a call
(a plain constant, the `PTRSUB` off the constant spacebase a `&DAT_3a72` is
built as, and the copies, casts and zero-extensions between them). Anything
else — a load, a phi, arithmetic on a base — is not one address and is not
recorded. Of the addresses it did record, `record` also files the ones this
body used somewhere no callback argument accounts for: every operation that
consumes the address is such a use unless it merely carries the value along (a
copy, a cast, the `PTRSUB`, a phi, the `INDIRECT` a call leaves behind) or it is
one of the callback arguments just filed. The same decompile files what the
function's own body proved about ITSELF, once: whether it hands back a value it
computed, the storage of every input its own recovery found and of the output
it recovered, the low bytes of that output any returned value can set (from the
non-zero masks of what its live RETURNs hand back), and — when it hands back
nothing of its own — what the calls its RETURNs are reached from leave in the
return register, and the parameter and return types its signature printed.
Every decompile also files, for each direct call whose
returned value it uses, the part of the return storage that call site reads
(the low bytes holding every bit the body consumes of the call's output), and
for every direct call, its callee, how many arguments it passes and whether
anything consumes its result. The recording covers the whole run before the
park round -- the first pass, `calleevote`'s rounds and the convergence pass --
and is filed per caller: a function decompiled again replaces the callback
arguments its earlier body filed instead of counting them twice, and adds its
direct calls to the earlier ones, so whichever body the driver keeps, every
call it prints is on file.

**Deciding.** The park round runs LAST: after the callee-first pass,
`calleevote`'s rounds and the convergence pass, when every other function has
printed what it prints with the option off. `Ledger::decided` folds the run's
facts per address: which slot declared it, how many distinct call instructions
carried it, whether two slots disagreed, and whether any body that registered it
also used it elsewhere. The driver then parks the declaration
(`Architecture::set_function_prototype_pieces_at`, the seam `protoorder lock`
uses and `ActionDefaultParams` reads a declared prototype from) and decompiles
that function again -- and only that function. A park changes the parked
function and nothing else: no caller is decompiled again, so every caller keeps
its own parameter and return types, its casts and the call it printed. That
call was recovered without the declaration, so where it contradicts the
declaration the park is refused instead (below). A declaration that is exactly
the signature the body already printed -- the same parameter types in the same
order, the same return, no `...`, as a `pthread_once` routine recovered as
`void f(void)` is -- is not parked at all (trace token `body-agrees`): it would
change nothing but the cost of decompiling the function again. Unlike
`calleevote`, this moves the callback's ARITY, and it has to: a handler that
never reads `edi` has no parameter for a vote to retype.

The parked list is closed (`first_var_arg_slot = -1`), not the floor
`protoorder` parks, because it is a declaration rather than a partial recovery;
the function prints without a `...`.

On a successful park the statements the run made about that function leave the
tables its own redo would read them from: `protoorder`'s recovered parameter
types and `calleevote`'s decision would otherwise still type the parameters the
declaration now fixes, and a parked callback that calls another parked one (a
comparator that returns another comparator's result) reads both.

**What is refused.** A declared prototype outranks this one and the park is
declined for it — DWARF, a user `--assert`, the library tables, and, under
`--option protoorder lock`, the callee's own recovered prototype, which the
first pass parked in the same place. Two callback
slots that disagree about the same address decline it. So does an address that
reaches somewhere the recorded callback arguments do not explain. Two walks
answer that, because neither is enough alone. The driver asks the image: the
function must not be in `open_function_entries` (not exported, not the entry
point, not a pointer-width word of a loaded section, not a Mach-O chained-fixup
or dynamic-relocation target), every address-taking cross-reference
(`CallGraph::address_taken_refs`) must sit in a function that handed it to a
slot, and there must not be more of them than there were callback arguments — a
comparator also stored in a dispatch table is not declared by the `qsort` call.
That walk counts INSTRUCTIONS, and one hoisted `lea` can feed two registrations,
so the recorded bodies answer for the uses: an address a registering body also
used somewhere no slot accounts for is refused, which is what keeps
`signal(SIGINT, f); atexit(f);` from declaring `void (int)` on an `f` that takes
nothing. The value is followed from wherever it is materialized through
whatever only carries it — copies, casts, the `PTRSUB` a global address is built
as, a phi, the `INDIRECT` a call leaves behind — and every operation that then
consumes it counts. So a handler registered with `signal` and then called
through a phi that may also hold another function is refused, and so is one
whose register is also written into a global or an address-taken local, even
when that body never reads the copy back: memory the image walk cannot follow
is somewhere else the address went.

The body's own recovery is then held to the declaration in both directions
(`body_contradicts`), because a closed list and a declared return are exactly
right or they fabricate something.

- A recovered input list LONGER than the declaration refuses it: an input the
  body's own recovery found past the list would be dropped at every direct call
  site and read uninitialized in the body — which is what a three-argument
  function cast into `qsort`'s slot is. The one-sided entry walk `calleedeadarg`
  caches (`kuna_protoorder::reads_past_the_list`) then asks whether the body
  READS the argument register one past the declared list before writing it. That
  walk sees reads, not liveness: a body that forwards its arguments — a tail
  call, a jump — passes the register on without reading it and states nothing,
  which is why the recovered-arity refusal is the one that holds a forwarder.
- A recovered list SHORTER than the declaration refuses it when anything calls
  or tail-jumps to the function directly (`CallGraph::called_directly`: any call
  or jump cross-reference, from another function, the function itself, or code
  no function owns). The closed list materializes the missing argument at every
  such site out of whatever the register last held, so `signal(SIGALRM,
  (void (*)(int))cleanup); ... cleanup();` on a `void cleanup(void)` would print
  `cleanup(v2)` after an invented `v2 = 0x2006;`, and a one-pointer scorer cast
  into `qsort`'s slot and also called directly would pass `qsort`'s element size
  as a second argument.
- With NO direct call site the shorter list is parked, by design. The declared
  slot is then the only thing that ever calls the function, so it is the only
  evidence of how it is called, and the binary cannot tell `void h(int unused)`
  from `(void (*)(int))cleanup`: C handlers conventionally declare the parameter
  and ignore it, and on the 444 decbench slices every parameter this shape adds
  is one DWARF declares. The added parameter is read nowhere, so `--json`
  exports it as an `arg` with empty `line_numbers` and `addresses`.
- A recovered input that is not inside the storage the declaration gives its
  position refuses it, whether or not anything calls the function directly. The
  count can be right and the width wrong: a `struct ctx *` routine cast into
  `signal`'s `void (*)(int)` reads all eight bytes of the register the slot
  declares a four-byte `int` in. Declared, its body would rebuild the pointer as
  `CONCAT44` of the declared half and a register nothing set, and a direct call
  would print `cleanup((int)G)`; a `long` handler called directly with a value
  that does not fit in 32 bits would pass a different number from the
  program's. Each input is held to its own position, so a list whose registers
  are out of the declaration's order is refused as well.
- A `void` slot on a body whose every live RETURN hands back a value it computed
  refuses it.
- A value-returning slot on a body that computes no value refuses it: the
  register's leftover would print as an invented return expression — the high
  half of a `void *` that a tail-called `puts` never wrote reads as a global
  that is not in the image, and a body that never writes the register returns
  an unset local. What counts is the value, not the body's own recovered
  prototype. A comparator ending `return strcmp(a, b);` recovers `void` on its
  own because nothing in the program reads its result, yet `strcmp` leaves its
  declared `int` in the register for `qsort` to read. So each live RETURN is
  traced to the direct CALL it is reached from (`call_return`), and the machine
  code from that CALL to the RETURN is read one instruction at a time
  (`straight_to_return`) — from the image, because the p-code of a body that
  returns nothing has already dropped any write to the return register as dead.
  The path has to be a straight line (fall-through and unconditional jumps, no
  other call) that writes no byte of the callee's DECLARED output, and that
  output has to cover every byte of the storage the slot's return is given. A
  `jmp` to another function is the empty path; `call strcmp; leave; ret` and
  `call strcmp; addl $1, n(%rip); ret` are straight lines. `pthread_create`'s
  `void *` over a tail-called `puts`'s four-byte `int` is not covered and is
  refused. A value that reaches the RETURN through a join (`if (r) return r;`
  over two calls) or past a conditional branch (a stack protector's check) is
  not proved either, and is refused: the proof is kept to a shape that cannot
  be wrong. The rule is about the machine, not the source: a `void` function
  cast into `glob`'s `int` errfunc slot that ends in a tail-called `fprintf` is
  parked `int` and returns that call's value, which is what `glob` receives and
  what IDA prints for it.
- A value-returning slot refuses a value wider than the storage its declared
  return is given — the body's own computed output, or the declared output of
  the call the proof above traced it to. The computed output is measured by the
  bits its value can set, not by the storage its own recovery gave it: every
  32-bit write on x86-64 zero-extends into the whole register, so an `int`
  comparator ending `movzbl %al,%eax; cmovl %edx,%eax` (coreutils'
  `compare_ranges`, which DWARF declares `int`) recovers an 8-byte `rax`
  output whose upper half is provably zero, and it is parked. That exception
  holds only when nothing calls the function directly. A `long` comparator cast into
  `qsort`'s `int (*)(const void *, const void *)` would subtract in the low half
  only, and a direct caller that prints the whole result would read its high
  half back as `CONCAT44(dat_4, ...)`, a global that is not in the image. The
  same holds when the `long` is what a tail-called `strtol` leaves. A narrower
  value a CALL left is the case above: the callee's declared four bytes do not
  cover a `void *`, and the park is refused.
- A value-returning slot refuses a value the body COMPUTES that is narrower
  than the declared return, unless the bytes above it are provably zero at
  every RETURN. The declaration prints the whole declared return, so those
  bytes stop being invisible, and a byte write says nothing about them: clang
  compiles a `signed char` comparator to `mov (%rdi),%al; sub (%rsi),%al; ret`
  and a `bool` start routine to `cmpq $0,(%rdi); setg %al; ret`, and declared
  `int` and `void *` they printed
  `CONCAT31((undefined3)((unsigned int)v1 >> 8), ...)` and
  `(void *)CONCAT71(v1, ...)` with `v1` never set. gcc compiles the same
  comparator to `movzbl (%rdi),%eax; sub (%rsi),%al; ret`, whose upper bytes
  the `movzbl` cleared, and it is parked. The body's p-code cannot answer
  this: its own recovery returns the narrow value, and the write that cleared
  the rest was dead to it. So the machine code is walked from the entry over
  every path (`zero_at_every_return`), each byte of the declared return held
  zero only where every path into an instruction agrees: a constant with a
  zero byte, a zero-extension, an `and` with a zero byte, an `xor` of a
  register with itself, and every 32-bit write on x86-64, which the processor
  specification writes as a zero-extension into the whole register. A call
  clobbers the register, a call the body's own flow does not continue past
  ends the path, a conditional move (whose p-code branches to the next
  instruction) is walked both ways, a write inside an instruction whose p-code
  branches within itself (a `rep` prefix) is held to what the byte already was,
  and an indirect branch, an undecodable instruction or more than 4096
  instructions refuse the park. So
  an `int` routine cast into `pthread_create`'s slot is parked and prints
  `return (void *)(unsigned long)(puts(a0) + 1);`, and `xor %eax,%eax` before
  a `setg %al` is parked as well. Bytes above the value that the body sets to
  something other than zero refuse it too, unless its own recovery already
  returns them: `mov (%rdi),%eax; test %eax,%eax; setg %al` recovers a
  four-byte return that prints the same `CONCAT31` with the option off, and a
  `void *` slot adds only the upper half the 32-bit load cleared.
- A direct call that its caller already printed in a way the declaration
  contradicts refuses it (`Ledger::direct_calls_disagree`, trace token
  `direct-call-disagrees`), because that caller is never decompiled again: a
  call that passes another number of arguments than the declaration lists, or
  that uses a result the declaration does not return. A clang -O0 bsearch helper
  that leaves the `idiv` remainder in `rdx` before calling its comparator
  prints that remainder as a third argument; a clang -O2 wrapper that forwards
  its own two argument registers to a comparator untouched prints the call with
  none. Parking either would leave a printed call and a printed prototype that
  disagree. A call that ignores a result the declaration does return prints the
  same under either prototype and does not refuse it. Every function the image
  shows calling or tail-jumping to the callback (`CallGraph::direct_callers`,
  the callback itself included) must have been decompiled by the run, since
  what an undecompiled caller would print is unknown; a call from code no
  function owns refuses it the same way (`caller-not-seen`).
- A direct call site that reads more of the return register than the declared
  return holds refuses it, whatever the body says. A `long` comparator that
  returns a zero-extended comparison writes only `eax`, so its body is no wider
  than an `int`; the call that hands the whole `rax` to `printf("%ld")` is what
  says otherwise, and declared `int` that call would print
  `CONCAT44(dat_4,zcmp(..))`. The same read refuses a comparator whose result
  another comparator returns straight through its own `ret` (ptx's
  `compare_words` under `compare_occurs` at -O2): the outer one hands on the
  whole register, and declaring the inner one alone would leave the outer one
  returning a variable no path through the call sets. The outer one is refused
  in turn, because the value it hands back on that path is a call's full
  register, which nothing bounds.

A function this run never decompiled has no body facts at all, and nothing is
parked on it.

Because the escape question is answered by a cross-reference walk that reads one
instruction at a time, an architecture whose code builds an address from two
(AArch64 `adrp`+`add`, MIPS `lui`+`addiu`, ARM `movw`+`movt`, i386 PIC) has no
answer and nothing is parked. Everything is inert where there is no callee-first
pass: `kuna decompile`, a run narrowed by `--addr` or `--functions`,
`decompile-project --stream`, `--option protoorder off` and `--jobs N`. A
`--jobs N` run that does not name the option parks nothing, and its stderr note
says the run lacks the callee-first order this option rides; naming it
(`--jobs N --option callbacktype on`) is refused, the way `--option protoorder`
is. Of the other inert surfaces, two say so on stderr (`warn_protoorder_inert`,
shared with `protoorder`): `decompile-project --stream` and `decompile-graph`. `kuna decompile` does not,
and neither does `protoorder` there — it forks one `decomp_dbg` per function,
which is a surface neither option has ever reached.
`KUNA_CALLBACKTYPE_TRACE=1` prints every decision and its reason on stderr.

### (kuna) `calleevote` — the type every caller passes

`protoorder` carries what a callee's own recovery found to its callers. Nothing
carried anything the other way, so a function that only forwards, compares or
stores a pointer kept `void *` or `long` while every one of its callers held a
named record or a `char *` for the same value. `calleevote` (values
`off|types|fields`, default `fields`;
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleevote.rs`) closes that
direction on the one surface that decompiles every caller: the callee-first
whole-binary run `protoorder` drives (`decompile-all`, `decompile-project`). The
driver is `callee_vote_rounds` in `decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs`.

**Recording.** During the callee-first pass the driver sets
`Ledger::recording`, and after each successful decompile `record` files two
things on `Architecture::kuna_calleevote`: the function's own recovered
parameters (storage and type), and for every direct CALL it makes the callee's
entry, the call instruction and, per argument slot, the storage the recovery
finalized (`FuncCallSpecs::final_input_storage`) with the HighVariable type the
caller gave the value. A function with a declared prototype, a `...`, an
input-locked prototype, or a hidden, indirect-storage, `this` or type-locked
parameter files no parameters and is never voted on. A later decompile of the
same function replaces the calls it recorded; its parameters stay those of the
first decompile (below). The ledger also keeps, per caller, the callees it
filed calls under (`Ledger::called`), so replacing or forgetting one function's
calls reads only those callees' lists. Scanning every recorded call instead
made the recording quadratic in the number of functions.

**Knowing every caller.** The claim is about the whole program, so it is
checked against the call graph, not against what the decompiles happened to
see. `CallGraph::direct_call_sites` lists, for a function, the address of every
direct call and tail jump to it from another function, and answers "unknown"
when the reference walk sees its address taken in code (a data reference), or
when `open_function_entries` names it.

The reference walk reads one instruction at a time, so it sees an address
taken in code only where a single instruction carries all of it. That holds on
x86-64, where code takes a function's address with a RIP-relative `lea` or an
immediate. It does not hold elsewhere: AArch64 takes every function address in
code as `adrp`+`add`, MIPS as `lui`+`addiu`, ARM as `movw`+`movt` or a literal,
PowerPC and RISC-V as a high and a low half, and i386 position-independent code
as a base register plus an offset; the walk finds no reference from either
half, so a callback that is also called directly would count as closed. On
every architecture but x86-64 `open_function_entries` therefore names every
function, and nothing is stated. Two kinds of x86-64 image are open the same
way: a relocatable object, whose sections the loader lays out itself, so the
walk classifies no data reference and a stored callback is a relocation
against a zero word; and an image whose sections hold none of its entries (no
section headers).

Otherwise a function is open when its address is stored in the image: as a
pointer-width word at an aligned offset (a multiple of the pointer width) of
any section the image loads, code sections included (a const ops table placed
in `.text`); a Mach-O
chained-fixup rebase target; the target of a dynamic relocation; an exported
symbol; or the entry point. A section is one the image loads by its
`SHF_ALLOC` flag on ELF, never by its address, since firmware loads code at
address 0. A word that merely happens to equal an entry leaves that function
open, which only means nothing is stated about it. What the scan cannot see is
an address stored in any other shape: a pointer-width word at an unaligned
offset (a function pointer member of a packed struct, in an image with no
dynamic relocation for it; a position-independent image has one, which is
seen), or an offset added to another address at run time (a 32-bit offset
table, a relative C++ vtable, a self-relative pointer). A callback reached
only that way and also called directly can still be voted on. A function is decided only when its recorded
calls from other functions are exactly the listed addresses: a caller that
failed to decompile, or a call the walk found and no decompile reached, states
nothing. A self-recursive call is not a vote.

**The decision** (`decide_ledger`). A parameter is a candidate when the callee
typed it only as a pointer to nothing (`void *`, `undefined1 *`), a
pointer-width integer, or a one-field synthesized record (below). It takes a
type when every call passes the argument in exactly the storage the callee
recovered it in and every call passes the SAME committed pointer: a pointer to
a named record or union that carries its layout (a synthesized `struct_N` the
layout ledger shares, a record a program declares), a `char *` or a `char **`.
A `signed char *` or `unsigned char *` is a character pointer too (chapter 01
gives DWARF's those character types). Callers that disagree only in the sign of
that character, one passing a `char *` and another the same value cast to
`unsigned char *`, agree on `char *` (`same_but_character_sign`); with no
`char *` among them they state nothing.
A name with no layout behind it is not a commitment: the `FILE` shell
`libctypes` interns says no more about the object than `void *` does, and the
refusals below that read the pointee's members have nothing to read, so a
`FILE *` is voted only where the shell carries its fields
(`libctypes glibc`, the default on an x86-64 glibc ELF; never under `opaque`).
That is how a callee comes to take the libc pointer every caller passes: over the
decbench corpus the `glibc` layouts give 171 debug-info parameters their true
libc pointer type this way and 22 a wrong one, the wrong ones where the caller's
own variable is a slot it reuses for the libc record and for something else
(coreutils `copy_attr`'s two path parameters become `stat *`). Two types are the same when they are
one factory entry or have the same name and shape down the pointer chain; a
layout comparison alone would equate two records that merely have the same size.
Under `structheadless` a record the callee synthesized from reads past
its start is a candidate too, but only for a type the callers state from
outside the recovery -- a `char *`, a `char **`, a record a program declares --
and never for another function's synthesized record, which is one more partial
view of the object (`decide_ledger_under`). `tail`'s `parse_obsolete_option`
reads only `argv[1]` and `argv[2]`, so its first decompile under the option
takes a record; its one caller passes `main`'s `char **argv`, which replaces it.
Letting a caller's synthesized record replace a headless one too was measured
to spend the redo budget below on record-for-record swaps (tar `-O2
-fno-inline`: twelve declined redos against four) and cost `decode_timespec`
its `char **`.

**The vote.** Each function whose statement is new is decompiled again, in plan
order, so a redone callee states its types again before a redone caller reads
them. `seed` copies the statement onto the `Funcdata` at the same two seams
`protoorder` seeds from, and `ActionInferTypes::buildLocaltypes` offers it as one
more vote for the function input in that storage, ahead of the `ptrfromuse` and
`charptr` candidates (`input_vote`). It replaces the fold only where the fold
says no more than "a pointer-width value", and it is refused where the callee's
own uses disagree: the family refusals `protoorder` applies to its own votes
(`kuna_protoorder::input_refuses` — an integer operation on the value, a pointer
difference included; a family member that is type-locked, a global or frame
memory; a class conflict at another call; a load or store that does not land on
exactly one member of the record, which includes a read of bytes the caller's
record only covers with filler). Only the value's own family is checked: a
pointer the function derives from it (loaded from a field, or returned by a
call it is handed to) is not, so where the callers' record is smaller than
what the function reaches that way, the printer indexes past it as an array of
records (`*(unsigned long *)v1[1].field_0x0 = a1;` for a store at `v1 + 0x10`
into a 16-byte record), which is the same memory. A `char *` vote is also refused when the
callee stores a constant wider than a byte through the value: the printer
would spell `*(unsigned int *)(a0 + 0x34) = 0xffffffff` through a `char *` as
four character stores (`a0[0x34] = '\xff'; ...`), which is the same memory
but no longer reads as one store. A `char **` vote is refused the same way one
level down: every pointer-width value the callee loads through the value or
stores through it takes `char *`, so a constant wider than a byte stored
through any of those refuses it (`add(&cfg, path)` storing a new node into the
record and then writing the node's words; `kuna_protoorder::splits_a_wide_constant`).
A `char *` vote is refused, too, for a value the callee merges with a non-zero
constant, or that it -- or an address it derives from it by adds, pointer
arithmetic, copies, casts or merges, but not a difference of two pointers, which
is a number -- compares with, adds to or subtracts from a constant that resolves
to read-only memory (what the printer would render as a literal) and is not a
string literal kuna recovered, or adds the negation of one (`p - (long)table`,
which would print `&a0[-0x2030]`); the walk visits at most a budget of derived
values and refuses the vote when it runs out, so a comparison a dozen adds and
merges away is still seen
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleevote.rs
(prints_a_table_as_a_literal)`, which reads `kuna_charptr::constant_is_string`).
The constant would take the `char *`, and the printer renders the readonly
bytes there up to the first zero as a string literal: a 16-byte table with a
zero in its third byte came out `return a0 == "\x01\x02";`, a literal that is
both cut short and a new object, where `bool is_table(long p) { return p ==
(long)table; }` is passed only strings. This is a strict output fix and holds
for every vote the input fold takes, `callerptr`'s included.
A pointer to a pointer that some caller passes as the address of one of its
own frame objects (`&v4`) types that one object, not what follows it in the
frame: a caller keeping a record whose first member is a `char *` passes
`&cfg` as a `char **`. Such a vote is refused when a callee load or store
through the value is not wholly inside that one pointer, or is stepped.
The bound compares offset to pointee size minus access width, so an overflowing endpoint
cannot fit (`reaches_past_the_pointee`); `drop(&cfg)` reading `cfg->head` keeps its
own type, and `advance(&cursor)`, which only reads and writes `*cursor`, takes
`char **`; refusing every frame address instead was measured to lose 17
functions whose out-parameter is a real `char **` (`parse_line (char **keyword,
char **arg)`). A callee that only reads the first member (kmod
`cfg_kernel_matches` reading `cfg->kversion`) cannot tell the record from the
pointer and takes `char **`. Any vote is refused for a value the callee adds
to an address as an index (`((char *)0x1018)[a0]`, a constant the recovery
took for the pointer), where a pointer type would print as a cast at every
use (`indexes_a_pointer`). A value the callee only hands to a parameter
declared `void *` is NOT refused: that is what a wrapper around `memcpy` or
`fwrite` does with the `char *` its callers pass (`dired_outbuf`,
`samedir_template`), and refusing it was measured to lose 28 functions to gain 3.
The three it would have kept are gnulib's `xmemdup (void const *p, size_t s)`,
whose callers all happen to pass strings. The redone
functions record their calls again and the decision repeats, up to three
rounds, so a wrapper passes on what its own callers gave it. Every round
decides against the parameters a function's FIRST decompile recovered: a
redo's parameters carry the votes it took, and deciding against them would
leave an earlier vote out of the next statement, which replaces the old one,
so the next redo would lose it. A first statement that only repeats the types
the function already has (a one-field record its callers were handed back
through `protoorder`) is not made, since decompiling it again changes nothing.
A redo that fails keeps the first body.

**What a redo costs, and the budget for it.** The option's whole cost is the
second decompile, and a redo costs exactly what the first decompile of that
function cost: median 1.01x over the 55 functions `kmod -O2-noinline` redoes,
because a redo runs the same pipeline over the same bytes and only the type
lattice starts differently. A function's printed length is therefore what
redoing it charges.

The pass is given one budget for all three rounds,
`CALLEE_VOTE_BUDGET_PCT` (5) percent of the lines the first pass printed, and
every redo is charged the lines it reprints (`redo_charge`). Each round admits
from what it decided shortest first, ties to the lower (space, address) key
(`admit_within_budget`), so the cheapest bodies are bought first and the
admitted set is a function of the program rather than of the order the plan
visits it. A function printing at most `CALLEE_VOTE_MAX_LINES` (32) lines — the
shapes the vote exists for: a forwarder, a getter, a comparator — is admitted
even once the budget is gone, so a binary that uses the vote heavily keeps
every one of them and buys no long bodies at all, while one that barely uses it
redoes every candidate it has. A function the budget cannot reach is declined
for the run (`Ledger::decline`): the statement just decided is withdrawn, no
later round proposes it, the convergence sweep has nothing to apply to it, and
its parameters keep what its own body found — exactly what a function over the
old flat 32-line refusal used to get, now only on the binaries with no room for
it.

One function is declined differently: the one an earlier round already bought a
redo for and whose new body the driver kept (`Ledger::keep`). Withdrawing a
statement there would withdraw one a printed body was already printed with, and
the convergence sweep — which decompiles a function again after the rounds are
over and takes whatever the ledger states about it — would then print that
function without the vote the batch's own output used. So its statement goes
back to the one its kept body used rather than away, while the decision itself
still stops: nothing further is proposed about it and no more of the budget is
spent on it.

What that is worth is measurable without a stopwatch, because the redo pass is
a phase of its own: its share of a whole-binary run is 3.4% on
`kmod -O2-noinline`, 2.0% on `dpkg-divert -O2`, 1.3% on `cmp -O0` and 0.2% on
`fmt -O2` under the flat refusal. With no bound at all the same pass is 10.5%,
7.3%, 6.9% and 0.4%, and 30.1% on `mv -O0` — over the project's +5% budget on a
binary that redoes many long bodies, and far under it on one that redoes a
handful. The budget spends that room where it exists: `fmt -O2` reprints 96
of the 185 lines it is given and redoes every candidate it has, while `kmod`
reprints 708 lines (5.3% of its own output, its short functions being most of
it) and buys only the shortest of its long bodies.

**`fields`.** The same closed caller set decides one more thing. A function
whose callers are all known direct calls (at least one, none unknown) is marked
on its `Funcdata` (`kuna_calleevote_closed`), and `structsynth` then accepts a
pointer parameter whose pointee no declared prototype it is handed to
(`pipe (int *)`) gave it, and no callers' vote that the field fits (chapter
05), read at exactly one constant offset other than zero with an
access of four bytes or more as a one-field record (chapter
[05](05-types.md), `structsynth`). A one-field record is itself a candidate for
the vote above, so it gives way to the record every caller passes, and the
getter and its callers name one record. Its callers see the new type through
`protoorder`: where what a caller does with the value does not fit the one-field
record, that vote is refused, and a caller local that held the callee's old
`void *` only because the callee declared it keeps no pointer type; it is
declared as a pointer-width integer and may merge with another integer local
of its size (dash `sub_eb30`).

Everything is inert where there is no callee-first pass: `kuna decompile`
(one `decomp_dbg` per function), a run narrowed by `--addr`, `--functions` or a
triage filter, `--jobs N`, `decompile-project --stream`, a raw image and
`--option protoorder off`. The
variable rows a function exports keep their number; only their types move.
`KUNA_CALLEEVOTE_TRACE=1` prints every decision and its reason on stderr.

### (kuna) `callerptr` — a parameter every caller passes a pointer is one

`calleevote` states a parameter's type only where every direct call passes the
same *committed* pointer: a record with a layout, a `char *`, a `char **`. That
leaves out the commonest way a program hands an opaque value around. gnulib's
`hash_insert (Hash_table *table, void const *entry)` stores its entry and
compares it, and nothing it does with it is a dereference, so its own recovery
types the parameter as a pointer-width integer; its callers hold the entry as
the records they built (`struct_12 *` in one, `struct_5 *` in another), which
are two types, so nothing is stated and the function prints
`unsigned long sub_8514(void *a0,unsigned long a1)`. The same shape is a list
insert passed a `malloc` result and a null, a table setter passed a string
literal, a pointer to a frame object handed to a wrapper. Among the 2,179
ground-truth pointer parameters kuna declared as integers on the 444-slice
decbench sweep, 439 are passed a pointer by every direct caller in the printed
C of the same binary.

When `callerptr` is on (the default), `decide`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleevote.rs
(decide_ledger_with)`) asks one more question of a parameter the existing rule
left alone: is it a pointer whatever it points at? The answer comes from
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callerptr.rs (pointer_vote)`.
The parameter must be one the callee's own recovery typed as a pointer-width
integer or unknown -- a `void *` already says what this rule would. Every
recorded call must pass, in exactly the storage the callee recovered the
parameter in, either the constant zero (a null, which is a pointer of every
type) or a value of the parameter's width that its caller typed as a pointer,
and at least one call must pass a pointer. The vote is the callers' type when
every pointer they pass is the same committed type (a `char *` beside a null),
and `void *` otherwise, including where they agree on a pointer at nothing in
particular (`long *`): the callers' pointee is then their own guess.

A caller's HighVariable type is not evidence by itself. A register a function
reuses for a size and then a pointer is one variable, typed as the pointer at
every use, and coreutils `cp` hands `sparse_copy` its buffer size from such a
variable. So `record` asks of every pointer-typed argument whether the caller
holds it as an address for a reason of its own
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callerptr.rs
(provably_a_pointer)`), over the value itself -- the argument and every varnode
a `COPY`, `CAST` or `INDIRECT` joins to it (`same_value`), never a `MULTIEQUAL`:
a merge's output holds other values on other paths, and openssh -O2
`ssh-keygen`'s `ssh_krl_from_blob` copies a length into a register variable that
on other paths holds a frame address and is dereferenced there, which made
`bitmap_from_string`'s `size_t` a `void *`. The value is the address of a
`LOAD` or `STORE`, directly or through copies, literal offsets and the base slot
of the engine's `PTRADD`/`PTRSUB` (`dereferenced`; an add of two variables
carries nothing, since either operand could be the base); it is computed from
the stack pointer by copies and literal offsets alone (`frame_address`);
it is a string literal (`kuna_charptr::constant_is_string`) -- any other
constant is a number as often as an address, and coreutils -O0 `tr` passes
`squeeze_filter` the buffer size `0x2000`, which is also the address of
`.init`; it is the result of a call whose declared prototype returns a pointer
(`malloc`), or is handed to a declared pointer parameter (`free`); or it is a
parameter of the caller's own that its callers stated a pointer for, which is
how the vote reaches through a wrapper over the later rounds. Every non-null
argument must pass that test.

The statement is `calleevote`'s: it is decided over the same closed caller set,
taken by `input_vote` in the same fold, and refused by the callee's own uses
(`kuna_protoorder::input_refuses_declared`) -- an integer operation on the
value, a member the pointee does not cover, a family member that is declared,
global, or inside a frame aggregate -- with two differences, both recorded on
the statement (`Typed::by_class`). A call the callee hands the value to speaks
only through a declared prototype (`declared_reader_class`): another
recovery's integer for the same slot says no more than "a pointer-width value",
and `hash_insert` forwards its entry to `hash_insert_if_absent`, whose own
recovery typed it `long`. And a pointer-width value in the frame slot at an
address the function takes but never indexes does not refuse the vote
(`inside_a_frame_aggregate`'s `word_ok`): `hash_insert` keeps the entry
`hash_insert_if_absent` writes through its `&matched_ent` out-parameter in that
slot, and typing an eight-byte slot as an eight-byte pointer re-lays nothing.
An indexed frame region and a frame struct or array still refuse.

One refusal is added (`kuna_callerptr.rs (refuses)`): an address the callee
derives from the value by a literal offset and then masks, shifts, divides or
multiplies is a number (`masks_a_derived_address`), so an alignment helper
`(p + 7) & ~7` over a `uintptr_t` keeps its integer, although the mask applies
to the sum and not to the parameter. A character pointer meets the
string-literal refusal every vote meets (above): it is what keeps the `elemptr`
fixture's `w_pick` -- whose callers pass a string or a null and which falls back
to a 15-byte table with a zero inside (`if (!s) s = table;`) -- from printing
`a0 = "0!0\t...";`, and it is why the refusal is applied to the ordinary
statement too: a wrapper `via(long p)` that only forwards its argument takes
the callers' `char *` here, and in the next round its callee `is_tab2`, whose
one caller now passes a `char *`, would take it as a committed type.

A function whose statement holds these votes and adds nothing else -- any
committed type in it repeats the function's own type or the statement it
already had (`CallerTypes::pointers_only`) -- is decompiled again within a
budget of its own,
`CALLER_PTR_BUDGET_PCT` (2) percent of the lines the first pass printed, beside
`calleevote`'s 5% (`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs
(callee_vote_rounds)`); a function of at most 32 lines is admitted either way, as
`calleevote` admits it, so the 2% bounds the long bodies only. With the option off
no statement holds such a vote and the pass charges exactly as before. Sharing the one budget let these shorter redos, admitted
shortest first, take the room a committed `char **` needed in a later round:
coreutils -O0 `ls`'s `quote_name_buf` lost the `char **inbuf` its callers pass.
Charging a statement by what it *adds* matters for the same reason: a pointer
vote beside a one-field record the callers only hand back would otherwise turn
a statement `calleevote` skips as a no-op into a charged redo, which is how
openssh -O2 `ssh`'s `load_hostkeys_command` lost its two `char *` parameters to
the budget in an earlier arm.

A statement that is not of that kind and whose new committed types are all
pointers to records read only past their start (`structheadless`, chapter
[05](05-types.md); `CallerTypes::headless_only`) is charged to a third budget,
`HEADLESS_VOTE_BUDGET_PCT` (2) percent, under the same rules. Those records are
new candidates the default added; charged to `calleevote`'s 5%, the shorter of
them were admitted first and the redos a statement without them needed were
declined: dpkg -O0 lost a `char *` parameter that way. The records also move
what the other two queues hold -- a statement that was a `long *` is now a
record, a caller's record member gives a callee a new `char *` -- and with
budgets carried across rounds a queue that changed shape can leave a later
round short: openssh -O2 -fno-inline `sftp`'s first round spent the room two
departed candidates left on two longer functions, and the second had 32 lines
for the 34 of `hpdelim2`, whose `char **` the batch then lost. So what the third
budget has left after its own queue goes, shortest first, to the statements the
other two declined in that round; under `structheadless off` the third budget is
zero and the batch admits what it always did. Over sixteen binaries (coreutils,
tar, bash, openssh, dpkg, e2fsck, betaflight at the three levels) the batch
without that step declined three functions `off` admits and admitted 29 it
declines; with it, one and 45 (dpkg -O0's `0x23e57`, a statement of pointer
votes alone in the third round, after the leftover went to earlier rounds).

A statement whose new committed types are all pointers to libc records
`libctypes glibc` laid out from its own table (`CallerTypes::libc_only`, set
in `decide` from `kuna_libcfit::laid_out`) is charged to a fourth budget,
`LIBC_VOTE_BUDGET_PCT` (2) percent, admitted after the other three queues and
their leftover step; what it refuses then takes what the 5% has left, shortest
first. Without the layouts such a record is a fieldless shell, no
commitment, so those votes are new with the layouts; charged to the 5%, three
of them (a `FILE *`, a `passwd *`, a `stat *`) left gpasswd stripped of debug
info 6 lines for the 101 of `commonio_update`, whose callers pass `char **`,
and the export declared it with `unsigned long` and no longer compiled. A
record the image's DWARF defined is a commitment under any layout and stays in
the 5% queue. A vote for such a record at a parameter the function's own
recovery types as a struct of the program's is dropped when the body the run
holds for one of its callers spells that struct (`keep_own_records`; the
driver answers from the stored results with `names_any_type`). Such a caller
printed its argument cast to the struct, and one the round does not decompile
again kept the cast against the new prototype, which does not compile:
sulogin's `main` hands `sushell` its `passwd` cast to the `struct_2` `sushell`
reads past its start, and sftp-server's `process_fstat` hands `stat_to_attrib`
its `stat` so. A caller decompiled before the callee had a type printed no cast
and passes the record the vote states (dpkg's `secure_remove` and
`secure_unlink_statted`).

What it changes in a body is the parameter's spelling and what follows from it.
An integer use of the value prints its cast (`p[1] = (unsigned long)a0;`,
`a1 == (void *)*v3`); a field access over a `void *` keeps its byte arithmetic
with a cast on the base, or is spelled as indexing where the access steps by its
own width (`((unsigned long *)a0)[v2]` for `*(unsigned long *)(a0 + v2 * 8)`);
a value merged with the retyped one in a callee's return takes the pointer too
(`void * sub_8514(void *a0,void *a1)`); and a local that held both the pointer
and an integer may split in two, which renumbers the locals after it. Measured
on the 444-slice decbench sweep against main 0e35a1ff5 (the published
address-correspondence `type_match`), 244 decisions move onto the DWARF type and
one off -- a register loop counter in diffutils -O2 `diff3`'s `dotlines` that
address overlap stops matching once an address temporary folds into its uses --
and 181 functions score better and one worse; on the 96-binary optimized
nightly sample 15 score better and none worse. What it cannot reach is most of the class: a callback reached only
through a pointer has no direct caller, a value nobody passes a pointer has no
evidence, and a call in a switch case body the reference walk does not decode
leaves its callee's caller set incomplete. The fixture
`decompiler/crates/kuna-analysis/tests/fixtures/callerptr_x86_64.c` pins
`push` (`void *`, three callers of three types), `remember` (`char *`, a
literal, `getenv` and a null) and controls that keep their integers: `slot_of`
shifts the pointer it is handed, `align8` masks an address it derives from it,
and `is_table`, `is_tab2` behind the forwarder `via`, `hits` through `p + i`
and `far_cmp` through a dozen adds and merges compare it with a table address
that is no string, which `off_in` subtracts (the fixture strips
the table's symbol so the address is a bare constant, and is built at -O2 and,
as `callerptr_O0_x86_64`, at -O0).

### (kuna) `callrettype` — a call returns the type its callee declares

`protoorder` carries a callee's recovered PARAMETER types to its call sites;
nothing carried its return. Upstream's `TypeOpCall::getOutputLocal` answers
only for a locked output, and a recovered prototype is never locked, so a call
to a function the same listing declares `char * sub_43ee(unsigned long *a0)`
produced an unknown of its width. Every caller that kept the result as a
`char *` then printed `v7 = (char *)sub_43ee(a0);`, a conversion from a type
the call does not have. `callrettype` (values `on|off`;
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callrettype.rs`) carries the
return on the same callee-first surface (`decompile-all`, `decompile-project`).

**Recording.** After each function's final decompile in the callee-first order
(the same hook that parks `protoorder`'s statement, where
`park_recovered_proto` is set), `record` keeps the function's recovered return
value — storage, width and type — on `Architecture::kuna_callret_types`, keyed
by its entry, and a later decompile of the same function replaces it. Nothing
is kept for a function with a declared prototype (libc, `libctypes`, DWARF,
`--assert`: its callers already hold a locked output), for a `void` or
storage-less return, for a type other than a pointer, an integer wider than a
byte or a float (an unknown of its width is not a statement, and whether a byte
is a `bool` or a character is the caller's own call, `boolbyte` and `charbyte`),
for a pointer deeper than the inferred pointer cap, or when some live RETURN hands back a value the function never
computed (`kuna_returnuncomputed::every_return_computes_with`: a caller's
register left in place, a callee's clobber). A value read out of global
memory counts as computed here (`return stdout;` hands back the program's own
data), which the default walk does not grant. The `structsynth` convergence
sweep forgets a statement naming a superseded structure, as it does for
`protoorder`'s.

A function the run decompiles again after its callers (the `calleevote` redo,
the convergence sweep) records again, and its callers decompiled before that
keep the statement they read: nothing redoes a caller because its callee's
statement moved. A redo the run then discards (one that moves the arity, or
fails where the first decompile did not) puts the earlier statement back
(`kuna_callrettype::restore`), so the statement on record always describes the
body the run prints.

**The vote.** `seed` copies the statements for every callee a function calls
onto its `Funcdata` at the two seams `protoorder` seeds from; a function never
reads its own. `call_output_type_local` (the locked-output arm of
`TypeOpCall::getOutputLocal`) then answers for an unlocked CALL whose output
sits in exactly the storage and width the callee returns in
(`stated_return_type`), after `passthrough`'s tail-call arm and the declared
pointer result of an import-slot call that took only its declaration's
parameters (`kuna_slotargs::declared_result_type`, §4.1). That one type is
the def-side vote of `Varnode::getLocalType`'s fold, so the caller's readers
still outrank it where their type is more specific, and it is the output token
`ActionSetCasts` compares the result's variable with: a caller that keeps the
result at the type the callee returns prints it without a cast, and one that
keeps it at another type prints the conversion from the callee's declared
type. Nothing is locked and no trial is touched, so the call keeps exactly the
arguments and the result it has with the option off; a `void` callee states
nothing and none of its calls starts being read.

The vote is refused where the caller holds evidence the fold cannot weigh:

- the family refusals `protoorder` applies to an argument vote, asked of the
  result's own uses (`kuna_protoorder::output_refuses`): a type-locked,
  global or frame-memory member, an integer operation on a pointer, a class
  conflict at another call, a float that is computed with as an integer, and a
  record the caller reads outside its members;
- a declaration the caller holds about the value (`declared_contradicts`). For
  an integer: an ordered comparison, a shift right, a division or remainder, an
  extension or a declared parameter that reads the value at the other sign, or
  another call writing the same variable whose declared or stated result has
  the other sign (`strcmp`'s `int` beside a recovered `unsigned int`); the vote
  would re-sign the variable and print a conversion at each of them. For a
  pointer: a declared parameter it is passed to, or another call writing the
  same variable whose declared or stated result is a pointer to a different
  known pointee. A declaration outranks a recovery (`getgrnam`'s `group *`
  beside a wrapper's synthesized `struct_8 *`), and two recoveries that
  disagree leave the variable to the caller's own fold: bash -O2 keeps one
  variable for `array_value`'s `struct_1 *` and `dequote_string`'s `char *`,
  and a vote for either one types the other's uses through the wrong pointee.
  A `void *` or a pointer to unknown bytes, on either side, says nothing about
  the pointee. Another call writing the same variable whose declared or stated
  result is of the other class at the same width, an integer beside a pointer,
  refuses the vote whatever the pointee: each would print the other as a
  conversion;
- for an integer, a widening at the other sign that the p-code no longer
  spells, of a value the function hands to a reader outside it: the result
  itself, or a value C computes from it at the same width (a sum, a product, a
  bit operation, a left shift, a negation), since C widens such a value by the
  sign of its own type (`widened_at_other_sign`). Two hand-offs lose their
  extension before any type is inferred. A call argument: the dead-bit
  trimming counts only the possibly-nonzero bits of a call input as consumed,
  so it narrows `RDI = ZEXT(x)` to `x` even for a callee that reads all of
  `RDI`, and records the slot (`kuna_truncarg`); a signed statement for a value
  that reaches such a slot is refused. `unsigned int r = neg32(x); return
  halve(r) + 1;` (`call neg32; mov %eax,%edi; call halve`) with an `int`
  statement would print `halve(v1)` with `int v1`, and C converts that to
  `halve`'s `unsigned long` by sign extension where the binary zero-extended
  it. The function's return: the return trimming (`RuleSubvarZext`,
  `RuleSubvarSext`) narrows a RETURN that reads a register through an
  extension back to the extension's input, leaving a plain copy; it records
  the sign and the width it narrowed from (`note_returned_extension`), and a
  statement of that width at the other sign is refused for a value the
  function returns. On x86-64 every 32-bit write zero-extends into the whole
  register, so the widening is not only the conversion a compiler spells in
  place (`return (unsigned short)s16(x)` in a function returning `long`:
  `call s16; movzwl %ax,%eax; ret`) but any last write of the returned value:
  the -O0 reload of the local holding the result, or the move back from the
  register it was kept in across another call (`unsigned int r = neg32(x);
  other(); return r;` in a function returning `unsigned long`: `mov
  %eax,%ebx; call other; mov %ebx,%eax`). An `int` statement would become the
  function's own return type, and `int f(...)` hands a caller that reads the
  whole register the value sign-extended where the binary hands it
  zero-extended. The same bytes are what `int f(x) { int r = neg32(x);
  other(); return r; }` compiles to, so that function keeps the unsigned
  return its own recovery gives it: from the function alone the two cannot be
  told apart, and only the unsigned spelling is right for both. A result the
  function returns with no write in between (`return neg32(x);`, `call neg32;
  ret`) is not widened here, and its statement stands. A store keeps its
  extension (a STORE consumes every byte it writes), so the extension stays a
  reader the rule above sees. A conversion spelled as a mask (AArch64 `and
  x0,x0,#0xffff`) is not recognized: an `INT_AND` is not a widening, and
  `RuleSubvarAnd` reports nothing;
- a pointer whose pointee the caller does not use as that pointee
  (`accesses_disagree`): a primitive pointee of N bytes read or written other
  than N bytes at a time, or offset or stepped by other than a multiple of N,
  and a `void *` offset at all. When the function returns the result, the other
  values it returns are counted too, since an undeclared return type follows
  the value to every RETURN (a word-at-a-time scanner stated `unsigned long *`
  must not become the return type of a function that steps its other result a
  byte at a time). A value the caller loads through the pointer that flows back
  into the pointer's own variable (`p = p[2]`) refuses it too: the variable
  would be both the pointer and what it points to.

**The audit.** The vote is taken while types are inferred, on the IR of that
moment, and the merge ties the return register whole-function after it in a
function that joins its returned values there (`mark_output_storage_addr_tied`,
`ActionMergeRequired`), so a call result the vote saw on its own can end up in
one variable with the function's own return. Whether the merge ties it is
decided on the IR propagation leaves, which does not exist yet when the vote is
taken (asked at inference time, the same predicate answered "no tie" for grep
`bmexec_trans`, which the merge then tied). After the caller's decompile,
`kuna-console`'s decompile step asks `kuna_callrettype::contradicted` for the
statements the finished function contradicts, withdraws them for that caller
(`Architecture::kuna_callret_refused`, read by `seed`) and decompiles the
caller once more. Only a statement that took is audited: the variable the
result ended up in carries the stated type, or, for a returned result, the
function's own return type became a pointer. A statement is contradicted when:

- the variable the result ended up in also holds another call's result of the
  other class, and beside a pointer a number that is not an address (a nonzero
  constant outside every data section the loader reported: `-1`, an error
  code), a value loaded through the pointer itself, or a sum or product of
  integers;
- the function hands back the result, directly or offset, and also hands back
  such a number, which would make its own return type the pointer and print
  every one of those numbers as one (`bmexec_trans` returns `-1` beside
  `p - buf`, and returns `ptrdiff_t`).

The second decompile costs what the first did, so a function over
`AUDIT_MAX_OPS` (1,000 live p-code ops) is not audited and keeps its first
decompile: on bash -O2 the audit redoes 26 functions for under a second of a
90-second run, where auditing every function would have cost 25 seconds, 24 of
them in twelve functions over that size, and dpkg-divert's one function of
1,992 ops alone cost 10% of its run. A vote a later inference pass refuses
while the result keeps the type (tar `sub_2ba80` shifts the result for a
`CONCAT71`) is left as it is: it costs a conversion, not a wrong type, and
auditing it redid 218 bash functions.

The witness is coreutils `du -O0` `map_inode_number`
(`uintmax_t map_inode_number (struct inode_map *, ino_t)`): its return register
holds `a1`, the `-1` sentinel, `ino_map_alloc`'s pointer on its way to a
field and `ino_map_insert`'s number, the merge ties all four, and a vote for
the pointer printed `long * sub_6b45(...)`, `v1 = (long *)0xffffffffffffffff;` and
`v1 = (unsigned long)sub_10624(...);` into the pointer. The audit withdraws
it, and the function prints exactly what it prints with the option off. The
fixture's `cached` is the same shape; its round trip asserts
`unsigned long cached(long *a0,unsigned long a1)` with the option on.

A caller whose other evidence types the result differently keeps a cast, now
from the callee's declared type: a pointer result stored into a field some
other access typed `long` prints `a0->field_0x48 = (long)sub_1563d(...)` (C
requires that conversion: the option-off `a0->field_0x48 = sub_1563d(...)`
beside `long * sub_1563d(...)` in the same listing assigns a pointer to an
integer without one), and a pointer result subtracted from
another pointer prints `(long)sub_10369(a0) - (long)a0`. Both compute what the
integer did. A function that returns a callee's result takes the callee's type
as its own return type.

A caller that refused the statement, or had it withdrawn, and keeps the result
as the other class converts it the same way
(`kuna_callrettype.rs (refused_token)`, which `ActionSetCasts` asks for a call's
output token, `decompiler/crates/kuna-decomp/src/p9_emit/coreaction_casts.rs
(get_output_token)`, where the call's own output type says nothing). The listing
declares the callee's return whether or not this caller took it, so find -O0's
`long v1 = sub_eecc(a0,v3)` beside `struct_56 * sub_eecc(..)` was not C, and
`*(unsigned int *)(sub_ef32(a0) + 0x24) = v` was pointer arithmetic C scales by
the `struct_56`. They print `v1 = (long)sub_eecc(a0,v3)` and
`((unsigned int *)sub_ef32(a0))[9] = v`. Only an integer beside a pointer of the
same width converts (a value-preserving conversion). A float statement beside an
integer or a pointer makes no token: no C conversion keeps a float's bits, and
gcc -O2's reader of a `struct { float, float }` returned in `xmm0` printed
`dat_4040 = (unsigned long)sub_11d0()` beside `double sub_11d0(void)`, which
stores 2 for the pair's 2.0000004. Such a reader withdraws the float return
instead (`voidret`, below). A reader that keeps the float's bits in an integer
of the same width, or in raw bytes it declares (a local, its own return, a store
through a variable that points to an integer or raw bytes), where
the callee states a float or, stating nothing, was last recovered returning a
float in exactly the storage and width the call's output sits in, a floating
register of the call's model (`kuna_callrettype.rs (float_held_as_bits)`), has
the cast pass write the call into a float and reinterpret it (chapter 09): a
float recovered in `x0` moves no bits between register classes. AArch64
`bl getd; fmov x0,d0` printed `return getd(a0,a1);` from an `unsigned long`
function beside `double getd(int a0,double *a1)`, which C converts by value,
and now prints `((union { double from; unsigned long long to; }){ .from =
getd(a0,a1) }).to`, as does `fmov w0,s0` after a `float` callee. A float statement is the
token of a result the caller holds as a float, or as raw bytes it only stores
through an address computed in place or writes to a global: nothing then
converts it, and a store of it through an untyped pointer takes the float's
type. Without it crazyflie printed `*(unsigned int *)((unsigned int)v2 * 4 +
a1) = sub_805bb84(..)` beside `float sub_805bb84(..)`, which C converts by value
(`floatret_cm4.o`'s `put2` stored 1.5 as 1); 29 of the 31 such stores on 27 binaries outside the cast
corpus (27,954 functions, most of them ARM firmware) print
`*(float *)`.

A caller that refused the statement, or had it withdrawn, but holds the result
at exactly the type the callee states takes its own type as the token, in every
output language (`kuna_callrettype.rs (converts_implicitly)`); the listing
declares the callee's return whether or not this caller took it. In C output so
does one that assigns the result to a variable as a pointer to an object where
the callee states `void *`, or as a `void *` where the callee states a pointer
to an object, because C converts those on assignment. dash -O2-noinline's
`setpwd` ties its variable to a global, which refuses the vote, and printed
`v2 = (char *)sub_deb0(a0)` beside `char * sub_deb0(char *a0)`; a caller that
offsets an allocator's `void *` printed `v1 = (long *)xalloc(0x18)` beside
`void * xalloc(unsigned long a0)`. Both now print without the cast. The `void *`
case needs an assignment: a result read in place, `*(long *)xalloc(8)`, keeps
the cast C needs to dereference it. It is C's alone: Rust and Go convert
neither way on assignment, so `v1 = xalloc(0x18) as *mut i64` and
`v1 = (*int64)(unsafe.Pointer(uintptr(xalloc(0x18))))` keep theirs. Nor does it
reach an arm of a conditional expression `iteregion` prints
(`kuna_iteregion.rs (is_arm)`): C brings the two arms to one type before the
assignment, so `v2 = (a0 & 1) ? (void *)mk_str(a0) : (void *)mk_pt(a0)` keeps
both casts where a `char *` arm beside a `struct_0 *` arm would not compile.
The caller's variable keeps its type, so nothing it computes changes. A cast
that spelled another type than the variable's (bash -O0's
`v8 = (char *)get_variable_value(a0)` into a `long *v8`, beside `long *
get_variable_value(..)`) is dropped too. Over the decbench corpus (87,514
functions at -O0, -O2 and -O2-noinline) casts go from 469,295 to 465,343, in
2,532 functions, none gaining one; the type score is unchanged. Where such a
cast was the only reason `iteregion` took an arm, because it does not take a
bare call outside an unoptimized function's recorded conditional value, the
arm is now the call itself, so 14 assignments in 10 functions print as
`if`/`else`.

Measured on the 45-binary cast corpus (coreutils fmt/ls/sort/du/cp/tail/wc,
grep, gzip, diffutils cmp/diff/diff3/sdiff, tar, find at -O0, -O2 and
-O2-noinline), casts on the 4,815 functions kuna and IDA both emit go from
35,588 to 34,808 (0.941x to 0.920x IDA's count; 188.2 to 184.0 per thousand
lines, 29.9 to 29.3 per hundred statements): 393 functions fewer, 25 more.
The residue this leaves in `(char *)<call>` is dominated by callees kuna
recovers as `void` whose callers read the result (a wrapper ending in
`call; leave; ret` whose return is its callee's, `void sub_e8ca(...) {
sub_e7fc(0,a0,a1); }`): a `void` callee states nothing, and recovering such a
return is the callee's own prototype question, not this vote's.

Everything is inert where there is no callee-first pass: `kuna decompile`, a run
narrowed by `--addr`, `--functions` or a triage filter, `--jobs N`, a raw image
and `--option protoorder off`. A single-function decompile therefore still
prints the conversion that the whole-binary listing leaves out, the same
property `protoorder`'s argument types have.

### (kuna) `narrowret` — a call reads the narrow value its callee returns

A function that returns a `uint8_t`, a `uint16_t` or a `bool` hands it back in a
whole register. AAPCS requires the callee to extend it to 32 bits, an x86-64
callee's own `movzbl` or 32-bit write extends it in practice, and a caller that
relies on the extension reads the register at full width: `bl getb; adds r0,
#3`. The CALL's recovered output is then the whole register, and every local
that holds the result is declared `unsigned int` beside a callee the same
listing declares `unsigned char getb(...)`. `callrettype` cannot help: it states
a type only for an output already in exactly the callee's storage and width.

**The proof, in the callee.** A callee whose returned value has known-zero
upper bits already returns it narrow: `SubvariableFlow`'s RETURN pull
(`try_return_pull`) trims the RETURN's input to the logical value of a flow
seeded by a zero extension, a mask or a truncation, and the dead-code pass
counts only the possibly-nonzero bits of a RETURN as consumed, so the trim is
taken where nothing above the value is live. Each trim of a RETURN records on
the op (`pcodeop_addlflags::kuna_narrowret`, `kuna_narrowret::note_trim`)
whether it dropped only bits the nonzero-bit mask proves zero
(`kuna_truncarg::drops_only_zero_bits`); the record starts only at a trim of the
whole return register (the widest general output entry of the model), so a
return the trial recovered narrow from the start (`sete %al; ret`, whose `%rax`
above the byte is whatever was there) proves nothing, and a later trim that
drops a nonzero bit clears it. A RETURN op cloned by a return split keeps the
record (`Funcdata::clone_op`).

**The statement.** After each function's final decompile in the callee-first
order (beside `callrettype`'s record), `kuna_narrowret::record` states the
function's narrow return when the prototype is neither declared nor
output-locked, the recovered output is a register of 1 to 4 bytes narrower than
the return register, and every live RETURN hands back a value of that width in
that storage (or a constant) that either carries the record or is the result
of a direct call to a callee that states the same storage and width, read
straight off the CALL, through copies of that storage onto itself, or as the
call's output-trial creation that `passthrough` reads at a tail call
(`tail_statement`): the register then holds what the callee left in it, the
callee's zero extension. A function with no such pass-through return must
compute every value it returns (`every_return_computes_with`, global reads
counted). A value is a truth value when it is one byte that every RETURN
computes as a comparison or a constant 0 or 1 through copies, merges and zero
extensions (`boolbyte`'s def walk, `def_is_truth_valued`), not all of them
constants; any other value must be able to set the top bit of its width (the
union of the returned values' nonzero masks reaches it), since a value that
never does is as often an `int` or enum of small numbers (diff's
`analyze_hunk` returns a `changes` enum of 0 to 3 built from two flags) as a
narrow one; a pass-through return inherits its callee's answer. A truth value is
stated only where the return register is four bytes wide (32-bit ARM, where
AAPCS has a `bool` callee extend its result as an `int` one does): on x86-64 a
`bool` function leaves the bits above `al` as they were (`setg %al; ret`), so a
whole register proven to hold a zero-extended comparison is an `int` predicate
(`xor %eax,%eax; cmp ..; setg %al`), which its callers hold in an `int`, and
AArch64's `cset w0` serves both alike. In practice `bool` results are stated
only on 32-bit ARM and Thumb. On i386 the option states nothing at all: a
narrow return there is recovered narrow from the start (`mov 0x4(%esp),%al;
add $1,%al; ret` leaves the rest of `eax` as it was), and a 32-bit value
fills the whole return register. The proof shows
a zero extension and nothing about a sign, so the statement is made only when
the function's listing declares what it returns an unsigned integer of that
width, or a `bool` for a truth value: a callee declared `char` or `short` (an
AArch64 `-O0` wrapper that returns another's `ldrb`) states nothing, since its
callers would print the call at a signed type and C would sign-extend what the
binary zero-extends. The statement is the storage, the width and that type. A
function decompiled again records again; a redo the run discards puts the
earlier statement back (`kuna_narrowret::restore`), as for `callrettype`. A
callee whose statement a `voidret` redo changes counts as changed for its
readers decompiled before it (`stale_readers`), as a changed `callrettype`
statement does. A redo outside that settling (`calleevote`, the element round,
the final convergence) decompiles no reader again, so one that would change the
function's statement is not kept; a callback parked at its slot's prototype is
kept, since the slot then declares its return.

**The call.** `seed` copies the statements for every callee onto the caller's
`Funcdata`. When `ActionActiveReturn` has built a direct CALL's output from its
trials, `narrow_call_output` looks the callee up. The output must be a register
Varnode wider than the stated width whose low part (the low-addressed bytes on
a little-endian space, the high-addressed ones on a big-endian one) is the
stated storage, and the variable it starts must take no other value
(`sole_value`): following copies, merges, indirect effects and other narrowed
calls' extensions both ways from the output, every value is the result of a
call to a callee with the same statement or a constant that fits the width (0
or 1 for a truth value), and if the variable reaches a RETURN, every value the
function returns is one of those. A result merged with an `add` beside a
comparison, returned on one path while another returns `2`, or returned by a
wrapper whose other path returns a sign-extended value, keeps the whole
register: a narrow or `bool` type on that variable would print the other values
converted (`return (bool)add(..)`, `return (bool)2`). When it passes, the CALL
is made to write the narrow Varnode and a new `INT_ZEXT` after it writes the old
output. Every reader reads the same bits it read before, now defined as the
extension the callee performed, which is what the locked-output path
(`commitNewOutputs`, `narrowext`) builds for a declared narrow return; the new
narrow Varnode is a write heritage ignores (`set_write_mask`), read only by the
extension, which carries the op flag so that a question about how much of the
register the caller reads (`callbacktype`'s refusal of a callee whose direct
caller reads a wider return, `widened_read`) still sees the whole register.
Before it narrows the output, the call notes what the caller computes with and
reads of the whole register (`kuna_narrowret::ReadBefore`), and `voidret` files
those for the call in place of what it reads of the narrowed one: once the
extension is proven, the rules fold the caller's own extension of the register
(AArch64's `mov w8, w0` before a 64-bit `sub`) into it, and the result would
look read whole, while a caller that does compute with the whole register
(`call z32m; add $1, %rax`) still widens a callee that zero-extends a word to
the whole register, and its statement goes with it. From there the existing
passes decide the caller's types: `RuleSubvarZext` narrows a result that is
only compared, masked or stored as a byte, and a local holding the result
beside other narrow values takes the narrow width when the rest of its web
allows it. For a one-byte statement the stated type is the def-side vote of
`TypeOpCall::getOutputLocal` for the unlocked output (`stated_type`), under the
same no-other-value condition, and so the type the call expression has where
`ActionSetCasts` converts it: the listing declares the callee `unsigned char`,
so a byte compared with `0x80` prints `h25(..) == 0x80`, where typed by the
comparison alone it was a `char` and printed `h25(..) == '\x80'`, which C,
reading the declared `unsigned char`, never finds equal. A wider statement is
`callrettype`'s to type, which states an integer wider than a byte at exactly
the narrowed output's storage and width. A stated truth value also marks the
CALL a calculated boolean, as a callee declared `bool` does, so the result's
nonzero mask is 1, and `boolbyte` counts such a call as a truth-valued
definition of the byte that holds it (`states_truth`) beside every other value
the byte takes.

Nothing is stated for an indirect call, a declared prototype (its callers hold
a locked output already), a sign-extended return (`ldrsb`; the trim of a
sign-extended value drops nonzero bits), a signed or untyped return, or a
return any trim narrowed through bits not proven zero. A call to a function the
run has not decompiled yet (a recursive component's members) is left as it is.
Everything is inert without a callee-first pass: `kuna decompile`, `--addr`,
`--functions`, `--jobs N` and `--option protoorder off` narrow a function's own
return exactly as with the option off and leave its calls register-wide.

The cost is the `int` or enum local that holds a narrow callee's result: the
binary evidence is the same instruction either way (`int i = getMotorCount();`
beside a `uint8_t` return), and such a local now declares the narrow type. A
caller that computes with the result at register width prints the widening
(`(unsigned int)v1 * 3`), where it printed none before.

### (kuna) The zero fill above a returned vector lane (`kuna_zerofillreturn.rs`)

AAPCS64 returns a `float` in `s0` and a `double` in `d0`, the low bytes of the
16-byte vector register `q0`, and the AArch64 compiler specs (`AARCH64.cspec`,
`AARCH64_apple.cspec`, `AARCH64_win.cspec`) make `q0`-`q3` the floating output
entries. The SLEIGH spec lifts a scalar or 64-bit vector write (`scvtf d0,w0`,
`fmul d0,..`, `fadd v0.2s,..`, `ldr s2,[..]`) as the write of its low lane plus
a COPY of zero into each higher lane of the register (`zext_zd`, `zext_zs` in
`AARCH64instructions.sinc`). Heritage then gives each RETURN a second trial in
`q0` holding a literal 0, `ancestorOpUse` accepts a constant as returned, and the
fill-in joins the two: `double scale(int a)` printed as
`undefined16 scale(int a0)` with `v1._8_8_ = 0; return v1._0_16_;`, and
`return 0.0` as `return ZEXT816(0)`. The zero need not come from the
instruction that wrote the returned value: this SLEIGH spec gives `fmadd` no
fill, so in `scvtf d0,w0; ..; fmadd d0,..` the returned zero is `scvtf`'s.
A `float` in `s0` was already narrowed by the dead-code trim of a zero-extended
return, but its masks are 64 bits wide and cannot narrow 16 bytes to 8.

The rule (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_zerofillreturn.rs`,
always on) works in
two steps. Right after flow, before heritage, the driver
(`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs`) calls `seed`,
which marks the COPYs of zero into the upper doubleword of a floating output
entry wider than 8 bytes that are such a fill. Each instruction's p-code is
then still what SLEIGH emitted, so the instruction is read off the ops at its
address. Its lane is its write at the entry's least significant byte plus the
writes that continue it without a gap, other than COPYs of zero. The lane must
end within 8 bytes, nothing may straddle its end, only COPYs of zero may follow
it in the low doubleword, and the upper doubleword must be one 8-byte COPY of
zero (one on each path of a conditional instruction such as `fcsel`): the shape
of `zext_zd` and `zext_zs`. That COPY gets the `kuna_zerofill` op flag. A
128-bit write whose upper half is zero (`movi v0.2d,#0`, which goes through a
temporary; `movi v0.4s,#0`, four 4-byte lanes; `mov v0.d[1],v2.d[0]`;
`ldr q0`) is not a fill. After heritage it could no longer be told apart:
heritage splits it into the same lanes, and constant folding leaves a COPY of
zero at the same instruction.

In `ActionReturnRecovery`, once the trials are fully checked and before the
output fill-in, `drop_zero_fill` marks inactive each active trial in the upper
doubleword of such an entry whose value at every normal RETURN is a marked COPY
of zero, directly or through MULTIEQUALs. Beside at least one such path, another
may hand on what a call returned, as in `if (!a) return 0; return exp(a);`: both
halves of the register are then what that one call left, and nothing says what is
above its `d0`. One path must then make a `double` in the instruction that has the fill
(`makes_double`): a constant (`movi d0,#0`, `fmov d0,#1.0`) or the result of a floating-point
operation. A load (`ldr d0,[x0]`) or a move (`fmov d0,x0`) also starts a 16-byte vector whose
upper half is zero, and `return load_slow(p, n);` beside it would lose that half. For such a
vector gcc and clang load a constant as `q0`, and gcc puts `fmov d0,d0` behind an operation. A callee
that states or is seen to return more than 8 bytes refuses (`returns_wide`), and so does a path
that computes on the call's result with no fill of its own. The low lane is then the return
value: `double scale(int a0)`, `return 0.0`, and a caller in a `decompile-all`
reads a `double` without a cast. A complex double or an aggregate of two doubles
whose second member the function computes in `d1` now matches the
`homogeneous-float-aggregate` rule and joins the two registers, where it printed
`q0` with an upper half of 0 in place of the imaginary part. Where `d1` is not
shown to be returned (below), the return stays `q0` as before.

An active fill fails every output rule, so the fill-in falls back to the best
single register; retiring fills lets the rules join whatever else is active.
So nothing is retired while a trial outside the floating entries is active:
`x0` and a leftover `x1` (the zero a stack-protector check leaves) would join as
a pair. Nothing is retired unless every register with an active low lane
returns a whole doubleword there: a `float` in `s0` and the fill above it are
left to the trim, which already narrows them, and a 64-bit vector built lane by
lane is left as it was; the aggregate rule also joins one trial per register
without comparing widths, and would join a `float` in `s0` with a 64-bit vector
left in `d1` (glibc's `cprojf`). And nothing is retired when a later entry has
an active low lane that is not returned alone: written, on every path, by an op
whose value only goes on to the RETURN, from a value the function produced.
Through COPYs and MULTIEQUALs that value must not be the function's own incoming
value of the same register, nor come from a CALL, CALLIND or INDIRECT. A load
counts only as `-O0`'s reload of a frame slot: the same incoming base register,
constant offset and width as at least one store to it, every store that
overlaps the slot being such a store of a value that passes the same test
(return recovery runs before the stack is renamed, so the slot is matched by
hand). A store through any other address may reach the slot and refuses: gcc
`-O0` writes `*pr = get(p)` through a pointer to the slot that it reloads from
the frame. Glibc's `math_force_eval` leaves an `fmul d1,d0,d0` no op reads on one
path beside a `fabs d1,d0` the next compare reads. A forwarder of a complex
result (libitm's `_ITM_RCD` family, `r = get(p); cnt++; return r;`) hands back
the `d1` its callee returned, which kuna sees as the forwarder's own incoming
`d1` once the call is found not to return it; joining it gave each forwarder
two phantom parameters. `CMPLX(a * 2, b)`, whose imaginary part is the unchanged
incoming `d1`, cannot be told apart from that, nor can `z * z`, whose NaN path
returns what `__muldc3` left. Retiring only `q0`'s fill would print the first
member of what may be a pair as the whole return, so every fill stays. A
declared or DWARF output is never touched, and a trial whose value is anything
but a marked fill, or what a call left beside one that makes a `double`, on some path
keeps its score.

The binary cannot tell everything apart. A 128-bit vector whose upper half a
64-bit write zeroed has the same p-code as a returned `double` and now returns
8 bytes: gcc -O2 builds `(float64x2_t){x, 0}` with `fmov d0,d0`,
`(uint64x2_t){x, 0}` with `fmov d0,x0`, and `vcombine_u32(vld1_u32(p),
vdup_n_u32(0))` with `ldr d0,[x0]`. Beside a call's result the first two forms and the
load keep 16 bytes (above); one computed as a 64-bit vector of a `double`
(`vcombine_f64(vadd_f64(a, b), vdup_n_f64(0))`, clang's `fadd d0,d0,d1`) does not.
In the other direction, a `d1` the function
computes and only hands to the RETURN is joined even where the source returns a
single `double` and leaves that value unused (an asm-forced evaluation, as in
`k(x, y) { math_force_eval(y * y); return x * 3; }`). No other compiler spec has
a floating output entry that a narrow write fills, so the rule changes nothing
elsewhere. The stage test
`tests/stages/gh873-zerofillreturn-a64.xml` runs clang and gcc AArch64 code, and
`tests/stages/kuna-zerofillbesidecall.xml` what stands beside a call's result.

### (kuna) A constant word returned in the 64-bit return register (`kuna_wordreturn.rs`)

x86-64 and AArch64 write the low 32 bits of a general register by zeroing the
rest: `mov $0xffffffff,%eax`, `xor %eax,%eax` and `mov w0,#-1` leave a word in
`rax` or `x0`. A function that returns a 4-byte value through such writes
recovers the 8-byte register as its output trial, and upstream narrows the
RETURN to the word with the return pull of `SubvariableFlow` (chapter
[03](03-ssa-and-simplification.md)), which starts at an op that makes the
narrow value: the `INT_ZEXT` of `mov 0x10(%rdi),%eax`, a mask, a `SUBPIECE`.
A constant leaves none. x86-64 lifts `mov $imm32,%eax` as one COPY of the
8-byte constant, and the folding rules turn every other way of writing a
constant word into the same COPY, so a function whose every RETURN hands back a
constant kept the whole register and typed it by the unknown 8 bytes:
`int status(..) { .. return -1; .. return 0; .. return 7; }` printed as
`unsigned long status(..)` with `return 0xffffffff;`, while the same function
with one computed path was narrowed to the word.

`RuleWordReturn` (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_wordreturn.rs`,
in the `subvar` rule group, always on) starts the same pull at a RETURN of an
8-byte general output register of the model, once return recovery is done and
the output is not locked, when the register's upper half is known zero and
unconsumed, every value every live RETURN hands back, through COPYs and
MULTIEQUALs, is a COPY of a constant below 2^32, and one of those constants
sets bit 31. That constant is what the instructions decide: a 64-bit `-1` is
`mov $-1,%rax`, so a `0xffffffff` written through the low word is a 32-bit
value, while `return 0;` and `return 7;` compile to the same `mov $7,%eax` for
an `int` and a `long`. A function that returns only such small constants keeps
the register, as before; e2fsprogs' `errcode_t` functions return `0` or a
positive error number, and trimming them only to have every caller read all
of `rax` back would decompile each caller twice. A compiler writes a constant
through the low word, the shorter encoding, unless it is an address, so a
constant that could be one keeps the register: one at or above 0x1000 that
the image maps (a non-PIE `mov $global,%eax` is a 32-bit write of an
address), and one below it only when it starts an embedded file (`blobs`).
`lea` and `adrp` write the whole register, and below the first page a
shared object's string can sit where a small integer would, so before heritage
`seed` reads the instruction of each COPY of a constant from 1 to 0xfff into an
8-byte return register and marks it (`pcodeop_addlflags::kuna_widecopy`) when
the assembly names the whole register as its destination (`LEA RAX,[0x3a0]`,
where `MOV EAX,0x3a0` names `EAX`); `RulePropagateCopy` carries the mark to a
COPY that takes the marked COPY's constant, as the block duplication of a
shared return does. It reads the instruction of a COPY or an OR of a constant
that sets bit 31 the same way: gcc writes an AArch64 `unsigned long`'s
`0xffffffff` as `mov x0,#0xffffffff` (an ORR from `xzr`) and its `0x80000000`
as `mov x0,#0x80000000`, where an `int`'s `-1` is `mov w0,#-1`, so a constant
an instruction writes through `x0` keeps the register. x86-64 and clang's
AArch64 code write both through the low word. A value any RETURN computes, loads or receives from a call
leaves the function to upstream's own trims. The pull itself is upstream's: it
takes every RETURN to the word or none, it checks the dead-code consumption of
each, and `kuna_zextreturn::zero_extended_word` (chapter
[05](05-types.md)) keeps the whole register where the callers compute with
it. In `decompile-all` the function's callers then settle what the binary
cannot: `long f(..) { .. return 4294967295; }` compiles to the same
`mov $0xffffffff,%eax`, and a caller adding the result in 64 bits makes
`voidret` decompile it again with the register kept
(`Funcdata::kuna_wide_return`). The rule runs only where a
32-bit write zero-extends (`ArchContext::zext_word_writes`, x86-64 and
AArch64): MIPS64 and RISC-V sign-extend a 32-bit result, so a zero-extended
`0xffffffff` built there by `daddiu; dsll32; daddiu` is a 64-bit value. Go
and Rust keep the register as well: their `int` and `usize` are eight bytes,
and Rust returns a `None` reference or slice as a constant zero in `rax`.

A callback slot that declares a wider return than the trimmed word
(`pthread_create`'s `void *(*)(void *)` over a start routine that returns
`NULL` through `xor %eax,%eax`) needs the bytes above the word zero at every
RETURN (`callbacktype`); the trim's own record of a zero-extended word
(`Funcdata::kuna_zext_word`, `OwnFacts::zero_above`) proves it where the walk
over the instructions stops at an indirect jump.

### (kuna) A float returned in the low lane of `xmm0` (`kuna_floatlane.rs`)

The System V and Windows x64 conventions return a `float` in `xmm0[0:4]` and a
`double` in `xmm0[0:8]`, and both x86-64 compiler specs have one floating output
entry, the 8-byte `XMM0_Qa`. Heritage sizes the return trial to the accesses it
sees: a function that writes `xmm0` wider than a lane anywhere gets the 8-byte
trial, and one that writes the lanes one by one gets a 4-byte trial for each.
A scalar single-precision instruction (`cvtsd2ss`, `cvtsi2ss`, `addss`, `movss
xmm0,xmm1`) writes only the low lane and leaves the bytes above it as they
were, so the trial took a value the function never returned. clang's `float
narrow(double *d) { return (float)*d; }` is `movsd xmm0,[rdi]; cvtsd2ss
xmm0,xmm0`, which leaves the double's high half in `xmm0[4:8]`, and printed as
`unsigned long narrow(double *a0) { return CONCAT44((int)(..*a0.. >>
0x20),(float)*a0); }`. gcc's build clears the register first (`pxor
xmm0,xmm0; cvtsd2ss xmm0,[rdi]`), and the 16-byte zero printed as a `char
v1[16]` assembled with `SUB1612(0,4)` and returned as `SUB168(..,0)`. Either
way callers read an integer in `rax` where the binary returns a float. The
nonzero-bit trim narrows a return only when the high bytes are zero in a value
at most 8 bytes wide, so neither shape reached it; the same holds for libm
functions that compute in double and convert last, a `float` reloaded or
selected on several paths, and a float argument returned untouched on one path.

The rule (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_floatlane.rs
(narrow_returns)`, always on for an `x86:LE:64` language and inert elsewhere)
runs in `ActionReturnRecovery` once the trials are fully checked, before the
output fill-in. It looks at the active 8-byte trial at the floating entry, or,
when there is none, at an active 4-byte trial at the entry's base beside an
active 4-byte trial on the lane above it. At every live RETURN it walks each
path into the returned value (through COPYs, MULTIEQUALs and the SUBPIECE and
PIECE heritage builds) to the point where the low lane and the 4 bytes above
it are written apart. Where the two lanes are themselves separate values it
follows them together: two lane COPYs from one register (a `movaps` copy),
two MULTIEQUALs of one block input by input, and two slices of one value into
that value; two lanes a call left are the call's result.
The 4 bytes above are traced back without leaving their lane position (a
register byte's position within its 16-byte vector register) to the value
that holds them, and count as left over only when that value is zero, the
function's unwritten register input, a call's clobber, a merge of such values,
or an 8-byte `double` (written by a floating-point op, or read whole by one,
directly or through a COPY), whose high half they are. A self-cancelling XOR
(`pxor xmm0,xmm0`, a lane of `xorps xmm0,xmm0`) is a zero written at its
instruction. Bytes moved from another lane (`unpcklps`, `shufps`, a COPY from
another lane) and bytes of any other value are not left over: a load or a
16-byte constant that a `movss` merges a new low lane into may hold the second
member of a two-float aggregate (clang builds `x + 2.0f * I` as `movaps
xmm0,[const]; movss xmm0,xmm1`), and an `xorps` may compute it (`conjf(z) +
1.0f`). Bytes the instruction that wrote the low lane wrote with it (`xorps`,
`addps`, `cvtpd2ps`) belong to one vector value. A path whose two halves come
from one value is walked into that value, so a whole `double` (an 8-byte load,
`addsd`) or a 16-byte value returned whole stops the rule, while a register
input returned untouched or a call's result is neutral, and so is a low lane a
call wrote: what a callee hands back says nothing of the type, and a callee
recovered too narrow (a `double` result read as 4 bytes, under the caller's
own upper half that the call is taken to preserve) would otherwise pass its
error on to the caller. The one call result that is a lane is the float a
callee the run recovered or states returning in exactly the low lane
returns, read with the bytes above it left undefined by the same call
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_floatlane.rs
(float_result)`, the guard chapter 03 gives such a call): gcc's `float
pick(double *d, int i) { if (i) return narrow(d); return 0.0f; }` hands on
what `narrow` returns beside a cleared register, and returns a `float`. The
trial is narrowed
when every path is a zero-extension, a zero, neutral, or a lane over left-over
bytes, and at least one is the last: each RETURN then reads a 4-byte SUBPIECE
of its value at the entry's base, marked as no write, and the trial shrinks to
those 4 bytes; with two lane trials, the upper one is retired. The function
returns a `float` in `xmm0`, and in a `decompile-all` its callers read one.
A function whose every path only zero-extends a 4-byte lane is left to the
trim, which already narrows it, and a two-float aggregate a function assembles
(`unpcklps`, `cvtpd2ps`, `insertps`) keeps its 8 bytes.

A logical operation (`INT_AND`, `INT_OR`, `INT_XOR`, of any width) works lane
by lane, and the walk reads each lane of it from the operands' bytes at that
lane (`kuna_floatlane.rs (logical)`). A constant lane -- a constant, a
copy, slice, join or common merge of one, or the bytes of a read of read-only
memory (`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_signmask.rs
(image_lane)`) -- of zero or all ones clears the lane or leaves the other
operand's bytes. A sign or magnitude lane (`^ 0x80000000`, `& 0x7fffffff`,
`| 0x80000000`, `& 0x80000000`) is a float sign operation: x86 negates a
float, takes its magnitude and copies its sign only with such masks
(chapter 03). It counts the low lane as written apart. Above the low lane it
leaves the bytes what they were (a sign flip of left-over bytes is left over)
and turns a zero into the sign bit alone, which counts as left over beside a
low lane it signed and as data otherwise, but only in an operation SLEIGH
splits into lanes (`xorps`, `andps`, `andnps` and the `pd` forms, 4- or
8-byte ops); a whole 16-byte operation is an integer `pand`, `pxor` or `por`
(or `orps`), and there the bytes above are data, so a `__m128i` masked with
`pand` keeps its 8 bytes. So clang's
`float neg(float *p) { return -*p; }` (`movss`; `xorps` with the sign bit in
every lane) returns the low lane, and gcc's (the sign bit in the low lane only)
zero-extends it; a `double`'s mask leaves the low lane alone and stops at the
high half of an 8-byte load, so `-*d` keeps its 8 bytes. Where both operands
are values the operation writes the bytes itself: the low lane is computed,
and the bytes above are left over only where one operand's are undefined -- the
clobber of a call whose callee states it returns nothing there, or returns at
most a `float` in the low lane (stated or recovered;
`kuna_floatlane.rs (clobbered)`), or a merge of such clobbers with zeros -- or
where both are the function's register inputs
a mask signed (clang's `copysignf(x, y)`, two `andps` and an `orps`); anything
else there is data. A callee that may return a `double` leaves its high half,
so `nextdown(x) = -nextup(-x)` keeps its `double`, and so does a callee only
recovered as returning nothing: a mingw `-O0` DLL calls `sin` and `cos`
through thunks to imports nothing declares, which are `void` until their
callers vote, and reading their clobber as undefined narrowed `fabs(sin(x))`
and `-cos(x)` to a 4-byte return that dropped the mask. And the bytes above a zero
extension (`movd xmm0,eax`) are zero. libm's float functions take these
paths beside an untouched input and an `addss` one: `asinhf`'s `copysignf`
after a call, `scalbnf`'s `movd` path and `__ynf_finite`'s `orps` of
`FLT_MAX`. An 8-byte trial there that the walk could not read kept the input
`xmm0` as the returned value's high half, an integer return and no `float`
parameter.

Some values are not told apart. A `struct { float x, y; }` or `_Complex float`
whose second member is the caller's own, untouched (`p.x = x; return p;` is
`movss xmm0,xmm1`), returns its first member, as the 4-byte trial heritage
gives such a function already did; so does an `__m128` intrinsic result that
replaces only the low lane (`_mm_move_ss`, `_mm_add_ss`), which no output
entry describes whole. clang negates, takes the magnitude of and copies the
sign of a two-float aggregate or `_Complex float` with the same mask in every
lane as a `float`, so `-z` of a `_Complex float` argument returns `float` like
`-x` of a `float` one (and clang's `andps` on an `__m128i` like `fabsf`); gcc's
builds of those (one lane at a time through the frame, or `pand`) keep their 8
bytes. The stage tests `tests/stages/kuna-floatlane.xml`
and `tests/stages/kuna-signmask.xml` run clang and gcc code.

### (kuna) Scratch left in a later result register (`kuna_returnscratch.rs`)

A RETURN reads every register a result may come back in, and each is scored by
`funcdata_varnode.rs (Funcdata::only_op_use)`: a value read elsewhere is not a
result. A value computed from it can end up in a later result register of the
same RETURN. gcc computes a CRC step on x86-64 as `eax ^= -(eax & 1) & poly`
with the mask in EDX, and EDX still holds it at `ret`. The walk from EAX followed
the mask to that RETURN and counted another use, the walk from EDX found EAX, and
neither was returned. Dead-code removal then left `void crc(void)` with an empty
loop.

The rule (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_returnscratch.rs
(score)`) runs when every trial has been checked and none was accepted. It scores
them again in order and lets the walk pass when it reaches the same RETURN
through later slots only, with a value some operation changed on the way. The
first trial that is then the result at every live RETURN is accepted. The scored
value itself in a second register is still a use, and so is a result in an
earlier register, so EDX above stays scratch. A function that already returns
something is not scored again: a byte in EAX that a loop adds to XMM0 is an
operand of the result, not the result. Nor is one that needed the retry pass of
`kuna_condexeret.rs`, whose verdict stands. `tests/stages/kuna-return-scratch.xml`
covers the CRC loop.

### (kuna) Arguments in the registers of a pair (`kuna_multiregargs.rs`, `double.rs (RuleDoubleOut)`)

TriCore's E4 is D4 and D5, and Hexagon's R1:R0 is R1 and R0. Such a pair holds one
64-bit argument or two 32-bit ones. Heritage works on the widest access, so one
64-bit write anywhere in the function made both registers one value: GCC loads the
arguments of `take(9, 0)` with one write to E4, and a function `f(int a, int b)`
that contains that call had one `unsigned long long` parameter.

These rules apply to the pairs that the compiler specification splits
(`<prefersplit>`) and whose halves are general-purpose parameters by themselves
(`pair_cut`). No rule applies to a locked parameter list.

- **The function's own parameters.** Heritage reads the two registers at entry
  (`split_pair`, from `Heritage::entry_partition`).
  `RuleDoubleOut::join_argument` joins them again when an operation takes the
  pair as one value (`takes_whole`): an arithmetic, comparing, floating
  or processor-specific operation, or a call whose callee states a parameter of
  that width in that position. A pair that is only copied, stored or returned
  stays two parameters, because `(long long)hi << 32 | lo` looks the same.
- **The arguments of a call** (`pair_arguments`). The callee's recovered
  parameters decide: a pair the callee takes in halves is split
  (`split_pair_trials`), and two registers it takes as a pair are joined
  (`join_pair_trials`). Without such a statement, a pair is split when its
  registers were written one by one, unless both hold halves of one value. The
  callee may state its parameters while the call is being scored, so the
  comparison is repeated once the scoring is done.

An operation on the lanes of a pair (Hexagon `vabsw`) is no evidence of one value:
the integer division helper hands it both of its arguments.
`tests/stages/kuna-pair-halves.xml` covers TriCore, and
`tests/stages/kuna-pair-inputs.xml` covers Hexagon.

### (kuna) The quotient beside a floating return (`kuna_quotientreturn.rs`)

x86 `div` and `idiv` write the quotient to `eax`/`rax` and the remainder to
`edx`/`rdx` in one instruction, so `float f(int a, int b) { return a % b; }`
compiles to `mov eax,edi; cdq; idiv esi; cvtsi2ss xmm0,edx; ret` and leaves a
quotient nothing reads in `rax`. `ActionReturnRecovery` scores both `rax` and
`xmm0` as holding a value only the RETURN reads, and with both active the output
fill-in prefers the general register (`TYPECLASS_GENERAL` sorts before
`TYPECLASS_FLOAT`). The function printed `unsigned long f(int a0, int a1)` with
`return (long)a0 / a1 & 0xffffffff;`, the quotient in place of the remainder,
and dead-code removal dropped the conversion. One such path is enough: a
callback whose other arm returns `(float)rng() * k` lost that arm as well.

The rule (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_quotientreturn.rs`,
always on) runs in `ActionReturnRecovery` once the trials are fully checked,
before the output fill-in. While a trial in the first floating output entry
(`xmm0`) is active, `drop_quotient` marks inactive each active trial in a
non-floating entry whose value at every normal RETURN is made only of
byproducts. A later floating entry alone is no return: with only `xmm1` active,
the second half of a pair of doubles, retiring the quotient left the function
`void` with no parameters, so the quotient stays the return there. The value
is followed through COPYs, zero extensions, truncations to the low bytes, the
low half of a PIECE that holds all the bytes still wanted, and each input of a
MULTIEQUAL, and each value reached must be one of:

- the result of an INT_DIV or INT_SDIV whose remainder, the INT_REM or INT_SREM
  of the same two operands, is among the values the floating trials' values at
  that RETURN are computed from (a bounded backward slice through any op);
- one of those values itself: the arm of the callback that converts the integer
  `rng()` returned in `rax` reads it into the float;
- the incoming value of the trial's own storage, which the function never wrote
  on that path (`if (c) return (float)(a % b); return 2.0f;`).

At least one must be a quotient. The float is then the return:
`float f(int a0, int a1)` with `return (float)(a0 % a1);`, and a 64-bit
`div rsi; cvtsi2sd xmm0,rdx` returns a `double`. A declared or DWARF output is
never touched, nor is storage that the run's callers are seen to read after the
call. A quotient beside a remainder that the float is not computed from stays
the return: `*out = (float)(a % b); return a / b;` stores the float, so `xmm0`
is not active, and `g = a % b; return a / b;` writes no `xmm0` at all.

The binary cannot tell everything apart. A function returning the SysV
aggregate `struct { long q; double r; }` built from `a / b` and `a % b`
compiles to the same instructions as `return (double)(a % b);`; kuna recovers
no mixed-class pair without a declared type, and the function decompiled alone
now returns the `double` member where it returned the `long` one. In
`decompile-all` a caller that reads `rax` after the call makes `rax` forced
storage, so the `long` member stays the return there, as before. `void f(int
a, int b, float *o) { *o = a % b; }` has the same code as the stored-float case
above and still returns the quotient. MSVC converts an `int` with `movd xmm0,r32; cvtdq2ps
xmm0,xmm0`, which rebuilds `xmm0` as four 4-byte lanes after a 16-byte write;
the trial walks follow those lanes (`kuna_laneglue.rs`, below), so the floating
trial is active there as well and the quotient is retired the same way.
32-bit x86 returns a float in `ST0`, loaded with `fild` from the stack slot the
remainder is stored to, and is unchanged: `float f(int a, int b) { return a %
b; }` built with `gcc -m32 -O2` still prints `return a0 / a1;`. A divide that
writes one register (AArch64 `sdiv` and `msub`) leaves no quotient beside the
remainder, so those targets are unchanged too. The stage test
`tests/stages/gh1883-quotientreturn-x64.xml` covers the shapes above.

### (kuna) The upper word a wide result leaves behind (`kuna_pairleftover.rs`)

TriCore `mul e2,d4,d2; sh d15,d3,-4; ...; ld.w d2,[a4]; ret` takes a quotient from the
upper word of a product and returns the `d2` it loads last. Heritage keeps the pair `e2`
whole here, and the later write of `d2` becomes a PIECE of the old `d3` and the new `d2`.
Nothing but the RETURN reads that PIECE, so `ActionReturnRecovery` accepted all eight bytes
and the function printed `return CONCAT44(v1,*(unsigned int *)(...));`.

`narrow_returns` (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_pairleftover.rs`, option
`pairleftover`, default **on**) runs once the trials are fully checked. It narrows an active
register trial to its lower half when the output model can return that half alone and the
values merged into the RETURNs show either of these:

- Every value that can reach the upper word is left over from a wide result. Something else
  read each one while it stood in a pair that the returned lower word is not computed from.
  The other read alone proves nothing: `r = a * b; if (r >> 32) g = 1; return r | 1;` keeps
  both words. A read on one path does not vouch for a pair made on another, though a read
  after the two merge vouches for both.
- On one path the lower word is written while the upper half of the return register itself is
  never written, and no argument arrives in that register. The caller would get an undefined
  word, so no path returns a pair, even one that computes both words. `mov rax,rdi` is no such path: it moves a whole argument,
  even where heritage has split `rdi` because `edi` is also read.

An argument's upper half on any path keeps the pair whatever the other paths do. So does an
upper word that a call may have written, and any value the bounded walk cannot follow. Unless
another path leaves the word undefined, so does an upper word that was written on its own,
since `g = q; return (u64)q << 32 | a % 7;` compiles to the same shape, and a lower word
computed from either half. The lower half is then scored like any other register, which leaves a `void`
function `void` if that word was used elsewhere too. A declared output is never touched.

One case cannot be decided from the function alone: `g = r >> 32; return (r & ~0xffffffffull)
| h;` can compile to the same code as `g = r >> 32; return h;`, and both print the 32-bit
return. `option pairleftover off` returns both registers there. The stage tests are
`tests/stages/kuna-pairleftover.xml` and `tests/stages/kuna-pairleftover-a64.xml`, where the
return register is also an argument.

### (kuna) A trial under heritage's lane joins (`kuna_laneglue.rs`)

x86-64 returns a `float` or `double` in `xmm0`. The floating output entry of
both x86-64 compiler specs is `XMM0_Qa`, the register's low eight bytes, and
heritage guards the 16-byte register at each RETURN with a SUBPIECE of it
(`guard_returns_overlapping`, chapter 03). SLEIGH lifts a packed instruction
lane by lane. MSVC converts an `int` to a `float` with `movd xmm0,ecx;
cvtdq2ps xmm0,xmm0`: `movd` writes all sixteen bytes and `cvtdq2ps` then writes
each 4-byte lane. Heritage joins each lane write into the 16-byte value with a
PIECE of the new lane and SUBPIECEs of the previous value, so after the last
lane the eight bytes the RETURN reads sit under `PIECE(lane3, SUB(xmm0,0)[12])`,
four joins above the first lane. Upstream's `AncestorRealistic` follows a PIECE
only into an input no wider than the trial, or into the high input when the
trial starts exactly at it, and fails the trial otherwise, so the 12-byte low
piece failed it. `ancestorOpUse` spends one of its `trim_recurse_max` levels on
each SUBPIECE and each PIECE and ran out before it reached a lane. `xmm0` was
never scored as returned: `int_to_float_cvtdq2ps` and `quot_and_rem_float` of
kuna #1883 printed `void f(void) { return; }`, and a function whose other path
returns a `float` lost the converting path's value.

The rule (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_laneglue.rs`, always
on) changes the two walks in
`decompiler/crates/kuna-decomp/src/substrate/funcdata_varnode.rs`. Both now step
into the input of a PIECE that holds all of the trial's bytes, at their offset in
that input (`piece_holding`), when upstream's two cases do not apply. Only a
PIECE wider than eight bytes counts: one no wider is a general register's
partial write (`setz cl`, `mov al,..` inside `rcx`, `rax`) and keeps upstream's
verdict and level cost, so an obfuscated, control-flow-flattened function whose
`eax` holds its dispatcher state at the RET still returns `void`. In
`ancestor_op_use` that step, and a SUBPIECE on the same storage whose input is a
PIECE, cost no level (`free_step`): neither moves the trial's bytes. A PIECE
input on other storage, a PIECE that the walk truncates to its low input (the
upstream case) and every other op still cost one, and one walk takes at most 64
free steps. The changes only let a walk go on where it used to stop, so a trial
they make active has a realistic value that only the RETURN reads: a float that
is stored (`movss [rdx],xmm0`) or compared (`comiss xmm0,xmm1`) after the
conversion still fails `onlyOpUse`, and paths that join before the RET are
walked through the MULTIEQUAL input by input.

The same joins hold the zeros `vzeroall` writes into every vector register as
8-byte lanes (`avx_manual.sinc`). OpenSSL's hand-written AVX routines (ChaCha20,
AES-GCM) end with it to wipe the registers, and the walks, now reaching its
lanes, scored them returned: `double f(..) { ..; return 0.0; }` on a `void`
routine. `ancestor_op_use` finds no use in a COPY of zero made by an instruction
that clears the register bank (`clears_bank`: at least 32 COPYs of zero at one
address, into registers or SLEIGH temporaries, and nothing else there but
heritage's joins), so such a zero is no return value and no argument. A function that is only `vzeroall;
ret`, which returned `double` before, is now `void` too.

The 8-byte trial holds the converted lane and lane 1, the conversion of the
zero `movd` extended into it, which constant folding turns into 0. The
dead-code trim then narrows the return to the 4-byte lane, as it already did
for `cvtdq2ps` followed by `addss`: `float f(int a0) { return (float)a0; }`,
`return (float)(int)(a0 % (a1 + 1U) + a0 / (a1 + 1U));` for
`quot_and_rem_float`, and, with the quotient rule above, `return (float)(int)(a0
% (a1 + 1U));` where MSVC converts a remainder this way. `cvtdq2pd` writes two
8-byte lanes, which upstream already followed. Where lane 1 is not known to be
zero, the return keeps all eight bytes: `movdqu xmm0,[rcx]; cvtdq2ps xmm0,xmm0`
now returns `CONCAT44((float)a0[1],(float)*a0)` where it returned nothing, as
`movups xmm0,[rcx]; mulps xmm0,xmm1` already did, since the low half of a
`__m128` result, a SysV pair of floats and a `float` above which the function
left a stray lane have the same code. A Windows `float` whose sign an `xorps`
with a 16-byte mask flips keeps the mask's second lane the same way, as it does
without a lane write. The stage test
`tests/stages/gh1883-laneglue-x64.xml` covers the shapes above.

### (kuna) The registers a zeroing epilogue clears (`kuna_zerocallregs.rs`)

gcc's `-fzero-call-used-regs` (openssh-portable's hardened builds use `=all`,
the Linux kernel `=used-gpr`) ends every function by clearing the call-used
registers it chose that are not live at the return. With `=all` on x86-64 that
is eight `fldz` and eight `fstp %st(0)` to empty the x87 stack, then `xor
%edx,%edx`, `xor %ecx,%ecx`, `xor %esi,%esi`, `xor %edi,%edi`, `pxor %xmm0,%xmm0`
.. `pxor %xmm7,%xmm7`, `xor %r8d,%r8d` .. `xor %r11d,%r11d`, `pxor %xmm8,%xmm8`
.. `pxor %xmm15,%xmm15`, in register order, right before `ret`. A register that
carries the result is live at the return, so the run leaves exactly that
register alone: `rax` in a function returning an `int`, `xmm0` in one returning
a `double`, both `rax` and `rdx` for a pair, and none in a `void` function.
`ActionReturnRecovery` scores each output register at the RETURN, a cleared
register holds a value the function wrote, and the fill-in takes it. `int
put(int *p, int v) { int r = check(p); if (r) return r; *p = v; return 0; }`
printed `double put(..)` with `return 0.0;` on both paths from the cleared
`xmm0` (its `rax` is the unresolved result of `check`), a `double` returner
printed `unsigned long f(void) { return 0; }` from the cleared `rax` and lost
its parameter to dead code, a `long` printed `undefined16` whose upper half was
the cleared `rdx`, and a `void` function printed `return 0`.

The rule (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_zerocallregs.rs`,
always on) runs in
`ActionReturnRecovery` once the trials are fully checked, first among the
passes that retire trials before the output fill-in, while the p-code is still
heritage's lift. For each live RETURN whose return instruction makes no call,
it walks back over the instructions of its block that only clear registers. An
instruction clears registers when the last value it leaves in every register it
writes is a provable zero, apart from one-byte flags computed by a comparison,
and it clears at least one register wider than a flag. A provable zero is a
constant zero, a value XORed or subtracted with itself (the operands compared as
the self-cancelling-operand test compares them), or a copy, extension, concatenation or slice of
zeros; a slice lying wholly in the zero half of a PIECE counts too, which is
how heritage reads `edx` back out of the `rdx` a 32-bit `xor` rebuilt around
it. A register write a later write of the same instruction covers is heritage
slicing the old value and does not count. The x87 instructions write the stack
registers with copies of each other and are no clearing instruction, so `=all`'s
x87 block stops the walk. A register is storage in the space of the model's
output entries: a zero stored into a global (`movl $0,gj(%rip)`, which heritage
reads as a copy into that global's own storage) writes memory and stops the
walk too. Counted as a cleared register, it made bash's `rl_on_new_line`,
`movl $0,gi(%rip); xor %eax,%eax; movl $0,gj(%rip); ret`, an epilogue of three
clears with one in storage no output entry names, and its returned zero was
dropped: it printed `void`, where the binary is `return 0;`.

The run is taken for the epilogue only when one of its instructions clears
nothing but registers that no output entry of the prototype model names
(`rcx`, `rsi`, `r8`, `xmm2`), to a zero that no op after that instruction reads.
`xor %eax,%eax; xor %edx,%edx; ret` returns a zero pair; `xor %r8d,%r8d; mov
%r8d,%eax; ret` returns the zero `r8d` was cleared to; and AArch64's `movi
d0,#0` also clears the SVE bytes above `q0`, which are no output entry but are
written by the same instruction as `q0`. An active trial is then marked
inactive when, at every RETURN that has such a run, its value is a zero whose
ops all lie inside that run. A RETURN with no run, such as a tail call, which
gcc does not precede with the clears, has no say, and a trial that holds
anything else at any RETURN with a run keeps its score. The callers' storage
that `voidret` forces, and a declared or DWARF output, are never touched.

What remains is what the same code returns when built without the flag: the
computed `eax`, `xmm0` or `rdx:rax`, and nothing for a function whose result is
an unresolved call's, which `voidret` settles from the callers that read it
(`put` returns `int` again once `main` passes its result to `printf`). On
openssh-portable's `sftp` 91 of 533 functions change, 75 of them DWARF-`void`
functions that printed a return value; binaries built without the flag do not
change. The binary cannot tell everything apart: under `=all-gpr` or `=all-arg`
a `return 0` whose `xor %eax,%eax` the compiler places right before the run
reads the same as the run's own first clear, so such a function returns `void`
unless a caller reads its result. Under `=all` the x87 block separates the two,
and a `void` function's `rax` is cleared after it. The stage test
`tests/stages/gh847-zerocallregs.xml` decompiles gcc 11 `-O2
-fzero-call-used-regs=all` code, two of its functions cleared `=all-gpr`.

### ARM scalar VFP contracts

The ARM default model (`ARM.cspec`) lists the VFP registers only as the 4-byte
`s0`-`s15`. A hard-float function returns a `double` in `d0`, which overlaps
`s0` and `s1`, so return recovery cuts it to its low word:
`vmov.f64 d0,#1.5; bx lr` prints `unsigned int fixed(void) { return 0; }`, and a
`double` parameter read from `d0` is never a parameter at all.

`armfloatreturn` (on by default; `decompiler/crates/kuna-decomp/src/p4_calls/kuna_armfloatreturn.rs`)
changes this only for an ARM ELF whose container states the VFP procedure-call
standard. Both options are also members of the `aggressive` preset, so the preset
owns them; every image without that ABI evidence, the datatest corpus included,
prints byte-identically. Over 177
probe binaries (six C sources built by gcc and clang for ARM and Thumb Linux
and Cortex-M4F/M7, hard-float, softfp and soft-float, at -O0, -O2 and -Os), the
soft-float and softfp images print byte-identically with the options on, and
no function whose return and parameter types matched the source stops
matching it. The loader decides that once per image
(`decompiler/crates/kuna-analysis/src/loader/kuna_armfloatabi.rs`): a linked
EABI5 executable or shared object must carry the hard-float ABI flag in its
header, and any `.ARM.attributes` it has must agree; a relocatable object must
say `Tag_ABI_VFP_args=1` in `.ARM.attributes`. Soft-float, `softfp`,
conflicting, malformed, section- or symbol-scoped attributes, a raw image and
the Ghidra front-end all state nothing, and the option then changes nothing.

On such an image the library prototypes that declare a `float` or `double`
are parked before the first decompile
(`kuna_armfloatreturn.rs (park_float_library_prototypes)`): the libc float rows
and the `<math.h>` table that x86 and AArch64 take at load (chapter 01), on the
names the image imports. They are parked before the first function's
`Funcdata` is built, since each `Funcdata` takes its snapshot of the parked
callee prototypes when it is created: parked any later, the first function
decompiled (the only one, for `kuna decompile`) reads none of them. A function
that already carries a prototype from another source keeps it. Without them a PLT stub such as `log` or `strtod` was
recovered `void`, its first reader decompiled reading `d0` after the call, and
the return-recovery redo then decompiled the stub and every reader again
(`voidret`): on libmpg123 that is its largest function a second time, +18% of
the run. With them the readers see `double log(double)` the first time, which
also types the arguments (`sincos` keeps libvorbis `mdct_init` from returning the
`double` it leaves in `d0` for the next call).

On such an image each function's copy of the default model gains an 8-byte
float entry for every `d0`-`d7` register over its two s-register entries, on
input, and one for `d0` on output; `d1`-`d3` are not return storage. A whole
double fills both single-register groups when holes are filled, so the
s-register it covers is not a missing parameter, and an unused `d` slot below a
used double parameter is filled by one 8-byte parameter rather than two 4-byte
ones (`double second(double x, double y) { return y; }` keeps `y` second). An
unused parameter that only fills a VFP slot below a float-typed one is typed
`float` or `double`, so the printed prototype still puts that parameter in its
register; below an integer-typed half it keeps its default type.

Each added `d` entry is one register, the double-width view of its two `s`
entries, not a join of two pieces: overlap resolution would give it the
per-piece checks of a containing entry, which drop a trial formed on some path
by what a call left behind, and a lower standing than the first float entry.
It gets neither, so a return that is a call's result on one path and computed
on another (`if (x > 1.0) return half(x); return x * 3.0;`) is judged as it is
in `s0`, and both paths keep their value instead of the function printing
`void`.

An 8-byte `d` input that no op reads whole -- every read, through casts, copies
or a right shift by 32, ends in a 4-byte piece -- holds two floats in `s0` and
`s1`, not a double, and is not made one 8-byte parameter. It keeps that slot only
when a later VFP input is read, so the later parameter keeps its position.

Return trials are scored as usual, and the wider `d0` entry then wins the
fill-in over a 4-byte `r0`. A value a call left in `d0` is therefore retired
first: when an integer return trial holds, at every RETURN, a value the
function computes and only returns (not a call's output), a VFP return trial
whose value at some RETURN is only what a call left in the register, or the
register as the function received it, is marked inactive
(`kuna_armfloatreturn.rs (drop_call_leftovers)`). `half(x); return k + 1;`
returns `k + 1` in `r0`, not `half`'s double, and libmpg123's `mpg123_getpar`,
which loads a double into `d0` on the one path that converts it and returns a
status in `r0` on every path, keeps its `int` return. The VFP trial is also
retired when every value the function wrote to it and hands to an exit is a
temporary the body uses for something other than the return
(`kuna_armfloatreturn.rs (temporaries)`): gcc compiles `(unsigned)(0.0 - x)`
by widening `x` into `d0`, subtracting it and returning the converted
difference in `r0`. A function that returns `half`'s result and merely uses
`r0` as scratch keeps the double.

A `d0` trial is also retired when every value the function wrote there and
hands to an exit is the low half of a wider vector register
(`kuna_armfloatreturn.rs (drop_vector_halves)`); what a call left, the incoming
register and an indirect effect are neutral. AArch32 NEON has no double lanes,
so such a value is a vector temporary: libsoxr's NEON `pffft_real_preprocess`
leaves the low half of a vector it stored in `d0` and stays `void`. A scalar
double the code computes and leaves in `d0` is not told apart from a result:
libvorbis's `mdct_init` computes the argument of its next `sincos` call at the
bottom of a loop and leaves it there on exit, which looks like a loop that
returns its last value until the call's prototype says `sincos` takes it, so it
prints `double`. The machine code cannot tell every case apart: a `void`
function that calls `half` last and leaves `d0` alone, or an `int` stored as
well as returned, looks like one returning `half`'s double. After the output trials are scored, a single used trial in
`s0` or `d0` gives the returned value a float or double type before constant
folding can drop its storage. That lock states the convention's type, not a
declaration, so the float-bits rule (chapter 05) still follows the bit operations that
build such a value (`kuna_armfloatreturn.rs (float_locked_return)`): a
`copysignf` written on the bits of its two inputs keeps two float parameters
instead of two `unsigned int` ones. A returned constant no float literal spells,
a NaN with a payload or a signalling NaN, would print as `NAN`, which compiles
to other bits. Once the literal-pool load it comes from has folded, at the
start of each type-inference pass, each such constant that reaches a RETURN
through copies and merges keeps the unsigned integer of its width
(`kuna_armfloatreturn.rs (unlock_unspelled)`), so the float return reinterprets
its exact bits: `float qp(void) { return ((union { unsigned int from; float
to; }){ .from = 0x7fc00123 }).to; }`. A function whose constant arrives any
other way gives up the lock, and its return is typed as `floatret` types it.

The lock is not placed where a returned value arrives unchanged, through
copies and merges, from a parameter outside the VFP registers
(`kuna_armfloatreturn.rs (core_input_leaf)`): `float from_bits(unsigned u)` is
`vmov s0,r0; bx lr`, and a float lock would spread to the parameter, so each
caller's integer would be converted by value. Such a function keeps the
integer return `floatret` gives it, as with the option off. An unoptimized
build spills the integer to the stack and reloads it into `s0`; that round trip
is visible only once the stack is in SSA form, so at the start of each
type-inference pass a float-locked return that forwards an input outside the
VFP registers gives up the lock (`kuna_armfloatreturn.rs (unlock_unspelled)`),
and `from_bits` at `-O0` keeps its integer parameter too. A caller that holds
a callee's convention float as integer bits reinterprets it, so with the option
on that read does not withdraw the callee's float return
(`kuna_armfloatreturn.rs (convention_float_storage)`, read by `voidret`).

A tail call that forwards its float parameters untouched, such as `atan2f`'s
`b.w __ieee754_atan2f`, gets them from `passthrough`'s argument claims on `s0`
and `s1`. When the callee states no return a tail call can take (it hands a
parameter back on some path), the wrapper's return comes from `voidret`'s
forced return in the register its callers read, and a passthrough claim on
that register would refuse it. With the option on, a VFP return register that
passthrough claims only as a forwarded argument still takes the forced return
(`kuna_armfloatreturn.rs (forwarded_vfp_return)`): the call that takes the
argument leaves its own result there, so `atan2f` returns
`__ieee754_atan2f`'s float instead of printing `void` beside callers that
read its result.

A float result is written to `s0`, the low half of `d0`, so a function that
converts a double to float leaves `d0` holding the new low word and the old high
word. Before the return width is fixed, a bounded walk checks every normal
return: if each one returns such a piece -- a fresh 4-byte write joined to the
high word of an earlier `d0` value, through copies and joins, where a
predicated join may also carry that earlier value itself -- the trial shrinks
to `s0`. An exit that hands back what a call left in `d0`, or `d0` as the
function received it, is neutral: it fits a float result as well as a double,
so it neither proves nor refutes the narrowing, and the trial shrinks when every
other exit is such a piece and at least one exit is one. glibc's `expf`
converts its double result on one exit and tail-calls `__math_oflowf` on
another, and `logf` hands back its untouched argument on one; all stay
`float`. Whole doubles, mixed-width exits, reassembled halves of one double,
and incomplete or cyclic proofs keep the 8-byte trial.

Two kinds of code use the VFP registers without float parameters or results,
and the widened model leaves both alone. The AEABI run-time helpers and the
libgcc soft-float routines behind them (`__aeabi_*`, `__adddf3`, `__fixdfdi`,
`__floatundidf`, `__ltdf2`, ...) use the base standard in every image, even
where a hard-float libgcc computes in VFP registers inside them. A function so
named is decompiled under the unwidened default model, and so is every call
to one (`kuna_armfloatreturn.rs (base_pcs_helper, helper_model)`), so a
helper's integer result in `r0` is not displaced by a double the caller keeps
live in `d0`. A declared prototype of one, from a parsed declaration or from
debug information (libgcc's `long long __fixdfdi(double a)`, at the address of
`__aeabi_d2lz`), states its types but not its convention, so its parameters and
result are laid out under the core-register model
(`kuna_armfloatreturn.rs (declared_helper_model)`): a Cortex-M7 caller that
passes a double it computed in `d7` in `r0:r1` does not take its own `d0` as a
phantom `double` parameter. A register-bank save or restore, one instruction storing or
loading eight or more VFP registers of which at least one is not an argument
register (the unwinder's `vstmia r0,{d0-d15}`), is neither a read of parameters
nor a result
(`kuna_armfloatreturn.rs (bank_access, bank_saved_input, drop_bank_restores)`).
clang stores eight or more consecutive float or double
arguments with the same instruction (`vstmia r0,{s0-s7}`, `{d0-d7}`,
`{s0-s15}`); covering only argument registers, it stores parameters. The walk cannot tell a
float result from code that deliberately edits the low word of a double; that
code needs an explicit `double` output contract, which skips the walk.

At a call, a live `d` register becomes an 8-byte argument only when the callee
says it takes one: a locked prototype with a parameter there, or a prototype
`protoorder` recovered (in a callee-first `decompile-all`) whose list is
arity-sound and has a float parameter in that register. A live `d0` alone at an
unknown call is not an argument. For that arity check a recovered VFP parameter
reads the recovered list as closed, because a variadic callee receives even its
fixed floats in `r0`-`r3`.

With `armfloatargs`, a call whose callee nothing in the run answers for is scored
as its `s` registers are (`kuna_armfloatreturn.rs (opaque_callee)`): an
indirect call, or a direct one with no stated or declared prototype whose body,
as far as the entry decode reads it, neither reads the register, writes it first,
nor only returns without touching it. That is an undefined symbol in a
relocatable object, an import behind a PLT stub that jumps through its GOT slot,
a wrapper that branches or calls on to such code with the register unwritten, or
a body the decode cannot finish, such as one kuna decodes in the wrong
instruction set. There a double the caller computes, loads, converts or moves
into a `d` register for the call is an argument, so `sink_d(d * 3.0)` keeps its
argument and the multiply, and glibc's `ostream::_M_insert<double>` passes its
double to the virtual `num_put::do_put`. As for `s0` and `r0`, a `d0` the caller
only forwards from its own entry, an earlier call's result left in the register,
and a value the caller also reads elsewhere are not; the first two are
limitations those registers share (`gd(fd())` compiles exactly as `fd(); gd();`
would). A callee whose decoded body never reads the register still answers for
itself and receives nothing. A call that does not return, by its prototype,
the halt flow plants after it, or flow's no-return warning at a tail call,
takes no double this way: what is left in a `d` register at `__stack_chk_fail`
is the caller's own value. glibc strtod's `round_and_return` shares one call to
`__stack_chk_fail` between a path that leaves its entry `d0` and one that leaves
the result it returns, so `d0` there merges the two. Two values reach such a
call without being a double argument (`kuna_armfloatreturn.rs
(opaque_non_argument)`): a piece of two single-precision words, such as glibc's
`acospif` computing a float into `s0` for `__math_invalidf` while it writes `d0`
whole elsewhere, and a value that also reaches a RETURN, the caller's pending
result left in `d0` at a call nothing marks as not returning, such as glibc's
`drand48` shape around a callee that only spins.

At such a call, a single in the AAPCS-VFP back-fill slot below the doubles that
holds only what the caller left there is that slot, and no later argument fills
it (`fspec.rs (drop_held_backfill)`): `sink_fd(f, d * 2.0)` passes `f` in `s0` and
the double in `d1`, and `s1`, still half of the caller's entry `d0`, is no
argument. A later VFP register counts against the slot only through a trial
that is active or used (`fspec.rs (backfill_hole)`). gcc -O0 computes
`sink_fd(f * 2.0f, d * 2.0)`'s arguments in `s13` and `d7` and copies them into
`s0` and `d1`, so `s13` and `d7` still hold values at the call. They are no
arguments, `s1` stays the back-fill slot, and neither the call nor the caller
gains a float for it.

Declared prototypes and explicit return storage keep precedence throughout.
This is scalar inference, not aggregate or vector ABI reconstruction: a
homogeneous float aggregate returned in `d0`-`d3` (`struct { double a, b; }`,
`_Complex double`) prints as a `double` holding only its first member, and needs
a declared type. The stage test `tests/stages/kuna-arm-float-return.xml` runs a raw image,
a relocatable object and a linked PIE with the option off and on; the CLI tests
in `decompiler/crates/kuna-cli/tests/arm_float_returns.rs` cover narrowing,
widening, metadata controls and explicit contracts. ABI references:
[AAPCS32](https://github.com/ARM-software/abi-aa/blob/main/aapcs32/aapcs32.rst),
[AAELF32](https://github.com/ARM-software/abi-aa/blob/main/aaelf32/aaelf32.rst), and
[Addenda32](https://github.com/ARM-software/abi-aa/blob/main/addenda32/addenda32.rst).

### A function whose result a caller reads returns it (`kuna_voidret.rs`)

`call g; ret` is what both `void f(void) { g(); }` and `T f(void) { return
g(); }` compile to, and the function alone cannot tell them apart: the value in
the return register at its RETURN comes straight from a call, which
`ancestor_op_use` refuses ("a call is never a good indication of a single
parameter"), and a wrapper that never names the register gets no return trial
at all, because heritage registers one only for a range some op reads or writes.
So every such wrapper was recovered `void`, while its callers, compiled against
a declaration that returns a value, read the register after the call and
printed the read: `v6 = sub_18a0f(4,v22)` beside `void sub_18a0f(unsigned int
a0,char *a1)`, and for a float `v1 = (float)qnan()` of a `void qnan(void)`.
Neither is C. Over the 45-binary cast corpus main printed 2,126 such uses.

This is a correction, not an option, and it lives on the callee-first surface
(`decompile-all`, `decompile-project`). After each function's final decompile,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_voidret.rs (record)` files what
the function returns (`void`, a float, or another value; nothing for a declared
prototype) and, for every call it makes, the storage it reads of the call's
result: the bytes the result's uses consume, at the register's least significant
end (`kuna_voidret.rs (read_storage)`), so a `movss` of an `xmm0` result reads
four bytes whatever width the call's output was recovered at. Where
`ActionSetCasts` converted the result and left the call writing a temporary only
the conversion reads, the conversion's output holds the register, so the storage
and the type the reader holds the result as are read there
(`kuna_voidret.rs (holder)`); the temporary carries only the call's own type.
A wrapper every caller converts (`v7 = (char *)sub_a7d7(..)`) is redone like any
other. A joined pair
(`rustabi`'s `rax:rdx`) is filed whole. Every read is filed whatever the order,
because a caller is not always decompiled after its callee (a call the call
graph missed, a cycle). `kuna_voidret.rs (due)` then names the `void` functions
a caller reads a result from, each with the widest storage its callers read
(callers that read different registers refuse the function), and the driver
(`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs (VoidReads::settle)`)
decompiles them again in plan order. It settles after every function of the
callee-first plan, not once the plan is done: a wrapper is redone as soon as its
first reader is decompiled, so every later reader reads the wrapper's return
the first time it is decompiled. A reader decompiled later that reads the
wrapper wider forces it again at that width, and one that reads another
register withdraws it: it returns nothing again, as before. Settling after
every function does not walk every callee's claims each time: `due` looks only
at the callees left unsettled since its last look, those whose claims, recovered
return, return storage, forced storage or withdrawal changed, those it last
forced or withdrew, and those it forced before a caller computed with their
result, once one does. A callee's verdict reads nothing else, and one that acts
leaves nothing to do the next time, so every other callee would come out empty.

Callers that read a register pair and callers that read only its least
significant register agree on that register (`kuna_voidret.rs
(common_low_register)`): the function is forced to it, at the widest of those
reads. The reader of the pair found a value in the register above and used it,
which says nothing about what the function returns there. openssh's
`auth_restrict_session` hands the result of `sshauthopt_new` and the `rdx` it
finds beside it to the no-return `fatal`, so it reads `rdx:rax` where every other
caller reads `rax`, and `sshauthopt_new` (`ret = calloc(1, sizeof(*ret)); if (ret
== NULL) return NULL; ret->force_tun_device = -1; return ret;`) was withdrawn and
printed `void`; an ARM caller that reads `r1:r0` beside callers of `r0` did the
same to u-boot's `find_ino` and betaflight's `nextArg`. A function already forced
to the pair that still returns nothing is forced again to the low register. The
pieces are the join's own, least significant last, so where a big-endian pair
puts the high word in the first register the low registers differ and the
callers still disagree.

A function recovered returning a value in storage that shares no byte with the
register its callers read is forced the same way (`kuna_voidret.rs (displaced)`).
gcc's `-fzero-call-used-regs` ends a function by zeroing every call-clobbered
register but the return register, so in `int put(int *p, int v) { int r =
check(p); if (r) return r; *p = v; return 0; }` the epilogue's `pxor
%xmm0,%xmm0` made `xmm0` a realistic constant return while `eax`, a call's
tested result, was refused: `put` printed `double put(..)` returning `0.0` on
both paths beside callers reading `eax`, and openssh's `xmalloc` family printed
`unsigned long xmalloc(..) { ... return 0; }`. Forced to `eax`, the trial there
is accepted and the model maps the output to it. The forced decompile comes
before the withdrawal of a float return the callers refuse
(`Ledger::displacing`); a function that still returns the float afterwards is
withdrawn as before.

In that decompile the function's return storage is seeded
(`kuna_voidret.rs (seed)`, the register pieces of a joined return such as a
`struct timespec` in `rax:rdx`), together with what each of its callees was last
recovered to return. Unless an op of the function names storage that reaches
outside it, `kuna_voidret.rs (plant)` gives every live RETURN a read of it and
registers the return trial itself, the way `passthrough` does for a claimed tail
call, and heritage's `guardReturns` leaves that piece alone
(`kuna_voidret.rs (planted_overlaps)`). A name inside the storage does not stop
it: heritage sizes its own trial by the range the function names, and gcc -O1's
`key_ssh_name`, `call key_type_plain; call type_name; ret`, names only the
`eax` of the first call's result, so it returned `unsigned int` around
`type_name`'s pointer while its caller read all of `rax`. Only the pieces planted are left out: in
i386 `call zsum; or $0xff,%edx; ret`, whose callers read `edx:eax`, `eax` is
planted and the `edx` the function writes keeps the trial heritage gives it.
Where `passthrough` claimed the storage as an argument the function forwards to
a tail call, and a call reaches every live RETURN, nothing is planted, and the
callers' read reaches the RETURN only through the tail callee's result: ARM
u-boot's `bootm_run` is `ldr r1,=..; movw
r2,#0x80f; b boot_run`, which leaves `r0` as it found it. Each tail callee still
recovered `void` that a live RETURN is reached from (`passthrough`'s
`producing_call`) then gets a read of the storage filed for it
(`kuna_voidret.rs (claim_tail_callees)`), as a path returning a `void` callee's
result does below. Forced in turn, `boot_run` (`str r1,[r0,#0x14]; ..; b
bootm_run_states`) returns its own tail callee's result, and `bootm_run` is
decompiled again as a function waiting on it, where `passthrough` hands that
result on.
A RETURN that no call reaches hands back the argument itself where the first
argument and the result share a register (AArch64 `x0`, ARM `r0`): `if (!p)
return 0; return key(p);` is `cbz x0,1f; b key; 1: ret`, and the path to `ret`
sets nothing. The read is planted there, and such a RETURN counts as one that
returns a value (`kuna_voidret.rs (leaves_argument)`) when another live RETURN
sets the register and a caller computes with the value (`kuna_voidret.rs
(used_storage)`). Where none sets it, the function stays `void`: a caller compiled
with gcc's `-fipa-ra` may be reading its own value past the call. It stays `void`
too where a caller only returns the value or passes it on, since `void f(T *p) {
if (p) free(p); }` is the same code: libksba's `ksba_free` leaves in `x0` what
callers with a result of their own hand back on another path.
The argument is followed through copies and joins of that register alone
(`kuna_voidret.rs (left_in_place)`), since every ARM `bx lr` copies `r0` onto
itself. A function forced before any caller computed with its result is
decompiled again when one does (`Ledger::forced_before_use`), so a first caller
that only passes the result on does not decide. A single-function decompile takes
the read its callers' machine code gives (`callerreads`, below) for such a
computation. Pinned by `tests/stages/kuna-keptarg.xml`,
`tests/stages/kuna-keptarg-arm.xml` and
`decompiler/crates/kuna-cli/tests/kept_argument_returns.rs`.
Where paths meet before the RETURN, heritage refines a planted range wider
than every write at the narrower name the function uses and merges each piece
on its own, which no rule joins again; a trial returned whole is then refused
(`kuna_voidret.rs (merges_in_pieces)`). gcc -O1's `wrap`, `call pick; test
%eax,%eax` and then one of two `getname` calls before a shared `ret`, returned
`CONCAT44(dat_4,v2)` and stored the upper half of `getname`'s pointer into
`dat_4`, a register piece printed as a global, on each path; it stays `void`.
A trial that every path sets no wider than its low piece is narrowed to that
piece (below), which leaves the merged pieces above it out of the return:
openssh's `int sshbuf_reserve`, whose `eax` and the rest of `rax` merge apart,
is read in all of `rax` by `sshbuf_put_u64`, which returns the result as it
finds it, and now returns its `int`.
`ActionReturnRecovery` then marks a
trial on that storage active (`kuna_voidret.rs (score_forced)`) only when the
value is the return value at EVERY live RETURN: `AncestorRealistic` accepts it,
and `ancestor_op_use` finds it used only on its way to the RETURN. In this
caller-driven walk, up to 32 merges cost no recursion level:
five nested branches can otherwise exhaust the search before it sees even
one of the writes. The use check itself has two
changes. A call's result (or its INDIRECT creation) that nothing else uses
counts, where upstream refuses it outright
(`Funcdata::kuna_forced_scoring`). And the value may have any of the uses a
returned value has besides being returned (`kuna_voidret.rs (returned_use)`,
`kuna_voidret.rs (scoring_return)`): it may be stored, or be the address a
store or a load goes through, be branched on, be passed to a call, or be handed
back in another register. `gi = a * 3; return gi;` stores the `eax` it returns,
`if (r > 7) gj++; return r;` tests it, and `x = *p; gi = x + 1; gj = x; return
x;` leaves `x + 1` in `edx`, a register the callers do not read. A constructor
stores through the pointer it returns (bash's `rl_make_bare_keymap`, `keymap =
xmalloc(..); for (..) keymap[i].type = ISFUNC; return keymap;`), a scanner loads
through the pointer it advances (`while (*p == ' ') p++; return p;`, gnulib's
`component_start`), a list walk loads through its cursor, and a checksum loop
passes its running value to the call that updates it (betaflight's
`crc16_ccitt_update`). It may also be added to another variable, which makes it
an index: gnulib's `base_len` (`for (len = strlen (name); 1 < len && name[len
- 1] == '/'; len--) continue; return len;`) loads through `name + len - 1`, and
what that sum reaches is not a use of `len` itself.
Upstream's `onlyOpUse` refuses all of these, to tell a value passed in a
register from a variable that happens to sit there; with a caller reading the
register after the call that question is settled, since the convention leaves
the register clobbered there and a caller reads it only for the result. The
refusal printed `void f(int a0) { gi = a0 * 3; }` beside `printf("%d\n",
f(2))`, gnulib's `xmalloc` (`p = malloc(n); if (!p) xalloc_die(); return p;`)
as `void` beside every caller using its pointer, and `rl_make_bare_keymap` as
`void` beside `v1 = rl_make_bare_keymap();` in each of its callers. A
single-function decompile asks its callers' machine code instead
(`callerreads`, below). A function that leaves its caller's register in place
still stays `void`: its entry value of a register no parameter arrives in is
not realistic, which is also what keeps a register gcc's `-fipa-ra` lets a
caller keep across the call from being taken for a result. The value printed is
the one the register holds at each RETURN, so a path the binary never takes
(the fall-through of an `error(nonzero, ...)` that flow keeps) returns whatever
is left there. Over the decbench corpus (257 binaries at O2 without inlining
and at O0, 35,197 and 34,473 functions), these rules with the agreement on a low
register and the tail callee's read above turn 218 and 17 functions from `void`
to a value. Every one whose source signature could be read returns a value
there (152 and 15), but one at O0: coreutils `factor_insert_multiplicity`, whose
only reader returns its result and is itself a `void` function recovered
returning a value. No function lost its return.

The trial is returned no wider than the callers read and than every path sets
(`kuna_voidret.rs (defined_width)`). Heritage sizes the trial by the range the
function touches, so gcc -O0's `if (tz) return setenv(..); return unsetenv(..);`,
which loads a string address into `rax` before each call, gets an 8-byte `rax`
trial whose value at the RETURN is `PIECE(<killed by the call>, eax)`: taken
whole, the function returned `unsigned long` and printed `return v2;` of a
variable nothing assigns. Following the value back through copies, joins and
pieces, a register a call kills (an INDIRECT creation on an indirect-zero), the
function's entry value of a register no parameter arrives in, and the part of a
call's possible result outside the callee's declared or stated return storage
(`kuna_voidret.rs (returned_by_the_call)`: the rest of `xmm0` beside a `float`)
set nothing, and the least significant bytes every path sets bound the width.
For a `SUBPIECE`, count from the byte it selects, carrying that offset through
copies, merges and extensions. On x86-64 a function can set `bh`, copy `rbx`
to `rax`, then return `ah` in `al`. The untouched `bl` does not contribute to
that result. A slice whose first byte is unset still has no defined width.
A narrower width returns a `SUBPIECE` of the value in the narrower register
(`kuna_voidret.rs (narrow)`), which the subvariable rules pull back through the
joins to the calls, so the wrapper returns `int` and the value its calls
compute. That also keeps the register's other values out of the return
variable: taken at `rax`'s width, cp's `overwrite_ok` merged the `fprintf`
arguments it computes in `rax` with the `bool` it returns into one `char *`, and
tar's `argp_parse` branched on the `int` error through a variable the merge left
unassigned. A trial above the least significant end of the storage the callers
read (the upper half of a `double` split in two) is returned only beside an
accepted lower one. A return the callers read in several trials is returned
whole or not at all (`kuna_voidret.rs (whole_or_none)`, after the model maps the
trials): when the model leaves out a trial that every path sets -- the `edx` of
a 32-bit `call ins16; ret`, which upstream's multi-precision check takes for a
register the call clobbered -- every trial on the callers' storage is dropped and
the function stays `void`, since `eax` alone would hand its callers the low half
of a 64-bit value. A path that sets nothing refuses the trial; when what it
would return is the result of a callee still recovered `void`, the function files
a read of that callee (`kuna_voidret.rs (void_results)`), which makes the callee
due, and returns nothing until the callee does. The read is of all the storage
the function's own callers read, where the piece it hands on lies inside it
(`kuna_voidret.rs (as_wide_as)`): asked for `eax` alone, a callee handing on a
pointer returned `unsigned int` and its wrapper then took that width; asked for
`rax` in two pieces, it was asked for two registers and stayed `void`.

A trial narrower than what the callers read is refused, and the function stays
`void`, where a path returns what a callee returns wider, or of a width nothing
states (`kuna_voidret.rs (hands_on_unstated)`): the value is followed back
through copies, phi-nodes, pieces and the calls an INDIRECT guards to the calls
whose result it is, and the callee's declared output, its `callrettype`
statement, or the storage its own last decompile returned a value in (`record`
files it beside what the function returns; a `bool` is stated to no one) gives
the width (`kuna_voidret.rs (callee_return)`). This is the
net under the plant above, for a trial heritage sized when an op names storage
reaching outside the callers' read. A trial that may carry a
float is refused the same way where a path returns what a named callee nothing
declares returns: a floating-point register of the model's outputs, or any
return storage on an image that does not state a hard-float convention. A
relocatable object declares no `strtod`, and `double parse(const char *s) {
return strtod(s, 0); }` printed `unsigned long parse(..) { return
strtod(a0,0); }`, which converts the `double` by value once compiled against
`<stdlib.h>`, whether the reader keeps the bits as an integer or stores them as
a `double`; soft-float ARM printed `unsigned int parsef(..)` around `strtof`. A
call through a pointer is typed by the listing itself (an import stub's
`(*dat_4018)()`), so it does not count.

The value's type is whatever it is: the callee's stated return through `callrettype`, a float for a float
register (chapter 05). A forced function whose RETURN carries no value once the
returns are built is made `void` (`kuna_voidret.rs (void_unless_returned)`),
as upstream's `updateOutputTypes` would. `ActionOutputPrototype` leaves the
output alone when the RETURN has no value. Before restarts cleared the
unlocked output (chapter 03), a MinGW `-O0` function whose `mov eax,[iat];
call eax` resolves to `ExitProcess` restarted, the pass before the restart
returned `eax` joined with what the unresolved call left, the pass after it
refused the bare handle where the returning path also loads through it, and the
function printed `int f(..)` around a bare `return;`. The pass after the restart
now returns the handle alone, which its caller reads (`returned_use` above).

A redone wrapper reads its own callee's result in turn, so each settling
repeats, up to ten rounds, reaching one function further down a chain of
wrappers (to the import stub at its end) and, once a wrapper returns, one caller
further up it. The redo keeps what the function's statement and recorded return
were before it (`callee_first.rs (VoidReads::redo_in_plan_order)`), and a
function whose redo changed either has every reader decompiled before that redo
decompiled again (`kuna_voidret.rs (stale_readers)`) when it now states a return
to `callrettype`, returns a float, or had its float return withdrawn; a callee
that states nothing has nothing to hand a reader, and only a wrapper still
waiting on it is redone. The readers and callers a change can name are listed
when the redo makes it (`kuna_voidret.rs (Owed)`): a function is filed as one
only by its own decompile, which comes after, so the list never grows, and each
settling drops the functions decompiled since and forgets a change with none
left. Such a reader typed the
call's result itself, against a callee it saw return nothing, and kept that
text: cp's callers printed `unsigned long v10 = sub_18a0f(4,a1)` beside `void
*sub_18a0f(..)`, which is not C, and find's printed `*(unsigned int
*)(sub_ef32(a0) + 0x24) = v`, which C scales by the `struct_56` the callee now
returns and so writes far past the field. Redone, the reader takes the
statement through `callrettype`, or, where it refuses it, converts it
explicitly (`callrettype`'s refused statements, below). A reader over
`AUDIT_MAX_OPS` (1,000 live ops) is redone only where its stale text computes a
wrong value: an offset taken in place from a result the callee now declares a
pointer to something wider than a byte, a float result held as something
else, or a float held from a callee whose float return was withdrawn. Its other stale text is an assignment between a pointer and an integer of
the same width, which the listing leaves unconverted: redoing every such reader
cost bash -O2 30 seconds, one `execute_command_internal` alone ten.

Where `armfloatreturn` applies, the widened model gives many more callees a
float return, so a reader over `AUDIT_MAX_OPS` is not redone for a float result
it held as something else, and a function over it keeps a float return its
readers refuse rather than being withdrawn and decompiled again. On the armhf
libraries measured, that was NEON code leaving a vector in `d0` (libpixman's
composite routines, each decompiled twice, +7.7% of the run) and a large reader
of a mis-decoded function (libtwolame, +7.5%); neither redo changed a printed
signature.

A float return a reader keeps as another type is withdrawn
(`kuna_voidret.rs (withdrawals)`). No C declaration serves a reader that holds
the result in an integer, `unsigned int v3 = clampf(..)` stored through an
`unsigned int *`, and one that uses it as a float: `v3 = clampf(..)` converts
the float by value where the machine moved its bits. `record` files the reader
(`kuna_voidret.rs (held_as_float)`), whatever storage the call's output sits in,
when the result, or any copy of it, is not
a float, is cast to something else, or reaches a place C converts it by value:
an argument whose parameter the call's declaration, or the callee's own
decompile, types as an integer or a pointer (`f2u(getf(p))` beside `unsigned int
f2u(unsigned int)`), a store through a pointer to an integer or a pointer, or a
RETURN of a function that does not return a float. The callee's parameter types
come from `protoorder`'s statement or, where it states nothing, from the
parameter classes `record` files for every function without a declared
prototype, handed to each caller by `seed` (`Funcdata::kuna_callee_param_float`).
A function whose own return converts the value it hands back from another type
(`return (float)a0[3];` of an `int *`) files itself.

A move between register classes converts nothing, and the C prints a
same-width cast between a float and an integer as a reinterpretation of the
bits (chapter 09). So a RETURN fed by a cast of a bit pattern does not file the
function (`kuna_voidret.rs (float_bits)`). The value counts as a bit pattern
when the bit operations behind it (and, or, xor, add, shifts, pieces, phis)
start from a float's own bits or from constants alone. Examples are glibc's
`copysign` `x ^ (x ^ y) & sign`, `nextafter`'s `bits + 1`, `scalbn`'s exponent
field beside the mantissa, and a sign chosen between two constants, each moved
back by `fmov d0,x0`. An untyped call result left in a floating register does
not file it either (`kuna_voidret.rs (float_register_call_result)`): `pick`
tail-calling a complex-double `cboth`, recovered as a 16-byte join, returns
`cboth`'s `d0`, and was withdrawn to `void` beside a reader that casts its
`double`. On the reader side, a same-width cast of the result to an integer (an
`fmov x0,d0`) holds the float's bits, an untyped copy that is only cast to a
float holds a float, and a call that writes more of the register than its
callee returns says nothing (`kuna_voidret.rs (wider_than_return)`): `q0`, read
whole after a call that returns a `double` in `d0`, is the caller keeping the
register. Nor does a read that `calloverlap`'s output guard connects for a
callee that already returns a value in that slot
(`Funcdata::kuna_known_float_read`, chapter 03). For an x86-64 ELF import whose
PLT stub `decompile-all` already gave a return, the stub's float is what its
callers read in `xmm0`, so SQLite's `ieee754func_to_blob`, which byte-swaps the
bits of `sqlite3_value_double`'s result, does not turn the stub `void` for
every other caller. For a callee stated or recovered to return a float there,
the float came before the read: lua 5.3's `str_pack`, which stores
`luaL_checknumber`'s `double` into a union and copies its bytes out, does not
turn `luaL_checknumber` `void` and its callers into
`(double)luaL_checknumber(L,1)`, and ucrtbase `sinf`, which keeps the `double` of its
argument-reduction helper `sub_18002b140` in a `zmm0` it keeps whole, does not
withdraw the helper's `double` either. Each of these filed a function whose
redo printed the same float again. On AArch64 glibc libm, 19 such redos, one of them the 1-second
`__kernel_standard`, made `decompile-all` 10 to 17% slower once doubles stopped
returning `q0` (`kuna_zerofillreturn.rs`).

The function is then
decompiled once more without the float-register vote on its return
(`Funcdata::kuna_float_return_withdrawn`, chapter 05) and without a forced
return, so it declares what it did before this redo and the float vote (an
integer, or `void`), and its readers are decompiled again against that.

A function that hands on a callee's float return keeps returning a float once
withdrawn: gcc -O1's `double wrapd(p, i) { return getd(p, i); }` returns the
`double` `getd`'s own vote gave it, and the reader's `dat_40a0 = wrapd(..)`,
which copies the eight bytes into a `uint64_t`, converted 2.25 to 2. So `record`
files, for every function returning a float, the callees last recovered
returning one whose result reaches a live RETURN through copies, casts, pieces
and phi-nodes (`kuna_voidret.rs (float_sources)`), and `withdrawals` withdraws
those with the function, and theirs in turn, down the chain of wrappers. The
chain is redone in plan order, callee first, so each wrapper is decompiled
against the integer its callee now returns; a reader of the chain that used the
getter's result as a float directly goes back to what it printed before the
float vote. A callee whose float return is declared (a libc row) or computed by
its own float arithmetic is not withdrawn: its float is the type the machine
computes, and a reader holding it as an integer prints what it did without the
vote.

(kuna `kuna_floatbits.rs`, chapter 05.) A float return made of the bits of the
function's float-register input is filed apart (`Ledger::float_bits`, and
`Funcdata::kuna_callee_float_bits` in each caller's `seed`). A reader that
holds the result of one in another register than the helper returns in holds
what the call left there, and refuses nothing (`kuna_voidret.rs
(elsewhere_than_return)`, on the register the caller holds the result in once
the cast pass has reinterpreted it): betaflight's `bl fabsf; vcmpe.f32 s0,
s15; .. pop {r4, pc}`, recovered returning the `r0` the call left, withdrew
`fabsf`'s float from all 73 of its readers. The chain of
wrappers stops at such a function when the withdrawn function also returns a
float of its own arithmetic (`Ledger::own_float`, filed by `record` from
`kuna_voidret.rs (returns_its_own_float)`): withdrawn, that function still
returns a float, and taking back the helper's would change nothing it prints.
A function whose float is only what such helpers return (`float wrapneg(float
x) { return negf(x); }`, its return forced by the callers that read `xmm0`) is
not withdrawn itself when a reader refuses it: withdrawn, it would lose the
forced return and print `void`. The helpers are withdrawn instead
(`Ledger::bits_withdrawn` remembers them), and it is decompiled again as their
reader, returning the integer they now return. A withdrawn helper's parameters
go back to integers as well, so `stale_readers` also returns every function
that called it while it was float (`Ledger::bits_callers`, filed by `record`
for every call, read or not): `from_bits`, which only tail-calls `fbabs`, had
printed `fbabs(((union { unsigned int from; float to; }){ .from = a0 }).to)`
against the final `unsigned int fbabs(unsigned int a0)`.

A forced function whose final decompile still returns, on some path, a register
a call only clobbers -- an INDIRECT creation the call's output never replaced --
is withdrawn the same way (`kuna_voidret.rs (returns_a_call_clobber)`, filed by
`record`). Scoring accepts a call's INDIRECT creation because the call normally
gains that Varnode as its output later, when `ActionActiveReturn` finds it among
the INDIRECT ops right before the call; gcc -O0's `call_f2u(float f) { return
f2u(f + 1.0f); }` builds `f2u`'s argument from two registers, the `PIECE` lands
between the creation and the call, the call never gains the output, and the
function printed `f2u(..); return v1;` of a `v1` nothing assigns. Withdrawn, it
is `void` again.

Two shapes stay outside it. A 16-byte return whose callee states only its low
half (sort's `dtotimespec` hands back `make_timespec`'s `rax:rdx`, and
`make_timespec` itself is recovered as `rax`) becomes an 8-byte return, not a
pair. And a call whose return register the caller heritages whole (gcc writes
all of `xmm0` with `movd`, `pxor` or `movq` before a call) has no output trial
and no read to file (`calloverlap`, chapter 03).

On the 45-binary cast corpus, uses of a `void` function's result, converted ones
included (`v7 = (char *)sub_a7d7(..)`), fall from 5,031 to 1,303, a pointer and
an integer assigned to each other without a conversion from 275 to 162, and no
function prints a new never-assigned return value, a new `CONCAT44` of a killed
register, a new explicit integer-to-pointer conversion, a new value conversion
of a float (tail's `main` keeps the four `(double)lseek(..)` it printed of a
`void lseek`, now of an `unsigned long` one), or new pointer arithmetic C would
scale. The 47 pointer and integer assignments that are new sit in 13 functions,
readers over the size cap or variables the merge left untyped (`xunknown8`,
printed `unsigned long`), and each reads a result of a function that was `void`
before, which was no more C. Most uses left are of functions whose return value
is also compared, indexed or passed on before it is returned (coreutils
`base_len` returns the length its loop tests, grep's `xmalloc` the pointer it
tests against `NULL`): upstream's sole-use rule, which this redo keeps, refuses
them, and relaxing it to accept a tested value brought the scratch-register
merges back.

The same ledger settles a narrow return the function zero-extends (GH-865). On
x86 (32- and 64-bit) and AArch64, `movzbl` or writing `eax` or `w0` clears the
rest of the register, and sub-variable flow trims such a return to the narrow
value
(`kuna_zextreturn`, chapter [05](05-types.md)); the conventions leave the bits
above it unspecified, so the function alone cannot tell `int z32m(..)` from
`unsigned long z32m(..) { return (x * 3) & 0xffffffff; }`. A caller that
computes with the register above the narrow value relies on the zero-extension:
gcc's `call z32m; add $1,%rax` printed `z32m(..) + 1` beside `int z32m(int a0)`,
which C sign-extends, and returned `0xffffffff80000002` where the binary returns
`0x80000002`. The RETURN pull notes each trim of a zero-extended value, and
whether its sign bit may be set (`Funcdata::kuna_note_zext_word`), and `record`
files the narrow storage when the final return is that trim
(`kuna_voidret.rs (file_word)`). For every call it files, besides the storage
its uses consume, the storage its operations compute with
(`kuna_voidret.rs (used_storage)`): the result is followed through copies,
joins, pieces, extensions, and shifts and masks by constants, which move bits
without computing with them, and a RETURN or a call's argument only hands the
register on, unless a shift on the way moved the upper bits where it takes them
(`return (long)z6(x) >> 1`, `sink((long)z8(x) >> 2)`). An unshifted 64-bit
result handed straight to a call (`sink(z9(x))` with a `long` parameter) stays
unread, so `z9` keeps its `int`. Consumption alone was no evidence: a `bool` function that tests a
comparator's result with `sete %al` and returns `rax` whole, its upper bytes
still the comparator's, consumed all of the comparator's register (grep's
`string_compare_ci` over `mbscasecmp`), as did every wrapper that returns an
`int` call's result. Where a function returns a callee's result as it is
(`kuna_voidret.rs (hands_on)`), what its own callers compute with is filed for
that callee too (`kuna_voidret.rs (file_use)`), so `unsigned long w(x) { return
z32m(x + 7); }` widens `z32m` once `w`'s caller adds to `w`'s result in 64 bits.
`due` then names each function whose noted value a caller computes with wider,
where that can change it (`kuna_voidret.rs (widens)`): with more than four
bytes, or with up to four of a value whose sign bit may be set and which is
typed a signed or unknown integer, since a `bool` or an `unsigned char` is
already promoted as the binary extends it. It is named with the widest such
storage, and `seed` hands that to its next decompile
(`Funcdata::kuna_wide_return`), where the pull keeps the whole register for a
caller computing with eight bytes and otherwise makes the narrow value unsigned
(chapters [03](03-ssa-and-simplification.md) and [05](05-types.md)). A
function whose return storage such a redo widened has every reader decompiled
before it decompiled again (`stale_readers`): a reader that took the result as
the narrow value prints `z32m(..) < 0` of an `int`, which the new `unsigned
long` declaration makes false. A reader over `AUDIT_MAX_OPS` is redone only
where it uses the result's sign or width (`kuna_voidret.rs (signed_use)`: an
extension, an ordering, a right shift, a division, a conversion to a float, an
equality with a variable or a negative constant, or any equality or
zero-extension after arithmetic); e2fsck's `main`, which tests such a result for zero and passes it
on, spent three seconds on a redo that renamed one variable. A reader of the
widened callee that keeps only the low word prints the call truncated where
its expression uses the word's sign or width (`narrowed_call_result`, chapter
[09](09-emission.md)): `int eqv(..) { return (int)z32m(x) == v; }` would
otherwise print `a1 == z32m(a0)`, which C compares at 64 bits after
sign-extending `a1`. A convention that extends a narrow return
by its type's sign (PowerPC64's `inttype`) is left alone: there a caller may read
the whole register of an `unsigned int`, which `kuna_zextreturn` already types.
The single-function `kuna decompile` has no callers to ask and keeps the trim.
Over 30 decbench x86-64 binaries and 190 AArch64 objects built from their
sources, 19 functions move toward their source types, and 84 more print a
truncating cast at a comparison of a narrow result of a callee recovered
returning 8 bytes (chapter [09](09-emission.md)), most of them
`(int)f(..) == -1`. A zero-extended
byte its callers compare as an `int` goes from `char` to `unsigned char`: kmod's
`kmod_module_dependency_symbol_get_bind` at three levels, ssh-agent's
`recv_msg`, and dash's AArch64 `arith_prec`. A 64-bit return computed in 32 bits
gets its width: gnulib's `default_block_size` (`uintmax_t`) goes from `int` to
`unsigned long` in du, ls and find, with its reader `humblock`'s `uintmax_t *`
going from `long *` to `unsigned long *` and du's `main` passing it a typed
global; e2fsck's `ext2fs_iblk_set` and `set_undo_io_backup_file`
(`errcode_t`) go to `uint8`; find's `get_format_specifer_length` (`size_t`)
goes from `char` to `unsigned long`, its reader only renumbered; and dash's
`hashvar` and bash -O0's `pshash_getbucket`, which compute a pointer in 32 bits,
return 64-bit values (a `char *` for bash).

### A return register one path leaves as it was (`kuna_leftover.rs`)

`void f(T *p) { if (p) g(p); }` leaves `g`'s result in `rax` on one path and its
caller's `rax` on the other. Code that saves the register and loads it again, as
the exit of a virtual machine does, passes return recovery as a value moved into
the return register, and the function printed `return v1;` with a `v1` nothing
assigned on the second path. So does clang's `push rax; call g; pop rax; ret`, which
aligns the stack and returns with the `rax` it was entered with.

Once return recovery has settled its trials, each later pass of the main loop looks
again, because a register saved on the stack shows its source only after the stack
is resolved. The RETURN value is dropped when, at every live RETURN, each byte
comes only from two sources: the entry value of that same register, or what a call
left in it (`decompiler/crates/kuna-decomp/src/p4_calls/kuna_leftover.rs (drop_unset_return)`).
At least one path must bring the entry value. A function written to return
something has a value there on every path, so the register is a leftover. The
register must not be one a parameter can arrive in, and the convention must pass
parameters in registers: a static function of 32-bit gcc takes its first argument
in `eax` under a convention that names only the stack. A path that writes the
register, a zero included, keeps the return, and so does a caller that reads the
result (`Ledger::forced`, above). A result every path takes from a call stays:
`void f(void) { g(); }` and `T f(void) { return g(); }` are the same code. Pinned
by `tests/stages/kuna-leftover.xml`.

### Raw caller reads prove a return outside callee-first settling (`kuna_callerreads.rs`)

`kuna decompile` decompiles one function, so no caller of it is decompiled
beside it and the ledger above has nothing to settle: `int f(int a) { gi = a *
3; return gi; }`, compiled to `lea (%rdi,%rdi,2),%eax; mov %eax,gi(%rip); ret`,
printed `void f(int a0)` while `kuna decompile` of its `main` printed
`printf("%d\n",f(2))`. The function alone cannot tell the two readings apart,
because `void f(int a) { gi = a * 3; }` compiles to the same three
instructions. Its callers can, and the machine code after each call says what
they do with the register.

The Listing files (`kuna_callerreads.rs`, always on), for every direct
call it walked, the callee's entry and the address the call returns to
(`decompiler/crates/kuna-analysis/src/listing/kuna_callerreads.rs
(call_returns)`), and the commit parks the sorted pairs on the architecture
(`Architecture::kuna_call_returns`). After the shared decompile step's
drives (chapter [00](00-overview.md)), a function recovered `void` with a model,
no declared prototype, no locked output and a live RETURN is checked by
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callerreads.rs (read)`. It
decodes up to 32 of its callers from the addresses their calls return to, with
the bounded read-before-write walk `calleedeadarg` takes of a callee's entry
(`kuna_calleedeadarg.rs (probe_entry)`): every path, up to 192 instructions,
ending at the next call, return or indirect branch. A caller reads the result
when a path reads the low byte of one of the model's output registers before
writing it (`CalleeEntryDead::low_read_width`). The register zeroing idioms
(`xor %eax,%eax`), a register compared with itself, a push of several registers
at once, and a walk that met an instruction it could not decode or ran past its
budget do not count.
The ABI leaves the output registers clobbered by the call, so a read there is the
call's result. The storage is the first output register a caller reads, at the
widest width the callers read it from its least significant end, rounded up to a
power of two (`mov %eax,%esi` reads four bytes, `test %al,%al` one, `mov
%rax,%rdi` eight); callers that read different registers refuse the function.

The step then forces that storage the way `decompile-all` does
(`kuna_callerreads.rs (force)` files it in `Ledger::forced`, which
`kuna_voidret.rs (seed)` reads) and drives the function once more, so the forced
scoring above decides: a value also stored to a global, stored or loaded
through, branched on, passed to a call, or left in another register is returned,
and so is a call's result, while the function's entry value of a register no
parameter arrives in still refuses it. The stage test
`tests/stages/kuna-retvalue.xml` decompiles gcc -O2's `make_cell` (stores
through what `malloc` returned), `skip_blanks` (loads through the pointer it
advances) and `lookup` (walks a list through its cursor) alone, each read by
`main`, and a `push_cell` whose result `main` ignores stays `void`. The forcing is undone
after the drive, and the redo is kept only when the function then returns a
value; otherwise the first decompile stands. When the callee-first driver has a
call graph, it settles returns from its decompiled callers and skips this raw
check. Other batches use the raw evidence just as a single-function run does.
For example, a selected function can return an indirect call's result because
an unselected direct caller reads its return register. Float global scanning
still follows batch size. A function nothing calls directly, or whose callers
all ignore the register, stays `void`. Over every function
of gzip, dash and diff at -O2 (941), 17 change, each from `void` to the value its
callers use: dash's `ckmalloc`, `ckrealloc` and diff's `xrealloc` return their
pointer, `findkwd`, `stnputs`, `pstrcmp`, `xvsnprintf` and `shell_quote_length`
return what they tail-call or call, and nine PLT stubs return the import's result
(`v1 = (*dat_17e58)(); return v1;` for `lseek`). Each prints the signature
`decompile-all` prints. Only a function whose callers read it pays for a second
drive.

On a headerless Thumb image, the partition walk retains unconditional direct
calls and their decoded continuations without constructing a cross-reference
model or counting call-like bytes found only by the linear sweep
(`decompiler/crates/kuna-analysis/src/listing/kuna_callerreads.rs
(raw_call_returns)`). Predicated calls provide no evidence: execution can reach
their continuation without calling the function. With `protoorder` on, a
discovered caller that consumes the whole `r0` word before overwriting it or
reaching another call can justify a redo, even when only the wrapper is
selected. When a caller has a declared byte bound, the entire call instruction
must fit. At every continuation step, the full instruction must be mapped,
decoded, uniquely owned by that caller, and within the same declared bound.
A branch can skip over an intervening entry, but its target cannot supply
evidence if another entry also reaches it. When Thumb IT skips a register
write, that edge keeps the register state from before the write.
A `bl` followed by an ordinary `pop {..., pc}` often needs more than that read:
a raw image does not say whether the unknown callee returns an integer or
floating-point value in `r0`.
With `callrettype` on, the redo can temporarily use the proved return storage of
up to four local direct callees, at most 512 instructions each, without
recursing or changing their stored prototypes. A candidate is the last direct
call on a return's block or its single-predecessor chain (at most four blocks).
It must itself recover a value in the same storage on every ordinary return
within any caller-declared byte extent. If the isolated drive cannot apply a
callee-specific directive, it does not use that callee as evidence.
A computed but untyped full word qualifies without inferring a source type.
The forced SSA trial still has to reach every reachable ordinary return.
Incomplete flow supplies no value, including an unresolved indirect jump that
the flow builder renders as a call and synthetic return. A genuine indirect
call or an explicitly resolved tail transfer is not such a jump. A killed or
unassigned register and a locked `void` return supply no value either. Any write
after the call supplies its own value rather than forwarding the call result.
Other headerless targets do not file this caller evidence. In the original
upstream review measurement on 15 Cortex-M firmware images loaded raw with
`--isa thumb` and every `FUNC` symbol as an `--entry` (17,165 functions), 154
changed from `void` to a value, DWARF declared a return value for all 154, and
none changed the other way.

An explicitly freed x87 ST0 is not an inferred return value. Before SSA, a
must-empty analysis records ordinary returns reached with ST0 empty on every
path. FFREE must name the raw ST0 register; equal values in ST1 do not qualify.
Any later ST0 write, tag-word write, call, or other opaque user-op withdraws
the proof. Partial accesses to the x87 register bank also withdraw it: they
include MMX instructions whose tag effects the SLEIGH lift may leave implicit.
A function with no FFREE bypasses the graph analysis. Joins
require every reachable predecessor, including loop entry paths, to agree.
Return recovery withdraws an unlocked ST0 trial only when every remaining
ordinary return has that proof. Explicit and caller-forced results take priority.
Restarting analysis clears and rebuilds the evidence.

Before SSA, an uninjected x87 FFREE user-operation identifies its full ST0–ST7
operand as a register annotation. It changes the register's tag without consuming
the floating payload, so that operand must not create a numeric input, an
uninitialized ten-byte local, or a payload phi. The operation and register identity
remain explicit. Empty-return evidence is captured before this rewrite. Injected
operations and operands outside the complete ten-byte stack-register bank retain
their original inputs. Implementation:
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_x87free.rs`.

### An asserted prototype checked against the registers its body reads (`kuna_prototype_inputs.rs`)

On x86-64 System V and Windows x64, an explicit fixed-arity `prototype` for a
decompiled function also checks the incoming values of the convention's
integer argument registers: RDI, RSI, RDX, RCX, R8 and R9 under the gcc
compiler spec's `__stdcall`, and RCX, RDX, R8 and R9 under the `windows` or
`clangwindows` compiler spec's `__fastcall` or `__thiscall`. Windows x64
assigns one register per argument position, so a register whose position the
declaration fills with a floating-point argument is outside the declared
storage too.
After SSA simplification the assertion compares the parameter storage,
including hidden result pointers and aggregate pieces, with entry values used
by memory accesses, control flow, return values, persistent writes or the
arguments of calls whose prototype is locked. A store into a Windows x64 home
slot is a memory access, so an unoptimized function's spill of a register
counts. A call result or an INDIRECT
side effect is a new value, so a register only forwarded to an undeclared
callee does not count. A control-flow merge carries an entry value only when
every value it merges is computed from that value: a loop counter decremented
from RSI is still RSI, but a merge of the entry R8 with a value the body
computed may be the path a correlated test never takes (gcc sinks a store
guarded by a flag it set beside R8), so it does not count. Both rules accept a
missed register rather than reject a correct declaration.
An uncovered register gives the corresponding directive a nonfatal rejection
naming the function and register. The declared signature still governs the
rendering. Variadic declarations permit additional incoming registers.
Once a prototype resolves to an entry, its signature and explicit calling
convention apply at that address, including when another local symbol has
the same spelling. The check lives in
`decompiler/crates/kuna-console/src/kuna_prototype_inputs.rs`.

Each call to such a function is checked as well, under the same conventions
(`kuna_prototype_inputs.rs (Checks::check_calls)`), and the call keeps the
declared arguments either way. A call where the caller writes an argument
register outside the declared storage, as the last thing that register holds
before the call and with nothing reading it, gives the directive the warning
`<caller> sets R8, R9 for its call at <addr>, outside the asserted parameter
storage`: the caller passes an argument the declaration leaves out. A call
whose declared register argument holds a value another call left on it gives
`<caller> passes RDX to its call at <addr> from across the call at <addr>,
which may change them`: every argument register is caller-saved on both
conventions, so the caller never set the argument after that call, and the
declaration probably states more arguments than this call passes. Both are
listed in the directive's `warnings` and printed on stderr, and neither makes
the directive rejected or fails `--assert-strict`. The second is not an error
in itself: gcc's interprocedural register allocation can keep a value in an
argument register across a call to a function it knows leaves it alone. It is
how a declaration that overstates its arguments shows up on other functions:
the locked call reads the register, so the value it finds is used, and when no
call intervenes between the caller's entry and the locked call that value is
the caller's own incoming register, which then becomes a parameter of the
caller. That last case draws no warning. A function that hands an argument
register on unchanged to a callee that takes it (a tail call `jmp callee`, or
`lea rcx,[x]; call callee` handing on RDX, R8 and R9) does take that argument,
and the declaration is what shows it; an undeclared callee's recovered
prototype is a hint the call's own trials override, and the caller kept no
parameter for it.

The writes are found by `kuna_lockedcallargs.rs (record)`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_lockedcallargs.rs`), which
runs from `ActionHeritage` right after the first heritage pass, before dead
code goes. For each call whose input is locked and not variadic it walks the
INDIRECTs heritage placed in front of the call. A register the callee's model
accepts as an input, outside every declared parameter, is noted when its value
before the call is written in the call's own block by an op other than an
INDIRECT or MULTIEQUAL, and that value reaches no memory access, control flow,
return, write outside the register and unique spaces, declared argument of a
locked call or call target, through any chain of ops and through the call's
INDIRECT after it. A register value that also feeds a store or a global keeps
its warning off, since the caller may have computed it for that and left it
in place. An argument trial of
another call does not count as a reader, since every such call comes after
this one and the convention says the value does not survive it. The walk stops
at 64 values and then counts the register as read. The console drops a
recorded register when `kuna_lockedcallargs.rs (read_after)` finds that the
finished function still reads a value the call left on it, through an
INDIRECT of the call with a live reader: the caller's value survived the call,
as gcc's interprocedural register allocation keeps it across a local callee it
knows leaves the register alone (`mov esi,7; call f1; mov edi,eax; call g2`
with `f1` declared), so the caller set it for that later reader rather than
for this call. `kuna_lockedcallargs.rs
(crossed)` reads the finished function: a declared register argument whose
definition, through copies and truncations, is an INDIRECT a CALL or CALLIND
other than this one left. The recorder runs only once a `prototype` directive
or a console `map prototype` set `Architecture::kuna_locked_call_audit`, and it
only records; the C is unchanged. `tests/stages/kuna-prototype-calls-win64.xml`
pins the C under a two-parameter and a four-parameter declaration of a callee
that reads four registers, including the forwarder that takes three parameters
once the callee is declared;
`decompiler/crates/kuna-cli/tests/prototype_calls.rs` checks the reports on
stderr and in the JSON `warnings`, and `--assert-strict`, and on the gcc
fixture `lockedcallargs_gcc_O2_x86_64` that a register kept across the call
for a later one draws no warning while a tail call's extra register does.

### Qualified register declarations bind to an entry (`kuna_qualifiedstorage.rs`, `kuna_qualifiedcall.rs`)

The console's qualified `map param <func>::<i>` and `map return <func>::<storage>`
(what `--assert 'param f::0 ECX ...'` lowers to on the text surface), and its
`parse line extern`, resolve `<func>` through the same entry resolver as
`map prototype`: a name or an entry address. The resolved entry receives the
storage pieces at once, and its entry address keys the pending store that the
console replays on every IR rebuild and onto each callee symbol, so two
same-named functions keep independent declarations and a name and an address
naming one entry merge. An explicit `0x` address no function starts at is
rejected instead of being parked as a function name nothing has. An
input-only or output-only declaration keeps its partial-prototype inference;
only a declaration that also states the return type retypes the symbol. The
binding lives in `decompiler/crates/kuna-console/src/kuna_qualifiedstorage.rs`.

An output-only declaration also leaves the callee's own input recovery open
when its IR is rebuilt. `FuncProto::seed_locked_from_pieces` assigns the stated
output storage and locks its type and model, then releases the empty input
lock only when the pieces state no input types, names, storage, or variadic
boundary. The declared return does not turn a physical incoming register read
into an uninitialized local or a zero-argument signature. A full declaration
with an explicitly empty parameter list stays locked, and input-only or
combined input/return declarations keep their existing parameter locks.

A call that reaches such a callee indirectly, through an import slot or a
constant pointer, becomes direct only once `ActionDeindirect` resolves it
through `ArchContext::query_function`, which would otherwise hand back the
symbol's cached code-type prototype: a placeholder signature with no explicit
storage. When the parked pieces carry explicit input or output storage (a
qualified declaration above, or a Ghidra host's custom-storage prototype),
`query_function` builds the callee prototype from those pieces instead, under
the declared model (or the undeclared default), as `ActionDefaultParams` already
does for a direct call. Output-only pieces leave the inputs unlocked. The
symbol's call-fixup injection is kept, and its no-return flag is carried under
`peimportcall`, as on the other two paths. Pieces with no explicit storage
(library, loader and DWARF prototypes) keep the code-type lookup unchanged:
incomplete debug-information pieces must not replace a result read by the
caller with a locked void return. The sole type-only exception
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_gotimportproto.rs (binds_type_only)`,
always on) is an entry identified by the MIPS ELF loader's external-symbol GOT: its
concrete, non-void declaration supplies the imported call's argument and return
storage, because a preserved incoming argument register cannot establish an
import's arity. Unknown, missing or void return types, incomplete parameter
types and variadic declarations, which fix no arity, decline that case.
A void return binds only where the image proves whose declaration it is:
the built-in library table's glibc declaration (`PrototypePieces::kuna_library_table`)
of the very symbol that an import's dynamic symbol version ties to glibc
(a public `GLIBC_*` version of a glibc library, §1), with at most four integer
or pointer parameters no wider than a pointer, which every MIPS ABI passes in
its first argument registers. A `free` that takes nothing from another library
compiles to the same call, so neither the import name, an unversioned symbol,
another library's version, `GLIBC_PRIVATE`, a debug declaration found only
by name, nor a console declaration lifts the void exclusion. A fixed DWARF
declaration tied to a live call by its DWARF origin, return PC and linked
ELF call relocations is the image's own declaration (`PrototypePieces::void_prototype_source` is
`VoidPrototypeSource::Declaration`, chapter 01), so its void result binds as
well. While it is the import's prototype, the register-pair return proof
skips that import's lazy resolver stub
(`p4_calls/kuna_bejoin/evidence.rs (take)`). A `--define-function` that names
the import seeds the table's declaration of that name, which binds only when
the name is the versioned symbol's own. The table describes glibc's current
headers and the version name is not compared with it. A caller's `prototype`
assertion is a locked declaration and still wins.
Ordinary MIPS definitions and other architectures retain the code-type
behavior. The construction lives in
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_qualifiedcall.rs`.

**(kuna) Go boolean-return narrowing** (`option gobool off|auto|always`,
default auto,
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_gobool.rs
(RuleGoBoolReturn)`). Go's ABI materializes a `bool` result as 0/1 in the LOW
BYTE of the return register and leaves the upper bytes unspecified: the
compiler emits a bare `SETcc` with no zeroing `XOR`, so the lifted value is
`PIECE(stale7, bool1)` feeding the `RETURN`, printed as
`v = CONCAT71((undefined7)(v >> 8), a == b); return v & 0xffffffff;`.
`SubvariableFlow`'s return pull rightly refuses the narrow — nothing proves
the high bytes zero, and rustc never shows the shape because it zeroes first
(the `rustabi` chapter's `xor %eax,%eax; setb %al` reading). The rule rewrites
such a `RETURN` to read `ZEXT(bool)` instead, asserting the ABI fact the way
`rustabi` asserts the ScalarPair: the low byte must be a genuine boolean
definition (a comparison, carry/borrow, boolean-logic or float-predicate
opcode), any other 7+1 concatenation is left alone, and the dead
concatenation is collected by ordinary dead-code elimination — the stale
bytes' content is deliberately replaced by zero, the declared reading. The
narrow then cascades: the return type recovers as `bool`, and on the measured
stripped go1.22 hello-world 57 functions change (CONCAT71-carrying functions
64 → 34; the remainder are mid-function assignments outside a `RETURN`, which
this rule deliberately does not touch), with the `type:.eq.*` equality
helpers' whole signatures improving. At `auto` the rule acts only when the
image's source language is Go; `always` drops the language test (the
stage-test bytechunk); `off` keeps the faithful concatenation. Pinned by
`tests/stages/kuna-gobool.xml` (two-pass over a hand-assembled
`mov %rdi,%rax; cmp $1,%rdi; sete %al; ret`).

### Go compiler panic contracts

`kuna_calleenoreturn.rs (is_no_return)` recognizes the exact Go compiler-check
helpers listed by `kuna_gobounds.rs (is_go_check_name)` when the effective source
language is Go and `gobounds` is enabled. These bounds, division, shift and unsafe string/slice helpers
never resume their caller, including their ABI wrappers. Disabling `gobounds`
leaves the no-return decision to the existing `gonoreturn` analysis facts, so
turning off both options preserves the original flow for auditing. Similar
application names and explicit type-assertion panics are outside this list.
