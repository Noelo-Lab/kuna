//! DWARF debug-info names + types — the kuna analog of Ghidra's `DWARFAnalyzer`
//! ("DWARF").
//!
//! When a binary carries `.debug_*` sections, the compiler has already recorded
//! the source-level function names, parameter names, and *types*. Ghidra's
//! `DWARFAnalyzer` reads them and installs them onto the program, so a stripped
//! (no `.symtab`) but `-g` binary still decompiles to `add_values(int a,int b)`
//! instead of `FUN_00401136(undefined8,undefined8)`, and a typed parameter like
//! `char *binary` renders instead of `undefined8`/`long`.
//!
//! This pass reproduces the same two recoveries against kuna's symbol + type
//! tables:
//!   * **subtask 1 (names + globals)** — each *defined* `DW_TAG_subprogram`
//!     (one with `DW_AT_low_pc`) emits a [`SymFact`]`{Function}` at its entry
//!     VMA; each top-level `DW_TAG_variable` with a `DW_OP_addr` location emits
//!     a [`SymFact`]`{Data}`.
//!   * **subtask 2 (typed signatures)** — each defined subprogram also emits a
//!     [`PrototypePieces`] built from its return-type DIE + `DW_TAG_formal_parameter`
//!     children, mapping each DWARF type DIE to a kuna [`Datatype`] via the
//!     architecture's [`TypeFactory`].
//!   * **subtask 3 (named, typed stack locals)** — each defined subprogram's
//!     direct `DW_TAG_variable`/`DW_TAG_formal_parameter` children that carry a
//!     fixed `DW_OP_fbreg` (frame-base-relative) stack location emit a
//!     [`crate::pass::LocalFact`] at the frame base plus `fbreg` ([`kuna_dwarfframebase`]), typed
//!     by the same DIE→[`Datatype`] mapper. The commit re-seeds each into the
//!     function's `ScopeLocal` (the `map addr`/`seed_mapped_symbols` path) so the
//!     decompiler renders `FILE *file` instead of `local_18`.
//!
//! ## Origin (upstream Ghidra, the tree kuna was ported from)
//!
//! - Driver: `Ghidra/Features/Base/.../analysis/DWARFAnalyzer.java` (`added()`,
//!   builds DWARFProgram + runs `DWARFImporter.performImport`).
//! - `DWARFFunctionImporter.java` — the DIE iteration + commit loop:
//!   `importFunctions()` (switches on DIE tag), `processSubprogram()`
//!   (fn name/addr/params), `outputGlobal()` (global vars).
//! - `DWARFFunction.java` — `read(DIEAggregate)`: name, body ranges (the
//!   `getFuncBodyRanges` non-empty guard => skip declaration-only),
//!   `DW_AT_external`/`DW_AT_noreturn`, retval (`getDataTypeForVariable`), and
//!   the `getFunctionParamList()` loop building param `DWARFVariable`s. `address`
//!   = `getCodeAddress(dwarfBody.getFirstAddress())` (the entry VMA).
//! - `DWARFDataTypeImporter.java` — `getDataType(DIEAggregate)`, the recursive
//!   tag switch ([`build_datatype`] reproduces it): `makeDataTypeForPointer`,
//!   base_type, struct/union/array/typedef/const/volatile, plus the
//!   `trackRecursion` cycle guard ([`kuna_typedepth`]) that survives type cycles.
//!
//! ## Dependency-substitution LOSS
//!
//! Ghidra hand-rolls a complete DWARF reader in `ghidra.app.util.bin.format.dwarf.*`
//! (DWARFProgram, DebugInfoEntry, DIEAggregate, DWARFAbbreviation, StringTable).
//! kuna substitutes [`gimli`], the de-facto Rust DWARF reader, for that parser
//! *wholesale* — the same dependency-substitution LOSS as BFD -> `object` (see
//! `loadimage_object.rs` / docs/rust-port/losses.md). We use gimli's high-level
//! `Dwarf::attr_string` / `attr_address` accessors (NOT raw form decode), so the
//! DWARF-5 `strx`/`addrx`/`.debug_str_offsets` indirections resolve correctly.
//!
//! ## Scope / faithful losses (DOC)
//!
//! - **subtask 3 (stack-local `ScopeLocal` map) is now DONE.** Each defined
//!   subprogram's direct `DW_OP_fbreg` `DW_TAG_variable`/`DW_TAG_formal_parameter`
//!   children emit a [`crate::pass::LocalFact`]; the commit re-seeds each as a
//!   typelock|namelock stack symbol in the function's `ScopeLocal` (the proven
//!   `map addr`/`seed_mapped_symbols` path — no shared-engine-path change). The
//!   `DW_OP_fbreg`→stack-offset conversion applies the function's `DW_AT_frame_base`
//!   ([`kuna_dwarfframebase`]), which for `DW_OP_call_frame_cfa` is a per-arch
//!   constant ([`call_frame_cfa`], faithful to Ghidra's per-language `.dwarf`
//!   `<call_frame_cfa>`). LOSS: only **direct** children (a lexical-block- or
//!   inlined-subroutine-nested local is skipped, the same listing-cosmetic scope as
//!   the labels/call-sites below), and only fixed frame-relative locations.
//!   Unsigned constant displacements are supported; register, piece, value, and
//!   dereference expressions are left outside the fixed-local mapping path.
//! - We skip `DW_TAG_label`, `DW_TAG_call_site`, inlined-subroutine, lexical-block
//!   comments, and source-info/plate comments — all listing cosmetics with zero
//!   decompiler-output payoff (the same scope as the strings/demangle losses).
//! - **Aggregate layout is now imported** (`dwarfstructs`, [`kuna_dwarfstructs`]):
//!   a `DW_TAG_structure_type`/`union_type`/`class_type` carries its
//!   `DW_AT_byte_size` and its `DW_TAG_member` children (offsets verbatim,
//!   bitfields included) onto the interned type.
//! - **Discriminated unions are now imported too** (`dwarfvariants`,
//!   [`kuna_dwarfvariants`]): a `DW_TAG_structure_type` carrying a
//!   `DW_TAG_variant_part` — a Rust tagged enum, which has no `DW_TAG_member` of
//!   its own — recovers its `DW_AT_discr` discriminant, each `DW_TAG_variant`'s
//!   `DW_AT_discr_value`, and each variant's payload. LOSS: the overlay is a
//!   UNION, whose members select themselves by offset with no reference to the
//!   discriminant, so a variant NAME is installed only where exactly one variant
//!   claims those bytes (`Option`'s `Some`); where two do — every `Result` — the
//!   payload is spelled `field_0x<offset>`, the same rendering the gate off
//!   gives. The arm EXTENDS the member walk; where it refuses, a Rust enum
//!   recovers its width and no fields. Needs FULL debug info
//!   (`-C debuginfo=2`): a binary whose DWARF carries no type DIEs gains nothing.
//!
//! ## PIE / load-bias limitation
//!
//! kuna's loader treats a DWARF `DW_AT_low_pc` as the runtime VMA verbatim (true
//! for the vendored PIE `cet_pie_x86_64`: its DWARF low_pc 0x1357 equals the
//! `.symtab` address). A target with a nonzero load bias would need a base
//! adjustment (Ghidra's `DWARFProgram.getCodeAddress` applies the program
//! image-base); that is a known limitation, asserted against the fixture below.
//!
//! ## Precedence vs `protos` (libproto)
//!
//! cet_pie's DWARF also *declares* external fns (`fprintf`/`fopen`/`malloc`,
//! declaration-only, no low_pc) — this pass SKIPS those so it never fights
//! libproto for the same imports. The pass is registered AFTER `LibProtoPass` in
//! `passes.rs::default_passes()` so that for any name both emit, the DWARF
//! (real source) prototype wins (last-write in `set_function_prototype_pieces`).

use std::collections::BTreeMap;
use std::rc::Rc;

use object::{Object, ObjectSection};

use kuna_base::types::uint4;
use kuna_decomp::dtype::{type_metatype, Datatype, TypeFactory};
use kuna_decomp::fspec::PrototypePieces;
use kuna_decomp::kuna_symbolnamechars::{sanitize_symbol_name, symbolnamechars_mode, NameChars};

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase, SymFact, SymKind};

mod lines;
pub use lines::DwarfLinesPass;
mod callwide;
pub use callwide::declarations as callwide_declarations;

mod kuna_cppproto;
mod kuna_cppnames;
pub use kuna_cppnames::merge_symbols as merge_cpp_symbols;
mod kuna_dwarfbounds;
mod kuna_dwarfbyref;
mod kuna_dwarfcrossunit;
mod kuna_dwarfframebase;
mod kuna_dwarflocation;
pub(crate) mod kuna_dwarfcomplex;
mod kuna_dwarflinkage;
mod kuna_mipsimportdecl;
mod kuna_dwarfsignatures;
pub mod kuna_godwarfsig;
mod kuna_goformals;

mod kuna_typedepth;
use kuna_typedepth::TypeWalk;

mod kuna_dwarfstructs;

mod kuna_dwarfvariants;
mod kuna_variantnames;

/// gimli's section reader: a byte slice tagged with the run-time endianness.
type Reader<'a> = gimli::EndianSlice<'a, gimli::RunTimeEndian>;

/// Resolve a gimli [`SectionId`](gimli::SectionId) to its (uncompressed) bytes in
/// `file`, picking the right section name **per object format** — the one piece of
/// container coupling in this otherwise format-neutral pass.
///
/// gimli ids are ELF-flavoured (`SectionId::name()` → `.debug_info`). `object`'s
/// `section_by_name` already maps that to each format's real name (documented in
/// `object::read::traits` — ELF `.debug_info`, Mach-O `__debug_info` in the
/// `__DWARF` segment, with `.debug_str_offsets`→`__debug_str_offs`; PE/COFF keep
/// the `.debug_*` names that MinGW emits), so a single `section_by_name(id.name())`
/// covers ELF, Mach-O **and** MinGW-PE. We add an explicit Mach-O `__`-prefixed
/// fallback (`.debug_info`→`__debug_info`) purely as a belt-and-suspenders guard
/// for any `object` version whose auto-mapping misses an id — it is a no-op when
/// the primary lookup already hit. `None` => the format has no such section.
fn dwarf_section<'data, 'file>(
    file: &'file object::File<'data>,
    id: gimli::SectionId,
) -> Option<object::Section<'data, 'file>> {
    file.section_by_name(id.name()).or_else(|| {
        // Mach-O `__DWARF` segment short-names: `.debug_info` → `__debug_info`.
        let macho = file.format() == object::BinaryFormat::MachO;
        macho.then(|| format!("__{}", id.name().trim_start_matches('.'))).and_then(|name| file.section_by_name(&name))
    })
}

/// The bytes of [`dwarf_section`], uncompressed.
fn dwarf_section_data(file: &object::File, id: gimli::SectionId) -> Option<Vec<u8>> {
    dwarf_section(file, id)?.uncompressed_data().map(|d| d.into_owned()).ok()
}

/// The per-architecture **static `call_frame_cfa` offset** — the constant that
/// turns a `DW_AT_frame_base = DW_OP_call_frame_cfa` expression into a concrete
/// stack offset (`DWARFExpressionEvaluator` pushes a stack varnode at this value
/// for `DW_OP_call_frame_cfa`, then `DW_OP_fbreg` adds the per-variable offset, so
/// `stack_offset = call_frame_cfa + fbreg`). Ghidra reads it per-language from the
/// processor's `<arch>.dwarf` `<call_frame_cfa value="N"/>` element
/// (`DWARFRegisterMappings.getCallFrameCFA`); this is the faithful subset for the
/// ELF architectures kuna can produce here, transcribed from those files:
///
/// - x86-64 (`x86-64.dwarf`): 8 — push of return addr below the entry-SP CFA.
/// - x86 32-bit (`x86.dwarf`): 4.
/// - AArch64/ARM/SPARC/PowerPC: 0 — frame-base already at the CFA, no SP-adjust.
/// - RISC-V 64 (`riscv64.dwarf`): 8.
///
/// `None` for any architecture whose constant kuna does not vend; the DWARF
/// stack-local recovery then SKIPS `DW_OP_fbreg` locals for that target (additive,
/// faithful — we never guess a frame offset we can't ground in upstream's table).
fn call_frame_cfa(arch: object::Architecture) -> Option<i64> {
    use object::Architecture as A;
    match arch {
        A::X86_64 | A::X86_64_X32 => Some(8),
        A::I386 => Some(4),
        A::Aarch64 | A::Arm | A::Sparc64 | A::PowerPc | A::PowerPc64 => Some(0),
        A::Riscv64 => Some(8),
        _ => None,
    }
}

/// Port of `DWARFAnalyzer`: install DWARF function/global names and typed
/// function signatures from the program's `.debug_*` sections.
pub struct DwarfPass;

#[derive(Clone, Copy, PartialEq)]
enum ResultOrigin {
    Direct,
    Local(usize),
    Unresolved,
}

/// A flattened snapshot of one DIE's attributes (the subset this pass reads).
///
/// We snapshot the whole compilation unit into an offset-keyed map up front
/// because the type mapper resolves arbitrary `DW_AT_type` references by offset
/// while a separate DFS pass walks subprograms — gimli's cursor only streams
/// forward, so a snapshot is the clean way to random-access type DIEs.
#[derive(Clone)]
struct DieSnap {
    /// The DIE tag (`DW_TAG_*`).
    tag: gimli::DwTag,
    /// `DW_AT_name`, resolved through `.debug_str`/`.debug_line_str` (may be empty).
    name: String,
    linkage_name: String,
    has_linkage_name: bool,
    /// `DW_AT_name` as `.debug_str` spells it, before [`die_name`] escapes it.
    source_name: String,
    /// The linkage name is the pre-DWARF-4 `DW_AT_MIPS_linkage_name`, which
    /// only MIPS import declarations read.
    legacy_linkage_name: bool,
    /// Whether the source spelling is unchanged by display-name escaping.
    verbatim_subprogram_name: bool,
    file_scope_c_name: bool,
    external: Option<bool>,
    /// `DW_AT_low_pc` resolved to a VMA, if present (marks a *defined* function).
    low_pc: Option<u64>,
    /// `DW_AT_type` reference: the offset of the type DIE in this unit, or the key
    /// `kuna_dwarfcrossunit` gives one outside it.
    type_ref: Option<usize>,
    /// The signature the `DW_AT_type` names its type by, or without one the
    /// `DW_AT_signature` a declaration names its definition by.
    type_signature: Option<u64>,
    /// `DW_AT_byte_size` (base_type/pointer/struct sizing; on a `DW_TAG_member`
    /// it is the DWARF 2/3 bitfield CONTAINER width).
    byte_size: Option<u64>,
    /// (kuna `dwarfstructs`) `DW_AT_data_member_location` — a `DW_TAG_member`'s
    /// byte offset within its aggregate, taken verbatim. `None` when the
    /// attribute is absent or its expression is not a constant displacement;
    /// [`Self::member_location_unknown`] tells the two apart.
    data_member_location: Option<i64>,
    /// The member has a `DW_AT_data_member_location` whose expression is not a
    /// constant displacement (a dynamic virtual-base location, or malformed).
    member_location_unknown: bool,
    /// (kuna `dwarfstructs`) `DW_AT_bit_size` — a bitfield member's width in bits.
    bit_size: Option<u64>,
    /// (kuna `dwarfstructs`) `DW_AT_bit_offset` — the DWARF 2/3 bitfield spelling:
    /// bits from the MOST significant bit of the container named by
    /// `DW_AT_byte_size`. A packed field that extends past its container has a
    /// negative one ([`signed_bit_offset`]).
    bit_offset: Option<i64>,
    /// (kuna `dwarfstructs`) `DW_AT_data_bit_offset` — the DWARF 4/5 bitfield
    /// spelling: bits from the start of the aggregate.
    data_bit_offset: Option<u64>,
    /// (kuna `dwarfstructs`) `DW_AT_alignment`, when the producer states it.
    alignment: Option<u64>,
    /// (kuna `dwarfvariants`) `DW_AT_discr` on a `DW_TAG_variant_part` — the
    /// unit offset of the `DW_TAG_member` that IS the discriminant.
    discr_ref: Option<usize>,
    /// (kuna `dwarfvariants`) `DW_AT_discr_value` on a `DW_TAG_variant` — the
    /// discriminant value that selects it. `None` on a variant that carries none
    /// marks the DEFAULT (niche / untagged) variant, which is a fact, not a gap.
    discr_value: Option<i64>,
    /// `DW_AT_encoding` (`DW_ATE_*`) for `DW_TAG_base_type`.
    encoding: Option<gimli::DwAte>,
    /// Widest `DW_ATE_complex_float` given the pair layout (0 = none on this ABI).
    complex_max_size: i32,
    /// `DW_AT_count`/`DW_AT_upper_bound` (array subrange length).
    array_count: Option<u64>,
    /// `DW_AT_const_value` of a `DW_TAG_enumerator` — the enum member's value.
    /// Read as signed and masked to the enum's width when the map is built, so a
    /// negative member of a small enum lands on the same key the decompiler will
    /// look up. `None` for every other tag.
    const_value: Option<i64>,
    /// True if `DW_AT_declaration` is set (a declaration-only DIE — skip).
    declaration: bool,
    /// (kuna `calltargettype`) `DW_AT_prototyped` on a `DW_TAG_subroutine_type`.
    prototyped: bool,
    /// Fixed C/C++ declaration with a normal calling convention and no inherited signature.
    fixed_declaration: bool,
    /// The local origin of an inherited result, if the reference can be followed.
    result_origin: ResultOrigin,
    cpp_declaration: bool,
    has_type_attribute: bool,
    /// `DW_AT_decl_file` and a nonzero `DW_AT_decl_line` on a subprogram declaration.
    source_position: bool,
    /// True if the DIE carries a `DW_AT_location` (a global var has a real address).
    has_location: bool,
    /// `DW_OP_addr` operand of a simple `DW_AT_location`, if that is its form.
    addr_location: Option<u64>,
    /// The resolved signed frame offset of `DW_OP_fbreg` with optional unsigned
    /// constant displacements. Other location forms do not describe fixed locals
    /// through this field.
    fbreg_location: Option<i64>,
    /// A subprogram's `DW_AT_frame_base`, in the forms `kuna_dwarfframebase` places.
    frame_base: Option<kuna_dwarfframebase::FrameBase>,
    indirect_parameter: bool,
    register_indirect_parameter: Option<kuna_dwarfbyref::HiddenValues>,
    /// Depth in the DIE tree (root unit DIE = 0).
    depth: isize,
    /// Offsets of this DIE's direct children, in order.
    children: Vec<usize>,
    /// (kuna `cppproto`) `DW_AT_specification` or `DW_AT_abstract_origin` — the
    /// one-hop link from an out-of-line DEFINITION to the DECLARATION that carries
    /// its name, return type and (for an abstract instance) its parameter names.
    origin_ref: Option<usize>,
    /// (kuna `cppproto`) True when [`Self::origin_ref`] came from
    /// `DW_AT_specification` (a definition/declaration pair) rather than
    /// `DW_AT_abstract_origin` (a concrete instance of an abstract one). Only the
    /// former is followed for a subprogram — see `kuna_cppproto`'s clone note.
    origin_is_spec: bool,
    /// (kuna `cppproto`) This DIE's parent offset, so the namespace/class ancestry
    /// of a declaration can be walked into a qualified name.
    parent: Option<usize>,
}

impl DieSnap {
    /// How the image spells this DIE's name: its linkage name where it states
    /// one, else its `DW_AT_name`.
    fn spelling(&self) -> &str {
        if self.has_linkage_name && !self.linkage_name.is_empty() {
            &self.linkage_name
        } else {
            &self.source_name
        }
    }

    /// An empty snapshot for the given tag/depth (gimli's `DwTag` has no
    /// `Default`, so we cannot derive it).
    fn new(tag: gimli::DwTag, depth: isize) -> Self {
        DieSnap {
            tag,
            name: String::new(),
            linkage_name: String::new(),
            has_linkage_name: false,
            source_name: String::new(),
            legacy_linkage_name: false,
            verbatim_subprogram_name: false,
            file_scope_c_name: false,
            external: None,
            low_pc: None,
            type_ref: None,
            type_signature: None,
            byte_size: None,
            data_member_location: None,
            member_location_unknown: false,
            bit_size: None,
            bit_offset: None,
            data_bit_offset: None,
            alignment: None,
            discr_ref: None,
            discr_value: None,
            encoding: None,
            complex_max_size: 0,
            array_count: None,
            const_value: None,
            declaration: false,
            prototyped: false,
            fixed_declaration: false,
            result_origin: ResultOrigin::Direct,
            cpp_declaration: false,
            has_type_attribute: false,
            source_position: false,
            has_location: false,
            addr_location: None,
            fbreg_location: None,
            frame_base: None,
            indirect_parameter: false,
            register_indirect_parameter: None,
            depth,
            children: Vec::new(),
            origin_ref: None,
            origin_is_spec: false,
            parent: None,
        }
    }
}

/// A `DW_AT_name` as the pass carries it: the `symbolnamechars` structural set is
/// escaped here, where the string is first read, so a struct tag, member,
/// enumerator or typedef name cannot restructure emitted C any more than a
/// symbol name can. A unit DIE's name is a path, not an identifier, and is kept.
fn die_name(raw: &str, depth: isize, escape: bool) -> String {
    if escape && depth != 0 {
        sanitize_symbol_name(raw, NameChars::Safe).into_owned()
    } else {
        raw.to_string()
    }
}

/// Snapshot every DIE in `unit` into an offset-keyed map (plus the ordered
/// top-level offsets). Mirrors building Ghidra's `DebugInfoEntry` tree before
/// `DWARFFunctionImporter.importFunctions()` walks it.
#[cfg(test)]
fn snapshot_unit(
    dwarf: &gimli::Dwarf<Reader<'_>>,
    unit: &gimli::Unit<Reader<'_>>,
) -> BTreeMap<usize, DieSnap> {
    snapshot_unit_for_abi(dwarf, unit, kuna_dwarfbyref::ArgumentAbi::default())
}

fn snapshot_unit_for_abi(
    dwarf: &gimli::Dwarf<Reader<'_>>,
    unit: &gimli::Unit<Reader<'_>>,
    abi: kuna_dwarfbyref::ArgumentAbi,
) -> BTreeMap<usize, DieSnap> {
    snapshot_unit_with_go(dwarf, unit, abi, None).0
}

fn snapshot_unit_with_go(
    dwarf: &gimli::Dwarf<Reader<'_>>,
    unit: &gimli::Unit<Reader<'_>>,
    abi: kuna_dwarfbyref::ArgumentAbi,
    go: Option<&mut kuna_godwarfsig::UnitExtras>,
) -> (BTreeMap<usize, DieSnap>, bool) {
    snapshot_entries(dwarf, unit, unit.entries(), None, abi, go)
}

/// One type DIE, and those under it, to snapshot in place of a whole unit.
struct Subtree {
    /// The language of the unit, whose root DIE is not read.
    language: Option<gimli::DwLang>,
    /// Leave out the DIEs under it.
    alone: bool,
}

/// Snapshot the DIEs `cursor` reaches: a unit's, or one `subtree`, whose root has
/// depth 1.
fn snapshot_entries(
    dwarf: &gimli::Dwarf<Reader<'_>>,
    unit: &gimli::Unit<Reader<'_>>,
    mut cursor: gimli::EntriesCursor<'_, Reader<'_>>,
    subtree: Option<Subtree>,
    abi: kuna_dwarfbyref::ArgumentAbi,
    mut go: Option<&mut kuna_godwarfsig::UnitExtras>,
) -> (BTreeMap<usize, DieSnap>, bool) {
    let mut map: BTreeMap<usize, DieSnap> = BTreeMap::new();
    // Parent stack of (offset, depth) to attach children to their parent.
    let mut stack: Vec<(usize, isize)> = Vec::new();
    let is_c = |language| matches!(language, Some(gimli::DW_LANG_C | gimli::DW_LANG_C89
        | gimli::DW_LANG_C99 | gimli::DW_LANG_C11 | gimli::DW_LANG_C17));
    let mut language = subtree.as_ref().and_then(|subtree| subtree.language);
    let mut c_unit = is_c(language);
    let escape_names = symbolnamechars_mode() != NameChars::Off;
    loop {
        let entry = match cursor.next_dfs() {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                if let Some(go) = go.as_mut() { go.complete = true; }
                // An exhausted unit can still have an unterminated child
                // list. Its prefix does not establish a function's arity.
                return (map, cursor.next_depth() == 0);
            }
            Err(_) => break,
        };
        let off = entry.offset().0;
        let depth = entry.depth() + isize::from(subtree.is_some());
        if let Some(subtree) = &subtree {
            if !map.is_empty() && (depth <= 1 || subtree.alone) {
                return (map, true);
            }
        }
        if depth == 0 {
            language = match entry.attr_value(gimli::DW_AT_language) {
                Some(gimli::AttributeValue::Language(value)) => Some(value),
                _ => None,
            };
            c_unit = is_c(language);
        }

        // Pop the parent stack back to this DIE's parent level.
        while let Some(&(_, d)) = stack.last() {
            if d >= depth {
                stack.pop();
            } else {
                break;
            }
        }
        let parent_off = stack.last().map(|&(p, _)| p);
        if let Some(parent_off) = parent_off {
            if let Some(p) = map.get_mut(&parent_off) {
                p.children.push(off);
            }
        }
        let mut snap = DieSnap::new(entry.tag(), depth);
        snap.parent = parent_off;
        // (kuna `cppproto`) The one-hop definition->declaration link. gcc/clang put
        // an out-of-line member or namespace definition at CU top level with only
        // `DW_AT_specification`, and a concrete out-of-line instance of an inlined
        // function with only `DW_AT_abstract_origin`; both leave the DIE with no
        // `DW_AT_name`/`DW_AT_type` of its own.
        for (attr, is_spec) in
            [(gimli::DW_AT_specification, true), (gimli::DW_AT_abstract_origin, false)]
        {
            if let Some(gimli::AttributeValue::UnitRef(o)) = entry.attr_value(attr) {
                snap.origin_ref = Some(o.0);
                snap.origin_is_spec = is_spec;
                break;
            }
        }

        if let Some(val) = entry.attr_value(gimli::DW_AT_name) {
            if let Ok(s) = dwarf.attr_string(unit, val) {
                if let Ok(s) = std::str::from_utf8(s.slice()) {
                    snap.name = die_name(s, depth, escape_names);
                    snap.source_name = s.to_string();
                    snap.verbatim_subprogram_name = snap.tag == gimli::DW_TAG_subprogram && snap.name == s;
                    snap.file_scope_c_name = snap.verbatim_subprogram_name && c_unit && depth == 1;
                }
            }
        }
        if let Some(gimli::AttributeValue::Flag(value)) = entry.attr_value(gimli::DW_AT_external) {
            snap.external = Some(value);
        }
        let standard_linkage = entry.attr_value(gimli::DW_AT_linkage_name);
        let legacy_linkage = (standard_linkage.is_none() && snap.tag == gimli::DW_TAG_subprogram)
            .then(|| entry.attr_value(gimli::DW_AT_MIPS_linkage_name)).flatten();
        snap.legacy_linkage_name = legacy_linkage.is_some();
        if let Some(val) = standard_linkage.or(legacy_linkage) {
            snap.has_linkage_name = true;
            if let Ok(s) = dwarf.attr_string(unit, val) {
                if let Ok(s) = std::str::from_utf8(s.slice()) {
                    snap.linkage_name = s.to_string();
                }
            }
        }
        if let Some(val) = entry.attr_value(gimli::DW_AT_low_pc) {
            if let Ok(Some(a)) = dwarf.attr_address(unit, val) {
                snap.low_pc = Some(a);
            }
        }
        let type_attr = entry.attr_value(gimli::DW_AT_type);
        snap.has_type_attribute = type_attr.is_some();
        snap.type_ref = type_attr.as_ref().map(|value| kuna_dwarfcrossunit::type_key(value, unit));
        if let Some(gimli::AttributeValue::DebugTypesRef(signature)) =
            type_attr.or_else(|| entry.attr_value(gimli::DW_AT_signature))
        {
            snap.type_signature = Some(signature.0);
        }
        if let Some(v) = entry.attr_value(gimli::DW_AT_byte_size) {
            snap.byte_size = v.udata_value();
        }
        if let Some(v) = entry.attr_value(gimli::DW_AT_data_member_location) {
            snap.data_member_location = simple_member_location(&v);
            snap.member_location_unknown = snap.data_member_location.is_none();
        }
        if let Some(v) = entry.attr_value(gimli::DW_AT_bit_size) {
            snap.bit_size = v.udata_value();
        }
        if let Some(v) = entry.attr_value_raw(gimli::DW_AT_bit_offset) {
            snap.bit_offset = signed_bit_offset(&v);
        }
        if let Some(v) = entry.attr_value(gimli::DW_AT_data_bit_offset) {
            snap.data_bit_offset = v.udata_value();
        }
        if let Some(v) = entry.attr_value(gimli::DW_AT_alignment) {
            snap.alignment = v.udata_value();
        }
        // (kuna `dwarfvariants`) The discriminated-union attributes. `DW_AT_discr`
        // is a reference to the artificial tag member; `DW_AT_discr_value` is a
        // constant whose signedness follows the discriminant type, so it is read
        // signed-first exactly like `DW_AT_const_value` above.
        if let Some(gimli::AttributeValue::UnitRef(o)) = entry.attr_value(gimli::DW_AT_discr) {
            snap.discr_ref = Some(o.0);
        }
        if let Some(v) = entry.attr_value(gimli::DW_AT_discr_value) {
            snap.discr_value = v.sdata_value().or_else(|| v.udata_value().map(|u| u as i64));
        }
        if let Some(gimli::AttributeValue::Encoding(e)) = entry.attr_value(gimli::DW_AT_encoding) {
            snap.encoding = Some(e);
        }
        snap.array_count = kuna_dwarfbounds::array_count(
            entry.attr_value(gimli::DW_AT_count),
            entry.attr_value(gimli::DW_AT_lower_bound),
            entry.attr_value(gimli::DW_AT_upper_bound),
            language,
        );
        // Enumerator member value. gcc/clang emit it as `sdata` for a signed
        // underlying type and `data<N>`/`udata` otherwise, so try signed first and
        // fall back to unsigned (`udata_value` covers the `data<N>` forms gimli
        // does not report as `sdata`).
        if let Some(v) = entry.attr_value(gimli::DW_AT_const_value) {
            snap.const_value = v.sdata_value().or_else(|| v.udata_value().map(|u| u as i64));
        }
        if matches!(entry.attr_value(gimli::DW_AT_declaration), Some(gimli::AttributeValue::Flag(true)))
        {
            snap.declaration = true;
        }
        snap.prototyped = matches!(entry.attr_value(gimli::DW_AT_prototyped),
            Some(gimli::AttributeValue::Flag(true)));
        // C++ functions are prototyped by the language. Producers normally
        // omit the C-specific flag, including for extern "C" declarations.
        let prototyped_language = match language {
            _ if c_unit => snap.prototyped,
            Some(gimli::DW_LANG_C_plus_plus | gimli::DW_LANG_C_plus_plus_03
                | gimli::DW_LANG_C_plus_plus_11 | gimli::DW_LANG_C_plus_plus_14
                | gimli::DW_LANG_C_plus_plus_17 | gimli::DW_LANG_C_plus_plus_20) => {
                snap.cpp_declaration = snap.declaration;
                true
            }
            _ => false,
        };
        if snap.tag == gimli::DW_TAG_subprogram {
            snap.frame_base = kuna_dwarfframebase::FrameBase::stated(dwarf, unit, entry);
            snap.result_origin = match entry.attr_value(gimli::DW_AT_specification)
                .or_else(|| entry.attr_value(gimli::DW_AT_abstract_origin)) {
                None => ResultOrigin::Direct,
                Some(gimli::AttributeValue::UnitRef(off)) => ResultOrigin::Local(off.0),
                Some(gimli::AttributeValue::DebugInfoRef(off)) => off.to_unit_offset(&unit.header)
                    .map_or(ResultOrigin::Unresolved, |off| ResultOrigin::Local(off.0)),
                _ => ResultOrigin::Unresolved,
            };
            // The declaration states the result, and it cannot be read.
            if snap.result_origin == ResultOrigin::Unresolved && !snap.has_type_attribute {
                snap.type_ref = Some(kuna_dwarfcrossunit::UNREADABLE);
            }
        }
        snap.fixed_declaration = prototyped_language && snap.declaration && snap.tag == gimli::DW_TAG_subprogram
            && snap.result_origin == ResultOrigin::Direct
            && matches!(entry.attr_value(gimli::DW_AT_calling_convention),
                None | Some(gimli::AttributeValue::CallingConvention(gimli::DW_CC_normal)));
        // Line 0 states no source line: GCC's C front end files a builtin
        // under `<built-in>` at line 0, its C++ front end under no file.
        snap.source_position = snap.declaration && snap.tag == gimli::DW_TAG_subprogram
            && entry.attr_value(gimli::DW_AT_decl_file).is_some()
            && entry.attr_value(gimli::DW_AT_decl_line)
                .and_then(|line| line.udata_value())
                .is_some_and(|line| line != 0);
        if let Some(loc) = entry.attr_value(gimli::DW_AT_location) {
            snap.has_location = true;
            snap.addr_location = simple_addr_location(&loc, unit.encoding().address_size)
                .or_else(|| indexed_addr_location(dwarf, unit, &loc));
            snap.fbreg_location = simple_fbreg_location(&loc);
            if snap.tag == gimli::DW_TAG_formal_parameter && kuna_dwarfbyref::is_fortran(language) {
                let entry = parent_off
                    .and_then(|parent| map.get(&parent))
                    .and_then(|parent| parent.low_pc);
                if let Some(expression) = kuna_dwarfbyref::location_at_entry(dwarf, unit, &loc, entry) {
                    snap.indirect_parameter = kuna_dwarfbyref::indirect_location(
                        &gimli::AttributeValue::Exprloc(expression.clone()),
                    );
                    snap.register_indirect_parameter = kuna_dwarfbyref::memory_argument_register(
                        &expression,
                        unit.encoding(),
                        abi.registers,
                    )
                    .then_some(abi.hidden);
                }
            }
        }

        if let Some(go) = go.as_mut() {
            if depth == 0 || go.enabled() {
                go.capture(dwarf, unit, &entry, parent_off.and_then(|parent| map.get(&parent)).and_then(|parent| parent.low_pc));
            }
        }
        map.insert(off, snap);
        if entry.has_children() {
            stack.push((off, depth));
        }
    }
    (map, false)
}

/// Decode a `DW_AT_location` that is a single `DW_OP_addr <vma>` expression (the
/// only global-variable location form this pass handles), returning the VMA.
/// Anything else (`DW_OP_fbreg`, register, multi-op) returns `None` — a
/// `DW_OP_fbreg` stack local is handled separately by [`simple_fbreg_location`]
/// (subtask 3); a register/multi-op location has no static address. The
/// operand is the unit's `address_size` wide, so the expression is exactly that
/// operand after the opcode.
fn simple_addr_location(loc: &gimli::AttributeValue<Reader<'_>>, address_size: u8) -> Option<u64> {
    let mut expr = match loc {
        gimli::AttributeValue::Exprloc(e) => e.clone(),
        gimli::AttributeValue::Block(b) => gimli::Expression(b.clone()),
        _ => return None,
    };
    if !matches!(address_size, 4 | 8)
        || expr.0.slice().len() != 1 + usize::from(address_size)
        || gimli::Reader::read_u8(&mut expr.0).ok()? != gimli::DW_OP_addr.0
    {
        return None;
    }
    gimli::Reader::read_address(&mut expr.0, address_size).ok()
}

/// Decode a `DW_AT_location` that is a single DWARF 5 `DW_OP_addrx <index>` (or
/// its GNU split-DWARF predecessor `DW_OP_GNU_addr_index`), returning the VMA
/// the unit's `.debug_addr` table holds at that index.
fn indexed_addr_location<'a>(
    dwarf: &gimli::Dwarf<Reader<'a>>,
    unit: &gimli::Unit<Reader<'a>>,
    loc: &gimli::AttributeValue<Reader<'a>>,
) -> Option<u64> {
    use gimli::Reader as _;
    let mut operand = match loc {
        gimli::AttributeValue::Exprloc(e) => e.0,
        gimli::AttributeValue::Block(b) => *b,
        _ => return None,
    };
    let opcode = gimli::DwOp(operand.read_u8().ok()?);
    if opcode != gimli::DW_OP_addrx && opcode != gimli::DW_OP_GNU_addr_index {
        return None;
    }
    let index = usize::try_from(operand.read_uleb128().ok()?).ok()?;
    if !operand.is_empty() {
        return None;
    }
    dwarf.address(unit, gimli::DebugAddrIndex(index)).ok()
}

/// DWARF 2 uses a single plus-uconst expression where later versions use a
/// constant member offset. Dynamic and malformed locations stay unknown.
fn simple_member_location(loc: &gimli::AttributeValue<Reader<'_>>) -> Option<i64> {
    match loc {
        gimli::AttributeValue::Exprloc(expression) => kuna_dwarflocation::member_offset(expression.0.slice()),
        gimli::AttributeValue::Block(block) => kuna_dwarflocation::member_offset(block.slice()),
        gimli::AttributeValue::Sdata(value) => Some(*value),
        _ => loc.udata_value().and_then(|u| i64::try_from(u).ok()),
    }
}

/// Resolve a frame-base-relative location with optional unsigned constant
/// displacements. Dereferences, pieces, values, and other dynamic expressions
/// remain outside this fixed-stack-object path.
fn simple_fbreg_location(loc: &gimli::AttributeValue<Reader<'_>>) -> Option<i64> {
    let bytes = match loc {
        gimli::AttributeValue::Exprloc(expression) => expression.0.slice(),
        gimli::AttributeValue::Block(block) => block.slice(),
        _ => return None,
    };
    kuna_dwarflocation::frame_offset(bytes)
}

/// Decode a little-endian SLEB128 (DWARF signed LEB128) from `buf`, returning the
/// value and the number of bytes consumed. `None` if `buf` is truncated. A tiny
/// self-contained reader (gimli exposes SLEB128 only on its streaming cursor, not
/// on a raw `&[u8]`), faithful to the DWARF spec's sign-extension rule.
fn read_sleb128(buf: &[u8]) -> Option<(i64, usize)> {
    let mut result: i64 = 0;
    let mut shift: u32 = 0;
    let mut i = 0;
    loop {
        let byte = *buf.get(i)?;
        i += 1;
        result |= ((byte & 0x7f) as i64) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            // Sign-extend if the sign bit of the final group is set and we have
            // not filled all 64 bits.
            if shift < 64 && (byte & 0x40) != 0 {
                result |= -1i64 << shift;
            }
            return Some((result, i));
        }
        if shift >= 64 {
            // Malformed (overlong); refuse rather than overflow.
            return None;
        }
    }
}

/// Build the kuna [`Datatype`] for the type DIE at `off`, recursing through the
/// DWARF type chain (faithful reduction of `DWARFDataTypeImporter.getDataType`'s
/// tag switch). `None` for a missing/unbuildable type; the caller skips that one
/// piece rather than failing the analysis. `walk` is the recursion guard
/// ([`kuna_typedepth::TypeWalk`]) and is the whole of the termination argument.
///
/// `cpp` adds the C++-only tag arms (see [`kuna_cppproto`]): a
/// `DW_TAG_class_type` maps like a structure and a
/// `DW_TAG_reference_type`/`DW_TAG_rvalue_reference_type` like a pointer.
fn build_datatype(
    off: Option<usize>,
    dies: &BTreeMap<usize, DieSnap>,
    types: &dyn TypeFactory,
    word_size: uint4,
    walk: &mut TypeWalk,
    cpp: bool,
) -> Option<Rc<Datatype>> {
    // A null DW_AT_type means `void` (the C++ getDataTypeForVariable null case).
    let Some(off) = off else {
        return types.get_type_void().ok();
    };
    if !walk.enter(off) {
        // Refused (a type cycle, or a bound): void keeps the chain finite while a
        // pointer to it still renders as a pointer.
        return types.get_type_void().ok();
    }
    let built = build_datatype_at(off, dies, types, word_size, walk, cpp);
    walk.leave(off);
    built
}

/// The tag switch itself, entered with `off` already admitted by the guard.
fn build_datatype_at(
    off: usize,
    dies: &BTreeMap<usize, DieSnap>,
    types: &dyn TypeFactory,
    word_size: uint4,
    walk: &mut TypeWalk,
    cpp: bool,
) -> Option<Rc<Datatype>> {
    let die = dies.get(&off)?;
    // Collapse the transparent qualifier hops before recursing: they carry no
    // structure, and collapsing is what carries an anonymous aggregate's typedef
    // name onto it (`mbstate_t`, not the shared `anon_struct`). Stripping cannot
    // loop (the hop count is bounded) and leaves the cycle guard where it belongs,
    // on the pointer/array/struct arms that actually recurse. (kuna `cppproto`
    // introduced it for C++; `typedepth` extends it to the C callers.)
    let (die, alias) =
        if cpp || walk.collapse_qualifiers() { strip_qualifiers(die, dies) } else { (die, None) };
    let ptr = types.get_size_of_pointer();
    match die.tag {
        gimli::DW_TAG_base_type => {
            let size = die.byte_size.unwrap_or(0) as i32;
            if size <= 0 {
                return None;
            }
            match die.encoding {
                Some(gimli::DW_ATE_signed_char) | Some(gimli::DW_ATE_unsigned_char) => {
                    char_datatype(types, size, &die.name, encoding_signed(die.encoding))
                }
                Some(gimli::DW_ATE_boolean) => types.get_base(size, type_metatype::TYPE_BOOL).ok(),
                Some(gimli::DW_ATE_complex_float) if size <= die.complex_max_size => {
                    kuna_dwarfcomplex::complex_type(types, size)
                }
                Some(gimli::DW_ATE_float) => types.get_base(size, type_metatype::TYPE_FLOAT).ok(),
                enc if encoding_signed(enc) == Some(false) => {
                    types.get_base(size, type_metatype::TYPE_UINT).ok()
                }
                // DW_ATE_signed (and anything else) -> signed int.
                _ => types.get_base(size, type_metatype::TYPE_INT).ok(),
            }
        }
        // A C++ reference is a pointer at the ABI level (`DWARFDataTypeImporter`
        // maps both through `makeDataTypeForPointer`), so it shares this arm.
        gimli::DW_TAG_pointer_type => {
            // makeDataTypeForPointer: pointer to the (possibly null=void) pointee.
            let pointee = build_datatype(die.type_ref, dies, types, word_size, walk, cpp)
                .or_else(|| types.get_type_void().ok())?;
            let psize = die.byte_size.map(|b| b as i32).unwrap_or(ptr);
            types.get_type_pointer(psize, pointee, word_size).ok()
        }
        gimli::DW_TAG_reference_type | gimli::DW_TAG_rvalue_reference_type if cpp => {
            let pointee = build_datatype(die.type_ref, dies, types, word_size, walk, cpp)
                .or_else(|| types.get_type_void().ok())?;
            let psize = die.byte_size.map(|b| b as i32).unwrap_or(ptr);
            types.get_type_pointer(psize, pointee, word_size).ok()
        }
        // typedef/const/volatile/restrict: transparent — pass through to the
        // underlying DW_AT_type (a null underlying => void).
        gimli::DW_TAG_typedef
        | gimli::DW_TAG_const_type
        | gimli::DW_TAG_volatile_type
        | gimli::DW_TAG_restrict_type => {
            build_datatype(die.type_ref, dies, types, word_size, walk, cpp)
        }
        gimli::DW_TAG_array_type => {
            let elem = build_datatype(die.type_ref, dies, types, word_size, walk, cpp)?;
            // Flattened extent: the product of every known subrange length (`kuna_dwarfbounds`).
            let count = die
                .children
                .iter()
                .filter_map(|c| dies.get(c))
                .filter(|c| c.tag == gimli::DW_TAG_subrange_type)
                .filter_map(|c| c.array_count)
                .try_fold(None, |product: Option<u64>, count| {
                    product.unwrap_or(1).checked_mul(count).map(Some)
                })?
                .or(die.array_count)
                .unwrap_or(1);
            let count = i32::try_from(count).ok()?;
            types.get_type_array(count.max(1), elem).ok()
        }
        // A `DW_TAG_class_type` is a structure with a default access specifier —
        // Ghidra's importer maps both through the same `makeDataTypeForStruct`
        // arm. Without it every `Foo *this` degraded to `void *`.
        gimli::DW_TAG_structure_type => {
            intern_aggregate(types, die, dies, alias, "anon_struct", walk, word_size, cpp, false)
        }
        gimli::DW_TAG_class_type if cpp => {
            intern_aggregate(types, die, dies, alias, "anon_class", walk, word_size, cpp, false)
        }
        gimli::DW_TAG_union_type => {
            intern_aggregate(types, die, dies, alias, "anon_union", walk, word_size, cpp, true)
        }
        gimli::DW_TAG_enumeration_type => {
            let size = enum_width(die, dies).unwrap_or(4);
            let signed = enum_signed(die, dies);
            build_enum(die, dies, types, size, signed)
                // Anonymous, memberless, or the wrong width for the factory's
                // enum size: fall back to the plain underlying integer.
                .or_else(|| types.get_base(size, enum_fallback(size, signed)).ok())
        }
        gimli::DW_TAG_subroutine_type if kuna_decomp::kuna_calltargettype::dwarf_function_types() => {
            build_subroutine(die, dies, types, word_size, walk, cpp)
        }
        // Any other tag -> give up on this type cleanly.
        _ => None,
    }
}

/// Intern the aggregate for `die`: its `DW_AT_byte_size` + `DW_TAG_member`
/// layout ([`kuna_dwarfstructs`]), after the variant-part arm
/// ([`kuna_dwarfvariants`]) has had its turn. The name falls back to the
/// anonymous `fallback` when the BORROWED typedef name is not a name the type
/// factory can hold an aggregate under.
///
/// The alias is a name from another namespace, and it can already be taken: kuna
/// registers a core type called `code`, and zlib's `inftrees.h` typedefs an
/// anonymous struct to exactly that. The factory then refuses the redefinition,
/// the aggregate builds as `None`, and the pointer arm's `.or_else(get_type_void)`
/// turns `code *next` into `void *next` — the very degradation this pass exists
/// to remove. Only an aggregate that had no name of its own falls back: a
/// genuinely named type keeps the pre-existing behavior (no new name is asserted
/// on kuna's behalf).
#[allow(clippy::too_many_arguments)]
fn intern_aggregate(
    types: &dyn TypeFactory,
    die: &DieSnap,
    dies: &BTreeMap<usize, DieSnap>,
    alias: Option<&str>,
    fallback: &str,
    walk: &mut TypeWalk,
    word_size: uint4,
    cpp: bool,
    union: bool,
) -> Option<Rc<Datatype>> {
    // (kuna `dwarfvariants`) A `DW_TAG_variant_part` child means the aggregate is
    // a discriminated union, whose layout the member walk below cannot see (there
    // are no `DW_TAG_member` children to walk). `None` here means the arm REFUSED
    // this DIE -- it fell short of one of its guards -- and the member walk
    // still gets its turn.
    if !union {
        if let Some(t) = kuna_dwarfvariants::intern_variant_aggregate(
            types, die, dies, alias, fallback, walk, word_size, cpp,
        ) {
            return Some(t);
        }
    }
    kuna_dwarfstructs::intern_aggregate(
        types, die, dies, alias, fallback, walk, word_size, cpp, union,
    )
}

/// (kuna `cppproto`) Follow the transparent qualifier chain
/// (`typedef`/`const`/`volatile`/`restrict`) to the first DIE that describes real
/// structure, also returning the innermost `DW_TAG_typedef` name seen on the way.
///
/// That alias is what names an ANONYMOUS aggregate: `mbstate_t` is a typedef of an
/// unnamed struct, and calling every unnamed struct `anon_struct` would fuse
/// unrelated types under one interned name. Ghidra's importer names an anonymous
/// aggregate after its typedef for the same reason.
///
/// Bounded by [`MAX_QUALIFIER_HOPS`]; a chain that ends in a null `DW_AT_type` (a
/// qualified `void`) or exceeds the bound is returned as-is, so the caller's own
/// arms still handle it.
fn strip_qualifiers<'a>(
    die: &'a DieSnap,
    dies: &'a BTreeMap<usize, DieSnap>,
) -> (&'a DieSnap, Option<&'a str>) {
    let mut alias = None;
    let mut base = die;
    for node in qualifier_chain(die, dies) {
        if node.tag == gimli::DW_TAG_typedef && !node.name.is_empty() {
            alias = Some(node.name.as_str());
        }
        base = node;
    }
    (base, alias)
}

/// Includes the terminal type, without following a pointer to its referent.
fn qualifier_chain<'a>(
    die: &'a DieSnap,
    dies: &'a BTreeMap<usize, DieSnap>,
) -> impl Iterator<Item = &'a DieSnap> {
    std::iter::successors(Some(die), |node| match node.tag {
        gimli::DW_TAG_typedef | gimli::DW_TAG_const_type | gimli::DW_TAG_volatile_type
        | gimli::DW_TAG_restrict_type => node.type_ref.and_then(|off| dies.get(&off)),
        _ => None,
    })
    .take(MAX_QUALIFIER_HOPS as usize + 1)
}

/// Bound on the [`strip_qualifiers`] walk (a real qualifier chain is 1-3 hops).
const MAX_QUALIFIER_HOPS: u32 = 16;

/// A DWARF character base type. `signed char` and `unsigned char` are distinct C
/// types whose sign is stated, so they become character types of that sign
/// (Ghidra's `schar`/`uchar`): they still print as characters and copy as
/// strings, but extend, compare and convert by their own sign. Plain `char`
/// (and any other spelling, such as Fortran's `character`) keeps the core
/// `char` type, whose sign is the target's whatever the encoding says.
fn char_datatype(
    types: &dyn TypeFactory,
    size: i32,
    name: &str,
    signed: Option<bool>,
) -> Option<Rc<Datatype>> {
    let meta = match (name, signed) {
        ("signed char", Some(true)) => Some(type_metatype::TYPE_INT),
        ("unsigned char", Some(false)) => Some(type_metatype::TYPE_UINT),
        _ => None,
    };
    match meta {
        Some(m) if size == 1 => types.get_type_char_signed(name, m).ok(),
        _ => types.get_type_char(size).ok(),
    }
}

/// The sign a DWARF integer encoding states, `None` for one that states none.
/// The character encodings are unsigned: `char8_t`, `char16_t` and `char32_t`
/// are, and `DW_ATE_UTF` is what both compilers emit for them.
fn encoding_signed(encoding: Option<gimli::DwAte>) -> Option<bool> {
    match encoding? {
        gimli::DW_ATE_signed | gimli::DW_ATE_signed_char | gimli::DW_ATE_signed_fixed => Some(true),
        gimli::DW_ATE_unsigned
        | gimli::DW_ATE_unsigned_char
        | gimli::DW_ATE_unsigned_fixed
        | gimli::DW_ATE_boolean
        | gimli::DW_ATE_UTF
        | gimli::DW_ATE_UCS
        | gimli::DW_ATE_ASCII => Some(false),
        _ => None,
    }
}

/// An enum can inherit its storage extent from its underlying integer type.
fn enum_width(die: &DieSnap, dies: &BTreeMap<usize, DieSnap>) -> Option<i32> {
    let base = die.type_ref.and_then(|offset| dies.get(&offset)).map(|base| strip_qualifiers(base, dies).0)
        .filter(|base| base.tag == gimli::DW_TAG_base_type && encoding_signed(base.encoding).is_some())
        .and_then(|base| base.byte_size);
    if matches!((die.byte_size, base), (Some(a), Some(b)) if a != b) { return None; }
    i32::try_from(die.byte_size.or(base)?).ok().filter(|&size| size > 0)
}

/// Signedness from the enumeration or the integer named by its underlying type.
fn enum_signed(die: &DieSnap, dies: &BTreeMap<usize, DieSnap>) -> Option<bool> {
    encoding_signed(die.encoding).or_else(|| {
        let (base, _) = strip_qualifiers(dies.get(&die.type_ref?)?, dies);
        (base.tag == gimli::DW_TAG_base_type).then_some(())?;
        encoding_signed(base.encoding)
    })
}

/// The plain integer an enumeration falls back to. One narrower than 32 bits
/// takes the sign DWARF states, since that sign decides how a calling
/// convention extends it (`narrowext`), and is unsigned when DWARF states none,
/// as a named one is; a wider one stays `int`, as this arm always produced.
fn enum_fallback(size: i32, signed: Option<bool>) -> type_metatype {
    match signed {
        _ if size >= 4 => type_metatype::TYPE_INT,
        Some(true) => type_metatype::TYPE_INT,
        _ => type_metatype::TYPE_UINT,
    }
}

/// Build a real kuna enum `Datatype` from a `DW_TAG_enumeration_type` DIE and its
/// `DW_TAG_enumerator` children (`DWARFDataTypeImporter.makeDataTypeForEnum`).
///
/// The decompiler already renders an enum-typed constant by member name; what was
/// missing was the type. This arm used to flatten every enum to its underlying
/// integer, so `quotearg_style(shell_escape_always_quoting_style, ...)` printed
/// `quotearg_style(4, ...)`.
///
/// `None` (and the caller falls back to the plain integer) when the enum is
/// anonymous, has no usable members, or is not the width the type factory builds
/// enums at — a size mismatch would misdescribe the storage, and a wrong size is
/// worse than a missing name. It is signed only when `signed` ([`enum_signed`])
/// says so.
///
/// Member values are masked to the enum's width, matching how the printer looks a
/// constant up: a `-1` member of a 4-byte enum is keyed `0xffffffff`, the value
/// the constant Varnode actually carries.
fn build_enum(
    die: &DieSnap,
    dies: &BTreeMap<usize, DieSnap>,
    types: &dyn TypeFactory,
    size: i32,
    signed: Option<bool>,
) -> Option<Rc<Datatype>> {
    if die.name.is_empty() {
        return None;
    }
    let mask: u64 = if size >= 8 { u64::MAX } else { (1u64 << (size * 8)) - 1 };
    let mut nmap: std::collections::BTreeMap<u64, String> = std::collections::BTreeMap::new();
    for &coff in &die.children {
        let Some(child) = dies.get(&coff) else { continue };
        if child.tag != gimli::DW_TAG_enumerator || child.name.is_empty() {
            continue;
        }
        let Some(v) = child.const_value else { continue };
        // First member at a value wins; a duplicate value is an alias the printer
        // could not disambiguate anyway.
        nmap.entry((v as u64) & mask).or_insert_with(|| child.name.clone());
    }
    if nmap.is_empty() {
        return None;
    }
    // The width is the DIE's own `DW_AT_byte_size`, not the factory's
    // architecture default (8 on x86-64) -- a C enum is normally int-sized, and a
    // type that misstates its storage width will not bind to the 4-byte constant
    // it describes.
    let meta = if signed == Some(true) {
        type_metatype::TYPE_ENUM_INT
    } else {
        type_metatype::TYPE_ENUM_UINT
    };
    // The type factory interns by name, and a real program repeats the same enum
    // definition in every compilation unit that includes its header. Constructing
    // it a second time is an ERROR, not a no-op — the fresh (memberless) shell no
    // longer matches the filled definition already installed — so look first and
    // reuse. Guarded on shape: a same-named type that is not an enum of this width
    // owns the name, and we do not fight it.
    if let Ok(Some(existing)) = types.find_by_name(&die.name) {
        return (existing.is_enum_type() && existing.get_size() == size).then_some(existing);
    }
    let ct = types.get_type_enum_sized(&die.name, size, meta).ok()?;
    types.set_enum_values(&ct, nmap).ok()
}

/// (kuna `calltargettype`) The function type a `DW_TAG_subroutine_type` declares,
/// so a pointer to it is a function pointer C can call rather than `void *`.
/// An unprototyped `int (*)()` states no parameters (C++ states none of its
/// types prototyped), C cannot spell a `...` with no parameter before it, and a
/// parameter whose type cannot be built leaves nothing to state, so each keeps
/// the `void` pointee.
fn build_subroutine(
    die: &DieSnap,
    dies: &BTreeMap<usize, DieSnap>,
    types: &dyn TypeFactory,
    word_size: uint4,
    walk: &mut TypeWalk,
    cpp: bool,
) -> Option<Rc<Datatype>> {
    if !die.prototyped {
        return None;
    }
    let mut pieces = PrototypePieces { first_var_arg_slot: -1, ..Default::default() };
    pieces.outtype = Some(build_datatype(die.type_ref, dies, types, word_size, walk, cpp)?);
    for &coff in &die.children {
        let Some(child) = dies.get(&coff) else { continue };
        match child.tag {
            gimli::DW_TAG_formal_parameter => {
                let ty = build_datatype(child.type_ref, dies, types, word_size, walk, cpp)?;
                if ty.get_metatype() == type_metatype::TYPE_VOID {
                    return None;
                }
                pieces.intypes.push(ty);
                pieces.innames.push(String::new());
            }
            gimli::DW_TAG_unspecified_parameters if pieces.intypes.is_empty() => return None,
            gimli::DW_TAG_unspecified_parameters => pieces.first_var_arg_slot = pieces.intypes.len() as i32,
            _ => {}
        }
    }
    types.get_type_code_proto(&pieces).ok()
}

/// Build [`PrototypePieces`] for a defined subprogram DIE (`DWARFFunction.read` +
/// `getFunctionParamList`): return type from `DW_AT_type`, parameter types/names
/// from `DW_TAG_formal_parameter` children, `first_var_arg_slot` from a trailing
/// `DW_TAG_unspecified_parameters`. Returns `None` if any required type can't be
/// built (the whole prototype is then skipped — never a hard failure).
fn build_pieces(
    name: &str,
    sub: &DieSnap,
    dies: &BTreeMap<usize, DieSnap>,
    types: &dyn TypeFactory,
    word_size: uint4,
) -> Option<PrototypePieces> {
    // Return type: a null DW_AT_type is `void` (build_datatype handles None).
    let mut walk = TypeWalk::new();
    let outtype = build_datatype(sub.type_ref, dies, types, word_size, &mut walk, sub.cpp_declaration);

    let mut intypes = Vec::new();
    let mut innames = Vec::new();
    let params = kuna_cppproto::formal_parameters(sub, dies);
    let first_var_arg_slot = kuna_cppproto::var_arg_slot(sub, dies, params.len());
    for offset in params {
        let child = dies.get(&offset)?;
        let ty = build_datatype(child.type_ref, dies, types, word_size, &mut walk, sub.cpp_declaration)?;
        intypes.push(kuna_dwarfbyref::parameter_type(child, ty, types, word_size)?);
        innames.push(child.name.clone());
    }

    Some(PrototypePieces {
        name: name.to_string(),
        outtype,
        intypes,
        innames,
        first_var_arg_slot,
        output_storage: None,
        input_storage: Vec::new(),
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    })
}

/// Collect the named, typed stack locals of a defined subprogram: each
/// direct `DW_TAG_variable` / `DW_TAG_formal_parameter` child carrying a single
/// `DW_OP_fbreg <off>` location becomes a [`LocalFact`](crate::pass::LocalFact) at stack offset
/// `frame_base + off`, with its type mapped from `DW_AT_type` by [`build_datatype`].
///
/// Faithful reduction of `DWARFFunctionImporter.processSubprogram` →
/// `DWARFFunction.getLocalVarStorage` (the loop over `dfunc.localVarErrors` and the
/// parameter list) + `DWARFVariable.readLocalVariableStorage` (the
/// `DW_OP_fbreg`→stack-varnode resolution). A child we cannot fully ground (no
/// fbreg location, no `DW_AT_type`, an unbuildable type, an empty name) is SKIPPED
/// — never a failure (the names+types of subtasks 1+2 are unaffected).
///
/// We restrict to **direct** children of the subprogram DIE: a lexical-block- or
/// inlined-subroutine-nested local is a documented loss (the same listing-cosmetic
/// scope as the skipped `DW_TAG_label`/`DW_TAG_call_site`), and a plain `-O0`/`-g`
/// function carries its locals as direct children.
fn collect_fbreg_locals(
    func_addr: u64,
    sub: &DieSnap,
    dies: &BTreeMap<usize, DieSnap>,
    types: &dyn TypeFactory,
    word_size: uint4,
    frame_base: i64,
    out: &mut Vec<crate::pass::LocalFact>,
) {
    let mut walk = TypeWalk::new();
    for &coff in &sub.children {
        let Some(child) = dies.get(&coff) else { continue };
        if !matches!(child.tag, gimli::DW_TAG_variable | gimli::DW_TAG_formal_parameter) {
            continue;
        }
        if child.name.is_empty() {
            continue;
        }
        let Some(fbreg) = child.fbreg_location else { continue };
        let Some(ty) =
            build_datatype(child.type_ref, dies, types, word_size, &mut walk, false)
        else {
            continue;
        };
        out.push(crate::pass::LocalFact {
            func_addr,
            name: child.name.clone(),
            type_: ty,
            stack_offset: frame_base.wrapping_add(fbreg),
        });
    }
}

impl AnalysisPass for DwarfPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "dwarf"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = Self::run_generic(ctx);
        if let Some(facts) = kuna_godwarfsig::capture_arm64_compressed(ctx) {
            out.go_dwarf.push(facts);
        }
        out
    }
}

impl DwarfPass {
    #[inline(never)]
    fn run_generic(ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        if let Some(facts) = kuna_godwarfsig::capture_compressed(ctx) {
            out.go_dwarf.push(facts);
            return out;
        }
        // gimli is **format-neutral** — it parses the DWARF byte stream, not the
        // container. The only container coupling is the *section-name lookup*, and
        // that is delegated to `object`'s format-aware `section_by_name`
        // ([`dwarf_section_data`]), which already maps gimli's ELF-style ids to
        // each format's real debug-section name: ELF `.debug_info` (verbatim),
        // **Mach-O `__DWARF,__debug_info`** (the `__debug_*` short names in the
        // `__DWARF` segment — `object` translates `.debug_info`→`__debug_info` and
        // `.debug_str_offsets`→`__debug_str_offs` per its documented Mach-O rule),
        // and **MinGW-PE `.debug_info`** (MinGW emits the standard `.debug_*`
        // names verbatim). So the ELF gate is dropped: any ELF/Mach-O/PE/COFF
        // object that carries `.debug_info` is read. (PE-MSVC carries PDB, not
        // DWARF — no `.debug_info` section — so it falls out here cleanly; PDB is
        // separate future work, not DWARF.)
        //
        // DWARFProgram.isDWARF: no `.debug_info` => not a DWARF program, empty out.
        if dwarf_section_data(ctx.file, gimli::SectionId::DebugInfo).is_none() {
            return out;
        }

        let endian = if ctx.file.is_little_endian() {
            gimli::RunTimeEndian::Little
        } else {
            gimli::RunTimeEndian::Big
        };

        // Own every section's bytes so the gimli readers can borrow them. A
        // missing section reads as empty (gimli treats that as "section absent").
        // [`dwarf_section_data`] does the per-format section-name resolution.
        let load = |id: gimli::SectionId| -> Result<Vec<u8>, gimli::Error> {
            Ok(dwarf_section_data(ctx.file, id).unwrap_or_default())
        };
        let Ok(sections) = gimli::DwarfSections::load(load) else {
            return out;
        };
        let dwarf = sections.borrow(|bytes| gimli::EndianSlice::new(bytes, endian));

        let types = ctx.arch.types();
        let (_addr_size, word_size) = ctx.arch.data_org();
        // subtask 3: the per-arch static CFA constant that places a frame base of
        // `DW_OP_call_frame_cfa` in kuna's stack space (`stack = cfa + fbreg`).
        // `None` => this target's CFA is not in kuna's table; skip fbreg locals
        // (additive — the names+types from subtasks 1+2 still apply).
        let cfa = call_frame_cfa(ctx.file.architecture());
        // Any other frame base is placed by the unwind table, read when one asks for it.
        let unwind_sections = std::cell::LazyCell::new(|| kuna_dwarfframebase::Sections::load(ctx.file, endian));
        let unwind = std::cell::LazyCell::new(|| unwind_sections.tables());
        let line_bytes = kuna_dwarfframebase::Budget::new(gimli::Section::reader(&dwarf.debug_line).len());
        let complex_max =
            kuna_dwarfcomplex::max_size(ctx.file.format(), ctx.file.architecture(), &ctx.arch.archid);

        let linkage_imports = kuna_dwarflinkage::imports(ctx);
        // On MIPS the ELF resolver supplies only lazy stubs for undefined
        // function symbols from the external GOT. The engine installs its
        // address set after this preparation pass.
        let mips_imports = crate::loader::kuna_mipsabi::is_mips(ctx.file.architecture())
            && !linkage_imports.is_empty();
        let linked_calls = if mips_imports { kuna_mipsimportdecl::linked_calls(ctx.file) } else { BTreeMap::new() };
        let mut void_declarations = kuna_mipsimportdecl::Declarations::default();
        let linkage_definitions = kuna_dwarflinkage::definitions(ctx, &linkage_imports);
        let go_target = ctx.file.is_little_endian() && ctx.file.architecture() == object::Architecture::X86_64;
        let mut go_facts = kuna_godwarfsig::Facts::default();
        let abi = kuna_dwarfbyref::argument_abi(ctx.file.format(), ctx.file.architecture());
        let mut held = kuna_dwarfcrossunit::Units::new(&dwarf, abi, complex_max);
        let mut units = dwarf.units();
        while let Ok(Some(header)) = units.next() {
            let Ok(unit) = dwarf.unit(header) else { continue };
            let mut go = kuna_godwarfsig::UnitExtras::default();
            let (mut dies, complete) = snapshot_unit_with_go(
                &dwarf,
                &unit,
                abi,
                go_target.then_some(&mut go),
            );
            if complex_max > 0 {
                for die in dies.values_mut() {
                    die.complex_max_size = complex_max;
                }
            }

            let signatures = kuna_goformals::generic_prototype_allowed(&unit)
                && kuna_dwarfsignatures::has_signature_information(&dies);
            let bodies = std::cell::LazyCell::new(|| kuna_dwarfframebase::body_starts(&unit, &line_bytes));
            let witnessed = kuna_mipsimportdecl::witnessed(&dwarf, &unit, &linked_calls);
            let dies = held.enter(&dwarf, dies);
            for (offset, snap) in kuna_dwarfcrossunit::own(&dies) {
                match snap.tag {
                    gimli::DW_TAG_subprogram => {
                        if snap.declaration {
                            if let Some(Some(target)) = witnessed.get(offset) {
                                void_declarations.record(target, snap, &dies, &linkage_imports, ctx, complete);
                            }
                        }
                        // Defined function only: DW_AT_low_pc present and not a
                        // declaration-only DIE (DWARFFunction.read body-ranges guard).
                        let Some(low_pc) = snap.low_pc else { continue };
                        if snap.declaration {
                            continue;
                        }
                        let frame_base = snap.frame_base.zip(cfa).and_then(|(base, cfa)| {
                            let listed =
                                |list, most| kuna_dwarfframebase::stretches(&dwarf, &unit, low_pc, list, most);
                            base.offset(cfa, low_pc, &unwind, &bodies, listed)
                        });
                        if !snap.name.is_empty() {
                            let name = if signatures {
                                snap.name.clone()
                            } else {
                                kuna_cppproto::resolve_subprogram(snap, &dies)
                                    .map(|resolved| resolved.name)
                                    .unwrap_or_else(|| snap.name.clone())
                            };
                            let origin = crate::kuna_namesource::NameOrigin::spelled(crate::kuna_namesource::NameSource::DebugInfo, &name, snap.spelling());
                            out.symbols.push(SymFact {
                                addr: low_pc,
                                name,
                                kind: SymKind::Function,
                                origin,
                            });
                            // subtask 2: typed signature. A prototype that can't be
                            // fully typed is skipped (never fails the analysis).
                            if let Some(pieces) =
                                signatures.then(|| build_pieces(&snap.name, snap, &dies, types, word_size)).flatten()
                            {
                                kuna_dwarflinkage::append(snap, &dies, &pieces, &linkage_imports, &linkage_definitions, &mut out.prototypes_at);
                                out.prototypes.push(pieces);
                            }
                            // subtask 3: named, typed stack LOCALS. Each direct
                            // `DW_TAG_variable`/`DW_TAG_formal_parameter` child with a
                            // single `DW_OP_fbreg` location (a plain stack slot) maps to
                            // a `LocalFact` at `frame_base + fbreg`. Mirrors
                            // `DWARFFunctionImporter.processSubprogram`'s commit of
                            // `dfunc.localVarErrors`/params via
                            // `DWARFVariable.readLocalVariableStorage` -> stack varnode.
                            // Only when the frame base has a known place.
                            if let Some(frame_base) = frame_base {
                                collect_fbreg_locals(low_pc, snap, &dies, types, word_size, frame_base, &mut out.locals);
                            }
                        }
                        // (kuna `cppproto`) The C++ arm: fuse the definition with the
                        // declaration it links to, qualify the name by its
                        // namespace/class ancestry, and key the prototype by entry
                        // address. Emitted into a SEPARATE fact set the commit
                        // boundary merges in its own order.
                        let Some(res) = kuna_cppproto::resolve_subprogram(snap, &dies) else {
                            continue;
                        };
                        // Only a name the arm above could not produce is new; a
                        // definition that already carried its own unqualified name is
                        // installed once, by that arm.
                        if res.chased || res.name != snap.name {
                            out.cpp_dwarf.symbols.push(SymFact {
                                addr: low_pc,
                                name: res.name.clone(),
                                kind: SymKind::Function,
                                origin: crate::kuna_namesource::NameOrigin::spelled(crate::kuna_namesource::NameSource::DebugInfo, &res.name, &res.spelling),
                            });
                        }
                        if let Some(pieces) =
                            signatures.then(|| kuna_cppproto::build_pieces(&res, &dies, types, word_size)).flatten()
                        {
                            kuna_dwarflinkage::append(snap, &dies, &pieces, &linkage_imports, &linkage_definitions, &mut out.cpp_dwarf.prototypes);
                            out.cpp_dwarf.prototypes.push((low_pc, pieces));
                        }
                        if res.chased {
                            if let Some(frame_base) = frame_base {
                                kuna_cppproto::collect_fbreg_locals(
                                    low_pc,
                                    snap,
                                    &dies,
                                    types,
                                    word_size,
                                    frame_base,
                                    &mut out.cpp_dwarf.locals,
                                );
                            }
                        }
                    }
                    gimli::DW_TAG_variable => {
                        // A CU top-level global with a DW_OP_addr location
                        // (DWARFFunctionImporter.outputGlobal). depth==1 == direct
                        // child of the CU root DIE (no subprogram ancestor).
                        if snap.depth != 1 || snap.name.is_empty() {
                            continue;
                        }
                        if let Some(addr) = snap.addr_location {
                            // Resolve the variable's DW_AT_type to its byte size so
                            // the commit maps a covering SymbolEntry of the right
                            // extent (a size-1 code type would miss a 4-/8-byte
                            // memory access and leave the global `dat_<addr>`). A
                            // type that cannot be sized falls back to 1 (the prior
                            // behavior for the 1-byte globals).
                            let size = build_datatype(
                                snap.type_ref,
                                &dies,
                                types,
                                word_size,
                                &mut TypeWalk::new(),
                                false,
                            )
                                .map(|t| t.get_size())
                                .filter(|&s| s >= 1)
                                .unwrap_or(1) as u32;
                            out.data_objects.push(crate::pass::DataObjectFact {
                                addr,
                                name: snap.name.clone(),
                                size,
                                origin: crate::kuna_namesource::NameOrigin::spelled(crate::kuna_namesource::NameSource::DebugInfo, &snap.name, snap.spelling()),
                            });
                        }
                    }
                    _ => {}
                }
            }
            go_facts.append_unit(held.leave(dies), go);
        }
        out.mips_import_declarations = void_declarations.finish(&linkage_imports);
        if !go_facts.is_empty() {
            out.go_dwarf.push(go_facts);
        }
        out
    }
}

/// A raw (unnormalized) `DW_AT_bit_offset` as a signed bit count. GCC writes a
/// negative one as `DW_FORM_sdata`; clang writes it as the two's complement in a
/// `DW_FORM_data8`, which gimli's normalized value would read as a huge
/// unsigned one, so a fixed-size form is sign-extended from its width.
fn signed_bit_offset<R: gimli::Reader>(v: &gimli::AttributeValue<R>) -> Option<i64> {
    v.sdata_value()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_decomp::dtype::TypeFactoryImpl;

    #[test]
    fn die_names_escape_the_structural_set_below_the_unit() {
        assert_eq!(die_name("a*/b\n", 1, true), "a_x2a_x2fb_x0a");
        assert_eq!(die_name("vec<char *>::at", 3, true), "vec<char *>::at");
        assert_eq!(die_name("a*/b\n", 1, false), "a*/b\n");
        assert_eq!(die_name("src//unit's.c", 0, true), "src//unit's.c");
    }

    #[test]
    fn a_bit_offset_reads_negative_in_either_producer_spelling() {
        type Value = gimli::AttributeValue<gimli::EndianSlice<'static, gimli::LittleEndian>>;
        for (value, expected) in [(Value::Sdata(-6), -6), (Value::Data8(0xffff_ffff_ffff_fffa), -6),
            (Value::Data1(0x18), 24), (Value::Udata(3), 3)] {
            assert_eq!(signed_bit_offset(&value), Some(expected), "{value:?}");
        }
    }

    #[test]
    fn constant_locations_keep_the_dwarf_byte_order_and_member_offsets() {
        for endian in [gimli::RunTimeEndian::Big, gimli::RunTimeEndian::Little] {
            for size in [4, 8] {
                let expected = if size == 4 { 0x81234567u64 } else { 0x8123456789abcdefu64 };
                let mut bytes = vec![gimli::DW_OP_addr.0];
                match (endian, size) {
                    (gimli::RunTimeEndian::Big, 4) => bytes.extend((expected as u32).to_be_bytes()),
                    (gimli::RunTimeEndian::Little, 4) => bytes.extend((expected as u32).to_le_bytes()),
                    (gimli::RunTimeEndian::Big, _) => bytes.extend(expected.to_be_bytes()),
                    _ => bytes.extend(expected.to_le_bytes()),
                }
                let data = Reader::new(&bytes, endian);
                assert_eq!(simple_addr_location(&gimli::AttributeValue::Block(data), size), Some(expected));
                assert_eq!(simple_addr_location(&gimli::AttributeValue::Exprloc(gimli::Expression(data)), size), Some(expected));
                let other = if size == 4 { 8 } else { 4 };
                assert_eq!(simple_addr_location(&gimli::AttributeValue::Block(data), other), None,
                    "a {size}-byte operand is not a {other}-byte unit's address");
            }
            let mut trailing = vec![gimli::DW_OP_addr.0, 0, 0, 0x10, 0];
            trailing.extend([gimli::DW_OP_lit0.0, gimli::DW_OP_plus.0, gimli::DW_OP_lit0.0, gimli::DW_OP_plus.0]);
            let data = Reader::new(&trailing, endian);
            assert_eq!(simple_addr_location(&gimli::AttributeValue::Block(data), 4), None,
                "a 32-bit address followed by more operations is not a static address");
            let data = Reader::new(&[0x23, 0x08], endian);
            assert_eq!(simple_member_location(&gimli::AttributeValue::Block(data)), Some(8));
            assert_eq!(simple_member_location(&gimli::AttributeValue::Exprloc(gimli::Expression(data))), Some(8));
        }
        assert_eq!(simple_member_location(&gimli::AttributeValue::Udata(u64::MAX)), None);
        assert_eq!(simple_member_location(&gimli::AttributeValue::Data1(128)), Some(128));
        assert_eq!(simple_member_location(&gimli::AttributeValue::Data8(u64::MAX)), None);
    }

    /// A configured [`TypeFactory`] for the mapper unit tests (the dtype-test
    /// recipe: default alignment map, max base size 8, 64-bit sizes, core-type
    /// cache so `get_type_void`/`get_type_char`/`get_type_pointer` resolve).
    fn factory() -> TypeFactoryImpl {
        let f = TypeFactoryImpl::new();
        f.set_default_alignment_map();
        f.set_max_basetype_size(8);
        f.setup_sizes(Some(8), 8, 4);
        let _ = f.cache_core_types();
        f
    }

    /// A FORGED `.debug_info` whose type chain closes on itself must terminate.
    ///
    /// This is what the recursion guard is for, and what the pre-fix depth budget
    /// conflated with "deep": a `DW_TAG_pointer_type` pointing at itself, a
    /// `typedef`/`const` pair pointing at each other, an array whose element type
    /// is the array. None is reachable from a real compiler and all are reachable
    /// from a corrupt or hostile file. The assertion is that the call RETURNS (a
    /// hang or a stack overflow is the failure).
    #[test]
    fn forged_type_cycles_terminate() {
        let types = factory();
        let mut dies: BTreeMap<usize, DieSnap> = BTreeMap::new();

        // 1: a pointer whose pointee is itself.
        let mut selfptr = DieSnap::new(gimli::DW_TAG_pointer_type, 1);
        selfptr.type_ref = Some(1);
        selfptr.byte_size = Some(8);
        dies.insert(1, selfptr);

        // 2 <-> 3: a typedef and a const pointing at each other (the qualifier
        // chain the collapse walks), reached through pointer 4.
        let mut td = DieSnap::new(gimli::DW_TAG_typedef, 1);
        td.name = "loop_t".into();
        td.type_ref = Some(3);
        dies.insert(2, td);
        let mut cst = DieSnap::new(gimli::DW_TAG_const_type, 1);
        cst.type_ref = Some(2);
        dies.insert(3, cst);
        let mut ptr = DieSnap::new(gimli::DW_TAG_pointer_type, 1);
        ptr.type_ref = Some(2);
        ptr.byte_size = Some(8);
        dies.insert(4, ptr);

        // 5: an array whose element type is the array itself.
        let mut arr = DieSnap::new(gimli::DW_TAG_array_type, 1);
        arr.type_ref = Some(5);
        arr.array_count = Some(4);
        dies.insert(5, arr);

        for cpp in [false, true] {
            for off in [1usize, 2, 4, 5] {
                let mut walk = TypeWalk::with_gate(true);
                let built = build_datatype(Some(off), &dies, &types, 1, &mut walk, cpp);
                if off == 1 || off == 4 {
                    assert!(built.is_some(), "a cyclic pointer should still build (off={off})");
                }
            }
        }
    }

    /// The same forged input under the legacy hop budget also terminates.
    #[test]
    fn forged_type_cycles_terminate_with_the_budget() {
        let types = factory();
        let mut dies: BTreeMap<usize, DieSnap> = BTreeMap::new();
        let mut selfptr = DieSnap::new(gimli::DW_TAG_pointer_type, 1);
        selfptr.type_ref = Some(1);
        selfptr.byte_size = Some(8);
        dies.insert(1, selfptr);
        let mut walk = TypeWalk::with_gate(false);
        assert!(build_datatype(Some(1), &dies, &types, 1, &mut walk, false).is_some());
    }

    /// An ordinary four-DIE C declaration (`const int *const *`) resolves under
    /// the cycle guard and truncates under the budget — the defect in one test.
    #[test]
    fn ordinary_declaration_survives_only_the_cycle_guard() {
        let types = factory();
        let mut dies: BTreeMap<usize, DieSnap> = BTreeMap::new();
        let mut leaf = DieSnap::new(gimli::DW_TAG_base_type, 1);
        leaf.name = "int".into();
        leaf.byte_size = Some(4);
        leaf.encoding = Some(gimli::DW_ATE_signed);
        dies.insert(10, leaf);
        let mut c1 = DieSnap::new(gimli::DW_TAG_const_type, 1);
        c1.type_ref = Some(10);
        dies.insert(11, c1);
        let mut p1 = DieSnap::new(gimli::DW_TAG_pointer_type, 1);
        p1.type_ref = Some(11);
        p1.byte_size = Some(8);
        dies.insert(12, p1);
        let mut c2 = DieSnap::new(gimli::DW_TAG_const_type, 1);
        c2.type_ref = Some(12);
        dies.insert(13, c2);
        let mut p2 = DieSnap::new(gimli::DW_TAG_pointer_type, 1);
        p2.type_ref = Some(13);
        p2.byte_size = Some(8);
        dies.insert(14, p2);

        let mut budget = TypeWalk::with_gate(false);
        let old = build_datatype(Some(14), &dies, &types, 1, &mut budget, false)
            .expect("a pointer always builds");
        let mut guard = TypeWalk::with_gate(true);
        let new = build_datatype(Some(14), &dies, &types, 1, &mut guard, false)
            .expect("a pointer always builds");
        let inner = |t: &Rc<Datatype>| -> i32 {
            let one = t.get_ptr_to().expect("pointer");
            let two = one.get_ptr_to().expect("pointer to pointer");
            two.get_size()
        };
        assert_eq!(inner(&old), 0, "the budget truncates the element type to void");
        assert_eq!(inner(&new), 4, "the cycle guard keeps the 4-byte int");
    }

    /// A narrow integer's sign is what DWARF states: `char16_t` (`DW_ATE_UTF`)
    /// is unsigned, an enum without `DW_AT_encoding` (clang) takes the sign of
    /// its `DW_AT_type`, and a narrow anonymous enum falls back to an integer of
    /// that sign, unsigned when DWARF states none.
    #[test]
    fn a_narrow_integer_takes_the_sign_dwarf_states() {
        let types = factory();
        let mut dies: BTreeMap<usize, DieSnap> = BTreeMap::new();
        let mut base = |off: usize, size: u64, encoding: gimli::DwAte| {
            let mut d = DieSnap::new(gimli::DW_TAG_base_type, 1);
            d.byte_size = Some(size);
            d.encoding = Some(encoding);
            dies.insert(off, d);
        };
        base(1, 2, gimli::DW_ATE_UTF);
        base(2, 2, gimli::DW_ATE_unsigned);
        base(3, 1, gimli::DW_ATE_signed_char);
        let mut enumeration = |off: usize, name: &str, size: u64, under: Option<usize>| {
            let mut e = DieSnap::new(gimli::DW_TAG_enumeration_type, 1);
            e.name = name.into();
            e.byte_size = Some(size);
            e.type_ref = under;
            let mut m = DieSnap::new(gimli::DW_TAG_enumerator, 2);
            m.name = format!("{name}_m");
            m.const_value = Some(1);
            e.children = vec![off + 1];
            dies.insert(off + 1, m);
            dies.insert(off, e);
        };
        enumeration(10, "", 2, Some(2));
        enumeration(20, "neg", 1, Some(3));
        enumeration(30, "", 2, None);
        enumeration(40, "unk", 2, None);
        enumeration(50, "", 4, Some(2));
        let meta = |off: usize| {
            let mut walk = TypeWalk::with_gate(true);
            let t = build_datatype(Some(off), &dies, &types, 1, &mut walk, false).expect("builds");
            (t.get_metatype(), t.is_enum_type())
        };
        assert_eq!(meta(1), (type_metatype::TYPE_UINT, false), "char16_t is unsigned");
        assert_eq!(meta(10), (type_metatype::TYPE_UINT, false), "an unsigned anonymous enum");
        assert_eq!(meta(20), (type_metatype::TYPE_INT, true), "a signed clang enum");
        assert_eq!(meta(30), (type_metatype::TYPE_UINT, false), "no stated sign");
        assert_eq!(meta(40), (type_metatype::TYPE_UINT, true), "no stated sign, named");
        assert_eq!(meta(50), (type_metatype::TYPE_INT, false), "a 4-byte enum stays int");
    }


    /// `signed char` and `unsigned char` are character types of the sign DWARF
    /// states; plain `char` stays the core `char` whatever its encoding (AArch64
    /// and ARM state it `DW_ATE_unsigned_char`), so a string stays `char *`.
    #[test]
    fn a_character_type_keeps_its_stated_sign_and_plain_char_stays_char() {
        let types = factory();
        for (name, size, meta, ch) in [
            ("uint1", 1, type_metatype::TYPE_UINT, false),
            ("int1", 1, type_metatype::TYPE_INT, false),
            ("char", 1, type_metatype::TYPE_INT, true),
        ] {
            types.set_core_type(name, size, meta, ch).unwrap();
        }
        types.cache_core_types().unwrap();
        let mut dies: BTreeMap<usize, DieSnap> = BTreeMap::new();
        let cases = [
            ("char", gimli::DW_ATE_signed_char),
            ("char", gimli::DW_ATE_unsigned_char),
            ("signed char", gimli::DW_ATE_signed_char),
            ("unsigned char", gimli::DW_ATE_unsigned_char),
            ("character(kind=1)", gimli::DW_ATE_unsigned_char),
        ];
        for (off, (name, encoding)) in cases.iter().enumerate() {
            let mut d = DieSnap::new(gimli::DW_TAG_base_type, 1);
            d.name = (*name).into();
            d.byte_size = Some(1);
            d.encoding = Some(*encoding);
            dies.insert(off, d);
        }
        let built = |off: usize| {
            let mut walk = TypeWalk::with_gate(true);
            let t = build_datatype(Some(off), &dies, &types, 1, &mut walk, false).expect("builds");
            (t.get_metatype(), t.is_char_print(), t.is_core_type(), t.get_name().to_string())
        };
        let plain = (type_metatype::TYPE_INT, true, true, "char".to_string());
        assert_eq!(built(0), plain, "x86 plain char");
        assert_eq!(built(1), plain, "ARM plain char");
        assert_eq!(built(2), (type_metatype::TYPE_INT, true, false, "signed char".into()), "signed char");
        assert_eq!(built(3), (type_metatype::TYPE_UINT, true, false, "unsigned char".into()), "unsigned char");
        assert_eq!(built(4), plain, "Fortran character");
    }

    /// Parse the DWARF snapshot of a fixture and return the subprogram DIEs that
    /// are *defined* (low_pc + not a declaration), as (name, low_pc).
    fn defined_subprograms(path: &str) -> Vec<(String, u64)> {
        let bytes = std::fs::read(path).expect("read dwarf fixture");
        let file = object::File::parse(bytes.as_slice()).expect("parse fixture");
        let endian = if file.is_little_endian() {
            gimli::RunTimeEndian::Little
        } else {
            gimli::RunTimeEndian::Big
        };
        let load = |id: gimli::SectionId| -> Result<Vec<u8>, gimli::Error> {
            Ok(file
                .section_by_name(id.name())
                .and_then(|s| s.uncompressed_data().ok())
                .map(|d| d.into_owned())
                .unwrap_or_default())
        };
        let sections = gimli::DwarfSections::load(load).expect("load dwarf");
        let dwarf = sections.borrow(|b| gimli::EndianSlice::new(b, endian));
        let mut found = Vec::new();
        let mut units = dwarf.units();
        while let Ok(Some(header)) = units.next() {
            let unit = dwarf.unit(header).expect("unit");
            let dies = snapshot_unit(&dwarf, &unit);
            for snap in dies.values() {
                if snap.tag == gimli::DW_TAG_subprogram
                    && !snap.declaration
                    && !snap.name.is_empty()
                {
                    if let Some(low_pc) = snap.low_pc {
                        found.push((snap.name.clone(), low_pc));
                    }
                }
            }
        }
        found
    }

    #[test]
    fn dwarf_stripped_recovers_function_names_and_addrs() {
        // dwarf_stripped_x86_64 has FUNC names ONLY in DWARF (.symtab stripped):
        // add_values@0x401136, compute@0x401153, main@0x401198. `printf` is
        // declaration-only (no low_pc) and must NOT appear.
        let path =
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/dwarf_stripped_x86_64");
        let defined = defined_subprograms(path);
        let by_name: BTreeMap<_, _> = defined.iter().cloned().collect();
        assert_eq!(by_name.get("add_values"), Some(&0x401136), "add_values low_pc");
        assert_eq!(by_name.get("compute"), Some(&0x401153), "compute low_pc");
        assert_eq!(by_name.get("main"), Some(&0x401198), "main low_pc");
        assert!(
            !by_name.contains_key("printf"),
            "declaration-only `printf` must be skipped, got: {defined:?}"
        );
    }

    #[test]
    fn cet_pie_recovers_elaborate_debug_symbol() {
        // cet_pie_x86_64 (not stripped, DWARF 5): elaborate_debug_symbol @ 0x1357
        // is a defined subprogram. (Names already come from .symtab here; the DWARF
        // value is the TYPED signature, asserted end-to-end in verify_s1_dwarf.rs.)
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/cet_pie_x86_64");
        let defined = defined_subprograms(path);
        let by_name: BTreeMap<_, _> = defined.iter().cloned().collect();
        assert_eq!(
            by_name.get("elaborate_debug_symbol"),
            Some(&0x1357),
            "elaborate_debug_symbol low_pc (PIE: DWARF low_pc == runtime VMA)"
        );
        // Confirm the headline param type chain resolves to a char pointer
        // structurally (the engine-level render is the e2e test). We re-snapshot
        // and walk the formal_parameter -> pointer -> const -> char(signed_char).
        let bytes = std::fs::read(path).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let endian = gimli::RunTimeEndian::Little;
        let load = |id: gimli::SectionId| -> Result<Vec<u8>, gimli::Error> {
            Ok(file
                .section_by_name(id.name())
                .and_then(|s| s.uncompressed_data().ok())
                .map(|d| d.into_owned())
                .unwrap_or_default())
        };
        let sections = gimli::DwarfSections::load(load).unwrap();
        let dwarf = sections.borrow(|b| gimli::EndianSlice::new(b, endian));
        let mut units = dwarf.units();
        let mut found_charptr = false;
        while let Ok(Some(header)) = units.next() {
            let unit = dwarf.unit(header).unwrap();
            let dies = snapshot_unit(&dwarf, &unit);
            for snap in dies.values() {
                if snap.tag == gimli::DW_TAG_subprogram && snap.name == "elaborate_debug_symbol" {
                    // First formal parameter -> follow type to a base char.
                    let pcoff = snap
                        .children
                        .iter()
                        .find(|c| dies.get(c).map(|d| d.tag) == Some(gimli::DW_TAG_formal_parameter))
                        .copied();
                    if let Some(pcoff) = pcoff {
                        let p = &dies[&pcoff];
                        // pointer
                        let pt = dies.get(&p.type_ref.unwrap()).unwrap();
                        assert_eq!(pt.tag, gimli::DW_TAG_pointer_type, "param is a pointer");
                        // -> const -> char base_type
                        let ct = dies.get(&pt.type_ref.unwrap()).unwrap();
                        let base = dies.get(&ct.type_ref.unwrap()).unwrap();
                        assert_eq!(base.tag, gimli::DW_TAG_base_type);
                        assert_eq!(base.name, "char");
                        found_charptr = true;
                    }
                }
            }
        }
        assert!(found_charptr, "elaborate_debug_symbol's first param should be char *");
    }

    #[test]
    fn sleb128_decodes_signed_values() {
        // DWARF SLEB128 (the DW_OP_fbreg operand encoding). cet_pie's locals use
        // 0x58 = -40, 0x60 = -32, 0x68 = -24 (single-byte negatives).
        assert_eq!(read_sleb128(&[0x58]), Some((-40, 1)));
        assert_eq!(read_sleb128(&[0x60]), Some((-32, 1)));
        assert_eq!(read_sleb128(&[0x68]), Some((-24, 1)));
        // Positive and zero.
        assert_eq!(read_sleb128(&[0x00]), Some((0, 1)));
        assert_eq!(read_sleb128(&[0x02]), Some((2, 1)));
        // Multi-byte: -129 = 0xFF 0x7E, 127 = 0xFF 0x00.
        assert_eq!(read_sleb128(&[0xFF, 0x7E]), Some((-129, 2)));
        assert_eq!(read_sleb128(&[0xFF, 0x00]), Some((127, 2)));
        // Truncated -> None (never panics).
        assert_eq!(read_sleb128(&[0x80]), None);
        assert_eq!(read_sleb128(&[]), None);
    }

    /// Snapshot-parse cet_pie and confirm `elaborate_debug_symbol`'s three
    /// `DW_OP_fbreg` locals decode to the expected frame-base offsets, and that
    /// applying the x86-64 CFA constant (8) lands each at the kuna stack offset that
    /// the disassembly confirms (`-0x18`/`-0x10`/`-0x8` off `%rbp`, i.e. CFA-relative
    /// -32/-24/-16). This is the offset math the commit then wraps onto the stack
    /// space; the full name+type install render is the e2e `verify_s1_dwarf.rs` gate.
    #[test]
    fn cet_pie_fbreg_locals_and_cfa_offsets() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/cet_pie_x86_64");
        let bytes = std::fs::read(path).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        // The fixture is x86-64 ⇒ static CFA = 8 (x86-64.dwarf `<call_frame_cfa>`).
        assert_eq!(call_frame_cfa(file.architecture()), Some(8), "x86-64 CFA == 8");
        let cfa = 8i64;

        let endian = gimli::RunTimeEndian::Little;
        let load = |id: gimli::SectionId| -> Result<Vec<u8>, gimli::Error> {
            Ok(file
                .section_by_name(id.name())
                .and_then(|s| s.uncompressed_data().ok())
                .map(|d| d.into_owned())
                .unwrap_or_default())
        };
        let sections = gimli::DwarfSections::load(load).unwrap();
        let dwarf = sections.borrow(|b| gimli::EndianSlice::new(b, endian));
        let mut units = dwarf.units();
        // (name, raw fbreg, cfa-adjusted stack offset).
        let mut found: Vec<(String, i64, i64)> = Vec::new();
        while let Ok(Some(header)) = units.next() {
            let unit = dwarf.unit(header).unwrap();
            let dies = snapshot_unit(&dwarf, &unit);
            for snap in dies.values() {
                if snap.tag == gimli::DW_TAG_subprogram && snap.name == "elaborate_debug_symbol" {
                    for &coff in &snap.children {
                        let c = &dies[&coff];
                        if matches!(c.tag, gimli::DW_TAG_variable | gimli::DW_TAG_formal_parameter) {
                            if let Some(fb) = c.fbreg_location {
                                found.push((c.name.clone(), fb, cfa.wrapping_add(fb)));
                            }
                        }
                    }
                }
            }
        }
        let by_name: BTreeMap<_, _> =
            found.iter().map(|(n, fb, off)| (n.clone(), (*fb, *off))).collect();
        // binary: fbreg -40 -> stack -32; file: -32 -> -24; elf_header: -24 -> -16.
        assert_eq!(by_name.get("binary"), Some(&(-40, -32)), "binary fbreg/offset");
        assert_eq!(by_name.get("file"), Some(&(-32, -24)), "file fbreg/offset");
        assert_eq!(by_name.get("elf_header"), Some(&(-24, -16)), "elf_header fbreg/offset");
    }

    #[test]
    fn array_storage_includes_every_dimension_and_checks_overflow() {
        for (dimensions, expected_bytes) in [
            (vec![3, 7], Some(84)),
            (vec![2, 3, 4], Some(96)),
            (vec![u64::MAX, 2], None),
        ] {
            let types = factory();
            let mut dies = BTreeMap::new();
            let mut base = DieSnap::new(gimli::DW_TAG_base_type, 1);
            base.byte_size = Some(4);
            base.encoding = Some(gimli::DW_ATE_float);
            dies.insert(1, base);
            let mut array = DieSnap::new(gimli::DW_TAG_array_type, 1);
            array.type_ref = Some(1);
            for (index, count) in dimensions.into_iter().enumerate() {
                let key = 3 + index;
                let mut range = DieSnap::new(gimli::DW_TAG_subrange_type, 2);
                range.array_count = Some(count);
                dies.insert(key, range);
                array.children.push(key);
            }
            dies.insert(2, array);
            let built = build_datatype(Some(2), &dies, &types, 1, &mut TypeWalk::new(), false);
            assert_eq!(built.map(|ty| ty.get_size()), expected_bytes);
        }
    }
}
