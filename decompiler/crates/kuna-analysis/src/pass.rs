//! The program-prep analysis-pass interface.
//!
//! Generalizes the de-facto contract already used by [`crate::loader::elf_plt`]
//! (`resolve_plt_imports(&object::File) -> Vec<PltSym>`): a focused module that
//! reads the parsed object and produces a flat, deduplicated set of *facts*,
//! never panicking and never failing -- it only ever contributes *more*
//! knowledge (names, types, entries). A driver merges the facts from all enabled
//! passes and commits them once into the engine's symbol/type tables.
//!
//! This is the boundary every new analysis (string detection, demangling, DWARF,
//! function-start discovery, library prototypes, ...) plugs into; see
//! `docs/missing-analyses.md` for the roadmap. The concrete passes will land as
//! `loader`/`analyzers/*` modules implementing [`AnalysisPass`].

use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_symbolnamechars::{sanitize_symbol_name, NameChars};

use crate::listing::Listing;
use crate::loadimage_object::ObjectLoadImage;

/// The phase a pass feeds, mirroring the kuna phase model (`docs/phases.md`).
/// Program-prep analyses are P0/P1; a few (e.g. jump-table post-typing
/// refinement) feed back into P2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// P0 -- knowledge & configuration plane (symbol DB facts).
    P0,
    /// P1 -- image & code partition (the loader/analyzer tier).
    P1,
    /// P2 -- flow & op-graph recovery (post-typing feedback).
    P2,
}

/// The declaration of a program's user entry, applied to the one function the
/// image has under one of `spellings`, unless another source declares it.
#[derive(Clone, Debug)]
pub struct UserEntryDecl {
    /// The names the function can carry: the C one, and on i386 the assembler's
    /// spelling of it (`_main`).
    pub spellings: Vec<String>,
    /// `AddressOfEntryPoint`. The loader calls what is there, not the C runtime,
    /// so a function at that address does not take this declaration.
    pub image_entry: u64,
    /// The convention the declaration names, where the image's default is not it.
    pub model: Option<&'static str>,
    pub pieces: kuna_decomp::fspec::PrototypePieces,
    /// The SDK's names for the types of `pieces`
    /// ([`crate::protos::kuna_wintypes::respell`]), empty with `wintypes off`. The
    /// commit builds them, and only where it applies the declaration: a project's
    /// header defines every type an image has.
    pub sdk_names: &'static [&'static str],
}

/// What kind of symbol a [`SymFact`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymKind {
    /// A function entry point.
    Function,
    /// A typed/untyped data object.
    Data,
}

/// A recovered symbol fact: an address gets a name.
#[derive(Clone, Debug)]
pub struct SymFact {
    /// Virtual address the symbol is at.
    pub addr: u64,
    /// The recovered (already demangled, if applicable) name.
    pub name: String,
    /// Function vs data.
    pub kind: SymKind,
    /// The fact the name comes from, and its spelling there
    /// ([`crate::kuna_namesource`]).
    pub origin: crate::kuna_namesource::NameOrigin,
}

/// A named data global: a symbol-table / DWARF data object at `addr` whose
/// storage spans `size` bytes.
///
/// Distinct from a plain [`SymFact`]`{Data}`: it carries the object's **byte
/// size** so the commit can map a covering `SymbolEntry` of the right extent.
/// A `SymFact{Data}` is installed with a size-1 code type, so a 4-/8-byte
/// memory access (`mov [max_width], eax`) queries `queryContainer(addr, 4)` and
/// finds nothing — the global renders `dat_<addr>` instead of `max_width`. This
/// fact maps the symbol with an `undefined<size>` type so the container query
/// matches at the real access width. Matches how **IDA Pro / Ghidra** name data
/// globals from the symbol table (`ApplyDataArchiveAnalyzer` / the symtab import).
///
/// Produced by the DWARF pass (top-level `DW_TAG_variable` with `DW_OP_addr`),
/// which resolves the variable's `DW_AT_type` to its byte size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataObjectFact {
    /// Virtual address of the data object.
    pub addr: u64,
    /// The recovered symbol name.
    pub name: String,
    /// Byte size of the object's storage (from `DW_AT_type`), `>= 1`.
    pub size: u32,
    /// The fact the name comes from, and its spelling there
    /// ([`crate::kuna_namesource`]).
    pub origin: crate::kuna_namesource::NameOrigin,
}

/// A detected NUL-terminated string literal: a `char[len]` data object at `addr`.
///
/// `len` is the byte length **including** the terminating NUL (visible chars + 1),
/// matching what `DataUtilities.createData` / a `char[N]` array should span — the
/// length the commit boundary passes to `get_type_array` so the printer renders the
/// literal.  Produced by [`crate::strings`] (the kuna analog of Ghidra's
/// `StringsAnalyzer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StringFact {
    /// Virtual address of the first string byte.
    pub addr: u64,
    /// Array length in bytes, including the trailing NUL (visible_len + 1).
    pub len: u32,
}

/// (kuna `blobs`) An embedded image or archive: `len` bytes at `addr` that
/// walk as one whole file of `kind`. The commit plants it as `<kind>_<addr>`,
/// an `unsigned char[len]`, wherever no symbol already covers the address.
/// Produced by [`crate::analyzers::blobs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlobFact {
    /// Virtual address of the file's first byte.
    pub addr: u64,
    /// The file's exact length in bytes.
    pub len: u64,
    /// Which container it is.
    pub kind: crate::analyzers::blobs::BlobKind,
}

/// A Mach-O Core Foundation constant string (`__cfstring` entry). The entry is a
/// `CFString` struct (isa, flags, char pointer, length); `bytes` is the UTF-8 of
/// the string its char pointer targets, already resolved through chained fixups
/// and UTF-16-decoded when the flags say so. The commit seam types the entry an
/// opaque `struct __CFString` (whose pointer is `CFStringRef`) and pre-seeds the
/// `StringManager` at `addr` with `bytes`, so a reference to the entry renders the
/// string literal instead of `dat_<addr>`.
/// Produced by [`crate::analyzers::cfstring`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CFStringFact {
    /// Virtual address of the `__cfstring` entry (the struct, not its char data).
    pub addr: u64,
    /// The UTF-8 string bytes (no trailing NUL), the entry's char pointer resolved.
    pub bytes: Vec<u8>,
    /// Byte span of the entry (four pointer words). The type the commit plants
    /// covers exactly this span: sized from the string, a long one would overrun
    /// the next entry and hide it.
    pub size: u32,
}

/// A processor-context decode-mode paint: set context variable `var` to `value`
/// starting at `addr` (up to the next change point, or — if `end` is set — over
/// the explicit `[addr, end)` range). Produced by [`crate::loader::arm_markers`]
/// (the kuna analog of ARM's `ARM_ElfExtension`/`ArmSymbolAnalyzer` `TMode`
/// painting) and applied by the console's `commit_analysis_output` via the
/// engine's `ContextDatabase` (`set_variable` / `set_variable_region`, the exact
/// analog of Ghidra's `programContext.setValue(TMode, …)`).
///
/// `var` is a `&'static str` because the only producer paints SLEIGH-defined
/// context registers known at compile time (`"TMode"`); the commit boundary swallows
/// a "variable not registered" error so painting a var the active language does
/// not define (e.g. `TMode` on x86-64) is a faithful no-op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextPaint {
    /// Virtual address the paint starts at (already normalized — e.g. the Thumb
    /// FUNC LSB is masked off before this is emitted).
    pub addr: u64,
    /// Optional explicit end (exclusive) of the painted range. `None` paints from
    /// `addr` to the next change point (Ghidra's per-symbol `setValue(v,a,a,val)`
    /// point-set shape); `Some(end)` paints the bounded range `[addr, end)`.
    pub end: Option<u64>,
    /// The SLEIGH context variable name to paint (e.g. `"TMode"`).
    pub var: &'static str,
    /// The (unshifted) value to set.
    pub value: u32,
}

/// A function the known-no-return list matched: the engine should mark its
/// FunctionSymbol no-return. Produced by [`crate::loader::noreturn`] (the kuna
/// analog of Ghidra's `NoReturnFunctionAnalyzer`, "Known").
///
/// Carries the symbol **address** as well as the matched name. The address is the
/// stable key: demangling renames the funcsym before it is installed (a mangled
/// C++ no-return symbol like `_ZSt9terminatev` becomes `std::terminate` in scope
/// `std`), so a name-based commit (`query_global_function("_ZSt9terminatev")`)
/// misses it. The commit instead resolves the FunctionSymbol by address
/// (`Database::find_function_across_scopes(addr)`) — the same address the funcsym
/// was installed at — and only falls back to the name path when the address does
/// not resolve. Mirrors how `CallFixupAnalyzer`/`NoReturnFunctionAnalyzer` operate
/// on the already-installed function object, not on the raw symbol string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoReturnFact {
    /// Virtual address of the matched function symbol (the install address; stable
    /// across demangling).
    pub addr: u64,
    /// The matched function's original (pre-demangle) symbol name — the fallback
    /// resolution key when no function is installed at `addr` (e.g. an import that
    /// only exists as a PLT-named stub).
    pub name: String,
}

/// (kuna) A function a no-return rule would have concluded, but for a point an
/// exception can resume it at that the image's tables do not state, or a landing
/// pad kuna has not decoded. It keeps the default (its calls return); the commit
/// drops it when another rule concluded the function, and its render says why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoReturnRefusal {
    /// The function's entry.
    pub addr: u64,
    /// Why the rule did not conclude it.
    pub reason: &'static str,
}

/// A named, typed function-LOCAL recovered from DWARF (`DW_TAG_variable` /
/// `DW_TAG_formal_parameter` with a `DW_OP_fbreg` stack location), to be installed
/// in the owning function's stack scope so the decompiler renders `int count`
/// instead of `local_1c`. Produced by [`crate::dwarf`] (subtask 3 — the kuna
/// analog of `DWARFFunctionImporter.processSubprogram`'s `commitLocal` loop +
/// `DWARFVariable.readLocalVariableStorage`).
///
/// `stack_offset` is already in **kuna stack-space coordinates** (the same space
/// the console `map addr s<off> ...` directive addresses): the producing pass has
/// added the place of the function's `DW_AT_frame_base` to the raw `DW_OP_fbreg`
/// offset (for GCC's base, `stack_offset = call_frame_cfa + fbreg`, faithful to Ghidra's
/// `DWARFExpressionEvaluator` — `DW_OP_call_frame_cfa` pushes a stack varnode at
/// `getCallFrameCFA()`, then `DW_OP_fbreg` adds the LEB128 offset; see
/// `x86-64.dwarf` `<call_frame_cfa value="8"/>`). It is the raw (signed) stack
/// offset; the commit boundary wraps it to the stack space's unsigned address.
///
/// The commit parks each fact on its owning function (keyed by `func_addr`) and
/// re-seeds it into the freshly-rebuilt `Funcdata`'s `ScopeLocal` at decompile
/// time via the same `seed_mapped_symbols` path the console `map addr` directive
/// uses — a typelock|namelock stack symbol. Bound to the real-ELF DWARF path
/// (gated on the `dwarf` pass flag); the XML datatest path never produces one.
#[derive(Clone, Debug)]
pub struct LocalFact {
    /// Virtual address of the OWNING function's entry (`DW_AT_low_pc`); the key the
    /// commit uses to attach the local to the right function's stack scope.
    pub func_addr: u64,
    /// The DWARF source name of the local (e.g. `file`, `elf_header`).
    pub name: String,
    /// The recovered kuna [`Datatype`](kuna_decomp::dtype::Datatype), mapped from
    /// the variable's `DW_AT_type` DIE by the typed-signature path's mapper.
    pub type_: std::rc::Rc<kuna_decomp::dtype::Datatype>,
    /// The stack offset in kuna stack-space coordinates (the frame base plus `fbreg`),
    /// signed; the commit wraps it to the unsigned stack address.
    pub stack_offset: i64,
}

/// (kuna `libctypes`) A data symbol whose TYPE the analysis tier knows outright:
/// the address, the name it is installed under, and the recovered type.
///
/// The one producer today is
/// [`crate::protos::kuna_libctypes::LibcTypesPass`]'s stdio-stream step. Where
/// [`DataObjectFact`] and the loader's `.dynsym` data stream give an object a
/// NAME and leave its type to propagation, a stream slot's type is a
/// declaration: a `stdout` the dynamic linker fills is a `FILE *`, whatever the
/// one function in front of the analyst happens to do with it.
///
/// The commit (`engine.rs::commit_analysis_output`) maps each through
/// `add_symbol_mapped` with `typelock | namelock`, ahead of the loader data
/// stream so the typed claim wins the address and behind the DWARF globals and
/// the string literals so a richer source keeps it.
#[derive(Clone, Debug)]
pub struct TypedDataFact {
    /// Virtual address of the object.
    pub addr: u64,
    /// The name the symbol is installed under.
    pub name: String,
    /// The recovered kuna [`Datatype`](kuna_decomp::dtype::Datatype) for the
    /// object at that address.
    pub type_: std::rc::Rc<kuna_decomp::dtype::Datatype>,
}

/// (kuna `swifttypes`) One register-pinned parameter of the function at
/// `func_addr`: slot `index` is `name`, of `type_`, in register `reg`. The
/// commit resolves the register through the language and seeds the
/// function's decompile with it as a `map param` would, so the function is
/// decompiled with that parameter locked and the rest recovered. For a
/// convention no model describes (Swift's `self` in `x20` / `r13`).
#[derive(Clone, Debug)]
pub struct ParamLockFact {
    pub func_addr: u64,
    pub index: i32,
    pub name: String,
    pub reg: &'static str,
    pub type_: std::rc::Rc<kuna_decomp::dtype::Datatype>,
}

/// (kuna `swifttypes`) The facts the Swift type-layout arm produces, kept
/// apart so the commit can drop them whole under `option swifttypes off`:
/// the typed metadata records, the accessor prototypes and the
/// register-pinned `self` parameters. (The layouts themselves are interned
/// in the type factory as the pass builds them; unreferenced, they change
/// nothing.)
#[derive(Default, Clone, Debug)]
pub struct SwiftTypeFacts {
    pub typed_data: Vec<TypedDataFact>,
    pub prototypes: Vec<kuna_decomp::fspec::PrototypePieces>,
    pub param_locks: Vec<ParamLockFact>,
    /// (kuna `swiftcall`) The calling convention of each method, initializer
    /// and accessor, and the name and type of its `self`.
    pub models: Vec<ModelFact>,
    pub input_hints: Vec<InputHintFact>,
    /// Swift functions of a module, no type's members, by entry address: a
    /// call to one passes no `self` and leaves `swiftself` as it was.
    pub no_self: Vec<u64>,
    /// The `swiftself` and `swifterror` registers, once a convention is bound.
    pub regs: Option<(&'static str, &'static str)>,
}

/// (kuna `swifthelpers`) The facts the Swift helper arm produces, kept apart
/// so the commit can drop them whole under `option swifthelpers off`: the
/// helper and accessor names, the caches they fill and their prototypes.
#[derive(Default, Clone, Debug)]
pub struct SwiftHelperFacts {
    pub symbols: Vec<SymFact>,
    pub fid_names: Vec<FidMatch>,
    pub typed_data: Vec<TypedDataFact>,
    pub prototypes_at: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
}

/// (kuna `valuewitness`) The value-witness arm's facts, kept apart so the
/// commit can drop them whole under `option valuewitness off`: the witness
/// functions' names and prototypes, and the tables `swifttypes` did not
/// type through static metadata (committed only when it is on too).
#[derive(Default, Clone, Debug)]
pub struct SwiftWitnessFacts {
    pub names: Vec<SymFact>,
    pub prototypes: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
    pub typed_data: Vec<TypedDataFact>,
}

/// The function at `func_addr` follows the cspec prototype model `model`,
/// its signature otherwise unknown: its parameters, and the arguments of
/// every direct call to it, are recovered under that model.
#[derive(Clone, Debug)]
pub struct ModelFact {
    pub func_addr: u64,
    pub model: &'static str,
    /// Optional stack bound that requires a decoded leaf body before binding.
    pub leaf_stack_inputs: Option<LeafStackInputs>,
    /// The convention's implicit context register may or may not be a
    /// parameter (a Swift struct member's `self`): a call passes it only
    /// when the caller set it for that call.
    pub maybe_self: bool,
}

pub use crate::pclntab::kuna_goabi0_leaf::LeafStackInputs;

/// The input of the function at `func_addr` in register `reg` is `name`, of
/// `type_` when that is known, when the function's own analysis finds it
/// reads that register
/// (an unlocked hint, see `kuna_decomp::kuna_inputhints`).
#[derive(Clone, Debug)]
pub struct InputHintFact {
    pub func_addr: u64,
    pub reg: std::borrow::Cow<'static, str>,
    pub name: String,
    pub type_: Option<std::rc::Rc<kuna_decomp::dtype::Datatype>>,
}

/// A source-line annotation to attach to a decompiled instruction: at `addr`,
/// the instruction came from source location `text` (e.g. `debug_symbol.c:122`).
/// The commit boundary (`engine.rs::commit_analysis_output`) installs each into the
/// architecture's `commentdb` as a `Comment::user2` (the instruction-comment
/// type the C printer emits as a `/* ... */` line at the op's address).
///
/// The kuna analog of Ghidra's `DWARFLineInfoCommentScript.addSourceLineInfo`,
/// which walks each compilation unit's `.debug_line` rows
/// (`DWARFLine.getAllSourceFileAddrInfo`) and `appendComment(addr, EOL,
/// "%s:%d".formatted(fileName, lineNum))`. Produced by the CVF `.trace` lines pass and
/// [`crate::dwarf::DwarfLinesPass`] (the `.debug_line` parse, gated on the
/// `dwarf_lines` flag, default-off); empty otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentFact {
    /// Virtual address of the OWNING function's entry; the C printer keys comments
    /// by `(funcaddr, addr)`, so a comment is placed in the right function.
    pub func_addr: u64,
    /// The instruction virtual address the comment is attached to (a `.debug_line`
    /// row's `address`).
    pub addr: u64,
    /// The comment body — the source location, `file:line` (no `/* */`; the printer
    /// adds the C delimiters).
    pub text: String,
}

/// A tracked register **value** to seed at a function entry: at `func_addr`, the
/// register named `reg` holds the constant `value`. Distinct from
/// [`ContextPaint`] (which steers SLEIGH instruction *decode* via a context BIT):
/// this seeds a register-VALUE the decompiler's constant analysis propagates (the
/// kuna analog of Ghidra's `ProgramContext.setRegisterValue` / the console
/// `set track <reg> <val> <start> <end>`). Produced by
/// [`crate::loader::mips_markers`] (the kuna analog of Ghidra's
/// `MipsAddressAnalyzer`), which seeds `t9 = func_addr` per function — the MIPS PIC
/// ABI convention (a function is reached via `jalr t9`, so on entry `t9` holds the
/// callee entry). That lets a PIC prologue's `addu gp,gp,t9` fold to the real `$gp`,
/// so `$gp`-relative GOT/`.sdata` loads resolve to concrete addresses.
///
/// The commit boundary (`engine.rs::commit_analysis_output`) resolves `reg` to its
/// register varnode and calls `create_set(func_addr, func_addr+1)` + pushes a
/// `TrackedContext{loc, val}` — the exact `IfcSettrackedrange` recipe. The
/// per-function `build_arch_handle` then snapshots the track base into the handle,
/// and `ActionConstbase` (S3) emits `COPY #val -> reg` at the entry block, feeding
/// constant propagation. `reg` is a `&'static str` because the only producer names
/// SLEIGH registers known at compile time (`"t9"`); the commit boundary swallows a
/// "register not found" error so seeding a register the active language does not
/// define is a faithful no-op (belt-and-suspenders on top of the MIPS-only gate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackedRegFact {
    /// Virtual address of the function entry the value is seeded at.
    pub func_addr: u64,
    /// The SLEIGH register name to seed (e.g. `"t9"`).
    pub reg: &'static str,
    /// The constant value the register holds at `func_addr`.
    pub value: u64,
}

/// A function whose name matched a cspec call-fixup `<target>`: the engine should
/// tag it with that fixup's inject id so the CALL is replaced by the fixup body.
/// Produced by [`crate::callfixup`] (the kuna analog of Ghidra's
/// `CallFixupAnalyzer`).
///
/// Carries the **original installed name** (not the matched fixup name), like
/// [`AnalysisOutput::noreturn`] does: the commit boundary resolves the real
/// FunctionSymbol via `query_global_function(func_name)` and re-derives the fixup
/// the same way the pass did. A name that no longer resolves (or already carries a
/// fixup) is the faithful no-op (Ghidra only sets when `getCallFixup()==null`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFixupFact {
    /// The matched function's installed name (e.g. `mcount`, `__fentry__`).
    pub func_name: String,
}

/// A function the FID matcher re-identified by full-hash fingerprint: at `addr`,
/// the function's instruction-stream fingerprint matched a known-library record
/// whose name is `name` (e.g. `kuna_crc32`). Produced by [`crate::fid::FidPass`]
/// (the kuna analog of Ghidra's FID identification analyzer) — the capability that
/// renames a `FUN_<addr>`/`sub_<addr>` in a **stripped** binary back to its library
/// name purely by fingerprint.
///
/// Distinct from a [`SymFact`]: the commit SymFact path is an *idempotent add* and
/// would no-op on the already-installed (placeholder-named) function. FID instead
/// **renames** the existing function — resolved by ADDRESS — and only when it still
/// carries an engine `FUN_*`/`sub_*` placeholder (the label gate); a real
/// `.symtab`/DWARF name is never overwritten. See `engine.rs::commit_analysis_output`
/// (the FID rename arm) and `docs/history/fid-design.md` §6.2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FidMatch {
    /// Virtual address of the re-identified function's entry (the rename target).
    pub addr: u64,
    /// The library name the full-hash fingerprint matched (e.g. `kuna_crc32`).
    pub name: String,
    /// A code-signature guess (FID, FLIRT) rather than a name the binary's own
    /// metadata states (PDB, Objective-C, Swift). Signature names at one address
    /// apply only when they all agree, and never over a metadata name.
    pub by_signature: bool,
    /// The fact the name comes from, and its spelling there
    /// ([`crate::kuna_namesource`]).
    pub origin: crate::kuna_namesource::NameOrigin,
}

/// Which option decides whether a [`ConstRange`] is committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstGate {
    /// `objc`: the ObjC selector/class/super/protocol reference slots.
    ObjcRefs,
    /// `objcivars`: the ObjC ivar offset variables in `__objc_ivar`.
    ObjcIvars,
}

/// A `[first, last_open)` byte range whose contents the engine may fold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConstRange {
    pub first: u64,
    pub last_open: u64,
    pub gate: ConstGate,
}

/// The facts one analysis contributes. Every field is additive and may be empty;
/// merging two outputs is concatenation (the driver dedups by address).
#[derive(Default, Debug)]
pub struct AnalysisOutput {
    /// Validated PPC32 JMP_SLOT metadata, consumed only by caller-local flow proof.
    pub ppc32_pic_slots: Vec<kuna_decomp::kuna_ppc32piccalls::ImportSlot>,
    /// `(addr, name, kind)` -> seed `Database::add_function` / symbol map.
    pub symbols: Vec<SymFact>,
    /// Unique AMD64 Go function-table entry of the blocking status receive helper.
    pub go_chanrecv2: Option<u64>,
    /// Named, sized data globals (the symbol-table / DWARF data objects). Mapped
    /// into the global scope with an `undefined<size>` type so a memory access of
    /// the object renders its NAME (`max_width`) not `dat_<addr>`. See
    /// [`DataObjectFact`]. Produced by the DWARF pass; empty otherwise.
    pub data_objects: Vec<DataObjectFact>,
    /// Discovered function entry points (for stripped targets).
    pub entries: Vec<u64>,
    /// (kuna) Function bodies that describe exactly one function, as `[start, end)`.
    /// The commit boundary rejects any [`Self::entries`] VMA strictly inside one of
    /// these — a discovered entry in the middle of a body is a landing pad /
    /// gap-walk artifact, not a function. Produced by
    /// [`crate::entry::kuna_fdeinterior`] (`.eh_frame` FDEs),
    /// [`crate::entry::kuna_pdatainterior`] (`.pdata` records) and
    /// [`crate::pclntab`] (a Go binary's `functab`, the linker's own extent for
    /// every function), so the list is empty whenever their gates are off and the
    /// suppression is a no-op.
    pub fde_bodies: Vec<(u64, u64)>,
    /// (kuna) Function entries strictly inside an FDE body that the image itself
    /// enters from outside it — the extra entry points of a multi-entry `.cold`
    /// fragment. Added after the [`Self::fde_bodies`] suppression. Produced only by
    /// [`crate::entry::kuna_coldentry`] (`coldentry`).
    pub fde_interior_entries: Vec<u64>,
    /// (kuna) PDB procedure extents that describe exactly one function, as
    /// `[start, end)`, sorted and disjoint. Applied after [`Self::fde_bodies`],
    /// only where a function is committed at `start` (a `static` function has an
    /// `S_LPROC32` but no public, and nothing may leave its code with no function),
    /// and only to the entries that function's own decode reaches. Produced only by
    /// [`crate::pdb::kuna_pdbinterior`] (`pdbinterior`), so the list is empty
    /// whenever that gate or `pdb` is off.
    pub pdb_bodies: Vec<(u64, u64)>,
    /// Optional Ghidra-faithful names for a *subset* of [`Self::entries`], keyed by
    /// VMA. An overlay the commit boundary consults: when a discovered entry VMA appears
    /// here, the commit names the function with the supplied name (e.g. `_INIT_0`,
    /// `_FINI_0`, `_DT_INIT`) instead of the generic `name_function` `sub_<addr>`;
    /// an entry absent from the overlay is named generically, exactly as before.
    ///
    /// This is the kuna analog of `ElfProgramBuilder.createDynamicEntryPoints`, which
    /// names each `DT_INIT`/`DT_FINI` array element `_INIT_<i>` / `_FINI_<i>` /
    /// `_PREINIT_<i>` (i = the element's index in the array) and the single
    /// `DT_INIT`/`DT_FINI` entries `_DT_INIT` / `_DT_FINI`. Produced ONLY by
    /// [`crate::entry`]'s dynamic oracle (oracle 2); the other oracles leave the
    /// overlay empty so their entries keep the generic `sub_<addr>` name. Kept as a
    /// parallel overlay (NOT folded into [`Self::entries`]) so the *discovery* set —
    /// WHICH VMAs are found — is byte-identical to before this overlay existed.
    ///
    /// The commit keeps its idempotent `find_function` no-op, so a non-stripped
    /// binary's real `.symtab`/`.dynsym` name still wins — only a genuinely new
    /// (never-symboled) array-element start receives the `_INIT_<i>` name.
    pub entry_names: Vec<(u64, String)>,
    /// (kuna) The source of an [`Self::entry_names`] name the analysis does not
    /// compose, by address and name: `machomain`'s `main`, which is the Mach-O
    /// `LC_MAIN` convention ([`NameSource::LcMainConvention`]). Every other
    /// overlay name is [`NameSource::Composed`].
    ///
    /// [`NameSource::LcMainConvention`]: crate::kuna_namesource::NameSource::LcMainConvention
    /// [`NameSource::Composed`]: crate::kuna_namesource::NameSource::Composed
    pub entry_name_sources: Vec<(u64, String, crate::kuna_namesource::NameSource)>,
    /// Functions that do not return (`exit`, `abort`, ...), by `(addr, name)`.
    /// The commit resolves each by ADDRESS (stable across demangling), falling
    /// back to the name path. See [`NoReturnFact`].
    pub noreturn: Vec<NoReturnFact>,
    /// (kuna `noreturn_known`) The addresses at which a listed name does not mean
    /// "never returns". [`Self::merge`] drops the no-return facts already held
    /// there. See `listing/kuna_returningname.rs`.
    pub returning_names: Vec<u64>,
    /// (kuna `noreturn_propagate`, `noreturn_disc`) The functions a no-return rule
    /// refused. See [`NoReturnRefusal`].
    pub noreturn_refusals: Vec<NoReturnRefusal>,
    /// (kuna, Ghidra-gap) Addresses of `call error(nonzero,…)` / `error_at_line`
    /// sites whose fall-through must be PRUNED — glibc `error()` with a nonzero
    /// constant status calls `exit()` and never returns, so the CALL must not fall
    /// through (Ghidra flags it "Subroutine does not return"). Committed as
    /// `CALL_RETURN` flow overrides at the decompile boundary; without this the
    /// flow-follower walks past the call into the NEXT function and absorbs it
    /// (the boundary-overrun class, ~50% of kuna's Ghidra GED gap).
    pub no_fallthru_calls: Vec<u64>,
    /// (kuna `callerreads`) Every direct call of the Listing walk as `(callee
    /// entry, return address)`; the decompile step decodes a `void` function's
    /// callers from there.
    pub call_returns: Vec<(u64, u64)>,
    /// (kuna `kernelbug`) A Linux kernel image's `__bug_table` entries, one per
    /// `WARN`/`BUG` trap. Parked on the architecture for the flow
    /// (`kuna_decomp::kuna_kernelbug`); empty on every other image.
    pub kernel_bugs: Vec<kuna_decomp::kuna_kernelbug::KernelBugSite>,
    /// (kuna `kernlog`) A Linux kernel module's level-prefixed message literals,
    /// each starting at its `KERN_SOH` byte. Planted ahead of `strings` at the
    /// commit, under the option's gate; empty on every other image.
    pub kernlog_strings: Vec<StringFact>,
    /// (kuna `poolextents`) The ARM32 literal pools the Listing's trusted
    /// instructions prove, as sorted, disjoint `[lo, hi)` word runs; the flow
    /// walk's `funcboundflow` bound ends a call's fall-through at one. Empty
    /// without the Listing and on every other target.
    pub arm_pool_extents: Vec<(u64, u64)>,
    /// Extra read-only address ranges (e.g. `.got` after relocation).
    pub readonly: Vec<(u64, u64)>,
    /// (kuna) Ranges whose loaded contents are constant by construction, each
    /// behind the option its [`ConstGate`] names. Committed like the `dynrelocs`
    /// RELRO slots: painted read-only *and* foldable without the program-wide
    /// `option readonly`. Produced only by the `objc` pass; empty otherwise.
    pub const_ranges: Vec<ConstRange>,
    /// (kuna `objcivars`) `(method label, Class *)`: the typed `self` of an
    /// Objective-C method whose class got an instance struct. Applied to the
    /// matching entry of [`Self::prototypes`] at the commit when the gate is on.
    pub objc_self_types: Vec<(String, std::rc::Rc<kuna_decomp::dtype::Datatype>)>,
    /// The `self` of each Objective-C method only a symbol names (a direct
    /// method): an unlocked hint on its first argument register, typed
    /// `Class *` under `objcivars`.
    pub objc_self_hints: Vec<InputHintFact>,
    /// (kuna `itaniumrtti`) The `this` of each member function of an Itanium
    /// class: an unlocked hint on the first argument register, typed `C *`.
    pub itanium_this_hints: Vec<InputHintFact>,
    /// (kuna) Address ranges holding an **external reference** — an import slot
    /// whose contents the dynamic loader fills in with the address of a function
    /// living in another image (a PE IAT entry or a typed Mach-O lazy/non-lazy
    /// symbol-pointer indirect entry). Committed as
    /// `Varnode::externref` in the symbol-table property map, which is the one
    /// flag `ActionDeindirect` requires before it will resolve a `CALLIND` through
    /// a global to the FunctionSymbol registered at that address. Produced by the
    /// `peimportcall` pass; empty for formats without such typed slots. See
    /// [`crate::loader::kuna_peimportcall`].
    pub externref: Vec<(u64, u64)>,
    /// (kuna `elfgotimports`) The import each loader import slot holds, as
    /// `(slot VMA, import name)`. Committed as a `FunctionSymbol` in the symbol
    /// table, so `query_function` resolves a read or a call through the slot to
    /// the import, but never registered in the function inventory: the slot is a
    /// pointer word, not a function.
    pub import_slot_names: Vec<(u64, String)>,
    /// (kuna `machodataslots`, `elfgotimports`) The [`Self::import_slot_names`]
    /// slots whose import is a data object, so the slot's own value is the
    /// object's address.
    pub data_import_slots: Vec<u64>,
    /// (kuna `elfgotimports`) The [`Self::import_slot_names`] slots whose import
    /// is a function, so the slot's own value is the function's address.
    pub function_import_slots: Vec<u64>,
    /// Detected NUL-terminated string literals (a typed `char[N]` per address).
    pub strings: Vec<StringFact>,
    /// (kuna `fatstr`) Length-BOUNDED string literals recovered from static
    /// `(ptr, len)` records (`strings::kuna_strrecords`): `len` is the exact
    /// byte count, there is NO terminator, and the commit arm plants these
    /// BEFORE [`Self::strings`] so a glued NUL-run row at the same address is
    /// retired by the occupied-address guard.
    pub bounded_strings: Vec<StringFact>,
    /// (kuna `widestrings`) Detected NUL-terminated UTF-16LE string literals — the
    /// `StringsAnalyzer` `allCharWidths` width kuna did not carry. Kept apart from
    /// [`Self::strings`] because the commit boundary types them differently (a
    /// `wchar2[N]`, whose element count is `len / 2`) and gates them separately.
    /// Produced by [`crate::strings::kuna_widestrings`].
    pub wide_strings: Vec<StringFact>,
    /// (kuna `widestrings32`) Detected NUL-terminated 4-byte (`wchar_t` on ELF,
    /// `char32_t`) string literals, each committed as a `wchar4[N]` (element
    /// count `len / 4`). Produced by [`crate::strings::kuna_widestrings32`] at the
    /// deferred scalar-operand commit, where the operand targets it weighs are known.
    pub wide_strings32: Vec<StringFact>,
    /// (kuna `cfstrings`) Mach-O Core Foundation constant strings (`__cfstring`):
    /// one per entry whose char pointer resolved to a string. The commit seam
    /// types each entry an opaque `struct __CFString` and pre-seeds the
    /// `StringManager`, so a reference renders the literal. Produced by [`crate::analyzers::cfstring`].
    pub cfstrings: Vec<CFStringFact>,
    /// (kuna `blobs`) Embedded images and archives, each a whole file with an
    /// exact length. Produced by [`crate::analyzers::blobs`].
    pub blobs: Vec<BlobFact>,
    /// Library-function prototypes to seed onto matching FunctionSymbols (the kuna
    /// analog of Ghidra's `ApplyDataArchiveAnalyzer` / `.gdt` archives). Each is
    /// parked on its named callee via `set_function_prototype_pieces`, so a caller
    /// copies the callee signature and the argument constants get typed (e.g.
    /// `puts(char*)` types `0x400915` as `char*`, rendering the string literal).
    pub prototypes: Vec<kuna_decomp::fspec::PrototypePieces>,
    /// Library-function prototypes keyed by ENTRY ADDRESS instead of by name,
    /// parked with `set_function_prototype_pieces_at`.
    ///
    /// The by-name park above resolves through the global scope, and on a PE
    /// import that is the wrong symbol: `pe_iat` registers both the size-0 IAT
    /// slot the engine constant-folds through and the `FF 25` thunk veneer a
    /// direct `call` targets, the by-name query answers with the slot, and
    /// `ActionDefaultParams` asks `callee_proto_pieces(entry)` at the thunk — so
    /// the signature is silently dropped. A pass that already knows the addresses
    /// emits them here instead. The libc and Win32 signature passes all use this
    /// stream for concrete resolver entries. See [`crate::protos`].
    pub prototypes_at: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
    /// Exact MIPS import names whose DWARF evidence supersedes a void library
    /// guess, including declarations for which argument storage is unknown.
    pub mips_import_declarations: MipsImportDeclarations,
    /// Library prototypes declaring a `float` or `double` that an ARM image
    /// holds back, by name (`None`) or by entry address: whether the image
    /// returns a `double` whole depends on `armfloatreturn`, which is set after
    /// load. The commit stashes them on the architecture
    /// (`Architecture::arm_float_library_prototypes`).
    pub arm_float_prototypes: Vec<(Option<u64>, kuna_decomp::fspec::PrototypePieces)>,
    /// The C runtime declaration for an executable's own `main`, keyed by entry
    /// address (an ARM Thumb symbol's mode bit cleared): `elfmain`'s for a
    /// symbol-named `main` (argc/argv/envp), and `machomain`'s for the Mach-O
    /// `LC_MAIN` convention's (argc/argv/envp/apple). The commit keeps it OFF the symbol;
    /// the drive applies it inside `main`'s own analysis, naming and typing only
    /// the parameters that analysis recovers and locking no input
    /// (`kuna_decomp::kuna_elfmaindecl`).
    pub main_decl_at: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
    /// The declarations Windows and its C runtimes state for a program's own
    /// entry functions (`main`, `WinMain`, ...), by name: what finds the
    /// function is whichever source names it. See
    /// [`crate::entry::kuna_entrymainproto`].
    pub user_entries: Vec<UserEntryDecl>,
    /// The names a PE imports from a C runtime DLL, plus the Itanium allocation
    /// operators the image names, whose functions are `__cdecl` whatever the
    /// image's default convention is. The commit boundary declares the
    /// prototypes parked under these names with that model.
    pub c_runtime_imports: Vec<String>,
    /// Processor-context decode-mode paints (the kuna analog of ARM's
    /// `ARM_ElfExtension`/`ArmSymbolAnalyzer` `programContext.setValue(TMode,…)`).
    /// Each sets a SLEIGH context variable over an address range; the commit boundary
    /// applies them to the engine's `ContextDatabase` BEFORE any instruction is
    /// decoded, steering ARM/Thumb instruction decode. Produced only on the ARM
    /// path (see [`crate::loader::arm_markers`]); empty otherwise.
    pub context_paints: Vec<ContextPaint>,
    /// Successfully decoded recovery spans used to initialize inventory-seeded xrefs.
    pub inventory_context_paints: Vec<ContextPaint>,
    /// Tracked register-values to seed at function entries (the kuna analog of
    /// Ghidra's `MipsAddressAnalyzer` `ProgramContext.setRegisterValue` / the
    /// console `set track <reg> <val> <start> <end>`). The commit boundary resolves
    /// each register and seeds the value over `[func_addr, func_addr+1)`; the
    /// per-function `build_arch_handle` snapshots it and `ActionConstbase` emits
    /// `COPY #val -> reg` at the entry, which constant propagation consumes (so a
    /// MIPS PIC `$gp`-relative load resolves). Produced only on the MIPS path (see
    /// [`crate::loader::mips_markers`]); empty otherwise.
    pub tracked_regs: Vec<TrackedRegFact>,
    /// Register values seeded at one function entry through the architecture's
    /// per-entry loader seeds, as the ELFv1 TOC is, rather than as a context-database
    /// range: every function's snapshot of that database would otherwise grow with
    /// their number. Produced by [`crate::loader::kuna_ppc64r12`]; empty otherwise.
    pub entry_tracks: Vec<TrackedRegFact>,
    /// Functions whose names matched a cspec call-fixup `<target>` (e.g. the `-pg`
    /// `mcount`/`__fentry__` profiling stubs). The commit boundary tags each with the
    /// matched fixup's inject id so the engine replaces the CALL with the fixup
    /// body. The kuna analog of Ghidra's `CallFixupAnalyzer` install loop.
    pub call_fixups: Vec<CallFixupFact>,
    /// Functions bound to a named prototype model without a signature (see
    /// [`ModelFact`]).
    pub models: Vec<ModelFact>,
    /// Named, typed stack LOCALS recovered from DWARF (`DW_OP_fbreg` variables /
    /// parameters), each to be installed in its owning function's stack scope so the
    /// decompiler renders the source name+type instead of `local_*`/`iVar*`. The
    /// commit parks each by `func_addr` and re-seeds it into the rebuilt `Funcdata`'s
    /// `ScopeLocal` at decompile time (the `map addr` / `seed_mapped_symbols` path).
    /// Produced only by the DWARF pass (subtask 3); empty otherwise. See
    /// [`LocalFact`].
    pub locals: Vec<LocalFact>,
    /// Source-line annotations recovered from debug metadata, each to be
    /// installed as a `Comment::user2` so the decompiled output carries the
    /// `file:line` of the instruction. The commit boundary writes each into the
    /// architecture's `commentdb`. Produced by the DWARF lines pass and the CVF
    /// trace lines pass (`dwarf_lines on`, `cvftrace lines`); empty otherwise. See
    /// [`CommentFact`].
    pub comments: Vec<CommentFact>,
    /// Functions the FID matcher re-identified by full-hash fingerprint, by
    /// `(addr, name)`. The commit boundary **renames** each (resolved by ADDRESS) only
    /// when it still carries an engine `FUN_*`/`sub_*` placeholder (the label gate)
    /// — the stripped-binary re-identification the FID pass exists for. Produced
    /// by [`crate::fid::FidPass`] when the Listing and FID gates are enabled
    /// and a database is configured; empty otherwise.
    /// See [`FidMatch`].
    pub fid_names: Vec<FidMatch>,
    /// Signature names a recogniser holds but does not apply (`fid strict` when
    /// the specific hash disagrees). They take part in the agreement check of
    /// [`FidMatch::by_signature`] guesses at the same address and are never
    /// committed on their own.
    pub signature_vetoes: Vec<FidMatch>,
    /// (kuna `calltable`) Discovered (not symbol) entries that sit on a switch
    /// case no call reaches, or on i386 in code such a case runs into; the commit
    /// drops them from the entry stream.
    pub case_entries: Vec<u64>,
    /// (kuna `falseentry`) Entries another function's own code runs into or
    /// branches to locally; the commit drops them from the entry stream.
    pub interior_entries: Vec<u64>,
    /// What became of each `.fid` database the FID pass was configured with
    /// (loaded, missing, unreadable, invalid, incompatible). Produced only by
    /// [`crate::fid::FidPass`] when `kuna_fid_db` names a database.
    pub fid_databases: Vec<crate::fid::kuna_fidapply::FidDbReport>,
    /// Lowest-priority function names, committed after every other name stream:
    /// only an existing `sub_`/`FUN_` placeholder function takes the name, and
    /// only when no function, data symbol or alias anywhere already uses it. No
    /// function is created. Produced only by [`crate::kuna_cvftrace::CvfTracePass`].
    pub fallback_names: Vec<FidMatch>,
    /// (kuna `crtnames`) Statically linked C runtime functions by entry VMA,
    /// committed after `fid_names` under the same placeholder test, with the
    /// prototype, call-fixup and no-return flag the name stands for.
    pub crt_names: Vec<(u64, String)>,
    /// (kuna) The entries of [`Self::crt_names`] that `crtbehave` named from
    /// what the body does (`NameSource::KnownBody`), sorted; the rest the
    /// FunctionID fingerprint table named (`NameSource::Signature`).
    pub crt_known_bodies: Vec<u64>,
    /// (kuna `cppproto`) The DWARF recoveries that only the C++ arm of the DWARF
    /// pass produces, held APART from the streams above so the commit boundary
    /// merges them in its own order. See [`CppDwarfFacts`].
    pub cpp_dwarf: CppDwarfFacts,
    /// Go DWARF signatures, with type interning deferred until the commit gate.
    pub go_dwarf: Vec<crate::dwarf::kuna_godwarfsig::Facts>,
    /// Exact linked pointer method statements, intersected with Go DWARF at commit.
    pub go_pointer_methods: std::collections::BTreeMap<u64, crate::gotypes::kuna_pointermethods::LinkedMethod>,
    /// (kuna `cppsig`) The prototypes recovered from the MANGLED SYMBOL, split by
    /// how certain the pass is that argument 0 is an implicit `this`. Held apart
    /// for the same reason as [`Self::cpp_dwarf`] — the producing pass runs at
    /// load, upstream of the `option` commands — and additionally because the
    /// gate is three-valued (`off|proven|inferred`), so the commit boundary picks
    /// which tiers to apply. See [`CppSigFacts`].
    pub cpp_sig: CppSigFacts,
    /// (kuna `libctypes`) Data symbols the analysis tier types outright — the
    /// stdio stream slots. See [`TypedDataFact`].
    pub typed_data: Vec<TypedDataFact>,
    /// (kuna `gotypeglobals`) A Go image's `_type` descriptors as named, typed
    /// data globals (`type:main.Point` of shell `go.typedesc`). Held APART from
    /// [`Self::typed_data`] because the producing pass runs at load, upstream of
    /// the `option` commands: the commit boundary folds them into the typed-data
    /// stream only when the `gotypeglobals` gate is on, and drops them whole
    /// otherwise. Produced by [`crate::gotypes::GoTypesPass`]; empty elsewhere.
    pub go_type_globals: Vec<TypedDataFact>,
    /// (kuna `gotypeglobals`) Name-only `go:itab.<concrete>,<interface>` data
    /// symbols for the located interface-dispatch tables; committed into the
    /// symbol table under the same gate. Name-only (not typed) so an itab
    /// address used polymorphically keeps rendering the symbol.
    pub go_itabs: Vec<SymFact>,
    /// (kuna `swifttypes`) The Swift type-layout facts. See [`SwiftTypeFacts`].
    pub swift_types: SwiftTypeFacts,
    /// (kuna `swiftobjcthunk`) Each function the Swift metadata pass named
    /// after an `@objc` member, `(addr, member name, positional name)`: the
    /// commit boundary renames it back to the positional
    /// `Class.vtable#N.kind` when the gate is off.
    pub swift_positional_names: Vec<(u64, String, String)>,
    /// (kuna `swifthelpers`) The Swift helper facts. See [`SwiftHelperFacts`].
    pub swift_helpers: SwiftHelperFacts,
    /// (kuna `valuewitness`) The value-witness facts. See [`SwiftWitnessFacts`].
    pub swift_witnesses: SwiftWitnessFacts,
    /// (kuna `swiftmetadata`) Each local Swift enum's metadata accessor and
    /// the enum's case count from its descriptor: the exact bound of a
    /// `swift_getEnumCaseMultiPayload` result, which indexes the enum's
    /// `switch` table with no range check (`p2_lift/kuna_switchextent.rs`).
    pub swift_enum_cases: Vec<(u64, u32)>,
    /// (kuna `formatstring static`) Per-call-site prototype overrides the
    /// LOAD-TIME format-string resolver recovered — a printf/scanf-family call
    /// whose format constant the image itself answers for. Committed onto
    /// `Architecture::format_call_overrides`, which the per-function decompile
    /// step reads before the FIRST drive, so the varargs are typed without the
    /// second decompile Ghidra's `FormatStringAnalyzer` needs. Produced only by
    /// [`crate::formatstring::kuna_fmtstatic::FormatStringStaticPass`], which
    /// requires the Listing; empty otherwise. See [`FormatSiteFact`].
    pub format_sites: Vec<FormatSiteFact>,
    /// (kuna `libctypes glibc`) The published glibc x86-64 field layouts went
    /// into THIS image's named aggregates.
    ///
    /// Set by [`crate::protos::kuna_libctypes::LibcTypesPass`] when, and only
    /// when, its own target gate (`glibc::target_is_glibc_x86_64`) accepted the
    /// object it was handed. It is the load-time decision carried forward, for
    /// the one consumer that runs after the object file is out of reach: a
    /// `--define-function 0x..=fopen` directive mints the named aggregate on
    /// demand, and whether that mint may carry field names is exactly this
    /// question. Nothing else may answer it — an image's own DWARF is not
    /// evidence about its libc, because `st_dev` sits at offset 0 of a MIPS32
    /// `stat` too.
    pub libctypes_glibc: bool,
    /// (kuna `libctypes`) The same pass REFUSED this object: its ABI is not the
    /// one the named aggregates' widths were measured on (x86-64 ELF against
    /// glibc, `glibc::target_takes_the_widths`), so no prototype slot was named.
    /// Carried for the same late consumer as [`Self::libctypes_glibc`], which
    /// must then answer from the width-stable `void *` tables too.
    pub libctypes_refused: bool,
    /// (kuna `libctypes`) The pass resolved a non-x86-64 LP64 image and
    /// admitted only the LP64-portable set (kernel UAPI plus verified POSIX
    /// records). Carried for the same object-gone late consumer as the two
    /// flags above, which reconstructs the
    /// [`crate::analyzers::protos::LibcNaming::Lp64Portable`] policy.
    pub libctypes_lp64_portable: bool,
    /// (kuna `libctypes`) The pass resolved a non-x86-64 LP64 image under an
    /// explicit `opaque` option: the same restricted portable name set, but
    /// sized fieldless shells only. Reconstructs
    /// [`crate::analyzers::protos::LibcNaming::Lp64Opaque`].
    pub libctypes_lp64_opaque: bool,
    /// (kuna `libctypes`) The pass resolved an AArch64 Android/bionic image
    /// and installed the measured bionic overlay rows on top of the portable
    /// set. Reconstructs
    /// [`crate::analyzers::protos::LibcNaming::BionicAArch64`].
    pub libctypes_bionic_aarch64: bool,
    /// (kuna `wintypes`) The load built types from the Windows API table.
    pub sdk_types: bool,
    /// (kuna `armframes`) What whole-image frame recovery decided, for a
    /// `--jobs` worker to replay.
    pub arm_frames: Option<crate::aif::kuna_framereplay::ArmFrameReplay>,
}

/// A matched declaration with proven storage, or a veto for that import name.
#[derive(Default, Debug)]
pub struct MipsImportDeclarations {
    pub(crate) by_name: std::collections::BTreeMap<String, Option<(u64, kuna_decomp::fspec::PrototypePieces)>>,
    pub(crate) void_results: std::collections::BTreeSet<String>,
    /// Linked import entries whose DWARF evidence takes precedence over re-seeding a library name.
    pub entries: std::collections::BTreeSet<u64>,
}

/// A void declaration a MIPS GOT import can take without storage: a verified
/// DWARF declaration, or a library table's guess (`gotimportproto`'s glibc rule).
fn void_guess(p: &kuna_decomp::fspec::PrototypePieces) -> bool {
    p.void_prototype_source.is_some()
        || (p.kuna_library_table
            && p.outtype.as_ref().is_some_and(|t| t.get_metatype() == kuna_decomp::dtype::type_metatype::TYPE_VOID))
}

impl AnalysisOutput {
    fn remove_void_guesses(&mut self, matches: impl Fn(&str) -> bool) {
        let keep = |p: &kuna_decomp::fspec::PrototypePieces| !void_guess(p) || !matches(&p.name);
        self.prototypes.retain(keep);
        self.prototypes_at.retain(|(_, p)| keep(p));
    }

    pub(crate) fn exclude_ambiguous_mips_imports(&mut self, ambiguous: &crate::loader::kuna_mipsabi::AmbiguousImports) {
        if !ambiguous.names.is_empty() || !ambiguous.destinations.is_empty() {
            self.remove_void_guesses(|name| ambiguous.names.contains(name));
            self.prototypes_at.retain(|(address, p)| !void_guess(p) || !ambiguous.destinations.contains(address));
            self.mips_import_declarations.by_name.retain(|name, declaration| !ambiguous.names.contains(name.as_str())
                && !declaration.as_ref().is_some_and(|(addr, _)| ambiguous.destinations.contains(addr)));
        }
    }

    /// Reconcile both library streams after the enabled passes have merged.
    /// A refused declaration still vetoes a void guess from either stream.
    pub fn apply_mips_import_declarations(&mut self) {
        let declarations = std::mem::take(&mut self.mips_import_declarations.by_name);
        if !declarations.is_empty() {
            let void_results = std::mem::take(&mut self.mips_import_declarations.void_results);
            let keep = |p: &kuna_decomp::fspec::PrototypePieces| !declarations.contains_key(&p.name)
                || !(void_guess(p) || (p.kuna_library_table && void_results.contains(&p.name)));
            self.prototypes.retain(keep);
            self.prototypes_at.retain(|(_, p)| keep(p));
            self.prototypes_at.extend(declarations.into_values().flatten());
        }
    }

    /// (kuna `symbolnamechars`, GH-340) Apply the symbol-name character
    /// sanitizer to every NAME this output carries, at the mint.
    ///
    /// The loader's own `.symtab`/`.dynsym`/PLT walks sanitize inside
    /// [`crate::loadimage_object`]; this is the same treatment for the second
    /// channel a name arrives through — a DWARF `DW_AT_name`, a Go `pclntab`
    /// entry, a PDB public symbol, an RTTI class label — all of which are
    /// equally binary-supplied and reach emitted C through the same printer.
    ///
    /// Only names are touched. A `CommentFact`'s text is not a name and is left
    /// alone deliberately: it is emitted inside a `/* … */` by the printer, and
    /// escaping THAT belongs with the printer's comment emission, not with a
    /// symbol-name gate.
    pub fn sanitize_names(&mut self, mode: NameChars) {
        self.go_dwarf.iter_mut().for_each(|facts| facts.sanitize_names(mode));
        if mode == NameChars::Off {
            return;
        }
        let fix = |s: &mut String| {
            if let std::borrow::Cow::Owned(v) = sanitize_symbol_name(s, mode) {
                *s = v;
            }
        };
        let fix_proto = |p: &mut kuna_decomp::fspec::PrototypePieces| {
            fix(&mut p.name);
            p.innames.iter_mut().for_each(fix);
        };
        // Data identifiers are allocated together at commit, before folding can
        // collapse distinct spellings such as counter.3 and counter_3.
        let data_mode = if mode == NameChars::Ident { NameChars::Safe } else { mode };
        let fix_data = |s: &mut String| {
            if let std::borrow::Cow::Owned(v) = sanitize_symbol_name(s, data_mode) { *s = v; }
        };
        // (kuna) A name fact keeps the spelling its source states: a name's
        // first rewrite records the source's own in its origin.
        let fix_spelled = |s: &mut String, origin: &mut crate::kuna_namesource::NameOrigin, mode: NameChars| {
            if let std::borrow::Cow::Owned(v) = sanitize_symbol_name(s, mode) {
                let given = std::mem::replace(s, v);
                origin.raw.get_or_insert(given);
            }
        };
        let fix_fact = |s: &mut SymFact| {
            let m = if s.kind == SymKind::Data { data_mode } else { mode };
            fix_spelled(&mut s.name, &mut s.origin, m);
        };
        let fix_match = |f: &mut FidMatch| fix_spelled(&mut f.name, &mut f.origin, mode);
        self.symbols.iter_mut().for_each(fix_fact);
        self.data_objects.iter_mut().for_each(|d| fix_spelled(&mut d.name, &mut d.origin, data_mode));
        self.typed_data.iter_mut().for_each(|d| fix_data(&mut d.name));
        self.go_type_globals.iter_mut().for_each(|d| fix_data(&mut d.name));
        self.go_itabs.iter_mut().for_each(|s| fix_spelled(&mut s.name, &mut s.origin, data_mode));
        self.entry_names.iter_mut().for_each(|(_, n)| fix(n));
        self.entry_name_sources.iter_mut().for_each(|(_, n, _)| fix(n));
        self.locals.iter_mut().for_each(|l| fix(&mut l.name));
        self.fid_names.iter_mut().for_each(fix_match);
        self.signature_vetoes.iter_mut().for_each(fix_match);
        self.fallback_names.iter_mut().for_each(fix_match);
        self.prototypes.iter_mut().for_each(fix_proto);
        self.mips_import_declarations.by_name.values_mut().flatten().for_each(|(_, p)| fix_proto(p));
        self.prototypes_at.iter_mut().for_each(|(_, p)| fix_proto(p));
        self.arm_float_prototypes.iter_mut().for_each(|(_, p)| fix_proto(p));
        self.main_decl_at.iter_mut().for_each(|(_, p)| fix_proto(p));
        self.user_entries.iter_mut().for_each(|e| fix_proto(&mut e.pieces));
        self.cpp_dwarf.symbols.iter_mut().for_each(fix_fact);
        self.cpp_dwarf.locals.iter_mut().for_each(|l| fix(&mut l.name));
        self.cpp_dwarf.prototypes.iter_mut().for_each(|(_, p)| fix_proto(p));
        self.cpp_sig.proven.iter_mut().for_each(|(_, p)| fix_proto(p));
        self.cpp_sig.inferred.iter_mut().for_each(|(_, p)| fix_proto(p));
        self.cpp_sig.msvc.iter_mut().for_each(|(_, p, _)| fix_proto(p));
        self.cpp_sig.msvc_byval.iter_mut().for_each(|(_, d)| fix_proto(&mut d.pieces));
        self.format_sites.iter_mut().for_each(|f| fix_proto(&mut f.pieces));
        let helpers = &mut self.swift_helpers;
        helpers.symbols.iter_mut().for_each(fix_fact);
        helpers.fid_names.iter_mut().for_each(fix_match);
        helpers.typed_data.iter_mut().for_each(|d| fix_data(&mut d.name));
        helpers.prototypes_at.iter_mut().for_each(|(_, p)| fix_proto(p));
    }
}

/// (kuna `cppsig`) Prototypes read off a C++ mangled symbol, in two certainty
/// tiers.
///
/// Itanium mangling does not distinguish a static member function from a
/// non-static one, and adding a `this` that is not there shifts EVERY parameter
/// by one position — strictly worse than leaving the function untouched. So the
/// pass computes both tiers at load and the commit boundary selects with
/// `--option cppsig`: `proven` applies only the first, `inferred` applies both.
/// Both are keyed by ENTRY ADDRESS, like [`CppDwarfFacts::prototypes`] and for
/// the same reason.
#[derive(Default, Debug)]
pub struct CppSigFacts {
    /// The mangling ENTAILS the answer: a constructor, a destructor, a
    /// cv-/ref-qualified member (all three take `this`), an unqualified global
    /// name or an explicit MSVC `__cdecl` (none of which can).
    pub proven: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
    /// A nested name whose `this`-ness was decided from class evidence mined out
    /// of the binary's own symbols (a scope owning a ctor/dtor/cv-member or a
    /// `_ZTV`/`_ZTI`/`_ZTS` symbol is a class; one with no such witness is a
    /// namespace).
    pub inferred: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
    /// (kuna `msvcsig`) The MSVC-mangled declarations read with their calling
    /// convention, return type and hidden return pointer, from defined symbols and
    /// from PE imports. The third field names the prototype model the pieces were
    /// laid out for (`__thiscall`, `__cdecl`, ...) on a 32-bit x86 image, where the
    /// convention decides the storage; `None` elsewhere.
    pub msvc: Vec<(u64, kuna_decomp::fspec::PrototypePieces, Option<&'static str>)>,
    /// (kuna `msvcbyval`) The MSVC `__cdecl` imports in [`Self::msvc`] left open
    /// at a by-value class, as whole declarations the call sites size.
    pub msvc_byval: Vec<(u64, kuna_decomp::kuna_msvcbyval::ByvalDecl)>,
    /// (kuna `msvcbyval`) The entries an MSVC name declares as building the
    /// object at an address they are handed: a `__thiscall` constructor, or a
    /// function returning a class through its hidden pointer.
    pub msvc_builders: Vec<(u64, kuna_decomp::kuna_msvcbyval::Builder)>,
}

/// (kuna `cppproto`) The DWARF facts recovered by resolving a subprogram DIE
/// through its `DW_AT_specification`/`DW_AT_abstract_origin` link and qualifying
/// it by its namespace/class ancestry — the C++ shapes the name-only walk drops.
///
/// Fields mirror the same-named [`AnalysisOutput`] streams; when the gate is on
/// the commit folds `symbols`/`locals` into those streams and applies
/// `prototypes` through the address-keyed binding below.
#[derive(Default, Debug)]
pub struct CppDwarfFacts {
    /// Function symbols for definition DIEs whose name lives on the linked
    /// declaration (an out-of-line member/namespace definition), carrying the
    /// namespace-qualified name (`Account::deposit`).
    pub symbols: Vec<SymFact>,
    /// Named, typed `DW_OP_fbreg` stack locals of those same definitions.
    pub locals: Vec<LocalFact>,
    /// Prototypes keyed by the subprogram's ENTRY ADDRESS (`DW_AT_low_pc`) rather
    /// than by name. Address is what the parked-prototype store is keyed by on the
    /// read side, and it is the only key that survives C++: a demangled template
    /// name (`maxof<int>`) is normalized to `maxof` in kuna's symbol table, and a
    /// qualified name (`Account::deposit`) lives in a nested scope the global
    /// by-name query never reaches.
    pub prototypes: Vec<(u64, kuna_decomp::fspec::PrototypePieces)>,
}

impl AnalysisOutput {
    /// Fold another output into this one (concatenation; dedup is the driver's job).
    pub fn merge(&mut self, other: AnalysisOutput) {
        self.symbols.extend(other.symbols);
        self.go_chanrecv2 = self.go_chanrecv2.or(other.go_chanrecv2);
        self.data_objects.extend(other.data_objects);
        self.typed_data.extend(other.typed_data);
        self.go_type_globals.extend(other.go_type_globals);
        self.go_itabs.extend(other.go_itabs);
        self.swift_enum_cases.extend(other.swift_enum_cases);
        self.swift_types.typed_data.extend(other.swift_types.typed_data);
        self.swift_types.prototypes.extend(other.swift_types.prototypes);
        self.swift_types.param_locks.extend(other.swift_types.param_locks);
        self.swift_types.models.extend(other.swift_types.models);
        self.swift_types.input_hints.extend(other.swift_types.input_hints);
        self.swift_types.no_self.extend(other.swift_types.no_self);
        self.swift_types.regs = self.swift_types.regs.or(other.swift_types.regs);
        self.swift_positional_names.extend(other.swift_positional_names);
        self.swift_helpers.symbols.extend(other.swift_helpers.symbols);
        self.swift_helpers.fid_names.extend(other.swift_helpers.fid_names);
        self.swift_helpers.typed_data.extend(other.swift_helpers.typed_data);
        self.swift_helpers.prototypes_at.extend(other.swift_helpers.prototypes_at);
        self.swift_witnesses.names.extend(other.swift_witnesses.names);
        self.swift_witnesses.prototypes.extend(other.swift_witnesses.prototypes);
        self.swift_witnesses.typed_data.extend(other.swift_witnesses.typed_data);
        self.entries.extend(other.entries);
        self.fde_bodies.extend(other.fde_bodies);
        self.fde_interior_entries.extend(other.fde_interior_entries);
        self.pdb_bodies.extend(other.pdb_bodies);
        self.entry_names.extend(other.entry_names);
        self.entry_name_sources.extend(other.entry_name_sources);
        self.ppc32_pic_slots.extend(other.ppc32_pic_slots);
        self.noreturn.retain(|fact| !other.returning_names.contains(&fact.addr));
        self.returning_names.extend(other.returning_names);
        self.noreturn.extend(other.noreturn);
        self.noreturn_refusals.extend(other.noreturn_refusals);
        self.no_fallthru_calls.extend(other.no_fallthru_calls);
        self.call_returns.extend(other.call_returns);
        self.kernel_bugs.extend(other.kernel_bugs);
        self.kernlog_strings.extend(other.kernlog_strings);
        self.arm_pool_extents.extend(other.arm_pool_extents);
        self.readonly.extend(other.readonly);
        self.const_ranges.extend(other.const_ranges);
        self.objc_self_types.extend(other.objc_self_types);
        self.objc_self_hints.extend(other.objc_self_hints);
        self.itanium_this_hints.extend(other.itanium_this_hints);
        self.externref.extend(other.externref);
        self.import_slot_names.extend(other.import_slot_names);
        self.data_import_slots.extend(other.data_import_slots);
        self.function_import_slots.extend(other.function_import_slots);
        self.strings.extend(other.strings);
        self.bounded_strings.extend(other.bounded_strings);
        self.wide_strings.extend(other.wide_strings);
        self.wide_strings32.extend(other.wide_strings32);
        self.cfstrings.extend(other.cfstrings);
        self.blobs.extend(other.blobs);
        self.mips_import_declarations.by_name.extend(other.mips_import_declarations.by_name);
        self.mips_import_declarations.void_results.extend(other.mips_import_declarations.void_results);
        self.mips_import_declarations.entries.extend(other.mips_import_declarations.entries);
        self.prototypes.extend(other.prototypes);
        self.prototypes_at.extend(other.prototypes_at);
        self.arm_float_prototypes.extend(other.arm_float_prototypes);
        self.main_decl_at.extend(other.main_decl_at);
        self.user_entries.extend(other.user_entries);
        self.c_runtime_imports.extend(other.c_runtime_imports);
        self.context_paints.extend(other.context_paints);
        self.inventory_context_paints.extend(other.inventory_context_paints);
        self.tracked_regs.extend(other.tracked_regs);
        self.entry_tracks.extend(other.entry_tracks);
        self.call_fixups.extend(other.call_fixups);
        self.models.extend(other.models);
        self.locals.extend(other.locals);
        self.comments.extend(other.comments);
        self.fid_names.extend(other.fid_names);
        self.signature_vetoes.extend(other.signature_vetoes);
        self.case_entries.extend(other.case_entries);
        self.interior_entries.extend(other.interior_entries);
        self.fid_databases.extend(other.fid_databases);
        self.fallback_names.extend(other.fallback_names);
        self.crt_names.extend(other.crt_names);
        self.crt_known_bodies.extend(other.crt_known_bodies);
        self.crt_known_bodies.sort_unstable();
        self.cpp_dwarf.symbols.extend(other.cpp_dwarf.symbols);
        self.cpp_dwarf.locals.extend(other.cpp_dwarf.locals);
        self.cpp_dwarf.prototypes.extend(other.cpp_dwarf.prototypes);
        self.go_dwarf.extend(other.go_dwarf);
        self.go_pointer_methods.extend(other.go_pointer_methods);
        self.cpp_sig.proven.extend(other.cpp_sig.proven);
        self.cpp_sig.inferred.extend(other.cpp_sig.inferred);
        self.cpp_sig.msvc.extend(other.cpp_sig.msvc);
        self.cpp_sig.msvc_byval.extend(other.cpp_sig.msvc_byval);
        self.cpp_sig.msvc_builders.extend(other.cpp_sig.msvc_builders);
        self.format_sites.extend(other.format_sites);
        self.libctypes_glibc |= other.libctypes_glibc;
        self.libctypes_refused |= other.libctypes_refused;
        self.libctypes_lp64_portable |= other.libctypes_lp64_portable;
        self.libctypes_lp64_opaque |= other.libctypes_lp64_opaque;
        self.libctypes_bionic_aarch64 |= other.libctypes_bionic_aarch64;
        self.sdk_types |= other.sdk_types;
        if other.arm_frames.is_some() {
            self.arm_frames = other.arm_frames;
        }
    }
}

/// (kuna `formatstring static`) One printf/scanf-family call site whose format
/// string the load-time resolver read out of the image.
///
/// `pieces` is the same per-call-site override the decompile-time loop builds —
/// the callee's fixed parameters followed by the format-derived argument types,
/// with the varargs closed — so the decompiler side does not know which half
/// produced it.
#[derive(Clone, Debug)]
pub struct FormatSiteFact {
    /// Entry VMA of the function CONTAINING the call site (the park key).
    pub func: u64,
    /// VMA of the call instruction the override applies at.
    pub callpoint: u64,
    /// The per-call-site prototype override.
    pub pieces: kuna_decomp::fspec::PrototypePieces,
    /// Which parameter of `pieces` is the format.
    pub format_slot: usize,
    /// The format string's VMA (for a `gettext` hop, the msgid's).
    pub format_vma: u64,
}

/// Read-only inputs an analysis sees: the parsed object, the loaded image
/// (vma -> bytes), and the resolved architecture (endianness/pointer size).
pub struct AnalysisCtx<'a> {
    /// The parsed object file (read-only `object` crate view).
    pub file: &'a object::File<'a>,
    /// The raw image bytes `file` was parsed from. Threaded to the import boundary
    /// (`format::resolve_imports`), which some formats (PE/Mach-O) re-parse with a
    /// typed parser; the ELF impl ignores it.
    pub bytes: &'a [u8],
    /// The loaded image backing byte reads at a vma.
    pub image: Option<&'a ObjectLoadImage>,
    /// The engine architecture (read access to types/spaces/options).
    pub arch: &'a Architecture,
    /// The optional Listing/xref disassembly model (`--option listing on`,
    /// default-off). `None` unless the Listing tier is enabled and built at load
    /// (real-ELF path only). PR1 always leaves this `None`; PR2 builds it.
    pub listing: Option<&'a Listing>,
    /// Where the image lives **on disk**, when it does.
    ///
    /// Everything else in this context is the image's *content*; this is the one
    /// field that says where the content came from, which is what a pass needs to
    /// reach a companion file the image itself only names — a `.pdb` sidecar, a
    /// `.dSYM` bundle, a `.gnu_debuglink` target. Derived once, at the context
    /// build, from the load image's own filename
    /// ([`crate::passes::image_on_disk_path`]) and `None` unless that names an
    /// existing file, so a pass may treat `Some(p)` as "the image is this file"
    /// and resolve companions relative to `p.parent()`.
    pub image_path: Option<&'a std::path::Path>,
}

/// One program-prep analysis. Implementors mirror the `elf_plt` contract: pure
/// over the context, additive, never failing.
pub trait AnalysisPass {
    /// The phase this pass feeds (for ordering + `phase map` registry parity).
    fn phase(&self) -> Phase;
    /// Stable id used to gate the pass on/off as a settable assertion
    /// (registered in `phases.d/`, flippable via `--option <id> on|off`).
    fn id(&self) -> &'static str;
    /// Gather facts. Pure over `ctx`; produces output, performs no engine mutation.
    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput;
}

/// Run every enabled pass over the same context and merge their outputs.
///
/// The merged [`AnalysisOutput`] is then committed into the engine in one place
/// (the bootstrap, `kuna-console`'s `engine::bootstrap_from_object`). Committing is
/// added alongside the first pass that seeds the symbol/type tables; today the
/// PLT/GOT path still commits inline in [`crate::loadimage_object`].
pub fn run_analyses(ctx: &AnalysisCtx, passes: &[Box<dyn AnalysisPass>]) -> AnalysisOutput {
    let mut out = AnalysisOutput::default();
    for pass in passes {
        out.merge(pass.run(ctx));
    }
    out.exclude_ambiguous_mips_imports(&crate::loader::kuna_mipsabi::ambiguous_imports(ctx.file));
    out.apply_mips_import_declarations();
    out
}

#[cfg(test)]
mod kuna_sanitize_tests {
    use super::*;
    use crate::kuna_namesource::{NameOrigin, NameSource};

    /// (kuna) A name the sanitizer rewrites keeps the spelling its source
    /// states. Under the default `safe` mode a quote or a backslash, which a
    /// hostile image's metadata may carry, is escaped; the origin keeps the
    /// name as read, a spelling it already records stays, and a name left
    /// alone records none.
    #[test]
    fn a_rewritten_name_keeps_its_sources_spelling() {
        let fact = |name: &str, kind, origin| SymFact { addr: 0x10, name: name.into(), kind, origin };
        let fid = |name: &str| FidMatch {
            addr: 0x40,
            name: name.into(),
            by_signature: true,
            origin: NameOrigin::new(NameSource::Signature),
        };
        let mut out = AnalysisOutput::default();
        out.data_objects.push(DataObjectFact {
            addr: 0x20,
            name: "it's".into(),
            size: 4,
            origin: NameOrigin::new(NameSource::RuntimeMetadata),
        });
        out.symbols.push(fact("a\\b", SymKind::Function, NameOrigin::new(NameSource::DebugInfo)));
        out.symbols.push(fact("c\"d", SymKind::Function, NameOrigin::spelled(NameSource::SymbolTable, "c\"d", "_c\"d")));
        out.symbols.push(fact("plain", SymKind::Function, NameOrigin::new(NameSource::DebugInfo)));
        out.go_itabs.push(fact("go:itab.*main.T,main.I'", SymKind::Data, NameOrigin::new(NameSource::RuntimeMetadata)));
        out.fid_names.push(fid("lib\\fn"));
        out.sanitize_names(NameChars::Safe);

        let d = &out.data_objects[0];
        assert_eq!((d.name.as_str(), d.origin.raw.as_deref()), ("it_x27s", Some("it's")));
        let named = |s: &SymFact| (s.name.clone(), s.origin.raw.clone());
        assert_eq!(named(&out.symbols[0]), ("a_x5cb".into(), Some("a\\b".into())));
        assert_eq!(named(&out.symbols[1]), ("c_x22d".into(), Some("_c\"d".into())), "the first spelling stays");
        assert_eq!(named(&out.symbols[2]), ("plain".into(), None));
        assert_eq!(named(&out.go_itabs[0]), ("go:itab.*main.T,main.I_x27".into(), Some("go:itab.*main.T,main.I'".into())));
        let f = &out.fid_names[0];
        assert_eq!((f.name.as_str(), f.origin.raw.as_deref()), ("lib_x5cfn", Some("lib\\fn")));
    }
}
