# 05 — Types

```yaml
Anchors:
  - decompiler/crates/kuna-decomp/src/p5_types
  - decompiler/crates/kuna-decomp/src/substrate/dtype.rs
```

For the Octeon memory user operations `octeoneffects` resolves, local input-type
queries identify the address operand as a pointer to an unsigned value of the
access width; a cache-block zero clears a whole block, so its address stays
untyped. Stored values are unsigned bit patterns, so an `unsigned int *` or
`unsigned long *` operand needs no cast. A word result is `int`: every
constructor sign-extends it into its 64-bit register, so typing it signed lets
that extension print without a cast. A doubleword result and the
store-conditional success byte are unsigned. Type inference and the merge phase's local queries each consult
`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_octeoneffects.rs (output_type)`
for a CALLOTHER; the size-only TypeOp dispatch sees no op to ask. Pointer typing requires the address
operand to have the target RAM width, so N32 does not turn the full physical
GPR or a 64-bit atomic payload into a 32-bit pointer. Unknown user operations
and operations replaced by a compiler-spec injection are not assigned these
types.

Phase 5 computes the **fact fabric** over the SSA graph: a data-type on every
live Varnode, plus the value facts the other phases consume — circular value
ranges, non-zero masks, and consume bits. None of it runs as a standalone
stage. The type-inference and constant-pointer actions sit *inside* `mainloop`
(00-overview §0.6), between heritage and the structuring tail, and iterate to
mutual quiescence with SSA simplification (chapter 03), prototype recovery
(chapter 04), and the variable model (chapter 06) — the Band-B fixpoint. The
exact slot order is `decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`: dead-code (consume bits) → non-zero masks → type inference →
the `stackstall` rule pools → block structure → constant-pointer recovery → the
`oppool2` pointer-arithmetic pool.

Option defaults, tiers, and flip guidance for every option named below live in
the generated catalog ([docs/options.md](../options.md)); the rows are defined
in `decompiler/crates/kuna-decomp/phases.toml` and the type-phase default
divergences are DIV-2 in `docs/history.md`. Untagged prose is the
Ghidra-derived port; `(kuna)` marks kuna-original passes (each named with the
upstream GH issue that inspired it, per its `phases.toml` row).

## 5.1 Type representation

The type *data model* lives in the substrate —
`decompiler/crates/kuna-decomp/src/substrate/dtype.rs` — not under `p5_types`,
because it is shared IR: every Varnode carries a `Datatype` from the moment it
is created, and every phase from lift to emission reads it. What lives in
`p5_types` is the *inference* — the passes that decide which type a Varnode
carries.

The qualifier representation in
`decompiler/crates/kuna-decomp/src/p5_types/kuna_typequal.rs` distinguishes a
volatile pointee from a volatile pointer object. Type ordering prefers the
qualified form when its underlying type otherwise compares equal, allowing
pointer copies and pointer arithmetic to retain the pointee qualification.
Loads and value copies drop outer storage qualifiers while retaining pointee
qualification: volatile storage does not make the local receiving its value
volatile.
The same module recovers declared pointer types through bounded address
expressions for volatile-read preservation before inference runs (chapter 03).

**The metatype lattice.** Every type reduces to one of 18 meta-types
(`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (type_metatype)`),
transcribed with explicit discriminants because **the numeric order is the
specificity order**: lower is more specific, from `TYPE_PARTIALUNION` (0)
through struct/enum/array/pointer/float down to `TYPE_UNKNOWN` (15),
`TYPE_SPACEBASE` (16) and `TYPE_VOID` (17). Propagation and cast decisions
never compare metatypes directly; they go through the 24-value refinement
`sub_metatype` (same file), which splits e.g. `TYPE_PTR` into
plain/relative/into-struct pointer ranks and `TYPE_INT` into
char/unicode/enum/plain ranks. `Datatype::type_order` — the single gate the
inference engine uses (§5.2) — resolves to `Datatype::compare` with a recursion
budget of 10 levels; past the budget, identity falls back to the interned type
id, so comparison of deep recursive structures terminates. A separate
`type_order_formal` de-prioritizes partial unions and `bool` when *choosing a
declared type* (a value that merely behaved boolean should not out-compete a
real integer type). Note what the ranking says about signedness: `sub_metatype`
puts `SUB_UINT_PLAIN` (16) ahead of `SUB_INT_PLAIN` (17), so `uint` is strictly
more specific than `int` and a single unsigned vote on a Varnode outranks every
signed one — an upstream ordering kuna transcribes verbatim and does **not**
change, because every propagation edge and every cast decision in this chapter
is calibrated against it. The consequence (an optimized counter declared
`unsigned` and then cast back to `int` at each comparison) is re-decided at the
declaration seam instead, where it changes no Varnode type and no cast: see
`option signedness` in §9.3. The third enum, `type_class`, is not a lattice at all: it
classifies types for parameter-storage assignment (general/float/pointer/
hidden-return/vector, plus four architecture-specific classes) and belongs to chapter 04's prototype models.

**One struct, no inheritance.** The C++ `Datatype` hierarchy
(`TypePointer`/`TypeArray`/`TypeStruct`/…) becomes a single `Datatype` struct
carrying the shared members (id, size, flags, name, metatype, submeta,
alignment) plus a `DatatypeKind` payload enum
(`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (DatatypeKind)`) with one
variant per C++ subclass; methods match on the kind to reproduce virtual
dispatch. The variants worth knowing:

- `Struct` carries ordered `TypeField`s plus a separate `TypeBitField` list for
  sub-byte fields (§5.6); `Union` carries fields that all start at offset 0 and
  is never accessed directly — every read/write goes through resolution (§5.4).
- `Enum` carries the value→name map; rendering a constant as an OR of enum
  names is an emission concern (`EnumRepresentation`, same file). Two
  constructors: `get_type_enum` builds at the factory's configured enum width,
  which `setup_sizes` derives from the architecture default (8 bytes on x86-64) —
  the C parser's notion of "an enum" — while `get_type_enum_sized` takes an
  explicit width and signedness, for an enum whose declaration states its own
  (a C `enum` is normally `int`-sized, and DWARF records it; a type whose size
  disagrees with the storage it describes will not bind to it, and a wrong size
  is worse than a missing name). Filling the map is a re-intern
  (`set_enum_values`), so the value map must be complete before installation:
  constructing a same-named enum a second time is rejected as an altered
  definition, not treated as a no-op, and a recovery pass that sees the same
  declaration once per compilation unit has to look before it builds.
- The `Partial*` variants (`PartialStruct`/`PartialUnion`/`PartialEnum`) stand
  for a byte-slice of a container — the type a Varnode gets when it holds only
  part of a struct/union/enum — each carrying the container, the byte offset,
  and a `stripped` plain type to fall back on when a formal type is required.
- `PointerRel` is a pointer *into the middle* of a container (parent + offset),
  ranked as a distinct pointer sub-metatype so a mid-struct pointer never
  unifies silently with a plain pointer to the same field type.
- `Spacebase` treats an entire address space as one struct whose "fields" are
  the symbols mapped in it. This is the pivot type of both constant-pointer
  recovery (§5.2) and stack-frame typing: a `TYPE_PTR` to `TYPE_SPACEBASE` is
  "pointer into the frame/globals", and member lookup on it is symbol-table
  lookup.
- `Code` optionally carries a full `FuncProto`, so a function-pointer call
  through it can type its arguments.

**The factory.** All types are interned:
`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (TypeFactoryImpl)` is the
per-architecture container behind the `TypeFactory` trait handle. Every
constructor (`get_base`, `get_type_pointer`, `get_type_array`, …) builds a
candidate and de-duplicates it through a `BTreeSet` ordered by
`compare_dependency`-then-id (`TreeKey` in the same file) — the C++
`DatatypeCompare` semantics, which is why structurally identical types are
pointer-equal and `Rc::ptr_eq` is a valid fast-path everywhere.

(kuna) Callable types build their prototype with
`FuncProto::seed_locked_from_pieces`, preserving explicit parameter and return
storage after the model assigns ordinary slots.
An input-only declaration keeps its output unlocked. Both code-type comparators
include the output lock in their surface comparison: the temporary void output
of an input-only declaration must remain distinct from an explicitly declared,
locked void return, regardless of insertion order. Repeating either declaration
still reuses its own interned type. The distinction also holds at the recursive
comparison depth limit. The comparators then use each parameter's and the return
value's storage address and size to break a tie between otherwise equal
signatures, so an explicit slot-0 EDX declaration cannot reuse a cached slot-0
ECX prototype with the same C signature. Storage still participates when
recursive type comparison reaches its depth limit.
This matters for direct calls as well as function pointers: flow copies the
function symbol's callable type before `ActionDefaultParams` can consult its
parked prototype pieces.

A 9×8 cache matrix holds the atomic types (sizes 0–8 × the eight meta-types from
`TYPE_FLOAT` up), with special slots for 10- and 16-byte floats and the char
types. Two policy knobs are read from the compiler spec's data-organization:
the primitive sizes/alignments, and `max_basetype_size` — a `get_base` request
larger than it does not invent a giant integer, it returns an **array of
unknown bytes** of the right size, which is the honest statement of what is
known. `get_exact_piece` answers "what type is the size-N slice at offset K of
this type" (the symbol-piece seed of §5.2); `concretize` maps residual
`TYPE_UNKNOWN` onto concrete integer types where a formal type is forced.

The interning tree's order is a dependency *comparison*, not a dependency
*ordering*: `compare_dependency` ranks by sub-metatype then **descending**
size, so a struct contained by value sorts *after* the struct that contains
it — walking the tree front to back is not definition-before-use. The
explicit fix is `decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(TypeFactoryImpl::dependent_order)`, the C++
`TypeFactory::dependentOrder`/`orderRecurse` port: a postorder DFS over each
type's typedef base (`get_typedef`) then its component sub-types
(`get_depend`), marked on `Rc` identity so a pointer cycle
(`struct A { struct B *b; }` / `struct B { struct A *a; }`) terminates with
each type listed exactly once. Its consumer is emission — chapter
[09](09-emission.md) §9.7's `doc_type_definitions` walks the list front to
back — and the two inline unit tests (`dependent_order_nested_struct`,
`dependent_order_pointer_cycle`) pin both facts: the raw tree order really is
container-first, and the DFS reorders it.

(kuna) Where upstream compares two sub-types "by absolute pointer" (what a
pointer points at, an array's element, a union field's type, a prototype's
parameters), `dtype.rs (Datatype::compare_dependency_ptr)` orders two distinct
types by id first, then by their own `compare_dependency` (an unnamed type
has id 0, so a pointer to a pointer is told apart by what it finally points
at), and by `Rc` address only when both agree. Heap addresses change with the
allocator and with what was allocated earlier, and the tree order is the order
`dependent_order` hands to emission, so an address-only comparison let the same
input declare its types in different orders. The nested comparison stops
`SHAPE_DEPTH` (8) levels down and falls back to the address there, which bounds
one comparison on a cyclic or heavily shared type graph. A record the C grammar
declared and its completion (and an alias made of it while incomplete) share one
completion link and so one identity, but not one shape, so a type carrying such
a link orders by id, then after every unlinked type of that id, then by the
link's address, never by shape: the order of two identity classes cannot depend
on which member of a class is compared.
`tests/stages/kuna-typeorder.xml` pins the order on a DWARF fixture.

(kuna) **A record the C grammar declared completes the pointers built to it.**
Upstream completes a struct or union in place (`TypeFactory::setFields`), so a
pointer built to the incomplete stub sees the members as soon as they arrive. An
interned kuna type is immutable: completing one interns a completed copy under
the same name and id, and a pointer built earlier still names the member-less
stub. A record's pointer to itself is always such a pointer, because its member
is built before the record is complete, and so is a pointer to a tag a
declaration named ahead of its body (a forward `struct Node;`, a sibling record
first named inside a member list, a parameter declared before the body
arrived); every access through one printed as offset arithmetic
(`*(int *)(*(long *)n + 8)` for `n->next->value`). A stub the C grammar
declares (`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(TypeFactory::kuna_declare_record)`, chapter 00's assertion grammar) therefore
carries a completion link, a shared cell holding a weak reference to the record
that completes it. Completing the stub fills the cell
(`TypeFactoryImpl::publish_completed_record`), takes the stub out of the name
index, and completes every typedef made of the stub while it was incomplete
(`TypeFactoryImpl::complete_record_typedefs`), which keeps the typedef's own
name. Every accessor that hands out what a pointer points at follows the cell
(`Datatype::completed_record`: `get_ptr_to`, `get_ptr_into`, `get_depend`, the
relative pointer's parent, `down_chain`, `is_ptrsub_matching`), and the
dependency comparison keys a linked record by its cell rather than its `Rc`, so
a pointer to the stub and a pointer to the completed record intern as one
pointer. The reference is weak, so a record that points at itself is not an
owning cycle. Renaming a completed record (`typedef struct Node { ... }
Renamed;`) moves the cell to the renamed copy. A record held by value while it
is still incomplete, directly or as an array element, is rejected
(`TypeFactoryImpl::assign_raw_fields_struct`). Only a grammar-declared record
carries the cell: a stub from `get_type_struct` or `get_type_union` (the DWARF,
library-prototype and Objective-C importers, a decoded type, a synthesized
structure's shell) is completed with upstream's re-keying alone, so a DWARF
`struct node { struct node *next; }` keeps the shell one level down (chapter 01)
and a synthesized structure keeps `resolve_self_pointer` (§5.2). Extending the
link to DWARF needs the importer's merge-by-name fixed first: it completes one
unit's forward declaration with another unit's definition of the same tag, so a
link would read an opaque pointer in a third unit as the wrong layout.

**The data organization.** The factory also carries the target's C scalar
widths, decoded from the compiler spec's `<data_organization>` by
`decompiler/crates/kuna-decomp/src/infra/architecture.rs
(decode_data_organization)` and completed by
`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(TypeFactoryImpl::setup_sizes)` for whatever the spec left unset. kuna reads the
full set — `char`, `short`, `int`, `long`, `long long`, pointer, `wchar_t`,
`float`, `double`, `long double` — because knowing a value's *size* is not
enough to name its C type: an 8-byte integer is `long` under LP64 and
`long long` under ILP32 or LLP64, and the fleet disagrees on both (x86-64 gcc
declares `long_size` 8, x86-64 Windows declares 4 with 8-byte pointers). These
widths are a naming fact, not an inference input; the type tree interns by
sub-metatype and size alone and never consults them.

Two of them do not describe anything `sizeof` can measure. `<long_double_size>`
records the *value* width, not the storage width — the x86 specs say 10 for the
x87 extended format and annotate the storage in a comment
(`<!-- aligned-length=16 -->`) — and a spec that declares no `long double` at
all means the target aliases it to `double` (MSVC, ARM32), which is the fallback
`setup_sizes` applies. Consumers must therefore treat a long-double width as an
approximation to name, never as a layout guarantee.

`<undecided_int signed="true"/>` makes an integer of the target's `int` signed where
nothing shows its sign (`TypeFactory::undecided_int_signed`, 09 §9.3). Only the Carmel
spec has it.

`<pointer_size>` is the width of a data pointer. A compiler spec whose function
pointers are stored differently adds `<code_pointer_size>`
(`TypeFactory::get_code_pointer_org`). A declared pointer to a function type then
takes that size and the word size of the default code space, as an argument, a
return value, a field or an array element. A pointer to such a pointer is still a
data pointer. The width is never taken from the program counter: AVR with a
three-byte PC keeps its two-byte function pointers. A Carmel function pointer
takes four bytes and a data pointer two:

```c
typedef int (*callback)(int);
callback give(void);         /* returned in a0 */
callback *give_table(void);  /* returned in r0 */
```

SPARC32 objects of size eight have alignment eight in `SparcV9_32.cspec`.
This places a `double` after five consecutive `short` fields at offset 16,
with total struct size 24. Argument passing does not follow that alignment:
the calling convention's `<join stackalign="false"/>` rule (chapter 04) keeps
a stack-passed `double` in the next free word, so after seven `int` arguments
it is the two words at `%fp+96`.

The `long` fallback is not neutral. With no `<long_size>`, `setup_sizes` makes
`long` 8 bytes whenever `int` is 4 (upstream's LP64 assumption), so every ILP32
compiler spec states its 4-byte `long`: the 32-bit MIPS ones (o32, o64, the
R6 `mips32_fp64` and EABI), every 32-bit PowerPC one and `ppc_64_32`, and
`avr32a`, Cortus APS3, PA-RISC 32, V850 and `x86delphi`. The width is more
than a name there. A declaration's C keywords (`--assert`, `parse line`, a
demangled C++ signature, a `%ld` conversion) take their sizes from it, so a
declared `long` on a spec that left it out became a register pair with an
invented high word, and the `L`/`LL` literal suffix reads it too. Thirty of the
111 vendored cspecs still carry no `<data_organization>` element, and six more
state one without a `long_size`. On the 8- and 16-bit targets among them (8048,
the 8051 family, 8085, 6502, 6805/6809, HC05/HCS08, M16C, M8C, MCS96, PIC
12-18, Z80, CP1600, CR16 and the IAR/ImageCraft avr8 specs) the fallback gives
`long` the width of `int`, narrower than C allows. The exception is the 80251,
whose 4-byte stack pointer makes `int` 4 bytes and so `long` 8. The rest are
the pseudo `DATA` processor, the old Toy specs and Toy's position-stack variant,
and the 64-bit Mac PowerPC spec, which is LP64 and gets its 8-byte `long` from
the fallback.

**The wire marshal.** Types cross the ghidra-mode wire in both directions.
Inbound, registerProgram's `<coretypes>` and per-miss getDataType answers
decode through `decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(decode_core_types, decode_type, find_by_id_or_remote)`. Outbound — the
Phase-4 `decompileAt` response — every type reference marshals through the
`Datatype::encodeRef` port (`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(Datatype::encode_ref)`): a type with a nonzero id (and non-void metatype)
travels as the compact `<typeref name id>` — a variable-length base emits the
size-independent id (`Datatype::hash_size` is reversible, and both
`get_unsized_id` and `has_same_variable_base` now complete through it) plus
the instance size — and Java's `PcodeDataTypeManager.decodeDataType` resolves
the (name,id) pair, which for wire-delivered types originally CAME from Java,
so the echo is exact by construction. An id-less type (a derived
pointer/array, an invented unknown) travels as the full `<type>` form
(`Datatype::encode`): `encode_basic` writes name/unsized-id/size/metatype
plus the alignment (composites), core/varlength/opaquestring flags and the
display format, and each `DatatypeKind` arm reproduces its C++ subclass
override — pointer/array descend ONE level by reference, struct interleaves
`TypeField::encode`/`TypeBitField::encode` by byte offset, enum re-spells its
metatype `enum_int`/`enum_uint` with one `<val>` child per name, a typedef
collapses to `<def name id>` + the referent's reference, and `PointerRel`
encodes its pointed-to type in FULL (the one place the C++ does) plus the
parent by reference and the `<off>` child. The differential guard is the
decode side itself: `wire_encode_roundtrips_through_decode_type` (same file's
tests) asserts that whatever `encode_ref` emits, `decode_type` resolves back
to the *identical interned `Rc`* — the same intern-equality contract §5.1's
factory provides in-process.

## 5.2 Inference

Type recovery is **off** for the entire first `fullloop` iteration — early
simplification should not chase types that heritage and prototype recovery are
about to invalidate. The arming switch is
`decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs
(ActionStartTypes)` at the tail of `fullloop`: it flips the function's
type-recovery flag and reports a change, forcing at least one more `fullloop`
pass with inference live.

**One pass of the engine.**
`decompiler/crates/kuna-decomp/src/p5_types/coreaction_infertypes.rs
(run_infer_types)` executes the bounded bidirectional lattice in four steps:

1. **Seed** (`build_localtypes`): every live Varnode gets a *temporary* type
   from purely local evidence. A type-locked Varnode is its own seed (and a
   hard wall — nothing propagates over it). A Varnode covered by a type-locked
   symbol gets the exact byte-slice of the symbol's type: `build_localtype_seed_at`
   first resolves the Varnode's base byte at its definition usepoint, matching
   `linkSymbol`, then calls the factory's `get_exact_piece`. This keeps
   same-register Symbols with different use limits from seeding one another's
   definitions. `kuna_charbyte::seed_char` uses the same lookup when deciding
   whether a locked Symbol protects the byte. Everything else
   asks its defining op and each reading op for a suggestion
   (`output_type_local` / `input_type_local`, same module) and keeps the most
   specific by `type_order`. The suggestions come from the per-opcode table
   `decompiler/crates/kuna-decomp/src/p5_types/typeop.rs (type_op_info)` — the
   port of the C++ `TypeOp` `inst[]` registry, which bundles each opcode's
   p-code property flags, display attributes, and local input/output
   meta-types — with two live upgrades: a CALL/CALLIND whose resolved callee
   prototype is committed suggests the callee's real return/parameter types,
   which is how a typed argument reaches the caller's stack Varnode.
2. **Propagate** (`propagate_one_type`): from each seeded Varnode, a DFS walks
   the def-use graph in both directions, at each edge asking the op's transfer
   function for the outgoing type (`propagate_type`). A pushed type is adopted
   only if it is **strictly more specific** than the target's current temporary
   (`0 > type_order`), and each Varnode is expanded at most once per walk (a
   mark bit), so a single pass is linear-ish and cannot ping-pong.
   Seeding, propagation and write-back use one location-ordered list of live
   Varnodes per inference pass. Only types and marks change during the walk,
   so a stack frame can read successive descendants by index, then visit the
   definition, without copying the reader list.
   *(kuna perf)* The walk enters a reading op at one input and steps through
   every other slot of it. At a `MULTIEQUAL` or `INDIRECT`, whose transfer
   function refuses every input-to-input edge, the walk skips the remaining
   input slots of that op at once
   (`decompiler/crates/kuna-decomp/src/p5_types/coreaction_infertypes.rs
   (joins_only_output)`). It skips only while the entering input's type needs
   no resolution: resolving a union records the field choice, so those edges are
   still taken one by one. A skipped edge would change nothing and push
   nothing, so the walk's order and result are upstream's. On a dispatch loop a
   join has one input per dispatch site, about 190 in CPython 3.11's
   `_PyEval_EvalFrameDefault`. Each walk into one of its inputs used to try
   every other input.
   *(kuna)* A pointer to a number that is loaded from a field of a record with a
   stated type refuses a pointer to a record from the join or copy that reads it
   (`decompiler/crates/kuna-decomp/src/p5_types/kuna_fieldpointer.rs`). The merge
   of chapter 06 gives the join its own copy, so each side keeps its type.
3. **Returns** (`propagate_across_returns`): unless the output prototype is
   locked, the most specific temporary among all `RETURN` value inputs is
   re-seeded onto the other returns, so one well-typed exit types them all.
4. **Write-back** (`write_back`): temporaries become permanent Varnode types;
   every change dirties the owning HighVariable (chapter 06 recomputes lazily)
   and marks the pass "changed".

The transfer functions are the heart. COPY/MULTIEQUAL/INDIRECT propagate
identity (input↔output only); the unsigned comparisons propagate input↔input;
the *signed* comparisons propagate only `TYPE_INT` ("only propagate signed
things" — a pointer compared signed must not become signed); `INT_ADD`
propagates a pointer across the add while accounting for the constant offset;
LOAD/STORE convert between pointer and pointee (`propagate_to_pointer` /
`propagate_from_pointer`); PTRADD/PTRSUB walk the pointed-to composite through
`TypePointer::downChain` (`propagate_add_in2_out`) so array/member arithmetic
yields field pointers. A variable index keeps a record pointer when its
scale in addresses spans a whole number of records. For instance, a scale
of four 16-bit words steps over one eight-byte record, so its second
four-byte field at word two still reads `p[i].y`. Even if one record spans
a fractional word count, a scaled displacement may reach another record:
three 16-bit words span two three-byte records. Keep the declared pointer
type there, but don't round a record into an index. A word address in padding
or a field starting partway through a word keeps the arithmetic instead of
naming a missing or misaligned member. XOR/AND propagate only enums and float
sign-manipulation idioms, OR only enums; PIECE/SUBPIECE map between a composite
and its byte-slices (producing `Partial*` types); SEGMENT resizes pointers;
NEW takes its type from the constant pool. Everything else refuses —
propagating through an opcode with no sound transfer is how type garbage
spreads. A `TYPE_BOOL` additionally refuses to land on any Varnode whose
non-zero mask (§5.3) admits values above 1. When the incoming type is a union
(or pointer-to-union), the edge first resolves a concrete facet via
`decompiler/crates/kuna-decomp/src/p2_lift/funcdata_resolveflow.rs
(Funcdata::resolve_in_flow)` (§5.4) — except across MULTIEQUAL/INDIRECT
markers, where the unresolved union flows on so one phi input cannot lock the
facet for all of them. An input to a MULTIEQUAL does carry its resolved
integer type to the output when every member is that same full-width integer.

The LOAD/STORE value→pointee edge is guarded for floats: a float value becomes
the base's pointee only when every `LOAD`/`STORE` through that base uses the same
width and every dynamic access proves the same element width. A base read at
several widths is an object with several views; it keeps its storage type and the
float access prints as its own cast (`*(double *)a0`) instead of re-typing the
whole object and forcing every other access through a bit-cast. A dynamic access
whose `PTRADD` scale is the same width is a float array and keeps the promotion;
an unknown stride refuses it. The evidence is the base's own pointer family, not
the function's op bank: the audit follows `COPY`, `CAST`, constant `INT_ADD`/
`PTRSUB` and `PTRADD` forward from the base and peels each address back to prove
it names the same base, so a function growing unrelated ops cannot change the
answer and there is no whole-scan budget to hit. A family the walk cannot complete
refuses the promotion.
Every dynamic term in a nested address must prove that width; a later matching
scale cannot erase an unknown or conflicting term, and a scale must fit the
element-size representation without truncation. An access whose address cannot
be peeled within the walk's depth bound also refuses promotion, even if another
access through the same base was proven.

With stackviews enabled, `decompiler/crates/kuna-decomp/src/p5_types/kuna_stackwordtypes.rs`
separates a generated frame backing from the value stored through another
pointer. A one-, two-, four-, or eight-byte STORE value uses its resolved scalar
piece, falling back to unsigned bits when the selected view is a byte array or
an unresolved aggregate. Frame symbols and union-resolution edges remain intact.
The destination must not acquire an array pointee merely because the source
frame exposes a byte-array storage view; declared pointer fields continue to
supply their own type.

The S5→S6 feedback lives at the end of the pass: `propagate_spacebase_ref`
finds the stack-pointer input and pushes recovered pointer types (e.g. a
`mystruct *` argument) *through* spacebase arithmetic onto the addressed
stack-frame Varnodes (`propagate_ref`), which is what turns "pointer typed as
`mystruct *`" into "stack local declared `mystruct`". The pass opens by
committing any pending stack-symbol type recommendations
(`decompiler/crates/kuna-decomp/src/p6_variables/funcdata_spacebase.rs
(apply_type_recommendations)`), then type-locks a replayed `type` directive whose
type inference has to read (a pointer to a structure, union, array or function,
or a relative pointer) on every Varnode an operation of the retyped variable
defines
(`decompiler/crates/kuna-decomp/src/p6_variables/kuna_stablenames.rs
(lock_retyped)`, chapter 06), so each of them is a seed and a wall.

**The bounded pass count.** The wrapper
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionInferTypes)` runs the engine once per `mainloop` iteration and counts
only pass runs where `write_back` reported a change. The counter is capped at
**7 passes** per (re)start: on the 7th it stops, records
`set_type_recovery_exceeded`, and the upstream "Type propagation algorithm not
settling" condition holds. The ceiling exists because the lattice itself is
monotone but the *environment* is not — rule-pool rewrites between passes can
keep presenting new ops, and a pathological int↔pointer disagreement can
alternate forever. Failure mode when the ceiling hits: types freeze at the
last settled state, and downstream pointer-arithmetic rewrites self-type their
new ops directly — `decompiler/crates/kuna-decomp/src/substrate/addtreestate.rs
(assign_propagated_type)` fires whenever `is_type_recovery_exceeded` holds —
since no further inference pass will visit them. The budget is compile-time and
deliberately latent (the `solver-budget` row in
`decompiler/crates/kuna-decomp/phases.toml`, strength HINT).

**The pointer-nesting cap (`ptrdepthcap`).** One shape reaches the ceiling by
construction rather than by pathology: a small-string-optimized C++ object.
Such an object keeps *either* the characters *or* a pointer to them in the same
first 8 bytes, chosen on a capacity field, so the compiler emits a MULTIEQUAL
whose two inputs are `PTRSUB(spacebase, -0xN)` — typed pointer-to-the-mapped-local
by the spacebase arm of `propagate_add_in2_out` — and a LOAD from that very
address, typed as the local itself. That is the equation `T = ptr(T)`, which no
finite type satisfies, so each pass adopts a type exactly one pointer level
deeper than the last and the object ends up declared `unsigned long long *****`.
Upstream refuses to build such a chain at the one seam it noticed —
`TypeFactory::getTypePointerNoDepth`, used by the LOAD/STORE transfer functions —
but the spacebase-PTRSUB arm that actually drives the escalation never routes
through it. When `ptrdepthcap` is on (shipped OFF in the catalog, ON in the
`aggressive` preset), every candidate the propagation is about to adopt is put
through `decompiler/crates/kuna-decomp/src/p5_types/kuna_ptrdepth.rs
(cap_pointer_depth)`, which applies that same upstream rule at the single
`propagate_type_edge` funnel: a candidate whose target is itself a
pointer-to-pointer collapses to `ptr(undefined<N>)`, and `ptr(ptr(undefined<N>))`
collapses one more level when `N` is the pointer width. `ptr(undefined<N>)` is a
fixed point of the rule, and it is *less* specific than the concrete pointer
already held, so the `0 > type_order` test rejects it and the lattice settles
instead of running to the ceiling. Depth 1 and depth 2 over a concrete base are
untouched, so a genuine `char **argv` keeps its spelling.

**A pointer whose elements are pointers (`ptrptr`).** The LOAD/STORE transfer
function that types an address from the value moved through it,
`propagate_to_pointer` (upstream `TypeOp::propagateToPointer`, typeop.cc:187),
stops at one level: when that value is itself a pointer it passes back
`unknownN *`, never `T **`. The loaded `char *` keeps its type, the array it
came from is declared `unsigned long *`, and every element read prints through a
cast: `strcoll((char *)*a0,(char *)*a1)` for a `qsort` comparator over
strings, `(char *)argv[1]` for an argument vector, `*out = (unsigned long)p` for
an out-parameter. With `ptrptr` on (the default),
`decompiler/crates/kuna-decomp/src/p5_types/kuna_ptrptr.rs (pointer_to_pointer)`
builds the one level upstream drops, under the depth rule of
`TypeFactory::getTypePointerNoDepth` (type.cc:1509): the value must point at a
concrete type that is neither a pointer nor `void`, so the lattice is never asked
for a third level and a self-referential node (`p = *p`, whose value is
`unknownN *`) keeps upstream's fixed point. A `void *` element names no pointee
(it is what `free` and `memcpy` declare), and `void **` would shut out the
`char **` that a caller's or callee's prototype later gives a word pointer. A
stored zero gives no type either: one zero register stored to two
out-parameters carries whichever type the other one gave it.

A record is not an array, and typing a record `T **` makes its integer fields
pointers in this function and, through the prototype and the synthesized
record, in every other. So the address family must read as an array of `T *`.
The family is the base the access address peels to, and every address computed
from it by copies, constant offsets, indexes and joins (a loop cursor's
MULTIEQUAL); when the base is itself a join, each input's base is audited too,
and a base loaded from memory brings every other load of the same place.
Every LOAD and STORE through the family must be pointer-wide. No element may be
read as a number: multiplied, divided, shifted, masked, zero- or sign-extended,
compared signed or with a non-zero literal other than an all-ones sentinel
(`t[i] == (char *)-1`, `MAP_FAILED`, which a pointer array compares its
elements with and an equality test alone does not make a number), ordered
against a value typed as an integer, passed to a declared integer parameter, or
stepped by a constant that
is neither a whole number of its pointees nor the start of one of the
pointee's members (`a0[1] + 1` for a `FILE *` is a count, `p + 8` for a record
pointer the address of a field); an element stepped by a constant is followed,
so `a0[1] - 1 <= 1` reads it as a number too. A negation (`INT_2COMP`, or a
product by -1) is how the IR spells the subtrahend of a pointer difference, and
is not read as a number. No element may be written with a number: a small literal of
either sign, the result of arithmetic, a comparison or an extension, a call
declared to return an integer, a pointer difference in any spelling (`a - b`,
`a + -b`, `a + b * -1`, `&a[-b]`), a value some other use reads as a number, or
any of these merged on another path; nor with the slot's own value stepped by
something that is not a whole number of pointees (`a0[2] = a0[2] + 1` for an
`int *`). Nor may an element be written with the address of a frame object,
whose type is the frame's (a Windows x86 handler links its own stack record
through `fs:0`). When the family is accessed at two or more constant offsets,
every offset must hold a value already typed `T *`, or the family must also be
indexed by a computed count of elements (`a0[i]`, a PTRADD of the element size
or an add of a product or shift by it, but not `a0[i * 7]`, which steps by a
record of seven) with every offset a whole element: an array's elements are
one type, while a record keeps counts beside its pointers (a hash table's
`n_entries`, a database's `mtime`) that are never visibly numbers in a
function that only copies them, and pointers of different types
side by side. An out-parameter (offset 0 alone) and an indexed walk need no
such evidence, but a lone access at a non-zero constant offset is a record's
field: an array is reached at its first element or through an index. Nor may
a loaded element flow back into the family through copies and joins: a list
walk `p = *p` makes the element and the array one variable, and `T = T *` has
no solution; and no stored element may be read through a loaded one
(`*q = *v` after `v = *q`, a queue unlinking its head), since that element
points at an element. Where a member is returned, every value the function
returns joins the family, as reached through a join, since the returns share
one return type, and no constant address it returns (not null, not a small
literal, directly or through a join) may be held as something else: a global
the function also reads or writes directly at another type, or the same
address the function uses elsewhere as a pointer to another type
(`v31 == &dat_179210` beside `return &dat_179210` in bash's
`parameter_brace_expand`, whose `T **` came from a callee's stated return),
which `globalref` would refuse to name and print as a hex literal behind a
cast.

The same audit runs where the type arrives through a prototype.
`protoorder`'s argument vote, `calleevote`, `callerptr` and `callrettype` offer
a function the `T **` a callee or caller states for a parameter or a return
value; `kuna_ptrptr::received_record` audits the receiving function's own
family of that value as above, with the statement standing for a typed element
at offset 0, and refuses the statement when the family reads as a record. A
constant address is refused as well when the function holds it as something
else, as above (`dat_c040` holding a `char *` as one word of a record). Only a
statement this module introduced is audited: a `T **` that exists without the
option is offered as it is with the option off. The stating function marks each
`T **` it states (`kuna_ptrptr::introduced`) unless the value, or the base it
is derived from, holds a pointer to a pointer for a reason of its own: a locked
declaration or `main`'s runtime `argv`, the address of a typed local or global
(`&v9` for a `char *v9`), an element pointer `elemptr` gave it (a vector whose
elements reach `strcmp`), a caller's statement it took that was not
introduced, or a call that declares, or states without the option, a pointer
to a pointer for the value as argument or result. `main`'s `argv`
therefore reaches a callee that reads only `p[-1]` or hashes its elements' bits
as `char **`, as it does with the option off. Where the statement is refused,
the receiver keeps what it holds without it: a refused argument vote falls back
to a pointer to a pointer-wide unknown, which is what the callee states without
the option, so the caller keeps the word pointer and the record's integer
fields stay integers; a refused `calleevote` or `callerptr` statement leaves the
callee's parameter, and a refused `callrettype` statement the call's result,
with the type the function's own uses give it, which is also what it has when
the caller holds the value only because of this module. In the `ptrptr`
fixture `r_flush(FILE **a0)` reads only the record's first field, and its
callers `r_arith(unsigned long *a0,long a1)`, `r_inc` and `r_mix` still compute
`a0[1] + a1`. The statement is not withdrawn from the callee: decompiling every
callee whose `T **` a caller refused again without it was measured on the
corpus below and lost 72 ground-truth variables (66 correct `char **`
parameters of callees whose callers merely pass the pointer on) for three fewer
records read at another width, and 465 more casts.

Over the decbench corpus (87,514 functions) the option gives 2,543
ground-truth variables their source type and takes it from 50, moves 643
functions onto a perfect score and none off, and removes 15,667 casts
(535,980 to 520,313); instruction counts rise by 0.39% on tar at -O0
(cachegrind). Of the 28 parameters whose type moves from an
integer to a pointer, 21 have a ground-truth variable: 16 are now right, 5
point at a record whose pointee is still wrong, and none was an integer. Four
parameters lose a pointer level: bash's `match_pattern` types its own
`char **` parameters `unsigned char **` from its byte reads, a type
`calleevote` does not pass on, so `match_wpattern` keeps `unsigned long *`. The
largest remaining group of losses (12) is a string parameter that register
allocation merges with a record pointer in one variable (bash's `value`
beside its `SHELL_VAR *`). An array of records read only at its first field,
a pointer, still reads as `T **` (u-boot's command table walked by
`find_cmd_tbl`).

**The `code` pointee.** The generic `code` type is built with
size 1, so that `code *` arithmetic steps one byte at a time, and
`propagate_from_pointer` decides what a dereference yields by testing only
whether the pointee's size equals the access width. Those two facts together
say that a one-byte read through a function pointer yields a *value* of type
`code`. It does not: `code` has no width to hold, and the C back-end prints
that scalar `void`, so the local is declared `void v4; // al` and every later
use of it is cast back to a real width. The shape is ordinary in packers and
anti-debug stubs, which read and patch a byte of their own callee
(`v1 = *(code **)g; if (*v1 != 0xcc) (*v1)(); *v1 = f();`) — the LOAD types the
compared byte, the STORE types the stored one, and `INT_EQUAL` spreads `code`
to the compared constant as well.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_codescalar.rs
(blocks_value_type)` (always on) declines a `TYPE_CODE` pointee on the value side of the
LOAD/STORE transfer function, so the value keeps the size-correct default the
access already gives it. The same test is consulted once more in the cast
tail — `TypeOpStore`'s value cast would otherwise re-impose the pointee on the
stored value and print `(void)` — and nowhere else: the *pointer* keeps its own
`code *` type, so the indirect call still renders `(*v1)()`, and a `code **`
load, whose pointee is a pointer, is untouched.

The reverse direction has one kuna exception of its own. With `gostringargs`,
`decompiler/crates/kuna-decomp/src/p5_types/kuna_gostringtypes.rs
(blocks_pointee)` declines the `__kuna_go_string` layout as the pointee a
LOAD's value or a STORE's stored value would give its pointer. A whole string
read from memory is usually a field of a larger record or the target of an
interface data word; typing the pointer `*string` would recast every other
access through it as a string field or a string array element. The loaded or
stored value keeps the string type and the pointer keeps its own evidence.
The words of a string argument's `PIECE` take their field types as their
local types (`kuna_gostringtypes.rs (piece_word_type)`, read in
`input_type_local_with`): the most significant word is the length, an `int64`,
and the least is the data pointer, a `*uint8`. A 16-byte `INT_ZEXT` of one
word that a string argument reads whole is the `PIECE` of a zero length over
it, an empty string, so its input is the data pointer. Without it a `PIECE`
input suggested only an unknown type and a zero extension's input an unsigned
integer, so a word read nowhere else lost the pointer type a call taking the
two words separately gives it, and a word read elsewhere took that reader's
type alone (chapter 04 covers the callee votes, which read both ops the same
way). The `ptrptr` audit above reads a string's words the same way
(`kuna_gostringtypes.rs (moved_word_type)`): a string argument's `PIECE` or
zero extension reads each word as its field, and a `SUBPIECE` of a string,
such as the function's own joined input, yields one. The data word is a
pointer, so a pointer it is stored through, such as the write-barrier buffer
slot in `r11`, stays `**byte`; the length word is a number. Without it these
ops counted as integer arithmetic on the word.

**The dereferenced-only parameter (`ptrfromuse`).** A parameter the body only
ever uses as a memory base is declared as an integer, and which integer it is
depends on nothing more than whether the first field the compiler reads sits at
offset 0. The two halves of the engine both decline it. In the seed fold, every
reader of such a parameter is an `INT_ADD`, whose `get_input_local` is
`get_base(size, TYPE_INT)`, so the fold's candidate set contains no pointer at
all and the parameter comes out `int8`; an untyped callee that also takes the
parameter votes `xunknown8`, which is *less* specific and loses. In the
propagation, the pointer candidate does exist — `propagate_to_pointer` types the
`a0 + 8` result from the width of the access through it — but
`propagate_int_add` refuses to carry a pointer from an output back to an input
(the `inslot == -1` arm, transcribed from upstream), so it never reaches the
parameter. Both halves are measurable on one function: on coreutils `fmt` -O2 with
`libctypes off`, `get_line` runs `propagate_to_pointer` 117 times and hits that
refusal 12 times with its own first parameter as the target, and still prints
`void sub_3420(long a0, unsigned int a1)`, while its sibling `put_word`, which
dereferences the same kind of argument at offset 0, prints
`void sub_3000(unsigned long *a0)`. (With `libctypes` at its default the same
parameter is already named `FILE *` from the callee tables, which is why that
pair witnesses the *engine* behaviour rather than the shipped default.)

When `ptrfromuse` is `byte` or `void` (shipped `void`),
`decompiler/crates/kuna-decomp/src/p5_types/kuna_ptrfromuse.rs
(pointer_from_use)` supplies the missing candidate directly. For each function
*input* Varnode whose width equals the default data space's address size — eight
bytes on the 64-bit images the option is named for, four on a 32-bit image, and
the reason `get_type_pointer` is never asked to mint a pointer of the wrong
width — and whose storage the prototype model says could carry a parameter (a
segment-base register such as x86-64's `FS_OFFSET` is a function input too, and
typing it defeats canary recognition), it walks the transitive descendants with a
bounded **breadth-first** worklist — a visited set and a ten-hop cap, so a
loop-carried MULTIEQUAL is entered once, and the cap is a property of the graph
rather than of the pop order — through `COPY`/`MULTIEQUAL`/`INDIRECT` identity and
through an `INT_ADD` whose other operand is a literal, and offers a pointer when
at least one terminal use is the address operand of a `LOAD` or `STORE`. It
refuses outright on any use no pointer survives: `INT_MULT`, the four
divide/remainder opcodes, `INT_2COMP`/`INT_NEGATE`, any shift, a `PIECE` that
assembles the value out of halves, any float opcode, a comparison against a
non-zero literal, and a `CALL` whose callee prototype has already committed that
argument to a non-pointer metatype. An `INT_ADD` with a *variable* addend is
neutral — it neither carries the walk nor refuses it — because either operand of
`x + y` could be the base, which is also why an induction variable used to index
a buffer never becomes a pointer through this rule. `byte` points at one unknown
byte, which the unknown-type rendering of §5.5 spells `char *`; `void` points at
nothing.

A literal addend is where the rule's one structural ambiguity lives, and it is
worth stating plainly. `p->field` and `table[i]` lower to the *same* `INT_ADD`
of a value and a constant; only the constant says which operand is the base. So
the walk asks `ActionConstantPtr::isPointer`'s own question of the addend, in the
same three steps: the default data space's pointer bounds, `resolve_constant`
into that space, then the global scope. The answer has three grades, and the walk
treats each differently.

* A constant that resolves to a **global object** kuna knows about is the base,
  so the walked value is a subscript, and the whole candidate is **refused**.
  Without this, `char table[256]; int lookup(long i){ return table[i]; }` is
  declared `int lookup(char *a0)` and prints `a0[0x4040]` — a wrong declaration,
  and the named global `table` replaced in the body by its raw address.
* A constant that is **address-like but names nothing** settles nothing, so it is
  neutral, exactly like a variable addend: it neither carries the walk nor
  refuses it. This is the grade a stripped image's `.bss` table falls into (no
  symbol at all). A parameter with no other use is declined; one the function
  *also* dereferences at an ordinary field offset keeps its candidate from that
  use.
* Anything below the bound is an ordinary field offset and the walk carries on.
  So is a constant inside the bounds when the image has a section table
  (`ArchContext::section_table`) and the constant lies in none of the sections
  its data objects live in (the loader's `globalref` ranges,
  `ArchContext::elem_ptr_ranges`: initialized, read-only and zero-filled data,
  without code, the GOT, `.dynamic`, unwind data or import slots; possibly
  none) and outside the image's executable read-only regions
  (`ArchContext::litpool_const`): it lands on an ELF header, `.hash`,
  `.gnu.hash`, `.dynsym`, `.dynstr`, a relocation table or nothing at all, and
  no data object lives there. Two limits keep an absolute address out of this
  reading. The constant must be below 1 MiB (`FIELD_OFFSET_LIMIT`): past it,
  a constant outside every section is a microcontroller's peripheral or RAM
  word (`*(uint32_t *)(0x40020000 + off)`), a data object in a section whose
  type the loader cannot read as data, the slot a relocatable object gives an
  extern table, or text decoded as code, while the largest field offset seen
  in the measured images, Go's `mheap`, is 0x18ec0. And it must not lie
  within 0x100 bytes below the start of a data section (`TABLE_BIAS_LIMIT`),
  where `table[c - 'a']` puts the base `&table - 0x61` of a byte table at the
  start of its section. Code keeps the first two grades, because a table
  can be linked into it (firmware that places `.rodata` in `.text`, armcc's
  execute region), with one exception: a function's entry is not the address of
  a data object, so a constant whose covering symbol is a function is a field
  offset too. That is the grade a genuinely large struct falls into, bzip2's
  0x13f0-byte `bzFile` read at `+0x1394` and `+0x13e8`, and a record read only
  that far in. A shared object loaded at 0 holds its ELF header and dynamic
  tables in its first pages and often its code from 0x1000, so a field offset
  there used to land on a mapped address or on a function, the parameter stayed
  an integer, and a read at offset 0x1000 printed as `*(int *)&near_leaf[a0]`
  when a function started at 0x1000. A constant that lands inside a data
  section keeps the first two grades, and an image without a section table (a
  raw image, the XML corpus, an ELF with no section headers) keeps them for
  every constant in the bounds.

So the residual exposure is precise: a parameter used *only* to subscript an
unnamed byte-element table would be declined (nothing tells the walk it is a
base, but nothing gives it a base either), a parameter used both as such a
subscript and as a real memory base is typed on the strength of the second use,
and a field offset that happens to fall inside one of the image's own data
sections or just below one, or inside its code away from a function's entry,
or that reaches 1 MiB, is still neutral. A parameter whose field address is
subtracted from another pointer (`b->next - b->data`) is refused at any
offset; reaching far fields brings that refusal to Go 386's
`runtime.wbBufFlush1`, whose parameter was a pointer only because the walk
stopped at its field at 0x1858.
`tests/stages/kuna-ptrfromuse.xml` pins the first two grades, as `globalindex`
and `blindindex`, and `tests/stages/kuna-ptrfromuse-faroffset.xml` the third on
x86-64 and AArch64 ELF images, with `.data`, `.bss` and `.text` tables, named
and stripped, as the control, and a peripheral address, a character-biased
byte table and a relocatable object's extern table as the controls for the
two limits.
`charptr`, `castarith` and `floatreg` ask the same question of a literal addend
(`constant_is_global_base`, `constant_may_be_global_base`) and get the same
answer.

The candidate is **folded** into `get_local_type`'s result by
`Datatype::type_order`, not installed as a replacement seed. That is the whole
reason a named type survives: a `FILE *` arriving from a callee's locked
prototype is `SUB_PTR_STRUCT`, the candidate is `SUB_PTR`, and the fold keeps the
more specific of the two, so `libctypes` (chapter 01) and DWARF both outrank this
rule wherever they have an opinion. A replacement seed at the same place would
silently win instead. Only function inputs are considered, which bounds the
change to one declaration per function; the declaration is what moves, but the
body moves with it, because once the parameter is a byte pointer the
pointer-arithmetic pool rewrites `*(int *)(a0 + 8)` into `*(int *)&a0[8]`.

The shipped value is `void`. A `void *` parameter keeps the byte arithmetic of
its field accesses, with a cast on the base (`*(long *)((long)a0 + 0x28)`),
where `byte` rewrites them into indexing; and it is the type that reaches the
most declared parameters. Through `protoorder` (chapter 04) a callee's recovered
parameter type becomes a vote on the matching argument at each call, so a
function that only forwards its arguments to a callee that dereferences them is
declared with the callee's `void *` — the shape of every `qsort` comparator and
hash-table callback, whose declared parameters are `void const *`. On the
444-slice decbench sweep `void` moves 204 functions onto a perfect `type_match`
(all of them `ls`'s sort comparators, in the three programs built from that
source at three optimisation levels) and 85 more up, `byte` moves 7, and
neither moves any function down; arity, argument and variable counts are
unchanged. The two costs are textual: every field access through the parameter
gains the `(long)` cast, and where the retyped value no longer merges with a
temporary the printer may fold that temporary into its uses — an address
computation or a load recomputed at each reader. `ActionMarkImplied`'s crossing
test still decides where that may happen: never across a call, and across a
store only when the two addresses provably differ. `off` is the upstream seed
fold exactly.

**A libc aggregate the caller reaches past (`libctypes`).** `TypeOpCall`'s
`get_input_local` turns a locked callee parameter into a vote about the argument
Varnode, and `libctypes` (chapter 01) locks many of them to a named libc
aggregate: `_obstack_newchunk(obstack *, size_t)`, `pthread_mutex_lock(pthread_mutex_t *)`.
The vote is right when the argument points at that aggregate and wrong when it
points at an object whose first member is one, because the two addresses are the
same value. grep's `struct kwset` begins with its obstack, so
`kwsincr(kwset_t, char const *, idx_t)` was declared `obstack *a0` and every other
member rendered as an element of an obstack array: offset 0x980 of the 88-byte
struct printed `&v1[0x1b].field_0x38`. An rsyslog instance record that begins
with its mutex printed `a0[9].field_0xc`.

`decompiler/crates/kuna-decomp/src/p5_types/kuna_libcfit.rs (overruns)` asks what
the caller does through the argument before the vote is taken. It walks every
load, store and derived address reached from the argument Varnode through its
descendants, with the walker `protoorder` holds its own recovered votes to
(`accesses_through` in
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_protoorder.rs`), and declines
when any of them lies outside the aggregate: an access at a constant offset past
its end or before its start, a derived address at or past the end (rsyslog hands
`&v1[1]`, one mutex past the one it initialised, to `pthread_cond_init`), or a
step at least as large as the aggregate that is not exactly its size. coreutils
`wc` is the stepped case: it walks `&fstatus[i].st`, a `stat` 8 bytes into a
152-byte record, and reads `failed` at -8; libselinux indexes 120-byte records
that hold a 40-byte mutex at +0x38, and 120 being three mutexes does not make
them an array of mutexes. Stride magnitude is unsigned, including the high-bit
stride, and an overflowing constant access endpoint is outside the aggregate
rather than wrapping into it. The same question guards propagation
(`kuna_libcfit::refuses`, called from `propagate_type_edge` just before a type is
adopted): a libc aggregate pointer is not carried onto a Varnode whose own
descendants reach past the end, whichever call it came from. A declined vote
falls back to `void *`, what the shipped width-stable tables say for the same
slot, so the argument settles on whatever other evidence it has (grep's
`kwsprep` prints `unsigned long *a0`, exactly as with `libctypes off`). The
declared type is untouched and is still what `ActionSetCasts` measures the call
against (`declared_input_type_local`), so a value that settles on another type
passes with a cast, `stat(v10,(stat *)v15)`, and a `void *` needs none. What
proves nothing is left alone: a step smaller than the aggregate, which is an
unknown index, a word-at-a-time struct copy (grep `main` copying its stack
`stat`) or a phi between two fields (stty's `termios *mode`); an array of the
aggregate itself (sdiff's `struct sigaction` table, stepped by exactly 152); and
a walk that runs out of budget. Walking descendants rather than the whole COPY
family keeps the answer per Varnode, but not per source variable: at `-O0`
gnulib's obstack macros copy `&kwset->obstack` into locals of their own (`__h`,
`__o`), and once copy propagation has made every call read `kwset` itself, those
locals only ever hold a copy of it. They took `obstack *` by propagating it
down from `kwset`, and with `kwset` declined nothing gives it to them, so grep
`-O0`'s `kwsprep` loses those locals' names along with the wrong one. The rule speaks
only about the names `libctypes` can mint or adopt (`AGGREGATE_NAMES` in
`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_libctypes.rs`), only while
that option is on (`ArchContext::libctypes`), and only about the vote. It never
touches a type that arrives by another road: a call's OUTPUT (`getpwnam`'s
`passwd *`), or propagation between Varnodes that are later merged into one
variable, which is how bash's `glob_vector` still prints one `DIR *` local that
also holds an unrelated `sh_malloc` result. `tests/stages/kuna-libctypes.xml`
pass 13 pins the obstack and mutex shapes and a control that keeps its name.

Three more questions ride the same walk. **A frame address cannot point at a
record the frame cannot hold** (`kuna_libcfit::outgrows_frame`). `select(n,
(fd_set *)mask, ...)` with an `unsigned long mask[1]` 0x18 bytes below the
return address hands a 128-byte `fd_set` the address of an 8-byte slot. Typed
`fd_set *`, that address became an open range hint (chapter 06) running 0x68
bytes past the frame's top. `RangeList::in_range` compares the last byte without
carrying, so the wrapped extent passed the filter; the hint merged with the slot
and swallowed the terminating hint, no symbol was mapped there, and the argument
printed as an undeclared `&Stackffffffffffffffe8`. Where a constant frame
address plus the record's width wraps or leaves the range the restructure maps
locals in (the local scope's, less the parameters'), the vote and the
propagation both decline, and the slot prints as itself under the call's cast:
`select(a0 + 1,(fd_set *)&readfds,...)`, and the same for a short `sigset_t`
mask handed to `sigprocmask`. An extent inside the parameter range is a record
passed by value and fits (`outside_the_frame`): sysvinit `utmpdump`'s
`newtoold(struct utmp src)` keeps `src.ut_type`. Both size questions measure a
pointee only when the table laid it out, when it has no size yet, or under a
name the tables carried before layouts (`NAMED_BEFORE_LAYOUTS`), which is the
set the rule measured before; a DWARF `addrinfo` the new names now reach is not
measured, so ssh's `connect_to_helper` keeps `addrinfo *v3`. **An access
from inside an array member spans one element** (`reaches_across_elements`,
asked by the vote and by propagation, and `refuses_piece`, asked by the
spacebase reference before it types a frame Varnode with a piece of the
record). A constant-offset access through a pointer to a record the table
laid out, or to one under a name the tables gained, must not start past the
first byte of an array member and run beyond the element it starts in. Bytes
in padding or across two scalar members are a copy's (diffutils' `mktime_z`
copies a `tm` through `tm_isdst` and the padding after it, and keeps `tm tp`).
e2fsck's `ext2fs_get_device_size2` hands one frame buffer to `uname`
and to `ext2fs_fstat`, then reads `st_mode` four bytes into `sysname` and
returns `st_size` from eight bytes at `sysname[0x30]`; typed `utsname *`, the
address gave that word the piece `char` and the function returned a `char`.
The vote declines, `uname` takes the buffer under its cast, and the word is
returned whole, as with the option off. **A pointer that steps through a laid-out record
meets a member at every step** (`steps_through_members`, propagation only). An
access stepping by less than the record must land on a member exactly as wide
as itself at each step from where it starts. cronie's `child_process` zeroes
its `struct sigaction` with an inlined word loop from `&act`; at 0x88 the loop
meets `sa_flags`, four bytes wide, so the loop's pointer is not a `sigaction *`
and no longer prints `v29 = (sigset_t *)&v29->sa_mask` (an incompatible
assignment), and the parameter it was copied from keeps its own structure. The
vote keeps the permissive rule, so the call still names the record. **A record
held by value goes only onto a value that is not a scalar** (`holds_a_scalar`,
propagation and the spacebase reference both). Among the values a Varnode's
copies, phis and indirect effects join, in either direction, arithmetic, a
comparison, a float operation, a branch condition or an address computed from
the value makes it a scalar: a record is copied whole and read member by member.
At `-O2` coreutils `tail` passes one frame word to `poll` as an inlined
`struct pollfd` and to `xstrtod` and `xstrtoumax` as `sleep_interval` and
`n_units`. `propagate_ref` gave every value in that word the `pollfd` piece of
the typed address, and the record rode the phis into fourteen locals, held in
`xmm` registers among others, one of them tested as a condition. The double and
the count now keep `double`, as with the option off. These two record rules ask
only about a record whose members the table installed (`laid_out`, which reads
`TypeFactory::kuna_libc_layout`); a record of the same name that the image's
DWARF or the program defined is propagated exactly as before, so ssh's
`connect_to_helper` keeps `v3->ai_flags` and libedit's `tty_bind_char` keeps
`t_ed.c_cc[v2]`. **A ctype
table pointer goes only where it is read as one** (`reads_the_table_pointer`).
`__ctype_b_loc()` returns an `unsigned short **` the program loads a pointer at
offset 0 from and never writes through. At `-O2` tar's `from_header` keeps that
result in a spill slot it also uses for the `char *` it scans and the
`uintmax_t` bound it compares against, and the type rode the phis onto both
parameters and the return value. Among the values joined to an accessor's
result through copies, casts, phis and indirect effects (the only edges a
pointer type crosses unchanged), propagation now carries the type only onto a
value with at least one such load and no other access, so those three keep
their own types. A program's own `int **`, which is never joined to an
accessor, is not this rule's business. The variables the spill slot itself forms still take the
table type: the slot's address is taken, so every value it ever holds is one
variable, and a variable is typed by its most specific member.

(kuna) **The Windows table's types (`wintypes`, chapter 01).** A record of that
table (`Datatype::kuna_is_sdk_record`) answers every question above as a laid-out
libc record does, whatever `libctypes` says, plus one: a 2-, 4- or 8-byte word
over a byte array inside it is not that array (`is_a_word_of_bytes`), so the port
and address a program stores into `SOCKADDR::sa_data` keep the slot a run of
integers. A typedef compares equal to the type it stands for, so which of the two a
variable is declared with was an accident of order. `Datatype::kuna_preferred_to`
breaks exactly that tie toward the type a Windows typedef spells, or a pointer to or
array of one, wherever one of two candidate types is chosen: propagation
(`coreaction_infertypes.rs`), a variable's representative (`variable.rs`), the stack
layout (`varmap.rs`) and the declaration (`kuna_declhightype.rs`). Two types that do
not compare equal are ordered as before, and an image without such typedefs never
meets the rule. A result the API declares `DWORD` is therefore declared `DWORD` where
nothing else types the variable, and keeps `unsigned int` after it joins one.

(kuna) **A libc record without members is an incomplete type.** A libc record
the table names but does not lay out (`kuna_libcfit::incomplete`: `sockaddr`,
`obstack`, `termios`, `utmp` and others under the default, and every named
record under `libctypes opaque`) is a
sized struct with no fields, and the header kuna prints declares it as an
incomplete typedef. `AddTreeState::calc_subtype` used to pretend a field sat at
any offset inside such a struct, so a pointer plus a constant became a `PTRSUB`
that printed as `pai->ai_addr->field_0x2`, which compiles against neither the
real headers nor kuna's own. An offset into such a record now leaves the
addition alone, and the access prints as a word at a byte offset
(`((unsigned short *)pai->ai_addr)[1]`, or `*(unsigned int *)(v4 + 0x18)` for
the `sin6_scope_id` of a `sockaddr_in6`, past the 16 bytes of a `struct
sockaddr`). For the same reason `SplitDatatype` does not split a load or store
whose root pointer points at such a record: every piece would be a hole, and
rsyslog's `wallmsg`, which copies a `getutent` record in words, printed
`*(unsigned short *)&v10->field_0x2`; the word copy now stays one
`*(unsigned long *)v16 = *(unsigned long *)v7`. This is a correctness fix with
no option, and it applies only to the
names `libctypes` can mint, so a laid-out record and a structure kuna
synthesizes still name the field at an offset that falls in a gap.

(kuna) **A byte path through a libc record pointer names no member.** A pointer
can be a libc record on one path and a byte buffer on another. mingw's
`__pformat` keeps one `void *dest` that is a `FILE *` or a `char` buffer, and its
scanf helper one that is a `FILE *` or a string; once a stream call typed it
`FILE *`, the byte path descended into the record's first member.
`AddTreeState::calc_subtype` turned an unknown byte index into a `PTRSUB` to
`_ptr`, `((char *)&a1->field_0x0->_ptr)[a1->field_0x24]`, `RuleStructOffset0`
turned a one-byte load into `*(unsigned char *)&stream->_ptr`, and a step of one
byte printed `(long long)&stream->_ptr + 1`. For a record the table laid out, or
one under a name it gained (`_iobuf`, an image's own Microsoft `FILE`), three
rules in `decompiler/crates/kuna-decomp/src/p5_types/kuna_libcfit.rs` keep the
byte path on the pointer. An unknown index into a record that holds no array
leaves the addition alone (`indexes_no_member`); a record with an array keeps
the upstream snap to it, so `&entry->d_name[len - 5]` is unchanged. Neither an
address inside a pointer member nor a load or store of fewer than four of its
bytes at its start is moved onto it (`splits_a_pointer`); a narrow read of an
integer member (the `_flags` test of an inlined `ferror_unlocked`) and a
four-byte read of a pointer member (`(int)(f->_ptr - f->_base)` compiled to two
`int` loads) are unchanged. And where the value a call reads is itself read that
way, the call's vote declines to `void *` like any other overrun
(`reads_bytes_of`, from `overruns`), so the scanf helper keeps
`unsigned char *stream` and casts only the stream call, and `__pformat` keeps its
`void *` destination. For a record that holds no array, the vote, and type
propagation onto the pointer (`refuses`), also decline where the same value goes
through copies to another call's declared string parameter (`named_elsewhere`).
A file BIO's control call takes one `void *` that is a stream for one command,
the address to write the stream to for another and a file name for a third
(`_fileno(ptr)`, `*(FILE **)ptr = fp`, `fopen(ptr, mode)`); the `FILE *` vote
printed the second as `ptr->_ptr = (char *)fp`, and now each call casts the
pointer. A Windows API record and a record of an older libc name
that the image's DWARF defines keep the upstream rules.

(kuna) **A variadic argument in a floating-point register.** The variadic part
of a declared prototype has no parameter, so `get_input_local` has no type to
offer for its arguments, and a value with no other evidence kept an integer
type. On AArch64 `vr(k, k + 1, 0.5)` moves the constant straight into `d0`
(`fmov d0,#0.5`), so it printed as `vr(k,0x3fe0000000000000,...)`, which
compiles back to an integer in `x1`. The storage the call's model chose for the
argument already says what the value is.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_varargfloat.rs (argument_vote)`
gives a `double` vote to an 8-byte argument past the declared parameters of a
variadic call whose recorded storage (`final_input_storage`, set when the
argument list is built) is a floating-point entry of the model, and the call
prints `vr(k,0.5,...)`. A model puts a variadic value in a floating-point
register only where the ABI does (chapter 04), so the vote never reaches an
integer. A constant whose bits a float literal cannot spell (a NaN payload)
gets no vote.

The vote cannot retype a value whose type is fixed elsewhere, such as a
declared `long` parameter whose bits the caller moves into `xmm0` or `d0`
(`memcpy(&d, &u, 8); printf("%f", d)`). With no parameter to measure it
against, `ActionSetCasts` added no cast and the call printed `pr("%f",u)`,
which compiles back to an integer in `rsi` or `x1`. No integer travels in a
floating-point register, so the same storage fact is also what C requires of
the argument:
`decompiler/crates/kuna-decomp/src/p5_types/kuna_varargfloat.rs (argument_requirement)`
answers the declared-type query the cast pass reads with `double` when the
vote exists and the argument's printed type is an integer the emitter
reinterprets
(`decompiler/crates/kuna-decomp/src/p9_emit/kuna_bitcast.rs (reinterprets_to_float)`:
a signed, unsigned or undefined integer, but not the result of a call whose
callee declares nothing it returns).
The inserted `CAST` prints as the union bit reinterpretation of chapter 09,
never as a numeric `(double)u`. A value that is already a `double` needs no
cast, and a struct or pointer in that register keeps no requirement, since the
emitter has no reinterpretation that spells its bits as a `double`. Nor does an
implied `CAST` of one whose only reader is the call: the cast pass retypes such
a `CAST` in place rather than adding another, so its source must itself be an
integer the emitter reinterprets, or a float.

**What the pointer points at (`charptr`).** `ptrfromuse` decides that a value
*is* a pointer; it cannot say what is on the other end, and the shipped `void`
says so honestly. The element type is often on the table already — a callee
declares `char *` for the argument, a `%s` conversion `formatstring` resolved
names it, the object is indexed one byte at a time — and it is lost for the same
structural reason the pointer itself was: `TypeOpCall`'s `get_input_local`
states the callee's declared parameter type about the Varnode that *is* the
call's operand, and `propagate_type_edge` will not carry a pointer back over an
`INT_ADD`, a MULTIEQUAL, or the store/load pair an `-O0` spill puts between the
value a reader sees declared and the use that says "characters". GNU tar -O0
shows it on `drop_volume_label_suffix(char const *label)`, which passes `label`
to `strlen` and which kuna prints `void * sub_e680(uint1 *a0)`, the element type
coming from the byte-wide read its `isspace` test does.

When `charptr` is on (shipped `off`),
`decompiler/crates/kuna-decomp/src/p5_types/kuna_charptr.rs
(char_pointer_from_evidence)` collects that evidence with the same walk
`ptrfromuse` uses — the bounded breadth-first worklist over the transitive
descendants, a visited set, a ten-hop cap, `COPY`/`MULTIEQUAL`/`INDIRECT`/`CAST`
identity, the base slot of `PTRADD`/`PTRSUB`, a literal-addend `INT_ADD` graded
by the same three-way `ActionConstantPtr::isPointer` question — and asks of every
use whether it is about *characters* rather than whether it is a dereference at
all. Three uses answer yes.

* A **declared** callee parameter: the value reaches argument *i* of a call whose
  callee declares `char *` there, *at the base*. Declared means stated from outside the
  decompile — a `libproto`/`libcsigs` signature, a `libctypes` shell, DWARF, a
  demangled name, `--assert prototype`, or the per-call-site override
  `formatstring` installs for a resolved `%s` — and it is read through
  `declared_input_type_local`, the accessor a cast is measured against. A type
  another *recovery* voted for is deliberately not evidence: counting
  `protoorder`'s callee vote was measured on the same 444-slice sweep and scored
  lower, because a recovered `char *` is itself a guess and the walk would
  launder it into a commitment.
* A **byte-wide access at the base**: every `LOAD` or `STORE` through the
  value itself is one byte wide, or the value is indexed one byte at a time by
  an index the program computes (a `PTRADD` of element size one whose index is
  not a constant).
* A **character constant**: the value is defined by, or compared against, a
  constant that resolves to a character array in the image.

Nothing at a *fixed non-zero offset* is evidence, in any of the three. `p->flag`
and `p[0]` lower to the same one-byte `LOAD`, and only the offset tells them
apart: coreutils `ginstall`'s `announce_mkdir(char const *dir, void *options)`
reads the `bool` at `options + 0x3c`, and reading that as a character replaces a
*correct* `void *` with a wrong claim. A declared `char *` at a fixed offset says
the same thing about a field rather than about the base: cronie `crond` -O0
`sub_6715` calls `strcmp(base + 0x13, ".cron.hostname")` where `base` is a
`struct dirent *` and `0x13` is `offsetof(struct dirent, d_name)`. So the walk
carries a flag saying "this Varnode is the base plus a fixed offset", set by a
non-zero literal `INT_ADD`, a non-zero `PTRSUB`, or a `PTRADD` whose index is a
non-zero constant, and cleared by nothing; a byte access, a declared parameter
and a further one-byte step there are all neutral. The `PTRADD` half is not
optional. The same displacement arrives in two spellings: `d + 0x13` is an
`INT_ADD` while `d` is still an integer and becomes `PTRADD(d, 0x13, 1)` once an
earlier fold has typed it `void *`, so a walk that read only the `INT_ADD` would
commit on the second pass what it declined on the first. That is what turned the
`struct dirent *` of dpkg's `dpkg-trigger` -O2 `sub_58d0` and `dpkg-statoverride`
-O0 `sub_9aaf`, both of which walk `d_name` to its NUL, into `char *`. The price
is two correct idioms with exactly the shape of a field. Skipping a string's
first character before reading it, `p + 1`, looks like a field at offset one, so
coreutils `realpath`'s `path_prefix`, which advances both arguments before its
first read, `env`'s `scan_varname` and `printf`'s `print_esc` stay `void *`; and
writing a number backwards from the end of a caller's buffer, gnulib's
`umaxtostr` (`p = buf + 20; *p = 0; *--p = ...`), starts at a fixed offset, so
its `buf` stays `void *` too. A *variable* index is not an offset: `strlen(p + i)` and `p[i]` still
count, because a `PTRADD` of element size one indexed by a computed value is the
walk itself.

The refusals are what keep the rule honest: a dereference or an element step
*wider* than a byte (the program saying the element is not a character), a call
argument the callee declared as some other pointer or as a scalar, and everything
`ptrfromuse` refuses. A refusal withdraws the Varnode it was collected for and
nothing else. The walk runs once per Varnode and the vote is folded per Varnode,
while the type a reader sees belongs to the *merged variable*, so a slot walked
with byte evidence in one flow and refused in another prints the commitment:
grep -O0 `sub_6fdd`'s stack slot at `-0x20` is walked eight times with byte
evidence and four times refused, which `KUNA_CHARPTR_CENSUS=1` reports line by
line. What the refusals bound is what one Varnode's evidence may claim, not what
the merged variable may become — and they are about element *width* and
contradicting declarations, not about arithmetic shape. A constant-stride walk is
never refused: a literal displacement only marks the value as offset from its
base. The candidate is folded by `type_order` exactly as `ptrfromuse`'s is, and
it may additionally **refine** a pointer vote that points at nothing — `void *`
and `undefined1 *`, the placeholders this rule exists to resolve — while a
pointer vote at a named, aggregate or *wider* pointee (`FILE *`, `stat *`,
`long *`, a synthesized `struct_3 *`) is left as it was. Only function inputs
and Varnodes in the stack space are considered: those are the two kinds of
storage a reader sees as a declaration.

The refine guard reads the vote *in flight* — the `ct` the fold has built so far
for this Varnode — not the type the function will finally print, so a pointee
that would only have arrived by *later* propagation is not there to protect, and
"only a pointer at nothing is refined" holds of the vote, not of the output.
`unsigned char *` is the common case, and it is accepted deliberately. Where a
`uint1 *` would only have arrived by later propagation from a byte-wide use, the
`char *` vote is already sitting in the fold and wins, so `int callee(unsigned
char *a0, int a1)` in the `protoorder_x86_64` fixture becomes `int callee(char
*a0, int a1)` with the option on, and `drop_volume_label_suffix` above is the
same case. That is the same call `charbyte` makes one level down: the element
width agrees and only its signedness moves, and it is by design, because a
one-byte pointee reached through byte-only uses is what the rule exists to name.
`FILE *` next to it in the same signature is untouched. It is not only
signedness, though, and the measurement says so: over eight whole binaries three
declarations move from a *wider* pointee, all of them e2fsprogs `e2fsck`'s
`ext2fs_bitcount(unsigned int *addr, uint4 nbytes)` and its two stack copies —
a function upstream declares `const void *`. No synthesized `struct_N *`
declaration moves in that run at all.

The shipped value is `off`, and the measurement says it should stay there. On
the 444-slice decbench sweep the ground-truth class `char *` is the largest
single class — 14,645 of the 65,715 scored variables — and kuna matches 28.7% of
it against Binary Ninja's 36.8%. Split by storage, kuna is already at 64.9% on
*arguments* against Binary Ninja's 71.5%, and at 44.8% on *stack locals* against
71.4%: nine tenths of the class gap is stack locals, and within those the
dominant blocker is not a missing element type but a missing *symbol* — 932 of
the 1,648 stack misses are frame-layout slots kuna reports as `undefined8`
because the value that lived there was copy-propagated into a register
HighVariable, which chapter 06 does not export. What was left for this rule came
almost entirely from the skip-the-first-character idiom above: with a constant
`PTRADD` index counted as evidence the sweep gained 4 functions onto a perfect
`type_match` and 14 more up against 6 down (aggregate +4.93), and with the offset
rule complete it gains none onto perfect, 2 up and 4 down (aggregate -0.57 over
10,748 functions). Turning it on is a claim as well as a gain — committing a
pointer forfeits the width-only free pass an eight-byte scalar gets, and
`char *` rewrites the body's arithmetic into indexing the way `ptrfromuse byte`
does. The signedness can also move the *other* way as a knock-on — a correct
`char *` arriving as `unsigned char *`: on dash at `-O0`, 13 lines in seven
functions and four signatures go that way, two of those bodies losing a
character literal, against 23 lines that move forward and four `strcmp` casts
that disappear. `docs/features/charptr/` carries the census, the per-function
moves and that corpus classification.

**A pointer used only as an array (`elemptr`).** `charptr` names a pointee from
what the program *passes*; the commonest evidence of an element type is simpler
than that, and every earlier rule misses it for the same reason. A table lookup
`t[i]` lowers to `INT_ADD(t, i)` feeding a `LOAD`, and `TypeOpIntAdd` votes an
integer for *both* operands and refuses to carry the loaded element's pointer
back over the add (the refusal `ptrfromuse` documents). With no constant-offset
dereference to go on, `ptrfromuse` has nothing to say either, so a textbook
base64 decoder's input string is declared `long`, the table it allocated and
keeps in a global is `long` where it is read and `void *` where `malloc` returned
it, its output buffer is `void *`, and the constant alphabet in `.data` it builds
the table from has no declaration at all. Every access prints as an integer sum
behind two casts: `*(char *)((unsigned long)*(unsigned char *)((long)v1 +
0x4020) + (long)dat_4070) = (char)v1;`.

When `elemptr` is on (the default),
`decompiler/crates/kuna-decomp/src/p5_types/kuna_elemptr.rs (element_pointer)` adds a
`T *` vote to the `getLocalType` fold for four kinds of
value: a function input the prototype model could place a parameter in; the
value a `CALL` returns when the callee left the pointee open (a `void *` or an
unlocked output — an allocator), provided no phi joins it with anything but a
copy of itself or a null; a global the image names nothing at, decided once per
pass from every Varnode of the function that holds its storage; and a constant
address inside a section of program data that is the base of an indexed access.
A global counts as unnamed when no symbol covers it or the one that starts there
carries no type (an ELF symtab entry), so an unstripped image's `table` is decided
the same way a stripped image's `dat_4088` is.
The vote replaces an integer or unknown vote, or a pointer at nothing (`void *`,
`undefined1 *`); a type-locked Varnode, one seeded from a locked symbol, and a
vote that already names a pointee — a declared, DWARF, libc, asserted or
`calleevote` type — keep what they have.

The walk is the bounded breadth-first worklist of `ptrfromuse` — `COPY`, `CAST`,
`MULTIEQUAL` and `INDIRECT` identity, literal offsets carried as a displacement
from the base, a ten-hop cap; the walk from a sum of the base and an index
(`kuna_elemptr.rs (indexed)`) follows `COPY`, `CAST` and an `INDIRECT`'s first
input, so an element address stored to a global still reaches the load through
the global after a pointer store, which `option indexaliasguard global` gives
its own `INDIRECT` — and it asks of every use whether it is an
*element access*: a `LOAD` or `STORE` of width W (1, 2, 4 or 8 bytes) through the
base plus an index scaled by one element in addresses. For instance, in a space
of 16-bit words a four-byte element takes a scale of two, and a displacement of
one lands halfway through it. The access and the pointer's default data space
must use the same address unit. It commits when every access through the value,
at any literal offset, is one width landing on a whole element, and at least one
index is a value the program computes. Constant offsets alone never commit —
those are a record's fields, and `ptrfromuse`'s `void` and `structsynth`'s
records keep them (a qsort comparator's `void const *` parameters are why). An
index is recognised by how it was made, never by its declared type, which for
the other operand of the same add is the very integer vote the rule overrules: a
scaling by a constant (`x * W`, `x << log2 W`), an extension from a narrower
integer, a mask under 0x10000, a shift, a division or remainder, a loop counter
that starts at a literal and steps by one (`for (i = 0; ...; i++)` keeps `i` in
an eight-byte frame slot at `-O0`), a value the program also multiplies, divides,
shifts or orders against a literal, and — when the candidate is already a pointer,
`malloc`'s `void *` — the other operand of any add, since C adds no two pointers.
A mask elsewhere is not such a use: `(unsigned long)p & 7` is how a program tests
a pointer's alignment, and taking it for an index's would declare the real index
`char *` and leave the real pointer an integer. Nor is the right-hand side of a
difference of two pointers (`kuna_elemptr.rs (is_pointer_difference)`): `b - buf`
lowers to `b + buf * -1`, and when `b` is a pointer and the sum is compared or
returned rather than dereferenced, `buf` is the pointer it always was, where
`end - n`, whose sum is dereferenced, subtracts a number. Nor is an add whose
other operand subtracts one more pointer than it adds (`kuna_elemptr.rs
(pointer_balance)`, counted through adds, subtractions, negations and
multiplications by -1): `b + (-buf - n)` is a difference of two pointers, a
number, and says nothing about an element of `b`. An operand that is a whole
difference already is a number like any other, so `d[&v[-7] - a0] = 0` indexes
`d` and keeps it `char *`. An operand dereferenced itself, through a copy or a
phi, at a small literal offset, or the base of pointer arithmetic an earlier pass
built (`b = buf; *b++`, `buf[1]`) is the base of the add it is in
(`has_pointer_use`), so
`put(char *buf, size_t len, const char *s)`'s `buf + len` indexes `buf` by `len`
and never the other way round; a literal that is itself the address of program
data is a table and the operand its index. An operand already typed as a
pointer is the base, and an add whose operands could each be the base says
nothing about either: `f(char *p, long i) { return p[i]; }` at `-O2` stays `long`
for both. The index scale must be the element
width, and an index that is itself a multiple of elements (`p[2 * i]`, `p[2 * i
+ 1]`, through any extension) walks records of that many elements, so a pair of
`long`s and a `{char *; struct *}` record are both declined rather than guessed.

The element is the integer of width W, and its sign comes only from evidence
(`kuna_elemptr.rs (element_signed)`), because the sign is not only spelling: a
function that returns the element returns it at that type, and its callers widen
it accordingly. The recovered return type comes first where the function returns
the element; then the extensions, orderings, shifts and divisions of a loaded
element, when they all agree; a byte compared against a printable character
literal is plain `char`, which is what makes the decoder's input `char *`
although one of its reads is zero-extended into an index. With none of that the
element takes the sign of the values the program stores into it, when they agree
— only a tie-break, since a store writes the same bits at either sign — and then
the type the load has without this rule — the fold of what its readers vote —
and a wider element nothing votes for is unsigned, which is how an
undefined word prints: `unsigned short f(unsigned i) { return tab[i & 63]; }`
keeps its `unsigned short`, where a signed default would have its caller's
`f(i) + 0x10000` sign-extend 0x8000. A byte with no evidence is the plain `char`.
A value the program stores into an element keeps its own sign:
`propagate_type_edge` does not carry the element's type from a `STORE` whose
pointer this rule typed onto a stored value of the same width and the other sign
(`kuna_elemptr.rs (keeps_stored_sign)`). C converts the value to the element bit
for bit on the store, so an `int` counter stored into an `unsigned` table
(`bzip2`'s `fmap[j] = i`) stays `int`, where it would otherwise be declared
`unsigned int` and cast back at each of its signed compares and indexes.
Such a default is marked as one, and a batch may replace it (below) — except in a
function that returns the element, whose sign is what its callers read. An element as wide as a pointer is a pointer or a
number, and only its uses say which. It commits to an integer when the elements
are only ever arithmetic, and to a pointer only when something names the pointee
— a loaded element already typed `char *` by the callee it is passed to, a stored
`FILE *`, a pointee a callee declares for the base — because an unnamed `void **`
would pre-empt the `char **` argv `calleevote` states on a later decompile of the
same function; used both ways, or neither, it declines. (kuna `gostringargs`)
A Go string argument's `PIECE`, or the zero extension that stands for an empty
string, reads a loaded element as the string field it fills
(`kuna_gostringtypes.rs (moved_word_type)`), as a call taking that word on its
own does: the data word is a pointer use and the length a number. Counted as an
unsigned extension instead, the zero extension made a `*byte` element look like
a number too, and `v := a[i]; a[i+1] = v; f(unsafe.String(v, 0))` lost the
`**byte` slice base that option off keeps.

The refusals: a second access width (a record, not an array), a scale that is not
the element, a record stride, a non-zero `PTRSUB` field, integer arithmetic on the
pointer itself (multiply, divide, shift, mask, `PIECE`, `SUBPIECE`), a float, a
comparison against a non-zero literal, a call argument the callee declares as a
scalar or as a pointer to something of another width or kind, and a comparison
or difference with a pointer at something of another width. So does a use that
makes the candidate the *index* of something else's base — the index slot of a
`PTRADD`, an add to a constant already typed a pointer, or a second variable term
of another scale added to an element's address (a term in elements of the same
size, `&p[i][j]` over bytes, is one more term of the index): zlib reads its `deflate_state`
fields through `(char *)0x14bc + (s + k)`, and following only the other uses of
`s` would take the record for an `int` array. A global is refused where a copy of
it sits in a register the function also returns some other value in: that
register is one variable once merging starts, and the pointer type would become
the function's return type (`libbsd`'s `user_from_uid` reads its hash table into
the `rax` it returns a record in). So is one whose element the function loads through an address computed in the
register, at the width, it returns that element in
(`kuna_elemptr.rs (address_in_returned_register)`): coreutils -O0 `expand`'s
`get_next_tab_column` indexes `tab_list` in the `rax` it returns `tab_list[i]` in,
and typed, its return became `unsigned long *`. A constant is a candidate only
when every reader indexes through it.

An element the function returns as a float is a float
(`kuna_elemptr.rs (returned_as_a_float)`). The walk from a loaded element to the
`RETURN`s it reaches through copies and joins asks, of the value each `RETURN`
hands back, whether the float-register vote (`kuna_floatreg.rs
(float_register_vote)`, below) makes it a float of its register, or whether it is
already locked to a float (a declared return, or the value `armfloatreturn` locks
to the float of its `s0` or `d0` on hard-float ARM). `float at(float *p, unsigned
i) { return p[i]; }` loads the element into `xmm0` with `movss xmm0,
[rdi+rax*4]`, and the index alone typed the base `unsigned int *`: the function
printed the float in `xmm0` as a reinterpretation of an `unsigned int` element,
which `voidret` then read as a function converting its return
(`converts_its_return`), withdrew the float, and the whole-binary run printed
`unsigned int at(unsigned int *a0,unsigned int a1)`, returning in `eax` where the
binary returns in `xmm0`. When every access through a parameter or a call's
return is a load the function does nothing with but return as a float, and no
other use, store or pointer says what the element is (`kuna_elemptr.rs
(returned_floats_only)`), the element is that float of the access width, decided
by evidence: `float at(float *a0,unsigned int a1) { return a0[a1]; }`, and
`double atd(double *a0,unsigned int a1)` for an eight-byte element, which
otherwise needs a pointer or number use. Any other use of such an element refuses
the candidate, as a float op on it does: the base keeps the integer the fold gives
it and each load its own type (`return *(float *)(a0 + a1 * 4UL);`). So does a
global or a table: the batch below decides its element over every function that
indexes it, and a function it blocks from a global goes on printing byte
arithmetic on the global's name, which another function's float element would
rescale. The vote's answer does not depend
on the types an earlier pass gave, so every type pass of a decompile answers it the
same way.

A pass does not undo what an earlier pass typed: the earlier pass's `T *` has
already turned the candidate's add into a `PTRADD` with the candidate as its
base, and that op keeps the type whatever a later pass concludes. So a parameter
or call return an earlier pass typed that a later pass finds indexing another
base is disputed (`Funcdata::kuna_elemptr_dispute_input`, a record that survives
`Funcdata::clear`), and the function restarts without it
(`set_restart_pending`, the restart jump-table recovery uses); every later
pass, and the restarted decompile, leaves that candidate alone.

**Globals and tables are typed only where the program agrees.** A global's
element type is a program-wide claim, and one function's evidence is not enough
to make it: one function can index a buffer by bytes that another reads four
bytes at a time, and a table one function zero-extends another sign-extends. The
claim ends up as one declaration in an export's header, which every body is
compiled against, and a body reads `dat_4020[i]` at the declared element. So
`decompile-all` and `decompile-project` keep a ledger
(`kuna_elemptr.rs (Ledger)`, on the `Architecture` beside `calleevote`'s) over two
kinds of object (`Obj`): the pointer a global holds (`dat_5068`, typed `char *`)
and the table at a constant address (`dat_5020`, declared `unsigned char
dat_5020[]`). Every function of the batch files, for the last type pass of its
decompile, what its walks said about each object it touches: an array of which
element — shape and, for an integer, sign — and whether evidence decided that
sign or the default did; or, for a global, a refusal (a read of the global at
another width than a pointer's is one too). A function that typed a global by way
of an allocator's result copied into it files the same.

A function that holds a global and leaves it untyped prints it in integer
terms, and the one declaration would rescale that text: `gp++` prints
`dat_4018 += 4`, which against `int *dat_4018` steps four elements. So such a
function files a refusal unless every use of the global and of its copies prints
the same whatever pointer the header declares — copied, dereferenced at its own
address, stored, passed, returned, compared
(`kuna_elemptr.rs (held_uses_are_neutral)`); a byte step, an index the walk did
not type, a mask or a literal offset refuses. A global whose fold vote already
names a pointee (a callee's `char *`, a libc `FILE *`, a synthesized record)
files a claim, an element evidence decided, and a vote that is no pointer files
a refusal (`kuna_elemptr.rs (note_claimed_global)`). A claim counts beside the
elements the rule chose, but a function that only claimed the global typed
nothing, so it is never blocked or decided again: filing claims as types
decided 135 of bash -O2's functions twice for one refused `FILE *` global
(+17.9%) where 31 need it. A function that typed an object and also claims or
refuses it otherwise reads it two ways in its own body, a conflict, and is
blocked with every other function that typed it. `globalref` reads a claimed
global, like one the rule typed, as the pointer its fold names. For a table, a function that reads or
writes the first element by name (`dat_4040 + 1`) files `Scalar`
(`kuna_elemptr.rs (note_direct_storage)`): that name is a scalar in its body, and
an array declaration would make it the array. A function that names the first
element and indexes the table too prints the scalar's address, `(&dat_4040)[i]`,
which the scalar's declaration reads right, so its own verdict is `Scalar` and it
keeps its type, even where the table is blocked for others
(`kuna_elemptr.rs (holds_storage_at)`).

After the batch, `kuna_elemptr.rs (disagreements)` decides each object
(`decide_object`): two elements evidence decided that differ, a `Scalar`, a
conflict, and a refusal beside a type for a global, block the object for every
function that typed it; a function whose sign was only the default is decided again at the
sign evidence chose (or, where nothing did, the sign most defaults chose,
unsigned on a tie), so a function that only compares a table's elements for
equality reads it at the sign the function that shifts them established; and a
function whose element has another shape is blocked. A function that reads a
table through its address another way keeps its own casts and compiles against
any declaration, so for a table only two types or a scalar name disagree. The
functions blocked or given a sign are decompiled again
(`decompiler/crates/kuna-console/src/project.rs (converge_element_globals)`, and
its callee-first twin in `decompile_all.rs`). A sign evidence has settled is handed to every
function decompiled after it (`Ledger::settled`, through `seed`), which reads the
object at that sign at once where its own is only the default, so only the
functions decompiled before the evidence are decided twice: without it, `sort`
-O2's `main` was decompiled again for one table, +57% on the whole binary. Once some function has disagreed about an object,
every function decompiled after it leaves that object alone (`Ledger::disputed`,
handed out by `seed`), so only the functions decompiled before the first
disagreement are decided again: on bash -O2 that is 17 functions instead of 23,
and 3.6 s of redo instead of 14.7 s.

Only a batch that decides its functions together types an object at all: the
callee-first driver of `decompile-all` and `decompile-project`
(`kuna_elemptr.rs (start)` with `objects`), and a batch of one function (a
single-function `decompile`, one `--addr`), whose declarations it alone reads.
Several functions decompiled with nobody to agree on their globals type none of
them and no table (`kuna_elemptr.rs (without_objects)`, handed to each function by
`seed` as `Funcdata::kuna_elemptr_objects`): a `--jobs` worker, which sees a share
of the functions, the streamed export, which writes each function as it lands,
and a serial run that is not callee-first (`--option protoorder off`, a narrowed
selection, `decompile-graph`), which is what a pool reproduces. Such a function
also leaves untyped a parameter or call return it stores into a global
(`kuna_elemptr.rs (reaches_global_storage)`): `gp = malloc(n * 4)` would type the
global from this one function, and `gp++` in another steps it by bytes. So a
`--jobs N` run with `--option protoorder off` prints what `--jobs 1` prints, byte
for byte, as the pool's contract says (a pool of one function types what a
serial batch of one does, `--jobs-objects`); the default `--jobs 1` is
callee-first and still types what its batch agrees on.

The constant candidate is the fourth piece: typed `unsigned char *`, the
constant becomes the base of a `PTRADD`, and `globalref` (09-emission §9.9)
prints it as the array it names, `dat_4020[v1]`, which the export header declares
`unsigned char dat_4020[]`. A constant that points at bytes the printer would
otherwise render as a string literal keeps the literal only when the index
provably stays inside it (09-emission §9.4): `""[x]` reads bytes the literal does
not have.

The rule's evidence is an index, which says nothing about where a byte array
ends, so a character pointer it typed never makes a constant print as a string
literal. A callee decompiled before its callers states which of its parameters
and whether its return value are pointers the rule typed
(`kuna_elemptr.rs (state)`, `Stated`, beside `protoorder`'s statement), and a
character-pointer constant prints as its address rather than as a literal when
its type comes from the rule alone (`kuna_elemptr.rs (reaches_element_pointer)`):
the constant, or a value it is copied to or merged with, is an element pointer
the rule typed in this function (a table constant keeps the index-bound rule
above), a global it typed, or a callee's stated parameter or return, and none of
them is typed without it — read or written through directly a byte at a time,
passed where a declared prototype takes a character pointer, or read as a C
string, a loaded byte compared with zero or with another byte that is
(`string_character`: `c_strcasecmp` tests only its first string's byte for zero).
A parameter handed on to such a callee parameter is stated too. openssh
`ssh-keyscan` -O2 passes the SHA-1 DigestInfo prefix `30 21 30 09 06 05 2b 0e 03
02 1a 05 00 04 14` to a 15-byte `timingsafe_bcmp` whose parameters the rule
typed `char *`; printed as a literal it ended at its zero byte, two bytes short of
what the compare reads. It prints as the address it is, `&dat_66e18` under
`globalref`.

The round trip in `decompiler/crates/kuna-cli/tests/decompile_all_cli.rs
(an_element_pointer_round_trips_through_the_printed_c)` compiles the witnesses of
`decompiler/crates/kuna-analysis/tests/fixtures/elemptr_x86_64.c` exactly as
printed — its gcc `-O0`, clang `-O0` and gcc `-O2` builds, with the option on and
off, with gcc and clang — and requires them to compute what the binary computes:
bytes at and above 0x80 read signed and unsigned and used as indexes both ways,
an `int` array read backwards from its end, a `.data` table of `int`s, a table
filled through a global the program allocated, and an allocated buffer returned
to the caller, plus tables whose elements have the top bit set: a `unsigned
short` and a `unsigned int` element returned to a caller that widens them, one
shifted, one only compared, and a byte table one function zero-extends and
another sign-extends (declared at neither sign, each keeps its own cast); a
string copied into buffers bounded by a length the function compares a pointer
difference against (the length stays a number), and an `int` counter stored into
an `unsigned` table whose elements index a second one (the counter stays `int`);
a global `int *` two functions index and two others step by bytes, a table one
function indexes and two others name the first element of (neither is typed),
and a 2-byte field at the very end of a readable page through a pointer a callee
reads as `unsigned int *` (read 2 bytes wide), 8-byte elements above 2^32
returned from the register their address was computed in (`w_nexttab`), and a
15-byte table holding a zero byte compared and hashed through parameters the rule
types and through a parameter merged with it (`w_chk`, `w_hash`, `w_pick`: the
table is passed as its address). A global
the header declines as
read at two types is compiled at the pointer that comment lists, so a
disagreement cannot hide behind a guessed declaration.
`tests/stages/kuna-elemptr.xml` pins the witnesses, the three controls (a
record walked by a stride, a pointer read at two widths, the length), the byte
step and the first-element read in both passes, the narrow load (pass 1 is
upstream's widened read), and an element returned from the register its address
was computed in, which stays an integer return (`w_nexttab`), and the table
merged with a parameter printed as its address, never a literal (`w_pick`);
`tests/cli/elemptr-keeps-a-global-another-function-steps-by-bytes-an-integer.json`
pins the batch leaving the global and the table untyped, and
`tests/cli/elemptr-passes-a-table-with-a-zero-byte-as-its-address.json` a caller
passing the table to a callee's stated parameter.
`decompile_all_cli.rs (element_pointers_under_jobs_match_the_serial_run)` pins
`decompile-all` and `decompile-project` under `--jobs 4` to their `--jobs 1`
output with `--option protoorder off`, neither typing the global that is stepped
by bytes.

Shipped on: with it, the 444-slice decbench sweep has 1,674 perfect functions
against 1,631 (189 better, none worse, no function's variable count moved), and
the 45-binary cast corpus prints 32,073 casts against 33,289 on the functions kuna
and IDA both emit (on a main that already has `castindex`, `castternary`,
`callrettype`, `castobject` and `castwiden`). The price is a
knock-on the rule cannot see from one function: a callee parameter it now declares
`char *` or `char **` makes an integer-typed argument in a caller print its
conversion, and a constant a caller uses at one pointee type while a callee
declares another keeps `globalref`'s two-type cast; and an integer computed
through a pointer it typed (`lim + (-beg - k)`) prints as pointer arithmetic
until a pointer difference is recognised. `docs/features/elemptr/` carries the
census, the functions with more casts and the whole-corpus classification.

**The truth-valued byte (`boolbyte`).** `TYPE_BOOL` only ever enters the
lattice as an op's *output*: every `booloutput` opcode's `get_output_local` is
`get_base(size, TYPE_BOOL)`, and `CBRANCH`'s slot-1 `get_input_local` is the
same. Nothing mints it for the value being *compared*.
`TypeOpEqual::get_input_local` votes `get_base(1, TYPE_INT)` for that, and on a
one-byte request that is the ASCII `char`, because `cache_core_types` prefers a
character type over `int1` at the same (size, metatype) cell ("Char is preferred
over other int types", transcribed from upstream). So the seed fold for a flag
byte contains `char` and nothing else, and a value the program declared `_Bool`
is declared `char` - on coreutils `basename` -O0, `void sub_2b45(unsigned long
a0, long a1, char a2)` whose only use of `a2` is `v1 = (a2) ? 0 : 10`, where
DWARF says `_Bool use_nuls`. Propagation cannot rescue it either: `BOOL_*` has
no transfer function at all, so bool travels only by COPY/MULTIEQUAL/INDIRECT
identity, and the gate above (a `TYPE_BOOL` refuses to land on a Varnode whose
non-zero mask admits values above 1) stops it at the first edge into an
unconstrained input.

When `boolbyte` is `on` (the default),
`decompiler/crates/kuna-decomp/src/p5_types/kuna_boolbyte.rs
(truth_value_type)` supplies the missing candidate. It applies to a one-byte
Varnode that is not a constant, not type-locked, not covered by a type-locked
symbol, and not in the unique space - a temporary there is an expression the
printer renders inline, and typing it would buy nothing but the `(bool)` cast
the cast tail then has to insert to reconcile the op's own output type. The
evidence has a def half and a use half, and which halves apply depends on
whether the value is written in this function.

* **The use half** walks the Varnode's transitive readers with the same bounded
  breadth-first worklist `ptrfromuse` uses - a visited set and a ten-hop cap,
  and running out of hops refuses rather than accepting, because a use the walk
  never reached has not agreed - crossing value-preserving identity (`COPY`,
  `MULTIEQUAL`) and widening (`INT_ZEXT`), so a byte that is copied to a stack
  slot and tested there is still reached. Every terminal read must be a truth test, and at
  least one of them must be a real one: a `CBRANCH` condition, a `BOOL_NEGATE`
  / `BOOL_AND` / `BOOL_OR` / `BOOL_XOR` operand, or an `INT_EQUAL`/`INT_NOTEQUAL`
  against zero. Everything else refuses. The call argument is the deliberate
  one: `putchar(c)` must not make `c` a bool because something else also tests
  it, and a store of the value is refused for the same reason - where the byte
  goes next is not evidence about what it is.
* **The def half** applies to a Varnode this function writes. Its non-zero mask
  must be at most 1, which is `ActionNonzeroMask` (§5.3) reporting "only bit 0
  is ever set" transitively over the whole def chain, computed in the pass that
  runs immediately before this one. The mask alone is not enough - `x & 1` has
  mask 1 and is a parity test, not a flag - so the defs are walked too, and only
  a literal 0 or 1, a `booloutput` result, or a copy/phi/zero-extension of those
  counts. Once a value has passed the def half it is *proven* to be 0 or 1, and
  the use half relaxes accordingly: `x == 1`, `x & 1` and `x ^ 1` become truth
  tests (on a proven flag they are the identity and the negation), and a
  `RETURN` of the value is allowed as neutral.
* **`CPUI_INDIRECT` is not identity**, and neither half crosses it. An INDIRECT
  output is the value *after* the op it annotates - a call whose callee may have
  written this storage, or a store that may alias it - so a truth test on the
  output is no evidence about the input, and a proof about the input is no
  evidence about the output. Reading it as identity is how a byte a callee fills
  with 200 gets declared `bool`: `unsigned char c = 0; fill(&c); return c ? 11 :
  12;` proves `c` is 0 before the call and tests it after, and the two facts are
  about different values. It is also how a 131 KB `fgets` line buffer whose
  first byte is the loop's terminator test came out `bool[131088]` while it was
  still being passed to `fgets`. So an INDIRECT def refuses, and an INDIRECT
  read refuses.

* A function **input** has no def to prove anything with, and always carries the
  full `0xff` mask. For a parameter the use shape is therefore the whole of the
  evidence, and the rule says so plainly: a byte the function only ever branches
  on is what a `_Bool` parameter looks like from the inside, which is an
  inference about the calling convention rather than a proof about the value.
  This is why the rule sits behind an option that can be turned off.

The candidate is **folded** into `get_local_type`'s result by
`Datatype::type_order`, not installed as a replacement seed. `SUB_BOOL` is 10,
which beats `SUB_INT_CHAR` 19 and `SUB_UINT_PLAIN` 16, so `bool` wins against
the `char`/`uint1` votes it exists to displace and loses to anything more
specific - a callee's locked parameter type, a DWARF-completed enum. Nothing
else in the lattice moves: the `TYPE_BOOL` propagation gate is left exactly as
upstream wrote it, which is what keeps the seed from travelling along a copy
chain into a value that can hold more than 0 or 1.

What a reader sees change is usually just the declaration - `if (a2)` prints the
same whether `a2` is a `char` or a `bool` - and over sixteen stripped binaries
and 7,026 functions that is 91 of the 99 functions the option changes at all.
The other eight are worth naming, because a declaration is a type and a type
reaches the printer.

* **A constant assigned into the byte re-renders.** `is_char_print` is a
  property of the type, so `v = '\x01';` becomes `v = 1;` once `v` is a `bool`
  (`grep` -O2 `sub_9130`, `sort` -O2 `sub_7af0`).
* **A truncation into the byte re-renders.**
  `CastStrategyC::is_subpiece_cast` (cast.cc:411-432) lists the destination
  metatypes a SUBPIECE may print as a cast, and `TYPE_BOOL` is not among them,
  because upstream never puts one there. Left alone the printer falls to the
  functional arm and emits the raw `SUB41(x,0)` p-code intrinsic - an undeclared
  identifier, and not compilable C, which is the class `subright` (§3.2) exists
  to keep out of the output. The option supplies the missing arm
  (`kuna_boolbyte.rs (truncation_form)`, consulted by
  `printc.rs (subpiece_cast_form)`), so a truncation into a `bool` prints as a
  cast. Which cast depends on the operand, not the destination. A C conversion
  to `bool` tests every bit of its operand while the truncation keeps only the
  low byte, and a `bool` can reach a truncated byte whose source has other bits
  set: in `unsigned char c = x & 0x201, d = c; while (d) d = 0;` the literal
  `0` makes `d` a `bool` and propagation carries it back through the copy to
  `c`, whose own mask is 1 even though `x & 0x201` is not. So the arm prints
  `(bool)x` only when every bit of `x` above the destination is proven zero, and
  `(bool)(unsigned char)x` otherwise - `(bool)(x & 0x201)` would be 1 for
  `x = 0x200`, where the byte is 0. The proof is the operand's non-zero mask,
  re-derived at print time (`kuna_boolbyte.rs (value_mask)`) over copies,
  casts, extensions, masks, constant shifts and phis, because the stored mask is
  refreshed only inside the main loop and a Varnode created later - a cast, a
  block the return duplication cloned - still carries the all-ones default. The
  arm belongs to the option: with `boolbyte off` the printer is
  byte-for-byte what it was, including on the cases that need it already -
  a comparison alone can make a destination `bool` without this rule, which it
  does on three lines in `tar` -O2 and one each in `ls` -O2 and `du` -O0.
  Counts of the intrinsic therefore go *down* with the option on, never up:
  whole-binary, `tar` -O2 4 -> 1, `ls` -O2 1 -> 0, `du` -O0 1 -> 0, `grep` -O2
  0 -> 0; over the 100 functions the option changes at all, 7 -> 0.
* **Where a byte lands in the speculative merge moves**, because §6 merges by
  type: a `bool` and a `char` in one storage stop being merge candidates and two
  `bool`s start. So a function can gain or lose a declaration, and an expression
  can come to name a different variable. `grep` -O2 `sub_109d0` splits one
  `unsigned char` in two and the array index in
  `*(unsigned long *)(a1[0x31] + a0 * 8) = v11[v32];` comes to name the other
  half; `sort` -O2 `sub_ed80` goes from 33 declarations to 32 with an otherwise
  identical body. Seven of the eight are a declaration-count move of this kind.
  Splitting a merge is not a loss of information - the two halves were one
  variable only because §6 guessed they could be - but it does move names, which
  is why this is a judgment call behind an option rather than a fix.
* **A `(bool)` cast can appear** where the cast tail has to reconcile the new
  declaration with an op that wants an integer (two over the sixteen binaries).

The option is on by default. With the default flipped none of the 675 datatest
assertions moves and the stage corpus is PARITY OK; over the decbench type
sweep the flip moves functions onto a perfect `type_match` and none off it,
with no function scored worse (the measurement is in
`docs/features/boolbyte/record.json`, `default_on_flip`). What the default costs is
the name surface described in the last bullets but one: the functions whose
merge moves renumber their remaining `vN` locals, so a `--assert type vN` or
`--assert name vN` written against an older run can address a different
variable. `--option boolbyte off` restores the upstream fold exactly - the
candidate is never offered and the printer arm is not consulted - which is the
ablation to reach for when a `bool` declaration is in question.

`tests/stages/kuna-boolbyte.xml` pins the witness, the five refusals - a byte
that is also widened and added, a byte tested for its low bit, a byte stored
through a pointer, a stack byte set to 0 and then filled by a callee, and a byte
parameter copied into a slot a callee is handed the address of - and both
truncation renderings: the one whose first pass is the `SUB41` the printer emits
without the arm, and `truncflag`, whose second pass must print
`(bool)(uint1)(a0 & 0x201)` and never the bare `(bool)(a0 & 0x201)`.

**The char-pointer byte (`charbyte`).** x86 loads a byte with `movzx`
whether the program meant it signed or not, so `*p` lifts to a `LOAD` whose
one-byte output is read by an `INT_ZEXT`. `TypeOpIntZext::get_input_local`
votes `get_base(1, TYPE_UINT)` for that byte, and in the seed fold
`SUB_UINT_PLAIN` (16) outranks `SUB_INT_CHAR` (19), so the byte is seeded
`uint1` before any propagation. When a `char *` later reaches the `LOAD`'s
address, `propagate_from_pointer` offers `char` for the byte and the edge rule
refuses it, because `char` ranks below `uint1`; and when the byte is visited
first, it pushes `uint1 *` over a pointer that already carries `char *`, and
that push wins. Either way a string walk prints in the wrong vocabulary -
coreutils `fmt` -O2 `get_line` reads ``v1 = (unsigned char *)*dat_c100; v7 =
strchr("([\'`\"",(int)(char)*v1);``, and every gnulib `mbrtowc` wrapper takes
`unsigned char *a1` only to pass `(char *)a1` on.

When `charbyte` is `on` (shipped `on`),
`decompiler/crates/kuna-decomp/src/p5_types/kuna_charbyte.rs (note_edge)` watches
the `LOAD` edges while `run_infer_types` propagates and records the byte of
each one where the pointer carries `char *` and the byte holds `uint1` only
because of the zero-extension: an `INT_ZEXT` reads it and no other reader's
`get_input_local` votes `TYPE_UINT`. A mask, an unsigned comparison, a logical
shift, an unsigned division or an `unsigned char` call argument is the program
using the byte as a number, and such a byte is never recorded. If anything was
recorded, the pass starts over: the local types are rebuilt,
`decompiler/crates/kuna-decomp/src/p5_types/kuna_charbyte.rs (seed_char)` seeds
each recorded byte `char` - the fold it would have had without the
zero-extension's vote, unless the byte is type-locked or its storage is covered
by a type-locked symbol, whose type stands - and propagation runs again from the
new seeds by the unchanged rules. No edge is overridden, and that is what keeps the output sound.
An edge override (take `char` on the pointer edge although the lattice ranks it
lower) leaves every Varnode the byte had already typed `uint1` behind: a
constant compared with the byte keeps `uint1`, and `char v1; ... v1 == 0xe9` is
never true in C. Re-seeding lets `char` travel with the byte from the start, so
the constant prints `'\xe9'`, a `uint1` reaching the byte from anywhere else
still wins it, and the pointer keeps `char *` because the byte now pushes
`char *`. A fresh propagation can also tip a contest the rule has no stake in -
on bash -O2 `param_expand` a string pointer joined with an `int *` parameter
came out `int *` once the byte stopped voting `unsigned char *` - so
`decompiler/crates/kuna-decomp/src/p5_types/kuna_charbyte.rs (keep_or_restore)`
compares the two propagations Varnode by Varnode and keeps the second only if
every type is unchanged or is the same type with `uint1` read as `char`, through
any depth of pointers and arrays; otherwise the first propagation's types are
put back and the function prints exactly as upstream. The second propagation
runs only in a function where something was recorded; with the option off
nothing is recorded and the pass runs once, exactly as upstream.

Two kinds of byte are never retyped, whether recorded or only reached through
a pointer the recorded bytes retyped. The first is a byte that reaches a
`CALL`, `CALLIND` or `CALLOTHER` argument, a `RETURN`, or the `BRANCHIND` of a
switch, directly or through copies, joins and one-byte arithmetic
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_charbyte.rs (read_without_cast)`).
kuna shrinks a call argument to the byte when the `movzx` that widened it folds
away, and C passes a `char` argument through the default promotions with no cast
to show it, so `logit("%d",c)` would pass -128 for the byte 0x80 where the
binary passes 128; likewise the switch header prints the byte itself, and a
`char` switch variable never equals `case 0x80:`. The printed line is the same in
both arms; only the declaration moves, which is why the check is on the reader
and not on the text.
The second is a counter
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_charbyte.rs (is_counter)`): a
loaded byte whose own one-byte sum or difference is stored back through the
address it was loaded from (`*p = c + 1`), directly or through copies and joins.
The only `char *` such a byte meets is the default signed vote of that sum, and
taking it would turn a genuine `unsigned char *` into `char *` with `c + '\x01'`.
A digit stored into a different buffer (`*buf = d + '0'`) is character
arithmetic and is not a counter. Neither kind is recorded, and one found in the
second propagation - a sibling `a0[1]` read through the retyped pointer, a copy
or a join of a recorded byte - puts the first propagation's types back. So does
a byte that took `char` while the pointer it is loaded through did not end at
`char *`: such a byte prints as a cast of its own load (ssh -O2 printed
`(uint4)(uint1)(char)v2[1]`), which is the opposite of what the rule is for.
For the same reason the first propagation is kept when a pointer that took
`char *` copies into or out of one that stayed `unsigned char *` (through a
`COPY`, `MULTIEQUAL`, `INDIRECT`, `PTRADD`, `PTRSUB` or pointer arithmetic):
the two would print as separate variables joined by a cast, as a string
walker's loop pointer did (`v5 = (unsigned char *)&a0[1]`).
With `structsynth` on, a synthesized struct whose pointer field moves from
`unsigned char *` to `char *` can become identical to a struct already
synthesized and take its name; the `struct_N` numbers of every function
decompiled after it then shift by one, a renaming with no other effect.

The widened value is never claimed: the `INT_ZEXT` output keeps its own type,
and the cast tail prints the zero-extension of a `char` as the `(unsigned
char)` cast it is - `*v2 = (unsigned int)(unsigned char)*a1`, and a ctype
table index `__ctype_b_loc()[(unsigned char)c]`, the idiom the source wrote. A
byte read through an `unsigned char *` never meets a `char *` and stays
`uint1`. Over fmt, ls, sort and grep at -O0 and -O2 the option changes 21 of
3,248 functions: 39 byte and pointer declarations and 15 signatures move from
`unsigned char` to `char`, character constants compared with or stored into
those bytes print as literals (`v3 != '\t'`, `*v4 == '-'`), and no parameter is
added or removed. A constant added to such a byte takes `char` with it and prints
the way kuna already prints arithmetic on any `char` - `c + '\xd0'` for `c -
0x30` - which the 8 binaries never show and bash -O2 shows on 6 lines (its off
arm already has 14). Because the speculative merge of §6 joins only variables of
one type, three functions change a declaration count: two split a `char` byte
or pointer from an unrelated `unsigned char` value that had shared its
declaration, and one joins two `char *` locals. Every changed comparison was
checked by compiling both forms and evaluating them over all 256 byte values.
`tests/stages/kuna-charbyte.xml` pins the witness, the `unsigned char *` and
unsigned-compare controls, the `0xe9` comparison, and a pointer that is
`char *` only because `strlen` takes one.

**The Windows segment base (`pebnames`).** A Windows user-mode thread keeps its
Thread Environment Block at the base of `GS` on x86-64 and of `FS` on x86, and
x86 SLEIGH lowers a segment-prefixed operand to `GS_OFFSET + disp` /
`FS_OFFSET + disp` over a register input nothing in the function writes. No seed
types that register, so inference leaves it an integer and every read through it
is a magic offset — the anti-debug probe of the PEB's `BeingDebugged` byte prints
`*(char *)(*(long long *)(v1 + 0x60) + 2)`, and on x86 the base degrades into an
integer array whose elements are the TEB's fields. The fix is a type lock, placed
where every other lock comes from: `decompiler/crates/kuna-decomp/src/p5_types/kuna_pebnames.rs
(ActionPebNames)` runs once per function at the head of the universal schedule,
before heritage, and when the raw p-code reads the segment-base register and never
stores through it, it maps a type-locked, name-locked local Symbol `TEB *teb` over
the register's input storage (use point one before the entry, so only the input
version is covered).
Heritage then creates the input Varnode carrying both locks, and ordinary
pointer-arithmetic recovery and field rendering do the rest:
`teb->ProcessEnvironmentBlock->BeingDebugged`, `teb->Self->ProcessEnvironmentBlock->NtGlobalFlag`,
`teb->ExceptionList`. The structures come from
`decompiler/crates/kuna-decomp/src/p5_types/kuna_pebnames.rs (teb_pointer_type)`:
a `PEB` and a `TEB` (with the `NT_TIB` header and the `CLIENT_ID` pair flattened
in). A field is named only when its offset, name and size agree in every
PDB-derived layout the Vergilius Project publishes for the architecture — x64
`_TEB`/`_PEB` from XP SP2 through Windows 11 25H2, and x86 `_TEB`/`_PEB` from XP
SP3 through Windows 10 22H2 plus every x64 kernel's WOW64 `_TEB32`/`_PEB32` — so
a name that changed between releases (`CrossProcessFlags` was
`EnvironmentUpdateCount` on XP, `ApiSetMap` was `FreeList`/`SparePebPtr0` before
Windows 7, the x86 `BitField` was `SpareBool` on XP) is left a hole, and a read in
a hole prints the offset-named `field_0x<off>`. The structures have grown with
nearly every release, so each is built as a variable-length type at the largest
published size (TEB 0x1878 and PEB 0x7d0 on x64, 0x1038 and 0x488 on x86).
Variable length is what keeps a phantom neighbour's name out:
`decompiler/crates/kuna-decomp/src/substrate/addtreestate.rs (AddTreeState::calc_subtype)`
takes a variable-length base as size 0, so a constant offset past the end of the
modelled fields (`gs:[0x18d8]`, which a fixed-size TEB would wrap into the next
TEB's `ProcessEnvironmentBlock`) — or a negative one — stays an integer addition
on the cast base rather than an array index. A pointer
whose target is not modelled (`StackBase`, `ProcessHeap`, `Ldr`, …) is typed
`undefined<ptrsize>` rather than `void *`, so the field names a value without
pushing a pointer type into the variables it merges with; only `Self` and
`ProcessEnvironmentBlock` are typed pointers, because they are what the chain
follows. Completing a structure mints a new `Rc`, so a field cannot point at the
structure that holds it: `TEB.Self` points at an identical `_TEB` (the Windows
structure tag) whose own `Self` is opaque, which resolves one hop through `Self`
and leaves a second hop an untyped value.

**A write through the base declines.** A store through a typed base gives the
stored value the field's type, and on x86 nearly every such store is an exception
frame linking its registration record into `ExceptionList`. That record's stack
layout is recovered by the local-variable restructure from how the untyped base is
used: the slot receiving `fs:[0]` takes the base's inferred element type, and the
open range behind the stored record address pulls the handler and state slots in
with it, which is how MSVC's `{Next, handler, state}` record becomes one `int4 [3]`.
With the field opaque that record split into three unrelated scalars; modelling
`_EXCEPTION_REGISTRATION_RECORD` instead put the record over the wrong slots and
spread a record-pointer type onto whatever kuna's stack analysis believed was
stored (a /GS cookie, a handler constant, a call result). So a function that
stores through the base is left as upstream renders it. Raw p-code is not yet SSA,
so `segment_use` in the same file finds such a store by storage within each
instruction that reads the register: a segment override always lowers to
`tmp = SEG_OFFSET + addr` feeding that instruction's `LOAD` or `STORE`, and any
non-`LOAD` op consuming a derived address derives its output too.

The gate is the resolved `peb_names` flag on the ArchSeam. Every mode requires a
Windows compiler spec (`windows`/`clangwindows`), and the register is chosen by the
code space's address size (`GS_OFFSET` on x86-64, `FS_OFFSET` on x86). The register
choice is why the x86-64 ELF canary at `fs:0x28` and the x86 one at `gs:0x14` never
reach the pass, and why an `fs:` read in 64-bit code or a `gs:` read in 32-bit code
stays untyped; the compiler-spec requirement is what keeps a non-Windows image that
does read the GS base (x86-64) or FS base (x86) untyped even under `on`. The segment base is a
TEB only in user mode — a driver keeps its KPCR there and firmware nothing — so
the shipped default `auto`
additionally requires the loader's image fact `image_windows_user`, written at
`load file` from the PE optional header (`Subsystem` 2 or 3) by
`decompiler/crates/kuna-analysis/src/loader/format/pe.rs (is_windows_user_mode_image)`;
the XML bootstrap never writes it, so `auto` is inert on the datatest corpus. `on`
trusts the compiler spec alone, for shellcode or a stage bytechunk. A Symbol
already mapped over the register (a user `type varnode`) wins, a `TEB`/`_TEB`/`PEB`
type that is not this exact variable-length layout already in the program makes
the pass decline, and when the gate is off the pass takes back the non-isolated
Symbol it mapped on an earlier decompile of the same function. Because that Symbol
is type-locked it also survives a second decompile under the gate, and the pass
recognises it there instead of mapping another over the same storage, which would
leave an anonymous `TEB *v2` carrying every field read.

Three limits are known. A variable that holds `teb->Self` or
`teb->ProcessEnvironmentBlock` on one path and an unrelated value on another takes
the pointer type, so the unrelated value gains a cast (`(_TEB *)` on a call result in
one obfuscated binary), and a parameter compared or merged with such a value can
take it too. The store check sees only the instructions that read the segment
register, so a store through a pointer loaded from the TEB
(`mov eax,fs:[0x18]; mov [eax],esp`) is typed as `teb->Self->ExceptionList = ...`.
And `auto` needs the loader fact, which only the object loader writes, so it never
fires in the Ghidra front-end; `on` does. Exercised by
`tests/stages/kuna-pebnames.xml`, `tests/stages/kuna-pebnames-x86.xml` (both
with near misses that must not gain a name, and x86 SEH and MSVC C++ EH frames that
must render exactly as with the option off) and
`decompiler/crates/kuna-console/tests/verify_pebnames.rs`.

**The casting boundary.** Inference annotates; it never converts. Where the
final Varnode type disagrees with what an op requires, nothing in phase 5
reconciles it — the disagreement survives to
`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs
(ActionSetCasts)` in the one-shot tail, which renders an explicit cast
(chapter 09). So the symptom of a lost propagation is a spurious `(int *)`
cast in the output, never wrong data-flow.

**(kuna) The type an indirect call states (`calltargettype`).** Inference
types the target of a `CALLIND` `code *`: `TypeOpCallind`'s slot-0 local type
is a pointer to the prototype-less `code`, and a call that never reached a
declared function-pointer type keeps it. C has no spelling for that type. The
C back-end prints it `void *` under `ctypes` (chapter 09), so every call through
it reads as a call of a `void *` -- `(**(void **)&tbl[i])()`,
`void *v1; ... (*v1)(a1,7)` -- which no compiler accepts. The call itself
states the signature its target must have, and when `calltargettype` is on,
`decompiler/crates/kuna-decomp/src/p5_types/kuna_calltargettype.rs
(ActionCallTargetType)` gives the target that type once every variable has its
final one: it runs once, in the one-shot tail, after `ActionNameVars` and
directly before `ActionSetCasts`, and never feeds the inference lattice or
`ActionDeindirect`'s forced prototypes. For each indirect call whose prototype
is neither variadic nor locked, or was stated at the call itself (`override
prototype`, the `callproto` assertion, which types the call but not the value
it goes through), it builds `R (*)(A1,..,An)` with
`TypeFactory::getTypeCode(PrototypePieces)`: `R` is the high type of the call's
output, or `void` when it has none, and each `Ai` the high type of the argument
in that slot as it is read there -- except an argument printed inline as an
address computed from a base (`&v4`, `&a1[2]`, a `PTRSUB` or `PTRADD`), whose C
type is the base's rather than its own, which takes `void *`. A call any of
whose types has no C spelling (a partial or union-resolving type, an array, a
`TYPE_SPACEBASE`, a scalar of a width C has no type for) is skipped. A call
whose prototype was stated at the call takes `R` and the `Ai` from that
declaration instead (a variadic one its fixed parameters and `...`, the
arguments past them passed as printed), and the storage its declared
parameters were given stands in for the argument storage such a call never
recovers.

The type must also be one a C compiler would pass the same way. Laid out under
the default model, each parameter of the built prototype has to fall inside the
storage the call recorded for that argument (`FuncCallSpecs::final_input_storage`)
and its result inside the call's output varnode; otherwise the call is skipped.
A call that carries a `__thiscall` model (an x86-32 Windows virtual call,
chapter 04) is laid out under that model instead, whose first parameter is ECX:
under the default one its `this` would land on the stack, and every virtual
call would print through an uncallable `void *`.
That is what keeps the register class: recovery can hold a `float` it only
moved as an `unsigned int` in `xmm0` or `s0`, or a `double`'s bits in `rdi`, and
a type built from those would pass the value in `edi`/`r0` or `xmm0` and read
the result from `eax`, so the C compiles and computes something else. A record
returned through memory fails the same test. So does a call after which a value
it overwrites is still read -- an indirect-creation `INDIRECT` of the call whose
output has readers, a result left in `xmm0` that the call's recovered output
does not hold. What receives the type then depends on the target:

- A target of any other type -- an integer word loaded from a record, a
  pointer to data -- is already cast at the call, to `code *`. The call's type
  is recorded per op on the `Funcdata`, and `TypeOpCallind`'s slot-0 input type
  returns it, so `ActionSetCasts` casts to `int (*)(unsigned int)` where it cast
  to `void *`. The number of casts does not change.
- A target whose type is `code *` or `void *` takes the call's type itself when
  every indirect call made through it states the same type -- calls that
  disagree on arity or on any type leave it alone rather than pick one -- and
  nothing it meets fixes another type. It must not be a variable whose address
  is taken, type-locked, returned, dereferenced or used in pointer arithmetic;
  nothing may write a non-zero constant into it, nor may it be compared with
  one; and no argument slot, store target, copy or call result it meets may
  carry a different function-pointer type. An address formed from constants
  that it receives or is compared with is a function's address, and prints as
  the function, so C requires the function's own prototype to match: it is
  accepted only when the function has a declared prototype (DWARF, a library
  table, a `--assert`, read with `ArchContext::callee_proto_pieces`) that is
  exactly the call's type (`declares_call_type`). That is dash's
  `int (*evalfn)(union node *, int)`, which holds `evalcommand`,
  `evalsubshell` and the other evaluators and is now declared with that type.
  An argument slot declared as a pointer to code, or a library callback slot
  (`qsort`'s comparator, `signal`'s handler, the table `kuna_callbacktype`
  keeps), counts as a different type: its header type is its own. Two such
  values copied into each other with different types both keep theirs.
- In C output (`ArchContext::call_target_c`) the target may also be a
  parameter or a global. A parameter is one of the function's recovered
  inputs, not a declared prototype's, and its prototype slot takes the type as
  well (`param_slot`), so the declaration names it:
  `int viaparam(int (*a0)(unsigned int,unsigned long),unsigned int a1)`, and the
  `.h` prototype of the project export with it. A global takes the type in this
  function; it is read at that type and its call needs no cast
  (`(*dat_17d60)()` for a PLT stub's GOT slot, unchanged text). The Rust
  speller spells every pointer to code `*const ()`, so neither is retyped there
  and the Rust output is unchanged.
- When it takes the type, so do the implied values it is loaded through, one
  pointer level per `LOAD`, back over `COPY`, `PTRADD` and a zero `PTRSUB`
  while each has the type that pointed at the old one. The casts
  `ActionSetCasts` already prints on that path then name the function pointer:
  `(**(void (**)(void))&tbl[i])()`,
  `(*((void (**)(unsigned long,long))a0)[9])(...)`.
- A target read from a record field prints as the member access `o->fn`, whose
  C type is the field's whatever the value read is typed, so it is not retyped:
  each call is cast to its own type at the call,
  `(*(void (*)(void))a0->field_0x10)();`
  (`decompiler/crates/kuna-decomp/src/p5_types/kuna_calltargettype.rs
  (bare_call)`), and one function's calls never declare the field. A record
  `structsynth` minted is one type, shared by every function that took a
  pointer to it, and nothing proves one type for its called field: a call
  through a copy of the field's value (`v = o->f; v(x)`) types the local, not
  the field, so it states nothing about the field; a function that failed to
  decompile states none of its calls; and a record that stands for a library's
  type can be called through by code outside the binary. So a function printed
  alone -- its `structdefs` preamble and the JSON `types` array -- prints the
  record as the factory holds it, `void *field_0x10;`. The field of a declared
  record keeps the type the declaration gives it, and its calls are cast the
  same way.
- A buffered whole-program run (`decompile-project`, `decompile-all`,
  `decompile-graph`) holds every call it prints, so it can compare them
  (`decompiler/crates/kuna-console/src/kuna_calledfields.rs`). Each call
  through a synthesized record's field is listed on the `Funcdata`
  (`note_field_calls`), one whose type could not be built too, and the printer
  records where each one's cast begins and the field declared with the cast's
  type (`kuna_pointerargs::FieldSite`), once for each place a call printed at
  two returns appears. The records reach the final batch with the
  pointer arguments', through a `--jobs` worker's result frame and its structure
  renaming. Where every call through a field, by the record's name and the
  field's, states one declaration and its cast is where the render recorded it,
  `reconcile` takes the casts out and every definition of the record declares
  the field `void (*field_0x10)(void);`: the project header, and, with
  `structdefs on`, each function's preamble and its JSON `types`. The call reads
  `(*a0->field_0x10)();` and has the
  type its cast gave it. No line is added or removed, and the token map follows
  (`decompiler/crates/kuna-console/src/inspect.rs
  (FuncDetail::follow_called_fields)`). Otherwise the field stays `void *` and
  every call keeps its cast. So it does when the type names an enum or a typedef, which the
  header can define after the record (`declarable_in_record`). What is compared
  is the calls the run prints: a selection's are its own functions', and the
  three cases above stay unseen, so the declaration says how the printed C calls
  the field, not what the record's author declared. `decompile-project --stream`
  writes each body before the last call is known, so it keeps the casts.
  A declared type can name a record that a function printing the definition does
  not itself use: libpng's `png_read_row` prints
  `void (*field_0x110)(struct_29 *,struct_30 *,void *);` and no `struct_30`. The
  preamble of the function whose call states the type defines it, as a declared
  record's function-pointer member leaves its parameters' records to the
  functions that use them (11 of 2,579 functions that name a synthesized
  record, over the ten binaries below).

  Before, the preamble declared the fields the function's own calls agreed on
  and the header the fields its functions' calls agreed on, with every call
  printed bare, so one record printed two ways in one process: libtiff's
  `TIFFFlushData` declared its record's field 0x388 `unsigned long (*)(void)`
  and `TIFFFlush`, which calls it through no field, `void *`. Over one
  server's per-function units of the real-corpus images, 55 of 1,206 records
  printed two definitions, in 206 of 5,120 units. The JSON `types` array
  printed `void *` beside a preamble that declared the field, and a
  whole-program header whose functions disagreed kept `void *` while their
  bodies called the field bare: a call of a `void *`, which no C compiler
  accepts.

A constant target has no variable to declare, so its call is recorded alone and
takes the cast below: `(*(int (*)(unsigned long))0x1230)(5)` for `call rax` with
`rax` = 0x1230. The constant is printed as before, a Thumb mode bit included
(`0x1231`). Where the image has a function at the address, `ActionDeindirect`
(chapter 04) has made the call direct and there is nothing to cast.
The type is withheld where an argument may be missing (`kuna_forwardedargs.rs`):
for a call with no recovered argument, and for one whose next free argument
register can still hold a value. That is either what the function's own caller put
there or what the function computed. `f(a, b)` that returns `((T)0x1230)(a + 1)` leaves
`b` in `rsi`, and no instruction says whether the target takes it. In `x - x % n` with
`x = m + n`, recovery drops the `n` it passes to `__umodsi3`, since the sum reads it
too. A copy counts whatever it copies, unless the call instruction makes it: a part of
a function that is decompiled on its own passes on registers it never set.
A tail jump leaves the function's own stack arguments for its target as well, so its
type is withheld where one of them may be passed on and was not recovered. A prototype
stated at the call settles every case, a declaration of the function
without a parameter in that register the one of the caller's value.
Calls through a variable are typed
without this check.

In C output, a target that keeps a pointer C cannot call -- its calls disagree,
it meets a different function-pointer type, it is also used as data, or it is
read from a field whose declaration says `void *` or `code *` -- is cast to its
call's type at each call. Every such call records its type per op, and
`decompiler/crates/kuna-decomp/src/p5_types/kuna_calltargettype.rs
(uncallable_target_cast)`, consulted by the default arm of `get_input_cast`
(chapter 09) when `cast_standard` asks for nothing, returns it for a slot-0
target that is still a pointer to `void` or to prototype-less `code`:
`(*(int (*)(unsigned int,unsigned long))v2)(a1,1)` for a local that also
receives a function without a declared prototype, one cast per call for a
local called with two arities. The cast changes no value: the call already
passes every parameter in the storage the type lays it out in. A call whose
type could not be built (a float held as an integer, an argument printed as a
member of the union it points at) stays a call of a `void *`.

A prototype stated at the call casts a target that is already a function pointer
of another type, too: with a slot declared `void (*hook)(void)` and `callproto
0x1009 int invoke(int)`, that call reads `(*(int (*)(int))hook)(0x11)`, while the
slot and its other calls keep their type (`stated_target_cast`, asked first for
slot 0 of a CALLIND). A target of the stated type takes no cast, and neither
does a call whose argument count or storage the statement does not match
(`tests/stages/kuna-callprotocast.xml`).

The types a call states name records the way the variables passed to it do,
and a record that points back at itself (`struct variable`, whose
`assign_func` takes a `struct variable *`) is held twice by the factory: the
declaration its own members point at and the completed definition. C spells
both alike, so with the option on in C output the C cast strategy treats the
two as one type (`CastStrategyC::with_record_identity`, `same_record`) and
prints no cast between them -- which also drops the casts of that kind the
output already had (`list = (word_list *)words->next;` becomes
`list = words->next;`).

DWARF states the type outright. The DWARF mapper, which runs at `load file`
before any option is applied, maps a pointer to a prototyped
`DW_TAG_subroutine_type` to a pointer to a function of that prototype when the
option is on (chapter 01): diffutils' `hash_table.hasher` is
`unsigned long (*hasher)(void *,unsigned long)` and its call compiles, and
`ActionDeindirect` gives the call the declared prototype, so
`(*table->comparator)(entry)` passes both of its arguments.

The option takes effect only with
`ctypes` on (`ArchContext::call_target_type` is set from both): without C's own
spelling the target prints the upstream `code *`, which the option leaves
alone. It is on by default, so wherever `ctypes` is on (`auto` at every size,
`aggressive`, `fast`) the call's type prints, and an explicit `--mode reliable`,
which leaves `ctypes` off, prints `code *`. The Ghidra front-end sets it off after applying
the `aggressive` preset (`decompiler/crates/kuna-ghidra/src/process.rs
(apply_ghidra_mode_defaults)`): Java's
`PcodeDataTypeManager` reads an anonymous code type back as `undefined1`, so a
retyped local would reach the program database as `undefined1 *`. Over the
decompile-project export of 26 binaries (x86-64 decbench binaries at -O0, -O2
and -O2-noinline, and ARM Cortex-M firmware), compared with the option off on
the same build, the `called object is not a function` errors fall from 1,634 to
762 under gcc 11 and gcc 15 (gnu17 and gnu23) and from 1,902 to 1,025 under
clang 14, and the number of casts does not change (77,147). Keyed by statement,
no statement gains an error; under gcc 15, 15 statements whose call no longer
fails report the pre-existing assignment type error gcc 15 stopped at the call
before. Those figures predate the parameters, globals, record fields, DWARF
types and casts at the call above. With them, on the -O2 decbench gzip, dash,
diff and bash under `decompile-project --mode aggressive` and gcc 11, compared
with the build before them, the `called object is not a function` errors fall
from 63 to 0, and the casts of `decompile-all`, counted while a call through a
synthesized record's field still printed bare, from 17,288 to 16,687 (38 added,
636 removed, most by the record identity; casts on a call's target 28 to 44).
Where the calls through such a field disagree they are cast now. Over ten
Ubuntu 24.04 amd64 binaries (libz, libpng16, libtiff, libexpat, libssl, libcurl,
libjq, sort, grep, diff) `decompile-all` prints 260 calls through a synthesized
record's field: 247 were bare, 73 of those though another call states another
type, and 174 are now, each with the type its field is declared with. Compiled
one by one under their `structdefs` preambles, the 2,579 functions that name such
a record give 7 `called object is not a function` errors where they gave 82, none
of the 7 at a call through a field.
One statement gains an error: in bash's `rl_bind_key` a register variable that
also holds a keymap entry's function is now typed as that function pointer and
indexed. The cost is gcc's incompatible-pointer-type warnings, 247 to 312: a
function whose recovered prototype differs from the DWARF type of the slot it
is passed to was passed to a `void *` before, and gcc 14 and later reject that
by default. Exercised by `tests/stages/kuna-calltargettype.xml` (gcc -O1 and clang
-O2 builds of a table dispatch, a local holding a table entry, a record's
callback, a local called with two arities, a local that receives a function's
address, a local handed to `qsort`, a float held in `xmm0` as an integer, and a
`ctypes off` pass), by `kuna-calltargetstorage.xml` (a parameter, a global,
a synthesized record's field cast at its call, the local another field is
read into typed with its call's `int` result, a declared `code *` field cast
at its call, and a Rust pass), and by `kuna-calltargettype-a64.xml` and
`kuna-calltargettype-armhf.xml` (a float call typed `float (*)(float)` in `s0`,
an integer call, and a float held in `s0` as an integer, on AArch64 and ARMv7
hard-float), and by `kuna-calltargetconstant.xml` (constant targets, with a
result in two registers and a float held as an integer left alone).

**Constant pointers.** The other typerecovery action in `mainloop`,
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionConstantPtr)`, turns bare constants into symbol references. Decision
rule for the simple case: a constant with a single reader, already typed as a
pointer (or used where only a pointer makes sense), whose value resolves to a
mapped global symbol, is rewritten to reference that symbol via the space's
spacebase (`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs
(spacebase_constant)`) — and the symbol's type then seeds the next inference
pass. The machinery around it is all about *not* firing: the action is gated
on type recovery having started and capped at 4 passes per function; the space
is chosen by `select_infer_space` (an explicit pointer type's space attribute
wins; otherwise the architecture's inferable spaces, tie-broken by scanning
forward for a LOAD/STORE that names the space); usage arms (call arguments,
comparisons, PIECE, COPY, plain INT_ADD) are additionally gated by the P0
`inferconstptr` option; the value must lie inside the space's pointer bounds;
and a constant whose bit pattern has fewer than 3 bit-transitions is rejected
as a probable flag/mask (`p9_emit/coreaction_render.rs (is_pointer)` — the ActionConstantPtr file), because turning `0x100000`
into a pointer corrupts every function that uses it as a bit. On acceptance
the symbol lookup requires an exact hit unless the target is a character
array (string constants may point mid-string).

A declared type outranks the `inferconstptr` gate in two of those arms. A
constant COPYed straight into the RETURN of a function whose output is locked,
and a constant passed in a parameter slot of a call whose callee's inputs are
locked, are judged by the declared type of that slot
(`p9_emit/coreaction_render.rs (declared_slot_infers)`, called from
`check_copy` and `check_call_input`). A declared pointer is tried even with
`inferconstptr` off. So is an undefined type: it does not rule a pointer out,
and upstream tries it too. That shows in kuna's synthesized system-call
prototypes, whose parameters are undefined: an i386 `int 0x80` write prints
`sys_write(1,"hello syscall\n",0xe)` even with `inferconstptr` off. A
scalar that cannot hold a data pointer rules the constant out: a float, a bool,
an enum (recognized by its enum flag, since an enum's metatype is the integer
one), or an integer narrower than a pointer. Anything else defers to
`inferconstptr` as an undeclared slot does: an integer at least as wide as a
pointer, so `long laddr(void) { return (long)&table; }` keeps printing
`(long)table`, and a structure or union passed by value, whose bytes may be a
pointer member. Upstream refuses every non-pointer type here; kuna keeps those
two because what the source wrote there is an address. The cost is on 16-bit
targets, where `int` is pointer-wide: an MSP430 function declared to return
`int` that returns 0x128 still prints `return (short)&FCTL1;`, as before. The
rule matters most on targets whose cspec offers a narrow non-RAM space for
inference: RISC-V lists the 2-byte `csreg` space, so
`short f(int k) { return k > 0 ? 1000 : -1000; }` printed
`return (short)&pmpaddr56;` (CSR `0x3e8`) once its return type was declared.
It also keeps the bits of a `double` slot from printing as `(double)table`, and
an MSP430 enum return of 296 from printing as `(State)&FCTL1` instead of `BUSY`.

An explicit global data declaration is authoritative at an exact address in
its address space. Both `--assert 'data …'` surfaces — the in-process assertion
plane and its console lowering — route through
`decompiler/crates/kuna-decomp/src/p0_knowledge/database.rs
(upsert_data_mapped)`. If analysis already planted non-function data there,
the declaration retypes, resizes, and renames that mapping in place before
setting its type/name locks; it does not add a second overlapping symbol.
This ordering matters to phase 5 because ordinary container lookup selects the
smallest covering symbol. For example, operand-reference analysis can read the
low byte and high-byte NUL of a short UTF-16 literal as `char[2]`; a later
`wchar_t[3]` assertion must replace that object so constant-pointer recovery
and COPY propagation see the declared two-byte character type. Neighboring
data mappings and function symbols are never replaced, and no global string
length or encoding heuristic is changed.

The declaration also owns every other byte of its span. An inferred string --
a character array whose type is locked but whose synthetic `s_<addr>` name is
not, mapped at one address -- that shares any byte with the declared range is
removed, whether it starts inside the range or straddles either end. Otherwise
the narrower string wins the container lookup for an interior read (a `float
values[3]` table whose middle bytes happen to spell text read back as
`s_2002[2]`), and the header refuses both overlapping objects, leaving each
name undeclared. Name-locked data, earlier explicit declarations, and symbols
mapped at more than one address are kept. A constant pointing into the middle
of a declared aggregate then follows the ordinary exact-hit rule above: it is
recovered as a pointer into the declaration when its sink is typed as a
pointer, and otherwise prints as the bare address, the same as for an
aggregate the DWARF tier declared.

Three (kuna) escapes hook exactly here; the first two are always on:

- **(kuna GH-6930)** The function-entry escape: the
  bit-transitions rejection is skipped when the constant resolves *exactly* to
  a known function entry
  (`decompiler/crates/kuna-decomp/src/p5_types/kuna_inferfuncentry.rs
  (kuna_is_function_entry)`, wired in `coreaction_render.rs
  (kuna_const_is_function_entry)`) — a function placed at a power-of-two image
  base is a single-bit value, but it is still a function. Ordinary data
  constants never match, so flag semantics are preserved.

  The rejection this skips is the only guard that keeps integer flags, masks
  and round sizes out of the symbol table, so the skip is allowed only where
  the constant is being used as an address. Round buffer sizes collide with
  function entries often enough in a position-independent executable, where
  `.init` sits at a low round offset, that this is not hypothetical: coreutils
  `tail` at `-O0` computes `MIN (n_remaining, BUFSIZ)`, `BUFSIZ` is `0x2000`
  and `0x2000` is that image's `_DT_INIT`, so the bound printed as
  `if (_DT_INIT < v9)`, the other arm of the select as `v1 = _DT_INIT`, and the
  `uintmax_t` byte counter they bounded became `void *` — in `dump_remainder`,
  and through [`protoorder`](../options.md) into its caller's stack variable.

  `decompiler/crates/kuna-decomp/src/p5_types/kuna_inferfuncentry.rs
  (entry_escape_applies)` decides this, on two readings of the same value. The
  reader itself must not be arithmetic: an ordering comparison, a multiply, a
  divide, a remainder or a shift reads its constant as a number
  (`kuna_inferfuncentry.rs (reads_as_integer)`), and C has none of them between
  a function pointer and anything else. A comparison also pins the value one
  below its literal (`kuna_inferfuncentry.rs (orders_its_constant)`), because the
  strict/non-strict rewrite moves the bound by one on the way here: the same
  `MIN (n, BUFSIZ)` arrives as `INT_LESS(0x2000, n)` in `tail` and as
  `INT_LESS(0x2001, n)` in `head`. The reader alone does not settle it,
  because the assignment arm of a `MIN` is a plain COPY and so is every entry of
  a function-pointer table — coreutils `od` at `-O2` selects between `sub_3f20`,
  `sub_3ff0`, `sub_40a0` and `sub_4150` that way, and `0x3ff0` is the one of the
  four with fewer than three bit transitions. What separates them is the rest of
  the function: the escape is also declined for a value the function reads as a
  number *anywhere*, which `ActionConstantPtr::apply` collects once per pass from
  the constant snapshot it already takes
  (`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs`).

  In a position-independent x86-64 ELF the instruction settles it, for this
  escape and for every other constant: a number the instruction spells in a 32-bit
  immediate or displacement does not move with the image, so it is a number even
  where a function starts at that value (libtiff passes the tag `0x10000`, where
  `TIFFReadDirEntryDataAndRealloc` starts, and a page size of `0x1000` is where GNU
  ld often puts `_init`). A RIP-relative operand spells the distance to its address
  and never the address, and SLEIGH folds `lea rsi,[rip+d]` into the same constant,
  so `decompiler/crates/kuna-decomp/src/p2_lift/kuna_x86gotslot.rs
  (mark_plain_immediate)` reads the instruction as flow lifts it, takes the
  immediate and the displacement from where its encoding puts them (`fields32`; a
  four-byte window across two fields can spell the address the `lea` forms), and
  sets the per-varnode literal marker of chapter 01, which `ActionConstantPtr` and the
  printer honour and a copy of the constant keeps. It marks nothing when the
  image's load-time fixups are not all known, when one lies in the instruction,
  or in an i386 image, whose text relocations can fill the same field. A value
  computed from several constants loses the marker and is judged as before.
- **(kuna `blobs`)** The embedded-file escape: a constant equal to the first
  address of an embedded image or archive (chapter 01, `blobs`) skips both the
  pointer-lower-bound rejection and the bit-transitions rejection
  (`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
  (is_pointer)`). A shared object linked at base zero keeps its read-only data
  in the first page, below the bound every x86 processor spec sets, so the
  function returning a PNG at `0x2d0` printed `return 0x2d0;` whether or not a
  symbol named the array; and `0x3c0` is a single run of set bits. The address
  set is exact starts only, shared from `Architecture::blob_entries`, and the
  skip is declined on the same two readings as the function-entry escape
  (`kuna_inferfuncentry.rs (entry_escape_applies)`): the reader is not
  arithmetic, and the function reads that value as a number nowhere else.
  The escape cannot tell the address from an equal number: a function that
  never touches the file but returns, stores, passes or compares that value
  (`return 0x370;` beside a PNG at `0x370`) prints the file's name too, and
  the return or parameter type becomes `unsigned char *`. Only a file starting
  in the first page or at a mask-like address is exposed, which in practice
  means the small shared objects whose read-only data `ld.lld` places first.
  Empty, so inert, under `blobs off`.
- **(kuna GH-8471)** Thumb function-pointer preservation: a Thumb function pointer
  is `fn|1`; constant-pointer recovery produces `PTRSUB(fn) + 1`, and the
  simplification rule that normally deletes out-of-bounds PTRSUBs would
  collapse it back to a hex literal. The guard
  `decompiler/crates/kuna-decomp/src/p5_types/kuna_thumbfuncptr.rs
  (kuna_preserve_thumb_funcptr)` — consulted by
  `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_6.rs
  (RulePtrsubUndo)` — keeps the PTRSUB when the base resolves through the
  spacebase to a `TYPE_CODE` symbol and the leftover offset fits inside the
  architecture's `funcptr_align` mode bits. Inert on architectures with no
  alignment encoding (`funcptr_align == 0`).

**(kuna) Struct synthesis from access offsets (`structsynth`).** A stripped
binary keeps no record of the aggregate a pointer points at, so the lattice above
gives a dereferenced parameter a pointee it can prove and stops there:
`unsigned long *`, and every field read rendered as `*(unsigned int *)&a0[1]`.
[`structsynth`](../options.md) (`off|param|locals|nest|all`, default `locals`) invents the missing
layout from the accesses themselves.

`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth.rs
(ActionStructSynth)` runs inside `mainloop` immediately after `ActionInferTypes`
in the `typerecovery` group, so the pointer-arithmetic pools below rewrite the
accesses on the same iteration. It fires **once** per function, and only once
propagation has reached its fixpoint: `ActionInferTypes::apply` returns 0
unconditionally — a type change is deliberately not a data-flow change — so
nothing else in the schedule can observe that the lattice has stopped moving,
and an action placed after it would otherwise read the first of up to seven
passes. `run_infer_types` returning "no change" therefore records a plateau flag
on the `Funcdata` (`funcdata.rs (kuna_infertypes_settled)`), and a function whose
lattice never settled (the 7-pass ceiling) declines.

The evidence is one read-only walk of the live `LOAD`/`STORE` ops. Each address
operand is peeled through `COPY`, `CAST` and constant `INT_ADD`/`PTRADD`/`PTRSUB`
to a `(base, byte offset)` pair; the access width and the loaded or stored
value's type are recorded per offset. The constants count addresses, so the
offset is their sum times the word size of the space the op accesses
(`kuna_structsynth.rs (access_unit)`): two stores two addresses apart in a space
of 16-bit words have members four bytes apart. The pointer to the record gets
that word size, and a base accessed through spaces of different word sizes
declines. The same conversion applies to indexed strides: four 16-bit words
are one step through an array of eight-byte values. Padding counts target
characters rather than assuming one byte per `char`. Phis are **not** peeled. Chasing a
loop-carried `MULTIEQUAL` to its root reports offsets `{0, 1}` for
`while (*p) p = &p[1]`, which would synthesize a two-field structure over a
string, so a base that reaches a phi at all declines — an induction variable is
an array walk, a different hypothesis.

Under `locals`, a handle loaded through an unlocked pointer parameter can
supply a local record view. For `p = *arg`, `p + k` alone cannot distinguish a
pointer from an index. The `ptrfromuse` walk must establish that `p` is a
memory base, and one of its fields must itself be loaded and dereferenced.
The view belongs to that load, not every value ever read from `arg`.
A return, tied storage or a merge with another value disqualifies the handle.

For a parameter or call result the base must already carry
`TYPE_PTR`, which is why a parameter the lattice still believes is an integer —
`fmt`'s `get_line`, whose first parameter is the real `FILE *` — is left for a
named-type pass. A pointee that is a *named* composite (DWARF, a parsed
declaration, a libc shell, an earlier synthesized structure) wins outright, as
does a type-locked base. The remaining declines are: a non-constant offset term
(that is an array, TRex §3.3.3), the base used as an integer, fewer than two
distinct offsets, no access at offset 0, an offset that is negative or at least
`0x8000`, a uniform-stride run of one width (a `memset`/`memcpy` walk rather
than a layout, Howard §4.5), and a stack- or spacebase-rooted base — the frame
is `varmap.rs`'s to lay out and is never wrapped. The array signal does not need
a dereference: `p + n` for a non-constant `n`, even where only a callee
dereferences the result, is an index, which is what `ls`'s `mpsort` computes when
it passes `&base[n]` to its recursive callee while reading `base[0]` and
`base[1]` itself. The uniform-run rule tolerates a gap below pointer width — a
function that writes ten of a buffer's twelve bytes is ordinary, and demanding
exact contiguity made any such buffer a structure — but not at pointer width,
where a record with an untouched member between two observed ones is the common
case (`gnulib`'s `struct hash_table` is ten pointer-sized members whose readers
touch different subsets of them). Two offsets are elements only below pointer
width, or where each fills one address: a word-addressed pair is no more a
record than two adjacent `char`s are. The rule takes `int fd[2]` only in its plain form; an optimized
one that also saves and restores the pair as a single 8-byte word has mixed
widths, and it is the layout prune below that declines it, by leaving a single
field where two elements sat inside the wide access. A buffer whose *last*
element is written wider than the rest escapes both rules and is the pass's known
false-positive shape: `ls`'s `strmode` fills a `char[12]` with ten one-byte
stores and one two-byte store, so the widths are not uniform and the wide store
is past the narrow ones rather than over them.

**A lone field (`calleevote fields`).** "Fewer than two distinct offsets" and
"no access at offset 0" have one exception, and it is decided outside the
function. A pointer parameter read at exactly one constant offset other than
zero, with an access of four bytes or more, is a one-field record when the
function's callers are all known direct calls, unless something outside the
function's own reading gave the parameter its pointee (`pointee_is_given`).
A declared prototype it is handed to always did: `int mkpipe (int *p)` hands
`p` to `pipe (int *)` and reads `p[1]`, one field at offset 4 of what is not a
record, and keeps `int *`. The type its callers passed (chapter 04), once the
input took it, did for a record, and for a `char **` where the field is one of
its elements, a whole pointer at a multiple of the pointer width (`argv[1]`).
Otherwise the field is the function's own evidence against its callers and
the record wins: coreutils `expr`'s `getsize (mpz_t i)` is handed `char **`
by callers holding the address of a `char *` field, and reads an `int` at
offset 4. A `char *` vote never survives a lone field, which is at least four
bytes wide. A pointee the recovery guessed is not a commitment either: find's
`insert_primary (const struct parser_table *entry)` is `int *` only because a
callee read the enum at offset 0 and `protoorder` stated that; keeping every
committed pointee was measured to lose the record on 137 functions. The
whole-binary driver marks
such a function on its `Funcdata` (`kuna_calleevote_closed`; chapter
[04](04-calls-and-prototypes.md), `calleevote`), and
`kuna_structsynth.rs (is_lone_field)` admits it. The condition is what keeps
the callbacks out: a `qsort` comparator or a hash-table hasher reads one field
of what it was handed exactly the way gnulib's `hash_get_n_buckets` does, but
its address is stored or taken, its contract declares `void *`, and it keeps
`void *`. Chapter 04 lists what counts as stored and where no function is
closed at all: every architecture but x86-64 (a function address there is
built from two instructions, which the one-instruction reference walk does not
join), a relocatable object, and an image without section headers. So the lone
field is read only in an x86-64 image, and there only for a function whose
address is not stored as an aligned pointer-width word; a callback reached
through an offset table, or stored unaligned in a packed struct of an image
without a dynamic relocation for it, is not seen. A byte or halfword at a fixed offset is as often a character of a
buffer as a field, so those still need a second field. So does a base from
which an address at a constant offset reaches a phi (`address_walks`): that is
a pointer stepped through a loop over an array, `argv[1]` read and then
`argv + 2` walked, where a lone field would read one element as a record and
step through the array at the record's size. An address at a constant offset
handed to a call (`getfilecon (name, &f->scontext)`) is not a walk; a record's
member is passed that way all the time, and refusing it was measured to cost
21 functions whose record decbench credits. An array read at one constant
index and nothing else (`return a[2];`) is indistinguishable from a getter and
does become a one-field record; its C is still exact. The same closed function also gets
one more propagation pass when it has such a candidate and its main loop would
end on the pass that first typed it (`wants_settle_pass`): the plateau flag is
set only by a pass that changes nothing, and a short getter's loop ends before a
second pass runs, so without it the synthesizer is never offered the function at
all. A one-field record answers only for its own shape in the ledger below, and
it gives way to the record every caller passes (`points_at_lone_record`).

**A record read past its start (`structheadless`).** "No access at offset 0"
has a second exception, on by default (`any`). A parameter read at two or more
constant offsets, none of them zero, is a record (`kuna_structheadless.rs
(admits)`) when nothing outside the function gave the parameter its pointee
(`pointee_is_given`, as above) and the parameter did not take the type its
callers state for it: a `char **` read only at `argv[1]` and `argv[2]` is the
vector its callers pass, not a record past its start. Everything else a parameter is held to still applies -- already a
pointer, no named pointee, no index, integer use or phi, inside `0x8000`, not an
array run -- and so does the condition `locals` adds for a view it knows is
partial: no address may be formed at or past the end of every access, nor
before the pointer itself (`points_past`). `cp`'s directory-entry code hands
`(char *)a1 + 0x100`, the name member past everything it reads, to `strrchr`
and `memmove`; typed on its accesses the record would print that address as
`&a1[2].field_0x30`, an element of a record array. A function that hands on
`(char *)n - 8`, a header its pointer is past, would print `&a0[-1].field_0xc[4]`
the same way; the address before the pointer declines a `locals` record too
while `structheadless` is on, and not under `off`. The bytes before the first access become the same
array filler a hole becomes, so the exported header still puts every
field at its own offset. It is the common shape of a record a function reads only partly: `ls`
`-O0`'s `sub_53e7` reads `struct fileinfo`'s `stat.st_mode`, `linkmode` and
`linkok` at 0x30, 0xac and 0xb9 and nothing at 0, and prints each read as a
cast of a `void *` (`((unsigned int *)a0)[0x2b]`); `statx_to_stat`
reads eighteen members of a `struct statx` and not `stx_mask`. On 32-bit ARM,
where nearly every member is four bytes wide and a driver reads a peripheral's or
a context's registers from 4 on, it is most of the casts a firmware listing
prints. Over the decbench corpus (770 binaries, three optimization levels) the
headless parameters `structsynth` declines carry 60,531 of the 535,980 casts kuna
prints.

The value `closed` keeps the rule to the functions the lone field acts in, whose
callers are all known direct calls; `any` applies it to every function. Outside
the closed set a function may be a callback, and a `qsort` or `bsearch`
comparator reads the same members of both elements it is handed exactly as a
record reader does while its contract declares both `const void *`. So a headless
parameter of a function outside the closed set keeps its pointee when the `(offset, width)` pairs it is read at,
after pruning, are exactly the pairs another parameter of the same function is
read at (`kuna_structheadless.rs (mirrors_a_sibling)`). Only a mirror-image
comparator meets that: one that reads different members of its two elements
(`a->x < b->y`), or a `bsearch` comparator that reads its key at offset 0 and
its element past the start, gives the element parameter its record while the
other keeps its pointee. Joined to DWARF, the headless parameters of x86-64
functions outside the closed set are 508 struct pointers, 40 `void *` and 43
pointers to pointers; on 32-bit ARM, which has no closed set, 1,384 struct
pointers and 29 `void *`. The `void *` left are callback cookies (`gnutls`'s PIN
callback `userdata`, newlib's `__sread` `cookie`, `rsyslog`'s `pvData`) and opaque
handles (bzip2's `BZ2_bzReadClose` takes a `BZFILE *`, which is `void`, and
casts it to its own `bzFile *` inside), which the function reads as a record:
the record is the truer type there, and DWARF scores it a miss. Against
`structheadless off` on the corpus, 143 of the 1,936 `void *` parameters kuna
matched become records, casts fall 535,980 -> 485,613, and no comparator is
lost. The closed set itself exists only on x86-64 in a whole-binary run; joined
to DWARF its headless parameters are struct pointers but for 7 `void *` and 27
pointers to pointers.

A headless candidate also asks for the one propagation pass a lone field does
(`wants_settle_pass`): a record read at offset 0 gives the pointer-arithmetic
rules a `*a0` to rewrite, so its function always iterates again and is offered to
the synthesizer, but a headless record gives them nothing, and a short function
whose main loop ends on the pass that first typed its parameter is otherwise
never offered. A headless record is a partial view: it declares the members its
reader measured and nothing before them, so a record another function reads whole
is not the same `struct_N` unless the ledger's containment rule answers one with
the other, and one program object can be given several names. At a call site a
callee's headless or any other synthesized record does not replace a pointer a
declared call gives the caller's value -- a named record, a `char **` (chapter
[04](04-calls-and-prototypes.md), `kuna_structheadless.rs
(yields_to_a_declared_pointer)`) -- nor is a headless record taken where it types
as a word a member the function reads through (`kuna_structheadless.rs
(types_a_pointer_as_a_word)`) or where the caller reads bytes the record leaves
as filler (`kuna_structheadless.rs (reads_filler)`): betaflight's
`SCSI_ProcessCmd` switches on the command byte at offset 0 of the buffer its
handlers read from 1 on, and taking their record would print `switch(*a2)` as
`switch(a2->field_0x0[0])`. A headless record the caller's own reads refuse
falls back to the type the callee's parameter had before the record replaced
it, which the callee records when it installs the record
(`funcdata.rs (kuna_note_headless_prior)`) and states beside it
(`kuna_protoorder.rs (RecoveredTypes)`): `void *` for a pointer known only by
its dereferences, but `unsigned char *` for the buffer FreeRTOS's
`xStreamBufferGenericCreate` allocates and hands on, which used to become `void *`
(`kuna_structheadless.rs (bare_pointer_for)`).

Partial views meet at calls. A function that hands a record to a callee
recovered with another type of pointer casts the argument
(`kuna_structheadless.rs (view_cast)`, from the default arm of
`coreaction_casts.rs`), since C converts neither to the other implicitly:
`leaf((struct_1 *)a0)` for two records, `leaf((int *)a0)` for a callee that reads
only words. This does not depend on the option. No cast is made to or from
`void *`, between pointers of which none points at a record, for a null pointer,
or where the callee stated no type.

The object is then accessed as two types. gcc and clang assume at -O2 that this
does not happen and reorder the accesses once the call is inlined, so the
project header marks the definition of both records, and of the records inside
them, with `__attribute__((may_alias))` (`project.rs (mark_viewed_records)`, macro
`KUNA_ALIASED`, empty for a compiler without it). On a forward `typedef` alone gcc
ignores the attribute. `decompile` and `decompile-all` print no such header: a
reader who compiles their output with the `structdefs` preamble has to add the
attribute or build with `-fno-strict-aliasing`. Neither is a remedy for the other
casts kuna prints, such as `*(long *)&v1`, which still need that flag.

The attribute does not follow a plain pointer taken from a member. With `long
*q = &a->field_0x0` in one function and `int *p = &b->field_0x0` in the other,
both compilers still reorder. The cast is therefore made only where both types
hold the same kind of value wherever both hold one (`views_agree`): scalars of one
width at one offset, both integers of either sign, or the same type; a byte agrees
with anything, as C lets a character type read any object. A plain pointee stands
for an array of itself over the whole record. Two records that disagree keep the
type error, which a compiler reports, unless one is a headless record, which was
cast before. On Carmel integers of different widths agree as well: one function can
store a long as two words that another one reads as a long.

A callee that later takes the type its callers pass (`calleevote`, below) leaves
a cast to its former type at those calls, so each such caller is decompiled once
more after the rounds (`Ledger::viewers`). Its cast therefore does not keep the
callee on its own record when the callers pass one of the C library's
(`kuna_calleevote.rs (keep_own_records)`).

Joining two such records into one was measured
and not kept: a caller that took its callees' members into its own record
removed 8 of the 412 such casts in `tar` -O2 -fno-inline, and the records it
grew superseded the callees' views, so the convergence sweep decompiled 85
functions again instead of 15 (2,382 lines instead of 1,025), about 2% of the
binary's instructions, without the callees taking the larger record. The cast notes the type the value had without
it (`funcdata.rs (kuna_note_view_cast)`), and `calleevote` states that type for
the callee, not the record the cast names: a `main` handing its `char **argv`
to a function that reads `argv[1]` and `argv[2]` states `char **`, and the
callee keeps the vector; before this, `f8(struct_1 *a0)` called
`g8(a0)` with `g8` declared `long g8(struct_0 *a0)`, which `gcc
-Werror=incompatible-pointer-types` rejects. A global handed to such a
parameter is a view too (chapter [09](09-emission.md), §9.9). While
`structheadless` is on, `elemptr`'s refusal for a base used as another pointer
(`kuna_elemptr.rs (other_pointer_uses)`) does not count a use as a synthesized
record, so a global array a callee reads as a record is still an array where it
is indexed. A member read through two different pointer types keeps the first,
as it does without the option: declaring it `void *` instead was measured to
save a few dozen casts over the decbench corpus, and cost the ChibiOS
semaphore queue its record, `v3 = v1->field_0x0; v3[1] = (int)a0;` for
`v3->field_0x4 = (unsigned int *)a0;`. A redo the convergence of
`calleevote` asks for because a caller states a headless record for a function
is charged to a budget of its own (chapter [04](04-calls-and-prototypes.md)).

At a conflicting offset the **widest** access wins. A field wider than an access
renders as a cast of the field (`(uint4)w->b`); a field narrower than an access
loses the field name altogether (`*(uint1 **)w`).

The layout is then **pruned to one a C compiler reproduces byte for byte**. The
declaration is exported as source by `kuna decompile-project`, so it is only
worth anything if the compiler reading it back puts `field_0xK` at offset K, and
three shapes of access break that without changing a character of the body,
which goes on naming its fields as though the header agreed: an access whose
width the exported prelude cannot spell at that width (`undefined3` is a 4-byte
`unsigned int` there, `undefined5`/`6`/`7` are 8-byte); an access at an offset
its own alignment does not divide, which the compiler pads forward, moving every
later field; and an access inside the bytes a wider access already claimed,
where a second field moves every later field by its own width. Each is dropped
to a hole. What survives is naturally aligned and 1, 2, 4 or 8 bytes wide, and
two such ranges either nest or are disjoint, so the surviving layout cannot
overlap at all — one sweep in offset order decides it.

What survives is then made **dense**: every byte from 0 to the end of the last
surviving field belongs to a member. A gap becomes an array at its named
offset: `undefined1 field_0x<hex>[N]` for N bytes with a one-byte `char`,
`undefined2 field_0x<hex>[N/2]` for an even gap with a two-byte `char`. That is not tidiness. `printc.cc:1015-1033` resolves an address inside a
structure to the field that contains it and, when no field does, invents the
member name `field_0x<hex>` anyway, while `compose_type_body` renders the same
gap in the exported header as `undefined1 _pad<hex>[N]` — so a body would name a
member the header does not declare. The gaps are reachable without a
dereference, because address arithmetic gets there: `p + 8` handed to a callee
prints `&p->field_0x8`. Filler is always an array, even for one element, so that an
array-typed member is exactly the padding and never a field the pass claims.

The structure's size is the end of its last surviving field rounded up to the
width of the widest surviving field, and the bytes that rounding adds are
covered by a filler member like any other gap — for example, a layout whose
last field is a `uint4` at 0xc8 next to an `int8` somewhere below it is 0xd0
bytes with `undefined1 field_0xcc[4]` on the end, not 0xcc bytes. That is what a
C compiler does with the same members, and the body depends on it: `a0[1]` on a
structure the decompiler sized 0xcc and the compiler sizes 0xd0 is a different
address, which no amount of correct `offsetof` catches. The bound on the size is
still SecondWrite §5.1's `UpdateStructure` rule — the evidence that became
fields, not the evidence that was pruned; taking the size from the accesses
instead let one misaligned far access declare a 64 KB type for a 16-byte object.
There is no `variable_length` flag: that flag makes `propagate_from_pointer`
refuse the pointee outright and gives `AddTreeState` a zero size, which
invalidates every `TypePointerRel`. Past the end there is no member and no
invented name: the printer spells the address as an element of the structure
array plus a byte offset, so a pruned read at 0x10001 of a 16-byte layout
renders as
`*(uint4 *)((int8)&a0[0x1000].field_0x0 + 1)` — the right address, readable only
by accident. An unaligned read that straddles the end can come out worse: the
crazyflie `cf2` O2 reads at `0x8022c48` and `0x8022d08` are split into four byte
reads of `a0[1]` and printed in piece syntax (`v3._0_1_ = a0[1].field_0x0`), which
is the right value but not C.
A field takes the type of the value the access carried when the widths agree and
the type's C spelling is its own width — a scalar or a pointer — and
`undefined<N>` otherwise. It commits to a signedness only when every access of
its width does: one read carrying a signed integer and another an unsigned or
undefined one leave the field `undefined<N>` (`Evidence::record`). The reason is
an extension the text cannot show. `find`'s `consider_visiting` reads `fts_info`
into signed comparisons and, with `movzwl`, into a call argument whose extension
the call absorbed; typed `short`, the field made `sub_7510(a1->field_0x68)`
sign-extend what the binary zero-extends. An unsigned field is safe in both
directions, since a sign-dependent operation is its own p-code op and prints its
own cast.
A float beside anything else is a different disagreement: the bytes are a union
member read two ways, and C has no scalar that reads them as both. Typed `long`
(or `undefined8`), a field read by a `movsd` prints `(double)a0->field_0x8`, a
value conversion of bits the binary reinterprets; typed `double`, the same field
read by `cvtsi2sdq` prints `(double)(long)a0->field_0x8`, the conversion the other
way. So a field whose accesses of its width carry a float and a non-float is raw
bytes, `undefined1 field_0x<hex>[N]` like the filler of a gap, and every read of
it casts the address: `*(double *)a0->field_0x8`, `(double)*(long *)a0->field_0x8`.
The value classes of every access of the field's width are accumulated rather
than compared pair by pair, so a sign contest that already cleared the type cannot
hide a later float (`Slot::reinterpreted`). A narrower access is not the field's
evidence and needs no rule: it already prints through an address cast
(`*(float *)&a0->field_0x8`).

**(kuna) The per-call-site output type lock (`sitetypelock`), and its first
client (`gonewtype`).** Everything above is a *vote*: a candidate folded by
`typeOrder`, replaceable by propagation on the next pass and superseded by a
record `structsynth` completes over the base. A vote is the right strength for
an inference — but some call sites *state* their result type, and a statement
delivered as a vote never reaches the declaration. The worked case is Go's
allocator: `runtime.newobject(typ *_type)` returns a fresh object OF the type
its descriptor argument names, the `gotypes` harvest (chapter 01) has interned
that record, and `gotypeglobals` has named the descriptor global
(`type:main.Point`) — yet an `outputTypeLocal` arm returning `main.Point *` at
the site leaves the rendered C byte-identical, because the lattice folds it
away and the final declaration takes whatever propagation and `structsynth`
settled on. Prototype-level forcing overshoots in the other direction: a
parked prototype locks EVERY site of the callee to one output (and a shell
prototype locks it `void *`), when the whole point is that the type differs
per site.

What does survive to the declaration is the **Varnode type-lock plane** — the
chain a type-locked Database symbol rides: `getLocalType` seeds a locked
Varnode's own type, `propagateTypeEdge` refuses to write into one,
`writeBack`'s `updateType` refuses to replace one, `ActionStructSynth`
installs its record with `over=false` so it never displaces an existing lock,
and `HighVariable::getTypeRepresentative` prefers the locked member when the
high's type is derived. The primitive extends exactly that plane to a call
site. The lock is recorded in the P0 override store
(`decompiler/crates/kuna-decomp/src/p0_knowledge/overrides.rs
(insert_output_typelock)`), keyed by the CALL op's address, engine-internal
(not marshaled) like the `/GS` cookie-call and format-call commands, and
surviving a decompilation restart like every other per-site override.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_sitetypelock.rs
(ActionSiteTypeLock)`, scheduled in the `typerecovery` group directly before
`ActionInferTypes`, asks the registered clients to contribute sites and then
pins each pending lock onto the call's output Varnode
(`update_type_locked(lock=true, over=false)`) before the first
`buildLocaltypes` of the pass, so the lattice seeds from it. Both halves are
idempotent and re-run every pass of the group: a site that resolves only after
the lattice settles still contributes, and a lock whose output Varnode a later
transform replaced is re-pinned from the surviving override entry. The shared
refusals leave a site exactly as it was: a call with no output Varnode, an
output already type-locked (a mapped-symbol or DWARF lock outranks any
client), and a size mismatch.

The first client, [`gonewtype`](../options.md) (`on|off`, default on;
`decompiler/crates/kuna-decomp/src/p5_types/kuna_gonewtype.rs (contribute)`),
reads the allocation fact: for each call spec naming a Go allocator entry —
`runtime.newobject(typ)`, or the size-class `runtime.mallocgc*` family
(`mallocgc(size, typ, needzero)` and the specializations go1.26+ compilers
inline `newobject` into, such as `mallocgcSmallScanNoHeaderSC4`; the suffix is
held to plain alphanumerics) — the descriptor argument must be a constant
address (or one `COPY` away — the lifted `lea`), must point at the START of a
`type:<name>` data symbol, and `<name>` must be held by the type factory as a
complete named record (`TYPE_STRUCT`, non-zero size). The symbol spells a
named type with its full import path (`type:internal/poll.FD`) and the
harvest interns the reflection spelling (`poll.FD`), so the directory part of
the named type's own qualifier, before any type arguments, is dropped first
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_gonewtype.rs (harvest_spelling)`); a composite spelling keeps its path
and refuses below. A mallocgc-family site
must additionally state a constant size equal to the record's. The site is
then locked to `<name> *` at the output's width. Pointer, array and primitive
descriptor spellings
(`type:*main.T`, `type:[]uint8`, `type:int`) refuse, as does an empty shell —
a refusal never blocks `structsynth` from completing a layout over the
unlocked result later, which is the deliberate asymmetry: the lock is only
taken where the binary's own metadata states a complete record, and a wrong
guess would otherwise be unrecoverable downstream (a lock, by design, cannot
be voted away). The option changes only types and the pointer-arithmetic
rendering that follows from them (field reads become `->field`); it moves or
deletes no statement. Off Go images it is structurally inert: the callee name,
the `type:` symbol and the interned record only exist where the Go harvest
ran.

The second client, the call-site arm of [`swifttypes`](../options.md)
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_swiftmetaresult.rs
(contribute)`), locks the result of every call to a Swift type metadata
accessor (a callee named `….type_metadata_accessor`) or to an instantiation
helper (`__swift_instantiateConcreteTypeFromMangledName…`) to
`swift.type_metadata *`, the record the metadata pass interned (chapter 01).
Such a callee returns the metadata first whatever arguments it takes, so the
result is a stated fact while the arguments stay recovered. It refuses a
result wider or narrower than a pointer, one joined through a phi with a
value of other provenance. A read outside the 16-byte record (the value
witness table word below it, a field offset vector or generic argument past
it) would print as an element of an array of records, so the client runs
only while `valuewitness` is on, which keeps every such offset off a
`swift.type_metadata *` a byte offset (`kuna_valuewitness::keeps_offset`). Off Swift images it is inert: no callee
carries those names and the record is not interned.

**(kuna) The interface type-word guard.** A Go interface value is a two-word
`(type, data)` pair, and a `&type:T` descriptor global — the type word — is
passed to the runtime and stdlib `any`-taking functions
(`runtime.gopanic(e any)`, `fmt.(*pp).printArg`, `encoding/binary.Read`,
`sync/atomic.(*Value).Store`, `encoding/json.MarshalIndent`). Local type
inference inside such a callee, and the whole-binary callee-vote plane (§4.4),
both then commit that pointer-to-descriptor onto the callee's interface
type-word *parameter*, exporting a wrong concrete signature
(`gopanic(go.typedesc *)`) where the truth is a bare word. A `go.typedesc` is
the synthesized `internal/abi.Type` base shell — never a value type anything is
declared as — so it is provably never a real parameter type: when
`FuncProto::updateInputTypes` reads a recovered parameter type that is a pointer
to `go.typedesc`
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_calleevote.rs
(is_go_typedesc_pointer)`), it demotes it to the honest untyped word of the same
width, and the callee-vote plane refuses to monomorphize a parameter to it in
the first place. The body keeps its local descriptor typing where it genuinely
reads the word as a type (a cast on that use survives); only the declaration is
corrected. The genuine runtime type `abi.Type`, which reflect and runtime
functions legitimately take by pointer, is a different real type and is
untouched, as are concrete pointer parameters a function really does take
(`syscall.Fstat(syscall.Stat_t *)`, `big.Int` receivers). Measured on the vet
corpus: 18 functions declared a `go.typedesc *` parameter, every one the
interface-word mislabel, all demoted with no genuine signature changed.

Because a forced type that is wrong is unrecoverable, three further refusals
hold the lock to a result whose type is genuinely stated. A Go reflection name
is `pkg.Name`, which is *not* unique — distinct function-local types reuse one
spelling with different layouts, and the name-keyed factory keeps only one — so
the harvest marks such a name layout-ambiguous
(`decompiler/crates/kuna-analysis/src/analyzers/gotypes/mod.rs` compares each
descriptor's field-size fingerprint) and `resolve_site` refuses it
(`TypeFactory::kuna_is_ambiguous_go_type`): locking through the name could assert
the other site's layout. A result wider than one machine word is a reconstructed
register pair (`rbx:rax`), not the pointer, so it refuses rather than mint a
multi-word pointer that mislabels the wide storage. And a result whose SSA value
is ever joined, through a phi, with a value of other provenance — a parameter, a
global, a different allocation — refuses
(`decompiler/crates/kuna-decomp/src/substrate/funcdata.rs (site_value_is_pure)`),
because the forced type would propagate across the join onto a variable that is
only *sometimes* that type; the per-site lock is also withheld from electing a
HighVariable's representative when the high holds a foreign member, so a merge
the def-use graph does not show cannot export the lock's type either.

**(kuna) A field held as a pointer (`fieldtype`).** Among accesses of one width
the rule above keeps the type of the *first* one, and at `-O0` a field is reloaded
for every use, so the first load is often the one an integer add or a compare with
a constant reads. `sort`'s `fillbuf` then declares its buffer `long field_0x0`
although the next load hands it to `memmove`, and `ls`'s `free_ent` declares the
security context `long` beside `free` and `freecon`; every pointer use of such a
field prints a cast back to what the program holds in it. With
[`fieldtype`](../options.md) (`on|off`, default `off`) `structsynth` keeps every
access of the field's width with the value it loaded or stored
(`Evidence::record_access`) and, once a base is accepted, asks
`decompiler/crates/kuna-decomp/src/p5_types/kuna_fieldtype.rs (pointer_fields)`
for the field's type.

The evidence is what the program does with a value, not the type the value
carries. An access counts when its value, or a copy or cast of it, is the address
a load or store goes through (at most after a constant offset or a scaled index is
added to it), the target of an indirect call, or an argument that a declared
(type-locked) pointer parameter takes, or when it is what a function declared to
return a pointer returned (`held_as_pointer`). The type a value picks up by being
merged with other values does not count. `structsynth` reads an access's type from
the variable the value was merged into, and at `-O2` one register can carry a
number on one path and a string on another: e2fsck's `expand_percent_expression`
hands `ctx->num` and `ctx->str` to the same `fprintf`, so the load of the `__u64`
number is typed `char *` without the program ever using it as an address. Among
the accesses that count, when some carry a pointer and no access of the field
carries a float, the field is declared as the most specific pointer they carry: a
pointee that is a record, a named aggregate or code outranks a scalar one, which
outranks an undefined one, which outranks `void`. The winner must be the only
pointer of its rank, or the only one of its rank that a declared parameter the
loaded value is handed to names (`free (void *)` beside `freecon (char *)` settles
on `char *`). Otherwise the first access decides as before, and it also decides
when it already carries a pointer whose pointee outranks the winner: `fillbuf` at
`-O2` walks its buffer as a `char *`, and `memmove`'s `void *` is no reason to say
less. An access whose value is an address formed from the record's own base
(`&rec[1]`, gnulib's scratch buffer pointing `data` at its inline storage) is left
out (`addresses_the_record`): its pointee is whatever the base carried before the
record was measured, a guess made from these very accesses.

A field that some access uses as a number no pointer is keeps its type, whatever
else holds it (`used_as_number`). That is a value, or a copy or cast of it, that is
divided, taken a remainder of, shifted, multiplied by anything but -1 (a pointer
difference negates), compared with sign, sign-extended or converted to a float,
and a stored value computed by one of those. An index that reads a table and is
then handed to `write` as its buffer stays a `long`, and so does a hash of an
address kept in an `unsigned long`. The same test guards the last rule: a field
whose accesses prove nothing is still declared `T *` when a value loaded from it is
compared, for equality or unsigned order, with a value loaded from a field the
rule declared `T *` and no access uses it as a number, since C compares a pointer
only with a compatible one. `mergelines_node` walks `lo` down to `end_lo`, and
nothing but that loop test says what `end_lo` is. The option never turns a field
into a number: a field whose first access already carries a pointer keeps it, so
at `-O2`, where the one load of that index feeds both the table read and `write`,
the index is `void *` with the option on or off. An integer that is only ever added
and handed to a declared `void *` parameter cannot be told from an address, and is
declared `void *`.

The integer accesses are not rewritten: the printer casts the pointer where an
operation needs a number, the cast the program's own arithmetic on an address is.
So a pointer difference scaled by a record size the pointee does not have, `(end -
lo) >> 5` over a `long *`, prints both sides cast to `long` where the integer field
printed none. That is the price of the right type. The same holds when the proven
pointee is only a guess: `mergelines_node` at `-O0` proves `lo` a pointer to 8-byte
words, the locals it is read into stay `long`, and each read pays a cast. Over the
45 castbench binaries it removes 134 casts in 53 of the 4,815 functions kuna and
IDA both emit and adds 35 in 14 (`docs/features/fieldtype/record.json`). It stays off
because of the ledger below: a reader shares a record only on exact field-type
agreement, so a field one reader re-types moves which record another reader is
answered with (`docs/features/fieldtype/default-on-evaluation.md`).
`tests/stages/kuna-fieldtype.xml` pins both passes, including the index and the
merged number as controls, and the compiled round trip in `decompile_all_cli.rs`
checks the printed C computes what the binary does.

A function's accepted bases ask the ledger for their layouts in the order
their Varnodes were created (`kuna_structsynth.rs (by_creation)`); with
`locals` on, the widest layout asks first and ties keep that order. The order
of the asks is the order of the names they mint, and a Varnode's id is only the
arena slot it reused, so an unrelated change to when the function frees
Varnodes would otherwise swap two structures' numbers.

Names are program-wide `struct_N`, minted and handed out by the **layout
ledger** (`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/ledger.rs`),
which is the set of `struct_N` the program's `TypeFactory` already holds: the
ledger lists every held name starting `struct_` from the factory's name index,
reads each one's layout back, and declines any whose members are not all named
`field_0x<hex>` — that name is held by a type from somewhere else (DWARF, a
parsed header) and is never handed out as the answer to an access pattern. A
mint takes the first free number; there is no bound on how many names a
program holds. The layouts read back are filed by the fields they claim
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/index.rs
(Index)`): a structure can answer a layout only if it claims every field the
layout claims, so a lookup reads only the structures filed under the layout's
rarest field, and the cost of a lookup does not grow with the number of
records. The index is kept on the factory beside a generation count that every
bind, release or completion of a `struct_` name advances, and is rebuilt only
when the count has moved. Every name lookup is a binary search of the factory's
name index, which is kept sorted by (name, id) as the C++ `nametree` set is
(`decompiler/crates/kuna-decomp/src/substrate/dtype.rs (find_by_id_local)`).
The port once probed the names one by one up to a fixed bound of 1,024 and
compared a layout against every structure held: past the bound a function got
no record at all (101 functions of `git` and 61 of `python3.10` lost every
field access to it), and below it a lookup cost the whole ledger.
Every mint declines on an error rather than propagating one: `find_add` rejects
a second, different definition of a held name.

A host that decides several functions one after another, each as the only
function decompiled since the load, hides what the earlier ones minted
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/ledger.rs
(hide_minted)`). Until the guard it returns drops, the ledger files no hidden
structure, so one answers no lookup, merges with nothing and supersedes nothing,
and the index is read again when a hiding begins or ends. A hidden structure
keeps its name, so a mint takes the next free number and no name is defined
twice. A unit decided that way states for each function what a request for it
alone states, and two of its functions can each declare a structure of one
layout, under two names.

Two functions rarely read all of one record. `ls`'s two `fileinfo`
comparators (`rev_strcmp_size` and `rev_strcmp_df_size`) are one record read
twice: the first claims `{0: char *, 0x48: long}` and the second those two plus
`{0xa8: int, 0xac: unsigned int}`. Comparing layouts for *equality*, which is
all the first version did, gives the one record two names. The ledger therefore
matches by **subsumption**: a measured layout `L` is answered with a minted
structure `S` when `S` is at least as large and every field `L` claims exists in
`S` at the same offset, at the same width and with the same type. Filler is not
a claim and never takes part. Over `fmt`, `ls`, `sort`, `du`, `find` and `tar` at
O0 and O2 the same twelve binaries then name 471 records where equality named
515, and no function loses a structure it named before. Agreement on a shared field is
**exact**, `undefined<N>` included: two different types at one offset — a
`char *` against a `uint4` — are the obvious conflict, and a field one reader
could not type is its own answer rather than a wildcard the other may fill in.
Letting `undefined8` be absorbed by anything eight bytes wide was measured and
rejected, because it unifies records that merely share a shape: `du` O2's
`sub_c090` writes two double bit patterns and a zero byte at `{0, 8, 0x10}`,
which a wildcard rule reports as contained by an unrelated record whose offset 0
is a pointer, and the body then prints
`field_0x0 = (void *)0x3f80000000000000`. Among the structures that do contain
`L`, the **smallest** is the one reused, since every extra field a reused
structure carries is a claim this function's evidence does not support.

Containment alone is not the whole rule, because it stops being evidence in two
ways. The container can dwarf the measurement: a reader that measured the two
words of `ls`'s `hash_entry` is contained by the 200-byte layout of its `stat`
and would be declared to hold 174 bytes of members nothing read. And the
measurement can be too generic to name a record. Two integer words are how
distinct records begin: `struct stat` starts `{dev, ino}`, and so do gnulib's
`cycle_check_state` and `cp`'s `Src_to_dest`, while a list node, a `timespec`
and a hash entry are two integer words to a stripped reader as well. Unguarded,
`cycle_check(struct cycle_check_state *, const struct stat *)` came out with
both parameters declared as the state record. A structure that says *strictly
more* than `L` measured therefore answers only when it claims at most **twice**
as many fields as `L` and is at most **four times** its size, and when `L`
claims at least two fields of which one is a typed pointer, or at least three
without one. A typed pointer claim is stronger evidence because its pointee is
part of the field's identity, and it is what keeps the two `fileinfo`
comparators, 80 bytes measured against 176, on one name. A pointer whose pointee
says nothing (`code *`, `void *`, `undefinedN *`) is not a typed pointer. A
layout whose every claim past offset 0 is such a pointer is a table of slots,
such as an interface, an ops vector or a vtable, and it is answered only by a
structure of exactly its own shape. Distinct tables differ only in how many
slots they have. In `rsyslogd` O2, seven `*_if_s` interface records of 80 to 136
bytes are each a version word followed by function pointers. Without the table
rule they all took the 144-byte layout of `statsobj_if_s`, and of the 31 fields
that added, one was real. A layout with no typed pointer is answered only by a
structure of its own size that claims nothing past the reader's last field. Such
a structure may fill in the holes between the fields the reader measured, but
not the bytes after them, because records that begin alike part ways exactly
there. Every netlink reader in `ip` measures the same `nlmsghdr` words ahead of
a payload of its own. dpkg's 24-byte `pkg_queue` begins the way a 40-byte
command record does, and it ends in the tail padding where the 24-byte
`pkg_spec` keeps two flag bytes. Last, no structure answers with a member inside
the alignment padding the reader's claims leave between two of them (from the
end of one claim up to the next claim or the next multiple of that claim's
width, whichever comes first). Records also part ways in their first words.
Every `bash` command record begins with an `int flags`; `if_com` then has a
pointer at 8, while `for_com`, `select_com` and `case_com` put an `int line` at
4, in exactly the bytes `if_com` pads. Without this rule `execute_if_command`'s
`IF_COM *` took `for_com`'s layout, and six `it_init_*` readers of `ITEMLIST`,
which measure `{0: int, 0x10: pointer}`, took `case_com`'s. A hole wider than
its padding is still room for a member the reader skipped, and a reader with a
typed pointer may still be given members in its tail padding: `fmt`'s
`put_word` measures `{0: char *, 8: int}` of a `WORD` whose `int space` sits
at 0xc.

Each bound catches a shape the others miss. Bounding the size alone still answers `ls` O0 `sub_afe2`'s two fields with a
sixteen-field structure at 1.5× the size. A 2× size bound refuses the
`fileinfo` pair. The two-integer-word shape passes both growth bounds (2 claims
against 4, 16 bytes against 32). Two layouts of exactly the same shape always
share a name whatever the bounds say.

Containment is also checked against the bytes a reader touched without claiming
them. The prune drops an unaligned word, a 16-byte copy or a width the header
cannot spell, and such an access prints through whatever member holds its first
byte. The engine decides whether a load may be printed after a store by
comparing the two addresses (`ActionMarkImplied`'s `isPossibleAlias`), and it
treats one base plus two different constants as two different objects without
asking how wide either access is. That test is only as safe as the spelling it
is given. Take a reader that loads four bytes at offset 7 and then stores one
byte at 8, beside a writer that stores a `char` at each of 7 through 10. The
reader's own layout spells the load `*(uint4 *)&a0->field_0x4[3]`, which the test
cannot tell apart from `a0->field_0x8`, so the load keeps its own statement ahead
of the store. Answered with the writer's structure, the same load becomes
`*(uint4 *)&a0->field_0x7`, is judged distinct from the store, and prints after
the byte it reads has been overwritten. A structure therefore answers for a
reader only if it lays exactly the reader's own members (offsets, widths, types
and filler) over every byte range the reader accessed without claiming
(`ledger.rs (keeps_unclaimed)`), so each such access is spelled as it is under
the reader's own layout. The reader it turns away mints its own shape even
though a live structure contains it, so that name is superseded from the start,
and the convergence sweep below decides the reader again to the same answer.
`tests/stages/structsynth-unclaimed-bytes.xml` pins the shape. Over the 101
builds of the first five sets measured below, the veto changes one parameter: `rsyslogd` O2
`timeConvertToUTC`'s `struct syslogTime *`, whose 4-byte store at offset 7 a
same-size layout with bytes at 7 to 10 answered, keeps its own shape and loses 4
true fields. The address test
itself is unchanged, and with the option off it misorders the same reader on raw
offsets: `*(uint4 *)((int8)a0 + 7)` also prints after `*(char *)&a0[2] = ...`.

The rules were drawn from builds scored against DWARF
(`docs/features/structsynth/dedup_heldout.py`, which scores claimed fields with
the measure of `layoutscore.py` and lists every set). The growth bounds come from
`fmt`, `ls`, `sort` and `du`. The pointer rule comes from 17 independently picked
builds and was checked on 22 more. The table and integer rules come from 28
builds a reviewer picked, mostly outside coreutils, and were checked on 26 chosen
before any result under them was seen. The padding rule comes from 42 builds a
second reviewer picked (with it, `bash` O0's command records and dpkg's
`pkg_queue` keep their own names) and was checked on 34 more chosen before any
result under it was seen. Against equality dedup on main `75f832e3`,
claimed-field precision pooled over the 169 held-out builds is 0.8908 against
0.8902, with 347 more true fields, and recall rises on every set. The rule is a
trade, not a free win. An absorbed parameter is declared with the container's
whole field list: 53 builds gain precision and 6 lose it (`kmod` at O0, O2 and
O2-noinline and `grep` O2 lose the most, under a point each), and on the last 34
builds precision is 0.8852 against 0.8855. The record can also be wrong. Of the
258 parameters answered by a strictly larger structure across all 177 builds, 4
are given a structure measured from a different DWARF record and 5 cannot be
checked. All four are `e2fsck` readers with no typed pointer filled in between
their own fields by a same-size layout, and two of them take `ext2_inode_large`
for an `ext2_inode`, which is the same record for its first 128 bytes. Without
the padding rule the same builds give 11 more (10 of 28 absorptions on the
second reviewer's 18 builds).

When the containment runs the other way — the new layout strictly contains one
already minted — the minted one cannot be widened. `find_add` refuses to redefine
a held name, and a completed structure is already shared by every function that
took a pointer to it, so altering it in place would retype functions that never
measured the extra fields. The larger layout is minted under a fresh name and the
smaller one is **superseded**: still defined, and handed out again only to a
layout that no live structure answers for. Supersession is not recorded
anywhere. It is a property of the minted set — `S` is superseded exactly when
some other minted structure strictly subsumes it — so it is read from the
factory on each lookup, for the entries that answer, and cannot drift out of
step with the types that are actually defined. A lookup reads the layout of
only those held structures whose size lets them answer, or supersede an answer:
from the measured layout's own size up to sixteen times it. It reads
supersession only for the structures that answer.

That leaves an ordering artifact, because `decompile-all` decompiles in address
order: `rev_strcmp_size` at the lower address mints the smaller layout,
`rev_strcmp_df_size` supersedes it, and the first function's own text still
names the superseded structure it was given before the larger one existed. So a
whole-program batch closes the gap itself.
`kuna-console/src/project.rs (converge_synthesized_structs)` runs once after the
batch, asks the ledger which structures were superseded
(`ledger::superseded_names`), and decompiles again exactly the results whose C,
prototype line, exported variable rows or `types` array spell one of those names
as a whole identifier. The lookup now answers each with the survivor where the
survivor is in reach. The callee-first driver's sweep admits its redos within a
share of the first pass's printed lines, shortest first (chapter
[00](00-overview.md)); a body it does not reach keeps the superseded name, as a
reader out of the survivor's reach does. A PLT stub bound to its export is redone last, after
the export states again (chapter [02](02-lift-and-flow.md)).

It is one sweep, not a fixpoint, and it does not always leave one name per
record, because the growth bounds are not transitive. Take `fb` claiming four
fields, `fa` two of them and `fc` eight that include `fb`'s four, in that address
order. `fb` mints, `fa` reuses it (four claims against two), and `fc` supersedes
it (eight against four). Decided again, `fb` moves to `fc`'s structure, but eight
claims are out of `fa`'s reach, so the lookup answers `fa` with the superseded
structure it was given the first time, the smallest one that still answers for
it. The record ends with two names. Apart from the unclaimed-bytes veto above,
the lookup never mints a name that an existing structure answers for: that name
would be superseded the moment it existed. So a mint only happens when nothing
held answers, and the sweep mints nothing as long as each function it decides
again measures the same layout it measured the first time. The fixture
`decompiler/crates/kuna-analysis/tests/fixtures/structsynthchain_x86_64.c` and
the CLI probe `tests/cli/structsynth-sweep-mints-no-third-name.json` pin this
shape. A batch that synthesized nothing pays one ledger probe for the whole run.

**(kuna) The union of two readers of one record (`structmerge`).** Containment
shares a name only when one reader's claims are a subset of the other's, and two
functions that read overlapping-but-different parts of one object are the common
case, not the exception. Measured against DWARF over the eight layout builds
(`fmt`, `ls`, `sort` and `du` at -O0 and -O2: 835 pointer-to-struct parameters
and 9,443 fields), 23 of the 77 ground-truth records kuna types at all are given
more than one `struct_N`, while the opposite error -- one `struct_N` standing for
two different records -- is 1 of 136. The census behind those numbers, and the
two ceilings it establishes (the reading function itself dereferences 1,469 of
the 9,443 fields; every function taking a pointer to the same record dereferences
5,922 between them), is `docs/features/structmerge/recall.md`.

[`structmerge`](../options.md) (`off|siblings|flow`, default `off`) spends the second
number. When nothing held answers a freshly measured layout, the lookup looks for
a held structure the layout was measured to AGREE with and mints the UNION of the
two in place of the layout alone
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structmerge.rs (merge)`, called
from `ledger.rs (lookup_or_mint)`). The union strictly contains the held
structure, so that structure is superseded the moment the union exists and the
convergence sweep above moves its readers onto it.

Agreement is the whole rule. Every offset both layouts claim must carry the same
field -- offset, width, type and pointee spelled exactly as the ledger's field
keys spell them, a field pointing at its own record included -- and no claim of
one may cover bytes the other claims at a different offset, because two fields
over the same bytes belong to two different records. What the two agree on must
itself be evidence: three shared claims, or two of which one is a pointer with a
pointee, since two integer words at 0 and 8 are how `struct stat`, a `timespec`
and a list node all begin. Every layout that reaches the ledger claims offset 0
except a lone field's and a `structheadless` record's, and neither lowers the
floor: a lone field has one claim to share, and a headless record agrees on its
first claim the way any other agrees on offset 0. The union is then held
to the containment rule (`Layout::answers_for`) against each side separately, so
a reader is still never declared to hold more than twice the fields it measured
or four times its bytes, a table of opaque slots is still answered only by its
own shape, and no member lands in the alignment padding a reader's own claims
leave between two of them. The reader doing the lookup must also keep its
unclaimed bytes under the union (`ledger::keeps_unclaimed`); the earlier reader is
held to the same test by the sweep, which measures its layout and its unclaimed
bytes again with the union present, and leaves it on the structure it had when
the union does not fit.

The partner is the held structure sharing the most claims, then the smallest,
then the first minted, so the answer does not depend on how the factory happens
to store its types. The search reads the held structures whose size lies between
a quarter of the measured layout's size and four times it, which is every size
the growth bounds can reach.

On the eight layout builds, per-parameter claimed-field precision against DWARF
rises from 0.8713 to 0.8730 and recall from 0.0932 to 0.0960 (F1 0.1684 to
0.1731), with seven fewer `struct_N` names covering the same records and no
ground-truth record newly given two names
(`docs/features/structsynth/layoutscore.py`).

Agreement is a shape, not an identity, and the option is `off` by default because
of what that costs. At the floor -- two shared claims one of which is a pointer
-- the agreement is `{0: char *, 8: long}`, which is how a large share of C
records begin, so two functions reading two DIFFERENT records of that shape are
merged and each is then declared to hold a field its own object does not have. A
five-line C file with a `{char *; long; long; char *}` and a `{char *; long; int;
long}`, one reader each, is a witness; the two readers measure the same pair of
claim sets whether they share a record or not, which is the whole of the limit
(`kuna_structmerge::tests`
`two_records_that_begin_alike_are_fused_at_the_agreement_floor`). It is not a
corner: 19 of the 63 merges over sixteen coreutils/grep/diffutils/gzip/findutils
builds clear the bar at exactly that floor, 38 at three claims and 6 at four.
Over 177 builds the merge adds 1,105 claimed fields of which 916 are real DWARF
fields and 189 are not, so pooled claimed-field precision falls 0.9330 -> 0.9312
while F1 rises on all eight sets
(`docs/features/structmerge/default-on-evaluation.md`). `on` a record states what
one further function proved about it; `off` it states exactly what its own reader
measured, which is the more conservative reading and what every earlier round
measured.

The second limit is the sweep, not the union. The union is minted under a fresh
name and supersedes the thinner record it contains, so every function naming that
record decompiles again -- and the redo is not guaranteed to land on the union,
since the containment bounds that keep a reader of two fields off a record of
five put it out of that reader's reach. What the redo settles on can be weaker
than what it replaces, so `siblings` can leave a function WORSE typed than `off`
does. On e2fsprogs `e2fsck` -O0 (1,908 functions, 18,080 exported variables,
outside the eight layout builds) the value changes 265 variables: 254 are a
record renamed, one function gains a five-field record where it had `void *`,
three fall from `struct_35 */struct_87 *` to `void *`, and `reconfigure_bool`'s
two `char *` parameters become `unsigned long` -- type_match 0.67 -> 0.33 for
that function, and 201.21 -> 200.88 aggregate over the binary at an unchanged 12
perfect functions. With the sweep disabled (`--option protoorder lock`) not one
variable on that binary changes type, which is where the class lives. A
union the factory declines to complete is not part of it: the lookup falls
through to the reader's own claims, exactly as `off` mints them
(`ledger.rs (lookup_or_mint)`, traced by `KUNA_STRUCTMERGE_TRACE=1`).

`tests/stages/structmerge-siblings.xml` is the
two-arm witness. Like the rest of the ledger the merge needs one process holding
the whole program: `kuna decompile` numbers each function's records from
`struct_0` again, and a `--jobs N` worker answers through the shard replay, which
records the layout each request measured and so has nothing to replay for a mint
of a union neither side asked for -- both behave as `off`. The sweep is one pass,
so a union that supersedes a structure whose readers would themselves merge again
can still leave a record with two names, which is the non-transitivity above
rather than a new limit.

**(kuna) One record through a call (`structmerge flow`).** Shape is weak
evidence, which is why the ledger needs its bounds; a pointer passed from one
function to another is not. The caller's argument and the callee's parameter
hold the same object, so their records are one record. With
[`structmerge`](../options.md) set to `flow`, each decompile of a whole-program
callee-first run files the function's summary in the architecture's flow
ledger (`decompiler/crates/kuna-decomp/src/p5_types/kuna_structflow.rs
(record)`): the synthesized record of each parameter, every pointer value passed
unchanged to a direct call with the record it has, every field loaded from a
parameter at a constant offset and passed on, and what each RETURN returns.
After the batch, `kuna_structflow.rs (decide)` joins, through every recorded
call, the value passed with the parameter it lands in -- only where the callee
already types that parameter as a synthesized record. Nothing is newly called a
pointer or a record, so a `void *` sink such as `free` fuses nothing. Two
classes join only where their records agree wherever both claim, the conflict
test `siblings` uses (`kuna_structmerge.rs (shared_claims)`). An edge whose
two sides disagree is dropped, and edges are taken in program order (caller,
call, argument), so the answer does not depend on the decompile order. The
union of a class is minted through the ledger, and a reader takes it only
when the union claims at most four times its fields and eight times its bytes
and lays out the reader's own measured layout field for field. A reader that
hands `&p->member` on to a call, a RETURN or a store keeps its own record when
the union claims bytes there the reader did not, since those bytes are an
object of their own (gnulib `fts_stat` passes `&p->fts_stat` to `fstatat`,
and a `long` another reader measured there would retype the `stat *`). The cap is
looser than the ledger's own (two and four), because the evidence is identity
rather than shape. The convergence sweep then decompiles every function naming
a superseded record again. A function the sweep's line budget does not reach
keeps its protoorder statements, so its callers keep the record it had
(`decompiler/crates/kuna-cli/src/decompile_all/callee_first.rs`).

**(kuna) The members of one record through a call (`structmerge flow`).** A
pointer kept in a member is evidence of the same kind: every load of one member
of one object yields the same pointee. The summary also records every pointer
loaded from a member at a constant offset and passed on, stored or returned,
every pointer stored to a member, and every member whose loaded pointer is
indexed by a value that is not a constant (`kuna_structflow.rs (record)`). Each
class keeps, per member offset, the values its members were seen to hold; the
classes themselves are still the ones the calls built, so a member only adds
pointer members to the unions the calls decided and never joins two classes.
A member is typed (`kuna_structflow.rs (Minter)`, pointees first) when every
pointee lies in one class a parameter belongs to and the record of any other
pointee agrees with that class: it becomes a pointer to the record every
parameter of that class takes, or to the one record of a class with one
parameter record. The member is retyped only where the readers left it a
pointer-width word typed no more strongly than an opaque pointer, left it
unclaimed, or typed it as a pointer to a record of that same class the merge
renamed; the readers that wrote the old name take the union as if they had
written the new one, and `fits` reads a measured pointer to the union as the
union's self pointer. A member whose pointees lie in two classes, or whose
loaded pointer is indexed (an array base), is left alone. A member that points
back into its own class is the union's self pointer, unless every claim of the
class is such a link: that is the `{next, prev}` block an intrusive list embeds
in a larger node, and a pointer to a record of the block's size would retype
every node put on the list. A class no parameter belongs to gives no record,
since a value's record is read off its variable, which may hold other values
too. A member typed over bytes no reader claimed counts against the growth cap
and is dropped where it would put the union out of a reader's reach, and it must
lie within the largest record of its class: a pointer stored past every record
may be a member of the next element of an array of them (`t[1].parent = t` into
a `calloc(3, sizeof *t)`), and typing it would give a 32-byte node self
pointers at 0x20 and 0x40. Over the 24 builds, against `flow` without members,
pointer-member F1 rises 6.0 -> 8.2 at precision 69.1 -> 72.6; of the members
newly typed, 60 point at the record DWARF names, 9 at a record the ledger
shares by shape with the right one, 1 at a record where DWARF declares
`void *`, and 1 cannot be checked.
`tests/stages/structmerge-flow-members.xml` pins that a single-function
decompile under `flow` is `off`'s, and `kuna-cli/tests/structmerge_flow.rs`
decompiles `structnest_x86_64`, where a job's `own` member becomes a pointer to
the owner's merged record and a node's `parent` member the node record's own
pointer.

**(kuna) The record a function returns (`structmerge flow`).** What a function
returns is the object its callers get. A constructor returns the record it
allocated, or a null where the allocation failed, so the value it returns is a
phi, which is no base for `structsynth`. Under `flow` the values behind that phi
-- the results of calls, loaded pointers and the null, and nothing else -- are
measured as one base (`kuna_structsynth/returned.rs (family)`). Nothing is typed
on that measurement alone: it is filed in the summary with every result of a
direct call and what the caller reads of it
(`kuna_structsynth/returned.rs (note_result)`). A function speaks for its result
(`kuna_structflow.rs (speaking)`) where every value it returns is a null or one
the summary names, and it returns a synthesized record, filed a measurement, or
only hands on what functions that speak return. An allocator measures nothing of
what it returns, so its callers share nothing. An error code, a `-1`, a static
object, `&p->member` or an element of an array is not named, and a function that
returns one on some path says nothing. A measurement of one field does not
speak either, since a tag in front of any object looks like that, nor do
pieces of text put together in a buffer (nothing wider than a halfword) or the
head of a vector of pointers to one scalar type (`char **`).

After the calls, the results of each function that speaks join what it returns,
all of them or none (`kuna_structflow.rs (Classes::agree)`): two callers that
read two records of one result say it is memory, not an object, and its return
type is at most the header it measured itself. An integer and a pointer at one
offset agree, here as through an argument, so two callers that differ in no more
share a record with the pointer. The fields a
returned object adds are not counted against the growth cap of a reader the
calls already joined (`kuna_structflow.rs (Spare)`), since a constructor that
fills every field would otherwise put the union out of a thin reader's reach. A
function that returned the object untyped takes the union as its return type
where its own measurement makes a record by the rules for a parameter, or where
a parameter holds the same object, and where no value but the returned ones
lives in the variable it returns.

C reads a call's result at the type its callee declares: once `unsigned int *f()`
is `struct_2 *f()`, the `f(x)[2]` a caller printed is another address and
`long v = f(x)` is not C. Each decompile therefore files whose return type its
printed C rests on (`kuna_structflow/uses.rs (note)`): a result it drops or only
compares with a null rests on none, and one it converts explicitly is right
whatever pointer it is. Under `flow` the sweep
(`decompiler/crates/kuna-cli/src/decompile_all/return_units.rs (converge)`) then
works in units: a function whose return changes, every function resting on that
return, and the same again for each of those that returns the result, an address
made from it or a union of its own. A unit is redone whole or not at all, so the
line budget decides how many functions take a new return, never how many callers
keep the old one. This covers a return the merge only renames, and a bound PLT
stub, which returns what its export does. A redo can move a return nothing
foretold; its readers are then redone with what the budget has left, or the
function and everything printed against it go back to their first bodies.

Over the 24 builds, against `flow` before this, F1 of the returns DWARF declares
as a pointer to a struct or union rises 40.7 -> 48.0 (recall 26.3 -> 32.7,
precision 89.2 -> 89.8), with identification F1 70.1 -> 70.2, layout F1
28.2 -> 28.1 and pointer-member F1 8.9 -> 8.9. On 44 builds it was not tuned on
the same F1 rises 45.6 -> 49.3, 34.9 -> 38.8 and 40.1 -> 43.3 at precision 96.1
or better. Of the returns newly typed against DWARF, two are declared `void *`
and are that record (grep's `Pcompile` and `GEAcompile`), two are `&node->next`
at offset 0 (dpkg's `pkg_files_add_file`), and three share their shape with
another record (bash's `strlist_copy`).
`kuna-cli/tests/structmerge_flow.rs` decompiles `structctor_x86_64`:
`job_new` and `job_open`, which hands its result on, return the record `job_due`
reads, and the caller that wrote a member neither touches writes it as
`v1->field_0x18`; `job_code`, `job_inner` and `box_new` (an error code, a
member's address, a tagged block read as two records) keep their types. In
`structstale_x86_64` callers index a result whose record their reads do not
join, and one whose type follows another function's, and in `structbudget_x86_64`
a function with more callers than the budget covers keeps its return type.

Only a pointer passed or returned unchanged joins: `&p->member` is a record
inside a record. Over the 24 builds only 36 of the 63 member addresses passed to
a parameter with a record pointed at the record DWARF declares there, too weak
to follow. Only parameters and returns are retyped.
The sibling shape rule stays off under `flow`. Like the sweep, the merge needs
one process that decompiles the whole program callee first: `kuna decompile`,
`--jobs N`, `--stream` and `protoorder off|lock` behave as `off`.
`tests/stages/structmerge-flow.xml` pins that a single-function decompile under
`flow` is `off`'s, and `kuna-cli/tests/structmerge_flow.rs` is the end-to-end
witness: `job_run` hands one `struct job *` to `job_name` and `job_due`, which
share one record under `flow` and have one each under `off`.

The convergence is a property of the eager batch (`decompile_targets`,
`decompile_export_targets`). The streaming project export has already written a
body by the time its name could be superseded, so it reports MORE records than
the eager export of the same program: `cp` O2 exports 31 definitions under
`--stream` against 30 eagerly (main: 33 and 33). Each is self-consistent, since
the header prune keeps every definition the document still names. A sharded
`--jobs N` run replays the ledger and ends with the eager batch's names (below).

The structure is **completed before** its pointer is taken, because completing a
structure mints a fresh `Rc` and the merge tests compare high types by pointer
identity. The install itself is `funcdata.rs (vn_update_type_locked)`, which
pairs `Varnode::update_type_locked` with `HighVariable::type_dirty()` — without
the notification `high_get_type` keeps handing back the stale type, and the
printed prototype never changes. The change is signalled by bumping the action's
`count`, the only signal `Action::perform` reads.

Because the ledger lives in the program's `TypeFactory`, `struct_N` is
program-wide under `kuna decompile-all` and `kuna decompile-project`, which load
once; `kuna decompile` spawns one engine per function, so there each function
numbers from `struct_0` again, and so would each worker process of a `--jobs N`
run if it were left to itself. It is not. The decision a lookup takes reads only
data -- the measured layout, its members, the bytes it accessed without claiming,
and the layouts, members and sizes of the structures held -- so
`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs (Replay)`
can take it without a factory: it scans the `struct_<n>` slots as the ledger
does, skipping a name another type holds, calls the same `best_of` and
`keeps_unclaimed`, and mints at the first free slot. A `--jobs` worker records
each lookup a function makes, with a recipe for every field type (a named type
by name and id, a pointer or byte array around its rebuilt element, and the
unnamed unknown a Varnode starts with built afresh), and the
answer its own ledger gave, with the lookup that minted that structure in the
worker. The parent replays the records in target order. A structure is its
members, so when a function's own answers and the serial ones name structures
built from the same members, lookup for lookup and one name for one name
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(renaming)`), the function's text is the serial text with other numbers and
is renamed. A structure minted from its own function's lookup is the common
case: the serial run minted the same members under another number. Every other
function is decompiled again by a worker that has destroyed the structures it
minted itself and every type built on one, installed the replayed structures in
mint order
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs
(install_table)`) and answers each lookup with its replayed name. A named field
type gets a recipe only if the worker's load created it
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/shard.rs (AtLoad)`): a pass
that interns a type the first time a function needs it, as `pebnames` does
`PEB` and `TEB`, leaves it in some workers and not in others, so a structure
with such a field is named by one ordered worker instead. The unnamed unknown
is different. No factory holds it: it is the `Datatype::new(size,
TYPE_UNKNOWN)` skeleton that stands in for `getBase` where no factory is
consulted. A pointer to it still reaches a field type, so every process builds
it identically
(`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(Datatype::is_unknown_placeholder)`), and it travels as itself. A type that
differs from that skeleton in any property, the interned `undefined8`
included, does not pass for it. Without that recipe, one onnxruntime.dll
function whose structure held a pointer to a pointer to the placeholder sent all 5,241
of the image's synthesizing functions to the one ordered worker. In
dxcompiler.dll, nine functions sent 8,989. The parent also
answers the sweep: a structure still answers every layout it answered once, so
the sweep's lookups never mint, and the ones whose answer changes are renamed
or decompiled in the same pool. The synthesized structures of a sharded run are
therefore the eager batch's, name for name -- the batch a pool can run, which on
`decompile-all` means `--option protoorder off`, since the callee-first order
(chapter [04](04-calls-and-prototypes.md)) decides what a function measures and
no worker can see another worker's callees. Chapter [00](00-overview.md) has the
pool's side, including the checks that send a run back to one ordered worker.
The replay exposes its table either by borrow or by consuming ownership. Both
preserve mint order; consuming the replay transfers its existing table allocation
and field recipes without copying them.

The `.h` of a project export lists the minted structures after every other
type, in ascending `N`
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/ledger.rs
(in_name_order)`). The factory's tree orders two structures of one size field by
field and then by the ADDRESS of a field's type, and minted structures always
agree that far on their first field, `field_0x0`; rendered in tree order, the
same serial export of `sort` O2 declared its structures in three different
orders over five runs. A minted structure holds nothing by value but scalars and
byte arrays, and nothing holds one by value. Under `nest` (below) it can also
hold a pointer to another minted structure or to itself, which the forward
declarations at the top of the header already name. So after everything else
is a valid place to define it, and the order is now the same every run and in
every worker.

The synthesized layout is printable rather than only inferable: the P9 option
[`structdefs`](../options.md) prints the definition of every composite a
function's C names reach, so `--option structdefs on --option structsynth param`
puts `struct struct_0 { ... };` — filler members and all — above the function
whose parameter this pass retyped, and carries the same text in the per-function
`types` array of `decompile-all --json`. `structdefs` is off by default, so the
layouts of a default run live in the `decompile-project` header and nowhere in a
function's own text.

**Nested records (`nest`).** Under `param` a field that holds a pointer keeps
the scalar its loads carried, so every read through it is raw offset arithmetic
again: `fmt`-style code that loads `o->in` and reads it three times prints
`v1 = a0->field_0x0; ... (long)*(int *)((long)v1 + 0xc)`. The value `nest` of
`structsynth` (`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/nest.rs
(nest_fields)`) also measures the records the pointer fields of an accepted
record point at. Every `LOAD` of one pointer-sized field is a value of that
field's type, so the dereferences made through all of them are one base's
evidence, merged exactly as `Evidence::record` merges the accesses of one base
(`Evidence::absorb`): the widest access wins, a sign contest stays contested,
and one loop-carried load, index or integer use of any of them declines the
whole field. That evidence is held to the conditions a parameter is. Each loaded
value must already carry `TYPE_PTR` and must not be type-locked. The lattice must
have settled. There must be two distinct offsets, one of them 0, and they must
not be an array's uniform run. What passes is pruned and made dense as a
parameter's layout is, looked up in the ledger like any other layout, and the
field is typed as a pointer to the completed structure the ledger answered. The
nested record is looked up before the record that holds it, so the pointer names
a completed type. This goes at most two records below the parameter. A field
whose loads fail any condition keeps the type it had.

A loaded record is the **same** record when everything it was seen to hold, the
enclosing record also holds: each of its claims at the same offset, width and
type, with the bytes it accessed without claiming laid out alike
(`ledger::keeps_unclaimed`). Then the field points at the enclosing record
itself. `grep`'s kwset `treenext` is the shape: unrolled by the compiler, it
reads `{0, 8, 0x10, 0x18}` of a tree node and the same four fields, with the
same types, of the nodes its `llink` and `rlink` point at, so both links become
`struct_N *` of the node's own `struct_N`. The test runs after the standalone
conditions, so a single word is never enough: `obstack`'s `_obstack_newchunk`
reads the chunk's `prev` at 8 where the obstack keeps an integer word, and its
chunk is not an obstack. Only the record directly holding the field is compared,
since a record two levels up would have to be minted together with the one in
between. A record whose types only nearly agree (an unrolling one level deep
reads the inner node's links as `unsigned long` because they are only passed to
calls) gets a record of its own with the same offsets: correct, but a second name.

A structure that points at itself cannot be completed first, because its own
field names it, and completing a structure mints a fresh `Rc`. The ledger
therefore mints it around its incomplete shell
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth/ledger.rs (mint)`):
`get_type_struct`, a pointer to the shell, then the members. That is the model
a DWARF `struct node { struct node *next; }` already lives with (chapter 01), and
it costs the same thing there: a value loaded through the self pointer has a type
with no members, and every read through it printed as
`*(long **)((long)v1 + 8)`. For a synthesized structure the shell is resolved.
Where a `LOAD` or `STORE` value type is a pointer to such a shell, and the
completed structure of that name is a synthesized one that itself points at that
exact shell,
`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth.rs (resolve_self_pointer)`
gives the pointer to the completed structure instead. It is called from the
propagation edge (`coreaction_infertypes.rs (propagate_load_store)`) and from the
load and store cast tokens of chapter 09. A DWARF forward declaration, or any
other incomplete type, is left alone. A node three links down then reads
`v3->field_0x18`, not `*(uint1 *)&v3[3]`. In the ledger a self pointer is keyed
`SELF` rather than by its pointee's name (`ledger.rs (SELF_KEY)`), so two
self-pointing layouts of one shape are one record whatever each was going to be
called. Every other nested pointer is keyed by its pointee, which makes the
nested record part of the field's identity: two readers that nested different
records at one offset are different records.

Three limits follow. The convergence sweep can mint under `nest`. A reader
decided again after its inner record was superseded measures an outer layout
whose pointer names the survivor, and no structure held answers for that. A
`--jobs` worker records a request whose field points at a synthesized structure
or at itself with no recipe, so such a structure is named by the one ordered
worker (chapter 00). And a loaded value the lattice types as an integer declines
however it is dereferenced. Over ten builds of the campaign corpus that is most
of the field loads that are dereferenced at constant offsets: taking pointer-ness
from the dereferences, and dropping the offset-0 condition for a nested record,
adds 31 nested fields, each a pointer to a structure in DWARF. It is not done
here, because pointer-ness is the one fact this pass does not invent.

**Returned records (`locals`).** Under `param` only a parameter is measured,
so a record a function obtains from a call keeps whatever pointee the lattice
gave it: an allocation it fills in prints as `v1 = (unsigned long *)xmalloc(0x18);
*(char *)((long)v1 + 0x14) = 0x6e;`, and a pointer a lookup returns as
`(long)(int)v1[2] + v1[1] + *v1`. The value `locals` of `structsynth` makes the
value a `CALL` or `CALLIND` returns a base too
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth.rs (is_call_return)`).
Single assignment makes that value the local's only definition, and it is held
to every condition a parameter is: already a pointer, not type-locked, no phi,
index or integer use, two offsets including 0, not an array run, settled
lattice. The peel already stops at a `CALL`'s output, so the evidence is the
same walk. Five conditions are new, and each is about the value rather than
its accesses. A callee declared to return a pointer to something (`char *`,
`struct stat *`) has said what the pointer is, so only a `void *` or unlocked
return is measured.

The value must not end up sharing a variable with anything else
(`kuna_structsynth.rs (copies_alone)`), because a type-locked member decides the
type of the whole variable it is merged into. A copy is merged with what it
copies, a phi input with the phi's other inputs, and a value in address-tied
storage with everything else stored there, so the value declines when it, or a
`COPY`/`CAST` of it, reaches a `MULTIEQUAL` or `INDIRECT` or lands in tied
storage. The return register needs one more look
(`kuna_structsynth.rs (storage_is_tied)`): it is tied as a whole-function local
once merging starts
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs (mark_output_storage_addr_tied)`),
long after this pass has run, whenever a phi writes it. So a value whose storage
overlaps what any live `RETURN` reads, where some varnode overlapping that
return storage is a phi's output, declines too. The match is by overlapping
bytes, not by exact size: an `int` function returns `eax`, the call's result is
the 8-byte `rax`, and `kmod`'s module loader kept one `rax` variable for a name
from `strdup`, its length from `strlen` and a `calloc` record, which the record
type would have declared `struct_N *`. `tar`'s `wordsplit_add_segm` is the same
shape with the status in `rax`. The one phi that counts only at the return's
exact size is a flag web `flagwidth` kept as an `int` (chapter 3): that is the
condition the tie itself applies, and with the option off the web is a rebuilt
`bool` that writes no phi in the register at all, so an openssh `-O0`
`ssh_packet_send2` keeps the record it fills in from `calloc` whether its
4-byte `need_rekey` flag is an `int` in `eax` or not.

A function also has one return type, and every value it returns is typed by it
(`kuna_structsynth.rs (returned_beside_others)`). A record returned on one path
while another `RETURN` returns a different value declines; a constant zero is
the only other value allowed, since it is the null any pointer can be. Without
this, `dash`'s `pipeline`, which returns either what `command()` returned or a
new record, cast `command()`'s result to the record
(`v2 = (struct_6 *)sub_12010();`), and a two-path function returning
`getname()` or a filled-in record declared the name a record pointer.

A base whose every access stores text is a string buffer, however unevenly the
compiler split the copy (`kuna_structsynth.rs (stored_text)`). Text is either
a constant whose bytes are characters (`bytes_text`) or bytes loaded from a
read-only string literal, read back from the image: `tar` builds
`"SCHILY.xattr."` in a fresh allocation as an 8-, a 4- and a 1-byte constant
store, and `cp` fills the tail `mempcpy` returns with an 8-byte and a 1-byte
load of `"CuXXXXXX"`. A literal the heap model re-defines at a call (an
`INDIRECT` on read-only memory) is still the image's bytes. A store of zero is
neither text nor evidence against it, since a record's initializer stores zeros
as often as a string's terminator.

Last, a record ends where this function's accesses end, so a base declines
when a copy of it forms an address at or past that end
(`kuna_structsynth.rs (points_past)`). `sortlines` reads a merge node up to the
byte at 0x54 and passes `&node->lock` at 0x58 to `pthread_mutex_lock`; `mountlist`
keeps `&me->me_next` as its list tail; a message allocation passes its flexible
body. Typed on the accesses, each of those addresses prints as `&v1[1]`, and the
mutex, the tail or the body takes the record's type. `all` is `locals` and
`nest` together.

Globals are not bases, and that was measured rather than assumed. Over the eight
layout builds (`fmt`, `ls`, `sort`, `du` at O0 and O2) thirteen global-RAM
varnodes are dereferenced at two or more constant offsets, and every one reaches
a phi or an `INDIRECT` -- a global pointer is re-read after every call -- so none
passes a parameter's conditions; and a global *record* is not one base in the IR
at all, because each access to it is an absolute address of its own. Recognizing
one is a question about a symbol's extent across functions, which this
per-function action does not see. A pointer loaded from an array element or
from a record's field is left to `nest` and to the array hypothesis.

The class is small, and most of it is not on `type_match`'s surface. The same
eight builds hold 750 ground-truth struct-pointer locals against 816
struct-pointer parameters, but at -O2 a local lives in a register, which
`variables[]` never exports. At -O0 the stack slot a returned pointer is stored
to is copy-propagated away, so `framelayout` exports it from the first
restructure pass, before type recovery starts; `slotptr` (chapter 06) types
such a slot from the value stored into it, which is how a returned record
reaches `variables[]` at all. Of the call-returned values
dereferenced at two or more constant offsets 37 (O0) and 17 (O2) meet a
parameter's conditions. Over 14 builds (`fmt`, `ls`, `sort`, `du`, `grep` and
`tar` at O0 and O2, `find` and `diff` at O2) the locals declared a record pointer
and defined by a call go from 40 to 116. Joined to DWARF at the call site (the
`mov %rax,-K(%rbp)` after the call at -O0, a location list starting at the return
address in `rax` at -O2, the callee's return type failing both), 103 are struct
pointers, none is anything else, and 13 do not join; the claimed fields of the
new records are 173 of 203 exact by offset and width (0.852, against 0.862 for
parameters; the misses are merged byte stores such as `mode_change`'s
`op`/`flag` pair and a union member measured at its first word). Parameter
layouts do not move (claimed-field precision 0.8622 and recall 0.0666 in both
arms, nesting unchanged) and the headers carry 539 structures instead of 500.

**The default is `locals`.** Flipping it moves no datatest assertion
(675/675) and no stage assertion of another feature (1306/1306; the only new
keys are `tests/stages/structsynth-locals.xml`'s, whose first pass pins
`param`), and `make test-cli` is 221/221. The 444-slice typesweep is 1,472
perfect in both arms (aggregate 3,773.19) with no function better or worse and
no function's scored variable count changed. Of its 65,377 scored decisions
708 differ only in `struct_N` numbering and 95 change type: each is a -O0 stack
slot a returned record is stored to, `undefined8`, `long *` or `int8 *` under
`param` and `struct_N *` under `locals`, and in every one DWARF names a struct
pointer (44 `hash_entry *`, 9 `predicate *`, 8 `group *`, 7 `dev_ino *`,
6 `passwd *`, ...). None replaces a correct pointer; the pinned metric scores
them the same in both arms because it compares pointee names. Over 29 binaries and 12,939 functions (x86-64
coreutils `fmt`, `ls`, `sort` and `du` at O0 and O2, `grep`, `tar` and `gzip` at
O0 and O2, `find` at O0 and O2, `diff`, `sdiff`, `cp`, `bzip2`, `useradd`,
`dash`, `crond`, `kmod` and `xmlwf` at O2, `diff3` at O0, `sort` at
O2-noinline, and the ARM32 `chibios` and `freertos` at O0) 872 functions change
against `param`: 769 only in `struct_N` numbering, because a returned record is
minted between parameter records; 83 are the same statements with each access
through the returned pointer respelled from its byte offset to a field, every
declaration that changes being a pointer that became a record defined by one
callee's result (checked by a classifier that compares declarations and casts,
not only bodies); and 20 were read. In 15 of those the record gets a register
variable of its own where `param` had merged it with an unrelated value of the
same primitive pointer type (gnulib's `transfer_entries` kept the bucket and
the new entry in one variable; the source has two), so the function declares
one more local (`ls`'s `print_dir` two); 4 are `find` predicate records whose
name field holds a string literal; one is a local typed `void *` because it is
stored to a `void *` field. No function's control flow, call sequence or
argument count changes, and of the 27 return types that move 24 are struct
pointers in DWARF, two return a record behind a `void *` handle and one builds
a `Cell` whose DWARF type sits on an inlined abstract origin.

Serial whole-binary `decompile-all` time (interleaved min-of-15 against `param`
over `fmt`, `ls` and `sort` at O2 and `bash` O2, on a machine shared with other
work) moves by -8.2% on `fmt` (its median by 0.0%), -1.3% on `ls`, +3.4% on
`sort` and +1.2% on `bash`, inside the +5% budget. `sort`'s output is identical
in both arms, and an A/A control, a second `param` arm interleaved in the same
run, reads 6.7% slower than the first with `locals` between the two, so its
delta is the machine's noise rather than work this value does.
A sharded run keeps pace because a function asks for its widest layout first
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_structsynth.rs (synthesize)`).
A returned record and a parameter of one function are often two layouts of one
object, and when a later lookup's layout contains an earlier one, the function's
own ledger supersedes its earlier answer, which a `--jobs` replay cannot
reproduce, so the pool sent every function with a synthesized structure back to
its one ordered worker: tar O2 `decompile-all --jobs 8` took 26.0 s against
15.2 s under `param`. Asked widest first, a later layout never contains an
earlier one, the pool renames in place (on tar O2, 109 functions renamed and 10
decompiled again, against 100 and 9 under `param`), the output is identical to
the serial run with `--option protoorder off`, and `--jobs 8` takes 15.4 s
against 15.0 s under `param` (interleaved min-of-11). Parameters alone keep the
order `param` always had.

**`param` was the first default.** Flipping it on moves **no** datatest assertion
(675/675). In `tests/stages` it reaches four assertions of other features, each
the intended rendering of a pointer input: `PEBNAMES-X86 #6`/`#8`, where the
FS-segment base of an SEH-linking function that `pebnames` leaves untyped becomes
a two-member `struct_0 *` (`v->field_0x0` for the registration link, `v->field_0x30`
for the PEB pointer, the same byte offsets `v[0xc]` spelled before), and
`ELFMAIN #1`/`#2`, where `elfmain off` leaves the entry's argument vector untyped
and the pass would read `argv[0]`/`argv[1]` as a two-field structure; that pass
pins the upstream form with `option structsynth off`, since an array of `char *`
is not a record. Over a 14-binary, 5,610-function `decompile-all` sweep (x86-64
coreutils, findutils, grep, gzip, bzip2, diffutils and tar at O0 and O2, and two
ARM32 firmwares) 483 functions change. 350 of them are the same statements with
each parameter access rewritten from its byte offset to a field; the other 133
were read by hand, and every one is a consequence of the pointee type rather than
a change of meaning: an index rescaled to the structure's size or spelled past its
end (`&a0[1].field_0x8`), an `undefined1` filler array decaying to its address,
constant byte stores merged into one store of the field's width, a load folded
into its use or a sum held in a temporary, a local taking the pointer type of the
field it was loaded from, a literal respelled for the field's signedness, and one
return block the structurer now duplicates (`findutils` `find` O2 `sub_f620`, whose
remaining `goto label_f752` keeps its label). No function in either arm has a
`goto` whose label is missing, and the 311 structures of eight serial project
exports compile with every `offsetof(struct_N, field_0xK)` equal to K.
Whole-binary `decompile-all` time moves between −3.4% and +2.9% (interleaved
min-of-15 over `fmt`, `ls` and `sort` at O2 and the 1.3 MB `bash` O2), against a
+5% budget.

**`nest` stays opt-in.** Against `param` on the same build it moves no datatest
assertion (675/675) and no stage assertion of any other feature (the only new
keys are `tests/stages/structsynth-nest.xml`'s, whose first pass pins `param`).
Over 15 binaries and 7,819 functions (x86-64 coreutils `fmt`, `ls`, `sort` and
`du`, findutils `find`, grep, gzip, bzip2, diffutils `diff` and tar, and the ARM32
firmwares `chibios` at O0 and O2-noinline and `freertos` at O0) 93 functions
change. 86 of them differ only in `struct_N` numbering, because a nested record is
minted before the record that holds it. The other 7 are reads respelled through
the nested record, together with two effects of the new pointee type: one local
that no longer shares a declaration with a word of another type, and one byte
address held in a temporary that its compare and its store both use. No control
flow moves, and nothing on ARM32 changes. The 444-slice typesweep is 1,349
perfect in both arms with no function better or worse, the TRex score is
unchanged, and 487 structures over ten project exports compile with every
`offsetof` exact. Serial whole-binary `decompile-all` time moves by −1.7% to −5.0%
against `param` (interleaved min-of-15 over `fmt`, `ls` and `sort` at O2 and `bash`
O2). What keeps it off by default is the sharded run. A structure with a nested
or self field has no recipe another process can rebuild, so `--jobs` names every
function with a synthesized structure in its one ordered worker, where `param`
renames most of them in place. `decompile-all --jobs 8` on tar O2 takes 26.0 s
under `nest` against 15.9 s under `param`, with output identical to the serial
run either way. Giving the shard protocol a recipe for a field that points at
another request's structure, or at its own, is what would make `nest` a default
candidate.

The cost is on decbench's `type_match`, and it is accepted: the metric compares
pointee spellings by name, so a synthesized `struct_0 *` can never intersect a
ground-truth `WORD *`, and over 444 slices the flip is worth −1 perfect function
(959 → 958) and −0.05% of the aggregate. Every decision it moves off a match is
a real false positive of one shape — a buffer of primitive elements the array
rule does not recognise: `factor`'s GMP limb arrays (`__uintmax_t *`, read at
offsets 0 and 8, two pointer-sized elements the uniform-run rule keeps as a
record) and `shred`'s seven-byte `char *` name buffer (stores of 4, 2 and 1
bytes). The other 1,295 decisions it touches were already misses: a
`struct_N *` where the ground truth names the aggregate (`Hash_table *`,
`stat *`, `fileinfo *`, …), which a metric that credits an anonymous structure
against a named one would count. The pass is not a member of any `--mode` preset
list: `reliable` is the shipped defaults, so it synthesizes `locals`;
`aggressive` inherits the default rather than pinning a value below `all`;
`fast` changes discovery only.

Type facts are *consumed* back into the graph by the typerecovery rules: the
`oppool2` pool (`decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_5.rs
(RulePushPtr, RuleStructOffset0, RulePtrArith)`) materializes PTRADD/PTRSUB
member access from pointer types, and `ruleaction_6.rs (RulePtraddUndo,
RulePtrsubUndo)` in the main pool reverts them when the types they were built
from degrade — the visible ping that the 7-pass ceiling exists to bound.

A variable-length record (a struct ending in a flexible array member, which
chapter 00's C grammar declares, and the TEB/PEB layouts) has no multiples:
`AddTreeState` sizes it 0, so an indexed read `p->data[i]` becomes a PTRSUB to
`data` plus the scaled index, whatever the element's width. The PTRSUB test
`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(Datatype::is_ptrsub_matching)` therefore takes any multiplier for such a
record. Refusing one at least as large as the record, as it does for a fixed
record, let `RulePtrsubUndo` remove each PTRSUB that `RulePtrArith` rebuilt,
without end: `struct { int n; int data[]; }` read at `data[i]` never finished.

### An object's first word is its vftable (`kuna_vftabletype.rs`)

(kuna `vftableshape`, off by default, PE only.) The analysis recovers the
vftables of an image built without RTTI (01-program-prep, `vftableshape`).
`decompiler/crates/kuna-decomp/src/p5_types/kuna_vftabletype.rs (Plan::of)`
finds the objects of a function whose first word points at such a table, and
inference gives that word a type, so a virtual call prints through a slot:

```text
  (**(void (**)(struct_1 *,int,unsigned int))(a0->field_0x0 + 0x10))(a0,a1,a0->field_0x10);
  (*(void (*)(struct_1 *,int,unsigned int))a0->pVftable->slot_0x10)(a0,a1,a0->field_0x10);
```

An object is a value and a constant offset from it. Its first word is typed when
the function shows one of these:

- it loads the word, loads a slot through it and calls that slot with the object
  itself, adjusted or not, as the first argument;
- it stores a recovered table's address in the word at offset 0 of what a pointer
  points at, as a constructor does.

That a recovered table holds the function is no evidence of what its `this`
holds. A callback in a table runs on the context it was registered with
(`c->ops->flush(c->ctx)`), whose first word may be another table or a pointer to
plain data.

Every read has to agree. The object keeps what it prints with the option off when
a slot read through the word is neither called nor compared with a function's
address, when the word is read past the longest recovered table, between slots or
at a computed index, or when the function writes through it, calculates with it
or accesses a part of it. So does an object of a structure whose members debug
information or a header declares, also where a union holds the pointer to it, so
that `m.u.stream->lpVtbl->Read` keeps its name. And so does an object in the
frame: its first word is a stack variable, whose slot another scope's object may
take over.

The type is one record for the whole program, `vftable_t`: as many code pointers
as the longest recovered table has, named `slot_0x<off>`. It names no table and
no class. Which table the word holds changes while an object is built, destroyed
or replaced by another in the same storage, and a function that reads the word
need not show it. A C structure of callbacks that is called with the object
holding it (`f->ops->close(f)`) is the same thing in machine code and prints the
same way. An object the function only passes on gets no type.

In a program built with Control Flow Guard the target of an indirect call goes to
the guard's dispatch pointer in `rax`, which is no argument register, and kuna
prints the call without it: `(*guard)(a0,3)`. Where a value loaded from a table
happens to be in an argument register as well, it prints like an argument, and
`c->fn(c, c->cfg->limit)` prints the same way with a word of plain data there
(`(*guard)(a0,*(*a0 + 8))`). The two cannot be told apart, so an argument is never
taken for the called slot, and such a call stays raw.

The type stays on the loaded words, and on copies and merges of nothing but such
words (`Plan::spread`, `crossing`). A word that is also copied to a stack slot or
merged with another value has no type, because the two may print as one variable
and the other value may be an object. Inference does not carry the type through a
copy, a comparison, a call or a load, and types an object without a record as a
pointer to a plain word: `vftable_t **` would make tables of its other fields.
For the same reason `elemptr` does not take the vftable pointer, or the address of
a table stored in it, as the element of an indexed object (`kuna_elemptr.rs
(element_type)`).
Nor does a loaded word become an object by value, which the record of an object
with no other field is as wide as.

The record is told by a flag on the type, not by its name, so a structure of the
program's own called `vftable_t` is an ordinary one, and where the program has
one the analysis declares no record.

`structsynth` names the field `pVftable` (`pVftable_0x<off>` for a later base),
and synthesizes a record for an object whose vftable pointer is the only field
the function reads. A parameter's record can come from a callee that treats the
word as a vftable pointer where this function reads data through it.
`kuna_structsynth.rs (release_mistyped)` takes such a record off the base.

A record can be shorter than its object. An access behind it would print as a
member of a second object, `a0[1].pVftable = 0`, where the word may hold
anything. So no array element is made of a constant offset behind a record with
a vftable pointer (`addtreestate.rs`, `crossing`), and the access keeps its
plain address, `(long long)a0 + 0x40`. `release_mistyped` takes off a record
that another function gave when such an access falls on its vftable pointer, at
a constant offset or at a variable index that steps by whole records: a
constructor that fills an array member in a loop stores numbers, not
`a0[v1 + 1].pVftable`. An access to another field does not count, nor does a word
that is a vftable pointer by its own evidence. So an array of plain structures keeps its
record, `a0[a1].field_0x8`. An array of objects with other fields does too where
each element's first word is only read through as a table, even if the call does
not show its object. A record that only the
vftable pointer is the reason for must reach the last offset the function
accesses, or it is not made. An array element made before the pointer had its
type stays, so an address that the function passes on may print as `&a0[1]`, or
as `(long long)&a0[1].pVftable + v1` with a variable index, and a counter that
shares its variable with an object as `(long long)&v1->pVftable + 1`. None of
these reads or writes the word. Where a constructor clears two members with one
wide store and then sets the first, no field can hold the store, and `prune`
keeps the member under it: `a0->field_0x8 = a1`.

Every class has a vftable pointer, so it is no typed pointer when the ledger
decides whether two layouts are one record (`ledger.rs (key_of)`).

A slot holds a different method in each class's table, so `calltargettype`
declares it with no type and each call through it keeps its cast.

### A rounding user op takes and returns a float (`kuna_roundingops.rs`)

p-code rounds a float to an integral float only toward minus infinity
(`FLOAT_FLOOR`), toward plus infinity (`FLOAT_CEIL`) and to nearest with ties
away from zero (`FLOAT_ROUND`). A processor spec lifts the other roundings to
user ops named after the C library functions they compute: `FLOAT_ROUNDEVEN`
(ties to even, `roundeven`), `FLOAT_TRUNC` (toward zero, `trunc`), and
`FLOAT_RINT` and `FLOAT_NEARBYINT` (the current rounding mode, with and
without the inexact exception); chapter 02 gives the AArch64 instructions
that use them. A CALLOTHER carries no type, so
`double g(double x, double y) { return rint(x) * y; }` printed its parameter
as `unsigned long` and the product through a bit-reinterpreting union.
Type inference and the cast pass's local type queries give the result and the
one operand of a CALLOTHER whose user op has one of these names the float of
the Varnode's width, as they do for `FLOAT_ROUND`
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_roundingops.rs
(output_type, input_type)`). The user-op ids are resolved by name once per
program, and a width the processor has no float format for (AArch64 half
precision) keeps the untyped default. Such a CALLOTHER is a pure function of
its operand, so dead-code removal deletes it once its result is unused
instead of keeping it as a call statement (`is_pure_call`, read by
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionDeadCode)`): a vector rounding whose other lanes the function never
reads prints only the lanes it uses. Two such ops are never merged, and a
constant operand is not folded. This is a correction, not an option: the ops
compute on floats by definition.

### A value returned in a float register is a float (`kuna_floatreg.rs`)

A calling convention that reserves registers for floating point makes the
register the declaration of what a function returns there: a value returned in
`xmm0`, `s0` or `ST0` is a float of that register's width. The fold above hears
nothing of it when the value is only moved -- a constant, a float callee's
result handed back -- so the value was typed an integer, and every caller that
used it as a float printed `(float)f()`, which C evaluates as a conversion of the
bits' integer value. On a Cortex-M4F the `nanf` crazyflie's libm calls loads
0x7fc00000 into `s0`; it printed `unsigned int sub_80049bc(void) { return
0x7fc00000; }`, and the error path that returned it printed `(float)sub_80049bc()`,
which is 2143289344.0 where the machine returns a NaN.

This is a correction, not an option.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_floatreg.rs (float_register_vote)`
supplies the candidate in `build_localtypes`, after every other vote, for a 4-,
8- or 10-byte Varnode that is not type-locked, whose fold says no more than an
integer or raw bytes, and that a RETURN reads from a float-class entry of the
model's output list (the output not locked: a declared prototype says what it
says). Float-class is the entry's `metatype="float"` in the compiler spec, so a
soft-float convention, which has no such entry, is untouched, and a 16-byte
`xmm0` value (a vector, two packed floats) is never a float. An x87 register
(`ST0`, a 10-byte entry) holds a float only whole: an 8-byte piece of it is not a
`double`, and x86-64 code that falls into padding decoded as `fldz` once printed
`double sub_20fea(..) { ... return 0.0; }` for openssh's `sshbuf_put_cstring`.
An entry narrower than a `double` -- ARM hard-float's `s0` to `s15`, where a
`double` is a join of two of them -- holds a whole float only when the function
never uses the pair whole (`kuna_floatreg.rs (pair_used_whole)`): no op other
than a call's, a return's, an INDIRECT or a MULTIEQUAL reads or writes one value
spanning both halves. The pair is checked when the function's calls are linked
(`kuna_floatreg.rs (note_float_pairs)`, from `ActionFuncLink`), before any fold
can remove the write: `vldr d0, [pc]` loads a `double` whose `s1` half dead-code
removal drops once the constant is folded, and what is left in `s0` is not a
float.

What a function receives is not voted. Its callers decide what they pass, and a
function that only hands its parameter on or back cannot see them:
`float pass(float x) { return x; }` typed so, `pass(p[1])` of an `int *` converts
the integer by value where the machine hands its bits to `xmm0`, and a Cortex-M4F
`putf2(float x, ...)` that moves `s0` into `r0` for `put3(u32, ...)` printed
`put3(a0,..)` of a `float a0`, storing 1 where the machine stores 0x3fc00000.
So the candidate is refused when the value's family (every Varnode joined to it
by copies, casts, phi-nodes and INDIRECTs) holds one of the function's inputs.
It is refused where `protoorder` refuses a callee's float vote (chapter 04;
`decompiler/crates/kuna-decomp/src/p4_calls/kuna_protoorder.rs (input_refuses)`):
an integer op computes with the family, it is stored, pieced together or taken
apart, handed on anywhere a float would print as a conversion, or read from or
written to a global. A global has one declaration for every function, and
another function may read it as an integer: `float gi_as_f(void) { return gi; }`
beside `int use_gi(void) { return gi + 1; }` has no declaration of `gi` under
which both print what the machine computes, so `gi_as_f` stays `unsigned int`, as
does a float constant x86-64 loads from `.rodata` (`return dat_20f8;`).

It is refused where the family crosses a call as anything no declaration or
recovery makes a float (`kuna_floatreg.rs (crosses_a_call_as_other_than_a_float)`):
handed to a parameter that is not a float -- by the call's declared prototype,
or by the type the callee's own decompile stated or recovered for the parameter
at that position (`kuna_protoorder.rs (reads_a_float)`) -- or produced by a call
whose return is not one: a locked output, the return the callee's decompile
stated to `callrettype` (even where this caller withdrew the statement), or the
float return `voidret` recorded for it (`kuna_floatreg.rs (call_returns_a_float)`).
A call the function cannot see the other side of refuses as well. `absf`
computes on the bits with `andps` and returns `unsigned long`, and a wrapper
voting float printed `return (float)absf(a0);`, a value conversion. It is
refused for a value loaded through a pointer the function also moves integers
through at the load's width (`kuna_protoorder.rs (moves_integers_beside)`): the
float would type the pointer, and `p[1] = p[0] + 1` beside `return *(float *)p;`
printed `a0[1] = (float)((int)*a0 + 1)`. And every constant the family's copies
and joins take in must spell exactly (`kuna_floatreg.rs (spells_exactly)`): the
printer spells every NaN `NAN` or `-NAN`, which compile back to the canonical
quiet NaN, so a NaN with any other payload, a signalling NaN included, refuses,
which is what keeps a literal-pool `vldr s0` of 0x7fc00123 its bits.

A mask that flips or clears the value's sign bit is a float operation on it
here, not an integer one (`kuna_protoorder.rs (signed_refuses)`, the same
refusals read with `kuna_protoorder.rs (sign_manipulation)` as a float op): an
`INT_XOR` with the sign bit of its width is a negation and an `INT_AND` with
every bit but the sign is a magnitude (upstream's
`TypeOp::floatSignManipulation`). x86 has no other way to negate a float, so
`float neg(float *p) { return -*p; }` is `movss xmm0,[rdi]; xorps xmm0,[mask]`,
and once the mask is a constant (chapter 03) the value returned is `*a0 ^
0x80000000`; it printed `unsigned int neg(unsigned int *a0)`, returning in
`eax`. The value the mask reads must take the float too, since the type passes
carry it through the mask both ways, so each such operand is refused like the
returned value itself (`kuna_floatreg.rs (signed_operand_refuses)`, four masks
deep): a function input, a value that crosses a call as no float, or a load
through a pointer that moves integers refuses the vote. Where it holds the
function returns a float or a double, the operand's pointer becomes a `float *`
or `double *`, and `RuleFloatSignCleanup` prints the mask as `-*a0` or
`ABS(..)`. A mask over a float input is left to `floatbits` (above), which
types the input with the return.

One of `protoorder`'s refusals gives way here: the one for a value loaded
through a frame address, which refuses every callee vote because the type
would reach the frame through the load's pointer. A function that returns such
a value in a float register returns a float whatever its frame holds. GH-1969's
`float get3(void *s, unsigned i) { double d = *(double *)((char *)s + 0x108);
return ((float *)&d)[i]; }` spills the double and picks one half of it with
`movss -0x8(%rsp,%rax,4),%xmm0`, and it printed `unsigned int get3(..)`, which
returns in `eax`. So the refusal is lifted
(`decompiler/crates/kuna-decomp/src/p5_types/kuna_framereload.rs (reloaded_float)`)
where the frame load is all that refuses: every member of the value's family is
a copy, a join or a load through the frame, none in the frame itself, and each
is read only by copies, joins, float ops and a RETURN in a float-class
register. The frame memory the load reads must also hold floats
(`kuna_framereload.rs (frame_holds_floats)`). That memory is the frame Symbol
the load's base offset falls in (the restructure lays one out before every type
pass) together with the load's own bytes. Every Varnode over it, and every
other value a frame pointer loads from or stores into it, must be made and used
as a float is (`kuna_floatreg.rs (only_moved_as_a_float)`) and be no narrower
than the load. An integer computed into one element (`unsigned v[2] = {x + 1,
y * 3}` reloaded as a float, or a second index reading an element as an `int`)
would print as a union pun, and the array would split into scalars the index
reads past. A `double` array copied in four-byte pieces would split the same
way. A frame pointer is any value computed from the stack pointer, whatever
the arithmetic: AArch64's `bfi` ORs the scaled index into the frame base, and
an integer stored through such an address counts like any other. And no call
may be handed a pointer into the memory, since it holds whatever the callee
writes: `int fd[2]; pipe(fd);` read back as a float would retype the array a
declared `int *` fills. Where it holds, the float reaches the frame through
the load's pointer: `float f3(float *p, unsigned i) { float v[2] = {p[0],
p[1]}; g(); return v[i & 1]; }` prints `float f3(float *a0,..)` over a
`float v1[2]`, and the spilled double of `get3` keeps its own type and is read
through a `float *` cast. Nothing in the rule is x86's: AArch64's `ldr s0` from a frame array takes
it the same way.

The function returns one type in the register, so the candidate for one
RETURN's value answers for every value a live RETURN hands back in that slot
(`kuna_floatreg.rs (returned_beside)`): each is checked as above, and a constant
returned as it is must spell exactly. `if (k) return packed.f; return 0.0f;`
compiles to a `ret` on each path; the constant alone voted a float, and the
global on the other path became one with it (crazyflie's packed-field getters,
`ldr.w r3, [r3, #7]; vmov s0, r3`).

An import stub's jump through its slot (`jmp *nanf@GOT`, recovered as a
`CALLIND` whose result the stub returns) is typed the stub's own return when that
is a float (`kuna_floatreg.rs (jump_result_type)`, the call's output local type):
the stub's declared `double strtod(..)`, or the float its register makes it, the
jump's own result standing for what the stub returns. Untyped, the stub printed
`v1 = (float)(*dat_4018)();`, converting what the target handed back.

The type then becomes the function's return type (`ActionOutputPrototype`) and
reaches callers through `callrettype`. One declaration serves every caller, so
where a caller keeps the float result as anything else -- holds it in an
integer, converts it, hands it to an integer parameter, stores it through an
integer pointer, or returns it as an integer -- `decompile-all` withdraws the
vote on that function's return and decompiles it and its readers again
(`voidret`'s withdrawals, chapter 04; `Funcdata::kuna_float_return_withdrawn`,
read by `kuna_floatreg.rs (returned_in_a_float_register)`), and the function
returns the integer it did before. A function whose own return then converts the
voted value from the type its body reads it as does the same. Over the 45-binary
cast corpus (20,230 functions) it changes 13 return types to a float: the
`strtod`, `modf` and `atof` import stubs and tail's `strtod` wrappers. On 40 other
binaries (41,282 functions, most of them ARM hard-float firmware: crazyflie,
betaflight, cleanflight, nuttx, libopencm3's `mandel`) it changes 110. Implicit
conversions between an integer and a float -- an argument of the other class
than the parameter the listing prints for it, an assignment of a call result of
the other class, a return of the other class -- stay 910 on those 40 binaries,
none new, and go from 15 to 18 on the cast corpus: find's
`get_relative_timestamp` now receives its `double` in `xmm0` (`modf`'s
declaration shows the body multiplying it), and the three callers that never
set that register pass one argument too few, which the counter reads
positionally.

### A parameter passed in a float register is a float (`kuna_floatreg.rs`)

The register declares a parameter the same way: one the convention passes in a
float-class register is a float of that register's width. `void fs(int *p,
double b, double *q) { *q = b; *p = 1; }` only stores `b`, so the fold left it
raw bytes, `ActionInputPrototype` copied `unknown8` into the prototype, and the
printer spelled it `unsigned long`: `void fs(unsigned long a0,unsigned int
*a1,unsigned long *a2)` declares an integer the convention passes in `rdi`
where the machine reads `xmm0` (`d0` on AArch64, `fa0` on RISC-V), and a
`float` parameter printed `unsigned int` the same way. Only arithmetic made one
a float: `*q = b + 1.0` printed `double`.

This is a correction, not an option.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_floatreg.rs (float_input_vote)`
supplies the candidate in `build_localtypes`, beside the return vote, for a 4-
or 8-byte input Varnode that is not type-locked, of a function whose inputs are
not locked, whose fold is raw bytes (an integer fold is evidence and stands),
and whose storage is a float-class entry of the function's own model's input
list, under the whole-pair test above for an ARM `s` register. The type is
`double` for 8 bytes and `float` for 4, and `ActionInputPrototype` carries it
into the prototype.

The candidate stands only where every Varnode of the value's family is made and
used the way a float is (`kuna_floatreg.rs (only_moved_as_a_float)`): copied,
joined or cast; stored or loaded through a pointer, unless the function also
moves integers through it at that width (`kuna_protoorder.rs
(moves_integers_beside)`); computed with by a float op; the result of a call
that returns a float; another input in a float register; or handed to a call
that reads a float there -- by declaration or the type the callee's decompile
stated -- or that passes the argument in a float-class register and reads it as
nothing else. The register asked is where the call passes the argument (the
recovered `final_input_storage`, else the declared parameter's), not where the
value lives: copy propagation leaves a Cortex-M4F `putf2(float x, ...)` handing
`s0` itself to `put3(u32, ...)`, which receives it in `r0`, and a float there
printed `put3(a0,..)` of a `float a0`, storing 1 where the machine stores
0x3fc00000. Anything else refuses: an integer op on the bits (`movq
%xmm0,%rax; sar $63`), a use as an address, a call that takes the value in a
general register or as an integer. That code reinterprets the bits, and a float
vote would carry the float into its integer side; the parameter keeps its
integer type there.

Three more uses refuse, each for a reason the return vote above gives. A return,
in any register: what a function hands back of what it received is its
callers' to type (`float pass(float x) { return x; }` stays `unsigned int`),
and a float there would become the function's return type, which `voidret`
withdraws, with any return its callers forced, as soon as one caller keeps the
result as an integer. A global, unless a symbol declares it a float of the
value's width: a Varnode of the default data space, or a load or store through
a pointer built from a data-space constant (`kuna_floatreg.rs
(addresses_a_global)`, an element of a global array included). A global has one
declaration for every function, and `void set_gi_bits(float f) { memcpy(&gi,
&f, 4); }` beside `int use_gi(void) { return gi + 1; }` has none under which
`gi = a0` of a `float a0` stores what the machine stores. So `void fy(int *p,
double b) { gd = b; *p = 1; }` printed `fy(unsigned long a0, ..)` from this
function alone: deciding that a global is a float takes evidence from the whole
binary, not from one function that writes it. That evidence is what
`floatglobals` gathers (the next section); a global it finds is accepted here.

The type is the register's, not the source's: an SSE-class `struct { float x, y;
}` that x86-64 passes in `xmm0` prints as one `double`, in the register the
machine uses, where `unsigned long` moved it to `rdi`; AArch64 and RISC-V pass
the pair as two floats and it prints as two `float`s. A declared prototype
(DWARF, a signature) locks its inputs, which the candidate leaves alone. The
parameter order is unchanged: the trial order is the compiler spec's `pentry`
order, which lists `xmm0`..`xmm7` before `rdi`, so `fs` prints `void fs(double
a0,unsigned int *a1,double *a2)`, and since SysV assigns the two classes
independently, either order passes the same registers.

A recovered parameter is a vote, not a declaration, so the cast pass measured
nothing against it, and a caller that hands such a parameter what is not a
float printed it as it was, which C converts by value. Two rules keep the
callers in step. An untyped read of read-only memory passed in a float register
to a parameter that prints as a float of the read's width takes the float type
(`kuna_floatreg.rs (argument_vote)`, a vote of `call_input_type_local` after
`protoorder`'s): x86-64 loads a `double` literal from `.rodata`
(`movsd dat_2018(%rip),%xmm0`), and `fa(dat_2018,&gi)` reads it as the double
the source passed. The vote holds only where every other use of the read, and
of the INDIRECTs that carry it across calls, is one a float has. Any other
argument that prints as an integer -- integer evidence, or raw bytes no vote
settled, a word read out of a packed frame or a writable global -- gets a cast
requirement instead (`kuna_floatreg.rs
(argument_requirement)`, from `declared_input_type_local`, after the variadic
one, `kuna_varargfloat.rs (argument_requirement)`): when the callee's parameter
at that position is not type-locked but prints as a float -- the type the
callee's own decompile stated, of the argument's own width
(`kuna_protoorder.rs (float_read_width)`) -- and the call passes the argument in
a float-class register, a 4- or 8-byte argument whose printed type is an
integer (`kuna_varargfloat.rs (integer_bits)`, the test the variadic
requirement makes), or that is the result of a call whose callee returns no
float (`kuna_floatreg.rs (result_of_a_non_float_call)`: a getter of a raw global
prints `unsigned int iget3(void)`, and `use(iget3(),..)` into a `float`
parameter converted the bits), requires the float of its width, and the cast
prints as a
reinterpretation of the bits (`kuna_bitcast.rs`): `fmov s0,w8` after an `eor`
prints `sink(((union { unsigned int from; float to; }){ .from = ((unsigned int
*)a0)[1] ^ 0x80000000 }).to,2.0,a1)`. A NaN constant no literal spells gets no
requirement. The requirement holds as well for a parameter arithmetic already
made a float, whose callers converted the same way: crazyflie's newlib `sinf`
hands `sub_8004afc` the reduced argument out of a stack slot it types `unsigned
int` (`vldr s0, [sp]`), and printed it converted.

### A global the program only moves through float registers holds a float (`kuna_floatglobals.rs`)

The float votes above refuse a global because one function cannot see how the
others use it. Option `floatglobals` (default on) asks the whole program. A
vote asks only once everything else it checks has held, so the question is put
only where its answer decides the vote: a global -- a data-space Varnode, or a
load or store through a constant address -- is then the one objection left.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_floatglobals.rs (float_only)`
takes the float only where the function's own code agrees, which the whole-program scan below can miss
but the decompiler cannot (`kuna_floatreg.rs (moved_as_a_float_here)`): every
Varnode of the global's storage must be the whole global, every value written
there must come from a float operation, a float-class register (an input, or a
call's result), memory or a constant that spells, every value read there must
reach, through copies and joins, only float operations, stores of its bits and
float-class registers of calls and returns, and every load and store through
a constant of the global's address, or through a pointer formed from one, must
leave the global alone or move it whole as a float (`used_as_an_address`).
The walk follows each pointer through copies, casts, joins and additions,
keeping the address it holds while only constants move it: an access at a
known address that overlaps the global must be the global's own, at its width,
of a value moved as a float, and one beside it is no access of it. An index, or
a join of two addresses, leaves the pointer able to reach any element, so every
load and store through it must move a float of the global's width: `g7 =
((long *)&gd)[i] + 1` beside `gd = b` reads `gd`'s bits as an integer when `i`
is 0, and a float there printed `(&gd)[a1]` as a double element converted to
`long`. A global its Symbol declares a scalar (the Symbol is no larger than the
global) refuses any index, since one reads past it; a global inside a larger
Symbol (an array element, a structure field) has every constant of that
Symbol's extent walked the same way, so `((long *)hist)[i]` refuses a float
for `hist[2]`; a global no Symbol sizes (a stripped image) is indexed from like
an array element. The global's own address, or one a constant moves it by,
handed to a call or stored can read it as anything and refuses; a pointer only
an index reaches, handed on, is no read or write of the global by the function
itself (Cortex-M firmware passes `&s.arr[i]` formed from the address of `s`'s
first field). A constant below the global that no Symbol joins to it is
another global's address, and an index from it is not followed: on a stripped
image `((long *)&gs)[i]` beside `gs.d = b` takes the float for `gs.d`, and
prints the index as raw address arithmetic, with no conversion. The constants
are found through the function's own index of them. The walk runs only for a
global the scan found float-only, or while the scan is still to be taken, and
one type-inference pass (`ActionInferTypes`) keeps its answer per global
(`with_moved_memo`): the pass only types Varnodes, and the walk reads the
function's ops, constants, prototypes and the global scope, none of which it
changes. Protoorder's family vote asks the same global for every call argument
it weighs, so without the memo crazyflie walked one global's uses ten thousand
times a run. A function that adds to the bits in one case of
a switch (`g7 = *(long *)&gd + 1` beside `gd = b`) refuses: a float there would
print `(long)gd`, a conversion where the machine moves the bits. While the
program has not been scanned, a global that passes this check is answered no
and the function is marked. The console's decompile step (`kuna-console/src/decompile_step.rs`)
then scans the program once and decompiles that function again; every later
function of the run reads the answer from its `ArchContext`. An integer program
rarely asks at all (gzip, grep, ls, bash and od never do), and when one does the
scan costs about one percent of a whole-program decompile. A run that decompiles
one function (`kuna decompile`, the console's `decompile`) does not scan an
image with more than 256 KiB of code (`SINGLE_FUNCTION_SCAN_BYTES`, about 0.17
s): it refuses the global as before, and a whole-program run
(`project::decompile_pulled`, more than one target) always scans. A front-end
without a loaded image (the XML datatest corpus) never scans, so every global
refuses as before.

The scan
(`decompiler/crates/kuna-analysis/src/listing/kuna_floatglobals.rs (scan)`)
walks every function of the inventory the console stashed at the commit
boundary, and every function they call, from its entry: fall-through, branches,
no fall-through past a call to a no-return function, and the cases of a switch.
A switch's table is read by `kuna_switchtable` where it can, and otherwise the
jump is evaluated (`emulated_switch`) at every index the range check just ahead
of it admits (the comparison feeding the conditional branch around the
dispatch names the index register and its bound, or, with no check, a mask of
`2^n - 1` the index is anded with, as `switch (k & 7)` compiles): Thumb's `tbb [pc, r3]`,
`adr r2, table; ldr pc, [r2, r3, lsl #2]` (case addresses lose the Thumb bit),
gcc's `movslq (%rbp,%rax,4),%rax; add %rbp,%rax; jmp *%rax`. A table base set
up before a loop that dispatches on every iteration is known only from the
function's solved constants, so a jump left unread is evaluated again with
them, the cases found are walked, and the function is solved again. Within a
function, registers and stack slots
are followed as constants to a fixed point over the control flow, a value
surviving a join only where every incoming path agrees, as the decompiler's own
constant propagation does: the entry holds the stack pointer and the tracked
registers the loader and specification seed (`t9` on MIPS); integer
operations on constants fold; a load from read-only or executable memory folds
to the word there, and a pointer-sized load from writable memory folds when the
word is a data address (a GOT slot); a call clobbers the registers the default
convention passes and returns values in, and pops its extra bytes. So the
address of every load and store the decompiler resolves to a global is known
here too, however it is formed -- `movsd %xmm0,gd(%rip)`, `ldr r3,=gd; vstr
d0,[r3]`, `adrp x1,gd; str d0,[x1,#:lo12:gd]`, `movw`/`movt`.

Each such access is filed with its width and class. It is a float access when
the loaded value is read by a float operation or moved, through copies,
extensions and pieces, into a floating-point register, and when the stored
value comes from a float operation or a floating-point register; the registers
are named per processor family (`XMM`/`ST` on x86, `s`/`d`/`q` on ARM, the
SIMD views on AArch64, `f`/`fa`/`ft`/`fs` on RISC-V, `f` on MIPS, `f`/`vs` on
PowerPC). Anything else is an integer access: a general-register move, an
integer operation, an immediate stored there (`movl $0, gz` zeroes a `double`
through the integer unit), a soft-float helper's argument (a Cortex-M4F
`(double)gf` loads `gf` into `r0` for `__aeabi_f2d`). A data address stored
through the stack pointer lands in a tracked slot and comes back on the reload;
one stored through an unknown pointer after the walk has lost the stack pointer
(an aligned or `alloca`'d frame) may be a spill that comes back unseen, so every
global within 256 bytes of it stays undecided; so does an address a register or
slot cannot hold because the walk already tracks 64 values there (an -O0 frame
of many locals).

A global in writable data is a float of width `w` when it has an access, every
access to it is a float access of exactly `w` bytes (4 or 8), no access of
another address overlaps it, and no escape covers it. i386 and SPARC, whose
position-independent code reaches its globals through a register a thunk call
sets, are not scanned; RISC-V globals addressed through `gp` are not resolved
here or by the decompiler, and stay pointer stores, while RISC-V globals
addressed with `auipc` or `lui` are scanned like any other.

Three votes accept such a global. The parameter vote's family may store into or
load from it (`kuna_floatreg.rs (only_moved_as_a_float)`, a data-space Varnode
or a LOAD/STORE through its constant address, `float_only_through`), so `fy`
prints `void fy(double a0,unsigned int *a1)`. The argument vote takes a read of
it the way it takes a read of read-only memory (`kuna_floatreg.rs
(argument_vote)`, the read found through its copies by `global_read`), and a
call that passes it in a float register to a parameter no recovery types is
not evidence against the float, so `pass` prints `sink(gd2)` instead of
`sink(((union { unsigned long long from; double to; }){ .from = gd2 }).to)`:
Cortex-M firmware loses most of the union reinterpretations it printed for
float globals handed to float helpers. The vote also holds when the read
already carries the float, so a pass that sees its own earlier answer does not
withdraw it and the lattice settles. And `protoorder`'s float votes no longer
count such a global in a value's family as a refusal (`kuna_protoorder.rs
(family_refuses)`).

The answer is evidence for those votes, never a declaration: the global keeps
its type, so a function that does not ask is typed by its own code alone, and a
function that asks is refused by its own code first. A type-locked float global
that some function reads as an integer prints a conversion (`return gf + 1;`
for an `add` of its bits). A misread of the program by the scan can make two
functions disagree about what a global holds, but a function takes the float
only after its own reads and writes of the global -- through its storage, its
address, and every pointer formed from either -- have passed. With `floatglobals off` every global refuses a float vote, as
before the option existed.
### A float helper that works on the bits is a float (`kuna_floatbits.rs`)

(kuna, GH-890, `kuna_floatbits.rs`, always on.) Both votes above refuse a value
an integer op computes with, and a float helper written on the bits is nothing
but integer ops. newlib's `fabsf` is `GET_FLOAT_WORD(ix,x);
SET_FLOAT_WORD(x,ix&0x7fffffff); return x;`, which hard-float ARM compiles to
`vmov r3,s0; bic r3,r3,#0x80000000; vmov s0,r3; bx lr` and x86-64 gcc to `movd
%xmm0,%eax; and $0x7fffffff,%eax; movd %eax,%xmm0`. The fold typed it `unsigned
int (unsigned int)`, a prototype C passes in `r0`, and every caller printed the
call as a reinterpretation of its result -- 73 of them for betaflight's -- while
handing it its float argument as a number. The convention passes the value in
`s0` and takes it back there, and only a float travels there.

`kuna_floatbits.rs (Plan::of)` decides, once per `build_localtypes` pass, which
inputs and returned values take the float, and the vote follows the two above
(`Plan::vote`, where the fold says no more than an integer or raw bytes). The
candidates are the 4- and 8-byte inputs in a float-class entry of the
function's own model, under the same whole-pair test for an ARM `s` register,
of a function whose inputs are not locked. Each is walked forward over every
use of its value (`walk`). Uses the bits of a float have pass: a copy, merge,
cast or INDIRECT; a float op; a call that reads a float of the value's width
there, for the untouched input; an `&`, `|` or `^` whose other operand is a
constant or built the same way from the function's float-register inputs
(`bits_of`), a `~`, a shift by a constant, an add or subtract of exactly the
sign bit (gcc's `fneg` is `add $0x80000000,%eax`); a word split
(`SUBPIECE`) or join (`PIECE`); an ordered integer comparison of such values;
and an `==` or `!=` with an infinity, or with a normal number whose printed
literal is the constant itself (`compares_as_a_float`). What the bit ops make
is walked on in turn. The cast pass reinterprets the float for an ordered
comparison, and for an `==` or `!=` too except against such a constant
(chapter 09, *Integer equality on float bits*), where the float comparison
holds for exactly the bits the binary tests (`ABS(a0) == INFINITY`, `a0 ==
1.0f`, `a0 == 16777218.0f`), while `-0.0` equals `0.0`, a NaN equals nothing,
and a flushed denormal equals zero. The refusals below predate that cast and
are kept: an accepted input against any other constant would now print as
the union reinterpretation of its bits rather than a wrong float comparison. The
test predates the `f` suffix the C printer now puts on a 4-byte constant
(chapter 09) and still reads the constant's shortest digits
(`FloatFormat::print_decimal`, in both notations) back as a `double`, which must
be the constant's value: `0.1f` prints `0.1`, another double, so it is refused
even though `a0 == 0.1f` would now compare exactly. So
an `==` or `!=` with zero, a NaN pattern, a denormal, `0.1f`, `FLT_MAX` or
another value refuses the input (`v.u == 0`, `(v.u & 0x7fffffff) ==
0x7fc00000`, `x.u == y.u`, `v.u == 0x3dcccccd`). Anything else refuses the input as well:
arithmetic on the bits, a use as an address, a store, a global, a call argument
made of the bits, and the untouched input returned in an integer register
(`unsigned f2u(float x)` stays the reinterpretation its callers spell). An
input no bit op touches is left to the vote above.

An 8-byte input must look like one double. Its walk must meet a bit op that
cuts the value at a double's exponent field -- a 64-bit magnitude, exponent or
mantissa mask, or a shift by 52 (`Shape`) -- and no mask that repeats one
32-bit pattern in both halves (`0x7fffffff7fffffff`, two float or integer
lanes). Bit 63 alone (its mask, a flip of it, a shift by 63) is no evidence:
it is also the sign of the second float of a `struct { float, float }` in
`xmm0`, or a bit of a `_Float128`'s low word, whose callers would then convert
the value they pass, so `signbit(double)` and `copysign(double, double)` keep
their integers. And it must not be half of a 16-byte register another input of
the function also reads (`half_of_a_wider_register`): gcc passes a `_Float128`
in `xmm0` as `XMM0_Qa` and `XMM0_Qb`, and AArch64 code reads the rest of `q0`
beside `d0`. These keep a `v2si`, AArch64's `bit v0.8b,v1.8b,v31.8b`
`copysignf`, and the bit-63 helpers of a struct integer. A `_Float128` stays
integer only where the function also reads its high word, or touches no more
than bit 63 of the low word: a low word masked with a magnitude mask or
shifted by 52 while the high word goes unread prints as a `double`, and a
caller handing it a `_Float128` then converts the value (AArch64 -O2's
`uselow` gains `(double)__multf3()`, which main already prints wrong through
the arguments it drops). A constant merged into a value the walk reaches (through copies and
merges, not as the operand of a bit op) must be one a float literal spells
(`bits_of`): `if (c) v.u = 0x7fc00001;` or erased flash's `0xffffffff` would
print as `NAN` and lose the payload, and refuses.

A value the walk reaches at a RETURN in a float-class register of the input's
width takes the float as well, when every value returned in that slot
(`returned_beside`) is built by those ops from accepted inputs and constants,
or is a constant a float literal spells (`returned_beside_ok`). A slot that
fails refuses every input that reaches it, and the plan is taken again without
them, so the helper prints float on both sides or on neither: `fb_mix(float x,
u32 k)` ors its integer parameter into the bits it returns in `s0`, and keeps
`unsigned int fb_mix(unsigned int,unsigned int)`. Under `armfloatreturn`
(chapter 04) a value returned in `s0` or `d0` is already locked to the float
of its width; the walk passes that lock as it would an unlocked value, so
`copysignf` still takes two floats, while `fb_mix` returns the convention's
float and keeps its integer parameters. A returned value in an
integer register is the classifier's answer and keeps its own type, so
`isnanf`, `signbit` and newlib's `isfinitef` take a float parameter only. The
bit ops in the body then read a float, the cast pass inserts the cast each
needs, and each prints as the reinterpretation of the bits (`kuna_bitcast.rs`);
`RuleFloatSignCleanup`, which reads the new type, turns the sign mask and the
sign flip into `ABS` and unary minus, so `fabsf` prints `float fabsf(float a0)
{ return ABS(a0); }` and `copysignf` keeps its masks inside two unions.

In `decompile-all` such a return is not the guess `voidret`'s withdrawals
(chapter 04) exist for. A reader that keeps the bits in an integer of the
float's width, in the register the helper returns in, gets the
reinterpretation `callrettype` prints for any float callee
(`kuna_callrettype.rs (float_held_as_bits)`, chapter 04): betaflight's `vstr s0`
of `fabsf`'s result into a word array prints `v2 = ((union { float from;
unsigned int to; }){ .from = sub_8008010(v5) }).to;`. A reader that holds, as
an integer of that width, another register than the helper returns in holds
what the call left there (betaflight's `bl fabsf; vcmpe.f32 s0, s15; .. pop
{r4, pc}` returns the `r0` the call left). That files no refusal
(`kuna_voidret.rs (elsewhere_than_return)`), and the call's output token is
the helper's float (`kuna_floatbits.rs (held_bits_token)`, from
`ActionSetCasts`' `get_output_token`), so the integer receives the bits through
a reinterpretation, as it did from the integer prototype, rather than a C
conversion of the value. A function returning a float its own arithmetic
computes does not take the helper's back when its own is withdrawn
(`kuna_voidret.rs (returns_its_own_float)`): newlib's `powf` returns `fabsf`'s
result on one path and products on the rest. A withdrawal takes the helper's
float parameters back with its return, so every function that called it while
it was float is decompiled again, a reader of its result or not
(`Ledger::bits_callers`, `kuna_voidret.rs (stale_readers)`). That costs a
second decompile of each such caller: a synthetic Cortex-M4F object whose
helper 200 callers read before one reader withdraws it decompiles 74% slower,
and no binary of the corpus pays it. A caller that hands the bits to a
function forwarding them to the helper (`nabs(x)` returning `fbabs(x)` with
the sign set) is not one of its callers and is not decompiled again; it
keeps the float argument it was printed with, and its result is unused. On betaflight, crazyflie and
cleanflight -O2 the unions fall from 305 to 231, 504 to 463 and 49 to 39; the
x86-64 decbench binaries have no such helper and do not change.

### A narrow value returned zero-extended is unsigned (`kuna_zextreturn.rs`)

Dead-code analysis counts only the possibly-nonzero bits of a RETURN as consumed,
so sub-variable flow trims a return the function zero-extends to the narrow
value it extends (chapter [03](03-ssa-and-simplification.md)): ARM
`ldrh r0,[r1]; bx lr` returns the 2-byte load, and `add r1,r1,#1;
and r0,r1,#0xffff` the 2-byte sum. The fold above then types that value by its
own ops, and an addition, a multiplication or a byte of unknown type (which the
printer spells `char`) reads as signed. C promotes a signed return value by
sign-extension, so `unsigned short Next(void)`, which increments a halfword and
reloads it with `ldrh`, printed as `short Next(void)`, and its caller's
`bound * Next() >> 16` computed -50 where the machine computes 50 (GH-833).

This is a correction, not an option. Where the calling convention extends a
return value of the trimmed width by the sign of its type, the binary's
zero-extension says the value is unsigned, or never has its sign bit set: the
compiler spec's `inttype` on the output register (ARM, PowerPC, SPARC), or the
rule `narrowext` states (chapter 04: RISC-V and LoongArch below 32 bits, and
MIPS and Apple arm64 under `narrowext compiler`). The RETURN pull records that
on each RETURN it trims (`decompiler/crates/kuna-decomp/src/p5_types/kuna_zextreturn.rs
(unsigned_trim)`), and
`decompiler/crates/kuna-decomp/src/p5_types/kuna_zextreturn.rs (unsigned_return_vote)`
supplies the unsigned integer of the value's width as a candidate in
`build_localtypes`, after the float-register vote. It is offered only for a value
that is not type-locked, whose fold is a signed integer or unknown bytes (which
the printer may spell `char`, or propagation may later make signed), whose
non-zero mask allows the sign bit,
and only when the output is not locked and every live RETURN carries the record
at that width, since the function returns one type. `unsigned short` then
becomes the function's return type (`ActionOutputPrototype`), the declaration a
caller's printed call promotes by, so `bound * Next()` zero-extends the result as
the machine does. A RETURN that block duplication copies into another exit
(`CloneBlockOps`, the `// return-dupe` split) carries the record with it, since
the copy returns the same value.
A convention that leaves the bits above a narrow return unspecified (x86,
AArch64) or always zero-extends it (the RISC-V spec's own `zero`, which
`narrowext off` restores) says nothing about the value's sign, and the fold's
type stands. A rule that sign-extends a value of the trimmed width whatever its
sign (a 32-bit return on RISC-V and LoongArch LP64) admits no such type: there
the RETURN pull does not trim a zero-extended word whose sign bit may be set
(`kuna_zextreturn.rs (zero_extended_word)`, chapter
[03](03-ssa-and-simplification.md)), and the function returns the register.

Under those conventions the function's callers can still say it, in
`decompile-all` and `decompile-project` (`voidret`, chapter
[04](04-calls-and-prototypes.md)). A caller that computes with the register
above the trimmed value relies on the zero-extension, since no convention lets a
caller read bits a narrow return leaves unspecified: x86 gcc and clang extend a
returned `char` or `unsigned` themselves (`movzbl %al,%eax`, `mov %eax,%eax`)
before they use more of the register, and so do AArch64's. On i386 only a value
narrower than the register's four bytes can be read wider. The function is then decompiled again with
the width its callers compute with (`Funcdata::kuna_wide_return`,
`kuna_zextreturn.rs (read_width)`). Where that is at most four bytes, the value
keeps its trim and takes the record as above (`kuna_zextreturn.rs
(unsigned_trim)`), so it returns `unsigned char` or `unsigned short`, which C
promotes to `int` as the binary extends: kmod's `int get_bind(..) { return
sym->bind; }` over a `uint8_t` printed as `char`, and the caller's `bind ==
'W'` read a negative `char` for a bind of 0x80 or more. Where a caller computes
with all eight bytes, the RETURN keeps the whole register, since no promotion
reaches 64 bits: the caller adds in 64 bits (`call z32m; add $1,%rax`), and its
printed `z32m(..) + 1` would add in 32 over an `unsigned int`, or in `int` over
an `unsigned char` multiplied by `0x1000001`. So `int z32m(int a0) { return a0
* 3; }` beside a caller that sign-extended it now reads `unsigned long
z32m(int a0) { return (unsigned int)(a0 * 3); }`.
A function that keeps the register only because every RETURN hands back a
constant (`kuna_wordreturn`, chapter [04](04-calls-and-prototypes.md)) extends
nothing, and keeps the fold's type: `long f() { .. return 4294967295; }`
beside a 64-bit caller stays what the fold says
(`decompiler/crates/kuna-decomp/src/p4_calls/kuna_wordreturn.rs (constants_only)`).

On x86-64 and AArch64 the sign of a returned word is the fold's, and where
nothing types it the printer spells the unknown four bytes `unsigned int`,
which reads `mov $0xffffffff,%eax` as `return 0xffffffff;`.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_zextreturn.rs (signed_word_vote)`
offers `int` instead, before the unsigned vote, for a RETURN input of four
bytes at the low end of an 8-byte general output register whose fold is
unknown, when a 4-byte constant from -65536 to -1 reaches it through COPYs,
MULTIEQUALs and INDIRECTs: C's `return -1;` and the error numbers below it.
`propagateAcrossReturns` hands the type to the other RETURNs, where a value an
unsigned op computes (a logical shift, a zero extension) or a pointer still
outranks it. A bit pattern such as `0xdeadbeef` names no sign and stays
unsigned. MIPS64 and RISC-V take no vote: a zero-extended `0xffffffff` in their
registers is no 32-bit value at all.

### A frame object's element type stays on pointers into it (`kuna_framepointee.rs`)

`propagateAcrossCompare` hands a pointer type from one side of a compare to
the other unchanged, and `propagateAddIn2Out` hands a pointer's element type
to an address computed from it. Since stack buffers are typed by their
accesses (chapter [03](03-ssa-and-simplification.md)), two compiler shapes
carry a local buffer's element type to storage the buffer does not describe.
MSVC's vectorizer checks before a loop that a parameter's range does not
overlap a local buffer, `&out[n-1] < &buf[0] || &buf[n-1] < out`. The
buffer's `unsigned int *` crosses those compares into `out`, and the next
check (`out` against `in`) carries it into `in`. libcrypto's
`chacha20_poly1305_tls_cipher` prints `unsigned int *` for its
`unsigned char *out` and `in`. gcc's `alloca` rounds the stack pointer down
by the block's size, and the frame fold writes the block as the address of
the frame object at the rounded stack pointer plus the negated size,
`&tag[-size]`. glibc's `__wcsxfrm_l` then declares its `int32_t *idxarr` with
the `unsigned char` of a 12-byte local, and compares pass that on to `n` and
the return.

Option `framepointee` (default on) treats a frame like upstream's
structure. For a pointer into the middle of a structure, upstream already
hands back only `unknown1 *` across a compare, because the two sides are
likely different types and the other side can get its type elsewhere.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_framepointee.rs (compare_crosses_frame)`
makes the edge from a frame address to the other side of a compare do the
same under three conditions.

1. The edge's source is surely a frame address
   (`kuna_framepointee.rs (frame_address)`): the stack pointer moved by
   copies, casts, constant offsets, indexes and alignment masks, or a join
   every input of which is one. A difference of two addresses is a length,
   not an address.
2. The other side never is one
   (`kuna_framepointee.rs (never_frame_address)`): it is computed only from
   constants, function inputs, loads from such addresses and calls given only
   such values. That walk visits at most 64 Varnodes, and a walk that runs out
   counts as "maybe".
3. The other side is not read as an array of the frame object's element,
   and some access through it does not fit that element
   (`kuna_framepointee.rs (accesses_misfit)`). The walk starts at the other
   side and at the function inputs it is computed from without a load, and
   follows copies, joins, offsets, indexes and byte indexes breadth first, for
   at most 1024 Varnodes. It needs a load or store that is not a whole number
   of elements. It finds none if some load or store is one element at an
   address those inputs move by whole elements
   (`kuna_framepointee.rs (element_aligned)`): by a constant multiple, by an
   index scaled by the element size, or along a cursor stepped so. A counter
   already in bytes does not count, because that is how a loop walks a byte
   buffer a word at a time.

The edge in the other direction, from the other side to the frame address,
passes types as upstream does, so a frame buffer compared with a parameter
keeps its own element type.

The walks read only the data-flow graph, which one `ActionInferTypes` run
does not change, so their answers are kept until the run ends
(`kuna_framepointee.rs (memo_run)`).

A compare against a constant, one where either side is only sometimes in the
frame, and one whose other side reads and writes whole elements passes types
as before. A C++ string's data pointer, which is its local buffer or a heap
block, keeps meeting that buffer as upstream does, and scrypt's
`uint32_t *inout`, which reads and writes the same words as its local
`uint32_t x[16]`, keeps `unsigned int *`. An `int *dst` read as `dst[i]` and
copied by an inlined byte `memmove` when it overlaps a local `int tmp[32]`
keeps `int *` from that buffer; the byte copy alone does not make it a byte
pointer. Only edges between the compare's inputs change, so the boolean
output keeps its type. The parameter becomes a byte pointer of unknown sign,
which the printer spells `char *`, unless its own accesses say more.

The two sides of such a compare then have different pointer types, and C's
`<` and `<=` take pointers to compatible types only. Upstream's cast for an
unsigned compare looks at the integer the p-code compares, so it adds none.
With the option on, `kuna_framepointee.rs (compare_cast)` casts the frame
side of such an ordered compare to the other side's pointer type, as in
`&out[n - 1] < (char *)ctr`. Other compares print as before.

Condition 1 keeps a byte pointer out of counts. In i386 glibc 2.27's
`printf_positional` the spilled length `workend - string` meets the loop
counter in a compare, and the counter reaches the `int done` count and the
return through a reused spill slot. A byte pointer absorbs any sum, so
treating that length as a frame address printed `done` as `char *`.

An `INT_ADD` or `PTRADD` whose base is surely a frame address and whose other
term is a negated size (`INT_2COMP`, a multiply by -1, `0 - x`, or a sum of
those) computes an alloca block below the object the base names.
`kuna_framepointee.rs (below_frame_object)` makes that edge pass a bare
pointer when some load through the block, or some store of a computed value,
is not one of the object's elements (`accesses_misfit` in its exact mode).
The block then takes the type its own stores give it (`int *idxarr`), and a
block nothing else types stays a byte pointer. A block whose accesses are the
object's elements, or only stores of constants such as the name MinGW's
`__shmem_grab` builds in a `char` block, keeps the object's type, so its
string stores still print as `strncpy`. Without that test a byte pointer,
which absorbs any sum, turned an integer local of i386 glibc 2.27's
`strtof128_l` internals into `char *`. Passing no type at all would leave a
block nothing else types an integer, as in MinGW's
`_pei386_runtime_relocator`.
A negated `x & c` with `c` below 0x1000 is an alignment slop, not a size
(`kuna_framepointee.rs (alignment_slop)`): rounding a buffer's address down
to 64 bytes keeps the buffer's type. An address that a positive offset moves
within or past an object keeps the object's type, as before. `option
framepointee off` restores upstream's propagation exactly.

### A pointer `GetProcAddress` returns for an API points to its declaration (`kuna_procaddress.rs`)

The SDK declares `GetProcAddress` to return `FARPROC`, which the table spells
`void *`, so the variable a program keeps the result in is a pointer to a
function of no stated parameters, and so is every call made through it. On
x86 the arguments pushed for such a call stay behind as stores to locals, and
the bytes the callee pops are a guess: where the stack solver guesses wrong,
every later stack read moves (`(*v1)(a0,0x1000,&v3); v4 = a0 >> 2;` reads the
argument it pushed, not the count `EnumProcesses` wrote), and an `EBP` frame
keeps the return addresses its calls pushed (`v37 = (HANDLE)0x401902`).

Under `wintypes` (`sdk` or `constants`, chapter 01), on a PE whose import of
`GetProcAddress` the table declares, a call `GetProcAddress(h,"Name")` whose
name is a literal the table declares returns a pointer to that declaration,
laid out under its convention (`__stdcall`, or `__cdecl` where the SDK says
so): `call_output_type_local` (`coreaction_infertypes.rs`) asks
`decompiler/crates/kuna-decomp/src/p5_types/kuna_procaddress.rs (output_type)`.
The name may be a constant or the address of a global the printer spells as
one, and must lie in read-only memory. The type is declined, and the result
stays `FARPROC`,
- where the name is not a literal: an ordinal, a string the caller passes, a
  name in writable memory, which the program may rewrite before the call (the
  printer spells it `s_403000`, not as a string);
- where a value or a frame location the result reaches through copies, casts
  and joins (at most 1,024 values) also holds the result of a `GetProcAddress`
  for another name
  (`p = GetProcAddress(h,"lstrlenA"); if (!p) p = GetProcAddress(h,"lstrlenW");`).
  The function's return value counts as one location, so a function that
  returns one of two names' results returns `FARPROC`;
- where it reaches a global, which other functions read with their own type;
- where arithmetic is done on it (`(char *)p + 5` calls past the API's first
  instruction); a call through the result itself is still declared;
- where the handle is the result of `LoadLibrary`/`GetModuleHandle` of a
  literal library that does not export the name as the metadata says
  (`functions.z` records the libraries that export each function, and counts
  `kernel32`, `kernelbase`, `ntdll` and the API sets as one, and `ws2_32` and
  `wsock32`), of a library the table does not cover (a path with spaces
  included), or of `NULL`, the program itself. A handle of any other origin is
  taken to be the system library's.

A call through the pointer takes the declaration before its arguments are
decided: `ActionActiveParam` first asks `kuna_procaddress.rs (declare_early)`,
which follows the call's target back through copies, casts, joins and
`INDIRECT`s to the value a `GetProcAddress` call creates in its return
register (the call's output is recovered only later) and, where every path
ends at a call for one API the rules above admit, forces the declaration on
the call while its trials are open, so its stack arguments transfer. Type
recovery starts only after the trials close, so `ActionDeindirect`, which
gives the same declaration from the pointer's type, finds no stack
placeholder left, cannot add the arguments and restarts the function; it
still does that for a target the walk does not follow (a pointer that may
also hold a fallback address). It does not where no value the target may
hold is such a result and one is read from memory
(`kuna_procaddress.rs (typed_by_memory)`): a frame slot's type then types
the reads of a table of two names' results at a computed index, and the
call keeps the inputs it has. On x86 the `__stdcall` model leaves the pop
unknown, so `kuna_procaddress.rs (with_purge)` resolves it from the parameter
list first; where the stack solver had read another pop off the code at that
call, the function restarts so the stack is laid out with the API's. Where
the solver read none, it keeps its layout: a restart would re-type other
indirect calls of the function. The library naming pass
(`kuna_libcnames.rs`, chapter 06) names the local after the API
(`EnumProcesses`), a frame slot whose first read precedes the call included,
with `_2` where the name is taken, under the same rules as the type
(`kuna_procaddress.rs (typed)`). `tests/stages/kuna-procaddress.xml`.

## 5.3 Ranges & consume bits

The rest of the S5 fact fabric (the framing derives from the study in
the archived stage-model study (git history) §7.3; every claim below is re-verified against
the Rust).

**Circular ranges.**
`decompiler/crates/kuna-decomp/src/p5_types/rangeutil.rs (CircleRange)` is the
value domain: a half-open interval `[left, right)` on the circle of integers
mod 2^n, with an optional power-of-two step. The circle (rather than a plain
interval) is what lets one object exactly represent "signed negative", a
wrapped `x-c < k` guard, or a strided jump-table index. The per-opcode
`pull_back_*` operators invert an op's effect on a range (given the output
range, what was the input range), and `push_forward_*` run it forward. The
live consumers are (a) jump-table recovery — the guard analysis in
`decompiler/crates/kuna-decomp/src/p2_lift/jumptable.rs (GuardRecord,
circlerange_pull_back)` pulls the branch condition back to the switch variable
to bound the case count (chapter 02), and (b) the boolean-expression melding
rule `decompiler/crates/kuna-decomp/src/p3_dataflow/ruleaction_1.rs
(RuleRangeMeld)`, which pulls two comparison ranges back to a common Varnode
and intersects/unions them into one comparison.

A Varnode's non-zero mask is itself a range: `set_nz_mask` turns a mask with
one run of set bits into `[0, mask + stride)` with the stride `2^k`, `k` being
the mask's lowest set bit. The step is a 32-bit signed integer, so the largest
stride it holds is `2^30`. A mask whose lowest set bit is higher (the value of
`x << 35` in a 64-bit register, the form a RISC-V bit test takes) forms no
range: `set_nz_mask` reports failure and the guard analysis keeps the range it
pulled back, without the mask's refinement. Upstream shifts the 32-bit step by
`k` unchecked, which is undefined for `k >= 32`.

**The value-set solver.** On top of `CircleRange` sits an abstract
interpretation layer (`ValueSet`, `ValueSetSolver`, same file): a
Bourdoncle-style weak topological ordering over the SSA constraint graph, with
widening to force loop convergence. The shipped strategies are read from the
code: `WidenerFull` widens at iteration **2** (snapping the unstable bound to a
"landmark" — typically the loop-guard constant — or its complement) and gives
up to full range at iteration **5**; `WidenerNone` freezes whatever has been
reached by iteration **3**. The reason for the two-stage schedule: one cheap
guess (the landmark) is usually exactly the loop bound, and if it is not, more
iteration is wasted work.

A boundary counts as stable when a phi's last iteration left it in place. (kuna)
That also asks the phi's inputs from in front of the loop (`starts_stable`), which
have their values on the first visit: in `while (n--) i--; for (q = v + i; …; q++)`
the first loop is frozen after three values, so `q` starts at a place that stands
still and is no lower bound. The pointer's base is then the guard's minimum, or the
writes of the array's lower elements would count as unread.

The solver is bound to the live IR. `decompiler/crates/kuna-decomp/src/p5_types/rangeutil.rs
(ValueSetSolver::establish_value_sets)` seeds the system from a set of sink
Varnodes (walking each sink's def chain and stopping at ops whose integer
range is unknowable — calls, LOADs, floating point — which enter as
full-range roots, with the stack-pointer input tracked as a *relative* set),
lifts every dominating CBRANCH condition into per-read equations
(`generate_constraints` / `apply_constraints`, using
`circlerange_pull_back` to pull the branch range back to a system Varnode and
`FlowBlock::restricted_by_conditional` to decide on which out-edge it holds),
and computes the weak topological order; `(ValueSetSolver::solve)` then
iterates per-opcode `push_forward_*` transfers over that order — looping each
partition component until it stabilizes — under a chosen `Widener`. Where the
C++ threads a `Varnode -> ValueSet` back-pointer and mark bits through the IR,
the port keeps a `VarnodeId -> node` map plus side sets on the solver, which
is observationally identical.

For a numeric condition, `ValueSetSolver::constraints_from_path` also
forwards its range through an immediate `INT_ZEXT` already in the value-set
system (`apply_zext_constraints`). This is needed when a 32-bit counter is
compared before the branch but its zero-extended 64-bit value feeds the
loop phi and indexed address. The extension executes on the exit path too,
so the solver applies the extended condition through the existing
conditional-read equations, including the phi's individual incoming edge;
it does not globally restrict the extension's output.

`zext_constraint` handles unit-stride predicates and uses the ordinary
forward range transfer when exact. A wrapped signed predicate can produce
two disjoint pieces after zero extension. In that case it keeps both in a
wider wrapped hull. The additional high values are outside the zero
extension's possible output domain, so both the predicate and its
complement remain exact on reachable values. Empty constraints retain the
wider mask before complementation. Strided predicates and relative
stack-pointer constraints keep their existing path.

The solver's one in-tree client is the LoadGuard range refinement at
`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs (LoadGuard)`,
always on: at the end of each heritage
pass the pointer of every newly discovered indexed-stack LOAD/STORE guard is
solved for its `[min,max,step]` window (chapter
[03](03-ssa-and-simplification.md)), and the refined, range-locked guards are
what let the P6 frame layout size an indexed stack array by its real index
bound (chapter [06](06-variables-and-merge.md)). The refinement is
load-bearing for correctness, not just precision: without it, every guard
keeps the conservative whole-space range, and the P6 fallback bound of 3
splits any element past index 3 of an indexed array into a separate
never-assigned scalar — an *under*-sized array with out-of-bounds subscripts
in the printed C (GH-182), not merely extra heritage conservatism.

**Non-zero masks.** `decompiler/crates/kuna-decomp/src/substrate/
funcdata_varnode.rs (Funcdata::calc_nz_mask)`, driven once per `mainloop` pass
by `decompiler/crates/kuna-decomp/src/p3_dataflow/coreaction_early.rs
(ActionNonzeroMask)`, computes for every Varnode the mask of bits that can
possibly be non-zero: a forward DFS in post-order over the def-use graph, then
a fixpoint re-pass across the MULTIEQUAL loop edges the DFS clipped. The mask
feeds the boolean gate in §5.2, sub-variable flow (chapter 03), and dozens of
simplification rules. An input's mask is its full width, except that the
stack pointer's low bits are clear to the alignment the target guarantees at
entry (8 on x86-64 and ARM, 4 on i386, 16 on AArch64, PowerPC and RISC-V,
1 on AVR).
Upstream cleared its whole low byte, taking every frame as 256-aligned; the
AND rules keep that reading only for an AND that realigns the frame
(chapter 03, §3.2).

**Consume bits.** The dual analysis, backwards:
`decompiler/crates/kuna-decomp/src/p9_emit/coreaction_render.rs
(ActionDeadCode)` — group `deadcode`, classified P5 in
`decompiler/crates/kuna-decomp/phases.toml` because its artifact is a bit-level
fact even though its effect is deletion. Starting from ops whose effects are
observable (stores, calls, returns, branches), it pushes a per-Varnode
*consumed-bits* mask backwards through each defining op's transfer
(`dc_push_consumed` worklist), so e.g. a SUBPIECE consumes only the bytes it
extracts. Anything whose consume mask ends up empty is dead and is deleted —
this is the pass that destroys the lift-time ops phase 2 created. Its
pathological-case machinery lives in chapter 03's heritage: deletion is
suppressed for an address space still inside its *dead-code delay* window, and
a free Varnode reappearing at an already-heritaged address bumps the delay and
restarts (00-overview §0.7). Failure mode: consuming too little deletes a
computation the binary needed (the classic symptom is a wrong parameter list
feeding chapter 04's trial pruning); consuming too much merely leaves clutter
for later pools.

## 5.4 Union resolution

A union-typed value has no single correct field — each *access* has a correct
field. The artifact is therefore per-edge: `ResolvedUnion` records the winning
facet, keyed by `ResolveEdge` (type id + op/address encoding + op sequence
number, with the C++ map's exact total order —
`decompiler/crates/kuna-decomp/src/p5_types/unionresolve.rs (ResolveEdge)`),
cached per function in the `union_map`
(`decompiler/crates/kuna-decomp/src/p5_types/funcdata_union.rs
(Funcdata::get_union_field, Funcdata::set_union_field)`).

When every member is the same integer covering the entire union, a join can
carry the integer selected on an incoming edge. For example, selecting
`item.value.current` or `-1` and testing the result against zero needs an
integer temporary, not a union. The declared object keeps its union type.

Resolution triggers wherever a `needs_resolution` type crosses an edge: during
propagation (§5.2), during cast planning, and in the printer's facing-type
lookups. The dispatch is
`decompiler/crates/kuna-decomp/src/p2_lift/funcdata_resolveflow.rs
(Funcdata::resolve_in_flow)`; its decision rule for the simple case, in order:
(1) the per-edge cache; (2) an operator-asserted facet — a `map unionfacet`
DynamicHash symbol, consulted through
`funcdata_union.rs (Funcdata::get_address_based_union_field)`, which is the P0
override surface for this whole section (the `aggregate-union` row in
`decompiler/crates/kuna-decomp/phases.toml`); (3) the scoring engine.

**Whole aggregates.** kuna keeps a structured value whole until its fields
can be named, at four places owned by three chapters: the concatenation and
cleanup-split rules (§3), the partial-symbol walk (§9), and this resolution
rule. Each place asks one predicate in
`decompiler/crates/kuna-decomp/src/p5_types/kuna_aggregatefields.rs` (always
on). Single-component structs and arrays retain the whole container when a RETURN
value matches the function's locked output type and is an unchanged copy of a
locked input of that container type. Equal-width COPY chains preserve this
evidence: both edges of every copy on the chain to the return resolve to the
whole container, so no copy's definition and use disagree. A
scalar used to construct a single-field return is still resolved to the field;
the declared output alone does not establish a whole-container input. The
return-address slot and unlocked or differently typed returns supply no evidence.
Upstream `scoreSingleComponent` resolves such a RETURN to the field and prints
`return x.d;` for a function returning its `struct S` argument unchanged. ABI
padding pieces of a join stay logical constants.

**Facet trials and scoring.**
`decompiler/crates/kuna-decomp/src/p5_types/unionresolve_run.rs
(ScoreUnionFields)` fits every candidate field (plus "the union as a whole",
score index 0 / field −1) against the surrounding data-flow. From the access
edge it launches one *trial* per candidate and walks outward level by level —
down through readers, up through definitions — scoring each op it meets with
per-opcode metatype fit tables
(`decompiler/crates/kuna-decomp/src/p5_types/unionresolve.rs
(score_trial_down_pure, score_trial_up_pure)`): a pointer flowing into a LOAD
scores well, an enum flowing into FLOAT_ADD scores badly. Trials stop and
score terminally at type locks (`score_locked_type`), locked
parameters/returns (`score_parameter`, `score_return_type`), truncations
(`score_truncation`), and constants (`score_constant_fit` — including a
"looks like a pointer" bounds test). A caller or callee without an attached
prototype store supplies no locked parameter or return facts. Scoring then uses
the ordinary unknown-contract weights, without creating a prototype or reading
missing storage; complete locked contracts retain their normal field scores.
The budgets are read from the code
(`unionresolve.rs`): at most **6** levels (`MAX_PASSES`), no new level once
**256** trials have run (`THRESHOLD`), hard stop at **1024** trials
(`MAX_TRIALS`) — a union inside a big expression web must not turn one
resolution into a whole-function analysis. The winner is the highest total
(`compute_best_index`; strict `>`, ties keep the earliest field, whole-union
first). Double-counting is prevented by a visited set keyed on the (Varnode, candidate-field score index) pair (`unionresolve_run.rs (VisitMark)`), so one Varnode is scored at most once per candidate facet.

Failure mode: scoring is heuristic, and a wrong facet renders the wrong member
access on every edge that shares the cached resolution; because the cache is
per-edge, one early bad pick does not poison other accesses, and the
`map unionfacet` assertion is the surgical override. The scoring weights
themselves are deliberately latent (no option) — matching upstream, where they
are compile-time.

## 5.5 Double precision

Compilers split a 2N-byte value into two N-byte registers; the IR then shows
every operation twice (lo half, hi half with carry), glued by SUBPIECE/PIECE.
`decompiler/crates/kuna-decomp/src/p5_types/double.rs` recovers the logical
whole. All four driver rules ride the main `oppool1` / `doubleload` groups in
the schedule (`decompiler/crates/kuna-decomp/src/infra/universalaction.rs
(universal_sched)`).

**Marking.** `double.rs (RuleDoubleIn)` fires on SUBPIECE. Decision rule
(`attempt_marking`): the SUBPIECE must truncate *exactly the top half* of a
whole that is credibly one logical value — a type-locked primitive input, or
the output of an arithmetic/floating-point op — and a companion SUBPIECE of
the bottom half must exist. Both pieces get precision marks (`precis_lo` /
`precis_hi`). The producing-op restriction exists because for logical ops
there is no way to tell whether the whole was ever "one value"; marking a
coincidental pair would fuse unrelated variables.

**Pairing and rewrite.** Once marked, `double.rs (SplitVarnode)` describes the
hi/lo pair (plus the whole, when one exists — `whole_list` re-finds it from
the SUBPIECE fan-out). Each application pushes the logical operation **one
level** through the graph: `double.rs (apply_rule_in)` walks the pair's
readers and dispatches to the per-opcode `*Form` matcher families — `AddForm`/
`SubForm` for the add/carry and sub/borrow cascades, `LogicalForm` for
paired AND/OR/XOR, `Equal1Form`/`Equal2Form`/`Equal3Form` for the three
equality shapes, `LessThreeWay`/`LessConstForm` for the compare cascades,
`ShiftForm`, `MultForm` (the three-multiply 2N×2N pattern), `PhiForm` for
paired MULTIEQUALs, `IndirectForm`, and `CopyForceForm`. Every form runs a
full `verify` of the exact two-halves pattern — same operand order, same
tie-breakers as upstream — **before** mutating anything, then replaces the
half-ops with the single whole-width op; the halves die by consume-bit
analysis (§5.3). One level per rule firing means the repeat-applied pool
unzips an arbitrarily long cascade pass by pass.

`double.rs (RuleDoubleOut)` runs the same forms anchored at a PIECE (the value
is *built* from halves rather than split into them), merging two persistent
input halves into one logical input via `combine_input_varnodes`.
`RuleDoubleLoad` / `RuleDoubleStore` (same file) fuse two adjacent half-width
LOADs/STOREs into one whole-width access — requiring address contiguity in
the right endian order and proving no interfering write between the two ops.
The pointer difference counts addressable units of the accessed space, not
bytes. On CP1600 two 16-bit loads at `p` and `p + 1` are adjacent; inserting
`INCR` between two post-increments skips a word and prevents fusion. A
discarded big-endian prefix must end on a word boundary for the combined
load to start there.

Carmel's modelled pipeline retires one DATA word at a time, and the recovery of the frame and
of values in flight follows those words. Away from the frame, the two words of a long are one
access again (`decompiler/crates/kuna-decomp/src/p5_types/kuna_longaccess.rs`), never more:

- Two loads join if one instruction makes them and their words are used only together.
- Two stores join if they hold adjacent words of one value, which may be a 40-bit accumulator,
  the two words that one instruction loaded, or two constants. `RuleLongStore` runs behind the
  main loop. There the types are known, and `kuna_carmelstores.rs` has moved the two stores
  behind a loop into the iteration that made them.
- A DATA address can be a port, where two moves are not one. So stores join only if one issue
  made them or the object is known to be a long. The lift puts the two words of an issue in two
  slots, for a long as for two parallel words. `wbRetire` writes them one behind the other,
  which tells them from the stores of two issues (`one_issue`). Two constants join only for a
  known long.
- An address that comes from the stack pointer, also through a join, is left alone.
With `gostringargs`, `RuleDoubleLoad` leaves the two loads of a Go string
argument apart when either loaded word has another reader
(`decompiler/crates/kuna-decomp/src/p3_dataflow/kuna_gostringpiece.rs
(keeps_loads)`): the merged load would read that word a second time, and the
call would no longer read the value its other reader sees. The loads also stay
apart when they read through a computed pointer: each word's load is one of
the accesses that type that pointer and the record it walks, and one
sixteen-byte string load would leave the pointer an integer with fewer field
accesses than with the option off. Two loads from a constant address read by
nothing else still merge, and the string prints as one load.

(kuna) The one store stands where the later of the two did, so a LOAD between them must not
read what the earlier one writes: `mov [esp],eax; mov esi,[esp]; mov [esp+4],edx` read a slot
that nothing had written, and `d[0] = v; r = *s; d[1] = v >> 32;` read `*s` too early
(`double.rs (read_between)`). A LOAD that cannot read it leaves the join alone: one from
another space, from the same base at an offset that does not meet the store, or through a
pointer the function was given when the store is to its own frame.
`kuna-cli/tests/stack_store_halves_cli.rs` pins it.

LOADs originating in the short frame byte-copy expansion of chapter 03 keep
their original byte widths. Their source pointer need only be byte-aligned;
fusion into a halfword or word would introduce an alignment requirement the
binary does not have. Concatenation also avoids an `undefined3` dereference with
no matching C integer storage type. Other LOADs and all STOREs retain their
existing contiguity and conflict rules.

**When it wins/loses.** It wins when the compiler's lowering kept the standard
shapes: the output shows one 2N-bit variable with ordinary arithmetic. It
declines — silently and safely — when the marking guards fail, when a
consumer shape matches no form, when the function still has unreachable
blocks (`RuleDoubleIn` waits, since dead code fakes patterns), or when the
whole would exceed 8 bytes as a constant (the `uintb` precision bound, `double.rs
(SIZEOF_UINTB)`). The failure rendering is not wrong code but *unfused* code:
`CONCAT`/`SUB` pseudo-ops and doubled arithmetic in the output. Because every
form verifies before rewriting, a wrong fuse is designed out rather than
detected after.

## 5.6 kuna extensions & the late rewrite families

The remaining `p5_types` passes are the late aggregate rewrites: they run in
the 22-rule `cleanup` pool *after* `fullloop` exits (00-overview §0.6), when
types and symbols are final enough to justify rewriting memory idioms.
Defaults below are stated from `decompiler/crates/kuna-decomp/phases.toml`.

**Constant sequences** (`decompiler/crates/kuna-decomp/src/p5_types/constseq.rs`).
Pattern: code writes a string one character at a time — a run of constant
COPYs into a stack/global char array, or constant STOREs through a heap
pointer. The shared base `constseq.rs (ArraySequence)` owns the discipline:
gather the sibling writes in the same block, keep the maximal window with no
interfering LOAD/STORE/CALL between members (`check_interference`), and
assemble the constants into one byte array by offset with endian-correct
unpacking, a single NUL allowed, contiguity required, and at least **4**
elements (`ArraySequence::MINIMUM_SEQUENCE_LENGTH`; upper bound 0x20000).
The byte-array range check uses checked addition for each write's end offset.
An overflowing or out-of-range write is ignored, preserving the contiguous
valid writes without a debug overflow panic or a release bounds panic. The
two drivers are `constseq.rs (RuleStringCopy)` — COPY-into-array, requiring
the destination be an address-tied char array backed by a symbol container —
and `constseq.rs (RuleStringStore)` — STORE-through-pointer
(`HeapSequence`), which reconstructs the base pointer and per-store offsets
through the PTRADD/ADD forest. Rewrite: the run collapses to one
`memcpy`/`strncpy`/`wcsncpy` builtin CALLOTHER whose source is an internal
string the printer renders as a quoted literal. Failure mode: a guard miss
(interference, gap, non-printable bytes) declines and the per-element
assignments simply remain; the interference check exists because moving all
the writes to one call site is only sound if nothing observed the array
half-written.

**(kuna GH-9230/1537) Constant fill —**
[`memsetrecover`](../options.md)**, default on** (DIV-2).
`decompiler/crates/kuna-decomp/src/p5_types/kuna_memsetsequence.rs
(RuleMemsetCopy)` extends the same machinery to runs that spell no string: an
unrolled or SIMD `memset`/`bzero` otherwise renders as dozens of
`buf[i] = '\0';` stores. It reuses the string driver's collection
(`constseq.rs (StringSequence)` `build_for_fill`) and applies the fill test
`kuna_memsetsequence.rs (detect_fill_run)`: sorted by offset, the COPYs must
tile a contiguous region with one repeated fill byte (a stack offset is a
two's-complement `u64`, so the tiling arithmetic wraps: a run of stores at
-0x18, -0x10 and -0x8 ends at offset 0), with **at least 2 COPYs
and a 16-byte minimum footprint** — the guard that keeps a lone string NUL
terminator from being claimed as a memset (the Stack-string ablation in
DIV-2). Rewrite: one `builtin_memset(dest, value, count)` CALLOTHER; teardown
shares the string path's COPY removal. Off restores the per-element stores.

The live rule uses `StringSequence` for collection and replacement. The legacy
`MemsetSequence` detection model does not collect IR through its direct
constructor; fixture-only construction and inspection helpers live with its
unit tests. Both paths use the same fill predicate.

**(kuna) Read-only string block copy —**
[`rodatastring`](../options.md)**, default on** (DIV-113).
`decompiler/crates/kuna-decomp/src/p5_types/kuna_rodatastring.rs
(RuleRodataStringCopy)` covers the third shape of the same idiom: the whole
literal already exists in read-only memory, so the compiler emits a BLOCK copy
— one or more wide loads out of `.rodata`/`__cstring` re-stored into the frame
— instead of per-character constants. Those loads survive heritage as free
read-only memory varnodes rather than p-code constants, so `RuleStringCopy`
declines at its constant-input guard and the run reaches the printer as
partial-symbol slice assignments: `v1[0] = (char[8])s_100003f1d._0_8_;` and
`v8._0_9_ = s_100003f1d._16_9_;` — neither of which is legal C (there is no
array cast, and `._0_9_` is member syntax applied to an array object), and
which hide a string the engine has already recovered at that address.

The rule claims a run only when every step is a fact rather than an inference:
each COPY's source is `Varnode::isReadOnly` free memory (so the image bytes
*are* the run-time bytes); all the sources lie inside one covering data symbol
whose type is a char-printable array — the symbol the string-literal analysis
planted; source and destination advance in lockstep, so the run is a straight
block copy and not a shuffle; the COPYs tile the destination **exactly**, no
gap and no overlap, across the symbol's whole length, so nothing is invented
and nothing is dropped; the image bytes really are one NUL-terminated string of
exactly that length; and the members share a basic block with no interfering
LOAD/STORE/CALL between them (the same `ArraySequence::interfereBetween` window
the string driver demands). A run of a single COPY is deliberately left alone —
the defect being repaired is the *split* copy, and a whole-string single COPY
already renders as one assignment. Rewrite: one
`builtin_strncpy(dest, "…", n)` CALLOTHER built by `constseq.rs
(StringSequence)` `from_rodata_run`/`transform_rodata`, reusing the string
path's `constructTypedPointer` and COPY teardown unchanged. Off restores the
slice assignments. Failure mode: any guard miss declines silently and the
output is byte-identical to `off` — the destination stack slices the run wrote
survive as unread declarations, because the local variable map still sees the
frame carved by the original wide stores.

**(kuna) Heap-destination read-only string copy —**
[`heaprodatastring`](../options.md)**, default on**.
`decompiler/crates/kuna-decomp/src/p5_types/kuna_heaprodatastring.rs
(RuleHeapRodataString)` fills the quadrant the two string rules leave empty:
a literal already in read-only memory copied into a **heap** allocation by a
run of wide STOREs. `RuleStringStore` only accepts STOREs whose value is a
p-code constant of character width, and `RuleRodataStringCopy` only subscribes
to `CPUI_COPY` into an address-tied `IPTR_SPACEBASE` stack destination, so a
compiler that lowers the copy to `ldp/stp q` pairs plus an unaligned tail
store through the `malloc` result reaches the printer as `->field` wide
copies, `CONCAT`/`SUBPIECE` tails and large hex immediates rather than the
recovered literal (the AArch64 static-initializer witness `_INIT_39`).

The rule proves the copy with **byte-interval provenance** instead of evaluating
the concatenation. For each same-block STORE anchored to the same heap pointer
(the allocation `CALL` result reached through the PTRSUB/PTRADD/INT_ADD forest;
`PTRSUB(base, off)` is pointer-to-subobject, i.e. `base + off`), it evaluates the
destination byte interval and flattens the value tree into one provenance tag
per byte, least significant first: a free read-only varnode or a
constant-address `LOAD` in the STORE's own space gives `Img(image_offset)`, an
immediate gives `Const(byte)`, and `PIECE`/`SUBPIECE`/`CAST`/`COPY` are
decomposed with the Ghidra operand order. An `INDIRECT` gives unknown bytes: its
IOP (a call the local's address reached, or a STORE through a pointer) may
have changed the location, so the value before it proves nothing
(`tests/stages/kuna-heaprodatastring-escape.xml`). The space's byte order then
lays those bytes out by address, so on a big-endian target an immediate
`0x71727374` stored as a word is `"qrst"`
(`tests/stages/kuna-heaprodatastring-be.xml`). A `LOAD` through a pointer held
in memory reads an unknown pointee, never the bytes of the pointer's own slot. Overlapping stores are merged per destination
byte and must agree on the *value* — an image byte and an immediate carrying the
same byte agree, which is what lets an unaligned tail fused into a `MOV`/wide
constant store be claimed. The run is then walked contiguously from its first
byte to the single NUL: every byte must be known and printable ASCII, image
bytes must advance in lockstep with one image base (`img_addr = base +
(dst_pos - dst_start)`), and the terminator is the first zero. A planted
char-printable array container anchors the image base authoritatively; when the
image prefix is not itself NUL-terminated (the tail exists only as an
immediate, so string analysis planted no container) the rule falls back to the
constant `addr - dstpos` shared by all image pairs and the lowest image
address as byte zero. Every selected STORE must lie wholly inside the span (a
wider write crossing the boundary declines), at least two STOREs are required,
and adjacent members must pass `ArraySequence::interfere_between`. Every image
byte of the literal must be read-only (`query_global_properties`), since a
writable array's initial bytes are not what the copy reads at run time. Any
guard miss declines silently and leaves the IR byte-identical to `off`.

Rewrite reuses the heap teardown rather than a parallel implementation: the
driver assembles block-ordered `WriteNode`s and the proven byte array and calls
`constseq.rs (HeapSequence)` `from_rodata_run` / `transform_rodata` through the
`pub(crate)` entry `constseq::recover_heap_rodata`, which builds the typed
`builtin_strncpy(dest, "…", n)` CALLOTHER (the destination pointer is
`base_pointer + base_offset` typed `char *`, the source is
`Funcdata::get_internal_string`) and runs the shared indirect-pair
deduplication plus `remove_store_ops` teardown. The CALLOTHER carries the
`kuna_storecopy` addlflag, and `ActionMarkImplied`'s cover check
(`decompiler/crates/kuna-decomp/src/p6_variables/coreaction_cleanup.rs (check_implied_cover)`) treats it like the STOREs it
replaced: a LOAD whose value is live across it and whose pointer may alias its
destination range stays an explicit statement ahead of it, so a read made
before the copy is never printed after it. Because the rebuilt destination
is a single `PTRADD(base, const)`, address evaluation must be **strict**: every
add/index operand has to be a compile-time constant (depth exhaustion counts as
non-strict). A destination carrying a runtime length/register index (for
example `buf + 13 + strlen(s)` or a length-rounded stack suffix) declines the
root and any same-base non-strict STORE, since folding that index into the base
would relocate the copy to the wrong slot; the broad real-binary A/B sweep
found and rejected exactly that shape. Two further precision guards came out
of the decbench corpus sweep (770 binaries): the run must contain at least two
printable characters (a one-character run is indistinguishable from scalar
control-byte/field initialization, e.g. a termios `c_cc` copy), and the image
anchor's backing segment must not be executable — a mis-traced heritage once
landed on the ELF header, whose `e_shentsize` byte is `0x40` (`'@'`) followed
by NUL and looked like a one-character string. It ships **on** by default
after the 2026-12 evidence: 675/675 datatest assertions with no baseline
drift, the `scripts.pipeline.timeit` budget met after caching the block's
STORE set (+0.87–2.69% on the heavy witness, vs +11.73% uncached), and the
official `optsweep` bidirectional GED over 12,838 decbench functions showed 0
improved / 0 worsened (GED-neutral). It is registered in the
`constsequence` cleanup pool next to `rodatastringcopy` and can be disabled
with `option heaprodatastring off`.

**Length-carried string literals (kuna, option [`fatstr`](../options.md),
default auto; `docs/multilang.md` W3/W4).**
`decompiler/crates/kuna-decomp/src/p5_types/kuna_fatstr.rs (RuleFatStr)`
covers the fourth shape: the string never reaches a frame at all, because a
fat-pointer language passes it as a `(ptr, len)` pair. Rust (`&str`, `&[u8]`)
and Go (`string`) carry the length beside the pointer and never NUL-terminate
the bytes, so the terminator-scanning literal path declines and every constant
string argument renders as a raw rodata address beside a magic length. The
rule reads exactly `len` bytes and reuses the same bounded mechanism the
sequence rules above produce
(`Funcdata::get_internal_string` → `BUILTIN_STRINGDATA`), which needs no
terminator. A CALL argument pair is rewritten only when: both are adjacent
p-code constants (the shape the two words take after constant propagation);
`2 <= len <= 4096`; the pointed-at bytes are **read-only** in the image
(`ArchContext::query_global_properties`, the same literal test
`msvcstrappend` applies), so the rendered literal is a fact of the binary; and
the bytes decode as UTF-8 text — no control characters beyond
newline/tab/CR, at least one alphanumeric — or the pointer's facing type
carries a text **language facet**. The length argument is kept, because the
call really does pass it. At `auto` (the default) the rule acts only when the
image's source language is Rust or Go (the `sourcelang` fact, chapter 01), so
it is a structural no-op on every other binary; `always` drops the language
test for no-signal corpora (a stage-test bytechunk); `off` keeps the raw
pointer. Failure mode mirrors `rodatastring`: any guard miss declines
silently and the output is byte-identical to `off`.

The **language-facet table** the rule consults is the multilang W3 plane's
first slice (`decompiler/crates/kuna-decomp/src/p0_knowledge/kuna_langfacet.rs
(LangFacet)`): a name-keyed side record on the type factory
(`decompiler/crates/kuna-decomp/src/substrate/dtype.rs
(kuna_register_lang_facet, kuna_lang_facet)`) stating what a C-shaped type
*means* in the source language — `RustStr`, `RustSlice` — exactly the
`VariantLayout` pattern, and for the same reason: `type_metatype`'s consumers
match it non-exhaustively, so language meaning rides beside the type, never
inside the lattice. Facets are registered by type providers (the DWARF
import and the language packs, in later slices); nothing populates the table
in this one, so the facet arm of `fatstr`'s evidence test is reachable only
through an explicit registration today.

The option's second recognizer is analysis-side
(`decompiler/crates/kuna-analysis/src/analyzers/strings/kuna_strrecords.rs
(StrRecordPass)`, pass id `fatstrrecords`, registered for a rustc-detected
image, committed under the same `fatstr` mode gate). rustc packs its
unterminated literals back to back in `.rodata`, so the NUL-run string scan
glues adjacent literals into one wrong row — the measured witness read its
three literals as a single 39-byte string. The static `(ptr, len)` records
every Rust literal's length lives in (a PIE's `R_*_RELATIVE` slots in
`.data.rel.ro`, with the length in the unrelocated companion word; absolute
word pairs on a non-PIE) are re-read as length-BOUNDED string facts — exact
byte extents, no terminator — and committed AHEAD of the NUL stream, so the
occupied-address guard retires the glued rows and the data symbol at each
literal spans exactly the literal. Chapter [01](01-program-prep.md) carries
the pass's place in the string family; the guards are the engine rule's own
(read-only backing, `1..=4096`, UTF-8 text, and for the no-relocation direct
arm the NUL scan's minimum of four bytes).

**Ghidra structure members.** A wire bitfield starting at bit `first` with
width `size` occupies `(first + size + 7) / 8` bytes at its declared offset.
Positions count from the least significant bit in the target's byte order.
Kuna retains the declared member type and bit width even when the field fills
whole bytes. A neighboring update can share its machine-word load and store,
and signed fields still require their declared signedness. Structures with
direct or nested bitfields participate in bitfield recovery.

The decoder checks bit positions in memory order across ordinary members and
bitfields. Disjoint members may share a byte. A member with invalid geometry,
an overlap, or a position before the previous accepted member is omitted.
The next decompile response identifies the first omitted member of each
structure. Subsequent valid members keep their declared locations. A recovered
field token carries its enclosing type and component ordinal so Ghidra can
resolve the member. An older stream without an ordinal keeps the field name
as plain text. The transform locates nested fields relative to the root
object and visits intersecting fields from least to most significant in the
accessed word, including fields whose minimal containers have different sizes.
Recovery folds a pointer's definition away only when it is the storage
displacement the recovery removed, or when every reader of the pointer is a
load absorbed into a recovered field write, so no printed expression names
it. A named pointer shared by two reads keeps its definition, and a saved
call result keeps its original evaluation.

**Bitfields** (`decompiler/crates/kuna-decomp/src/p5_types/bitfield.rs`).
Pattern: a struct with sub-byte fields is accessed through shift/mask soup on
a byte container. The six `cleanup` rules fire only when the container's type
*has* declared bitfields (`Datatype::has_bitfields` — the triples collected
from `TypeBitField` in `dtype.rs`): `RuleBitFieldStore`/`RuleBitFieldOut`
trace backward from a store (or mapped write) through the OR/AND/SHIFT web and
re-express it as explicit `INSERT` ops per field
(`decompiler/crates/kuna-decomp/src/p5_types/bitfield/insert.rs
(BitFieldInsertTransform)`); `RuleBitFieldLoad`/`RuleBitFieldIn` trace forward
from a load and re-express the extractions as sign/zero `PULL` ops
(`bitfield/pull.rs (BitFieldPullTransform)`); `RulePullAbsorb`/
`RuleInsertAbsorb` (`bitfield/absorb.rs`) then consolidate a shared byte
container so each field renders as its own `ptr->field = …` statement. All
geometry runs through the endian-aware `bitfield.rs (BitRange)` value type —
bit numbering is where big/little endian diverge, and getting it wrong scrambles
adjacent fields. Failure mode: any trace step the transform cannot prove
(e.g. a masked value escaping to an op outside the recognized web) declines
before mutation, leaving the raw shift/mask expressions in the output; the
type is never consulted speculatively, so untyped code is untouched. A root
that holds exactly one field, such as a load of exactly the field's bytes, is
pulled once immediately after its definition, or at block entry for an input
(`bitfield/pull.rs (apply_root_record)`). DWARF never produces such a root,
because its whole-byte bitfields are plain fields (chapter 01); a C-declared
run of bitfields does. Every existing read, including
MULTIEQUAL and INDIRECT inputs, takes the new scalar output, except that a
mapped (address-tied or persistent) root keeps its MULTIEQUAL and INDIRECT
reads: they describe the storage itself, and taking the field there would
merge it into the whole variable (`t = t.type;`). The original
LOAD or mapped input remains the pull's source; it is never replaced by its
own output. Upstream's complete-root path unsets the load's output and then
destroys that same load, which caused a null-input assertion. Pulling at each
use instead would move reads past stores and repeatedly transform a LOAD
that still feeds a marker. A pull that prints as its LOAD's memory read
(`p->field`) keeps that read's identity when variable folding checks aliasing
stores, calls and frame/global writes ([06](06-variables-and-merge.md)), whether
the LOAD is absorbed or still printed for another reader; a saved value
therefore stays ahead of a write that could change it, including for true
non-byte-aligned bitfields.
Every LOAD-derived pull is placed immediately after its source LOAD, even if
the mask it replaces originally followed a store. Pull absorption cannot move
that read across a store, call, memory-affecting user operation or block edge
(`bitfield/absorb.rs (pull_move_is_order_safe)`), even while the LOAD is still
printed if the pull names its field through the LOAD's pointer: a
read-modify-write's INSERT can absorb the LOAD later, after which a moved pull
would print the read past the store (`return p->mid;` after `p->hi = v;
*q = 7;` for a register-pair return on 32-bit MIPS or PowerPC). Because those
pulls all sit at the LOAD, a second record for the same bits of the same LOAD (same
position, width, signedness and size, shifted or not) reads the first pull's
output instead of cloning the LOAD again (`bitfield/pull.rs
(reuse_loaded_pull)`): a word loaded once and tested several times after a
call prints one saved field read, not one per test. A complete record whose
value lives in mapped storage keeps its own pull, so that storage is still
written.

Type inference runs before these transforms, so the transforms' own outputs
are the only values they retype. Two kuna rules keep the field's type and
sign visible earlier. A LOAD or STORE whose pointer reaches exactly the whole
bytes of one bitfield moves the field's integer type at that width, as a plain
member would (`bitfield.rs (whole_byte_field_value)`, applied in
`coreaction_infertypes.rs (propagate_load_store)` when the pointer itself
names no type there), so a constant compared with or stored into an
8-bit field is a number, not a character literal. And a SUBPIECE that leaves
a signed field in the most significant bits of its output marks the field
sign-extended, the same condition the trace applies at its root, so
`SEXT(SUBPIECE(x))` of a signed whole-byte field pulls it (`s.a`) rather than
leaving a raw byte read. A constant compared with a root pull is retyped to
the field, as a compare record's constant is
(`bitfield/pull.rs (retype_compared_constants)`).

A write of exactly one whole-byte field into a mapped Varnode (`t.type = 6` on
a stack struct) starts the insert trace at the write's own output, which is
field-aligned. That output is the field only after the write, so the trace
lifts it through its defining op to the written value before recording a
field write, and declines if it cannot (`bitfield/insert.rs
(process_backward)`); upstream recorded the output itself and the INSERT
re-stored the field's old byte. `RuleBitFieldIn` likewise never takes a
constant as a pull root.

**Preferred splits**
(`decompiler/crates/kuna-decomp/src/p5_types/prefersplit.rs
(PreferSplitManager)`). The inverse of §5.5: some processors keep two logical
values in one physical register (SIMD halves), and the spec can declare a
`<prefersplit>` table of storage+offset records. Wherever the whole register
appears as the single producer/consumer of a COPY/PIECE/SUBPIECE/LOAD/STORE/
INT_ZEXT, the manager rewrites that op into two piece-ops (each opcode has a
paired `test*`/`split*` guard, and the op-insertion order is transcribed
exactly because it is output-determining); a second sweep (`split_additional`)
cleans up temporaries the first sweep exposed. Honest port status: the
transforms are ported and unit-tested, but the pass-0 heritage hook that
drives them (`decompiler/crates/kuna-decomp/src/p3_dataflow/heritage.rs
(Heritage::heritage)`) is a documented stub — inert for every architecture
without split records, which is the entire current test surface, so no live
output depends on it yet.

**Type vote** (`typevote`, default on; kuna;
`decompiler/crates/kuna-decomp/src/p5_types/kuna_typevote.rs (ActionTypeVote)`,
run after the merge passes, before names and casts): a variable whose type is
still `undefinedN` (1, 2, 4 or 8 bytes, no instance type-locked or constant)
takes the type the ops on its instances vote for. Logical shifts and zero
extension vote unsigned; arithmetic shifts, sign extension, signed compares,
divides and overflow tests vote signed; a COPY from or to an `int`/`uint`
value votes its signedness with weight 3; other integer arithmetic, bitwise
ops and equality tests vote numeric; float ops vote float. Integer votes give
`int`/`uint` of the size (signed unless unsigned outvotes it), float votes at
4 or 8 bytes give `float`/`double`, and no vote leaves the variable undefined.
The prototype stays the prototype's: a value that reaches a RETURN (through
copies, register pair joins, extensions and truncations) is not voted, and a
parameter takes only an unsigned vote, since an undefined parameter already
prints as unsigned in the signature. A piece of a union (`TYPE_PARTIALUNION`,
which also prints as `undefinedN`) keeps its type, because its union field
reads hang on it. Merge copies added after type inference start untyped, so a
parameter printed `unsigned int a1` read as `(unsigned int)a1 >> 0x18`; voted,
it reads `a1 >> 0x18`. The variables left undefined are union pieces,
odd-sized (3, 5, 6, 7 byte) values and returned values.
