# 09 — Emission

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p9_emit
```

The CLI's `functions --json` serializes borrowed inventory records through
`decompiler/crates/kuna-cli/src/decompile_all/functions_serialize.rs`. It visits
one record at a time without constructing a document-wide `Json` array or
copying names and aliases. Records go directly to the stdout boundary's buffered
writer through a fixed 64 KiB serialization buffer, so no complete output string
is retained. `serde_json` owns the JSON structure and indentation; an adapter
preserves ASCII-safe string escapes, including DEL and UTF-16 surrogate pairs.
Both this adapter and the shared `jsonfmt` string writer use `UnicodeEscape`
from `decompiler/crates/kuna-cli/src/jsonfmt/writer.rs` for Unicode escapes.
Field order, optional fields, numeric spelling and the trailing newline are preserved.
`scripts/bench_functions_macho.py` generates an arm64 Mach-O with a configurable
number of one-instruction functions for reproducing inventory memory measurements.

On Android, with `jnicalls` on, the printer attaches a comment to a JNI call
expression when the native call instruction and owning function match a
recovered Java call. The
comment prints each distinct known Java target in the same form as the JSON
`key` and the `xrefs --to` selector, for example `/* Ldemo/Player;->seek(I)V */`.
Multiple candidates are separated by ` | `. The dispatch family and lookup
instruction addresses are available in JSON and xrefs. A question mark denotes
an unknown class and `unresolved target` denotes additional paths without a
proved target. The call still renders its
native callee and arguments. An NDK Binder transaction comment uses both the
native test address and the recovered code to mark its conditional or folded
case label. For a jump table the printer matches the numeric label and its
native target address to the transaction. It includes the service descriptor and the method name when
available. An entry comment carries name-map evidence without a native site.
A note at the end covers a test which disappeared during structuring. Numeric
tests in the callback retain their native values.
The printer escapes comment delimiters and control bytes in image-derived text.

An integer SUBPIECE of an implied struct value preserves the extracted width
when rendered as a field access (`kuna_fieldextract.rs`). If the field is wider
than the result, the emitter converts the field to the operation's integer type
before surrounding expressions can widen it again. Thus narrowing a 64-bit
field to signed 32 bits and then returning 64 bits keeps both conversions.
The same extraction uses C casts, Go conversions, or Rust `as` expressions;
the diagnostic `nocastprinting` setting still suppresses those conversions.
An interior slice shifts the field first; its shift follows the input storage's
byte order, so offset zero within a big-endian field denotes its high bytes.
The field expression is evaluated once. Complete integer fields of the same
type retain their existing spelling. The low bytes of a pointer field are cast to
the operation's integer type too, `s - (int)v1.data`: C subtracts no pointer from an
integer. Its other bytes are shifted out of an unsigned integer of the pointer's size,
`(int)((unsigned long)v1.data >> 0x20)`. Enum, float, boolean, volatile, incomplete
and bitfield cases retain their existing paths. An ordinary integer
member still narrows when another member of the record contains bitfields.
Accesses through an explicit symbol use their existing path. This corrects
field extraction; it does not supply missing Rust signedness conversions in
surrounding expressions.

Standalone C output qualifies whole function-address expressions through
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_funcptrnames.rs`. A named
SPACEBASE reference must have code type and resolve to the exact function entry.
The recovered global symbol and live function database must agree on its leaf
name and complete namespace path at the instruction's use point. This preserves
explicit high-variable renames and declines conflicting aliases, data objects,
interior addresses and remote-provider contexts.
The shared `kuna_namespaces.rs (plain_scope)` spelling check also guards P1
DWARF alias reconciliation. Every namespace component must be a plain ASCII
C++ identifier rather than a keyword. Rust reference/pointer type names, template spellings, anonymous scopes
and other unspellable paths retain their previous expression: prefixing `fmt`
with a raw `*mut T::` or `char::` would not name a C++ function.
The existing `namespacestrategy` policy controls the prefix: `minimal` uses the
caller namespace and local-name collisions, `all` includes every named namespace
and any global root needed to disambiguate a local, and `none` emits the bare
name. Local scopes belong to the function's detached database; namespace lookup
uses only scope identities from the live architecture database. Scope tokens
precede the existing symbol atom, preserving its instruction and varnode tags.
Rust reuses the same exact-function proof and applies Rust module lookup through
`kuna_rustfuncptr.rs`. A foreign function address keeps the module path that
distinguishes its target: a startup wrapper named `main` passing
`r17_probe::main` must not pass its own `main` instead. A required global root
is spelled `crate::`: sibling and ancestor module targets start at the crate
root, while an unshadowed same-module or descendant target can use a relative
path under the minimal policy. The all-namespaces policy retains the full target
path and roots it when the caller belongs to a module. Ordinary namespace
components that are Rust keywords
use raw identifiers, such as `r#type::callback`. Explicit `crate`, `self`,
`Self`, `super` and `_` scope names are refused rather than being reinterpreted
as Rust path operators. Primitive type names, reference/pointer type paths,
templates and anonymous scopes are refused. This qualification applies only to
ordinary identifier function names; it does not reconstruct generic functions
or type-associated paths. Same-scope values that need
no qualifier keep their bare spelling, and `none` retains its explicit bare-name
policy. Direct calls, callback variables, data/interior addresses and C/Go
emission are unchanged. The prefix remains a sequence of scope tokens, so the
original function-value atom keeps its instruction and varnode tags.

Typed byte-copy stores explicitly convert a pointer initializer to its declared
pointer type when the rendered operand is not already a pointer that type accepts
implicitly. The operand may carry the pointer bits through an unsigned integer
cast, be a raw constant, or point to an unrelated type; a pointer compound literal
cannot accept those expressions implicitly. The conversion preserves the bits
before `__builtin_memcpy` copies the object. An operand of the same pointer type,
or a `void *` on either side, is printed without the extra conversion.

C declarators preserve explicit type qualification. Qualifiers on a base or a
named typedef precede its name; qualifiers on a pointer follow its own `*`.
The declarator walk keeps those layers through arrays and function pointers,
so `volatile uint4 *p` and `uint4 * volatile p` remain distinct. This applies to
parameters, return types, declarations, and casts with either internal or target
C scalar names. A named typedef is printed by its alias rather than expanding
its inherited qualifiers.
When an access needs a cast for its width, the cast retains the pointee's
qualification. Value conversions ignore qualifiers (`cast.rs (cast_standard)`),
so a store through `volatile float *p` prints `*p = x;` with no cast; only a
pointer conversion that drops a `volatile` pointee still needs one.

A volatile annotation that covers only part of its mapped symbol renders the
covered member. An element of an array of scalars prints as `name[index]`;
every other partial cover (a struct field, an element of a multidimensional
array, a field inside an array element) uses the partial-symbol walk, including
through typedefs. A four-byte read at offset 20 in `volatile int cursor[3][2]` prints
`cursor[2][1]`, and one at offset 4 in `volatile struct S s` (`int a; int b;`)
prints `s.b`, not the bare symbol name. Each annotation still represents one
access of the original width.

A scalar access covering an entire array or aggregate still descends to the
covered element or field; a one-element array does not decay to its address.
The scalar-array shortcut requires the operation width to equal the element
width. Other widths retain their byte range through the partial-symbol walk.
With `partialaccess` enabled, pointer views of volatile annotations retain a
volatile pointee, including sixteen-byte views, so changing the spelling does
not change the access width or permit the C compiler to merge the accesses.

AMD64 Go direct-return atomic additions use
`kuna_goatomicreturn.rs (plan)`. The original instruction record must retain
its LOCK, STORE, old-value LOAD and UNLOCK identities and user-op names. The
entire live function must be one basic block containing exactly this update
and one returned new sum, with no unmatched operation. Both sums add the same
locked, signed input parameter to loads of the same pointer and byte width.
The target pointer traces only through bounded pure address operations to a
locked pointer parameter, and its pointee and return type are signed int32 or
int64. Transparent same-width COPY/CAST operations preserve result bits.
A live old-value consumer, flag, separate memory access, call, branch, second
atomic operation or unproved operand refuses the recovery.

The renderer emits one `atomic.AddInt32` or `atomic.AddInt64` call as the
complete return body. It expands the proved pure address once and reads the
delta once; no removed local declaration remains necessary. A parameter emitted as
`atomic` or `unsafe` refuses this form, as do flow overrides and failed
analysis. This path is Go-only and retains the instruction's statement provenance. It changes neither
SSA nor C/Rust rendering. A branch/return pair consuming the new value remains
explicit until a separate once-only binding proof exists; substituting an
atomic call for a repeatedly expanded pure sum would duplicate the effect.

This phase renders the finished decompilation: it inserts the explicit
cast/field-access operations a C compiler would need to *see* the recovered
types (§9.1), then walks the structured block tree of chapter 08 and the SSA
expression graph to build a token stream (§9.2), naming every value on the way
out (§9.3), folding in string literals and analysis comments (§9.4), and
choosing between pointer-arithmetic and array notation (§9.5). Everything here
is presentation: after `ActionSetCasts` the IR is only mutated by inserting
print-support ops (CAST, `PTRSUB #0`), never by changing computation. In the
registry (`decompiler/crates/kuna-decomp/phases.toml`) P9 carries the
sub-decisions `cast-policy`, `naming-policy`, `literal-format`,
`pointer-notation`, `condition-form`, `brace-form`, `warning-style`,
`type-definition-preamble`, `constant-address-global`, and `external-refinement` — plus, via the `presentcompare` group row, the P9 half of the P3-declared `comparison-canonicalization` decision
(the console/`kassert` assertion writer — an output *consumer* that writes P0
assertions for the next run, not an algorithm of this folder). One P9-registered
pass lives outside the folder: the (kuna, GH-558) comparison canonicalizer
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_compareform.rs
(ActionPresentCompareForm)`, group `presentcompare`, is described with its
folder in chapter [03](03-ssa-and-simplification.md). Option defaults, tiers,
and flip guidance for the kuna settable options named below live in the
generated catalog ([docs/options.md](../options.md)); the upstream console
knobs (`nocastprinting`, `integerformat`, `nullprinting`, `inplaceops`,
`maxlinewidth`, `indentincrement`) are surfaceTable rows in `phases.toml`, set
via the console `option` command, and are not part of the settable catalog.
The intentional default divergences are DIV-1/2/5/6/7 and the C-surface
normalization defaults (DIV-34 brace placement, DIV-35 NULL printing,
DIV-36 compound assignments, DIV-37 truthy conditions, DIV-38 single-statement
brace elision, DIV-39 inline warning slugs) in `docs/history.md`.

An address-only local is declared from its mapped object's type
(`kuna_addressdecl.rs`), rather than the pointer-width constant used to reference
it. Thus a four-byte scalar reached through a saved `int *` remains an `int`,
even on a 64-bit target. Real storage representatives still determine their
own declarations, including wider and overlapping accesses. When another
directly accessed Symbol lies wholly inside the address width from the object's
start, the frame map has likely split one wider object, so the declaration keeps
the address width rather than shrink to the piece. A buffer whose other part
is reached only through pointer arithmetic leaves no such neighbour, so its
first piece is declared at the piece's type, as a directly accessed piece
already is. This corrects the declaration without extending `castobject`'s
permission to retype escaped locals.

A local mapped or declared as a struct or union keeps that whole record type
when its storage representative is an array member. The array-declaration
fallback must not replace the record with its first member: later field accesses
still require the complete object, including fields after that array.

With `stackviews`, a physical stack declaration can contain the scalar being
cast rather than itself being that scalar. Bit-transfer classification descends
through an exact member at the symbol offset and access width; a declared
FloatStorage or DoubleStorage therefore contributes its float member's C type.
An implied arithmetic expression retains its own type. Numeric FLOAT_* operators
keep their ordinary conversions.

Pointer field notation also uses the type facing the particular `PTRSUB` read.
A pointer loaded from a selected member of shared frame storage remains a pointer
to that member's pointee, even when an object name introduces a union backing.
The whole backing type cannot replace that pointer type: doing so would turn a
native `head->next` dereference into an unresolved `PTRSUB(head,0)` expression.
Copying a literal union pointer, including a null pointer, keeps its address and union pointer type.
Field selection belongs on the later read or write through that pointer.

An isolated pointer declaration may name the value copied into an integer member of a declared frame array or record. C emission checks the type that the destination actually prints, rather than treating the pointer type carried by the COPY as the member's declaration. When a pointer is copied to a same-width integer member, it emits an explicit cast to that member's integer type. This preserves the native address value and produces valid C without changing numeric conversions or other output languages (`kuna_pointerstorecast.rs`). The same holds for any integer variable or member that a pointer-valued statement assigns: a plain copy, and a pointer addition or member address (`frame[0] = (unsigned long)&value[1];`). A copied variable that is itself declared as a same-width integer takes no cast, since only its storage was typed as a pointer; a source declared as a record, union or array keeps the cast, because it prints as the pointer member it reads (`x = (long)w.p;`), and a null pointer constant copied into integer storage prints as `0` rather than a cast `NULL`.

`decompiler/crates/kuna-decomp/src/p9_emit/kuna_stackversions.rs` separates memory
SSA bookkeeping from writes under `stackviews`. Generated-backing definitions
without the native stack-store mark describe reconstructed memory versions, not
additional C assignments. They retain their IR and provenance but do not print.
ABI-input materializations and original stores remain visible. COPY, CAST,
MULTIEQUAL and piece temporaries used only by those versions also do not print;
a reverse liveness walk retains any temporary reaching a real computation or
return, including a cached word read before later writes. Closed bookkeeping
cycles do not make a snapshot live. Unused temporaries cannot determine the type
of a live register value with which they were previously coalesced. In particular,
initializing four bytes must not read and rewrite an uninitialized eight-byte word.

When a changed-byte assignment replays a safe LOAD through a floating pointer,
it reinterprets the loaded float or double as an equal-width unsigned word before
constructing the byte-copy source or extracting subranges. Initializing an integer
compound literal directly from that LOAD would numerically convert its value.
The storage reinterpretation evaluates the LOAD once and preserves its bit pattern.

`decompiler/crates/kuna-decomp/src/p9_emit/kuna_stackmarkers.rs` distinguishes a
non-creating INDIRECT version over physical frame bytes from a C assignment.
With `stackviews`, cast insertion, statement emission and body counting
skip that placeholder and unique-space merge copies consumed exclusively by
such placeholders. Copies that feed an ordinary read and actual frame stores
retain their assignments. The native owner still executes and the memory version
remains in the IR for reaching definitions and alias effects; the printer neither
restores the preceding value nor copies bytes out of a constant's fictitious
fields. Register effects and creation markers keep their existing handling.

A `SUBPIECE` that extracts a four-byte float from an eight-byte scalar preserves
the selected bits (`kuna_floatslice.rs`). C shifts an unsigned representation,
narrows it to four bytes, and reinterprets it through an anonymous union; Rust
uses the corresponding unsigned shift and `f32::from_bits`. A floating source
first contributes its bit representation, without a numeric conversion. The
byte offset is a significance offset in either byte order. Partial-structure
intermediates use the stripped scalar type that their declarations expose.
The printer checks
the scalar widths, rejects out-of-range offsets, and evaluates the source once.
An implied source whose type is still undefined, such as an untyped load read
only by the extraction, takes the same path; one that traces back to an untyped
call result keeps its existing rendering, by the rule `kuna_bitcast.rs` applies
to same-width casts, because the slice does not infer a callee's return
prototype. Explicit floating conversion opcodes retain their numeric
conversion, and structured member extraction retains priority.

(kuna) Under `option nanignore none`, a retained widening `FLOAT_FLOAT2FLOAT`
whose input may be a signaling NaN and whose result reaches a conversion back
to the source format materializes its C result in a volatile compound literal
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (PrintC::op_float_quiet_ir)`,
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_floatquiet.rs (feeds_round_trip)`):
`(float)(*&(volatile double){ (double)x })`. A C compiler erases a plain
`(float)(double)x` pair even with strict rounding flags. The literal evaluates
its input once and forces the wider format to exist in storage. The read goes
through `*&` because GCC drops a bare volatile literal assigned to a variable
(`v = (volatile double){ (double)x };`), which is how a widening shared by
several readers prints. Widenings that
feed arithmetic, comparisons, calls or stores, and every narrowing, keep
ordinary casts, because the compiler must perform those conversions. Already
quiet inputs also keep ordinary casts, and the default `nanignore compare`
never produces the literal. This applies to C emission; other output languages
retain their cast syntax.

A `SUBPIECE` whose destination is typed as a byte array, such as a temporary that
carries one word of a double into a declared `unsigned char` member, cannot cast
to that array type, and the functional `SUBnm` form names no declared function
(`kuna_bytearrayslice.rs`). The printer instead narrows the source's bits to an
unsigned word of the destination width, shifting by the byte offset as a
significance offset. A `float` or `double` source contributes its representation
through the same union reinterpretation, and a pointer is first widened to an
unsigned word of its own width. Integer sources shift directly, since the selected
bits lie inside the source. Sources of any other type, and destinations wider than
four bytes, keep the existing rendering.

Finite 32-bit floating constants in C carry an `f` suffix when the target
uses 32-bit `float`. Unsuffixed literals have type `double`: printing `0.1`
for a float constant changes both comparisons at `0.1f` and arithmetic
precision. A value `double` holds exactly is suffixed too, since the literal's
type still decides the type of the arithmetic around it: `(int)(x + 11.0)`
adds in `double` and truncates `x = 0.99999994f` to 11, where the binary's
float add rounds to 12. Double constants retain their ordinary unsuffixed spelling. This
does not change the pseudo-C `NAN`, `INFINITY`, or unknown-format tokens,
or the literal spelling of other output languages.

A same-width `CAST` between an integer and a 32- or 64-bit float is a bit
reinterpretation, not a numeric conversion (`kuna_bitcast.rs`). For this
path, `ActionSetCasts` inserts a `CAST` wherever the merged types of a value
and its reader disagree, so a `COPY` between the two kinds is either fed by
such a `CAST` already or writes an undefined destination that takes the bits
as they are. Each side's kind is the type the printed C gives it: a named
variable's declared type (a parameter's prototype type), and the value's own
type for an unnamed intermediate. A member varnode's own type can be stale
after merging and is not consulted for a named variable; reading it would print
a float constant stored to a float global as its integer bits, and would send a
value copied between registers through two opposite unions. C emits an
anonymous union compound literal,
`((union { unsigned int from; float to; }){ .from = x }).to`, which evaluates
`x` once; a signed result names the signed word (`int`, `long long`) as the
member instead of adding a cast. Rust
emits `f32::from_bits`/`f64::from_bits`, converting the operand with `as
u32`/`as u64` unless its declared type already is that word, or `to_bits()`;
a literal operand is narrowed to the transfer's width first. A
floating constant read as an integer prints its stored bits, preserving NaN
payloads. A truncation of a float variable's storage to an integer word reads
its bits the same way (`kuna_bitcast.rs (truncated_float_storage)`), and one
above the low end shifts them down first (`kuna_bitcast.rs
(shifted_float_storage)`), so a double handed on as two words prints
`(int)((union { double from; unsigned long long to; }){ .from = d }).to` and
`(int)(((union { double from; unsigned long long to; }){ .from = d }).to >> 0x20)`
rather than `SUB84(d,4)`. An untyped call result does not establish an integer return contract
and keeps its existing conversion, unless the callee declares what it returns
(`kuna_bitcast.rs (states_a_return)`): a locked output, the return its own
decompile stated to `callrettype`, or a value other than a float its last
decompile returned (`voidret`'s record; raw bytes print as `unsigned int`), each
of which the listing prints as its prototype. A statement counts only in the
storage and width the caller reads the result from (through the temporary the
cast pass gives the call): a callee recovered returning `rax` says nothing of
the `xmm0` its caller reads. A float callee is not counted, because a cast to
a float of its untyped result converts nothing. In the other direction, a call
whose callee states a float, or was last recovered returning one, in the storage
and width of the call's output, a floating register of the call's model, and
whose result the caller holds as an integer
of that width, or as raw bytes it does not only keep in memory
(`kuna_callrettype.rs (float_held_as_bits)`, chapter 04), writes a float
temporary that a `CAST` reads
(`coreaction_casts.rs (Funcdata::cast_narrowed_call)`), so the move of its bits
prints as a reinterpretation: `return getd(a0,a1);` from an `unsigned long`
function, beside `double getd(..)`, now prints
`((union { double from; unsigned long long to; }){ .from = getd(a0,a1) }).to`.
crazyflie's `fabsf` clears the sign bit in a core register and hands the word
back in `s0`; its readers printed `(float)sub_80043b8(a0)` beside `unsigned int
sub_80043b8(unsigned int a0)`, a conversion of the bits, and now reinterpret
them. These operations stay visible under cosmetic
cast suppression. `FLOAT_INT2FLOAT`, `FLOAT_TRUNC` and `FLOAT_FLOAT2FLOAT` keep
their numeric conversion behavior. The representation uses the target's
ordinary 32-/64-bit integer and IEEE float storage widths. A same-width storage
`CAST` between a float and a native byte-addressed pointer also preserves bits.
C first reinterprets a float as the unsigned word before casting that word to
the requested pointer type; the reverse direction casts the pointer to the
unsigned word before reinterpreting it as a float. These pointer casts remain
visible with cosmetic cast suppression. Rust uses the corresponding unsigned
word casts with `from_bits` or `to_bits`. Other pointer widths and addressable
unit sizes do not enter this path.

`CONCAT44(hi,lo)` and the other pair helpers stand for unsigned values, whatever
type the pair's readers gave it. `coreaction_casts.rs (get_output_token_piece)`
therefore gives a `PIECE` an unsigned type, and an operation that depends on the
sign casts it: `int v = a << 16 | b; return v >> 5;` prints
`(int)CONCAT22(a0,a1) >> 5` on i386, where the shift without the cast is a
logical one. An assignment, a logical shift or a sum needs no cast.

The x87 integer conversions (`x87_float_to_int16/32/64`, chapter 02) produce
signed integer bits of their own width (`coreaction_infertypes.rs
(output_type_local)`), even when the memory they store to is later read as a
float. Without that type an unknown output adopted the float reader's type and
the store printed as an implicit numeric conversion: `*(float *)&storage[4] =
x87_float_to_int32(..)` wrote the float `1.0f` where `FISTP` writes the word
`1`. When such a result lands in a same-width float output, `cast_output`
routes it through an integer temporary (`coreaction_casts.rs
(Funcdata::cast_narrowed_call)`) so the move prints as the union
reinterpretation above. A byte-array global's merged high type can be an
unresolved aggregate while the store prints a scalar float view; for a
float-typed `CAST` output, `storage_transfer` then judges by the output's own
type instead of that aggregate, keeping the reinterpretation.

A `COPY` can join a float and an integer without any `CAST`: into or out of a
scalar member of a declared aggregate, where the merged varnode keeps the type
of the value it carries while the C prints the member's declared type; through
a varnode whose own type is an unresolved partial struct or union; or between
plain scalar variables whose C declarations differ, such as a float stored into
a variable declared as an equal-width word. A `COPY` moves bits, so whenever
the two sides print as a float and an integer (or native pointer) of the same
width it takes the same bit transfer (`kuna_bitcast.rs (storage_transfer)`).
A scalar global whose recovered type is unknown does not qualify, so a float
stored to it keeps its value spelling. Each side's kind is the type the C prints it with: a side whose bytes
no member names, printed by partial access as `*(T *)&storage[k]`, has that
`T` (`printc.rs (PrintC::partial_piece_type)`), so a word moved between two
such pieces stays a plain copy rather than reading the unsigned word into a
float. A side printed through a named member path, with or without partial
access, has the scalar type of the member or truncating cast that path ends in
when it is the side's width, the same walk that prints it, so a float stored to
`store.real[2]` keeps its bits even when another incarnation merged into that
global supplies an unsigned word type. That printed type decides the side before
the unresolved-aggregate rules above and below, for a `CAST` as for a `COPY`.
The walk is operation-facing, so it resolves the union member the access
actually prints even when the variable's declared member agrees with the
varnode: an indexed word `items.integer[index]` copied into `items.real[16]`
reinterprets its bits. A named member of a stack-frame variable gives its
printed type only under `stackviews`; with that option off the frame side is
judged by its declared member type. A partial struct or union is never taken as a side's C type;
the value's own type stands in for it, except for a side that is a variable of
its own, not part of a struct or union symbol, whose declared type is that
partial aggregate: the declaration prints it as `undefinedN`, so the side is an
integer whatever union field its value resolves to, and a union word carried
through such a variable keeps its bits on the way in and out. A side that
prints as a whole scalar global (the global symbol covering it starts at its
address with its size and is not an aggregate or array) takes that global's declared
type ahead of the merged value's type, so a union `int` word copied into an
`int` global stays `g = k;`. A float an x87 `fstps` writes into a union record
therefore stores `((union { float from; int to; }){ .from = .. }).to` into
`record.first.tag`, a float `memcpy`'d into an `int` member stores its bits
rather than `r.tag = x;`, and a member holding a float's bits that is copied out
reads them back rather than converting the integer. A `COPY` whose two sides
print the same kind is unchanged.

The same `undefinedN` rule decides each side of a same-width storage `CAST`,
ahead of the scalar piece a frame-backed declaration would resolve to. When a
register holds both a union word and such a variable, the variable is still an
integer, so a float-typed `CAST` between it and an integer prints as a plain
integer conversion. Treating it as a float would convert the integer's value
rather than keep its bits.

A low-end integer `SUBPIECE` of a named 32- or 64-bit float similarly reads
storage bits before narrowing (`kuna_bitcast.rs (truncated_float_storage)`).
The selected storage view or declared scalar member type governs this decision,
even when a merged member's own type is integer: casting that float directly to a short performs a numeric conversion
and loses an integer result transported through FPU storage. C first reads the
same-width unsigned member of a union compound literal, then casts that word to
the truncated integer type; Rust applies `to_bits()` before the narrowing cast.
A float-facing input uses the same lowering instead of an opaque `SUB42`
intrinsic. Each input is evaluated once. Nonzero-offset extraction, integer
storage and numeric `FLOAT_TRUNC` operations keep their existing handling.
The canonical union members must match the target widths (`float`/`unsigned
int` at four bytes, or `double`/`unsigned long long` at eight); enums and
nonmatching data organizations keep their existing handling.
This is a storage-semantics repair without an inference option.

**Floating comparison negation.** `printc.rs (PrintC::check_print_negation)`
uses the shared opcode complement table, which excludes ordered float
comparisons. Negating `FLOAT_LESS` or `FLOAT_LESSEQUAL`, whether through a
branch flip or `BOOL_NEGATE`, therefore prints `!(a < b)` or `!(a <= b)`.
The printer must not absorb the negation into `>=` or `>`: those ordered
comparisons are false on NaN, whereas the negated expressions are true.
Integer comparisons and floating equality/inequality still use their
complementary tokens. `tests/stages/kuna-minss-nan.xml` pins MINSS selection
with defaults and `nanignore none`; the CLI regression compiles the printed C
and checks its NaN payloads, signed zeros, finite values and infinities against
the authored instructions.
With `stackviews`, a variable whose C declaration is a 32- or 64-bit integer
word can carry a float's bits: a cached integer snapshot of generated
frame-union storage, or a variable the user retyped to a word. Every edge
between that word and floating arithmetic moves bits rather than converting
the value (`kuna_bitcast.rs (stack_float_input, word_result)`). A native
`FLOAT_*` op that consumes the variable, and a `RETURN` of it from a function
whose prototype returns a float of the same width, read it through the
single-evaluation union transfer for C or `from_bits` for Rust at that use only.
In C, a float result assigned to it, from a native floating op of that width
or from a call whose prototype returns a float or double, is stored through
the reverse union: `v1 = ((union { float from; unsigned int to; }){ .from =
adjust_value(first) }).to;`. The call is judged by its prototype's logical
result width, not the ABI register (an x87 `ST0` result is wider than the
`float` it holds). Integer operations such as the sign-bit XOR keep the word
as integer, and values already declared as floats keep their ordinary
expression. Unnamed expressions and declarations that are not integer words
keep ordinary emission. `FLOAT_INT2FLOAT` remains a numeric conversion of its
input; `FLOAT_TRUNC` and `FLOAT_FLOAT2FLOAT` still perform their numeric
conversions after any required input reinterpretation.

**Condition form (P9/`condition-form`, `option truthycond`).** In boolean
contexts — an if/while/for/ternary condition, or an operand of `&&`/`||`/`!`
— a comparison against zero carries no information beyond the value's own
truthiness, so the kuna default (DIV-37) renders `if (x != 0)` as `if (x)`
and `if (p == NULL)` as `if (!p)`. The printer threads a
`CONDITION_CONTEXT` mod bit from the condition push sites
(`printc.rs (PrintC::op_push_ir)` scopes it off across every
non-boolean-preserving operator, so a value use like `v = (x != 0)` never
rewrites), and `printc.rs (PrintC::op_binary_ir)` consumes it — after the
negate-token flip has settled which comparison prints — by eliding the one
eligible zero operand (`printc.rs (PrintC::truthy_other_operand)`: a plain
constant zero, directly or through one implied CAST, that is not
float-typed, enum-typed, or equate-named). The surviving operand keeps the
context bit, so stacked boolean comparisons collapse fully. `option
truthycond off` restores upstream Ghidra's explicit comparisons, exercised
by `tests/stages/kuna-cnorm-truthycond.xml`.

The `ptrchain` and `valuechain` values make one exception to the truthy form.
When the comparison is itself an operand of a printed `&&` or `||` and the value
it tests prints as a plain variable, the comparison stays where source code
usually spells one. Under `ptrchain` that is a pointer: `p && n` prints as
`(p != NULL) && (n)` and `!p || !n` as `(p == NULL) || (!n)`. Source code spells
a pointer test that way inside an `if`, ternary or returned chain more often
than not, while the chain that is a loop's condition keeps the bare
`while (p && *p)`. `valuechain` also keeps the comparison of an
integer wider than a byte that is not a plain `int`, in any chain including a
loop's condition: a size, a count or a value read from memory (`n != 0 && p`,
`while (len != 0 && *s == c)`). A plain 4-byte signed `int`, a `char`, a
`bool` (C's flag idiom, `if (bflag || dflag)`), a stand-alone condition such as
`if (p)` and every other operand keep the truthy form. `loadchain`, the
default, makes one exception for a one-byte integer tested in a loop's
condition: when every definition of its variable reads memory (a `LOAD`, or a
`COPY`, extension, truncation or `CAST` of one, with the phi nodes that merge
them ignored and a parameter never qualifying), the variable is the temporary
an optimizing compiler keeps for the source's inline `*p`, and source code
tests that read as an expression, `while (*p && *p != '\n')`. kuna prints
`while (c != '\0' && c != '\n')` rather than `while (c && c != '\n')`.
`kuna_truthycond.rs (reads_memory)` decides the origin. A byte read tested in
an `if`, and a pointer or wider integer read in a loop, keep their classes'
rule. Only the spelling changes, so the printed program computes the same value
either way.

A second mod bit, `CHAIN_OPERAND`, marks the operand of the chain. It is set
on each clause of a condition block (`printc.rs (PrintC::emit_block_condition)`,
through `kuna_truthycond.rs (PrintC::mark_chain_operand)`, which covers the
`if`, ternary, returned and loop forms that print a chain) and on the operands
of a `&&`/`||` operator inside one expression. The `for`, `while` and `do`
emitters and `loopexitcond`'s folded exit tests set a third bit,
`LOOP_CONDITION`, while they print the loop's condition. `op_push_ir` keeps
`CHAIN_OPERAND` only through the comparison itself, the branch that carries it
and a `!` that is absorbed into the comparison. A printed `!`, any other
operator and a clause that prints statements first (the comma form
`(v = f(), !v)`) clear it, so only the direct operand of `&&`/`||` qualifies.
`kuna_truthycond.rs (PrintC::chain_keeps_comparison)` decides from the value's
class (`kuna_truthycond.rs (PrintC::bare_variable_kind)`), which accepts a
value that prints as a variable name and nothing else: not an expression, a
constant, a partial or field access, an address-of form or a global. Its
declared type must be a pointer or an integer, never a boolean, float or enum,
and the printed and symbol types must agree on which. `option truthycond on`
restores the truthy form everywhere. The values are exercised by
`tests/stages/kuna-ptrchain.xml`, `tests/stages/kuna-valuechain.xml` and
`tests/stages/kuna-loadchain.xml`.

**Range tests (P9/`condition-form`, `option rangetest`).** An optimizing
compiler folds the two comparisons `A <= x && x <= C` into one unsigned
comparison of `x - A` against `C - A` (gcc's range-test folding, a
`sub`/`lea` before `cmp`/`ja`), and `x < A || C < x` into its negation; a
compiler also lowers a run of consecutive `case` labels sharing one body
that way. The IR keeps the merged test, an `INT_LESS` or `INT_LESSEQUAL` of
a constant and the subtraction (`INT_SUB` of the constant after
`RuleAddUnsigned`, or `INT_ADD` of its negation), and upstream prints it as
`(unsigned int)(x - A) <= B`. `RuleRangeMeld` never produces this form, since
its `translate2Op` yields only one-sided comparisons, so every merged test
in the output is the compiler's. Under `option rangetest`, whose default is
`auto`, `printc.rs (PrintC::op_binary_ir)` prints the test as the two
comparisons it stands for, `A <= x && x <= A + B`, or `x < A || A + B < x`
for the negation, after the negate-token flip has settled which comparison
prints. `kuna_rangetest.rs (orient)` reads the printed comparison as
`t <= H` or `H < t` whichever side holds the constant.

`kuna_rangetest.rs (PrintC::range_split)` splits only where the two
comparisons give the merged test's truth value for every input, in the types
the C prints. The test selects the `n`-bit values of `x` in `[A, A + H]`,
which is one interval only when `A` is not zero and `A + H < 2^n`
(`kuna_rangetest.rs (interval)`); a range that wraps, such as gcc's
`(unsigned int)(x + 0x10) < 0x20` for `-16 <= x && x < 16`, keeps its
merged form. Two C comparisons read `x`'s printed value. When the printed
type is unsigned and `n` bits wide that value is the `n`-bit value itself.
Otherwise, when `A + H < 2^(n-1)`, every value in the interval reads the
same in either signedness and every other value falls outside it, negative
or at least `2^(n-1)`, so the split is exact whatever C's promotions do
(`kuna_rangetest.rs (exact)`). `kuna_rangetest.rs (PrintC::range_operand)`
looks through the casts around the subtraction and, under it, through
same-size casts, a zero extension when `A + H` fits the narrower value and a
sign extension when it fits that value's non-negative half, and takes the
deepest value whose printed type passes. It never takes a cast's own
output, because `castimplied` can print a cast as its input, whose type is
then the one C reads. An enum, pointer, float or boolean type keeps the
merged form, as does a printed type of another width. The value prints
twice, so it must print the same each time: a non-volatile variable, or an
expression printed in place from copies, loads, extensions, pieces, pointer
arithmetic and integer arithmetic within eight operations. The bound check
of a switch stays merged: a test whose branch enters a block that ends in a
computed jump, directly or through one block with a single exit
(`kuna_rangetest.rs (branches_to_switch)`), or whose subtraction or value
reaches a `BRANCHIND` within ten data-flow steps
(`kuna_rangetest.rs (feeds_switch)`). ARM `tbb`/`tbh` dispatch prints such
a check before its `switch`.

The split prints its own `&&` or `||` where the comparison printed, so the
operator stack parenthesizes it against an enclosing operator. One place has
no enclosing operator to do that: the first clause of a printed `&&`/`||`
chain, `printc.rs (PrintC::emit_block_condition)`, prints its branch with an
empty stack, and its condition gets no parenthesis of its own when the chain
is itself the second clause of another chain, where `COMMA_SEPARATE` is set.
`emit_block_condition` names the chain's operator in `range_chain_head` while
its first clause prints, and `kuna_rangetest.rs (PrintC::emit_range_split)`
wraps a split in parentheses there when that operator binds tighter than the
split's own, so `(x < A || C < x) && (y != 5)` keeps its grouping. The same
clause gets the same parentheses for any test that binds more loosely than
the chain's operator, as the next paragraphs describe; a split that wraps
itself clears that request so it is not wrapped twice.

**Selects computed without a branch (P9/`condition-form`, `option
selectarith`).** An optimizing compiler turns a small `if` or `?:` whose arms
are constants into arithmetic on a comparison's 0/1 result (`setcc` with `neg`,
`and` or `lea`, or `cmp; sbb`), which upstream prints as the arithmetic:
`return -(unsigned int)(a0 == 0) & 0xfffffff6;`. Such an expression is a
function of one boolean and takes exactly two values, and the printer prints
it as the choice. `kuna_selectarith.rs (select)` walks the expression from its
root through the varnodes the printer inlines, accepting negation, the bitwise
and additive operators, multiplication, shifts, extensions, truncation, casts
and copies, down to constants and to the boolean: the 1-byte output of a
comparison or boolean operator, which is 0 or 1 by p-code semantics wherever it
is read. Every read must be the same boolean, one varnode or the same operator
over the same input varnodes (`((unsigned int)(v == 10) - 1) + (unsigned
int)(v == 10)` reads it twice); a variable or any other operator ends the walk
without a select. `kuna_selectarith.rs (values)` then evaluates the walked term
with the boolean 1 and 0, each operator at its own output width through the
engine's `OpBehavior` table, so sign extension, truncation and wrap-around are
the p-code's own; the two results are the proof, and there is no list of
recognized shapes. A pair 0 and 1 is the boolean itself and a single value a
constant, and both print as before. Under the default `auto`, in a function
`p3_dataflow/kuna_unoptimized.rs` does not call unoptimized, a select that is a
whole statement value prints as the choice. `printc.rs (PrintC::emit_expression_ir)`
prints an assignment as `v = ( C ) ? A : B` when the variable is declared with
an integer type of the select's width and no pointer store cast applies, and
`printc.rs (PrintC::emit_statement)` prints a returned one as two statements,
`if ( C ) return A;` and `return B;`, in the brace style of a one-statement
`if`, when the function's return type is an integer of that width. Because
that is two statements, `printc.rs (PrintC::if_body_elides)` counts such a
return twice, so an `if` whose whole body it is keeps its braces and the
second return stays inside it. A call
argument of at most four bytes prints as `( C ) ? A : B` inside the call
(`printc.rs (PrintC::push_select_argument)`, through the `?:` token and a
grouping token for the condition's parentheses): the conditional is an `int`
or `unsigned int`, whose low bytes are the argument whether or not the callee
is declared. One assignment keeps its arithmetic: the mask 0 or all ones
assigned to a variable that another addition, subtraction, multiplication,
bitwise or shift operation, carry test or concatenation reads
(`kuna_selectarith.rs (mask_in_arithmetic)`), the high word of a sign-extended
or borrowing wide value rather than a choice. `C` is the boolean pushed in
condition context, so it reads as an `if` condition does (`!a0`), and is
evaluated once before either value, as in the arithmetic. Each value prints as
an integer literal of the destination's width (`kuna_selectarith.rs
(arm_signs)`): signed when the destination type is signed, or when the value is
negative with a magnitude below 0x100 (`-10` rather than `0xfffffff6`), unsigned
otherwise, and as a character literal for a `char` destination below 0x80. The
same function types both literals the way C does (decimal or hexadecimal, `int`,
`unsigned int` or the 8-byte types by magnitude) and applies the usual
arithmetic conversions of `?:`; when the conditional would not convert back to
both values at the destination's width (`c ? -1 : 0x80000000` is an `unsigned
int`, so -1 would come back as 0xffffffff in an 8-byte destination), both
values print unsigned, which always converts back. `ternary` prints every site
as `?:` in every function, a return as `return ( C ) ? A : B;`; `keep` prints
the arithmetic, and C output only takes either form. A returned select
narrower than an `int` keeps its arithmetic under every value
(`printc.rs (PrintC::select_site)`): the narrow return type is the engine's
reading of a value the machine code computes in the whole register, a caller
declared with the wider type reads that whole register, and a C compiler
returning a narrow constant may write its low bytes alone (clang at `-O0` on
x86-64 does, leaving `-255` where the value is 1), while the arithmetic is
evaluated at `int` width. On the decbench corpus
the two returns make 78 more gcc -O2 functions structurally exact and lose one
whose source returns a `?:`; the assignments and arguments are neutral there,
except that a negative value is a computed `?:` operand to its extractor, which
is why the wide-arithmetic mask stays. gcc -O0 rarely computes such a select,
and forcing `auto` into unoptimized functions changes four functions of the
corpus and no verdict. Exercised by `tests/stages/kuna-selectarith.xml` and
by the compiled round trip `kuna-cli/tests/selectarith_round_trip.rs`.

**Chain grouping (P9/`condition-form`, `option chainassoc`).** The
structurer recovers a short-circuit condition as a tree of two-clause
conditions, and an expression `&&`/`||` is a tree of `BOOL_AND`/`BOOL_OR`
operations. Upstream prints a right operand of the same operator in
parentheses of its own, `a && (b && c)`: `printlanguage.rs (parentheses)`
treats `&&` and `||` as non-associative, and
`printc.rs (PrintC::emit_block_condition)` wraps a condition's second clause
in parentheses and a condition in its own. C groups `a && b && c` as
`(a && b) && c`, so the source's chains read left-nested, and a graph built
from the C text differs between the two spellings because the right-nested
operand's exit is a merge point of its own. The spellings are the same
program: `&&` evaluates its right operand only when its left one is true, so
both evaluate `a`, then `b` when `a` holds, then `c` when `b` holds, and both
yield 1 exactly when all three are non-zero; `||` is the same with false for
true. Under `option chainassoc`, whose default is `flat`, the C printer
prints such a right operand without those parentheses; `tree` keeps them.
Other output languages keep the tree.

For an expression, `printc.rs (PrintC::parentheses_top)` leaves a token bare
when `kuna_chainassoc.rs (same_chain_right)` finds it opening the right
operand (the second stage) of the same `&&` or `||` token; a left operand
keeps its parentheses, which C's grouping makes redundant but harmless. For
a structured condition, `emit_block_condition` prints its clauses through
`kuna_chainassoc.rs (PrintC::emit_chain_clauses)`. A second clause prints
inline, with no parentheses, in two cases. It is a condition of the same
operator whose first clause is a condition (which prints in parentheses of
its own) or a leaf printing nothing but its test
(`kuna_chainassoc.rs (PrintC::inline_condition)`): its clauses then print in
place, and since its first clause now sits to the right of the operator it
is flattened the same way when it is itself such a condition. Or it is a
leaf whose test is printed in place from a `BOOL_AND`/`BOOL_OR` or an
unsigned comparison (`kuna_chainassoc.rs (PrintC::clause_leaf)`), which
`rangetest` may print as a `&&`/`||` pair; whether that test needs its
parentheses is known only at its first printed token, so the leaf hands the
operator stack a `kuna_chainassoc.rs (ChainSlot)` with `clause` set and
`printc.rs (PrintC::push_op)` opens them unless that token is the chain's own
operator (`kuna_chainassoc.rs (ChainSlot::paren)`); a test that is a single
leaf keeps them in `push_atom`. `printc.rs (PrintC::chain_leaf_branch)`
decides that a leaf prints only its test by skipping exactly the ops
`emit_basic_block_ops` skips. A clause that prints statements before its
test is a comma expression and keeps its parentheses, as does a clause of
the other operator, so `a || (b && c)` and `a && (v = f(), v)` print as
before.

A first clause printed under `COMMA_SEPARATE` has no parentheses of its own,
and that is also where a flattened clause's first clause lands. It gets the
same kind of `ChainSlot` without `clause`, armed in `PrintC.chain_clause`
and moved onto the operator stack only at its branch, so the statements
before the test do not take it: its test is parenthesized when its first
token binds more loosely than the chain's operator. This holds under both
values, in C output. Without it the second clause of a chain nested in a comma-separated
clause printed `s, a || (b || c) && (t, d)`, which C reads as
`s, (a || ((b || c) && (t, d)))` rather than the
`(s, a || b || c) && (t, d)` the blocks compute (u-boot's
`net_process_received_packet` skipped its fragment test when the address
test's first operand held).

On the decbench corpus `flat` makes 142 more unoptimized functions and 22
more optimized ones (O2, no inlining) match the source's control flow
exactly against `tree` (145 and 24 gained, 3 and 2 lost, positive on both
halves of the projects); the functions lost are sources whose macros nest a
chain, such as libedit's `GoodStr(x)`, `(x && *x)`. The values are exercised
by `tests/stages/kuna-chainassoc.xml`, and
`kuna-cli/tests/chainassoc_round_trip.rs` compiles the printed C of both
values under gcc and clang and compares the order of the operands' calls and
the result with the source for every combination of operand values.

**Loop exit tests as the condition (P9/`condition-form`, `option
loopexitcond`).** An unoptimized compiler lays `while ((c = f(x)) != -1 &&
!g(c)) body` out as a head block holding the call and the first exit test, a
block holding the second test, and the body. The call makes the head complex,
so `ruleBlockWhileDo` gives the loop overflow syntax and the second test
prints as the first statement of the body: `while( true ) { c = f(x); if (c
== -1) break; if (g(c)) break; body }`. Likewise `while (a && b);` is a test of
`a` that leaves the loop and a bottom test of `b`, which structures as
`do { if (!a) break; } while (b);`. Under `option loopexitcond`, whose
values `on`, `tail`, `calltail` (the default) and `alltail` all do this,
`printc.rs (PrintC::emit_block_while_do_c)` and
`printc.rs (PrintC::emit_block_do_while_c)` print such loops through
`kuna_loopexitcond.rs (PrintC::emit_exit_fold_loop)` as `while ((c = f(x)) !=
-1 && !g(c)) { body }` and `while (a && b) {}`; `off` prints them as
structured. C output only.

`kuna_loopexitcond.rs (PrintC::while_exit_fold)` takes an overflow
`BlockWhileDo` whose head leaf prints only its test, or one statement and its
test. The statement must be `x = call(...)`, possibly through a cast or an
extension, that prints as a plain assignment, and the test's first evaluation
must read `x` (`kuna_loopexitcond.rs (PrintC::embedded_variable)`): the path
from the test's root to that read passes only through `!`, casts and
extensions, the left operand of `&&`/`||`, and comparisons whose other
operand is a constant. Arithmetic on `x` keeps the loop as it was, since
`*(int *)((x = f()) + 0x50)` reads worse than the head statement. Then
the call still runs once before each evaluation of the test, before
everything else the test reads, because nothing beside it is evaluated in an
order C leaves open. The leaf's own walk is `printc.rs
(PrintC::leaf_printed_ops)`, the ops `emit_basic_block_ops` prints. Each
`if (t) break;` that opens the body, a one-arm `if` whose arm prints as
`break` and whose test leaf prints only its test (`kuna_loopexitcond.rs
(PrintC::break_test)`), joins the condition as `&& !t`: `&&` evaluates it on
exactly the paths that reached it, and a `continue` in the rest of the body
evaluates the whole condition, as it ran the head. `kuna_loopexitcond.rs
(PrintC::do_while_exit_fold)` takes a `BlockDoWhile` whose body is exactly
such an `if (t) break;` followed by the latch leaf, which prints only its
test. A loop the `looptest` plan turns keeps that form.

The same function takes a busy wait: a `BlockDoWhile` whose body is one
leaf printing `x = call(...)` and the bottom test, with `x` read first by the
test as above, and no `goto` targeting the leaf (`kuna_loopexitcond.rs
(PrintC::busy_wait_fold)`). `do { x = call(); } while (x != k);` prints
`while ((x = call()) != k) {}`. Both forms call, then test, on every
iteration, the first one unconditionally, the test reads nothing before `x`
but constants, and `x` keeps the last call's value after the loop, so the
program is the same. A source `do { ret = f(); } while (ret == E);` lays out
the same block, so the fold is a guess at the spelling; it takes only an `x`
whose variable nothing but the test reads (`kuna_loopexitcond.rs
(read_only_by_test)`), the shape of `while (f() != k);`; over the decbench
corpus, folding a result read after the loop as well was a net loss. foldcallret already
prints most of those without `x`; the fold covers the calls it keeps explicit,
such as an ARM call whose argument arrives in the register its result
leaves in.

`kuna_loopexitcond.rs (PrintC::nested_retry_fold)` takes a retry: a
`BlockDoWhile` whose body is only an inner `BlockDoWhile` of one leaf printing
`x = call(...)` and its test `a`, followed by a leaf printing only the outer
test `b`, both tests reading `x` first. It prints
`do { x = call(...); } while (a || b);`. Both back edges go to the call's
block, and `b`'s block is entered only from `a`'s, so `b` runs exactly when
`a` fails and the call reruns exactly when either holds. A source
`do { do { x = f(); } while (a); } while (b);`, or a `continue` in the outer
body, lays out the same blocks; the fold takes only the case where both tests
compare the one call's result with constants, the shape of
`do x = f(); while (x == E1 || x == E2);`. A test that is a `while` loop's top
test, an inner body of more than that statement, and a block a `goto`
targets keep the nested loops.

A `BlockInfLoop` folds the same way (`kuna_loopexitcond.rs
(PrintC::inf_exit_fold)`, from `printc.rs (PrintC::emit_block_inf_loop_c)`)
when its body opens with `if (t) break;`, or with `if (t) return;` whose arm
is a leaf printing only a bare `return;` that leaves a loop the void function
ends with (`kuna_loopexitcond.rs (PrintC::return_exit_test)`). Those leaves are
`kuna_voidtailloop.rs (void_exits)`'s `exits`: under `voidtailreturn break`,
every bare `return;` leaf whose innermost loop is followed by nothing that
prints, before the loop-kind gates that pick the ones printed as `break`.
When the test of a void function's last loop leads straight to the return,
the structurer pulls the return block, which has no successor, into the loop
as that arm, so the loop has no exit and prints `while( true ) { if ((!a) &&
(!b)) break; ... }` for the source's `while (a || b) { ... }`. Leaving the
loop is returning, so `while (!t) { rest }` does what the loop did; the arm
prints nothing and its comments print above the loop. The test may be an
`&&`/`||` of leaves that print only their tests (`kuna_loopexitcond.rs
(PrintC::test_only)`) and prints negated by De Morgan: each leaf prints under
`FALSEBRANCH`, and `PrintC.negate_condition_ops` makes `printc.rs
(PrintC::emit_block_condition)` print `&&` as `||` and `||` as `&&`. A value
return keeps its form: `while (!t) { ... } return v;` has the same flow graph
as `while( true ) { if (t) return v; ... }`.

`tail` also folds the exit tests that end a `do` loop's body, in a function
the unoptimized-code verdict (`kuna_unoptimized.rs (is_unoptimized)`) calls
unoptimized; `calltail` does that too, and `alltail` folds them in every
function. gcc -O0 lays
`do { c = f(); } while (c != '\n' && c != -1);` out as the body, a test that
leaves the loop and the bottom test, the same blocks as
`do { c = f(); if (c == 10) break; } while (c != -1);`, and the structurer
prints the second. `kuna_loopexitcond.rs (PrintC::do_while_tail_fold)` walks
the `BlockDoWhile` body back from its latch leaf, which must print only its
test. It opens nested lists, and an `if (t) break;` whose condition component
is a list (the statements before the test sit in the `if`'s condition), and
takes each trailing `if (t) break;` (`kuna_loopexitcond.rs (PrintC::break_if)`)
whose test leaf ends in its test and is no `goto` target
(`kuna_loopexitcond.rs (PrintC::exit_leaf)`). Only the first test taken (the
topmost) may print statements before its test; the walk stops there. Every
test after the first, the latch included, must be a basic block whose only
predecessor is the block of the test before it, so no `continue` (which in a
`do` loop goes to the latch) and no `goto` enters the condition between two
of its tests. `kuna_loopexitcond.rs (PrintC::emit_tail_fold_loop)` then
prints `do { body; head statements } while (!t1 && ... && b);`, or
`while (!t1 && b) {}` through `emit_exit_fold_loop` when the body is only the
tests. The program does the same thing: the statements run in the same
order, then `&&` evaluates `!t1`, each later test and `b` left to right,
stopping at the first exit, exactly as the chain of `if (t) break;` and the
bottom test did, and nothing else could reach the later tests. A test whose
condition is itself an `&&`/`||` of two blocks is not a leaf and stays in the
body. An optimizing compiler leaves the same blocks from a rotated
`while (b) { S; if (t) break; }`, and the decbench corpus measured the fold
there as a loss, hence the verdict gate.

`calltail` (the default) keeps one family of optimized loops: those whose
last statement before the first folded test is a call, `x = f(...);` or
`f(...);`, possibly cast (`kuna_loopexitcond.rs (PrintC::tail_follows_call)`
reads the last op the head leaf prints before its test, or the last op of the
body's final leaf when the first test prints only its test). That loop polls a
call and tests its result on the way out, as `while ((r = waitpid(...)) == -1
&& errno == EINTR);` compiles: `do { r = waitpid(...); if (r != -1) break; }
while (errno == EINTR);`. On the decbench corpus the optimized tail folds
that follow a call gained 5 functions and lost none, while those that follow
anything else lost 22. The check only chooses where the `tail` fold applies,
so the argument above covers every loop it prints.

The tests print as `chainassoc` clauses under `COMMA_SEPARATE` and
`LOOP_CONDITION` (`kuna_loopexitcond.rs (PrintC::emit_exit_tests)`). An exit
test prints negated under the `FALSEBRANCH` modifier, which
`printc.rs (PrintC::op_push_ir_inner)` reads at a `CBRANCH` as upstream's
`opCbranch` does: it flips the branch's boolean sense, so the negation is
absorbed into a comparison where `check_print_negation` allows and is a `!`
otherwise. The head statement is not printed on its own line
(`printc.rs (PrintC::emit_basic_block_ops)` skips `PrintC.exit_embed`'s op);
the first push of `x` in the head test, in `printc.rs
(PrintC::push_vn_ir_body)`, prints the statement through
`printc.rs (PrintC::push_assignment_ir)`, the generic `out = expression` push
of `emit_expression_ir`, and the operator precedence parenthesizes it:
`(c = f(x)) != -1`. A test that is the assignment alone keeps its own
parentheses, `while ((x = f(y)))`, the spelling that says the `=` is meant.
No p-code changes.

The values are exercised by `tests/stages/kuna-loopexitcond.xml`, and
`kuna-cli/tests/loopexitcond_round_trip.rs` compiles the printed C of both
values under gcc and clang at -O0 and -O2 beside the fixture source and
compares results, buffers, globals and the order of every call on a range of
inputs. On the decbench corpus `on` makes five more functions GED-perfect and
none fewer; of the 37 functions whose distance moves, 33 move closer. The four
that move away each print the condition the source wrote over an empty body,
`while (...) {}`, which the scorer's graph counts differently from the source's
`;` or `continue;` body.

`auto` splits everywhere except in two places, which the decbench corpus
measured as the merged form's own (`kuna_rangetest.rs (PrintC::range_split_site)`).
One is a loop's condition, where the printer has set `LOOP_CONDITION`. The
other is a stand-alone condition, an `if` test that is not an operand of
`&&`/`||`, whose range holds at most 16 values: a short run of values is more
often a `switch` whose consecutive case labels share one body, or an
`ISDIGIT`-style macro, than two comparisons the source wrote. `op_push_ir`
records the print modifiers an unsigned comparison is reached with in
`range_entry`, before its dispatch scopes them off; a comparison with
`CONDITION_CONTEXT` and without `CHAIN_OPERAND` is a stand-alone condition. A
returned or assigned test and an operand of `&&`/`||` split whatever their
size. There is no separate rule for unoptimized code: gcc folds two
comparisons at -O0 as well, and the case lists that print merged there are
short. The 17-value threshold was chosen on one half of the decbench projects
and checked on the other. Against `merged`, `auto` makes 50 more optimized
functions (O2, no inlining) match the source's control flow exactly (54
gained, 4 lost; +36 on the tuning half, +14 on the held-out half) and 12 more
unoptimized ones (16 gained, 4 lost; +7 and +5), with no function lost or
added. `split` splits every exact site and `merged` keeps the one
comparison. The values are exercised by `tests/stages/kuna-rangetest.xml`
and `tests/stages/kuna-rangetest-thumb.xml`, and
`kuna-cli/tests/rangetest_round_trip.rs` compiles the printed C under gcc and
clang at -O0 and -O2 and compares each function with its source at the
boundary values.

**Brace form (P9/`brace-form`, `option braceelide`).** A single-statement if
body renders braceless with the statement indented on the next line (kuna
default, DIV-38): `printc.rs (PrintC::emit_block_if)` consults
`printc.rs (PrintC::if_body_elides)` — the body must be a plain
single-statement `BlockCopy` leaf (exactly one op that the statement walk
would print, no label line, no comment positioned in the block), which also
rules out a nested `if` body so eliding can never capture a dangling else.
Multi-statement bodies, else arms, and loop/switch bodies always keep their
braces; the pre-existing `if (cond) goto L;` one-liner and the `else if`
collapse are unaffected. `option braceelide off` restores upstream Ghidra's
braced form, exercised by `tests/stages/kuna-cnorm-braceelide.xml`.

**(kuna) Decode-failure halt statements (`kuna_decodehalt.rs`, always on).**
A `CPUI_RETURN` the flow follower planted because the bytes would not decode
(chapter 02) is not a return, and printing it as one asserts something about the
program that the analysis never established. `printc.rs` renders the three
decode-failure halt causes as upstream `PrintC::opReturn`'s pseudo-calls —
`halt_baddata()`, `halt_unimplemented()`, `halt_missing()`
(`kuna_decodehalt.rs (halt_call_name)`) — and the P2 warnings land beside them
through the ordinary comment channel. `noreturn` halts keep the plain `return;`.
The elision below is suppressed for exactly those three causes: that statement
is the truncation marker, not the source falling off the end of a void body, and
eliding it deletes the only thing saying the body is incomplete — leaving its
warning attached to whatever decoded before it. A `noreturn` halt keeps whatever
the elision already did with it.

**Void tail-return elision (P9/`brace-form`, `option voidtailreturn`, default
ON, DIV-98).** The printer otherwise emits the function's final `CPUI_RETURN`
unconditionally, so a void function ends `... }` / `return;` / `}` — a statement
the C source it was compiled from does not have, because the source simply falls
off the end of the body. `option voidtailreturn off` restores that upstream
rendering, and the datatest and stage scripts that pin it set the option off.
`printc.rs (PrintC::emit_function_body)` computes at most one elidable op per
function via `printc.rs (elidable_void_tail_return)` and
`printc.rs (PrintC::emit_basic_block_ops)` skips exactly that op. Four conditions
must all hold, and each has a named counterexample:

- the prototype returns void — a `return <value>;` is never redundant;
- the op is the tail of the LAST structured leaf, reached by descending only the
  containers that print no construct of their own (`Graph`, `Ls`), so a return
  nested inside an `if`/loop/switch arm is never touched;
- that leaf is not an unstructured goto target — bash `rl_echo_signal_char`
  prints `label_115e79:` directly above its trailing `return;`, and eliding the
  statement would leave a label with nothing after it, which is invalid C;
- exactly one structured leaf carries that RETURN op. `returndup` and `gotoreduce`
  clone a shared epilogue by ALIASING one op across several leaves, so
  suppressing by identity would also delete genuine mid-body early returns; a
  unique owner makes the elision positional rather than identity-based.

A `BlockCopy` mirror is resolved through to the bblocks block it stands for
(`printc.rs (structured_leaf_tail)`) — the normal shape of a structured
function's trailing block, and the reason the direct `sblocks_basic_tail` lookup
is not sufficient. The motivation is measured and structural as well as
stylistic: pyjoern merges `FUNCTION_END` into its predecessor only when that
predecessor's sole successor is `FUNCTION_END`, so a source function whose tail
is an `if` or a loop has NO node there at all, while kuna's printed `return;`
re-materialises one — one extra node, one or two extra edges, and an
`is_exitpoint` role flip that on its own defeats the GED isomorphism test.

The same reasoning covers a switch a void function ends with. Once the shared
epilogue has been duplicated into the arms, the values the source let fall out of
the switch (it had no `default:`, or a `default: break;`) print as `default:
return;`, an arm the source does not have and one more node in its graph.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_voidtailswitch.rs (elidable_tail_default)`
finds that arm and `printc.rs (PrintC::emit_block_switch_c)` leaves it out, when
the function returns void, the switch is the last statement printed (descending
only `Graph` and `Ls`, and looking past a final leaf that prints only the
elided trailing `return;`), and the `default:` arm is a leaf that prints nothing
but a bare `return;`, is not in a fall-through chain and carries no label.
Leaving such a switch is returning, so the program is unchanged; with
`option voidtailreturn off` the arm stays.

The same holds for a loop a void function ends with, under `voidtailreturn
break`, the default. A loop that leaves through its body for the end of the
function, `while (n) { ...; if (!refill(f)) break; ... }`, has that exit printed
as `return;` once the epilogue is copied to it: gcc emits a copy per path at -O2,
and `ActionReturnSplit` copies a shared one for every jump into it, a loop's
`break` included. `decompiler/crates/kuna-decomp/src/p9_emit/kuna_voidtailloop.rs (break_leaves)`
picks the leaves whose last printed op is a bare RETURN of a void function and
whose innermost loop or switch is a loop, and
`printc.rs (PrintC::emit_statement)` prints their RETURN as `break;`. From that
loop up to the body each enclosing construct must end where its child does: the
child is the last statement of a list (followed at most by leaves that carry no
label and print nothing but the elided trailing `return;`), or an arm of an
`if`; any other construct (a loop, a switch, a goto block) leaves the return as
it is. `break` jumps to the end of the loop statement, from which nothing prints
before the end of the body, so it returns on exactly the paths the `return;`
did and nothing else changes. A `do` loop (unless `looptest` prints it
top-tested) and a `while( true )` loop with two or more such returns keep them:
on the decbench corpus their exit tests are mostly the source's own loop
condition, or the source returned from a `for (;;)` it leaves in several places,
and printing `break` there moved no function to an exact match. `on` keeps every
`return;`. C output only.

**Return-split leaves (`option tailform`).** The P8 `tailform` pass (§8.3)
flags a structured leaf `F_RET_SKIP` or `F_RET_ONLY`.
`printc.rs (PrintC::emit_block_copy)` prints an `F_RET_ONLY` leaf as the single
statement of its block's tail `RETURN`, without the block's comments, and
prints an `F_RET_SKIP` leaf with that `RETURN` left out
(`kuna_tailform.rs (skipped_return)`, skipped in
`printc.rs (PrintC::emit_basic_block_ops)` beside the `voidtailreturn` op).
`printc.rs (PrintC::if_body_elides)` leaves the skipped return out of its
one-statement count, so `if (c) f();` drops its braces. Both marks are
positional, on the leaf, so a block that another leaf also prints keeps its
return there.

**Warning style (P9/`warning-style`, `option warnstyle`).** Analysis warnings
render as terse `// slug` end-of-line comments on the line they describe
(kuna default `inline`, DIV-39): `printc.rs (PrintC::emit_comment_group)`
maps each WARNING-type comment through the slug table
(`printc.rs (warning_slug)` — `no-return`, `branch-flip`, `return-dupe`,
`jump-as-call`, count-suffixed slugs like the header's `early-return x3` and
the `int3-pad x4` chapter 02 buffers for a decoded `int3`, where the count is
the pad's length in bytes; an
unrecognized text keeps its full body behind a `warn:` marker) and collects
it; `printc.rs (PrintC::flush_eol_warnings)` appends the collected slugs as
one `// slug, slug` token at the owning line's last token — the statement
semicolon, the `if (cond)` header (braced, braceless, goto, and ternary
forms), the loop-header brace, and the function prototype for header
warnings. Non-warning comments (user comments, `dwarf_lines`) always keep
their banner-line form, and a body whose only pending comments are
inline-rendered warnings still qualifies for `braceelide`. `option
warnstyle banner` restores upstream Ghidra's full
`/* WARNING: ... */` lines, exercised by
`tests/stages/kuna-cnorm-warnstyle.xml`.

**Locals read and never set (P9/`warning-style`, `option unsetreads on|off`).**
A register or stack slot whose value the analysis lost prints as an ordinary
local with no assignment, in a body that otherwise looks complete. One header
warning names them all, `Read but never set: v3 (r0), v9 (stack - 0x20)`
(`kuna_unsetreads.rs (warning)`), written by `printc.rs
(PrintC::emit_comment_func_header)` after the warnings the analysis recorded.
A local counts as set when a printed operation defines any of its instances
(the statements of a `for` header and a `p++` included), or
when the C prints its address, since its writer can then be anywhere; phi nodes
and call side effects set nothing. Pieces of one variable are taken together by
name. Parameters and globals are not named, nor is the word that holds the
return address (a program's entry point pops `argc` there), nor an environment
register: one the calling convention neither passes an argument in nor lets a call destroy,
when the function only adds a constant to it or loads through it, as with a GOT
or TOC base or a thread pointer (`kuna_unsetreads.rs (is_environment)`).
Pinned by `tests/stages/kuna-unsetreads.xml`.

**Compact C (P9/`compact-c`, `option compactc off|comments|on`).** For a
consumer that pays per token, `comments` leaves out the text that says how
the code was printed rather than what it does
(`kuna_compactc.rs`). `printc.rs (PrintC::emit_local_var_decls)` prints no
storage comment after a declaration (`// r12d`, `// tmp`); the
declarations themselves, and the `dedupvardecls` collapse that compares
those comments, are unchanged. `printc.rs (PrintC::emit_comment_func_header)`
and `printc.rs (PrintC::emit_comment_group)` skip a warning whose slug names
a P8 structuring rewrite (`kuna_compactc.rs (RESTRUCTURE_SLUGS)`:
`branch-flip`, `return-dupe`, `crossjump-dupe`, `exit-joined`,
`early-return`, `switch-return`, `ite-dedupe`, `ternary`, `else-flattened`;
the `iteboolean` and `paramcopyhoist` notes have no slug and are known by the
pass name that opens them)
under either `warnstyle`, marking it emitted, and the brace-elision probe
does not count it. Engine warnings (`no-return`, `jump-as-call`,
`tail-call`, `int3-pad`, `outlined`, `warn:` texts) still print. A skipped
note is not recorded, so a record's `warnings` still lists exactly the
warnings its code carries. `on` adds one spelling: every C bit
reinterpretation goes through `printc.rs (PrintC::push_bitcast_open)`, which
prints `KUNA_BITCAST(F, T, x)` in place of
`((union { F from; T to; }){ .from = x }).to` unless a type spelling holds a
comma. The macro means exactly the literal:
`decompile_drive.rs (print_c_recompile_prelude)` defines it as that literal
when the architecture's printer has `compactc on`, so a `decompile-project`
export compiles as it did under `off`. A single-function render has no
prelude and prints the name undefined. `off` is the default and prints
byte-identical text. `tests/stages/kuna-compactc.xml` covers all three values.

The indirect-jump fallback warning belongs to the call operation that
replaced the jump. `decompile_drive.rs (drain_pipeline_comments)` publishes
it after simplification, ahead of the pipeline's own comments, for each
bad-jump-table call that is still live. If analysis proves the path
unreachable and removes that call, no warning is emitted for it, even when
other operations from the same instruction survive.

## 9.1 Casts

An equal-width `CAST` involving a complete struct or union transfers its object
representation in C (`kuna_aggregatecast.rs`). Emission uses a union compound
literal with the actual declared source and destination types, evaluating the
source once. Both types and both varnodes must have the same positive size;
field accesses use their field type. Numeric floating-point conversion opcodes,
incomplete records, arrays, and unequal widths are excluded. Recursive layout
checks exclude padding, bitfields, and unions with shorter members; aggregate-typed
constant inputs are also excluded.
The operation's input-facing or definition-facing type must itself be an
aggregate; a scalar access backed by an aggregate stack declaration does not
establish a whole-object transfer. The destination is the type the printed
destination has: the declared variable or field type when the CAST's output is an
explicit variable, else the definition-facing type of the implied value. When an
explicit scalar variable receives a scalar source the transfer is not an aggregate
one and the scalar bit-transfer rules apply instead.

**The pass.** `ActionSetCasts` (registry row P9/`cast-policy`, group `casts`)
is scheduled near the very end of the pass tree — after `ActionNameVars` and
before `ActionFinalStructure`
(`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`); its driver is
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_casts.rs
(Funcdata::action_set_casts)`. It walks basic blocks in order and the ops of
each block in sequence (a snapshot per block, so ops it inserts are never
revisited), skipping unprinted ops and existing CASTs. Per op, in a fixed
order: repair PTRADD/PTRSUB ops whose pointer type no longer fits (below),
give every unresolved union edge a last chance to resolve, cast the *inputs*
first (the output token may depend on them), then the output.

**The decision oracle.** The per-edge question — "does this conversion need a
visible token?" — is delegated to the language's cast strategy,
`decompiler/crates/kuna-decomp/src/p9_emit/cast.rs (CastStrategy)`, with
`cast.rs (CastStrategyC)` the C rules (`CastStrategyJava` exists for the
deferred Java back-end, §9.6). The strategy answers four kinds of question:
does an assignment between two data-types need a cast (`cast_standard`); is a
ZEXT/SEXT/SUBPIECE representable as a cast at all
(`is_zext_cast`/`is_sext_cast`/`is_subpiece_cast`); does C integer promotion
already imply a conversion (`int_promotion_type` and friends); and what type
does integer arithmetic naturally produce (`arithmetic_output_standard`). The
simple case of `cast_standard`: identical types (or typedefs of the same base)
never cast; a value coming from `void` always casts; a size change always
casts; and within same-size integers the int/uint/bool/unknown family is
mutually cast-free unless the operator *cares* about signedness (the
`care_uint_int` flag comparisons and pointer targets set). Pointer pairs are
peeled in parallel first — different word sizes or different address spaces
force a cast, `void *` never does, and once inside a pointer the signedness
care is always on.

When C truncates a value directly into a declared integer, the cast uses
that integer type even if a pointer temporary shares its storage. This
applies to a whole scalar write, not a field or a pointer expression used
inside another expression.

An unknown scalar destination prints as integer storage, so assignments from
pointers still require a conversion when `care_ptr_uint` is set. The unknown
metatype cannot suppress that conversion merely because its bit width matches
the pointer. Numeric values and compatible unknown pointees keep the existing
cast-free behavior. This also preserves the pointer bits stored through an
inferred integer pointer without changing the inferred destination contract.
An unknown call-argument type is instead an ABI placeholder unless that
parameter is type-locked. `kuna_unknowncasts.rs` checks the declared contract
before requesting the pointer conversion; untyped calls and internal user-op
arguments retain their pointer expressions and string literals.
With stackviews enabled, a volatile write uses its locked storage contract when
inserting casts. Its stored value is an assignment to declared C storage rather
than an untyped user-op argument, including a pointer view retyped by an object
assertion.

`FLOAT_TRUNC` converts a floating value to a signed integer of its output
width. If a merged variable is unsigned (including an unsigned enum), cast
insertion keeps a signed conversion temporary before converting its integer
bits to that variable's type. Boolean destinations retain their existing
conversion of the truncated signed value to a truth value. An unsigned
destination must not turn the floating conversion itself into a C
floating-to-unsigned cast: negative values in the signed range would
then acquire undefined behavior. Ordinary signed destinations retain their
existing conversion. This correctness repair is architecture independent and
needs no option; it does not model floating exception state or define C casts
outside the signed integer's representable range.

**Integer promotion.** C silently promotes small integers, so many extensions
must *not* print. The strategy classifies a sub-`int` value's promotion as
unsigned, signed, either, or unknown (`cast.rs
(CastStrategyC::int_promotion_type)`, an IR walk that recurses through the
value's defining ops; the promotion width is the target's `sizeof(int)`,
`cast.rs (CastStrategyC::new)`). A ZEXT/SEXT whose input promotes compatibly
is *implied* and emits nothing (`is_extension_cast_implied`, consumed by the
printer's extension arms in §9.2); comparisons and the signedness-sensitive
div/rem/shift ops only accept a cast-free operand when both sides promote the
same way (`check_int_promotion_for_compare`/`check_int_promotion_for_extension`).
When a constant's printed form would change its arithmetic class, the strategy
instead flags the constant for suffixing — `mark_explicit_unsigned` (the `U`
suffix) and `mark_explicit_long_size` (the `L`/`LL` suffix) — which the
literal formatter reads back at §9.2's constant push.

**Casting an input.** `coreaction_casts.rs (Funcdata::cast_input)` asks the
per-opcode `getInputCast` surface (`coreaction_casts.rs (get_input_cast)`)
what type the operator requires at that slot: LOAD/STORE coerce the pointer to
match the moved value, EQUAL-class compares coerce both sides to the more
ordered of the two operand types (an integer `==`/`!=` with a float operand
excepted, below), LESS-class compares and div/rem/shift gate on promotion, PIECE/SUBPIECE/INSERT never cast, and everything else falls to
the default `cast_standard(input-type-local, read-facing-high-type)`. Carmel's compiler
reads only the first of the two words of a function pointer if the address is a cast, as in
`*(callback *)e` or the first member of a record that `e` is cast to. There the LOAD reads a
long and its value is cast, `(callback)*(unsigned long *)e` (`get_input_cast_load`). A `None`
answer means no cast — only the constant-suffix marking runs; the STORE's value
slot returns `None` for a `code` pointee (`kuna_codescalar.rs`, chapter 05), which
is the printing half of that rule. Otherwise the
machinery avoids stacking tokens: a value already produced by a CAST is
retyped or bypassed rather than double-cast; a constant is simply retyped;
and a pointer-to-struct being read as pointer-to-its-first-field inserts a
`PTRSUB(ptr, #0)` — rendered as `&ptr->field` / `ptr->field` — instead of a
cast (`coreaction_casts.rs (test_struct_offset0)`). Only when all of that
fails is a real `CPUI_CAST` op inserted before the reader, with an implied
unique output carrying the required type. The new CAST inherits the union
field the reader had selected at that slot, both for a high whose own type
needs resolution and for the high's declared storage symbol when that symbol
is a union but the high's preferred type is scalar. The operand then prints as
`storage.integer` rather than a cast of the whole `storage` union, which C
rejects. Only an existing selection is copied; no field is chosen anew.

**A float stored into unknown bytes (kuna).** `cast_standard` needs no cast
into `TYPE_UNKNOWN`, so upstream prints a float stored through a pointer to
unknown bytes as `*puVar1 = fVar2`, a bit copy into an `undefined4`. kuna's C
declares unknown bytes as an integer, and the same assignment is C's numeric
float-to-integer conversion: a pointer whose other stores are integer bit
patterns (clang stores a `1.0f` constant as `0x3f800000` from an integer
register) printed its `vstr`, `movss` or `str s0` store as `v1[2] = a0 * a1 +
0.5f;` beside `unsigned int *v1`. At the STORE's pointer slot, when the
pointee (through typedefs and qualifiers) is unknown bytes and the stored value
is a float of the same size, `get_input_cast_store` asks for a pointer to the
value's type with the pointee's qualifiers (`kuna_floatstore.rs (pointer)`),
and the store prints as `*(float *)&v1[2] = a0 * a1 + 0.5f;`; the value slot
then matches its pointee and takes no cast. It applies only while unknown bytes
print as an integer (`realtypes` on, or an output language with no
unknown-bytes type, such as Rust's `*mut u32`): with `realtypes` off in C the
pointee prints as `xunknown4`, upstream's bit copy, and the store keeps
upstream's text. A float narrower than C's `float` (a half float) has no C type
to point at and is left alone. This is a correctness fix with no option.

**A signed read of an unsigned-printing expression (kuna).** The `U` suffix
`mark_explicit_unsigned` gives a constant makes its whole C expression
unsigned (`a0 - 1U`), and so does an operand declared `unsigned` or
`undefinedN` at the expression's own width or wider, but the Varnode the
expression computes keeps the signed type the rest of the function gave it.
A reader that treats its input as signed -- `INT_SEXT`, `INT_SRIGHT`'s value,
`INT_SLESS`/`INT_SLESSEQUAL`, `INT_SDIV`/`INT_SREM`, `FLOAT_INT2FLOAT` -- checks
that signed type, finds nothing to cast, and the printed C applied unsigned
semantics where the machine applies signed ones: glibc's `__sigismember`
indexed its set by `(unsigned long)(long)(a1 - 1U) >> 6`, a zero extension
of `sig - 1`, and `v34 - 0x18U >> 6` shifted logically where the binary shifts
arithmetically. When the input of such a reader is an implied expression of
an operation that takes the sign of its operands, and one operand prints
unsigned at least as wide as the expression (a `U` literal is an
`unsigned int` unless its value needs eight bytes, so `0x80U - (long)s` stays
a signed `long`), `get_input_cast` asks for the signed integer of the input's
size (`decompiler/crates/kuna-decomp/src/p9_emit/kuna_signedread.rs (cast)`),
and the read prints `(unsigned long)(int)(a1 - 1U) >> 6`. The suffix stays: an
unsigned reader of the same expression (`4 < a4 + 2U`) still needs it. This is
a correctness fix with no option.

*(kuna)* Two arithmetic right shifts by the same count that only meet in `==` or `!=`
are equal exactly when the logical shifts are. Over unsigned values they are printed
without a cast: `a->width >> 2 == b->width >> 2`
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_shiftequal.rs`).

**An unsigned read of an expression C evaluates as signed (kuna).** The
mirror case: C promotes an operand narrower than `int` to `int`, so
`(*a1 ^ 0x80) - 0x80` over an `unsigned short *a1` is an `int` in C, and so
is `(int)a0 + 1`, while `arithmeticOutputStandard` types the 32-bit Varnode
they compute `unsigned int` (it takes the most ordered operand type and
knows no promotion). A reader that treats its input as unsigned --
`INT_ZEXT`, `INT_RIGHT`'s value, `INT_LESS`/`INT_LESSEQUAL`,
`INT_DIV`/`INT_REM` -- found nothing to cast, and the C read the value as
signed: `(unsigned long)((*a1 ^ 0x80) - 0x80)` sign-extended where the
32-bit operation zero-extends, and `>> 3` shifted in copies of the sign bit.
When such a reader's input is an implied expression at least as wide as
`int`, typed unsigned, whose C type is a signed `int` or `long`, the read
makes it unsigned (`decompiler/crates/kuna-decomp/src/p9_emit/kuna_unsignedread.rs
(cast)`): a plain non-negative constant operand of the expression's top
operation gets the `U` suffix when that operation's result bits do not depend
on its sign (`+`, `-`, `*`, `&`, `|`, `^`, negation; never a division,
remainder or shift, whose meaning the suffix would change),
or `UL` at eight bytes, so `(int)a0 + 1` prints `(int)a0 + 1U`; otherwise
`get_input_cast` asks for the unsigned integer of the input's size, and the
read prints `(unsigned long)(unsigned int)((*a1 ^ 0x80) - 0x80)`. The C
type is worked out bottom-up from what the text states: a literal from its
suffix and magnitude, a variable, a cast or a load from its type, an
extension the cast strategy hides from its input, and arithmetic by C's usual
conversions over promoted operands. An expression nested deeper than 64 operations
counts as signed, which can only add a cast; anything else the text does not settle
leaves the read alone. Neither happens when the input's nonzero-bit mask clears the
top bit (the value is never
negative, so both readings agree), or when the other operand
of a compare, divide or remainder is unsigned at least as wide (C then
converts this one itself). Expressions narrower than `int` are left to the
upstream integer-promotion checks (`checkIntPromotionForCompare`,
`checkIntPromotionForExtension`). This is a correctness fix with no option.

**A negated constant past `int` (kuna).** C types `0x8c000000` as `unsigned int`, and
a leading minus keeps that type, so `-0x8c000000` is the positive `0x74000000`. A
constant wider than four bytes that prints negated in a base other than ten, with a
magnitude past `int` that `unsigned int` holds, takes the size suffix:
`-0x8c000000L`, or `-0x8c000000LL` where `long` and `int` have one width
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_wideliteral.rs`). The suffix makes the
literal signed, so `castwiden` leaves out a widening beside it: `a0 + -0x8c000000L`.
Languages without integer suffixes are unchanged. This is a correctness fix with no
option, pinned by `tests/stages/kuna-signed-literal.xml`.

**Word arithmetic in equality comparisons (kuna).** On a two-byte `int`
target, `INT_EQUAL` and `INT_NOTEQUAL` compare the low word of an inline
two-byte addition or subtraction. A host with wider `int` promotes the
operands and retains high bits that the machine discarded. The C cast
pass restores the comparison's word type unless the printed arithmetic
already fits its range. For example, `(unsigned short)(x + y) == 0`
stays true for `0xffff + 1` on either host. When the other side is a word
of the other sign whose top bit may be set, the cast takes that side's
type instead, so both sides widen the same way: beside a `short z`,
`(short)(x + y) == z` holds for `x + y` = `0xffff` and `z` = -1, where
`(unsigned short)(x + y) == z` would compare 65535 with -1.

**Narrow unsigned products (kuna).** C promotes two unsigned operands
narrower than `int` to signed `int`, so when their product can exceed
`INT_MAX`, `a * b` is undefined even though the machine keeps only the low
word: `unsigned short` 43946 * 52719 overflows a 32-bit `int`.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_narrowmultiply.rs` takes an
`INT_MULT` of one or two bytes whose operands both print as non-enum
unsigned integers of its own width, neither with a `U` suffix, and bounds
the product by the operands' nonzero-bit masks. The bound is checked
against the narrowest `int` the C may be compiled with: the target's when
it is 16 bits (0xff * 0xff overflows a 16-bit `int`), and otherwise a
32-bit one, which also covers an `unsigned short` from a 16-bit model
compiled on an ordinary host. No C host has a wider `int`: the eight-byte
`int` of the Go compiler specs is Go's, so a four-byte product is left
alone there. A product that fits is left alone. Otherwise the first
operand is converted to an unsigned type at least as wide as either `int`,
and the result is cast back to the product's own width so that a later
reader does not see the discarded high bits. Where that reader is itself a
printed cast to an integer of the same width, the reader's cast truncates
and the product's own is left out:
`(unsigned short)((unsigned int)a * b) >> 3`, not
`(unsigned short)(unsigned short)((unsigned int)a * b) >> 3`. A compound
assignment that needs the conversion prints as an ordinary assignment. The
p-code and the other output languages are unchanged. This is a correctness
fix with no option.

**A switch on an expression narrower than `int` (kuna).** A `BRANCHIND`
selector of one or two bytes is computed at its own width, so a byte
`a0 + 1` is 0x80 when `a0` is 0x7f, but C adds the promoted operands as
`int`: `switch(a0 + '\x01')` switched on 128 and missed the `case -0x80:`
the binary takes. The upstream promotion checks cast such an expression where
an extension or a comparison reads it, and nothing reads it at a switch. The
printer now casts an implied selector narrower than `int` to its own type,
`switch((char)(a0 + '\x01'))`, unless `intPromotionType` says its promoted
value already extends the way that type does
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_narrowselector.rs (cast)`). The
case labels already follow the selector's type. Only output languages with C's
integer promotion get the cast. This is a correctness fix with no option.

**A narrow equality of mixed sign (kuna).** An `INT_EQUAL` or `INT_NOTEQUAL`
of operands narrower than `int` compares their bytes, but C promotes each side
to `int` by the sign of its own type before it compares. The upstream rule casts
both sides to the more ordered of the two types only where an operand's
promotion is unknown (an implied sum, a product); an operand that prints as its
own type (a load, a call, a declared variable, a constant) keeps it. So a byte
sum cast to `unsigned char` met a constant that kept the `char` type of the
loaded byte, and `(unsigned char)(a1 + *a0) == '\x80'` was never true, since C
compares 0..255 with -128; a `char` load beside an `unsigned char` variable
differed the same way whenever the top bit was set. `coreaction_casts.rs
(get_input_cast_equal)` now also casts an operand whose integer type has the
other sign than the compared type, unless the nonzero-bit mask of either side
says its top bit is clear (a constant like `0x7f`, a value masked to seven
bits): such a side promotes the same either way, and the comparison then holds
exactly when the bytes do (`promotes_with_other_sign`). The constant
above is retyped and prints `0x80`, and a variable prints `(unsigned char)v`.
The more ordered type can also be `bool`, and casting an integer to `bool`
turns every nonzero value into 1: `(bool)*a0 == (a1 != 0)` held for a byte of 2
where the binary's byte compare does not. An integer operand beside a `bool`
of its size is the compared type instead (`integer_beside_bool`), and the
comparison prints `*a0 == (a1 != 0)`. This is a correctness fix with no option.

**Integer equality on float bits (kuna).** An `INT_EQUAL` or `INT_NOTEQUAL`
compares bits, but when the more ordered operand type is a 4- or 8-byte float
the upstream rule coerces both sides to the float, and the comparison printed
as a C float `==`: `(v.u == 0x80000000u)` printed `a0 == -0.0`, true for
`+0.0` too; `(v.u & 0x7fffffff) == 0x7fc00000` printed `ABS(a0) == NAN`, never
true; and an `==` of two floats' bits printed `a0 == a1`, false for equal NaNs.
The ordered integer compares already require an integer type and reinterpret
the float. `coreaction_casts.rs (get_input_cast_equal)` now requires the
integer operand's type, or `unsigned int` / `unsigned long long` of the width
(`float_bits_type`), so each float side takes a `CAST` that prints as the union
reinterpretation above and a constant is retyped to the integer and prints in
hex (`((union { float from; unsigned int to; }){ .from = a0 }).to !=
0x80000000`; Rust `(a0).to_bits() != 0x80000000`). The float comparison is kept
where, under the default (non-flushing) floating-point environment, it decides
exactly what the bit test does (`float_compare_is_exact`; with DAZ/FTZ set a
denormal's `ABS` compares equal to `0.0`): against a constant that is a normal number or an
infinity whose shortest digits, read back as a `double`, are its value
(`kuna_floatbits.rs (compares_as_a_float)`, chapter 05), so the bits of `1.0f`
still print `a0 == 1.0f`; and against `+0.0` when the other side is a
`FLOAT_ABS`, which is never `-0.0` and as a NaN equals neither, so
`ABS(a0) == 0.0f` stays. A constant whose shortest digits spell another double
(`-7.4544637e-06`, `1.4013e-45`) prints its bits instead.
`FLOAT_EQUAL`/`FLOAT_NOTEQUAL` are other opcodes and still print `a == b`.

**Narrowed call arguments (kuna).** Dead-code analysis counts only the
possibly-nonzero bits of a call input as consumed, so when a caller
zero-extends a sub-`int` value into its argument register the subvariable-flow
rules (chapter [03](03-ssa-and-simplification.md)) trim the input to the narrow
value: `RDI = ZEXT(x:2)` becomes the 2-byte `x`. The p-code is right, but C
promotes a sub-`int` argument expression to `int` before the call, so the
default arm alone printed `sink(a0 * 3)` for a callee that reads the whole
register, passing a value the binary never passed.

That trim is the evidence that the binary zero-extended. When
`decompiler/crates/kuna-decomp/src/p3_dataflow/subflow.rs
(SubvariableFlow::try_call_pull)` narrows a call input whose non-zero mask lies
inside the logical mask (`decompiler/crates/kuna-decomp/src/p9_emit/kuna_truncarg.rs
(drops_only_zero_bits)`), `do_replacement` records the slot, its new size and
the call's input count on the call's `FuncCallSpecs`
(`kuna_truncarg.rs (note_trimmed_arg)`). A later trim of the same slot that
drops possibly-nonzero bits clears the record. A narrow input with no record
keeps its promoted form, because nothing says which extension the binary
used. Three kinds of input have no record: a narrow parameter forwarded
untouched, a sign-extension trimmed because the callee reads only its low
bytes, and an input that was narrow from the start. clang forwards a narrow
parameter as the register it received (`mov %dil,acc8; jmp sinki`), relying on
the caller's extension, so an unsigned cast there would pass 255 where the
binary passed -1.

The default arm consults `kuna_truncarg.rs (narrowed_arg_cast)` whenever
`cast_standard` asks for nothing. The input must be recorded, still at the
recorded size in a call with the recorded input count, narrower than
`sizeof(int)`, integer- or unknown-typed and not an enum, and in a slot no
declared prototype type-locks. For such an input it asks whether the
argument's promoted C value is already the zero-extension of the p-code value:
`int_promotion_type` answers for an expression, the natural extension of the
type the value prints as for a variable, a load or a cast, and a ZEXT always
is. The type it prints as is not always the one the cast strategy sees. A
one-byte value no pass ever typed is TYPE_UNKNOWN, which upstream's promotion
tables treat as unsigned, but `realtypes` spells it `char` in C output, and C
sign-extends a `char` wherever it is signed. A trimmed byte load (`movzbl`)
reads exactly that way, `sink(*(char *)(a0 + 3))`. The check therefore runs
through a view of the cast context (`coreaction_casts.rs
(FuncdataCastContext::with_unknown_byte_as)`) that reports a non-constant
one-byte TYPE_UNKNOWN as the signed `int1`, for the argument and for the
operands its promotion looks at. The view is on only when the per-function
`ArchContext::unknown_byte_is_char` says the printer spells such a byte
`char` (`realtypes` on, C output); with `realtypes` off the byte prints as
`xunknown1` and keeps the unsigned reading. When the promoted value is not the
zero-extension, the argument is cast to the unsigned integer of its own width,
as in `sink((uint2)(a0 * 3))` and `sink((uint1)*(char *)(a0 + 3))`. The cast
restores the zero-extension the trim removed. Two cases get no cast. The first
is an expression whose C value provably lies in `[0, 2^(8*size))`, such as
`(a0 != 2) + 6`, where promotion cannot change the value
(`kuna_truncarg.rs (c_range)`). The bound is taken over constants with a clear
sign bit, truth values, and `+ * & | ^` of those. The second is a slot whose
parameter type a declared prototype locks, because C converts the argument to
that narrow type itself. An argument that already prints as a truncating cast
(a SUBPIECE rendered `(char)v2`, every read of which is a call argument) is
retyped to the unsigned type rather than given a second cast
(`kuna_truncarg.rs (retype_truncation)`). Upstream Ghidra prints the promoted
form. Where the callee's own definition also declares the narrow parameter the
cast is redundant, though never wrong. Only an output language whose
`LangCaps::integer_promotion` is set gets the cast (C, read through
`ArchContext::int_promotion`). Rust arithmetic keeps its operands' width, so
`sink(a0 * 3)` with a `u16` `a0` already carries the truncation there. The rule
has no option because it only restores a conversion the binary performed.
Pinned by `tests/stages/kuna-truncarg.xml`.

**An `int`-wide trimmed argument.** The same trim cuts an 8-byte register the
binary zero-extended a 32-bit value into (`mov %edi,%edi`, any 32-bit write on
x86-64, `uxtw` or a `w` register on AArch64) back to the 4-byte value. C then
converts that `int`-wide argument to the callee's parameter by its own sign: a
signed `int` whose top bit is set reaches a `long` parameter sign-extended, the
opposite of what the binary passed, though promotion itself changes nothing at
this width. `narrowed_arg_cast` therefore also takes a recorded input exactly
`sizeof(int)` wide (`kuna_truncarg.rs (int_arg_cast)`), but only where the
callee is known to read the register wider: `decompile-all`'s callee-first
`protoorder` statement for the callee gives the parameter in the same storage
more bytes than the argument (`kuna_truncarg.rs (callee_reads_wider)`). Without
that statement the parameter may be exactly the argument's width, and C
converts to it exactly. Under it, an argument whose C type is signed
(`kuna_unsignedread.rs (c_int)`, else its read-facing type) and whose
nonzero-bit mask leaves the top bit possibly set is cast to the unsigned
integer of its width: `sinkl((unsigned int)v1)`. A declared prototype that
locks the slot again gets no cast. The signedness walk counts the same reader
as an unsigned demand (`kuna_truncarg.rs (zext_trimmed_arg)`), so a variable
it would otherwise re-declare `int` for a signed comparison stays `unsigned
int` there, and `sul(v2)` keeps zero-extending. A value the binary
sign-extended (`movsxd`, `sxtw`) leaves no record and keeps `sinkl((long)v)`.
Pinned by `tests/cli/zero-extended-int-argument-keeps-its-extension.json`.

The default arm has one more fallback, for the target of an indirect call. A
pointer to the prototype-less `code`, or to `void`, needs no cast under
`cast_standard`, which never casts to or from either, but C cannot call it.
When `calltargettype` recorded the type the call states for a target it could
not give that type -- its uses disagree, a declaration fixes another type, or
it is read from a record's field, whose type is the record's -- and the target
is still such a pointer,
`decompiler/crates/kuna-decomp/src/p5_types/kuna_calltargettype.rs
(uncallable_target_cast)` returns that type and the target is cast to it at the
call (chapter [05](05-types.md)), in C output only. The other way round, a
target of a data-pointer type (`char *`, read through `char **` as a record's
first field types it) is cast to the prototype-less `code *` by
`cast_standard`, which prints `(*(void *)p[1])(...)`;
`decompiler/crates/kuna-decomp/src/p5_types/kuna_calltargettype.rs
(callable_cast)` swaps that cast for the call's own type, recorded or built
from the call's arguments and output then, so the call reads
`(*(int (*)(long *,FILE *))p[1])(a0,fp)`. With the same option on in
C output, `cast_standard` also prints no cast between a record's declaration and
its completed definition, which the factory holds as two types and C spells
alike (`CastStrategyC::with_record_identity`).

One value-changing case is still open. A 32-bit argument trimmed out of a
64-bit register keeps its `int` type, so `sink64(a0 * 3)` with `int a0`
reaches a callee defined as `void sink64(unsigned long a0)` sign-extended,
where the binary's 32-bit write zero-extended it. It is left alone because
nearly every `int` argument on x86-64 is such a trim, and the cast would land
on all of them to fix the few whose callee reads the full register.

**Byte-pointer arguments
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_pointerargs.rs`).** Buffered
`decompile-all`, `decompile-project` and `decompile-graph` reconcile C calls after selecting their
final successful function results. When a caller passes the address of a whole
scalar local or parameter to a character-pointer parameter (`char *`,
`unsigned char *`, or an undefined byte printed as `char`), the call is cast to
that emitted parameter's type: `sink((unsigned char *)&v1)` for `unsigned long
v1`. Parameter position and finalized ABI storage must agree. The local keeps
its declared type and width; C allows a character pointer to access its bytes.

When a field address prints as `&item.value` and `value` is a union,
passing that address to an integer pointer needs a cast too. The completed
callee declaration decides the type: `sink((int *)&item.value)`. A call that
already names the integer member, `sink(&item.value.current)`, stays as is.

The same reconciliation casts a call where C would refuse the conversion
between an address and an integer. An argument printed as the whole name of a
parameter or a local the function declares is cast to the callee's emitted
parameter type when the variable is a
pointer or an array and the parameter an integer (`safecat((long)v8,…)` for
`char v8[64]` passed to a `long` the callee indexes), or the variable an integer
and the parameter a pointer; an address `&v1` and a string literal are cast to
an integer parameter too (`png_error(a0,(long)"Missing IHDR")`), whether the
literal's address starts a string or falls inside one that a linker merged it
into. Both say exactly the bits the call passes, which is all the machine code
states. Matching the parameter's finalized storage only identifies the slot: an
integer variable narrower than its slot is widened by the call with an extension
the name does not state, so it is cast to a pointer only when it is as wide as
the slot, which makes the cast bit-preserving. An address of a byte local
meets an integer parameter like any other address; it abstains only for a
character pointer, which C accepts for it. With `nocastprinting` set, the
printer records no value site and no byte local's address, and an address it
records meets only a character pointer, so no new cast appears. The cast goes in only where the recorded name or address is the whole
argument, between `(` or `,` and `,` or `)`, so a subscript, member,
dereference, printed cast or expression around it leaves the call as it was.
An unknown value counts as an integer only at 1, 2, 4 or 8 bytes, and a
parameter declared with an array or function suffix is never a cast target.
A global passed by its name abstains: the export's header declares it at the
type its accesses settle after the batch, which its symbol's type in the caller
need not be (`char *Version` for an 8-byte symbol), so the caller cannot tell
whether its name needs a cast.
A variadic callee's named parameters take these casts like any other's
(`report(7,(unsigned long)"Integer overflow in %s")`); the arguments its `...`
takes have no parameter to meet, and a call whose arity a format string decided
is left as it is.

The printer records declarations and exact argument positions with each result,
only for a driver that asks; the batch that returns the final results applies them.
The buffered driver uses only the accepted results, after any type convergence
or worker structure renaming. Failed, omitted, and conflicting definitions
cannot supply a cast. Workers transport the records; this reconciliation never
re-decompiles a function. Address order, recursive call ordering, filtered
selections and `protoorder off` do not disable the conversion. `protoorder`
continues to control inference independently.

Except for the union field address above, structures, unions, members, other expressions, the arguments a callee's
`...` takes, and calls with a per-call prototype override (even when finalized
argument storage exists) abstain, and a local address abstains for a non-character
pointer parameter. A byte local of another signedness also
retains the existing spelling. No text search identifies a call: each recorded
position must still contain its recorded expression before its cast is added. A
position that does not (an emitter defect) leaves only that argument uncast.
The inserted text contains no newlines. A result that carries a token map
(`--tokens`) has the map follow each cast
(`decompiler/crates/kuna-console/src/inspect.rs (FuncDetail::follow_casts)`):
the cast becomes a `(`, type, `)` run, as the printer's own casts are, and the
tokens behind it on its line move right; a map that then does not rebuild the
text is withdrawn with the reason rather than left misaligned.
Structure renaming first adjusts the recorded byte columns and renames the structures the recorded parameter and argument types spell. Streamed exports, non-C output and standalone `decompile` do not
reconcile incomplete batches. The worker path still matches
serial output with `--option protoorder off` on both.

**Globals read at two types
(`decompiler/crates/kuna-console/src/kuna_globaltypes.rs`).** A project
export's batch, the one whose header declares the globals, reconciles a named
global its functions print at two scalar types just before it reconciles
calls (`project.rs (reconcile_export)`), after the calls through a synthesized
record's field lose the casts they all agree on (`calltargettype`, chapter
[05](05-types.md)). `decompile-all` and
`decompile-graph`, which print no header, drop those casts too
(`reconcile_document`) but keep each function's own spelling of its globals.
libtiff's `tiffcp` reads `compression` as `short` in one function and
`unsigned short` in another; libtiff reads `Fltsize` as a `float` in one
function and as the `unsigned int` of its bits in another, and
`_TIFFerrorHandler` as a function pointer it calls through and as the integer
it stores and compares. No one declaration is right for every reader, so the
header used to declare none, and every access failed to compile. The global is
declared once, and every access printed at another type `T` is rewritten
`(*(T *)&name)`: the same bytes, read or written at the type that access
printed, so a signed compare, a division, a `float` add or a call through the
slot computes what it did. The functions' `globals` then name the one
declaration, so `global_declarations` declares the global once.

The declaration comes from one of two rules. When each function reads the
global at one type, and those types are a pair on the exporter's allowlist, the
global is declared at the type the most functions use. The allowlist is a
subset of what C11 6.5p7 permits (a qualified version of a compatible type is
also permitted, and stays rejected): a signed or unsigned variant of one
integer type, and the character types, which may access any object. They are
`short` with `unsigned short`, `int` with `unsigned int`, `long` with `unsigned
long`, `long long` with `unsigned long long`, and `char`, `signed char` and
`unsigned char`. Every cast this rule makes is an access C defines, so it does
not rely on `-fno-strict-aliasing`.

Any other global read at two types (a pair of one width off the allowlist: a
`float` and an `unsigned int`, a `long` and a `long long`, distinct types even
where, as on LP64, they share a width (C11 6.2.5p14), a pointer and an
integer; or a function that reads the global at two types) is declared by its
bytes: `undefinedN name` for a width N of 1, 2, 4 or 8, the prelude's unsigned
integer of that width, and `undefined1 name[N]` for any other width. That
states the global's extent, the extent the header states for a global read at
one type (for a `dat_<addr>`, the width its accesses read), and no type: every
access that reads another type is cast to it, and the header's comment on the
line names the types and the width (`extern undefined4 Fltsize; /* Fltsize is
read at two types (float, unsigned int): declared by its 4 bytes, each access
cast to the type it reads; rebuilding needs -fno-strict-aliasing */`). The
last clause is the global's own. It is there when some access's type is one
C11 6.5p7 does not let access the declared bytes (neither a character type nor
a signed or unsigned variant of the declared integer; for an array, anything
but a character type), and absent otherwise, as for a function that reads
`mode` as `short` and as `unsigned short` through `undefined2`. The bodies'
own pointer casts (`*(float *)&a0[0x14]`) need the same option. Every cast is
the type the render recorded at its own token, never the function's summary,
so a function that reads the global at two types is cast at each access, as
two functions' would be; only the allowlist rule counts functions, and so only
it needs each function to read the global at one type. Two other rewrites were
weighed and not taken: a value conversion (`(T)name`) changes the bits a
`float` reader sees, and a `memcpy` through a local would need every store,
compound assignment and address-of rewritten as statements.

A type the program states for the symbol never reaches this pass: a `data`
directive locks the symbol's type, the render then prints every access at it,
with a value conversion where a use wants another type, and the functions
agree.

The accesses are found from the same records: in a render for an export the
printer records every variable token it emits, with where it begins and, for a
token it printed as a named global, the program-data address it resolved the
token to and the declaration of the type that access was emitted at
(`kuna_pointerargs::Record::names`). A `None` there is missing evidence, not
proof that the token is no global: a path that prints a global without
resolving it, such as a `PTRSUB` offset or a byte-array read, records none. The
`--jobs` wire carries the records and a worker's structure rename moves them. A
token is an access of the global only when that address is the global's own, and
each validated site must still spell the name as a whole identifier. Its cast
type is the declaration emitted at that site, never the function's summary: a
site with no emitted type declines the global, unless its function's only facts
are an agnostic placeholder and the declaration is an integer, which such a
read takes at any type of its width (an array of bytes is no integer, so a
placeholder read declines it). Every function that uses the global, whether or not
it needs casts, must have such a record; that checks the recorded tokens and
does not prove the render recorded every access. Functions that use the
global at two widths (a wide store gcc merged from adjacent fields, which the
layout below must still see), a function whose render recorded none of its
accesses, a token that spells the name but was not resolved to its address, a
site with no emitted type it may take, a site off the allowlist where that rule
declares the global or at a type no function's facts hold where the bytes do, a
site that no longer spells the name, an aggregate, an array, a
name two addresses share, or a global the header will omit (another global's
extent covers it, or a second name shares its address) leaves the global and
every function's text as before, undeclared with its comment. What the header
will omit is not decided twice: one layout (`project.rs`, `GlobalLayout`), made
once per batch from the facts the header reads, gives both the header's
omission and this pass's guard. Its extents are the header's: an agnostic
integer placeholder is dropped only where a typed integer fact shares its
address, so a placeholder alone keeps its extent and blocks a pair beyond it,
while a typed `int` at its address lets the pair through; a wide store merged
from adjacent fields is a typed fact and always counts. A function's agnostic
integer placeholder yields to the typed reads first, as in the declarations, so
a global with one typed declaration is declared by that rule and gets no casts.
The calls' recorded sites move with the rewritten text, so a cast argument that
is such a global is cast around the rewritten access.

**Casts C already performs (kuna `castimplied`).** `is_extension_cast_implied`
hides an extension only when integer arithmetic, or a comparison against an
explicit operand of the same metatype, reads it; for every other reader, and for
any extension at the top of a statement, it answers no. So upstream prints
`memchr(v10,(int)v4,n)` where `memchr` declares an `int`, `v2 = (long)v1;` into
a `long v2`, `return (unsigned long)v1;` from an `unsigned long` function, and
`(long)(int)(unsigned int)(unsigned char)c` for one byte widened to 64 bits. C
performs each of those conversions itself: an argument is converted to its
parameter's type when a prototype is in scope, the right side of `=` to the type
of the left, a returned value to the return type, and a conversion between
integer types depends only on the value converted. With the option
`castimplied` on (the default; `off` restores upstream's rendering), the printer
leaves such a cast out
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_castimplied.rs (ImpliedCasts::drops)`,
asked from `printc.rs (PrintC::implied_cast_drops)` by the `CPUI_CAST` arm and
by both extension arms). The IR keeps every CAST op; only the token is omitted,
and the operand is pushed bare, as a `signedness`-dropped cast's is (§9.3).

Only integer conversions are considered: a `CPUI_CAST` between integer types,
or an INT_SEXT/INT_ZEXT the strategy renders as a cast. Consecutive conversions
form a chain whose top is the first one read by something that is not an
integer conversion. The top fixes the type of the whole chain, so a conversion
below it goes when it keeps its operand's value: every value of the operand's
printed C type lies in the conversion's target range (`kuna_castimplied.rs
(preserves)`). The operand's C type is taken as known only where the text states
it: a declared variable (the spelling the declaration line wrote), a conversion
that still prints (its target), a conversion this rule leaves out (its own
operand's type, which it preserved), a truncation printed as a cast, a load
`*(T *)p` through a pointer printed with that cast or declared `T *`, and a
subscript `((T *)p)[k]` whose base prints with that cast (the form `castarith`
below gives a load). With `elemptr` on (05-types §5.2), whose declarations
produce subscripts of declared pointers, a subscript `p[k]` of a variable the text
declares `T *`, or of a constant printed as an array name or behind its own cast,
reads a `T` as well (`ImpliedCasts::subscript_base_type`), so the `(int)` a `?:`
arm of `a0[i]` carries is the conversion C performs. So does a subscript of a
global no symbol names that `elemptr` typed, `dat_5068[k]`: the export header
declares it at the one type the function reads and writes it at (`kuna_globalref.rs
(Plan::declared_type)`, what `extract_global_objects` writes, §9.9), and a
subscript reads that type's pointee when it is the pointer the base is read at. An
arithmetic operand is not known, because C promotes `a - b` over two
`unsigned char`s to a negative `int` where the p-code wraps; neither is a
constant or a call. Under that rule `(long)(int)(unsigned int)(unsigned char)c`
becomes `(long)(unsigned char)c`: the `unsigned char` value passes through
`unsigned int` and `int` unchanged. A sign change or a narrowing below the top
always stays, as does anything under a pointer or float conversion.

The top itself goes when it is an identity (its operand already has exactly
that C type), or when it is a value-preserving widening whose value flows
straight into one of three places C converts at. The first is an argument of a
direct call whose parameter is type-locked (a declared prototype or a measured
libc signature), spelled exactly as the cast; a trial prototype, a varargs
position, a call carrying a per-call-site prototype override (a resolved format
string closes its varargs into ordinary parameters that way), and an argument
`truncarg` narrowed on purpose are all refused (`kuna_castimplied.rs
(trusted_param)`). The second is the right side of a `lhs = e;` statement whose
left side is a local or parameter the printer declared with exactly that
spelling. The arms of `c ? a : b` do not count here: their type is the two
arms' common type, not the destination's (`castternary`, below, handles them).
The third is `return` from a function whose
printed return type is that spelling. The declarations are recorded as the
printer writes them (the header's return type and parameters, each local's
declaration line), so the comparison is on the text C will see. One more
destination counts when `castsign` is on (§9.3): the left side of `lhs = e;`
whose declaration `signedness` re-signed, when the declared type is as wide as
the cast's target (`kuna_castimplied.rs (ImpliedCasts::assigns_to)`). A
conversion to an N-bit integer depends only on the value modulo 2^N (C11
6.3.1.3 for the unsigned case; gcc and clang define the signed case the same
way), so `lhs = e;` stores the bits `lhs = (T)e;` stored whatever `e`'s C type
is. Without it, re-declaring `unsigned long v18;` as `long v18;` would bring
back the `(unsigned long)` this rule dropped from `v18 = dat_dd86c << 3;`
because the spellings used to match. An implied
COPY prints as its operand and is looked through (`kuna_castimplied.rs
(through_copies)`). `truncarg`'s argument casts and `boolbyte`'s
`(bool)(unsigned char)` are never candidates, and nothing is dropped for an
output language without implicit integer conversions (Rust). The ported
`CastStrategyC` and its pinned decision matrix are unchanged. Pinned by
`tests/stages/kuna-castimplied.xml`, and by a compiled round trip
(`kuna-cli/tests/decompile_all_cli.rs`, `an_implied_cast_round_trips_through_the_printed_c`)
whose functions print the same values with the option off and on, under gcc and
clang.

**Signed bytes where plain `char` is unsigned (kuna `signedchar`).** The core
type `char` is a signed one-byte integer, as upstream's compiler specs declare
it, so a byte the binary loads with `ldrsb`, widens with `sxtb` or compares
signed is typed `char` and prints as plain `char`. Plain `char` is unsigned under
the C ABI of AArch64 and 32-bit ARM (AAPCS), PowerPC (System V and EABI) and
RISC-V, so the C rebuilt for the binary's own platform reads a different value:
`h = (h ^ *p) * 0x100000001b3` zero-extends the byte the binary sign-extends,
and `'\0' <= (char)b` holds for every byte. The target is decided once per
function (`decompiler/crates/kuna-decomp/src/p9_emit/kuna_signedchar.rs
(plain_char_unsigned)`): the compiler spec's `<char_type signed="false"/>`,
read with its `<data_organization>` (`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(Architecture::cspec_char_unsigned)`; upstream's spelling, which Hexagon's
uses), marks any target; otherwise an
AArch64, ARM, PowerPC or RISC-V language does, unless the image is an Apple
container, the language is `AppleSilicon`, or the compiler id is `windows` or
`macosx`, where those ABIs keep plain `char` signed. With the option `signedchar`
on (the default; `off` restores upstream's spelling), C output with casts on such
a target prints each read whose value depends on a `char` value's sign as a read
of the core signed byte that is not `char` (`int1`, `signed char` under `ctypes`).
The reads are the input of INT_SEXT, whether the extension prints as a cast or is
hidden by integer promotion, either operand of INT_SLESS, INT_SLESSEQUAL, INT_SDIV
or INT_SREM, the value INT_SRIGHT shifts, and the input of FLOAT_INT2FLOAT
(`kuna_signedchar.rs (reads_signed)`), at a read-facing type that is `char`
through typedefs (`kuna_signedchar.rs (is_plain_char)`). The printer asks from
`printc.rs (PrintC::push_vn_ir)` and spells the read in one of three ways
(`printc.rs (PrintC::push_signed_char_read)`): a cast to `char` prints as a cast
to the signed byte, a constant with the top bit set as the negative value it has
(`'\x9b'` becomes `-0x65`), and anything else wrapped in a cast to the signed
byte, which replaces a truncation's own `(char)` (`(int1)*a0` for the low byte of a
word, not `(int1)(char)*a0`). A `switch` whose selector prints as plain `char`
numbers its labels as unsigned bytes there, `case 0xfc:` for `case -4:`, which
would never match (`printc.rs (PrintC::text_byte_signed)`). Declarations, equality tests, stores and byte arithmetic, which C computes
the same under either signedness, keep plain `char`, so text still reads as text.
The IR is not changed. Pinned by `tests/stages/kuna-signedchar.xml`, whose Apple
build of the same functions prints as with the option off, and by
`tests/stages/kuna-signedchar-switch.xml` for the labels and the truncation.

**Casts the conditional performs (kuna `castternary`).** `iteregion` prints an
assignment diamond as `dest = c ? a : b;`, and each arm keeps the cast the IR
put on it: a table-driven decoder reads `v2 = (s[i] != '=') ? (int)*(char *)(t +
s[i]) : 0;`. The same diamond printed as if/else has no cast, because
`castimplied` leaves the widening out of `v2 = *(char *)(t + s[i]);`. The second
and third operands of `?:` undergo the usual arithmetic conversions (C11
6.5.15p5, integer promotion first), so the conditional converts the `char` arm
to `int` by itself. Leaving one arm's cast out can change the type of the whole
conditional, though: `c ? (long)i : u` is a `long`, while `c ? i : u` is an
`unsigned int` for an `int i` and an `unsigned int u`, and a negative `i` then
reaches the destination as a large positive value. With the option
`castternary` on (the default; `off` keeps every arm cast), the printer asks,
once per conditional, which arm casts to leave out
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_castternary.rs (arm_drops)`,
from `printc.rs (PrintC::conditional_arm_drops)` in `emit_block_if_ite`); the
chosen ops are then left out wherever `printc.rs (PrintC::implied_cast_drops)`
is asked about them. An arm's cast goes when it is an integer widening that
keeps its operand's value (never a narrowing, a sign change, a conversion from
or to `bool`, an enum, a float or a pointer), when the usual arithmetic
conversions of the two arms give the cast's target type both as printed today
and with the cast left out, and when the conditional is assigned to a variable
declared with an integer type. The conditional then converts the arm to the
target itself, which is the conversion the cast spelled, and keeps its own type
and value, so the assignment stores what it stored before, whatever integer type
the destination has. A destination declared as a pointer (a merged variable
whose other pieces are addresses) keeps its casts. Each arm's C type is carried
as the set of promoted types (`int`, `unsigned int`, and the 8-byte signed and
unsigned integers) it may have (`kuna_castternary.rs (value_set)`): exactly one
for what `castimplied` knows the type of (a declared variable, a cast that
stays, a load through a pointer printed with its pointee type), every promotion
its width allows for any other expression, and for a literal the type C gives
the token the printer writes for it (`kuna_castternary.rs (literal_type)`, from
`printc.rs (PrintC::integer_constant_token)`, which shares the formatting of
`push_vn_explicit_ir`): the base, the suffix, and the first candidate type that
holds the magnitude, so `0xffffffff` is an `unsigned int` and an unsuffixed
`3000000000` a `long`. The conversions must give the target for every
combination of the two sets (`kuna_castternary.rs (common)`). When both arms
carry a cast, both go only when the conditional over the two bare operands still
has the target type, else one of them (`kuna_castternary.rs (choose)`):
`c ? (unsigned long)a0 : (unsigned long)a1` over `int a0` and `unsigned int a1`
keeps the sign-changing first cast and prints `c ? (unsigned long)a0 : a1`. Only
where `int` is 4 bytes, and only for C output. Pinned by
`tests/stages/kuna-castternary.xml` and by a compiled round trip
(`kuna-cli/tests/decompile_all_cli.rs`,
`a_conditional_arm_cast_round_trips_through_the_printed_c`) over a textbook
base64 decoder and arms of `char`, `unsigned char`, `short` and `int` against
`int`, unsigned, `long` and negative arms, built with gcc and clang at -O0 and
-O2, printing the binary's values with the option off and on.

**Widenings C performs by itself (kuna `castwiden`).** Upstream hides an
INT_SEXT/INT_ZEXT under arithmetic only when the other operand is an explicit
variable of the same metatype (or a constant no wider than `int`), so a widened
`int` beside a loaded `long` prints `((long *)a0)[1] + (long)a1`, beside a
structure field `a0->field_0x8 % (long)a1`, beside a literal `(long)i * 0xc + 7`,
and into a store through a `long` pointer `((long *)a0)[1] = (long)a1;`. With the
option `castwiden` set to `on` (`off` keeps them; `literal`, the default, is
described below), the printer leaves out a 64-bit widening where C's own
conversions give the same type and value. The IR is unchanged; the decision is
made per arithmetic op, once, and cached for the function
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_castimplied.rs (ImpliedCasts::widen_plan)`,
computed by `decompiler/crates/kuna-decomp/src/p9_emit/kuna_castwiden.rs (plan)`
and read by `printc.rs (PrintC::implied_cast_drops)`).

An operand of `+ - * / % & | ^` qualifies when it is an INT_SEXT or INT_ZEXT
printed as a cast to an 8-byte integer, or a `CPUI_CAST` to one over an operand
`castimplied` left narrower, and the extension is the one C performs on the
operand's printed type: a sign-extension of a signed type, a zero-extension of
an unsigned one (`kuna_castwiden.rs (widening)`). Its cast goes when, for every
promoted type the other operand may have as printed, the usual arithmetic
conversions give the operation the same type with and without the cast, and
that type is the cast's own or the cast keeps every value of its operand
(`kuna_castwiden.rs (fits)`): C then converts the operand to the operation's
type itself, and an integer conversion depends only on the value it converts.
The other operand's type is the set `castternary` uses, derived from the
printed text (`kuna_castwiden.rs (operand_set)`): a declared variable, a
conversion that stays, a literal's C type, a load through a pointer printed as a
declared variable, a cast, a structure field or an element of such a base
(`kuna_castwiden.rs (load_type)`), and for a nested arithmetic op the usual
conversions of its own operands after its own decision (`kuna_castwiden.rs
(expr_set)`). Anything else is unknown and keeps the cast. Of two widened
operands only the right one's cast goes, so `(long)a * (long)b` prints
`(long)a * b` and the survivor keeps the product 64-bit. An op that reads one
widened value in both slots, `(long)i * (long)i`, keeps both casts: the printer
asks about a cast per reading op, not per slot, so leaving one out would leave
out both and print a 32-bit square. A zero-extension beside a signed 8-byte
operand keeps its cast, because the bare operand would make the operation signed
(`*a0 + (unsigned long)*a1`), and so does every widening a comparison, a shift
or unary minus reads.

Leaving a cast out must not change how C groups the text. The operand prints as
upstream's hidden extension does (`printc.rs (PrintC::widen_drops)` pushes the
hidden-function token instead of the cast), which parenthesizes it whenever its
operator binds no tighter than the reader's: `((long *)a0)[1] + (long)(a1 + a2)`
prints `((long *)a0)[1] + (a1 + a2)`, never `((long *)a0)[1] + a1 + a2`, which C
would compute as two 64-bit additions. And since the printer writes `x + (y + z)`
as `x + y + z` (the same associative operator on the right takes no
parentheses), which C groups as `(x + y) + z`, the left operand of `+ * & | ^`
whose right operand is such a chain meets the chain's first leaf in C, not the
chain: its cast goes only when that leaf, as printed, would let it go
(`kuna_castwiden.rs (first_leaf_fits)`), so `(long)a + ((long)b + *p)` prints
`(long)a + b + *p` and not `a + b + *p`.

`on` also widens `castimplied`'s destinations for a widening to eight bytes
(`kuna_castimplied.rs (ImpliedCasts::converts_exactly)`,
`(ImpliedCasts::fits_dest)`; a narrower widening keeps what `castimplied`
decides): a widening that does not keep its value, `(unsigned long)i` of an `int`, goes into an
assignment, prototyped argument or return declared with exactly its spelling,
because that conversion is the one the cast spelled; a value-keeping widening
also goes into an integer of the cast's width with the other signedness, as
`memchr(a0,0x78,a1)` for an `int a1` does; and a store through a pointer printed
as a declared variable, a cast, a field or an element is such a destination
(`kuna_castwiden.rs (store_pointee)`).

With `literal`, the operand beside an integer literal qualifies too. The literal
is an 8-byte constant in the IR, but C types `8` as `int`, so today the cast is
what makes `(long)i * 8` a 64-bit product. The literal is printed with the
suffix of its width, `L` (`LL` where `long` is 4 bytes), or `UL` as the unsigned
value of its bits for an unsigned target (`printc.rs
(IntegerLiteral::suffix_as_long)`, asked through `printc.rs
(PrintC::widen_suffix)`), and the cast goes when the suffixed literal has the
cast's type and the operation keeps its type (`kuna_castwiden.rs
(literal_suffix)`): `a0 * 0xcL + 7`, `a0 / 3UL`. A negated hexadecimal literal
from 2^31 to 2^32 - 1 prints with its suffix whatever this option says
(`-0x80000000L`), so `on` leaves out the cast beside it too. Only where `int` is
4 bytes, and only for C output. Pinned by `tests/stages/kuna-castwiden.xml` (three passes) and by a
compiled round trip (`kuna-cli/tests/decompile_all_cli.rs`,
`an_implied_widening_round_trips_through_the_printed_c`) over gcc and clang
builds at -O0 and -O2, printed with each value and compiled with gcc and clang
at -O0 and -O2 (`-fwrapv`, so the 32-bit arithmetic kuna prints as `int` wraps as
the machine's does), all printing the binary's values for negative inputs,
0x80000000..0xffffffff, sums past 32 bits and squares past 2^32, including the
shared, parenthesized and regrouped shapes above.

**Narrowings C performs by itself (kuna `castnarrow`).** `castimplied` leaves
a widening out where the destination converts the value anyway, and keeps every
truncation and sign change. So a value narrowed into a destination of exactly
the narrow type kept its cast: `v1 = (unsigned int)a0;` into an
`unsigned int v1` from a `long a0`, `*a1 = (char)a0;` through a `char *a1`,
`toupper((int)a0)`, and `return (int)x;` from a function declared `int`. The
destination performs that very conversion (C11 6.5.16.1p2 for `=`, 6.5.2.2p7 for
a prototyped argument, 6.8.6.4p3 for `return`), and a conversion between
integer types depends only on the value converted and the type converted to
(6.3.1.3), so `T v = (T)e;` stores what `T v = e;` stores whatever integer type
`e` has. With the option `castnarrow` on (the default; `off` keeps every
narrowing cast), the printer leaves such a cast out
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_castnarrow.rs (drops)`, asked
from `kuna_castimplied.rs (ImpliedCasts::drops)` and so from
`printc.rs (PrintC::implied_cast_drops)`, which the `CPUI_CAST` arm and now the
cast arm of `printc.rs (PrintC::op_subpiece_ir)` consult with the op that reads
the value). The IR is unchanged. Three printed forms are candidates: a low
SUBPIECE printed as a cast, a `CPUI_CAST` between integer types, and the
`(T)name` the partial-symbol printer writes when an access reads the low piece
of a wider variable (`kuna_castnarrow.rs (drops_partial)`, from
`printc.rs (PrintC::partial_cast_drops)` in `push_partial_symbol_ir`, only when
the cast covers the bare name).

The cast goes when two things hold. First, the value lands whole in a
destination whose printed type is spelled exactly as the cast
(`kuna_castnarrow.rs (destination)`): a plain `lhs = (T)e;` statement whose left
side is a local or parameter declared with that spelling, also inside a comma
condition, but not an arm of `c ? a : b` and not the compound literal a stack
view or a byte-wise store writes (`kuna_castnarrow.rs (plain_statement)`); a
store through a pointer printed with that pointee, as `castwiden` finds it
(`kuna_castwiden.rs (store_pointee)`), but not a bitfield store or a stack-view
`__builtin_memcpy`; a direct call argument whose parameter is type-locked
(`kuna_castimplied.rs (trusted_param)`, which refuses trials, varargs
positions, per-call-site overrides and `truncarg` arguments); or `return` from a
function whose declared return type is that spelling. Implied COPYs are looked
through. Second, the target is a plain integer (not `bool`, not an enum) and the
operand prints as an integer (`kuna_castnarrow.rs (integer_operand)`): a
declared variable, including one of an unknown type the printer spells as an
integer, a cast, a load through a typed pointer, an integer expression whose
operands are all such (`kuna_castwiden.rs (operand_set)`), or a shift of one,
which has its left operand's promoted type. For a piece of a variable, the
variable must be declared with exactly its own type. A constant, a call, a
pointer or a float operand keeps the cast, since C would not convert it
implicitly or would warn. Anything else that reads the narrowed value keeps the
cast too: `v = (unsigned int)a + b` converts `a` before the addition, a
comparison and a conversion over it depend on its narrowed type, and a
destination of another spelling (`*a1 = (int)a0;` through an
`unsigned int *a1`) is left as it is. Only where `int` is 4 bytes, and only for
C output. Pinned by a compiled round trip
(`kuna-cli/tests/castnarrow_round_trip.rs`) over gcc and clang builds at -O0 and
-O2 of `castnarrow_x86_64.c`, printed with the option off and on and compiled
with gcc and clang at -O0 and -O2, each build computing what the source computes
for every input.

**Casting an output.** `coreaction_casts.rs (Funcdata::cast_output)` compares
the *token* type the operator naturally produces — `coreaction_casts.rs
(get_output_token)`: COPY/PTRADD echo the input, arithmetic takes the
promoted meet of its inputs, shifts take the shiftee (bool→int), LOAD reads
through the pointer, PTRSUB/SUBPIECE/PIECE walk composite geometry, default is
the opcode's local output type — against the declared type of the output
HighVariable. An implied output is usually just retyped in place; an explicit
one gets a CAST (or a `PTRSUB #0`, by the same struct-offset-0 test) inserted
*after* the op, splitting the output into a fresh implied unique. A type-locked
implied value that is not feeding a RETURN forces the cast even when the
lattice would allow silence — the user's declared type must stay visible.
A LOAD's token, and the type a STORE asks of its value, is the pointee of the
address; when that pointee is a synthesized structure's pointer to its own
incomplete shell (`structsynth nest`, chapter 05), both take the pointer to the
completed structure instead (`coreaction_casts.rs (resolve_self_pointer)`), the
same type the lattice gave the value, so no cast is printed between a node and
the link it was loaded from. A CALL or CALLIND whose own output type says
nothing (an unlocked callee this caller took no statement from) takes as its
token the return its callee stated to `callrettype` when the caller refused or
withdrew that statement and keeps the result as the other class, an integer
beside a pointer, or holds a float statement's result as a float or raw bytes
(`kuna_callrettype.rs (refused_token)`, chapter 04): the listing declares that
return, so the caller prints the conversion (`v1 = (long)sub_eecc(a0,v3)`)
instead of an assignment C rejects or pointer arithmetic it would scale, and
stores a float through a `float *`. (kuna `kuna_floatbits.rs`) Before any of that, a
call to a callee whose float return is the bits of its float-register input
(chapter 05), whose output the caller holds as an integer of the float's width
in another register than the callee returns in (what the call left there),
takes the float as its token (`kuna_floatbits.rs (held_bits_token)`), so the
cast it gains prints as a reinterpretation of the bits, where C would convert
the value.
An unlocked callee recovered returning more of the register than the call's
output holds (`kuna_voidret.rs (narrowed_call_result)`, chapter 04: a 64-bit
`unsigned long` whose caller compares only `eax`) gets its truncation
spelled where the expression the output is printed in uses its sign or width:
an extension, an ordering, a right shift, a division, a conversion to a float,
an equality with a variable or a negative constant, or any equality or
zero-extension after arithmetic that C would carry past the narrow value; a
zero-extension casts to the unsigned word, so `(unsigned int)z32m(a0) + 1 ==
a1` wraps the sum at 32 bits as the binary's `add $1,%eax` does.
`coreaction_casts.rs (Funcdata::cast_narrowed_call)` makes the call write the
callee's whole return, typed as the callee states it, into a fresh implied
unique, and the output a CAST of it, so `(int)z32m(a0) == a1` prints where
`a1 == z32m(a0)` compared a sign-extended `a1` with the zero-extended result
that the binary compares in 32 bits. An equality with any other constant, zero
included, is cut too, unless every value the callee returns is the zero- or
sign-extension of what the caller compares (`kuna_voidret/extension.rs`, which
follows copies, merges and the results of other callees, and has a caller
decompiled again when its callee no longer allows that): `if (!load(a0))` would test all 64 bits where the binary tests `eax`.
A call through a GOT slot has no target yet when the callees' results are looked up, so it
gets the cut in that second decompile. A caller whose C still uses too much of a result ends
with a warning.
A result assigned to a variable that the assignment converts keeps the plain
call. Over the decbench
binaries most of these are `(int)f(..) == -1` beside a callee recovered
returning 8 bytes.

**Union edges.** A value whose data-type still `needs_resolution()` (a union,
or a pointer to one) is resolved per read/write edge: `coreaction_casts.rs
(Funcdata::cast_resolve_union)` consults the per-function resolution cache and,
on a miss, runs the inference-time scorer once more (`resolve_in_flow`) — the
same last-chance the C++ takes. A resolved pointer edge materializes as a
`PTRSUB #0` carrying the chosen field; a resolved implied value is marked
`implied_field` so §9.2 renders `<def-expr>.field`. Two adjustment passes
(`cast_try_resolution_adjustment`, `cast_try_resolution_copy`) record a
compatible field choice instead of casting when one exists, so unions prefer
field syntax over cast syntax.

**Pointer arithmetic in pointer terms (kuna, `castarith`).** A pointer plus a
constant byte offset reaches this pass as a plain `INT_ADD` whenever chapter 05
could build no `PTRSUB` or `PTRADD` for it: a `void *` base has no field at the
offset and no element size, and a typed base whose element is not the access
width has neither either. The rules above price an `INT_ADD` as integer
arithmetic, so the default arm casts the pointer to `long` on the way in and
the output arm casts the sum back to a pointer on the way out, and a 4-byte
read at `+0xac` prints `*(unsigned int *)((long)a0 + 0xac)`, two casts for one
read. With `option castarith` on (the default, C output only) the driver hands
every such `INT_ADD` to `decompiler/crates/kuna-decomp/src/p9_emit/kuna_castarith.rs
(rewrite)` right after the PTRADD/PTRSUB repairs, so a sum that a repair has just
demoted is seen too, and before any input or output of the op is cast.

`kuna_castarith.rs (plan)` accepts it when one input is a non-constant whose
read-facing type is a pointer, the other is a
constant, and the sum is used as a `T *`. When a lone LOAD reads through the
sum, or a lone STORE writes through it, `T` is the value it moves, which is the
type the LOAD/STORE input cast would otherwise have recast the pointer to
(`kuna_castarith.rs (access_type)`); the sum's own pointee takes precedence when
it is the same type or an integer of the same width, so the pointer keeps the
spelling the old output had. Any other use takes the sum's own pointee, and a
`void` pointee counts in bytes (`char`) only for a value that stays inside the
function (`kuna_castarith.rs (stays_in_function)`): a call argument or return
value carries its type to the whole-program prototype votes of chapter 04, which
must not learn a `char *` the analysis never derived. `T` must be a scalar or a
pointer whose size equals its aligned size. When the offset, read as a signed
constant, is a whole number of `T`s, the op becomes `PTRADD(base, #k,
#sizeof T)` with `k` typed as a signed pointer-sized integer, so a negative
offset is a negative index.

The base is cast to `T *` by a new implied `CPUI_CAST` inserted before the op,
with two exceptions. A variable whose own type is its read-facing type and whose
printed declaration (a parameter's prototype type or a local's declared type,
`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (declared_variable_type)`,
the lookup the switch printer uses) points at `T` or at an integer of `T`'s width
is used bare (`kuna_castarith.rs (declared_as)`), so the declaration a reader
sees scales the index the same way; a float element never counts, because
converting it changes the bits. An implied CAST read only by this op is
retargeted to `T *`, the way the input machinery above retypes a cast rather
than stack a second one. An implied CAST that other ops read too is left alone,
and the new cast reads that cast's input instead, when the input is an integer
or a pointer (`kuna_castarith.rs (implied_cast_source)`): both casts only
reinterpret the same pointer-sized bits, so `*(uint1 *)(a0[1] + 10)`, whose
integer `a0[1]` the integer form converted to a pointer and straight back,
becomes `((uint1 *)a0[1])[10]` and not `((uint1 *)(unsigned long *)a0[1])[10]`.
The printer then renders the `PTRADD` like any other (§9.2, §9.5):
`((unsigned int *)a0)[0x2b]` under a dereference, and
`&((T *)p)[k]` as a value, or `(T *)p + k` with `arraynotation off`, so the one
spelling decision stays with that option.

The index of a byte-stride `PTRADD` whose base is an absolute location (a
constant address, or a `PTRSUB` off a constant such as the global spacebase;
`printc.rs (absolute_location_base)`) is an unsigned byte offset of the
pointer's width when it carries a constant that, read unsigned at that width
and added to the base address without passing the pointer width, lands inside
a known object (`printc.rs (index_offset_names_object)`). That lookup uses the
space the base points into, not the default data space: the space of the
spacebase's type for a `PTRSUB` off one, otherwise the base pointer's own
address space, and the default data space only when the type carries none
(`printc.rs (pointer_value_space)`), so a target whose default space is code
still finds an object its data space names. A register base, the
stack or frame pointer included, is a variable, so `((char *)v4)[-4]` keeps its
sign; so does a wider element, whose index counts elements, not bytes. On a two-byte-int
target `0x8040` names that address, while the same bits printed as `-0x7fc0`
name a different one once the host widens them. `op_ptradd_ir` pushes such an
index with the `ABSOLUTE_INDEX` modifier, which keeps its constants unsigned,
and casts a non-constant index to the pointer-width unsigned integer. The
modifier covers only the index's own sum (`INT_ADD`, `INT_SUB`, `INT_MULT`,
`COPY`, `CAST`): `push_vn_ir_body` clears it for any other operation inside the
index, so a nested load, call, comparison or division keeps its signed
constants (`mem[(unsigned short)(gp[-1] + 0x8040)]`, not `gp[0xffff]`).
`mem[a0 + 0x8040]` prints as `mem[(unsigned short)(a0 + 0x8040)]`, because the
machine wraps the sum and C does not. A constant index cannot wrap and keeps
its bare spelling. A constant that names no object stays a signed delta
(`p[-1]`, `myarr[i + -1]`). The cast keeps the bits the operation keeps, so no
computed value changes, and the rule has no option. Only the C printer applies
it: the Rust and Go printers still render such an index signed
(`i16::wrapping_add(a0,-0x7fc0) as usize`, `a0 + -32704`), as they did before.

The computed value is unchanged: `k * sizeof(T)` is the original offset, the
base is converted pointer to pointer with no integer in between (or, under a
shared cast, from the integer the integer form converted too), the element
is the access width, C's `sizeof` of the printed `T` is that same width, and
the printed index reads back as `k`. The `sizeof` condition is why an enum
element keeps the integer form (`kuna_castarith.rs (plan)`). kuna prints every
enum as a plain `enum`, whose size C leaves to the implementation (an `int`
under gcc and clang), while a packed enum, one compiled with `-fshort-enums`,
or a C++ `enum class : uint8_t` is 1 or 2 bytes in the binary, so
`((color *)p)[3]` would read 12 bytes past `p` instead of 3. For the same
reason the element must be a type the target's data model names at exactly its
width (`kuna_castarith.rs (c_sizeof_is_size)`): an integer of a width the model
has, a one-byte `bool`, a `float` or `double`, or a pointer of the model's
pointer size. A `long double`, whose `sizeof` is 16, 12 or 8 by target, and a
16-byte integer keep the integer form. The index condition is why a negative
index of 2^31 elements or more keeps the integer form too. C gives the literals `0x80000000` through
`0xffffffff` the type `unsigned int`, so `-0x80000000` is +2^31 and
`((long *)a0)[-0x80000000]` would index forward. The integer form's byte offset
is then at least 2^32 in magnitude for any element wider than a byte, a `long`
literal that negates correctly. A positive index keeps its value whatever type C
gives the literal. A one-byte element's offset in the unsigned range is misread
by the integer form as well; that is how the printer spells a negative constant,
and this rule leaves it as it was. The integer form stays wherever the printed C could
otherwise convert a value or cost a cast. An offset that is not a whole number of
elements (`*(unsigned int *)((long)a0 + 0x6a)`), a variable index, and an aggregate,
enum or padded element keep it. So does a sum read as an
integer (integer arithmetic on it, a store of it into an integer slot, or an
assignment to a variable declared as an integer, where the pointer form costs
more casts than the integer form), and an address several LOADs or
STOREs share, since only a lone access fixes the element. A STORE of a value
whose defining op the pass has not reached keeps it too, because that op's own
output cast may still retype the value (a float operation's result becomes
`float`) and an integer element would then convert it; it is accepted only when
the opcode fixes the kind, float arithmetic for a float element and integer
arithmetic for a non-`bool` integer one (`kuna_castarith.rs
(store_value_settled)`). Finally, a constant that names a global keeps it, and
so does an address-like constant beside an integer that was cast to a pointer:
`table[i]` compiles to the same `INT_ADD`, with the table as the constant and the
subscript as the "pointer" (`decompiler/crates/kuna-decomp/src/p5_types/kuna_ptrfromuse.rs
(constant_may_be_global_base)`). A record base keeps `p->field` wherever the
offset lands on a field, because chapter 05 already made that access a `PTRSUB`.
An offset where the record has no field is still an `INT_ADD` here and is
converted like any other: a read past the record's extent
(`((unsigned int *)teb)[0x410]`, `0x1040` bytes into a TEB32 that ends before
it) or inside a field (`((int *)&a0->field_0x10)[1]`, the upper half of an
8-byte field). Upstream Ghidra prints the integer round trip. Pinned by
`tests/stages/kuna-castarith.xml` and by the compiled round trip
`a_pointer_plus_whole_elements_round_trips_through_the_printed_c` in
`decompiler/crates/kuna-cli/tests/decompile_all_cli.rs`.

A pointer-to-integer conversion whose pointer is formed from a named object
in a space other than the default data space, or in a word-addressed space,
prints the machine value rather than converting the host pointer the object
reference spells. The cast is `(T)(((char *)p - (char *)base) + base_addr)` in
a byte-addressed space and `(T)((((char *)p - (char *)base) / ws) + base_addr)`
in a space with word size `ws`, where `base` is the single object of that space
the function takes the address of and `base_addr` is its start address in the
space's own units. C's pointer difference is the host byte distance, so a
word-addressed space divides it by the word size before adding the object's
address; the result does not depend on where the host placed the object. The pointer must be formed from
that object as a host pointer: every value it can hold reaches the object's
`PTRSUB` through copies, phis, `PTRADD` and casts between pointer types
(`kuna_ptrcastext.rs (derives_from)`), so an unrelated pointer such as an
argument is never measured from it. A pointer rebuilt from an integer, such as
`(void *)((short)Z + 2)`, already holds the machine value the integer step
computed, so its own cast stays `(T)p`. A pointer that is not formed from such an
object, or a space that is byte-addressed and the default data space, keeps the
existing `(T)p`. The gate is `printc.rs (push_ptr_machine_int_cast)`, with the
object recovered by `kuna_ptrcastext.rs (machine_base)`.

The rewrite only removes ops: the integer form's two casts become one or none.
That can move one structuring decision. The tail
duplication passes of chapter 08 (`gotoreduce`, `crossjumprevert`)
run after this pass and bound the tail they copy by its op count, `CAST`s
included, so a tail that was just over the bound can fit after the rewrite, and
a `goto` to it becomes a duplicated `return` marked `// return-dupe`. The
duplicate computes what the goto reached. It is rare: when this shipped, 4 of
75,296 functions over 201 binaries changed their control flow, all of them this
way and all through `gotoreduce`'s return-tail-with-a-call pass, and with
`option gotoreduce return` both arms printed the same `goto`s.

The JSON surface loses a little provenance: a subscript is a surround token and
carries no op, as for every native subscript, so an instruction whose only
printed ops were the add and the access through it maps to no line in
`line_mappings` and drops out of its variable's `addresses`.

Where an address counts words, so do the offset and the element: `v + 0xf` is
element 0xf of a two-byte `T`, and a four-byte one needs an even offset. A `T`
narrower than a word has no address of its own and keeps the integer form. The rule
covers only the address of a lone LOAD or STORE in the default data space
(`kuna_castarith.rs (data_unit)`), so other spaces of a processor, such as the EXT
and IO of Carmel, print as before, and so does a sum used as a value. The base may
also be a signed integer here, `((unsigned int *)v)[0xf]`
(`kuna_castarith.rs (integer_base)`). An address can pass the largest `int`, so the
integer form costs a second cast, `*(unsigned int *)((unsigned int)v + 0xf)`, while
pointer arithmetic has no such limit. An unsigned base costs one cast either way
and is left alone. Two languages have word-addressed data: Carmel (DATA) and the
CP1600. AVR8 and the PICs count words only in program memory, and NDS32 only in its
control registers. `tests/stages/kuna-castarith-words.xml` pins the CP1600.

**A variable index and a byte-pointer difference (kuna, `castindex`).** The
same `INT_ADD` reaches this pass when the addend is a variable, and an `INT_SUB`
of two pointers reaches it as integer arithmetic too: the default input arm
converts both operands to the signed integer of their width. An array walk
through a `void *` base prints `*(long *)((long)v7 + v19 * 8)` and the length of
a `char *` span prints `(long)v24 - (long)v14`. With `option castindex` on (the
default, C output only), the driver hands each `INT_ADD` that `castarith` left
alone to `decompiler/crates/kuna-decomp/src/p9_emit/kuna_castarith.rs
(rewrite_index)`, and asks `kuna_castarith.rs (pointer_difference)` about each
`INT_SUB`; the two options act on disjoint ops (a constant addend or a
variable one), so either can be flipped alone.

`kuna_castarith.rs (plan_index)` accepts an `INT_ADD` of exactly one
pointer-typed operand and one non-constant, and chooses the element `T` exactly
as `castarith` does (`kuna_castarith.rs (element)`), with every refusal that
choice makes. The addend is taken apart by `kuna_castarith.rs (scaled_index)`:
when it is an implied `x * S` or `x << s` that only this add reads and `S` is
`sizeof(T)`, the op becomes `PTRADD(base, x, #S)` and the scaling op is
destroyed; when `T` is one byte, the addend itself is the index, whatever it
computes. Any other scale keeps the integer form (a 16-byte record read at 8
bytes, `p + i * 16 + 8`, has no element that divides it, and a record is not
invented here). The scaling op must already have been cast, and the index must
be an integer of the pointer's width that is not an enum and not a cast the
pass inserted (`kuna_castarith.rs (integer_index)`). An implied `SEXT`/`ZEXT`
as the index prints bare under the `PTRADD` (`is_extension_cast_implied` has
always treated a `PTRADD` reader so), which is C's own conversion of the
subscript: the extension-input rule above has already cast the input to the
signedness the extension needs, so `p[i]` of an `int` sign-extends and of an
`unsigned int` zero-extends, as the binary does. A sum that is itself another
pointer's subscript is an integer and keeps the form
(`kuna_castarith.rs (subscripts_another)`). The base is chosen by `castarith`'s
rules.

The rewrite happens only where it saves a cast, counted part by part against
the integer form: the index's extension (`kuna_castarith.rs (extension_saved)`),
the base (`kuna_castarith.rs (base_saved)`: a base declared as a `T *` saves its
`(long)`, a cast base costs what `(long)` cost, and a base that is an integer
the pass already cast to a pointer cost the integer form nothing), and the sum
(`kuna_castarith.rs (sum_saved)`): a lone LOAD or STORE through it always saves
the conversion back to a pointer, while a value is counted only when every
reader takes it with no cast of its own. That question is the pass's own
input-cast rule for a sum that keeps its type, and `castStandard`'s `void *`
rule for a `void *` stepped in bytes. So `(unsigned long *)((long)v4 + v1)`
copied into an `unsigned long *` keeps its form, where the subscript would only
trade one cast for another.

`kuna_castarith.rs (pointer_difference)` accepts an `INT_SUB` whose operands
are both pointers to the same one-byte integer type (after typedefs), neither a
constant, and whose result is an integer of the pointer's width. The pass then
leaves both operands uncast, and casts the result against the signed integer of
that width, which is the token the two `(long)` operands produced and the type
`ptrdiff_t` that C gives `p - q`, so the result's own cast (`(unsigned
long)(v8 - v18)` where it is compared unsigned) is decided exactly as before.
C's `p - q` of two `char *` is their byte difference, the value the integer
form computes. Wider pointees keep the form, because their element difference
is not the byte difference (`((long)v28 - (long)v30) >> 3` stays); so do two
different byte types and `void *`, which C does not subtract. An operand the
pass already cast is counted as `castInput` would have spent it
(`kuna_castarith.rs (operand_saved)`), and the difference keeps the integer
form unless the two operands together save a cast. Every printed value is
unchanged: the index is the element count the integer form scaled, C scales it
by the same `sizeof`, and the difference and its type are C's own. Upstream
Ghidra prints the integer round trips. Pinned by `tests/stages/kuna-castindex.xml`
and by the compiled round trip
`a_variable_index_and_a_byte_pointer_difference_round_trip_through_the_printed_c`
in `decompiler/crates/kuna-cli/tests/decompile_all_cli.rs`; `castindex off`
prints byte-for-byte what the build without it prints.

**Repairs and failure mode.** Late type propagation can invalidate the pointer
model a PTRADD/PTRSUB was built on; the driver demotes them back to raw
arithmetic (`cast_fixup_ptradd` undoes the scaling; `cast_fixup_ptrsub`
becomes COPY or INT_ADD) rather than print a field access into the wrong type.
The fit test for a PTRSUB off a spacebase
(`decompiler/crates/kuna-decomp/src/p6_variables/funcdata_spacebase.rs
(Funcdata::is_ptrsub_matching_scope)`, shared with `RulePtrsubUndo`) looks the
offset up in the scope the spacebase selects, as upstream `TypeSpacebase::getSubType`
does: the global symbol table for a global reference, the function's frame map
for the stack. A reference into a mapped global therefore keeps its symbol and
field (`mapped_samples[i & 3].imag`, `&g_recs[0x30]`) instead of falling back
to the absolute address, which recompiled C would read from the wrong place.
The upstream LOAD/STORE pointer diagnostics (`checkPointerIssues`) are
warnings-only in C++, and in kuna the hook `coreaction_casts.rs
(Funcdata::cast_check_pointer_issues)` is a faithful no-op — a missing
diagnostic comment, never a changed expression. Apart from the narrowed
call arguments above, including the open 32-to-64-bit case, when the cast
strategy loses the failure is cosmetic: a spurious `(int4)` token or a missing
one —
the computation is unchanged, and the upstream console knob
`option nocastprinting` suppresses every cast token at print time without
touching the inserted ops.

Indirect ABI parameters retain their source value type in C
(`kuna_indirectargs.rs`, always on). A parameter marked as indirect storage — one the
locked prototype declares by value but a cspec `convert_to_ptr` or `pointermax`
rule passes through a hidden pointer — represents a value carried by a
pointer, unlike an ordinary pointer parameter. Direct and indirect calls render
a dereferenced argument, using the existing member/array notation when
possible, so `&v` collapses to `v`. Function pointer declarators and callee
parameters use the pointee value type. In the callee, the ABI input pointer
stands for the address of that C parameter: a bare read prints `&v`, while a
field access, load or store through it prints the value itself (`v.f`, `v`)
rather than `(&v)->f`. If that input belongs to a mutable pointer variable, a
distinct pointer local is initialized to the parameter address and subsequent
pointer updates use it. This changes no register, stack, copy-extent, or
memory-effect recovery. Rendering follows the locked source prototype:
required by-value storage is a callee-owned copy. A caller that deliberately
passes aliased storage is still shown passing a copy, so callee writes through
that ABI pointer are not reflected in the caller's C. Ordinary pointer
parameters retain aliasing. Array parameter types keep their ABI pointer view;
C adjusts array parameters to pointers, so they do not denote by-value objects.
Upstream Ghidra prints the ABI pointer everywhere (parameter `T *v`, argument
`&local`, function pointer `(T *)`).

## 9.2 PrintC

**Three layers.** The C back-end is a stack of three components in this
folder: the token emitter `decompiler/crates/kuna-decomp/src/p9_emit/printc.rs
(PrintC)` (the `c-language` capability, the registered default), the RPN
expression driver it embeds (the `PrintLanguage` machinery — its pure data
model and decision function live in
`decompiler/crates/kuna-decomp/src/p9_emit/printlanguage.rs`, the driving
methods in `printc.rs`), and the low-level emitters in
`decompiler/crates/kuna-decomp/src/p9_emit/prettyprint.rs`: a line-breaking
`EmitPrettyPrint` wrapping either the plain-text `EmitNoMarkup` (the
byte-exact datatest path) or the XML `EmitMarkup` (the Ghidra-client path).
The whole-document entry is `printc.rs (PrintC::doc_function_full)`, driven by
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs` after analysis
completes.

**A render that panics.** The architecture owns the printer, and a render needs
the printer mutably while it reads the rest of the architecture, so every render
runs inside `decompiler/crates/kuna-decomp/src/infra/architecture.rs
(Architecture::with_print)`, which lends the printer out and moves it back. It
moves back on every exit, a panic included: the printer is first cleared of the
partial document by `printc.rs (PrintC::clear)` (the emitter's indent and paren
levels and pending brace, the RPN stacks, the pushed mods and scopes, the scoped
`Funcdata` pointer, unflushed end-of-line warnings, the declared locals and
pointer-argument record, and a markup back-end, which returns to plain text),
keeping every option; its printing modifiers go back to the ones in force when
the render began; then the panic resumes. Upstream `docFunction` catches, calls
`clear()` and rethrows the same way, but its `clear()` takes the modifiers from
the bottom of the pushed stack, which misses a modifier saved and set without a
push: a panic while a load's pointer prints under `print_load_value` would
leave it on, and every later function would drop the `&` from its array
element addresses. A batch that contains a
render panic as that one function's error record
(`decompiler/crates/kuna-console/src/project.rs (decompile_pulled)`, serial or
inside a `--jobs` worker) therefore renders every later function with the
printer settings the run configured (`indentincrement`, `arraynotation`,
`truthycond`, ...), not a default printer's. The test-only
`KUNA_RENDER_FAULT=<addr>` (`decompiler/crates/kuna-decomp/src/p9_emit/kuna_renderfault.rs`)
panics the render of the function at that entry just after its opening brace.

A HighVariable linked to a local Symbol is classified for declaration emission
by that Symbol's category. A linked parameter whose name belongs to the
prototype is emitted only in the signature. A later register local may have
the same storage while carrying a different Symbol, so storage containment
cannot override an existing link. Otherwise the input can be declared again
under a suffixed local name and its entry checks read an uninitialized object.
HighVariables without a recorded link retain the storage-based fallback.

**The document walk.** `printc.rs (PrintC::emit_function_document)` emits, in
order: the function's header warning comments (§9.4), the prototype (return
type from the recovered proto, else `void`; parameters with their declared or
default names; `, ...` for varargs), the open brace, one declaration line per
named local (§9.3), and then the body — a recursive walk of the structured
block tree S8 produced, `printc.rs (PrintC::emit_block_graph)` dispatching each
node by block type: basic/copy blocks emit their statement list; condition
nodes glue two clauses with `&&`/`||` inside parens; if-nodes print
`if (cond)` with a *pending-brace* mechanism so an else-clause consisting of a
single if collapses to `else if` — unless a goto label or comment forces the
brace; while-do nodes render `while (cond)`, or a `for (init; cond; iter)`
header when the loop carries the recovered initialize/iterate statements
(`printc.rs (PrintC::emit_for_loop)`); do-while and infinite loops, switches
with their case labels (`printc.rs (PrintC::emit_block_switch)`), goto blocks,
and — when the S8 `iteregion` pass marked an assignment diamond — the ternary
render `dest = cond ? a : b` (`printc.rs (PrintC::emit_block_if_ite)`), or —
when the S8 `iteboolean` pass marked a short-circuit `0`/`1` select — the
boolean-assignment render `dest = ( cond );` / `dest = !( cond );`
(`printc.rs (PrintC::emit_block_if_bool)`; checked first, so the more specific
form wins when both marks are present). Both re-derive their S8 match from the
addl-flag on the condition's `CBRANCH` and emit the condition through the same
`ONLY_BRANCH` renderer the `if (...)` header uses, so the condition's
parenthesization, short-circuiting and any comma-expression side effects are
identical to the `if` form they replace.

An `if` or loop prints its condition block twice: its statements first, then,
under `ONLY_BRANCH` (or `COMMA_SEPARATE` inside `while (...)` and `for (...)`),
only the branch that ends it. A switch, an `if`, a loop or a goto has no such
branch and prints its whole statement again, so `printc.rs (PrintC::emit_block)`
refuses one in that position (the `renders_branch` test of §8.2): it prints
`/* WARNING: structuring placed a statement where a condition belongs */` where
the condition belongs and records the warning, instead of the statement. The
structurers never hand the printer such a tree (§8.2); this keeps a future
structuring error from printing the statement a second time without notice.

The `infloopstyle while|do` option controls unconditional C loop spelling.
By default an infinite-loop node emits `while (true) { ... }`; `do` restores
`do { ... } while (true);`. A constant true condition has no side effects,
so both spellings execute the same body and preserve `break`, `continue`,
returns, and loop-head labels. Conditional do-while nodes retain their bottom
test, and Rust output retains `loop { ... }`. The option parser lives in
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_infloopstyle.rs`.

Every non-default switch arm emits its recovered numeric label even when the
arm has no p-code op available as a token-markup anchor. Such labels use the
same switch-width, signedness, and integer-format rules as op-backed labels,
but are emitted as plain syntax with no fabricated `opref`; `default:` remains
an unvalued label.

Native jump-table labels use the signedness of the emitted selector's integer
type, falling back to the BRANCHIND input's read-facing type for an expression.
Label values are masked to the BRANCHIND input width, discarding bits retained
from a widened normalization intermediate. Thus a signed two-byte selector
with a recovered label `0xfff3` emits `case -0xd:`, while an unsigned selector
keeps `case 0xfff3:`. This applies to byte and wider integer selectors too:
positive high-bit labels cannot match a signed byte or short after C integer
promotion. Synthetic lowered switches retain their recorded label signedness
and the existing `loweredswitchexact` selector-type and cast reconciliation.
The Rust back-end's `match` arms take their value, width and signedness from
the same decision (`printc.rs (switch_case_label)`), so a `match` on an `i16`
selector emits `-0xd =>` where it once printed `0xfff3 =>`, a pattern rustc
rejects as out of range for `i16`, and a sign-extended `i16` selector no
longer carries the widened `0xfffffff3`.

**(kuna) Dynamic ARM LSL in C — `option armshiftguard`.** ARM register-controlled
`LSL` uses the low eight bits of its count, so counts 32 through 255 must
produce zero for a 32-bit value. C makes a shift by 32 or more undefined. The
selector and repeatability proof live in
`p9_emit/kuna_armregistershift.rs (plan_arm_register_lsl)`; the C printer emits
the plan as a guarded conditional. It preserves the lifted count expression,
compares its unsigned same-width cast with the shifted value's bit width, and
casts the shiftee to unsigned so a valid 31-bit shift is defined. When the
original result type is signed, the true arm is cast back to the signed width
and the false arm is signed zero, preserving consumers such as signed compare
and arithmetic right shift. The expression is not changed to `count & 31`: with
the existing ARM low-byte mask, count 256 still shifts by zero and count 288
still produces zero. When this guard applies, the C in-place compound-assignment
shortcut is declined so the guarded expression stays on the right-hand side of
an ordinary assignment. The rewrite applies only to the C back-end, ARM targets,
and non-constant 32-bit LSLs whose input expressions can be emitted twice
without repeating effects. Volatile values are rejected even when unwritten
because they can print as direct reads. Implied values are accepted only when
their definitions recursively use the listed pure operations; an explicit
written value can be reused by name after its defining statement has materialized
it, including a call or load result. Other architectures, constant shifts, and
non-repeatable ARM inputs keep their existing output. Under `regnarrow` (chapter
[03](03-ssa-and-simplification.md)) a count that is the implied zero extension of
an unsigned narrow value prints as that value, since the guard already casts it
and the shift reads it the same (`(unsigned int)v4 < 32u ? (unsigned int)1 << v4 :
0u` where a narrowed counter printed `(unsigned int)(unsigned int)v4`;
`unsigned_extension_source`).

Which shifts carry the guard is option `armshiftguard`
(`p9_emit/kuna_armshiftguard.rs (guard_needed)`). The guard is a `?:` that no
source writes, so it costs a branch in the printed control flow of every
firmware bit operation such as `1 << (pin & 0x1f)`. The planner first asks
whether the count can reach 32 at all: its non-zero mask, the set of bits it
may hold, is the engine's stored mask (chapter
[03](03-ssa-and-simplification.md), `ActionNonzeroMask`) intersected with the
mask re-derived over its definition at print time
(`kuna_boolbyte::value_mask`), so a Varnode created after the last mask pass is
still bounded by its definition. A mask below 32 (`count_below_width`) proves
every value of the count lies in 0..31, and the shift then takes the ordinary
binary-operator path, printing `x << n` like any other shift. This covers a
count masked with `& 0x1f` or narrower, a field extracted by shift and mask
(`(c & 0xfff) >> 8`), a remainder by 32 or less, a narrow zero-extended
value, a left-shifted small field (`(c & 7) << 2`), a sum of disjoint or small
masks, and a variable whose every reaching definition is one of these. Under
`needed` that proof is the whole rule, and a count the mask cannot bound keeps
its guard, including a loop counter whose bound is only a branch.

Under the default `wide` an unbounded count also prints the plain shift
`x << (n & 0xff)` unless it belongs to a lowered double-word shift
(`p9_emit/kuna_armshiftwide.rs (double_word_count)`). Where the program wrote
a 32-bit shift by a variable, the plain shift is undefined for exactly the
counts the source's own shift was, so the guard adds a branch without adding
a defined value. A 64-bit shift is different: 32-bit ARM has none, so gcc and
clang inline one and libgcc's `__aeabi_llsl`, `__aeabi_llsr` and
`__aeabi_lasr` implement one by shifting each word by the program's count `n`
and by the complements `n - 32` and `32 - n` and ORing the pieces (gcc's left
shift is `hi << n | lo << (n - 32) | lo >> (32 - n)` and `lo << n`). For half
of all counts each complement is out of range, and `hi << n` and `lo << n`
reach 32 whenever `n` does; the sequence computes the 64-bit result only
because the machine yields 0 there. A register `ROR` lifts the same way, as
`x >> s | x << (32 - s)`, with `32 - s` reaching 32 at a rotation by zero.
`double_word_count` recognizes these counts by the complement itself. Each
count's low byte is written as `coef * atom + add` modulo 256 (`affine_count`)
by looking through copies, casts, zero and sign extensions, a low subpiece,
an AND whose mask keeps the low byte, a constant sum or difference, negation,
bitwise NOT, multiplication by a constant and a left shift by a constant
below 8. The count is followed from its atom forward through the same steps,
and through MULTIEQUALs in both directions, to every register shift (left or
right) whose count is connected to it; a shift by a phi also counts as a
shift by each phi input on that input's edge, so complements computed before
a join (a label entered from two paths) or carried out of a loop whose first
iteration was peeled into constants still meet. The count keeps its guard
when some atom of that connected set is shifted by two counts with opposite
coefficients whose constants sum to a multiple of 32: `n` and `32 - n`,
`n - 32` and `32 - n`, `n - 0x21` and `0x21 - n` where a program's
`1ULL << (n - 1)` folded its `- 1` into both complements, or `i * 4 - 0x20`
and `i * -4 + 0x20` for a scaled count. Every left shift connected to such a
pair keeps its guard, `n` itself included. A source shift by `n - 32` beside a
shift by `n` (`flag << (shift - 32)` under `if (shift > 31)`) has no
opposite-sign partner and prints unguarded. A walk that exceeds its budget
keeps the guard. The recognition cannot see a 64-bit left shift whose high
word is dead or whose low word is known zero, which leaves one word shift by
`n` and nothing else, nor hand-written assembly that relies on the machine's
0: both look like a 32-bit shift by a variable and print unguarded.

`always` restores the guard on every qualifying shift; `never` drops it
everywhere, the lowered 64-bit shift included, where the printed C no longer
computes the binary's value. The register-count right shifts (`LSR`/`ASR` by
register, `INT_RIGHT`/`INT_SRIGHT` of the same `n & 0xff`) are not guarded
under any value, so the right shifts of a lowered 64-bit shift (`lo >> n`,
`hi >> (n - 32)`, `lo >> (32 - n)`) already print as undefined C for the
counts the machine maps to 0. The 12-byte reproduction and emitted-form
checks are in `tests/stages/kuna-arm-register-shift.xml` (unbounded counts:
the default prints them plain, a `needed` pass keeps them guarded); signed
comparison and ASR consumers are in
`tests/stages/kuna-arm-register-shift-signed.xml`; the four values on clang
Thumb code (a masked count, a four-bit field, an unbounded count, and clang's
inline 64-bit left and right shifts) are in
`tests/stages/kuna-armshiftguard.xml`.

**(kuna) Fixed ARM LSL with a signed operand in C.** A constant-count 32-bit
`INT_LEFT` still computes the low 32 bits when its declared operand is signed.
C11 instead makes a negative signed shiftee or signed overflow undefined,
including when the function converts the result to unsigned on return.
`p9_emit/kuna_armconstantshift.rs (plan_arm_constant_lsl)` selects ARM shifts
with a constant count below 32, equal four-byte input/output widths, and a
signed integer or signed enum shiftee. A register count whose non-zero mask
proves it below 32 (`kuna_armshiftguard::count_below_width`, the proof
`armshiftguard needed` uses to drop the range guard) counts as an in-range
fixed count, so a shift that loses its guard keeps the unsigned conversion when
this option is on. The C printer casts that operand to
`uint4` before the shift, preserving locked declarations. If the output type
is signed, it casts the whole unsigned shift back to `int4` to preserve signed
comparisons and arithmetic right shifts. That signed conversion and negative
arithmetic right shift retain C11's implementation-defined semantics, as in
the register-count renderer; GCC and Clang implement the ARM interpretation.
Each operand prints once, so a call result or volatile load needs no
repeatability restriction. Signed compound assignment is declined so this
conversion remains on the assignment's right-hand side. Unsigned shiftees,
other widths, out-of-range constants, other architectures and other output
languages retain their existing rendering. Count zero is ordinarily removed
before emission. The repair runs only under option `armconstshift` (default
off, and kept out of the `aggressive` preset): firmware tests nearly every
register flag with a sign-bit shift such as `x << 0x18 < 0`, and the defined
form `(int)((unsigned int)x << 0x18) < 0` adds a cast pair to each one, so the
shipped default keeps the shorter spelling. `tests/stages/kuna-arm-constant-shift.xml`
pins the unconverted default pass and the casts and signed consumers with the
option on; `kuna-cli/tests/arm_constant_shift.rs` compiles the unchanged bodies
as C11 at `-O0` and `-O2`, with and without UBSan, and compares counts 0, 1, 2,
3 and 31 against an independent unsigned 64-bit model truncated to 32 bits.
The runtime checks cover both return signs, ASR, signed comparisons, a stored
result, a repeated shift in a loop, a signed call result, a volatile load and
variable-count controls.

A whole four-byte signed mapped symbol printed by an implied volatile-read
annotation also qualifies, even when the userop output metadata is unsigned.
The planner follows only the `NO_OPERATOR` annotation form and requires an
exact whole-symbol type match; it preserves the single volatile read. Runtime
signed-comparison probes pass the shifted result to a typed comparison helper
so the comparison cannot canonicalize the shift into signed multiplication.
Defining signed multiplication on overflow is outside this repair.

**(kuna) Fixed 64-bit shifts in C — `option armconstshift all`.** The value
`all` extends the ARM repair above to every architecture's fixed 64-bit left
shift whose count is below 64 and whose operand prints as signed, including an
implied sign extension of a narrower value. It computes through an unsigned
64-bit C cast that keeps the complete input, extension included, and converts a
signed output back after shifting so signed readers retain their
interpretation: `(long)((unsigned long)(long)x << 0x1f)`.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_constantshift.rs (plan_fixed64_lsl)`
plans it and shares ARM's fixed-shift emitter, so each operand appears once and
the IR and other readers are unchanged. The planner asks the printer for the
operand's declared local type, since the printed signedness decides whether C
shifts a signed value; the printer indexes its declared locals for that lookup.
When the known bits prove the signed result nonnegative and representable, the
compact form stays. Dynamic and out-of-range counts, other widths, unsigned
operands and other output languages keep their rendering, and `on` remains the
ARM-only repair. Like `on`, `all` is off by default: it adds a cast pair to every
scaled 64-bit index and sign-bit test. `tests/stages/kuna-wide-shifts.xml` pins the
default spelling and the converted one on x86-64, AArch64, PowerPC64 and MIPS64
objects from `tests/fixtures/wide-integer-emission/`; `kuna-cli/tests/wide_shift_emission.rs`
executes the emitted C at O0/O2 under UBSan over signed boundary bit patterns.

**(kuna) Variable shifts of small 64-bit constants in C.** Constant folding
can leave a literal of at most 32 bits as the shiftee of a 64-bit logical
shift by a variable count, and C shifts the literal at its own type: a signed
`long` overflows at large left counts (`1L << 63` is undefined), and a literal
without the 64-bit suffix, such as an enumerator, is shifted at 32 bits.
`p9_emit/kuna_constantshift.rs (plan_wide_literal)` converts the literal to
the unsigned 64-bit type before the shift and restores the declared result's
signedness if needed. It leaves the shifts C already computes for every count
as they are: a right shift of a suffixed literal, which is nonnegative, an
unsigned suffixed literal, and a signed one that the count's known bits cannot
carry past bit 62 (`1L << (n & 0x1f)`). An integer literal is converted by
its suffix, `1UL << n` (`1ULL` where `long` is 4 bytes), as `castwiden
literal` spells a widened literal; any other shiftee keeps the cast. Widening
only the result cannot repair the shift.

**(kuna) Wrapping widened additions — `option wrapadd`.** A four-byte addition
whose result a wider sign extension observes, such as MIPS `addiu` or RISC-V
`addw` feeding a 64-bit register, wraps at 32 bits on the machine. Printed as
`(long)(a + 1)` over signed operands, the C addition overflows an `int` instead,
which is undefined: UBSan reports it and a compiler may compute the sum at 64
bits. With the option on,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_widenedadd.rs (plan)` finds such
an `INT_ADD`: a four-byte output, operands that print as signed four-byte
integers (or one of them a four-byte literal), and a bounded COPY/CAST reader
chain into a wider `INT_SEXT` whose value reaches a return, a store or a
comparison. The printer then adds the left operand's unsigned conversion and
restores a signed result: `(int)((unsigned int)a + 1)`. Each operand prints once
and the IR is unchanged. The conversion is the addition's own spelling, so a sum
printed inline at several readers is converted at each of them, and a compound
`x += 1` prints as `x = (int)((unsigned int)x + 1)`. Address-only uses and
library lengths keep their pointer and domain handling, and a U-suffixed literal
already makes the addition wrap. Only the top-level addition is repaired: an
operand keeps its own spelling, so in `(int)((unsigned int)(a + b) + c)` the
inner `a + b` can still overflow. A subtraction of two values (`INT_SUB`), a
product, and a sum that reaches its sign extension through a phi or is only
zero-extended keep their signed form. The option is off by default because the
casts land on every widened int sum, loop counters included: over 441 x86-64,
AArch64, ARM, PowerPC64, MIPS64 and RISC-V 64 binaries it adds about 1.3 casts
per 1,000 output lines (5.7 on MIPS64, 4.2 on RISC-V 64, under 0.3 elsewhere).
`tests/stages/kuna-wrapadd.xml` pins both spellings on x86-64, AArch64,
PowerPC64 and MIPS64 objects from `tests/fixtures/wide-integer-emission/`, and
`kuna-cli/tests/wrap_add_emission.rs` executes the `on` output at O0/O2 under
UBSan at `INT32_MAX` and `UINT32_MAX`.

**Every label labels a statement.** Label placement in the printed C is valid
C99/C11/C17 and does not rely on C23. In those dialects a label is part of a
labeled statement, so `case 2:`, `default:` or `label_10ad:` directly before a
closing brace is a syntax error ("label at end of compound statement"). The shape arises whenever the labeled code prints nothing: a switch
arm whose jump-table entry is a branch-only block that leaves the switch, a
`default:` that is also a goto target at the end of the switch, or a goto target
that is only the jump back to a loop head or the join before a closing brace.
The emitter keeps a record of whether a label was the last thing printed
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_labelstmt.rs`, held on the emitter
state so both the plain-text and the markup leaf see it): the case, default and
goto label writers set it, and starting a statement or opening a brace clears
it, while a comment does not. The last arm of a switch that still ends on a
label gets `break;` (`printc.rs (PrintC::emit_block_switch_c)`), which leaves the
switch exactly as falling off its end does. Any other closing brace reached
with the record set, including a loop body's and the function's own, first
prints the null statement `;` on its own line. A label followed by another
label, a statement, or a nested block is untouched, so output that was already
valid does not change. The Rust back-end (§9.6) needs no counterpart: it prints
labels as comments and an empty arm as `N => { }`. The ARM and x86-64 shapes are
pinned by `tests/stages/kuna-labelstmt-arm.xml` and
`tests/stages/kuna-labelstmt-x64.xml`, and the kuna-cli round trip
`emitted_label_statements.rs` compiles the printed functions with
`-std=c11 -pedantic-errors` and checks that they behave like their source.

**Pending-brace ownership.** The `else if` collapse is a *lazy* brace. An
if-node that is itself the else-clause of its parent registers a brace with the
emitter (`printc.rs (PrintC::emit_block_if)`); the brace opens only if
something forces a line break before that clause prints its own `if (` header —
a statement in the clause's condition block, a goto label, or a comment. If
nothing does, the frame cancels its own registration and the header prints on
the `else` line, giving `else if`. The cancel decision belongs to the
*registering frame*, not to whoever happens to be printing when the emitter's
shared slot is non-empty: a clause's condition block can itself lead with a
whole nested if-statement (S8 folds a run of sibling guards into one `BlockIf`
whose condition component is a `BlockList` of the earlier guards), and that
nested frame must let the ancestor's brace fire instead of consuming it. This
mirrors upstream's pointer-identity test (`emit->hasPendingPrint(&pendingBrace)`
against the frame's own object) and is not cosmetic: a nested frame that
cancels the ancestor's brace renders *itself* as the `else if` and leaves the
real clause's `if` header on a fresh line at the parent's indent, so that
clause's body executes on the then-path too. It is reachable whenever a
statement-carrying clause lands in the else slot — in practice after a
§8.1 `branchflip` arm swap. A debug-build assertion in
`printc.rs (PrintC::emit_block_if)` requires every registered brace to be
resolved by its own frame, either fired or self-cancelled; the shape is pinned
end-to-end by `tests/stages/ghdec-branchflip-armswap.xml`.

**The declined-structure shell.** If the structured tree is *absent* (S8
produced no `sblocks`), the printer does not emit a flat op listing: it keeps
the brace-matched prototype shell and plants a single comment in the body
(`printc.rs (PrintC::emit_function_document)`). The failure mode is
deliberately loud and syntactically valid, so batch consumers (`kuna
decompile-all --json`) get a parseable function with an explicit tombstone
rather than pseudo-C garbage. The comment distinguishes the two ways a
function can arrive here, because they call for different investigations: when
the drive recorded *why* the pipeline aborted for this function
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::set_kuna_pipeline_failure)` — chapter [00](00-overview.md) §0.2), the tombstone is
`/* WARNING: decompilation failed: <reason> */`, naming the recoverable error
verbatim; otherwise the pipeline genuinely ran and structuring produced
nothing, and the tombstone is `/* WARNING: structured blocks unavailable
(structuring declined) */`. The reason text is flattened to one line and any
`*/` neutralized, so it can never break out of the comment.

**Expressions: the push/pop opcode walk.** A statement is one op tree:
`printc.rs (PrintC::emit_statement)` opens a statement group, and `printc.rs
(PrintC::emit_expression_ir)` pushes an assignment token plus the output's
symbol if the root op has one, then recurses via the per-opcode push dispatch
`printc.rs (PrintC::op_push_ir)` (the `PrintC::op*` overrides; the
opcode→token mapping is the data table `printc.rs (op_emit_kind)`). Each
operand is fetched by `printc.rs (PrintC::push_vn_ir)` with the simple rule of
the whole emitter: an **implied** Varnode expands in place — its defining op
is pushed recursively (threading the reading op down so the ZEXT/SEXT arms can
ask §9.1's is-the-extension-implied question); an **explicit** Varnode becomes
a leaf token (`printc.rs (PrintC::push_vn_explicit_ir)`) — a constant
(dispatched by read-facing metatype to the float, enum-flag decomposition,
character, string-pointer (§9.4), or integer formatter, the last honoring
per-symbol display formats, the `U`/`L`/`LL` suffix flags from §9.1, and
signedness from the type), or a named variable, including the partial-cover
walk that renders `name.field`, `name[index]`, a `(int4)name` truncation cast,
or the artificial `name._8_4_` member when a Varnode covers only part of its
mapped symbol (`printc.rs (PrintC::push_partial_symbol_ir)`).

A single-field struct covering the whole access consults the operation's
cached type resolution before descending into that field. A resolution to the
whole struct stops the walk; a field resolution still emits the member. This
keeps aggregate copies and returns whole and prevents an implied field access
from being appended twice (for example, `x.a.d.d` instead of `x.a.d`).
The walk also stops when it reaches the value's type at the current operation;
a nested single-field container must not be resolved a second time through a
cache lookup for a type that is not the value on that edge. Off keeps the
upstream walk, which descends into every single-field struct.

(kuna) The character formatter prints a byte above 0x7f of a `signed char` or
`unsigned char` type (a character type that is not the target's own `char`,
chapter 01's DWARF reader makes them) as a number of the type's sign, not as
`'\xc8'`: that literal is -56 or 200 by the sign of the compiling target's
`char`, so `c == '\xc8'` with `unsigned char c` is never true on x86. So does a
plain `char` constant that a comparison sets against such a value printed
without a cast (`compared_byte_sign`): C promotes that value by its own sign,
and the constant prints as `-0x38` or `200` to match. Otherwise plain `char`
keeps upstream's escape, which is that type's value. An extension
whose input is a one-element array read whole (`unsigned char b[1]` loaded as
one byte) asks the cast question of the element, so it prints `(int)b[0]`
where it printed the functional `ZEXT14(b[0])`
(`printc.rs (sext_zext_facing_types)`).

(kuna) The sign extension of a value of 3, 5, 6 or 7 bytes prints as shifts, `(int)(x << 8) >> 8`
(`printc.rs (odd_sign_extension)`). C has no such integer: `undefined3` is an `unsigned int`, and
`(int)CONCAT12(a,b)` lost the sign. `kuna-cli/tests/odd_sign_extension_cli.rs` pins it.
Carmel's word C keeps `SEXT34`, which extends the sign itself.

**Which symbols enter the partial walk.** Upstream routes *every* partial cover
of a mapped Symbol through that walk — the walk itself decides, per type, what
token describes the access — and kuna does the same: STRUCT, UNION and ARRAY
symbols all enter it. The array case is the one worth stating, because an array
is the only composite whose member token can be chosen without looking at the
access size, and doing so is wrong. The walk's ARRAY arm applies upstream's
`TypeArray::getSubEntry` test — the access maps to element `off /
elementAlignSize` **only if** what remains of it after that division still fits
inside one element — so a one-byte read at offset 3 of a `char[16]` renders
`g[3]`, while an eight-byte read at offset 0 of the same symbol does not
describe any element and falls to the artificial member `g._0_8_`. That
distinction is not cosmetic: rendering the eight-byte access as `g[0]` names a
single `char`, so the emitted statement claims a width the program does not
use, and a reader (or a consumer diffing against a source build) cannot tell a
byte store from a word store. The rule is therefore that an array subscript is
emitted only where the subscript is the *whole* truth about the access, and the
sized `._<off>_<size>_` member carries every access that spans elements. The
same walk keeps descending afterwards, so an array of unions resolves past the
subscript into the cached field (`arr[3].ffield`).

**The whole-array cover** reaches the walk but not its ARRAY arm, because
upstream breaks out at the top of the walk whenever the request is the symbol
in full (offset 0, size equal to the symbol's) and leaves the caller to render
a bare name. For an array that break is the same size-blindness one level up:
kuna's caller then took its own whole-array `name[index]` branch, and a
sixteen-byte `movaps` transfer through a `char v30[16]` VM register bank
printed `v30[0] = v32[0];` — one byte named on each side of a sixteen-byte
copy — while the four-byte accesses to the same bank a few lines away printed
`v30._0_4_`. **(kuna) arraycoverwidth** (always on,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_arraycoverwidth.rs
(spans_multiple_elements)`) suppresses that break for a TYPE_ARRAY whose
element stride is smaller than the access, so a full-width cover falls to the
same artificial `._<off>_<size>_` member a partial one gets and the two
spellings agree: `v30._0_16_ = v32._0_16_;`. The predicate is deliberately
narrow — a scalar, a struct, a union, and any access that fits inside one
element are all left with the upstream break, so `g[3]` and the bare
whole-symbol name for a non-array are unchanged.

This is what makes the 16-byte register-pair return legible. P5's type factory
has no integer primitive wider than `max_basetype_size`, so a
`CONCAT88`-shaped return value is typed `undefined1[16]` (upstream behavior,
§5), and P6 merges the two halves the callee writes into that one local. The
halves are then eight-byte writes into a byte array — exactly the access the
subscript cannot describe — and they render `v1._0_8_` / `v1._8_8_`. The
whole-container operand reads `return v1._0_16_ << 0x40;` with the array-cover
width, which states the width but is still not compilable C: it
shifts a member of an array. What this does **not** fix is that container type
itself. Recovering it needs either a scalar wide-integer type or a mid-end fold
of the `CONCAT88(0,x) << 64` idiom; neither is done here.

For C output with `partialaccess` enabled on a 64-bit target, an inferred
sixteen-byte register temporary used only for bit extraction, copying, merging,
or bitwise operations is declared `unsigned __int128` instead of `char[16]`
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_widelocal.rs`). This keeps a
whole-width scalar load and its local assignment consistent. The rule requires
unmapped, unlocked, non-address-tied values whose type is an inferred array of
unknown bytes. A value loaded through a pointer, or copied out of another array
variable, keeps its array declaration: its right-hand side prints as an array
(`*(char (*)[16])p`), which C would convert to a pointer and assign to the
integer as an address instead of rejecting the statement. It does not retype
explicit arrays, parameters, globals, or addressable storage, and does not
change the IR or the volatile access count. The operands of a signed division are
cast to `__int128` (`printc.rs (divides_wide_signed)`), since at the declared type C
would divide unsigned. That holds for an array read as a number too,
`(__int128)*(unsigned __int128 *)v1 / ..`: a dividend that the caller passed in two
registers stays a `char[16]`. GCC/Clang's wide-integer extension
is the same one used by the existing sixteen-byte pointer views. Other
wide-container cases retain their existing rendering.

**Standard C for mapped byte arrays.** `bytearrayc` (default **off**,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_bytearrayc.rs`) provides a C11
rendering choice for direct integer accesses of two, four or eight bytes within
a mapped global array of one-byte integer elements. A one-byte access retains
its subscript; a whole one-element byte array explicitly uses element zero.
Partial and whole-array covers use the same checked interval:
the offset plus access size must fit within the mapped object. This does not
change the declared array type or the recovered operations.

Reads call an emitted `kuna_bytearray_load<bits>_<le|be>` helper through the
address of the first byte, then convert to the read-facing integer type. Stores
call the matching `kuna_bytearray_store<bits>_<le|be>` helper with the value
expression evaluated once. Same-width integer casts into an array view use
scalar bits instead of an invalid C array cast. The helper reads or writes exactly the requested
bytes through character pointers; it neither dereferences a wider pointer nor
requires alignment or an effective integer type for the mapped object. Explicit
unsigned shifts encode the target storage space's byte order, independently of
the host byte order. A read used in a store argument completes before the store
helper starts, preserving overlapping copies. Each width/endian pair has guarded
static inline definitions so independently emitted functions can share one C
translation unit. The preamble includes `<stdint.h>` and `<limits.h>` and asserts
that a C byte has eight bits. The `kuna_bytearray_` helper names and
`KUNA_BYTEARRAY_C_` guards belong to this generated support surface.

The option deliberately leaves volatile accesses in their existing form:
splitting a wide device access into several volatile byte accesses changes the
observable access width and count, while casting a byte array to a wider volatile
pointer would invent alignment and aliasing guarantees. Their standard-C
representation requires an additional device/type contract. Read helpers accept
`const void *`, store helpers accept `void *`, and neither casts away a qualifier
on a source or destination argument. This option does not repair qualifier loss
in declaration recovery. Arrays nested in aggregates, stack/register containers,
noninteger values, non-byte-addressed spaces and other transfer widths also
retain their existing representation. Off retains all existing emitted C.
The authored CLI round trips in
`decompiler/crates/kuna-cli/tests/mapped_array_c.rs` compile unchanged emitted
bodies at `-O0` and `-O2` with strict aliasing and UBSan, including unaligned
transfers, overlapping stores, signed reads, const sources, both ARM endian
variants and an unchanged named-struct control.

**A member read keeps the value's signedness.** A variable that is one
element or field of a larger symbol prints as the member, and in C the member
has the type the symbol declares for it. The casts were set against the
variable's own type, which differs when a temporary of the other signedness was
merged into it: an unsigned byte kept in a `char` array printed
`buf[5] >> 4` for a logical shift, which C evaluates as an arithmetic one.
When the walk ends on a member whose declared type is an integer of the same
size and the other signedness than the merged variable
(`kuna_piecesign.rs (changes_sign)`), which the casts were set by, the read is
cast to the variable's type, `(unsigned char)buf[5] >> 4`, through the same
`finalcast` the truncating read of a member uses. The Varnode read may have the
element's own type, so an operation whose result depends on the sign
(`reads_sign`) looks at the merged variable. A write is not cast: the assignment converts. A right shift,
a division or a remainder of such a member prints as
`r[2] = (unsigned long)r[2] >> 3`, since `r[2] >>= 3` has no place for the cast. A member
declared `void *` (`msghdr::msg_control`) is cast through the same `finalcast`
where the op dereferences it or steps through it
(`kuna_piecesign.rs (void_member_access)`): as the address of a LOAD or STORE
it is cast to a pointer to the value read or written, and as the base of a
PTRADD or PTRSUB to the Varnode's own pointer type when that points at a sized
type. `*message.msg_control = message.msg_controllen` is not C and prints
`*(unsigned long *)message.msg_control = message.msg_controllen`; every other
read keeps the bare member, which C converts from `void *` implicitly.

**Partial accesses as C (kuna `partialaccess`, default `on`).** Everywhere
else the walk ends on the artificial member, which is Ghidra's notation and not
C: `v1._4_2_ == 2`. `option partialaccess off` keeps that notation, and the
datatest scripts that pin it set the option off. With the option on, `printc.rs (PrintC::push_partial_walk)` takes the
trailing `._<off>_<size>_` entry off the member stack and prints what it
describes (`printc.rs (PrintC::push_piece_open)`, `kuna_partialaccess.rs
(Piece::plan)`). An access of a width C has a scalar for is the pointer access
it is: `((T *)&v1)[k]` when the offset is a multiple of the access width, with
`k` the offset divided by the width; `*(T *)&v1` at offset 0; `*(T *)((char
*)&v1 + off)` at an unaligned offset; `*(T *)&buf[off]`, and `*(T *)buf` at
offset 0, when the walk took the bytes out of a byte array (a `char[16]` local,
a synthesized record's `undefined1` filler), whose subscripts already count
bytes, as IDA prints `*(_DWORD *)&buf[8]`; and `((char *)&v1)[off]` when the
caller asked for the address of a position inside the symbol (the `sz == 0`
request of the spacebase arm, which wraps the result in `&`). The first form
is the spelling the cast pass already gives the same bytes reached through a
pointer (`((unsigned char *)a0)[7]`) and IDA's `BYTEn`/`WORDn` macros. `T` is
the type of the Varnode being printed when that type is exactly the access
width and is a scalar (an integer, boolean, float, pointer or unknown of 1, 2,
4 or 8 bytes, or a float of its own width); otherwise it is the unknown type of
the width, spelled by the active type speller -- except that an unknown-typed
access that carries a float (a float operation or a copy of a float wrote it,
or a float operation reads it) takes the float of its width, because an
integer `T` would make C convert the value where the binary moves its bits
(`*(double *)&v1[8] = a0 * a0;` for an AArch64 `d1:d0` pair). A 16-byte access
on a target with 8-byte pointers reads through `unsigned __int128`, the GCC
and Clang 16-byte integer (`return *(unsigned __int128 *)v1;`), which is local
to this rendering: the variable keeps the declaration it had.

C has no scalar of 3, 5, 6, 7 or 9 to 15 bytes, and no form may compile to a
different meaning, so those widths are handled by what the statement does.
`printc.rs (PrintC::emit_wide_copy)` prints a plain `COPY` into such bytes, or
into 16 bytes, as `__builtin_memset` when the source is a constant whose bytes
are all equal and as `__builtin_memmove` when it is another such piece or a
variable, with the exact byte count (`__builtin_memset(&v2,0,0x10);`,
`__builtin_memmove((char *)&v1 + 0x10,(char *)&d + 0x10,0x38);`); a whole array
variable that takes a copy out of such bytes is copied the same way, since an
array cannot be assigned. They are the compiler's builtins, as the printer's
other copies are, because they need no declaration: a program that never calls
`memset` or `memcpy` imports neither, and its export declared neither, so a
unit holding such a copy did not compile. `printc.rs
(PrintC::emit_wide_store)` prints a `STORE` through a pointer to an array of the
stored size by the same rule, since C assigns no array either:
`__builtin_memset((char (*)[16])&a0[1],0,0x10);` for a zeroed vector register,
and `__builtin_memmove(a0,&v1,0x10);` for a variable. The copy is a memmove because
the instruction reads all its bytes before it writes one and nothing proves that the
pointer leads outside the source. A store through a pointer
to a volatile array, and one of a value that has no address (an intrinsic's
result, `*a0 = aesenc(*a1,v1);`), keep the assignment, which no compiler
accepts. A read of 3,
5, 6 or 7 bytes out of a scalar prints as the `SUB<in><out>(v,k)` intrinsic
the surrounding output already uses for a truncation, `k` counted from the
value's low end (the memory offset on a little-endian space, the bytes after
the access on a big-endian one). Any other access of such a width -- a store
of an intrinsic's value (`v47._0_12_ = ZEXT412(1) << 0x40;`), or a 16-byte
access on a 32-bit target -- keeps Ghidra's token, which no compiler accepts:
an array-typed spelling would compile, as an assignment error at best and as
the address of the bytes at worst. The member path stays inside the
address-of (`((unsigned int *)&v1.flagfield)[1]`, `*(unsigned long
*)&v11[0]`), every form is an lvalue so a partial store prints the same way,
and the offset is still the byte offset into the symbol's storage, so the
reading is the target's memory order whatever its endianness. The rendering is
C only (the Rust printer keeps its own spelling) and reinterprets the variable
through another type exactly as IDA's macros do, so recompiling it wants
`-fno-strict-aliasing`, as decompiled C generally does. The catalog default
stays off because the datatest corpus pins Ghidra's notation in two assertions
and applies no mode; the presets are what make the C spelling the default
rendering for a real binary. Over 36 stripped decbench binaries
(O0 and O2) under `--mode aggressive` the option replaces the 4,964 artificial
members of 805 functions: the 4,306 of a scalar width become pointer accesses;
of the 658 wider or odd ones, 211 read through `unsigned __int128`, the plain
stores and copies become 292 `memset` and 15 `memcpy` statements, 43 odd-width
reads become `SUB` intrinsics, and 89 keep the token, each a store of an
intrinsic's value. Nothing else changes.

**Leaves with no Symbol.** Not every leaf has one. When no mapped symbol covers
the storage the leaf falls through to the upstream `pushUnnamedLocation`
naming, `printc.rs (kuna_unnamed_location_name)`: the register name covering
`(address, size)` if the translator has one, else the angr-style `dat_<addr>`
for a data space (§9.3), else the capitalized `Space<hex>` form —
`Stack00000008`, `Unique00001a80`. These name the *storage*, not a variable,
and are deliberately never declared: they are extern-like markers that a value
lives somewhere the analysis never resolved to a variable, exactly as upstream's
`stack0x00000008` is (kuna capitalizes the space and drops the `0x` so the
token is at least a legal C identifier).

One unnamed high-variable case is deliberately canonicalized before that
choice. If any member is the unaffected input stack pointer, every member uses
that member's storage-form leaf (`Register0000000000000000` on x86-64), with
the translator's register-name shortcut disabled. Copy propagation can merge
the input stack pointer with register and unique-space members; printing each
member's own address would otherwise make one value appear under unrelated,
undeclared names such as `RAX` and `Unique10000064`. This spelling change does
not synthesize the definition that may be absent after the merge. At a join,
P6 first copies an incoming entry stack pointer on its edge (§6.4). The
variable that changes after the join has its own name, so only the read of
the stack pointer uses this spelling.

The same leaf serves the **spacebase** arm of `printc.rs
(PrintC::op_ptrsub_ir)`. A `PTRSUB(sp, off)` is a reference into the stack (or
global) frame; P6 binds a Symbol to the offset constant whenever the recovered
frame layout has one, and the arm then renders `&local_10` / `&myval.b`
through the partial-symbol walk above. When P6 bound nothing — the frame's
spacebase could not be tracked to a constant, so every reference stays relative
to the *entry* stack pointer and the offsets land outside the mapped frame,
which is what an `alloca`/`_chkstk` stack probe does — the reference still
names real storage, and it renders `&Stack00000008` through the same
unnamed-location leaf (`printc.rs (PrintC::push_spacebase_unnamed_ir)`, whose
address comes from `printc.rs (spacebase_unnamed_address)`, the C++
`TypeSpacebase::getAddress`). What that arm must not do is fall back to the
*functional* render `PTRSUB(ESP, 8)`, kuna's behavior before this leaf existed:
`PTRSUB` is an internal p-code operator and `ESP` a raw machine register, and
emitting either makes the whole function something no C parser accepts
(`tests/stages/ghdec-spacebase-unnamed.xml`, DIV-46).

An unnamed **incoming address** has a narrower, reconstructible case. For
`x86:LE:64:default:gcc` with the ordinary SysV prototype model, an eight-byte,
byte-addressed descending stack based on `RSP`, and a resolved entry-stack
offset of at least eight, C renders the address as
`((char *)__builtin_dwarf_cfa() + (offset - 8))` (omitting a zero addition).
`kuna_callerstack.rs (address)` validates those facts, and stays off in
Ghidra mode, whose `getC()` rewrites the punctuation inside the one variable
token to `_` (`__char_____builtin_dwarf_cfa___`). AMD64's canonical frame
address is entry `RSP + 8`; GCC's [CFA builtin lowering](https://github.com/gcc-mirror/gcc/blob/master/gcc/builtins.cc)
and [AMD64 incoming-frame offset](https://github.com/gcc-mirror/gcc/blob/master/gcc/config/i386/i386.h),
and Clang's [builtin lowering](https://github.com/llvm/llvm-project/blob/main/clang/lib/CodeGen/CGBuiltin.cpp)
provide this compiler extension. The expression names the original caller
area even when recompilation creates a different local frame. It introduces
neither a local object nor a parameter and preserves an explicit `void`
prototype. Functions using this expression receive `__attribute__((noinline))`
in both their definition and exported prototype: inlining would change which
call frame the builtin names. `printc.rs (PrintC::caller_stack_function)` finds
these address uses; direct storage loads/stores do not acquire this attribute.
Named parameters and locals retain their symbol expressions. Return-address
offsets below eight, negative local offsets, other compiler specs, calling
models, architectures, and non-C output retain their existing handling; their
ABI is not inferred from AMD64. AArch64 has its own rule: a function is entered
with nothing pushed, so an address above its entry stack pointer is the
caller's, and renders as `((char *)KUNA_ENTRY_SP + offset)` (the `argv` a
startup function passes). The project header defines the macro
(`kuna_callerstack.rs (ENTRY_SP_DEFINE)`): `__builtin_dwarf_cfa()`, which is the
entry stack pointer under GCC, and `__builtin_sponentry()` under Clang, whose
AArch64 lowering of the CFA builtin returns the frame pointer instead. The entry
stack pointer itself, offset 0, keeps its storage name: it is both the end of
the locals and the start of the caller's area, and which one the code means is
not known. Native GCC and Clang O0/O2 checks in
`decompiler/crates/kuna-cli/tests/caller_stack_cli.rs` compare actual entry
addresses and sixteen-byte pipe payloads from adjacent caller storage, using
both single-function and project output and direct same-translation-unit calls.
Typed integer and structure pointer returns retain the emitter's outer pointer
cast and rebuild without pointer-compatibility warnings.

The structure arm has the same failure through a different door. C++
`opPtrsub` reads the pointer type of the *variable* the base belongs to
(`getHighTypeReadFacing`), and the kuna printer reads the base Varnode's own
type, which is the same thing until one member of a merged variable carries a
narrower pointer than the rest. A global assigned a `struct_N *` and also read
back into a loop over `unsigned int *` is such a variable: `ActionSetCasts`
inserted `PTRSUB(dat_263f0, #0)` against the variable's `struct_N *`, and the
member feeding it reads `unsigned int *`, whose pointee is no structure, so the
op fell to the functional render and printed `v4 = PTRSUB(dat_263f0,0);`.
`printc.rs (ptrsub_resolves)` asks whether the member's own type can name a
member at all (a pointer to a structure, union, array or spacebase, or a
relative pointer), and only when it cannot does the arm take the variable's
type instead (`printc.rs (high_pointer_type)`: a mapped symbol's type, else
the merged variable's type representative), which prints
`v4 = &dat_263f0->field_0x0;`. Every output this changes was the functional
render before; on `main` one `tar` O0 function printed it
(`a0->field_0x8 = PTRSUB(dat_9f6a8,0);`).

With `stackviews`, a structure or union member's operation-facing pointer type
can differ from its base variable's C declaration. A detached address snapshot
may be an integer, or a temporary may hold both a node address and the address
of a pointer slot. `decompiler/crates/kuna-decomp/src/p9_emit/kuna_memberbase.rs
(needs_cast)` compares that declaration with the pointer used to select the
field. Differing same-width integer or pointer representations receive an
explicit pointer cast before `->`. The member offset follows the selected
pointee; snapshot declarations and byte arithmetic keep their existing
representations. Matching types, implied expressions, relative pointers and
explicit `nocasts` retain their ordinary rendering.

A bitfield read or written through a LOAD or STORE chooses member (`.`) or
pointer (`->`) syntax in `printc.rs (check_bit_field_member)`. As upstream
does, a bitfield at a nonzero byte offset skips the PTRSUB that reaches its
storage before looking for a member access underneath. A PTRSUB whose offset
falls strictly inside the bitfield's container is skipped as well: it reaches
part of a container that starts at offset zero, as the C parser lays out a run
of bitfields, so a two-byte load of `wide` at offset 1 prints `p->wide` rather
than `p.wide`.

**Precedence without an AST.** Operators and leaves are not buffered into a
tree; they stream through a reverse-polish stack. `printc.rs (PrintC::push_op)`
pushes an operator's static token — the singleton table `printc.rs (tokens)`
carries each C operator's precedence, associativity, arity stage, spacing, and
its negated complement — and *at push time* decides parenthesization by the
pure predicate `printlanguage.rs (parentheses)`: compare the enclosing token's
precedence/associativity/type against the incoming one, with special stages
for pre/post-surround tokens (calls, subscripts, casts) and the (kuna, DIV-1,
GH-2786) rule that adjacent identical `-`/`+` prefix tokens always
parenthesize so they cannot merge into `--`/`++`.

Two of those tokens are not the ones integer arithmetic uses. `*` and `+` are
associative over the integers, so an operand built by the same token needs no
parentheses on either side and a chain of them flattens to `a * b * c`. IEEE-754
arithmetic is not associative: `a * (b * c)` rounds at different points than
`(a * b) * c` and can differ in the last bit, so flattening a float chain emits C
that computes a different value than the p-code it came from. `CPUI_FLOAT_MULT`
and `CPUI_FLOAT_ADD` therefore push their own tokens, `printc.rs
(tokens::FLOAT_MULTIPLY)` and `printc.rs (tokens::FLOAT_PLUS)`, spelled and
ranked exactly like the integer pair but carrying `left_to_right_only` instead of
`associative`. That flag is the third answer `printlanguage.rs (parentheses)` can
give a same-token operand: `associative` leaves both operands bare, a plain
non-associative token (`-`, `/`) parenthesizes both, and `left_to_right_only`
leaves the first bare and parenthesizes the second. It is the exact rule, because
C already groups `*` and `+` left-to-right: a left operand re-parses into the
tree it came from, and only a right operand needs the parentheses to survive the
round trip. So the two orderings a compiler can emit stay distinguishable in the
output -- `a * b * c` for the left-grouped one and `a * (b * c)` for the
right-grouped one -- where before they printed identically
(`tests/stages/kuna-floatgrouping.xml`). Float subtraction and division already
reached the right answer through the non-associative integer tokens they share.

`printc.rs (PrintC::push_atom)` emits a leaf and then unwinds every operator whose
operand count is now satisfied (`emit_op` prints each operator's text at the
right visit stage — between operands for binary tokens, at open/close for
surrounds). Contextual rendering flows through a modifier word saved and
restored around each descent (`printlanguage.rs (PrintContext)`): e.g. a LOAD
feeding a STORE address prints `*ptr` or hides the dereference
(`print_load_value`/`print_store_value`), a negated condition flips a
comparison token to its complement instead of printing `!`.

**The pretty-printer.** All of the above emits *logical* tokens. By default
kuna prints them straight to the plain emitter, one statement per line,
where upstream always breaks lines at 100 columns. `option maxlinewidth N`
(20 to 10000) selects upstream's line breaking for plain text:
`printc.rs (PrintC::set_max_line_size)` puts `EmitPrettyPrint` in front of the
plain emitter, and `printc.rs (PrintC::set_markup)` keeps it when it restores
plain text after a markup render. The markup back-end is never wrapped, and
only C output is: Go ends a statement at a line break, and Rust and Go print
unbroken (`printc.rs (PrintC::set_name)` re-selects the emitter when the
language changes). Only the console's `print C` (and so plain `kuna decompile` text) is
broken: the batch render behind `--json`, `decompile-all` and the browser front-end
returns records that address its code line by line (warning lines, line
mappings, the call-argument positions later casts are written at), so
`decompiler/crates/kuna-console/src/project.rs (decompile_pulled)` prints each
of its functions unbroken (`printc.rs (PrintC::suspend_line_size)`). A label
line fires a pending `else` brace before the label, as it does without the
pretty-printer (`prettyprint.rs (EmitPrettyPrint::try_tag_line_indent)`). The
line size also bounds `option commentindent`: an indent of N or more is refused
(`printc.rs (PrintC::set_line_comment_indent)`), as upstream does
(`tests/stages/kuna-maxlinewidth.xml`). The datatest corpus passes unchanged
with `maxlinewidth` set to 100 or 200. When selected, line breaks
are chosen by `prettyprint.rs (EmitPrettyPrint)`, an Oppen-style streaming
formatter transcribed verbatim because its breaks are part of the byte-exact
output: tokens queue in a circular buffer (initial capacity 300, grown by 200
with reference fixup) while a scan pass computes each open group's size — held
negative until the group's close commits it — and `advanceleft` flushes tokens
whose size is final. A forced newline carries the `999999` "won't fit"
sentinel as its space cost so it always breaks; an ordinary break token whose
content no longer fits either indents to the group's saved column or, when
breaking would recover fewer than 10 characters, stays on the line;
overflow permanently raises inner indents to guarantee at least half a line of
working space (`prettyprint.rs (EmitPrettyPrint::overflow)`), and inside a
comment every forced break re-emits the comment fill prefix. Defaults: no
line limit (`option maxlinewidth`), indent step 2 (`option indentincrement`),
comment indent 20; brace placement per construct via the four `braceformat`
fields of `printc.rs (PrintCOptions)`: if/loop/switch braces sit on the same
line as their construct, and a function's brace sits directly under its
prototype (kuna DIV-34 — upstream's `skip_line` default leaves a blank line
between the prototype and `{`; `option braceformat function skip` restores
it, exercised by `tests/stages/kuna-cnorm-protogap.xml`).

**Position maps.** Every token can carry a resolved back-reference,
`prettyprint.rs (MarkupRef)`: an op reference (the op's `getTime`, the same id
the function's `<ast>` encoding writes as `<seqnum uniq>`) and a Varnode
reference (`getCreateIndex`, the `<addr ref>` id). On the plain-text path no
reference is even computed — output is byte-identical to a markup-less build —
but under `EmitMarkup` (selected by `printc.rs (PrintC::set_markup)`, the
ghidra-mode front-end) `<variable>` elements carry `varref`/`opref` (declarations add `symref`) and `<op>` elements carry `opref`; plain `<syntax>` elements carry only color/content that resolve against the AST by
construction, which is how the Ghidra client maps a clicked token back to
p-code, and how statement groups map to addresses. The client finds the
function a call names only through the name token's parent statement
(`DecompilerUtils.getFunction`): navigation, the signature hover, the function
colour and the rename, edit-signature and find-references actions all start
there. Upstream prints
every call as its own statement, but kuna can print a call inside an `if`,
`while` or `switch` condition, which has no statement group, so
`prettyprint.rs (EmitMarkup::tag_func_name)` puts a function name that carries
an op reference and has neither a statement nor the prototype around it into a
statement of its own with the call's op reference. Plain text, the token
source map and line provenance do not change (kuna).

The client's `getC()` cleans every `<type>` token as an identifier, turning
each character an identifier cannot hold into `_`. `prettyprint.rs
(EmitMarkup::tag_type)` therefore splits a declarator: its words stay `<type>`
tokens, and the punctuation and numbers between them (`(*)[16]`, `(long){0}`)
are `<syntax>` tokens, which the client leaves alone (kuna).

**Token source map** (kuna). A front-end that links the C to the machine code
needs every token of the *plain* text with its place in it, and the plain
emitter keeps no references. `EmitMarkup` therefore optionally records each
token as it encodes it (`decompiler/crates/kuna-decomp/src/p9_emit/prettyprint.rs
(EmitToken)`): its line, its column in UTF-16 code units, its kind (syntax,
variable, value, op, funcname, type, field, comment, label), its colour and
the `opref`/`varref` it carries. The column model is `EmitNoMarkup`'s,
replayed: a line break fires any pending brace first and then moves to the
current indent (or to the explicit indent of `tag_line_indent`), and every
emitted text advances the column by its length, so a token lands exactly where
the plain back-end printed the same characters; blank tokens are dropped and
surrounding spaces trimmed. A `tag_type` records one token for the whole
declarator front (`unsigned long *`) and mutes the per-word split the packed
encoding makes for the Ghidra client. Anything printed in the constant colour
(a `tag_variable` literal or a plain `print`) and case labels are `value`
tokens. Declaration context rides along: tokens inside the return type, the
prototype, and a local declaration are marked, and a comment or label keeps the
space and offset it is attached to. `printc.rs (PrintC::doc_function_tokens)` runs the same
`emit_function_document` sequence with capture on. `option indentincrement`
lives on the emitter leaf, so `printc.rs (PrintC::set_markup)` carries it into
the leaf it swaps in: without that, the markup leaf would indent by the default
2 (shifting every column) and the plain printer restored after it would print
every later function of the batch at 2 as well.
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs
(print_c_with_srcmap)` renders the plain text first and the captured markup
second — the text is byte-identical to `print_c_with_provenance` — and the
MSVC cookie-return presentation rewrite reports each line pair it edits so the
tokens follow it (`kuna_srcmap.rs (apply_cookie_rewrites)`: the blanked
assignment loses its tokens and the return line becomes `return`, the literal
carried from the assignment, `;`).
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_srcmap.rs (resolve)` then
places the tokens in the trimmed `code` (lines shift by the number of leading
breaks the trim removed), resolves `opref` to the instruction address (a
comment's or label's own address only when it lies in the function's code
space — a `// stack - 0x10` note names a frame slot, not an instruction), a
call's function name to its callee's entry, and a variable token to its row in
the reported variables (by the varrefs that row's line evidence came from, else
by a unique name, among the parameters for a token in the prototype), and names
the declaration a token sits in (`local`, `param`, `return`, `function`). The
line mappings of both provenance renders are numbered the same way — against
the trimmed text — which matters for Rust output, whose attribute line makes
the render open with two breaks rather than one. `kuna_srcmap.rs (verify)` is the contract: the tokens are
in order and inside their lines, each slice of the code equals its text, and
every code unit between them is a space — so joining a line's tokens with the
gaps as spaces rebuilds that line exactly. A caller ships the tokens only when
the check passes and otherwise reports an empty list with the reason, never a
drifted map. A label is a label token carrying the address of the block it
names, both on its own line and after `goto`, as upstream's `emitLabel` tags it
(`printc.rs (PrintC::emit_label)`); a block with no entry address prints its
`LAB_` name as syntax. The plain text is the same either way. The `--json`
surfaces ship the map as a stream when asked (`--tokens`,
`decompiler/crates/kuna-cli/src/decompile_all/tokens.rs`): the gaps between
tokens become `whitespace` and `newline` tokens, so the texts concatenate to
`code` byte for byte, and each mapped token takes one `kind` from its printer
call and colour. A keyword-coloured op is a `keyword`, a constant-coloured
`"..."` a `string`, a variable token that names global data a `global`, a
call's `,` separator `punctuation`, and an uncoloured syntax run
`punctuation` unless it is a run of operator characters (`++`), the part of a
declarator after its name (`)(void *,int)`), which is `type`, or a variable
piece (`_4_12_`), which is `field`. The stream is checked against `code` again
as it is built, after the batch's pointer-argument casts, so a map that no
longer matches is reported in `tokens_error` and never shipped. A `--jobs`
worker sends each record's map to the parent in its result frame, and when the
parent renames a worker's synthesized structures to the serial run's names the
map follows each renamed name inside the token that holds it
(`decompiler/crates/kuna-console/src/inspect.rs (FuncDetail::follow_renames)`).
The printer tags most parameters, `NULL`, `true` and enum values as variables;
the stream calls a variable token a `parameter` when it spells a name the
prototype declares (or its `variables` row is a parameter), and a constant
when it is `NULL` or constant-coloured. The RPN
stack carries each op and Varnode reference as the arena key's whole 64-bit form (`decompiler/crates/kuna-decomp/src/p9_emit/printlanguage.rs
(IrKey)`), and the comment sorter's op cursor likewise: on a 32-bit target — the
browser build — a `usize` would drop the key's version half and every reference
resolved from it would dangle.

**Literal format.** The remaining P9/`literal-format` knobs all act at the
constant/type-name chokepoints of this walk: `option integerformat`
(hex/dec/best — "best" scores which base makes the constant's digit pattern
most natural, `printlanguage.rs (most_natural_base)`), `option nullprinting`
(the `NULL` token for pointer zeros — kuna DIV-35 flips it default-ON, so a
null pointer renders `NULL` where upstream renders `(type *)0x0`; `option
nullprinting off` restores the casted form, exercised by
`tests/stages/kuna-cnorm-nullprint.xml`), `option inplaceops` (kuna DIV-36
default-ON with the `emitInplaceOp` consumer ported: a standalone statement
`out = out OP y` whose first input is the same HighVariable as the output
renders as the compound assignment `out OP= y` for the ten integer
operators, and a negative signed INT_ADD addend folds to `out -= c`;
when the variable covers only part of its mapped symbol (a 4-byte field of
an 8-byte global), its read form is a cast (`(int)origin`) and not an
lvalue, so the left side renders from the statement's output in the store
form a plain assignment uses (`*(int *)&origin += 1`,
`printc.rs (inplace_target)`); comma contexts — for-loop headers and condition-block side effects — keep
the spelled-out upstream form, so `for (...; i = i + 1)` is unchanged;
`option inplaceops off` restores everything, exercised by
`tests/stages/kuna-cnorm-compoundassign.xml`), and
the (kuna, DIV-6) `realtypes` relabel: residual `TYPE_UNKNOWN` values render
as size-correct C types at declarations and casts. The compiler model picks
the rank: a four-byte return uses `unsigned long` on 16-bit x86 and
`unsigned int` on 32-bit x86. CR16C's default 16-bit `int` model also
needs a four-byte `long`: `R1R0` carries a doubleword. Its two-byte
`short` and four-byte `long` follow the [CR16 GCC data layout](https://github.com/gcc-mirror/gcc/blob/releases/gcc-10/gcc/config/cr16/cr16.h#L121-L135).
The relabel changes the spelling without touching
the actual data-type lattice — `option realtypes off` restores
`undefined<N>`. The **same** size table applies to a `TYPE_UNKNOWN`
*pointee*, so on LP64 `undefined8 *` reads `unsigned long *` and `undefined4 *`
reads `unsigned int *`: the relabel is presentation only, and the index and
cast expressions the walk builds elsewhere are still scaled by the original
pointee size, so a declaration that shrank its pointee would contradict its
own body (`void *a3` alongside `a3[1]` meaning byte offset 8 — not
compilable C, and a store cast down to `*(void *)` loses its width
entirely). `void` is therefore only the **fallback** under a pointer, for
the residual sizes with no natural single C type (0, 3, 5, 6, 7, …); as a
scalar those sizes keep `undefined<N>` (DIV-48,
`kuna_langc.rs (unknown_base)`, exercised by
`tests/stages/ghdec-realtypes-pointee.xml`, `tests/stages/kuna-realtypes-int16.xml`
and `tests/stages/kuna-realtypes-cr16.xml`). A genuine `TYPE_VOID` pointee
is not a residual unknown and never enters the relabel, so the opaque
`void *` of `free`/`malloc`/`memcpy` is unaffected. Per-symbol format assertions
(`map convert`, `force varnode`, `force constant`, `force datatype`) override
the global format at the same point ([docs/options.md](../options.md)). `force
constant <addr> <format> [<value>]`, which the `--assert format` directive
lowers to, names the constant by the address of the instruction that reads it
instead of by a dataflow hash or a p-code sequence number (chapter 00, the
assertion plane).

Signed integer constants are normalized to their declared byte width before
choosing their sign, magnitude, and numeric base
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (resolve_integer_format)`).
A four-byte `0xfffffffffffffffc` carrier therefore prints as `-4`, just like
`0xfffffffc`; upper carrier bits also cannot turn a positive narrow value
negative. Forced numeric radices retain this width interpretation. Character
overrides, unsigned rendering, and unsized constant handling retain their
existing paths.

Anonymous function types with a stored prototype participate in the C declarator
walk alongside pointers and arrays. The function contributes a parameter suffix,
then the walk continues through its return type. Parameters use recursive abstract
declarators, an empty fixed parameter list spells `(void)`, and a variadic list
retains `...`. Prototype model and ABI recovery are unchanged.
Unknown return bases use only pointer modifiers inside their return type when
deciding the `realtypes` fallback, preserving a scalar return's recorded width.
This applies to locals, parameters, fields, globals, casts and exported type
strings; a known `unsigned int (*)(void)` must not fall back to `undefined1 *`.
Named typedefs and code types without a stored prototype retain their existing
spelling. This only prints the recorded type; it does not infer a callback
signature or change indirect-call ABI recovery.

**Valid C type names** (kuna, DIV-75, `option ctypes`). `realtypes` covers only
residual `TYPE_UNKNOWN`, and the *named* core types beside it are not C at all:
kuna interns them as `uint1`/`int4`/`float8`/`float10`/`code`, a verbatim port of
upstream's no-`<coretypes>` fallback branch, which the real Ghidra application
never takes because its Java side supplies its own names over the wire. That
split is directly observable — one function declares `unsigned int v3;` (relabelled)
next to `int4 v1;` (not) — and it is why the emitted C does not compile.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_ctypes.rs (core_type_spelling)`
extends the same one chokepoint to every core type: the type's *size* is matched
against the target's own declared widths, in declaration order, first hit wins
(the port of Ghidra's `DataOrganizationImpl.getIntegerCTypeApproximation`).
Declaration order is what makes it per-architecture rather than a guess: under
LP64 both `long` and `long long` are 8 bytes and an 8-byte integer must read
`long`, while under ILP32 and LLP64 `long` is 4 and the same size lands on
`long long`. The widths come from the compiler spec (chapter
[05](05-types.md) §5.1); the same size therefore renders `unsigned long` on
x86-64 System V and `unsigned long long` on i386, from one table.

Three cases resist an exact answer, and each is decided rather than left to fall
out of the table. A 1-byte integer is `signed char`/`unsigned char`, never bare
`char` — its signedness is implementation-defined, and kuna reserves the `char`
core type for text. `code` is Ghidra's pseudo-type for a function body and only
ever reaches the output as `code *`, which becomes `void *`. And floating point
is the one place an approximation is unavoidable: an exact width match wins, but
a width above `double` with no exact match spells `long double`, which is how the
x87 `float10` is reached. No target has a 10-byte `sizeof` — the x86 cspecs
record 10 as the *value* width and annotate the storage in a comment — so that
spelling is an approximation of storage, deliberately the same one the recompile
prelude already makes, since the emitted `.c` and `.h` must not disagree.

Integer widths with no C type at all (3, 5, 6, 7, and 16-byte integers) keep
their `undefined<N>` form. They are **not** widened: `(undefined3)x` is a 24-bit
truncation and `(unsigned int)x` is not, so rounding up would change what the
emitted code means.

The rename is presentation only — the interned core types keep their names,
because a core type's id is `hash_name(name)`, Ghidra-style identifiers are
derived from the first character of the type's name (`float8` is what makes
`fVar1`), and the console's C-type parser resolves base types solely through
`TypeFactory::find_by_name`, which the corpus feeds `int4`/`float8` from 269
script lines. The shipped catalog default is `off`, which is what the XML
parity corpora and an explicit `--mode reliable` run at (42 datatest assertions
pin the Ghidra spellings). The `aggressive` and `fast` presets turn it on, and
`auto` turns it on at every input size, the `reliable` tier from 500 KiB to
2 MiB included (chapter [00](00-overview.md), *Modes*). Valid C is therefore
the rendering every real-binary surface gets, whatever the input size. Before
that, a binary of 500 KiB or more fell back to the interned names, and an
8-byte element cast such as `((int8 *)a0)[4]` read like a byte offset of 4 at
an element offset of 0x20 (GH-1063). Exercised by
`tests/stages/kuna-ctypes.xml` and the per-architecture CLI gate
`ctypes_per_arch`, which also runs `--mode fast` and `auto` at each size tier.

## 9.3 Naming

**(angr) namestyle — the policy.** The master toggle `option namestyle
angr|ghidra` (default `angr` since DIV-5; live flag `name_style_angr` set in
`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(reset_defaults_internal)`) re-skins every *default* (generated) name; user
and recovered names are never touched. The policy helpers live in
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_naming.rs` with the pure
address renderers in `decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(kuna_global_data_name, kuna_function_name, kuna_label_name, kuna_arg_name)`.
Under the angr scheme: locals and decompiler temporaries are `v1`, `v2`, … —
**sequential per function**, not SSA-subscripted (one name per merged
HighVariable, exactly one counter); parameters with no recovered name are
`a0`, `a1`, … by signature slot; global data reads `dat_<addr>` (lowercase
bare hex), unnamed callees `sub_<addr>`, goto targets `label_<addr>`
(`printc.rs (PrintC::block_label_name)`, from the target block's entry
address so goto and label always agree). Two printed labels can start at
the same address: `ActionReturnSplit` clones a shared return block once per
goto edge, each clone keeping the original's address cover, and a clone
spliced into its predecessor still starts at the return block's address.
When two such copies are both goto targets, each would print
`label_<addr>:`, a duplicate label (a C compile error) that leaves every
goto to either copy ambiguous. Before the body prints,
`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (PrintC::assign_label_names)`
walks the structured tree in child order over the leaves that print a
label; the first leaf with a given name keeps it and the n-th takes
`label_<addr>_<n>` (`LAB_%08x_<n>` in ghidra mode). A goto resolves its
target's front leaf through the same table, so it names the copy it jumps
to. A function with no shared label prints exactly as before. Under `ghidra` the upstream scheme
returns: `param_N`, type-prefixed `iVar1`/`uVar2`-style locals
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(kuna_default_local_name)`), `func_`/`code_` addresses. Both schemes are
recognized as "generated" by `kuna_naming.rs (kuna_is_generated_name)` so
cross-function name recommendation never propagates a default name.

A data read through an import slot is the exception to `dat_<addr>` (`importdata`,
`naming-policy`). The option is on by default; `option importdata off` keeps the
slot dereference `*dat_<slot>`. A data import — a Mach-O `__got`/`__auth_got`
entry, a dyld-cache coalesced GOT slot, a PE IAT entry — is reached through a slot
the dynamic loader fills with the import's address (`ldr x8,[slot]; ldr w8,[x8]`).
The loader already names that slot for the import and paints it `externref`, which
is how `ActionDeindirect` turns a *call* through it into a direct call to the
import. A *data* read is not a call, so it printed as a dereference of the
anonymous slot, `*dat_<slot>`. With the option on, `PrintC::op_load`
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (import_slot_name)`) renders
a LOAD whose pointer is such a slot as the import itself — `*slot` where the slot
holds `&imported_counter` is `imported_counter` — resolving it exactly as
`ActionDeindirect` resolves a call through the same slot (`query_function` on the
externref persist address, after a plain COPY chain). Calls never reach this path,
since deindirection consumes them first, and a read through anything that is not an
externref import slot keeps `*dat_<addr>`. It depends on the slot being painted:
PE and Mach-O slots by `peimportcall`, ELF `GLOB_DAT` GOT slots by `elfgotimports`
(chapter [01](01-program-prep.md)), which is committed under this same gate, so it
is a no-op when neither paints. A pointer that reaches the LOAD through a phi rather
than a COPY chain is left as the dereference. A slot pointer the body
holds in a named local (`v2 = stdout_ptr;`, then several reads through `v2`) names
the import only while some other printed statement still reads that local: when
every read of it is such a load, the loads keep `*v2`, so naming the import never
leaves the local's assignment dead.

The slot's own value, used without a dereference, is the import's address: Swift
passes a witness table, type metadata or a conformance descriptor to the runtime
this way (`swift_getWitnessTable(conformance, type, args)`), Objective-C a class
object as a message receiver, and C code stores an import's address in a global or a
table (`g_read = read`, `ops.recv = recv`), which `-fPIC` code loads from the
import's ELF `GLOB_DAT` slot. With the option on, `PrintC::push_vn_explicit`
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs (import_slot_address)`)
renders a read of an import slot whose import is a data object as `&<import>`
instead of `dat_<slot>`, and one whose import is a function as `<import>`, named by
the same `query_function` lookup. A slot is a data import's when `machodataslots`
classifies it from the import's mangling or its ELF symbol is typed data, and a
function import's when its ELF symbol is typed a function; an ELF slot is either
only when the program cannot reassign it after relocation (read-only or RELRO,
chapter [01](01-program-prep.md)), on every architecture. Any other slot keeps its name: a Mach-O
function import's, and an ELF slot whose symbol is untyped, so a test of the address
of a weak function no library defines still reads the slot. Before ELF function
slots were rendered, every function import's slot kept its name for that reason. A
weak function a linked library defines is typed, so crtstuff's `if
(__cxa_finalize)`, which printed `if (dat_3ff8)`, now reads as its source does; C
has no spelling for weak, so the name carries no mark of it. It does so only for the
value the loader put there: a read whose varnode is a function input, or comes from
one through call side effects (`INDIRECT`) and joins (`MULTIEQUAL`); a value the
function stored into the slot keeps the slot name. So do a read narrower than the
slot and a read by an operator C does not apply to a pointer (a mask, a shift, a
multiply or a division: `dat_<slot> | 1`, never `&<import> | 1`); an addition stays
`&<import> + 8`. Exercised by `tests/stages/kuna-importslotvalues.xml` for ELF.

(kuna `kernlog`, default on) The log-level prefix of a Linux kernel message
literal prints as its macro
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_kernlog.rs (level_macro)`).
Escaped as bytes, `"\x01" "4" "%s: up\n"` is `"\x014%s: up\n"`, which a C compiler
reads as the single character 0x14 followed by `%s`: the hex escape swallows the
level. `printCharacterConstant` instead emits `KERN_WARNING "%s: up\n"`, the
macro of `include/linux/kern_levels.h` followed by the rest of the literal, and
the macro alone when nothing follows the prefix (`KERN_CONT`). Only a literal at
an address the analysis tier reported (`Architecture::kernlog_literals`, chapter
01, `kernlog`) is respelled, so every other image prints as before. Rust and Go
output keeps the escape, which those languages read as two digits. The address
where a message starts is also the end of the table in front of it. So
`ActionConstantPtr` makes no reference to the literal out of a constant that a
comparison reads (`is_table_end`), and the walking pointer keeps its own type:
`v1 != (short *)0x400164`. The printer follows the address through copies, casts,
zero offsets and phis (`is_used_as_address`) and prints it as an address when it is
compared with another one, passed, stored or returned as a pointer to an object of
more than one byte, or indexed, read through or computed with in the same
expression. `decompile-project`
defines each macro its bodies use in the header, under `#ifndef`
(`#define KERN_ERR "\001" "3"`). Exercised by `tests/stages/kuna-kernlog.xml`.

(kuna `cstringconst`, default on) A pointer-wide constant inside a string-literal
section prints as the literal there, whatever type it reaches the printer with
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_cstringconst.rs`). `pushConstant`
renders a constant as a quoted string only when its type is a pointer to a
character type, and `ActionConstantPtr` gives it that type only when a global
symbol covers the address; the string pass plants `char[N]` at literals of four
characters or more, so a short literal in the middle of a `__cstring` section
(`" ("`, `".SH"`, `")"`) has none, and a constant that reaches the printer as an
argument of a call through an untyped function pointer, or as a `void *` chosen
between a literal and what an untyped callee returns, printed as the integer
`0x28abe` or the address `&dat_28a62`. The linker says what those bytes are: a
Mach-O `__cstring` section (type `S_CSTRING_LITERALS`) holds nothing but
NUL-terminated string literals, and the bootstrap records its range on the
`Architecture` (`cstring_ranges`; empty on every other image, so the XML
datatest corpus never reaches it). An ELF `SHF_STRINGS|SHF_MERGE` section is not
taken: rustc gives a whole `.rodata` those flags with records inside it (the
`panicloc` fixture's `core::panic::Location`). `PrintC::push_vn_explicit_ir` consults
`literal_char` at two points: in the pointer arm, beside the `cfstrings` check,
for a pointer-typed constant whose pointee is not a character type; and ahead of
the integer path for a constant that is an argument of a call (`call_literal_char`:
slot 1 and up, reached directly or through a few copies and phis), since a value
compared, added or stored may be a plain integer that equals an address. The
integer arm also needs the constant to land on the first byte of a literal (the
section's first byte, or the byte after a NUL) and the callee's prototype not to
lock that argument to a scalar type: in a dylib at base 0 a `size_t` like the
`0x4000` of `setvbuf(fp, NULL, 0, 0x4000)` can fall inside `__cstring`, and
would otherwise print as the tail of whatever literal holds that byte. Both
reach `push_ptr_char_constant_ir`, which reads and escapes the bytes as for a
`char *` constant and declines when they are not a string. Off keeps the
integer or address.

(kuna) **The ghidra-mode third style (Phase 3, DIV-77).** The ghidra-mode
process sets a separate `name_style_ghidra` flag alongside (not instead of)
the angr default; the resolver `Architecture::kuna_name_style` /
`ArchContext::kuna_name_style` gives it precedence at exactly the
ADDRESS-DERIVED fallback sites — an unresolved callee prints `FUN_%08x`
(`decompiler/crates/kuna-decomp/src/p4_calls/fspec.rs (fspec_printed_name)`),
an unnamed global `DAT_%08x` (`printc.rs (kuna_global_data_name)`), a goto
target `LAB_%08x` (`printc.rs (PrintC::block_label_name)`), the renderers in
`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(ghidra_function_name, ghidra_global_data_name, ghidra_label_name)` — because
the Java side's dynamic-name heuristics key on those spellings
(`isDynamicSymbolName`). Local/parameter naming keeps the angr scheme (the
only ported local-naming pass). Never set on the standalone path, so both
existing styles are byte-identical.

**Where names bind vs. where they render.** The *assignment* is a P6 pass —
`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(ActionNameVars)` binds one name per HighVariable (symbol-derived where a
mapped/global symbol exists, e.g. the DIV-24 DWARF data-global names; the
sequential default otherwise) — and P9 only *consumes* the binding: the leaf
push of §9.2 renders every member of a HighVariable through the one bound
name, which is also what keeps a register/global copy-shadow merge reading as
a single variable. Recovered prototype inputs cross that boundary through
`Funcdata::link_proto_params`: an unnamed input is materialized as `aN` exactly
when `name_style_angr` is set, and otherwise as `param_N`, using the same
`kuna_materialized_param_name` helper as the signature and declaration
suppression paths. The test is deliberately the local-style flag rather than
`kuna_name_style`: GUI Ghidra mode sets its address-style override while leaving
`name_style_angr` on, so its parameters remain `aN`. An explicit nonempty
prototype name always wins. The angr scheme's second visible artifact is P9-owned: each
local declaration gains a trailing storage comment — `// rax` (register,
lowercased), `// stack - 0x10` (frame-relative signed offset), `// rdx:rax` (a
join value's register pieces), `// tmp` (an SSA temporary with no machine
home).

A value passes through more locations than it lives in: the register a call
returns it in, the argument registers and pushed slots that carry it to a
callee, the scratch slots of a virtual machine. `option varhomes primary`, the
default, names the variable's one home
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_varhomes.rs (home_comment)`,
over the declared high and the highs declared through it):

1. The storage of the Symbol the variable is bound to, at its start: an array or
   a record is one location.
2. Else, among the locations of the variable's own instances and the storage
   simplification removed, the register the machine code reads the value from
   most often, or the frame slot (`choose`). The slot wins when it holds the
   value: something reads it back, after a call or a merge or at least twice per
   store, and no call-preserved register is read more often. A register a call
   clobbers is only passed through when a slot keeps the value across the call.
   A slot that is only a call's stack argument never wins. Between registers read
   equally often the call-preserved one wins, then the one written first. The
   register an argument was passed in comes last for a variable that copies it.
3. Else the same choice among the inputs of the copies and merges that define
   it (`choose_copy`). An input that belongs to another printed variable is
   that variable's storage, which the copy is only made from: when a register,
   or a slot that holds the value, of the copy's own covers the whole variable,
   the choice is among those, so a copy of a buffer's byte kept at `[ebp-5]` is
   named `stack - 0x9`, not the buffer's slot, and a copied argument kept in
   `esi` is named `esi`. A slot only pushed for a call does not hold the copy
   (`tests/stages/kuna-varhomes-copy.xml`). A location the other variable
   fills with a copy of this one (`v1 = v4; ... v4 = v1;`) keeps both, so a
   value split in two around a loop is named for the slot both live in, not
   for a register that holds it only before and after the loop
   (`decompiler/crates/kuna-cli/tests/varhomes_copied_back.rs`).
   A global the value was loaded from, or the stack pointer, is named only
   when nothing else is left, and `tmp` when no location is.

The reads are gone from the final p-code, where copy propagation has made every
reader name the value's source, so `note_read` counts each one for the storage
write it read (`HomeReads`) as `RulePropagateCopy`, `total_replace` and, for the
32-bit half of a register a move also clears, `RuleSubExtComm` repoint it. Each
instruction counts once for a location it reads. One that only names a location
through an earlier replacement does not read it, and neither does the instruction
that writes it. At `-O0`,
`mov [rbp-8],rax; mov rcx,[rbp-8]; call f; mov rcx,[rbp-8]; call g` counts two
reads of the slot, one per reload of `rcx` and one of `rax`.

`option varhomes all` lists every location instead.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_varsources.rs` gathers
every member's machine storage and the storage retained when simplification
removed an equivalent copy. Distinct homes print once, in sorted order, separated
by ` | `: `// eax | ebx`. The home `primary` names without a Symbol is always one
of them. The `variables` rows of `--json` are matched to frame slots through this
list under both values (chapter 06). The browser's `inspect` document lists each local's frame
slots from it as `stack_homes` (`decompiler/crates/kuna-decomp/src/p6_variables/kuna_reglocals.rs (stack_homes)`),
since its Stack view draws the slots a value only passes through too. A register pair holding one split value keeps its
ordered `rdx:rax` spelling. A mapped object's address reference uses its Symbol
storage rather than the constant offset operand. `tmp` is used only when no
machine home survives. The declaration's storage diagnostics do not change
the earlier declaration-collapse decisions. Collapsed declarations combine the
homes of every HighVariable rendered through them. COPY and same-width
MULTIEQUAL inputs contribute unchanged values' homes, including a conditional
move's selected register, without following arithmetic or memory-address inputs.
Such an input that belongs to another variable reports its own frame offset, not
that variable's base: a register copied from the field at -0x80 of a record at
-0x98 says `stack - 0x80` (this also moves 10 of 4,908 functions' comments under
`--mode reliable`, e.g. `stack - 0x208` to `stack - 0x1c0`).
Register copies used only to supply outgoing CALL or CALLIND arguments are
transport locations, so they do not contribute to a local's source comment.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_calltransport.rs` checks that
the copy has an earlier home and reaches only argument slots whose ABI storage
matches that register. This keeps a saved register's home even when its only
readers forward the value to outgoing arguments. A reload from an existing
stack local can also be transport; the stack remains its source. A register
that first receives a load, arithmetic result, or call result remains a source
even if the value is later passed to a call. Copies also read by local
computation or a store remain homes. The local-use check skips MULTIEQUAL and
INDIRECT before visiting their inputs. For CALL and CALLIND it tests only
the target, even when the same value fills many argument slots. The separate
transport check still verifies each argument against its ABI storage.
Parameters have no separate source comments.
`option namestyle ghidra` emits no storage comments or storage-tracking work.
DIV-5 re-pinned 185 of the 675 upstream datatest assertions
to the angr names; `option namestyle ghidra` reproduces the pre-DIV-5 bytes.

**(kuna) declhightype — the declared type is the merged variable's own.**
Walking HighVariables rather than the symbol table also decides *which type* a
declaration states. Upstream writes `sym->getType()`, and a symbol's type is the
merged HighVariable's — the type of the member Varnode
`HighVariable::getTypeRepresentative` picks as the most specialized, which is
also the type `ActionSetCasts` queried through `getHighTypeReadFacing` when it
decided whether each use in the body needed a cast. Declaration and body
therefore agree by construction. kuna instead reads the type off its
*declaration representative* — the first address-tied member, else member zero —
which is a different Varnode, and for a high whose members disagree the
declaration then states a type no use was ever checked against. The witness is
an obfuscated x86-64 dispatch loop that merges one RAX across the whole
function: a `char *`-returning call feeds `MOVSX EAX,byte ptr [RAX]`, the cast
machinery sees a one-byte pointee and leaves the dereference uncast, and the
declaration says `unsigned long long *` — so the same `*v9` reads eight bytes
past the object and drops the sign extension. kuna declares the type
representative's type (always on), which is the
`sym->getType()` upstream would have written
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_declhightype.rs
(type_representative)`). It is presentation only: no cast, no statement and no
p-code moves. It applies only to a high the symbol table does not describe — a
mapped local keeps the declaration representative's type, because kuna does not
always type-lock the storage a symbol claims and the most specialized member of
a mapped local can be a transient the symbol never described. A whole mapped
local whose Symbol is type-locked (a DWARF or `--assert type` declaration) with
a boolean, integer, float or pointer type as wide as the declaration
representative, and that is not a parameter, declares that Symbol type instead
(`decompiler/crates/kuna-decomp/src/p9_emit/printc.rs
(locked_scalar_local_type)`), whatever this option says: merging can leave the
representative at a weaker type, such as `void *` for a gcc `-O0` DWARF
function-pointer local, which makes the indirect call through it invalid C.
`declared_variable_type` reports the same type, so the storage-transfer casts
agree with the declaration. Before it checks any use, `ActionSetCasts` gives the
variable's values that type too
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_casts.rs
(Funcdata::settle_declared_types)`), unless one of them is locked already. A
`struct record *p` that code moves by 8 bytes merges as a `long *`; its step fits
that pointer and would print as `p[1]`, which is one whole record under the printed
declaration. A local that coalescing left with the Symbol's type
but no Symbol binding keeps that type only when one of its members is
type-locked to exactly that type and none is an input, persistent, global or
`&symbol` reference view; a recovered type with no locked member never imposes
a declaration. The declaration
representative still supplies the array adornment and the
composite mapped-symbol override, all of which outrank this.

**(kuna) signedness — an integer local is declared at the signedness its
operations ask for.** The declaration also states a *signedness*, and the type
lattice decides that in a way the body often contradicts. `Datatype::type_order`
ranks `SUB_UINT_PLAIN` (16) ahead of `SUB_INT_PLAIN` (17), so in
`get_local_type`'s "keep the most specific" fold one `uint` vote outranks every
`int` vote on the same Varnode, and no later phase re-decides (§5.1). On
optimized x86-64 those `uint` votes are structural rather than semantic: a
32-bit instruction zero-extends into its 64-bit register, and a strength-reduced
loop bound is masked and shifted — `INT_ZEXT`, `INT_AND`, `INT_RIGHT` and
`INT_XOR` each seed `TYPE_UINT` on both operands. A counter the source declared
`int` is therefore declared `unsigned int`, and `ActionSetCasts` writes the
signedness back at every comparison: `unsigned int v1;` … `if (0 <= (int)v1)` …
`while (v4 < (int)v1)`.

The option `signedness` (`upstream|auto|prefer-signed|prefer-unsigned`, default
`auto`) decides it at the declaration seam instead, from the operations the
body actually applies to the value
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_typeround.rs (plan)`). This is
TRex's *type rounding* (Bosamiya, Woo and Parno, USENIX Security 2025, §3.3.5):
signedness is not propagated, it is chosen once from the accumulated
size-tagged operation set, with a flag for the case nothing observed settles.
For each declared high of plain integer type the pass walks the operations
reachable from its *printed* (explicit) members and folds them into one verdict:
`INT_SLESS`, `INT_SLESSEQUAL`, `INT_SDIV`, `INT_SREM`, `INT_SRIGHT` (operand 0),
`INT_SEXT`, `INT_SCARRY` and `INT_SBORROW` demand signed; `INT_LESS`,
`INT_LESSEQUAL`, `INT_DIV`, `INT_REM`, `INT_RIGHT` (operand 0), `INT_ZEXT` and
`INT_CARRY` demand unsigned; a `CPUI_CAST` to a plain integer of the same width
is a demand for the type it casts to. `INT_LEFT` (operand 0) also pulls unsigned,
and it is the one entry in that list which is a stated **preference rather than a
soundness requirement**: `a << k` shifts the same bits into the same places under
either declaration, so it is not part of what makes a flip meaning-preserving. The rule is kept because a value the body ORs and shifts left
is a bit buffer, which C source spells unsigned, and because a signed `<<` is the
one otherwise-neutral operator `-fsanitize=undefined` reports; it is not kept
because `negative << k` is undefined, an argument that does not separate `<<`
from `+ - *`, whose signed overflow is undefined on the same footing and which
are neutral here. `auto` declares the value signed when every demand is signed and
unsigned when every demand is unsigned, and leaves it alone otherwise;
`prefer-signed` and `prefer-unsigned` additionally settle the no-demand case,
which is TRex's observation that C programmers write `int` when the signedness
does not matter. A *defining* operation votes but cannot veto, because a
definition converts at a fixed width and is bit-identical either way: the
divide-and-shift family (`INT_SDIV`, `INT_SREM`, `INT_SRIGHT` signed;
`INT_DIV`, `INT_REM`, `INT_RIGHT` unsigned) says what kind of number came out
and votes accordingly, while `INT_SEXT`, `INT_ZEXT` and `INT_2COMP` say nothing
at all — an extension describes the operand it widened, not the widened value,
so `int v = *p;` off an `unsigned char *` and `uintmax_t max = (long)(int)n;`
off a `movslq` are both ordinary C. Nothing else changes: no Varnode type, no
inference pass, no cast decision, and no prototype or symbol type — so the
`variables` JSON surface is byte-identical, as is every recovered signature but
for the function's own result (next paragraph), and so is the whole output under
`upstream`.

**(kuna) signedness — a function that returns a negative number returns a signed
one.** The declaration walk ends at a `return`, which is neutral, so a function
that only moves constants (`if (!p) return -1; … return 0;`) has no demand at all:
it was declared `unsigned int`, returned `0xffffffff`, and every caller testing the
sign cast the call. The result is decided earlier, in `ActionOutputPrototype`
(chapter 04), before the casts are set and before callers take the type
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_resultsign.rs (result_type)`).
It follows the values the RETURNs hand back through copies and merges. A constant
from -4096 to -2, a -1 beside a returned 0, or a signed comparison of a returned
value makes the result signed. An unsigned comparison, division, right shift or
extension refuses, as does any other constant with the top bit set: UEFI's
`0x8000000e` belongs to an unsigned type. A lone -1 is not enough, because it is
often the largest unsigned value (`uid_t`, "no such index"). Only a four-byte
integer that inference left unsigned or unknown changes, and only its sign.

**(kuna) signedness — the words of a target whose own compiler reads the C.** On
Carmel the C is written for `ccarm`, whose `int` is a word, so a sign is safe to
change from two bytes on (`architecture.rs (signedness_floor)`). There the measure
above decides every variable of a word, a parameter and the result too, and not only
the declarations of locals
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_wordsign.rs (settle)`). It runs
before the prototype takes its types and before the casts are set, so both follow it.
Type inference alone got nearly every `int` wrong: `&`, `|` and `^` vote for unsigned,
and a sum that saturates in software has all three
(`x & ~full | limit & full`). A value whose sign nothing demands is an `int` if the
compiler specification has `<undecided_int signed="true"/>`. A global keeps its type,
since one declaration serves all functions; a signed read of an undeclared DATA word
prints as `(int)dat_2900`, or without the cast where it is assigned.

Which arm ships. `auto` is the default: it moves a declaration only when every
signedness-sensitive reader of the value agrees and nothing vetoes it, so the
only text it can change is that declaration and the casts the new declaration
makes into no-ops. That is what the evidence for the flip measures — 0 of 675
datatest assertions, PARITY OK on the stage corpus, and over twelve binaries
from nine projects at `-O0` and `-O2` — eight x86-64 and four 32-bit ARM
firmware images, 15,124 functions — 377 declaration flips and 443 cast tokens
dropped, none added, with no other hunk of any kind. `prefer-signed` is
the more faithful arm and stays opt-in: settling the unobserved values the way C
source does takes agreement with DWARF on 238 unstripped twins from 93.4% to
98.4% overall and from 71.9% to 94.8% at `-O2`, but it moves 7,081 declarations
image-wide, which is more than the datatest corpus can absorb as a default and
more than an unanimity argument covers. `prefer-unsigned` is the opposite
tie-break, kept as that arm's control and not recommended — 4 of its 40
DWARF-judged flips are right. `upstream` restores the declaration type inference
produced, byte for byte, which is what to select when diffing against upstream
Ghidra.

Soundness rests on the demand set covering every C construct whose meaning
depends on an operand's signedness — which is to say, on the *neutral* list being
signedness-independent. Everything the pass lets through is
signedness-independent at a fixed width — `+ - * & | ^ == !=`, unary `~` and
`-`, an assignment, a call argument, a `return`, a stored value, a truncation or
a concatenation — because two's-complement arithmetic and a same-width
conversion produce identical bits either way.

kuna's own cast strategy draws the same line, which corroborates the split
without proving it. The ordered comparisons, `/ %`, `>>` and the two extensions
pass `care_uint_int = true` to `CastStrategyC::cast_standard`
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_casts.rs
(get_input_cast)`), and every op on the neutral list above passes `false` or
takes no cast at all. The demand set is a **superset** of that
`care_uint_int = true` set with one op held out: `INT_SCARRY`, `INT_SBORROW`,
`INT_CARRY`, `CPUI_CAST` and `INT_LEFT` all fall through to the dispatch's
default arm, which passes `care_uint_int = false`, and are demanded on anyway;
`FLOAT_INT2FLOAT` is the converse — it passes `care_uint_int = true` whenever the
operand's nonzero mask has its top bit set, and the pass vetoes it outright
rather than demanding on it, which is strictly stronger. Demanding on the carry
intrinsics and the cast anyway is an over-constraint, not a gap — a carry
intrinsic names its own signedness and a same-width cast prints a token that
establishes the type — and only ever declines a flip that might otherwise have
been made; `INT_LEFT` is the stated preference described above.

"At a fixed width" is a precondition of that list, not a turn of phrase, and it
is the third rule. C's integer promotions convert every operand narrower than
`int` to `int` *before* any of those operators runs, and which extension is
performed is read off the declaration, so below the promotion width nothing is
neutral: `(short)-1 == -1` is true while `(unsigned short)0xffff == -1` is a
constant false, and `+ - * & | ^ << == !=` all diverge the same way. The pass
therefore declines any high whose declared type is narrower than the promotion
width, whatever the operations say — and the promotion width that decides this
is **the `int` of the compiler that reads kuna's output, not the target's**.
Emitted C is read and compiled where `int` is 4 bytes however small the target
cspec's `<data_organization><integer_size>` is; that value is 2 on `avr8gcc`,
`avr8egcc`, `TI_MSP430`, `TI_MSP430X`, `CR16`, `PIC24` and `x86-16`, and reading
the guard off it would let a 2-byte local be re-signed on those targets and turn
an emitted `if (v1 != -1)` into a constant-true test. The floor is therefore
`max(4, TypeFactory::get_size_of_int())`
(`decompiler/crates/kuna-decomp/src/infra/architecture.rs (signedness_floor)`; the
target's own `int` only where the C is written for its compiler), pinned on x86-64 by `tests/stages/kuna-signedness.xml`
and on a 2-byte-`int` target by `tests/stages/kuna-signedness-int16.xml`. A width change
*between* two integers is an explicit `INT_SEXT`/`INT_ZEXT` in p-code, so a
mixed-width expression is constrained by the extension op rather than slipping
through as neutral.

Two further rules close the gap between "this operation" and "the printed
expression". First, the walk follows *implied* results: `v + 1 < 0` prints as
one expression, so the C type of `v + 1`, and therefore whether the comparison
is signed, follows `v`'s declaration; an operation that keeps carrying the
operand's type extends the walk to its readers, and one whose result is a
declared variable of its own ends it. Some of the *demanding* operations carry
the operand's type as well — `>>` and `<<` print at the shiftee's promoted type
and `/ %` at the usual-arithmetic-conversion type of their operands — so those
record their demand and continue the walk, which is what keeps a second operator
further out (`(v << 3) >> 2`) from disagreeing unseen, while a comparison, a
cast-printing extension and a carry intrinsic stop it because their printed
result establishes a type of its own. Second, anything unclassified vetoes the
variable outright — a `LOAD` or `STORE` address, a `PTRADD`/`PTRSUB` index
(where `base[v]` really does differ between a signed and an unsigned `v`, and no
cast is inserted), any `FLOAT_*` operation, an indirect branch, a type-locked
member, and a `CPUI_CAST` whose target is anything but a plain integer of the
same width (a pointer, a float, a `char`, an enum, a typedef, a different
width). A flip is written only for a high that **owns its declaration line**. The
printer's candidate list is filtered to sole-named entries before any collapse
runs (`retain_sole_named`), because every collapse that follows — the
composite-Symbol retain, `collapse_symbol_decls`, `DeclDedup` and the
`local_name_aliases` group suppression — pairs two candidates rendering the same
name. Without that filter a flip on one high of such a group could move the
collapse's own key, splitting a declaration that used to collapse, or re-sign
the single line a *non*-flipped sibling's uses read through; with it, which
declarations exist is exactly what it was under `upstream`.

When a high does flip, each `CPUI_CAST` on it whose target is the very
type now declared is a no-op token and is dropped, which is the visible half of
the change: `if (0 <= (int)v1)` becomes `if (0 <= v1)`. The drop is authorized
only by the declaration the emitter actually wrote, so a mapped-symbol, array or
collapse override that takes the declared type back also takes the cast back.

**(kuna) castsign — the same rule for frame locals and pointer indexes.**
`signedness` leaves three places alone where the program compares a value only
signed, and those account for a quarter of the unsigned-to-signed casts kuna
printed in the 2026-09-23 cast census: `unsigned long v15; // stack - 0x60` …
`if (0 <= (long)v15)`. First, every high mapped onto a Symbol is skipped, and a
stack local *is* mapped onto its frame Symbol, at offset 0. Second, a
`PTRADD` index and a conversion to a pointer veto the variable. Third, a body
local one of whose members is an input (a slot or register read before any
write) is skipped as if it were a prototype parameter. With the option
`castsign` on, the pass admits all three
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_castsign.rs`,
consulted from `kuna_typeround.rs (plan)`), and the declaration and the casts
it makes no-ops change exactly as they do for a register local, under two
further conditions described below.

A frame local is admitted only when its high covers its Symbol whole: offset 0,
a Symbol type (if any) that is a plain integer of the declaration's width, and
no other high in the function printing the same name
(`kuna_castsign.rs (whole_slot_local)`). The last condition is what keeps an
address-taken local out. `&v15` is a high of its own bound to the same name,
and re-declaring `v15` would change the C type of `&v15` under a pointer that
was typed for the old declaration. A split slot is kept out by the same test.
No high bound to a type-locked Symbol is re-declared, whichever relaxation
admitted it (`kuna_castsign.rs (symbol_type_locked)`). A `--assert type`, a
DWARF local and a type committed from Ghidra each lock the Symbol, and the
member varnodes the evidence walk checks for a lock do not carry it, so the
test reads the Symbol itself: the naming pass's bind, a dynamic Symbol, and
the Symbol containing each address-tied member. A declared `unsigned long`
keeps its declaration and its `(long)` casts even when every reader is signed.
The declaration line is the one the printer writes from that high. The frame
Symbol's type is not changed, so the `variables` JSON surface still reports the
type inference chose for the slot. A `PTRADD` index at pointer width and a
conversion to a pointer of the value's own width are neutral readers
(`kuna_castsign.rs (neutral_reader)`). `p[v]` computes `p + v * size` modulo
the address width under either declaration, and the signed reading is the one
that keeps a negative index inside C's defined behaviour. gcc and clang convert
a same-width integer to a pointer by keeping its bits. A narrower index is
widened by an explicit `INT_SEXT`/`INT_ZEXT` before the `PTRADD`, and that
extension still constrains the variable. The input-member case needs no test
of its own: the printer declares only body locals, and `retain_sole_named`
drops every planned high it does not declare, signature parameters included.

**Arithmetic keeps an admitted variable unsigned**
(`kuna_castsign.rs (can_overflow)`). Re-declaring `v` signed does not only
remove the casts at its comparisons: every `v + k`, `v - k`, `v * k`, `-v` and
`v << k` the body prints then computes in the signed type, where it used to
compute in the unsigned one. Unsigned arithmetic wraps, which is what the
binary does; signed arithmetic is undefined on overflow, and gcc folds on that
assumption even at `-O0`, clang at `-O2`. `0 <= (long)(v1 - 1)` over a
`long v1` is treated as `0 < v1`, which is false at `v1 == LONG_MIN` where the
binary's `v1 - 1` is `LONG_MAX`; `v1 = v1 - 1, 0 <= v1` over a `long v1` exits
at once for the same `v1` under `-O2`, where the binary loops. So a high this option
admits (a frame local, a body local with an input member, or a verdict a
neutral reader decided) is left alone when any of those operators reads it,
directly or through the expression its value is printed into (the walk follows
implied values, as above). The operand position matters only for `<<`, whose
count is not the value shifted. `& | ^ ~`, a comparison, a truncation, an
assignment, a call argument, a store and a `return` cannot overflow and keep
the variable admissible. A same-width conversion from the old declaration's
type into the new one (`v = strtoul(...)` into a `long v`) is defined by gcc
and clang as the same bits.

**A wide literal keeps an admitted variable unsigned**
(`kuna_castsign.rs (wide_literal)`). The printer may spell a constant whose top
bit is set as an unsuffixed decimal: `3000000000` for a 4-byte constant,
`10000000000000000000` for an 8-byte one. In C that literal's type is wider than
the declaration (`long`, and a 128-bit type in gcc), so `v == 3000000000`
converts `v` to it. An `unsigned int v` is zero-extended, which is the 32-bit
comparison the binary makes; an `int v` is sign-extended, and the comparison is
false for every `v`. A `|` or `^` with such a literal, or whose result meets one
(`(v | 0x80000) == 10000000000000000000`), goes wrong the same way, and `&` is
treated alike. So a high this option admits is
left alone when a `==`, `!=`, `&`, `|` or `^` meets it, or the expression its
value is printed into, with a constant whose top bit is set, either as the other
operand or inside the expression the other operand is printed as (through
`+ - * / % & | ^ ~ << >>`). A hex literal of that value has the unsigned type of
the declaration's width and would convert correctly, but whether the printer
chooses hex depends on the constant's display format and on `integerformat`, so
every such constant vetoes. On the castbench corpus that leaves two
declarations unsigned that would otherwise be re-signed, both beside hex
literals: `ls` O2 `(v17 & v25) != 0xffffffffffffffff` (five casts) and `tar` O0
`v12 != 0xffffffffffffffff`.

**A flip must remove a cast** (`kuna_castsign.rs (drops_printed_cast)`). A high
this option admits is re-declared only when one of its declared members is read
by a `CPUI_CAST` to exactly the new declaration's type that prints today. A cast
whose value is only a call argument, the right side of an assignment or a
`return` may already be left out by `castimplied` (§9.1), so it does not count.
Anywhere else in an expression it prints, including under another conversion
(`SEXT816((long)v34)`, `(long)(int)v8`, `p[(int)v16]`): a same-width sign change
never preserves the value, so `castimplied` keeps it there. A flip that removes
nothing would change the declaration for no printed benefit.

A decision any of these relaxations made may only declare the value **signed**.
The census counts 20 signed-to-unsigned casts on locals against 526 the other
way, and IDA's opposite bias costs it 587 casts, so a mirror rule would buy
little and could overshoot. A value some reader needs unsigned keeps its
declaration: an unsigned comparison, a logical shift right, unsigned `/` or `%`,
or a zero-extension. That includes a zero-extension into a 64-bit return or a
varargs slot, where the high bits are read. Two uses were measured as unsigned
evidence and rejected. One is an argument to a type-locked `size_t` parameter:
gnulib's `idx_t` is signed and is passed to `realloc` and `memcpy` everywhere,
and counting such arguments cost 46 casts over the census corpus while getting
`xpalloc`'s `nbytes` wrong. The other is a store through an unsigned pointer,
whose pointee type inference usually took from the stored value itself. A
same-width conversion computes the same bits in both cases, so neither changes
what the C computes. Re-declaring the left side of an assignment would lose a
widening `castimplied` dropped because the spellings matched, so that rule also
accepts a re-signed declaration of the cast's width (§9.1). The option acts on C
output only. Rust has no implicit integer conversions, so `let mut v1: i64;` would
not accept the `u64` that `strlen` returns (`printc.rs (emit_function_document)`
passes it only when the language's `integer_promotion` capability is set, the gate
`castimplied` uses). With the option off the output is byte-identical to
`signedness` alone. Pinned by
`tests/stages/kuna-castsign.xml` (pass 1 off, pass 2 on: a stack value
compared signed and used as `a0[v1]` is declared `int8`; an index the body
decrements, a logically shifted value and an address-taken stack value stay
unsigned in both passes; pass 3 maps the first value's slot `uint8`, and the
locked declaration keeps its casts), by a compiled round trip
(`kuna-cli/tests/decompile_all_cli.rs`,
`a_signed_only_variable_round_trips_through_the_printed_c`: the printed C is
built with gcc and clang at `-O0` and `-O2` and fed `2^63 - 1`, `2^63`,
`2^63 + 1` and the 32-bit edges, and every build must print what the fixture
binary prints; `castsign_eq_x86_64.c` compares values with `3000000000u` and
`10000000000000000000UL`, directly and after a `|`, and keeps them unsigned),
and by `castsign_leaves_a_locked_declaration_alone` in the
same file (a `--assert type` on a stack and a register local, and a DWARF local
declared `unsigned long`, stay unsigned with the option on).

What the rule reads is the compiler's instruction selection, not the source.
Where a compiler proved a `size_t` non-negative and emitted a signed compare on
it, `auto` declares that local signed and the source said unsigned. The walk
`auto` runs for a register local also treats `+ - *` as neutral, so a register
local it re-declares may be the operand of arithmetic the binary wraps: the
emitted C then computes what the binary computes when it is compiled with
`-fwrapv`, and may not without it at the edge of the range (gcc, and clang at
`-O2`, fold `(long)(v1 + 1) <= v1` over a `long v1` to false, where the binary
finds it true for `v1 == LONG_MAX`). Nor does that walk check wide literals: clang
`-O0` code that compares `ntohl(*p)` with `3000000000u` prints
`int v1; // eax` beside `if (v1 != 3000000000)`, false for every `v1`.
`castsign` does not extend either trade to the highs it admits (above). `docs/features/signedness/analysis.md`
carries the measured agreement rate against DWARF on unstripped binaries, which
is the number this option is judged on.

**(kuna) paramrefdecl — an `&parameter` reference is the parameter.** Because
the emitter walks HighVariables rather than the symbol table, it also has to
decide for itself which highs upstream would *not* have declared:
`PrintC::emitScopeVarDecls` is asked only for `no_category` symbols, so a
`function_parameter` symbol appears in the prototype and nowhere else. kuna
answers that by asking whether a `function_parameter` symbol contains the
storage of one of the high's member Varnodes — which is right for every high
that has storage of its own, and blind to a parameter whose address is the only
thing the body ever takes. A `&symbol` reference is carried as the offset
constant of a `PTRSUB(spacebase, off)` (§9.3), bound by
`ActionNameVars::linkSpacebaseSymbol` to the symbol owning the referenced frame
slot; when that slot is an incoming stack parameter the body never reads as a
value, every Varnode of the reference high lives in the constant space, the
storage test finds no parameter, and the high is declared in the body under the
name it took from the parameter symbol it is bound to. The result is a
signature parameter and a body local of the same name and different types in one
scope, which is not compilable C.

With `stackviews` enabled, a formal input and its reused body backing can have
identical stack geometry. A high containing an input and linked to the exact
`function_parameter` symbol remains a prototype parameter even if a container
query would select the body union. The prototype-name guard still applies.
This preserves the incoming value without declaring an uninitialized local
under a suffixed parameter name. A high linked to the backing has a distinct
symbol and keeps its body declaration.

`kuna_paramrefdecl.rs` (always on) supplies the missing half
of the same predicate, on symbol identity rather than storage: a high whose
bound symbol — the identity `linkSpacebaseSymbol` already recorded, kuna's
`HighVariable::kuna_ref_symbol` for upstream `Varnode::setSymbolReference` — has
category `function_parameter` is that parameter, so no declaration is emitted and
the `&a0` in the body resolves to the prototype's own `a0`
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_paramrefdecl.rs
(references_parameter_symbol)`). It is not a rename: the parameter is not
duplicated under a fresh identifier, the second object simply stops existing. The
skip inherits the storage arm's guard that the high's name is one of the
prototype's parameter names, so a symbol renamed out from under the prototype
keeps its declaration rather than becoming an undeclared variable, and a
reference to a `no_category` local (`&v7`) carries a different category and is
untouched. The same symbol identity answers the `variables` JSON surface, which
collects a parameter's uses by matching Varnodes against the parameter's storage
and so reported an address-taken parameter as unused while the emitted C showed
the reference; the reference is attributed to the parameter only when no
storage-backed or name-backed evidence was found
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_paramrefdecl.rs
(parameter_reference_varrefs)`). Without the identity test the distinct body
object survives, and the function-scope uniqueness invariant gives it a suffix
instead of re-declaring the parameter's identifier.

**(kuna) localrefs — an `&local` reference is a use of the local.** The same
symbol identity answers the question for a plain local. A frame local whose
address a call receives prints as `&v1` (`waitpid(a0,&stat_loc,0)`) or as a
member address (`sigemptyset(&act.field_0x8)`), and that token is the offset
constant of a `PTRSUB`, not a Varnode of the local's storage, so the `variables`
row, whose evidence is collected from the storage, left the line out. A local
filled by a call and read afterwards reported only the reads, and its
`addresses` never held the instruction that takes its address: a consumer
pairing frame objects by where they are used found nothing in common between
the row and the call that fills the object, and decbench's `type_match`
rejected the right stack-offset pairing for that reason. Every reference high
bound to a `no_category` Symbol is collected once per function
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_localrefs.rs
(LocalReferences::of)`), and a stack row whose offset and size are exactly that
Symbol's storage (`kuna_localrefs.rs (LocalReferences::for_frame_row)`) gains,
for each reference the markup printed, its line, always in addition to the
storage evidence (`kuna_localrefs.rs (extend_evidence)`). It also gains the
address of the instruction the reference's `PTRSUB` sits on, but only when that
instruction, lifted again on its own, writes a register with the stack pointer
or with a register plus a constant and touches no memory
(`kuna_localrefs.rs (computes_frame_address)`): `lea 0x4(%rsp),%rsi`,
`add r1,sp,#4`, `mov %rsp,%rdi`. The decompiler places a `PTRSUB` where the
address is used, so when the compiler took the address once (a `lea` hoisted
above a loop, or kept in a callee-saved register) the reference can sit on a
load, a register move, a store or an unrelated constant move. Those add the line
only. The rest of the line belongs to the call's other operands and is not
claimed. Taking the whole
line was measured first over the type-match corpus (87,514 functions): it
paired more ground-truth variables correctly (814 against 597) but took 147
correct pairings away against 37, because the call line's addresses overlap the
evidence of every other argument on it. With the one instruction, 21 functions
move onto a perfect score and none off. The emitted C does not change.

*(kuna perf)* Whether a high is a reference, piece or strict partial whose
declaration belongs to a same-named sibling (the whole symbol, the storage local
a `&symbol` reference points at, the group's owner) is answered from the
function's named highs grouped by name once per declaration walk, each group in
the high bank's own order (`printc.rs (SameNamed)`). Each test walks only its
name's group instead of every high of the function, and finds the same first
sibling it found before. With the other GH-1034 fixes in, serde-hkx's 174 KB
deserializer drops from 238 s to 152 s, nearly all of it in these walks.

**(angr) dedupvardecls — collapsing duplicate declarations.** kuna's
declaration emitter walks HighVariables, not the upstream symbol table (which
declares each Symbol exactly once), so many scalar HighVariables sharing one
stack slot — all bound to the same name by the shared-storage naming — would
each emit a textually identical declaration line (x86_64/cvs `main` declared
one slot 166×). Composite symbols (arrays/structs/unions) are always collapsed
to one declaration per mapped symbol by an unconditional identity check in
`printc.rs (PrintC::emit_local_var_decls)`; the scalar analogue is the option
`dedupvardecls` (default on since DIV-7; row `source_decompiler = "angr"` —
angr's variable recovery yields one variable per storage location, declared
once), which collapses in two steps.

*By symbol.* Several HighVariables whose declaration representatives resolve to
one containing `ScopeLocal` symbol, and that render the same identifier, are one
variable and emit one declaration — the invariant upstream gets for free by
walking the symbol table. The symbol behind a storage location is the
smallest entry containing its base byte — upstream `Funcdata::linkSymbol`'s own
query — ignoring the use-point exactly as the parameter-category query of §9.3
does (`decompiler/crates/kuna-decomp/src/p6_variables/varmap.rs
(ScopeLocal::containing_symbol_for_storage)`), and the survivor is the first in
emission order. When the collapsing highs *agree* about the slot's type, that
recovered type stands, being the sharper information. When they *disagree*, the
survivor declares the symbol's own type — upstream `emitVarDecl` declares
`sym->getType()` — unless the symbol's type is narrower than the widest storage
the group covers, in which case the widest member wins. kuna's `ScopeLocal`
ranges can be narrower than the accesses that reach them, and a declaration
smaller than the object the body writes through would be a new defect rather
than a faithful one.

*By rendered line.* A declaration is then suppressed when its fully rendered
signature — final declarator type and its post-name suffix, name, array
adornment, and (under angr naming) the storage comment — is byte-identical to
one already emitted *for the same object*
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_dedupvardecls.rs
(DeclDedup)`). The object is the local Symbol the naming pass bound the high to,
or, for an `&symbol` reference high whose only storage is the `PTRSUB` offset
constant, the Symbol it points at; a high bound to neither is its own object
(`kuna_dedupvardecls.rs (DeclIdentity::of)`). The references are what this
step still collapses: two `&v30` operands of one stack slot are two highs that
the storage query of the symbol step cannot see, and suffixing one would make
the body take the address of a second object. Identical text alone is not
enough. Two register or temporary highs that took the same name from a
recommendation are two variables, and one declaration for both made the body
write through whichever was assigned last (#762). Keyed on identity, the lines
survive and the uniquifier below suffixes the second.

*By overlap group.* Register aliases can form a `VariableGroup` without any
mapped `ScopeLocal` Symbol: for example, separate AL and AH highs plus the AX
high that covers both. When exactly one declared piece contains every other
piece and all carry the same recovered name, only that whole-value high is
declared. References to the suppressed subpieces resolve through the whole
owner, so the byte writes render as `v4._0_1_` / `v4._1_1_` against one
`undefined2 v4` declaration. An absent or ambiguous whole cover does not trigger
this collapse, and differing user/debug names are never merged. If such grouped
pieces still collide after every semantic collapse, each is instead suffixed and
its access is rendered relative to its own piece-sized declaration (never, for
example, `byte_2._1_1_` against a one-byte object).

After the semantic and rendered-line collapses, declaration identifiers are
made unconditionally unique within the C function scope. The allocator reserves
parameter names, every original local spelling, every snapshotted global-symbol
name, and every rendered direct-callee name; it keeps the first available
spelling and gives any genuinely distinct collision a deterministic `_N`
suffix. Reserving the non-locals prevents a generated `value_1` declaration from
capturing an existing `value_1` global access or direct call. The chosen spelling
is keyed by HighVariable and used by every body reference path as well as its
declaration; existing parameter, user/debug, Ghidra-style, global, and callee
names remain authoritative.

A suffix must reach every high that prints the renamed object, not only the one
that kept the declaration line. So each high the walk declares through another
records that other high as its owner, and before suffixing, every owner chain is
followed to the declaration that finally survived
(`printc.rs (PrintC::settle_local_name_aliases)`); body references then read that
declaration's spelling (`printc.rs (PrintC::emitted_high_name)`). The owners are:
the survivor of every collapse above; for a struct piece (a by-value struct
argument rebuilt from registers has no declaration per field), the root in its
VariableGroup; for a scalar partial view, the high in its VariableGroup that
covers the whole Symbol at full width (`printc.rs (owner_in_group)`); and for an
`&symbol` reference, the storage high bound to the local Symbol it points at
(`printc.rs (reference_owner)`). An owner is never a global's high, and a
reference with no local Symbol, which is a reference to a global, has no owner,
so a global's accesses keep the global's name even when a local of the same
name is suffixed. A piece, a partial view and a reference each point at a high
of another kind (a root, a full-width whole, a storage high), and a collapsed
declaration points at one that survived the same collapse, so a chain never
revisits a high; if one did, its highs would keep their own names rather than
borrow another's. Without the
owners, a local struct named like a global was declared `obj_1` while its field
stores still printed `obj.a = ...` and wrote the global, a stack slot declared
`perf_ret_1` was still read as `(int4)perf_ret`, the global, and after a rename
gave two stack slots one name `&v2` kept printing the other slot's address. An
owner always carries the name of the high that points at it, so nothing changes
unless the owner is suffixed.

The name allocator stores each spelling once, either reserved for a future
declaration or assigned with its next suffix counter. It uses only keyed lookup;
the caller's declaration order, never hash iteration, decides who receives each
name. This replaces separate reserved-name, used-name and suffix-counter maps
without changing the first-free-suffix rule.

Duplicate-name counting borrows the declaration strings and releases those
borrows before suffix assignment mutates names. The allocator consumes borrowed
names directly and owns its reserved keys, without an intermediate string-copy
vector. Rendered-signature deduplication likewise observes only set membership;
caller order determines which declaration is retained.

Partial covers of a mapped scalar are suppressed only when another
HighVariable with the same name actually represents the whole storage: its
first member is non-constant, starts at symbol offset zero, and has the symbol's
full width (`printc.rs (high_name_has_scalar_whole_sibling)`). A constant
`PTRSUB` offset bound to `&local` also carries the symbol's name and full width,
but its declaration is filtered as an address reference; treating that constant
as the whole sibling would suppress every real partial and leave `local` used
without any declaration. When no whole storage high exists, the partials reach
the symbol-keyed collapse above, which retains one declaration for the shared
name.

The symbol step is what makes the collapse total for a *mapped* slot. The line
step alone left one stack slot declared twice under one name with two types
whenever two of its live ranges did not merge and recovered different types
(DIV-52), which is not compilable C and which no rendered-line key can catch.
No collapse can remove the last declaration of a referenced name: the symbol
step requires the identifier to match, the line step requires the whole line and
the object to match, and the overlap step requires a declared unique whole owner. `option
dedupvardecls off` restores the one-line-per-HighVariable behavior for the two
option-controlled collapses; overlap-owner collapsing and collision suffixing
remain active because unique, correctly bound C identifiers are an output
validity invariant rather than a presentation choice.

**(kuna) declorder — the order the declarations print in.** The collapses
and the suffix allocation above walk the locals sorted by name, a plain string
sort under which every two-digit name lands between `v1` and `v2`: a function
with eleven numbered locals declared `v1, v10, v11, v2, ..., v9`. Once the
final spellings are known, and only then, the option `declorder` (P9
`naming-policy`, default `natural`) reorders the surviving declarations
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_declorder.rs (order_decls)`).
`natural` compares two names character by character, except that where both
have an ASCII digit run at the same position the runs compare by numeric
value: leading zeros dropped, then the shorter run first, then digit by digit,
so no run is too long to compare. Two names whose runs differ only in leading
zeros fall back to plain string order, which keeps the order total and agrees
with name equality (`kuna_declorder.rs (natural_cmp)`). The same eleven locals
then declare `v1, v2, ..., v9, v10, v11`, the order IDA declares its numbered
locals in. Because the reorder runs after the collapses and the suffixes, the
choice of which declaration survives a collapse and which spelling takes a
suffix is the name-sorted one either way; only the order of the declaration
lines changes. The reorder applies to angr-style names, the default
`namestyle`: Ghidra-style names carry hexadecimal offsets (`local_1c`,
`uStack_a8`) that a decimal comparison would scramble, so under
`namestyle ghidra` the declarations keep the string order. `option declorder
name` keeps the string order everywhere.

## 9.4 Strings & comments

**String literals.** A constant pointer whose target type is a character type
triggers the string probe at the leaf push (§9.2): resolve the constant to an
address in the default data space, require the location to be **read-only**
in the global scope (writable data may have changed since load — refuse to
print a literal), then ask the string manager for decoded bytes and emit the
escaped, quoted literal — with an `L` prefix for wide characters and, when the
literal was clipped, the terminator `..." /* TRUNCATED STRING LITERAL */`
(`printc.rs (PrintC::push_ptr_char_constant_ir, PrintC::print_character_constant)`).
On any refusal the constant falls back to the ordinary integer render, so a
wrong guess costs readability, never correctness. The manager itself —
`decompiler/crates/kuna-decomp/src/p9_emit/stringmanage.rs
(StringManagerUnicode)`, one shared instance per Architecture with a
2048-character budget — pulls loadimage bytes 32 at a time until it finds a
character-width-aligned NUL (no terminator within budget, or unreadable
memory ⇒ not a string), validates the whole buffer as UTF-8/UTF-16/UTF-32 by
element width (any invalid codepoint or unpaired surrogate rejects the entire
literal), re-encodes to UTF-8, and caches the result — including negative
results — keyed by address and the complete decode mode (character width plus
opaque-string status), so one interpretation cannot supply the cached result
for another regardless of function-decompilation order. The decode mode is
marshalled with the result; legacy entries without it are not cache hits
(`stringmanage.rs (StringManagerUnicode::get_string_data)`). Rendering escapes per codepoint:
`printlanguage.rs (unicode_needs_escape)` classifies control characters,
separators, bidi markers, surrogates and private-use ranges as escape-worthy,
and `printc.rs (print_unicode)` emits the named C escapes then falls to `print_char_hex_escape`, which emits only `\x` (zero-padded to 2/4/8 hex digits by codepoint magnitude). Internal strings
(not in the loadimage) can be registered under a constant-space hash address
and resolve through the same cache.

When `globalarrayanchor` is enabled, `ActionConstantPtr` records its per-function
pass count for the P3 folding guard (§3.5). Reset activates this count only for
a scheduled action with the option on; functions without that action leave the
guard inactive. The fourth pass releases its hold on unresolved array-base
constants.

The probe's entry condition is a **type**, not a detected string boundary: the
manager reads from whatever address it is handed, so the whole question is
whether the constant arrived carrying a character-pointer type. Type inference
supplies that for a typed callee parameter, and for a constant that hits the
start of a detected literal `ActionConstantPtr` supplies it via the global
spacebase reference. (ida) The remaining case is a pointer into the **interior**
of a read-only character array — how a compiler that merges string constants
shares one literal's tail (`"coreutils"` is stored only as bytes 4.. of
`"GNU coreutils"`; `"%s"` as the tail of `"%s: %s"`). `ActionConstantPtr`
recognizes it — upstream deliberately relaxes its exact-hit requirement for
character arrays — but the reference it builds for an interior hit is a spacebase
`PTRSUB` plus an `INT_ADD` of the residual, and constant folding collapses the
pair straight back to the bare constant, discarding the type; the exact-start
case survives only because its residual is zero. Upstream repairs this later
(`RulePtrsubCharConstant` rewrites the reference into a typed constant); kuna
instead types the constant where the evidence already exists — the covering
symbol is a character-printable array, which is stronger proof than inspecting
the bytes — and leaves the exact-hit path untouched
(`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionConstantPtr)`). Everything after that is the ordinary probe, including its
fallback: if the address turns out not to be read-only, or the bytes do not
decode, the constant prints as an integer exactly as before.

**The Swift string object.** Swift passes a string literal of 16 bytes or more
(a shorter one is packed into the words themselves) as two words: its count with
flags, and an object word holding the literal's address minus 32, tagged in bit
63. When the tag is ORed in after a join, constant folding leaves the untagged
object as a bare constant. Large literals are 16-byte aligned, so that constant
is the start of, or a point inside, the literal stored before, and either arm
above would print that other literal's text. `ActionConstantPtr` therefore
leaves a constant as a number when
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_swiftstrobj.rs
(is_string_object)` holds: every use of it, followed through COPY, MULTIEQUAL
and INDIRECT, is an INT_OR with `0x8000000000000000`, and the 16 bytes 32 past
it are read-only, hold no NUL and read as UTF-8. It then prints as an address,
as the object already does when the tag folds into the same constant. A literal
address biased only after the join reaches an INT_ADD first, so it keeps its
literal and prints as `&v[-0x20] | 0x8000000000000000`. The check does not
consult the `sourcelang` fact: the shape it needs is specific to Swift, it costs
one use lookup on a constant that is not shaped like it, and a bytechunk image
carries no detected language.

**The zero-character literal.** The probe's accept test is the string manager's
`is_string`, and that answers yes for *any* read-only location whose first
character-width unit is a NUL: `stringmanage.rs
(StringManager::check_characters)` walks only as far as the first terminator, so
for a zero-length string it validates zero characters and can reject nothing.
A pointer into a binary blob that happens to open with a row of zeroes therefore
passes the probe and renders `p = ""` — a token that names no byte of the image,
in place of the address, which was the only thing in the statement a reader
could follow.

Emptiness alone is not the tell, though, and this is where a narrower rule goes
wrong: `setlocale(6,"")` is idiomatic C, and a linker that merges string
constants stores a program's only `""` as the tail NUL of some other literal, so
the empty string is *real* there and the address would be the worse render.
What separates the two is the evidence the emptiness test never looked at — the
bytes *past* the terminator. A genuine `""` is followed by the next literal in
the table (`00 00 00 65 72 72 6f 72 20 69 6e 20 72 65 67 75`, the `""` `nl`
hands `setlocale`); a blob pointer is followed by bytes no C string holds
(`00 00 00 00 00 00 00 00 00 77 df 77 ff fd ff 7f`). **(kuna) emptystrconst**
(always on, `decompiler/crates/kuna-decomp/src/p9_emit/kuna_emptystrconst.rs
(declines_literal, reads_as_string_data)`) reads sixteen bytes at the constant
and declines the literal only when the escape walk emitted no characters *and*
those bytes positively contradict string data: skip the terminator run, walk the
next run up to its NUL, and reject if any byte in it is outside printable ASCII
and `\t`/`\n`/`\r`. The constant then falls through to the ordinary casted-hex
print. It is a falsification test on purpose, so everything it cannot judge keeps
the upstream literal — a window of nothing but NULs (padding at the end of a
section), a run that reaches the window's end still spelling text, an address
whose neighbourhood is unreadable, and of course any literal with even one
character of its own (`"\n"`, `"%"`). Only the first run after the terminator is
judged: `du`'s `fts_alloc(sp,"",0)` opens the table `"" "." ".."` and keeps its
quotes even though relocation bytes follow four bytes later. Turning the option
off restores the empty literal in every case. What
this does **not** repair is the reason the blob pointer carried a
character-pointer type in the first place: it shared a merged live range with a
genuine `char *` parameter (§6), and the probe is doing what it is supposed to do
for a `char *` constant once that type is established.

**An indexed table is a literal only when the index stays inside it.** With
`elemptr` on (05-types §5.2), a character-pointer constant that is the base of a
`PTRADD` indexed by a computed value is probed with the index's largest value
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_elemptr.rs
(literal_index_bound)`): a zero-extended byte is at most 255, a mask is at most
its mask, an unsigned remainder is less than its divisor, and anything else is
unbounded. `push_ptr_char_constant_ir` keeps the literal only when that bound is
at most the literal's character count — its NUL is the last byte still inside it
— because the C `"..."[x]` reads the literal, not the image. A table the string
probe accepts as text ends at its first zero byte and the table does not: findutils'
and tar's `get_date` parsers index bison tables (`yycheck`, `yytable`) that printed as `"\x05"[v0]` and a 110-byte
escape string indexed by the parser state, and coreutils `sort` indexes a
256-byte table whose first byte is zero, which printed `""[*v15._0_8_]`. So an
unbounded index declines the literal too. The bound is consulted only for a
constant `elemptr` itself typed (`Funcdata::kuna_elemptr_typed_constant`): a
character array another pass already recovered keeps the spelling it had
(`sort`'s `"CCc"[v21]`, `tar`'s base64 alphabet, `&" %s"[v0]`). A declined
literal falls through to the address, and so to the array name `globalref` gives
it (§9.9). A constant whose character-pointer type comes from `elemptr` alone —
it reaches, through copies and merges, a pointer the rule typed or a callee's
parameter the rule typed and stated, and nothing reads it as a C string — never
prints as a literal (`kuna_elemptr.rs (reaches_element_pointer)`, 05-types
§5.2): the reader indexes the bytes and may take more than a literal ending at
the first zero byte holds. The upstream symbol path (a read-only character-array symbol) does
not consult the bound.

**A character pointer the probe declines is still an address.** When the bytes
at a `char *` constant do not decode as a string — the GB18030 quote glyphs
gnulib's `gettext_quote` returns (`a1 07 65 00`) are the common case — the
constant falls through to the pointer arm's casted-hex print, and with
`globalref` on (§9.9) to `&dat_<addr>` declared `char`.

**Comments.** Comments reach the output through the P0 knowledge plane, never
inline in the IR: analysis passes call `decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(Funcdata::warning, Funcdata::warning_header)` — buffered per function, then
flushed by the decompile drive into the Architecture-wide comment database
`decompiler/crates/kuna-decomp/src/infra/architecture.rs (CommentDatabase)`
with byte-exact de-duplication (same function, address, and text ⇒ dropped),
so re-decompilation never doubles a warning. At print time
`printc.rs (PrintC::setup_comments)` loads the function's comments into the
sorter `decompiler/crates/kuna-decomp/src/p9_emit/comment.rs (CommentSorter)`,
which bins each comment by the basic block containing its address and orders
it against the block's ops; the body emitters then interleave them — each
statement flushes the comments sorted before it (`printc.rs
(PrintC::emit_comment_group)`), and a construct that folds several blocks onto
one line (an `if` header) pre-flushes its whole subtree so no comment can land
mid-expression (`printc.rs (PrintC::emit_comment_block_tree)`), forcing the
pending `else if` brace when it does. Which categories display is a
`PrintContext` default (`printlanguage.rs
(PrintContext::reset_defaults_internal)`): header + warning-header types
render as `/* ... */` lines above the prototype, user and warning types inside
the body at the 20-column comment indent; a comment is marked emitted after
printing so overlapping windows never repeat it.

## 9.5 Pointer & array notation

**(kuna) arraynotation** — the second GH-558 decision (its registry row
records `ghidra-upstream` because the upstream *issue*, not upstream code,
motivated it; the implementation is kuna-original). A scaled pointer-add
(`PTRADD`) has three renders, decided at `printc.rs (PrintC::op_ptradd_ir)`:
inside a load/store context (the `print_load_value`/`print_store_value`
modifier is set, i.e. the pointer is being dereferenced) it is always the
subscript `base[index]` — that is upstream behavior and not optional; a
*standalone* PTRADD — the address value itself, passed to a call or stored —
is upstream `base + index`, and kuna's `option arraynotation` (default **on**,
DIV-2 lineage; option struct in
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_arraynotation.rs
(OptionArrayNotation)`, the flag on `printc.rs (PrintCOptions)`) renders it
`&base[index]` instead, keeping the element-typed reading — implemented as
two ordinary RPN tokens (address-of wrapping a subscript), so the surrounding
expression parenthesizes through the normal §9.2 precedence predicate. The
display-side relatives follow the same philosophy — a
symbol-mapped array access renders `name[index]` with the index in its
natural base, and a spacebase reference to a mapped local renders `&a` /
`&myval.b` through the PTRSUB symbol markup (§9.2's partial-symbol walk).
Flip `off` for consumers that diff against raw pointer arithmetic
([docs/options.md](../options.md)); the toggle is per-render and pure
presentation.

## 9.6 Alternate languages

**(kuna) The output-language plane.** The C++ tree kuna was ported from selected a
back-end through a `PrintLanguageCapability` registry over a three-level hierarchy
(`PrintLanguage` → `PrintC` → `PrintJava : public PrintC`); the port flattened
that into one concrete `PrintC`. kuna re-erects the seam by **parameterizing** the
single emitter rather than growing a second one: `PrintC` carries one `out_lang`
field, and every language-varying site reads a `&'static` policy object through
`printc.rs (PrintC::lang)` instead of naming a `keywords::`/`tokens::` constant.
The RPN driver, the op emitters, `parentheses`, the cast plumbing, the comment
sorter and the markup back-end are shared verbatim — there is no duplicated
emitter, which is what keeps one implementation of "emit an `if`" as languages are
added.

Three artifacts make up the plane, all in
`decompiler/crates/kuna-decomp/src/p9_emit/`:

- **`kuna_lang.rs`** — `OutLang` (the selector), `LangProfile` (the surface
  vocabulary: the keyword and punctuation spellings the emitters use, plus the
  `OpToken`s whose *spelling* varies; the ~40 arithmetic/comparison/shift tokens
  are identical in every language kuna targets and stay in `printc.rs (tokens)`),
  and `LangCaps` — **what the emitter is allowed to produce**. `LangCaps` is what
  lets a language that cannot express a construct never be handed one, instead of
  the operator being asked to flip the kuna rendering defaults that would produce
  it (`truthycond`'s implicit-bool condition, `braceelide`'s braceless body,
  `condfold`'s comma operand, `nullprinting`'s `NULL`). Its load-bearing member is
  `switch_captures_break`: a C `switch` captures a bare `break`, which is why
  `p8_structure/kuna_loopbreak_recovery.rs` legitimately retags a
  goto-to-switch-exit as `f_break_goto` (§8.3); a language whose switch does *not*
  capture `break` must re-resolve that scope or emit a jump to the wrong place.
  A direct case edge marked `f_break_goto` is precisely an empty switch-exit
  arm. `kuna_langrust.rs (PrintC::emit_match_arm_rust)` emits its pattern and
  empty body without a transfer statement. Rust leaves the match naturally;
  a bare `break` would instead leave an enclosing loop or fail to compile when
  there is no loop. Shared case labels retain their common empty arm. Other
  case transfers and breaks emitted inside actual loop bodies retain their
  existing handling. This corrects Rust emission without changing C or Go
  output, the recovered control-flow graph, or the option catalog.
- **`kuna_langtypes.rs`** — `TypeSpeller` and `SpellCtx`. Type *recovery* (P5) is
  language-independent; only the spelling differs, and it lives in the printer for
  the reason `kuna_ctypes.rs` records: `Datatype::hash_name` makes the registered
  name determine the type id, so renaming the interned core types would break the
  Ghidra wire protocol. `SpellCtx` is the former `RealTypeCtx` — `Copy`, already
  threaded through every declarator chokepoint — now also carrying the language, so
  the free-function declarator family reaches its speller with no new parameter.
  `TypeSpeller::declarator` is documented as `<front><name><back>` rather than
  promising a meaningful `back`, because the front/back split is a C-ism: C
  declarators wrap the identifier (`int4 (*a)[1]`) where other languages' types are
  pure prefixes.
- **`p4_calls/kuna_langabi.rs`** — `LangAbi`, the ABI seam. It owns one decision,
  consulted by the Rust prototype emitter: which `extern` a signature declares.
  Rust declares `extern "C"` exactly when the prototype is variadic (rustc admits
  a C-variadic on nothing else) and otherwise nothing, which means the
  unspellable default `extern "Rust"`. Chapter [04](04-calls-and-prototypes.md)
  explains why the axis is thin and what a third language would add.
- **`kuna_langc.rs`** — `CSpeller`, the c-language policy object. It carries the
  declarator algorithm transcribed from `pushTypeStart`/`pushTypeEnd`/
  `buildTypeStack` and the `realtypes`/`ctypes` relabelling (DIV-5/DIV-6), moved
  verbatim out of `printc.rs`, which keeps thin dispatchers.

  C declarator modifiers are consumed outermost-to-base around the identifier.
  A pointer prefixes the declarator; a later array postfix groups the complete
  accumulated declarator before appending its suffix.  Thus a pointer to an
  array is `T (*p)[N]`, an array of pointers is `T *p[N]`, and deeper
  pointer/array alternations preserve the same precedence instead of moving only
  the nearest parenthesis.  Casts, parameters, locals, members, typedefs, and
  exported type strings all share this speller. The internal postfix builder is
  generic enough to obey the same rule for a function suffix, although current
  `Datatype` traversal supplies pointer and array modifiers only.

  Every declaration places both halves around its name, because the front of a
  pointer-to-array declarator (`T (*`) is not a type on its own.
  `TypeSpeller::type_name`, the declaration-position spelling, therefore returns
  the pair too, with an empty back for everything but a C pointer whose
  declarator needs one. A cast or an exported type string is `<front><back>`
  (`T (*)[N]`); a parameter or a struct member is `<front><name><back>`; a local
  is `<front><name>[ [count]]<back>`, so an array of pointers to arrays keeps its
  count inside the group (`T (*v [2])[N]`); and a return type puts its front
  before the function name and its back after the parameter list
  (`T (* f(int x))[N]`). The rendered-line collapse of §9.3 keys on the back as
  well, so two locals differing only in it both survive.

The invariant that makes the seam free: every `LANG_C` field **is** the constant
it replaces, asserted field-by-field — and by pointer identity for the tokens,
since `printlanguage.rs (parentheses)` decides parenthesization with `ptr::eq`.
Reading the C profile therefore produces the identical token, so introducing the
plane is a byte-identical rewrite and `docs/baseline.json` is never re-pinned.

**(kuna) The rust-language back-end.** `option setlanguage rust-language` selects
it (`p0_knowledge/options.rs (OptionSetLanguage)`, the upstream selector, which
now rejects a name no back-end claims rather than silently keeping C). The
recovered function is not re-analysed: the same `Funcdata`, the same types, the
same structured block tree render through a different profile. Three files carry
it: `p9_emit/kuna_langrust.rs` (the profile, the capability record, the three
`OpToken`s whose spelling or precedence differs, and the emitters for the shapes
that are not C's), `p9_emit/kuna_rusttypes.rs` (the speller), and the
`LangForms` matches in `printc.rs` that choose between them.

What differs, and why each is a language fact rather than a preference:

- **Signature** `unsafe fn n(mut a0: T) -> R`. `unsafe` because a decompiled body
  dereferences raw pointers, and an `unsafe fn`'s body carries them with no inner
  block; `mut` on every parameter because a decompiled body assigns to its
  parameter slots and the recovery does not distinguish the ones that do. A unit
  return is omitted rather than spelled `-> ()`.
- **Declarations** `let mut n: T;`, with an array count folded *into* the type
  (`[T; N]`) rather than trailing the identifier.
- **Types** `i8`..`i128` / `u8`..`u128` / `f32` / `f64` / `bool` / `*mut T` /
  `[T; N]` / `()`. A recovered text byte spells `u8`, never `char` — a Rust `char`
  is a 4-byte Unicode scalar with a validity invariant that a decompiled byte does
  not carry. A declared `signed char` (chapter 01) is not the target's text type
  and spells `i8`, so `c as i64` sign-extends; its byte constants print as
  numbers, since `b'a'` is a `u8`. A width Rust cannot name (3/5/6/7, x87's 10) spells `[u8; N]`, which
  is *more* faithful than C's `undefined3`: it names the storage exactly and does
  not claim to be a scalar.
- **Integer widening** remains explicit: Rust has no implicit C integer
  promotions, even when a wider arithmetic operation consumes the result.
  `p9_emit/kuna_rustextend.rs` interprets signed core text storage at its
  signed integer width before `INT_SEXT` widens it. A byte stored as `u8`
  therefore extends through `as i8`, preserving negative byte values without
  changing text declarations, pointer pointees, or return signatures. Narrow
  arithmetic stays inside that interpretation so its original truncation occurs
  before widening. Zero extension retains unsigned interpretation.
- **Recovered composite names** are spelled in *type* position rather than
  flattened to an identifier. A composite carries whatever spelling the debug
  info recorded — `Result<u8, u32>`, `Vec<u8, alloc::alloc::Global>`,
  `(u8, u32)` — and every character in those is legal Rust type syntax, so the
  identifier sanitiser would turn `Result<u8, u32>` into `Result_u8__u32_` and
  discard the one thing the reader wanted. What falls outside the type grammar
  (a DWARF `{closure#0}`, a codegen-unit suffix) still collapses to `_`, and a
  name whose brackets do not balance falls back to the identifier sanitiser
  whole, because a stray `<` would swallow the rest of the declaration.
- **Names** are rendered as Rust *paths*, not flattened into identifiers. `::` is
  legal wherever a name is used — a call, a static — because that position takes a
  path; only a `fn` *definition* needs a bare identifier, so it takes the last
  component and the full path goes in a comment directly above. Flattening `::` to
  `__` everywhere (what a naive identifier sanitiser does) discards the module
  structure for nothing and produces `alloc__vec__Vec__resize` where
  `alloc::vec::Vec::resize` is both valid and what a reader expects.
- **Operator precedence** comes from a declared ladder, not from per-token
  numbers: `LangProfile`'s `PrecLadder` names each tier once, in order, with its
  rank. A language remaps only the tokens whose tier it MOVES — everything else
  keeps the ported C table's number — so the ladder must speak the same numbers
  the table does, and a test asserts that any tier a language leaves in place
  keeps C's rank exactly. Rust moves four: `& ^ |` sit ABOVE the comparisons where
  C puts them below, every comparison shares one non-associative tier where C
  ranks relational above equality, and `as` gets a tier of its own between the
  multiplicative and unary operators. The first of those is why the ladder is
  declared rather than hand-numbered — it changes what `a | b == c` *means*, so
  getting it wrong is a silent wrong answer rather than a syntax error, and
  hand-numbering eleven tokens is precisely how that happened once already.
- **Casts** `x as T`, which inverts the operand order relative to C's `(T)x`;
  every cast site brackets its operand with `push_cast_open`/`push_cast_close`
  instead of emitting the type inline. The `as` token additionally sets
  `OpToken::paren_before_angle`, because `x as i32 < 5` parses `i32 <` as the
  start of generic arguments and precedence alone cannot express that.
- **Loops** `loop { }` for the infinite form, `while c { }` with no parenthesised
  condition, and `loop { body; if !(c) { break; } }` for the bottom-tested one.
  A condition carrying statements — what C renders as a comma expression — becomes
  Rust's block expression `while { stmt; c } { }`. The C `for` header is not
  reached at all: `analyze_for_loops` is gated on `LangCaps::c_for` at the
  `ArchContext` copy, because the reroll physically MOVES the initializer and
  increment and rendering that as a `while` would drop them, while moving them
  back at print time would let a `continue` skip the increment.
- **Multi-way branches** `match v { A | B => { … } _ => {} }`. Arms do not fall
  out, so C's explicit `break;` is dropped; a `match` on an integer must be
  exhaustive, so a `_` arm is synthesised when the recovered switch had no
  `default`; and a wildcard must come last, so the default arm is hoisted (safe,
  because the remaining patterns are disjoint integer literals). Multi-label arms
  are free — `emit_switch_case` already enumerates one `case N:` per jump-table
  index for a shared block, and the same list joins with ` | `. Each pattern is
  the label C prints, signed to the scrutinee's type and masked to its width,
  since rustc rejects a pattern outside that type's range. Note the ordinary
  `case A: case B: body` shape is ONE recovered case with two indices, not a
  fall-through chain.
- **Selection expressions** the `iteregion` recovery renders `dest = if c { A }
  else { B };`. Rust's `if`/`else` is an expression, so this is a *better* form
  than C's `?:`, not a lost one — the passes stay on.
- **Returned Rust Option condition.** `p9_emit/kuna_rustoption.rs` uses the
  locked direct-call output prototype and imported `VariantLayout` for a
  complete AMD64 Rust `Option<u64>` scalar pair in RDX:RAX. It requires the
  eight-byte tag at offset zero and the payload at offset eight, along with
  distinct, recorded `None` and `Some` discriminants of zero and one. In a
  simple structured if, an equality test of the exact low return word becomes
  `if let ::core::option::Option::Some(_) = callee(...)` or the corresponding
  `None` pattern. Branch polarity and implied Boolean negation determine the
  pattern. The call and each intermediate must have just their one expected
  reader. The constructor path is absolute, and the whole call is evaluated
  in the same condition with the original branch bodies. Explicit prototypes
  retain priority. Unresolved or indirect calls, different layouts, narrowed
  or shared results, and absent DWARF keep the ordinary condition rendering.
- **Named reference Option condition.** The independent
  `p9_emit/kuna_rustoption_niche.rs` path corrects the null test of a named
  AMD64 Rust `core::option::Option<&u64>` input. The imported `VariantLayout`
  must describe an eight-byte union, an eight-byte discriminator at offset
  zero, a fieldless `None` selected by zero, and the default `Some` containing
  exactly one eight-byte pointer to an unsigned eight-byte integer at offset
  zero. The complete declared input, mapped symbol and payload types must
  agree with exactly one live prototype parameter at the same physical
  address and width. Relative pointers and hidden or indirect parameter
  storage are refused. The union scorer's read-facing choice of `Some` is
  not an owner type.
  A nonvolatile, nonpersistent input with one high-variable instance and one
  reader can become `if let ::core::option::Option::Some(_) = value`, or the
  qualified `None` pattern. The final equality/inequality, bounded implied
  Boolean negation chain and branch polarity select the pattern; each
  intermediate has only its expected reader. The emitted owner name follows
  ordinary explicit renames. Keyword names and names the current Rust
  variable-token path would sanitize are refused. The rule changes
  only the condition spelling and retains both branch bodies. It does not
  infer an Option from a pointer or integer. Explicit parameter types remain
  authoritative; absent metadata, other languages, aliased or partial names,
  shared inputs, consumed payloads, saved conditions and other layouts keep
  their existing rendering. Single-word returned Options and construction of
  Option values remain separate from this named-input path and from the
  tagged scalar-pair rule above.
- **Literals** no `U`/`L`/`LL` suffixes (Rust infers the literal type, and naming
  a width here would assert one this site does not know); `b'a'` for a 1-byte
  character constant with a printable spelling and the integer otherwise, since
  Rust has no `'\xff'`; and a string body escaped with Rust's set, which has no
  `\a`/`\b`/`\v`/`\f` and in which a single quote must be BARE — `"PCRE\'s"`
  does not tokenize.
- **Three kuna rendering defaults are suppressed by capability, not by asking an
  operator to flip them**: `truthycond` (DIV-37) would emit `if x` on a `u32`,
  `braceelide` (DIV-38) would emit a braceless body, and `nullprinting` (DIV-35)
  would emit `NULL` (Rust spells it `core::ptr::null_mut()`). `condfold`'s comma
  operand has no Rust form either and is refused the same way.
- **Constructed null expressions** use `printlanguage.rs (TagType)`'s
  `LiteralToken`. `printc.rs (PrintC::emit_atom)` emits that final Rust spelling
  through the same variable-markup path, preserving the operation and varnode
  associations while keeping the parentheses in `core::ptr::null_mut()`.
  Recovered variable names, including enum constants, still pass through the
  identifier speller. The tag preserves this distinction for both constant
  and variable highlighting. C and Go null atoms keep their existing tags.
- **What Rust cannot express** is marked, never silently emitted. The structurer
  manufactures `goto`s as its escape hatch and Rust has no form for one that is
  neither a `break` nor a `continue`; those render as a comment plus a **diverging**
  `panic!("kuna: unstructured goto to <label>")`. Diverging so the document still
  type-checks in any position, loud so a reader cannot mistake it for a
  translation, and greppable because that count over a whole-binary render IS the
  quality number for this back-end — exactly what `gotoreduce`,
  `ifelseflatten` and `crossjumprevert` reduce. A genuine switch fall-through gets
  the same treatment: resolving it needs the next arm's body duplicated, which is
  a block-graph edit and not a printing decision.

The contract is **`syn::parse_file` validity, not `rustc` compilation**, and
`kuna-console/tests/verify_outlang_rust_syntax.rs` enforces exactly that by
parsing the emitted document. Decompiled output calls functions that have no
definition, `CARRY4(a, b)` has no Rust spelling, and `[u8; 3]` does not do
arithmetic; making the output compile is a separate and much larger project.

**The marker is reported, not only emitted** (GH-668). A body whose jump became a
`panic!` is a translation up to that jump and not past it, so a consumer that
reads only the exit code, stderr and the `error` field used to be told a lossy
render was a clean one. Two channels carry the fact now. Every surface that
renders a function names it on stderr in one line — the count, the function, and
the two ways out (`--language c`, which spells the jump as a real `goto`, or a
P8 structuring option that removes it) — and every per-function JSON record
carries `unstructured_gotos`, which is `0` on a C render and on a Rust one with
nothing lost. The **verdict does not move**: exit stays `0` and `error` stays
`null`, because the rest of the body is usable output and a caller that already
treats success as "there is code here" is not wrong.

Both channels count occurrences of `UNSTRUCTURED_GOTO_MARKER` in the *rendered
text*, exported from `p9_emit/kuna_langrust.rs` beside the printer that builds
the marker from it. Counting the text rather than the emitter is what makes one
mechanism serve every surface: `kuna decompile` drives `decomp_dbg` as a
subprocess and would never see an in-engine counter, a `--jobs` worker ships
framed records across a pipe, and the WASM front-end holds only the document —
but all of them hold `code`. The matched text includes the marker's unescaped
`"`, which a Rust string literal in the decompiled program can never contain
(the printer escapes an interior quote), so program data cannot inflate the
count. The switch fall-through marker is a comment with no diverging call and is
deliberately outside this count: it is a different lossy construct, and naming
one number `unstructured_gotos` that meant two things would be worse than
reporting the one.

**A function's warnings are recorded as the printer writes them.** Each
per-function JSON record carries `warnings`, taken from the engine's warning
store rather than read back out of `code`. `p9_emit/kuna_functionwarnings.rs`
holds one record per warning a render wrote: the address the engine indexed
it at, its stored text, and the line of the render holding its comment. The printer records one wherever it writes a
warning: `printc.rs (PrintC::emit_comment_func_header)` for a `warningheader`
comment, at the function's entry; `printc.rs (PrintC::emit_comment_group)` for a
comment whose type is exactly `WARNING`, the type `Funcdata::warning` stamps, at
the instruction it was indexed at; `printc.rs (PrintC::flush_eol_warnings)`,
which gives every warning collected under `warnstyle inline` the line it
appends them to, so the warnings joined into one `// a, b` comment keep an
address each; and the shell a body without structured blocks prints
(`structured blocks unavailable`, or `decompilation failed` on the console's
text surface), which has no address. A comment of any other type never reaches
a record, whatever it spells: an `--assert comment` (its type carries the user
bit), a declaration's storage comment, a DWARF line, the original name a Rust or
Go render keeps above the prototype. Only a plain render records; a markup pass
over the same function keeps the plain render's records, and
`printc.rs (PrintC::take_warnings)` rebases their lines onto the trimmed `code`
as `take_pointer_arguments` does. The edits made after printing (the cookie
return rewrite, pointer-argument casts, the `--jobs` structure renames) keep
every line where it was, so each record's `line` holds its comment. The
records ride `FuncResult::warnings` across the `--jobs` wire and the result
store, and each address is mapped to the target's address units as
`line_mappings` is. `kind` is the kind of an engine stem the slugs leave whole
(`STEMS`: decode failures, flow truncation, out-of-bounds and unmapped flow,
unrecovered jump tables, declined structuring, locals read and never set), else the slug
`printc.rs (warning_slug)` gives the text, less its ` xN` count, so a slug added
there is a kind at once; else a kuna warning's producer tag, else `other`.
`message` is the stored text less its `WARNING: ` marker. Both warning styles
give the same records but for `line`. The verdict does not move here either;
`error` stays reserved for a failed function.

**A whole-program run counts the functions that hit bad instructions.** A body
cut short by bytes that do not decode is still a decompiled function, so a run
decoded in the wrong mode reports no failure.
`decompiler/crates/kuna-console/src/project.rs (FuncResult::hit_bad_instruction)`
reads the same records: a function counts when one of its warnings has kind
`bad-instruction`. The
`decompile-all --json` document carries the count as `bad_instruction_functions`
and the `decompile-project` completion line as `N ran into bad instructions`,
both only when it is not 0, so a clean run's output is unchanged. The verdict
and the exit status stay as they were.

Go integer stores use `p9_emit/kuna_gostorevalue.rs` to match the rendered
pointer's pointee type. When both source and destination are signed or unsigned
integers of the same one-, two-, four- or eight-byte width with different
signedness, the value receives an explicit destination conversion. The guard
compares integer metadata without constructing type-name strings. This
preserves its stored bits while satisfying Go's assignment rules, including
field, plain-pointer and indexed destinations. The pointer and value are each
emitted once, with the original expression modifiers. Floating, boolean,
pointer, opaque and width-mismatched values retain their existing handling;
this conversion does not reinterpret their representations. It also does not
change local partial-field assignments, which use a separate emission path.

Two surfaces refuse the language rather than half-honouring it. `kuna-ghidra`
pins its Clang token-markup document to C (`process.rs`), because that document
is consumed by Ghidra's C token model and Rust text in C token slots is a GUI
regression. `kuna decompile-project` errors, because its `.c`/`.h`/`.asm` export
is C-shaped end to end.

**Verified Go pairs.** `p9_emit/kuna_gopairreturns.rs` renders the pair-result
metadata imported by `godwarfsig` when that option is on (formerly also gated by
the `gopairreturns` option). With it off, call emission bypasses the pair adapter
and projection dispatch before inspecting any call contract.
Every consumer verifies the full two-field, 16-byte, eight-aligned integer
layout against its language facet; a name prefix or an ordinary two-field
record is insufficient. `SpellCtx` shares the enabled architecture's type
factory without copying its metadata table. Function declarations and function
pointer types use the same `(int64, uint64)`-style result spelling. Local
storage remains an anonymous struct with named result fields.

A statement call assigns both fields from one invocation. An implied call
passes its two results as the sole arguments of a function literal returning
the struct; the original call evaluates outside that literal's parameter
scope, so generated parameter names cannot capture caller identifiers. Returns
project a stable local's two fields, forward a matching pair call directly,
or use the inverse function literal to evaluate any other joined expression
once. PIECE constructs the struct from its low and high eight-byte operands,
with explicit scalar conversions where required. A verified pair cast of an
implied eight-to-sixteen-byte zero extension constructs the low field and a
zero high field, including a wholly zero pair. A 16-byte left shift by exactly
64 bits instead constructs a zero low field and takes the input's low word.
Go reads that word from validated pair storage or a materialized 16-byte local;
it does not apply an integer shift to a byte array. The selected input is
read once. Other shift amounts, volatile values and unproven storage retain
the ordinary emission path. An opaque 16-byte integer or byte carrier from a
call, load or materialized local may also feed a proven pair. Go passes that
carrier once into a function literal that reads its two words; C uses a
compound union value with the proven pair layout. A call may have an opaque
16-byte return type, or an unlocked unresolved prototype with an existing
16-byte result varnode. The latter retains the recovered result width even
when the provisional prototype still says void. A locked void return or an
already typed pair does not qualify for this conversion.
These adapters avoid an invalid direct conversion between a byte array or
128-bit integer and the pair struct. Existing field extraction
and partial stores retain their ordinary struct semantics. An eight-byte
SUBPIECE at offset zero or eight projects the corresponding validated field,
including from an implied indirect call, and converts signedness at the scalar
field rather than casting the whole struct to an integer. Conversion between
two verified full-width pair layouts with different signedness passes the
source once to a function literal. The literal converts each field to the
target's integer type in order, preserving both physical words through
returns and assignments. This conversion requires the existing pair facets
on both types and a complete nonvolatile value.
If call-output extraction instead narrows a field to fewer than eight bytes, the shared
integer field renderer preserves that width, including a narrowed second
result from a callback, without evaluating the call twice. If call-output
trimming has already reduced an amd64 ABIInternal call to one eight-byte
register, an exact RAX/RBX storage match selects the first/second result from
the single-evaluation adapter. C and Rust make the same projection directly
from the ordinary struct-valued call while both import options are enabled.
A callee's two-result type alone does not turn
that narrowed output back into a whole struct. Operation and
variable associations remain attached to the recovered expressions. C and
Rust continue to render the ordinary proven struct; with either import option
off, their previous output is unchanged.

**Go output (`outlang go`).** `p9_emit/kuna_langgo.rs` adds a Go profile and type
speller to the shared RPN and block printer. `outlang c|rust|go` is a cataloged
alias of `setlanguage`; the engine default is C and the CLI automatic policy is
unchanged. Explicit Go selection applies to any input language. Function names
are legal Go identifiers with the original qualified symbol in a comment;
invalid names, keywords, predeclared names and the generated helpers' `math`/`unsafe`
package names use an injective byte-hex escape, including escaping
the escape prefix itself. Locals, parameters and member tokens use the same rule.
Same-package call references omit that package qualifier. For Go source images,
`p9_emit/kuna_gopackage.rs` also resolves the current function's package for
record type spelling: `main.scale` uses `*point` for `main.point`. The context
reaches nested pointers, arrays, local declarations and conversions. Import-path
dots, method receivers and generic function arguments do not alter the package
boundary. Only a simple type identifier with the exact package prefix is
shortened; external and compound type names retain their existing spelling.
This per-document context never renames the interned type and is cleared for
other source or output languages.

A proved pointer receiver uses the first imported parameter as the Go
receiver, keeping its original name, type and RAX storage. The remaining
formal and result keep their original ABI positions. A same-package direct
call with that exact target, matching prototype, and both full-width
operands uses the Go method expression `(*T).Method(receiver, argument)`.
If an emitted parameter or local shadows `T` and the first operand's
declaration proves it is a pointer to that exact named type, the call uses
`receiver.Method(argument)` with the original receiver evaluated once.
An explicit name or prototype, a different target, or a call-site override
keeps the ordinary declaration or call renderer. C and Rust use the same
physical prototype and operand rendering as before.

Go integer and float names retain the recovered byte width. Unknown or unusual
widths use `[N]byte` storage rather than assert a different integer size. Arrays
use `[N]T`, pointers use `*T`, void/opaque pointers use `unsafe.Pointer`, and a
code pointer with a recovered prototype uses `func(...) T`. Signatures use
`func name(parameter T) R`, with no return type for void, and locals use `var`.
Variadic tails use the blank identifier so they cannot capture a source name.
This is a presentation of the recovered ABI: it does not infer missing Go
multi-results, receivers, strings, slices or interfaces.

Go's floating-point equality is false for unordered operands. In a
short-circuit conjunction whose first clause is a positive IEEE float32 or
float64 equality, the printer can omit a private second clause made solely
of negated NaN tests of those operands. Each tested value must match an
equality operand by SSA identity or identical constant bits. The fold admits
constants, materialized floating-point locals, register inputs, and proven
read-only float inputs. It requires a statement-free second clause and
preserves the first comparison and the enclosing branches. Implied operand
expressions, volatile values, ordered inequality, and guards of other
operands retain their existing condition.

`p9_emit/kuna_gopointerarith.rs` preserves the live pointer base of byte
arithmetic emitted as Go. When a pointer result or conversion contains an
integer addition with exactly one declared pointer operand, it emits
`unsafe.Add(unsafe.Pointer(base), offset)` followed by the required pointer
conversion. Both operands and the result must have the architecture's native
four- or eight-byte pointer width. A bounded chain of implied same-width
copies and casts may be removed to expose the addition and its operands.
The base must be a non-implied pointer value and the offset a named integer or constant;
volatile values, globals, annotations, effectful expressions, two-pointer
additions and other widths retain their existing handling. Negative constant
offsets use the signed interpretation of the native word, and named signed
offsets retain their type. No operand is evaluated twice. This avoids losing
Go allocation provenance by converting the pointer through an integer, while
leaving genuinely integer addresses on the existing conversion path.
This does not repair an unsupported artificial pointer member of a byte-array
carrier; that member retains its existing type error even when its surrounding
pointer arithmetic is corrected.
The diagnostic `nocastprinting` setting retains its existing behavior.

Go `PTRADD` can use a zero-offset `PTRSUB` that exposes the first element
of a fixed array. For an implied projection with equal-width byte-addressed
pointers and matching element width, the `unsafe.Add` base is the original
array pointer. Converting the address directly avoids dereferencing the
array and relies on Go's pointer conversion, since an array value has no
implicit pointer conversion. The original scale and enclosing load or store
still determine the byte offset and access. A pointer loaded from memory
remains a load and is evaluated once.

A Go record address at a positive byte offset before its first known field
uses the same `unsafe.Add` form for a named, complete record with a native
pointer base. The address keeps the original pointer and byte offset, and any
surrounding load or conversion still supplies its original width. The rule
does not create a field in padding or apply to a relative base, a direct
dereference already folded into a member expression, or suppressed casts.

`p9_emit/kuna_gobyteview.rs` makes bounded artificial members of byte-array
storage usable under Go output. A final unnamed piece covering the whole array
reads or writes the array value directly. A one-, two-, four- or eight-byte
integer piece uses `*(*T)(unsafe.Add(unsafe.Pointer(&path), offset))`, preserving
the named member/subscript prefix and the exact memory offset. This is an lvalue
for stores as well as a read. Its integer type follows the emitted Go value type,
so its signedness agrees with the surrounding assignment and operand conversions;
the facing IR type must independently qualify for the same kind of view.
The varnode and both value types must have the access
width, and the complete access must fit inside an array of one-byte unsigned or
unknown elements. Anonymous partial types of such arrays use their cached
unsigned or unknown stripped type. Negative or overflowing offsets, unsupported
widths, other containers, volatile or annotation values, address-position
accesses and pending casts keep their existing handling. An unknown scalar
carrying floating-point data also declines the integer view. This changes only
Go spelling; it neither changes the ABI nor infers source tuples. In particular,
an inferred two-word result remains `[16]byte`, with both words preserved.

`p9_emit/kuna_gobyteextract.rs` prints a scalar `SUBPIECE` of a whole named
local byte array as a bounded typed read. The local's actual declaration and
the Go value type must both identify the complete byte array. The source must
be explicit, nonvolatile and addressable; implied expressions, globals,
annotations and constants keep the existing handling. Integer results of one,
two, four or eight bytes use their read-facing type, or the defining type when
there is no reading operation. A result consumed directly by a store instead
uses the rendered destination pointer's integer pointee type; both that type
and the facing result type must qualify. This preserves the store's signedness
even when inference gives the local pointer and the access different types.
Pointer, boolean and floating results decline,
as do unknown results consumed as floating-point storage. A constant low-end
byte offset must fit completely inside the input. For big-endian storage its
memory offset is `input size - result size - low-end offset`; little-endian
storage uses the low-end offset directly. The read takes the address of the
existing local, so an earlier call that produced the array is neither moved
nor duplicated. This is Go output spelling of the recovered register carrier;
it does not infer a source multi-result signature.

Go integer extensions retain their explicit widening conversion before the
consuming expression. C's implicit-promotion rule cannot hide a `SEXT` or
`ZEXT` in Go. A narrow signed interpretation is kept inside the widening cast,
so scaling a signed byte happens at the recovered wider width rather than
overflowing the byte first.
Widening a boolean uses the Go conversion form that evaluates its operand once
and returns integer one or zero; a boolean is never used directly in arithmetic.

The token table puts shifts and bitwise AND with multiplication, OR and XOR
with addition, and all comparisons below those groups. Boolean XOR is `!=`.
Equal-precedence right nesting retains parentheses unless the same associative
operator permits flattening. Operand and assignment conversions use the type
actually emitted for each local after declaration collapse and signedness
selection, rather than an earlier SSA member's type. Integer constant copies
spell the destination-width bit pattern directly, so an unsigned destination
receives `0xffffffffffffffff` rather than the invalid constant conversion
`uint64(-1)`. The same rule follows at most eight implied, same-width integer
COPY/CAST nodes when a constant reaches a return or operand; it never folds
named values, arithmetic or effects. Numeric conversions use
`T(value)`; integer and pointer conversions carry `uintptr` and `unsafe.Pointer`, and pointer indexing
uses `unsafe.Add` with the IR's byte scale. Boolean-to-integer conversions use a
single-evaluation function literal. Float storage transfers use the matching
`math.Float32bits`/`Float64bits` and inverse operations, preserving the distinction
from numeric conversion. Non-finite and negative-zero literals retain their bits.
For a locked Go return with a complete named record consisting of two adjacent
eight-byte `void *` fields, `p9_emit/kuna_gozerorecord.rs` spells an implied
16-byte zero extension of a literal zero as the record's empty composite
literal. The two fields are nil. The check follows only the existing bounded
carrier's copy and cast chain. Live or nonzero carrier words use the usual
rendering, and the underlying return and its storage are unchanged.
Rune and string escaping uses Go syntax; invalid rune values stay numeric. A
resolved one-byte C string pointer uses `unsafe.StringData` and includes its
terminating zero. Wide or truncated pointer strings retain their address.
Internal one-byte `DISPLAY_STRING` values use the same data-pointer conversion
and retain their recovered pointer type before any caller conversion. This
also covers length-bounded Go string arguments rewritten by `fatstr`; their
separate length operand is unchanged. A Go string value cannot be converted
directly to `unsafe.Pointer`.

On AMD64 Go ELF with `godwarfsig`, a guarded one-byte load may render as
`unsafe.String(data, length)[index]`
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_gostringindex.rs`).
The effective locked definition must still carry the single verified
Go string formal. Explicit local prototypes or parameter maps withhold
the rewrite even if their physical words look identical. The leaf must
branch on a full-width unsigned comparison of the original index and length.
Only the passing exit may load through the original data input and that
same index at unit stride. Its sibling returns a byte input and never
constructs the string. Unmatched layouts, observable pointer uses,
independent pointer and count inputs, and unguarded loads keep the raw
expression. C and Rust use the raw expression. The definition, public
prototype, and all calls still use the two original ABI words.

With `gostringargs` (§1), a value of the reserved `__kuna_go_string` layout
whose `GoStringArgument` facet validates prints as Go `string`
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_gostringargs.rs`). Reads of
its words keep their recovered types: the length word is `len(s)` inside the
conversion the word's type needs (`int64(len(s))`, so `uint64(int64(len(s)))`
where the code compared it unsigned), and the data word is
`unsafe.StringData(s)`, converted when the word was recovered as something
other than `*byte`. A narrower integer read inside one word is that word
shifted to the read's offset and converted (`int32(len(s))`,
`uint32(uint64(len(s)) >> 0x20)`,
`byte(uintptr(unsafe.Pointer(unsafe.StringData(s))))`), and any other read of
a string value is the bytes at its offset of a copy,
`func(value string) T { return *(*T)(unsafe.Add(unsafe.Pointer(&value), off)) }(s)`,
so no part of a word prints as a field of the string
(`kuna_gostringargs.rs (push_go_string_projection)`). Index and loop bodies
stay raw byte reads through that pointer; nothing becomes a `range` loop or a
string index. For an empty
string gc's `unsafe.StringData` returns the header's pointer word, which the
Go specification leaves unspecified. A string built from two separate words
is the header reinterpreted in place,
`*(*string)(unsafe.Pointer(&struct { data *byte; len int64 }{data, len}))`,
which evaluates each word once, data first, and never checks or panics. Two
constant words print as a literal instead: `""` for a zero header, the
header `{data, 0}` for a zero length over another data word (the zero
extension of that word, whose address keeps its integer spelling), and
otherwise the exact bytes, up to 4096, of a range that lies entirely in
read-only image data, escaped byte for byte (`\xNN` outside printable ASCII),
so invalid UTF-8 and NUL bytes survive; pointer identity is not reproduced.
Go strings have no fields, so every other access goes through the equivalent
header struct: a word written to a named string variable is
`(*struct { data *byte; len int64 })(unsafe.Pointer(&s)).len = n` when the
value already has the field's Go type, a field reached through a pointer is
`(*struct { data *byte; len int64 })(unsafe.Pointer(p)).len`, and any other
part of a named string is the raw window
`*(*T)(unsafe.Add(unsafe.Pointer(&s), off))`. A 16-byte value of another
type passed where a string is expected, or the reverse, is reinterpreted by a
function literal, `func(value [16]byte) string { return
*(*string)(unsafe.Pointer(&value)) }(x)`, never converted. An indirect call
whose target is typed as a function returning the string is a string in Go
whatever its 16-byte output carries, so its result passes to a string
parameter unconverted (`kuna_gostringargs.rs (called_string)`). C and Rust
print the struct, its `str` and `len` fields, and `CONCAT88` for a header
built from words.

Go has neither ternary nor comma expressions. Recovered if diamonds remain
statements. A short-circuit operand with leading statements evaluates those
inside a `func() bool { ...; return condition }()` operand, so skipped operands
have no effects. While and C-shaped for loops become Go `for` forms. A bottom-
tested loop uses a fresh first-iteration boolean in its for header: the first
condition is skipped, every later condition is tested, including after continue.
Braces and else clauses share the required lines regardless of C brace options;
selecting Go does not mutate those options.

Switch labels sharing a body form one comma-separated case. A case's sole goto
to another case can be rendered by ordering those cases adjacently and replacing
that goto with `fallthrough`; its now-unused label is suppressed. The decision
uses the current block graph, not stale chain metadata after return duplication.
Other gotos remain explicit, including jumps Go's lexical scope rules may reject.
Unknown machine helpers retain their operands. The broad contract is parseable
Go; compilation and execution are checked for the supported scalar, pointer,
conversion and control-flow fixtures. Missing types, low-level helpers and
incomplete ABI recovery still prevent arbitrary output from compiling.

The Java back-end is deliberately not ported:
`decompiler/crates/kuna-decomp/src/p9_emit/printjava.rs (PrintJava)` is a
recorded LOSS whose constructor returns an error — upstream `PrintJava` is a
thin `PrintC` subclass (shared token table and RPN driver, eight overrides for
object references and `instanceof`), and no oracle datatest selects the
`java-language` back-end, so Java remains unregistered; C, Rust and Go are the registered output
languages, with `c-language` the engine default (`printc.rs (CAPABILITY_NAME)`). What *is* live is the Java half of
the cast strategy, `cast.rs (CastStrategyJava)` — Java's pointer-encoded
object references change which extensions and pointer conversions are
representable as casts — kept current alongside `CastStrategyC` so a future
`PrintJava` port is emitter wiring only.

## 9.7 Whole-program document renders (`kuna decompile-project`, `kuna decompile-graph`)

**(kuna) Three additive render surfaces** back the `kuna decompile-project`
project export (the CLI driver is
`decompiler/crates/kuna-cli/src/decompile_project.rs`; usage in
`docs/agents.md`). All three are pure *readers* of finished state — they run
after analysis, insert no ops, flip no options, and change no byte of any
existing render path (the datatest / stages / `decompile-all --json` outputs
are untouched), which is why none carries a `phases.toml` row or a DIV entry.
That still holds under `--stream`, one level down: the streamed export
drives these same renders and changes no byte any of them produces, but the
project folder it assembles from them has a layout of its own — the single
documented exception, described at the end of this section.

After writing the artifacts, a serial project export reports every rejected
assertion on stderr. Ordinary rejections leave the export successful unless
`--assert-strict` requests a nonzero exit. A directive accepted and later refused
by the pipeline always makes the export fail. These checks include declarations
for callees outside the selected bodies and unresolved local directives; accepted
directives keep their final applied outcomes.

**Type definitions — the `docTypeDefinitions` port.** `printc.rs
(PrintC::doc_type_definitions)` is the previously-unported C++
`PrintC::docTypeDefinitions` surface — the console `print C types` command
(`decompiler/crates/kuna-console/src/ifacedecomp.rs (IfcPrintCTypes)`) was a
stub and now wires through it, via the driver
`decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs (print_c_types)`.
It emits a C definition for every user-defined data-type in the factory,
consuming `decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(TypeFactoryImpl::dependent_order)` (chapter [05](05-types.md) §5.1) so every
definition precedes its uses. Core types, unnamed types, and the internal
`Partial*` slices are skipped; what renders is typedefs, structs, unions, and
enums (`printc.rs (render_type_definitions)`; the per-type body renderers —
`compose_type_body`, `compose_enum_body`, `compose_typedef_line` — are pure
functions for unit-testability, and emission is direct string building, since
no emitter markup exists for type definitions). The structures `structsynth`
minted are moved after every other type, in ascending `N`
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/ledger.rs
(in_name_order)`), because the tree orders them by the address of a field's type
and the header would otherwise change from run to run (chapter
[05](05-types.md), struct synthesis). Two documented `(kuna)`
divergences from the upstream emission, both in service of "the `.h` always
compiles":

- **Forward-declaration block first.** Upstream prints one anonymous
  `typedef struct {…} name;` per type — a form that cannot express a
  self-referential or mutually recursive pointer field. kuna instead emits a
  `typedef struct <n> <n>;` tag+typedef forward declaration for every
  struct/union up front, then the bodies as plain `struct <n> { … };` in
  dependency order; an incomplete (field-less) struct emits *only* the
  forward declaration, annotated `/* opaque */`.
- **Explicit padding fields.** Struct field-offset gaps and trailing padding
  (the field extents vs `get_size()`) render as `undefined1 _pad<hexoff>[N];`
  members, so `sizeof(struct <n>)` under a recompile matches the decompiler's
  layout. Bitfields appear among ordinary members in the order of their
  first occupied bits, not the start of their storage units. Their layout
  remains approximate: padding is omitted when a struct has bitfields.
  Unions carry no padding.

A non-C identifier is rewritten by `printc.rs (sanitize_type_name)` (annotated
`/* renamed from "…" */`). Within a C type definition, member and typedef
declarators use the name written by this rule for their named base type. This
keeps `elm_tag *p`, `elm_tag *list[2]`, and `elm_tag (*table)[3]` tied to the
same declared `elm_tag` alias when DWARF names the type `elm.tag`. The C
declarator still places qualifiers and groups pointer, array, and function
modifiers as usual. Ordinary declarations keep their existing spelling.
A later duplicate name emits a
`/* duplicate type name skipped */` comment instead of a redefinition — the
first definition wins.

**(kuna) A type name and a function name cannot be the same name.** C keeps
typedefs and functions in one namespace at file scope, and POSIX supplies
several spellings that are both: `stat`, `sigaction`, `group` are each a struct
tag and a function. An image that carries `struct stat` in its debug info and
calls `stat()` therefore produced a header where
`int stat(const char *, stat *);` is `error: 'stat' redeclared as a different
kind of symbol` — and, because the parse does not recover, every declaration
after it fails too. `decompiler/crates/kuna-console/src/project.rs
(build_header)` resolves the clash in favour of the type: a function whose name
is one of the header's typedef names (`project.rs (typedef_names)`) has its
prototype emitted as a comment carrying the full signature, instead of as a
declaration. The type is what every other signature in the file depends on; the
suppressed prototype is one line, and it is still printed. The rule is the
header's alone: the body still spells a call to such a function and a cast to
such a type with the one name they share, so the exported `.c` keeps the clash
the header sheds.

(kuna `libctypes`) A record the libc tables name and whose name a libc function
also has (`stat`, `stat64`, `statfs`, `statvfs`, `statvfs64`, `sigaction`) has
no clash to resolve, because C does not need the typedef: the tables mark it on
the type factory when they adopt or mint it
(`kuna_libctypes.rs (named_aggregate)`,
`dtype.rs (TypeFactory::kuna_mark_tag_spelled)`), and the C speller spells it
with its keyword everywhere it prints: `struct stat64 *a1` in a prototype,
`struct sigaction act;` in a body, `(struct statvfs *)` in a cast and in a
member declaration (`kuna_langc.rs (CSpeller::type_name)`,
`kuna_langc.rs (CSpeller::declarator)`, `SpellCtx::spells_tag`). The type
block declares it `struct stat64;` instead of `typedef struct stat64 stat64;`
(`printc.rs (render_type_definitions)`, `kuna_structdefs.rs
(definition_text)`), so `typedef_names` does not see the name and the function
keeps its prototype. A call `stat64(path,&buf)` and a local
`struct stat64 buf;` then compile side by side, in the header and in the body.
Only the names the tables resolved for the loaded image are marked: `libctypes
off` and an image the tables refuse print exactly as before, and a DWARF
`struct stat` the tables adopt prints with its keyword too.

**(kuna) The header declares, on request, the helpers and user-defined
operations the code calls.** A leading comment listing `entry-register` or
`keeps` assertions does not change the target's helper definitions or the
storage widths in the header. The printer spells an op C has no
operator for as a call to a helper named after the op and its operand sizes
(`SCARRY4(a,b)`, `SUB168(x,8)`, `CONCAT44(hi,lo)`), a SLEIGH user-defined
operation as a call to its name (`invalidInstructionException()`), and a RETURN
planted where the bytes would not decode as a call naming the failure
(`halt_baddata()`). Nothing declared them, so an export that printed one did
not compile on its own. While a function prints, `printc.rs
(PrintC::op_func_ir)`, `printc.rs (PrintC::op_callother_ir)` and the halt arm
of the RETURN printer record each such name with the op's output in the
printer's per-function set
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_unitcalls.rs`), which starts
empty with each function, and the function's call declarations
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_callprototypes.rs`) take one
`T name(KUNA_ANY_ARGS);` per name. `T` is `bool` for the carry and borrow
tests, and otherwise the op's output, spelled as the float of its width where
a user-defined operation's output is a float (`FLOAT_RINT`), `int` for `strcmp`
and `memcmp`, whose sign is the answer, or `void` when it has none. The header
writes them in a block of their own, one `extern` per name at the widest type
any function's calls have (at one width the `undefinedN` spelling, which takes
the integer operators a float does not, so the choice does not depend on the
order the functions land in), and only for code that defines
`KUNA_DECLARE_HELPERS`. Each line is also under `#ifndef name`, and a name the
header already declares, or a C keyword (MIPS's `break` user-defined
operation), is left out. A wide call's declaration check (`callwide`) does not
count these lines. The opt-in is there because code that
compiles an export usually brings its own definitions (a `CONCAT44` macro,
`static inline` x87 conversions, `<unistd.h>`'s `syscall`), which a declaration
would contradict. Code that does define it and also includes a C library
header declaring an operation's name (`syscall`, `sin`, `sleep`, `wait`) gets
two declarations that disagree. There is no fixed parameter list, because the printed
arguments are whatever the binary passed and a prototype would reject a
faithful call. The prelude defines `KUNA_ANY_ARGS` as `...` where `()` means no
parameters (C23, and the c2x modes of gcc 13 and clang 16 on) and as nothing
before. An output with no `undefinedN` or float spelling gets no declaration,
and neither do the float constants the printer spells `NAN`, `INFINITY` and
`FLOAT_UNKNOWN`. The prelude's `undefined16` is an `unsigned __int128` aligned
to one byte where the compiler has the type, so arithmetic on a 16-byte value
(a rax:rdx pair) compiles and a record holding one keeps its layout. The byte
struct remains the fallback, and clang on Windows takes it too: it lays a record
out the Microsoft way, which ignores the one-byte alignment.

**An import called with no prototype is declared in an export.** The ELF
loader names an import's GOT slot after the import, and `ActionDeindirect`
turns a `call *slot` into a call by that name, so `_start`'s hand-off to glibc
prints as `__libc_start_main(main,…)`. No prototype table lists
`__libc_start_main`, so the call's prototype is not locked, its declaration was
skipped, and the export did not compile. Now
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_callprototypes.rs
(declarations)` records a call to an import (`kuna_calleepop.rs
(is_imported)`: `externref` at the callee's address) whose prototype is not
complete with the call's output, as the printer records a helper, and the
function's call declarations take one `extern T name(KUNA_ANY_ARGS);` per name:
`T` is the output, spelled as the float of its width where the output is a
float, or `void` when it has none. The header writes them in a block of their
own ahead of the helpers', one per name at the widest type any function's calls
have, and not under the `KUNA_DECLARE_HELPERS` opt-in: the body calls the import
and nothing else declares it. A name the header already declares (a function of
the export, a declared call target, a type, a global) is left out, and so is
that name in the helpers' block, which also leaves out a name the imports'
block declares. A wide call's declaration check
(`callwide`) does not count these lines. Code that includes a C library header
declaring such an import's name gets two declarations that disagree.

A PE calls nearly every import this way, and such a call takes the declared
parameters but no locked result. Where the image has the Windows types
(`wintypes`), `declared_import` therefore declares the import with its declared
prototype (`extern HANDLE OpenProcess(DWORD,BOOL,DWORD);` rather than
`extern undefined8 OpenProcess(KUNA_ANY_ARGS);`), and
`kuna_structdefs.rs (referenced_call_types)` adds the types it names to the
header. The table's wide strings (`LPCWSTR`, `BSTR`) are `wchar_t *`, which no
header the prelude includes defines, so for such an image the recompile prelude
also has `typedef unsigned short wchar_t;` (`print_c_recompile_prelude`).

**The SDK's names for constants (`wintypes constants`).** Under the default
value of `wintypes`, a constant in a slot the Windows metadata ties to a set of
values prints by the SDK's name for it:
`OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,FALSE,pid)` rather
than `OpenProcess(0x410,0,pid)`, `GetLastError() == ERROR_ALREADY_EXISTS`,
`RegOpenKeyExA(HKEY_CURRENT_USER,...)` rather than `(HKEY)0x80000001`
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_winconstants.rs (name)`). The
metadata ties a parameter, result or record member to an enum by declaring it
as one or associating it with one, and the constants it types with a typedef
name the values of `BOOL` parameters (`FALSE`, `TRUE`), of `HKEY` parameters,
and of `HANDLE`, `SOCKET` and `NTSTATUS` results (`INVALID_HANDLE_VALUE`); a
handle's zero stays `NULL`. `enums.z` (chapter 01) holds, for each declared
function and table record, the set each slot takes, and each set's names. The
generator keeps only names the mingw-w64 headers define, so a name the metadata
coins (`FILE_SHARE_NONE`, `PROCESS_SYNCHRONIZE`) is never printed; one name per
value, and none where two families of flags share bits
(`FILE_ATTRIBUTE_READONLY` and `PIPE_ACCESS_INBOUND`), nor for a flag holding
those bits. Of flags of one family, names of one value that the headers do not
define as one another mean different things in different calls (`WS_GROUP` for
a dialog's control and `WS_MINIMIZEBOX` for a window, the states
`DrawFrameControl` reads per kind of control): that value is named by none of
them, nor by a flag spelled as a number that holds it, nor is that set's zero
named unless its names are aliases (`WS_OVERLAPPED`). Of aliases the name the
others are defined as is kept (`WS_OVERLAPPEDWINDOW`, not `WS_TILEDWINDOW`).
Members no tied call takes are left out: the metadata's `WS_ACTIVECAPTION` is a
window's state, not a style, whose low 16 bits are the control's own
(`BS_DEFPUSHBUTTON`), and `ChangeMenu`'s operations share bits with the menu
flags (`MF_DEFAULT`, not `MF_REMOVE`). An `NTSTATUS` of zero is
`STATUS_SUCCESS`, not `STATUS_WAIT_0`.

A constant is named only where its slot is tied: an argument of a call to an
import the load declared from the table, when the declaration has the table's
parameter count; a value compared `==` or `!=` with such a call's result, read
directly or through one cast; and a value stored to, compared with or masked
with (`&`) a whole member of a table record, in a local record or through a
pointer to one (`mbi.State == MEM_COMMIT`). A value is named by the member it
equals, or, for a flags enum, by the OR of the largest members inside it when
they are disjoint and cover every bit, highest first (`MB_ICONQUESTION |
MB_YESNO` is `0x24`; `0x7` of the same set stays a number). A comparison
takes an exact name only. The printer records each name it prints
(`printc.rs (unit_constants)`), the export carries them with the call
declarations as `#define NAME VALUE`, and the project header defines each one
under `#ifndef`, a handle's as its cast (`((HKEY)0x80000001)`), after the types.
`option wintypes sdk` prints the numbers. Only a load that declared an import
from the table sets the printer's lookup, so an ELF, a Mach-O and a PE without
such an import print as before. `tests/stages/kuna-winconstants.xml`.

**A data import read through its GOT slot is declared.** With `importdata` on,
a read through an import's GOT slot prints as the import itself
(`return stream != 0;`, `v25 = (void *)stderr;`), the way an arm64 program
reaches `stderr`, but nothing declared the name, so each use was an undeclared
identifier. The printer now records each data import it names through its slot
(`printc.rs (import_data_declarations)`) at every type it reads the import at,
since the body's casts were printed against those types; an import whose
address the function only takes is recorded at the type that address points
to, unless a load names a type, and only where that pointee has a positive size
(a `void *` parameter points to no sized type, so the address is no candidate and
the body prints `&name` with no declaration behind it: the import stays
undeclared and the unit does not compile until its use is typed). A function
that reads one import at two types, or takes its address at two sized types,
records both, so the header sees the disagreement, as it does across functions. The function's call
declarations take one `T name;` per recorded type, and the header declares the
name with the other call targets, `extern unsigned long stderr;`, only when
every function that names it declares the same type. A name that is read at
two types, in one function or across functions, keeps the comment that the
declarations disagree, as a global read at two types does, since a declaration
at either type could silently change what the other reader computes (a signed
compare turned unsigned, or pointer arithmetic scaled by the pointee). An
arm64 program whose functions read `stderr` as both `unsigned long` and
`FILE *` therefore still has `stderr` undeclared; choosing a type there is a
guess the header does not make. A slot the loader records as a function
import's is not declared this way, so a function import keeps its
`(KUNA_ANY_ARGS)` declaration. A slot the loader names but marks as neither
(an ELF import whose symbol type is unknown) can be read as an object and
called through with no known prototype; the header then keeps both
declarations in the disagreement comment, and does not let the object hide the
call's. Only the declarator's own name counts as an object: `struct feed *feed(void);`
declares a function, and its tag does not make it one. An import whose name is a
macro of the recompile prelude (`NULL`, `KUNA_ANY_ARGS`, `bool`; read from the
prelude's own text) cannot be declared, since `extern void *NULL;` would expand
the macro, so the export refuses every function that reads it, with a reason that
names the macro; a rename of the import in the engine would lift it. Code that includes a C library header declaring the import
(`<stdio.h>`'s `extern FILE *stderr;`) gets two declarations that disagree, as
for an import the code calls, and a function the program exports under an
import's name drops the data declaration.

**A register the code names is declared in an export.** A register the code
reads or writes outside any variable prints by its name: AArch64's system
registers (`v1 = mpidr_el1;`, `daif = daif | 0x3c0;`). The stack pointer's value
on entry prints by its storage (`Register00000008`). The body declares neither,
so an export that named one did not compile. While a function prints, the
unnamed-location leaf of `printc.rs (PrintC::push_vn_explicit_ir)` and the
volatile annotation printer record each register name they print, with the
type of the varnode they print it for, in the printer's per-function set
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_unitregisters.rs`). That set
starts empty with each function, and the project result carries it
(`FuncResult::registers`). The header writes one `extern T name;` per name in a
block of its own. `T` is the type every function printed the register at, or
the `undefinedN` of its size where two functions disagree. A type is kept only
where the prelude alone spells it: a core scalar of a size the prelude names,
or a pointer to one or to `void`. Anything else is declared as its
`undefinedN`, so the header compiles even where the body's use of it does not.
These names are left out:
- a size with no `undefinedN` spelling (9 to 15 bytes), unless the type is kept;
- a name the header already declares (a function of the export, a declared call
  target, a type, a global);
- a C keyword or a name that is not a C identifier.

Carmel functions also share state in registers: pending pointers and stores,
modulo windows, modes and loop state. The header declares each one that the
export names with its own type, and the program defines it once, as zero.
A caller sets any nonzero entry state first. In particular, at reset both
`ccfg1` and `ccfg2` are `0x1000` (dynamic mode), not zero. A 24-bit
loop address fits an `unsigned long` and still counts CODE words.

**A jump stub takes any arguments.** kuna decompiles an import's
PLT stub as a function of the program, and its body only jumps through the
import's GOT slot, so kuna recovers `(void)` for it. Its callers pass the
import's arguments, so `main`'s `strfry(&v1)` against `unsigned long
strfry(void)` did not compile, and `(void)` states that the stub takes no
arguments, which kuna has not shown. In every C render
`decompiler/crates/kuna-console/src/project.rs (decompile_pulled)` serves (a
`decompile-project` export, `decompile-all`, `decompile --json` and
`decompile-graph`), a jump stub whose jump kuna could not follow, and that it
recovered no parameters for, takes the parameter list `(KUNA_ANY_ARGS)` in place
of `(void)`, in its prototype and its definition line alike, or in neither
(`kuna_unitcalls.rs (unknown_stub_params)`), so the function a render prints and
the prototype an export declares for it agree. The recompile prelude defines
`KUNA_ANY_ARGS` (above), and only a header carries the prelude: a project
export's, and a unit's. The plain text of `decompile-all`, like its
`undefinedN` types and helper calls, names the macro without defining it, so
that text alone is not C a compiler takes; what compiles is the export or the
unit, with its header. kuna could not follow the jump
where the flow treated it as a call through the slot (`Treating indirect jump as
call`), as at an import's PLT stub, or where the stub took a tail call to the
export its image binds it to whose arguments nothing proved (gottailcall's note
at the call; `kuna_unitcalls.rs (stub_forwards_unknown)`). A stub whose jump kuna
resolved keeps the prototype kuna proved: the flow followed a one-destination
table into the destination's body, or gottailcall took a tail call to a function
a callee-first run filed as taking and returning nothing, or whose statement it
checked, as `void tick(void)` tail-calls `bump` through its GOT slot in an
`-fno-plt` build. The render captures the stub's prototype for that even where its caller
asks for none, and keeps it only where the caller asked. A token map
(`--tokens`) follows the edit (`inspect.rs (FuncDetail::follow_stub_params)`):
the `void` token reads `KUNA_ANY_ARGS`, as punctuation with no type or
declaration role, and the tokens after it on the line move right. A jump stub
(`project.rs (is_jump_stub)`) is one indirect jump, perhaps after `endbr64` or
`endbr32`: an x86 PLT stub, a CET `.plt.sec` stub (GNU ld's `bnd jmp` decodes as
one jump), or a PE or Mach-O import thunk. An ELF PLT header, the lazy-binding
trampoline at the start of `.plt`, is one too: a lazily bound stub jumps to it
with its caller's arguments still in registers, and the dynamic linker's
resolver hands them on. On x86 it is `push [GOT+8]` (`ff 35`, or `ff b3` from
`%ebx` in i386 position-independent code), perhaps after `endbr64` or
`endbr32`, then one indirect jump (`project.rs (is_x86_plt_header)`). On an
AArch64 image a stub is code that has the shape GNU ld and lld write for a PLT
entry (`project.rs (is_aarch64_plt_entry)`): `adrp x16; ldr x17, [x16, #off];
add x16, x16, #off; br x17`, after a `bti c` in a BTI entry, with `autia1716`
or `autib1716` before the branch in a PAC entry, or `braa x17, x16` as the
branch in lld's PAuth ABI entry, and the header is that shape after `stp x16,
x30, [sp, #-16]!`. The shape is the loader crate's (`elf_plt.rs
(aarch64_plt_forwards)`, which starts from the same `bti c; adrp; ldr` rule
that names the entry), and the export only asks it, so the linker's instruction
layout stays in one crate. It matches by encoding and compares no immediate, so
it proves the shape and does not prove the `ldr` and `add` offsets agree. The
shape is enough, as x86's one indirect jump is: a function with the same four
instructions that jumps through a pointer kuna cannot read forwards what its
caller passed, whether or not the loader named it for an import. An entry the
image binds to its own export (`kuna_pltlocal`) is not taken by the shape:
what it forwards is its export's, which gottailcall's bound tail call settles
(`kuna_gottailcall`). On every architecture, whatever its code's shape, a
function is a stub too where its decompile does nothing but a jump kuna could
not follow (`kuna_unitcalls.rs (only_forwards)`: its one call is that jump, and
it stores nothing to memory and runs no user-defined operation) and the image
links it as a stub (`project.rs (is_forwarding_stub)`): the loader named it for
an import (`ObjectLoadImage::is_elf_import_entry`), it lies in an import-stub
section (ELF `.plt`, `.plt.got`, `.plt.sec`, `.iplt` or `.MIPS.stubs`; Mach-O
`__stubs`, `__auth_stubs` or `__stub_helper`), or its jump reads a fixed slot of
a section the dynamic linker fills (`.got`, `.got.plt`, PowerPC64's `.plt`,
Mach-O `__got` and the symbol pointers; `kuna_unitcalls.rs (forwarded_slot)`).
That takes an ARM32, RISC-V or PowerPC PLT or call stub, PowerPC64's
`__glink_PLTresolve`, a Mach-O arm64 or IFUNC stub and Mach-O's
`dyld_stub_binder` helper, and leaves a thunk through a pointer in the
program's own data, and an entry bound to its own export, as they are. A call that passes such an
import its arguments compiles. A stub kuna recovered parameters for keeps
them, and so does one whose input list is locked, as a library declaration's
`void abort(void)` is: its callers pass what it says. A direct `jmp` to a
decompiled function is not a stub. gcc before
13 at `-std=c2x` has no spelling for such a definition: it rejects `f(...)` and
reads the definition `f()` as taking nothing, so there a call with arguments
that follows the stub's definition still fails. Function bodies and every
other prototype do not change with it. `kuna decompile` without `--json` prints
through the console's `print C`, which this rule does not reach, so that text
still states `(void)`. One more change sits in the loader, not the render:
the loader names a BTI PLT entry at its opening `bti c`, where callers branch,
and not at the `adrp` after it (`elf_plt.rs (decode_aarch64)`). Every command
that loads an ELF sees that name and address, so `kuna decompile` and
`decompile-all` of an AArch64 BTI binary name the import at the `bti c` and no
longer decompile an empty function holding only `bti c` where a call lands.

**The prototype — one token stream, two documents.** The prototype segment of
§9.2's document walk was extracted verbatim into `printc.rs
(PrintC::emit_prototype_declaration)` — pure code motion, byte-identical
inside `emit_function_document` — so `printc.rs (PrintC::doc_prototype)` can
drive the IDENTICAL token sequence standalone: the same
`set_output_stream()` → emit → `output_str()` capture harness as
`doc_function_full`, plus a trailing `;`, minus the header warning comments.
The contract this buys the export: the `.h` prototype minus its `;` matches
the `.c` definition line **token-for-token** — there is no second prototype
printer to drift. The exporter does not canonicalize the reserved C entry-point
name: a recovered `void main(void)` remains exactly that in both documents rather
than being rewritten to an unsupported `int` signature. Consumers that only need
to syntax-check the header can macro-remap `main` before inclusion. The public driver is `decompile_drive.rs
(print_c_prototype)` (a function with no recovered proto store renders
`void <name>(void);`).

**Initial values outside the code space.** A memory map can hold the contents of
a memory apart from the code (`--raw-region EXTMEM:0x200:rw:xram.bin`).
`decompiler/crates/kuna-console/src/project.rs (build_data)` then puts a
definition of each object the header declares there after the functions, at the
header's own declaration
(`decompiler/crates/kuna-console/src/kuna_datadefs.rs (definitions)`):

```c
unsigned char table[4] = {0x12, 0x34, 0x56, 0x78}; /* EXTMEM:0x200 */
```

A whole export also defines each typed object no function names; a selection does
not. The bytes come from the object's own memory
(`decompiler/crates/kuna-console/src/engine.rs (ConsoleProgram::byte_runs)`) in
that memory's byte order, whether or not a load of them may fold: a writable
region stays a variable in the bodies. A structure or a union is initialized by
member name. An object is defined only when the dump holds all of it, because C
fills a short initializer, and a missing one, with zeros. One held in part, one
that shares bytes with another, and a value C cannot spell get a comment with
the bytes that are known; one the dump does not hold keeps only its `extern`. A
zero-filled region of a memory map holds no bytes in this sense, and volatile storage
is only declared: a dump of a device register is no value it starts with. Bytes that only
a computed pointer reaches name no object and are not written.

The `.asm` data tail labels each address in its own memory
(`project.rs (emit_data_tail)`), `dat_EXTMEM_201:  ; EXTMEM:0x201`, and prints a
range the image holds in part as the bytes it has and an `??` line for each gap.
Both use the regions of the map, so an address CODE covers never lends its bytes
to a data label of the same number. An operand of the swept code keeps a label in a
selection's tail only in the code space and the default data space: its number does
not say which other memory it means.


**Carmel C.** `--option carmelc portable` (default) expresses the original
hardware effects in C. `--option carmelc tasking` selects C for TASKING
`ccarm`; the project header rejects other compilers. For either dialect,
run `ccarm` builds with hardware ECFG at zero or a store can shift twice.
The C variable `ecfg` holds the original
program's state; assigning it does not configure the hardware of the rebuild.
Portable C asserts no entry value, and an effect stays explicit unless the target
operation already supplies it.

With `stackviews on`, TASKING C keeps ordinary typed loads and stores through
cast pointers outside recovered frame storage. `ccarm` addresses words and
does not accept the compound literals used by portable C for byte copies.
When the address of a stack union goes to an integer pointer, the export casts
it to the final parameter type, just as it does for a union field.
A native word copied into an exact scalar view of shared stack storage
is assigned to that member even if the SSA value is inlined elsewhere.
The low word can come from a long or a four-word result. `CONCAT26`
joins the top word to the other three without a scalar 64-bit type.
For a by-value record consisting solely of one array, an inlined load of
that array can read the full record instead. C has no array-to-record cast.

**The contract of TASKING C.** Portable C passes on everything that one function can leave for
another inside the processor: writes on their way through the pipeline, old words of pointers and operands,
the state of hardware loops and the mode registers. Compiled code uses none of that at a call. With
`carmelc tasking` the project header states what holds at every call, entry and return, and the
functions rely on it:

- Each earlier write has landed. The side that leaves lands what it still has, in the order of the
  clocks, so no write is lost and the ports of EXT and IO see the same sequence.
- A hardware loop is the business of the function that opens it. Its registers are variables of
  that function, its level counts from zero, and an unknown callee brings back the level and
  registers it was given.
- A `long` argument or result is extended by its sign to the 40 bits of its register, `unsigned
  long` too. `ccarm` relies on that on the other side of a call and at a return, but from `-O1` on
  it does not extend every sum there: not `(unsigned long)x + 1` for a `long x`, as an argument, and no
  sum as a result. The C extends a sum that can overflow itself with `SEXT44` or `ZEXT44`
  (`kuna_wordhelpers.rs (reads_above)`); both put the `long` together from its words, and loading it
  extends the sign.
- `ecfg` and `pacfg` are zero at entry, as C from `ccarm` needs them, unless the known callers set
  another value. A call of an unknown function with another `ecfg` is marked.

Callers and targets outside the file, or known only by a pointer, have to keep to this.
An asserted name or prototype at an unmapped address still describes an external target.
A mapped function whose lift fails instead has unknown pending writes. For the others
`kuna_carmelqueues.rs (survey)` checks it before the first function is printed. It lifts each function
of the image once, follows its calls and repeats this until nothing changes.
A queue that is not empty at a call or return is compared with the code behind it, as many
issues as an old word lasts (`sees`). If the other side can read the word before it lands, that queue stays explicit on both
sides, for every caller of the function, and both carry a warning that begins with `Pipeline:`. The shared words hold real zeros on all
other edges. A read of memory counts for any address. An unknown count counts as set.
For firmware with additional callers in different arithmetic modes, use
`--option carmeldynamicecfg on` with `carmelc tasking`. Supply the mode in
`ecfg` at entry. Even a single known caller that sets ECFG does not establish
its value for other calls. Explicit `entry-register` values and instructions
that set ECFG still apply. PACFG and the pipeline contract do not change.

The mode registers follow the calls in the same way. Where all known callers agree on a value the
function starts with it, and a value other than zero is stated once: `every known caller sets ecfg = 0xd at
entry`. Where they differ, the registers stay in the C. A function without a known caller starts with zero.
A value is proven only if every chain of callers starts at code that sets it. Otherwise it is assumed
(`Edges::assumed`), and so are the values that the function hands on without setting them. If a live
statement depends on an assumed value the function says `assumes ecfg = 0 at entry` (`settle_modes`); a
proven zero is not mentioned. A caller that the lift refuses counts as one that passes on zeros which
nobody has proven. A stated `entry-register` wins over all of this. An interrupt handler inherits the
modes of the code it interrupts, so nothing is assumed for it. Its entry loses two clocks:
only a word for a mode or loop register can still land behind its first issue, and then a warning says so.
A function that reads or replaces the loop state by name, as a context switch does, keeps the
real registers, and so do its callers (`kuna_carmelblocks.rs (names)`). The same holds where the known calls open more than
the four levels of the chip (`kuna_carmelloops.rs (too_deep)`).

Inside a function a store needs no queue if nothing can read memory before it lands: it stands
at its own place (`land_in_place`). Where paths meet with different stores on their way, each path
lands its own first (`land_at_joins`). A condition with a known table is
printed as a Boolean function of its flags (`kuna_carmelcondition.rs`), and a test of a bit that is the same on
every path is gone (`kuna_carmelbits.rs`). So is a branch on a condition that a branch above it
decided, also on its negation (`kuna_carmelagain.rs`). A conditional issue tests one enable out of a word
that holds the last few; the test follows that one alone, so that it does not keep the older ones alive
(`kuna_carmelgates.rs`).

The definition of a known callee decides how many arguments a call in TASKING C has
(`kuna_protoorder.rs (lacks_parameter)`): `ccarm` refuses a call with more arguments than the prototype,
and the callee does not read them. None of this changes portable C.

The compiler gives `char` and `int` one word each, `long`
two and has no wider integer. Only text is spelled `char`. A function
pointer needs two words, not the one that `void *` would occupy.
For an address such as `&frame[-5]`, an unknown byte element gives `frame`
the C type `void *`, which cannot be indexed. For a one-word DATA pointer
and a step of one word, print `&((unsigned int *)frame)[-5]`. An outer
cast still determines the type of the access. CODE addresses are not DATA
pointers.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_wordc.rs (prelude)` puts the prelude
below behind `#ifdef _CCARM`: Carmel's own compiler gets typedefs of the right
widths, with `code` a function type, and other compilers get the general ones and
an empty macro for `_at`. `kuna_wordc.rs (members)` accounts for
every bit of a structure, so unnamed bits before a bit field print as an unnamed
field and unnamed words as `undefined2 _padN[]`.
For a pointer into a named DATA object, `printc.rs (push_ptr_machine_int_cast)`
adds the offset to the object's word address. The difference of two `char *`
values counts characters: divide it by `(int)sizeof(int2)`, one on ccarm and
two on a byte-addressed host. The signed divisor keeps negative offsets signed.

On Carmel a volatile DATA store can copy a pointer into a declared integer
word. C needs a cast to the signed or unsigned word even when the variable
carrying the write already has an integer type at that use: its declaration
can still be a pointer. A pointer destination keeps the pointer unchanged
(`kuna_worddata.rs (scalar_store_cast)`, `tests/stages/kuna-carmel-volatile-save.xml`).

A whole located Carmel export keeps the initialized DATA that only numeric
pointers reach. `definitions.rs (undeclared)` places each remaining run of
loaded or copied words in `unsigned int data_words_<word>[]` at its word
address. These are storage ranges, not inferred array types. A declared object
(even a partial or overlapping one), a gap, a clear operation or a change of
DATA port zone ends a run. A function selection still defines only what it names.

`kuna_worddata.rs (access)` prints a DATA word that has no declared type.
Functions can read it at different types and widths, and streamed ones are written
before the others are known, so the declaration depends on none of them: the word is
`volatile unsigned int dat_<addr>`, or its label, and an `int` read is
`*(volatile int *)&dat_<addr>`. A wider access can overlap words that other functions
name, so it is no object but `*(volatile long *)0x<word>`, and so is an access that begins in a declared object and is
not part of it. The project places each named word once with `_at`, for a raw image
too, and gives it a value only if the image loads one. `dat_<addr>` counts bytes, while
`_at` and numeric pointers count words. It names DATA alone: the same offset in another
space is printed with the name of that space. Without `volatile` the compiler would
keep a named word in a register across a store to its numeric address. It does so for a
declared object too when one function accesses the same bytes at two widths, by name
or by address. Each such access is then volatile (`kuna_worddata.rs (overlapped)`), at
the type of the member it names: `*(volatile int *)&count`,
`*(volatile int *)&table[3]`, `*(volatile int *)&u.i`, or
`((volatile int *)&total)[1]` for the upper word of a `long`. The declaration is
unchanged, and so are the other uses. An access inside one object keeps its name. A
`char` is a word there, so a `long` at `table[1]` is
`*(unsigned long *)((char *)&table + 1)`.

DATA word 0 is a word like any other. `ActionConstantPtr` never takes the constant 0
for an address, and a store that reaches memory some issues after its instruction can
get its constant address only when the word already has SSA form, so it stays a `STORE`
(`kuna_storecopyeffects.rs (can_materialize)`). The constant printer would write it as
`*NULL`. `printc.rs (push_constant_data)` therefore resolves the constant address of a
`LOAD` or `STORE` of DATA in the space that the operation names, at any address, and
prints the word as above: `*(volatile int *)&dat_0`, the label, or the declared object.
The access is always volatile: the compiler must neither drop it nor move it past an
access of the same bytes by name. `overlapped` counts it too, so a use of a declared
object that it overlaps at another width is volatile as well.
A null pointer that is only a value stays `NULL`, and CODE word 0 is `code_read(0)`.

From `-O2` on that compiler moves ordinary loads and stores across `_disable()`
and `_enable()`. An export therefore writes `#pragma optimize RH`
before a function that calls one, and `#pragma endoptimize` behind it, which
restores what was in force (`kuna_wordc.rs (ordered)`, from the calls that the
printer recorded). R keeps the statements in order. H keeps a loop from becoming
a hardware loop, in which the assembler refuses the change when it is short.

`kuna_codespace.rs` keeps a Carmel CODE address an integer. A C pointer with
that number would address DATA. A load of a 24-bit word prints as `code_read(n)`.
Two consecutive stores at an even word and the next one print as
`code_write_pair(n, even, odd)` when no intervening access or statement
separates them. Otherwise `code_write(n, v)` preserves the other word. For the target compiler the project packs each pair into three DATA words
in C. Supply `kuna_code_get_pair(to, n)` for reads and
`kuna_code_put_pair(n, from)` for writes. Each copies a pair at even CODE
word address `n` and must complete before it returns. A single-word write
needs both operations. The program must supply
`programCopyError(reason)` to stop where a copy has no established result.
See `tests/stages/kuna-carmel-program-copy.xml`.

`kuna_extports.rs` prints the words outside Carmel's core: 512 ports of EXT and the
24-bit addresses of IO. Port `0x46` is not DATA word `0x46`, so an access is a call:
`ext_write(0x046,v)`, `ext_read(0x046)`, `io_write(0x404702,v)`, `io_read(0x404702)`. The
number counts words, and a label is a comment behind it. An `_ext` or `_io` object would
not do: `ccarm` moves the DATA word of that number, and has no pointer to either space.
The project declares four device operations for the environment to supply on
all compilers. A pending write can arrive with a computed number, including one
not named by this project. `ext_write_port(n,v)` and `io_write_port(n,v)` pass
the low 9 and 24 bits respectively to the same writers as fixed addresses.
This removes the pending IO marker without losing high address bits. Writes must finish
before returning. Neither the device behavior nor instruction timing is implemented by the C interface.

`ccarm` rejects a call without a prototype, so its header defines each
p-code helper the code calls instead of offering a declaration:
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_wordhelpers.rs (definition)`
gives the `_inline` C of `CONCAT`, `SUB`, `ZEXT`, `SEXT`, the carry and borrow tests
and `LZCOUNT` on operands and results of up to four bytes. `LZCOUNT` prints there
with the size of its operand (`LZCOUNT2(x)`), which decides its result. A name that
the program uses for something else stops the build with `#error`, since the calls
would bind to it. `CONCAT` and `SUB` return unsigned values, so one that is read as
signed inside an expression has a cast.

`kuna_porterror.rs (definition)` gives `dataPortError`, the check for more than two reads
of one zone of DATA in an issue, as a `_trap` of its argument, 2: the vector the chip
enters. The C is no model of the fault. The chip has then run the issue with damaged
operands and the issue behind it, and a handler that returns continues with them. The C
enters where the check is, and continues with the right words. So each function that
keeps a check has the warning `Incomplete where dataPortError is reached`, also among the
warnings of a JSON record, with the kind `data-port-fault`. The program can have its own
`_trap` (a C function `trap`). `ccarm` accepts a declaration like that of its function, and
makes a trap of a call that finds no definition in the file. So the header stops the build
if the code calls the program's `_trap`, or declares it beside a check. This name
check is in the project header, not in individual JSON records. `loopStateError`
and `portTrapArmed` have no definition: they mark a result that is not known, not an entry
of this vector. The header declares both for `ccarm` with the `unsigned int` that the lift passes,
a reason and the new bits (`kuna_porterror.rs (declaration)`). The code compiles, and
does not link until the user supplies a function that stops.

An address of the return address that the caller saved prints as
`((void *)((int *)entryStack + 1))`, or `+ 2` for its high word
(`kuna_callerstack.rs (saved_return)`). In TASKING C the entry stack pointer itself prints as
`entryStack`, where no local is there. A loop that copies the incoming SP or casts it
to an element pointer takes its initial address from the same local. A function that pops its return address reads it
there, and the check of a `return` that shares its issue with another read uses the
zones of both words. Such a function declares
`void *entryStack = entryStackPointer();` ahead of its statements
(`printc.rs (emit_entry_stack)`). `printc.rs (uses_saved_return)` finds the use in the
p-code operations, so no other function has the local. Its name gets a suffix if the
function or the program has another use for it. The environment must provide
`void *entryStackPointer(void)`. It returns the stack pointer that the original program
enters the calling function with, and the two words above that address hold the return
address of the original call. The call comes once per entry and before any other, since a
nested or recursive entry has a value of its own. The rebuilt C frame is no substitute.
In TASKING C a pop split into incoming stack words initializes its locals from
`((unsigned int *)entryStack)[1]` and `[2]` (`kuna_entryguard.rs (link_inputs)`).
Only words of the saved link qualify, not the free word at SP or stack arguments.
The header only declares the function, so the program does not link without it, and each
function that calls it has the warning `Incomplete without entryStackPointer`, of the
kind `entry-stack`. As with the other helpers, a name of
the program that is also `entryStackPointer` stops the build with `#error`, but only
where the code uses the helper. The words above the return address are arguments. An address
there that no parameter covers keeps its storage name (`Stack0006`), since the C of a
caller passes nothing there.

A value of one or three bytes is held in a word or a `long`, and `(char)x` drops
nothing. The printed C keeps the bits above such a value a copy of its sign, or
zero when it is unsigned. `kuna_wordhelpers.rs (excess)` finds each
op whose C result can break that, such as a sum, a truncation or a change of sign, and
the printer adds `SEXT12(...)`, `SEXT34(...)`, `& 0xff` or `& 0xffffff`. The caller of
a function with a parameter of those sizes fills the whole register, so a body that reads
one starts with `n &= 0xff;` or `n = SEXT12(n);`
(`kuna_wordhelpers.rs (emit_word_parameters)`). A read of memory, or of part of a wider
variable, is extended in place (`word_read_excess`).

Four-byte arithmetic wraps on the machine, and the overflow of a `long` is undefined in C.
A sum, difference, negation or product that can overflow therefore computes in
`unsigned long`, also where only its low bits are stored: `gl = (unsigned long)gm + gn;`
(`kuna_wordhelpers.rs (wrapping_type)`). An `unsigned int` operand is no reason to leave the
cast out, since a `long` holds its values. Operands too small to overflow, such as two
words, need no cast, and address arithmetic is not changed. A signed result that prints
inside a larger expression is converted back, `(long)((unsigned long)gm * gn) >> 1`, or
`>>`, `<`, `/` and `%` would be unsigned (`restored_type`). The cast goes on the first two terms
as C groups them: `a + (b + c)` prints without the parentheses, so `a + b` comes first,
whatever type `c` has (`needs_unsigned`).

An `int` that can overflow computes in `unsigned int` by the same rule. It has 16 bits
there, so `gi + gj` prints `(unsigned int)gi + gj`, and `(int)((unsigned int)gi + gj) >> 1`
where the sign is read. A step by one stays `i + 1` where a comparison bounds it: a signed
`i < n` on the only way in, or on every way into the loop (`steps_inside`). So does a loop
variable that counts down from a constant and stops at zero (`counts_down`). A sum of an
address and a number that prints through an `int` is one of these too.

A left shift is undefined for a negative number and where a bit reaches the sign, so those
are unsigned too: `(unsigned long)gm << (n & 7U)`. The largest count comes from the known
bits: `(gi & 0xffU) << (n & 7U)` and `1L << (n & 0xfU)` stay as they are.

C defines no shift by the width of its operand or more, unsigned or not. The machine takes
counts up to 63 and shifts everything out. Where the known bits of a count allow the width,
the shift prints as a call: `SHL4(gm,n)`, `SHR4` and `SAR4` for a `long`, `SHL2`, `SHR2` and
`SAR2` for an `int` (`overlong_shift`). They return zero for such a count, and `SAR` copies
of the sign.

The start of a circular buffer is its address without the bits up to the highest one of the
size mask, `p & ~SHR2(0xffffU,LZCOUNT2(m))`. The TASKING dialect prints `ALIGN2(p,m)` for that
(`buffer_start`). A mask of zero clears nothing in both.

That is not enough where a register is read. It has 40 bits, and from `-O1` the compiler
leaves the upper eight as the sum made them. Neither a cast to `long` nor `& 0xffffffff`
drops them, so `>> 1`, `< 0` or a call reads another value than the original.
`kuna_wordhelpers.rs (wrapping)` finds the sums, differences and negations whose sign or
upper bits are read, also through copies, variables and bit operations. They print as
`SEXT44((unsigned long)gm + gn)`, a helper that puts the `long` together from its two words,
or as `ZEXT44(...)` for an unsigned value. An argument and a returned value always count as
read: the other side may look at the sign, and the compiler clears nothing on the way.

`0x8000` is an unsigned word there, and `-0x8000` stays positive. `negative_literal`
spells the word `(int)0x8000`, the `long` minimum `(long)0x80000000`, and the other `long`
values of that magnitude with a suffix, `-0x8000L`.
The two values of `?:` have one type, and beside an unsigned word a negative `int`
becomes one: `long v = c ? -1 : 0x8000;` stores 0xffff. `long_arm` finds that pair, a
negative `int` and a hexadecimal literal from 0x8000 to 0xffff in a result wider than
`int`, and the second one prints as `0x8000L`, in an assignment diamond and in a select
computed without a branch.

A five-byte value is a structure for that compiler, `undefined5`, with the lower
32 bits in `lo` and the upper byte, always 0 to 0xff, in `hi`. The compiler's own
40-bit `_accum` is a fixed-point type and saturates, so it cannot hold one.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_wideword.rs (PrintC::op_wide_ir)`
prints each op that reads or writes such a value as a call: `ADD5(a,b)`,
`SAR5(a,n)` for an arithmetic shift, `SLT5(a,b)` for a signed comparison and
`LT5(a,b)` for an unsigned one, `SEXT45(x)`, and `SUB54(a,n)` for the 32 bits
from byte `n` up. No in-place operator is used on it. A constant is `ZEXT45(c)`,
`SEXT45(c)` or, beyond 32 bits, `CONCAT14(high,low)`, also as either value of a select
computed without a branch: `v = (C) ? ZEXT45(0x800000L) : ZEXT45(0x1000000L);`. The product of two extended
words is one `long` multiplication, then extended. For a six-byte result,
`CONCAT24(high,low)` places the two words of `low` first, least significant
word first, then the full 16 bits of `high`. A zero low part uses the same
helper: the compiler cannot shift a structure. `SUB64(a,n)` reads up to four
bytes of that six-byte value at byte offset `n`, zero-filling above the end.
For a declared record, a slice that names a whole integer field reads that
field instead: `sample.tag`, not `SUB64(sample,4)`. The helper takes a
different structure type even when the two records have the same size.
A `float` that such a value is
made from or cut to keeps its bits, through `FLOAT_BITS(f)` and `BITS_FLOAT(x)`;
`kuna_bitcast.rs (storage_type)` gives the type its storage prints with. Those two
calls also replace the union compound literal that prints a 32-bit reinterpretation
for other compilers (`printc.rs (PrintC::op_bit_transfer_ir)`): this compiler has no
such literal, and an `int` member would hold half of the `float`. A signed target reads
`(long)FLOAT_BITS(f)`, and a `float` operand of a word helper `SUB42(FLOAT_BITS(f),2)`.

The processor has no floating point, so integer code that changes a sign bit is
the only source of a `FLOAT_NEG` or `FLOAT_ABS` there: a floating operator of the
source is a call of the compiler's library. The library's negation gives +0 for +0 and
leaves a denormalized number unchanged, so `-x` would not be that sign change.
`kuna_wordfloat.rs (PrintC::push_float_sign)` prints the operation on the bits,
`BITS_FLOAT(FLOAT_BITS(x) ^ 0x80000000)` or `& 0x7fffffff`, and for a `double`
`NEGATE_DOUBLE(x)` or `ABS_DOUBLE(x)`. The compiler also drops the sign of `-0.0f`,
rejects or misplaces a denormalized literal, and has no infinity or NaN.
`kuna_wordfloat.rs (PrintC::push_float_literal_bits)` prints those constants as
`BITS_FLOAT(0x80000000)` or `BITS_DOUBLE(CONCAT44(high,low))`, and every other as a decimal.

A `double` travels as two 32-bit words, and the compiler has no integer of eight
bytes to hold them, so the header's `undefined8` is a structure of four words.
`kuna_widedouble.rs (PrintC::op_double_ir)` joins two words with `CONCAT44`, and
`SUB84(DOUBLE_BITS(x),4)` is the upper word of `x`: a function that returns two loaded
words as a `double` ends in `return BITS_DOUBLE(CONCAT44(high,low))`. `AND8`, `OR8`
and `XOR8` combine the bits of two such values. `EQ8` tests integer equality across all
four words. It compares bit patterns, not floating-point values, so it distinguishes
positive and negative zero. A zero half stays explicit:
`CONCAT44(0,x)` for a zero-extended long and `CONCAT44(x,0)` when the long is
shifted into the upper half. A logical shift of a pair by 32 uses `SUB84` to
pick out the surviving long. No helper computes a floating-point number, so they
keep the sign of a zero, a NaN's payload and a denormalized number. For integer operations on
these four words, `ADD8` and `NEG8` propagate carries from the low word.
`SHL8` and `SHR8` shift across word boundaries and return zero for counts
of 64 or more. `SEXT58` extends the guard byte's sign and `LOW40` keeps the
low 40 bits. `SAR8` fills from the sign bit, and `SUB8` carries the borrow across words.
`CONCAT42` places a long above one word. `ZEXT58` and `ZEXT68` widen a
five- or six-byte integer without extending its sign.

`kuna_wideword.rs (definition)` has the C of each of these helpers, exact modulo 2^40
on five-byte values. The project header writes those the
code calls under `#ifdef _CCARM` (`kuna_unitcalls.rs (header_block)`); for another
compiler they are helpers to define, like the rest. The upper byte of a register that carries a 32-bit argument is not
part of the argument, and callers leave different values in it. A function that
reads it has a local for it, and starts with `v1 = entryGuard0 & 0xff;`
(`kuna_entryguard.rs (PrintC::emit_entry_guards)`), also when the prototype is
declared. If a declared one-byte parameter names the guard itself, the function reads
that parameter instead of requiring a second copy in shared state.
`entryGuard0`, `entryGuard1` and `entryGuard2` are the bytes of `a0`, `a1`
and `a2` at the entry. A function can read one even when the register
passes no argument. For instance, a saturating store reads the guard after the
function has written only the two halves. The header declares the guards its
functions read. The
environment must define them. Zero, or the sign of the argument,
would be wrong for some callers.

**Precondition:** whoever enters such a function sets the variable first, to bits 39 to 32
of the accumulator, for every entry. Only its low byte counts. A comment ahead of each read
says so. A caller that is decompiled in the same run does it: `kuna_callguards.rs (insert)`
copies the byte to the variable ahead of the call in the raw p-code, so it is the value that
reaches the call, whatever the sign of the argument. A caller that only passes on what it was
entered with reads the variable itself. `kuna_callguards.rs (due)` decompiles a caller again if
its callee turns out to read a byte that it did not set. Which bytes a function reads is
first estimated from its raw p-code (`kuna_guarddemand.rs`). The low word of a sum depends on
the guard bytes of its operands only if the sum can saturate. That of a product with an
unsigned factor never does, so its p-code has no limiter. No other sum does either where the
function itself turns saturation off in `ecfg` (`kuna_keptregisters.rs (idle_operands)`). In
an unknown mode the estimate asks for the byte, also if a value is stated for the entry: that
holds for the function's own C, and its callers do not rely on it.

Another call leaves no known byte in these registers; the C then has an `entry-guard` warning at the call and no assignment. An
indirect call, and a caller or callee outside the run, are not covered: a linked program has
to add the assignment there.
Missing definitions fail at link time; supplying a stale byte is not detected. A match of the function on its own says nothing about its callers.

With `carmelc tasking`, a sum or product that is exact in 40 bits and then limited to 32
prints as the function that `ccarm` builds from the same instructions:
`gl = _L_add_sat(gm,gn);` for the three statements with `ADD5`, `EQ5` and `SAR5` that portable
C needs. `kuna_taskingidioms.rs (plan)` finds the whole limiter in the final p-code:
`_L_add_sat`, `_L_sub_sat` and `_L_mac_sat` for a long, and `_add_sat`, `_sub_sat`, `_mult_r`
and `_round` for the upper word. It is a view of the printer and does not change the p-code,
so analysis, prototypes and other output languages do not depend on the dialect. A statement
that only computes a part of the limited value is left out. One whose value is also read
elsewhere stays, and so does its declaration. If a later operation reads all 40 bits of the
limited accumulator, it reads `SEXT45(_L_add_sat(gm,gn))`.

A limiter stays explicit when:
- its operands are not words or longs extended by their sign, such as a whole accumulator,
  or when the sum has a third term;
- an effect of `ecfg` is part of the sum, as with an unknown mode or one that limits or doubles it;
- a call, a store or an assignment that can change an operand stands between the operation
  and the statement that would print the call. An operand read through a pointer can be
  changed by any assignment to memory;
- an operand reads a volatile place, since the call could change how often it is read.

The header does not declare these functions, because the compiler does.

A caller can also read the byte that a call left above its result. A function whose callers
do so sets `resultGuard0`, or `resultGuard1` for `a1`, to it ahead of each return, and the
caller reads the variable behind the call (`kuna_callguards.rs (insert_results)`). The value
is what the code leaves there; the sign of the result plays no part. A function that returns
the result of another call reads that one's byte in turn. Where the byte is not known, as
behind an indirect call, the next statement asks for it, `v4 = callGuard0();`, with a warning
(`ActionCallGuards`). The call is a statement of its own there. The header declares
`callGuard0` and `callGuard1` and nothing defines them, so the program does not link until
someone supplies the byte. If nothing reads the byte, nothing is asked.

The TASKING dialect also declares the locals of one base type on one line, `int v1,*v2;`,
without the comment that names the register (`DeclarationLines`). Portable C keeps a line
with the register for each local.

What a function needs from its entry stands in one comment there, ahead of the first value:
`The environment supplies the caller's r2, r6.` (`Needs`). Portable C has a comment for each
value. The recorded warnings are the same in both.

A function that needs the entry stack pointer captures it first. Its provider must preserve
all three guard bytes. The function then copies each guard it reads before calling any
other function. Each such read carries an `entry-guard` warning. A whole accumulator that no
prototype passes, and whose low 32 bits are used, takes them from the provider `entryA1()`, as a
preserved register does (below): `v4 = CONCAT14(entryGuard1,a1AtEntry);`. A parameter that says what
the callers pass is better. A read that no local holds
calls `entryStateUnknown()` (below). The guard byte of `a3`, `a4` or `a5` is
part of a preserved register, below. See `tests/stages/kuna-carmel-entry-guard.xml`. Where the argument is half of a
`double`, `kuna_widedouble.rs (is_guard_input)` finds the accumulator that is read for
that byte alone, whose name would otherwise be the parameter's.

A register that the convention preserves has its caller's value on entry and is no argument.
A body that reads one before it writes it starts with `v3 = entryR7();`
(`kuna_entrysaved.rs (PrintC::entry_saved)`). The environment supplies the function, as it
does `entryStackPointer`: the header declares it, nothing defines it, and a comment and an
`entry-guard` warning name the register. The functions are `entryR2`, `entryR3`, `entryR6`,
`entryR7`, `entryRn2`, `entryRn3` and `entryRn6`, and for `a3`, `a4` and `a5` the long
`entryA3()` with the guard byte `entryGb3()`, and so on. A function calls each at most once,
ahead of every other statement. The parts of an accumulator come from the locals
`a3AtEntry` and `gb3AtEntry` that keep the two results, so they belong to one entry and no
helper has a call as its argument.

A provider is stable: it returns the same value however often one entry asks, and changes
nothing. For a program of one entry this is enough, with the value that the caller of the
original left in the register:

```c
unsigned int entryR7(void) { return 0x1234; }
```

The value has to be the caller's, also where the body seems only to save it. The slot it
goes to can be read again, by a load from a computed address or by a callee that got a
pointer into the frame, and the C is not checked for that. A nested entry needs the value
of its own caller.

They are functions since each entry has its own value. The C of a caller drops what it
leaves in a register that no prototype names, so a variable would give a nested callee the
value of the outer entry. A function that uses the value has a convention of its own, and a
`param <function>::<i> r7 <type>` directive makes its callers pass the register.

A register that the caller owns has a provider too, `entryR0`, `entryA0()` for the low 32 bits
of `a0`, and so on, for a body that reads part of one that no parameter covers. That is so where a declared
prototype omits a register, or gives a parameter less than the body reads, and where recovery finds
no argument. The prototype is not changed, and recovery does not see the provider. The warning says whether the
prototype was declared or recovered. `entryEst()` is the word with the conditions, whose other
bits a body keeps when it changes one. `entryBtr1()` and `entryBtr2()` supply the two history words
when an operation shifts a new bit into the previous history. A status read such as `push(est)` at entry can still see either of the last
two samples. `entryEstNow()` returns the newest pre-entry sample, `entryEstPrior()` the one
before it. Bit 15 marks a valid sample; an empty slot allows the read to fall through to a
newer sample. An unknown slot is not empty: the provider must stop rather than guess.
A value that none gives, such as hidden pipeline state, a `float` or a
part at another place than the halves, the low long and the guard byte, makes the function
call `entryStateUnknown()` ahead of its body. Nothing defines it, so the program does not
link; one that is supplied must not return.

**Precondition:** the result is the newest value of the register. A result that early
readers do not see yet is already in it, and `pendingR7` and `olderR7` have the values before
it (§2). Nothing is read where the value reaches no local, as when a save and its
reload cancel because no write is hidden at the entry. See `tests/stages/kuna-carmel-entry-saved.xml`.

**The recompile prelude.** `decompile_drive.rs (print_c_recompile_prelude)`
generates the typedef block that makes the other two renders compile: one
standard-C typedef per interned *core* scalar type (`typedef unsigned int
uint4;`, …; 8-byte integers always spell `long long` so the text is
data-model independent; `bool` is covered by `#include <stdbool.h>`,
and `#include <stdarg.h>` names the `va_list` a folded variadic prints
`va_start` on, and is written into the project header only for an export in
which the printer emitted such an initializer (a flag the printer sets on the
result, carried over the worker wire, never a search of the C text, so a string
literal cannot enable it), since a recovered function named `va_start` would
meet the header's macro; an AArch64 export that holds such a function folds
nothing; `char`/`void` are real C and emit nothing), a guarded `#define NULL ((void
*)0)` for the null pointers the bodies print (not `<stddef.h>`, whose
`max_align_t` would clash with a recovered record of that name and whose
`size_t` and `offsetof` a recovered function may be named), then the fixed Ghidra/kuna
`undefined` family — `undefined`, `undefined1..8` (3/5/6/7 mapped to the next
larger unsigned integer, each carrying a sizeof-divergence note),
`undefined16` as a one-byte-aligned `unsigned __int128` where the compiler has
the type (and is not clang on Windows) and a byte-array struct where it does
not, and `undefined32` as a byte-array struct. Any other width a project
names (a 9-byte global's `undefined9`) is defined by the header right after
the prelude as a byte-array struct of that width
(`decompiler/crates/kuna-console/src/kuna_undefinedwidths.rs (typedefs)`). The
scan reads tokens, not C, so it yields evidence, not a resolved type: a word
`undefinedN` is a candidate when it stands where a type could go (it starts the
text or follows `;`, `{`, `}`, `(`, `,` or a qualifier such as `extern`, past any
`__attribute__((...))` group), and not when `(` follows it, a member access
precedes it, `=` or `}` follows it, or a declarator position holds it
(`int undefined9;`, `char *undefined9`). Comments and literals are not read
(each becomes one space and the newlines it held), and a non-ASCII character is
an identifier character. Each candidate width also carries a flag: some use is
one C's grammar gives only to a type. In prototypes, call declarations, the
type block and the globals, a declarator after the word is that; in a body, only
a qualifier before it, an identifier right after it, or stars closed by `)` or
`,` (`(undefined9 *)p`) is, so `consume(undefined9)` and `consume(undefined9 *
scale)` stay candidates. Each function's own text is scanned once, by the
observer (`GlobalAliasNames::observe`, which a streamed export fills before it
releases a body); the header scans only the type block and globals it composes
and any record the observer never saw. A width gets
no typedef where a typedef in the prelude or the type block declares that name
(read from the declarations, statement by statement, so a record member named
`undefined9` does not count, a multi-line enum typedef does, and
`typedef unsigned char undefined9[9];` does), where it is only a candidate (the
flag is clear) and the header emits a function or object of that name: a
prototype that is kept, a call target declared once (several signatures for a
name emit only a comment, which declares nothing), or an `extern` line or string
view `#define` of a global (a comment beside the line is not read; an omitted
global declares nothing), where an enumerator of the type block has that name,
where it has a leading zero, or where it is wider than an `int4`, the widest size
a datatype holds. A width typedef is a type name like any other: a function of
that spelling gets the treatment `stat`'s does, its prototype omitted and
reported. A width the flag proves a type, whose name an emitted global object
also has, fails the export with a stated reason: the global's uses are already
written into the bodies (a streamed export has released them), so the header
cannot rename it, and a typedef beside it would not compile.
The
non-printer half of
the export (section enumeration, one-instruction disassembly, raw image
bytes, named data symbols for the `.asm`/`README.md` artifacts) lives on the
console engine, `decompiler/crates/kuna-console/src/engine.rs
(ConsoleProgram::sections, disassemble_at, read_bytes, global_data_symbols)`,
not in this folder.

**The streamed layout.** `kuna decompile-project --stream` (chapter
[00](00-overview.md)) drives these same renders one result at a time and
adds three pieces of its own, none of which a non-stream export can see.
The linear disassembly walk becomes **resumable**
(`decompiler/crates/kuna-console/src/project_stream.rs (AsmSweep)`): the
same section-by-section walk
`decompiler/crates/kuna-console/src/project.rs (build_asm)` performs (range by
range for a selected export, `project.rs (build_selection_asm)`, chapter
[00](00-overview.md)),
cut into steps against a code-byte budget, carrying its scratch state —
above all an in-progress `db` run — across the cut, so a chopped budget
shifts which step a byte is written in and not which byte is written.
`header_lines()` plus every step plus the data tail is the non-stream
`.asm` exactly. The **variables section** (`project_stream.rs
(render_variables_section)`) then carries what the labels lost: a
streamed sweep runs to completion long before any function has
variables, and an append-only file cannot go back under a label, so the
per-function `; arg:` / `; stack:` blocks are collected into one address-then-name
ordered `; --- variables ---` section appended after the sweep, ahead of the unchanged
`; --- data ---` tail (`project_stream.rs (render_data_tail)`). The set of comment
lines is exactly the set removed from under the labels. Finally the
README gains a second **layout** and an in-progress render
(`decompiler/crates/kuna-console/src/project.rs (render_readme,
ReadmeLayout, render_readme_streaming)`), the first describing the
streamed `.c`/`.asm` and the two extra files, the second adding a banner
and a status table while the export runs; the `Standard` layout is
byte-identical to what the single renderer emitted before it was split.
A third layout, `Progress`, is only ever rendered while a run is going: a
`--progress` export writes the `Standard` artifacts at the end, so
its running README inventories those, adds the feed form of `index.jsonl` and
`.streaming`, and says the `.c`/`.h`/`.asm` do not exist until the export
completes; the completed export writes the `Standard` README itself.

**The graph document.** `kuna decompile-graph`
(`decompiler/crates/kuna-cli/src/decompile_graph.rs`) is another additive reader
of completed program state: one JSON document holding every discovered function
with its recovered signature, parameters, C body and assembly, plus the call
edges between them. It adds no analysis facts, mutates no IR and changes no
existing C rendering, so it has neither an option row nor a DIV entry. The
field-by-field schema is `docs/cli.md`; what follows is why the document says
what it says.

Every question the document answers is answered by the surface that already owns
it, because two surfaces disagreeing about one program is the failure mode here.
Which entries exist and which of them have bodies is the whole-binary target
policy of §0.2 (`function_entries_canonical` for the rows,
`decompiler/crates/kuna-cli/src/decompile_all.rs (resolve_targets)` — i.e.
`function_entries_executable` — for the bodies), so an address that is callable
but not executable content is a labelled row — `import` for a pointer slot the
program calls through, `data` for a named address that is simply not code —
rather than a body lifted out of a pointer table. Naming such an address with
`--addr` does not buy an exception: the row would then contradict its own `kind`,
and what the run produced would be a plausible-looking function lifted out of a
pointer table. What a function *is* comes from
the shared per-function classifier
(`decompiler/crates/kuna-console/src/classify.rs`), the same one the browser
inventory groups by. Bodies and parameters come from the shared decompile loop
(`decompiler/crates/kuna-console/src/project.rs (decompile_targets)`), which
isolates a failure to one record — and that record's `error` is carried into the
document, so a consumer counting functions is not silently counting a subset.
Assembly comes from the listing walk
(`decompiler/crates/kuna-cli/src/disassemble.rs (function_listing)`), so an
undecodable byte inside a body is a `.byte` row and not the loss of the whole
listing. Edges come from the reference index `kuna xrefs` answers with, through
the same call-graph model `--reachable-from` walks
(`decompiler/crates/kuna-cli/src/callgraph.rs (CallGraph::callees_of)`).

The CLI graph module owns inventory containment, reachability and caller
completeness queries. Its scheduling module,
`decompiler/crates/kuna-cli/src/callgraph/plan.rs`, owns the iterative SCC walk
and recursion policy used by callee-first decompilation. Object-file consumers
share `decompiler/crates/kuna-cli/src/image.rs`: they read the selected Mach-O
slice and reject TE inputs that have no object-file view. These boundaries are
shared by the command drivers without changing edge rules or output ordering.

**Both ends of every edge are rows of the same document.** A reference into the
middle of a body resolves to the body, and one that lands in no discovered
function at all — a `CALL 0x0` off a nulled relocation, a branch into a gap
between entries — is not a call-graph edge and is not emitted, because a
consumer that has to model containment itself to use the edge list has been given
the wrong list. An edge's kind is the `kuna xrefs` kind, so the document and that
command cannot describe one program differently: `call`, `jump` for a tail call or
a branch into a neighbouring entry, and `data` for a function whose address is
materialized. The third is not optional decoration — it is how `main` has a
caller at all in a glibc program, where `_start` hands it to `__libc_start_main`
as a pointer, and dropping it would under-report exactly the indirection an
obfuscated program leans on. A materialized address that does not land on a known
function entry is not an edge (that is a string or a global, not a callee), and
where a caller both calls a function and mentions its address, the one edge
carries the stronger of the two kinds. A computed call whose destination is not a
decode-time constant has no static target and therefore no edge at all; it is
reported as `hasIndirectCalls` on the row that contains the call site — `CALLIND`
only, folded onto its function by the same ordered containment that decides which
function an instruction's references are listed under
(`decompiler/crates/kuna-analysis/src/listing/xrefs.rs (XrefIndex::has_indirect_calls)`)
— while a forwarding veneer's `jmp [slot]` is an indirect *branch* whose
destination is in fact known, and is reported as `forwardsTo` instead. An
imported API call, `call qword ptr [slot]`, is the case where a `CALLIND` *does*
carry an edge: the slot is a decode-time constant the reference walk reads out of
the instruction (§1.6), so the row is both an edge to the import and
`hasIndirectCalls`. A proven immutable relative ELF slot adds a Call to the
actual callee and a separate Read of the slot (§1.6). The physical
`hasIndirectCalls` flag still applies. Every decoded `CALLIND` site — resolved
or unresolved — is also directly queryable in ascending address order via
`XrefIndex::indirect_call_sites`
(`decompiler/crates/kuna-analysis/src/listing/xrefs.rs (XrefIndex::indirect_call_sites)`). An import slot
is only recoverable where the jump names it as a decode-time constant, so an
AArch64 stub that computes it across `adrp`/`ldr`/`br` is a `thunk` row with a
null `forwardsTo`.

**Ordering is total, so two runs of one command are byte-identical.** Function
rows are entry-VMA ordered; each caller's edges follow in first-reference order
with a contiguous zero-based `calleeOrder`, deduplicated on the callee. The key
is `address` and only `address` — a name is not unique in the document, since a
thunk, the pointer slot it forwards through and the callable they stand for are
three rows under one name.

**The document is C.** `codeC` names its language, so this surface refuses any
other rather than half-honouring the request, exactly as the project export does
(and it is excluded from the same auto-language policy, so a rustc-built binary
does not silently produce Rust in a field called `codeC`).

**Absent provenance is `null`, never a placeholder.** `analysisImageBase` is the
PE optional-header ImageBase when present and otherwise the lowest non-empty
loadable segment VMA, keeping it in the same static VMA space as the function and
edge addresses; a relocatable object has no comparable static base and reports
`null` rather than its synthetic loader layout. A field that could never be
filled is not carried: the loader retains no library-module mapping, so the
document has no module-qualified callee rather than a key that is always `null`.

## 9.8 The per-function type-definition preamble (`structdefs`)

The composite definitions §9.7 renders exist only on the whole-program
surface. A single function printed to a terminal gets none of them: a body that
reads `f->_flags` names `FILE` in its signature and nothing says what a `FILE`
is, so the layout the decompiler recovered — the thing the field accesses are
printed *against* — is invisible on the surface most callers actually read.
`option structdefs on` (P9 sub-decision `type-definition-preamble`, default off)
prints it, above the function, the way angr prints its typedefs.

**What the preamble contains** is the definable types that function's own C can
name: composites, enums and typedefs, never core types.
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_structdefs.rs
(referenced_types)` collects the function's semantic type surface — the
prototype's return and parameter types, every Varnode data-type, and every
mapped Symbol type behind a HighVariable — and walks each one's dependency cone
(`kuna_structdefs.rs (visit)`): the typedef base first, then the component
sub-types `substrate/dtype.rs (Datatype::get_depend)` reports — a pointer's
pointee, an array's element, a struct's fields — pushing each definable type
after everything it depends on. The result is definition-before-use over
exactly the referenced subset, which is the order §9.7's
`TypeFactoryImpl::dependent_order` produces over the whole factory, computed
here from the roots instead so a whole-binary run costs the types a function
touches rather than the types the program interned.

A Windows callback typedef (`wintypes`, `WNDPROC`) also needs the types of its
result and parameters, which no other typedef spells in its own text. Both walks take
them from `Datatype::kuna_sdk_typedef_needs`: what the typedef holds by value or names
through a typedef comes before it, and a record it only points at comes after, since
the header has already declared that record by its tag and the record may hold the
callback (`WNDCLASSEXA::lpfnWndProc`).

**Those roots are chosen to be a superset of what the printer spells.** Every
type name in the emitted C is read off one of them — a local declaration off a
high or its mapped symbol, the signature off the prototype, a cast off the
Varnode type it casts to — so the preamble cannot omit a definition the body
refers to. Collecting from the emitted token stream instead would be exact for
names that print, and would miss the struct behind `p->field_0x8`, whose tag
name the C never prints at all. The cost of the choice is the opposite error: a
type carried by a Varnode that contributes no token can be defined above a
function that never names it.

**One renderer, two surfaces.** `printc.rs
(PrintC::emit_type_definition_preamble)` hands the subset to the same
`printc.rs (render_type_definitions)` §9.7 builds the export's `.h` type block
with, so a preamble line and a header line for one type are the same line: the
forward-declaration block first, then bodies, an incomplete struct printing as
`typedef struct FILE FILE; /* opaque */`, a padding gap as `undefined1
_pad<hexoff>[N];`. Each record is the factory's, which is also what the JSON
`types` array lists: what the function's own calls through a field state is
cast at those calls (`calltargettype`, chapter [05](05-types.md)) and never
declared by the render. A project export's header declares such a field where all
the calls the export prints agree, and so do the preambles and `types` of a
buffered `decompile-all` or `decompile-graph`, once its batch is final. The
preamble is
emitted as whole lines rather than tokens, before
`begin_function`, because a type definition has no `PcodeOp` or `Varnode` for
the markup back-end to bind to. A `kuna decompile-project` export therefore
*suppresses* the preamble in its bodies
(`decompiler/crates/kuna-console/src/project.rs (decompile_pulled)`): those
bodies include a header that already carries every definition, and printing them
again above each body would redefine them. The suppression is keyed on a batch
option that says exactly that — *this caller renders a header that defines these
types* (`DecompileOptions::header_carries_types`, set by the export surfaces and
by a `--jobs` worker serving one, which is the worker the export asks for the
`.h` type block with `--jobs-types`). It is deliberately **not** keyed on
`want_proto`: `kuna decompile-graph` asks for prototypes too, and its document
is per-function C with no header artifact, so it keeps the preamble inside
`codeC` exactly as `decompile-all` keeps it in `code`. The preamble is
documentation rather than a translation unit — a `undefined1` padding member
needs the export's recompile prelude to compile — which is the other half of why
the definitions stay in the header on the surface that is meant to rebuild.

**Two disclosed roughnesses.** A definition whose name is also a function name
prints directly above that function's own definition: `typedef struct stat
stat;` over `int stat(char *a0,stat *a1)` is not a translation unit a compiler
accepts, and the export's `.h` says as much where it drops such a prototype
(§9.7). The preamble does not apply that guard — it is documentation, and
hiding the layout of `stat` from the one function that is about to use it costs
more than the collision does. And the over-inclusion the Varnode-rooted walk
buys (above) is real: a function whose only contact with `FILE` is handing
`stdout` to a callee still gets `FILE` defined above it. On a stripped corpus,
where a libc shell has no members and so pulls nothing else in, that is about one
definition in seven (55 of 367 over stripped `cmp`, `od`, `find`, `tar`); on
their unstripped twins it falls to 50 of 10,912, because a DWARF type the body
does not name is almost always a dependency of one it does.

**The preamble is C, and says so by declining.** The renderer builds the
project export's `.h`, so its output is C whatever the active output language
is: under `--language rust` a `struct X { … };` block carrying Rust-spelled
field types would be neither valid Rust nor readable C. `kuna
decompile-project` refuses a non-C output language outright for exactly that
reason (§9.6, §9.7); the preamble takes the same decision one step smaller —
it declines, and the body is emitted as it would have been. Teaching the
definition renderer the language plane is that plane's work, not this option's.

**The machine-readable half.** `decompile_drive.rs
(extract_type_definitions)` reports the same set as the `types` array of a
`kuna decompile-all --json` function record: one object per type carrying its
name, its definition text (`kuna_structdefs.rs (definition_text)` — the body for
a complete composite, the enum block, the typedef line, or the opaque forward
declaration) and its size, so a consumer reads a recovered layout without
parsing C out of `code`. The key is always present and is empty unless the
option is on: the array and the printed preamble are one decision. The factory
can hold two data-types under one name — a DWARF image carries both the
forward-declared `struct _IO_FILE` and the defined one — which the rendered text
already resolves by printing one forward declaration and one body;
`kuna_structdefs.rs (dedup_by_name)` applies the same rule to the records, since
two entries for `_IO_FILE` reporting size 0 and size 216 is a contradiction a
JSON consumer has no way to resolve.

## 9.9 Constant addresses named as globals (`globalref`)

A pointer-typed constant that no global Symbol covers has exactly one spelling
in the pointer arm of `printc.rs (PrintC::push_vn_explicit_ir)`: the forced-hex
integer behind a typecast, `sub_e4ca((struct_2 *)0x2b080)`. Upstream reaches a
name only through `coreaction_render.rs (ActionConstantPtr)`, which links a
constant to a Symbol that already exists, and a stripped image has none for most
of its data — while kuna prints `dat_2b080` two statements away for the same
address, because *reading* an unnamed global goes through the unnamed-location
leaf (§9.3), which names it. The type campaign made the cast commoner rather
than rarer: once a callee's parameter is recovered as `struct_2 *`, the
constant a caller passes it is typed `struct_2 *` too, so `sub_e4ca(0x2b080)` at
the campaign baseline became `sub_e4ca((struct_2 *)0x2b080)` (572 such casts on
the functions kuna and IDA both emit before the campaign, 1,118 after it). IDA
prints `sub_E4CA(qword_2B080)` and no cast.

`option globalref` (P9 sub-decision `constant-address-global`, values `off`,
`on` and `views`, default **views**, which is `on` plus the readings under
*Views* below) prints such a constant as `&dat_<addr>` — the name the unnamed-location leaf
already uses, or `DAT_%08x` under `namestyle ghidra` — and records the global as
an object of the pointed-to type. The expression then has exactly the constant's
pointer type, so the cast is gone because the object is declared at that type,
not because it was suppressed, and its value is the address it replaces
wherever `dat_<addr>` is placed at `<addr>`. The decision is
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_globalref.rs (Plan::decide)`,
consulted at the top of the pointer arm after the string probe (§9.4) and
before the NULL token and the cast; `printc.rs (PrintC::push_global_ref_ir)`
emits the `&` and the name, bound to the constant Varnode for markup.

**Where a global can be.** The object loader classifies its sections once
(`decompiler/crates/kuna-analysis/src/loader/kuna_globalref.rs
(holds_program_objects)`): an allocated section of initialized, read-only or
zero-filled data is a place a program object can live; code is not, a TLS
template is not (its addresses are offsets, not run-time locations), and
neither are the tables the toolchain and the run-time loader own even when
their kind says data — `.got`, `.plt`, `.eh_frame`, `.gcc_except_table`,
`.interp`, `.dynamic`, the PE import/export/exception/relocation directories,
the Mach-O symbol-pointer and unwind sections. The merged ranges reach the
engine as `infra/architecture.rs (Architecture::globalref_ranges)`, installed by
the object bootstrap beside the `litpoolconst` ranges; every path without a
section table leaves them empty, so the rule is inert for the XML datatest
corpus. Under `views` a second set of ranges joins them on one target: an
M-profile ARM image (Thumb only, `kuna_armfloatabi.rs (thumb_only)`) links its
constant data into the flash `.text` output section, as every Cortex-M startup
script does, so its tables and strings lie inside an executable section that is
not data. `decompiler/crates/kuna-analysis/src/loader/kuna_globalref.rs
(flash_object_ranges)` gives the allocated executable sections of such an image,
which reach the engine as `infra/architecture.rs (Architecture::globalref_flash)`;
an even address there can start an object, an odd one is a Thumb code pointer
and keeps its spelling (`reg(0x10035)`), and every other image has none. The
ranges bound which constant addresses become `&dat_<addr>`; a
`dat_<addr>` the body already reads or writes directly is declared wherever it
lies, a GOT slot or an import address table entry included (*The declaration*
below).

In an address space whose unit is larger than a byte (CP1600 `ram`, the AVR
and PIC code spaces), a constant can be a machine word index without being a C
object address. An exact symbol match does not prove that an untyped or integer
constant is a pointer there:
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs (is_pointer)`
also requires address-use evidence in that space. Followed forward through at
most three INT_ADD, COPY, INDIRECT or MULTIEQUAL steps
(`coreaction_render.rs (search_for_space_attribute)`), the constant must become
the address operand of a LOAD or STORE in that space, or reach a value whose
pointer type names it. A CP1600 function declared to return `uint2` that
returns 0x65a7 therefore prints `return 0x65a7;`, not `return (uint2)&cell;`.
The pointer type inferred for the stack-base register (the cspec's stack
pointer, CP1600 `R6`) is not an address use either. A constant COPYed into that
register needs the same evidence when neither the constant nor the register is
type-locked (`coreaction_render.rs (copies_to_inferred_stack_base)`). So a word
index that a branch selects into `R6` and the function then returns as an
integer keeps both numeric alternatives. Pointer-typed uses still resolve as
addresses: the same function declared to return `uint2 *` prints
`return &cell;`, and so does a constant passed to a declared pointer parameter,
stored into a pointer-typed global, compared with a pointer, or held in `R6` and
stored through. In both cases an exact function entry is still accepted, on the
same two readings as the function-entry escape
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_inferfuncentry.rs
(entry_escape_applies)`, applied by `coreaction_render.rs
(lacks_word_address_use)`). A C function pointer on these targets is the
entry's word address, so an AVR callback passed to an undeclared registration
function keeps its name, and so does a function entry selected into `R6`.
A Carmel loop-status read compares `lea` with a fetch address in the
original image. That number stays literal even at a function entry: the
address of the recompiled function can be different.

**What one function knows.** `kuna_globalref.rs (plan)` walks the function
once when its document starts, and records three facts:

- the constant values the function reads *as numbers* — a non-pointer constant
  read by an ordering compare, a multiply, a divide, a remainder or a shift
  (`kuna_inferfuncentry.rs (reads_as_integer)`, the question the function-entry
  escape asks of a constant that lands on a function entry: coreutils `tail`'s
  `BUFSIZ` is `0x2000`, which is that image's `_DT_INIT`);
- every direct access to the default data space — the `dat_<addr>` the body
  reads or writes — by start, width and type (a memory apart from the code also
  gives its accesses, below);
- for each in-range constant address, the pointed-to types the function reads it
  at: through `void *` only, at one other type (a `void *` use besides it is
  fine), or at two (`Seen`).

**What it refuses.** The constant keeps its cast when the address lies outside
every range (a pointer-typed `0x1`, `0xffffffff` or `-1` is not an address, and
is 21% of the corpus's constant casts); when a global Symbol already covers it
(that is `ActionConstantPtr`'s case, and minting a second name would collide);
when the same function reads the value as a number; when it uses the address at
two different pointed-to types; when it also reads or writes the storage
directly at another start, width or type — `sigemptyset((sigset_t
*)0x2b460)` beside `v2[1] = (void *)dat_2b460;` in `ls` would declare a
`sigset_t` the next statement reads as a pointer, and a direct `int` read beside
an `unsigned int *` use would change what a compare on the direct read means once
the header declares the global; and for a pointer to code. An `undefinedN` direct
read is accepted against an unsigned integer of the same size, since that is the
C type the export's prelude defines it as. A `void *` constant needs one more
thing: the declared object's pointer must convert to `void *` exactly as the
cast did, which C does for an argument (including a `void *` operand of a
`repstring` copy, fill or compare builtin, 03-ssa §3.5), a returned value, a copy
or store into `void *` storage and an equality test against another `void *`, and
does not for a compare against a pointer of another type. An address the function only ever
uses through `void *` is declared at the one type it reads the storage at
directly (`Plan::direct_type_at`), or as the unknown byte.

A reader that takes the address as a pointer to a record `structsynth`
measured (chapter 05) is a view of the object rather than a claim on its
declaration: a headless record is the members one callee reads, and another
callee or a direct access of the same function reads the object at another
type. Where the two-type or direct-access refusal would fire and such a reader
is among the uses, the address is judged again without the record readers
(`Plan::decide`, `Plan.plain`): the object is declared at the type the other
uses agree on, or at the direct type, or as the unknown byte, and each record
reader prints the name through a cast, `setup(&dat_4020,argc);
tick((struct_0 *)&dat_4020);`. Without it the refusal keeps every use of the
address a cast integer, `tick((struct_0 *)0x4020)`. The record reader is named
so under every `structheadless` value, `off` included; the other uses are judged
without the record readers only while `structheadless` is on, and under `off`
keep the refusal, so the one spelling `off` changes is the record reader's
`(struct_0 *)0x4020`, which becomes `(struct_0 *)&dat_4020`.

**Views.** Under `views`, an address the two-type or direct-access refusal
would keep is judged again (`kuna_globalref.rs (Plan::judge_view)`): the
object is declared at the one type the direct accesses at its start agree on,
or as the unknown byte when the function never reads it directly, and every
reader of another type reads the name through a cast, `zero((char
*)&dat_30004030,0xc); seti((unsigned int *)&dat_30004030,a0);` beside
`return dat_30004038 + dat_30004030;`, where `on` keeps both casts on
`0x30004030`. A view never changes the type a direct access is declared at:
that type is what the access computes with (the width of a compare, the
extension of an argument passed on to a wider parameter), so it is the
declaration, and the reader of another type is the one that takes the cast,
`bumpi((int *)&dat_30004070)` beside `take(dat_30004070)`, an `unsigned int`
passed to a `long`. Every direct access stays in the function's list of
objects (`Plan::direct_objects`), so the header's choice across functions
sees it (*The declaration* below). A direct access that overlaps the object
at another start or type still refuses, and so does an address the function
indexes or adds to or subtracts from (`Plan.indexed`, a `PTRADD`, `PTRSUB` or
integer add reading it), since a biased base such as `tab - 1` need not start
an object at all: those keep `on`'s verdict, so a table base the function
indexes as `short` and also reads directly as an `unsigned short` stays
`((short *)0x30004092)[a2 & 1]`. Finally `views` refuses the bound of a pointer walk
(`kuna_globalref.rs (is_bound)`): a constant an ordering compare reads, or an
equality whose other operand is a pointer stepped by a constant through
copies, casts and joins (the cursor `p = p + 4`, or one an -O0 frame slot
reloads). `for (p = arr; p != arr + 4; p++)` compares against the address one
past the array, which is the start of whatever object follows it; `on` named
it as that object, `v2 != &dat_30004060`, an `int *` against the `long` the
next function declares there, and `views` keeps `v2 != (int *)0x30004060`.
A list walk's head compare (`p = p->next` until `p == &head`) steps by a load,
not a constant, and is still named.

**The declaration.** `decompile_drive.rs (extract_global_objects)` reads back
off the printer, after `print_c`, every address the function named and every
piece of unnamed program data it read or wrote directly, each with the C
declaration the structure-member declarator builds for it (`printc.rs
(declaration_text)`), its size, and whether it stood for `void`, was a direct
access, or is a record or union. Unnamed means that no global Symbol covers it,
wherever it lies: an import's GOT slot, which a PLT stub jumps through, counts
too, though it lies outside the sections the loader classifies as program data,
so the stub's `(*dat_<slot>)()` names a declared object. The code address a
branch or call names is a reference, not storage the body reads, and is never
declared. They travel as `FuncResult::globals`, which
the `--jobs` wire carries like the type records, and
`decompiler/crates/kuna-console/src/project.rs (global_declarations)` turns
them into one `extern` line per named address in the `decompile-project`
header, in a block of its own between the type definitions and the
prototypes. The header can hold one declaration per address, and every
function declares the object at the type *it* uses it at, so the choice is
constrained by what the declaration does to the other functions: it is what
every direct `dat_<addr>` read and write compiles against, and a scalar of
another type than theirs would silently change what they compute — a signed
compare turned unsigned, a store truncated — where a pointer of the wrong
type in a body that takes the address is a diagnosed mismatch. So a record or
union some function takes the address of wins, the larger first (a scalar
access of it does not compile at all); otherwise the one type the direct
accesses agree on; otherwise, when the program reads the address directly at
two types, nothing is declared and a comment says why, unless the batch
reconciled it first (**Globals read at two types**, in the pointer-argument
section above); and with no direct access, a type is preferred to the unknown
byte a `void *` use stands for, then the larger object, then the declaration
more functions make. For a global the batch did not reconcile, every other type
is listed in a comment on the line; a reconciled one carries its other types in
the casts, and one declared by its bytes keeps a comment naming them. Over the 45 exports of the cast
corpus that is 891 declarations, 173 of them with such a comment and 60
addresses left undeclared; `gcc -fsyntax-only` reports 36,471 errors against
36,648 without the option, because direct reads of a now-declared name
compile, and 15,348 warnings against 14,962, the difference being the
incompatible-pointer warnings of those 173 addresses and pre-existing
diagnostics a declared name lets the compiler reach. An array is not a record
for this purpose: it decays to a pointer, so a scalar compare against it
compiles to something else. `project.rs (names_any_type)` reads the
declarations too, so a `struct_N` that only a global names is still redone by
the `structsynth` convergence sweep and kept by the header's type pruning.
A `dat_<addr>` the functions only read and write directly, with no function
taking its address or indexing it, is declared too, by the same rules: the one
type the direct accesses agree on, or nothing and a comment when they disagree.
Without that declaration an otherwise complete exported function using an
ordinary scalar global did not compile. Such a name is left undeclared, with a
comment naming the other global, when its bytes overlap another address the
functions name (an 8-byte store `dat_4020` and a 4-byte read `dat_4024` of its
upper half, as gcc merges adjacent field stores): two declarations would make
one storage two objects, so a store through one would never reach the other.
An address some function takes keeps its declaration either way.

Named global references retain whole mapped declarations through
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_namedglobals.rs`. The C printer
records the actual emitted name only when a mapped data object is referenced,
including field and array accesses. Storage base, extent, and whole symbol type
must agree with the mapping; split or uncertain mappings are not guessed. The
per-function collection resets at each print and excludes substituted literals,
stack objects, and function symbols. A direct reference always takes its own
data address. For a large merged variable the printer looks up its first
data-space member once, remembering absence too. This lookup is valid only
during the immutable function print. Each access still records its own name,
type and read or write role. Project extraction includes these facts even
when synthetic address naming is disabled. Whole symbol types describe the
object declaration, rather than the scalar type of a partial access. A volatile
read or write through an annotation also records the symbol at its storage
base, so an imported MMIO register that the body names gets its declared
volatile type in the project header. A symbol in a namespace is not recorded:
its printed spelling is not a C declarator, and its leaf may be another
object's name. A project export (`decompile-project`, its `--jobs` workers and
`--stream`, and the browser's project) first moves each loader data symbol
installed under a namespaced demangled name back to the global scope under its
symbol-table spelling (`decompiler/crates/kuna-console/src/engine.rs
(ConsoleProgram::use_linkage_data_names)`), so the `.c` reads
`_ZN2ns7counterE` and the header declares it, the one name C can link
against. `decompile` and `decompile-all` print `ns::counter`.

For SVD fields, `kuna_mmiomask` names a C `INT_AND` constant only when the
other operand traces through copies or same-width casts to a volatile read
of the matching address and width. The macro expands to the literal the C
printer would otherwise emit. It is defined before the statements and
undefined at the end of the function. The rule changes no load, store, mask,
or comparison.

An integer `INT_ADD` of a constant and a non-pointer offset can still compute a
pointer: a declared pointer member stores it, or a CAST or COPY consumes it at a
pointer type. When types are printed (a project export or `structdefs`), the
pointer is the target's width with byte-sized words, the constant addresses a
complete named data object, and the other operand is an index the binary scaled,
widened or masked (a multiply or left shift by a constant, a sign or zero
extension, an AND with a constant below 0x10000 such as the `index & 0x3c` a
compiler folds `((index >> 2) & 0xf) * 4` into, a sum of those, through CASTs
and COPYs that are not from a pointer),
`printc.rs (op_named_pointer_add_ir)` relocates
the constant through `kuna_namedglobals.rs (object_address)` and keeps the
addition at pointer width, `(float *)((unsigned long long)((unsigned char
*)&arena + 0x40) + index * 4LL)`, so the byte offset is not scaled again and
the recompiled pointer lands inside the generated object rather than at the
original binary's address. A consuming CAST already spells the pointer type,
so the printer adds the pointer cast only when nothing else does. Any other
operand (a parameter, a load, a value cast from a pointer) may itself be an
address, making the constant a byte offset that merely falls inside a global
(`heap + 0x4060` beside a `gbuf` at 0x4040); relocating it would move the
pointer into the global, so it keeps the raw constant. Integer results,
unmapped constants, and other output languages print as before.

A scalar named object is not simply declared at its symbol's type, because the
body reads it at the type the printer gave each varnode, and an image symbol
is usually an undefined type the prelude spells unsigned (`undefined4` is
`unsigned int`): declared so, `if (count <= -1)` becomes an unsigned compare
that is always true, `total >> 2` a logical shift, and `scale * k` integer
arithmetic converted to a double, all without a diagnostic. The printer
therefore records each whole-width read and write, whether it prints the
global's own varnode, a register copy merged into its variable, or the value a
dereferenced `&name` loads or stores. A read whose uses keep its bits under any
integer of its width (a copy, a return, a call argument, a store, a
truncation, a same-width cast, an equality at `int` width or wider or with
zero, wrapping arithmetic whose result is assigned, or an assignment of the
value a dereferenced `&name` loads to a variable of its own) accepts the
symbol's type. The global's own varnode, or a register merged into its
variable, is judged by its uses however it was defined: after `g = *p`, the
reads of `g` print as `g`, so a load defining it says nothing about them.
A read that an ordering, a division, a
remainder, a right shift or an extension reads, directly or through
arithmetic printed inline, needs the signed or unsigned integer of its width,
and a float operation needs the float. A pointer or float varnode names its
own type, and a use outside these makes the read a conflict. A store of an
integer or pointer keeps its bits under any integer declaration, so stored
types count only where a float is involved or nothing reads the object. A
function whose reads all accept any integer declares the symbol's type as a
placeholder that yields to the integer type the other functions agree on;
disagreeing types, or a placeholder against a pointer or float, are reported
as read at two types and left undeclared, the existing rule for `dat_<addr>`.

The header exporter diagnoses one name at multiple addresses and multiple names
sharing one address instead of silently combining or splitting their storage.
Whole named objects also retain the independent-storage overlap guard; overlapping
views require shared storage instead of separate declarations. A connected group
of consistently typed, fixed-size character arrays can share its earliest array
when that array contains every byte of the group
(`decompiler/crates/kuna-console/src/kuna_stringoverlaps.rs (declarations)`). The
header declares that owner once and defines each contained name as an array
lvalue at its byte offset into the owner. This preserves array extents, address
taking, shared writes, and relocation when the owner is linked. A conflicting
name or type, a name used by a parameter, local, or member elsewhere in the
emitted C, an uncertain extent, a non-character view, or a group extending
beyond the owner keeps the existing diagnostic; no independent overlapping
objects are declared. Streaming exports retain the name evidence before discarding
each function body, so the same collision checks apply regardless of arrival
order. A header built without complete body evidence keeps the diagnostic.
With `globalref`
on, a native `void *` constant into a complete mapped object is rendered relative
to its base, including interior field addresses. Requesting type definitions
(`structdefs on` or the shared header of a C project export) extends this to
typed object pointers. An explicit cast retains
the requested pointee type, even when a byte array owns the storage. Function
pointers keep their separate rendering. Loader metadata remains numeric: only
addresses in the loader’s program-data ranges can name relocated objects. This
preserves relocation of
the object when the generated C is linked. Split mappings, uncertain extents,
non-byte-addressed spaces, shadowed names and names requiring scope or identifier
rewriting keep the existing rendering.

**Data in several memories.** A Harvard target numbers each of its memories from
zero, so an address alone names no datum: the 8051 has an `INTMEM:0x30` and an
`EXTMEM:0x30`, and CODE has a byte 0x30 too.
`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_dataspace.rs` says which
spaces are memories, and which of them are apart from the default code space.
A generated name carries its space unless that is the default data space
(`printc.rs (data_name_in)`): `dat_30` on AVR, whose processor spec makes `mem`
that space, and `dat_INTMEM_30` or `dat_EXTMEM_30` on the 8051, whose spec names
none. A target with one memory keeps `dat_<addr>` everywhere, and `ghidra`
naming keeps `DAT_%08x`.

The plan keeps each unnamed direct access outside the code space with its space
(`Plan::separate_objects`), volatile ones included. It does so for an image that
reports no data sections as well, since sections describe the code space.
`kuna_namedglobals.rs (References)` keys named objects by space, address and
name. `GlobalInfo::space` carries the memory to the header, where equal
addresses in two memories are two objects, and the declaration's comment gives
the place in the units a `data` directive takes:
`extern unsigned char dat_INTMEM_30; /* INTMEM:0x30 */`.

**An indexed table is an array (`elemptr`).** With `elemptr` on (05-types
§5.2), a constant address that is the base of a `PTRADD` indexed by a computed
value is an array's first element, and `plan` records it (`Plan::indexed`). The
name then prints without the `&` (`printc.rs (PrintC::push_global_ref_ir)` asks
`Plan::is_array`): `dat_4020` already has exactly the constant's pointer type in
C, so `dat_4020[v1]` is the same address and the same element as
`*(unsigned char *)(v1 + 0x4020)`. `extract_global_objects` declares it `T
dat_4020[]`, an array of unknown length, and `global_declarations` prefers that
declaration over a scalar one another function makes when no function reads the
name directly: an indexed body does not compile against a scalar, and a direct
read does not compile against an array, so with both present the address is left
undeclared with a comment, like two direct types. Two functions that index the
address at different elements (`char dat_4020[]` and `unsigned char dat_4020[]`)
leave it undeclared with a comment too: a body reads `dat_4020[i]` at whatever
element the header declares, so either declaration would change what the other
body computes. The batch's agreement pass (05-types §5.2) keeps that from arising
within one process; a sharded `--jobs` worker cannot see the other functions, so
it names no table an array at all (`Funcdata::kuna_elemptr_objects`), nor does
any run of several functions that is not the callee-first batch, and a pool
prints what the serial run with `--option protoorder off` prints. An
array whose storage this function also reads or writes directly keeps its cast
(`DirectAccess`). With `elemptr` on, `plan` also takes an undefined word
(`undefined2 *`) and an unsigned word of the same size read at one address as
one object, named by the unsigned one, the way `same_object` already reads a
direct access (`Seen::merge`): a caller that copies `0x4b000` into a pointer
variable and passes it to a callee whose parameter `elemptr` declared `unsigned
short *` reads the address both ways, and would otherwise lose the name to the
two-type refusal. A global no symbol names that a function reads directly and
`elemptr` typed an element pointer (`dat_5068 = malloc(0x100)`, `dat_5068[i]`)
is declared in the header too, `extern char *dat_5068;`, although no function
takes its address (`GlobalInfo::elem`): its subscripts read the element that
declaration names. A Varnode of that storage at another type, such as its value
before a call, which nothing prints, is not a read of it at that type, because
every walk over the Varnodes holding it agreed on the pointer.

**The value is the binary's.** `decompiler/crates/kuna-cli/tests/decompile_all_cli.rs
(a_constant_address_named_as_a_global_round_trips_through_the_printed_c)`
exports a non-PIE fixture whose data has no symbols both ways, compiles each
witness caller exactly as printed against the export's own header with gcc and
clang, links it with every `dat_<addr>` placed at `<addr>` and the fixture's data
mapped where the binary keeps it, and requires the printed callers to compute
what the binary computes, with the option on and off: a record, two scalars, a
table and its one-past-the-end, a `void *` libc argument, a pointer compare and
a `char *` that is not a string, and four controls that keep the cast.

**Measured.** Over the 45-binary cast corpus (coreutils `fmt`, `ls`, `sort`, `du`,
`cp`, `tail`, `wc`, `grep`, `gzip`, the four diffutils, `tar` and `find`, each at
O0, O2 and O2-noinline) every one of the 1,883 lines the option changes is the
`(T *)0x<addr>` → `&dat_<addr>` substitution and nothing else, removing 1,979
casts; with the option off the output is byte-identical to the build without it.
On the 4,815 functions kuna and IDA both emit, casts fall from 45,126 to 44,001
and no function gains one. Variables and types are untouched, so `type_match`
cannot move (1,609 perfect functions in both arms of the 444-slice sweep).
`views` against `on` over the 87,514 functions of the decbench corpus (x86-64
and ARM Cortex-M at O0, O2 and O2-noinline) changes 1,702 bodies and no variable
or type: 893 constant-address casts become a bare `&dat_<addr>`, 2,740 more
addresses are named and keep the cast their reader needs, and 460 walk bounds
`on` printed as the object after the array keep their address. Casts fall from
469,295 to 468,874; 520 functions have fewer and 308 more, every one of them a
walk bound. In every DWARF twin with a symbol table, no newly named address is
a function entry or lies inside a function, and the headers of the six
crazyflie exports declare no directly read `dat_<addr>` at another width or
signedness than `on` does. Two
limits remain: a Thumb function's own bytes read as data (a checksum over its
code) are named `&dat_<addr>`, since the flash sections hold code as well as
constants, and a string in flash prints as `&dat_<addr>` rather than as its
literal.


Declared function-pointer types retain their embedded prototype in C declarators.
The modifier walk includes the function's argument suffix and continues through
its return type. Callbacks therefore emit as `void (*callback)(int4 *)`, including
when passed a frame object that the callback can modify, rather than as a byte
pointer with a call applied to it.

An incoming high variable bound to a function-parameter symbol is declared in
the signature. The local declaration walk uses that recorded identity before
its storage fallback in every mode: a later asserted local in the same register
must not hide the input's category or cause its body references to be renamed
to an uninitialized local.

When `stackviews` is on, a multi-byte LOAD or STORE through a reinterpreted
pointer uses `__builtin_memcpy` and a typed C compound literal. Casting a word
pointer over an integer local does not establish C aliasing: both GCC and clang
can otherwise optimize a later integer read to its old initializer. The copy
preserves the bytes and evaluates the pointer and value once. This fallback is
C-only and bounded to scalar accesses of 2, 4 or 8 bytes. With `stackviews` off,
a function that recovered narrow-parameter backing copies only accesses that
resolve inside that backing; other reinterpreted pointers keep their ordinary
dereference.

Bounded indexed accesses into a recovered backing object also copy their bytes,
including one-byte loads and stores. The byte pointer starts at the whole backing
object, with the original constant displacement and scaled index terms. Indexing
from the address of a struct field would leave that C subobject at the next field,
even when both fields occupy the same physical frame extent. The emitter checks
that the address interval and access width fit the containing symbol, and leaves
unresolved cases unchanged. Ordinary byte accesses keep their existing syntax.

`kuna_stackassign.rs` handles direct scalar assignments into a type-locked frame
layout that declared call uses reinterpret as another object. The declared layout
is retained. Stores copy bytes from a scalar compound literal at the original
displacement instead of assigning a pointer to a struct or imposing the declared
field's numeric type on a later incarnation. COPY and same-width CAST retain the
source representation; computed stores use the opcode's result type, including
floating arithmetic and numeric conversions. A recovered standalone byte-array
local that receives a same-width floating representation uses a byte-copy store
from the scalar expression, including any preceding numeric conversion. One-byte
SUBPIECE reads defined by that floating transfer use byte subscripts at the target's memory offset,
rather than passing an array to an integer helper. Opaque vector lanes retain
their separate option-controlled rendering.
A scalar write into a declared
byte-array member takes this byte-copy path even when the call's record layout
agrees with the local layout: the member has no scalar C assignment type, and
copying a float must retain its representation instead of casting it to an array.
An explicit register or unique definition bound to a local frame Symbol follows
that Symbol's unique stack mapping and member displacement for a byte-array
member store whose value would otherwise render through a byte-array CAST.
Other register or unique definitions, including stores into scalar members,
retain their existing rendering. Ambiguous storage mappings and bindings
outside the local scope do not qualify. Implied same-width CASTs to the byte-array view are peeled before selecting the
scalar representation; numeric conversion opcodes remain part of the expression.
A byte-array member receiving an implied nonvolatile memory read retains the
source pointer and read context, even through same-width COPY/CAST wrappers or
when the LOAD itself defines the mapped member.
Numeric conversions and computed expressions remain scalar transfers. For
byte-addressed source storage with matching endianness, `__builtin_memmove`
retains the original load-before-store behavior when addresses may overlap.
Integer bit patterns are printed as
unsigned constants, while named pointer constants retain their address provenance.
Equal-width signed, unsigned and unknown integer views remain compatible and
keep ordinary scalar assignments; the fallback targets incompatible layouts or
representations rather than changes of integer signedness. Conditional and
short-circuit boolean assignment recovery retains explicit branch statements
when an arm requires this storage-copy path or a changed-byte transfer. A
ternary or boolean assignment would otherwise bypass byte-store emission and
assign to an artificial partial field of the declared layout.

`kuna_stackbytes.rs` follows byte provenance through COPY, same-width CAST,
PIECE, SUBPIECE, zero extension and byte-aligned logical shifts. With
`stackviews on`, a write that preserves bytes of the same physical backing
copies only its changed contiguous ranges. Each range uses a byte-array
compound literal, so a three-byte write never invents a scalar or struct
field and never reads untouched upper bytes. The preserved source must be
bound to the same backing symbol; an incoming formal at the same stack
address is a separate value. Full-width integer bits assigned to an aggregate
view use the same byte path. Unsupported expressions retain ordinary emission;
the provenance walk is bounded to eight-byte values and 32 levels.

The byte walk carries source storage identity, projected offset, and original
read operation separately from a merged HighVariable. A projected global read
therefore renders from its physical data-space address instead of using the
merged stackview name. Mutable LOADs and implicit global reads can be moved to a
store only within the same block and across no write, call, STORE, INDIRECT or
CALLOTHER effect; readonly non-volatile sources do not need that timing proof.
Volatile reads and pointer values or pointer-origin constants stay on typed
emission paths. Any other source printed by name must be a declared variable
(a named local or a linked symbol), never bare register storage. The pointer
test reads a def-facing type only for a written Varnode; an input or constant
is classified by its own type. A complete scalar range uses one typed compound-literal
evaluation for `__builtin_memcpy`; partial ranges use byte literals only when
their source reads are safe to reproduce at the store.

Explicit zero-offset PTRSUB field selections keep their union write-edge
resolution through cast fixup. Their output token is the selected member's
pointer type, rather than an unresolved parent or generic byte pointer. Logical
frame-object assertions use this path to keep a named incarnation visible at
each call. Scalar accesses through the synthetic backing continue through an
equal-sized one-field struct to the scalar member, so a pointer write uses
`backing.handle.value`, not an aggregate assignment.

Synthetic `stack_views_` unions and `stack_slice_` wrappers preserve exact extents
and displacements. When their byte layout differs from natural C alignment, the
printer adds a packed/aligned attribute matching the recovered storage; an
interior eight-byte view at offset four must not move to offset eight, nor grow a
twelve-byte backing object to sixteen. Ordinary declared composites are unchanged.

Read and definition type queries in C emission use Funcdata's facing accessors,
including numeric conversions, extensions, truncations and constant spelling.
The Varnode-only accessors cannot resolve union edges. Numeric int-to-float
conversion targets the float member, never the shared backing union. Storage
bitcasts also prefer that selected member over a whole-object declaration type.

**Preserved scalar prefixes.** A partial-register update can
leave `PIECE(SUBPIECE(source, low_size), low)` in the finished expression graph.
For a two-, four-, or eight-byte integer with a one-, two-, or four-byte
replacement, P9 renders this as
`(unsigned_result_type)source & high_mask | (unsigned_result_type)low & low_mask`
when the upper extraction is implied and covers exactly the original scalar's
unchanged prefix. P9 also accepts the equivalent zero-offset truncation of a
right shift by the number of replaced bits, which cast insertion can introduce.
The implementation is
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_partialconcat.rs` and the
`PrintC::op_partial_concat_ir` renderer in `printc.rs`. Both masks matter: the
upper one removes replaced bits, and the lower one truncates arithmetic that C
promotes before evaluating. Casts to the unsigned result width keep the operation
on bit patterns, including when an operand has a signed type. The IR, signatures,
and evaluation of the lower expression are unchanged. Named upper values,
noninteger types, enums, widths above eight bytes and concatenations of unrelated
halves keep their existing rendering. The option defaults on for C output; off
restores the upstream CONCAT helper, and other output languages keep their own
rendering.

For scalar CAST storage transfers through a global array symbol, such as an
asserted byte array, the printed member access determines the scalar
representation. An exact scalar array piece retains its type. Any other piece
takes the type partial access prints it with (`kuna_partialaccess.rs`): the
value's own scalar type of that width, such as a float stored in half of a
`double` element, else the width-matched unknown scalar for a four- or
eight-byte access crossing byte elements or covering the whole array. Floating
transfers to and from that storage reinterpret bits rather than numerically
converting the value or attempting an array cast. This lookup uses the exact
global container and offset. When the type this lookup or the merged variable
declares for a transfer's input is unknown or a partial aggregate, as for a
value merged into a byte-array backing, it does not say whether the bits are a
pointer or a float; a pointer or float read-facing type of the input decides
instead (`kuna_bitcast.rs (storage_transfer)`). A pointer stored through
`*(void **)&storage[8]` and moved into a `double` therefore passes through the
unsigned word of its width and is reinterpreted, rather than printing the
invalid `(double)` conversion of a pointer. A `FLOAT_FLOAT2FLOAT` that writes such storage
directly keeps its numeric precision conversion, cast to the float of its output
width rather than to the unknown type of the storage, because partial access
prints that destination as a float.

Project C results retain declarations of named direct-call targets whose input
and output prototypes are both locked. The declarations use the ordinary C
declarator builder, including nested pointer types and variadic parameters.
Call-only type dependencies join the referenced type roots. Headers deduplicate
these declarations after type definitions and keep typedef collisions diagnostic.
A target that is itself one of the exported functions keeps only its own
prototype, so a whole-binary export declares each function once. Two differing
declarations of one target become a comment rather than conflicting externs.
A target whose return type is an array or function type is not declared,
because C cannot spell it (a 16-byte integer the type system holds as
`char[16]`). Unknown or partially inferred targets do not acquire invented
signatures.
The declarations survive worker serialization and streamed body removal, and
remain roots when pruning synthesized types. Capture is implemented in
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_callprototypes.rs`.

With a live `callwide` verdict, a proved eight-byte result also needs a
declaration when its producer was not selected for export. The declaration
uses the actual call operands and finalized four-byte argument storage under
the same model, including calls whose recovered prototype store is empty. It
neither recovers nor regroups inputs. Canonical unknown eight-byte results use
the C speller's existing unsigned representation; ignored results obtain only
their proved width and physical pair. Unsupported storage, types or arity
withhold that function's C with an export error. Private typed contracts survive
workers and streamed body removal. A selected producer's exact definition may
resolve signed versus unsigned four-byte input words, preserving their ABI
bits; its output representation and arity must agree. External-only conflicts
remain errors. Streams may retain conflicting records, in order and within
fixed bounds, only for an exact producer in the complete preknown selection,
then validate against its actual definition. An absent or incompatible
definition fails the export. A conflicting definition or type-name collision
cannot silently remove a required wide declaration. Ordinary locked-declaration
conflicts retain the diagnostic behavior above. Capture remains after temporary
C rendering and before publication. The proof and bounded contract checks belong to
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_callwide.rs`.

Format-specific call arities are not declarations of the callee. When a call
has format-derived arguments, project declarations restore its parked formal
variadic signature. Call-only type roots are gathered only for project headers;
ordinary per-function type inventories retain their original scope.

Automatically admitted bounded-local-view backings use the same physical-version,
byte-projection and mutable-read timing checks as explicit `stackviews`.
Native write preservation is established before mapping; emission does not
resurrect hidden arithmetic or mark reconstructed COPYs as physical stores.
A surviving native persistent publication supplies its exact locked pointer
contract to the existing typed-member address binding, so a shared union address
is published as the declared pointee address at the original operation.

Project C exports use the exact global-scope function symbol's display name
for a successful definition and its header prototype when both spellings are
plain C identifiers (`decompiler/crates/kuna-console/src/kuna_projectfunctionnames.rs`).
This aligns definitions with calls when debug information names a function
differently from its linker symbol. Analysis, selector aliases, and standalone
output retain their existing names. The original display is restored after
rendering. Namespaced and nonidentifier spellings are not guessed. A separate
optional emitted C name travels through worker records and survives stream
compaction, so the header checks every successful prototype record, including
streamed bodies whose text was released. A PLT stub the image's own
relocations bind to a function it defines under the same name (`pltlocal`)
carries the definition's name, so its definition and prototype take
`<name>_plt` instead: `<name>_plt_<k>` for the k-th later stub of the same
definition in address order, and `_x<n>` appended for the first free `n` when a
global symbol, a type or an enumerator already holds that spelling. A definition printed under another name (an alias) is no clash,
and its stub keeps the name its callers print; the Thumb entry in front of an
ARM stub then still takes the `_plt` name, since the stub holds the plain one. Calls through the
stub keep the definition's name, so the unit defines the export once. Output
with no project header (`decompile-all`, a server's single function, and
`kuna decompile`'s `print C` in `ifacedecomp.rs`) gives such a
stub the same `<name>_plt` name (`kuna_projectfunctionnames.rs (stub_display)`),
so its tail call to the definition does not read as a call to itself; the
`// Function:` header and the function inventory keep the loader's name. Other
entries claiming one C name (duplicate static functions from separate
translation units), or a function conflicting with a data or typedef
declaration, are listed in address-only header comments. They are not
fatal: the export still writes every artifact and keeps its exit status, and a
typedef collision keeps the commented-out prototype so the header itself still
parses. Source selection names and alias metadata retain their existing meaning.

Project C emission reserves global function names before rendering local symbols.
A colliding parameter or local receives a unique local spelling; parameter storage,
types, and lock flags are preserved, and the prototype and body use the same name.
This prevents a source-level parameter name from shadowing a function's emitted
linkage identifier. The change is local to the rendered function.

A statement LOAD rendered through a byte-copy helper copies directly into the
printed destination member’s scalar type when its width matches the access.
The helper must preserve the representation instead of numerically converting
an integer temporary into a float member (`printc.rs (op_load_ir)`).
An `iteregion` assignment diamond whose arm is such a LOAD, with the destination
member and the helper's type disagreeing on float-ness, keeps its `if`/`else`
form so each arm stays a statement LOAD copying into the member's type
(`printc.rs (converts_storage_load)`); a `?:` arm would convert numerically.
A STORE helper likewise initializes its compound literal with the rendered
source member’s same-width scalar type (`printc.rs (op_store_ir)`), preserving
its bytes when propagated IR types disagree.

A same-width integer representation assigned to a declared pointer member needs
an explicit pointer cast in C. CAST statements are checked using the type their
result expression prints, rather than the input type, so a pointer-to-integer
cast cannot leave an integer expression assigned to a pointer field, and a
pointer-typed CAST assigned to an integer variable receives the integer cast
(`len = (long)(char *)&len[1];`) instead of a bare pointer. When the
variable's Symbol is a structure, array or union, that whole Symbol supplies the
member type, since the declaration representative covers only the field. A
scalar local or global keeps the type its declaration prints, which can differ
from its Symbol's scalar type (`kuna_pointerstorecast.rs (target)`).

### Rust signed primitive operations

Rust represents core signed text storage with unsigned integer types so recovered
bytes remain ordinary storage. Recovered unsigned primitives can also feed signed machine operations when
prototype constraints keep their storage unsigned. At signed less-than, less-or-equal, and arithmetic
right-shift operations, `kuna_rustsigned.rs` reinterprets that storage through the
signed integer of the same width before applying the operator; the IR opcode
defines signed interpretation even when the recovered input type is unsigned. Comparisons retain
their boolean result; a shift converts its result back to the declared storage
type when necessary. This preserves negative ordering and sign-bit propagation
without changing declarations or shift counts. Unsigned constants retain an
inner cast to their storage width so Rust does not infer an overflowing signed
literal before reinterpreting its bits. Each operand is emitted once.
An in-place assignment is expanded when its unsigned storage cannot itself
perform the required signed operation.

The plan requires core integer inputs with exact matching operation widths,
and activates when a numeric operand has unsigned or signed text storage, or a
signed shift must restore unsigned result storage even when its input already
prints with the correct signed type. Non-core aliases,
pointers, floats, unsupported widths and unrelated operators retain their existing
emission. Shift outputs must be core integer storage of the same width. Explicit
cast suppression still suppresses these conversions. Unsigned comparisons and
logical shifts, and output languages other than Rust, are unchanged.

### Rust integer assignment and arithmetic conversions

Rust requires explicit conversions between signed and unsigned primitive integers
of the same width. `kuna_rustintegers.rs` applies those conversions to returns,
COPY assignments, and the operands of addition, subtraction, multiplication,
and bitwise AND, OR and XOR. Named values use their printed local or recovered
variable type; implied expressions use their read-facing type. A binary
operation uses its output's printed storage type. An in-place assignment is
expanded when its operands need these conversions. Each operand remains a
single expression evaluation.

The conversion preserves the integer's bit pattern at widths 1, 2, 4 and 8 bytes.
Core text types follow Rust's unsigned byte spelling. Constant conversions first
establish their source integer width, avoiding an out-of-range inferred literal.
Before a same-width explicit cast or a new conversion around a context-dependent
implied integer expression, the emitter
establishes its source width with `::core::convert::identity::<T>`. This keeps an
unsuffixed literal in a shift such as `1 << n` from falling back to `i32` after
the outer cast removes its surrounding type context. A bounded walk follows the
value operand of shifts/unary operations and both operands of integer binary
operations; named values and explicitly typed operations already establish their
types. An exhausted walk declines the conversion. The identity evaluates its
operand once and preserves its value.
Rust casts also retain parentheses when the next printed token is an angle
comparison or shift after an enclosing right-hand arithmetic expression. The
emitter walks those pending expressions until a printed token or closing
delimiter ends the boundary, so `a + (b as u64) < c` cannot be parsed as generic
arguments. This applies to existing Rust casts as well as newly added ones.
The helper declines mismatched widths, enums, noninteger values and aggregates;
it does not infer aggregate layout or repair memory STORE widths. Cosmetic cast
suppression disables these conversions. C and Go emission are unchanged.

### Rust wrapping arithmetic

`kuna_rustwrapping.rs` prints integer addition, subtraction, multiplication,
and two's-complement negation as the Rust primitive's wrapping operation. The
operation uses the exact p-code width and its output's printed signedness at
1, 2, 4, 8, or 16 bytes. Constants are interpreted in that width and signedness,
and other operands are converted to the result's primitive type if needed.
The arguments retain their p-code order and each is evaluated once. In-place
forms expand to ordinary assignments with the wrapping expression as their
right-hand side. These operations have the same result with Rust overflow
checks enabled or disabled. Recovered branches that check overflow or call a
panic routine still print separately.

The wrapping path requires primitive integer operands and matching widths.
It preserves the existing forms for pointer, aggregate, or unsupported
operations, for cosmetic cast suppression, and for other output languages.

### Rust Boolean conversions

`kuna_rustboolcast.rs` renders a primitive byte consumed as a Boolean as
`value != 0`, because Rust does not permit an integer `as bool` cast. The same
conversion serves explicit casts, COPY assignments, returns and typed STORE
values. It uses the printed source type and requires a one-byte integer value
and a one-byte Boolean destination. Enum values, nonintegers and inconsistent
storage widths retain their existing handling. An implied call takes its
result type from its call prototype or the verified scalar call-result
conversion described below and, when neither states one (or the prototype's
output is `void`), from the callee's recovered return type. A Boolean result
keeps the cast, which is valid Rust; a one-byte integer result prints
`call() != 0`; any other result, unknown or wider, prints `call() as u8 != 0`,
which tests the low byte the caller reads whatever the callee's printed return
type is, where a bare `call() as bool` would not compile. Wider results must
retain their separate narrowing operation: a byte extracted from a callback
result becomes `callback() as u8 != 0`, not a comparison of the complete result. The expression
also replaces the outer Boolean cast when the `boolbyte` SUBPIECE path inserts
an intermediate unsigned-byte cast. Rust retains the intermediate cast even
when the upper bits are proven zero, so both truncation forms yield a valid
Boolean expression. The source is evaluated once, and the normal
operator stack preserves surrounding Boolean and arithmetic precedence. The
comparison uses C's `!=` token, which keeps the parentheses around a bitwise
operand (`(value as u8 & 0x55) != 0`), except directly under another
comparison, where it takes Rust's own token: Rust comparisons do not chain, so
`(f() != 0) != g` is parenthesised rather than printed as `f() != 0 != g`. A
constant of Boolean type prints as `false` or `true` where what consumes it is
Boolean too (`kuna_rustboolcast.rs (rust_boolean_constant)`): the return value
of a function that returns `bool`, a declared `bool` variable a copy assigns
(followed through implied copies), or the other side of `==` or `!=`. Elsewhere
it keeps its integer spelling, because a merged variable can be declared at an
integer type while one of its pieces is typed Boolean.
Cosmetic cast suppression disables the conversion.
C and Go emission are unchanged.

An implied integer expression composed of untyped literals retains its byte
context through `::core::convert::identity::<u8>` or `::<i8>` before comparison.
For example, `!0xff` must stay an unsigned byte with value zero rather than
becoming an inferred `i32` with a nonzero value. The same bounded context walk
used by integer conversions decides whether the annotation is needed.

An implied bitwise expression can still render as Boolean when a merged local's
printed type is Boolean but its individual p-code value has an integer type.
Before inserting the comparison, a bounded walk recognizes Boolean operands of
`&`, `|`, `^` and logical negation, including comparison results and calls with a
known Boolean result. Such expressions retain their Boolean identity cast instead of
acquiring the invalid comparison `bool != 0`. Named leaves use their printed
type; byte storage alone is insufficient evidence. Unknown leaves, integer
constants, byte complements and enum types do not establish a Boolean expression.
The walk checks at most eight levels and preserves the original operators, so eager bitwise
operands remain eager and callbacks are neither duplicated nor short-circuited.

Native validation compiles complete emitted C and Rust functions under the same
asserted Boolean prototypes. Every byte value, signed-byte interpretation,
masked value and low-byte callback result agrees, including nonzero upper words
with a zero low byte. Callback counters check single evaluation. These checks
validate the asserted source-type conversion; they do not execute an original
function with a potentially noncanonical machine Boolean representation.
Additional loop probes check merged Boolean locals at assignments, returns and
stores, with independent result formulas, ordered callback traces and adjacent
store canaries at both optimization levels zero and two.

### Go floating-point NaN tests

The Go emitter renders a p-code NaN test on a proven `float64` as
`math.IsNaN(x)`. For `float32` it emits `math.IsNaN(float64(x))` because
widening preserves whether the operand is NaN. Both forms evaluate their
operand once. The printer uses the operand's emitted type and requires its
width to match the p-code input. Values outside these two widths or without
a proven floating-point type retain the generic operation spelling.

### Narrow recovered scalar call results

`kuna_callresult.rs` makes the conversion explicit when a Go or Rust caller keeps
the low part of a wider integer returned by an already-decompiled callee.
The callee's recorded return statement describes the emitted function's type
and storage, even when the caller's unlocked output prototype is still void.
The emitter reads that statement from the caller's analysis snapshot, including
statements withdrawn from type inference. It does not change the inference rule
that requires identical return storage and width before propagating a type.
When no return-type statement exists, the emitter can use the computed return
recorded with callee-first parameter recovery under `passthrough`. This includes
untyped scalar returns that print as integers, such as an identity function's
eight-byte result. The storage-only result record is insufficient: the return
must have a recorded type and be computed on every live return path.

The source and target must be primitive integers of 1, 2, 4 or 8 bytes, with a
strictly smaller target. The target uses its printed local type. Both types must
match their recorded storage widths, and the target must occupy the exact low
slice of the source in the same byte-addressed processor space. Big-endian
storage places that slice at the source's end. Overflowing ranges, other spaces,
enums, pointers, floats and aggregates are excluded. A nonvoid call prototype
must agree with the recorded source type. Locked prototypes keep their existing
cast handling, and recursive calls cannot use a prior statement about their own
function. Aggregate result adapters and Rust formatting calls keep their
specialized rendering.

A one-byte Boolean destination first narrows the call result to an unsigned
byte and then compares that byte with zero. This preserves a false result for
nonzero upper bytes with a zero low byte. The call is evaluated once. Numeric
destinations use Rust's `as` or Go's typed conversion, preserving the retained
bits and target signedness. C emission is unchanged; Rust cosmetic cast
suppression bypasses the conversion, while Go retains its required conversions.

Native checks compile complete emitted callees and callers with signed and
unsigned 8-, 16- and 32-bit destinations, Boolean results and full-width
forwarding. Typed and untyped callee returns are both covered. The CLI test
requests `protoorder types` explicitly because its function selection is
filtered; an ordinary whole-program callee-first run already records this
metadata. Console-only decompilation without recorded returns is a negative
control, and asserted callee prototypes retain their existing conversion path.

### Integer arguments at recovered call boundaries

`kuna_callargextend.rs` makes primitive Go and Rust arguments agree with an
already-decompiled callee's parameter type. A direct call must have final input
storage for each argument, and the parameter's position and storage address must
match the recorded callee input. Its type must occupy the recorded parameter
width. Same-width arguments receive an explicit signedness conversion when their
printed type differs from the callee's type. Rust also applies this conversion
when the call already has a parameter prototype.
When the printed argument already matches the recorded callee, it is retained
without applying a conflicting unlocked call-site type guess.

Subvariable flow may remove a zero extension from a call input. If the callee
still prints a wider parameter, the emitter restores that extension only when
the call retains a zero-extension marker matching the argument slot, retained
width and current argument count. It first converts the value to an unsigned
integer of the retained width, then to the callee's wider integer type. This
keeps a negative signed low word from being sign-extended. A constant instead
prints its masked, nonnegative low bits, which fit either wider signedness.
Expressions are evaluated once. Without the marker, widening follows the
existing expression and prototype paths, preserving genuine sign extension.

Both types must be primitive integers of 1, 2, 4 or 8 bytes. Enums, pointers,
Booleans, floats, aggregates, narrowing contracts, recursive calls and indirect
calls do not use a recovered parameter snapshot here. The storage range must
fit in a byte-addressed processor space. A locked parameter or closed locked
prototype takes precedence over a recovered snapshot. Missing or stale storage
and extension evidence leave existing rendering in control. C output is
unchanged, and Rust's cosmetic cast suppression retains its existing behavior.

Complete emitted C, Go and Rust callers and their unmodified recovered callees
are checked against independent bit-mask and sign-extension formulas. The
fixture covers byte, halfword and word inputs, signed low words, signed wider
parameters, full-width forwarding, and eight-byte stores with adjacent canaries.
Filtered CLI tests explicitly request `protoorder types` to collect the callee
contracts. Console tests without that snapshot exercise the ordinary prototype
path; they do not stand in for the positive recovered-callee checks.

### Rust machine-operation names

A functional `CALLOTHER` names the architecture's machine operation. When Rust
output encounters a strict or reserved keyword such as x86 `in`, AVR `break`, or
MIPS `yield`, `kuna_rustuserop.rs` supplies the raw-identifier prefix `r#`. This
preserves the operation's identifier and arguments while preventing Rust from
parsing it as a control-flow construct or rejecting it as a keyword. The
keyword set includes edition-specific reserved words. Valid ASCII identifiers,
including weak keywords, keep their spelling.

Rust renders a non-ASCII or invalid name, including a name with punctuation or
one of `_`, `crate`, `self`, `Self`, and `super`, as
`__kuna_userop_<index>_<stem>`. Non-ASCII names use this indexed ASCII spelling
because Rust normalizes identifiers to NFC: distinct user-operation labels
with equivalent normalized spellings must still identify distinct operations.
The existing selector supplies that identity without a normalization dependency.
The operation index is hexadecimal. The stem maps characters outside ASCII
letters and digits to underscores and keeps up to 64 characters. Missing and
empty names use only the index. A selector that exceeds the table's index
width keeps its full value in that fallback. Each generated name identifies
its operation even when two source names produce the same stem. A table name
starting with `__kuna_userop_` is also rewritten to keep generated names
distinct. The existing ACLE spelling takes precedence for a resolved intrinsic.
Arguments keep their original order. Callers may bind these opaque
operations to external implementations. C, Go and the special non-call display
modes retain their existing rendering.

### AArch64 ACLE intrinsics (`acleintrinsics`)

**(kuna) `option acleintrinsics on|off`, default on, AArch64 only,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_acleintrinsics.rs
(intrinsic)`; Kuna #1626.** A functional `CALLOTHER` prints under the name
its SLEIGH spec gave the user op, which describes the instruction:
`DataMemoryBarrier(2,3)`, `WaitForInterrupt()`. The source called an
intrinsic of `<arm_acle.h>`, `__dmb(11)` or `__wfi()`. `op_callother_ir`
asks `intrinsic` first, and when it answers prints that name and argument
list instead. The rewrite is keyed on the user-op name, applies only to an
`AARCH64:` language, and changes only the spelling of the call: the op, its
operands and their expressions are the ones the user-op name would print.

| user op | prints as |
|---|---|
| `DataMemoryBarrier(domain, types)` | `__dmb(domain << 2 \| types)` |
| `DataSynchronizationBarrier(domain, types, 0)` | `__dsb(domain << 2 \| types)` |
| `InstructionSynchronizationBarrier()` | `__isb(CRm)` |
| `WaitForInterrupt()`, `WaitForEvent()` | `__wfi()`, `__wfe()` |
| `Yield()`, `SendEvent()`, `SendEventLocally()` | `__yield()`, `__sev()`, `__sevl()` |
| `RandomizePtrTag_Exclude(p, mask)` | `__arm_mte_create_random_tag(p, mask)` |
| `AddPtrTag(p, k)` | `__arm_mte_increment_tag(p, k)` |
| `ExcludePtrTag(p, mask)` | `__arm_mte_exclude_tag(p, mask)` |
| `LoadPtrTag(p, p)` | `__arm_mte_get_tag(p)` |
| `StorePtrTag(p, p)` | `__arm_mte_set_tag(p)` |

The spec splits a barrier's 4-bit `CRm` field into a two-bit domain and a
two-bit type operand; the intrinsic takes the field, so the two constants
recombine and print in decimal, the way the source wrote them. `isb`'s user
op carries no operand, so its `CRm` is read from the instruction's encoding
at the op's address; when the bytes cannot be read the SLEIGH name stays. A
`dsb` with the `nXS` qualifier, the timed `wfet`/`wfit` forms, and every
operand count other than the one listed keep their names, since no
intrinsic has that meaning.

`__arm_mte_get_tag(p)` and `__arm_mte_set_tag(p)` load or store the tag of
the granule `p` itself points to. `ldg x1, [x0]` and `stg x1, [x0]` name a
different granule and have no ACLE spelling, so the rewrite applies only when
the pointer operand and the address operand are the same value: one varnode,
or two results of the same address arithmetic (`COPY`, `CAST`, `INT_ADD`,
`PTRSUB`, `PTRADD`) over equal inputs, two levels deep, which is how two
reads of one frame address arrive. Otherwise the call prints as
`LoadPtrTag(p, address)` or `StorePtrTag(address, p)`. `st2g x0, [x0]`
therefore prints `__arm_mte_set_tag(a0);` for its first granule and
`StorePtrTag(a0 + 0x10,a0);` for its second. The memory-tagging user ops
exist only when the same option has set the `ShowMemTag` context (chapter
02). `off` restores the SLEIGH names and the tag-free lift. Pinned by
`tests/stages/kuna-acleintrinsics.xml`.

### TLS base-read folding (`stackguard fold`)

**(kuna) `option stackguard on|off|fold`, default `on`; the `fold` value is
C-only and its register folding is verified on AArch64 and x86-64 (the
64-bit `base + 0x28` layouts), with the base folding in
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_tlsfold.rs (target_for_vn)` and
the `PrintC` hooks in `printc.rs`, plus the §7.3 structural epilogue cut.**
`on` strips the whole canary (§7.3) and `off` prints the raw lifted
instructions; `fold` is the IDA/Hex-Rays view: the epilogue compare and
`__stack_chk_fail` are removed structurally (the same proven cut as `on`,
without releasing the cookie slot) and the surviving TLS base is folded into
the prologue cookie read. Two base lowerings are recognised against
`kuna_stackguard::stack_guard_base_register_names`:

- AArch64 `mrs xN, tpidr_el0` is a `BUILTIN_VOLATILE_READ` of the register
  (its pspec register range is volatile). Peeling `COPY`/`CAST` to that
  CALLOTHER's register annotation and matching the resolved name renders the
  annotation through the ordinary printer, giving `tpidr_el0`.
- x86-64 `mov rax, fs:0x28` addresses the slot off the segment-base register
  `FS_OFFSET` (SLEIGH `ia.sinc` defines `FS_OFFSET`/`GS_OFFSET` at offset
  `0x110`) used directly in the `INT_ADD`, with no CALLOTHER. The root
  register varnode is matched by `translate().get_register_name` and the
  canonical table name `FS_OFFSET` is pushed as a leaf atom.

In both cases `base = <reg>; *(base + 0x28)` becomes
`*(T *)(<reg> + 0x28)` — e.g. `*(long *)(tpidr_el0 + 0x28)` on AArch64 and
`*(int8 *)(FS_OFFSET + 0x28)` on the minimal x86-64 fixture. This is
expression folding, not an IDA emulation: it keeps the SLEIGH register name
and kuna's C types (not `_ReadStatusReg`/`__readfsqword` or `_QWORD`). The
base's assignment and declaration are left out.

What folds is a variable, chosen once per function by
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_tlsfold.rs (plan)`. Every
instance must be the value of the same table register and sit in storage the
program cannot name: `glob = tpidr_el0`, `v = tpidr_el0; f(&v)`, a value
assigned on one arm of a branch and one half of a 16-byte return are the
program's own assignments and print. The
value must still be the register's where it is used: the function writes no
thread pointer, and every statement an `mrs` value prints in, under whatever
operators, is in the read's own block before the next call. With no such statement the
assignment is the value's only trace and prints, as when a function returns the register
in a half of a wide value kuna does not see. A read only the removed check used
(`Funcdata::kuna_guard_reads`) is the exception and prints nothing. So
`old = tpidr_el0; set_tp(new); return new - old;` keeps `old`. The prologue's
cookie read has that shape once the epilogue is cut; a function that also reaches
its own thread-locals from the same base after a call keeps the variable. The names are exact registers
(`kuna_stackguard::stack_guard_base_register_names`), and leave out `tpidr_el1`, a
kernel's per-CPU base. The base fold is print-time and the epilogue cut is the opt-in
P7 action; `fold` is never the default, so the default `on` and `off` outputs
are unchanged, and the 675 datatests stay byte-identical.
`tests/stages/kuna-stackguard-fold-aarch64.xml` and
`kuna-stackguard-fold-x86_64.xml` pin the off-vs-fold epilogue elision,
including `min=0` assertions that no `_ReadStatusReg`/`_QWORD` token appears.
The register fold is gated to AArch64 and x86-64 (`x86:LE:64`); on every
other architecture `fold` renders like `off` for the base spelling. The
structural cut itself stays architecture-neutral but is pinned to the
`<base> + 0x28` shape, so it simply does not fire where the ABI differs:
x86-32 reads `%gs:0x14` (verified on an NDK i686 `-fstack-protector-all`
binary), while ARM32 Bionic and RISC-V64 resolve a global
`__stack_chk_guard` GOT slot and MIPS/PPC use their own TP/GPR layouts.
Those checks are therefore retained (correct, conservative — no false cut),
and supporting them is a separate per-architecture follow-up, not part of
this fold. ARM32/MIPS specialized/generic `coproc_*`/`getHWRegister` userops
and PPC32 `r13` plain-GPR high variables are likewise not folded.

### Rust formatting macros

The option `rustfmt` (`off|on|all`, default `on`) decides which verified Rust
formatting runtime calls render as the source macros that produced them, using
the mode in `decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmt.rs`. Every
recovery in the sections below belongs to one of its values and acts only in
Rust output on a rustc-built image. `on` runs the literal, primitive-argument,
static-specification, `format!` String, `panic!`, piece-array and
string-argument recoveries, which share their template, descriptor and
formatter proofs. `all` adds the String and Stdout `write!`/`writeln!` writers;
they stay out of `on` and out of every preset for speed, because neither
cleared its speed study. `off` keeps every runtime call with its encoded
`fmt::Arguments` words and descriptor setup.

### Literal Rust print macros

Under `rustfmt on`,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmtliteral.rs` renders
literal-only `std::io::stdio::_print` and `_eprint` calls as Rust print macros.
It changes only Rust output and requires the detected Rust language, an
unambiguous stable 1.93.0 or 1.93.1 compiler version, and a 64-bit little-endian data space.
The loader obtains the version from ELF `.comment` records through
`decompiler/crates/kuna-analysis/src/analyzers/sourcelang/kuna_rustversion.rs`.
Absent, malformed, prerelease or conflicting Rust records provide no version;
a forced source-language option cannot manufacture version evidence.

A resolved sink may store its name as a qualified string or as a leaf name plus
namespace. A leaf `_print`/`_eprint` qualifies only at the exact symbol entry and
with the complete `std::io::stdio` scope. Missing, extra or unrelated namespaces
keep the runtime call, including when resolution follows a relocated GOT slot.

The call must have exactly two constant machine-word arguments and no result.
In this compiler layout the second word's low bit distinguishes a literal from
a formatting template: odd means `(byte_length << 1) | 1`. The first word must
be nonnull, and every byte of the bounded (at most 4096-byte) string must be
readonly, nonvolatile, mapped and valid UTF-8. An empty string needs no read.
Even tags, nonconstant arguments and mismatched sink names keep the runtime call.
This checks the IR and loader bytes; it does not rewrite output text.

A final LF selects `println!` or `eprintln!` and removes exactly that one byte
from the argument. All other bytes, including a preceding CR, are retained.
Rust string escaping protects controls, quotes and backslashes; doubled braces
preserve literal formatting semantics. No arguments or side effects are dropped.
This literal reader does not decode placeholder templates; the sections below
recover them. `rustfmt off` restores both encoded runtime arguments.

### Primitive Rust print arguments

Under `rustfmt on`,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmtargs.rs` handles the placeholder
representation at the same verified Rust 1.93.0/1.93.1 stdout/stderr sinks.
It requires Rust output, a 64-bit little-endian data space, exactly two runtime
arguments, no return value and a nonnull constant template pointer. Sink identity
may be a fully qualified call name or the exact function symbol with its
`std::io::stdio` namespace chain; an unqualified spelling alone is insufficient. Every consumed
template byte is mapped, readonly and nonvolatile. A bounded decoder accepts UTF-8
literal pieces and default placeholders, including explicit argument indices.
It limits input to 4096 bytes, 128 pieces and 16 referenced arguments. Missing
terminators, unsupported formatting flags and gaps in the referenced indices
preserve the runtime call.

The second word must identify a naturally aligned local stack descriptor array.
Only pre-call inputs of stack INDIRECT effects associated with this exact call
provide descriptor cells. Overlapping, missing or duplicate cells reject the
whole candidate. Formatter pointers must resolve through bounded pure operations
to an unambiguous primitive integer Display identity retained from full object
symbols, before trait qualifiers are removed for display names. A normalized
`fmt` name cannot distinguish Display, Debug or exponent formatting and is never
used as evidence. Conflicting symbol aliases also disqualify a callback.

Each value pointer must resolve through pure operations to an aligned local stack
address. The macro borrows a dereference cast to the formatter's integer type,
preserving width and signedness without substituting a later memory version.
Literal escaping doubles braces and retains all controls; exactly one final LF
selects an `ln` macro. Explicit indices preserve repeated-argument order. All
original setup statements and IR remain intact, and C output is unchanged.
Generic reference formatters and specialized sinks remain explicit. Other
integer traits and width/precision are decoded by the extension below.

### One returned Rust formatting descriptor

`decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmtconstructor.rs` extends
`rustfmt on/all` to the exact Rust 1.93.1 AMD64 SysV `Arguments::new` profile
retained by P0. It accepts only a direct standard stderr sink with two eight-byte
inputs and no result. The inputs must be bounded, width-preserving COPY/CAST
chains ending in offsets zero and eight of the same complete sixteen-byte CALL
output. The constructor's locked, complete `core::fmt::Arguments` output must
agree with its SSA owner and physical RDX:RAX storage; inputs occupy RDI/RSI.
Explicit per-call target/prototype overrides refuse this recovery. Conflicting
function contracts, hidden returns, alternate owners and unsupported outputs
also remain explicit. A sink with an unlocked empty parameter store can instead
use the existing finalized call-input storage: exactly two eight-byte words in
RDI/RSI order, with inactive successful input recovery, a known model and zero
parameter shift. Missing, stale, partial, reordered or conflicting stored input
facts refuse the transport; no prototype or ABI fact is synthesized.

The constructor is retained, including its scratch stores. Its resolved
`FuncCallSpecs::verified_spacebase_offset()` supplies the actual callee-entry frame
origin S, as used by translated callee effects. On this near-CALL profile that
origin already includes the pushed return address. Unknown origins refuse.
Checked, aligned frame ranges prove that the exact stores [S-16,S) and return
slot [S,S+8) overlap neither the sixteen-byte descriptor nor the live eight-byte
payload; descriptor and payload are also distinct. Both objects lie wholly in the
caller-owned local interval [S+8, entry-SP), and the sink has the same verified
call-entry offset. Storage below the current caller SP, outside its local frame,
or across a changed sink frame refuses recovery. Their addresses derive from
the canonical input stack spacebase, while the immutable template is a constant
mapped data-space range. The existing decoder validates every template byte and
each pre-constructor stack INDIRECT cell. The first slice permits one unindexed
default u64 Display placeholder only, under its existing full callback identity.

Constructor and sink must occur in order in one basic block. Intervening stores,
loads, calls, volatile or persistent values, stack assignments and unknown effects
refuse recovery. Pure word transport and non-creation INDIRECT effects belonging
to those two calls are permitted. The existing macro printer uses the same live
payload pointer at the sink. No IR, call, descriptor setup or unrelated result
use is removed or reevaluated. Changed loader bytes or readonly properties reject
the protected profile at consumption. Constructor-to-stdout, `rustfmt off`, C
and Go retain their existing rendering. Specialized sinks, custom Debug types,
other constructors, phi transport and nominal aggregate printing remain separate.

### Static Rust integer format specifications

The same `rustfmt on` recovery extends primitive arguments through
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmtflags.rs`. The same version,
language, memory, stack descriptor and exact sink requirements apply. Full object
symbols establish both integer width/signedness and Display, Debug, LowerHex,
UpperHex, Octal, Binary, LowerExp or UpperExp trait identity. Only exact standard
library paths for 8-, 16-, 32- and 64-bit integers qualify. Pointer-sized integer
aliases may share their corresponding 64-bit formatter; different types or traits
and unknown aliases invalidate the address. Generic formatter types are not inferred. The loader indexes only candidate formatter addresses, then checks every symbol against those candidates; unknown aliases before or after a recognized name still invalidate the address.

The bounded template decoder accepts static flags, width and precision before an
optional explicit argument index. Dynamic count headers are refused before reading
their fields. Width and precision values must agree with their enable bits: the
runtime copies encoded values without enabling them. Enabled fields omitted from
the template have value zero. Width zero without zero-padding is refused because
the corresponding source spelling would turn on zero-padding. Invalid Unicode
fill, brace fill, a reserved high bit, conflicting signs or debug-hex modes, and
non-space fill without explicit alignment also preserve the runtime call.

Rendering retains alignment, fill, sign, alternate form, zero-padding, width and
precision, followed by the verified trait suffix. Debug hexadecimal flags require
a Debug callback. Fill characters are escaped for the surrounding Rust string;
literal braces and repeated argument indices retain their existing treatment.
Every consumer of the primitive-argument proofs (print, `format!`, `panic!` and
the writers) decodes these specifications. Floating-point, pointer and generic
formatters, dynamic counts and specialized sinks remain explicit. No IR, descriptor setup or C output changes.

### Rust format String initialization

Under `rustfmt on`,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmtresult.rs` recognizes only
`alloc::fmt::format::format_inner` at the existing direct-call rendering hook.
The name must be fully qualified or resolve to the exact entry with the complete
`alloc::fmt::format` namespace. The call has a hidden destination, template and
argument-array input, and no output varnode. It reuses the primitive-argument
version, language, endian, readonly-template, same-call descriptor and integer
formatter proofs, including static format specifications.

The destination is a word-sized integer/unknown or pointer value that resolves
through bounded pure copies/casts to a non-spacebase entry input. Constants,
computed pointers, local destinations and incompatible types are refused. A
local output buffer may still be split across several primitive declarations;
it is not rendered as a String write until its complete allocation is recovered. An
entry value is interpreted as an output pointer according to the verified sink's
ABI; its dynamic address is not guessed from a type name.

The renderer uses `std::ptr::write(destination as *mut std::string::String,
format!(...))`, with a raw-pointer bridge for pointer/reference expressions.
This initializes the caller's storage without dropping its previous contents,
as the original hidden-result call does. Format literals retain terminal LF;
there is no println-style newline removal. Descriptor setup, surrounding IR,
existing returns and function signatures remain intact. It does not
recover generic wrappers, indirect calls, call-return values, unsupported
formatters or other layouts, and it does not change C output.

### Rust panic messages

Under `rustfmt on`,
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_rustfmtpanic.rs` renders verified
`core::panicking::panic_fmt` calls as `panic!`. The source language must be Rust,
the output must be Rust, and the compiler record must identify stable Rust 1.93.0
or 1.93.1 on a little-endian 64-bit data space. A direct call must have exactly
three runtime arguments and no output. The name is either fully qualified or
resolves to the exact function entry in the complete `core::panicking` scope.
The call prototype must be non-returning, or its basic block must end in the
artificial no-return halt attached to the same machine instruction. This accepts
the existing flow proof when its fact is stored separately from the call prototype.

The third argument is the hidden `track_caller` location. A bounded pure
constant-expression walk must recover a nonnull address, and all 24 bytes of the
location record must be mapped and nonvolatile. Its contents are not interpreted:
normal PIE images place this record in relocation-backed data, and its original
file and line are not part of the recovered message. Dynamic caller locations
remain explicit. The macro displays a source-level panic; recompiling it naturally
uses the recovered source's location rather than the original binary's file and
line. No original-location or backtrace equivalence is claimed.

The first two arguments use the existing verified `fmt::Arguments` layout.
Literal-only messages share the bounded readonly UTF-8 byte reader of the
literal print recovery. Braces are doubled and controls are escaped; every
terminal newline is retained. Primitive integer messages reuse the
primitive-argument recovery's same-call descriptor cells, aligned local value
pointers, exact formatter identities and static format specifications.
Unsupported callbacks, templates, versions,
call shapes or location records retain the runtime call.

The change is confined to rendering the call expression. All descriptor setup,
IR, declarations, existing returns and no-return control flow remain intact.
It does not recover generic arguments, other panic entry points, indirect calls
or earlier formatting layouts, and it does not change C or Go output.

## Verified Rust piece-array printing

`kuna_rustfmtpieces` extends source printing to the pre-template
`fmt::Arguments` representation. Under `rustfmt on` it accepts
x86-64 little-endian ELF executables from stable Rust 1.89.0 and 1.90.0 and
nightly 1.89.0 `bf64d66bd` dated 2025-05-21. Compiler comments must identify one
unambiguous supported build; other nightly commits, missing metadata and mixed
versions do not qualify. The stable-version fact used by the 1.93 template
readers retains its existing meaning.

An exact `_print` or `_eprint` identity, including exact namespace resolution,
must have one runtime argument and no result. Its argument must point to an
aligned stack descriptor. The call's non-creation INDIRECT effects must supply
five distinct complete words: piece pointer/count, argument pointer/count, and
a null optional-format pointer. The inactive optional-format length is not
read. Missing, overlapping, dynamic or ambiguous cells prevent recovery.
There may be at most sixteen arguments, and the piece count must equal that
count or exceed it by one. Every table span and string span must be mapped,
immutable and nonvolatile; all strings must be UTF-8 and total at most 4096
bytes. Null pointers and overflowed spans are rejected.

The loader records the supported image's RELRO extent for this renderer only.
The upper bound is rounded down to a complete 4096-byte page, while the lower
bound remains inside the declared segment. This supplies immutable-range
proof for adjacent length words in relocation-backed piece arrays. It does
not change global readonly properties or general constant propagation.
Explicit volatile markings override both this fact and existing readonly
properties. A relocated pointer alone is insufficient evidence for the
surrounding table.

Nonempty argument arrays require exact full primitive Display callback
identities and the shared aligned stack-pointer proof for each 8/16/32/64-bit signed or
unsigned input. Formatting specifications, generic callbacks and non-Display
traits remain explicit. The pieces are interleaved with default placeholders
and escaped through the shared renderer; precisely one final newline selects
`println!` or `eprintln!`. Empty arrays, empty separating pieces, braces,
Unicode and control characters preserve their output bytes.

The pass replaces only the print call's presentation. All setup assignments,
IR, function prototypes, returns and surrounding statements remain. Existing
descriptor type gaps can still prevent complete primitive functions from
compiling; primitive macro execution does not imply whole-function
recompilability. C and Go output, newer layouts and other formatting sinks are
unchanged. `rustfmt off` restores the runtime-call presentation.

String callback discovery likewise indexes only the forwarding and pad candidates, then rejects every conflicting or unknown alias before reading callback bytes.

`rustfmt on` also extends template-layout formatting to a proven string Display
argument. In x86-64 ELF images, complete object-symbol identities must identify
both a generic reference Display callback and `core::fmt::Formatter::pad`.
The callback must have the exact 18-byte body that loads the first two words of
its argument as string data and length, preserves the formatter argument, and
tail-jumps directly to that pad function. Conflicting aliases, another target,
extra operations and other instruction sequences do not establish this fact.
The generic name itself never supplies a concrete type.

Recovery is restricted to stable Rust 1.93.0/1.93.1 and requires both live,
eight-byte, aligned stack words at the existing formatting call. It constructs
`std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, length))` from
those values. Valid UTF-8 storage follows the original `pad(&str)` call contract;
no string contents are guessed from neighboring memory. Existing literal,
argument, static-format, result-destination and panic-location checks still
apply. Every setup statement, IR operation, prototype and return remains.
Unknown wrappers and derived Debug callbacks remain explicit. C and Go emission
is unchanged.

The String writer runs only under `rustfmt all`: its declared speed study did
not clear the small-C wall-time confidence bound, despite median deltas below
0.2 percent. Under `all` it recovers formatting into an existing `String` only for the verified
Rust 1.93.0/1.93.1 x86-64 little-endian ELF layout. The direct call must resolve
exactly to `core::fmt::write`, with four runtime arguments and a one-byte result.
The writer must derive from a function input through copies or casts. Its vtable
must be aligned and contain six complete immutable, nonvolatile words: String
drop identity, size 24, alignment 8, String's `fmt::Write::write_str` and
`write_char`, and `core::fmt::Write::write_fmt`. Every method requires its full
object-symbol identity; conflicting aliases invalidate that address. The loader
provides a private RELRO extent with its upper boundary rounded down to a full
4096-byte page, without changing global memory properties. Volatile annotations
always override the private immutable-range evidence.

The existing literal or compact-template checks establish all formatting bytes
and arguments. One terminal newline selects `writeln!`; otherwise the renderer
uses `write!`. The writer is cast to the proven String type and borrowed mutably.
A local expression block imports `std::fmt::Write` for this call. The macro's
`is_err()` preserves the original `fmt::Result` zero/success and one/error byte,
with a cast matching the recovered signed or unsigned byte type; boolean results
need no cast. Other result sizes or types remain explicit. Descriptor stores,
result uses, branches, prototypes and IR remain unchanged. Custom writers,
unsupported callbacks and IO-error result layouts do not qualify. Under `on`
and `off` the runtime call is retained, and C/Go output is unchanged.


The Stdout writer likewise runs only under `rustfmt all`, which no preset
selects: its declared speed study did not clear the Go-control CPU and
wall-time confidence bounds, despite median deltas below 1.3 percent. Under
`all` it recovers Stdout `write!` and `writeln!` expressions only for exact
stable Rust 1.93.1 x86-64 little-endian linked ELF implementations. The loader
proves the full `&Stdout` write_fmt body and all four formatting-adapter callback
bodies. All nonrelative bytes, internal branches, external target roles and
symbol aliases must agree. In particular, generic adapter callback names alone
do not establish the writer: write_str and write_char must call the exact
StdoutLock write_all identity. The forwarded write_fmt must use the same adapter
table and core formatting function. The complete table, panic text and location,
code and unwind stubs must be immutable and nonvolatile. Resolved whole-word
relocations are applied before comparison; unresolved, overlapping or partial
relocations in protected spans invalidate recovery. Import slots must have one
exact unresolved binding with the expected identity and zero addend. Private
RELRO evidence uses the same page boundary rule as String writes. The emitter
rechecks every protected byte against its current loader image.

The two verified method bodies distinguish a reference-cell receiver from an
optimizer-promoted inner pointer, even when both have the same method name.
Recovery borrows the original `&Stdout` cell or reconstructs a temporary Stdout
handle from that same inner pointer. It evaluates the original receiver once
and never substitutes a newly acquired stdout handle. The original direct call
must have three runtime arguments and an eight-byte integer result. Existing
literal, primitive, string and flag proofs establish the formatting inputs.

A scoped `std::io::Write` import enables the macro. Matching its Result preserves
zero for success; an error is consumed into its pointer representation, then
converted through usize to the original signed or unsigned integer type. This
preserves the owned error payload for surrounding result handling, without
dropping it or reducing it to a Boolean. Descriptor setup, branches, prototypes
and IR remain. Other writers, producer versions, dynamic formats, callback
profiles and result layouts stay explicit. Under `on` and `off` the runtime
call stays, and C/Go emission is unchanged.

An empty literal stays a runtime call. In the buffered broken-pipe regression,
the Rust 1.93.1 producer reports an error for that call, while a recovered empty
macro built with Rust 1.90.0 reports success. Rebuilding the original empty-call
source shows the same compiler-version difference: original and macro agree
within 1.90.0, 1.93.1 and 1.99.1. This is a standard-library-version boundary,
not evidence that a same-version macro changes the result. Recovery refuses it
because the supported older execution compiler does not preserve the producer's
behavior. Six other recovered forms match across all three execution compilers;
no broader compiler-version equivalence is inferred.

### Rust integer store values

`kuna_ruststorevalue.rs` converts a STORE value to the integer type reached
through the rendered pointer when their 1-, 2-, 4- or 8-byte primitive widths
match but their signedness differs. The value keeps its bits; for example,
a `u64` expression assigned through an `i64` pointer receives `as i64`.
The shared Rust integer conversion helper retains the source width of
context-dependent literal expressions before applying the destination cast.

The pointer is emitted once as the assignment destination and the complete
value expression once as its right-hand side. Named pointers use their
rendered declaration type; implied field pointers use their read-facing type.
The emitter restores its expression modifiers after rendering the value.
Cast suppression retains its existing output. Enums, floats, booleans,
pointers used as values, mismatched widths and unsupported integer widths
retain their prior paths in this conversion.

`kuna_ruststorewidth.rs` uses the STORE value varnode's byte count to determine
the physical write width. When a primitive value or the destination pointee
disagrees with that width, Rust output converts the value to an unsigned
integer of the physical width and calls `core::ptr::write_unaligned` at the same
address. The supported widths are 1, 2, 4, 8 and 16 bytes, including unknown
16-byte integers as `u128`. It checks through implied, same-size pointer
conversions because a typed pointer cast can hide a narrower destination and
require alignment the physical store did not require. A proven exact record
field, array place or indexed array element supplies its raw address without
borrowing it. The write
evaluates the converted value before the address, once each, just like a Rust
assignment.

Matching scalar widths keep the existing output. An unproven place, aggregate,
float or enum mismatch stays visible with a diagnostic and no scalar cast.
The width repair applies only to ordinary, byte-addressed stores through
32- or 64-bit addresses, excluding known volatile storage, and follows the
existing Rust cast suppression setting. C and Go keep their existing paths.


### Rust raw-pointer indices

`kuna_rustptradd.rs` renders a raw-pointer PTRADD as
`base.wrapping_byte_offset((index as isize).wrapping_mul(scale))`.
The byte scale comes from the instruction, so it does not depend on the
recovered pointee's Rust layout. Index conversion and multiplication retain
modular address arithmetic. Literal-dependent index expressions keep their
recovered integer width before the `isize` conversion. A value use adds one
dereference; an address use leaves a raw pointer without creating a reference.
The base and index each appear once, in their existing order. A different
output pointee receives an explicit pointer cast.

This path requires matching 32- or 64-bit raw-pointer and integer-index
widths, byte-addressed pointers and a constant scale. Array-valued sources,
constant bases, relative pointers and implied PTRSUB/COPY bases retain their
existing paths. These exclusions avoid treating an array value as a pointer
receiver. `nocastprinting` retains its previous diagnostic output. This
corrects raw-pointer index syntax; it does not infer array layouts or repair
unrelated pointer arithmetic and memory widths.

### Rust array index conversions

The Rust generic PTRADD subscript path renders a nonconstant primitive integer
index as `usize`, as required by Rust arrays and slices. The complete index
expression is evaluated once. Its rendered integer type and any literal-dependent
arithmetic retain their original width before the target-sized conversion; the
bounded integer-context query refuses expressions whose context cannot be
established. The conversion applies to load, store and array-notation address
expressions. Existing constant subscripts retain Rust's contextual type inference.

The helper accepts matching varnode/type widths of 1, 2, 4 or 8 bytes and excludes
enums and noninteger types. Cast suppression retains diagnostic output. The
raw-pointer wrapping path and plain pointer-addition notation are separate paths.
This repairs valid array indexing without establishing correctness of raw-pointer
fallbacks, global byte-scale recovery or uninitialized local arrays. Proven
array-place addresses use the raw-address path described below. The native regression checks complete emitted field and nested-array
bodies, valid addresses, all store and guard bytes, callback order, and literal
shift expressions against C at both optimization levels.


### Rust raw array addresses

`kuna_rustarrayaddr.rs` forms a raw pointer to a proven whole-array place with
`&raw mut`, then applies the PTRADD byte scale using `wrapping_byte_offset` and
`wrapping_mul`. It casts the result to the recovered output pointer type. This
avoids subscripting, bounds checks, references and array loads when computing an
address, including a valid one-past pointer. A same-width primitive integer cast
of the same proven array place also takes its raw address before the cast; Rust
has no implicit array-to-pointer decay.

The proof accepts an implied PTRSUB at the exact start of a nonempty struct
array field, or offset zero through a pointer to a nonempty array. It excludes
unresolved fields, unions, relative pointers, non-byte-addressed pointers and
other array-place forms. PTRADD requires matching 32- or 64-bit pointer and
primitive integer-index widths and a constant byte scale. The existing bounded
integer-context query preserves literal-dependent index arithmetic before
converting to `isize`. Each operand is evaluated once. Load/store uses retain
the array-index path. Cast suppression retains diagnostic output, and disabled
array notation retains its previous PTRADD path. Array projection still requires a valid containing
object; this does not establish correctness for arbitrary null or dangling bases.

The native regression compiles complete emitted functions at both optimization
levels and compares pointer bits with C. It covers signed and unsigned indices,
integer, floating, pointer and boolean array fields, nested arrays, one-past
addresses, callback order and modular integer address arithmetic. The same
functions run over readable and protected memory without reading the array.


### Rust array-to-pointer conversions

`kuna_rustarraydecay.rs` handles a proven array place consumed as a raw pointer
by a return, assignment, STORE, known call parameter, or explicit cast. It takes
`&raw mut` of the whole array and casts to the consumer's pointer type. The place
is evaluated once, without loading the array or constructing a reference. This
also covers constant one-past expressions represented as a pointer-to-array
advance followed by implicit decay.

The array-place proof is shared with raw array addresses. Source and target
pointers must have matching 32- or 64-bit widths, use byte addressing, and not
be formal relative pointers. The bounded search can cross at most seven implied
COPY or CAST operations whose inputs and outputs remain pointers of that same
width; it cannot cross a load, call, integer conversion, or explicit variable.
These bit-preserving pointer conversions are subsumed by the actual consumer's
pointer cast, including erased `void *` returns and pointer-to-array results.
Unknown call parameters, unproved array forms, and value loads retain their
existing paths. Cast suppression retains diagnostic output. Array projection
still requires valid containing storage; this does not repair wide scalar
stores recovered as byte arrays or establish arbitrary base-pointer validity.

The native regression compiles 97 complete emitted bodies and compares their
pointer bits with C at both optimization levels. It covers twelve element types,
whole arrays and fields, explicit casts, pointer stores with guard words, calls
and callback order, and constant one-past addresses. Readable and protected
mappings verify these address computations do not load the array contents.


### Rust complete array initialization

`p9_emit/kuna_rustarrayinit.rs` renders consecutive scalar COPY writes covering
every element of a recovered integer array, in increasing index order, as one
whole-array assignment. This initializes a previously uninitialized Rust local
without zero-filling or manufacturing values. The existing COPY value renderer
retains the original constants and integer conversions.

The complete cover must remain inside one basic block with no intervening
operations. Every output must be a nonvolatile local element of the same array
symbol and type, with exact element width and no alignment padding. Inputs are
constants or explicit named local values independent of that array; implied
expressions, global/volatile reads, and reads of the destination or any physically
overlapping source-high storage view are not moved.
Incomplete, duplicate, reordered, mixed-symbol, and interrupted writes retain
their ordinary statement rendering. No target-language-specific change to
variable grouping is made. Complete native Rust formatting-consumer regressions
compile and execute the resulting bodies against their original binaries.

### Rust zero values for byte-array stores

With `rustarrayzero on`, `kuna_rustarrayzero.rs` renders a constant-zero STORE
value as `[0; N]` when
its recovered destination is exactly an N-byte integer array. The constant's
varnode width must equal the array's storage size, and the positive element
count must equal that size. Elements must have size and alignment one, be
primitive signed, unsigned, or unknown integers, and not be enums. The array
literal is contextually typed by the unchanged destination. Zero has the same
all-zero byte representation for every accepted element type and endianness.

The conversion changes only the value of the STORE. It preserves the original
address expression, its evaluation count, the store width, and the destination's
alignment; a byte array is not recast to a more strictly aligned integer pointer.
Nonzero or nonconstant values, mismatched widths, noninteger elements, and other
aggregates retain their previous paths. Cast suppression remains diagnostic.
This corrects an invalid scalar-to-array assignment without changing wide type
recovery or repairing unrelated scalar STORE-width mismatches.

The native regression compares complete emitted bodies against C at both
optimization levels. It checks all memory and guard bytes for wide zero stores,
array fields, constant and variable offsets, and a counted pointer callback,
including deliberately unaligned byte-array storage. Scalar, nonzero, and copy
controls retain their output. The additional retained six-function wide-store
bundle also checks carry boundaries and exact source/destination aliasing.

`rustarrayzero` is off in every preset. Its initial default-on build measured a
5.075% CPU median increase on a small C control over 64 balanced pairs, exceeding
the 5% budget; wall median changed by -0.119%. The C path does not call this Rust
helper, so this records the measured failure without attributing a cause. The
original measurement is retained and the correction ships as an explicit opt-in.

**Post-increment** (`postinc`, default on, C output only; kuna;
`decompiler/crates/kuna-decomp/src/p9_emit/kuna_postinc.rs (ActionPostIncrement)`,
run after the final structure): an in-place pointer step `p = p + c` (an
`INT_ADD` of a constant `c`, or a `PTRADD` of one element of `c` bytes, whose
output and first input are the same variable) prints nothing, and the LOAD or
STORE before it prints its pointer as `p++` (`printc.rs (PrintC::push_post_increment)`,
token `POST_INCREMENT`, a postfix like the call parentheses), when the stepped
value is read by exactly that LOAD or STORE besides the step, the access is
`c` bytes and `p` points to `c`-byte elements (so `p++` steps the same bytes),
the access is not a stack byte copy, and the statement holding the access is
the one printed right before the step in the same block. `v = *p; p = &p[1];`
prints `v = *p++;`, `*d = c; d = &d[1];` prints `*d++ = c;`. A step that goes
through a copy the loop also compares (`v2 = &a0[1]; v1 += *a0; a0 = v2;`) is
left as it is (`tests/stages/kuna-postinc.xml`).
