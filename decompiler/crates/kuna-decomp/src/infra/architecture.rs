//! Port of `decompiler/cpp/architecture.{cc,hh}` (item `w4-fw-architecture`) —
//! the [`Architecture`] god object: the \e owner of the disassembly engine
//! (`Translate`/Sleigh), the symbol [`Database`], the [`OptionDatabase`], the
//! [`ActionDatabase`], the [`UserOpManage`], the p-code injection library, the
//! [`ContextDatabase`], plus the protection/read-only flags and the whole bag of
//! analysis-tuning configuration values.
//!
//! ## What this port wires vs. what it stubs
//!
//! The C++ `Architecture` is the single largest class in the decompiler and
//! reaches into nearly every subsystem.  This port faithfully ports the parts
//! whose dependencies already exist in the kuna Rust tree, and stub-notes the
//! rest:
//!
//! - **Wired now**: the configuration fields and the kuna anchor flags (a
//!   verbatim transcription of `resetDefaultsInternal`, `architecture.cc:1420`);
//!   ownership of the `Translate` engine, the [`Database`] symbol table (with its
//!   global scope, C++ `buildDatabase`), the [`OptionDatabase`], the
//!   [`ActionDatabase`], the [`UserOpManage`], and the SLEIGH-backed p-code
//!   injection library; the `getModel`/`hasModel` registry lookups; the
//!   `getMinimumLanedRegisterSize`/`getLanedRegister` laned-register lookups;
//!   `nameFunction` (the kuna angr-style and upstream `func_` policies); and the
//!   construction of a [`Funcdata`] tied to this architecture (the W3 boot boundary:
//!   `vbank`'s analysis unique-start comes from `Translate::getUniqueStart`).
//!
//! - **Stubbed**: the data-type factory ([`crate::dtype`], W6), the prototype
//!   models (`fspec`, W6), the print language (W8), the loader (`loadimage`, its
//!   own item), the read-only/volatile/global-range decode (needs the W6 type
//!   factory + W4 symbol markup), and the full [`Architecture::init`] /
//!   `restoreFromSpec` flow (it builds the translator, type group, print
//!   language, and runs the spec decode — all reaching W6/W8 subsystems).  The
//!   `restoreXml`/`encode` marshaling and the segmented-pointer resolver are
//!   likewise deferred to their dependency waves.  Each is documented inline with
//!   `// STUB(...)`.
//!
//! ## The kuna anchor flags
//!
//! `architecture.cc`/`.hh` carry a block of kuna-specific boolean flags (the
//! `(kuna)`-marked members `present_lessequal`,
//! `strip_stack_guard`, …) that the kuna stage-model sub-stage fixes read.  They
//! are ported here as plain `bool` fields on [`Architecture`] (defaulted by
//! `resetDefaultsInternal`); the `w4-kuna-p0-pack` item's `OptionValues` alias
//! them through the option surface.  Public getters/setters are provided so the
//! p0-pack can read/flip each without owning the struct layout.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{AddrSpace, AddrSpaceManager};
use kuna_base::types::{int4, uint4, uintb};

use kuna_sleigh::sleigh::Sleigh;
use kuna_sleigh::translate::UniqueLayout;

use crate::action::ActionDatabase;
use crate::engine_translate::EngineTranslate;
use crate::database::{Database, ScopeId};
use crate::dtype::{type_metatype, TypeFactory, TypeFactoryImpl};
use crate::flow::flow_flags;
use crate::fspec::ProtoModel;
use crate::funcdata::Funcdata;
use crate::inject_sleigh::PcodeInjectLibrarySleigh;
use crate::options::{
    split_datatype, ArchOptionContext, BraceCategory, NamespaceStrategy, OptionDatabase,
};
use crate::printc::PrintC;
use crate::context::{ArchHandle, ArchContext};
use crate::userop::UserOpManage;

// ---------------------------------------------------------------------------
// cspec XML helpers (the `<default_proto>` decode in build_default_proto reads
// the resolved compiler-spec through the kuna-base XML `Element` tree, the same
// parser the frontend uses for the binaryimage — see decode_default_proto).
// ---------------------------------------------------------------------------

/// First direct child element named `nm`, or `None`.
fn find_child(el: &Rc<kuna_base::xml::Element>, nm: &str) -> Option<Rc<kuna_base::xml::Element>> {
    el.get_children().iter().find(|c| c.get_name() == nm).map(Rc::clone)
}

/// An entry address as the `(space, offset)` the per-function tables are keyed by.
fn entry_key(addr: &Address) -> Option<(int4, uintb)> {
    Some((addr.get_space()?.get_index(), addr.get_offset()))
}

/// String value of attribute `nm` on `el`, or `None` if absent.
fn attr_str(el: &Rc<kuna_base::xml::Element>, nm: &str) -> Option<String> {
    el.get_attribute_value(nm).ok().map(|b| String::from_utf8_lossy(b).into_owned())
}

/// Value of a boolean spec attribute (C++ `Decoder::readBool`, which accepts
/// `true`/`yes`/`1` and treats everything else as false).
fn decode_bool_attr(v: &str) -> bool {
    matches!(v, "true" | "yes" | "1")
}

/// Build a named copy of an already-registered model (C++
/// `Architecture::createModelAlias`, architecture.cc:1137).  A merged model and
/// an alias-of-an-alias are both refused, exactly as upstream.
fn create_model_alias(alias: &str, parent: &Rc<ProtoModel>) -> KunaResult<ProtoModel> {
    if parent.is_merged() {
        return Err(KunaError::lowlevel(format!(
            "Cannot make alias of merged model: {}",
            parent.get_name()
        )));
    }
    if parent.get_alias_parent().is_some() {
        return Err(KunaError::lowlevel(format!(
            "Cannot make alias of an alias: {}",
            parent.get_name()
        )));
    }
    Ok(crate::fspec::ProtoModel::copy_named(alias, parent))
}

/// Parse a decimal or `0x`-hex integer offset (C++ `<addr offset>` is a hex
/// string for register-space addresses, decimal otherwise).
fn parse_int(s: &str) -> Option<uintb> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x") {
        uintb::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<uintb>().ok()
    }
}

/// (kuna) The convention C bitfields follow on `archid`: MSVC's when the cspec
/// said so or the compiler id is Windows. On 32-bit ARM, the old APCS for an
/// `:apcs` compiler id or an Apple image (`apple`), else AAPCS. On 64-bit ARM,
/// System V for an Apple image or the `AppleSilicon` language (Apple's arm64
/// lays bitfields out as x86-64 does), else AAPCS. Everything else System V.
/// GCC 12 and Clang 14 agree on each (aarch64/arm Linux, arm64-apple-macos,
/// armv7-apple-ios).
fn bitfield_convention(
    archid: &str,
    cspec: crate::dtype::BitfieldConvention,
    apple: bool,
) -> crate::dtype::BitfieldConvention {
    use crate::dtype::BitfieldConvention;
    if cspec == BitfieldConvention::Msvc || crate::kuna_fastfailnoreturn::archid_is_windows(archid) {
        return BitfieldConvention::Msvc;
    }
    if archid.starts_with("ARM:") {
        return if apple || archid.ends_with(":apcs") { BitfieldConvention::Apcs } else { BitfieldConvention::Aapcs };
    }
    if archid.starts_with("AARCH64:") && !apple && !archid.contains(":AppleSilicon:") {
        return BitfieldConvention::Aapcs;
    }
    BitfieldConvention::Sysv
}

// ---------------------------------------------------------------------------
// Warning sink (the CommentDatabase slice the Funcdata warning path needs)
// ---------------------------------------------------------------------------

/// Comment-type bits the warning path keys on (C++ `Comment::comment_type`,
/// `comment.hh:53`).  Only the two warning kinds are reachable from the
/// architecture's warning sink; the full enum lands with the `comment.cc` item.
pub mod comment_type {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;
    /// Auto-generated alert comment at an instruction (C++ `Comment::warning`).
    pub const warning: uint4 = 16;
    /// Auto-generated alert comment in the function header
    /// (C++ `Comment::warningheader`).
    pub const warningheader: uint4 = 32;
}

/// One stored warning comment (the slice of C++ `Comment` the warning sink
/// records: type + function address + instruction address + text).
///
/// STUB(comment.cc): the full `CommentDatabase` (ordered set, de-duplication,
/// encode) is its own item; this is the minimal sink `Funcdata::warning`/
/// `warningHeader` (`funcdata.cc:119`) need, so the architecture can record an
/// analysis warning without the whole comment subsystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchWarning {
    /// `Comment::warning` or `Comment::warningheader`.
    pub tp: uint4,
    /// Entry address of the function the comment belongs to (C++ `fad`).
    pub func_addr: Address,
    /// Instruction address the comment is attached to (C++ `ad`).
    pub addr: Address,
    /// The comment text (already prefixed with "WARNING: " by the caller).
    pub text: String,
}

/// \brief A minimal stand-in for the C++ `CommentDatabase` warning sink.
///
/// STUB(comment.cc): `decompiler/cpp/comment.{cc,hh}` is a separate port item.
/// `Architecture` owns this so the [`Funcdata::warning`](crate::funcdata::Funcdata)
/// path (when it lands) has a place to deposit a warning; `add_comment_no_duplicate`
/// transcribes the *de-duplication contract* of C++
/// `CommentDatabaseInternal::addCommentNoDuplicate` (drop a comment whose
/// (fad,ad,text) triple already exists) while leaving the full ordered-set
/// encode/uniq machinery to the comment item.
#[derive(Debug, Clone, Default)]
pub struct CommentDatabase {
    comments: Vec<ArchWarning>,
    by_function: std::cell::OnceCell<std::collections::HashMap<Address, Vec<usize>>>,
}

impl CommentDatabase {
    /// Construct an empty comment database.
    pub fn new() -> CommentDatabase {
        CommentDatabase::default()
    }

    /// Apply the type-independent duplicate rule once for a whole source-line batch.
    /// Borrow the strings for the index, then move the first occurrences in order.
    pub fn extend_unique(&mut self, batch: Vec<ArchWarning>) {
        if batch.is_empty() {
            return;
        }
        let mut seen = std::collections::HashSet::with_capacity(self.comments.len() + batch.len());
        for c in &self.comments {
            seen.insert((&c.func_addr, &c.addr, c.text.as_str()));
        }
        let keep: Vec<_> = batch.iter().map(|c| seen.insert((&c.func_addr, &c.addr, c.text.as_str()))).collect();
        drop(seen);
        self.by_function.take();
        self.comments.extend(batch.into_iter().zip(keep).filter_map(|(c, keep)| keep.then_some(c)));
    }

    /// Store a comment unless an identical (type-agnostic on the address keys,
    /// text-matching) comment is already present (C++
    /// `CommentDatabaseInternal::addCommentNoDuplicate`, returns `true` if added).
    ///
    /// The C++ de-dup scans comments at the same (fad,ad) for matching text and
    /// drops the duplicate.  This carries exactly that predicate.
    pub fn add_comment_no_duplicate(
        &mut self,
        tp: uint4,
        fad: &Address,
        ad: &Address,
        txt: &str,
    ) -> bool {
        if self.for_function(fad).any(|c| &c.addr == ad && c.text == txt) {
            return false;
        }
        self.add_comment(tp, fad, ad, txt);
        true
    }

    /// Store a comment unconditionally (C++ `CommentDatabase::addComment`, the
    /// console `comment instr` path which — unlike the warning sink — does not
    /// de-duplicate).
    pub fn add_comment(&mut self, tp: uint4, fad: &Address, ad: &Address, txt: &str) {
        if let Some(index) = self.by_function.get_mut() {
            index.entry(fad.clone()).or_default().push(self.comments.len());
        }
        self.comments.push(ArchWarning {
            tp,
            func_addr: fad.clone(),
            addr: ad.clone(),
            text: txt.to_string(),
        });
    }

    /// All recorded warnings, in insertion order (for inspection/tests).
    pub fn comments(&self) -> &[ArchWarning] {
        &self.comments
    }

    pub(crate) fn retain_comments(&mut self, keep: impl FnMut(&ArchWarning) -> bool) {
        let before = self.comments.len();
        self.comments.retain(keep);
        if before != self.comments.len() {
            self.by_function.take();
        }
    }

    /// Keep emission in insertion order, including unconditional duplicates.
    pub(crate) fn for_function(&self, function: &Address) -> impl Iterator<Item = &ArchWarning> {
        let index = self.by_function.get_or_init(|| {
            let mut index = std::collections::HashMap::<Address, Vec<usize>>::new();
            for (i, c) in self.comments.iter().enumerate() {
                index.entry(c.func_addr.clone()).or_default().push(i);
            }
            index
        });
        index.get(function).into_iter().flatten().map(|&i| &self.comments[i])
    }

    /// The comments of `function`.
    pub fn comments_of(&self, function: &Address) -> Vec<ArchWarning> {
        self.for_function(function).cloned().collect()
    }

    /// Make `comments` the comments of `function`.
    pub fn replace_comments_of(&mut self, function: &Address, comments: Vec<ArchWarning>) {
        self.retain_comments(|c| &c.func_addr != function);
        self.by_function.take();
        self.comments.extend(comments);
    }

    /// Clear all stored comments (C++ `CommentDatabase::clear`).
    pub fn clear(&mut self) {
        self.by_function.take();
        self.comments.clear();
    }
}

// ---------------------------------------------------------------------------
// Architecture
// ---------------------------------------------------------------------------

/// (kuna) A name a caller stated for program data ([`Architecture::stated_data_names`]).
pub struct StatedDataName {
    pub name: String,
    /// The scope and the name the symbol there had before, when one is there.
    pub before: Option<(ScopeId, String)>,
}

/// (kuna `formatstring static`) The console's audit of a drive that installed a
/// function's parked format sites: the call points whose override the drive
/// contradicts ([`Architecture::format_site_audit`]).
pub type FormatSiteAudit = fn(&Architecture, &Funcdata, &[crate::kuna_formatstring::ParkedFormatSite]) -> Vec<u64>;

/// (kuna `formatstring full`) The console's format loop over a finished drive:
/// the call-site overrides the drive's own constants give, which the console's
/// decompile step installs before it drives the function again
/// ([`Architecture::format_site_discovery`]).
pub type FormatSiteDiscovery = fn(&Architecture, &Funcdata) -> Vec<(Address, crate::fspec::PrototypePieces)>;

/// \brief Manager for all the major decompiler subsystems (C++ `class
/// Architecture : public AddrSpaceManager`, `architecture.hh:165`).
///
/// In C++ the `Architecture` *is-an* `AddrSpaceManager`; in the Rust port the
/// address-space manager lives inside the owned `Translate` engine (the Sleigh
/// `SleighBase` *is* the manager), so [`Architecture::manage`] forwards to it.
/// The W3 IR boundary ([`Funcdata::glb`](crate::funcdata::Funcdata)) takes a
/// lightweight [`ArchContext`] handle carrying just the address-space slice it
/// reaches (built by [`Architecture::new_funcdata`]); the heavy subsystems live
/// here.
pub struct Architecture {
    /// ID string uniquely describing this architecture (C++ `archid`).
    pub archid: String,

    /// File input explicitly selected ARM/Thumb state; metadata must not repaint TMode.
    pub input_arm_isa_override: bool,

    /// Bounded ARM decode facts retained for inventory-seeded reference queries.
    pub arm_inventory_modes: Vec<(u64, u64, u32)>,

    /// (kuna) By entry, the registers a function is stated to return with as they were
    /// ([`crate::p4_calls::kuna_calleepreserves::is_stated`]).
    pub stated_kept_registers: Rc<std::collections::BTreeMap<Address, Vec<(Address, int4)>>>,
    /// Register ranges preserved at one indirect call, indexed by instruction, not destination.
    pub kept_at_calls: Rc<std::collections::BTreeMap<Address, Vec<(Address, int4)>>>,

    /// Loader register seeds, merged with live user tracking at function creation.
    pub loader_entry_tracks:
        std::collections::BTreeMap<Address, kuna_sleigh::globalcontext::TrackedSet>,

    /// (kuna) Register values stated for a function's entry, which only that function's
    /// own decompile reads ([`crate::kuna_entryregister`]).
    pub stated_entry_registers:
        std::collections::BTreeMap<Address, kuna_sleigh::globalcontext::TrackedSet>,

    /// (kuna) Register values stated for the entry of every function, where
    /// `stated_entry_registers` states none for the same storage.
    pub assumed_entry_registers: kuna_sleigh::globalcontext::TrackedSet,

    /// (kuna) The entries where some of `assumed_entry_registers` do not hold, as a known
    /// caller passes another value. `None` until the callers are read.
    pub refuted_entry_registers: Option<std::collections::BTreeMap<Address, kuna_sleigh::globalcontext::TrackedSet>>,

    /// MIPS ELF t9 register and its entry probe: the seed value where the loader
    /// recognizes PIC setup. Probed only for an entry no seed already covers.
    pub loader_mips_t9: Option<(kuna_num::pcoderaw::VarnodeData, Rc<dyn Fn(&Address) -> Option<u64>>)>,

    /// Loader-proven tail transfers: a call whose callee returns to this
    /// function's caller, decoded as a call followed by a return.
    pub loader_transfer_sites: Rc<std::collections::BTreeSet<Address>>,
    /// MIPS GOT import entries identified by the loader, never ordinary definitions.
    pub loader_mips_imports: Rc<std::collections::BTreeSet<Address>>,
    /// The entries of an ELF image's imports: its PLT stubs, the GOT slots of
    /// its code imports (a `-fno-plt` call through one resolves to the import's
    /// FunctionSymbol at the slot), and an object's undefined functions at their
    /// synthetic addresses.
    pub loader_call_imports: Rc<std::collections::BTreeSet<Address>>,
    /// The [`Self::loader_mips_imports`] whose symbol version binds them to glibc,
    /// with the versioned symbol's name.
    pub loader_glibc_imports: Rc<std::collections::BTreeMap<Address, String>>,
    pub nullable_relocations: Rc<std::collections::BTreeMap<u64, Vec<crate::kuna_nullable_reloc::NullableRelocation>>>,
    pub nullable_literal_values: Rc<std::collections::BTreeSet<u64>>,
    /// Caller-supplied field constants keyed by (register byte address, byte width, mask).
    pub mmio_field_masks: std::collections::BTreeMap<(u64, int4, u64), String>,
    /// The names a caller stated for program data (the `data-name` directive),
    /// by byte offset in the default data space. The printer gives one where it
    /// would spell the address (`dat_<address>`); a symbol there has it too.
    pub stated_data_names: std::collections::BTreeMap<u64, StatedDataName>,
    /// Processor state that an exported program must provide across function
    /// boundaries: lift-only storage and the control registers.
    pub(crate) pipeline_registers: std::collections::BTreeMap<String, Rc<crate::dtype::Datatype>>,

    // --- Configuration data (architecture.hh:170-208) ---------------------
    /// How many levels to let parameter trims recurse (C++ `trim_recurse_max`).
    pub trim_recurse_max: int4,
    /// Maximum number of references to an implied var (C++ `max_implied_ref`).
    pub max_implied_ref: int4,
    /// Max terms duplicated without a new variable (C++ `max_term_duplication`).
    pub max_term_duplication: int4,
    /// Maximum "integer" type size before creating an array type
    /// (C++ `max_basetype_size`).
    pub max_basetype_size: int4,
    /// Minimum size of a function symbol (C++ `min_funcsymbol_size`).
    pub min_funcsymbol_size: int4,
    /// Maximum number of entries in a single JumpTable (C++ `max_jumptable_size`).
    pub max_jumptable_size: uint4,
    /// Aggressively trim inputs that look sign-extended (C++ `aggressive_ext_trim`).
    pub aggressive_ext_trim: bool,
    /// Treat readonly values as constants (C++ `readonlypropagate`).
    pub readonlypropagate: bool,
    /// (kuna `dynrelocs`) `[start, stop]` (inclusive) offsets whose read-only
    /// contents fold even with [`Self::readonlypropagate`] off — the loader's
    /// `PT_GNU_RELRO`-frozen dynamic-relocation slots
    /// (`ObjectLoadImage::dynreloc_const_ranges`). Installed by the ELF bootstrap
    /// right after the read-only ranges it already collects, and carried into
    /// every per-function handle by `build_arch_handle`. Empty on every other
    /// path, so it is inert for the XML datatest oracle.
    pub dynreloc_const: Rc<Vec<(u64, u64)>>,
    /// (kuna `pltlocal`) `(stub, definition)` for each PLT stub the image's own
    /// dynamic relocations bind to a function it defines, ascending by stub
    /// (`ObjectLoadImage::plt_local_targets`). Installed by the ELF bootstrap;
    /// empty on every other path. See [`crate::p4_calls::kuna_pltlocal`].
    pub plt_local: Rc<Vec<(u64, u64)>>,
    /// (kuna `litpoolconst`) `[start, stop]` (inclusive) offsets of the image's
    /// allocated, executable, non-writable, file-backed regions — the program's
    /// own instruction stream, and so the ARM/MIPS/PPC literal pools embedded in
    /// it. A read that lies entirely inside one folds with
    /// [`Self::readonlypropagate`] off; derived
    /// by [`crate::kuna_litpoolconst::code_const_ranges`] and installed by the
    /// object bootstrap beside [`Self::dynreloc_const`]. Empty on every other
    /// path, so it is inert for the XML datatest oracle.
    pub litpool_const: Rc<Vec<(u64, u64)>>,
    /// (kuna) Which entries a call reaches: the image's symbols and the targets
    /// of the direct calls in [`Self::litpool_const`], read on first use by
    /// [`crate::kuna_framealign`] and shared with every function.
    pub kuna_call_entries: Rc<std::cell::OnceCell<crate::kuna_framealign::CallEntries>>,
    /// (kuna) What the image's unwind table states about the stack pointer
    /// inside a function, which the object bootstrap installs on x86 images
    /// with an `.eh_frame`; `None` on every other path.
    pub kuna_stated_stack: Option<crate::kuna_framealign::StatedStack>,
    /// (kuna `poolextents`) Sorted, disjoint `[lo, hi)` word runs of the ARM32
    /// literal pools the analysis tier's Listing proves from trusted
    /// references (`kuna-analysis` `listing/kuna_poolextents.rs`), committed
    /// with the Listing's facts. The `funcboundflow` bound ends an
    /// unconditional call's fall-through at one
    /// ([`crate::kuna_funcboundflow::kuna_pool_pad`]). Empty without the
    /// Listing and on every other target, so it is inert for the XML datatest
    /// oracle.
    pub arm_pool_extents: Rc<Vec<(u64, u64)>>,
    /// (kuna `bejoin callers`) The image's exception-table sections
    /// (`.eh_frame`, `.gcc_except_table*`, `.ARM.exidx*`, `.ARM.extab*`) as
    /// `(name, address, size)`, which the object bootstrap installs beside
    /// [`Self::litpool_const`]; `None` on a path without a section table. The
    /// caller evidence reads the landing pads from them.
    pub eh_sections: Option<Rc<Vec<(String, u64, u64)>>>,
    /// (kuna `bejoin callers`) The `(address, size)` of each function symbol
    /// whose symbol table states a size, sorted by address, which the object
    /// bootstrap installs beside [`Self::eh_sections`]; empty on a path without
    /// a symbol table. The caller evidence ends a function's extent there.
    pub func_sizes: Rc<Vec<(u64, u64)>>,
    /// (kuna `globalref`) Sorted, merged `[start, stop]` (inclusive) byte ranges
    /// of the loaded sections a program's own data objects live in, as the
    /// object loader classifies them (`ObjectLoadImage::data_object_ranges`).
    /// A pointer-typed constant prints as `&dat_<addr>` only inside one. Empty
    /// on every path without a section table, so it is inert for the XML
    /// datatest oracle.
    pub globalref_ranges: Rc<Vec<(u64, u64)>>,
    /// (kuna `globalref views`) Sorted, merged `[start, stop]` ranges of the
    /// executable sections of a Thumb-only image, where firmware keeps its
    /// constant data among the code (`ObjectLoadImage::flash_object_ranges`).
    /// Empty everywhere else.
    pub globalref_flash: Rc<Vec<(u64, u64)>>,
    /// (kuna `ptrfromuse`) The image has a section table, so an empty
    /// [`Self::globalref_ranges`] means it holds no data objects, not that
    /// none are known.
    pub section_table: bool,
    /// (kuna `cstringconst`) The `[start, end)` ranges of the loaded sections
    /// that hold only C string literals (a Mach-O `__cstring` section of type
    /// `S_CSTRING_LITERALS`). Empty without a section table.
    pub cstring_ranges: Rc<Vec<(u64, u64)>>,
    /// (kuna `cstringconst`) Print a pointer-wide constant inside one of
    /// [`Self::cstring_ranges`] as the string literal there, whatever its type.
    pub cstring_const: bool,
    /// Infer pointers from likely-address constants (C++ `infer_pointers`).
    pub infer_pointers: bool,
    /// How many bits of alignment a function ptr has (C++ `funcptr_align`).
    pub funcptr_align: int4,
    /// Options passed to the flow-following engine (C++ `flowoptions`).
    pub flowoptions: uint4,
    /// Maximum instructions processed in one function (C++ `max_instructions`).
    pub max_instructions: uint4,
    /// Aliases blocked by 0=none,1=struct,2=array,3=all (C++ `alias_block_level`).
    pub alias_block_level: int4,
    /// Data-type-splitting toggle bits (C++ `split_datatype_config`).
    pub split_datatype_config: uint4,
    /// Attempt whiledo->for loop conversion (C++ `analyze_for_loops`).
    pub analyze_for_loops: bool,
    /// Ignore NaN ops entirely, nan() always false (C++ `nan_ignore_all`).
    pub nan_ignore_all: bool,
    /// Ignore NaN ops protecting float comparisons (C++ `nan_ignore_compare`).
    pub nan_ignore_compare: bool,
    /// True if loader symbols have been read (C++ `loadersymbols_parsed`).
    pub loadersymbols_parsed: bool,
    /// Ordered list of address spaces in which a constant pointer can be inferred
    /// (C++ `Architecture::inferPtrSpaces`, architecture.hh).  Seeded by the cspec
    /// `<global>` tag (`addToGlobalScope` pushes each global range's space) and
    /// finalized by [`cache_addr_space_properties`](Architecture::cache_addr_space_properties)
    /// (sort/dedup/filter, always include the default code+data spaces, promote the
    /// default data space to position 0).  Shared onto the per-function `glb` so
    /// `ActionConstantPtr::selectInferSpace` (coreaction.cc:1020-1047) can pick the
    /// space a likely-pointer constant addresses.  Held as `Rc<AddrSpace>` (the
    /// shared LOSS-132 space identities).
    pub infer_ptr_spaces: Vec<Rc<AddrSpace>>,

    // --- kuna anchor flags (architecture.hh:179-201, the `(kuna)` members) -
    /// (kuna GH-6990) Keep multi-register return values single, un-joined
    /// (C++ `return_single`).
    pub return_single: bool,
    /// (kuna GH-9230) Recover constant-fill store/copy runs as `builtin_memset`
    /// (C++ `memset_recover`).
    pub memset_recover: bool,
    /// (kuna `rodatastring`) Recover a read-only string block copy as
    /// `builtin_strncpy`.
    pub rodata_string: bool,
    /// (kuna `heaprodatastring`) Recover a heap-destination read-only block
    /// copy (wide/overlapping STOREs) as `builtin_strncpy`.
    pub heap_rodata_string: bool,
    /// (kuna `ptrdepthcap`) Cap the pointer nesting `ActionInferTypes` will adopt.
    ///
    /// A small-string-optimized C++ object writes the unsatisfiable equation
    /// `T == ptr(T)` into the type lattice (`p = &obj` on one MULTIEQUAL edge,
    /// `p = obj.ptr` -- a LOAD from the same address -- on the other), so the
    /// propagation adds one pointer level per pass until the seven-pass ceiling
    /// and declares the object `unsigned long long *****`.  When set, every
    /// candidate type is put through `kuna_ptrdepth::cap_pointer_depth`, which is
    /// upstream `TypeFactory::getTypePointerNoDepth`'s rule (`type.cc:1509`)
    /// applied at the propagation funnel rather than only at LOAD/STORE.
    pub ptrdepthcap: bool,
    /// (kuna `ptrptr`) Type the address a pointer is loaded from or stored
    /// through as `T **` when the address family reads as an array of
    /// pointers.  See [`kuna_ptrptr`](crate::p5_types::kuna_ptrptr).
    pub ptr_ptr: bool,
    /// (kuna `framepointee`) Keep a frame object's element type off a pointer
    /// a compare relates to other storage, and off an address moved below the
    /// object. See [`kuna_framepointee`](crate::p5_types::kuna_framepointee).
    pub frame_pointee: bool,
    /// (kuna `calltargettype`) Give an indirect call's target the
    /// function-pointer type the call states (`kuna_calltargettype`).
    pub call_target_type: bool,
    /// (kuna `floatglobals`) Let a float vote accept a global the program only
    /// moves through float registers (`kuna_floatglobals`).
    pub float_globals: bool,
    /// (kuna `floatglobals`) What the whole-program scan reads; `None` on every
    /// path without a loaded image.
    pub kuna_float_scan: Option<Rc<crate::kuna_floatglobals::FloatScan>>,
    /// Single-function bodies (FDEs, or Go `pclntab` extents) whose interiors the
    /// loader suppressed as separate entries.
    pub kuna_function_bodies: Vec<(u64, u64)>,
    /// PPC32 ELF symbol bounds that supply no entry-suppression evidence.
    pub kuna_ppc32_pc_bodies: Vec<(u64, u64)>,
    /// Anonymous interior targets with one observed caller, as (target, site).
    pub kuna_ppc32_pc_calls: Vec<(u64, u64)>,
    /// Function entries a caller seeded without a context before the analysis
    /// commit, which the commit's discovery walk starts from beside its own roots.
    pub kuna_seeded_entries: Vec<u64>,
    /// (kuna `floatglobals`) The scan's answer, once a function asked for it.
    pub kuna_float_globals: Option<Rc<crate::kuna_floatglobals::FloatGlobals>>,
    /// (kuna `floatglobals`) A multi-function run scans images of any size.
    pub kuna_float_scan_batch: bool,
    /// The callee-first driver settles return values from its decompiled callers.
    pub kuna_settle_caller_reads: bool,
    /// (kuna `callerreads`) Every direct call the Listing walked, as `(callee
    /// entry, address the call returns to)`, sorted. Empty without the Listing.
    pub kuna_call_returns: Vec<(u64, u64)>,
    /// Decoded raw Thumb calls and their uniquely owned caller instructions.
    pub kuna_raw_thumb_call_returns: crate::kuna_callerreads::RawThumbCallReturns,
    /// Flat PPC32 image bounds and explicit entries for the shared-loop check.
    pub raw_ppc32: Option<crate::kuna_funcboundflow::RawPpc32>,
    /// (kuna `boolbyte`) Offer `bool` as a `getLocalType` candidate for a byte
    /// whose every read is a truth test.  Implementation:
    /// [`kuna_boolbyte`](crate::p5_types::kuna_boolbyte).
    pub bool_byte: bool,
    /// (kuna `armconstshift`) Convert a signed shiftee to unsigned before a
    /// fixed ARM LSL (`on`), or also every architecture's fixed 64-bit left
    /// shift (`all`), so the emitted C shift is defined.
    pub arm_constant_shift: crate::p9_emit::kuna_armconstantshift::ConstShiftMode,
    /// (kuna `armshiftguard`) Which register-controlled ARM LSLs print the
    /// `n < 32u ? x << n : 0` range guard.
    pub arm_shift_guard: crate::p9_emit::kuna_armshiftguard::ShiftGuardMode,
    /// (kuna `rangetest`) Where a merged unsigned range test prints as its two
    /// comparisons.
    pub range_test: crate::p9_emit::kuna_rangetest::RangeTestMode,
    /// (kuna `wrapadd`) Print a four-byte addition that a wider sign extension
    /// observes through unsigned C, so it wraps as the machine word does.
    pub wrap_add: bool,
    /// Select TASKING C for Carmel, not an assumption about the input's ECFG.
    pub tasking_c: bool,
    /// Keep the original arithmetic mode live across TASKING C entry points.
    pub carmel_dynamic_ecfg: bool,
    pub rust_array_zero: bool,
    /// (kuna `charbyte`) Keep `char` for a byte loaded through a `char *` when
    /// the only unsigned vote on it is a zero-extension.  Implementation:
    /// [`kuna_charbyte`](crate::p5_types::kuna_charbyte).
    pub char_byte: bool,
    /// (kuna `castarith`) Print a pointer plus a whole number of `T`s, used as a
    /// `T *`, as pointer arithmetic on `(T *)p` instead of an integer round
    /// trip.  Implementation: [`kuna_castarith`](crate::p9_emit::kuna_castarith).
    pub cast_arith: bool,
    /// (kuna `castindex`) Print a pointer plus a variable index of whole `T`s as
    /// a subscript on `(T *)p`, and the difference of two `char`-width pointers
    /// as `p - q`, instead of an integer round trip.  Implementation:
    /// [`kuna_castarith`](crate::p9_emit::kuna_castarith).
    pub cast_index: bool,

    /// (kuna `charptr`) Commit a pointer-width parameter or stack local the
    /// program only ever uses on characters to `char *`; option
    /// `charptr on|off`.  The rule lives in
    /// [`kuna_charptr`](crate::p5_types::kuna_charptr).
    pub char_ptr: bool,
    /// (kuna `elemptr`) Declare a pointer-width value used only as an array of
    /// one element type as a pointer to that element; option `elemptr on|off`.
    /// The rule lives in [`kuna_elemptr`](crate::p5_types::kuna_elemptr).
    pub elem_ptr: bool,
    /// (kuna `ptrfromuse`) Type a function input whose only memory role is to be
    /// a LOAD/STORE base as a pointer, and what that pointer points at.  See
    /// [`kuna_ptrfromuse`](crate::p5_types::kuna_ptrfromuse).
    pub ptr_from_use: crate::p5_types::kuna_ptrfromuse::PtrFromUseMode,
    /// (kuna `protoorder`) Callee-first whole-binary order and what it states
    /// (`types` or `lock`); read by the `kuna-cli` driver.
    pub protoorder: crate::kuna_protoorder::ProtoOrderMode,
    /// (kuna `callbacktype`) Does a callback take the prototype of the slot it
    /// is passed to?
    pub callbacktype: crate::kuna_callbacktype::CallbackTypeMode,
    /// (kuna `calleevote`) What the complete caller set of a function decides about it.
    pub calleevote: crate::kuna_calleevote::CalleeVoteMode,
    /// (kuna `callerptr`) Does a pointer-width integer parameter every caller
    /// passes some pointer or a null take a pointer?
    pub caller_ptr: bool,
    /// (kuna `vcallthis`) Does an indirect call through the table of the object
    /// in the first argument register pass that object?
    pub vcall_this: bool,
    /// (kuna `calleereginputs`) Does an x86-32 call take `__thiscall` or
    /// `__fastcall` from the registers its callee reads?
    pub callee_reginputs: bool,
    /// (kuna `calleereginputs auto`, the default) Take `usercall` on a
    /// whole-binary run of an image [`Self::image_rich_header`] marks, `on`
    /// elsewhere; see [`crate::p4_calls::kuna_calleereginputs::resolve_auto`].
    pub callee_reginputs_auto: bool,
    /// (kuna `calleereginputs custom`) Also recover a callee-saved register
    /// (EBX, ESI, EDI) as a custom argument where the callee reads it and
    /// every direct call site in the image sets it; see
    /// [`crate::p4_calls::kuna_calleereginputs`].
    pub callee_reginputs_custom: bool,
    /// (kuna `calleereginputs usercall`) Also recover EAX, ECX and EDX as custom
    /// arguments by the same two-sided rule; see
    /// [`crate::p4_calls::kuna_calleereginputs`].
    pub callee_reginputs_usercall: bool,
    /// (kuna `returnbranch`) Flow a RETURN with a proven constant target as an
    /// indirect branch; see [`crate::context::ArchContext::return_branch`].
    pub return_branch: bool,
    /// (kuna GH-8817) Reclassify V850 `jmp [reg]` CALLIND to BRANCHIND
    /// (C++ `v850_indirect_branch`).
    pub v850_indirect_branch: bool,
    /// (kuna `int3pad`) How a decoded `int3` is handled.  x86 SLEIGH lifts it to
    /// `intloc = swi(3); call [intloc]`, which the printer renders as an ordinary
    /// indirect call; `warn` (the default) buffers the `// int3-pad` warning that
    /// names the pad, and `halt` additionally ends the flow at it.  See
    /// [`kuna_int3pad`](crate::kuna_int3pad).
    pub int3_pad: crate::kuna_int3pad::Int3PadMode,
    /// (kuna `x64syscall`) What register effects the x86-64 `SYSCALL` user-op
    /// carries.  `off` (the default) is the vendored SLEIGH model, a
    /// zero-input/zero-output CALLOTHER; `on` reads `RAX` plus every argument
    /// register the block provably sets up and writes `RAX`; `abi` reads all six
    /// argument registers unconditionally.  See
    /// [`kuna_x64syscall`](crate::kuna_x64syscall).
    pub x64_syscall: crate::kuna_x64syscall::X64SyscallMode,
    /// (kuna) The compiled `<segmentop>` definitions by address-space index
    /// (C++ `userops.segmentop`), built at the end of boot.  See
    /// [`kuna_segmentize`](crate::kuna_segmentize).
    segment_defs: Vec<Option<Rc<crate::kuna_segmentize::SegmentDef>>>,
    /// (kuna `fpuemu`) `option fpuemu` mode (`FpuEmuMode` as u8): decode the
    /// 8087 emulator's `INT 34h`-`3Dh` as x87 instructions.  Default auto.
    /// See [`kuna_fpuemu`](crate::kuna_fpuemu).
    pub fpu_emu: u8,
    /// (kuna `fpuemu`) The loader found 8087-emulator code in the image, which
    /// `auto` decodes by.
    pub fpu_emu_evidence: bool,
    /// (kuna `mzdgroup`) `option mzdgroup`: state the data segment an MS-DOS
    /// executable's startup code loads into DS as DS's value at every function
    /// entry.  Default on.  See [`kuna_mzdgroup`](crate::kuna_mzdgroup).
    pub mz_dgroup_on: bool,
    /// (kuna `mzdgroup`) The data segment the MS-DOS loader read off the startup
    /// code, when it could.
    pub mz_dgroup: Option<crate::kuna_mzdgroup::MzDataSegment>,
    /// (kuna `syscallregs`) When the ARM/AArch64/RISC-V/MIPS/PowerPC system-call
    /// user-op writes its result register and reads the registers the function
    /// sets up for it: `off`, `auto` (the default: only on an image the loader
    /// identified as an operating system's user-space program) or `on`.  See
    /// [`kuna_syscallregs`](crate::kuna_syscallregs).
    pub syscall_regs: crate::kuna_syscallregs::SyscallRegsMode,
    /// (kuna `pebnames`) When the Windows thread-environment segment base (`GS`
    /// on x86-64, `FS` on x86) is typed `TEB *`: `off`, `auto` (the default: only
    /// on an image the loader proved is a Windows user-mode PE) or `on` (any image
    /// with a Windows compiler spec).  See [`kuna_pebnames`](crate::kuna_pebnames).
    pub peb_names: crate::kuna_pebnames::PebNamesMode,
    /// (kuna `structsynth`) Over which bases a structure may be synthesized from
    /// constant-offset dereferences: `off` (the default) or `param` (function
    /// parameters).  See [`kuna_structsynth`](crate::kuna_structsynth).
    pub struct_synth: crate::kuna_structsynth::StructSynthMode,
    /// (kuna `structsynth`) A `--jobs` worker's ledger hook: records every lookup,
    /// or answers each from the parent's replay. `None` outside a worker.
    pub struct_synth_shard: Option<crate::kuna_structsynth::shard::ShardHandle>,
    /// (kuna `structmerge`) Does a synthesized record take in the claims of a
    /// sibling reader of the same record?  See
    /// [`kuna_structmerge`](crate::kuna_structmerge).
    pub struct_merge: crate::kuna_structmerge::StructMergeMode,
    /// (kuna `structheadless`) May a closed function's parameter be a record read
    /// only past its start?  See [`kuna_structheadless`](crate::kuna_structheadless).
    pub struct_headless: crate::kuna_structheadless::StructHeadlessMode,
    /// (kuna `fieldtype`) Is a synthesized field some access holds as a pointer
    /// declared as that pointer?  See [`kuna_fieldtype`](crate::kuna_fieldtype).
    pub field_type: bool,
    /// (kuna) Did the loader identify the image as a Windows GUI/console PE?  A
    /// FACT, not an option: written once at `load file` and the thing `option
    /// pebnames auto` tests.  The XML `<binaryimage>` bootstrap never sets it.
    pub image_windows_user: bool,
    /// (kuna `wintypes`) Did the load build types from the Windows API table?
    /// A fact: the rules that hold a tabled record to its uses ask it.
    pub image_sdk_types: bool,
    /// (kuna) Does the image carry the `Rich` header only Microsoft's linker
    /// writes?  A fact written at `load file`, like `image_windows_user`, and
    /// the thing `option calleereginputs auto` tests.  The XML `<binaryimage>`
    /// and `--raw-image` bootstraps never set it.
    pub image_rich_header: bool,
    /// (kuna `wintypes constants`) Where the printer reads the SDK's names for
    /// the values of a declared import's slots: set by the load that declared
    /// one ([`crate::kuna_winconstants`]).
    pub sdk_constants: Option<crate::kuna_winconstants::Lookup>,
    /// (kuna `wintypes`) Where a decompile reads the table's declaration of
    /// the API a `GetProcAddress` names, and which libraries export it: set
    /// with [`Self::sdk_constants`] ([`crate::kuna_procaddress`]).
    pub sdk_prototype: Option<(crate::kuna_procaddress::Prototype, crate::kuna_procaddress::Exports)>,
    /// (kuna `wintypes constants`) Print those names; `option wintypes sdk`
    /// keeps the numbers.
    pub wintypes_constants: bool,
    /// (kuna) Did the loader identify the image as a program for an operating
    /// system's user space (an ELF with a program interpreter, a dynamic section
    /// naming a shared object, an ABI-tag note, or a Linux/BSD `EI_OSABI`)?  A
    /// FACT, not an option: written once at `load file` and the thing `option
    /// syscallregs auto` tests.  The XML `<binaryimage>` bootstrap never sets it.
    pub image_os_userland: bool,
    /// Register ABI selected by the NSO loader, independent of the ELF userland probe.
    pub horizon_svc: Option<crate::kuna_syscallregs::HorizonLookup>,
    /// (kuna) Did the loader identify the image as an ELF built for Linux (an
    /// `EI_OSABI` of System V or GNU with no other system's ABI-tag note)?  A
    /// FACT, not an option: written once at `load file` and the thing `option
    /// linuxsyscall auto` tests.  The XML `<binaryimage>` bootstrap never sets it.
    pub image_linux_elf: bool,
    /// (kuna) Is the image an Apple container (Mach-O, fat Mach-O or a dyld
    /// shared cache)?  A FACT, not an option: written once at `load file` and
    /// the target gate of `option chkstkdarwin`.  The XML `<binaryimage>`
    /// bootstrap never sets it.
    pub image_apple: bool,
    /// (kuna) Is the image an Android ELF (the NDK's `.note.android.ident`
    /// note or an Android linker as its interpreter)?  A FACT, written once at
    /// `load file`: the format-string resolver types no `long double` vararg
    /// there. The XML `<binaryimage>` bootstrap never sets it.
    pub image_android: bool,
    /// The image uses x86 ELF load-relative addresses.
    pub x86_dynamic_elf: bool,
    /// (kuna `chkstkdarwin`) Remove the calls to the Darwin stack probe
    /// `___chkstk_darwin` from a Darwin AArch64 image before SSA
    /// (`p2_lift/kuna_chkstkdarwin.rs`), so the argument registers it preserves
    /// keep their values across it. Default on.
    pub chkstk_darwin: bool,
    /// (kuna `typevote`) A variable left `undefinedN` takes the type the ops
    /// on it vote for (`p5_types/kuna_typevote.rs`). Default on.
    pub type_vote: bool,
    /// (kuna `tailmerge`) Merge the copies of a tail call to one callee into one
    /// block before SSA (`p8_structure/kuna_tailmerge.rs`).
    pub tail_merge: bool,
    /// (kuna `tailmerge on`) Keep apart the copies of a tail call whose paths
    /// pass different arguments; `all` leaves this off.
    pub tail_merge_split: bool,
    /// (kuna `gotonext`) Leave out a `goto` whose target is the block that runs
    /// next anyway, print one to the block after the enclosing loop or switch as
    /// `break;`, and keep switch fall-thru chains in case order
    /// (`p8_structure/kuna_gotonext.rs`). Default on.
    pub goto_next: bool,
    /// (kuna tee-O2 tail-jumps) Recover a direct `jmp` to another function's
    /// entry (e.g. `jmp setlocale@plt`) as a tail call (CALL + RETURN) instead of
    /// flowing into the callee (`option tailcalljump on|direct`).
    pub tail_call_jumps: bool,
    /// (kuna `tailcalljump on`) Also recover a computed jump whose only
    /// destination is another function's entry (a veneer) as a tail call, when
    /// the destination lies outside a declared extent or the callee's stated
    /// prototype loses nothing.  Off under `option tailcalljump direct|off`.
    pub tail_call_tables: bool,
    /// (kuna `tailcallframe`) Recover a direct `jmp` whose target is NOT a known
    /// function as a tail call when the instructions immediately before it tear
    /// down exactly the frame the entry block built — the callback-only callee no
    /// discovery oracle reaches (`option tailcallframe`).  See
    /// [`crate::p2_lift::kuna_tailcallframe`].
    pub tail_call_frame: bool,
    /// (kuna `cleanupcode`) Delete the Rust drop/deallocate call sites (the
    /// `core::ptr::drop_in_place` / `Drop::drop` / `RawVecInner::deallocate` /
    /// `__rust_dealloc` family) from the pre-SSA op graph, so the drop glue and
    /// the argument setup that only feeds it never reach the output
    /// (`option cleanupcode`).  Structurally inert on a C binary — no C ELF
    /// resolves a call to one of those names.  See
    /// [`crate::p2_lift::kuna_cleanupcode`].
    pub remove_cleanup_code: bool,
    /// (kuna `varargsave`) Fold the x86-64 System V variadic register-save
    /// prologue (`option varargsave`). See [`crate::kuna_varargsave`].
    pub vararg_save: bool,
    /// (kuna `linuxsyscall`) Rewrite a 32-bit Linux `int 0x80` from the indirect
    /// call through the `swi` userop that x86 SLEIGH lowers it to into a named
    /// call on the syscall the constant in `EAX` selects, with the ABI argument
    /// registers as its arguments (`option linuxsyscall off|auto|on`).  x86 only;
    /// `auto` also requires the loaded image to be a Linux ELF
    /// ([`image_linux_elf`](Self::image_linux_elf)), and every mode declines a
    /// number that is not a locally-resolvable constant with a vetted table
    /// entry.  See [`crate::p2_lift::kuna_linuxsyscall`].
    pub linux_syscall: crate::kuna_linuxsyscall::LinuxSyscallMode,
    /// (kuna `msvcstrappend`) Collapse each inlined MSVC x64 `std::string`
    /// `push_back` / literal `append` capacity diamond into one call on a locked
    /// `std::string::push_back` / `std::string::append` prototype (`option
    /// msvcstrappend`).  See [`crate::p2_lift::kuna_msvcstrappend`].
    pub msvc_str_append: bool,
    /// (kuna `switchselector`) Refuse to install a recovered lowered-switch
    /// cascade whose synthesized BRANCHIND cannot be given the switch value as
    /// its selector, so the compiler's `if`/`else if` chain over the real
    /// variable survives instead of a `switch` over something else
    /// (`option switchselector`).  See
    /// [`crate::p2_lift::kuna_loweredswitch::install_selector_is_sound`].
    pub switch_selector_guard: bool,
    /// (kuna) `loweredswitch linear|all`: a linear chain of equality tests with
    /// no binary-search split re-rolls into a switch too.
    pub lowered_switch_linear: bool,
    /// (kuna) `loweredswitch tree|all`: a binary-search compare tree re-rolls
    /// from 2 to 64 cases instead of 3 to 16.
    pub lowered_switch_tree: bool,
    /// (kuna) `loweredswitch auto`: in an unoptimized function the way the
    /// compare tests were compiled decides whether a cascade re-rolls.
    pub lowered_switch_compiled: bool,
    /// (kuna `funcboundflow`) Bound fall-through at a known function entry: when a
    /// fall-through reaches the entry of another known function (the callee just
    /// executed being an unnamed static no-return the analysis could not prove
    /// no-return), truncate flow with a no-return halt instead of decoding the
    /// next function's body into the current one (`option funcboundflow`).
    pub funcbound_flow: bool,
    /// Mapped ELF x86 flow recovery: load-time container/target eligibility;
    /// XML, raw, and remote images abstain.
    pub mapped_flow_boundary_image: bool,
    /// Android ELF with the NDK JNI type declarations installed.
    pub android_jni: bool,
    pub android_calls: Rc<crate::kuna_androidcalls::AndroidCalls>,
    /// (kuna `overlapbranch`) Truncate a conditional branch's fall-through when the
    /// branch's own target lies strictly inside that fall-through instruction's
    /// encoding — the anti-disassembly junk-lead-byte idiom, where the fall-through
    /// decode swallows the real instruction boundary and desynchronises the stream
    /// (`option overlapbranch`).
    pub overlap_branch: bool,
    /// (kuna GH-6882) Let a SPARC struct-return post-call `unimp` fall through
    /// (C++ `sparc_struct_return`).
    pub sparc_struct_return: bool,
    /// Keep mapped global array bases separate from negative element offsets
    /// (option `globalarrayanchor`).
    pub global_array_anchor: bool,
    /// Fold comparisons proven constant for every input (option `opaquepredicate`).
    pub opaque_predicate: crate::kuna_opaquepredicate::OpaquePredicateMode,
    /// (kuna) Refuse to split a shared RETURN block that stores to GLOBALS, so
    /// a 72-store epilogue is not cloned into each predecessor (option
    /// `retsplitglobal`).  See [`crate::p8_structure::kuna_retsplitglobal`].
    pub ret_split_global: bool,
    /// (kuna) The most ops `ActionReturnSplit` may clone out of one return block,
    /// `None` for no limit (option `retsplitlimit`).  See
    /// [`crate::p8_structure::kuna_retsplitlimit`].
    pub ret_split_limit: Option<u64>,
    /// Opt-in stack-address evidence for call input trials.
    pub stack_addr_arg_trial: bool,
    /// (kuna) `option calleefilledarg`: an unfilled argument register an
    /// Objective-C selector stub loads itself ends no argument list.  See
    /// [`crate::p4_calls::kuna_calleefilledarg`].
    pub callee_filled_arg: bool,
    /// (kuna) `option copiedconst`: a constant an undeclared import takes in two
    /// argument registers is an argument in the later one.  See
    /// [`crate::p4_calls::kuna_copiedconst`].
    pub copied_const: bool,
    /// (kuna) `option importtestedarg`: a register an undeclared import takes
    /// that the caller also tests is an argument.  See
    /// [`crate::p4_calls::kuna_importtestedarg`].
    pub import_tested_arg: bool,
    /// (kuna) `option bejoin`: when a two-register value joins with its high
    /// word in the first register where the ABI puts it there.  Read by
    /// [`crate::p4_calls::kuna_bejoin`] through the `ArchContext` handle.
    pub be_join: crate::kuna_bejoin::BeJoinMode,
    /// (kuna) `option bejoinpass`: how a big-endian pair a call hands back to
    /// the RETURN joins. Read by [`crate::p4_calls::kuna_bejoinpass`].
    pub be_join_pass: crate::kuna_bejoinpass::BeJoinPassMode,
    /// (kuna `slotbarrier`) Where an escaped stack slot is guarded besides at
    /// calls; see [`crate::p3_dataflow::kuna_slotbarrier`].
    pub slot_barrier: crate::p3_dataflow::kuna_slotbarrier::SlotBarrierMode,
    /// (kuna `octeoneffects`) Which Octeon atomic, reservation and ordering user
    /// operations guard memory; see [`crate::kuna_octeoneffects`].
    pub octeon_effects: crate::kuna_octeoneffects::OcteonEffectsMode,
    /// (kuna `octeoneffects`) The inject ids of the upstream-lifting fixups this
    /// architecture registered for its Octeon reservation and ordering
    /// operations; `decompile_drive::is_injected_userop` applies them only under
    /// `option octeoneffects off`.
    pub octeon_upstream_inject: Vec<int4>,
    /// Retain register-pair returns established by complete declared caller evidence.
    pub call_wide: bool,
    /// (kuna) The halves of the image's MIPS unaligned load/store pairs, once
    /// scanned ([`crate::kuna_mipsunaligned`]).
    pub kuna_mips_pairs: Option<Rc<Vec<u64>>>,
    /// (kuna) Whether those halves carry the pair flag.
    pub kuna_mips_pairs_painted: bool,
    /// (kuna) `option rustabi`: how hard to try to keep a rustc two-register
    /// (`ScalarPair`) return intact -- 0 off, 1 auto (only on a detected rustc
    /// image), 2 always.  Read by [`crate::kuna_rustabi`] through the
    /// `ArchContext` handle.
    pub rust_abi: u8,
    /// (kuna) The loader's source-language verdict for the image being
    /// decompiled.  A FACT, not an option: written once at `load file` from
    /// `kuna_analysis::sourcelang` (the `KUNA_SOURCELANG` override already
    /// applied), and the thing `option rustabi auto` tests and
    /// `option reloadarg` stands down on.  The XML `<binaryimage>` bootstrap
    /// never runs the analyzer tier, so it stays `Unknown` there.
    pub source_lang_detected: crate::kuna_sourcelang::SourceLang,
    /// Executable `runtime.chanrecv2` entry confirmed by the Go function table.
    pub go_chanrecv2: Option<u64>,
    /// Function entry to its single DWARF-verified status receive call site.
    pub go_chanrecv_status_sites: std::collections::BTreeMap<u64, u64>,
    /// Unambiguous stable rustc version from ELF compiler metadata.
    pub rustc_stable_version: Option<(u16, u16, u16)>,
    pub rustc_pieces_layout: bool,
    pub rust_fmt_pieces_relro: Option<(u64, u64)>,
    /// Primitive Display callback types from full Rust object-symbol identities.
    pub rust_display_formatters: std::collections::BTreeMap<u64, &'static str>,
    /// Integer callback types and traits from full Rust object-symbol identities.
    pub rust_integer_formatters: std::collections::BTreeMap<u64, crate::kuna_rustfmtflags::Formatter>,
    pub rust_str_display_formatters: std::collections::BTreeSet<u64>,
    pub rust_string_writer_methods: std::collections::BTreeMap<u64, crate::kuna_rustfmtwrite::WriterMethod>,
    pub rust_fmt_write_relro: Option<(u64, u64)>,
    pub rust_io_writer_profiles: std::collections::BTreeMap<u64, crate::kuna_rustfmtio::WriterProfile>,
    pub rust_fmt_constructors: std::collections::BTreeMap<u64, crate::kuna_rustfmtio::ImageSpan>,
    /// (kuna) The per-run `option sourcelang` override (`None` = auto).  Kept
    /// apart from the fact so `option sourcelang auto` restores the detected
    /// verdict and the catalog `current` reports the option, not the image.
    pub source_lang_forced: Option<crate::kuna_sourcelang::SourceLang>,
    /// (kuna) `option fatstr` mode (`FatStrMode` as u8): rewrite a read-only
    /// `(ptr, len)` constant call-argument pair into a bounded string literal.
    /// Default auto (act when `source_lang` is Rust or Go).
    pub fat_str: u8,
    /// (kuna) `option gomorestack` mode (`GoMorestackMode` as u8): fold the Go
    /// stack-growth entry guard.  Default auto (fold when `source_lang` is Go).
    pub go_morestack: u8,
    pub rust_probestack: crate::kuna_rustprobestack::RustProbestackMode,
    /// (kuna) `option gobool` mode (`GoBoolMode` as u8): narrow a Go boolean
    /// return's stale-high concatenation.  Default auto.
    pub go_bool: u8,
    /// (kuna) `option gowritebarrier` mode (`GoWriteBarrierMode` as u8): fold
    /// the Go GC write-barrier diamond.  Default auto (fold when `source_lang`
    /// is Go).
    pub go_write_barrier: u8,
    /// (kuna) `option gonewtype`: type a `runtime.newobject` result from its
    /// descriptor argument through the per-call-site output type lock.
    /// Default on (structurally inert off Go images).
    pub go_new_type: bool,
    /// (kuna) `option ptrauthtrap`: cut the branch into each arm64e
    /// pointer-auth failure trap whose guard is the return-address bit test.
    /// Default on.
    pub ptrauth_trap: bool,
    /// (kuna GH-9191) Bound a modulo/and-mask LOAD-table jumptable index
    /// (C++ `switch_modulo_bound`).
    pub switch_modulo_bound: bool,
    /// (kuna) `option switchextent`: end a jump table no range check bounds
    /// at the next jump table its function dispatches through
    /// (`p2_lift/kuna_switchextent.rs`, and the Listing's AArch64 table read).
    pub switch_extent: bool,
    /// (kuna) When a `BRANCHIND` whose destination is a select over constant
    /// addresses is recovered (`p2_lift/kuna_constselectjump.rs`).
    pub const_select_jump: crate::kuna_constselectjump::ConstSelectMode,
    /// (kuna, angr `test_decompiling_missing_function_call`) Bound a LOAD-table
    /// jumptable index by an out-of-band CBRANCH range guard the basic model's
    /// guard analysis could not turn into a bound (C++ `switch_guard_bound`).
    pub switch_guard_bound: bool,
    /// Match complete high-byte slices to equivalent logical shifts.
    pub highslice_guard: bool,
    /// (kuna, angr `test_switch_case_shared_case_nodes_b2sum_digest`) Recover a
    /// GCC PIC relative-offset jump table whose base register is a loop-carried
    /// MULTIEQUAL (the `lea .rodata` table base is set before a getopt-style loop
    /// while the `BRANCHIND` is inside it).  The path-meld collapses to the final
    /// `base+offset` add, so the CBRANCH range guard on the load index never
    /// bounds it; this rebuilds the meld as a clean single path down to the
    /// guarded index so the table resolves (C++ `switch_shared_case`).
    pub switch_shared_case: bool,
    /// (kuna, angr `test_decompiling_abnormal_switch_case_case3`) Recover an
    /// image-base-relative jump table whose bound guard is "unrolled" /
    /// duplicated across MULTIPLE predecessors of the dispatch block (the
    /// `BRANCHIND` parent has `sizeIn() > 1`, each incoming block ending in its
    /// own copy of the bound CBRANCH, the per-path switch indices meeting in a
    /// MULTIEQUAL).  Ports the upstream multi-predecessor unrolled-guard
    /// machinery (`JumpBasic::checkCommonCbranch` + `BlockBasic::findMultiequal`
    /// + `BlockBasic::liftVerifyUnroll`) into `JumpBasic::checkUnrolledGuard`,
    /// lifting the common guard onto the MULTIEQUAL output so the table bounds
    /// (C++ `switch_multi_pred`).
    pub switch_multi_pred: bool,
    /// (kuna, angr `test_decompiling_optimized_memcpy`) Recover the interleaved
    /// jump tables of an MSVC optimized memcpy/memmove (Duff's device).  When a
    /// function holds several jump tables whose case bodies are reachable only as
    /// one another's case targets, kuna recovers them one at a time, each in its
    /// own fresh partial-flow clone; a later table's clone re-clones an
    /// already-recovered sibling table into its jumpvec, and that partial's
    /// `collect_edges` then calls `target()` on a sibling case body that was
    /// never decoded into this partial's `visited` (it is only decoded into the
    /// PARENT flow after the recovery pass returns), throwing
    /// "Could not find op at target address" and degrading the dispatch to a
    /// computed call.  Upstream avoids this by building one shared partial and
    /// running `collectEdges` once while the sibling tables are still empty; this
    /// gate makes the partial-clone `collect_edges` SKIP an unresolvable
    /// recovered-table case-target edge (the same "assume no branches out" shape
    /// the `findJumpTable==0` partial path already uses) instead of throwing
    /// (C++ `unrolled_guard`).
    pub unrolled_guard: bool,
    /// (kuna) Run the jump-table partial sub-decompilation ONCE per
    /// `FlowInfo::recoverJumpTables` batch and share it across every table in
    /// that batch, as the C++ does (`Funcdata::stageJumpTable` guards the clone
    /// and the reduced pipeline behind `if (!partial.isJumptableRecoveryOn())`);
    /// off re-clones and re-analyses the function once per table, which is what
    /// `option unrolledguard` needs to see an already-recovered sibling table
    /// (C++ has no equivalent flag — this is the upstream shape vs kuna's).
    pub jumptable_share_partial: bool,
    /// (kuna `deadcascade`) After this many passes of one run of a rule pool
    /// (`None` = never), dead-op removal also removes the dead chain of joins
    /// and guards behind the removed op (`p3_dataflow/kuna_deadcascade.rs`).
    pub dead_cascade: Option<u32>,
    /// (kuna `rulecache`) A long rule-pool run does not repeat a subvariable
    /// trace that declined until something it read changes
    /// (`p3_dataflow/kuna_rulecache.rs`).
    pub rulecache: bool,
    /// (kuna GH-8500) Hold a store-through-a-stack-pointer-alias across the
    /// deadcode race (C++ `stack_alias_deadstore`).
    pub stack_alias_deadstore: bool,
    /// Operation-specific typed views over shared physical frame storage.
    pub stack_views: bool,
    /// Materialize dynamic stack allocations across control flow.
    pub stack_alloc: bool,
    /// (kuna `libcnames`) Name locals from the library calls they meet.
    /// See [`crate::kuna_libcnames`].
    pub libc_names: bool,
    /// (kuna GH-8724) Re-express a strided-induction offset as counter*stride
    /// (C++ `recover_array_stride`).
    pub recover_array_stride: bool,
    /// (kuna) Reconstruct a compiler-lowered comparison cascade into a switch
    /// (C++ `recover_lowered_switch`).
    pub recover_lowered_switch: bool,
    /// (kuna deobf) Which deobfuscation techniques run (option `deobfuscate`).
    pub deobfuscate: crate::kuna_deobf::Selection,
    /// (kuna mba) When mixed boolean-arithmetic is simplified (option `mba`).
    pub mba: crate::kuna_mba::MbaMode,
    pub(crate) kuna_mba_withdrawn: bool,
    /// (kuna deobf) Recovered bodies by entry offset (restarts re-flow); an
    /// option that changes what a deobfuscator recovers clears it.
    pub deobf_bodies: std::collections::BTreeMap<u64, Rc<crate::kuna_body::RecoveredBody>>,
    /// (kuna deobf) Has a flow published a header line of a deobfuscator? It
    /// stays set, so a flow scans the comments for such lines only from then on.
    pub deobf_reported: bool,
    /// (kuna devirtualize) The image's executable sections large enough to hold
    /// an interpreter, computed once; detection never looks further without two.
    pub devirt_vm_sections: Option<Vec<(u64, u64)>>,
    /// (kuna) An unread zero element right after an open stack character
    /// array is that array's terminator, and the array ends after it (option
    /// `nulterminator`).  See [`crate::p6_variables::kuna_nulterminator`].
    pub nul_terminator: bool,
    /// (kuna) A stack pointer walk's one-past-the-end bound renders on the walked
    /// buffer, recovered as one array (option `endptrbound`).
    pub end_ptr_bound: bool,
    /// (kuna) A frame object whose address only fills declared `T *` parameters
    /// is declared `T` (option `castobject`).  See
    /// [`crate::p6_variables::kuna_castobject`].
    pub cast_object: bool,
    /// (kuna `msvcbyval`) The MSVC declarations with one by-value class of
    /// unstated size, by entry `(space index, offset)`; filled by the analysis
    /// commit while `msvcsig` applies.
    pub msvc_byval_decls: Rc<crate::p4_calls::kuna_msvcbyval::ByvalDecls>,
    /// (kuna `msvcbyval`) The entries an MSVC name declares as building the
    /// object at an address they are handed (a constructor, or a function
    /// returning a class by value).
    pub msvc_builders: Rc<crate::p4_calls::kuna_msvcbyval::Builders>,
    /// (kuna) Drop a trailing register argument a previous call's clobber put
    /// there (option `argclobber`).  See [`crate::p4_calls::kuna_argclobber`].
    pub arg_clobber: bool,
    /// (kuna) A register forwarded untouched to a callee whose recovered
    /// prototype reads it becomes a parameter (option `passthrough`).  See
    /// [`crate::p4_calls::kuna_passthrough`].
    pub pass_through: bool,
    /// (kuna) Under `pass_through`, a declared import result an exported
    /// wrapper hands back is its return value too (option `passthrough`
    /// `on`, not `bodies`).
    pub pass_through_imports: bool,
    /// (kuna) A value a function returns beside a claimed tail-call result is
    /// its return value too (option `mixedtailret`).  See
    /// [`crate::p4_calls::kuna_mixedtailret`].
    pub mixed_tail_ret: bool,
    /// (kuna) A return register that holds one memory cell's value on every
    /// path is the return value (option `cachereturn`).  See
    /// [`crate::p4_calls::kuna_cachereturn`].
    pub cache_return: bool,
    /// (kuna) Recover whole scalar VFP returns and double arguments on an ARM
    /// image that states the VFP calling convention (option `armfloatreturn`).
    /// See [`crate::p4_calls::kuna_armfloatreturn`].
    pub arm_float_return: bool,
    /// (kuna) Recover scalar VFP inputs at their full widths when the ARM image
    /// states the VFP calling convention (option `armfloatargs`).
    /// See [`crate::p4_calls::kuna_armfloatargs`].
    pub arm_float_args: bool,
    /// (kuna) The default models `armfloatreturn` has widened, with the model
    /// each was built from and whether it skips back-fill holes, so every
    /// function reuses one instead of rebuilding it.
    pub arm_widened_models: std::cell::RefCell<Vec<(Rc<crate::fspec::ProtoModel>, bool, Rc<crate::fspec::ProtoModel>)>>,
    /// (kuna `armfloatreturn`) Library prototypes declaring a `float` or `double`
    /// that an ARM image's load held back, by name or by entry address, until a
    /// decompile shows whether the option applies. See
    /// [`crate::p4_calls::kuna_armfloatreturn::park_float_library_prototypes`].
    pub arm_float_library_prototypes: Vec<(Option<Address>, crate::fspec::PrototypePieces)>,
    /// (kuna) Extend a narrow integer argument or return value as the ABI states
    /// (option `narrowext`).  See [`crate::p4_calls::kuna_narrowext`].
    pub narrow_ext: crate::kuna_narrowext::NarrowExtMode,
    /// (kuna) Give a call no guard over read-only memory once a pass would build
    /// this many such guards, `None` to keep them all (option `readonlycalls`).
    pub readonly_calls: Option<u64>,
    /// (kuna) Guard a persistent global only at the calls next to its accesses
    /// once a pass would build this many guards, `None` to keep them all
    /// (option `persistcalls`).
    pub persist_calls: Option<u64>,
    /// (kuna) Declare a register parameter whose consumed bits fit a narrower
    /// low part at that width (option `narrowargs`).  See
    /// [`crate::p4_calls::kuna_narrowargs`].
    pub narrow_args: bool,
    /// (kuna) Also declare a 32-bit ARM register parameter narrow when every
    /// caller passes a narrow value (option `narrowargs callers`).  See
    /// [`crate::p4_calls::kuna_callerargs`].
    pub narrow_args_callers: bool,
    /// (kuna) Declare a register-local web whose values all fit a narrower low
    /// part at that width (option `regnarrow`).  See
    /// [`crate::p3_dataflow::kuna_regnarrow`].
    pub narrow_locals: bool,
    /// (kuna) Make a call to a callee that returns a narrow value zero-extended
    /// read that value (option `narrowret`).  See
    /// [`crate::p4_calls::kuna_narrowret`].
    pub narrow_ret: bool,
    /// (kuna) Return only the lower register of a pair whose upper word is a leftover
    /// (option `pairleftover`).  See [`crate::p4_calls::kuna_pairleftover`].
    pub pair_leftover: bool,
    /// (kuna) Also narrow a register-local web whose values are all sign
    /// extensions of a narrower part (option `regsigned`).  See
    /// [`crate::p3_dataflow::kuna_regnarrow`].
    pub narrow_signed: bool,
    /// (kuna) Keep a register flag the program tests at the register's full
    /// width at that width instead of one bit (option `flagwidth`).  See
    /// [`crate::p3_dataflow::kuna_flagwidth`].
    pub flag_width: bool,
    /// (kuna) Keep a counted variadic double whose register also feeds an
    /// earlier argument of the same call (option `varargsharedfloat`).  See
    /// [`crate::p4_calls::kuna_varargsharedfloat`].
    pub vararg_shared_float: bool,

    /// (kuna) Completion level for the two upstream partial-range call-overlap
    /// guards `Heritage::guardCallOverlappingInput` and
    /// `Heritage::tryOutputOverlapGuard`, which kuna shipped as comment-only stubs
    /// (option `calloverlap`): off, auto (the default; narrow scalar slots in
    /// wide registers only), in, or full (upstream Ghidra's behavior).  The
    /// ordered levels are in [`crate::p3_dataflow::kuna_calloverlap`].
    pub call_overlap: int4,
    /// (kuna) Predicate strength for tolerating the caller's own caller-save
    /// spill among a trial Varnode's descendants in `Funcdata::onlyOpUse`
    /// (option `spillargtrial`).  `0` = off (upstream-faithful: every
    /// `CPUI_STORE` makes the trial inactive), `1` = a call through a pointer
    /// takes it back when the others through that pointer pass it, `2` =
    /// spill/reload pairs only, `3` = any caller-frame store of the value.  See
    /// [`crate::p4_calls::kuna_spillargtrial`].
    pub spill_arg_trial: int4,
    /// (kuna) How much of the upstream index-alias arm at the end of
    /// `Heritage::guard` (heritage.cc:1194, the `highPtrPossible` gate) runs:
    /// `0` = neither, `1` = the `addrforce` `COPY` read of the range before
    /// every indexed-stack LOAD it intersects (`Heritage::guardLoads`), `2` =
    /// that plus the `INDIRECT` on a global range across every STORE into its
    /// space, `3` = the `INDIRECT` across every STORE that can reach any range
    /// (`Heritage::guardStores`), i.e. upstream.  See
    /// [`crate::p3_dataflow::kuna_indexaliasguard`] (option `indexaliasguard`).
    pub index_alias_guard: int4,
    /// (kuna) How far the open range at an indexed stack base reaches past
    /// upstream's four elements: `0` = upstream, `1` = to the known-bits bound
    /// of its indices, `2` = also over contiguous write-only slots. See
    /// [`crate::p6_variables::kuna_arrayextent`] (option `arrayextent`).
    pub array_extent: int4,
    /// (kuna) `option countedwalk`: an indexed stack base that starts a pointer
    /// walk a counter ends gets room for every element the walk may touch
    /// (`p6_variables/kuna_countedwalk.rs`).
    pub counted_walk: bool,
    /// (kuna) End an escaped stack buffer at the byte count its calls state:
    /// `0` = upstream's gap, `1` = library call lengths, `2` = also constant
    /// call arguments. See [`crate::p6_variables::kuna_arraysize`] (option
    /// `arraysize`).
    pub array_size: int4,
    /// Opt-in frame-bounded arrays for call-escaped integer storage.
    pub call_array_extent: bool,
    /// (kuna `stackstruct`) Lay out an address-taken frame record as one
    /// structure. See [`crate::p6_variables::kuna_stackstruct`].
    pub stack_struct: bool,
    /// (kuna) Re-roll a vectorized integer reduction (guard, stride loop with
    /// one accumulator per lane, fold, scalar remainder loop) into its scalar
    /// loop (option `devectorize`, opt-in default-off).  See
    /// [`crate::p3_dataflow::kuna_devectorize`].
    pub devectorize_reduction: bool,
    /// (kuna) Collapse an inline `repnz scasb` string length into `strlen`
    /// (option `strlenscan`).  See [`crate::p3_dataflow::kuna_strlenscan`].
    pub strlen_scan: bool,
    /// (kuna) Collapse TriCore divide-step instructions into the division they
    /// compute (option `divsteps`).  See [`crate::p3_dataflow::kuna_divsteps`].
    pub div_steps: int4,
    /// (kuna) Print glibc's inlined `putc_unlocked`/`getc_unlocked` fast paths
    /// as the call (option `stdiomacro`).  See
    /// [`crate::p3_dataflow::kuna_stdiomacro`].
    pub stdio_macro: bool,
    /// (kuna) Collapse an x86 `rep movs`/`rep stos`/`repz cmpsb` loop into a
    /// copy, fill or compare builtin (option `repstring`).  See
    /// [`crate::p3_dataflow::kuna_repstring`].
    pub rep_string: bool,
    /// (kuna) `repstring frame`: also collapse a copy or fill of a constant
    /// count into the function's own frame.
    pub rep_string_frame: bool,
    /// (kuna `stringcalls`) When an inlined string or memory routine prints as
    /// the library call.  See [`crate::p3_dataflow::kuna_stringcalls`].
    pub string_calls: crate::kuna_stringcalls::StringCalls,
    /// (kuna) Region-based (Phoenix/SAILR) structurer: structure the CFG by
    /// walking the [`KunaRegionIdentifier`](crate::p7_regions::kuna_regionid)
    /// region tree and matching Phoenix acyclic schemas instead of running
    /// Ghidra's `CollapseStructure` (option `regionstructure`, DIV-12 default-on:
    /// the primary structuring path; falls back to `CollapseStructure` on irreducible code).
    pub region_structure: bool,
    /// (kuna) Source-layout tie-break for `CollapseStructure::ruleBlockIfNoExit`'s
    /// clause arm (option `guardarm`).  Only fires when BOTH arms are eligible
    /// clauses; the earlier-addressed arm becomes the `if` clause instead of
    /// out-index 0.
    pub guard_arm: crate::p8_structure::kuna_ifnoexit::GuardArmMode,
    /// (kuna) Which exit of a loop the structurers keep as the loop's own
    /// (option `loopcondhoist`); see [`crate::p8_structure::kuna_loopcond`].
    pub loop_cond_hoist: crate::p8_structure::kuna_loopcond::LoopCondHoist,
    /// (kuna) A nested loop whose chosen exit is the enclosing loop's head takes
    /// its other exit when that prints fewer gotos (option `nestedexit`); see
    /// [`crate::p8_structure::kuna_nestedexit`].
    pub nested_exit: bool,
    /// Preserve secondary natural-loop latches as continues (`loopcontinue`).
    pub loop_continue: bool,
    /// (kuna) `loopcontinue auto`: in a function `kuna_unoptimized` flags, the
    /// jump statements the raw block graph records keep their tests apart
    /// ([`crate::p8_structure::kuna_o0jumps`]).
    pub loop_continue_record: bool,
    /// (kuna) `loopcontinue auto` (not `autolatch`): the recorded jump
    /// statements also keep tests into a loop head apart.
    pub loop_continue_heads: bool,
    /// (kuna `postinc`) A pointer step after its dereference prints as `*p++`.
    pub post_increment: bool,
    /// (kuna) Region structurer cyclic loop-successor refinement: when
    /// `region_structure` is on, refine a multi-exit / multi-latch (or
    /// irreducible mid-entry) loop by virtualizing its *secondary* exits and
    /// latches to gotos (lowered to `break;`/`continue;` by the existing
    /// `scopeBreak`/loop-construction passes) so the loop folds into a structured
    /// `while`/`do-while`/`for`/inf-loop instead of falling back to
    /// `CollapseStructure` (option `regionlooprefine`, default-OFF opt-in).  A
    /// strict superset of the cyclic schemas: a loop the base schemas already fold
    /// is untouched (so reducible code stays byte-identical); only loops that
    /// would otherwise fall back are refined.  Port of angr `RegionIdentifier`'s
    /// `_refine_loop_successors_to_guarded_successors` /
    /// `_ensure_jump_at_loop_exit_ends` (the `force_loop_single_exit` path).
    pub region_loop_refine: bool,
    /// (kuna) Region structurer last-resort edge-virtualization ORDERING (SAILR P2):
    /// when the structurer must virtualize an edge to a `goto` (no schema applies),
    /// pick the order that minimizes the resulting goto count.  Replaces the flat
    /// H1/H3 + block-index tiebreak with angr's `_last_resort_refinement` dominance-
    /// tiered bucketing (crossing / secondary / other via forward immediate-
    /// dominators) and the SAILR `_order_virtualizable_edges` H2 post-dominator
    /// heuristic (with the `postdom_max_edges` ≈ 10 / `postdom_max_graph_size` ≈ 50
    /// caps so post-dom computation stays bounded).  Option `regionedgeorder`,
    /// default-OFF opt-in: OFF ⇒ the existing H1/H3 + address ordering, so output is
    /// byte-identical (on reducible code the structurer never virtualizes, so the
    /// reordering is unobservable — this only changes WHICH goto is chosen when the
    /// structurer is already forced to emit one).  Port of angr SAILR
    /// `phoenix._last_resort_refinement` + `sailr._order_virtualizable_edges`.
    pub region_edge_order: bool,
    /// (kuna) Region structurer false-clause if-then arm (Ghidra
    /// `CollapseStructure::ruleBlockIf` `i == 0`): fold a two-out condition whose
    /// false successor is a single-in/single-out clause falling through to the true
    /// successor, via `negateCondition` (edge swap + deferred data-flow flip).
    /// Option `regionfalseclause`, default-OFF opt-in: OFF ⇒ the ITE schema keeps
    /// only if/else and the true-edge arm, byte-identical to the base region
    /// structurer.  ON makes dense families of false-clause diamonds (e.g. a VM
    /// dispatcher with thousands of them) fold natively instead of being declined
    /// and virtualized; it can re-associate nested short-circuit/loop shapes that
    /// the chainassoc/loopcontinue/regionedgeorder passes pin, which is why it
    /// ships opt-in until those interactions are reconciled.
    pub region_false_clause: bool,
    /// (kuna) Short-circuit condition folding across a **complex sibling block**
    /// (angr Phoenix's `MultiStatementExpression` relaxation of
    /// `_match_acyclic_short_circuit_conditions`).  Ghidra's `ruleBlockOr` declines
    /// the `A || B` fold whenever the sibling condition block is *complex*
    /// (`BlockBasic::isComplex`: more than two statements), so a single spill,
    /// address computation or extra call parked in front of the second test costs a
    /// crossing `goto` back into the first arm's clause — or, on a guard cascade
    /// whose arms reconverge, a `goto` + label into the shared body.  When this is
    /// set, a complex sibling is accepted when it fits the level's **printed-width
    /// budget** (the operand renders at most 5 comma elements at `on` / 9 at `wide`,
    /// counted with the printer's own skip rules) **and** either admission rule takes
    /// it:
    ///
    /// * **Rule A** — a `BlockCopy` of ONE `BlockBasic`, branch-free, comment-free,
    ///   with at most 1 *statement-root* call;
    /// * **Rule B** — the statement-shape allowlist (marker / op with an output /
    ///   void `CALL`/`CALLIND` / `STORE` / the single terminal `CBRANCH`), <=2
    ///   `calc_explicit`-scored statements and <=2 calls per block, no comment, and —
    ///   because Rule B also admits a nested `BlockCondition` so a cascade can fold —
    ///   <=4 condition leaves and <=4 total scored statements at the fold site.
    ///
    /// The absorbed statements then render inside the `&&`/`||` operand as a C comma
    /// expression, which the printer already supports (`comma_separate`).  The fold
    /// moves no p-code — it re-parents two existing structuring nodes — and C's
    /// short-circuit + comma sequencing preserves the original execution paths and
    /// order, so predicates that call functions need no purity analysis.
    ///
    /// **What the budget bounds.**  Per admitted leaf, the comma chain measured at
    /// structuring time is at most the level's cap; measured over 2827 functions the
    /// widest operand condfold *creates* is 5 elements at `on` and 7 at `wide`.  It
    /// does NOT bound the summed width of a Rule-B cascade's leaves (the only
    /// cross-leaf cap is expressed in the weak `calc_explicit` score), it is taken on
    /// the op list as it stands at structuring time (later passes can add or drop an
    /// op), and it over-counts where a call's stack-effect ops are still live — an
    /// error in the declining, i.e. safe, direction.  Rule B's <=2 *scored* statements
    /// is explicitly **not** a width bound: a block can score 2 and render 7, which is
    /// exactly why the printed-width budget exists.
    ///
    /// Rule A's call cap counts only calls printed as their own comma-chain element:
    /// the eligibility walk mirrors the printer, whose implied-output skip
    /// necessarily runs before the call test, so a call inlined into the sibling's
    /// own condition is not charged and a folded operand can render more than one
    /// call.  That is deliberate and is a readability bound, not a soundness bound —
    /// see
    /// [`MAX_PREFIX_ROOT_CALLS`](crate::p8_structure::kuna_condfold::MAX_PREFIX_ROOT_CALLS).
    /// Rule B charges every call op.
    ///
    /// Two effects are accepted rather than fixed: this is **not a monotone goto
    /// reducer** (an individual function can gain a goto even where the aggregate
    /// falls), and an advisory comment produced by a pass that runs *after*
    /// structuring can be dropped by the `comma_separate` operand (the guard declines
    /// on any comment buffered at structuring time, but sees no later one).
    ///
    /// The value is the **shared printed-width budget**, which doubles as the whole
    /// option's policy level: `0` = `option condfold off` (byte-identical to
    /// upstream: the precompute is skipped and every gate disjunct is dead), `5`
    /// ([`MAX_PREFIX_STMTS_ANGR`](crate::p8_structure::kuna_condfold::MAX_PREFIX_STMTS_ANGR))
    /// = `on` (angr parity), `9`
    /// ([`MAX_PREFIX_STMTS_WIDE`](crate::p8_structure::kuna_condfold::MAX_PREFIX_STMTS_WIDE))
    /// = `wide` (absorbs kuna's finer printed-statement granularity).  The level moves
    /// the budget for BOTH rules and nothing else.  Default-OFF opt-in.  See
    /// [`crate::p8_structure::kuna_condfold`].
    /// (kuna) `outline` region spec, empty when off.  See
    /// [`crate::p8_structure::kuna_outline`].
    pub outline_spec: String,
    pub cond_fold: int4,
    /// (kuna `condfold noreturn|auto`) Which chains of tests into one shared
    /// block fold.  See [`crate::p8_structure::kuna_fatalchain`].
    pub cond_fold_chain: crate::p8_structure::kuna_fatalchain::ChainFold,
    /// (kuna) `condstmts` statement cap for folded condition operands; negative =
    /// off.  See [`crate::p8_structure::kuna_condstmts`].
    pub cond_stmts: int4,
    /// (kuna `condstmts nest`) A call statement ahead of a nesting `&&`
    /// operand's test also declines the fold.
    pub cond_stmts_nest: bool,
    /// (kuna `gotoreduce`) angr SAILR goto-reduction: which small return tails are
    /// duplicated into a `goto` source so the cross-edge becomes a structured early
    /// return (call-free tails at `return`, also tails with a call at `on`).
    pub goto_reduce: crate::p8_structure::kuna_gotoreduce::GotoReduceMode,
    /// (kuna) angr `IfElseFlattener`: drop the `else` arm of a 3-component `if`
    /// whose true-clause is statement-terminating, re-parenting the else body as
    /// the `if`'s follower (`flatten_ifelse`).
    pub flatten_ifelse: bool,
    /// (kuna) angr SAILR `CrossJumpReverter`: revert compiler cross-jumping by
    /// duplicating a small *non-return* cross-jump tail into the `goto` source so
    /// both paths fall straight through (`revert_cross_jumps`, opt-in default-off).
    pub revert_cross_jumps: bool,
    /// (kuna) angr structurer ITE region-dedup: merge a duplicated `if/else` tail
    /// (a maximal common prefix/suffix of statement-equivalent leaves shared by both
    /// arms) by hoisting the shared blocks out of the `if` — emitting one copy
    /// instead of two.  The inverse of the SAILR duplication passes
    /// (`gotoreduce`/`crossjumprevert`) (`dedup_ite_tail`, opt-in
    /// default-off).
    pub dedup_ite_tail: bool,
    /// (kuna) join duplicated loop latches (`dedupitetail latch`); see
    /// [`crate::p8_structure::kuna_latchjoin`].
    pub latch_join: bool,
    /// (kuna) put back a latch test the compiler threaded past before joining
    /// latches (`dedupitetail thread`); see [`crate::p8_structure::kuna_latchthread`].
    pub latch_thread: bool,
    /// (kuna) also put back a test whose skipping latch closes an inner loop
    /// (`dedupitetail threadall`); see [`crate::p8_structure::kuna_latchthread`].
    pub latch_thread_inner: bool,
    /// (kuna) angr `ITERegionConverter`: rewrite a two-arm assignment *diamond*
    /// (`if (c) v = A; else v = B;`, both arms a single COPY to the same
    /// variable, converging on one tail) to a `?:` ternary (`v = c ? A : B;`).
    /// A deliberate **runtime choice** (`iteregion`, opt-in default-off): the
    /// rewrite matches the source only when the source used a ternary — common in
    /// format/print/flag code (`flags ? "%s," : "%s"`) — and diverges when the
    /// source used explicit if/else, so an agent flips it per function.
    pub iteregion: bool,
    /// (kuna) `iteregion auto`: in a function `kuna_unoptimized` flags, print
    /// the conditional values the raw block graph records as `?:` and the
    /// recorded statements as `if`/`else`
    /// ([`crate::p8_structure::kuna_o0select`]).
    pub iteregion_record: bool,
    /// (kuna) `iteexpr`: extend [`iteregion`](Self::iteregion) to diamonds whose
    /// arms are a single **computed** pure-value assignment (`v = *p`, `v = b + 5`)
    /// — not just a plain `COPY`.  A C
    /// ternary evaluates only the taken branch, so the rewrite is
    /// semantics-preserving; it is print-only.  A runtime choice, default-on
    /// (measured net-positive on the decbench corpus); it diverges when the source
    /// used an explicit if/else.
    pub iteexpr: bool,
    /// (kuna) `iteboolean`: re-roll a short-circuit `0`/`1` select diamond — a
    /// 3-component `if` whose condition is a folded `&&`/`||` chain and whose two
    /// arms COPY the constants `1`/`0` to the same variable — into a single
    /// boolean assignment (`x = a && b;`).  P3 `RuleConditionalMove` cannot fold
    /// it: the constant arm has 2+ predecessors, so upstream (faithfully) bails.
    /// A runtime choice like [`iteregion`](Self::iteregion): the source may have
    /// written the explicit `if/else`, which compiles identically.  Print-only.
    pub iteboolean: bool,
    /// (kuna `storesink`) In an optimized function, print the store a select
    /// feeds in both arms when the function returns right after the store.
    /// See [`crate::p8_structure::kuna_storesink`].
    pub store_sink: bool,
    /// (kuna) `paramcopyhoist`: anchor the trim COPY of an **unmodified incoming
    /// parameter** in the function's entry block instead of at the tail of the
    /// MULTIEQUAL slot's predecessor, so a guarded parameter's copy-shadow
    /// (`v6 = a1;`) prints in the entry block like the source's spill instead of
    /// below an earlier guard.  Read by
    /// [`crate::p6_variables::kuna_paramcopyhoist::hoist_target`] from
    /// `Merge::trimOpInput`; guarded by the `buildDominantCopy` Cover test.
    pub param_copy_hoist: bool,
    /// (kuna) angr SAILR gotoless `ReturnDuplicatorHigh`: duplicate a shared
    /// **bare-epilogue** RETURN block (only MULTIEQUAL/COPY/RETURN, no side effects)
    /// into each predecessor but one, so the classic
    /// `if (c) { body; return X; } return Y;` guard shape structures as
    /// per-predecessor early returns instead of one comma-folded exit — the gotoless
    /// complement to `ActionReturnSplit` (the goto-driven `ReturnDuplicatorLow`)
    /// (`duplicate_shared_returns`, DIV-54 default-on, superseding the DIV-18 revert).
    pub duplicate_shared_returns: bool,
    /// (kuna) `returndup calls`: also split a block that ends in one call and a
    /// return once per predecessor when the call's arguments are merged values.
    pub duplicate_call_returns: bool,
    /// (kuna) `returndup auto`: in a function `kuna_unoptimized` flags,
    /// duplicate exactly the return statements the raw block graph records
    /// ([`crate::p8_structure::kuna_o0returns`]).
    pub returndup_record: bool,
    /// (kuna) `rettriangle`: decline a `duplicate_shared_returns` split whose
    /// shared RETURN block is the join of a one-block `if`.  Read by
    /// [`crate::p8_structure::kuna_rettriangle::is_triangle_join`].
    pub returndup_triangle: bool,
    /// (kuna) `exitjoin`: keep a loop's exits to one return block together, and
    /// join the identical return blocks they reach.  Read by
    /// [`crate::p8_structure::kuna_exitjoin`].
    pub exit_join: crate::p8_structure::kuna_exitjoin::ExitJoin,
    /// (kuna) `exitthread`: send a loop exit the compiler jump-threaded past
    /// the post-loop test back through that test.  Read by
    /// [`crate::p8_structure::kuna_exitthread`].
    pub exit_thread: bool,
    /// (kuna) `tailform`: wrap or guard each function-tail `if` by the printed
    /// size of its conditional tail; `None` when off.  Read by
    /// [`crate::p8_structure::kuna_tailform`].
    pub tail_form: Option<crate::p8_structure::kuna_tailform::TailFormPolicy>,
    /// (kuna) `returndup auto`: in optimized functions, fold adjacent guards
    /// and give the arms of a merged return their own.  Read by
    /// [`crate::p8_structure::kuna_retshape`].
    pub ret_shape: crate::p8_structure::kuna_retshape::RetShapePolicy,
    /// (kuna) Hoist a leading const-guard into an early return (`if (c) return K;`) by
    /// peeling only the CONSTANT arm of a mixed return phi — the per-edge narrowing of
    /// angr SAILR `ReturnDuplicatorHigh` that `duplicate_shared_returns`' whole-block
    /// const gate cannot reach (`early_return`, opt-in default-off).
    pub early_return: bool,
    /// (kuna) The direct continuation of `early_return`: the same per-edge const peel, but
    /// with a wider in-edge cap so a WIDE multi-way switch-phi return
    /// (`switch (x) { case A: v = K0; break; … } return v;` with more cases than
    /// earlyreturn's 16-in-edge limit) is peeled to per-case `return K`
    /// (`switch_return`, opt-in default-off).
    pub switch_return: bool,
    /// (kuna) Lower loop-exit `goto <successor>` edges to structured `break;`
    /// (a port of Ghidra `BlockGraph::scopeBreak`; option `loopbreak_recovery`,
    /// DIV-10 default-on).
    pub recover_loop_break: bool,
    /// (kuna) Fold an order-safe single-use call return into its use site
    /// (`fold_call_returns`, DIV-14 default-on; angr "call return variable
    /// folding").
    pub fold_call_returns: bool,
    /// (kuna) Run `Funcdata::markIndirectOnly` in `ActionMarkIndirectOnly`
    /// instead of the inert stub, so an illegal input read only through
    /// INDIRECTs is flagged `indirectonly` (`mark_indirect_only`, option
    /// `indirectonly`, opt-in default-off: the merge it unlocks can fabricate
    /// a store into an escaped frame slot).
    pub mark_indirect_only: bool,
    /// (kuna) Which variables of one data-type `ActionMergeType` joins
    /// (option `typemerge`, default evident).
    pub type_merge: crate::kuna_typemerge::TypeMerge,
    /// (kuna) Strip the glibc -fstack-protector canary epilogue
    /// (C++ `strip_stack_guard`).
    pub strip_stack_guard: bool,
    /// (kuna) `option stackguard fold`: keep the canary check but fold the
    /// AArch64 TLS-base local into its `+0x28` slot accesses using kuna's own
    /// register spelling. Mutually exclusive with
    /// [`Self::strip_stack_guard`]; only the C printer reads it.
    pub stack_guard_fold: bool,
    /// (kuna) Strip the MSVC `/GS` frame-cookie boilerplate -- the entry-side
    /// `cookie ^ SP` scramble and the epilogue `__security_check_cookie((cookie
    /// ^ SP) ^ SP)` call (option `msvcstackguard`, default-off).  The sibling of
    /// `strip_stack_guard` for the Windows shape, which has no CBRANCH to match.
    pub strip_msvc_stack_guard: bool,
    /// (kuna) Strip rustc's bounds / slice / divide-by-zero panic branches --
    /// the `core::panicking::*` / `core::slice::index::*` / `core::str::*`
    /// helper calls a Rust binary carries in front of every checked access
    /// (option `securitycheck`, DIV-82 default-on; SEFCOM Oxidizer's
    /// `SecurityCheckRemover`).  Structurally inert on a C binary.
    pub strip_security_check: bool,
    /// Fold Go compiler bounds/division panic arms (option gobounds).
    pub go_bounds: bool,
    /// Which verified Rust formatting calls render as macros (option rustfmt).
    pub rust_fmt: crate::kuna_rustfmt::RustFmtMode,
    /// (kuna) Flip negated-guard if/else branches for linearity: when an
    /// `if (x == 0) {A} else {B}` (equality-to-zero / negated guard) can be flipped
    /// in place, rewrite it to the positive `if (x) {B} else {A}` so the common
    /// path reads top-to-bottom (angr-style `if (x)` vs `if (x == 0)`).  Default
    /// OFF (option `branchflip`); read by `ActionBranchFlip` (S8).
    pub branch_flip: bool,
    /// (kuna) Use angr-style default naming (vN/aN/dat_/sub_/label_ + comments)
    /// (C++ `name_style_angr`).
    pub name_style_angr: bool,
    /// (kuna, Phase 3) Ghidra-convention default naming (`FUN_`/`DAT_`/`LAB_` +
    /// `%08x`) for entities no Symbol covers — set (with `name_style_angr` off)
    /// by the ghidra-mode registerProgram so kuna's fallback names match what
    /// Java's `isDynamicSymbolName`/`GlobalSymbolMap` expect
    /// (ghidra_arch.cc:928-947).  Never set on the standalone path.  Takes
    /// precedence over `name_style_angr` in [`Self::kuna_name_style`].
    pub name_style_ghidra: bool,
    /// (kuna) Collapse local-variable declarations whose fully-rendered line is
    /// identical (the scalar analogue of the composite-symbol decl collapse), so a
    /// stack slot mapped onto many same-named HighVariables is declared once
    /// (`option dedupvardecls`; angr-inspired, S9).
    pub dedup_var_decls: bool,
    /// (kuna `signedness`) How a declared integer local's signedness is chosen:
    /// round the declaration from the operations the body applies to the value
    /// (`auto`, the default), or keep what type inference produced
    /// (`upstream`).  See [`crate::kuna_typeround`].
    pub signedness: crate::kuna_typeround::SignPolicy,
    /// (kuna DIV-6) Render residual `TYPE_UNKNOWN` (`xunknownN`) values as real C
    /// types by size — 1→`char`, 2/4/8→unsigned ints, pointer-to-unknown→`void *` —
    /// instead of the `xunknownN`/`undefined<N>` placeholder.  Default-on; read by
    /// the printc declarator chokepoints (`RealTypeCtx`).
    pub realtypes: bool,
    /// (kuna `ctypes`) Spell the NAMED core types as the target's own C type
    /// names -- `int4` -> `int`, `uint1` -> `unsigned char`, `float8` -> `double`,
    /// `code *` -> `void *` -- resolved against the compiler spec's decoded
    /// `<data_organization>`, so an 8-byte integer reads `long` on LP64 and
    /// `long long` on ILP32/LLP64.  Extends [`realtypes`](Self::realtypes), which
    /// covers only residual `TYPE_UNKNOWN`; that split is why one function can
    /// today declare `unsigned int v3;` and `int4 v1;` in the same block.
    /// Default OFF in the catalog (the datatest corpus pins the Ghidra spellings
    /// in 42 assertions) but ON in the `aggressive` and `fast` presets and at
    /// every `auto` size -- i.e. the default rendering of the CLI, the web
    /// front-end and the benchmark.  Read by the printc declarator chokepoints
    /// (`RealTypeCtx`).
    pub ctypes: bool,
    /// (kuna `voidtailreturn`) Elide the trailing bare `return;` of a void
    /// function -- the one the C source it came from does not have, because the
    /// source just falls off the end of the body.
    ///
    /// Only the function's OWN last statement, only when the prototype returns
    /// void, only when the owning structured leaf is not a goto target (a label
    /// would be left dangling) and only when exactly one structured leaf carries
    /// that RETURN op (`returndup`/`taildup` clone a shared epilogue by aliasing
    /// one op across several leaves, and suppressing by identity would delete
    /// genuine mid-body early returns).
    pub voidtailreturn: bool,
    /// (kuna `retbranch`) In an unoptimized function, a branch whose two edges
    /// reach one exit block keeps its `if` ([`crate::p3_dataflow::kuna_retbranch`]).
    pub ret_branch: bool,
    /// (kuna `tailelse`) A function-tail `if` whose arm returns the value the
    /// function ends with takes the statements before that return as its
    /// `else`; see [`crate::p8_structure::kuna_tailform`].
    pub tail_else: bool,
    /// (kuna `voidtailreturn break`) A bare `return;` inside the loop a void
    /// function ends with prints as `break;`
    /// ([`crate::p9_emit::kuna_voidtailloop`]).
    pub voidtailbreak: bool,
    /// (kuna `switchmerge`) Print a C `switch` whose `default:` arm is only
    /// another switch on the same selector as one `switch`, and leave out the
    /// labels of arms that jump to the code `default:` runs.
    pub switchmerge: bool,
    /// (kuna `testsink`) Run a loop latch's statements ahead of the exit test in
    /// front of them; see [`crate::p8_structure::kuna_testsink`].
    pub test_sink: bool,
    /// (kuna) `threadguard`: send the skip edge of a rotated loop's guard, which
    /// the compiler threaded past the test after the loop, back through that
    /// test.  Read by [`crate::p8_structure::kuna_threadguard`].
    pub thread_guard: bool,
    /// (kuna `volatileshape`) The P8 cost and shape models read a volatile read as a
    /// load and a volatile write as a store; see
    /// [`crate::p8_structure::kuna_volatileshape`].
    pub volatile_shape: bool,
    /// (kuna `headsink`) Run the statement a loop latch and the loop entry both
    /// end with once at the loop top; see [`crate::p8_structure::kuna_headsink`].
    pub head_sink: bool,
    /// (kuna `framelesshome`) Call a function with no frame pointer unoptimized
    /// when it reloads a value its frame homes; see
    /// [`crate::p3_dataflow::kuna_unoptimized`].
    pub frameless_home: bool,
    /// (kuna `testjoin`) Join two copies of a conditional test the compiler
    /// duplicated; see [`crate::p8_structure::kuna_testjoin`].
    pub test_join: bool,
    /// (kuna `testjoin entry`) Also join copies that load through the same register
    /// and drop a copy the join emptied; see [`crate::p8_structure::kuna_testjoin`].
    pub test_join_entry: bool,
    /// (kuna `testsink step`) Test a loop counter's stepped value where the latch
    /// tests it before the step; see [`crate::p8_structure::kuna_teststep`].
    pub test_step: bool,
    /// (kuna `looptest`) Where a bottom-tested loop prints its test.
    pub loop_test: crate::p8_structure::kuna_looptest::LoopTestMode,
    /// (kuna `forstep`) Which top-tested loops print as `for` with their step as the update.
    pub for_step: crate::p8_structure::kuna_forstep::ForStep,
    /// (kuna `importdata`) Render a data read through a loader-marked import slot
    /// (a GOT / `__got` / `__auth_got` / IAT entry holding an import's address) as
    /// the import itself, instead of a dereference of the anonymous slot. Default
    /// **on**.
    pub import_data: bool,
    /// (kuna `importdata`) `(space index, offset)` of each import slot whose
    /// import is a data object (`machodataslots`, `elfgotimports`): a read of the
    /// slot's own value renders `&<import>`.
    pub data_import_slots: std::collections::BTreeSet<(int4, uintb)>,
    /// (kuna `importdata`) `(space index, offset)` of each import slot whose
    /// import is a function (`elfgotimports`): a read of the slot's own value
    /// renders `<import>`.
    pub function_import_slots: std::collections::BTreeSet<(int4, uintb)>,
    /// (kuna `castimplied`) Leave out a cast C's own conversion rules already
    /// perform: a value-preserving integer widening passed to a trusted
    /// parameter, assigned to or returned as exactly its type, or stacked under
    /// another conversion that fixes the result type.  See
    /// [`crate::kuna_castimplied`].
    pub cast_implied: bool,
    /// (kuna `castsign`) Let `signedness` declare a frame local or a body local
    /// with an input member signed, and read a same-width pointer conversion or a
    /// pointer-width index as neutral, when every signedness-sensitive use of the
    /// value is signed.  See [`crate::kuna_castsign`].
    pub cast_sign: bool,
    /// (kuna `unsetreads`) Name the locals that are read and never set in one
    /// header warning. See [`crate::kuna_unsetreads`].
    pub unset_reads: bool,
    /// (kuna `signedchar`) On a target whose C compiler makes plain `char`
    /// unsigned, print a signed read of a `char` value (a sign extension, a
    /// signed comparison, division, remainder or right shift, an integer-to-float
    /// conversion) as a read of `signed char`.  See [`crate::kuna_signedchar`].
    pub signed_char: bool,
    /// (kuna `castternary`) Leave out an integer widening on an arm of an
    /// `iteregion` conditional when the conditional converts the arm to that same
    /// type itself (its type under the usual arithmetic conversions is the cast's
    /// target with and without the cast).  See [`crate::kuna_castternary`].
    pub cast_ternary: bool,
    /// (kuna `nullelse`) Print a null pointer an optimized function set before
    /// a test as the `else` arm of that test.  See
    /// [`crate::p8_structure::kuna_nullelse`].
    pub null_else: bool,
    /// (kuna `callrettype`) A call's output takes the return type its callee's
    /// own recovery stated earlier in a callee-first run.  See
    /// [`crate::kuna_callrettype`].
    pub call_ret_type: bool,
    /// (kuna `castwiden`) Leave out a 64-bit widening of an arithmetic operand
    /// when the other operand's printed type makes C convert it to that same type,
    /// and one into a destination declared with the cast's type or width.
    /// `literal` also prints an 8-byte literal operand with its size suffix.  See
    /// [`crate::kuna_castwiden`].
    pub cast_widen: crate::kuna_castwiden::CastWidenMode,
    /// (kuna `castnarrow`) Leave out an integer truncation or sign change that
    /// flows whole into an assignment, a store, a trusted argument or a `return`
    /// whose type is spelled exactly as the cast's: C's own conversion there is
    /// that very conversion.  See [`crate::kuna_castnarrow`].
    pub cast_narrow: bool,
    /// (kuna `declorder`) The order the body's local declarations print in.
    /// See [`crate::kuna_declorder`].
    pub decl_order: crate::kuna_declorder::DeclOrder,
    /// (kuna `cortexmpriv`) Assume the Cortex-M core is privileged, folding away
    /// the `isCurrentModePrivileged()` guard the vendored ARM SLEIGH wraps around
    /// every VERSION_7M MRS/MSR (`kuna_cortexmpriv`).
    ///
    /// Twelve `ARMTHUMBinstructions.sinc` constructors lower as
    /// `b:1 = isCurrentModePrivileged(); if (!b) goto <notPriv>; <effect>`, so
    /// each MRS/MSR costs one basic block and two CFG edges that exist in no
    /// source. On the guard folds to `1` and only the effect survives.
    ///
    /// Read at the CALLOTHER consumption gate
    /// (`decompile_drive::is_injected_userop`), not at registration: the payload
    /// is installed at architecture bootstrap, before any `option` line.
    pub cortexmpriv: bool,
    /// (kuna `bytestorewidth`) Keep a constant write into a byte array at its
    /// native width unless a recovery needs its bytes
    /// ([`crate::p3_dataflow::kuna_bytestorewidth`]).
    pub byte_store_width: bool,
    /// (kuna `boolbranch`) Keep a 0/1 select under a branch instruction instead of
    /// folding it into the condition ([`crate::p3_dataflow::kuna_boolbranch`]).
    pub bool_branch_keep: bool,
    /// (kuna `boolbranch return`) A function that is only a guard with a
    /// short-circuit condition returning 1 or 0 prints one `return` of the
    /// condition ([`crate::p8_structure::kuna_boolret`]).
    pub bool_ret: bool,
    /// (kuna `flaghoist`) An else-if chain whose arms set one variable to the
    /// same constant prints the assignment once before one `&&` test
    /// ([`crate::p8_structure::kuna_flaghoist`]).
    pub flag_hoist: bool,
    /// (kuna `boolbranch tree`) Also fold the statement tails of optimized
    /// functions that only test and return 0/1 ([`crate::p8_structure::kuna_boolret`]).
    pub bool_ret_tree: bool,
    /// (kuna `tailjoin`) A function tail the compiler copied into a returning
    /// `if` arm prints once, after the `if` ([`crate::p8_structure::kuna_tailjoin`]).
    pub tail_join: bool,
    /// (kuna `selectarith`) How arithmetic over one comparison's 0/1 result
    /// prints ([`crate::p9_emit::kuna_selectarith`]).
    pub select_arith: crate::p9_emit::kuna_selectarith::SelectArith,
    /// (kuna `acleintrinsics`) On AArch64, lift the memory-tagging instructions
    /// with their tag effect (`kuna_memtag`) and print the barrier, hint and
    /// memory-tagging user ops as ACLE intrinsics (`kuna_acleintrinsics`).
    pub acle_intrinsics: bool,
    /// (kuna `cortexmpriv`) The inject id of the `isCurrentModePrivileged`
    /// callother-fixup this architecture registered, or `None` on a language that
    /// does not declare the user-op. Identifies the one payload
    /// `option cortexmpriv off` suppresses.
    pub cortexmpriv_inject: Option<int4>,
    /// (kuna GH-558) Restore canonicalized comparisons to LESSEQUAL form for
    /// presentation (C++ `present_lessequal`).
    pub present_lessequal: bool,
    /// (kuna decompile-all watchdog) Optional wall-clock budget for ONE
    /// function's decompile drive (`kuna decompile-all --max-fn-seconds N`).
    /// `None` (the default) means no budget: the console/`decomp_dbg` parity
    /// path never sets it, so the datatest pipeline is structurally unaffected.
    /// Driver policy, NOT a stage-model settable: it changes zero output for a
    /// function that converges — it only bounds a non-converging one.
    pub kuna_fn_budget: Option<std::time::Duration>,
    /// (kuna decompile-all watchdog) The live deadline for the CURRENT
    /// function's drive, computed from [`kuna_fn_budget`](Self::kuna_fn_budget)
    /// at the top of `decompile_func_full_with_override_dyn` and consulted
    /// cooperatively at the action/rule-pool/heritage loop boundaries
    /// ([`ActionContext::deadline`](crate::action::ActionContext)).  Always
    /// `None` when no budget is set.
    pub kuna_fn_deadline: Option<std::time::Instant>,
    /// (kuna `rustabi`) Per-image cache of the callee-body probe
    /// ([`crate::kuna_rustabi::probe_callee_return_writes`]), keyed by the
    /// callee's `(space index, entry offset)`.  Each distinct function body is
    /// decoded at most once for the whole run, which is what keeps the probe off
    /// the critical path of a whole-binary `decompile-all`.  Stays empty unless
    /// `option rustabi` is live.
    pub kuna_callee_write_cache: std::collections::HashMap<
        (int4, uintb),
        std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    >,
    /// (kuna `callkeep`) Per-image cache of callee bodies read past their
    /// returning calls, and of the call trees they reach
    /// ([`crate::p4_calls::kuna_callkeep`]).
    pub kuna_callkeep: crate::p4_calls::kuna_callkeep::Cache,
    /// (kuna `bejoin evidence`) Per-image cache of the wide-return proof
    /// ([`crate::kuna_bejoin::seed_wide_returns`]): the model's pair, each
    /// function's verdict, keyed by its `(space index, entry offset)` so a
    /// function and every caller of it read the same one, and the instructions
    /// the walks decoded.
    pub kuna_wide: crate::kuna_bejoin::WideCache,
    /// Immutable whole-image caller proof, published before any function renders.
    pub kuna_callwide: crate::p4_calls::kuna_callwide::ProofSlot,
    /// (kuna `outline report`) The image's twin index, built on first use and
    /// rebuilt when the function entries or the thresholds change.
    pub kuna_outline_twins: Option<Rc<crate::p8_structure::kuna_outlinetwin::TwinIndex>>,
    /// (kuna `outline twin`) The calls the function being decompiled gets, and
    /// the prototype of each twin called.
    pub kuna_outline_calls: crate::p8_structure::kuna_outlinecall::OutlineCalls,
    /// (kuna `calleedeadarg`) Per-image cache of the callee entry-liveness probe
    /// ([`crate::kuna_calleedeadarg::probe_callee_entry_dead`]), keyed by the
    /// callee's `(space index, entry offset)`.  Each distinct function body is
    /// decoded at most once for the whole run, which is what keeps the probe off
    /// the critical path of a whole-binary `decompile-all`.  Stays empty unless
    /// `option calleedeadarg` is live.
    pub kuna_callee_dead_cache: std::collections::HashMap<
        (int4, uintb),
        std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>,
    >,
    /// (kuna `gottailcall`) Per-image cache of the walks carried past every call
    /// that returns ([`crate::kuna_calleedeadarg::probe_through_calls`]), keyed
    /// as [`Self::kuna_callee_dead_cache`]. Filled only for the definitions a PLT
    /// stub is bound to and the callees they hand a register on to.
    pub kuna_carried_walks: std::collections::HashMap<
        (int4, uintb),
        Option<std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>>,
    >,
    /// Per-image cache of the callees that never name a hardware loop register, or
    /// the mark of a changed condition: entry and first register asked for
    /// ([`crate::p4_calls::kuna_loopkeep::seed`]).
    pub(crate) kuna_loopkeep_cache: std::collections::HashMap<(int4, uintb, uintb, bool), bool>,
    /// (kuna `carmelc tasking`) The Carmel functions between which a queued effect can
    /// be seen ([`crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_carmelqueues`]).
    pub(crate) kuna_carmel_queues:
        Option<Rc<crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_carmelqueues::Queues>>,
    pub kuna_callee_memory_cache: std::collections::HashMap<
        (int4, uintb),
        std::rc::Rc<crate::kuna_calleememory::CalleeMemory>,
    >,
    /// (kuna `swiftcall`) Per-image cache of whether a callee's body leaves
    /// `swiftself` unread ([`crate::kuna_swiftcall::seed_self_readers`]).
    pub kuna_swift_self_first_cache: std::collections::HashMap<(int4, uintb), bool>,
    /// (kuna `argclobber`) Per-image cache of the forwarding resolution
    /// ([`crate::kuna_calleedeadarg::resolve_forward_transfer`]) — what a value
    /// the caller leaves in a register can reach once the callee at `(space
    /// index, entry offset)` has it, following its direct calls.  Stays empty
    /// unless `option argclobber` is live with a prototype parked.
    pub kuna_callee_forward_cache: std::collections::HashMap<
        (int4, uintb),
        std::rc::Rc<crate::kuna_calleedeadarg::ForwardTransfer>,
    >,
    /// (kuna `protoorder types`) The recovered parameter types each callee stated
    /// for the callers decompiled after it, keyed by `(space index, entry
    /// offset)`.  Copied per function by `seed_protoorder_types`.
    pub kuna_protoorder_types: std::collections::HashMap<
        (int4, uintb),
        std::rc::Rc<crate::kuna_protoorder::RecoveredTypes>,
    >,
    /// (kuna `protoorder types`) The named parameters' storage of each callee
    /// whose recovered prototype is variadic, which states no types
    /// ([`crate::kuna_protoorder::park_recovered`]), keyed as
    /// `kuna_protoorder_types`: what a call binds by position in front of its
    /// variadic arguments. Copied per function by `seed_protoorder_types`.
    pub kuna_protoorder_variadic: std::collections::HashMap<(int4, uintb), std::rc::Rc<crate::kuna_protoorder::NamedParams>>,
    /// (kuna `passthrough`) The return value a single-function drive's
    /// returned callee states (`call f; ret`), for `passthrough` alone: its
    /// parameters stay the call site's own.  Copied per function by
    /// `kuna_passthrough::seed_returned_outputs`.
    pub kuna_returned_outputs: crate::p4_calls::kuna_passthrough::ReturnedOutputs,
    /// (kuna `protoorder`) The callees read for a function decompiled without a
    /// callee-first order that holds them (`decompile_drive::bootstrap_callee_tree`),
    /// each once.
    pub kuna_callee_parameters:
        std::collections::HashMap<(int4, uintb), crate::decompile_drive::CalleeParameters>,
    /// (kuna `protoorder`) A batch drive with no callee-first order behind it
    /// (a narrowed `decompile-all`, `kuna decompile --json`) states its tail
    /// callees first as a single-function drive does.  Driver state, not an
    /// option: the front-end sets it around such a batch.
    pub kuna_tail_callee_batch: bool,
    /// (kuna `vfpvariadic`) The default model with the variadic return rules,
    /// keyed by the default model it was derived from.
    pub kuna_vfp_variadic: RefCell<Option<(Rc<ProtoModel>, Option<Rc<ProtoModel>>)>>,
    /// (kuna) Each x86-32 callee's register inputs read off its own entry, keyed
    /// by entry offset; see [`crate::kuna_calleereginputs`].
    pub kuna_callee_reginputs: RefCell<std::collections::HashMap<uintb, Option<u8>>>,
    /// (kuna `calleereginputs custom`) Per-callee-entry input-register key (the
    /// ECX/EDX/EBX/ESI/EDI set the whole-image two-sided rule decided): bit 0
    /// ECX, 1 EDX, 2 EBX, 3 ESI, 4 EDI. Built once over the whole image by the
    /// callee-first driver ([`crate::p4_calls::kuna_calleereginputs`]); empty in
    /// single-function mode (then no custom register is an argument, consistently
    /// on both sides) and empty with the `custom` extension off.
    pub kuna_custom_reg_callers: Rc<std::collections::HashMap<uintb, u16>>,
    /// (kuna `calleereginputs custom`) Per function of a selection, the map
    /// [`Self::kuna_custom_reg_callers`] holds while it is decompiled
    /// ([`crate::p4_calls::kuna_calleereginputs::enter`]); empty elsewhere.
    pub kuna_custom_reg_each: std::collections::HashMap<uintb, Rc<std::collections::HashMap<uintb, u16>>>,
    /// (kuna `calleereginputs custom`) The synthesized model for each input-register
    /// key, built once beside the map so the caller call site and the callee's
    /// own evaluation share one model instance.
    pub kuna_custom_reg_models: Rc<std::collections::HashMap<u16, Rc<ProtoModel>>>,
    /// (kuna `calleereginputs custom`) Per-callee-entry mask of the callee-saved
    /// registers (EBX 1, ESI 2, EDI 4) the function's own body read on entry,
    /// plus 8 when it also read ECX or EDX, recorded after each decompile from
    /// the post-heritage entry reads. The callee half of the two-sided decision.
    /// `usercall` adds the scratch registers, in both bytes
    /// ([`crate::p4_calls::kuna_calleereginputs::PUSHED_SHIFT`]).
    pub kuna_custom_reg_reads: std::collections::HashMap<uintb, u16>,
    /// (kuna `calleereginputs custom`) Per callee entry, every `(caller entry,
    /// call instruction)` a decompile printed a direct call to it from: a callee
    /// some decompile reaches from a site the call graph does not attribute to
    /// that caller states nothing.
    pub kuna_custom_reg_calls: std::collections::HashMap<uintb, std::collections::BTreeSet<(uintb, uintb)>>,
    /// (kuna `calleereginputs custom`) What each function's last decompile
    /// printed at its direct calls, so the driver sees a decision that costs a
    /// call an argument.
    pub kuna_custom_reg_args: crate::p4_calls::kuna_calleereginputs::PrintedArgs,
    /// (kuna) Each x86-32 callee's stack effect read off its own code; see
    /// [`crate::kuna_calleepurge`].
    pub kuna_callee_purge: RefCell<crate::kuna_calleepurge::Cache>,
    /// (kuna `calleeargs`) Bound a call's stack arguments by what its callee
    /// reads.
    pub kuna_calleeargs: bool,
    /// (kuna `retpop`) Take a direct x86-32 callee's pop from its returns'
    /// constants where its own code does not prove it.
    pub kuna_retpop: bool,
    /// (kuna `callbacktype`) The whole-binary run's record of the constants
    /// declared callback slots carried.
    pub kuna_callbacktype: crate::kuna_callbacktype::Ledger,
    /// (kuna `calleevote`) The whole-binary run's record of call arguments and
    /// what the callers stated.
    pub kuna_calleevote: crate::kuna_calleevote::Ledger,
    /// (kuna `structmerge flow`) The whole-binary run's per-function pointer
    /// summaries and the record unions decided from them.
    pub kuna_structflow: crate::kuna_structflow::Ledger,
    /// (kuna `narrowargs callers`) The whole-binary run's record of what each
    /// call passes in its argument registers, and the parameters it narrows.
    pub kuna_callerargs: crate::kuna_callerargs::Ledger,
    /// (kuna) Record how callers fill the argument registers of locked calls,
    /// for the console's prototype check (`p4_calls/kuna_lockedcallargs.rs`).
    pub kuna_locked_call_audit: bool,
    /// (kuna `callrettype`) The recovered return value each callee stated for
    /// the callers decompiled after it.  Copied per function by
    /// [`crate::kuna_callrettype::seed`].
    pub kuna_callret_types: crate::kuna_callrettype::StatedReturns,
    /// (kuna `narrowret`) The narrow value each callee returns zero-extended,
    /// for the callers decompiled after it.  Copied per function by
    /// [`crate::kuna_narrowret::seed`].
    pub kuna_narrowret: crate::kuna_narrowret::NarrowReturns,
    /// (kuna `callrettype`) The (caller, callee) pairs whose statement the
    /// caller's finished variables contradicted ([`crate::kuna_callrettype::refuse`]).
    pub kuna_callret_refused: std::collections::HashSet<crate::kuna_callrettype::Refusal>,
    /// (kuna `voidret`) The void functions a caller reads a result from, and the
    /// storage each is decompiled again to return in.
    pub kuna_voidret: crate::kuna_voidret::Ledger,
    /// (kuna) The argument slots each function passed before its callee stated
    /// a list, for a compiler spec with `positional="all"`.
    pub kuna_cycleargs: crate::kuna_cycleargs::Ledger,
    /// (kuna) Where the results and parameters of each function go, for a compiler
    /// spec with `positional="all"`.
    pub kuna_liveresults: crate::kuna_liveresults::Ledger,
    /// (kuna) The guard bytes each Carmel function reads at its entry, and those
    /// its callers set.
    pub kuna_callguards: crate::p4_calls::kuna_callguards::Ledger,
    /// (kuna) The calls of a callee-first run and its functions that never
    /// return, for a compiler spec with `positional="all"`.
    pub kuna_terminalargs: crate::kuna_terminalargs::Ledger,
    /// (kuna `gottailcall`) What a callee-first run filed for one-destination
    /// tail calls, and the callers waiting to be decompiled again.
    pub kuna_gottailcall: crate::kuna_gottailcall::Ledger,
    /// (kuna `elemptr`) What each function of a batch said about each global,
    /// and the globals each must not type because another disagrees.
    pub kuna_elemptr: crate::kuna_elemptr::Ledger,
    /// (ghidra-mode, Phase 4) Name recommendations staged for the NEXT
    /// decompile drive — `(name, storage addr, usepoint, size)`, taken (and
    /// cleared) by `decompile_func_full_with_override_dyn` and seeded into the
    /// fresh `Funcdata`'s local scope.  The carrier for the host `<localdb>`'s
    /// namelocked-but-not-typelocked locals (GUI renames of untyped
    /// variables), which C++ keeps as `ScopeLocal::nameRecommend` entries
    /// rather than Symbols.  Always empty outside ghidra mode, so the
    /// standalone pipeline is structurally unaffected.
    pub kuna_pending_name_recs: Vec<(String, Address, Address, int4)>,
    /// (ghidra-mode, Phase 4) The DYNAMIC (hash-storage) half of the same
    /// staging — `(name, first-use address, hash)`; see
    /// [`Self::kuna_pending_name_recs`].  Always empty outside ghidra mode.
    pub kuna_pending_dyn_recs: Vec<(String, Address, u64)>,
    /// (ghidra-mode, Phase 4) The prototype MODEL the host declared for the
    /// next decompiled function (`<prototype model=…>`), staged the same way.
    /// The host assigned its committed parameter storage under this
    /// convention, so re-deriving storage from kuna's default model would
    /// disagree with the database and make Java's `checkFullCommit` rewrite
    /// the user's signature on any rename.  `None` outside ghidra mode.
    pub kuna_pending_proto_model: Option<Rc<crate::fspec::ProtoModel>>,
    /// (kuna `--assert`) The default numbering the next drive of a function
    /// keeps, set by the caller that replays a directive batch and cleared
    /// after it; see [`crate::kuna_stablenames`].  Empty everywhere else.
    pub kuna_prior_names: crate::kuna_stablenames::PriorNames,
    /// (kuna `--assert`) Whether the next drive records the numbering its
    /// naming pass hands out, because a directive batch may be replayed
    /// against it; set and cleared by that caller.
    pub kuna_record_names: bool,
    /// (kuna `varargsave`) The first function name in the export that
    /// `<stdarg.h>` defines as a macro or type, set by the project driver before
    /// any function is decompiled; every AArch64 fold then refuses, since the
    /// shared header would include that header beside the function.
    pub kuna_stdarg_clash: Option<String>,

    // --- kuna analysis-pass gates (per-run `--option <id> on|off`) ----------
    // One boolean per `kuna_analysis::passes` pass id; the console's
    // `commit_analysis_output` consults these at `read symbols` and skips a
    // disabled pass's facts.  The kuna analog of Ghidra's
    // `AbstractAnalyzer.setDefaultEnablement` per-analyzer enablement (a Run
    // Analysis on/off toggle), bound to the real-ELF path only (the XML datatest
    // path never produces analysis facts, so these are structurally inert there).
    // Default-on (matching Ghidra's default-on analyzers) except `addrtable`,
    // which Ghidra ships off (`AddressTableAnalyzer.setDefaultEnablement(false)`).
    /// (kuna) Gate the no-return-known pass (`noreturn_known`); default on.
    pub analysis_noreturn_known: bool,
    /// (kuna) Gate the libgcc DI-mode `__divdi3` contract on SPARC32 BE ELF
    /// (`libgccsigs`); default off.
    pub analysis_libgccsigs: bool,
    /// (kuna) Gate the Go `_type` descriptor globals — the `gotypes` harvest's
    /// typed-data facts (`gotypeglobals`); default on.
    pub analysis_go_type_globals: bool,
    /// (kuna) Gate the named libc/POSIX aggregate types in the prototype tables
    /// (`libctypes`); default on (`opaque`). Catalog-visible twin of the load-time
    /// [`crate::kuna_libctypes`] **env var** (the named shells are interned at
    /// `load file`, upstream of every `option` command).
    pub analysis_libctypes: bool,
    /// (kuna `libctypes glibc`) Whether the named shells additionally carry the
    /// published glibc x86-64 FIELD layouts. Catalog-visible twin of the same
    /// env bridge; whether the layouts are actually installed is the analysis
    /// pass's decision, which also requires the target to be an x86-64 ELF
    /// against glibc.
    pub analysis_libctypes_glibc: bool,
    /// (kuna) Gate the Windows API prototypes, typedefs and records on a PE
    /// image (`wintypes`); default `constants`. Catalog-visible twin of the load-time
    /// [`crate::kuna_wintypes`] setting.
    pub analysis_wintypes: bool,
    /// (kuna) Gate the string-literal pass (`strings`); default on.
    pub analysis_strings: bool,
    /// (kuna) Gate the 2-byte (UTF-16LE) width of the string-literal pass
    /// (`widestrings`); default on. Off drops the wide facts at the commit, so the
    /// markup is exactly the 1-byte pass's.
    pub analysis_widestrings: bool,
    /// (kuna) Gate the 4-byte (`wchar_t`/`char32_t`) width of the string-literal
    /// pass (`widestrings32`); default off, on in the aggressive preset. Off
    /// drops the `wchar4[N]` facts at the commit.
    pub analysis_widestrings32: bool,
    /// (kuna) Gate the log-level reading of a Linux kernel module's message
    /// literals (`kernlog`); default on. Off leaves each literal starting one
    /// byte late, at its level character.
    pub analysis_kernlog: bool,
    /// (kuna) Gate the entry-discovery pass (`entry_disc`); default on.
    pub analysis_entry_disc: bool,
    /// (kuna) Gate the `.eh_frame` LSDA landing-pad discovery sub-feature of the
    /// always-on entry-discovery pass (`eh_frame_full`, the GccExceptionAnalyzer
    /// `.gcc_except_table` markup); default **off** (output-changing: adds the
    /// discovered exception-handler landing pads as function entries).
    pub analysis_eh_frame_full: bool,
    /// (kuna) Gate the Mach-O `__unwind_info` function-start discovery pass
    /// (`unwindstarts`); default **off** (output-changing: adds the function
    /// starts the linker recorded in `__TEXT,__unwind_info`, which matter only on
    /// an image whose `LC_FUNCTION_STARTS` was stripped).
    pub analysis_unwindstarts: bool,
    /// Bounded i386 switch successors in the discovery Listing; default off.
    pub analysis_x86listingswitch: bool,
    /// (kuna) Make code whose address the program takes, and that no flow
    /// reaches, a function entry (`addrtakenentry`); default **on**. A function
    /// called only through a pointer that a `lea`/`mov`/`push` materializes, or
    /// (PE) that a relocated word before the section's first `.pdata` record
    /// holds, was folded into the function before it. On, such a target joins the
    /// walk's committed set when it is undecoded, follows a non-falling
    /// instruction and padding only, is not a label of the function taking it,
    /// and its own flow ends like a function's. x86-64 only, and not on a Go
    /// binary. Off restores the previous discovery set exactly.
    pub analysis_addrtakenentry: bool,
    /// (kuna) Paint the ARM mode of code a stripped image proves through control
    /// flow where the walk's own `blx` writes left the other mode (`flowmode`);
    /// default **off**, which leaves the context database as the walk left it.
    pub analysis_flowmode: bool,
    /// (kuna) `flowmode aftercall`: the proof also continues after an
    /// unconditional call whose callee it proves to return; default **off**.
    pub analysis_flowmode_aftercall: bool,
    /// (kuna) Name the ELF routine crt1 hands to `__libc_start_main` `main` and
    /// declare it `int main(int argc, char **argv, char **envp)` (`elfmain`);
    /// default **on**. Entry oracle 4 already decodes that address on x86-64,
    /// AArch64, ARM and RISC-V, but seeds it address-only, so a stripped ELF
    /// reports its own starting point as one more `sub_<addr>` with whatever
    /// prototype reading its body alone produces — `unsigned long sub_26a0(int
    /// a0,char **a1)` on a stripped `-O2` `fmt`, where the return type is a
    /// guess (the value is consumed outside the image) and the two slots exist
    /// only because this `main` happens to read them. The declaration is applied
    /// LOCKED, so a body-driven parameter in a register past the third is not
    /// kept. An image that names its own `main` keeps the name and gets the
    /// declaration. ELF only, refused on an image that names no
    /// `__libc_start_main` and on an address that carries a function symbol
    /// other than `main`. Off restores the `sub_<addr>` / width-only form
    /// exactly.
    pub analysis_elfmain: bool,
    /// (kuna) Gate the **full byte-pattern function-start** pass
    /// (`funcstart_patterns`); default **off** (output-changing: it discovers more
    /// functions). The faithful port of Ghidra's `FunctionStartAnalyzer` over the
    /// entire vendored pattern corpus (`entry/patterns/*.xml`, the
    /// `<patternpairs>` pre/post sequences + bare `<funcstart/>` patterns), as a
    /// SEPARATE pass from `entry_disc` (whose always-on oracle 5 ports only a
    /// minimal three-prologue subset). When on, a stripped binary recovers many
    /// more function starts (e.g. `push rbx; mov rbx,rdi` after NOP padding); the
    /// commit hook adds each as `sub_<addr>`, idempotent against the funcsym stream
    /// + the `entry_disc` entries. Default-off ⇒ the pass's facts are dropped at
    /// commit (`engine.rs::analysis_pass_enabled`) and every parity gate is
    /// byte-identical. Real-ELF/PE/Mach-O path only ⇒ the XML datatest oracle is
    /// structurally untouched.
    pub analysis_funcstart_patterns: bool,
    /// Validated A32 inventory frames; full recovery also admits Thumb and xrefs.
    pub analysis_armframes: bool,
    pub analysis_armframes_full: bool,
    /// (kuna) Widen the ARM Cortex-M hardware vector-table signature
    /// (`cortexmvectors`); default **off** (output-changing: it discovers more
    /// functions). The shipped signature confirms a table only when it starts a
    /// section the loader maps executable, its stack word is in the architectural
    /// SRAM block, and its reset word equals `e_entry` — which rejects the
    /// `A`-only `.isr_vector` a bare-metal link script normally emits, a CCM/TCM
    /// stack, and any image whose ELF entry symbol is not the reset vector. When
    /// on, a table is confirmed by a run of at least three Thumb handler pointers
    /// behind a plausible SRAM/CCM/TCM stack word, in any allocated section — so
    /// the reset/exception handler seeds and the whole-image Thumb region paint
    /// arm on firmware they silently skipped. The widened scan runs only where the
    /// shipped signature found nothing, so it can add entries but never remove
    /// one. ARM-only; a no-op on every other language and on any ARM object with
    /// no vector table.
    pub analysis_cortexmvectors: bool,
    /// (kuna) Discover ARM function entries that are reachable only through a
    /// code-pointer word (`ptrentry`); default **off** (output-changing: it
    /// discovers more functions). The shipped code-pointer scan already finds
    /// every Thumb pointer word but accepts a target only if it opens with a
    /// stack-frame prologue and disassembles into more than two instructions —
    /// which rejects the frameless leaf callbacks and one-instruction `bx lr`
    /// exception handlers that make up most of the pointer-referenced population
    /// on bare-metal firmware. When on, a pointer target is admitted on
    /// *containment* evidence instead: no word referencing it may be the bytes of
    /// a decoded instruction or lie in the same discovered function as the target
    /// (the `ldr pc,[pc,r]` switch-table shape), and its speculative decode must
    /// reach a clean return with no length floor. The accepted entries are purely
    /// additive — the pass never re-seeds the recursive-descent walk — so the
    /// option can add discovered functions but never remove one. ARM-only and
    /// Listing-tier: a no-op without `--option listing on` and on every other
    /// architecture.
    pub analysis_ptrentry: bool,
    /// (kuna) Reconstruct the ARM PC-relative literal pools the Listing never
    /// defines as data, and use them to fix the two defects that follow
    /// (`poolentry`); default **off** (output-changing: it both adds and relocates
    /// discovered functions). The AIF gap walk slides its cursor one byte at a time
    /// with no instruction-alignment filter, so a literal pool — data, hence an
    /// undefined gap — is probed byte by byte; on STM32 Thumb the high halfword of
    /// an `0x2000_xxxx` SRAM constant decodes as `movs r0,#0` and clears the
    /// fingerprint gate, so the accepted entry lands one halfword before the real
    /// function and the cursor then jumps past the body. When on, the pools are
    /// recovered from the literal references that already exist and drive two
    /// consumers: an additive entry fact at each pool end that abuts a return, and
    /// suppression of an AIF accept inside a pool whose end carries a replacement
    /// entry (a MOVE, never a delete). ARM-only in effect and Listing-tier: a no-op
    /// without `--option listing on`, without `aif`, and on every architecture whose
    /// constants live in `.rodata` rather than in `.text` interstices.
    pub analysis_poolentry: bool,
    /// (kuna) `armwalkmode`: the Listing walk decodes each reached instruction in
    /// the ARM mode its control flow carries, on an image whose metadata states
    /// no mode; default on.
    pub analysis_armwalkmode: bool,
    /// Caller-local PPC32 PIC import proof, applied during flow following.
    pub analysis_ppc32picimports: crate::kuna_ppc32picimports::Mode,
    /// (kuna) The load-time options this program was loaded with: the ones in
    /// force when it was built, updated by a load-time `option` command.
    /// [`Self::load_scope`] puts them back in force for later analysis.
    load_options: Rc<crate::kuna_loadoptions::LoadOptions>,
    /// (kuna) Built with no options in force: an entry point that takes none
    /// loaded this program, so its gates keep reading the environment live.
    load_options_from_env: bool,
    /// Validated import slots. Never registered as executable FunctionSymbols.
    pub ppc32_pic_imports: std::collections::BTreeMap<u64, crate::kuna_ppc32piccalls::ImportSlot>,
    /// (kuna) Gate the x86-64 IFUNC (`R_X86_64_IRELATIVE`) `.plt.sec`/`.iplt`
    /// stub naming (`ifuncfpret`); default on. The loader
    /// (`kuna-analysis::loader::elf_plt::resolve_plt_imports`) names each ifunc
    /// stub `ifunc_<resolver>` so a tail `jmp` to it is recovered as a tail call
    /// (`tailcalljump`). Read through the [`crate::kuna_ifuncfpret`] **env var**
    /// (the PLT map is baked at `load file`); this bool is for catalog visibility.
    pub analysis_ifuncfpret: bool,
    /// (kuna) Gate embedded PowerPC ELF language selection (`ppcapu`); default
    /// `isel`. Read through the [`crate::kuna_ppcapu`] **env var** (the language
    /// is chosen at `load file`); this field is for catalog visibility.
    pub analysis_ppcapu: crate::kuna_ppcapu::Mode,
    /// (kuna `goabi`) Select the vendored golang compiler spec for a Go image
    /// (the catalog-visible mirror of the `KUNA_GOABI` load-time env gate).
    pub analysis_goabi: bool,
    /// (kuna) How much of a raw symbol name's byte content is rewritten at the
    /// mint (`symbolnamechars`); default [`NameChars::Safe`]. A name's bytes
    /// otherwise reach emitted C verbatim, where a `*/`, a newline or a `//`
    /// restructures the document and an invalid UTF-8 byte collapses two
    /// distinct symbols onto one `String`. Read through the
    /// [`crate::kuna_symbolnamechars`] **env var** (names are minted inside
    /// `load file`, upstream of `option`); this field exists only for catalog
    /// visibility and the `phase catalog` live `current` field.
    ///
    /// [`NameChars::Safe`]: crate::kuna_symbolnamechars::NameChars::Safe
    pub analysis_symbolnamechars: crate::kuna_symbolnamechars::NameChars,
    /// (kuna) Gate the DWARF recovery pass (`dwarf`); default on.
    pub analysis_dwarf: bool,
    /// (kuna) Gate the DWARF `.debug_line` source-line comment pass (`dwarf_lines`);
    /// default **off** — it changes the decompiled output (adds `/* file:line */`
    /// comments). The kuna analog of Ghidra's `DWARFLineInfoCommentScript`.
    pub analysis_dwarf_lines: bool,
    /// (kuna `cvftrace`) Name routines from a Compaq Visual Fortran PE32 `.trace`
    /// section; default **on** (inert without one).
    pub analysis_cvftrace: bool,
    /// (kuna `cvftrace lines`) Also comment each statement's `file:line`; default off.
    pub analysis_cvftrace_lines: bool,
    /// Recover verified Go scalar/pointer register-ABI signatures from DWARF.
    pub analysis_godwarfsig: bool,
    /// (kuna `gostringargs`) Group a verified amd64 Go string input into one
    /// joined `string` parameter; requires `godwarfsig`. Default off.
    pub analysis_gostringargs: bool,
    /// (kuna) Gate the demangled-C++-signature arm (`cppsig`); default
    /// [`CppSigMode::Proven`]. Commits the prototypes read off a MANGLED SYMBOL —
    /// the class type for `this` plus the declared parameter types — which is the
    /// only signature source left on a STRIPPED C++ binary. Three-valued because
    /// Itanium mangling cannot distinguish a static member function from a
    /// non-static one: `proven` applies only the shapes the mangling entails,
    /// `inferred` also decides the ambiguous ones from class evidence, `off`
    /// restores name-only demangling. See [`crate::kuna_cppsig`].
    pub analysis_cppsig: crate::kuna_cppsig::CppSigMode,
    /// (kuna `msvcsig`) The entries, as `(space index, offset)`, whose MSVC
    /// prototype the analysis commit locked onto the FunctionSymbol. A call
    /// through one of these import slots is made direct while the flow is
    /// followed ([`crate::kuna_msvcimportcall`]). Empty unless `msvcsig` applied.
    pub msvcsig_import_slots: std::collections::BTreeSet<(int4, uintb)>,
    /// (kuna `elfgotimports`) The import slots, as `(space index, offset)`, whose
    /// FunctionSymbol the analysis commit marked no-return. A call through one is
    /// made direct while the flow is followed
    /// ([`crate::kuna_msvcimportcall::noreturn_import_slot`]).
    pub noreturn_import_slots: std::collections::BTreeSet<(int4, uintb)>,
    /// (kuna) Gate the address-table pass (`addrtable`); default **off** (matches
    /// Ghidra `AddressTableAnalyzer.setDefaultEnablement(false)`).
    pub analysis_addrtable: bool,
    /// (kuna) Gate the scalar/operand reference-markup pass (`operand_refs`); the
    /// kuna analog of Ghidra's `ScalarOperandAnalyzer`/`ElfScalarOperandAnalyzer`.
    /// Default **off**: `ScalarOperandAnalyzer.getDefaultEnablement` is `!isElf`
    /// (Ghidra ships the producing analyzer DISABLED for every ELF), the ELF
    /// subclass only *removes* bad `.got`/`.plt` refs kuna never creates, and the
    /// one useful product (a `.rodata` string typed `char*`) is already delivered
    /// by the always-on `strings` + libproto/S5 typing — so a per-instruction
    /// immediate scan is net-negative (over-accepts). When on, it linear-decodes the
    /// executable sections and plants a typed `char[N]`+readonly fact for each
    /// scalar immediate that points into allocated read-only data. Real-ELF path
    /// only ⇒ the XML datatest oracle is structurally untouched.
    pub analysis_operand_refs: bool,
    /// (kuna) Gate the format-string varargs-typing behavior (`formatstring`);
    /// default **static** (the load-time resolver alone).
    ///
    /// `static` runs [`crate::kuna_formatstring::FormatStringMode::statik`]'s
    /// load-time pass: the format constant is read out of the image at each
    /// printf/scanf-family call site and the per-call-site prototype override is
    /// parked in [`Self::format_call_overrides`] before the caller is ever
    /// decompiled, so the typing costs one decompile.  `full` adds Ghidra's
    /// `FormatStringAnalyzer` half-B loop — the console's decompile step reads
    /// the flag *after* the first decompile and re-decompiles the caller with the
    /// overrides the lifted `CALL` ops yield — which is the expensive half.
    ///
    /// The static resolver needs the Listing (`listing`), which the XML datatest
    /// and console parity paths never build, so every parity gate is
    /// byte-identical on the shipped default.
    pub analysis_formatstring: crate::kuna_formatstring::FormatStringMode,
    /// (kuna `formatstring static`) Per-call-site prototype overrides the
    /// LOAD-TIME format-string resolver recovered, keyed by the CONTAINING
    /// function's entry VMA and then by the call-site VMA.
    ///
    /// The `error_noreturn_callsites` precedent: a fact the Listing tier derived
    /// once, parked on the architecture, and consumed per function at decompile
    /// time — here by `decompile_step::decompile_one`, which hands the entries of
    /// the function it is about to decompile to the FIRST drive as prototype
    /// overrides.  Empty unless the Listing and `formatstring` are both on.
    pub format_call_overrides:
        std::collections::BTreeMap<u64, Vec<crate::kuna_formatstring::ParkedFormatSite>>,
    /// (kuna `pushpadread`) The number of 8-byte STACK argument slots each
    /// printf-family format call consumes (an x86-64 `long double` takes two),
    /// keyed by the call instruction's VMA -- derived from
    /// the format resolver's per-site conversion count. The callee-body probe
    /// uses it to tell a real stack argument a callee forwards (pushed below this
    /// count) from the alignment pad gcc pushes above it. Built whenever
    /// `pushpadread` is on and the Listing runs; it carries NO typing and never
    /// reaches the varargs-override path, so it is independent of `--option
    /// formatstring`.
    pub format_stack_args: std::rc::Rc<std::collections::BTreeMap<u64, usize>>,
    /// (kuna `elfmain`, `machomain`) The C runtime's `main` declaration for an
    /// executable's own `main`, with its entry: `int main(int argc, char
    /// **argv, char **envp)` for a symbol-named one, and with a fourth `char
    /// **apple` for the Mach-O `LC_MAIN` convention's.
    /// Not parked on the symbol: the drive locks only its `int` return and names
    /// and types the parameters `main`'s own analysis recovers
    /// ([`crate::kuna_elfmaindecl`]).
    pub elfmain_main_decl: Option<(Address, crate::fspec::PrototypePieces)>,
    /// (kuna `entrymainproto`) The functions whose parked prototype states what
    /// the platform passes, not what the body reads
    /// ([`Self::set_stated_entry_prototype_at`]), by `(space, offset)`.
    stated_entries: Rc<std::collections::BTreeSet<(int4, uintb)>>,
    /// (kuna `formatstring`) The call points, among the prototype overrides of
    /// the drive in progress, whose override a resolved format string produced.
    /// Set by the console's decompile step around each drive; the flow build
    /// installs those overrides with an open tail
    /// ([`crate::p4_calls::kuna_formattail`]).
    pub format_override_callpoints: std::collections::BTreeSet<u64>,
    /// (kuna `formatstring static`) The console's audit of a drive that installed
    /// a function's [`Self::format_call_overrides`]: the call points whose
    /// override the drive contradicts, which the console's decompile step
    /// withdraws before it drives the function again. Set by that step around
    /// each drive, as [`Self::format_override_callpoints`] is; a nested callee
    /// drive (`decompile_drive.rs (recover_isolated_callee)`) installs a callee's
    /// sites only when it can audit them the same way.
    pub format_site_audit: Option<FormatSiteAudit>,
    /// (kuna `formatstring full`) The console's format loop: the overrides a
    /// finished drive's own constants give at its format calls, which the
    /// console's decompile step installs before it drives the function again.
    /// Set by that step around each drive when the loop runs; a nested callee
    /// drive (`decompile_drive.rs (recover_isolated_callee)`) runs it the same
    /// way, so the callee's statement holds what its own decompile prints.
    pub format_site_discovery: Option<FormatSiteDiscovery>,
    /// (kuna `--assert callee`) Caller-stated destinations of indirect calls:
    /// function entry -> call site -> callee entry
    /// ([`crate::p2_lift::kuna_calleeoverride`]).
    pub kuna_callee_overrides: std::collections::BTreeMap<Address, std::collections::BTreeMap<Address, Address>>,
    /// Selected Carmel callees whose stated destinations a nested loop walk can replay.
    pub kuna_loop_callee_owners: std::collections::BTreeSet<Address>,
    /// Complete sets of taken destinations stated for individual computed jumps.
    /// Targets available to raw discovery before assertion installation.
    pub kuna_declared_jumps: std::collections::BTreeMap<u64, Vec<u64>>,
    pub stated_jump_targets: std::collections::BTreeMap<Address, crate::jumptable::StatedJump>,
    /// Whether the mapped code can run at another address. A load fact; true
    /// until the loader proves a fixed placement or the caller states the base.
    pub runtime_code_relocation: bool,
    /// (kuna `formatstring`) Which variadic arguments the target passes exactly
    /// as named ones, which bounds what a closed printf/scanf override may
    /// declare. A FACT, written once at `load file` from the image's container;
    /// `None` (the XML `<binaryimage>` bootstrap) falls back to the language id.
    /// See [`crate::kuna_formatstring::target_vararg_abi`].
    pub format_vararg_abi: Option<crate::kuna_formatstring::VarargAbi>,
    /// (kuna) Gate the Listing/xref disassembly tier (`listing`); default
    /// **off**. When on (real-ELF path only), a program-wide recursive-descent
    /// disassembly Listing/xref model is built once at load and shared read-only
    /// with the consumer analysis passes. Default-off ⇒ the Listing is never
    /// built and every parity gate is byte-identical.
    pub analysis_listing: bool,
    /// (kuna) Gate the rooted fast whole-project function discovery pass
    /// (`fast_funcdisc`); default **off**. It recursively follows direct calls
    /// from metadata-backed roots and admits pointer-table targets only after
    /// fingerprint and valid-subroutine checks. The `fast` mode enables it.
    pub analysis_fast_funcdisc: bool,
    /// (kuna `lazyfuncs`) Commit discovered entries as names only; default off.
    pub analysis_lazyfuncs: bool,
    /// (kuna `lazyfuncs`) Entry starts the commit installed as NAMES only, sorted, so
    /// flow reads a branch to one as a transfer, not code to follow into.
    pub lazy_entry_starts: Rc<Vec<u64>>,
    /// (kuna) Gate the discovered-no-return consumer (`noreturn_disc`), the first
    /// Listing/xref consumer; default **off**. It is a flow heuristic (a callee is
    /// no-return if ≥3 of its call sites show no valid fall-through, iterated to a
    /// fixpoint over the Listing) that can be wrong, so it ships behind its own
    /// flag — the kuna analog of Ghidra's `FindNoReturnFunctionsAnalyzer`. Reads
    /// the Listing (`--option listing on` builds it); a no-op when the Listing is
    /// absent. Default-off ⇒ every parity gate is byte-identical.
    pub analysis_noreturn_disc: bool,
    /// (kuna) Gate the structural no-return **propagation** consumer
    /// (`noreturn_propagate`), the second Listing/xref consumer; default **off**.
    /// The kuna analog of angr's CFGFast call-graph no-return propagation: seed
    /// from the Known no-return set and conclude a function no-return when its last
    /// real instruction (skipping trailing NOP padding) is a call/tail-jump to an
    /// already-no-return callee, with no returning path — iterated to a fixpoint,
    /// with NO evidence threshold (unlike `noreturn_disc`). Catches custom
    /// no-return wrappers (e.g. `xalloc_die`) that the name list misses and the ≥3
    /// evidence rule does not reach. Reads the Listing (`--option listing on`
    /// builds it); a no-op when the Listing is absent. Default-off ⇒ every parity
    /// gate is byte-identical.
    pub analysis_noreturn_propagate: bool,
    /// (kuna) Gate the CFG-reachability no-return rule (`noreturn_reach`), the port of
    /// Ghidra's `FindNoReturnFunctionsAnalyzer.targetOnlyCallsNoReturn`: a function is
    /// no-return iff no `RETURN` is reachable from entry once calls to already-no-return
    /// callees are treated as terminal. Generalizes `noreturn_propagate`'s tail-call rule
    /// to mid-body no-return calls, dead returns, and switch-of-no-return. Requires the
    /// Listing AND `noreturn_propagate` on; a no-op otherwise, so every parity gate is
    /// byte-identical (real-ELF path only). Default **on** (DIV-19).
    pub analysis_noreturn_reach: bool,
    /// (kuna, Ghidra-gap) `call error(nonzero,…)` call-site addresses whose fall-through
    /// flow ends with a no-return halt. Populated at the
    /// analysis commit from `AnalysisOutput::no_fallthru_calls` (empty unless `listing` +
    /// `noreturn_known` are on); read during call setup. glibc `error()`
    /// with a nonzero status never returns, so without the prune the flow-follower walks
    /// past the call into the next function and absorbs it. Sorted/deduped.
    pub error_noreturn_callsites: Vec<u64>,
    /// (kuna `noreturn_known`) The entries whose name is on a known-no-return list
    /// and proves nothing, since the function's own body returns. The flow-time name
    /// match skips them. Populated at the analysis commit from
    /// `AnalysisOutput::returning_names`.
    pub returning_names: std::collections::BTreeSet<u64>,
    /// (kuna `noreturn_propagate`) The functions a no-return rule would have
    /// concluded but for a point an exception resumes them at that the image's
    /// tables do not state, by entry, with the reason. Populated at the analysis
    /// commit from `AnalysisOutput::noreturn_refusals` less the functions another
    /// rule concluded (empty without the Listing); each one's render says why it
    /// is assumed to return.
    pub noreturn_refusals: std::collections::BTreeMap<u64, &'static str>,
    /// (kuna `crtnames`) Entries of the x86 stack probes the fingerprint table
    /// named, which take their size in EAX. See [`crate::kuna_stackprobecall`].
    pub kuna_stack_probes: std::collections::BTreeSet<u64>,
    /// (kuna #1288) The MS-DOS exit interrupts (`INT 20h`, `INT 27h`, `INT 21h`
    /// with AH 00h/31h/4Ch) of a real-mode raw or MZ load, sorted. The raw
    /// discovery finds them (`kuna_analysis::listing::kuna_dosexit`); flow ends
    /// at each ([`FlowEnvironment::is_dos_exit_callind`](crate::flow::FlowEnvironment::is_dos_exit_callind)).
    pub dos_exit_sites: Vec<u64>,
    /// (kuna `kernelbug`) The Linux kernel's `__bug_table` entries, sorted by
    /// trap address. The analysis tier reads the table
    /// (`kuna_analysis::kernelbug`); flow renders each trap as `BUG()` or
    /// `__WARN(file,line)` ([`crate::kuna_kernelbug`]). Empty on every other image.
    pub kernel_bug_sites: Vec<crate::kuna_kernelbug::KernelBugSite>,
    /// (kuna `kernlog`) The sorted addresses of a Linux kernel module's
    /// level-prefixed message literals (`kuna_analysis::strings::kuna_kernlog`);
    /// the printer spells each prefix as its `KERN_*` macro. Empty on every
    /// other image and with the option off.
    pub kernlog_literals: Rc<Vec<u64>>,
    /// (kuna) Gate the FID fingerprint matcher (`fid`), a Listing/xref consumer;
    /// default **off**. The kuna analog of Ghidra's FID identification analyzer:
    /// over the built Listing it fingerprints each function with the byte-exact
    /// operand-masked FNV-1a64 hash and looks the full hash up in a kuna `.fid`
    /// database (named by the `kuna_fid_db` env var), renaming a matched
    /// `FUN_*`/`sub_*` placeholder back to its library name — the capability that
    /// re-identifies a function in a STRIPPED binary (e.g. `sub_4017c0` →
    /// `kuna_crc32`). Reads the Listing and does nothing without a configured DB.
    /// On raw images the existing discovery partition supplies the Listing.
    pub analysis_fid: bool,
    /// Require matching specific hash and instruction count for FID renames.
    pub analysis_fid_strict: bool,
    /// (kuna `crtnames`) Name the statically linked Visual C++ runtime of a PE
    /// image from the built-in fingerprint table. Default-on.
    pub analysis_crtnames: bool,
    /// (kuna `crtnames on`) Name the string and memory routines the table misses by
    /// running them on test vectors. Default-on.
    pub analysis_crtbehave: bool,
    /// (kuna) Name library functions from FLIRT `.sig` files listed in `KUNA_FLIRT_SIGS` (`flirt`). Default off.
    pub analysis_flirt: bool,
    /// (kuna) Gate the MSVC RTTI / vftable recovery pass (`rtti`); default **off**.
    /// The kuna analog of Ghidra's `RttiAnalyzer` (a Microsoft-PE analyzer): on a
    /// Windows PE it parses the `CompleteObjectLocator` → RTTI3/2/1 → RTTI0 graph in
    /// `.rdata`/`.data`, demangles each `.?A…@@` class name, and emits
    /// `<Class>::vftable` / `<Class>::RTTI_Complete_Object_Locator` /
    /// `<Class>::RTTI_Type_Descriptor` labels so the C++ class names (`Box`/`Shape`)
    /// surface as recovered symbols and the virtual-dispatch metadata graph is
    /// named. PE-only (registered in `passes_for` only for `BinaryFormat::Pe`, and
    /// the pass also self-gates on PE in `run`), real-PE path only ⇒ every ELF/XML
    /// parity gate is byte-identical. Default-off (output-changing: it adds named
    /// data symbols); `--option rtti on` enables it.
    pub analysis_rtti: bool,
    /// (kuna `vftableshape`) MSVC vftables recovered by shape on a PE built
    /// without RTTI: a run of code pointers in read-only data whose address a
    /// function stores through its `this`. A PE-only Listing consumer.
    /// Default-off.
    pub analysis_vftableshape: bool,
    /// (kuna, NOVEL) Gate the Itanium (GCC/Clang) RTTI + vtable recovery pass
    /// (`itaniumrtti`); default **off**. Ghidra has no Itanium RTTI analyzer at all
    /// — its `RttiAnalyzer` is Microsoft-only and its GCC class recovery is
    /// script-tier — so on a stripped `g++` binary a vtable stays `DAT_<addr>`.
    /// This pass reads the Itanium C++ ABI graph directly: every `_ZTI…` typeinfo
    /// object is located from the dynamic relocation that names its
    /// `__cxxabiv1::__{,si_,vmi_}class_type_info` vtable (an anchor `strip
    /// --strip-all` cannot remove from a shared object), its `_ZTS…` type-name
    /// string is demangled to the class name, its base list gives the inheritance
    /// displacements, and every `_ZTV…` sub-vtable pointing back at it is walked.
    /// Emits `<C>::typeinfo` / `<C>::typeinfo_name` / `<C>::vtable` /
    /// `<C>::vtable_for_<Base>` data labels plus one `<C>::vfunc_<i>` function
    /// symbol per virtual slot. ELF-only (registered in `passes_for` only for
    /// `BinaryFormat::Elf`, and the pass also self-gates on ELF in `run`), real-ELF
    /// path only ⇒ every XML parity gate is byte-identical. Default-off
    /// (output-changing: it adds named data and function symbols);
    /// `--option itaniumrtti on` enables it.
    pub analysis_itaniumrtti: bool,
    /// (kuna `itaniumrtti on`) Also type the recovered classes: `<C>_vtbl`, the
    /// layout from the accesses through `this`, and the members' `this` hint.
    /// `itaniumrtti names` keeps the pass and clears this. Default **on**.
    pub itaniumrtti_types: bool,
    /// Recover methods registered by Android JNI libraries.
    pub analysis_jniregister: bool,
    pub analysis_jnicalls: bool,
    pub analysis_ndkbinder: bool,
    /// (kuna `panicloc`) Rust images only: type and name the panic `Location`
    /// records (`kuna-analysis` `strings/kuna_panicloc.rs`). Default on.
    pub analysis_panicloc: bool,
    /// (kuna) The Aggressive Instruction Finder gap-walk (`aif`), the third
    /// Listing/xref consumer; default **off**. The kuna analog of Ghidra's
    /// `AggressiveInstructionFinderAnalyzer` (which ships `setDefaultEnablement(false)`
    /// with the warning *"IT MAY CREATE A LOT OF BAD CODE!"*): a speculative
    /// gap-filler that, over the undefined gaps between discovered functions,
    /// speculatively decodes each gap start and accepts it as a NEW function entry
    /// when it (a) disassembles into a valid subroutine (a clean RET, > 2
    /// instructions) AND (b) matches a function-start byte fingerprint shared by ≥ 4
    /// of the already-discovered functions. Reads the Listing (`--option listing on`
    /// builds it); a no-op when the Listing is absent. `on` slides the gap cursor one
    /// byte at a time; `strict` (GH-299, the `aggressive` preset's setting) advances it
    /// to the next 4-byte boundary and probes only an aligned address or a hole's first
    /// byte; `precise` (GH-313) adds upstream's second fingerprint test, refusing an
    /// accept that neither adds information nor matches a prologue 50 discovered
    /// functions share. See [`crate::kuna_aif::AifMode`].
    pub analysis_aif: crate::kuna_aif::AifMode,
    /// (kuna, GH-299) Gate the AIF literal-pool slide (`aifpoolslide`); default
    /// **on**. A gap candidate on a word some instruction loads PC-relatively is
    /// pool data: its accept is planted on the first address after the pool when
    /// its body decoded an instruction there, and it is rejected otherwise. 32-bit
    /// ARM only; inert without `aif`, so every parity gate is byte-identical.
    pub analysis_aifpoolslide: bool,
    /// (kuna) Gate tail-call function-entry recovery (`tailcallentry`); default
    /// **off**. The recursive-descent Listing walk treats every non-CALL flow
    /// target as a same-function successor, so a routine reached only by a tail
    /// `B` is absorbed into its caller instead of becoming its own function. This
    /// option reads the completed walk and admits such a target as a NEW function
    /// entry when a containment model says the branch leaves the caller's region:
    /// every predecessor is an unconditional branch, the caller's stack frame is
    /// closed at the branch, and the target's flow region is disjoint from the
    /// rest of the caller. Additive — it emits entries and never rebuilds the
    /// Listing, so no already-discovered entry can be lost. Reads the Listing
    /// (`--option listing on` builds it); a no-op when the Listing is absent, so
    /// every parity gate is byte-identical.
    pub analysis_tailcallentry: bool,
    /// (kuna) Gate the entry after a sized function symbol (`sizedend`); default
    /// **on**. The Listing walk follows the fall-through of a call it does not know
    /// to be no-return, so a function that ends in such a call runs on into the
    /// code after it, and a function there that nothing calls directly is absorbed.
    /// This reads the completed walk and starts a function at the first instruction
    /// past a sized symbol's `st_value + st_size` and its padding, unless the
    /// symbol's own flow says the size is short or the code there runs back into
    /// it. Additive: it emits entries and never rebuilds the Listing. Reads the
    /// Listing; a no-op when the Listing is absent.
    pub analysis_sizedend: bool,
    /// (kuna) Call tables, the call-table vs switch vote and the switch-case
    /// entries it drops (`calltable`). Default on; reads the Listing.
    pub analysis_calltable: bool,
    /// (kuna) Name a stripped Mach-O stub from the chained bind on its slot
    /// (`stubbinds`). Default on; Mach-O only.
    pub analysis_stubbinds: bool,
    /// (kuna `regoffset`) Read a constant beside a register as a displacement
    /// in every ELF image of a fixed-width machine, not only in position-independent
    /// ELF images (`regoffset all`). Default off (`pic`).
    pub analysis_regoffset_all: bool,
    /// (kuna) Name a placeholder jump thunk `j_<target>` (`thunknames`). Default on.
    pub analysis_thunknames: bool,
    /// (kuna) Gate the Mach-O Objective-C metadata recovery pass (`objc`); default
    /// **off**. The kuna analog of Ghidra's `ObjcTypeMetadataAnalyzer`
    /// (name-recovery half): when the binary is a Mach-O, walk the `__objc_*`
    /// metadata (classlist → class_t → class_ro_t → method_list_t) and rename each
    /// IMP function `-[Class sel]` / `+[Class sel]` (the FID-precedent label-gated
    /// rename of a `sub_*`/`FUN_*` placeholder), plus emit `_OBJC_CLASS_$_<name>`
    /// and selector symbols. Selectors are plain ASCII — no demangler needed. The
    /// pass is registered ONLY for a Mach-O binary, so on every non-Mach-O binary it
    /// is structurally absent regardless of this flag. Default-off, output-changing
    /// (it renames + adds symbols), real-binary-path only ⇒ every parity gate is
    /// byte-identical. x86-64, no-chained-fixups path (the arm64 +
    /// LC_DYLD_CHAINED_FIXUPS resolver is a deferred follow-on).
    pub analysis_objc: bool,
    /// (kuna) `option swiftmetadata` — the Swift runtime-metadata recovery pass
    /// (`kuna-analysis::analyzers::swift`): names metadata accessors, vtable and
    /// override implementations, protocol witnesses and descriptor records from
    /// the `swift5_*` reflection sections. Default-off, output-changing; inert on
    /// an image without the sections.
    pub analysis_swiftmetadata: bool,
    /// (kuna) Gate the Mach-O `__cfstring` constant-string recovery pass
    /// (`cfstrings`); default **on** (renders CFString constants as
    /// `CFSTR("...")` typed `CFStringRef`). Mach-O-only pass.
    pub analysis_cfstrings: bool,
    /// (kuna `cfstrings annotate`) Follow each rendered `CFSTR("...")` with a
    /// comment naming its `__cfstring` entry address. Default **off**.
    pub cfstrings_annotate: bool,
    /// (kuna `cfstrings`) The `__cfstring` entry addresses the commit seeded, so
    /// the printer renders a literal at one of them as `CFSTR("...")`.
    pub cfstring_entries: std::collections::BTreeSet<u64>,
    /// (kuna) `option blobs` — plant each embedded image or archive the
    /// `blobs` pass found as a `<kind>_<addr>` data symbol typed
    /// `unsigned char[len]`. Default **on**; real-binary-path only.
    pub analysis_blobs: bool,
    /// (kuna `blobs`) The first address of each committed blob. A constant equal
    /// to one is weighed as a pointer even below the space's pointer lower bound.
    pub blob_entries: Rc<std::collections::BTreeSet<u64>>,
    /// (kuna) Gate the Swift type-layout arm of the metadata pass
    /// (`swifttypes`): struct and class layouts from static type metadata,
    /// typed metadata records, accessor prototypes and the register-pinned
    /// `self` of getters. Default-on; inert unless `swiftmetadata` is on.
    pub analysis_swifttypes: bool,
    /// (kuna) Gate the Swift helper arm of the metadata pass
    /// (`swifthelpers`): the instantiation helpers and lazy witness table
    /// accessors named from their bodies, and the caches they fill named
    /// after the type each call asks for. Default-on; inert unless
    /// `swiftmetadata` is on.
    pub analysis_swifthelpers: bool,
    /// (kuna `swifttypes`) Register-pinned parameters the analysis tier
    /// declared, by function entry: `(slot, name, storage + type)`, the
    /// shape of a console `map param`. The decompile drive seeds a
    /// function's own decompile with them ahead of the console's.
    pub loader_param_locks: std::collections::BTreeMap<Address, Vec<(int4, String, crate::fspec::ParameterPieces)>>,
    /// (kuna `objcivars`) Type an Objective-C method's `self` as a pointer to the
    /// struct built from its class's ivar list, and fold the `__objc_ivar` offset
    /// variables to their compile-time layout offsets so an ivar access renders
    /// `self->field`; default **on**. Inert unless `objc` is on.
    pub analysis_objcivars: bool,
    /// (kuna) Gate the Swift calling-convention arm of the metadata pass
    /// (`swiftcall`): methods, initializers and accessors bound to the
    /// `__swiftcall` model with their `self` named and typed. Default-on;
    /// inert unless `swiftmetadata` is on.
    pub analysis_swiftcall: bool,
    /// (kuna) Gate the `@objc`-thunk arm of the Swift metadata pass
    /// (`swiftobjcthunk`): a vtable slot an Objective-C entry point calls is
    /// named by its selector or property. Default-on; inert unless
    /// `swiftmetadata` is on.
    pub analysis_swiftobjcthunk: bool,
    /// (kuna) Gate the value-witness arm of the metadata pass
    /// (`valuewitness`): each local struct's and enum's value witness
    /// functions named and prototyped, and a load of a value's witness table
    /// through its metadata typed `swift.value_witness_table *`. Default-on;
    /// inert unless `swiftmetadata` is on.
    pub analysis_valuewitness: bool,
    /// (kuna) The calling convention the analysis tier bound to a function
    /// without declaring its signature, by entry `(space index, offset)`.
    /// The function's own parameters, and those of every direct call to it,
    /// are recovered under it ([`crate::context::ArchContext::bound_proto_models`]).
    pub loader_proto_models:
        Rc<std::collections::BTreeMap<(int4, uintb), Rc<ProtoModel>>>,
    /// (kuna) Names and types for the inputs a function's own analysis
    /// recovers, by function entry, applied without locking them
    /// ([`crate::kuna_inputhints`]).
    pub loader_input_hints: std::collections::BTreeMap<Address, Rc<Vec<crate::kuna_inputhints::InputHint>>>,
    /// (kuna `swiftcall`) The Swift registers and the throwing model
    /// ([`crate::kuna_swiftcall`]).
    pub loader_swift_abi: Option<Rc<crate::kuna_swiftcall::SwiftAbi>>,
    /// (kuna `vftableshape`) The recovered vftables
    /// ([`crate::kuna_vftabletype`]). `None` unless one was recovered.
    pub loader_vftables: Option<Rc<crate::kuna_vftabletype::VftableTypes>>,
    /// (kuna `swiftmetadata`) Each local Swift enum's case count by its
    /// metadata accessor's entry offset (`p2_lift/kuna_switchextent.rs`).
    pub loader_swift_enum_cases: Rc<std::collections::BTreeMap<u64, u32>>,
    /// (kuna) Gate the PE PDB metadata recovery pass (`pdb`); default **off**. The
    /// kuna analog of Ghidra's `PdbUniversalAnalyzer` (the pure-Java PDB analyzer;
    /// the MS-DIA `PdbAnalyzer` is Windows-native and out of scope) — the
    /// name-recovery half. On a Windows PE, read the CodeView fingerprint
    /// (`{guid, age, path}` from the debug directory), locate the external `.pdb`
    /// (tier-1: the `kuna_pdb_path` env var, the fid `kuna_fid_db` precedent),
    /// **fingerprint-gate** it (the supplied `.pdb`'s GUID and DBI-stream age
    /// must match the PE's CodeView record — a MISMATCH/ABSENT `.pdb` emits nothing,
    /// the FID full-hash-match discipline of never applying wrong external
    /// knowledge), and on a match walk the global symbols (`S_PUB32`/`S_GPROC32`) to
    /// RENAME each stripped `FUN_*`/`sub_*` function to its real name (the
    /// FID-precedent label-gated rename of a placeholder; a real symbol is never
    /// overwritten). The pass is registered ONLY for a PE binary, so on every non-PE
    /// binary it is structurally absent regardless of this flag. Default-off,
    /// output-changing (it renames + adds symbols), real-binary-path only (and inert
    /// without a fingerprint-matching `.pdb`) ⇒ every parity gate is byte-identical.
    /// Types/typed-locals/lines are the deferred PR-P2/P3 (this PR is name-level).
    pub analysis_pdb: bool,
    /// (kuna) Gate the Mach-O arm64e Apple-Silicon SLEIGH-spec selection
    /// (`macho-arm64e`); default **on** (design §3.7). An arm64e Mach-O
    /// (`cpusubtype` CPU_SUBTYPE_ARM64E) loads with the
    /// `AARCH64:LE:64:AppleSilicon` pointer-auth spec instead of the generic
    /// `v8A`; pointer-auth does NOT change import naming or symbols, only the
    /// spec. NB: spec selection happens at *load* (`language_id_for`), before any
    /// console `option` command runs, so the actual gate is read live from the
    /// `KUNA_MACHO_ARM64E` env var ([`crate::kuna_macho_arm64e`]) that the CLI
    /// exports and the `option` arm sets; this field records the requested state
    /// for the catalog. A non-arm64e / non-Mach-O target is untouched.
    pub macho_arm64e: bool,

    // --- Owned subsystems (architecture.hh:211-233) -----------------------
    /// Memory map of global variables and functions (C++ `symboltab`).
    pub symboltab: Database,
    /// (kuna, Phase 3) The ghidra-mode lazy symbol provider (the `ScopeGhidra`
    /// port, [`crate::remote_provider::RemoteScope`]), installed by the
    /// ghidra-mode registerProgram via [`Self::install_remote_provider`];
    /// `None` on the standalone path.  Threaded into every per-function
    /// `ArchContext` by `build_arch_handle` and consulted by the flow
    /// environment's callee-name/no-return queries.
    pub remote_scope: Option<Rc<crate::remote_provider::RemoteScope>>,
    /// The two whole-`symboltab` derivations [`Architecture::build_arch_handle`]
    /// hands every `Funcdata`, memoized on the symbol table's mutation
    /// generation (no C++ analogue -- the C++ `glb` *is* the live symbol table
    /// and derives nothing per function).
    symbol_snapshots: RefCell<SymbolSnapshots>,
    /// False re-derives both on every handle (`KUNA_NO_SYMBOL_SNAPSHOT_CACHE`),
    /// so the memoized and re-derived paths can be compared.
    kuna_snapshot_cache: bool,
    /// Options that can be configured (C++ `options`).
    pub options: OptionDatabase,
    /// Actions that can be applied in this architecture (C++ `allacts`).
    pub allacts: ActionDatabase,
    /// (kuna) Per-program restart-trigger side table (C++ file-static
    /// `restartTable`, owned here per `docs/rust-port/README.md` — one log per loaded
    /// program; survives `Funcdata::clear()` because it lives outside the
    /// Funcdata).  The `restarts` console command renders it.
    pub restart_log: crate::kuna_restartlog::RestartLog,
    /// Specifically registered user-defined p-code ops (C++ `userops`).
    pub userops: UserOpManage,
    /// Manager of decoded strings (C++ `stringManager`, a `StringManager*`).
    /// `sleigh_arch.cc:250` seeds this with a `StringManagerUnicode(this,2048)`.
    /// Held behind `Rc<RefCell<..>>` so the same instance can be *shared* into
    /// the per-function W4 [`ArchContext`] (`glb`): `Funcdata::getInternalString`
    /// (driven through the ArchContext during `RuleStringStore`/`RuleStringCopy`) must
    /// `registerInternalStringData` into the very map the printer later reads back
    /// via `getStringData` on this real `Architecture`.
    pub string_manager:
        Rc<std::cell::RefCell<crate::stringmanage::StringManagerUnicode>>,
    /// P-code injection manager (C++ `pcodeinjectlib`).  SLEIGH-backed.
    pub pcodeinjectlib: PcodeInjectLibrarySleigh,
    call_mechanisms: Rc<crate::kuna_callmechanisms::Mechanisms>,
    /// (kuna) When to apply compiler-spec prototype entry/return p-code (option
    /// `callmechanisms`).  See [`crate::kuna_callmechanisms`].
    pub call_mechanism_mode: crate::kuna_callmechanisms::CallMechanismMode,
    /// (kuna) Did the loader validate PPC64 ELFv1 function descriptors?  A FACT,
    /// not an option: written once at `load file` and the thing `option
    /// callmechanisms auto` tests.  The XML `<binaryimage>` bootstrap never sets it.
    pub image_elfv1_toc: bool,
    /// Comments for this architecture (C++ `commentdb`).  // STUB(comment.cc)
    pub commentdb: CommentDatabase,

    // --- W6/W8 subsystems wired by `init` (architecture.hh:211-233) -------
    /// Data-type factory (C++ `types`, a `TypeFactory*`).  Empty until
    /// [`build_typegrp`](Architecture::build_typegrp) + `build_core_types`.
    ///
    /// Held as an [`Rc`] so the analysis-side [`ArchContext`](crate::context::ArchContext)
    /// (`glb`) can share the *same* populated factory: `ActionInferTypes` reaches
    /// `getBase`/`getTypePointer` through `glb.types()` and must see the identical
    /// interned core types this side cached.  Interior mutability (`Cell`/`RefCell`)
    /// keeps the `&self` setters (`setup_sizes`, `set_core_type`, …) working.
    types: Rc<TypeFactoryImpl>,
    /// The c-language printer (C++ `print`, the active `PrintLanguage*`).
    print: PrintC,
    /// Registered prototype models (C++ `protoModels`, name -> `ProtoModel*`).
    /// A `BTreeMap` (ADR 0002) for deterministic iteration matching the C++
    /// `map<string,ProtoModel*>` ordered traversal in `parseCompilerConfig`.
    proto_models: std::collections::BTreeMap<String, Rc<ProtoModel>>,
    /// The calling convention a function was DECLARED under, by function name
    /// (`--assert 'prototype f void * __stdcall f(...)'`, `parse line extern`).
    /// Joined against the parked [`crate::fspec::PrototypePieces`] in
    /// [`Self::build_arch_handle`] so a caller's `ActionDefaultParams` assigns
    /// the callee's parameter storage under the declared convention instead of
    /// the architecture default.  Empty when no declaration named one.
    declared_proto_models: std::collections::BTreeMap<String, Rc<ProtoModel>>,
    /// The calling convention a function was declared under, by entry address
    /// (`(space index, offset)`): the twin of [`Self::declared_proto_models`] for a
    /// declaration whose function shares its name with others, such as the
    /// overloads a demangled MSVC import set carries. A name-keyed declaration
    /// for the same function wins.
    declared_proto_models_at: std::collections::BTreeMap<(int4, uintb), Rc<ProtoModel>>,
    /// A convention explicitly bound to a resolved entry overrides loader defaults.
    explicit_proto_models_at: std::collections::BTreeMap<(int4, uintb), Rc<ProtoModel>>,
    /// The default prototype model (C++ `defaultfp`).  `None` until a cspec is
    /// parsed (or a default is seeded by [`build_default_proto`]).
    defaultfp: Option<Rc<ProtoModel>>,
    /// The current-evaluation prototype model (C++ `evalfp_current`); falls
    /// back to `defaultfp` when unset.  Set only by an explicit
    /// `option protoeval <model>`, which outranks the spec's own nomination.
    evalfp_current: Option<Rc<ProtoModel>>,
    /// The model the compiler spec **nominates** for evaluating the current
    /// function's prototype (its `<eval_current_prototype>`), decoded by
    /// [`build_default_proto`]; `None` for the many languages whose spec
    /// declares no such element.  See [`crate::kuna_evalcurrentproto`].
    evalfp_current_spec: Option<Rc<ProtoModel>>,
    /// Default storage location of a function's return address (C++
    /// `Architecture::defaultReturnAddr`), decoded from the cspec's top-level
    /// `<returnaddress>` element by [`build_default_proto`].  `None` when the
    /// cspec has no `<returnaddress>` (then `testForReturnAddress` returns
    /// `false`, exactly as the C++ does for `defaultReturnAddr.space == 0`).
    default_return_addr: Option<kuna_num::pcoderaw::VarnodeData>,
    /// Raw compiler-spec (`.cspec`) XML content, set by the frontend before
    /// [`init_post_engine`](Architecture::init_post_engine).  The C++
    /// `parseCompilerConfig` decodes the `<default_proto>`/`<prototype>` tags
    /// from this; here [`build_default_proto`](Architecture::build_default_proto)
    /// reads it to recover the real input/output parameter lists.  `None` when
    /// the frontend did not supply it (then a name-only `unknown` default is
    /// seeded, as before).
    cspec_xml: Option<Vec<u8>>,
    /// (kuna `signedchar`) The compiler spec's `<char_type signed="false"/>`,
    /// read with its `<data_organization>` (upstream's Java reads it into
    /// `DataOrganization.isSignedChar`; the C++ core never sees it).
    cspec_char_unsigned: std::cell::Cell<bool>,
    /// The resolved `.ldefs` compiler tag, including any catalog fallback.
    compiler_spec_id: Option<String>,
    /// Raw processor-spec (`.pspec`) XML content, set by the frontend before
    /// [`init_post_engine`](Architecture::init_post_engine).  The C++
    /// `parseProcessorConfig` (architecture.cc:1176) decodes the
    /// `<processor_spec>` children from this; here
    /// [`parse_processor_config`](Architecture::parse_processor_config) reads it
    /// to apply the `<context_data>` `<context_set>` paints that steer
    /// disassembly mode (e.g. x86-64's `addrsize`/`opsize`/`longMode`).  Without
    /// this the engine's context database is all-zero and x86 lifts as 16-bit
    /// real mode.  `None` when the frontend did not supply it (then the engine
    /// keeps the `.sla`-default zero context).
    pspec_xml: Option<Vec<u8>>,
    /// The processor spec selects the AArch64 user-op library, including in Ghidra sessions.
    aarch64_userop_lib: bool,
    /// The pspec `<default_symbols>` outside the default code space by address,
    /// kept by [`Self::build_symbols`] for the flow's `query_call_label`: a direct
    /// call whose target carries one of these labels and no FunctionSymbol
    /// (eBPF's helper ids in the `syscall` space) prints the label's name. A
    /// code-space label such as ARM's `Reset` at 0 is not kept, so a call to an
    /// unresolved weak function at 0 does not print as the reset vector.
    pspec_symbols: std::collections::HashMap<(int4, uintb), String>,
    /// (kuna, Phase 3) Raw `<coretypes>` XML (the fourth ghidra-mode
    /// registerProgram spec document), set by [`Self::set_coretypes_xml`]
    /// before [`init_post_engine`](Architecture::init_post_engine) so
    /// [`build_core_types`](Architecture::build_core_types) decodes the host's
    /// core-type set (with the HOST ids) instead of the defaults.  `None` on
    /// the standalone path.
    coretypes_xml: Option<Vec<u8>>,
    /// (kuna) The cspec `<prefersplit>` rows (C++ `Architecture::splitrecords`):
    /// a whole register that the spec prefers to read as two independent pieces.
    /// Decoded once in [`build_default_proto`](Architecture::build_default_proto)
    /// and inherited by every per-function handle, where heritage pass 0 hands
    /// them to the [`PreferSplitManager`](crate::p5_types::prefersplit::PreferSplitManager).
    split_records: Vec<crate::p5_types::prefersplit::PreferSplitRecord>,
    /// (kuna) How many decompile drives are active: 0 outside a drive, 1 for the
    /// drive the caller asked for, and more when a drive runs a recovery drive
    /// inside itself (the P4 callee-contract bootstrap).  The outermost drive
    /// owns the Architecture's externally visible output, so only it publishes
    /// analysis comments; a nested drive's statements are private to the caller
    /// it is typed for.  Shared with the [`KunaDriveScope`] guard so an unwinding
    /// drive still leaves it balanced.
    kuna_drive_depth: std::rc::Rc<std::cell::Cell<u32>>,
    /// Vector registers that have preferred lane sizes (C++
    /// `Architecture::lanerecords`), built by [`decode_register_data`] from the
    /// pspec `<register_data>` `vector_lane_sizes` attributes during
    /// [`parse_processor_config`].  Sorted ascending by whole size (one record
    /// per size), so the binary-search lookups (`get_laned_register` /
    /// `get_minimum_laned_register_size`) match the C++.  Empty until the pspec
    /// is parsed (and for non-vector architectures).
    ///
    /// [`decode_register_data`]: Architecture::decode_register_data
    /// [`parse_processor_config`]: Architecture::parse_processor_config
    lanerecords: Vec<crate::transform::LanedRegister>,
    /// The p-code OpBehavior / `TypeOp` property table (C++ `inst`, the
    /// `vector<TypeOp *>` `TypeOp::registerInstructions` fills).  Indexed by
    /// op-code; `None` for the unused slots.  Empty until `build_instructions`.
    inst: Vec<Option<crate::typeop::TypeOpInfo>>,
    /// The p-code OpBehavior emulation table (C++ `TypeOp::behave`, the
    /// `OpBehavior *` `TypeOp::registerInstructions` attaches to each `TypeOp`).
    ///
    /// In the Rust port the metadata (`inst`, above) and the emulation behavior
    /// are split tables — the C++ `TypeOp` carries both; here the behavior table
    /// is built alongside `inst` by [`build_instructions`](Architecture::build_instructions)
    /// from `kuna_num::opbehavior::register_instructions`.  Drives the
    /// constant-folding `op->collapse()` (`RuleCollapseConstants`).  Indexed by
    /// op-code; empty until `build_instructions`.
    opbehaviors: Vec<Option<Rc<dyn kuna_num::opbehavior::OpBehavior>>>,

    /// The disassembly engine for this binary (C++ `translate`, a `Translate*`).
    ///
    /// Owned behind the [`EngineTranslate`] trait object (the
    /// `Architecture`↔translator boundary) rather than a concrete [`Sleigh`], so a
    /// ghidra-mode translator can replace `Sleigh` without `kuna-decomp` naming
    /// a ghidra-specific type (see `crate::engine_translate` /
    /// `docs/rust-port/ghidra-phase2-plan.md` §2.2).  The C++ `Architecture`
    /// is-a `AddrSpaceManager` and owns its `Translate`; here the manager lives
    /// inside the engine, reached through the trait's `manager*` accessors.
    /// Only `Sleigh` implements the trait today.
    translate: Box<dyn EngineTranslate>,

    /// (kuna) The `.sla` bytes [`crate::sleigh_arch::SleighArchitecture::build_translator`]
    /// decoded this engine from, kept so a decode-equivalent engine can be
    /// rebuilt elsewhere (see [`crate::kuna_decodekit::EngineRecipe`]). `None`
    /// for an `Architecture` whose engine was not built from local `.sla` bytes
    /// -- the ghidra-mode bridge, where there is nothing to rebuild from.
    decode_sla: Option<Arc<[u8]>>,
    /// (kuna) The active language's `.ldefs` `<truncate_space>` records, in
    /// ldefs order -- the second half of the rebuild instructions, recorded
    /// where `modify_spaces` applies them. `None` until that bootstrap step has
    /// run; an empty list is a valid, complete recipe for most languages.
    decode_truncations: Option<Arc<[(String, u32)]>>,
    /// (kuna) Every language the bootstrap's `.ldefs` scan found, by id: what
    /// decides whether a FID database built for another language applies here.
    /// Empty for an `Architecture` that was not bootstrapped from `.ldefs`.
    language_families: Arc<[(String, crate::kuna_langfamily::LanguageFamily)]>,
}

/// One active decompile drive, from [`Architecture::kuna_drive_scope`].
///
/// Dropping it leaves the scope; the depth is shared with the `Architecture`, so
/// an unwinding drive still balances the count.
pub(crate) struct KunaDriveScope {
    depth: std::rc::Rc<std::cell::Cell<u32>>,
}

impl Drop for KunaDriveScope {
    fn drop(&mut self) {
        self.depth.set(self.depth.get().saturating_sub(1));
    }
}

impl Architecture {
    /// These identifiers share the ordinary C namespace with program data.
    pub fn pipeline_register_names(&self) -> impl Iterator<Item = &String> {
        self.pipeline_registers.keys()
    }

    /// The shared storage type, independent of how a particular user reads it.
    pub fn pipeline_register_type(&self, name: &str) -> Option<&Rc<crate::dtype::Datatype>> {
        self.pipeline_registers.get(name)
    }

    /// (kuna) Record the `.sla` bytes this engine was decoded from.
    ///
    /// Called by the one construction path that has them
    /// ([`crate::sleigh_arch::SleighArchitecture::build_translator`]).
    pub fn set_decode_sla(&mut self, sla: Arc<[u8]>) {
        self.decode_sla = Some(sla);
    }

    /// (kuna) Record the active language's `.ldefs` space truncations, where
    /// `modify_spaces` applies them.
    pub fn set_decode_truncations(&mut self, truncations: Vec<(String, u32)>) {
        self.decode_truncations = Some(Arc::from(truncations));
    }

    /// (kuna) Record the `.ldefs` languages the bootstrap scanned.
    pub fn set_language_families(
        &mut self,
        families: Arc<[(String, crate::kuna_langfamily::LanguageFamily)]>,
    ) {
        self.language_families = families;
    }

    /// (kuna) The scanned `.ldefs` facts for language `id`, `None` when no
    /// scanned `.ldefs` defines it.
    pub fn language_family(&self, id: &str) -> Option<&crate::kuna_langfamily::LanguageFamily> {
        self.language_families.iter().find(|(known, _)| known == id).map(|(_, family)| family)
    }

    /// (kuna) Whether the bootstrap recorded any `.ldefs` languages.
    pub fn has_language_families(&self) -> bool {
        !self.language_families.is_empty()
    }

    /// (kuna) The instructions for rebuilding a decode-equivalent engine on
    /// another thread, or `None` when this architecture cannot supply them.
    ///
    /// `None` for an engine that is not a local `Sleigh` over decoded `.sla`
    /// bytes -- the ghidra-mode bridge decodes through an RPC, and there is no
    /// recipe that reproduces it.
    pub fn decode_recipe(&self) -> Option<crate::kuna_decodekit::EngineRecipe> {
        let sla = self.decode_sla.clone()?;
        let truncations = self.decode_truncations.clone()?;
        self.translate.as_sleigh()?;
        Some(crate::kuna_decodekit::EngineRecipe {
            archid: Arc::from(self.archid.as_str()),
            sla,
            truncations,
        })
    }
}

/// The memoized whole-`symboltab` derivations [`Architecture::build_arch_handle`]
/// attaches to every per-function [`ArchContext`].
///
/// Both are pure functions of the [`Database`], and re-deriving them is the
/// dominant per-function cost once the symbol table is large.  `generation` is
/// the [`Database::kuna_generation`] they were taken at; a mismatch means the
/// symbol table moved and both are stale.
#[derive(Default)]
struct SymbolSnapshots {
    generation: Option<u64>,
    global_query: Option<Rc<crate::context::GlobalQuery>>,
    callee_protos: Option<CalleeProtoSnapshot>,
}

/// Every declared callee's parked prototype, keyed by `(space index, entry
/// offset)` -- the [`ArchContext::callee_protos`](crate::context::ArchContext)
/// snapshot, shared rather than copied per function.
type CalleeProtoSnapshot = Rc<Vec<(int4, uintb, crate::fspec::PrototypePieces)>>;

impl Architecture {
    /// Construct an `Architecture` over an already-initialized disassembly
    /// engine (C++ `Architecture::Architecture` + the `restoreFromSpec` subsystem
    /// builds, condensed: the C++ ctor leaves the heavy subsystems null and
    /// `init`/`restoreFromSpec` fill them; this port takes a built `Translate`
    /// and constructs the subsystems whose deps exist).
    ///
    /// The `translate` must already be initialized (a `Sleigh` with a decoded
    /// `.sla`); the architecture borrows its `AddrSpaceManager` and the
    /// `getUniqueStart(INJECT)` tempbase for the injection library.
    pub fn new(archid: &str, translate: Sleigh) -> Architecture {
        // The standalone (SLEIGH) engine: box the concrete `Sleigh` into the
        // `EngineTranslate` boundary and share the construction with the ghidra-mode
        // path.  `EngineTranslate::manager()` / the provided
        // `Translate::get_unique_start` on the boxed `Sleigh` are the very calls
        // the former direct-`Sleigh` body made (`base().manager()` /
        // `get_unique_start`), so this delegation is behavior-identical for the
        // 675-datatest path.
        Architecture::from_engine_translate(archid, Box::new(translate))
    }

    /// Construct an `Architecture` over an already-initialized disassembly
    /// engine behind the [`EngineTranslate`] boundary — the shared body of
    /// [`Architecture::new`] (the standalone `Sleigh`) and the ghidra-mode
    /// bridge (`kuna-ghidra`'s query-backed `GhidraTranslate`, which
    /// `kuna-decomp` cannot name as a concrete type here — the whole reason the
    /// field is a trait object, see `crate::engine_translate`).
    ///
    /// The `translate` must already be initialized (spaces decoded,
    /// endianness/unique-base set); the architecture reads its space manager and
    /// `getUniqueStart(INJECT)` tempbase for the injection library, then builds
    /// the subsystems whose dependencies exist (the tail of C++
    /// `Architecture::init`/`restoreFromSpec` runs later, in
    /// [`init_post_engine`](Architecture::init_post_engine)).
    pub fn from_engine_translate(
        archid: &str,
        translate: Box<dyn EngineTranslate>,
    ) -> Architecture {
        // C++ PcodeInjectLibrarySleigh(g): tempbase = g->translate->getUniqueStart(INJECT).
        let inject_tempbase = translate.get_unique_start(UniqueLayout::INJECT);

        // C++ buildDatabase(store): create the symbol table + attach the global scope.
        // ScopeInternal sizes its per-space maps to numSpaces(); count before the
        // translate is moved into the struct (the manager accessor borrows it).
        let space_count = translate.manager().num_spaces();
        let mut symboltab = Database::new(true);
        symboltab
            .find_create_scope(0, "", None, space_count)
            .expect("buildDatabase: attach global scope");

        let mut arch = Architecture {
            archid: archid.to_string(),
            input_arm_isa_override: false,
            stated_kept_registers: Rc::default(),
            kept_at_calls: Rc::default(),
            arm_inventory_modes: Vec::new(),
            loader_entry_tracks: std::collections::BTreeMap::new(),
            stated_entry_registers: std::collections::BTreeMap::new(),
            assumed_entry_registers: kuna_sleigh::globalcontext::TrackedSet::new(),
            refuted_entry_registers: None,
            loader_mips_t9: None,
            loader_transfer_sites: Rc::default(),
            loader_mips_imports: Rc::default(),
            loader_call_imports: Rc::default(),
            loader_glibc_imports: Rc::default(),
            nullable_relocations: Rc::default(),
            nullable_literal_values: Rc::default(),
            mmio_field_masks: std::collections::BTreeMap::new(),
            stated_data_names: std::collections::BTreeMap::new(),
            pipeline_registers: std::collections::BTreeMap::new(),

            symbol_snapshots: RefCell::new(SymbolSnapshots::default()),
            kuna_snapshot_cache: std::env::var_os("KUNA_NO_SYMBOL_SNAPSHOT_CACHE").is_none(),
            load_options: crate::kuna_loadoptions::LoadOptions::in_force(),
            load_options_from_env: !crate::kuna_loadoptions::options_in_force(),

            decode_sla: None,
            decode_truncations: None,
            language_families: Arc::from([]),

            trim_recurse_max: 0,
            max_implied_ref: 0,
            max_term_duplication: 0,
            max_basetype_size: 0,
            min_funcsymbol_size: 1,
            max_jumptable_size: 0,
            aggressive_ext_trim: false,
            readonlypropagate: false,
            dynreloc_const: Rc::new(Vec::new()),
            plt_local: Rc::new(Vec::new()),
            litpool_const: Rc::new(Vec::new()),
            kuna_call_entries: Rc::default(),
            kuna_stated_stack: None,
            arm_pool_extents: Rc::new(Vec::new()),
            eh_sections: None,
            func_sizes: Rc::new(Vec::new()),
            globalref_ranges: Rc::new(Vec::new()),
            globalref_flash: Rc::new(Vec::new()),
            section_table: false,
            cstring_ranges: Rc::new(Vec::new()),
            cstring_const: false, // (kuna) option cstringconst; reset_defaults sets the shipped default
            infer_pointers: false,
            funcptr_align: 0,
            flowoptions: 0,
            max_instructions: 0,
            alias_block_level: 0,
            split_datatype_config: 0,
            analyze_for_loops: false,
            nan_ignore_all: false,
            nan_ignore_compare: false,
            loadersymbols_parsed: false,
            infer_ptr_spaces: Vec::new(),

            return_single: false,
            memset_recover: false,
            rodata_string: false, // (kuna) option rodatastring; reset_defaults sets the shipped default
            heap_rodata_string: true, // (kuna) option heaprodatastring; default on after datatest/speed/decbench GED sweep evidence
            ptrdepthcap: false, // (kuna) option ptrdepthcap; reset_defaults sets the shipped default
            ptr_ptr: false, // (kuna) option ptrptr; reset_defaults sets the shipped default
            frame_pointee: false, // (kuna) option framepointee; reset_defaults sets the shipped default
            call_target_type: false, // (kuna) option calltargettype; reset_defaults sets the shipped default
            float_globals: true, // (kuna) option floatglobals; reset_defaults sets the shipped default
            kuna_float_scan: None,
            kuna_function_bodies: Vec::new(),
            kuna_ppc32_pc_bodies: Vec::new(),
            kuna_ppc32_pc_calls: Vec::new(),
            kuna_seeded_entries: Vec::new(),
            kuna_float_globals: None,
            kuna_float_scan_batch: false,
            kuna_settle_caller_reads: false,
            kuna_call_returns: Vec::new(),
            kuna_raw_thumb_call_returns: Default::default(),
            raw_ppc32: None,
            bool_byte: true, // (kuna) option boolbyte; reset_defaults sets the shipped default
            arm_constant_shift: crate::p9_emit::kuna_armconstantshift::ConstShiftMode::Off,
            arm_shift_guard: crate::p9_emit::kuna_armshiftguard::ShiftGuardMode::Always, // (kuna) option armshiftguard; reset_defaults sets the shipped default
            range_test: crate::p9_emit::kuna_rangetest::RangeTestMode::Merged, // (kuna) option rangetest; reset_defaults sets the shipped default
            wrap_add: false,
            tasking_c: false,
            carmel_dynamic_ecfg: false,
            rust_array_zero: false,
            char_byte: true, // (kuna) option charbyte; reset_defaults sets the shipped default
            cast_arith: false, // (kuna) option castarith; reset_defaults sets the shipped default
            cast_index: false, // (kuna) option castindex; reset_defaults sets the shipped default
            char_ptr: false, // (kuna) option charptr; shipped off
            elem_ptr: false, // (kuna) option elemptr; reset_defaults sets the shipped default
            ptr_from_use: crate::p5_types::kuna_ptrfromuse::PtrFromUseMode::Off, // (kuna) option ptrfromuse; reset_defaults sets the shipped default
            protoorder: crate::kuna_protoorder::ProtoOrderMode::Off, // (kuna) option protoorder; reset_defaults sets the shipped default
            callbacktype: crate::kuna_callbacktype::CallbackTypeMode::Off, // (kuna) option callbacktype
            calleevote: crate::kuna_calleevote::CalleeVoteMode::Off, // (kuna) option calleevote
            caller_ptr: false, // (kuna) option callerptr
            vcall_this: false, // (kuna) option vcallthis; reset_defaults sets the shipped default
            callee_reginputs: true, // (kuna) option calleereginputs; default on, inert off x86-32 Windows
            callee_reginputs_auto: true, // (kuna) option calleereginputs `auto`, the default
            callee_reginputs_custom: false, // (kuna) option calleereginputs `custom`; reset_defaults sets the shipped default
            callee_reginputs_usercall: false, // (kuna) option calleereginputs `usercall`
            return_branch: false, // (kuna) option returnbranch; reset_defaults sets the shipped default
            v850_indirect_branch: false,
            int3_pad: crate::kuna_int3pad::Int3PadMode::Off, // (kuna) option int3pad; reset_defaults sets the shipped default
            x64_syscall: crate::kuna_x64syscall::X64SyscallMode::Off, // (kuna) option x64syscall; reset_defaults sets the shipped default
            fpu_emu: 0, // (kuna) option fpuemu; reset_defaults sets the shipped default (auto)
            fpu_emu_evidence: false,
            mz_dgroup_on: true,
            mz_dgroup: None,
            segment_defs: Vec::new(),
            syscall_regs: crate::kuna_syscallregs::SyscallRegsMode::Off, // (kuna) option syscallregs; reset_defaults sets the shipped default
            image_os_userland: false, // (kuna) a load-time fact; set by the console's `load file`
            horizon_svc: None,
            image_linux_elf: false, // (kuna) a load-time fact; set by the console's `load file`
            x86_dynamic_elf: false,
            image_apple: false, // (kuna) a load-time fact; set by the console's `load file`
            image_android: false, // (kuna) a load-time fact; set by the console's `load file`
            peb_names: crate::kuna_pebnames::PebNamesMode::Off, // (kuna) option pebnames; reset_defaults sets the shipped default
            struct_synth: crate::kuna_structsynth::StructSynthMode::Off, // (kuna) option structsynth; reset_defaults sets the shipped default
            struct_synth_shard: None,
            struct_merge: crate::kuna_structmerge::StructMergeMode::Off, // (kuna) option structmerge; reset_defaults sets the shipped default
            struct_headless: crate::kuna_structheadless::StructHeadlessMode::Off, // (kuna) option structheadless; reset_defaults sets the shipped default
            field_type: false, // (kuna) option fieldtype; reset_defaults sets the shipped default
            image_sdk_types: false,
            sdk_constants: None,
            sdk_prototype: None,
            wintypes_constants: false,
            image_windows_user: false, // (kuna) a load-time fact; set by the console's `load file`
            image_rich_header: false, // (kuna) likewise
            chkstk_darwin: false, // (kuna) option chkstkdarwin; reset_defaults sets the shipped default
            type_vote: false, // (kuna) option typevote; reset_defaults sets the shipped default
            tail_merge: false, // (kuna) option tailmerge; reset_defaults sets the shipped default
            tail_merge_split: false,
            tail_call_jumps: false,
            tail_call_tables: false, // (kuna) option tailcalljump; reset_defaults sets the shipped default
            tail_call_frame: false, // (kuna) option tailcallframe; reset_defaults sets the shipped default
            funcbound_flow: false, // (kuna) option funcboundflow; reset_defaults sets the shipped default
            mapped_flow_boundary_image: false,
            android_jni: false,
            android_calls: Rc::default(),
            overlap_branch: false, // (kuna) option overlapbranch; reset_defaults sets the shipped default
            remove_cleanup_code: false, // (kuna) option cleanupcode; reset_defaults sets the shipped default
            vararg_save: false, // (kuna) option varargsave; reset_defaults sets the shipped default
            linux_syscall: crate::kuna_linuxsyscall::LinuxSyscallMode::Off, // (kuna) option linuxsyscall; reset_defaults sets the shipped default
            msvc_str_append: false, // (kuna) option msvcstrappend; reset_defaults sets the shipped default
            switch_selector_guard: false, // (kuna) option switchselector; reset_defaults sets the shipped default
            lowered_switch_linear: false, // (kuna) option loweredswitch linear|all
            lowered_switch_tree: false, // (kuna) option loweredswitch tree|all
            lowered_switch_compiled: false, // (kuna) option loweredswitch auto; reset_defaults sets the shipped default
            sparc_struct_return: false,
            global_array_anchor: false,
            opaque_predicate: crate::kuna_opaquepredicate::OpaquePredicateMode::Off,
            ret_split_global: false,
            ret_split_limit: None,
            stack_addr_arg_trial: false,
            callee_filled_arg: false, // (kuna) option calleefilledarg; reset_defaults sets the shipped default
            copied_const: false, // (kuna) option copiedconst; reset_defaults sets the shipped default
            import_tested_arg: false, // (kuna) option importtestedarg; reset_defaults sets the shipped default
            be_join: crate::kuna_bejoin::BeJoinMode::Off, // (kuna) option bejoin; reset_defaults sets the shipped default
            be_join_pass: crate::kuna_bejoinpass::BeJoinPassMode::Off, // (kuna) option bejoinpass; reset_defaults sets the shipped default
            slot_barrier: crate::p3_dataflow::kuna_slotbarrier::SlotBarrierMode::Off, // (kuna) option slotbarrier; reset_defaults sets the shipped default
            octeon_effects: crate::kuna_octeoneffects::OcteonEffectsMode::Off, // (kuna) option octeoneffects; reset_defaults sets the shipped default
            octeon_upstream_inject: Vec::new(), // (kuna) set by init_userops_and_fixups on an Octeon language
            call_wide: false,
            kuna_mips_pairs: None,
            kuna_mips_pairs_painted: false,
            rust_abi: 0,        // (kuna) option rustabi; reset_defaults sets the shipped default
            rustc_stable_version: None,
            rustc_pieces_layout: false,
            rust_fmt_pieces_relro: None,
            rust_display_formatters: std::collections::BTreeMap::new(),
            rust_integer_formatters: std::collections::BTreeMap::new(),
            rust_str_display_formatters: std::collections::BTreeSet::new(),
            rust_string_writer_methods: std::collections::BTreeMap::new(),
            rust_fmt_write_relro: None,
            rust_io_writer_profiles: std::collections::BTreeMap::new(),
            rust_fmt_constructors: std::collections::BTreeMap::new(),
            source_lang_detected: Default::default(), // (kuna) a load-time fact; set by the console's `load file`
            go_chanrecv2: None,
            go_chanrecv_status_sites: Default::default(),
            source_lang_forced: None, // (kuna) option sourcelang; reset_defaults restores auto
            fat_str: 0, // (kuna) option fatstr; reset_defaults sets the shipped default (auto)
            go_morestack: 0, // (kuna) option gomorestack; reset_defaults sets the shipped default (auto)
            rust_probestack: crate::kuna_rustprobestack::RustProbestackMode::Off,
            go_bool: 0, // (kuna) option gobool; reset_defaults sets the shipped default (auto)
            go_write_barrier: 0, // (kuna) option gowritebarrier; reset_defaults sets the shipped default (auto)
            go_new_type: false, // (kuna) option gonewtype; reset_defaults sets the shipped default (on)
            ptrauth_trap: false, // (kuna) option ptrauthtrap; reset_defaults sets the shipped default (on)
            switch_modulo_bound: false,
            switch_extent: false, // (kuna) option switchextent; reset_defaults sets the shipped default (on)
            const_select_jump: crate::kuna_constselectjump::ConstSelectMode::Off,
            highslice_guard: false,
            switch_guard_bound: false,
            switch_shared_case: false,
            switch_multi_pred: false,
            unrolled_guard: false,
            jumptable_share_partial: true,
            dead_cascade: Some(crate::p3_dataflow::kuna_deadcascade::DEFAULT_PASSES),
            rulecache: true,
            stack_alias_deadstore: false,
            stack_views: false,
            stack_alloc: false,
            libc_names: false, // (kuna) option libcnames; reset_defaults sets the shipped default
            recover_array_stride: false,
            recover_lowered_switch: false,
            deobfuscate: crate::kuna_deobf::Selection::Only(Vec::new()), // (kuna) option deobfuscate; reset_defaults sets the shipped default
            mba: crate::kuna_mba::MbaMode::Off, // (kuna) option mba; reset_defaults sets the shipped default
            kuna_mba_withdrawn: false,
            deobf_bodies: std::collections::BTreeMap::new(),
            deobf_reported: false,
            devirt_vm_sections: None,
            nul_terminator: false,
            end_ptr_bound: true,
            cast_object: false, // (kuna) option castobject; reset_defaults sets the shipped default
            msvc_byval_decls: Rc::new(Default::default()),
            msvc_builders: Rc::new(Default::default()),
            arg_clobber: true, // (kuna) option argclobber; reset_defaults sets the shipped default
            arm_float_args: false, // (kuna) option armfloatargs
            arm_widened_models: std::cell::RefCell::new(Vec::new()),
            arm_float_library_prototypes: Vec::new(),
            arm_float_return: false, // (kuna) option armfloatreturn
            narrow_ext: crate::kuna_narrowext::NarrowExtMode::Off, // (kuna) option narrowext; reset_defaults sets the shipped default
            pass_through: true, // (kuna) option passthrough; reset_defaults sets the shipped default
            pass_through_imports: false, // (kuna) option passthrough `bodies` (the default); reset_defaults sets the shipped default
            mixed_tail_ret: false, // (kuna) option mixedtailret; reset_defaults sets the shipped default
            cache_return: true, // (kuna) option cachereturn; reset_defaults sets the shipped default
            readonly_calls: Some(crate::p3_dataflow::heritage::READONLY_CROSS_PRODUCT),
            persist_calls: Some(crate::p3_dataflow::heritage::PERSIST_CROSS_PRODUCT),
            narrow_args: true,
            narrow_args_callers: true,
            narrow_locals: true,
            narrow_ret: true,
            pair_leftover: true,
            narrow_signed: false,
            flag_width: true,
            vararg_shared_float: false,
            call_overlap: crate::kuna_calloverlap::LEVEL_OFF, // (kuna) option calloverlap; reset_defaults sets the shipped default
            spill_arg_trial: 0,
            index_alias_guard: 0, // (kuna) option indexaliasguard; reset_defaults sets the shipped default
            call_array_extent: false,
            stack_struct: false,
            array_extent: 0, // (kuna) option arrayextent; reset_defaults sets the shipped default
            counted_walk: false, // (kuna) option countedwalk; reset_defaults sets the shipped default
            array_size: 0, // (kuna) option arraysize; reset_defaults sets the shipped default
            devectorize_reduction: false, // (kuna) option devectorize (opt-in default-off)
            strlen_scan: false, // (kuna) option strlenscan; reset_defaults sets the shipped default
            div_steps: 0, // (kuna) option divsteps; reset_defaults sets the shipped default
            stdio_macro: false, // (kuna) option stdiomacro; reset_defaults sets the shipped default
            rep_string: false, // (kuna) option repstring; reset_defaults sets the shipped default
            rep_string_frame: false, // (kuna) option repstring frame; reset_defaults sets the shipped default
            string_calls: crate::kuna_stringcalls::StringCalls::Off, // (kuna) option stringcalls; reset_defaults sets the shipped default
            region_structure: true,
            guard_arm: crate::p8_structure::kuna_ifnoexit::GuardArmMode::Off, // (kuna) option guardarm; reset_defaults sets the shipped default
            loop_continue: true,
            nested_exit: false, // (kuna) option nestedexit; reset_defaults sets the shipped default
            loop_continue_record: false, // (kuna) option loopcontinue auto; reset_defaults sets the shipped default
            loop_continue_heads: false, // (kuna) option loopcontinue auto
            post_increment: true,
            loop_cond_hoist: crate::p8_structure::kuna_loopcond::LoopCondHoist::Off, // (kuna) option loopcondhoist; reset_defaults sets the shipped default
            region_loop_refine: false,
            region_edge_order: false,
            region_false_clause: false,
            outline_spec: String::new(),
            cond_fold: 0,
            cond_fold_chain: crate::p8_structure::kuna_fatalchain::ChainFold::Off,
            cond_stmts: -1,
            cond_stmts_nest: false,
            goto_reduce: crate::p8_structure::kuna_gotoreduce::GotoReduceMode::Off,
            flatten_ifelse: false,
            revert_cross_jumps: false,
            dedup_ite_tail: false,
            latch_join: false, // (kuna) option dedupitetail latch; reset_defaults sets the shipped default
            latch_thread: false, // (kuna) option dedupitetail thread
            latch_thread_inner: false, // (kuna) option dedupitetail threadall
            iteregion: false,
            iteregion_record: false,
            iteexpr: false, // (kuna) option iteexpr; reset_defaults sets the shipped default
            iteboolean: false,
            store_sink: false, // (kuna) option storesink; reset_defaults sets the shipped default
            param_copy_hoist: false,
            duplicate_shared_returns: false,
            duplicate_call_returns: false,
            returndup_record: false, // (kuna) option returndup auto; reset_defaults sets the shipped default
            returndup_triangle: false, // (kuna) option rettriangle; reset_defaults sets the shipped default
            exit_join: crate::p8_structure::kuna_exitjoin::ExitJoin::Off, // (kuna) option exitjoin; reset_defaults sets the shipped default
            exit_thread: false, // (kuna) option exitthread; reset_defaults sets the shipped default
            tail_form: None, // (kuna) option tailform; reset_defaults sets the shipped default
            ret_shape: crate::p8_structure::kuna_retshape::RetShapePolicy::off(), // (kuna) option returndup auto; reset_defaults sets the shipped default
            early_return: false,
            switch_return: false,
            recover_loop_break: false,
            fold_call_returns: false,
            mark_indirect_only: false,
            type_merge: crate::kuna_typemerge::TypeMerge::Evident,
            strip_stack_guard: false,
            stack_guard_fold: false,
            strip_msvc_stack_guard: true, // (kuna) option msvcstackguard; shape-gated on the MSVC /GS cookie
            go_bounds: true,
            rust_fmt: crate::kuna_rustfmt::RustFmtMode::On,
            strip_security_check: false,
            branch_flip: false,
            name_style_angr: false,
            name_style_ghidra: false,
            dedup_var_decls: false,
            signedness: crate::kuna_typeround::SignPolicy::Upstream, // (kuna) option signedness; reset_defaults sets the shipped default
            realtypes: false,
            ctypes: false, // (kuna) option ctypes; reset_defaults sets the shipped default
            voidtailreturn: false, // (kuna) option voidtailreturn; reset_defaults sets the shipped default
            tail_else: false, // (kuna) option tailelse; reset_defaults sets the shipped default
            ret_branch: false, // (kuna) option retbranch; reset_defaults sets the shipped default
            voidtailbreak: false, // (kuna) option voidtailreturn break; reset_defaults sets the shipped default
            switchmerge: false, // (kuna) option switchmerge; reset_defaults sets the shipped default
            loop_test: crate::p8_structure::kuna_looptest::LoopTestMode::Binary, // (kuna) option looptest; reset_defaults sets the shipped default
            for_step: crate::p8_structure::kuna_forstep::ForStep::Off, // (kuna) option forstep; reset_defaults sets the shipped default
            test_sink: false, // (kuna) option testsink; reset_defaults sets the shipped default
            thread_guard: false, // (kuna) option threadguard; reset_defaults sets the shipped default
            volatile_shape: false, // (kuna) option volatileshape; reset_defaults sets the shipped default
            head_sink: false, // (kuna) option headsink; reset_defaults sets the shipped default
            frameless_home: false, // (kuna) option framelesshome; reset_defaults sets the shipped default
            test_join: false, // (kuna) option testjoin; reset_defaults sets the shipped default
            test_join_entry: false, // (kuna) option testjoin entry; reset_defaults sets the shipped default
            test_step: false, // (kuna) option testsink step; reset_defaults sets the shipped default
            goto_next: false, // (kuna) option gotonext; reset_defaults sets the shipped default
            import_data: false,
            data_import_slots: std::collections::BTreeSet::new(),
            function_import_slots: std::collections::BTreeSet::new(),
            cast_implied: false, // (kuna) option castimplied; reset_defaults sets the shipped default
            cast_sign: false, // (kuna) option castsign; reset_defaults sets the shipped default
            unset_reads: false, // (kuna) option unsetreads; reset_defaults sets the shipped default
            signed_char: false, // (kuna) option signedchar; reset_defaults sets the shipped default
            cast_ternary: false, // (kuna) option castternary; reset_defaults sets the shipped default
            null_else: false, // (kuna) option nullelse; reset_defaults sets the shipped default
            call_ret_type: false, // (kuna) option callrettype; reset_defaults sets the shipped default
            cast_widen: crate::kuna_castwiden::CastWidenMode::Off, // (kuna) option castwiden; reset_defaults sets the shipped default
            cast_narrow: false, // (kuna) option castnarrow; reset_defaults sets the shipped default
            decl_order: crate::kuna_declorder::DeclOrder::Name, // (kuna) option declorder; reset_defaults sets the shipped default
            cortexmpriv: false, // (kuna) option cortexmpriv; reset_defaults sets the shipped default
            byte_store_width: false, // (kuna) option bytestorewidth; reset_defaults sets the shipped default
            bool_branch_keep: false, // (kuna) option boolbranch; reset_defaults sets the shipped default
            bool_ret: false, // (kuna) option boolbranch return; reset_defaults sets the shipped default
            flag_hoist: false, // (kuna) option flaghoist; reset_defaults sets the shipped default
            bool_ret_tree: false, // (kuna) option boolbranch tree; reset_defaults sets the shipped default
            tail_join: false, // (kuna) option tailjoin; reset_defaults sets the shipped default
            select_arith: crate::p9_emit::kuna_selectarith::SelectArith::Keep, // (kuna) option selectarith; reset_defaults sets the shipped default
            acle_intrinsics: false, // (kuna) option acleintrinsics; reset_defaults sets the shipped default
            cortexmpriv_inject: None, // (kuna) set by init_userops_and_fixups when the language declares the user-op
            present_lessequal: false,
            kuna_fn_budget: None,   // (kuna) decompile-all watchdog: no budget by default
            kuna_fn_deadline: None, // (kuna) set per drive from kuna_fn_budget
            kuna_callee_write_cache: std::collections::HashMap::new(),
            kuna_callkeep: Default::default(),
            kuna_wide: crate::kuna_bejoin::WideCache::default(),
            kuna_callwide: crate::p4_calls::kuna_callwide::ProofSlot::default(),
            kuna_outline_twins: None,
            kuna_outline_calls: Default::default(),
            kuna_callee_dead_cache: std::collections::HashMap::new(),
            kuna_carried_walks: std::collections::HashMap::new(),
            kuna_loopkeep_cache: std::collections::HashMap::new(),
            kuna_carmel_queues: None,
            kuna_callee_memory_cache: std::collections::HashMap::new(),
            kuna_swift_self_first_cache: std::collections::HashMap::new(),
            kuna_callee_forward_cache: std::collections::HashMap::new(),
            kuna_protoorder_types: std::collections::HashMap::new(),
            kuna_protoorder_variadic: std::collections::HashMap::new(),
            kuna_returned_outputs: std::collections::HashMap::new(),
            kuna_callee_parameters: std::collections::HashMap::new(),
            kuna_tail_callee_batch: false,
            kuna_vfp_variadic: RefCell::new(None),
            kuna_callee_reginputs: RefCell::new(std::collections::HashMap::new()),
            kuna_custom_reg_callers: Rc::new(std::collections::HashMap::new()),
            kuna_custom_reg_each: std::collections::HashMap::new(),
            kuna_custom_reg_models: Rc::new(std::collections::HashMap::new()),
            kuna_custom_reg_reads: std::collections::HashMap::new(),
            kuna_custom_reg_calls: std::collections::HashMap::new(),
            kuna_custom_reg_args: Default::default(),
            kuna_callee_purge: RefCell::new(crate::kuna_calleepurge::Cache::default()),
            kuna_calleeargs: true,
            kuna_retpop: false,
            kuna_callbacktype: crate::kuna_callbacktype::Ledger::default(),
            kuna_calleevote: crate::kuna_calleevote::Ledger::default(),
            kuna_structflow: crate::kuna_structflow::Ledger::default(),
            kuna_callerargs: crate::kuna_callerargs::Ledger::default(),
            kuna_locked_call_audit: false,
            kuna_callret_types: std::collections::HashMap::new(),
            kuna_narrowret: std::collections::HashMap::new(),
            kuna_callret_refused: std::collections::HashSet::new(),
            kuna_voidret: Default::default(),
            kuna_cycleargs: Default::default(),
            kuna_liveresults: Default::default(),
            kuna_callguards: Default::default(),
            kuna_terminalargs: Default::default(),
            kuna_gottailcall: Default::default(),
            kuna_elemptr: crate::kuna_elemptr::Ledger::default(),
            kuna_pending_name_recs: Vec::new(), // (ghidra Phase 4) staged per drive
            kuna_pending_dyn_recs: Vec::new(),  // (ghidra Phase 4) staged per drive
            kuna_pending_proto_model: None,     // (ghidra Phase 4) staged per drive
            kuna_prior_names: Default::default(),
            kuna_record_names: false,
            kuna_stdarg_clash: None,

            // Analysis-pass gates: placeholder values -- `Architecture::new` calls
            // `reset_defaults_internal()` below, the SINGLE source of every
            // effective default (the phases.d/ row's `default` mirrors it;
            // asserted equal by kuna_phases/tests.rs `live_value` parity).
            analysis_noreturn_known: false,
            analysis_libgccsigs: false,
            analysis_go_type_globals: false,
            analysis_libctypes: false,
            analysis_libctypes_glibc: false,
            analysis_wintypes: false,
            analysis_x86listingswitch: false,
            analysis_addrtakenentry: false,
            analysis_flowmode: false,
            analysis_flowmode_aftercall: false,
            analysis_elfmain: false,
            analysis_strings: false,
            analysis_widestrings: false,
            analysis_widestrings32: false,
            analysis_kernlog: false,
            analysis_entry_disc: false,
            analysis_eh_frame_full: false,
            analysis_unwindstarts: false,
            analysis_funcstart_patterns: false,
            analysis_armframes: true,
            analysis_armframes_full: false,
            analysis_cortexmvectors: false,
            analysis_ptrentry: false,
            analysis_poolentry: false,
            analysis_armwalkmode: false,
            analysis_ppc32picimports: Default::default(),
            ppc32_pic_imports: Default::default(),
            analysis_ifuncfpret: true, // (kuna) option ifuncfpret, default on (x86-64 IRELATIVE slots only)
            analysis_ppcapu: Default::default(),
            analysis_goabi: false, // (kuna) option goabi; reset_defaults sets the shipped default (auto)
            analysis_symbolnamechars: crate::kuna_symbolnamechars::NameChars::Off,
            analysis_dwarf: false,
            analysis_dwarf_lines: false,
            analysis_cvftrace: false,
            analysis_cvftrace_lines: false,
            analysis_godwarfsig: false,
            analysis_gostringargs: false,
            analysis_cppsig: crate::kuna_cppsig::CppSigMode::Off,
            msvcsig_import_slots: std::collections::BTreeSet::new(),
            noreturn_import_slots: std::collections::BTreeSet::new(),
            analysis_addrtable: false,
            analysis_operand_refs: false,
            analysis_formatstring: crate::kuna_formatstring::FormatStringMode::Off,
            format_call_overrides: std::collections::BTreeMap::new(),
            format_stack_args: std::rc::Rc::new(std::collections::BTreeMap::new()),
            elfmain_main_decl: None,
            stated_entries: Rc::default(),
            format_override_callpoints: std::collections::BTreeSet::new(),
            format_site_audit: None,
            format_site_discovery: None,
            kuna_callee_overrides: std::collections::BTreeMap::new(),
            kuna_loop_callee_owners: std::collections::BTreeSet::new(),
            kuna_declared_jumps: Default::default(),
            stated_jump_targets: Default::default(),
            runtime_code_relocation: true,
            format_vararg_abi: None, // (kuna) a load-time fact; set by the console's `load file`
            analysis_listing: false,
            analysis_fast_funcdisc: false,
            analysis_lazyfuncs: false,
            lazy_entry_starts: Rc::default(),
            analysis_noreturn_disc: false,
            analysis_noreturn_propagate: false,
            analysis_noreturn_reach: false,
            error_noreturn_callsites: Vec::new(),
            returning_names: std::collections::BTreeSet::new(),
            noreturn_refusals: std::collections::BTreeMap::new(),
            kuna_stack_probes: std::collections::BTreeSet::new(),
            dos_exit_sites: Vec::new(),
            kernel_bug_sites: Vec::new(),
            kernlog_literals: Rc::default(),
            analysis_fid: false,
            analysis_fid_strict: false,
            analysis_crtnames: false,
            analysis_crtbehave: false,
            analysis_flirt: false,
            analysis_rtti: false,
            analysis_vftableshape: false,
            analysis_itaniumrtti: false,
            itaniumrtti_types: false,
            analysis_jniregister: true,
            analysis_jnicalls: false,
            analysis_ndkbinder: true,
            analysis_panicloc: false,
            analysis_aif: crate::kuna_aif::AifMode::Off,
            analysis_aifpoolslide: true,
            analysis_tailcallentry: false,
            analysis_sizedend: false,
            analysis_calltable: false,
            analysis_stubbinds: false,
            analysis_regoffset_all: false,
            analysis_thunknames: false,
            analysis_objc: false,
            analysis_swiftmetadata: false,
            analysis_cfstrings: false,
            cfstrings_annotate: false,
            cfstring_entries: std::collections::BTreeSet::new(),
            analysis_blobs: false,
            blob_entries: Rc::default(),
            analysis_swifttypes: true,
            analysis_swifthelpers: true,
            loader_param_locks: std::collections::BTreeMap::new(),
            analysis_objcivars: true,
            analysis_swiftcall: true,
            analysis_swiftobjcthunk: true,
            analysis_valuewitness: true,
            loader_proto_models: Rc::default(),
            loader_input_hints: std::collections::BTreeMap::new(),
            loader_swift_abi: None,
            loader_vftables: None,
            loader_swift_enum_cases: Rc::default(),
            analysis_pdb: true,
            macho_arm64e: false,

            symboltab,
            remote_scope: None,
            options: OptionDatabase::new(),
            allacts: ActionDatabase::new(),
            restart_log: crate::kuna_restartlog::RestartLog::new(),
            userops: UserOpManage::new(),
            // sleigh_arch.cc:250: stringManager = new StringManagerUnicode(this,2048)
            string_manager: Rc::new(std::cell::RefCell::new(
                crate::stringmanage::StringManagerUnicode::new(2048),
            )),
            pcodeinjectlib: PcodeInjectLibrarySleigh::new(inject_tempbase),
            call_mechanisms: Rc::default(),
            call_mechanism_mode: crate::kuna_callmechanisms::CallMechanismMode::Off, // (kuna) option callmechanisms; reset_defaults sets the shipped default
            image_elfv1_toc: false, // (kuna) a load-time fact; set by the console's `load file`
            commentdb: CommentDatabase::new(),
            // C++ ctor leaves types/print/defaultfp null; init() fills them.
            types: Rc::new(TypeFactoryImpl::new()),
            print: PrintC::new(),
            proto_models: std::collections::BTreeMap::new(),
            declared_proto_models: std::collections::BTreeMap::new(),
            declared_proto_models_at: std::collections::BTreeMap::new(),
            explicit_proto_models_at: Default::default(),
            defaultfp: None,
            evalfp_current: None,
            evalfp_current_spec: None,
            default_return_addr: None,
            cspec_xml: None,
            cspec_char_unsigned: std::cell::Cell::new(false),
            compiler_spec_id: None,
            pspec_xml: None,
            aarch64_userop_lib: false,
            pspec_symbols: std::collections::HashMap::new(),
            coretypes_xml: None,
            split_records: Vec::new(),
            kuna_drive_depth: std::rc::Rc::new(std::cell::Cell::new(0)),
            lanerecords: Vec::new(),
            inst: Vec::new(),
            opbehaviors: Vec::new(),
            // The engine behind the `EngineTranslate` boundary: a boxed `Sleigh` on
            // the standalone path, a query-backed `GhidraTranslate` on the
            // ghidra-mode path (already boxed by the caller).
            translate,
        };
        // C++ ctor calls resetDefaultsInternal(); then sets min_funcsymbol_size=1
        // etc. (those one-offs are folded into resetDefaultsInternal's siblings
        // in the ctor; we set the ctor-only members and then run the reset).
        arch.reset_defaults_internal();
        arch.min_funcsymbol_size = 1; // C++ ctor: min_funcsymbol_size = 1
        arch.aggressive_ext_trim = false; // C++ ctor: aggressive_ext_trim = false
        arch.funcptr_align = 0; // C++ ctor: funcptr_align = 0
        arch
    }

    /// Reset default values for the options owned by `Architecture` (verbatim
    /// transcription of C++ `Architecture::resetDefaultsInternal`,
    /// `architecture.cc:1420`).  The kuna defaults follow DIV-2/DIV-3
    /// (`docs/divergences.md`).
    /// (kuna) The effective source language for this image: the per-run
    /// `option sourcelang` override when one is set, else the detected fact.
    pub fn source_lang(&self) -> crate::kuna_sourcelang::SourceLang {
        self.source_lang_forced.unwrap_or(self.source_lang_detected)
    }

    pub fn reset_defaults_internal(&mut self) {
        self.trim_recurse_max = 5;
        self.max_implied_ref = 2; // 2 is best, in specific cases a higher number might be good
        self.max_term_duplication = 2; // 2 and 3 (4) are reasonable
        self.max_basetype_size = 10; // Needs to be 8 or bigger
        self.flowoptions = flow_flags::error_toomanyinstructions;
        self.max_instructions = 100000;
        self.infer_pointers = true;
        self.return_single = false; // (kuna) default: upstream (join register pairs)
        self.memset_recover = true; // (kuna) DIV-2 default-on (GH-9230/1537)
        self.rodata_string = true; // (kuna) DIV-113 default-on: a read-only string block copy collapses to builtin_strncpy instead of the invalid-C partial-symbol slice assignments. Byte-identical (0/675) — the corpus carries no data symbols, so the covering-string-symbol guard never fires. Restore the slice assignments with `option rodatastring off`
        self.v850_indirect_branch = true; // (kuna) GH-8817: V850-gated in kuna_v850indbranch::applies, so inert on every other language
        self.int3_pad = crate::kuna_int3pad::Int3PadMode::Warn; // (kuna) DIV-128 default `warn`: ADDS A COMMENT ONLY. Names the `int3` pad control ran into, which x86 SLEIGH lifts to `intloc = swi(3); call [intloc]` and the printer renders as an ordinary indirect call. Shape-gated on a `swi` CALLOTHER with the 1-byte constant vector 3, so it is structurally inert wherever no `int3` is decoded and byte-identical on the datatest corpus (0/675); `option int3pad halt` also ends the flow at the pad, `option int3pad off` restores the unannotated rendering
        self.syscall_regs = crate::kuna_syscallregs::SyscallRegsMode::Auto; // (kuna) default `auto`: on an image the loader identified as an operating system's user-space program, the system call writes its result register and reads the number register and the leading argument registers the function writes on every path to it. Gated on that loader fact, which the XML bootstrap never sets, so it is structurally inert on the datatest corpus (0/675); `option syscallregs on` acts on any image, `off` restores the zero-effect CALLOTHER
        self.x64_syscall = crate::kuna_x64syscall::X64SyscallMode::On; // (kuna) default `on`: x86-64-gated; the bounded backward walk reads only the argument registers the block provably sets up, `abi` reads all six
        self.apply_segmentize();
        self.fpu_emu = crate::kuna_fpuemu::FpuEmuMode::Auto.as_u8(); // (kuna #1288) decode the 8087 emulator's INT 34h-3Dh as x87 where the loader found emulator code (MS-DOS executables); only x86-16.sla has the fpuEmu context bit, so every other input and every datatest is unchanged; `option fpuemu off` keeps the interrupts
        crate::kuna_fpuemu::apply(self);
        self.mz_dgroup_on = true; // (kuna #1288) an MS-DOS executable's functions start with DS holding the data segment its startup code loads; only the MZ loader states one, so every other input and every datatest is unchanged; `option mzdgroup off` leaves DS unknown
        crate::kuna_mzdgroup::apply(self);
        self.peb_names = crate::kuna_pebnames::PebNamesMode::Auto; // (kuna) DIV-175 default `auto`: TYPES ONLY. Types the Windows TEB segment base (`GS_OFFSET`/`FS_OFFSET`) as `TEB *teb` so PEB/TEB field reads render by name. Gated on a Windows compiler spec AND the loader's user-mode-PE fact, which the XML bootstrap never sets, so it is structurally inert on the datatest corpus (0/675); `option pebnames on` trusts the compiler spec alone, `off` restores the untyped register
        self.struct_synth = crate::kuna_structsynth::StructSynthMode::Locals; // (kuna) structsynth default `locals`: a pointer parameter, or a pointer a call returned, read at two or more constant offsets is declared `struct_N *` and the reads render as fields. Moves 0/675 datatest assertions; `option structsynth param` restores parameters only, `off` the raw offset arithmetic
        self.struct_merge = crate::kuna_structmerge::StructMergeMode::Off; // (kuna) structmerge default `off`: a freshly measured layout that agrees with a held record is answered with the union of the two, so a field one reader proved is kept for the others. Off because at the agreement floor two records that merely begin alike are indistinguishable; `option structmerge siblings` turns it on
        self.field_type = false; // (kuna) option fieldtype default-off: the flip moves which record the layout ledger shares between readers (fields-only layout precision .8713 -> .8693); docs/features/fieldtype/default-on-evaluation.md
        self.struct_headless = crate::kuna_structheadless::StructHeadlessMode::Any; // (kuna) structheadless default `any`: a parameter read at two or more constant offsets, none of them zero, is declared `struct_N *` with filler over the bytes before its first access; `closed` keeps it to functions whose callers are all known, `off` restores upstream
        self.chkstk_darwin = true; // (kuna) default-on, Darwin AArch64 only (`image_apple` and an AArch64 language): inert unless a call reaches `___chkstk_darwin`; 0/675 datatests
        self.type_vote = true; // (kuna) default-on: presentation only, types variables that would print undefinedN; signatures unchanged; 0/675 datatests
        self.tail_merge = true; // (kuna) default `on`: one call for the copies of a tail call that every path passes the same arguments; 675/675 datatests
        self.tail_merge_split = true;
        self.tail_call_jumps = true; // (kuna) DIV-13 default-on (angr tail-call recovery; per-test opt-out on Long double #1/#2)
        self.tail_call_tables = true; // (kuna) GH-781 default `tailcalljump on`: a veneer whose one destination is another function's entry is a tail call when the destination is outside a declared extent, or the callee's prototype is stated and its return value (if any) reaches a stated output. 0/675 byte-identical on the datatest corpus; `option tailcalljump direct` restores the flow into the destination
        self.tail_call_frame = true; // (kuna) DIV-109 default-on: REMOVES CODE. A direct jmp preceded by a teardown of exactly the entry block's frame is a tail call even when the callee was never discovered. Byte-identical (0/675) on the datatest corpus; restore the flow-into-the-callee decode with `option tailcallframe off`
        self.funcbound_flow = true; // (kuna) DIV-67 default-on: REMOVES CODE. Truncates a fall-through that reaches another known function's entry (a function ending in an unnamed static no-return `exit`/`abort`/`die()` wrapper) instead of decoding the next function's body into it. Byte-identical (0/675) on the datatest corpus; restore upstream flow-into-callee with `option funcboundflow off`
        self.overlap_branch = true; // (kuna) DIV-106 default-on: REMOVES CODE. Ends a conditional branch's fall-through in a halt when the branch's own target lies strictly inside that fall-through instruction's encoding (the anti-disassembly junk-lead-byte overlap), instead of letting the bogus decode swallow the target and desynchronise the stream. Two real instruction starts cannot sit at `next` and strictly inside `next`, so the trigger never matches well-formed code and is byte-identical (0/675) on the datatest corpus; restore the fall-through-wins decode with `option overlapbranch off`
        self.vararg_save = true; // (kuna) option varargsave default-on: fold the x86-64 System V variadic register-save prologue; inert on every other target
        self.remove_cleanup_code = true; // (kuna) DIV-81 default-on: REMOVES CODE. Deletes the Rust drop/deallocate call sites (`core::ptr::drop_in_place`, `Drop::drop`, `alloc::raw_vec::RawVecInner::deallocate`, `__rust_dealloc`) and the argument setup that only feeds them. Structurally inert outside a Rust binary (no C ELF resolves a call to one of those names), so byte-identical (0/675) on the datatest corpus; keep the drop glue with `option cleanupcode off`
        self.switch_selector_guard = false; // (kuna) option switchselector, default-off: re-rolling a parameter-dispatch cascade into a switch is the better default; ON narrows `loweredswitch` to cascades whose selector the function itself computes
        self.msvc_str_append = false; // (kuna) option msvcstrappend, default-off: it deletes the inlined fast path's stores and renames the grow call, and no MSVC C++ corpus in the tree can measure it
        self.linux_syscall = crate::kuna_linuxsyscall::LinuxSyscallMode::Auto; // (kuna) default `auto`: name an x86 `int 0x80` only on an image the loader identified as a Linux ELF; `on` acts on any x86 image, `off` keeps the swi() call
        self.opaque_predicate = crate::kuna_opaquepredicate::OpaquePredicateMode::Auto;
        self.sparc_struct_return = true; // (kuna) GH-6882: gated on the SPARC-only IllegalInstructionTrap user-op, so inert on every other language
        self.ret_split_global = true; // (kuna) DIV-PENDING default-on: a shared RETURN block that stores to GLOBALS is not the bare epilogue `ActionReturnSplit::isSplittable` assumes, so it is no longer cloned into every predecessor. One-directional (it can only decline a split) and byte-identical (0/675) on the datatest corpus; restore the upstream predicate with `option retsplitglobal off`
        self.ret_split_limit = Some(crate::p8_structure::kuna_retsplitlimit::DEFAULT_LIMIT); // (kuna) GH-1034 default-on: a return block whose split would clone more than 2^20 ops keeps its gotos
        self.stack_addr_arg_trial = false;
        self.copied_const = true; // (kuna) option copiedconst default-on: a constant an undeclared import takes in two argument registers is an argument in the later one
        self.import_tested_arg = false; // (kuna) option importtestedarg default-off: on x86-64, a call to an undeclared ELF import that recovered no argument keeps the leading registers the caller only tests and passes; a compiler also keeps test-only values there, so it can invent arguments
        self.callee_filled_arg = true; // (kuna) option calleefilledarg default-on: at an objc_msgSend$<sel> selector stub, a definitely-unused argument register the stub writes before reading is no parameter slot, so the positional rule does not end the list there; inert outside Objective-C (0/675)
        self.be_join = crate::kuna_bejoin::BeJoinMode::Callers; // (kuna) option bejoin default `callers` (#904): a big-endian or AVR pair joins high word first, as the ABI returns it, only where the instructions prove one wide value (a sign or zero extension, a product's halves made apart, two adjacent loads, a proven callee's pair) or a caller reads the second register after the call; `evidence` drops the callers, `on` is the instruction-shape guess, which also reads an int over the high half of a 64-bit temporary as that long long
        self.slot_barrier = crate::p3_dataflow::kuna_slotbarrier::SlotBarrierMode::Poll; // (kuna) option slotbarrier default `poll` (0/675)
        self.octeon_effects = crate::kuna_octeoneffects::OcteonEffectsMode::Atomic; // (kuna) option octeoneffects default `atomic` (0/675)
        self.be_join_pass = crate::kuna_bejoinpass::BeJoinPassMode::Whole; // (kuna) option bejoinpass default `whole` (#904): a pair a call hands back untouched joins in the order of its proven side, and an unproven function handing back a proven callee's pair returns the callee's whole value
        self.call_wide = false;
        self.kuna_callwide.clear();
        self.rust_abi = crate::kuna_rustabi::RustAbiMode::Auto.as_u8(); // (kuna) option rustabi default `auto`: acts only on an image the loader detected as rustc-produced
        self.source_lang_forced = None; // (kuna) option sourcelang default auto; the detected fact survives resets
        self.fat_str = crate::kuna_fatstr::FatStrMode::Auto.as_u8(); // (kuna) bounded (ptr,len) literals on Rust/Go images
        self.go_morestack = crate::kuna_gomorestack::GoMorestackMode::Auto.as_u8(); // (kuna) fold the Go entry guard on Go images
        self.rust_probestack = crate::kuna_rustprobestack::RustProbestackMode::Off;
        self.go_bool = crate::kuna_gobool::GoBoolMode::Auto.as_u8(); // (kuna) narrow Go boolean returns on Go images
        self.go_write_barrier = crate::kuna_gowritebarrier::GoWriteBarrierMode::Auto.as_u8(); // (kuna) fold the Go write barrier on Go images
        self.go_new_type = true; // (kuna) type runtime.newobject results from their descriptors on Go images
        self.ptrauth_trap = true; // (kuna) drop arm64e pointer-auth failure checks; inert unless a brk #0xc47x trap's guard is the return-address bit test, 0/675 datatests
        self.switch_modulo_bound = false; // (kuna) default: upstream byte-identical (GH-9191)
        self.switch_extent = true; // (kuna) a table with no range check ends at the function's next table; inert where a guard bounds it, 0/675 datatests
        self.const_select_jump = crate::kuna_constselectjump::ConstSelectMode::Reentry; // (kuna) option constselectjump default `reentry`: only a single-target jump its own target code re-enters with another local constant; 0/675 datatest assertions move
        self.highslice_guard = false;
        self.switch_guard_bound = false; // (kuna) default: upstream byte-identical (angr opt-in)
        self.switch_shared_case = true; // (kuna) DIV-14 default-on (angr loop-carried-guard PIC switch recovery; slower on the functions it recovers, kept on for quality; 0/675 byte-identical)
        self.switch_multi_pred = true; // (kuna) DIV-13 default-on (angr multi-predecessor unrolled-guard jump-table; 0/675 ablation)
        self.unrolled_guard = false; // (kuna) default: upstream byte-identical (angr opt-in)
        self.jumptable_share_partial = true; // (kuna) DIV: the upstream stageJumpTable shape
        self.dead_cascade = Some(crate::p3_dataflow::kuna_deadcascade::DEFAULT_PASSES);
        self.rulecache = true;
        self.stack_views = false;
        self.stack_alloc = false;
        self.libc_names = true; // (kuna) option libcnames default-on; `option libcnames off` keeps every local's `vN` name
        self.stack_alias_deadstore = false; // (kuna) default: upstream byte-identical (GH-8500)
        self.recover_array_stride = true; // (kuna) DIV-3 default-on (GH-8724)
        self.recover_lowered_switch = true; // (kuna) default-on (angr port)
        self.deobfuscate = crate::kuna_deobf::Selection::Auto; // (kuna) option deobfuscate default auto: each technique acts where it detects its obfuscation
        self.mba = crate::kuna_mba::MbaMode::Auto; // (kuna) option mba default auto: opt-in, runs only where the deobfuscate list names mba or devirtualize
        self.lowered_switch_linear = false; // (kuna) `loweredswitch linear` is opt-in: a linear chain also reads as a hand-written if/else-if
        self.lowered_switch_tree = false; // (kuna) `loweredswitch tree` is opt-in: the 16-case cap is the structurer's fail-safe
        self.lowered_switch_compiled = true; // (kuna) `loweredswitch auto` default: in unoptimized functions the compiled test layout decides switch vs if-chain
        self.cast_object = true; // (kuna) option castobject default-on: a stack local whose address only fills declared int * parameters, whose readers agree, is declared int; evidence in docs/features/castobject/default-on-evaluation.md
        self.end_ptr_bound = true; // (kuna) DIV-177 default-on: a pointer walk's end bound renders on its own buffer (0/675 ablation)
        self.call_mechanism_mode = crate::kuna_callmechanisms::CallMechanismMode::Auto; // (kuna) option callmechanisms default `auto`: the PPC64 cspecs' uponreturn stores r2Save at 0x28(r1), the TOC save slot only under ELFv1, so on an image whose ELFv1 function descriptors the loader validated (a linked image's or an object's .opd) a return payload is installed only at a call whose next instruction reloads the slot it stores. Gated on that loader fact, which the XML bootstrap never sets, so it is structurally inert on the datatest corpus (0/675); `on` installs them on any image, `off` on none
        self.readonly_calls = Some(crate::p3_dataflow::heritage::READONLY_CROSS_PRODUCT);
        self.persist_calls = Some(crate::p3_dataflow::heritage::PERSIST_CROSS_PRODUCT);
        self.narrow_args_callers = true; // (kuna) option narrowargs default `callers`: also narrow a 32-bit ARM parameter every caller of a closed function passes narrow, one of them extending it itself
        self.narrow_args = true; // (kuna) option narrowargs default-on: a register parameter whose uses read only its low 1, 2 or 4 bytes is declared that wide, and a callee's stated narrow parameter caps how much of the argument its callers consume (0/675 datatests)
        self.narrow_signed = false; // (kuna) option regsigned default-off: rebuilding a sign-extended register-local web at its low 1, 2 or 4 bytes moves decbench type_match by +0 to +4 perfect functions and adds casts elsewhere
        self.narrow_locals = true; // (kuna) option regnarrow default-on: a register-local web whose values the nonzero-bit analysis proves fit a low 1, 2 or 4 bytes, entered only through zero extensions, masks, constants and copies, is rebuilt at that width
        self.flag_width = true; // (kuna) option flagwidth default-on: a 0/1 flag kept in a byte-addressable register and tested at 32 bits or wider is not rebuilt as a one-bit bool
        self.pair_leftover = true; // (kuna) option pairleftover default-on
        self.narrow_ret = true; // (kuna) option narrowret default-on: a call to a callee that returns a narrow value zero-extended reads that value
        self.vararg_shared_float = false; // (kuna) default-off: the register-choice reading holds only for -O0 code (post-RA scheduling defeats it at -O1+)
        self.call_overlap = crate::kuna_calloverlap::LEVEL_AUTO;
        self.spill_arg_trial = crate::p4_calls::kuna_spillargtrial::LEVEL_SIBLING; // (kuna) option spillargtrial default `sibling`: every STORE still rejects a trial, and a call through a pointer takes back the spilled argument every other call through that pointer passes
        self.index_alias_guard = crate::p3_dataflow::kuna_indexaliasguard::LEVEL_GLOBAL; // (kuna) DIV-147 restored upstream Heritage::guardLoads (heritage.cc:1570), which kuna shipped behind a hard-coded highPtrPossible == false; default `global` adds guardStores' INDIRECT on a global at each STORE into its space and a LOAD guard COPY of a global at each LOAD that may read it (0/675 datatest); `load` drops both, `off` drops all, `full` adds upstream guardStores
        self.call_array_extent = false;
        self.stack_struct = false;
        self.counted_walk = false; // (kuna) countedwalk default-off: a count clamped to more than the array holds can take in the locals after it
        self.array_extent = crate::p6_variables::kuna_arrayextent::LEVEL_ON; // (kuna) GH-867 default-on: an indexed stack array covers the slots its known-bits bound reaches and, unbounded, the contiguous write-only slots after it (0/675 datatest)
        self.array_size = crate::p6_variables::kuna_arraysize::LEVEL_ON; // (kuna) option arraysize default-on: an escaped stack buffer ends at the byte count a library call states for it when that count lies within the alignment padding below the gap (0/675 datatest)
        self.region_structure = true; // (kuna) DIV-12 default-on (region-based Phoenix/SAILR structurer; primary structuring path, falls back to CollapseStructure on irreducible code)
        self.loop_continue = true;
        self.nested_exit = true; // (kuna) option nestedexit default `on`
        self.loop_continue_record = true; // (kuna) `loopcontinue auto` default: in unoptimized functions the recorded jump statements keep their tests apart
        self.loop_continue_heads = true; // (kuna) `loopcontinue auto` default: tests into a loop head too
        self.post_increment = true;
        self.region_loop_refine = true; // (kuna) DIV-13 default-on (region structurer multi-exit/irreducible loop-successor refinement; 0/675 ablation)
        self.region_edge_order = false; // (kuna) SAILR P2 default-OFF opt-in (H2 post-dominator + dominance-tiered edge-virtualization ordering; only reorders which goto is chosen when virtualizing, so OFF is byte-identical)
        self.region_false_clause = false; // (kuna) regionfalseclause default-OFF opt-in (Ghidra ruleBlockIf i==0 false-clause fold; moves nested chain/loop pinning when on)
        self.outline_spec = String::new(); // (kuna) default-OFF opt-in (excise a supplied single-entry region into a synthesized pseudofunction call; destructive, and inert with no region supplied)
        self.cond_stmts = crate::p8_structure::kuna_condstmts::DEFAULT_CAP; // (kuna) condstmts default-on: a folded condition operand prints at most 3 statements before its test (0/675 ablation)
        self.cond_stmts_nest = true; // (kuna) condstmts default `nest`: a call statement ahead of a nesting && operand's test declines the fold
        self.cond_fold_chain = crate::p8_structure::kuna_fatalchain::ChainFold::Auto; // (kuna) condfold default `auto`: a chain of tests into one no-return call folds into one condition, and in an optimized function a chain into any block it alone enters
        self.cond_fold = 0; // (kuna) default-OFF opt-in (angr Phoenix MultiStatementExpression short-circuit relaxation: fold `A || B` across a sibling carrying a bounded prefix, rendered as a comma expression; OFF is byte-identical)
        self.goto_reduce = crate::p8_structure::kuna_gotoreduce::GotoReduceMode::Auto; // (kuna) gotoreduce default `auto`: `on` (call-free return tails and return tails with a call), except an unoptimized function keeps the gotos to its labels
        self.flatten_ifelse = true; // (kuna) DIV-13 default-on (angr IfElseFlattener; 0/675 ablation)
        self.revert_cross_jumps = true; // (kuna) DIV-13 default-on (angr SAILR CrossJumpReverter; 0/675 ablation)
        self.dedup_ite_tail = true; // (kuna) DIV-13 default-on (angr structurer ITE region-dedup — merge duplicated if/else tails; 0/675 ablation)
        self.latch_join = true; // (kuna) option dedupitetail default `latch`: join loop latches the compiler copied into each path (kuna_latchjoin)
        self.latch_thread = true; // (kuna) option dedupitetail default `thread`: put back a latch test the compiler threaded past (kuna_latchthread)
        self.latch_thread_inner = false; // (kuna) `thread` leaves a skipping latch that closes an inner loop alone (`threadall` threads it too)
        self.iteregion_record = true; // (kuna) `iteregion auto` default: the recorded conditional values decide unoptimized functions
        self.iteregion = true; // (kuna) DIV-17 default-on (angr ITERegionConverter: assignment-diamond -> `?:` ternary, decbench F5). Per-test opt-out (`option iteregion off`) on the datatests it changes keeps the corpus byte-identical.
        self.iteexpr = true; // (kuna) computed-arm ?: extension: runtime choice, default-on (decbench corpus net-positive).
        self.store_sink = true; // (kuna) option storesink default-on: a select whose only reader is a store the function returns after prints as that store in both arms
        self.iteboolean = true; // (kuna) DIV-51 default-on (short-circuit 0/1 select -> boolean assignment; 0/675 ablation). Per-test opt-out (`option iteboolean off`) on the one stage test it changes keeps the corpus byte-identical.
        self.tail_form = Some(crate::p8_structure::kuna_tailform::TailFormPolicy::shipped()); // (kuna) option tailform default `model`
        self.loop_cond_hoist = crate::p8_structure::kuna_loopcond::LoopCondHoist::On; // (kuna) option loopcondhoist default `on`: the loop's condition is its exit, read from the layout in functions `kuna_unoptimized` calls unoptimized; `auto` keeps the structurer's choice in optimized ones
        self.guard_arm = crate::p8_structure::kuna_ifnoexit::GuardArmMode::Auto; // (kuna) option guardarm default `auto`: the layout tie-break only in functions `kuna_unoptimized` calls unoptimized; `option guardarm off` restores out-index order everywhere
        self.exit_join = crate::p8_structure::kuna_exitjoin::ExitJoin::On; // (kuna) option exitjoin default `on`: a loop whose exits all end the function keeps one return block for them
        self.exit_thread = true; // (kuna) option exitthread default-on: a loop exit the compiler sent past the code after the loop, or into its own copy of it, goes back through that code
        self.returndup_triangle = false; // (kuna) option rettriangle default-off: decbench sample O0 -163 GED / +56 perfect, O2 +60 GED / +1 perfect; on in the aggressive preset
        self.duplicate_shared_returns = true; // (kuna) DIV-54 default-on, superseding the DIV-18 revert (angr SAILR gotoless ReturnDuplicatorHigh). The -976 GED-perfect regression that reverted it was measured before #137 added the const-return gate (`returndup_is_const_ret`); re-ablated on 52,862 decbench functions the selective pass is +417 GED-perfect / -7,756 aggregate GED, net-positive in every one of nine tested partitions. Per-test opt-out (`option returndup off`) on the datatests it changes keeps the corpus byte-identical.
        self.duplicate_call_returns = false; // (kuna) `returndup calls` is opt-in: the merged call is often the source's own ternary argument
        self.returndup_record = true; // (kuna) `returndup auto` default: in unoptimized functions the recorded return statements decide the splits
        self.ret_shape.on = true; // (kuna) `returndup auto` default: in optimized functions adjacent guards fold and merged returns split per arm
        self.ret_shape.guard_fold = true; // (kuna) option guardfold default-on: a guard whose limit test first computes its operand joins the identical-return guard before it
        self.ret_shape.arms_partial = true; // (kuna) option retarms default-on: a merged return splits per arm beside one one-block if that keeps it
        self.ret_shape.err_tail = true; // (kuna) option errtail default-on: a cross-jumped `free(p); return 0;` tail splits back into one per guard in optimized functions
        self.ret_shape.arm_tail = true; // (kuna) option armtail default-on: in optimized functions a nested block's last constant guard wraps the statements after it
        self.early_return = true; // (kuna) DIV-23 default-on (angr SAILR ReturnDuplicatorHigh PER-EDGE const-guard early-return hoisting: peel only the CONSTANT arm of a mixed return phi). The const-only narrowing of returndup that returndup's whole-block gate cannot reach; unlike broad returndup (DIV-18, -976 regression), the decbench ablation measured this NET-POSITIVE (+47 perfect matches, -576 summed GED, 158:54 improved:regressed across 508 sailr binaries) because it only recovers genuine source early-return guards. Per-test opt-out (`option earlyreturn off`) on the datatests it changes keeps the corpus byte-identical.
        self.switch_return = true; // (kuna) DIV-25 default-on. The continuation of earlyreturn (DIV-23) to WIDE multi-way switch-phi returns (`switch { case: v=K; break; } return v` above earlyreturn's 16-in-edge cap -> per-case `return K`); same per-edge const-peel machinery so it inherits earlyreturn's safety (peels only CONSTANT arms, so it cannot cause returndup's variable-return regression). The decbench ablation of the wide-switch delta on top of default earlyreturn-on measured NET-POSITIVE (+2 perfect matches, -107 summed GED, 3:0 improved:regressed across 17 sailr binaries, zero regressions). Per-test opt-out (`option switchreturn off`) on the datatests it changes keeps the corpus byte-identical.
        self.recover_loop_break = true; // (kuna) DIV-10 default-on (angr break/continue recovery; scopeBreak port)
        self.fold_call_returns = true; // (kuna) DIV-14 default-on (angr call-return folding; per-test opt-out on the datatests it changes)
        self.go_bounds = true;
        self.rust_fmt = crate::kuna_rustfmt::RustFmtMode::On;
        self.strip_security_check = true; // (kuna) DIV-82 default-on: REMOVES CODE (strips rustc's bounds/slice/divide-by-zero panic branches, the SEFCOM Oxidizer SecurityCheckRemover port). Name-triggered on seven Rust-only `core::panicking`/`core::slice::index`/`core::str` helpers, so it is structurally inert on a C binary: 0/675 datatests and 0 changed lines over the C fixtures
        self.strip_stack_guard = true; // (kuna) DIV-14 default-on: REMOVES CODE (strips the -fstack-protector canary epilogue). Per-test opt-out (`option stackguard off`) on the 2 Partial-splitting datatests keeps the corpus byte-identical
        self.stack_guard_fold = false; // (kuna) `option stackguard fold`: native TLS-base folding; off unless selected
        self.branch_flip = true; // (kuna) DIV-13 default-on (angr negated-guard branch flipping; per-test opt-out on the datatests it changes)
        self.name_style_angr = true; // (kuna) default-on: angr-style default naming
        self.dedup_var_decls = true; // (kuna) DIV-7 default-on: collapse duplicate local decls (angr)
        self.signedness = crate::kuna_typeround::SignPolicy::Auto; // (kuna) default `auto`: a declaration is re-signed only when every signedness-sensitive reader of the value agrees, which makes each surviving cast on it a no-op and leaves every other token byte-identical. 0/675 datatests and PARITY OK on stages; `option signedness upstream` restores the declaration type inference produced
        self.realtypes = true; // (kuna) DIV-6 default-on: real C types for unknowns
        self.ctypes = false; // (kuna) DIV-75: default-OFF in the catalog because the datatest corpus pins `int4`/`float8` spellings in 42 assertions; ON in the `aggressive` and `fast` presets and at every `auto` size, so valid C is the default RENDERING everywhere a real binary is decompiled
        self.goto_next = true; // (kuna) option gotonext default-on: upstream BlockGoto::gotoPrints; only the spelling of a jump changes; 0/675 datatests
        self.voidtailreturn = true; // (kuna) option voidtailreturn default-on (DIV-98); `option voidtailreturn off` restores the trailing `return;`
        self.tail_else = true; // (kuna) option tailelse default `on`
        self.ret_branch = true; // (kuna) option retbranch default on: only unoptimized functions take it
        self.voidtailbreak = true; // (kuna) option voidtailreturn default `break`: a bare `return;` inside the loop a void function ends with prints as `break;`; `option voidtailreturn on` keeps the `return;`
        self.switchmerge = true; // (kuna) option switchmerge default-on; `option switchmerge off` prints every jump-table arm of every nested switch
        self.test_sink = true; // (kuna) option testsink default-on: a loop latch's statements run ahead of the exit test in front of them when that is exact
        self.thread_guard = true; // (kuna) option threadguard default-on: a guard skip edge threaded past the post-loop test goes back through it when that is exact
        self.volatile_shape = true; // (kuna) option volatileshape default-on: the shaping passes read a volatile read or write as a load or store, not a call
        self.head_sink = true; // (kuna) option headsink default-on: a loop latch statement the loop entry also ends with runs once at the loop top when that is exact
        self.frameless_home = true; // (kuna) option framelesshome default-on: a value homed in the frame of a function with no frame pointer calls it unoptimized
        self.test_join = true; // (kuna) option testjoin default-on: two copies of a conditional test the compiler duplicated join into one block
        self.test_join_entry = true; // (kuna) option testjoin default `entry`: a loop entered at its test through a jump has one entry
        self.test_step = true; // (kuna) option testsink default `step`: a single-exit loop's latch test of a counter before its step tests the stepped value
        self.loop_test = crate::p8_structure::kuna_looptest::LoopTestMode::Proven; // (kuna) option looptest default `proven`; `option looptest binary` prints every loop where the binary tests it
        self.for_step = crate::p8_structure::kuna_forstep::ForStep::Wide; // (kuna) option forstep default `wide`: a top-tested loop's exact step scheduled ahead of the rest of the body prints as the `for` update, also when the body reads the stepped value, the step goes through a temporary, or an exit that never reads the variable follows it; `option forstep mid` keeps the narrower rule, `off` prints `while`
        self.import_data = true; // (kuna) option importdata default-on; `option importdata off` keeps the `*dat_<slot>` dereference
        self.cast_implied = true; // (kuna) option castimplied default-on: leaves out only a value-preserving integer conversion C performs itself (argument to a type-locked parameter, assignment to a local or parameter declared that spelling, return, or under another conversion); 1/675 datatest assertion moved (Union #26, the intended form, pinned to upstream by a per-test opt-out), 10 stage assertions moved to the new form, speed within budget; docs/features/castimplied/default-on-evaluation.md
        self.cast_sign = true; // (kuna) option castsign default-on: a frame local or pointer index only ever compared signed, never an operand of + - * <<, and never met by a top-bit constant in == != & | ^, is declared signed; 0/675 datatest assertions and 0 stage assertions moved, test-cli unchanged, the 444-slice typesweep identical, casts 38,703 -> 38,602 on the census corpus, 41 functions fewer and 0 more; docs/features/castsign/default-on-evaluation.md
        self.unset_reads = true; // (kuna) option unsetreads default-on: one header line, no other text changes
        self.signed_char = true; // (kuna) option signedchar default-on, unsigned-char targets only (AArch64 and 32-bit ARM except Apple and Windows, PowerPC except Mac OS X and Windows, RISC-V, a cspec <char_type signed="false"/>): print-time; 0/675 datatest assertions and 0 stage assertions moved, output off target byte-identical
        self.cast_ternary = true; // (kuna) option castternary default-on (provisional; see docs/features/castternary)
        self.null_else = true; // (kuna) option nullelse default-on: a null default set before a test in an optimized function prints as the test's else arm
        self.call_ret_type = true; // (kuna) option callrettype default-on: a call's result takes the return type its callee stated earlier in a callee-first run; 0/675 datatest assertions and 0 stage assertions moved (single-function surfaces state nothing), one test-cli probe moved to the intended form, the 444-slice typesweep +6 perfect and 0 lost, casts 35,588 -> 34,808 on the census corpus (393 functions fewer, 25 more); docs/features/callrettype/default-on-evaluation.md
        self.cast_widen = crate::kuna_castwiden::CastWidenMode::Literal; // (kuna) option castwiden default `literal`: a 64-bit widening C's usual arithmetic or assignment conversion performs prints no cast, and an 8-byte literal beside one prints its L/UL suffix; 5/675 datatest assertions (upstream's pinned form) opt out per test, 18 stage assertions of other options moved to the new form, 444-slice typesweep identical, casts 35,588 -> 34,062 on the castbench shared set with 0 functions more; docs/features/castwiden/default-on-evaluation.md
        self.cast_narrow = true; // (kuna) option castnarrow default-on: leaves out only an integer truncation or sign change that an assignment, store, trusted argument or return of exactly the cast's type performs itself
        self.decl_order = crate::kuna_declorder::DeclOrder::Natural; // (kuna) option declorder default `natural`: locals declare v1, v2, ..., v10; only the order of declaration lines moves, 0/675 datatest assertions
        self.stdio_macro = true; // (kuna) option stdiomacro default-on: glibc's inlined putc_unlocked/getc_unlocked fast paths print as the call
        self.strlen_scan = true; // (kuna) option strlenscan default-on: an inline repnz scasb length prints as strlen; byte-identical on gcc 11 decbench output, 0/675 datatest assertions
        self.div_steps = crate::kuna_divsteps::DIV_STEPS_ON; // (kuna) option divsteps default-on: only TriCore lifts divide steps as loops
        self.rep_string = true; // (kuna) option repstring default-on: an x86 rep movs/stos/cmpsb loop prints as a copy, fill or compare builtin; inert off x86, 0/675 datatest assertions
        self.rep_string_frame = true; // (kuna) option repstring default `frame`: a constant-count copy or fill into the function's own frame is a builtin too
        self.string_calls = crate::kuna_stringcalls::StringCalls::Auto; // (kuna) option stringcalls default `auto`: the Windows compiler models only; byte-identical on every other target
        self.cortexmpriv = true; // (kuna) DIV-99: default-ON; the fixup is registered only on a language that declares the user-op (ARM), so inert elsewhere; "the core is privileged" is a modelling judgement, so `off` audits unprivileged Thread-mode code
        self.byte_store_width = true; // (kuna) option bytestorewidth: default on
        self.bool_branch_keep = true; // (kuna) option boolbranch default tree (as return): a 0/1 select under a branch instruction keeps its if; conditional execution still folds
        self.bool_ret = true; // (kuna) option boolbranch default tree: a whole-body short-circuit guard returning 1/0 prints one return of the condition
        self.flag_hoist = true; // (kuna) option flaghoist default on
        self.bool_ret_tree = true; // (kuna) option boolbranch default tree: the 0/1 return tails of optimized functions too
        self.tail_join = true; // (kuna) option tailjoin default on
        self.type_merge = crate::kuna_typemerge::TypeMerge::Evident; // (kuna) option typemerge default evident: same-typed values join only in one -O0 frame slot or one reloaded address
        self.select_arith = crate::p9_emit::kuna_selectarith::SelectArith::Auto; // (kuna) option selectarith default auto: arithmetic over one comparison prints as the select it computes in optimized functions
        self.acle_intrinsics = true; // (kuna) option acleintrinsics default-on; reads the AArch64 `ShowMemTag` context and AArch64 user-op names only, so inert on every other target
        self.float_globals = true; // (kuna) option floatglobals default-on
        self.call_target_type = true; // (kuna) option calltargettype default-on; acts only with `ctypes` on, and `option calltargettype off` keeps the upstream `code *` spellings
        self.ptrdepthcap = false; // (kuna) DIV-108: default-OFF in the catalog because it changes INFERRED types and the datatest corpus pins the upstream spellings; ON in the `aggressive` preset, which `auto` selects under 500 KiB, so the cap is the default rendering for every real binary
        self.ptr_ptr = true; // (kuna) option ptrptr default-on: see its phases.d/ row
        self.frame_pointee = true; // (kuna) option framepointee default-on: see its phases.d/ row
        self.bool_byte = true; // (kuna) option boolbyte default-on: measured 0/675 datatest assertions moved, stages PARITY OK, decbench type_match improved with none worse, speed within budget; docs/features/boolbyte/record.json carries the evidence
        self.arm_constant_shift = crate::p9_emit::kuna_armconstantshift::ConstShiftMode::Off;
        self.tasking_c = false;
        self.carmel_dynamic_ecfg = false;
        self.arm_shift_guard = crate::p9_emit::kuna_armshiftguard::ShiftGuardMode::Wide; // (kuna) option armshiftguard default `wide`: only the counts of a lowered double-word shift keep the guard; `needed` adds every count not proven below 32, `always` every guard
        self.range_test = crate::p9_emit::kuna_rangetest::RangeTestMode::Auto; // (kuna) option rangetest default `auto`: split except in loop conditions and in stand-alone conditions of at most 16 values; `merged` restores the one comparison
        self.wrap_add = false; // (kuna) option wrapadd: default off, the casts cost readability on every widened int sum
        self.rust_array_zero = false;
        self.arm_float_args = true; // (kuna) option armfloatargs: default-ON with armfloatreturn; inert unless the ELF states the VFP procedure-call standard
        self.narrow_ext = crate::kuna_narrowext::NarrowExtMode::Abi; // (kuna) option narrowext default `abi`: a narrow integer argument or return value is extended as the RISC-V and LoongArch procedure-call standards state
        self.arm_float_return = true; // (kuna) option armfloatreturn: default-ON; inert unless the ELF states the VFP procedure-call standard
        self.pass_through = true; // (kuna) option passthrough default-on: over 574 slices in 25 projects (the 444-slice decbench corpus plus 130 slices of 17 disjoint projects) 4,107 of 4,346 gained parameters are DWARF-confirmed, NONE contradicted, 239 thunks DWARF does not describe, 0 parameters and 0 call arguments lost; the return arm is 5,458 of 5,615 confirmed, its 157 misses all the undecidable `void` tail-call wrapper; docs/features/passthrough/dwarf-confirmation.md
        self.pass_through_imports = false; // (kuna) option passthrough default `bodies`: `on` adds the declared import result
        self.cache_return = true; // (kuna) option cachereturn default-on: a lazy accessor's cache-cell return, Swift images only; 0/675 datatests
        self.mixed_tail_ret = false; // (kuna) option mixedtailret default-off: a void guard that leaves the value it tested in the return register beside a tail call compiles to the same bytes; see its phases.d/ row
        self.kuna_calleeargs = true;
        self.kuna_retpop = false; // (kuna) option retpop default-off: the right pops it states move outgoing argument slots into a stored stack pointer's alias range (GCC SjLj) or into another call's 8-byte slots, which drops arguments the guessed pops keep; see its phases.d/ row
        self.arg_clobber = true; // (kuna) option argclobber default-on: the drop now needs the callee's own RECOVERED prototype to say the register is free (`protoorder` parks it), so it is inert wherever no callee was decompiled first; 0/675 datatest assertions, PARITY OK on stages, no scored type_match change, measured in docs/features/argclobber/record.json
        self.char_byte = true; // (kuna) option charbyte default-on: a byte read through a `char *` whose only unsigned vote is the zero-extension is seeded `char`; 0/675 datatests, PARITY OK on stages, measured in docs/features/charbyte/record.json
        self.cast_arith = true; // (kuna) option castarith default-on: a pointer plus whole elements prints as ((T *)p)[k] instead of *(T *)((long)p + K); 0/675 datatest assertions moved, 16 stage assertions moved to the new form, 444-slice typesweep identical, speed within budget; docs/features/castarith/record.json
        self.cast_index = true; // (kuna) option castindex default-on: a pointer plus a variable index of whole elements prints as ((T *)p)[i], a char * difference as p - q; 0/675 datatest assertions moved, stages PARITY OK, 444-slice typesweep identical, speed within budget; docs/features/castindex/default-on-evaluation.md
        self.elem_ptr = true; // (kuna) option elemptr default-on: see docs/features/elemptr/default-on-evaluation.md
        self.cstring_const = true; // (kuna) option cstringconst default-on: inert without a string-literal section, so 0/675 datatest assertions move
        self.char_ptr = false; // (kuna) option charptr; shipped off -- the flip is held on `make test-cli`, see docs/features/charptr/default-on-evaluation.md
        self.ptr_from_use = crate::p5_types::kuna_ptrfromuse::PtrFromUseMode::Void; // (kuna) option ptrfromuse default void: 0/675 datatests, stages PARITY OK, type_match 0 worse over 10,748 decbench functions; evidence in docs/features/ptrfromuse/default-on-evaluation.md
        self.callbacktype = crate::kuna_callbacktype::CallbackTypeMode::On; // (kuna) option callbacktype default `on`: a function whose address reaches exactly one kind of declared callback slot takes that slot's prototype; evidence in docs/features/callbacktype/default-on-evaluation.md
        self.callee_reginputs = true; // (kuna) option calleereginputs default-on: only x86-32 Windows (x86win.cspec) decodes a callee; 0/675 datatest assertions move
        self.callee_reginputs_auto = true; // (kuna) option calleereginputs `auto`: `usercall` where a run over an MSVC-linked image can decide it, else `on`
        self.callee_reginputs_custom = crate::p4_calls::kuna_calleereginputs::CUSTOM_DEFAULT; // (kuna) option calleereginputs `custom`: callee-saved EBX/ESI/EDI custom args; see the module and docs/spec chapter 04
        self.callee_reginputs_usercall = false; // (kuna) option calleereginputs `usercall`: EAX/ECX/EDX custom args too
        self.caller_ptr = true; // (kuna) option callerptr default-on: inert without a callee-first pass, so 0/675 datatest assertions move; on the 444-slice decbench sweep 244 decisions gain and 1 is lost
        self.vcall_this = true; // (kuna) option vcallthis default-on: 0/675 datatest and 0 stage assertions move; on stripped -O2 x86-64 sqlite3 18 functions gain a receiver (17 through sqlite3_io_methods, one through an sqlite3_module), none contradicted
        self.calleevote = crate::kuna_calleevote::CalleeVoteMode::Fields; // (kuna) option calleevote default `fields`: on a whole-binary run a parameter every known caller passes the same committed pointer to takes it, and a closed function's lone field is a record field; inert without a callee-first pass
        self.protoorder = crate::kuna_protoorder::ProtoOrderMode::Cycles; // (kuna) option protoorder default `cycles`: the callee's recovered parameter types reach its call sites as a vote, with no lock and no arity change, and a function in a recursive component states its types too (`types` is the same without them); `lock` also states the arity and stays opt-in
        self.return_branch = true; // (kuna) option returnbranch default-on: 0/675 datatest assertions move; restore the spec's RETURN with `option returnbranch off`
        self.analyze_for_loops = true;
        self.present_lessequal = true; // (kuna) DIV-2 default-on (GH-558)
        self.readonlypropagate = false;
        self.nan_ignore_all = false;
        self.nan_ignore_compare = true; // Ignore NaN ops associated with FP comparisons by default
        self.alias_block_level = 2; // Block structs and arrays by default
        self.split_datatype_config =
            split_datatype::OPTION_STRUCT | split_datatype::OPTION_ARRAY | split_datatype::OPTION_POINTER;
        self.max_jumptable_size = 1024;

        // (kuna) Analysis-pass gates — default-on (matching Ghidra's default-on
        // analyzers), except addrtable which Ghidra ships off. Bound to the
        // real-ELF analysis tier; inert on the XML datatest path.
        self.analysis_noreturn_known = true;
        // (kuna) DIV-65 measured libc signature extension — default-ON.
        // (kuna) libgcc `__divdi3` contract -- default-OFF: a caller returning
        // arithmetic on the quotient still loses a word.
        self.analysis_libgccsigs = false;
        // (kuna) Go `_type` descriptor globals -- default-ON: on a Go image the
        // harvested names appear at every allocation/conversion site; a non-Go
        // image produces no facts, so the gate is structurally inert there.
        self.analysis_go_type_globals = true;
        // (kuna) Named libc/POSIX aggregate pointers in the prototype tables --
        // default `glibc`: the published layouts on an x86-64 glibc ELF, the
        // sized shells where only the widths hold. Real-ELF analysis tier only,
        // so the XML corpora cannot observe it. The pass itself reads the
        // load-time env bridge, which defaults to match this.
        self.analysis_libctypes = true;
        self.analysis_libctypes_glibc = true;
        self.analysis_wintypes = true;
        self.wintypes_constants = true;
        // (kuna) DIV-141 built-in Win32 API signature table -- default-ON.
        // (kuna) DIV-139 declared-name libc prototype lookup -- default-ON.
        self.analysis_strings = true;
        self.analysis_widestrings32 = false;
        self.analysis_kernlog = true;
        self.analysis_widestrings = true; // (kuna) DIV-110: the StringsAnalyzer `allCharWidths` 2-byte width default-ON (a wide literal was read as its own first character)
        self.analysis_entry_disc = true;
        // (kuna) Unmapped-CALL-target entry suppression -- default-ON (it only ever
        // withholds an entry the walk already refused to decode).
        // (kuna, GH-299) Thumb tbb/tbh switch-table read -- default-ON (ARM only).
        self.analysis_x86listingswitch = false;
        // (kuna) Register-chain jump-table reach in the reference walk -- default-ON.
        // (kuna) Jump-thunk target function entries -- default-ON (x86 only).
        // (kuna) Address-taken code function entries -- default-ON (x86-64 only).
        self.analysis_addrtakenentry = true;
        // (kuna) PPC64 ELFv2 local-entry entry suppression -- default-ON (it only
        // ever withholds the duplicate second entry over a function whose global
        // entry is already a seed, so no body can be lost).
        // (kuna) Go pclntab functions out of the fast inventory walk -- default-ON.
        // (kuna) ARM flow-proven decode-mode paints -- default-OFF (GH-780): the
        // proof trusts a fall-through the compiler may leave unreachable.
        self.analysis_flowmode = false;
        self.analysis_flowmode_aftercall = false;
        // (kuna) PIC base-register folding in the xref index -- default-ON. It is
        // a query surface only (no p-code, no emitted C), so no parity gate can
        // observe it; it only ever ADDS an edge, and only one it can prove.
        // (kuna) PE CRT entry-function prototype recovery -- default-ON.
        // (kuna) Mach-O `LC_MAIN` entry naming + prototype -- default-ON (DIV-111).
        // (kuna) PE user-entry naming -- default-ON.
        // (kuna) non-PIE ARM crt1 `_start`->`main` recovery -- default-ON (DIV-132).
        // (kuna) ELF libc-start `main` naming + prototype -- default-ON.
        self.analysis_elfmain = true;
        // (kuna) `.eh_frame` LSDA landing-pad discovery — default-OFF (opt-in,
        // output-changing: adds the discovered exception landing pads as entries).
        self.analysis_eh_frame_full = false;
        // (kuna) Mach-O `__unwind_info` function-start discovery — default-OFF
        // (opt-in, output-changing: adds the unwind-recorded function starts).
        self.analysis_unwindstarts = true; // Mach-O __unwind_info function starts (Mach-O-only pass)
        // (kuna) DIV-61 `.eh_frame` FDE-interior entry suppression — default-ON.
        // (kuna) `.pdata` RUNTIME_FUNCTION-interior entry suppression — default-ON.
        // (kuna) PDB-procedure-interior entry suppression — default-ON.
        self.analysis_funcstart_patterns = false; // full byte-pattern starts default-off (output-changing)
        self.analysis_armframes = true;
        self.analysis_armframes_full = false;
        self.analysis_cortexmvectors = true; // (kuna) widened Cortex-M vector signature (ARM-only)
        self.analysis_ptrentry = true; // (kuna) pointer-referenced ARM entries (ARM-only, needs listing)
        self.analysis_poolentry = true; // (kuna) ARM literal-pool inference (ARM-only, needs listing + aif)
        self.analysis_armwalkmode = true; // (kuna) ARM walk decodes in the mode its control flow carries
        self.analysis_ppc32picimports = if self.load_options_from_env {
            crate::kuna_ppc32picimports::Mode::loaded()
        } else {
            crate::kuna_ppc32picimports::Mode::loaded_with(self.load_options.ppc32picimports)
        }; // (kuna) abi when the loader applied it, else off
        self.analysis_goabi = true; // (kuna) option goabi default auto: a Go image takes the vendored golang cspec
        self.analysis_symbolnamechars = crate::kuna_symbolnamechars::NameChars::Safe; // (kuna) DIV-94: symbol-name sanitizing defaults to `safe` -- the structural set only, a measured no-op on every name a real toolchain emits
        self.analysis_dwarf = true;
        self.analysis_cvftrace = true;
        self.analysis_cvftrace_lines = false;
        self.analysis_dwarf_lines = false; // (kuna) source-line comments default-OFF (output-changing, opt-in)
        self.analysis_godwarfsig = true; // amd64 Go-with-DWARF signatures (inert elsewhere)
        self.analysis_gostringargs = false; // (kuna) one joined Go string parameter, opt-in
        // (kuna) DIV: demangled C++ signatures default to the PROVEN tier — only
        // the prototypes the mangling entails (ctor/dtor/cv-qualified member/
        // unqualified global), measured at precision 1.0000 on google/leveldb.
        // Real-object path only, so every parity gate is byte-identical.
        self.analysis_cppsig = crate::kuna_cppsig::CppSigMode::Proven;
        self.analysis_addrtable = false; // Ghidra AddressTableAnalyzer default-off
        self.analysis_operand_refs = false; // Ghidra ScalarOperandAnalyzer !isElf default-off
        self.analysis_formatstring = crate::kuna_formatstring::FormatStringMode::Static; // (kuna) DIV: the LOAD-TIME format-string resolver default-ON. Ghidra's own FormatStringAnalyzer is default-off because it costs a second decompile; the static resolver reads the constant out of the image instead, so it costs nothing per function. `full` restores the second-decompile loop. Gated on the Listing (default-off), so every parity gate is byte-identical
        self.analysis_listing = false; // Listing/xref tier default-off
        self.analysis_fast_funcdisc = false; // bounded whole-project discovery default-off
        self.analysis_lazyfuncs = false;
        self.lazy_entry_starts = Rc::default();
        self.analysis_noreturn_disc = true; // (kuna) DIV-22 default-on: Ghidra's FindNoReturnFunctionsAnalyzer ≥3-evidence discovered-no-return (default-on in Ghidra). REMOVES CODE (marks a callee no-return from ≥3 dead-fall-through sites → drops post-call dead code at callers). Gated on the Listing (default-off), so every parity gate is byte-identical (real-ELF Listing path only); restore with `option noreturn_disc off`
        self.analysis_noreturn_propagate = true; // (kuna) DIV-14 default-on: REMOVES CODE (call-graph no-return propagation drops post-call dead code). Gated on the Listing (default-off), so every parity gate is byte-identical (real-ELF Listing path only); restore with `option noreturn_propagate off`
        self.analysis_noreturn_reach = true; // (kuna) DIV-19 default-on: REMOVES CODE (CFG-reachability no-return, Ghidra's FindNoReturnFunctionsAnalyzer.targetOnlyCallsNoReturn — mid-body no-return calls, dead returns, switch-of-no-return). Sub-rule of noreturn_propagate, gated on the Listing (default-off), so every parity gate is byte-identical (real-ELF Listing path only); restore with `option noreturn_reach off`
        self.analysis_fid = false; // FID fingerprint matcher consumer default-off
        self.analysis_fid_strict = false;
        self.analysis_crtnames = true; // (kuna) static C runtime names, PE-only
        self.analysis_crtbehave = true;
        self.analysis_flirt = false;
        self.analysis_jniregister = true;
        self.analysis_jnicalls = false;
        self.analysis_ndkbinder = true;
        self.analysis_rtti = true; // MSVC RTTI / vftable recovery (PE-only pass)
        self.analysis_vftableshape = false; // (kuna) MSVC vftables by shape, no RTTI (PE-only Listing consumer)
        self.analysis_panicloc = true; // (kuna) default-on, Rust images only: the pass is registered for a rustc-detected image and the XML datatest path never runs an analysis pass (0/675)
        self.analysis_itaniumrtti = true; // (kuna, NOVEL) Itanium RTTI / vtable recovery (ELF-only pass)
        self.itaniumrtti_types = true;
        self.analysis_aif = crate::kuna_aif::AifMode::Off; // Aggressive Instruction Finder gap-walk default-off; `aggressive` sets `strict`
        // (kuna, GH-299) AIF bracketed-candidate reject -- default-ON; inert without `aif`.
        // (kuna, GH-299) AIF filler reject -- default-ON; inert without `aif`.
        // (kuna, GH-299) AIF literal-pool slide -- default-ON; inert without `aif`.
        self.analysis_aifpoolslide = true;
        self.analysis_tailcallentry = true; // tail-call function-entry recovery (ARM-only, needs listing)
        self.analysis_sizedend = true; // the entry after a sized function symbol (needs listing)
        self.analysis_calltable = true; // call tables and the call-table vs switch vote (needs listing)
        self.analysis_thunknames = true; // (kuna) placeholder jump thunks named j_<target>
        self.analysis_stubbinds = true; // (kuna) stripped Mach-O stubs named from their slot's chained bind (Mach-O-only pass)
        self.analysis_regoffset_all = false; // (kuna `regoffset`) pic: displacements only in position-independent ELF
        self.analysis_objc = true; // Mach-O Objective-C metadata recovery (Mach-O-only pass)
        self.analysis_swiftmetadata = true; // Swift runtime-metadata recovery (inert without swift5_* sections)
        self.analysis_cfstrings = true; // (kuna) Mach-O __cfstring constant-string recovery default-on: Mach-O-only and real-binary-path only, so the XML datatest corpus never runs it (0/675); on an 80 MB third-party arm64 iOS app one decompile is within noise (min 2.324 s off, 2.359 s on, medians 2.442 / 2.372 over 6 interleaved runs)
        self.cfstrings_annotate = false;
        self.analysis_blobs = true; // (kuna) embedded image/archive data symbols; real-binary-path only
        self.analysis_swifttypes = true; // Swift type layouts default-on, inert unless swiftmetadata is on
        self.analysis_swifthelpers = true; // Swift helper names default-on, inert unless swiftmetadata is on
        self.analysis_objcivars = true; // (kuna) ObjC instance structs + typed self + ivar offset fold; inert unless objc is on
        self.analysis_swiftcall = true; // Swift calling convention default-on, inert unless swiftmetadata is on
        self.analysis_swiftobjcthunk = true; // Swift slot names from @objc thunks default-on, inert unless swiftmetadata is on
        self.analysis_valuewitness = true; // Swift value witnesses default-on, inert unless swiftmetadata is on
        self.analysis_pdb = true; // (kuna) DIV-129 default-on: a PE whose CodeView record names a .pdb that is actually beside it decompiles with its real function names; the GUID/age fingerprint gate keeps a wrong or stale .pdb from ever being applied. PE-only, and the XML datatest path never runs an analysis pass (0/675)
        self.macho_arm64e = true; // arm64e Apple-Silicon spec selection (arm64e Mach-O only)
    }


    /// Apply a named, concrete decompiler *mode* preset (`reliable` |
    /// `aggressive` | `fast`): a batch of `(option, value)` overrides fanned out
    /// through [`Self::set_kuna_option`]. Overrides apply in table order; any
    /// later `set_kuna_option` -- another override or a user
    /// `option`/`--option` -- wins (last-write). `reliable` is the shipped
    /// defaults (empty override list, a no-op alias); `aggressive` turns on
    /// every off-by-default pass; `fast` disables expensive whole-program
    /// decode and discovery.
    /// See [`crate::modes`]. The frontend-only `auto` policy errors here because
    /// an Architecture has no input-file size; file frontends resolve it to a
    /// concrete preset before this method. Errors on an unknown mode name.
    /// `ppc32picimports abi` acts only while an image loads, so the preset
    /// sets it for the next load and leaves the open image's live mode, a
    /// caller-local `on` included, as it was.
    pub fn apply_mode(&mut self, name: &str) -> KunaResult<String> {
        if crate::modes::mode_is_automatic(name) {
            return Err(KunaError::parse(
                "Decompiler mode auto requires input binary size; resolve it in a file frontend",
            ));
        }
        let overrides = crate::modes::mode_overrides(name).ok_or_else(|| {
            let known: Vec<&str> = crate::modes::mode_names().collect();
            KunaError::parse(format!(
                "Unknown decompiler mode: {name} (known: {})",
                known.join(", ")
            ))
        })?;
        let ppc32picimports = self.analysis_ppc32picimports;
        for (opt, val) in overrides {
            self.set_kuna_option(opt, val)?;
        }
        self.analysis_ppc32picimports = ppc32picimports;
        Ok(format!(
            "mode {name} applied ({} option override{})",
            overrides.len(),
            if overrides.len() == 1 { "" } else { "s" }
        ))
    }

    /// Reset options modifiable by the OptionDatabase, including the action
    /// database (C++ `Architecture::resetDefaults`, `architecture.cc:1463`).
    ///
    /// STUB(W5/W8): the C++ also calls `allacts.resetDefaults()` (the
    /// `ActionDatabase` default-group reset, a W5 surface not yet exposed) and
    /// resets every `PrintLanguage` in `printlist` (W8).  Only the internal
    /// option reset runs here; the action/print resets land with their waves.
    /// (kuna `lazyfuncs`) Is `vma` an entry the commit installed as a name only?
    pub fn is_lazy_entry(&self, vma: u64) -> bool {
        self.lazy_entry_starts.binary_search(&vma).is_ok()
    }

    /// (kuna `lazyfuncs`) Record the entry starts the commit left as names.
    pub fn set_lazy_entry_starts(&mut self, mut starts: Vec<u64>) {
        starts.sort_unstable();
        starts.dedup();
        self.lazy_entry_starts = Rc::new(starts);
    }

    /// (kuna `lazyfuncs`) Remove `vma` from the lazy entry table if present.
    pub fn remove_lazy_entry_start(&mut self, vma: u64) -> bool {
        let Ok(index) = self.lazy_entry_starts.binary_search(&vma) else {
            return false;
        };
        Rc::make_mut(&mut self.lazy_entry_starts).remove(index);
        true
    }

    pub fn reset_defaults(&mut self) {
        self.reset_defaults_internal();
        // allacts.resetDefaults();                                 -- STUB(W5)
        // for printlang in printlist: printlang.reset_defaults();  -- STUB(W8)
    }

    /// (kuna, Phase 3) The ghidra-mode `SetOptions` reset (the upstream
    /// `ghidra->resetDefaults()` at the top of `SetOptions::rawAction`,
    /// ghidra_process.cc:435-445): Java DELTA-encodes its option list — only
    /// values differing from the Java default constants travel — so an option
    /// previously sent as non-default must revert when the user sets it back
    /// to default.  Lands every setOptions on the same baseline a fresh
    /// registerProgram produces (the respawn-replay equivalence Java
    /// assumes); the caller re-applies the DIV-77 ghidra-mode preset layer on
    /// top before decoding the list.
    ///
    /// Covered: the engine option defaults (`reset_defaults` →
    /// `reset_defaults_internal`), the printer's context state (integer
    /// format, comment indent + header/instruction flags, namespace strategy,
    /// language — a fresh `PrintContext`), and the PrintC-proper option block
    /// + emitter indent increment
    /// (`PrintC::reset_wire_option_defaults`: nullprinting, inplaceops,
    /// conventionprinting, nocastprinting, hideimpliedexts, the brace
    /// formats, indentincrement, maxlinewidth).  NOT covered: the action-database
    /// default-group reset (the shared STUB(W5) of [`Self::reset_defaults`] —
    /// the `currentaction` option toggles accumulate for the session), and
    /// `commentstyle`, a recorded-no-op printer stub with no state to reset.
    pub fn reset_wire_defaults(&mut self) {
        // The load-time PPC32 PIC mode is program and process state, so a wire
        // reset clears both.
        self.load_options_mut().ppc32picimports = crate::kuna_ppc32picimports::Mode::Off;
        crate::kuna_ppc32picimports::Mode::Off.set_env();
        self.reset_defaults();
        self.print.context = crate::printlanguage::PrintContext::new();
        self.print.reset_wire_option_defaults();
    }

    // -----------------------------------------------------------------------
    // Address-space access (C++ Architecture is-a AddrSpaceManager)
    // -----------------------------------------------------------------------

    /// Borrow the address-space manager (C++ `this` viewed as an
    /// `AddrSpaceManager`); forwarded to the owned `Sleigh` engine's
    /// `SleighBase`.
    pub fn manage(&self) -> &AddrSpaceManager {
        self.translate.manager()
    }

    /// Borrow the disassembly engine (C++ `translate`) through the
    /// [`EngineTranslate`] boundary.  External callers reach the `Translate` /
    /// `RegisterLookup` surface directly; those needing the concrete standalone
    /// engine downcast via [`EngineTranslate::as_sleigh`].
    pub fn translate(&self) -> &dyn EngineTranslate {
        &*self.translate
    }

    /// Mutably borrow the disassembly engine.
    pub fn translate_mut(&mut self) -> &mut dyn EngineTranslate {
        self.kuna_callwide.clear();
        &mut *self.translate
    }

    /// Get the minimum size of a laned register in bytes, or -1 if there are no
    /// laned registers (C++ `Architecture::getMinimumLanedRegisterSize`,
    /// `architecture.cc:313`).
    ///
    /// The `lanerecords` table is populated by [`decode_register_data`] from the
    /// pspec `<register_data>` `vector_lane_sizes` attributes (run during
    /// [`parse_processor_config`]).  When the table is empty (non-vector
    /// architecture, or pspec not yet parsed) this returns -1 exactly as the C++
    /// does with an empty table; the records are sorted ascending by whole size,
    /// so `lanerecords[0]` is the smallest.
    ///
    /// [`decode_register_data`]: Architecture::decode_register_data
    /// [`parse_processor_config`]: Architecture::parse_processor_config
    pub fn get_minimum_laned_register_size(&self) -> int4 {
        if self.lanerecords.is_empty() {
            return -1;
        }
        self.lanerecords[0].get_whole_size()
    }

    /// Look up the laned-register record for a storage location (C++
    /// `Architecture::getLanedRegister`, `architecture.cc:291`).
    ///
    /// As in the C++, the record is associated only with the *size* of the
    /// storage, not its address; `loc` is unused.  Faithful binary search over
    /// the size-sorted `lanerecords`.  `None` is the C++ `(const LanedRegister *)0`.
    pub fn get_laned_register(
        &self,
        _loc: &Address,
        size: int4,
    ) -> Option<&crate::transform::LanedRegister> {
        let mut min: int4 = 0;
        let mut max: int4 = self.lanerecords.len() as int4 - 1;
        while min <= max {
            let mid = (min + max) / 2;
            let sz = self.lanerecords[mid as usize].get_whole_size();
            if sz < size {
                min = mid + 1;
            } else if size < sz {
                max = mid - 1;
            } else {
                return Some(&self.lanerecords[mid as usize]);
            }
        }
        None
    }

    /// Get a string describing this architecture (C++ `getDescription`).
    pub fn get_description(&self) -> &str {
        &self.archid
    }

    /// (kuna, Phase 3) Install the ghidra-mode lazy providers over the wire
    /// fetch seams (the `buildDatabase`/`buildTypegrp` `ScopeGhidra`/
    /// `TypeFactoryGhidra` analog, ghidra_arch.cc:301-314).  Must run AFTER
    /// `init_post_engine` (the cspec `<global>` ranges and pspec property
    /// paints must be in the Database — the C++ `lockDefaultProperties` at
    /// `postSpecFile`) and BEFORE the first decompile.
    pub fn install_remote_provider(
        &mut self,
        fetch: Rc<dyn crate::remote_provider::RemoteProviderFetch>,
        type_fetch: Option<Rc<dyn crate::dtype::RemoteTypeFetch>>,
    ) {
        let mut models = std::collections::BTreeMap::new();
        for (name, model) in &self.proto_models {
            models.insert(name.clone(), Rc::clone(model));
        }
        let base = self.symboltab.build_global_query();
        let mut scope = crate::remote_provider::RemoteScope::new(
            fetch,
            self.translate.manager_rc(),
            self.types_rc(),
            models,
            self.defaultfp.clone(),
            base,
        );
        scope.set_call_fixups(
            self.pcodeinjectlib
                .base
                .call_fixup_map
                .iter()
                .map(|(name, id)| (String::from_utf8_lossy(name).into_owned(), *id))
                .collect(),
        );
        self.remote_scope = Some(Rc::new(scope));
        self.types.set_remote_type_fetch(type_fetch);
    }

    /// C++ `glb->symboltab->getGlobalScope()->isReadOnly(addr,size,Address())`.
    /// In Ghidra mode the global scope is the host's (`ScopeGhidra`), so the
    /// question goes through the lazy remote scope; the local symbol table
    /// holds nothing there.
    pub fn is_global_read_only(&self, addr: &Address, size: int4) -> bool {
        let usepoint = Address::new_invalid();
        if let Some(remote) = &self.remote_scope {
            let props = remote.query_snapshot(addr).query_properties(addr, size, &usepoint);
            return (props & crate::varnode::varnode_flags::readonly) != 0;
        }
        match self.symboltab.get_global_scope() {
            Some(global) => self.symboltab.is_read_only(global, addr, size, &usepoint),
            None => false,
        }
    }

    /// (kuna, Phase 3) The printer's active comment filter — the union of the
    /// header and per-instruction comment-type masks (C++
    /// `CommentDatabaseGhidra::fillCache`'s `ghidra->print->getHeaderComment()
    /// | getInstructionComment()`, comment_ghidra.cc:38).  The getComments
    /// query is filtered by this; `0` means no comment types display and no
    /// query fires.
    pub fn printer_comment_filter(&self) -> u32 {
        let ctx = &self.print.context;
        ctx.header_comment() | ctx.instruction_comment()
    }

    /// (kuna, Phase 3) The ghidra-mode flushNative reset, in the upstream order
    /// (`FlushNative::rawAction`, ghidra_process.cc:262-273): the lazy symbol
    /// cache (+ its property-map rollback), the non-core data-types, the
    /// comment database, and the decoded-string cache.  kuna has no live
    /// sub-scopes to delete (namespaces are cached path strings inside the
    /// RemoteScope, cleared with it) and no wired constant pool yet.  The
    /// x86-32 callee walks read the host's names and no-return facts, so they
    /// go too ([`crate::kuna_calleepurge`]).
    pub fn flush_remote_caches(&mut self) {
        if let Some(remote) = &self.remote_scope {
            remote.clear();
        }
        self.kuna_callee_purge.get_mut().forget_walks();
        // The register inputs read callee code the host may have patched.
        self.kuna_callee_reginputs.get_mut().clear();
        self.types.clear_noncore();
        self.commentdb.clear();
        self.string_manager.borrow_mut().base.clear();
    }

    /// (kuna, Phase 3) The active fallback naming vocabulary (see
    /// [`KunaNameStyle`](crate::database::KunaNameStyle)): `Ghidra` wins over
    /// `Angr` wins over the upstream `Func` default.
    pub fn kuna_name_style(&self) -> crate::database::KunaNameStyle {
        if self.name_style_ghidra {
            crate::database::KunaNameStyle::Ghidra
        } else if self.name_style_angr {
            crate::database::KunaNameStyle::Angr
        } else {
            crate::database::KunaNameStyle::Func
        }
    }

    // -----------------------------------------------------------------------
    // nameFunction (architecture.cc:539)
    // -----------------------------------------------------------------------

    /// Pick a default name for a function at `addr` (C++
    /// `Architecture::nameFunction`, `architecture.cc:539`).
    ///
    /// When the kuna angr-style naming is active (`name_style_angr`), the name is
    /// `sub_<addr>` (C++ `kunaFunctionName`, transcribed in [`Database`]); the
    /// upstream policy is `func_<raw-addr>`.
    pub fn name_function(&self, addr: &Address) -> String {
        if self.name_style_ghidra {
            // (kuna, Phase 3) ghidra-mode: FUN_%08x (the Java-side dynamic shape)
            return crate::database::ghidra_function_name(addr);
        }
        if self.name_style_angr {
            // (kuna) angr-style: sub_<addr>
            return crate::database::kuna_function_name(addr);
        }
        // kuna-base `Address::print_raw` is the faithful transcription of
        // `Address::printRaw` -> `AddrSpace::printRaw` (zero-padded `0x<offset>`,
        // word-size division, no space-name prefix).  A function address is a
        // processor space, where `printRaw` cannot fail (the only erroring spaces
        // are fspec/iop, which never hold a function), matching the C++ `void`
        // nameFunction that has no throw site here.
        let mut s = String::from("func_");
        addr.print_raw(&mut s)
            .expect("Architecture::nameFunction: Address::printRaw on a processor address (C++ cannot fail here)");
        s
    }

    /// C++ `symboltab->getGlobalScope()->queryFunction(name)` reduced to the
    /// FunctionSymbol handle: resolve the function symbol by name in the global
    /// scope, erroring `RecovError("Unknown function name: "+name)` when no
    /// FunctionSymbol of that name exists (the C++ `OptionInline`/`OptionNoReturn`
    /// contract).  Used by the per-function property setters; the loader symbols
    /// are read into the global scope at load (`read_loader_symbols`).
    pub fn query_global_function(&self, name: &str) -> KunaResult<crate::database::SymbolId> {
        let scope = self
            .symboltab
            .get_global_scope()
            .ok_or_else(|| KunaError::recov(format!("Unknown function name: {name}")))?;
        self.symboltab
            .query_function_by_name(scope, name)
            .ok_or_else(|| KunaError::recov(format!("Unknown function name: {name}")))
    }

    /// Park a source-declared prototype on the named global FunctionSymbol (C++
    /// `Architecture::setPrototype`: `queryFunction(name)->getFuncProto()` is locked
    /// from the parsed declaration).  A caller's `ActionDefaultParams::apply` later
    /// `fc->copy(otherfunc->getFuncProto())` (`coreaction.cc:2385`) reads it back via
    /// [`Database::function_proto_pieces`].  Silently no-ops when no FunctionSymbol of
    /// that name exists (the kuna console re-applies the queried function's own
    /// prototype through `apply_locked_prototype`; this path is for the *callees*).
    pub fn set_function_prototype_pieces(
        &mut self,
        name: &str,
        pieces: crate::fspec::PrototypePieces,
    ) {
        if let Ok(sid) = self.query_global_function(name) {
            if let Some(key) = self.symboltab.function_entry_address(sid).as_ref().and_then(entry_key) {
                Rc::make_mut(&mut self.stated_entries).remove(&key);
            }
            self.symboltab.set_function_proto_pieces(sid, pieces);
        }
    }

    /// (kuna `cppproto`) Park a recovered prototype on the FunctionSymbol at
    /// `addr`, in whatever scope it lives (`find_function_across_scopes`) — the
    /// address-keyed companion of [`Self::set_function_prototype_pieces`].
    ///
    /// Address is the key the READ side already uses
    /// ([`Database::function_proto_pieces`]), and the only key that survives C++:
    /// a demangled template name is normalized (`maxof<int>` is filed as `maxof`)
    /// and a qualified name lives in a nested scope, so the by-name park silently
    /// misses both.  Faithful to Ghidra, whose `DWARFFunction` is keyed by
    /// `getCodeAddress(dwarfBody.getFirstAddress())`.  A silent no-op when no
    /// FunctionSymbol starts at `addr`.
    pub fn set_function_prototype_pieces_at(
        &mut self,
        addr: &Address,
        pieces: crate::fspec::PrototypePieces,
    ) {
        if let Some((sid, _)) = self.symboltab.find_function_across_scopes(addr) {
            if let Some(key) = entry_key(addr) {
                Rc::make_mut(&mut self.stated_entries).remove(&key);
            }
            self.symboltab.set_function_proto_pieces(sid, pieces);
        }
    }

    /// (kuna) Take back the prototype parked on the FunctionSymbol at `addr`, in
    /// whatever scope it lives, along with any stated
    /// [`crate::database::PrototypeSource`], stated-entry mark on the symbol's
    /// mapped entries, attached prototype metadata (such as Go string-input and
    /// pointer-receiver metadata), and cached callee forward/purge summaries:
    /// the undo of [`Self::set_function_prototype_pieces_at`], so callers and
    /// the function itself decompile as if none had been parked.
    ///
    /// `addr` must be the exact entry byte-offset [`Address`] of the
    /// FunctionSymbol (engine byte units on `wordsize > 1` spaces; canonical
    /// normalized entry with the mode LSB cleared on ARM Thumb and on LSB-set
    /// MIPS16/microMIPS symbols). Leaves calling-convention models
    /// (`declared_proto_models*`, `explicit_proto_models_at`,
    /// `loader_proto_models`; use [`Self::set_explicit_prototype_model_at`] with
    /// `None` for an explicit override), prototype-bearing `Symbol::dtype`
    /// values, and prior decompile-learned side tables intact (pair with
    /// [`Self::kuna_forget_decompiles`] when discarding earlier drive history).
    /// A silent no-op (without bumping [`Database::kuna_generation`]) when no
    /// FunctionSymbol starts at `addr`.
    pub fn clear_function_prototype_pieces_at(&mut self, addr: &Address) {
        if let Some((sid, _)) = self.symboltab.find_function_across_scopes(addr) {
            if !self.stated_entries.is_empty() {
                let sym = self.symboltab.symbol(sid);
                let sym_scope = sym.scope;
                let stated = Rc::make_mut(&mut self.stated_entries);
                if let Some(key) = entry_key(addr) {
                    stated.remove(&key);
                }
                for &eref in &sym.mapentry {
                    if let Some(key) = entry_key(self.symboltab.entry(sym_scope, eref).get_addr()) {
                        stated.remove(&key);
                    }
                }
            }
            self.kuna_callee_forward_cache.clear();
            self.kuna_callee_purge.get_mut().forget_walks();
            self.symboltab.clear_function_proto_pieces(sid);
        }
    }

    /// (kuna `entrymainproto`) Park the prototype the platform states for the
    /// function it calls at `addr` (`main(argc, argv, envp)`). It says what the
    /// registers hold, not that the body uses them, so the function's own
    /// analysis does not take it as evidence that a call the body leaves such a
    /// register in receives it ([`Self::is_stated_entry`]).
    pub fn set_stated_entry_prototype_at(&mut self, addr: &Address, pieces: crate::fspec::PrototypePieces) {
        self.set_function_prototype_pieces_at(addr, pieces);
        Rc::make_mut(&mut self.stated_entries).extend(entry_key(addr));
    }

    /// Is the prototype parked at `addr` one the platform states, not one a
    /// source declares?
    pub fn is_stated_entry(&self, addr: &Address) -> bool {
        entry_key(addr).is_some_and(|key| self.stated_entries.contains(&key))
    }

    /// Commit a Go DWARF declaration and its verified input roles as one symbol record.
    pub fn set_go_dwarf_prototype_at(
        &mut self,
        addr: &Address,
        pieces: crate::fspec::PrototypePieces,
        string_input: Option<crate::kuna_gostringinput::GoStringInput>,
    ) {
        if let Some((sid, _)) = self.symboltab.find_function_across_scopes(addr) {
            let string_input = string_input.filter(|formal| &formal.entry == addr);
            self.symboltab.set_function_proto_with_go_string(sid, pieces, string_input);
        }
    }

    // -----------------------------------------------------------------------
    // Funcdata construction (the W3 boot boundary)
    // -----------------------------------------------------------------------

    /// Build a [`Funcdata`] tied to this architecture (the C++ `Funcdata`
    /// constructor, driven from the architecture).
    ///
    /// The W3 [`Funcdata::new`] needs an [`ArchHandle`] carrying the IR-boundary
    /// address-space slice and the analysis unique-start.  Per the established
    /// W3 boundary shape (and because the lift emits varnodes carrying their *own*
    /// (engine) spaces directly — see `verify_w3_ir_flow`), the IR-boundary
    /// manager is built fresh from this architecture's const/unique/iop/fspec
    /// spaces, and the analysis unique-start comes from
    /// `Translate::getUniqueStart(ANALYSIS)`.
    pub fn new_funcdata(&self, name: &str, addr: Address, size: int4) -> KunaResult<Funcdata> {
        let uniq_start = self.translate.get_unique_start(UniqueLayout::ANALYSIS);
        let glb = self.build_arch_handle_for_entry(Some(&addr));
        // C++: nm == "" => filled in by decode (localmap None); else a real name.
        Funcdata::new(name, name, glb, addr, uniq_start, size)
    }

    /// Build the [`ArchHandle`] (the [`ArchContext`] the W3 IR holds as `glb`).
    ///
    /// LOSS-132 keystone: the handle **shares the engine's single
    /// `AddrSpaceManager`** (the `Rc` the SLEIGH translator populated, with
    /// fspec/iop/join inserted by [`Architecture::insert_ir_call_spaces`]).  The
    /// lift-emitted varnodes carry `Rc<AddrSpace>` from exactly this manager, so
    /// `glb.manage()` returns the same space identities and indices the analysis
    /// passes (heritage and downstream) key their per-space state by.  There is
    /// now one manager, faithful to the C++ `Architecture : AddrSpaceManager`.
    pub fn build_arch_handle(&self) -> ArchHandle {
        self.build_arch_handle_for_entry(None)
    }

    pub(crate) fn build_arch_handle_for_entry(&self, entry: Option<&Address>) -> ArchHandle {
        let manage = self.translate.manager_rc();
        let mut ctx = ArchContext::new_shared(manage);
        ctx.call_mechanisms = Rc::clone(&self.call_mechanisms);
        ctx.segment_ops = self.segment_defs.clone();
        ctx.kernlog_literals = Rc::clone(&self.kernlog_literals);
        ctx.call_mechanism_effects = self.call_mechanism_mode.fires(self.image_elfv1_toc); // callmechanisms
        ctx.call_mechanism_reload_only =
            self.call_mechanism_mode == crate::kuna_callmechanisms::CallMechanismMode::Auto;
        ctx.min_laned_register_size = self.get_minimum_laned_register_size();
        // Carry the laned-register table so the per-function Funcdata reaches
        // `glb->getLanedRegister` (C++ `Architecture::lanerecords`); cheap clones
        // of the small (size,mask) records.  ActionLaneDivide reads these to
        // split XMM/ZMM vector lanes.
        ctx.lanerecords = self.lanerecords.clone();
        ctx.split_records = self.split_records.clone();
        if !self.split_records.is_empty() {
            let mut names = Vec::new();
            self.translate.get_user_op_names(&mut names);
            ctx.lane_userops = (0..).zip(&names).filter(|(_, n)| n.starts_with('v')).map(|(i, _)| i).collect();
        }
        // Share the engine's OpBehavior emulation table with `glb` (the C++
        // `Architecture` owns the `TypeOp`s, so `glb->inst[opc]->getBehavior()`
        // reaches them directly).  The `Rc<dyn OpBehavior>` entries are cheap
        // clones; the IR-transform passes (RuleCollapseConstants) fold constants
        // through `glb.op_behavior(opc)`.
        ctx.opbehaviors = self.opbehaviors.clone();
        // Share the processor's float formats with `glb` (the C++ `Architecture`
        // IS-A `Translate`, so `glb->translate->getFloatFormat` reaches them).
        // `SubfloatFlow` reads them off the per-function `glb` to drive the
        // float-precision narrowing (`RuleSubfloatConvert`); cheap clones of the
        // small format records.
        ctx.floatformats = self.translate.float_formats().to_vec();
        // Share the prototype-model registry handles (C++ `glb->defaultfp` /
        // `evalfp_current`) so the proto-recovery actions can set the function's
        // model and run output recovery against the real param lists.
        // (kuna) `armfloatreturn` widens the default model with the d-registers.
        let helper = crate::kuna_armfloatreturn::applies(self)
            && entry
                .and_then(|e| self.symboltab.function_display_name_across_scopes(e))
                .is_some_and(|name| crate::kuna_armfloatreturn::base_pcs_helper(&name));
        ctx.arm_float_return = crate::kuna_armfloatreturn::applies(self) && !helper;
        ctx.arm_float_args = crate::kuna_armfloatargs::applies(self) && !helper;
        ctx.arm_base_model = self
            .defaultfp
            .clone()
            .filter(|_| crate::kuna_armfloatreturn::applies(self));
        ctx.arm_helper_model = crate::kuna_armfloatreturn::applies(self)
            .then(|| crate::kuna_typedcallabi::soft_model(self, Some(false)))
            .flatten();
        ctx.float_arg_registers = crate::kuna_typedcallabi::image_evidence(self);
        ctx.soft_float_model = crate::kuna_typedcallabi::soft_model(self, ctx.float_arg_registers);
        ctx.soft_float_declarations = ctx
            .soft_float_model
            .clone()
            .filter(|_| crate::kuna_typedcallabi::without_fpu(self));
        ctx.vfp_variadic = crate::kuna_vfpvariadic::applies(self);
        ctx.caller_extends_returns_from = crate::kuna_typedcallabi::caller_extends_from(self);
        ctx.vararg_floats = crate::kuna_varargretreg::image_vararg_floats(self);
        ctx.narrow_ext = crate::kuna_narrowext::rules(self);
        ctx.defaultfp = self.defaultfp.as_ref().map(|model| {
            if ctx.arm_float_return {
                let backfill = ctx.arm_float_args;
                let mut built = self.arm_widened_models.borrow_mut();
                if let Some((_, _, widened)) = built.iter().find(|(from, b, _)| Rc::ptr_eq(from, model) && *b == backfill) {
                    return widened.clone();
                }
                let widened = crate::kuna_armfloatreturn::model(model, ctx.manage(), backfill);
                built.push((model.clone(), backfill, widened.clone()));
                widened
            } else {
                model.clone()
            }
        });
        // An explicit `option protoeval <model>` outranks the spec's own
        // `<eval_current_prototype>` nomination (see `crate::kuna_evalcurrentproto`).
        // With neither, the handle's own accessor falls back to `defaultfp`.
        ctx.evalfp_current = self.evalfp_current.clone().or_else(|| self.evalfp_current_spec.clone());
        // Carry the cspec's return-address storage (C++ `glb->defaultReturnAddr`)
        // so the per-function `Funcdata::testForReturnAddress` can detect a
        // BRANCHIND that is really a tail return through the return-address
        // register (the Switch-return jump-table failure mode `fail_return`).
        ctx.default_return_addr = self.default_return_addr.clone();
        ctx.fast_call_fp = self.get_model(crate::kuna_fastcall::MODEL).cloned();
        ctx.indirect_return_addr = self
            .default_return_addr
            .clone()
            .or_else(|| self.translate.probe_register_varnode(b"ra"));
        ctx.trim_recurse_max = self.trim_recurse_max;
        ctx.max_implied_ref = self.max_implied_ref;
        ctx.max_term_duplication = self.max_term_duplication;
        ctx.return_single = self.return_single;
        let ids = |names: &[&[u8]]| -> Vec<kuna_base::types::uint4> {
            names
                .iter()
                .filter_map(|nm| self.userops.get_op_by_name(nm).map(|u| u.get_index() as kuna_base::types::uint4))
                .collect()
        };
        ctx.x87_empty_storage = crate::p4_calls::kuna_x87emptyreturn::storage(self);
        ctx.retsysreg_userops = ids(crate::kuna_retsysreg::STATE_USEROP_NAMES);
        ctx.retsysreg_cop_userops = ids(crate::kuna_retsysreg::COP_USEROP_NAMES);
        ctx.context_restore_userops = ids(crate::p4_calls::kuna_restoredreturn::RESTORE_USEROP_NAMES);
        ctx.context_save_userops = ids(crate::p4_calls::kuna_restoredreturn::SAVE_USEROP_NAMES);
        ctx.context_load_userops = ids(crate::p4_calls::kuna_restoredreturn::LOAD_USEROP_NAMES);
        ctx.context_store_userops = ids(crate::p4_calls::kuna_restoredreturn::STORE_USEROP_NAMES);
        ctx.exception_return_userops = ids(crate::p4_calls::kuna_restoredreturn::EXCEPTION_USEROP_NAMES);
        ctx.stack_addr_arg_trial = self.stack_addr_arg_trial;
        ctx.callee_filled_arg = self.callee_filled_arg;
        ctx.tasking_c = self.tasking_c
            && self.print.out_lang() == crate::kuna_lang::OutLang::C
            && crate::kuna_wordc::applies(self);
        ctx.copied_const = self.copied_const && crate::p4_calls::kuna_copiedconst::applies_to(&self.archid);
        ctx.import_tested_arg =
            self.import_tested_arg && crate::p4_calls::kuna_importtestedarg::applies_to(&self.archid);
        ctx.frame_record_kept = self.archid.starts_with("AARCH64:");
        ctx.frameless_home = self.frameless_home; // framelesshome
        // (kuna) carry the big-endian pair-order gate so `kuna_bejoin` reaches
        // `option bejoin` via `glb`.
        ctx.be_join = self.be_join;
        ctx.be_join_pass = self.be_join_pass;
        ctx.call_wide = self.call_wide;
        // (kuna) carry the Rust return-ABI gate and the detected source language
        // so `kuna_rustabi` reaches both via `glb`.
        ctx.rust_abi = self.rust_abi;
        ctx.source_lang = self.source_lang();
        ctx.fat_str = self.fat_str;
        ctx.go_morestack = self.go_morestack;
        ctx.rust_probestack = self.rust_probestack;
        ctx.x86_dynamic_elf = self.x86_dynamic_elf;
        ctx.chkstk_darwin = self.chkstk_darwin && self.image_apple && crate::kuna_chkstkdarwin::applies_to(&self.archid);
        ctx.stack_abi_align = crate::kuna_framealign::abi_stack_align(&self.archid);
        ctx.stack_frame_register = crate::kuna_framealign::frame_register(&self.archid);
        ctx.stack_entry_push = crate::kuna_framealign::entry_push(&self.archid, ctx.source_lang);
        ctx.type_vote = self.type_vote;
        ctx.tail_merge = self.tail_merge;
        ctx.tail_merge_split = self.tail_merge_split;
        ctx.go_bool = self.go_bool;
        ctx.go_write_barrier = self.go_write_barrier;
        ctx.go_new_type = self.go_new_type;
        ctx.swift_metadata_results = self.analysis_swifttypes;
        ctx.ptrauth_trap_userop = self
            .ptrauth_trap
            .then(|| self.userops.get_op_by_name(crate::kuna_ptrauthtrap::BREAKPOINT_USEROP))
            .flatten()
            .map(|u| u.get_index() as kuna_base::types::uint4);
        ctx.arm64e = self.archid.starts_with("AARCH64:LE:64:AppleSilicon:");
        ctx.name_style_angr = self.name_style_angr;
        ctx.name_style_ghidra = self.name_style_ghidra;
        // (kuna) carry the duplicate-declaration collapse gate so `emit_local_var_decls`
        // (which reads the ArchContext `arch`) sees `option dedupvardecls`.
        ctx.dedup_var_decls = self.dedup_var_decls;
        // (kuna GH-558) carry the comparison-presentation gate so the
        // `compareform canonical|original` option reaches
        // `ActionPresentCompareForm` via `glb` (the ArchContext read site).
        ctx.present_lessequal = self.present_lessequal;
        // (kuna) carry the remaining stage-model rule gates so their `option
        // <name> on|off` reaches the consuming Rule/Action via `glb` (each rule
        // reads `data.get_arch().<flag>`; the rule is registered `enabled=false`
        // so the live flag drives both the DIV default and the toggle).
        ctx.global_array_anchor = self.global_array_anchor;
        ctx.opaque_predicate = self.opaque_predicate;
        ctx.deobfuscate_mba = self.simplifies_mba();
        ctx.byte_store_width = self.byte_store_width;
        ctx.bool_branch_keep = self.bool_branch_keep;
        ctx.ret_branch = self.ret_branch; // (kuna) retbranch
        ctx.bool_ret = self.bool_ret && self.print.out_lang() == crate::kuna_lang::OutLang::C; // (kuna) boolbranch return
        ctx.flag_hoist = self.flag_hoist; // (kuna) flaghoist
        ctx.bool_ret_tree = self.bool_ret_tree && ctx.bool_ret; // (kuna) boolbranch tree
        ctx.tail_join = self.tail_join; // (kuna) tailjoin
        ctx.ret_split_global = self.ret_split_global; // retsplitglobal
        ctx.ret_split_limit = self.ret_split_limit; // retsplitlimit
        // (kuna) resolve the byte-shuffle user-op ids ONCE per program, so the
        // rule can name a CALLOTHER through the ArchSeam (the boundary
        // ArchContext carries no userop table).
        ctx.simd_shuffle_userops = crate::p3_dataflow::kuna_simdlane::SHUFFLE_USEROP_NAMES
            .iter()
            .filter_map(|nm| self.userops.get_op_by_name(nm).map(|u| u.get_index() as kuna_base::types::uint4))
            .collect();
        ctx.x87_float_to_int_userops = crate::kuna_x87truncate::USEROP_NAMES
            .iter()
            .filter_map(|nm| self.userops.get_op_by_name(nm))
            .filter(|u| u.get_inject_id().is_none())
            .map(|u| u.get_index() as kuna_base::types::uint4)
            .collect();
        ctx.hexagon_float_userops = crate::kuna_hexfloat::USEROP_NAMES
            .iter()
            .map(|nm| self.userops.get_op_by_name(nm).map(|u| u.get_index() as kuna_base::types::uint4))
            .collect::<Option<_>>()
            .unwrap_or_default();
        ctx.x87_integer_userops = crate::kuna_x87truncate::USEROP_NAMES
            .iter()
            .zip([2, 4, 8])
            .filter_map(|(name, width)| {
                self.userops.get_op_by_name(name).map(|u| (u.get_index() as kuna_base::types::uint4, width))
            })
            .collect();
        if self.aarch64_userop_lib || self.archid.starts_with("AARCH64:") {
            ctx.sve_cntb_userop = self.userops
                .get_op_by_name(b"SVE_cntb")
                .filter(|op| op.is_unspecialized())
                .map(|op| op.get_index() as u32);
            ctx.sve_dup_s_userop = self.userops.get_op_by_name(b"SVE_dup_s")
                .filter(|op| op.is_unspecialized())
                .map(|op| op.get_index() as u32);
        }
        ctx.float_rounding_userops = crate::kuna_roundingops::USEROP_NAMES
            .iter()
            .filter_map(|nm| self.userops.get_op_by_name(nm).map(|u| u.get_index() as kuna_base::types::uint4))
            .collect();
        ctx.return_branch = self.return_branch; // returnbranch
        ctx.recover_array_stride = self.recover_array_stride; // GH-8724 arraystride
        ctx.memset_recover = self.memset_recover; // GH-9230/1537 memsetrecover
        ctx.rodata_string = self.rodata_string; // (kuna) rodatastring
        ctx.heap_rodata_string = self.heap_rodata_string; // (kuna) heaprodatastring
        ctx.ptrdepthcap = self.ptrdepthcap; // (kuna) ptrdepthcap
        ctx.ptr_ptr = self.ptr_ptr; // (kuna) ptrptr
        ctx.frame_pointee = self.frame_pointee; // (kuna) framepointee
        ctx.call_target_type = self.call_target_type && self.ctypes; // (kuna) calltargettype: only C's own spelling needs it
        ctx.call_target_c = ctx.call_target_type && self.print.out_lang() == crate::kuna_lang::OutLang::C; // (kuna) calltargettype
        ctx.signedness = self.signedness; // (kuna) signedness: a result
        ctx.signedness_floor = self.signedness_floor();
        ctx.call_ret_void_c = self.print.out_lang() == crate::kuna_lang::OutLang::C; // (kuna) callrettype
        if self.float_globals {
            ctx.float_globals = self.kuna_float_globals.clone(); // (kuna) floatglobals
            ctx.float_globals_pending = self.kuna_float_globals.is_none() && self.kuna_float_scan.is_some();
        }
        ctx.bool_byte = self.bool_byte; // (kuna) boolbyte
        ctx.unknown_byte_is_char =
            self.realtypes && self.print.out_lang() == crate::kuna_lang::OutLang::C;
        ctx.unknown_is_integer =
            self.realtypes || self.print.out_lang() != crate::kuna_lang::OutLang::C;
        ctx.int_promotion = self.print.out_lang().profile().caps.integer_promotion;
        ctx.char_byte = self.char_byte; // (kuna) charbyte
        ctx.cast_arith = self.cast_arith && self.print.out_lang() == crate::kuna_lang::OutLang::C; // (kuna) castarith
        ctx.cast_index = self.cast_index && self.print.out_lang() == crate::kuna_lang::OutLang::C; // (kuna) castindex
        ctx.ptr_from_use = self.ptr_from_use; // (kuna) ptrfromuse
        ctx.char_ptr = self.char_ptr; // (kuna) charptr
        ctx.android_jni = self.android_jni;
        ctx.android_calls = Rc::clone(&self.android_calls);
        ctx.analysis_valuewitness = self.analysis_valuewitness; // (kuna) valuewitness
        ctx.elem_ptr = self.elem_ptr; // (kuna) elemptr
        ctx.elem_ptr_ranges = std::rc::Rc::clone(&self.globalref_ranges); // (kuna) elemptr
        ctx.section_table = self.section_table; // (kuna) ptrfromuse
        ctx.libctypes = self.analysis_libctypes; // (kuna) libctypes (kuna_libcfit)
        ctx.sdk_types = self.image_sdk_types; // (kuna) wintypes (kuna_libcfit)
        ctx.sdk_api = self.sdk_prototype.filter(|_| self.analysis_wintypes).map(|(prototype, exports)| {
            Rc::new(crate::kuna_procaddress::SdkApi::new(prototype, exports, self.archid.clone(), self.data_org().1))
        });
        ctx.recover_lowered_switch = self.recover_lowered_switch; // loweredswitch
        ctx.nul_terminator = self.nul_terminator; // nulterminator
        ctx.end_ptr_bound = self.end_ptr_bound; // endptrbound
        ctx.cast_object = self.cast_object; // castobject
        ctx.msvc_byval_decls = Rc::clone(&self.msvc_byval_decls);
        ctx.msvc_builders = Rc::clone(&self.msvc_builders);
        ctx.arg_clobber = self.arg_clobber; // argclobber
        ctx.pass_through = self.pass_through; // passthrough
        ctx.pass_through_imports = self.pass_through_imports; // passthrough on|bodies
        ctx.vcall_this = self.vcall_this; // vcallthis
        ctx.mixed_tail_ret = self.mixed_tail_ret; // mixedtailret
        ctx.cache_return = self.cache_return; // cachereturn
        ctx.readonly_calls = self.readonly_calls;
        ctx.persist_calls = self.persist_calls;
        // (kuna `calleereginputs custom`) a function's own evaluation sees the
        // same per-callee models its callers' flow does.
        ctx.kuna_custom_reg_callers = Rc::clone(&self.kuna_custom_reg_callers);
        ctx.kuna_custom_reg_models = Rc::clone(&self.kuna_custom_reg_models);
        ctx.narrow_args = self.narrow_args; // narrowargs
        ctx.narrow_locals = self.narrow_locals; // regnarrow
        ctx.pair_leftover = self.pair_leftover;
        ctx.narrow_ret = self.narrow_ret; // narrowret
        ctx.narrow_signed = self.narrow_signed; // regsigned
        ctx.flag_width = self.flag_width; // flagwidth
        ctx.vararg_shared_float = self.vararg_shared_float; // varargsharedfloat
        ctx.call_overlap = self.call_overlap; // calloverlap
        ctx.spill_arg_trial = self.spill_arg_trial; // spillargtrial
        ctx.index_alias_guard = self.index_alias_guard; // indexaliasguard
        ctx.call_array_extent = self.call_array_extent;
        ctx.stack_struct = self.stack_struct;
        ctx.array_extent = self.array_extent; // arrayextent
        ctx.counted_walk = self.counted_walk; // countedwalk
        ctx.array_size = self.array_size; // arraysize
        ctx.stack_alias_deadstore = self.stack_alias_deadstore; // stackalias
        ctx.private_registers = !self.pipeline_registers.is_empty();
        ctx.code_calls = crate::kuna_wordc::applies(self);
        if let Some(half) = self.defaultfp.as_ref().and_then(|model| crate::p4_calls::kuna_sharedslots::half_width(model)) {
            ctx.lane_join_width = half;
        }
        ctx.stack_views = self.stack_views;
        ctx.stack_alloc = self.stack_alloc;
        ctx.stack_alloc_scopes = self.stack_alloc
            && self.print.out_lang() == crate::kuna_lang::OutLang::C;
        ctx.stack_alloc_stacked_varargs = match self.archid.split(':').next() {
            Some("AARCH64") => crate::kuna_formatstring::target_vararg_abi(self) == crate::kuna_formatstring::VarargAbi::Nothing,
            family => matches!(family, Some("Hexagon" | "tricore")),
        };
        ctx.libc_names = self.libc_names; // libcnames
        ctx.devectorize_reduction = self.devectorize_reduction; // devectorize
        ctx.strlen_scan = self.strlen_scan; // strlenscan
        ctx.div_steps = self.div_steps; // divsteps
        ctx.stdio_macro = self.stdio_macro; // stdiomacro
        ctx.rep_string = self.rep_string; // repstring
        ctx.rep_string_frame = self.rep_string_frame; // repstring frame
        ctx.string_calls_exact = crate::kuna_fastfailnoreturn::archid_is_windows(&self.archid); // stringcalls
        ctx.string_calls = self.string_calls.fires(ctx.string_calls_exact); // stringcalls
        ctx.region_structure = self.region_structure; // regionstructure
        ctx.guard_arm = self.guard_arm; // guardarm
        ctx.loop_continue = self.loop_continue;
        ctx.loop_continue_record = self.loop_continue_record; // loopcontinue auto
        ctx.loop_continue_heads = self.loop_continue_heads; // loopcontinue auto
        ctx.do_while_continue =
            self.print.out_lang().profile().forms.do_while != crate::kuna_lang::DoWhileForm::RustLoopBreakIf;
        ctx.goto_next = self.goto_next; // gotonext
        ctx.post_increment = self.post_increment && self.print.out_lang() == crate::kuna_lang::OutLang::C;
        ctx.loop_cond_hoist = self.loop_cond_hoist; // loopcondhoist
        ctx.region_loop_refine = self.region_loop_refine; // regionlooprefine
        ctx.region_edge_order = self.region_edge_order; // regionedgeorder
        ctx.region_false_clause = self.region_false_clause; // regionfalseclause
        ctx.outline_spec = self.outline_spec.clone(); // outline
        ctx.remove_cleanup_code = self.remove_cleanup_code; // cleanupcode
        ctx.vararg_save = self.vararg_save; // varargsave
        ctx.kuna_stdarg_clash = self.kuna_stdarg_clash.clone();
        ctx.vararg_save_aapcs64 =
            self.archid.starts_with("AARCH64:") && !self.archid.ends_with(":windows") && !self.image_apple;
        ctx.win64_home_slots = self.archid.starts_with("x86:LE:64:")
            && crate::kuna_fastfailnoreturn::archid_is_windows(&self.archid);
        ctx.kuna_locked_call_audit = self.kuna_locked_call_audit;
        ctx.linux_syscall = self.linux_syscall.fires(self.image_linux_elf); // (kuna) linuxsyscall
        ctx.msvc_str_append = self.msvc_str_append; // msvcstrappend
        ctx.slot_barrier = self.slot_barrier; // slotbarrier
        ctx.slot_barrier_userops = crate::p3_dataflow::kuna_slotbarrier::userop_ids(&self.userops, self.slot_barrier);
        ctx.octeon_effects = self.octeon_effects; // octeoneffects
        ctx.octeon_ehb = self.userops.get_op_by_name(b"octeon_ehb")
            .filter(|op| op.get_inject_id().is_none())
            .map(|op| op.get_index() as u32);
        ctx.octeon_memory_userops =
            crate::kuna_octeoneffects::userop_ids(&self.userops, self.octeon_effects, &self.octeon_upstream_inject);
        if self.archid.starts_with("Carmel:") {
            ctx.carmel_entry_word = true;
            ctx.carmel_mask_userops = crate::p2_lift::kuna_returnbranch::kuna_carmelmask::USEROP_NAMES
                .iter()
                .filter_map(|name| self.userops.get_op_by_name(name).map(|op| op.get_index() as u32))
                .collect();
            ctx.carmel_call_guards = crate::p4_calls::kuna_callguards::BEHIND_CALL
                .map(|name| self.userops.get_op_by_name(name.as_bytes()).map(|op| op.get_index() as u32));
        }
        ctx.x64_syscall = self.x64_syscall; // (kuna) x64syscall
        ctx.x64_syscall_memory_target = self.archid == "x86:LE:64:default:gcc";
        ctx.x64_float_lane = self.archid.starts_with("x86:LE:64:");
        ctx.x86_32_slots = self.archid.starts_with("x86:LE:32:");
        ctx.zext_word_writes = self.archid.starts_with("x86:LE:64:") || self.archid.starts_with("AARCH64:");
        ctx.stack_args_from_registers = crate::p4_calls::kuna_passthrough::stores_registers_as_arguments(&self.archid);
        ctx.syscall_regs_family = crate::kuna_syscallregs::SyscallFamily::from_archid(&self.archid);
        if ctx.syscall_regs_family == Some(crate::kuna_syscallregs::SyscallFamily::AArch64) {
            ctx.horizon_svc = self.horizon_svc;
        }
        ctx.syscall_regs = self.syscall_regs.fires(self.image_os_userland || ctx.horizon_svc.is_some());
        ctx.syscall_regs_userops =
            crate::kuna_syscallregs::userop_ids(&self.userops, ctx.syscall_regs_family);
        ctx.peb_names = self.peb_names.fires(
            crate::kuna_fastfailnoreturn::archid_is_windows(self.get_description()),
            self.image_windows_user,
        ); // (kuna) pebnames
        ctx.struct_synth = self.struct_synth; // (kuna) structsynth
        ctx.struct_synth_shard = self.struct_synth_shard.clone();
        ctx.struct_merge = self.struct_merge; // (kuna) structmerge
        ctx.struct_headless = self.struct_headless; // (kuna) structheadless
        ctx.field_type = self.field_type; // (kuna) fieldtype
        // (kuna) resolve the `SYSCALL` user-op ids ONCE per program, for the same
        // reason `simd_shuffle_userops` above is resolved here: the boundary
        // ArchContext carries no userop table.  An op a compiler spec has
        // specialized with its own `<callotherfixup>` carries an injection id and
        // is left out, so the spec's model wins.
        ctx.x64_syscall_userops = self
            .userops
            .get_op_by_name(crate::kuna_x64syscall::USEROP_NAME)
            .filter(|u| u.get_inject_id().is_none())
            .map(|u| vec![u.get_index() as kuna_base::types::uint4])
            .unwrap_or_default();
        ctx.switch_selector_guard = self.switch_selector_guard; // switchselector
        ctx.lowered_switch_linear = self.lowered_switch_linear; // loweredswitch linear|all
        ctx.lowered_switch_tree = self.lowered_switch_tree; // loweredswitch tree|all
        ctx.lowered_switch_compiled = self.lowered_switch_compiled; // loweredswitch auto
        ctx.cond_fold = self.cond_fold; // condfold
        ctx.cond_fold_chain = self.cond_fold_chain; // condfold noreturn|auto
        ctx.cond_stmts = self.cond_stmts; // condstmts
        ctx.cond_stmts_nest = self.cond_stmts_nest; // condstmts nest
        ctx.goto_reduce = self.goto_reduce; // gotoreduce
        ctx.flatten_ifelse = self.flatten_ifelse; // ifelseflatten
        ctx.revert_cross_jumps = self.revert_cross_jumps; // crossjumprevert
        ctx.dedup_ite_tail = self.dedup_ite_tail; // dedupitetail
        ctx.latch_join = self.latch_join; // dedupitetail latch
        ctx.latch_thread = self.latch_thread; // dedupitetail thread
        ctx.latch_thread_inner = self.latch_thread_inner; // dedupitetail threadall
        ctx.test_sink = self.test_sink; // testsink
        ctx.thread_guard = self.thread_guard; // threadguard
        ctx.nested_exit = self.nested_exit; // nestedexit
        ctx.volatile_shape = self.volatile_shape; // volatileshape
        ctx.head_sink = self.head_sink; // headsink
        ctx.test_join = self.test_join; // testjoin
        ctx.test_join_entry = self.test_join_entry; // testjoin entry
        ctx.test_step = self.test_step; // testsink step
        ctx.iteregion = self.iteregion; // iteregion (diamond -> ?: ternary, runtime-choice)
        ctx.iteregion_record = self.iteregion_record; // iteregion auto
        ctx.null_else = self.null_else; // nullelse
        ctx.iteexpr = self.iteexpr; // iteexpr (computed-arm ?: extension, runtime-choice)
        ctx.iteboolean = self.iteboolean; // iteboolean (0/1 select -> boolean assignment)
        ctx.store_sink = self.store_sink && self.print.out_lang() == crate::kuna_lang::OutLang::C; // storesink: only C prints the stores
        ctx.param_copy_hoist = self.param_copy_hoist; // paramcopyhoist (parameter copy-shadow -> entry block)
        ctx.duplicate_shared_returns = self.duplicate_shared_returns; // returndup
        ctx.duplicate_call_returns = self.duplicate_call_returns; // returndup calls
        ctx.returndup_record = self.returndup_record; // returndup auto
        ctx.returndup_triangle = self.returndup_triangle; // rettriangle (one-block-if join)
        ctx.exit_join = self.exit_join; // exitjoin
        ctx.exit_thread = self.exit_thread; // exitthread
        ctx.tail_form = self.tail_form.map(|p| crate::p8_structure::kuna_tailform::TailFormPolicy { elide_void: self.voidtailreturn, tail_else: self.tail_else, loop_test: self.loop_test, ..p }); // tailform
        ctx.ret_shape = crate::p8_structure::kuna_retshape::RetShapePolicy { loop_test: self.loop_test, guard_fold: self.ret_shape.guard_fold && self.print.out_lang().profile().caps.comma_expression, ..self.ret_shape }; // returndup auto; guardfold prints a comma operand, which only C has
        ctx.early_return = self.early_return; // earlyreturn
        ctx.switch_return = self.switch_return; // switchreturn
        ctx.recover_loop_break = self.recover_loop_break; // loopbreak_recovery
        ctx.fold_call_returns = self.fold_call_returns; // foldcallret
        ctx.mark_indirect_only = self.mark_indirect_only; // indirectonly
        ctx.type_merge = self.type_merge; // typemerge
        ctx.strip_stack_guard = self.strip_stack_guard; // stackguard
        ctx.stack_guard_fold = self.stack_guard_fold; // stackguard fold
        ctx.strip_msvc_stack_guard = self.strip_msvc_stack_guard; // msvcstackguard
        ctx.go_bounds = self.go_bounds;
        ctx.go_keep_divide_checks = self.archid.starts_with("AARCH64:");
        ctx.strip_security_check = self.strip_security_check; // securitycheck
        ctx.branch_flip = self.branch_flip; // branchflip (negated-guard branch flipping)
        // (kuna) carry the whiledo->for reroll gate (C++ `glb->analyze_for_loops`)
        // so `ActionStructureTransform` reaches it for
        // `Funcdata::finalize_forloop_transform`.
        // (kuna outlang) A language with no C-style `for` header must not have the
        // reroll run at all. `finalize_forloop_transform` physically MOVES the
        // initializer and increment ops into the header's slots and suppresses
        // them from the body; rendering that as a `while` would drop them, and
        // moving them back at print time would let a `continue` skip the
        // increment. With the gate off they stay where the CFG put them, which is
        // already the `while` shape. `caps.c_for` is true for C, so the C path is
        // unchanged.
        ctx.analyze_for_loops =
            self.analyze_for_loops && self.print.out_lang().profile().caps.c_for;
        // Carry the `nanignore all` flag (C++ `glb->nan_ignore_all`) so
        // `RuleIgnoreNan` reaches it via `glb`.
        ctx.nan_ignore_all = self.nan_ignore_all;
        ctx.nan_ignore_compare = self.nan_ignore_compare;
        ctx.nan_test_explicit = self.archid.starts_with("MIPS:");
        // Share the populated data-type factory so `ActionInferTypes` (run via
        // `glb`) reaches the same interned core types this side cached.
        ctx.types = Some(self.types_rc());
        // Share the decoded-string manager (C++ `glb->stringManager`) so the
        // per-function `Funcdata::getInternalString` registers internal strings
        // into the very instance the printer reads back on this architecture.
        ctx.internal_strings = Some(Rc::clone(&self.string_manager));
        // Jump-table recovery constants (C++ `glb->max_jumptable_size` /
        // `funcptr_align`) and the load image (C++ `glb->loader`) so the
        // jump-table emulator reaches the read-only switch table.
        ctx.max_jumptable_size = self.max_jumptable_size;
        ctx.alias_block_level = self.alias_block_level;
        ctx.funcptr_align = self.funcptr_align;
        // (kuna) GH-9191: carry the modulo/and-mask jump-table index-bound gate
        // (`option switchmodbound`) so `JumpBasic::recoverModel` reaches it.
        ctx.switch_modulo_bound = self.switch_modulo_bound;
        ctx.switch_extent = self.switch_extent;
        ctx.ppc64_switch = matches!(
            self.archid.as_str(),
            "PowerPC:BE:64:default:default" | "PowerPC:BE:64:default:elfv2" | "PowerPC:LE:64:default:default"
        );
        ctx.lazy_entry_starts = Rc::clone(&self.lazy_entry_starts);
        // (kuna) carry the constant-select indirect-branch gate
        // (`option constselectjump`) so `JumpTable::recoverModel` reaches it.
        ctx.const_select_jump = self.const_select_jump;
        // (kuna, angr) carry the CBRANCH-guard jump-table index-bound gate
        // (`option switchguardbound`) so `JumpBasic::recoverModel` reaches it.
        ctx.highslice_guard = self.highslice_guard;
        ctx.switch_guard_bound = self.switch_guard_bound;
        // (kuna, angr) carry the loop-carried-base relative-offset jump-table gate
        // (`option switchsharedcase`) so `JumpBasic::recoverModel` reaches it.
        ctx.switch_shared_case = self.switch_shared_case;
        // (kuna, angr) carry the multi-predecessor unrolled-guard jump-table gate
        // (`option switchmultipred`) so `JumpBasic::checkUnrolledGuard` reaches it.
        ctx.switch_multi_pred = self.switch_multi_pred;
        // (kuna, angr) carry the interleaved unrolled-guard partial-flow gate
        // (`option unrolledguard`) so `FlowInfo::collectEdges` reaches it.
        ctx.unrolled_guard = self.unrolled_guard;
        // (kuna) carry the shared-partial gate (`option jtsharepartial`) so
        // `Funcdata::stage_jump_table` reaches it.
        ctx.jumptable_share_partial = self.jumptable_share_partial;
        ctx.dead_cascade = self.dead_cascade;
        ctx.rulecache = self.rulecache;
        ctx.loader = Some(self.translate.loader_rc());
        // Carry the read-only-propagation switch (C++ `glb->readonlypropagate`,
        // flipped by `option readonly`) so `ActionVarnodeProps` reaches it to gate
        // `Funcdata::fillinReadOnly` (the readonly-RAM-global constant fold).
        ctx.readonlypropagate = self.readonlypropagate;
        // (kuna `dynrelocs`) Carry the PT_GNU_RELRO-frozen dynamic-relocation
        // slots so `ActionVarnodeProps` folds those loads with global read-only
        // propagation still off. `Rc` clone: the list is built once at load.
        ctx.dynreloc_const = Rc::clone(&self.dynreloc_const);
        ctx.litpool_const = Rc::clone(&self.litpool_const);
        ctx.kuna_call_entries = Rc::clone(&self.kuna_call_entries);
        ctx.kuna_stated_stack = self.kuna_stated_stack.clone();
        ctx.func_sizes = Rc::clone(&self.func_sizes);
        // Carry the data-type-splitting toggle bits (C++ `glb->split_datatype_config`)
        // so `SplitDatatype` / `RuleSplit{Copy,Load,Store}` reach them per function.
        ctx.split_datatype_config = self.split_datatype_config;
        // Snapshot the global symbol table onto `glb` so the per-function
        // `setVarnodeProperties` can run `localmap->queryProperties`'s walk into
        // the global scope (C++ `glb` reaches the live `symboltab`; the merged
        // kuna `glb` is a skeleton, so the global scope is wired here, after every
        // `map addr`).  Global-mapped varnodes then pick up `persist`/`addrtied`
        // and their stores survive `ActionDeadCode`.
        // Both whole-`symboltab` derivations come from one memoized read, so they
        // are always the same generation of the database as each other.
        let (global_query, callee_protos) = self.symbol_snapshots();
        ctx.global_query = Some(global_query);
        // (kuna, Phase 3) the ghidra-mode lazy provider rides the handle so the
        // global reads above query through it; None on the standalone path.
        ctx.remote_scope = self.remote_scope.clone();
        // Snapshot every source-declared callee prototype (parked on the global
        // FunctionSymbols by `set_function_prototype_pieces`) so the per-function
        // `ActionDefaultParams` copies a known callee's locked `FuncProto` into the
        // call site (C++ `coreaction.cc:2385` `fc->copy(otherfunc->getFuncProto())`).
        ctx.callee_protos = callee_protos;
        ctx.loader_transfer_sites = Rc::clone(&self.loader_transfer_sites);
        ctx.loader_mips_imports = Rc::clone(&self.loader_mips_imports);
        ctx.loader_call_imports = Rc::clone(&self.loader_call_imports);
        ctx.stated_kept_registers = Rc::clone(&self.stated_kept_registers);
        ctx.kept_at_calls = Rc::clone(&self.kept_at_calls);
        ctx.loader_glibc_imports = Rc::clone(&self.loader_glibc_imports);
        ctx.nullable_relocations = Rc::clone(&self.nullable_relocations);
        ctx.nullable_literal_values = Rc::clone(&self.nullable_literal_values);
        // (kuna) The convention each of those callees was DECLARED under, keyed
        // the same way the pieces are (entry address).  The declaration names the
        // function, the parked pieces carry that name, and the read side
        // (`ArchContext::callee_proto_model`) is address-keyed — so the join
        // happens here, once per drive, rather than at every call site.
        ctx.callee_proto_models =
            if self.declared_proto_models.is_empty()
                && self.declared_proto_models_at.is_empty()
                && self.explicit_proto_models_at.is_empty()
            {
                Vec::new()
            } else {
                ctx.callee_protos
                    .iter()
                    .filter_map(|(space_index, offset, pieces)| {
                        self.declared_model_keyed((*space_index, *offset), &pieces.name)
                            .map(|m| (*space_index, *offset, Rc::clone(m)))
                    })
                    .collect()
            };
        ctx.bound_proto_models = Rc::clone(&self.loader_proto_models);
        ctx.stated_entries = Rc::clone(&self.stated_entries);
        ctx.swift_abi = self.loader_swift_abi.clone();
        ctx.vftables = self.loader_vftables.clone();
        ctx.swift_enum_cases = Rc::clone(&self.loader_swift_enum_cases);
        ctx.delphi_register = crate::p4_calls::kuna_delphiregister::applies(self);
        ctx.virtual_this = crate::p4_calls::kuna_calleereginputs::virtual_this(self);
        // Carry the constant-pointer-inference config (C++ `glb->infer_pointers`)
        // and the ordered inferable-pointer spaces (C++ `glb->inferPtrSpaces`,
        // built by cacheAddrSpaceProperties) so `ActionConstantPtr` (run via
        // `glb`) can rewrite a mapped global-constant address into a typed
        // `PTRSUB(spacebase,off)`.
        ctx.infer_pointers = self.infer_pointers;
        ctx.blob_entries = Rc::clone(&self.blob_entries);
        ctx.infer_ptr_spaces = self.infer_ptr_spaces.clone();
        // Snapshot the tracked-register database (C++ `glb->context`'s track base,
        // populated by `set track`) so `ActionConstbase` can query it for the
        // function entry address through the detached per-function skeleton.
        ctx.tracked_sets = self.with_context_db(|db| db.clone_trackbase());
        let loader_seeds = |entry: &Address| self.loader_entry_tracks.contains_key(entry)
            || self.loader_mips_t9.is_some();
        if let Some(entry) = entry.filter(|&entry| loader_seeds(entry)) {
            let mut track = ctx.tracked_sets.get_value(entry).clone();
            let before = track.len();
            for seed in self.loader_entry_tracks.get(entry).into_iter().flatten() {
                if !track.iter().any(|value| value.loc == seed.loc) {
                    track.push(seed.clone());
                }
            }
            if let Some((loc, probe)) = self.loader_mips_t9.as_ref() {
                if !track.iter().any(|value| value.loc == *loc) {
                    if let Some(val) = probe(entry) {
                        track.push(kuna_sleigh::globalcontext::TrackedContext { loc: loc.clone(), val });
                    }
                }
            }
            if track.len() != before {
                if let Some(stop) = entry.get_offset().checked_add(1) {
                    let end = Address::new(Rc::clone(entry.get_space().unwrap()), stop);
                    *ctx.tracked_sets.clear_range(entry, &end) = track;
                }
            }
        }
        // A nested drive recovers a callee for its caller, so it does not read what
        // was stated for that callee alone.
        let stated = entry
            .map(|entry| (entry, crate::kuna_entryregister::at_entry(self, entry, self.kuna_drive_publishes())))
            .filter(|(_, stated)| !stated.is_empty());
        if let Some((entry, stated)) = stated {
            let mut track = ctx.tracked_sets.get_value(entry).clone();
            crate::kuna_entryregister::merge(&mut track, &stated);
            // `kuna_entryregister::apply` refuses to state a value for an entry that has
            // no exclusive end; one stated for every function does not reach it.
            if let Some(stop) = entry.get_offset().checked_add(1) {
                let end = Address::new(Rc::clone(entry.get_space().unwrap()), stop);
                *ctx.tracked_sets.clear_range(entry, &end) = track;
                ctx.entry_registers = stated;
            }
        }
        Rc::new(ctx)
    }

    /// The two whole-`symboltab` derivations for the `Funcdata` being built,
    /// reusing the ones the previous function got while `symboltab` has not
    /// moved since (`Database::kuna_generation`).
    fn symbol_snapshots(&self) -> (Rc<crate::context::GlobalQuery>, CalleeProtoSnapshot) {
        if !self.kuna_snapshot_cache {
            return (
                Rc::new(self.symboltab.build_global_query()),
                Rc::new(self.symboltab.build_callee_proto_pieces()),
            );
        }
        let mut slot = self.symbol_snapshots.borrow_mut();
        let generation = self.symboltab.kuna_generation();
        if slot.generation != Some(generation) {
            *slot = SymbolSnapshots { generation: Some(generation), ..SymbolSnapshots::default() };
        }
        (
            Rc::clone(
                slot.global_query
                    .get_or_insert_with(|| Rc::new(self.symboltab.build_global_query())),
            ),
            Rc::clone(
                slot.callee_protos
                    .get_or_insert_with(|| Rc::new(self.symboltab.build_callee_proto_pieces())),
            ),
        )
    }

    /// Turn the `build_arch_handle` symbol-snapshot memoization on or off (on by
    /// default; `KUNA_NO_SYMBOL_SNAPSHOT_CACHE` turns it off at construction).
    /// The two paths must agree -- this exists so a test can compare them.
    pub fn set_symbol_snapshot_cache(&mut self, on: bool) {
        self.kuna_snapshot_cache = on;
        *self.symbol_snapshots.borrow_mut() = SymbolSnapshots::default();
    }

    /// Insert the analysis-only fspec/iop/join spaces into the single engine
    /// manager, mirroring C++ `Architecture::restoreFromSpec`
    /// (architecture.cc:638-640): `FspecSpace`, then `IopSpace`, then
    /// `JoinSpace`, each appended at `numSpaces()`.  Idempotent — re-running
    /// init must not double-insert (the manager rejects a duplicate name).
    fn insert_ir_call_spaces(&mut self) -> KunaResult<()> {
        use kuna_base::space::{FspecSpace, IopSpace, JoinSpace};
        let big_end = self
            .manage()
            .get_default_code_space()
            .map(|s| s.is_big_endian())
            .unwrap_or(false);
        // Already inserted (re-init): the engine manager already carries them.
        if self.manage().get_fspec_space().is_some() {
            return Ok(());
        }
        let manager = self.translate.manager_mut();
        let next = manager.num_spaces();
        manager.insert_space(Rc::new(FspecSpace::new(next)))?;
        let next = manager.num_spaces();
        manager.insert_space(Rc::new(IopSpace::new(next)))?;
        let next = manager.num_spaces();
        manager.insert_space(Rc::new(JoinSpace::new(next, big_end)))?;
        Ok(())
    }

    /// Create a `SpacebaseSpace` (a \e virtual stack space) backed by a base
    /// register, mirroring C++ `Architecture::addSpacebase` (architecture.cc:564).
    ///
    /// A new [`SpacebaseSpace`](kuna_base::space::SpacebaseSpace) is constructed
    /// at `numSpaces()`, optionally marked reverse-justified, inserted into the
    /// **single** engine manager (so it gets its `'s'` shortcut and, when named
    /// `"stack"`, becomes the manager's formal stack space), and its base
    /// register location attached via `addSpacebasePointer`.
    ///
    /// \param basespace is the address space underlying the stack (e.g. `ram`)
    /// \param nm is the name of the new space (`"stack"` for the formal one)
    /// \param ptrdata is the register location acting as a pointer into the space
    /// \param trunc_size is the (possibly truncated) register size that fits the space
    /// \param isreversejustified is \b true if small variables are justified opposite of endianness
    /// \param stack_growth is \b true if a stack in this space grows in the negative direction
    /// \param is_formal is the indicator for the \e formal stack space
    #[allow(clippy::too_many_arguments)] // C++ Architecture::addSpacebase signature
    fn add_spacebase(
        &mut self,
        basespace: &Rc<kuna_base::space::AddrSpace>,
        nm: &str,
        ptrdata: &kuna_base::space::VarnodeStorage,
        trunc_size: int4,
        isreversejustified: bool,
        stack_growth: bool,
        is_formal: bool,
    ) -> KunaResult<()> {
        use kuna_base::space::SpacebaseSpace;
        // C++: `int4 ind = numSpaces();` then `new SpacebaseSpace(this, translate,
        // nm, ind, truncSize, basespace, ptrdata.space->getDelay()+1, isFormal)`.
        let big_end = basespace.is_big_endian(); // C++ `t->isBigEndian()`
        // C++ `ptrdata.space->getDelay()+1`: the heritage delay is one past the
        // delay of the space the base register lives in (dereferencing a null
        // ptrdata.space is C++ UB -> panic).
        let dl = ptrdata
            .space
            .as_ref()
            .expect("addSpacebase: base register has a null space (C++ UB)")
            .get_delay()
            + 1;
        let manager = self.translate.manager_mut();
        let ind = manager.num_spaces();
        let spc = Rc::new(SpacebaseSpace::new(
            nm,
            ind,
            trunc_size as u32, // cast: int4 truncSize -> uint4 space size
            basespace,
            dl,
            is_formal,
            big_end,
        ));
        if isreversejustified {
            manager.set_reverse_justified(&spc);
        }
        manager.insert_space(Rc::clone(&spc))?;
        // C++ `addSpacebasePointer(spc, ptrdata, truncSize, stackGrowth)`: attach
        // the base register to the freshly-inserted spacebase space.
        manager.add_spacebase_pointer(&spc, ptrdata, trunc_size, stack_growth)?;
        Ok(())
    }

    /// Create the stack space and stack-pointer register from a cspec
    /// `<stackpointer>` element, mirroring C++ `Architecture::decodeStackPointer`
    /// (architecture.cc:983).  This is the cspec branch C++ `parseCompilerConfig`
    /// dispatches to `ELEM_STACKPOINTER`.
    ///
    /// Without this the engine manager has no `IPTR_SPACEBASE` space: `parse_machaddr`
    /// fails on `s0x…` stack addresses ("Bad address: s"), `get_stack_space()` is
    /// `None`, and `Funcdata.localmap` stays `None` — so stack-variable promotion
    /// can never fire.  General over any processor's cspec: the `register`/`space`
    /// attributes are read from the XML and resolved through the engine, with NO
    /// processor-name special-casing.
    ///
    /// The cspec XML is the one [`set_cspec_xml`](Architecture::set_cspec_xml)
    /// recorded; this borrows it (it must stay available for the later
    /// `<default_proto>` decode in [`build_default_proto`](Architecture::build_default_proto)).
    fn decode_stack_pointer(&mut self) -> KunaResult<()> {
        use kuna_base::xml::DocumentStorage;
        let Some(xml) = self.cspec_xml.clone() else {
            return Ok(()); // no cspec recorded: nothing to decode (degrade gracefully)
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        // The resolved .cspec root IS <compiler_spec> (C++ getTag("compiler_spec")).
        let Some(sp) = find_child(&root, "stackpointer") else {
            // No <stackpointer> in this cspec: leave the manager without a stack
            // space (C++ never reaches decodeStackPointer for such a spec).
            return Ok(());
        };

        // C++ attribute loop over <stackpointer>: register, space, growth,
        // reversejustify.  Defaults: stackGrowth=true (negative), reversejustify
        // false.
        let register_name = attr_str(&sp, "register").unwrap_or_default();
        // C++ `stackGrowth = decoder.readString() == "negative"`.
        let stack_growth =
            attr_str(&sp, "growth").map(|g| g == "negative").unwrap_or(true);
        let isreversejustify =
            attr_str(&sp, "reversejustify").map(|s| s == "true").unwrap_or(false);
        let space_name = attr_str(&sp, "space");

        // C++: `if (basespace == 0) throw "missing space attribute"`.
        let space_name = space_name.ok_or_else(|| {
            KunaError::lowlevel("stackpointer element missing \"space\" attribute")
        })?;
        let basespace = self
            .manage()
            .get_space_by_name(&space_name)
            .cloned()
            .ok_or_else(|| {
                KunaError::lowlevel(format!("stackpointer space \"{space_name}\" not found"))
            })?;

        // C++ `translate->getRegister(registerName)` -> the base-register location.
        let point_num = self.get_register_varnode(register_name.as_bytes())?;
        let point = kuna_sleigh::translate::storage_from_varnode_data(&point_num);

        // C++ truncation: if creating a stackpointer to a truncated space, truncate
        // the stackpointer to the space's address size.
        let mut trunc_size = point.size as int4;
        if basespace.is_truncated() && point.size > basespace.get_addr_size() {
            trunc_size = basespace.get_addr_size() as int4;
        }

        // Already created (re-init): the manager already carries the stack space.
        if self.manage().get_stack_space().is_some() {
            return Ok(());
        }

        // C++ `addSpacebase(basespace, "stack", point, truncSize, isreversejustify,
        // stackGrowth, true)` — create the "official" stackpointer.
        self.add_spacebase(
            &basespace,
            "stack",
            &point,
            trunc_size,
            isreversejustify,
            stack_growth,
            true,
        )
    }

    /// Decode the cspec `<funcptr align="N"/>` element into [`funcptr_align`]
    /// (C++ `Architecture::decodeFuncPtrAlign`, `architecture.cc:1048`,
    /// dispatched from `parseCompilerConfig`'s `ELEM_FUNCPTR` arm).
    ///
    /// The XML `align` attribute is a byte alignment (`2` for ARM word-aligned
    /// function pointers whose least-significant bit encodes the Thumb mode);
    /// `funcptr_align` stores the *bit position* of its first set bit (so
    /// `align="2"` → `funcptr_align = 1`), exactly as the C++ `while((align&1)==0)`
    /// loop computes.  An absent element leaves `funcptr_align = 0` (no alignment),
    /// matching the C++ default.  General over any cspec — no processor special-
    /// casing.  Feeds the kuna GH-8471 `RulePtrsubUndo` thumb-funcptr guard (and
    /// the already-ported `RuleFuncPtrEncoding`/jumptable readers of this field).
    ///
    /// [`funcptr_align`]: Architecture::funcptr_align
    fn decode_funcptr_align(&mut self) -> KunaResult<()> {
        use kuna_base::xml::DocumentStorage;
        let Some(xml) = self.cspec_xml.clone() else {
            return Ok(()); // no cspec recorded: leave funcptr_align = 0
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        // The resolved .cspec root IS <compiler_spec>; <funcptr> is a direct child.
        let Some(fp) = find_child(&root, "funcptr") else {
            return Ok(()); // no <funcptr> in this cspec: funcptr_align stays 0
        };
        let align: i64 = match attr_str(&fp, "align").and_then(|s| parse_int(&s)) {
            Some(a) => a as i64,
            None => return Ok(()), // malformed/absent attr: leave default
        };
        if align == 0 {
            self.funcptr_align = 0; // No alignment
            return Ok(());
        }
        // bits = position of the first set bit (C++ `while((align&1)==0) bits++`).
        let mut bits: int4 = 0;
        let mut a = align;
        while (a & 1) == 0 {
            bits += 1;
            a >>= 1;
        }
        self.funcptr_align = bits;
        Ok(())
    }

    /// Interpret a constant as a pointer into `spc` (C++ `Architecture::
    /// resolveConstant`, viewed as an `AddrSpaceManager`).  A thin wrapper over the
    /// shared engine manager so callers that hold `&self` (not the manager) can run
    /// the resolve — the per-function `glb` carries its own
    /// [`resolve_constant`](crate::context::ArchContext::resolve_constant), this is
    /// the architecture-side analogue used while building `inferPtrSpaces`.
    pub fn resolve_constant(
        &self,
        spc: &Rc<AddrSpace>,
        val: uintb,
        sz: int4,
        point: &Address,
        full_encoding: &mut uintb,
    ) -> KunaResult<Address> {
        if let Some(seg) = self.segment_def(spc.get_index()) {
            return Ok(seg.resolve(val, sz, point, full_encoding, |mem, at| {
                self.with_context_db(|db| db.get_tracked_value(mem, at))
            }));
        }
        self.manage().resolve_constant(spc, val, sz, point, full_encoding)
    }

    /// (kuna `segmentize`) The live segment definition for the space with index
    /// `i`, or `None` when the option is off or the space has none.
    fn segment_def(&self, i: int4) -> Option<&Rc<crate::kuna_segmentize::SegmentDef>> {
        usize::try_from(i).ok().and_then(|i| self.segment_defs.get(i)).and_then(|s| s.as_ref())
    }

    /// Compile each registered `<segmentop>` into a [`SegmentDef`] and apply
    /// the option (the kuna half of C++ `initializeSegments`; the resolvers it
    /// installs live in the per-function snapshot).  A segment op whose snippet
    /// has no local template (ghidra mode) is left out.
    ///
    /// [`SegmentDef`]: crate::kuna_segmentize::SegmentDef
    fn initialize_segments(&mut self) -> KunaResult<()> {
        let mut defs: Vec<Option<Rc<crate::kuna_segmentize::SegmentDef>>> = Vec::new();
        for i in 0..self.userops.num_segment_ops() {
            let Some(op) = self.userops.get_segment_op(i) else { continue };
            let Some(seg) = op.as_segment() else { continue };
            let Some(tpl) = self.pcodeinjectlib.get_tpl(seg.inject_id) else { continue };
            let payload = self.pcodeinjectlib.get_payload(seg.inject_id);
            let def = crate::kuna_segmentize::SegmentDef::build(
                seg,
                op.get_index(),
                payload,
                tpl,
                self,
                self.translate.manager_rc(),
                &self.opbehaviors,
            )?;
            while defs.len() <= i as usize {
                defs.push(None);
            }
            defs[i as usize] = Some(Rc::new(def));
        }
        self.segment_defs = defs;
        self.apply_segmentize();
        Ok(())
    }

    /// Put the boot-time effects of the segment ops in place: the near-pointer
    /// marking of each inferable space with a resolvable segment op (C++
    /// `cacheAddrSpaceProperties` -> `markNearPointers`) and the far-pointer
    /// data organization of the default data space (C++ `TypeFactory::setupSizes`).
    pub fn apply_segmentize(&mut self) {
        if self.segment_defs.iter().all(Option::is_none) {
            return;
        }
        for spc in self.infer_ptr_spaces.clone() {
            let Some(seg) = self.segment_def(spc.get_index()).filter(|s| s.has_resolve()) else { continue };
            self.manage().mark_near_pointers(&spc, seg.innerinsize);
        }
        let data_seg = self
            .manage()
            .get_default_data_space()
            .and_then(|spc| self.segment_def(spc.get_index()))
            .filter(|s| s.has_resolve() && s.supportsfarpointer)
            .cloned();
        if let Some(seg) = data_seg {
            self.types.set_size_of_pointer(seg.innerinsize);
            self.types.set_size_of_alt_pointer(seg.innerinsize + seg.baseinsize);
        }
    }

    /// Determine the minimum pointer size for each space and set up the ordered,
    /// filtered, deduplicated list of inferable spaces (C++
    /// `Architecture::cacheAddrSpaceProperties`, architecture.cc:671-707).
    ///
    /// Inferable spaces are the default code+data spaces plus anything the cspec
    /// `<global>` tag pushed onto `infer_ptr_spaces` (via [`decode_global`]), minus
    /// register spaces (`getDelay() == 0`), spacebase spaces, OTHER spaces, and
    /// overlays.  The list is sorted by space index and deduplicated, then the
    /// default *data* space is promoted to position 0 (so it is the first space a
    /// likely-pointer constant is tested against — the load-bearing line for the
    /// x86-64 global arrays this wave targets, whose `myarray`/`paiGlob` live in
    /// `ram`, the default data space).
    ///
    /// LOSS: the C++ segment-op near-pointer promotion (architecture.cc:696-700,
    /// `getSegmentOp(spc)` -> `markNearPointers`) is not transcribed — no
    /// `getSegmentOp(space)` lookup is wired here and no datatest exercises a
    /// segmented near-pointer space (x86 real-mode `seg:off`); for the flat
    /// spaces this wave's targets use, `getSegmentOp` is always null and the
    /// loop is a no-op.  General over any processor's cspec: the spaces are read
    /// from the manager and the cspec, with NO processor-name special-casing.
    ///
    /// [`decode_global`]: Architecture::decode_global
    pub fn cache_addr_space_properties(&mut self) {
        use kuna_base::space::spacetype;
        // copyList = inferPtrSpaces; push default code + data spaces.
        let mut copy_list: Vec<Rc<AddrSpace>> = self.infer_ptr_spaces.clone();
        let code_spc = self.manage().get_default_code_space().cloned();
        let data_spc = self.manage().get_default_data_space().cloned();
        if let Some(spc) = code_spc {
            copy_list.push(spc); // Make sure the default code space is present
        }
        if let Some(ref spc) = data_spc {
            copy_list.push(Rc::clone(spc)); // Make sure the default data space is present
        }
        self.infer_ptr_spaces.clear();
        // sort(copyList, AddrSpace::compareByIndex)
        copy_list.sort_by(|a, b| {
            if AddrSpace::compare_by_index(a, b) {
                std::cmp::Ordering::Less
            } else if AddrSpace::compare_by_index(b, a) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        let mut last_space: Option<Rc<AddrSpace>> = None;
        for spc in copy_list.into_iter() {
            if let Some(ref last) = last_space {
                if Rc::ptr_eq(last, &spc) {
                    continue; // dedup (sorted)
                }
            }
            last_space = Some(Rc::clone(&spc));
            if spc.get_delay() == 0 {
                continue; // Don't put in a register space
            }
            if spc.get_type() == spacetype::IPTR_SPACEBASE {
                continue;
            }
            if spc.is_other_space() {
                continue;
            }
            if spc.is_overlay() {
                continue;
            }
            self.infer_ptr_spaces.push(spc);
        }

        // Promote the default DATA space to position 0 (the inferring default).
        // (The C++ segment-op near-pointer markNearPointers loop is a LOSS here;
        // the defPos search still runs so the data space leads.)
        let mut def_pos: i32 = -1;
        if let Some(ref data) = data_spc {
            for (i, spc) in self.infer_ptr_spaces.iter().enumerate() {
                if Rc::ptr_eq(spc, data) {
                    def_pos = i as i32;
                    break;
                }
            }
        }
        if def_pos > 0 {
            self.infer_ptr_spaces.swap(0, def_pos as usize);
        }
    }

    /// Decode the cspec `<global>` element and seed the global scope's owned
    /// range tree (C++ `Architecture::decodeGlobal` + `addToGlobalScope`,
    /// `architecture.cc:816-848`, dispatched from `parseCompilerConfig`'s
    /// `ELEM_GLOBAL` arm at `architecture.cc:1276-1277` and the deferred
    /// `globalRanges` apply loop at `architecture.cc:1336-1337`).
    ///
    /// Each child `<range>`/`<register>` decodes to a [`RangeProperties`]; an
    /// empty `<range space="ram"/>` (no `first`/`last`) widens to the whole space
    /// (`Range::from_properties` sets `last = spc->getHighest()` when `seenLast`
    /// is false).  The resulting `Range` is added to the global scope's rangetree
    /// via `symboltab->addRange(globalScope, spc, first, last)`.
    ///
    /// This is THE boundary the revisit / global-persist path depends on: with the
    /// global scope owning the `ram` range, `Scope::queryProperties`'s `inScope`
    /// discovery branch (database.cc:1276-1281) returns
    /// `mapped | addrtied | persist` for any RAM Varnode with no covering Symbol,
    /// so global RAM stores survive `ActionDeadCode` and hold their call
    /// `INDIRECT`s.
    ///
    /// LOSS: the C++ overlay-space duplication (`addToGlobalScope`,
    /// architecture.cc:838-846) and the `inferPtrSpaces` push (architecture.cc:836,
    /// a pointer-inference stub) are not transcribed — no datatest exercises an
    /// overlay base space here, and `inferPtrSpaces` feeds only `TypeFactory`
    /// pointer inference (a separate stub).  General over any processor's cspec:
    /// the space names are read from the XML and resolved through the engine, with
    /// NO processor-name special-casing.
    /// (kuna `goreg`) Name and type the golang cspec's goroutine register.
    ///
    /// Mirrors `decode_global`'s `<register>` arm — the register's storage
    /// joins the global scope — then maps a type+name-locked `g` symbol typed
    /// `runtime.g *` over it (`crate::kuna_goreg`). Gated on the golang cspec
    /// being the active compiler spec (the `archid` compiler field); a
    /// no-register golang target (x86-32 reaches `g` through TLS) and every
    /// other image are untouched.
    fn kuna_install_goreg(&mut self) -> KunaResult<()> {
        let Some(reg) = crate::kuna_goreg::goroutine_register(&self.archid, self.go_version()) else {
            return Ok(());
        };
        let scope = match self.symboltab.get_global_scope() {
            Some(s) => s,
            None => return Ok(()),
        };
        let point = self.get_register_varnode(reg.as_bytes())?;
        let Some(spc) = point.space.clone() else { return Ok(()) };
        let first = point.offset;
        let last = first.wrapping_sub(1).wrapping_add(u64::from(point.size));
        self.infer_ptr_spaces.push(Rc::clone(&spc));
        self.symboltab.add_range(scope, Rc::clone(&spc), first, last);
        let gptr =
            crate::kuna_goreg::g_pointer_type(self.types(), self.go_layout())?;
        let addr = Address::new(spc, first);
        let (sid, _eref) =
            self.symboltab.add_symbol_mapped(scope, "g", gptr, &addr, &Address::new_invalid())?;
        self.symboltab.set_attribute(sid, crate::kuna_goreg::g_symbol_flags());
        Ok(())
    }

    fn decode_global(&mut self) -> KunaResult<()> {
        use kuna_base::address::{Range, RangeProperties};
        use kuna_base::marshal::{IdRegistry, XmlDecode};
        use kuna_base::xml::DocumentStorage;

        let Some(xml) = self.cspec_xml.clone() else {
            return Ok(()); // no cspec recorded: nothing to seed
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        // The resolved .cspec root IS <compiler_spec>; <global> is a direct child.
        let Some(global_el) = find_child(&root, "global") else {
            // No <global> in this cspec: the global scope owns no ranges (C++
            // never reaches addToGlobalScope for such a spec).
            return Ok(());
        };

        // C++ `Architecture::decodeGlobal`: openElement(GLOBAL); while
        // peekElement() != 0 { rangeProps.emplace_back(); rangeProps.back().decode(decoder); }
        // We decode the children directly (the kuna-base `RangeProperties::decode`
        // is a `Decoder` consumer, identical to C++).  Each `<range>`/`<register>`
        // becomes a `RangeProperties`, then `addToGlobalScope`'s `Range(props,this)`
        // + `symboltab->addRange`.
        let manager = self.translate.manager_rc();
        let registry = IdRegistry::with_base_ids();
        let scope = match self.symboltab.get_global_scope() {
            Some(s) => s,
            None => return Ok(()), // no global scope attached (degrade gracefully)
        };
        // Collect the resolved (space, first, last) triples first, so the register
        // arm can borrow `self.translate` (via `get_register_varnode`) before the
        // `&mut self.symboltab.add_range` below.
        let mut to_add: Vec<(Rc<AddrSpace>, uintb, uintb)> = Vec::new();
        for child in global_el.get_children().iter() {
            let nm = child.get_name();
            if nm == "register" {
                // C++ `Range::Range` register branch (address.cc:239-245).
                // We resolve through the Translate (the reliably-installed register
                // lookup, the same path decode_stack_pointer uses) rather than
                // kuna-base's `Range::from_properties`, whose `manage.register_lookup()`
                // is not wired in every fixture.  `name` carries the register name.
                let reg_name = match attr_str(child, "name") {
                    Some(n) => n,
                    None => continue,
                };
                let point = self.get_register_varnode(reg_name.as_bytes())?;
                let spc = match point.space.clone() {
                    Some(s) => s,
                    None => continue, // null register space (C++ UB) — skip defensively
                };
                let first = point.offset;
                // last = (first-1) + point.size, uintb wraparound (address.cc:244).
                let last = first.wrapping_sub(1).wrapping_add(u64::from(point.size));
                to_add.push((spc, first, last));
            } else if nm == "range" {
                // C++ `Range::Range` range branch: resolve the space, widen the
                // empty form to spc->getHighest().  No register lookup needed.
                let mut decoder = XmlDecode::new_with_root(&manager, &registry, child, 0);
                let mut props = RangeProperties::new();
                props.decode(&mut decoder)?;
                let range = Range::from_properties(&props, self.manage())?;
                to_add.push((
                    Rc::clone(range.get_space()),
                    range.get_first(),
                    range.get_last(),
                ));
            }
            // (Any other child element is ignored, exactly as C++
            // RangeProperties::decode accepts only <range>/<register>.)
        }
        // C++ `addToGlobalScope`: symboltab->addRange(globalScope, spc, first, last)
        // for each resolved range, AND inferPtrSpaces.push_back(spc)
        // (architecture.cc:836 — the LOSS-208 F1 site the global-persist2 wave left
        // un-transcribed).  cacheAddrSpaceProperties (run from postSpecFile after
        // this) then sorts/filters/dedups the pushed spaces.
        for (spc, first, last) in to_add {
            self.infer_ptr_spaces.push(Rc::clone(&spc));
            self.symboltab.add_range(scope, spc, first, last);
        }
        Ok(())
    }

    /// Decode the cspec `<callfixup>` elements into the p-code injection library
    /// (C++ `parseCompilerConfig` -> `ELEM_CALLFIXUP` ->
    /// `pcodeinjectlib->decodeInject(archid+" : compiler spec","",CALLFIXUP_TYPE,decoder)`,
    /// `architecture.cc:1291`).  After this every cspec-defined call-fixup is
    /// registered (and resolvable by `getPayloadId(CALLFIXUP_TYPE,name)`), so the
    /// console `fixup apply <fixup> <function>` command can find it.
    ///
    /// The SLEIGH compile of each fixup body (`parseInject`) stays deferred
    /// (LOSS-031); only the decode/registration runs here, which is all
    /// `getPayloadId`/`setInjectId` need.  General over any processor's cspec.
    fn decode_call_fixups(&mut self) -> KunaResult<()> {
        use kuna_base::marshal::{IdRegistry, XmlDecode};
        use kuna_base::xml::DocumentStorage;

        let Some(xml) = self.cspec_xml.clone() else {
            return Ok(());
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        // Gather the <callfixup> children (the cspec root IS <compiler_spec>).
        let fixups: Vec<Rc<kuna_base::xml::Element>> = root
            .get_children()
            .iter()
            .filter(|c| c.get_name() == "callfixup")
            .cloned()
            .collect();
        if fixups.is_empty() {
            return Ok(());
        }
        // The injection element/attribute ids the payload decode reads
        // (callfixup/pcode/body/target/name/...).
        let manager = self.translate.manager_rc();
        let mut registry = IdRegistry::with_base_ids();
        crate::pcodeinject::register_ids(&mut registry);
        for fixup in fixups.iter() {
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, fixup, 0);
            // C++ src = archid+" : compiler spec"; the kuna engine carries no archid
            // string here, so the source label is the constant suffix (only surfaces
            // in error messages / debug dumps, never in test output).
            self.pcodeinjectlib.decode_inject(
                b" : compiler spec",
                b"",
                crate::pcodeinject::CALLFIXUP_TYPE,
                &mut decoder,
            )?;
        }
        Ok(())
    }

    /// (kuna) Register the models of the MSVC x87 intrinsics
    /// (`p4_calls::kuna_x87intrinsic`). x86-32 only: the models name `ST0`/`ST1`,
    /// and the intrinsics exist nowhere else. Skipped when the registry already
    /// holds the one-operand model.
    fn register_kuna_x87_intrinsic_model(&mut self, root: &Rc<kuna_base::xml::Element>) {
        let code_addr_size = self
            .manage()
            .get_default_code_space()
            .map(|s| s.get_addr_size() as int4)
            .unwrap_or(0);
        let resolve = |nm: &[u8]| self.translate.probe_register_varnode(nm).is_some();
        if !crate::kuna_msvcftol::language_is_x86_32(resolve, code_addr_size)
            || self.proto_models.contains_key(crate::kuna_x87intrinsic::MODEL_NAME)
        {
            return;
        }
        let mut decoded = Vec::new();
        let _ = crate::kuna_x87intrinsic::decode_prototype(|proto| {
            decoded.extend(self.decode_proto_model(proto, root).ok());
            Ok(())
        });
        for model in decoded {
            self.register_model(Rc::new(model));
        }
    }

    /// (kuna) Register the synthesized MSVC `__ftol`-family call-fixup
    /// (`p2_lift::kuna_msvcftol`) alongside the cspec's own `<callfixup>`
    /// elements, so `parse_inject_all` compiles it with the rest.  A registered
    /// payload is inert until the analysis-tier `callfixup` pass installs it at
    /// `read symbols`.
    ///
    /// Guarded to x86-32 because the body names `ST0..ST7`/`EAX`/`EDX`/`ESP`: on
    /// a language without them the SLEIGH snippet compile would fail at
    /// bootstrap, and `_ftol` exists on no other target.
    ///
    /// Skipped entirely in ghidra mode, exactly as `register_cortexmpriv_fixup`
    /// is: with no local `.sla`, step 3 never compiles the payload, so the
    /// registration could not pay off there anyway.
    fn decode_kuna_call_fixups(&mut self) -> KunaResult<()> {
        use kuna_base::marshal::{IdRegistry, XmlDecode};

        if self.translate.as_sleigh().is_none() {
            return Ok(());
        }
        let code_addr_size = self
            .manage()
            .get_default_code_space()
            .map(|s| s.get_addr_size() as int4)
            .unwrap_or(0);
        let resolve = |nm: &[u8]| self.translate.probe_register_varnode(nm).is_some();
        if !crate::kuna_msvcftol::language_is_x86_32(resolve, code_addr_size) {
            return Ok(());
        }
        let manager = self.translate.manager_rc();
        let mut registry = IdRegistry::with_base_ids();
        crate::pcodeinject::register_ids(&mut registry);
        crate::kuna_msvcftol::decode_payload(|root| {
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, root, 0);
            self.pcodeinjectlib.decode_inject(
                b" : kuna compiler helpers",
                b"",
                crate::pcodeinject::CALLFIXUP_TYPE,
                &mut decoder,
            )?;
            Ok(())
        })
    }

    /// Initialize the user-op table and decode the cspec `<callotherfixup>`
    /// elements, then compile every registered injection body (C++
    /// `restoreFromSpec`: `userops.initialize(this)` at architecture.cc:641, plus
    /// the `<callotherfixup>` dispatch in `parseCompilerConfig` →
    /// `userops.decodeCallOtherFixup(decoder,this)` at architecture.cc:1294).
    ///
    /// `userops.initialize` assigns every translator-presented user-op a default
    /// `UnspecializedPcodeOp` description (so e.g. MIPS `setISAMode` has an index
    /// and name); each `<callotherfixup>` then *overrides* that base entry with an
    /// `InjectedUserOp` carrying the compiled fixup p-code.  The compile
    /// (`parseInject`) runs last, once the whole inject library is registered, so
    /// the per-payload temporary-register base advances exactly as the C++.
    ///
    /// The `&mut self` borrow needed as `UseropArchitecture` aliases
    /// `self.userops`, so the manager is moved out with `mem::take`, driven
    /// against the rest of `self` (which still owns `pcodeinjectlib`), then
    /// restored — the established split-borrow convention.
    fn init_userops_and_fixups(&mut self) -> KunaResult<()> {
        use kuna_base::marshal::{IdRegistry, XmlDecode};
        use kuna_base::xml::DocumentStorage;

        // 1. userops.initialize(this): default UnspecializedPcodeOp per translator
        //    user-op name.
        let mut userops = std::mem::take(&mut self.userops);
        let init_res = userops.initialize(self);
        if let Err(e) = init_res {
            self.userops = userops;
            return Err(e);
        }

        // 1b. parseProcessorConfig ELEM_SEGMENTOP (architecture.cc:1195):
        //     userops.decodeSegmentOp(decoder,this) for each pspec `<segmentop>`.
        let pspec = self.pspec_xml.clone();
        if let Err(e) = self.decode_segment_ops(&mut userops, pspec.as_deref(), "processor_spec") {
            self.userops = userops;
            return Err(e);
        }

        // 2. parseCompilerConfig: dispatch each cspec `<callotherfixup>` child to
        //    userops.decodeCallOtherFixup(decoder,this).
        let fixup_res = (|| -> KunaResult<()> {
            let Some(xml) = self.cspec_xml.clone() else {
                return Ok(());
            };
            let mut store = DocumentStorage::new();
            let root = store.parse_document(&xml)?.get_root().clone();
            let fixups: Vec<Rc<kuna_base::xml::Element>> = root
                .get_children()
                .iter()
                .filter(|c| c.get_name() == "callotherfixup")
                .cloned()
                .collect();
            if fixups.is_empty() {
                return Ok(());
            }
            let manager = self.translate.manager_rc();
            let mut registry = IdRegistry::with_base_ids();
            crate::pcodeinject::register_ids(&mut registry);
            crate::userop::register_ids(&mut registry);
            for fixup in fixups.iter() {
                let mut decoder = XmlDecode::new_with_root(&manager, &registry, fixup, 0);
                userops.decode_call_other_fixup(&mut decoder, self)?;
            }
            Ok(())
        })();
        // parseCompilerConfig ELEM_SEGMENTOP (architecture.cc:1273): the cspec's.
        let fixup_res = fixup_res.and_then(|()| {
            let cspec = self.cspec_xml.clone();
            self.decode_segment_ops(&mut userops, cspec.as_deref(), "compiler_spec")
        });
        self.userops = userops;
        fixup_res?;

        // 2b. (kuna `cortexmpriv`) Register the synthesized
        //     `isCurrentModePrivileged` callother-fixup alongside the cspec's own,
        //     so step 3 compiles it with the rest. Unconditional on any language
        //     that declares the user-op (the option is not readable at bootstrap);
        //     `decompile_drive::is_injected_userop` is the gate. See
        //     `p2_lift::kuna_cortexmpriv`.
        self.register_cortexmpriv_fixup()?;
        self.register_octeon_upstream_fixups()?;

        // 3. parseInject: compile every registered injection body (callfixup +
        //    callotherfixup) into a ConstructTpl against the loaded language.
        //    Move the inject library out so the &Sleigh (SnippetLanguageProvider)
        //    borrow of self.translate does not alias the &mut library.
        let mut lib = std::mem::take(&mut self.pcodeinjectlib);
        // The SnippetLanguage is the loaded `SleighBase`; drive parse_inject over
        // it (the &SleighBase read does not alias the &mut library).  Injection
        // compilation is a Sleigh-engine concern, so reach the concrete engine's
        // `SleighBase` through the downcast (only `Sleigh` implements the boundary).
        //
        // In ghidra mode there is no local `.sla` to compile snippets against —
        // the host supplies inject p-code on demand via a `getPcodeInject` query
        // (C++ `PcodeInjectLibraryGhidra`), reached through
        // `EngineTranslate::fetch_inject_pcode` at the two `get_tpl` consumers in
        // `infra::decompile_drive`.  Registration must still happen here: it is
        // what populates the name->id maps and the incidentalcopy/paramshift
        // metadata both paths read.  The guard is a no-op on the standalone path,
        // where `as_sleigh()` is always `Some`.
        let parse_res = match self.translate.as_sleigh() {
            Some(sleigh) => lib.parse_inject_all(sleigh.base()),
            None => Ok(()),
        };
        if parse_res.is_ok() {
            self.call_mechanisms = Rc::new(crate::kuna_callmechanisms::Mechanisms::from_library(&lib));
        }
        self.pcodeinjectlib = lib;
        parse_res
    }

    /// Register each `<segmentop>` child of the spec document `xml` (root
    /// `root_name`) as a [`SegmentOp`](crate::userop::SegmentOp) (C++
    /// `UserOpManage::decodeSegmentOp`).  The `<pcode>` snippet joins the inject
    /// library and is compiled with the rest by `parse_inject_all`.  Skipped in
    /// ghidra mode, which has no local `.sla` to compile the snippet against.
    fn decode_segment_ops(
        &mut self,
        userops: &mut UserOpManage,
        xml: Option<&[u8]>,
        root_name: &str,
    ) -> KunaResult<()> {
        use kuna_base::marshal::{IdRegistry, XmlDecode};
        use kuna_base::xml::DocumentStorage;
        let Some(xml) = xml else { return Ok(()) };
        if self.translate.as_sleigh().is_none() {
            return Ok(());
        }
        let mut store = DocumentStorage::new();
        let root = store.parse_document(xml)?.get_root().clone();
        let spec = if root.get_name() == root_name {
            root
        } else {
            match find_child(&root, root_name) {
                Some(el) => el,
                None => return Ok(()),
            }
        };
        let segops: Vec<Rc<kuna_base::xml::Element>> =
            spec.get_children().iter().filter(|c| c.get_name() == "segmentop").cloned().collect();
        if segops.is_empty() {
            return Ok(());
        }
        let manager = self.translate.manager_rc();
        let mut registry = IdRegistry::with_base_ids();
        crate::pcodeinject::register_ids(&mut registry);
        crate::userop::register_ids(&mut registry);
        for el in segops.iter() {
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, el, 0);
            userops.decode_segment_op(&mut decoder, self)?;
        }
        Ok(())
    }

    /// (kuna `cortexmpriv`) Install the `isCurrentModePrivileged` callother-fixup
    /// that reports privileged, parking its inject id on
    /// [`cortexmpriv_inject`](Self::cortexmpriv_inject).
    ///
    /// A no-op in ghidra mode (no local `.sla` to compile the body against), on
    /// any language whose translator does not present the user-op (everything but
    /// ARM), and on one where a compiler spec already specialized it — the cspec's
    /// own `<callotherfixup>` wins, exactly as it does for the vendored
    /// `setISAMode` fixups.
    fn register_cortexmpriv_fixup(&mut self) -> KunaResult<()> {
        use crate::kuna_cortexmpriv as fixup;
        if let Some(injectid) =
            self.register_manual_fixup(fixup::USEROP_NAME, fixup::OUTPUT_NAME, &[], fixup::SNIPPET, false)?
        {
            self.cortexmpriv_inject = Some(injectid);
        }
        Ok(())
    }

    /// (kuna `octeoneffects`) Register a callother fixup holding upstream's
    /// lifting for each Octeon reservation and ordering operation the language
    /// declares unspecialized ([`crate::kuna_octeoneffects::UPSTREAM`]), as
    /// step 2b does for `cortexmpriv`; `decompile_drive::is_injected_userop`
    /// applies them only under `option octeoneffects off`.
    fn register_octeon_upstream_fixups(&mut self) -> KunaResult<()> {
        self.octeon_upstream_inject.clear();
        for fixup in crate::kuna_octeoneffects::UPSTREAM {
            let inputs: Vec<Vec<u8>> = fixup.inputs.iter().map(|input| input.to_vec()).collect();
            if let Some(injectid) = self.register_manual_fixup(fixup.name, fixup.output, &inputs, fixup.body, true)? {
                self.octeon_upstream_inject.push(injectid);
            }
        }
        Ok(())
    }

    /// (kuna) Make `body` the callother fixup of the unspecialized user-op `name`
    /// and return its inject id; `named` registers the payload under `name`
    /// rather than C++'s shared "unknown". Returns `None`, leaving the op as it
    /// is, when the language does not declare it or a compiler spec already
    /// specialized it, and in ghidra mode: with no local `.sla`, step 3 cannot
    /// compile the body, and an injected user-op with a null template is a hard
    /// decompile error.
    fn register_manual_fixup(
        &mut self,
        name: &[u8],
        output: &[u8],
        inputs: &[Vec<u8>],
        body: &[u8],
        named: bool,
    ) -> KunaResult<Option<int4>> {
        if self.translate.as_sleigh().is_none()
            || !self.userops.get_op_by_name(name).is_some_and(|op| op.is_unspecialized())
        {
            return Ok(None);
        }
        let injectid = if named {
            self.pcodeinjectlib.manual_call_other_fixup_named(name, output, inputs, body)?
        } else {
            self.pcodeinjectlib.manual_call_other_fixup(name, output, inputs, body)?
        };
        let mut userops = std::mem::take(&mut self.userops);
        let res = userops.manual_call_other_fixup(name, injectid);
        self.userops = userops;
        res?;
        Ok(Some(injectid))
    }

    /// (kuna) Register the fixed set of string-copy builtin user-ops into
    /// `userops` so the printer's `opCallother` path resolves their name,
    /// display, and typed parameters.  Mirrors the lazy
    /// `userops.registerBuiltin(BUILTIN_*)` calls in `ArraySequence::buildStringCopy`
    /// and `Funcdata::getInternalString` (C++ does these on demand during the
    /// transform; the kuna ArchContext can't reach the real `userops`, so they are
    /// front-loaded here).
    fn register_string_builtins(&mut self) -> KunaResult<()> {
        use crate::userop::{
            BUILTIN_KERNEL_BUG, BUILTIN_KERNEL_WARN, BUILTIN_MEMCMP, BUILTIN_MEMCPY, BUILTIN_MEMSET,
            BUILTIN_MEMSET16, BUILTIN_MEMSET32, BUILTIN_MEMSET64,
            BUILTIN_GETCHAR_UNLOCKED, BUILTIN_GETC_UNLOCKED, BUILTIN_PUTCHAR_UNLOCKED, BUILTIN_PUTC_UNLOCKED,
            BUILTIN_STRINGDATA, BUILTIN_STRLEN, BUILTIN_STRNCPY, BUILTIN_SVC_RESULT, BUILTIN_SYSCALL_ERROR,
            BUILTIN_STRCAT, BUILTIN_STRCMP, BUILTIN_STRCPY, BUILTIN_VA_START, BUILTIN_VOLATILE_READ, BUILTIN_VOLATILE_WRITE,
            BUILTIN_WCSCPY, BUILTIN_WCSLEN, BUILTIN_WCSNCPY,
        };
        // Split the &mut userops borrow from the &self type-factory read by
        // building a small adapter over the (already-populated) factory.
        let adapter = BuiltinTypeArch {
            types: Rc::clone(&self.types),
            data_word_size: self
                .manage()
                .get_default_data_space()
                .map(|s| s.get_word_size() as int4)
                .unwrap_or(1),
        };
        let mut userops = std::mem::take(&mut self.userops);
        let res = (|| -> KunaResult<()> {
            userops.register_builtin(BUILTIN_STRINGDATA, &adapter)?;
            // The volatile builtins (`read_volatile`/`write_volatile`) are
            // registered lazily by `Funcdata::replaceVolatile`'s
            // `glb->userops.registerBuiltin(...)` in C++ (userop.cc:444-448); the
            // call is idempotent and only populates `builtinmap` so the print pass
            // can resolve the CALLOTHER index to its operator name.  They carry no
            // type-factory dependency, so pre-seeding them here is behaviorally
            // equivalent and keeps `replaceVolatile` free of an `&mut glb` borrow.
            userops.register_builtin(BUILTIN_VOLATILE_READ, &adapter)?;
            userops.register_builtin(BUILTIN_VOLATILE_WRITE, &adapter)?;
            userops.register_builtin(BUILTIN_MEMCPY, &adapter)?;
            userops.register_builtin(BUILTIN_STRNCPY, &adapter)?;
            userops.register_builtin(BUILTIN_WCSNCPY, &adapter)?;
            // (kuna GH-9230/1537) the constant-fill recovery CALLOTHER.
            userops.register_builtin(BUILTIN_MEMSET, &adapter)?;
            // (kuna syscallregs) secondary registers written by the kernel.
            userops.register_builtin(BUILTIN_SYSCALL_ERROR, &adapter)?;
            userops.register_builtin(BUILTIN_SVC_RESULT, &adapter)?;
            // (kuna strlenscan) the length an inline `repnz scasb` computes.
            userops.register_builtin(BUILTIN_STRLEN, &adapter)?;
            // (kuna kernelbug) the Linux `__bug_table` trap statements.
            userops.register_builtin(BUILTIN_KERNEL_BUG, &adapter)?;
            userops.register_builtin(BUILTIN_KERNEL_WARN, &adapter)?;
            // (kuna varargsave) the `va_start` an AAPCS64 variadic prologue prints as.
            userops.register_builtin(BUILTIN_VA_START, &adapter)?;
            // (kuna repstring) the fills and the compare a repeated string
            // instruction prints as.
            for id in [BUILTIN_MEMSET16, BUILTIN_MEMSET32, BUILTIN_MEMSET64, BUILTIN_MEMCMP] {
                userops.register_builtin(id, &adapter)?;
            }
            // (kuna stringcalls) the calls an inlined string loop stands for.
            for id in [BUILTIN_STRCMP, BUILTIN_STRCPY, BUILTIN_STRCAT, BUILTIN_WCSLEN, BUILTIN_WCSCPY] {
                userops.register_builtin(id, &adapter)?;
            }
            // (kuna stdiomacro) glibc's inline stdio fast paths.
            for id in [BUILTIN_PUTC_UNLOCKED, BUILTIN_PUTCHAR_UNLOCKED, BUILTIN_GETC_UNLOCKED, BUILTIN_GETCHAR_UNLOCKED] {
                userops.register_builtin(id, &adapter)?;
            }
            Ok(())
        })();
        self.userops = userops;
        res
    }

    // -----------------------------------------------------------------------
    // Owned-subsystem accessors (the `glb->types`/`glb->print`/… surface the
    // ifacedecomp porter confirmed were absent — w9x-arch-engine-glue)
    // -----------------------------------------------------------------------

    /// (kuna) The load-time options this program was loaded with.
    pub fn load_options(&self) -> &crate::kuna_loadoptions::LoadOptions {
        &self.load_options
    }

    /// (kuna) Change a load-time option for this program's later analysis.
    pub fn load_options_mut(&mut self) -> &mut crate::kuna_loadoptions::LoadOptions {
        Rc::make_mut(&mut self.load_options)
    }

    /// (kuna) Put this program's load-time options in force on this thread until
    /// the scope drops, so the gates that run after the load read them. A
    /// program loaded with no options defers to the environment instead, so its
    /// gates read their variables live.
    pub fn load_scope(&self) -> crate::kuna_loadoptions::LoadScope {
        if self.load_options_from_env {
            crate::kuna_loadoptions::enter_environment()
        } else {
            crate::kuna_loadoptions::enter(Rc::clone(&self.load_options))
        }
    }

    /// (kuna) The image's Go toolchain release, when the load stated one.
    fn go_version(&self) -> Option<(u16, u16)> {
        if self.load_options_from_env {
            crate::kuna_loadoptions::env::go_version()
        } else {
            self.load_options.go_version
        }
    }

    /// (kuna `goreg`) The runtime layouts of the image's Go toolchain release.
    fn go_layout(&self) -> crate::kuna_goreg::GoLayout {
        match self.go_version() {
            Some((major, minor)) => crate::kuna_goreg::GoLayout::from_version(major, minor),
            None => crate::kuna_goreg::GoLayout::baseline(),
        }
    }

    /// (kuna `goabi`) Make the stack model `abi0` the default of a golang-cspec
    /// image built before the register ABI reached its CPU.
    fn kuna_go_stack_default(&mut self) -> KunaResult<()> {
        if self.archid.ends_with(":golang")
            && self.proto_models.contains_key("abi0")
            && !crate::kuna_goreg::register_abi(&self.archid, self.go_version())
        {
            crate::options::ArchOptionContext::set_default_model(self, "abi0")?;
        }
        Ok(())
    }

    /// Borrow the data-type factory (C++ `glb->types`).
    pub fn types(&self) -> &dyn TypeFactory {
        &*self.types
    }

    /// Borrow the concrete type factory (when the `TypeFactoryImpl`-specific
    /// builders, e.g. `set_core_type`, are needed by the init pipeline).
    pub fn types_impl(&self) -> &TypeFactoryImpl {
        &self.types
    }

    /// Share the data-type factory `Rc` so the analysis-side ArchContext (`glb`) reaches
    /// the same populated factory (`ActionInferTypes` -> `glb.types()`).
    pub fn types_rc(&self) -> Rc<TypeFactoryImpl> {
        Rc::clone(&self.types)
    }

    /// Borrow the c-language printer (C++ `glb->print`).
    pub fn print(&self) -> &PrintC {
        &self.print
    }

    /// (kuna) Borrow the per-program restart-trigger log (read by the `restarts`
    /// console command).
    pub fn restart_log(&self) -> &crate::kuna_restartlog::RestartLog {
        &self.restart_log
    }

    /// (kuna) Mutably borrow the restart-trigger log (the trigger sites record
    /// into it).
    pub fn restart_log_mut(&mut self) -> &mut crate::kuna_restartlog::RestartLog {
        &mut self.restart_log
    }

    /// Mutably borrow the c-language printer (drives `docFunction` + the print
    /// option setters).
    pub fn print_mut(&mut self) -> &mut PrintC {
        &mut self.print
    }

    /// (kuna outlang) Select the output language by name, rejecting one no
    /// back-end claims.
    ///
    /// The `ArchOptionContext::set_print_language` sibling is infallible because
    /// it mirrors the upstream setter; this is the surface a front-end should
    /// use, so a typo is an error rather than a silent fall back to C.
    pub fn set_print_language_checked(&mut self, name: &str) -> KunaResult<()> {
        let lang = crate::kuna_lang::OutLang::from_print_name(name).ok_or_else(|| {
            KunaError::parse(format!(
                "unknown output language {name:?} (expected one of: {})",
                crate::kuna_lang::OutLang::names().join(", ")
            ))
        })?;
        self.print.set_name(lang.print_name());
        Ok(())
    }

    /// Run `render` with the printer moved out of `self` (a fresh default stands
    /// in meanwhile), so it can drive `PrintC::doc_function_full(fd, &self)`,
    /// which needs an immutable borrow of the rest of the architecture
    /// (register-name lookup) while it mutates the printer, then move it back.
    ///
    /// The printer goes back on every exit. A panic in `render` returns it
    /// cleared of the partial document ([`PrintC::clear`], C++ `docFunction`'s
    /// `catch { clear(); throw; }`) with the printing modifiers it had before
    /// `render`, then resumes unwinding, so a caller that contains the panic
    /// renders every later function with the printer the run configured, not
    /// the default.
    pub fn with_print<R>(&mut self, render: impl FnOnce(&mut PrintC, &Architecture) -> R) -> R {
        let mut print = std::mem::take(&mut self.print);
        let mods = print.context.mods();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(&mut print, self)));
        if result.is_err() {
            print.clear();
            print.context.set_mods(mods);
        }
        self.print = print;
        result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    }

    /// Install the load image (C++ `glb->loader`; owned inside the engine in
    /// the Rust port).
    ///
    /// The C++ `Architecture::loader` is a `LoadImage*` the translator was given;
    /// in the Rust port the `Sleigh` engine owns the loader (it borrows it behind
    /// a `RefCell` for `load_fill`, driven by decode), so the architecture's
    /// loader surface is the engine's bound image.  This forwards to
    /// `Sleigh::set_loader`, matching the C++ `restoreFromSpec` handing the
    /// loader to the translator.
    pub fn set_loader(&mut self, loader: Box<dyn kuna_sleigh::loadimage::LoadImage>) {
        self.kuna_callwide.clear();
        self.translate.set_loader(loader);
    }

    /// Read a `sz`-byte value out of the load image at `addr` (C++
    /// `EmulatePcodeOp::getLoadImageValue` via `glb->loader->loadFill`).  The
    /// loader is owned by the engine in the Rust port, so this forwards to the
    /// `Sleigh` engine's [`read_loadimage_value`](kuna_sleigh::sleigh::Sleigh::read_loadimage_value).
    /// Drives jump-table LOAD emulation.
    pub fn read_loadimage_value(&self, addr: &Address, sz: int4) -> KunaResult<uintb> {
        self.translate.read_loadimage_value(addr, sz)
    }

    /// Forward `glb->translate->allowContextSet(val)` — the context database is
    /// owned inside the engine in the Rust port (C++ `glb->context` is a
    /// `ContextDatabase*` the translator holds; `Sleigh` owns it here), so the
    /// architecture's context surface forwards to the engine.
    pub fn context_allow_set(&self, val: bool) {
        self.translate.allow_context_set(val);
    }

    /// Run a closure with mutable access to the engine's `ContextDatabase` (C++
    /// `glb->context`).  Drives the `set context` / `set track` console commands;
    /// forwards to the owned [`Sleigh`] engine.
    pub fn with_context_db_mut<R>(
        &self,
        f: impl FnOnce(&mut dyn kuna_sleigh::globalcontext::ContextDatabase) -> R,
    ) -> R {
        self.kuna_callwide.revoke();
        // The engine boundary exposes the object-safe `with_context_db_dyn` (a
        // `&mut dyn FnMut`, so it survives the `Box<dyn EngineTranslate>` trait
        // object); adapt the generic, value-returning closure over it.  The
        // protocol is synchronous — the closure runs exactly once — so `f` and
        // the result move through `Option` slots cleanly.
        let mut f = Some(f);
        let mut result: Option<R> = None;
        self.translate.with_context_db_dyn(&mut |db| {
            result = Some((f.take().expect("with_context_db_mut: closure runs once"))(db));
        });
        result.expect("with_context_db_mut: closure ran")
    }

    /// Read context without permitting a mutation of frozen evidence dependencies.
    pub fn with_context_db<R>(
        &self,
        f: impl FnOnce(&dyn kuna_sleigh::globalcontext::ContextDatabase) -> R,
    ) -> R {
        let mut f = Some(f);
        let mut result = None;
        self.translate.with_context_db_dyn(&mut |db| {
            result = Some((f.take().expect("with_context_db: closure runs once"))(db));
        });
        result.expect("with_context_db: closure ran")
    }

    /// Resolve a register by name to its storage (C++
    /// `glb->translate->getRegister(name)`); used by `set track`.
    pub fn get_register_varnode(
        &self,
        nm: &[u8],
    ) -> KunaResult<kuna_num::pcoderaw::VarnodeData> {
        self.translate.get_register_varnode(nm)
    }

    /// The data-organization the C-declaration grammar consults (C++
    /// `glb->getDefaultDataSpace()->getAddrSize()` / `getWordSize()`), packaged as
    /// `(addr_size, word_size)` for the `parse_C` / `parse_type` entry points the
    /// console `parse line` drives.  A bootstrapped architecture always has a
    /// default data space (C++ `getDefaultDataSpace` asserts the same).
    pub fn data_org(&self) -> (int4, uint4) {
        let spc = self
            .manage()
            .get_default_data_space()
            .expect("Architecture::data_org: bootstrapped architecture has a default data space");
        (spc.get_addr_size() as int4, spc.get_word_size())
    }

    // -----------------------------------------------------------------------
    // Prototype-model registry (C++ protoModels / defaultfp / evalfp_current)
    // -----------------------------------------------------------------------

    /// Look up a prototype model by name (C++ `Architecture::getModel`,
    /// architecture.cc:235 — `protoModels.find(nm)`).  Returns `None` for an
    /// unregistered name (the C++ throws `LowlevelError("Unknown prototype
    /// model");` — the caller maps `None` to that).
    pub fn get_model(&self, nm: &str) -> Option<&Rc<ProtoModel>> {
        self.proto_models.get(nm)
    }

    /// Whether a prototype model with the given name is registered (C++
    /// `Architecture::hasModel`).
    pub fn has_model(&self, nm: &str) -> bool {
        self.proto_models.contains_key(nm)
    }

    /// Number of registered prototype models (C++ `protoModels.size()`).
    pub fn num_proto_models(&self) -> usize {
        self.proto_models.len()
    }

    /// Names of the registered prototype models, in registry (sorted) order.
    pub fn proto_model_names(&self) -> impl Iterator<Item = &str> {
        self.proto_models.keys().map(|s| s.as_str())
    }

    /// The `<returnaddress>` storage of the compiler specification, if it names one.
    pub fn default_return_address(&self) -> Option<&kuna_num::pcoderaw::VarnodeData> {
        self.default_return_addr.as_ref()
    }

    /// The default prototype model (C++ `glb->defaultfp`).  `None` until a
    /// cspec is parsed / [`build_default_proto`](Architecture::build_default_proto).
    pub fn default_fp(&self) -> Option<&Rc<ProtoModel>> {
        self.defaultfp.as_ref()
    }

    /// The current-evaluation model (C++ `glb->evalfp_current`), falling back
    /// to `defaultfp` when unset (C++ `evalfp_current==0 ? defaultfp : …`).
    pub fn eval_fp_current(&self) -> Option<&Rc<ProtoModel>> {
        self.evalfp_current.as_ref().or(self.defaultfp.as_ref())
    }

    /// Record the calling convention `name` was declared under (see
    /// [`Self::declared_proto_models`]).
    pub fn set_function_prototype_model(&mut self, name: &str, model: Rc<ProtoModel>) {
        if !self.declared_proto_models.get(name).is_some_and(|old| Rc::ptr_eq(old, &model)) {
            self.kuna_callwide.clear();
        }
        self.declared_proto_models.insert(name.to_string(), model);
    }

    /// The calling convention `name` was declared under, or `None`.
    pub fn function_prototype_model(&self, name: &str) -> Option<&Rc<ProtoModel>> {
        self.declared_proto_models.get(name)
    }

    /// Record the calling convention the function at `addr` was declared under
    /// (see [`Self::declared_proto_models_at`]).
    pub fn set_function_prototype_model_at(&mut self, addr: &Address, model: Rc<ProtoModel>) {
        if let Some(space) = addr.get_space() {
            if !self.declared_proto_models_at.get(&(space.get_index(), addr.get_offset()))
                .is_some_and(|old| Rc::ptr_eq(old, &model))
            {
                self.kuna_callwide.clear();
            }
            self.declared_proto_models_at.insert((space.get_index(), addr.get_offset()), model);
        }
    }

    /// (kuna) Is `addr` in an import's address slot: a PE IAT entry, an ELF GOT
    /// or Mach-O bind slot the loaders paint `externref`? A resolved `call [slot]`
    /// names the slot as its callee, but the run-time loader fills it with the
    /// import's address, so the slot holds data and no callee body to decode.
    pub fn kuna_is_import_slot(&self, addr: &Address) -> bool {
        let externref = crate::varnode::varnode_flags::externref;
        if addr.get_space().is_none() || addr.is_invalid() {
            return false;
        }
        if self.symboltab.get_property(addr) & externref != 0 {
            return true;
        }
        let Some(global) = self.symboltab.get_global_scope() else { return false };
        self.symboltab.query_properties(global, addr, 1, addr).1 & externref != 0
    }

    /// The convention the function at `addr`, declared as `name`, was declared
    /// under, as a caller's `ActionDefaultParams` takes it, or `None`.
    pub fn declared_model_at(&self, addr: &Address, name: &str) -> Option<&Rc<ProtoModel>> {
        self.declared_model_keyed((addr.get_space()?.get_index(), addr.get_offset()), name)
    }

    fn declared_model_keyed(&self, key: (int4, uintb), name: &str) -> Option<&Rc<ProtoModel>> {
        self.explicit_or_named_model(Some(key), name).or_else(|| self.declared_proto_models_at.get(&key))
    }

    fn explicit_or_named_model(&self, key: Option<(int4, uintb)>, name: &str) -> Option<&Rc<ProtoModel>> {
        key.and_then(|k| self.explicit_proto_models_at.get(&k))
            .or_else(|| self.function_prototype_model(name))
    }

    /// The explicit convention for this entry, falling back to a convention parked by name.
    pub fn function_prototype_model_for(&self, entry: Option<&Address>, name: &str) -> Option<&Rc<ProtoModel>> {
        let key = entry.and_then(|a| Some((a.get_space()?.get_index(), a.get_offset())));
        self.explicit_or_named_model(key, name)
    }

    /// Replace the explicitly selected convention, retaining the loader's fallback.
    pub fn set_explicit_prototype_model_at(&mut self, addr: &Address, model: Option<Rc<ProtoModel>>) {
        let Some(space) = addr.get_space() else { return };
        let key = (space.get_index(), addr.get_offset());
        match model {
            Some(m) if !self.explicit_proto_models_at.get(&key).is_some_and(|old| Rc::ptr_eq(old, &m)) => {
                self.explicit_proto_models_at.insert(key, m);
                self.kuna_callwide.clear();
            }
            None if self.explicit_proto_models_at.remove(&key).is_some() => self.kuna_callwide.clear(),
            _ => {}
        }
    }

    /// Register a prototype model under its name (C++ `protoModels[name] =`).
    pub fn register_model(&mut self, model: Rc<ProtoModel>) {
        if !self.proto_models.get(model.get_name()).is_some_and(|old| Rc::ptr_eq(old, &model)) {
            self.kuna_callwide.clear();
        }
        self.proto_models.insert(model.get_name().to_string(), model);
    }

    /// Set the default prototype model (C++ `Architecture::setDefaultModel`,
    /// architecture.cc:222).
    pub fn set_default_model_rc(&mut self, model: Rc<ProtoModel>) {
        if !self.defaultfp.as_ref().is_some_and(|old| Rc::ptr_eq(old, &model)) {
            self.kuna_callwide.clear();
        }
        self.defaultfp = Some(model);
    }

    /// (kuna) Replace each model `derive` rebuilds, wherever the registry, the
    /// default or an evaluation nomination holds it.
    pub(crate) fn kuna_replace_models(&mut self, derive: impl Fn(&ProtoModel) -> Option<ProtoModel>) {
        let mut swaps: Vec<(Rc<ProtoModel>, Rc<ProtoModel>)> = Vec::new();
        for old in self.proto_models.values().chain(&self.defaultfp) {
            if !swaps.iter().any(|(seen, _)| Rc::ptr_eq(seen, old)) {
                if let Some(new) = derive(old) {
                    swaps.push((Rc::clone(old), Rc::new(new)));
                }
            }
        }
        if swaps.is_empty() {
            return;
        }
        let swap = |model: &mut Rc<ProtoModel>| {
            if let Some((_, new)) = swaps.iter().find(|(old, _)| Rc::ptr_eq(old, model)) {
                *model = Rc::clone(new);
            }
        };
        self.proto_models.values_mut().for_each(&swap);
        self.defaultfp.iter_mut().chain(&mut self.evalfp_current).chain(&mut self.evalfp_current_spec).for_each(&swap);
        self.kuna_callwide.clear();
        self.share_proto_models();
    }

    /// Share `defaultfp` and the named models into the type factory, which the
    /// C++ factory reads live through `glb`; re-run after either changes.
    fn share_proto_models(&self) {
        self.types.set_proto_models(self.defaultfp.clone(), self.proto_models.clone());
    }

    // -----------------------------------------------------------------------
    // init / restoreFromSpec pipeline (architecture.cc:1395 / sleigh_arch.cc)
    // -----------------------------------------------------------------------

    /// Build the data-type factory + register the data organization
    /// (C++ `SleighArchitecture::buildTypegrp`, sleigh_arch.cc:198 —
    /// `types = new TypeFactory(this)`).  The factory is constructed empty;
    /// [`build_core_types`](Architecture::build_core_types) seeds the core types
    /// and [`finish_typegrp`](Architecture::finish_typegrp) calls `setupSizes`.
    pub fn build_typegrp(&mut self) {
        self.types = Rc::new(TypeFactoryImpl::new());
        self.types.set_max_basetype_size(self.max_basetype_size);
    }

    /// Seed the core data-types (C++ `ArchitectureGhidra::buildCoreTypes` /
    /// `SleighArchitecture::buildCoreTypes`, ghidra_arch.cc:316-349): when a
    /// wire `<coretypes>` document was installed ([`Self::set_coretypes_xml`] —
    /// the ghidra-mode registerProgram spec, the C++ `store.getTag("coretypes")`
    /// branch) decode it, so the core-type IDS match the host's and every later
    /// `<typeref>`/getDataType exchange resolves; else the verbatim default
    /// `setCoreType` sequence + `cacheCoreTypes`.
    pub fn build_core_types(&mut self) -> KunaResult<()> {
        use type_metatype::*;
        if let Some(xml) = self.coretypes_xml.clone() {
            use kuna_base::marshal::{IdRegistry, XmlDecode};
            let manager = self.translate.manager_rc();
            let mut registry = IdRegistry::with_base_ids();
            crate::dtype::register_type_wire_ids(&mut registry);
            let store = kuna_base::xml::xml_tree(&xml)?;
            let root = store.get_root().clone();
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, &root, 0);
            return self.types.decode_core_types(&mut decoder);
        }
        let t = &self.types;
        t.set_core_type("void", 1, TYPE_VOID, false)?;
        t.set_core_type("bool", 1, TYPE_BOOL, false)?;
        t.set_core_type("uint1", 1, TYPE_UINT, false)?;
        t.set_core_type("uint2", 2, TYPE_UINT, false)?;
        t.set_core_type("uint4", 4, TYPE_UINT, false)?;
        t.set_core_type("uint8", 8, TYPE_UINT, false)?;
        t.set_core_type("int1", 1, TYPE_INT, false)?;
        t.set_core_type("int2", 2, TYPE_INT, false)?;
        t.set_core_type("int4", 4, TYPE_INT, false)?;
        t.set_core_type("int8", 8, TYPE_INT, false)?;
        t.set_core_type("float4", 4, TYPE_FLOAT, false)?;
        t.set_core_type("float8", 8, TYPE_FLOAT, false)?;
        t.set_core_type("float10", 10, TYPE_FLOAT, false)?;
        t.set_core_type("float16", 16, TYPE_FLOAT, false)?;
        t.set_core_type("xunknown1", 1, TYPE_UNKNOWN, false)?;
        t.set_core_type("xunknown2", 2, TYPE_UNKNOWN, false)?;
        t.set_core_type("xunknown4", 4, TYPE_UNKNOWN, false)?;
        t.set_core_type("xunknown8", 8, TYPE_UNKNOWN, false)?;
        t.set_core_type("code", 1, TYPE_CODE, false)?;
        t.set_core_type("char", 1, TYPE_INT, true)?;
        t.set_core_type("wchar2", 2, TYPE_INT, true)?;
        t.set_core_type("wchar4", 4, TYPE_INT, true)?;
        t.cache_core_types()?;
        Ok(())
    }

    /// (kuna `signedness`) The narrowest integer whose sign may be decided. A sign is
    /// safe to change from the width that C promotes to, the `int` of the compiler that
    /// reads the output: a host's, with four bytes, or the target's own where the C is
    /// written for that.
    pub fn signedness_floor(&self) -> int4 {
        let own = self.types.get_size_of_int();
        if crate::kuna_wordc::applies(self) { own } else { own.max(4) }
    }

    /// Finish the type factory: set up the default sizes (C++
    /// `types->setupSizes()`, the tail of `parseCompilerConfig` when no
    /// `<data_organization>` was registered).  Reads the architecture's default
    /// data-space / stack-pointer widths (the `glb->` accessors the C++
    /// `setupSizes` queries).
    /// Parse the cspec `<data_organization>` size elements into the type factory
    /// (C++ `TypeFactory::decodeDataOrganization`, type.cc:5107).  Sets the
    /// integer/long/pointer/char/wchar default sizes from the compiler spec so
    /// `getSizeOfWChar()` etc. reflect the real ABI (e.g. x86-64 gcc `wchar_size=4`);
    /// `setupSizes` then only fills the elements the spec left unset.  The
    /// `<size_alignment_map>` is left to the existing `set_default_alignment_map`
    /// (a separate cspec item); only the scalar sizes are read here.
    fn decode_data_organization(&self) -> KunaResult<()> {
        use kuna_base::xml::DocumentStorage;
        let Some(xml) = self.cspec_xml.clone() else {
            return Ok(());
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        let Some(dorg) =
            root.get_children().iter().find(|c| c.get_name() == "data_organization").cloned()
        else {
            return Ok(());
        };
        let read = |el: &Rc<kuna_base::xml::Element>| -> Option<int4> {
            el.get_attribute_value("value")
                .ok()
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(|s| s.trim().parse::<int4>().ok())
        };
        for child in dorg.get_children().iter() {
            match child.get_name() {
                "integer_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_int(v);
                    }
                }
                "long_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_long(v);
                    }
                }
                "pointer_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_pointer(v);
                    }
                }
                "code_pointer_size" => {
                    if let (Some(v), Some(code)) = (read(child), self.manage().get_default_code_space()) {
                        self.types.set_code_pointer_org(v, code.get_word_size());
                    }
                }
                "undecided_int" => {
                    let signed = child.get_attribute_value("signed").is_ok_and(|b| b == b"true");
                    self.types.set_undecided_int_signed(signed);
                }
                "char_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_char(v);
                    }
                }
                "wchar_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_wchar(v);
                    }
                }
                // (kuna) The remaining scalar widths.  Upstream's
                // `decodeDataOrganization` reads these too; kuna had only ever
                // needed int/long/pointer/char/wchar, so the rest fell through the
                // `_ => {}` arm and no consumer could ask for them.  `<float_size>`
                // (60 cspecs), `<double_size>` (61), `<long_double_size>` (56),
                // `<short_size>` (54) and `<long_long_size>` (51) are the five that
                // a per-architecture C spelling needs.
                "short_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_short(v);
                    }
                }
                "long_long_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_long_long(v);
                    }
                }
                "float_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_float(v);
                    }
                }
                "double_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_double(v);
                    }
                }
                "long_double_size" => {
                    if let Some(v) = read(child) {
                        self.types.set_size_of_long_double(v);
                    }
                }
                "size_alignment_map" => {
                    // C++ `TypeFactory::decodeAlignmentMap` (type.cc:5143): each
                    // `<entry size=N alignment=M/>` child contributes a pair; the
                    // map drives `getAlignment(size)` and so the over-aligned
                    // primitive layout (e.g. x86-64 gcc float10 align=16).
                    let read_attr = |el: &Rc<kuna_base::xml::Element>, attr: &str| -> Option<int4> {
                        el.get_attribute_value(attr)
                            .ok()
                            .and_then(|b| std::str::from_utf8(b).ok())
                            .and_then(|s| s.trim().parse::<int4>().ok())
                    };
                    let mut pairs: Vec<(int4, int4)> = Vec::new();
                    for entry in child.get_children().iter() {
                        if entry.get_name() != "entry" {
                            continue;
                        }
                        if let (Some(sz), Some(al)) =
                            (read_attr(entry, "size"), read_attr(entry, "alignment"))
                        {
                            pairs.push((sz, al));
                        }
                    }
                    if !pairs.is_empty() {
                        self.types.decode_alignment_map(&pairs)?;
                    }
                }
                // (kuna `signedchar`) `<char_type signed="false"/>` marks a
                // target whose plain `char` is unsigned.
                "char_type" => {
                    let unsigned = attr_str(child, "signed").is_some_and(|v| !decode_bool_attr(&v));
                    self.cspec_char_unsigned.set(unsigned);
                }
                // (kuna) `<bitfield_packing><use_MS_convention value="true"/>`
                // marks an MSVC target, whose bitfields kuna keeps on upstream's
                // layout (`kuna_bitfieldlayout`).
                "bitfield_packing" => {
                    let ms = find_child(child, "use_MS_convention")
                        .and_then(|c| attr_str(&c, "value"))
                        .is_some_and(|v| decode_bool_attr(&v));
                    if ms {
                        self.types.set_bitfield_convention(crate::dtype::BitfieldConvention::Msvc);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// (kuna) Set the type factory's bitfield convention from the cspec, the
    /// language id and [`Self::image_apple`]. `load file` calls it again once
    /// it has read the image.
    pub fn refresh_bitfield_convention(&self) {
        let convention = bitfield_convention(&self.archid, self.types.bitfield_convention(), self.image_apple);
        self.types.set_bitfield_convention(convention);
    }

    /// Finish the type factory: set up the default sizes (C++
    /// `types->setupSizes()`, the tail of `parseCompilerConfig` when no
    /// `<data_organization>` was registered).  Reads the architecture's default
    /// data-space / stack-pointer widths (the `glb->` accessors the C++
    /// `setupSizes` queries).
    pub fn finish_typegrp(&self) {
        // C++ `parseCompilerConfig` decodes `<data_organization>`
        // (architecture.cc:1268) before the type factory's `setupSizes` defaults
        // run, so spec-given sizes (e.g. gcc's `wchar_size=4`) take precedence.
        let _ = self.decode_data_organization();
        self.refresh_bitfield_convention();
        let manage = self.manage();
        let default_size = manage.get_default_size();
        let default_data_addr_size = manage
            .get_default_data_space()
            .map(|s| s.get_addr_size() as int4)
            .unwrap_or(default_size);
        let stack_pointer_size =
            manage.get_stack_space().map(|s| s.get_addr_size() as int4);
        // C++ `TypeFactory` reads `getArch()->getDefaultDataSpace()->isBigEndian()`
        // for bitfield layout (TypeBitField ctor, type.cc:873; struct parse,
        // grammar.cc:2626) and pointer truncation (TypePointer::calcTruncate,
        // type.cc:1202).  Seed that endianness bit here, where the default data
        // space is first known, so big-endian structs lay their bitfields out in
        // memory order (without it every struct is laid out little-endian and the
        // bitfield-expression recovery's BE range can't match the LE-laid fields).
        let big_endian = manage
            .get_default_data_space()
            .map(|s| s.is_big_endian())
            .unwrap_or(false);
        self.types.set_truncate_big_endian(big_endian);
        // C++ `setupSizes` installs the default map only when the cspec did not
        // register a `<size_alignment_map>` (`if (alignMap.empty())`,
        // type.cc:3623).  `decode_data_organization` above already populated the
        // map from the spec when present (e.g. x86-64 gcc 16->16), so preserve it.
        if self.types.alignment_map_is_empty() {
            self.types.set_default_alignment_map();
        }
        self.types.setup_sizes(stack_pointer_size, default_data_addr_size, default_size);
    }

    /// Seed a single default prototype model when the cspec proto decode is not
    /// run (the W6 `decodeDefaultProto`/`decodeProto` cspec pipeline is its own
    /// item).  Builds an empty `unknown`-style default model over the engine's
    /// address spaces so `defaultfp`/`getModel("unknown")` resolve and the
    /// `extrapop` option has a target.  Mirrors the C++ post-`parseCompilerConfig`
    /// invariant that `defaultfp != 0`.
    ///
    /// STUB(W6 cspec): the *real* default proto model comes from the cspec
    /// `<default_proto><prototype …>` decode (`ProtoModel::decode` building the
    /// param lists from `<input>`/`<output>` `<pentry>` records).  When the
    /// frontend supplied the cspec XML (via [`set_cspec_xml`](Architecture::set_cspec_xml))
    /// the `<default_proto>` input/output parameter lists are decoded here (the
    /// general, spec-driven path — see [`decode_default_proto`](Architecture::decode_default_proto)),
    /// so the recovered model carries real return/parameter storage and the
    /// proto-recovery actions can fire, and the spec's named models
    /// ([`decode_named_protos`](Architecture::decode_named_protos)) are registered
    /// alongside it.  Otherwise a name-only default model is registered so the
    /// engine still has a non-null `defaultfp`.
    pub fn build_default_proto(&mut self) {
        self.kuna_callwide.clear();
        // One parse of the cspec document feeds all three readers below: the
        // top-level <returnaddress> (C++ `Architecture::decodeReturnAddress`,
        // architecture.cc:902), the <default_proto> model, and the named models.
        if let Some(xml) = self.cspec_xml.take() {
            let root = {
                let mut store = kuna_base::xml::DocumentStorage::new();
                store.parse_document(&xml).map(|d| d.get_root().clone())
            };
            if let Ok(root) = root {
                // A missing/empty <returnaddress> leaves `default_return_addr` as
                // `None` (== the C++ `defaultReturnAddr.space == 0`).
                self.default_return_addr = self.decode_default_return_addr(&root);
                self.split_records = self.decode_split_records(&root);
                crate::p5_types::prefersplit::PreferSplitManager::initialize(
                    &mut self.split_records,
                );
                if let Ok(model) = self.decode_default_proto(&root) {
                    let rc = Rc::new(model);
                    self.register_model(Rc::clone(&rc));
                    self.defaultfp = Some(Rc::clone(&rc));
                    // The spec's NAMED models (`<prototype>`/`<resolveprototype>`/
                    // `<modelalias>`) join the registry too, so `getModel` resolves
                    // more than the default one.  Registration only: nothing here
                    // selects a model for any function.
                    let named = self.decode_named_protos(&root, &rc);
                    for m in named {
                        self.register_model(m);
                    }
                    self.register_kuna_x87_intrinsic_model(&root);
                    // (kuna `evalcurrentproto`) The spec's `<eval_current_prototype>`
                    // nomination (C++ `parseCompilerConfig`'s
                    // `ELEM_EVAL_CURRENT_PROTOTYPE` arm, architecture.cc:1321):
                    // which registered model a function's OWN unlocked prototype is
                    // evaluated with. Recorded here, applied per function in
                    // `build_arch_handle` under the option; a name the registry does
                    // not carry is ignored (the model failed to decode -- the
                    // registration pass skips rather than throws), leaving the
                    // `<default_proto>` evaluation.
                    self.evalfp_current_spec =
                        crate::kuna_evalcurrentproto::eval_current_model_name(&root)
                            .and_then(|name| self.proto_models.get(&name).cloned());
                    return;
                }
                // Fall through to the name-only default on any decode failure
                // (faithful degradation; the recovery simply won't fire).
            }
        }
        let mut model = ProtoModel::new(self.manage());
        model.set_name("unknown");
        // Build empty input/output param lists so `model.output()`/`input()` are
        // present (an empty list characterizes every range as `no_containment`,
        // so proto recovery declines gracefully rather than the model lacking
        // lists and panicking).  The real `ProtoModel::decode` always allocates
        // the lists via `buildParamList`; mirror that for the fallback default.
        let _ = model.build_param_list("standard");
        let rc = Rc::new(model);
        self.register_model(Rc::clone(&rc));
        self.defaultfp = Some(rc);
    }

    /// Record the compiler-spec (`.cspec`) XML content for the
    /// `<default_proto>` decode in [`build_default_proto`](Architecture::build_default_proto).
    /// The frontend reads the resolved `.cspec` file (the `compilerfile` path
    /// from `SleighArchitecture::build_spec_file`) and hands it here before
    /// [`init_post_engine`](Architecture::init_post_engine).
    pub fn set_cspec_xml(&mut self, xml: Vec<u8>) {
        self.kuna_callwide.clear();
        self.cspec_xml = Some(xml);
    }

    /// (kuna `signedchar`) Did the compiler spec declare plain `char` unsigned
    /// (`<data_organization><char_type signed="false"/>`)?
    pub fn cspec_char_unsigned(&self) -> bool {
        self.cspec_char_unsigned.get()
    }

    /// Record the compiler selected from the active language's `.ldefs`.
    pub fn set_compiler_spec_id(&mut self, id: &str) {
        self.compiler_spec_id = Some(id.to_owned());
    }

    /// The selected compiler ID, not necessarily the requested architecture
    /// suffix if the language catalog used its default compiler.
    pub fn compiler_spec_id(&self) -> Option<&str> {
        self.compiler_spec_id.as_deref()
    }

    /// (kuna, Phase 3) Record the wire `<coretypes>` XML for the ghidra-mode
    /// [`build_core_types`](Architecture::build_core_types) decode.  Must be
    /// set before [`init_post_engine`](Architecture::init_post_engine).
    pub fn set_coretypes_xml(&mut self, xml: Vec<u8>) {
        self.coretypes_xml = Some(xml);
    }

    /// Record the processor-spec (`.pspec`) XML content for the
    /// `<context_data>` decode in
    /// [`parse_processor_config`](Architecture::parse_processor_config).  The
    /// frontend reads the resolved `.pspec` file (the `processorfile` path from
    /// `SleighArchitecture::build_spec_file`) and hands it here before
    /// [`init_post_engine`](Architecture::init_post_engine).
    pub fn set_pspec_xml(&mut self, xml: Vec<u8>) {
        self.pspec_xml = Some(xml);
    }

    /// The pspec `<default_symbols>` label at exactly `addr`, if any.
    pub fn pspec_symbol_at(&self, addr: &Address) -> Option<&str> {
        let spc = addr.get_space()?;
        self.pspec_symbols.get(&(spc.get_index(), addr.get_offset())).map(String::as_str)
    }

    /// Apply the processor-spec `<context_data>` paints to the engine's context
    /// database (the relevant slice of C++ `Architecture::parseProcessorConfig`,
    /// architecture.cc:1176, dispatching the `ELEM_CONTEXT_DATA` branch to
    /// `context->decodeFromSpec(decoder)`).
    ///
    /// Without this the engine's context database is the all-zero `.sla`
    /// default, which for x86 selects 16-bit real mode (`addrsize`/`opsize`
    /// unset) regardless of the `x86:LE:64` archid — the pspec's
    /// `<context_set><set name="addrsize" val="2"/>…` is what tells SLEIGH to
    /// disassemble as 64-bit.
    ///
    /// STUB(W6 pspec): the remaining `<processor_spec>` children (jumpassist,
    /// segmentop, …) decode with their own waves;
    /// this wires the `<context_data>` branch — the one that steers the
    /// disassembly mode and therefore gates every multi-byte lift — and the
    /// `<register_data>` branch (the `vector_lane_sizes` half), which seeds the
    /// `lanerecords` table that `ActionLaneDivide` reads to split XMM/ZMM vector
    /// lanes.  Faithful to `parseProcessorConfig`'s dispatch; the other branches
    /// are no-ops here (the C++ `peekElement` loop simply skips them in our
    /// `find_child` walk).
    pub fn parse_processor_config(&mut self) -> KunaResult<()> {
        use kuna_base::marshal::{IdRegistry, XmlDecode};
        use kuna_base::xml::DocumentStorage;
        use kuna_sleigh::globalcontext::register_globalcontext_ids;

        // C++ keeps the parsed pspec `DocumentStorage` for the whole
        // `restoreFromSpec`/`buildSymbols` window; the deferred `<default_symbols>`
        // apply (build_symbols, run after adjustCaches) re-reads it.  Clone (not
        // take) so the raw XML stays available for build_symbols.
        let Some(xml) = self.pspec_xml.clone() else {
            return Ok(());
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        // The C++ getTag("processor_spec") returns the <processor_spec> element;
        // the resolved .pspec file's root IS <processor_spec>.
        let pspec = if root.get_name() == "processor_spec" {
            root
        } else {
            match find_child(&root, "processor_spec") {
                Some(el) => el,
                None => return Ok(()), // no processor_spec: nothing to apply
            }
        };

        // A replacement pspec describes the entire grid, including an absent property.
        let mut section_stride = None;
        self.aarch64_userop_lib = false;
        if let Some(properties) = find_child(&pspec, "properties") {
            for property in properties.get_children() {
                if property.get_name() != "property" {
                    continue;
                }
                let key = attr_str(property, "key");
                if key.as_deref() == Some("useropLibs") {
                    self.aarch64_userop_lib = attr_str(property, "value").is_some_and(|libs|
                        libs.split(',').any(|lib| lib.trim() == "aarch64"));
                } else if key.as_deref() == Some("kuna.aif.sectionInstructionStride") {
                    let stride = attr_str(property, "value")
                        .and_then(|value| value.parse::<core::num::NonZeroU32>().ok())
                        .ok_or_else(|| KunaError::lowlevel("sectionInstructionStride requires a positive byte count"))?;
                    section_stride = Some(stride);
                }
            }
        }

        self.translate.translate_base_mut().section_instruction_stride = section_stride;

        // C data pointers use the address width and unit of the processor's
        // data space, which need not match those of an instruction address.
        if let Some(data) = find_child(&pspec, "data_space") {
            let name = attr_str(&data, "space")
                .ok_or_else(|| KunaError::lowlevel("<data_space> has no space"))?;
            let index = self.manage().get_space_by_name(&name)
                .ok_or_else(|| KunaError::lowlevel(format!("data space \"{name}\" not found")))?
                .get_index();
            self.translate.manager_mut().set_default_data_space(index)?;
        }

        // C++ parseProcessorConfig dispatch — ELEM_REGISTER_DATA branch
        // (architecture.cc:1202 -> decodeRegisterData).  Seed the lanerecords
        // table before the action build reads getMinimumLanedRegisterSize.  A
        // pspec with no <register_data> (or only non-laned registers) leaves the
        // table empty, which is correct.
        if let Some(register_data) = find_child(&pspec, "register_data") {
            self.decode_register_data(&register_data)?;
        }

        // C++ parseProcessorConfig ELEM_VOLATILE branch (architecture.cc:1187 ->
        // decodeVolatile).  Paint each `<range>` in the `<volatile>` element with
        // the `volatil` boolean property so `ActionVarnodeProps` converts accesses
        // to those addresses into `read_volatile`/`write_volatile` user-ops (the
        // CALLOTHER form survives dead-code, which a plain COPY to an SFR-space
        // varnode does not).  Must run before the global-query snapshot is taken
        // (build_arch_handle) so the painted flagbase reaches the per-function ArchContext.
        if let Some(volatile_el) = find_child(&pspec, "volatile") {
            self.decode_property_ranges(&volatile_el, crate::varnode::varnode_flags::volatil)?;
        }

        // C++ parseProcessorConfig ELEM_INCIDENTALCOPY branch (decodeIncidentalCopy): a copy
        // out of one of these registers is bookkeeping, as in the x87 stack, where every push
        // and pop moves all of them. Parameter and return recovery looks through it.
        if let Some(incidental) = find_child(&pspec, "incidentalcopy") {
            self.decode_property_ranges(&incidental, crate::varnode::varnode_flags::incidental_copy)?;
        }

        // C++ parseProcessorConfig ELEM_CONTEXT_DATA branch.  A pspec with no
        // <context_data> (e.g. a 32-bit-default processor) leaves the zero
        // context, which is correct for it.
        let Some(context_data) = find_child(&pspec, "context_data") else {
            return Ok(());
        };

        // Ghidra-mode: skip the <context_set> paints (C++
        // `ContextGhidra::decode`/`decodeFromSpec`, ghidra_context.cc, are both a
        // bare `decoder.skipElement()` — "Ignore details handled by ghidra").  In
        // ghidra mode the Java host owns disassembly context and returns
        // already-context-resolved p-code via `getPcode`, so the query-backed
        // engine's own context database is never consulted for disassembly — and
        // it has no variables registered (there is no `.sla` parse to
        // `registerContext` them), so applying `<set name="addrsize" .../>` would
        // raise "Non-existent context variable: addrsize".  `as_sleigh()` is
        // `None` iff this is the query-backed `GhidraTranslate`; the standalone
        // `Sleigh` path returns `Some` and still applies the paints, exactly as
        // the 675 x86 datatests (which need `addrsize`/`opsize` for 64-bit
        // disassembly) require.
        //
        // (kuna, Phase 3) The `<tracked_set>` children are DIFFERENT: they name
        // whole registers with pinned values (x86-64: `DF = 0`), feed only the
        // engine-side `trackbase` (no context variables involved), and are what
        // `ActionConstbase` reads to plant `DF = COPY 0` — without which every
        // string op renders the `(uint8)DF * -2 + 1` direction garbage.  Upstream
        // ghidra-mode recovers the same facts via the getTrackedRegisters query
        // (`ContextGhidra::getTrackedSet`); kuna decodes them straight from the
        // wire pspec it was already handed, resolving register names through the
        // query-backed translator (a getRegister query, legal during
        // registerProgram).  A register the host cannot resolve is skipped, never
        // fatal — upstream ghidra-mode never decodes this block at all.
        if self.translate.as_sleigh().is_none() {
            self.decode_ghidra_tracked_sets(&context_data)?;
            return Ok(());
        }

        // Decode <context_data> against the engine's single address-space
        // manager (so `space="ram"` resolves to the real ram space).  The Rc
        // keeps the manager alive for the decoder while the context database
        // (a sibling RefCell on the engine) is borrowed mutably — no aliasing.
        let manager = self.translate.manager_rc();
        let mut registry = IdRegistry::with_base_ids();
        register_globalcontext_ids(&mut registry);
        let mut decoder = XmlDecode::new_with_root(&manager, &registry, &context_data, 0);
        self.with_context_db_mut(|db| db.decode_from_spec(&mut decoder))?;
        Ok(())
    }

    /// (kuna, Phase 3) Decode ONLY the `<tracked_set>` children of the pspec
    /// `<context_data>` into the engine context database's trackbase — the
    /// ghidra-mode arm of [`parse_processor_config`](Self::parse_processor_config).
    ///
    /// Register names (`<set name="DF" val="0"/>`) resolve through the
    /// query-backed translator's `get_register_varnode` (a getRegister query on
    /// the host); a name the host cannot resolve skips that `<set>` (upstream
    /// ghidra-mode skips the whole block, so nothing here may be fatal).
    fn decode_ghidra_tracked_sets(
        &mut self,
        context_data: &Rc<kuna_base::xml::Element>,
    ) -> KunaResult<()> {
        use kuna_base::address::Range;
        use kuna_base::marshal::{Decoder, IdRegistry, XmlDecode, ATTRIB_NAME, ATTRIB_VAL};
        use kuna_sleigh::globalcontext::{register_globalcontext_ids, TrackedContext, TrackedSet};
        let manager = self.translate.manager_rc();
        let mut registry = IdRegistry::with_base_ids();
        register_globalcontext_ids(&mut registry);
        for child in context_data.get_children() {
            if child.get_name() != "tracked_set" {
                continue;
            }
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, child, 0);
            let sub_id = decoder.open_element()?;
            let range = Range::decode_from_attributes(&mut decoder)?;
            let addr1 = range.get_first_addr();
            let addr2 = range.get_last_addr_open(decoder.get_addr_space_manager());
            let mut set: TrackedSet = Vec::new();
            while decoder.peek_element()? != 0 {
                let set_id = decoder.open_element()?;
                // <set name=… val=…> — resolve the register via the translator
                // (VarnodeData::decode_from_attributes' name path needs a
                // manager-installed RegisterLookup, which ghidra mode has none of).
                let mut loc = None;
                loop {
                    let aid = decoder.get_next_attribute_id()?;
                    if aid == 0 {
                        break;
                    }
                    if aid == ATTRIB_NAME.get_id() {
                        let nm = decoder.read_string()?;
                        loc = self.translate.get_register_varnode(&nm).ok();
                        break;
                    }
                }
                if let Some(loc) = loc {
                    let val = decoder.read_unsigned_integer_id(&ATTRIB_VAL)?;
                    set.push(TrackedContext { loc, val });
                }
                decoder.close_element(set_id)?;
            }
            decoder.close_element(sub_id)?;
            if !set.is_empty() {
                self.with_context_db_mut(|db| *db.create_set(&addr1, &addr2) = set);
            }
        }
        Ok(())
    }

    /// Apply a `<volatile>` element, marking the contained `<range>` regions as
    /// holding volatile memory/registers (C++ `Architecture::decodeVolatile`,
    /// `architecture.cc:881`).
    ///
    /// The C++ `userops.decodeVolatile` half (reading `inputop`/`outputop` and
    /// registering the `VolatileReadOp`/`VolatileWriteOp` builtins with those
    /// names) is already satisfied: kuna pre-seeds `BUILTIN_VOLATILE_READ`/
    /// `BUILTIN_VOLATILE_WRITE` with the canonical `read_volatile`/`write_volatile`
    /// names (and the non-functional display = `annotation_assignment`/`no_operator`)
    /// in `register_string_builtins`, matching every vendored pspec's `<volatile
    /// outputop="write_volatile" inputop="read_volatile">`.  This method ports the
    /// range-painting half, which C++ `decodeIncidentalCopy` shares: for each `<range>` or
    /// `<register>` child of `list`, `symboltab->setPropertyRange(property, range)`.
    fn decode_property_ranges(&mut self, list: &Rc<kuna_base::xml::Element>, property: uint4) -> KunaResult<()> {
        use kuna_base::address::{Range, RangeProperties};
        use kuna_base::marshal::{IdRegistry, XmlDecode};

        let manager = self.translate.manager_rc();
        let registry = IdRegistry::with_base_ids();
        // Resolve each child through `Range::from_properties` exactly as `decode_global`
        // does, then paint [first, lastOpen) with `property`.
        for child in list.get_children().iter() {
            if !matches!(child.get_name(), "range" | "register") {
                continue;
            }
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, child, 0);
            let mut props = RangeProperties::new();
            props.decode(&mut decoder)?;
            let range = Range::from_properties(&props, self.manage())?;
            let addr1 = range.get_first_addr();
            let addr2 = range.get_last_addr_open(self.manage());
            self.symboltab.set_property_range(property, &addr1, &addr2);
        }
        Ok(())
    }

    /// Apply the pspec `<default_symbols>` element as named global symbols (C++
    /// `SleighArchitecture::buildSymbols`, `sleigh_arch.cc:265`).
    ///
    /// Each `<symbol name=… address=… [size=…] [volatile=…]>` is parsed into a
    /// global-scope symbol: the address via `parseAddressSimple` (with the C++
    /// `address="next"` continuation), the size defaulting to the space word size,
    /// the type `getBase(size, TYPE_UNKNOWN)`, and an optional `volatile` attribute
    /// re-painting the `volatil` property range.  This is what gives the 8051 SFR
    /// addresses their names (`P0`@SFR:80, `P1`@SFR:90), so an SFR write renders
    /// `P0 = 1` rather than `dat_80 = 1`.  Run after `adjust_caches` so the global
    /// scope's per-space maptable already covers every spec-created space.
    fn build_symbols(&mut self) -> KunaResult<()> {
        use crate::dtype::type_metatype::TYPE_UNKNOWN;
        use crate::varnode::varnode_flags;
        use kuna_base::address::{Address, Range};
        use kuna_base::xml::DocumentStorage;

        let Some(xml) = self.pspec_xml.clone() else {
            return Ok(());
        };
        let mut store = DocumentStorage::new();
        let root = store.parse_document(&xml)?.get_root().clone();
        let pspec = if root.get_name() == "processor_spec" {
            root
        } else {
            match find_child(&root, "processor_spec") {
                Some(el) => el,
                None => return Ok(()),
            }
        };
        let Some(symbols_el) = find_child(&pspec, "default_symbols") else {
            return Ok(());
        };
        let Some(scope) = self.symboltab.get_global_scope() else {
            return Ok(());
        };
        let usepoint = Address::new_invalid();

        // C++ `buildSymbols` tracks (lastAddr, lastSize) for the `address="next"`
        // continuation form.
        let mut last_addr = Address::new_invalid();
        let mut last_size: int4 = -1;
        for child in symbols_el.get_children().iter() {
            if child.get_name() != "symbol" {
                continue;
            }
            let name = match attr_str(child, "name") {
                Some(n) if !n.is_empty() => n,
                _ => return Err(KunaError::lowlevel(
                    "Missing name attribute in <symbol> element",
                )),
            };
            let addr_str = attr_str(child, "address").unwrap_or_default();
            let addr = if addr_str == "next" && last_size != -1 {
                &last_addr + (last_size as i64)
            } else {
                self.manage().parse_address_simple(&addr_str)?
            };
            if addr.is_invalid() {
                return Err(KunaError::lowlevel(
                    "Missing address attribute in <symbol> element",
                ));
            }
            // size defaults to the space word size (C++ addr.getSpace()->getWordSize()).
            let mut size = attr_str(child, "size")
                .and_then(|s| s.parse::<int4>().ok())
                .unwrap_or(0);
            if size == 0 {
                size = addr.get_space().map(|s| s.get_word_size() as int4).unwrap_or(1);
            }
            // Optional <symbol volatile="true|false"> re-paints the volatil property.
            if let Some(volstr) = attr_str(child, "volatile") {
                let volatile_state = matches!(volstr.as_str(), "true" | "1" | "yes");
                if let Some(spc) = addr.get_space() {
                    let range =
                        Range::new(Rc::clone(spc), addr.get_offset(), addr.get_offset() + (size as u64 - 1));
                    let a1 = range.get_first_addr();
                    let a2 = range.get_last_addr_open(self.manage());
                    if volatile_state {
                        self.symboltab.set_property_range(varnode_flags::volatil, &a1, &a2);
                    } else {
                        self.symboltab.clear_property_range(varnode_flags::volatil, &a1, &a2);
                    }
                }
            }
            let ct = self.types.get_base(size, TYPE_UNKNOWN)?;
            self.symboltab
                .add_symbol_mapped(scope, &name, ct, &addr, &usepoint)?;
            if let Some(spc) = addr.get_space() {
                let code = self.manage().get_default_code_space().map(|c| c.get_index());
                if code != Some(spc.get_index()) {
                    self.pspec_symbols.insert((spc.get_index(), addr.get_offset()), name.clone());
                }
            }
            last_addr = addr;
            last_size = size;
        }
        Ok(())
    }

    /// Read `<register>` elements collecting the `vector_lane_sizes` lane
    /// schemes, building the `lanerecords` table (C++
    /// `Architecture::decodeRegisterData`, `architecture.cc:933`).
    ///
    /// Faithful to the C++ flow: for each `<register>` carrying
    /// `vector_lane_sizes`, the register storage *size* is resolved by name
    /// through the translator (the C++ `storage.decodeFromAttributes` -> the
    /// register lookup), `LanedRegister::parseSizes` builds the per-register lane
    /// mask, and the masks are accumulated by whole size in `maskList`.  One
    /// `LanedRegister(size, mask)` record is emitted per nonzero size, in
    /// ascending size order (the `maskList` is index-ordered by size), so the
    /// downstream binary searches are valid.
    ///
    /// The C++ also handles the `volatile` attribute (painting a volatile
    /// property range); that property subsystem is a separate stub and is not
    /// wired here — only the lane-size half is decoded.
    fn decode_register_data(
        &mut self,
        register_data: &Rc<kuna_base::xml::Element>,
    ) -> KunaResult<()> {
        use crate::transform::LanedRegister;

        // vector<uint4> maskList;  (indexed by register whole size in bytes)
        let mut mask_list: Vec<uint4> = Vec::new();
        for reg in register_data.get_children().iter() {
            if reg.get_name() != "register" {
                continue;
            }
            // string laneSizes; ... if (attribId == ATTRIB_VECTOR_LANE_SIZES) ...
            let Some(lane_sizes) = attr_str(reg, "vector_lane_sizes") else {
                continue; // no lane sizes (and volatile is a separate stub)
            };
            if lane_sizes.is_empty() {
                continue;
            }
            // storage.decodeFromAttributes(decoder): resolve the register's size
            // by name (the C++ VarnodeData decode reads name= -> getRegister).
            let Some(name) = attr_str(reg, "name") else {
                continue;
            };
            let storage = self.translate.get_register_varnode(name.as_bytes())?;
            let storage_size = storage.size as int4;
            let mut laned_register = LanedRegister::new();
            laned_register.parse_sizes(storage_size, &lane_sizes)?;
            let size_index = laned_register.get_whole_size();
            while (mask_list.len() as int4) <= size_index {
                mask_list.push(0);
            }
            mask_list[size_index as usize] |= laned_register.get_size_bit_mask();
        }
        self.lanerecords.clear();
        for (i, &mask) in mask_list.iter().enumerate() {
            if mask == 0 {
                continue;
            }
            self.lanerecords.push(LanedRegister::with_mask(i as int4, mask));
        }
        Ok(())
    }

    /// Decode the cspec's top-level `<returnaddress>` storage element into the
    /// `defaultReturnAddr` VarnodeData (C++ `Architecture::decodeReturnAddress`,
    /// architecture.cc:902 -> `VarnodeData::decode`).  The element wraps a single
    /// `<register>`/`<varnode>`/`<addr>` storage child; resolve it through the
    /// engine `Translate` exactly as the effect-block decode does.  Returns `None`
    /// when there is no `<returnaddress>` or it is empty (C++ leaves
    /// `defaultReturnAddr.space == 0`).
    fn decode_default_return_addr(
        &self,
        root: &Rc<kuna_base::xml::Element>,
    ) -> Option<kuna_num::pcoderaw::VarnodeData> {
        let ra = find_child(root, "returnaddress")?;
        for child in ra.get_children().iter() {
            match child.get_name() {
                "register" => {
                    let nm = attr_str(child, "name")?;
                    return self.translate.get_register_varnode(nm.as_bytes()).ok();
                }
                "varnode" | "addr" => {
                    let spname = attr_str(child, "space")?;
                    let space = self.manage().get_space_by_name(&spname)?.clone();
                    let offset =
                        attr_str(child, "offset").and_then(|s| parse_int(&s)).unwrap_or(0);
                    let size =
                        attr_str(child, "size").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                    return Some(kuna_num::pcoderaw::VarnodeData {
                        space: Some(space),
                        offset,
                        size,
                    });
                }
                _ => continue,
            }
        }
        None
    }

    /// Did the compiler spec state any `<prefersplit>` register?  The split-aware
    /// callee-contract prepass is only needed where heritage replaces a wide
    /// register with its scalar halves.
    pub fn has_split_records(&self) -> bool {
        !self.split_records.is_empty()
    }

    /// The compiler spec's preferred-split rows, in `PreferSplitRecord` order.
    pub fn split_records(&self) -> &[crate::p5_types::prefersplit::PreferSplitRecord] {
        &self.split_records
    }

    /// Enter a decompile drive.  Every [`decompile_func_full_with_objects`] call
    /// nests one deeper; the drive that started from 0 is the outermost one.
    ///
    /// The returned [`KunaDriveScope`] leaves the scope on drop, so a drive that
    /// unwinds still keeps the depth balanced.
    ///
    /// [`decompile_func_full_with_objects`]: crate::decompile_drive::decompile_func_full_with_objects
    pub(crate) fn kuna_drive_scope(&self) -> KunaDriveScope {
        let depth = std::rc::Rc::clone(&self.kuna_drive_depth);
        depth.set(depth.get() + 1);
        KunaDriveScope { depth }
    }

    /// Does the active drive own the Architecture's externally visible output?
    /// True outside a drive (a standalone flow build keeps its old behaviour)
    /// and for the outermost drive; false for a nested recovery drive.
    pub(crate) fn kuna_drive_publishes(&self) -> bool {
        self.kuna_drive_depth.get() <= 1
    }

    /// Decode the cspec's `<prefersplit style="...">` block into the
    /// [`PreferSplitRecord`](crate::p5_types::prefersplit::PreferSplitRecord)
    /// table heritage pass 0 consumes (C++ `Architecture::parseCompilerConfig`
    /// `ELEM_PREFERSPLIT` arm).
    ///
    /// The style names the number of low bytes of each whole register that form
    /// the first piece: `inhalf` (half the register), `in1234` (4 bytes) and
    /// `in12345678` (8 bytes).  An unknown style or a register the language does
    /// not define states nothing, so the function keeps the whole-register view.
    fn decode_split_records(
        &self,
        root: &Rc<kuna_base::xml::Element>,
    ) -> Vec<crate::p5_types::prefersplit::PreferSplitRecord> {
        let Some(split) = find_child(root, "prefersplit") else { return Vec::new() };
        let style = attr_str(&split, "style").unwrap_or_default();
        let mut out = Vec::new();
        for child in split.get_children().iter() {
            if child.get_name() != "register" {
                continue;
            }
            let Some(name) = attr_str(child, "name") else { continue };
            let Ok(storage) = self.translate.get_register_varnode(name.as_bytes()) else { continue };
            let splitoffset = match style.as_str() {
                "inhalf" => storage.size as int4 / 2,
                "in1234" => 4,
                "in12345678" => 8,
                _ => return Vec::new(),
            };
            if splitoffset <= 0 || splitoffset >= storage.size as int4 {
                continue;
            }
            out.push(crate::p5_types::prefersplit::PreferSplitRecord { storage, splitoffset });
        }
        out
    }

    /// (kuna `calleereginputs custom`) Build a synthesized `x86win.cspec`-shaped
    /// prototype model whose input is the given registers (`ECX`/`EDX` first, in
    /// the spec's `__fastcall` order, then the callee-saved customs `EBX`,`ESI`,
    /// `EDI` in register order) followed by the ordinary stack argument slot. A
    /// register that is an input is NOT in the `<unaffected>` list (a value the
    /// callee consumes as an argument is not one it leaves untouched, just as
    /// `__thiscall`'s `ECX` is not unaffected); the remaining callee-saved
    /// registers stay unaffected. Decoded through the same path as the spec's own
    /// models, so it carries identical storage/effect fidelity. `None` on a spec
    /// whose `__stdcall` cannot be found/parsed.
    pub fn kuna_build_reginput_model(&self, name: &str, regs: &[&str], thisptr: bool) -> Option<ProtoModel> {
        let pentry = |r: &str| {
            format!("<pentry minsize=\"1\" maxsize=\"4\"><register name=\"{r}\"/></pentry>")
        };
        let inputs: String = regs.iter().map(|r| pentry(r)).collect();
        let this_attr = if thisptr { " thisbeforeretpointer=\"true\"" } else { "" };
        // A register taken as an input is removed from the default `<unaffected>`
        // set: the callee consumes its incoming value, so the caller cannot treat
        // it as preserved for the argument-recovery to score.
        let unaffected: String = ["ESI", "EDI", "EBX"]
            .iter()
            .filter(|r| !regs.contains(r))
            .map(|r| format!("<register name=\"{r}\"/>"))
            .collect();
        let xml = format!(
            "<compiler_spec>\
<returnaddress><varnode space=\"stack\" offset=\"0\" size=\"4\"/></returnaddress>\
<prototype name=\"{name}\" extrapop=\"unknown\" stackshift=\"4\">\
<input{this_attr}>{inputs}\
<pentry minsize=\"1\" maxsize=\"500\" align=\"4\" stackalign=\"false\"><addr offset=\"4\" space=\"stack\"/></pentry>\
</input>\
<output killedbycall=\"true\">\
<pentry minsize=\"4\" maxsize=\"10\" metatype=\"float\" extension=\"float\"><register name=\"ST0\"/></pentry>\
<pentry minsize=\"1\" maxsize=\"4\"><register name=\"EAX\"/></pentry>\
<pentry minsize=\"5\" maxsize=\"8\"><addr space=\"join\" piece1=\"EDX\" piece2=\"EAX\"/></pentry>\
</output>\
<unaffected>\
<varnode space=\"ram\" offset=\"0\" size=\"4\"/>\
<register name=\"ESP\"/><register name=\"EBP\"/>{unaffected}<register name=\"DF\"/><register name=\"FS_OFFSET\"/>\
</unaffected>\
<killedbycall><register name=\"ECX\"/><register name=\"EDX\"/><register name=\"ST0\"/><register name=\"ST1\"/></killedbycall>\
</prototype></compiler_spec>"
        );
        let root = {
            let mut store = kuna_base::xml::DocumentStorage::new();
            store.parse_document(xml.as_bytes()).map(|d| d.get_root().clone()).ok()?
        };
        let proto = find_child(&root, "prototype")?;
        self.decode_proto_model(&proto, &root).ok()
    }

    /// Locate the cspec's `<default_proto><prototype>` and decode it (C++
    /// `Architecture::decodeDefaultProto`, architecture.cc:793).
    fn decode_default_proto(&self, root: &Rc<kuna_base::xml::Element>) -> KunaResult<ProtoModel> {
        // Find <default_proto><prototype>.
        let dp = find_child(root, "default_proto")
            .ok_or_else(|| KunaError::lowlevel("cspec has no <default_proto>"))?;
        let proto = find_child(&dp, "prototype")
            .ok_or_else(|| KunaError::lowlevel("<default_proto> has no <prototype>"))?;
        self.decode_proto_model(&proto, root)
    }

    /// Decode one `<prototype>` element into a [`ProtoModel`] (C++
    /// `ProtoModel::decode`, fspec.cc:2563): the
    /// `name`/`extrapop`/`strategy`/`hasthis`/`constructor` attributes, the
    /// `<input>`/`<output>` `<pentry>` lists and the
    /// `<unaffected>`/`<killedbycall>`/`<returnaddress>`/`<internal_storage>`
    /// blocks.  `root` is the enclosing `<compiler_spec>`, consulted only for the
    /// top-level `<returnaddress>` fallback.
    ///
    /// General over any processor's cspec and over any `<prototype>` position:
    /// the one inside `<default_proto>` and every top-level named model
    /// ([`decode_named_protos`](Architecture::decode_named_protos)) go through
    /// this same body, so a named model carries the identical storage/effect
    /// fidelity as the default one.
    fn decode_proto_model(
        &self,
        proto: &Rc<kuna_base::xml::Element>,
        root: &Rc<kuna_base::xml::Element>,
    ) -> KunaResult<ProtoModel> {
        let mut model = ProtoModel::new(self.manage());
        let name = attr_str(proto, "name").unwrap_or_else(|| "__stdcall".to_string());
        // extrapop="unknown" -> EXTRAPOP_UNKNOWN; numeric otherwise.
        if let Some(ep) = attr_str(proto, "extrapop") {
            if ep == "unknown" {
                model.set_extra_pop(crate::fspec::EXTRAPOP_UNKNOWN);
            } else if let Ok(v) = ep.parse::<int4>() {
                model.set_extra_pop(v);
            }
        }
        // `hasthis`/`constructor` (ATTRIB_HASTHIS/ATTRIB_CONSTRUCTOR) mark a model
        // for non-static class methods / constructors.  `set_name` runs LAST so the
        // C++ `if (name == "__thiscall") hasThis = true` override (fspec.cc:2595)
        // wins over an explicit `hasthis="false"`, exactly as upstream orders it.
        if let Some(v) = attr_str(proto, "hasthis") {
            model.set_has_this(decode_bool_attr(&v));
        }
        if let Some(v) = attr_str(proto, "constructor") {
            model.set_constructor(decode_bool_attr(&v));
        }
        model.set_name(&name);
        let (entry_inject, return_inject) = crate::kuna_callmechanisms::compiled_ids(&self.pcodeinjectlib, &name);
        model.set_inject_ids(entry_inject, return_inject);
        let strategy = attr_str(proto, "strategy").unwrap_or_default();
        model.build_param_list(&strategy)?;

        // Decode <input>/<output> pentry lists and the <unaffected>/
        // <killedbycall>/<returnaddress> effect blocks.  C++ `ProtoModel::decode`
        // (fspec.cc, the `subId == ELEM_UNAFFECTED/KILLEDBYCALL/RETURNADDRESS`
        // arms) parses each block's `<register>`/`<addr>`/`<varnode>` children into
        // an `EffectRecord` with the matching type and appends it to `effectlist`.
        // This is the RSP keystone's root: without the `<unaffected>` RSP record,
        // `FuncProto::hasEffect(RSP)` returns `unknown_effect` instead of
        // `unaffected`, so heritage guards the stack pointer across every call and
        // the whole stack frame is skewed by the unmodeled extrapop.
        let mut saw_retaddr = false;
        let stackspc = self.manage().get_stack_space().cloned();
        let mut localrange: Option<kuna_base::address::RangeList> = None;
        let mut paramrange = kuna_base::address::RangeList::new();
        for child in proto.get_children().iter() {
            match child.get_name() {
                "input" => {
                    self.decode_pentry_list(child, &mut model, true)?;
                    if let Some(spc) = &stackspc {
                        model.input().get_range_list(spc, &mut paramrange);
                    }
                }
                "localrange" => {
                    let ranges = localrange.get_or_insert_with(kuna_base::address::RangeList::new);
                    for (spc, first, last) in self.decode_proto_ranges(child)? {
                        ranges.insert_range(spc, first, last);
                    }
                }
                "paramrange" => {
                    for (spc, first, last) in self.decode_proto_ranges(child)? {
                        paramrange.insert_range(spc, first, last);
                    }
                }
                "output" => self.decode_pentry_list(child, &mut model, false)?,
                // else if (subId == ELEM_UNAFFECTED) { ... effectlist.back().decode(unaffected) }
                "unaffected" => {
                    self.decode_effect_block(child, &mut model, crate::fspec::effect_type::UNAFFECTED)?;
                }
                // else if (subId == ELEM_KILLEDBYCALL) { ... decode(killedbycall) }
                "killedbycall" => {
                    self.decode_effect_block(child, &mut model, crate::fspec::effect_type::KILLEDBYCALL)?;
                }
                // else if (subId == ELEM_RETURNADDRESS) { ... decode(return_address); sawretaddr=true }
                "returnaddress" => {
                    self.decode_effect_block(child, &mut model, crate::fspec::effect_type::RETURN_ADDRESS)?;
                    saw_retaddr = true;
                }
                // else if (subId == ELEM_INTERNAL_STORAGE) { while peekElement: internalstorage.back().decode() }
                // (fspec.cc:2673) — registers (e.g. MIPS gp) the compiler may save to
                // the stack across a call; ActionInternalStorage unmaps their
                // eventual-constant spills so the value forwards across the call.
                "internal_storage" => {
                    self.decode_internal_storage_block(child, &mut model)?;
                }
                _ => {}
            }
        }
        // C++ `ProtoModel::decode` tail: a spec that states its ranges replaces
        // `defaultLocalRange`/`defaultParamRange`.
        if let Some(ranges) = localrange {
            model.set_local_range(ranges);
        }
        if !paramrange.empty() {
            model.set_param_range(paramrange);
        }
        // `glb->defaultReturnAddr` is decoded from the cspec's top-level
        // <returnaddress> (C++ Architecture::parseExtraRules / decode); parse that
        // root element directly here so the per-call retaddr store is modeled even
        // when the <prototype> omits its own <returnaddress> (the x86-64-gcc case).
        if !saw_retaddr {
            if let Some(ra_block) = find_child(root, "returnaddress") {
                self.decode_effect_block(
                    &ra_block,
                    &mut model,
                    crate::fspec::effect_type::RETURN_ADDRESS,
                )?;
            }
        }
        // (kuna, ida) State the x86 direction-flag guarantee the compiler spec
        // leaves implicit. See `kuna_dfunaffected`: without it every call plants
        // `DF = INDIRECT(DF, <call>)`, the entry-block `DF = 0` never reaches the
        // string-op stride, and `1 - 2*DF` survives into the output as
        // `(uint8)v18 * -2 + 1`. Applied only where the spec is silent, and a
        // structural no-op on any language with no `DF` register.
        crate::kuna_dfunaffected::assert_direction_flag_unaffected(&mut model, |nm| {
            self.translate.probe_register_varnode(nm)
        });
        Ok(model)
    }

    /// The `<range>` children of a prototype's `<localrange>`/`<paramrange>`
    /// (C++ `Range::decode`), resolved to `(space, first, last)`.
    fn decode_proto_ranges(
        &self,
        block: &Rc<kuna_base::xml::Element>,
    ) -> KunaResult<Vec<(Rc<AddrSpace>, uintb, uintb)>> {
        use kuna_base::address::{Range, RangeProperties};
        use kuna_base::marshal::{IdRegistry, XmlDecode};
        let manager = self.translate.manager_rc();
        let registry = IdRegistry::with_base_ids();
        let mut out = Vec::new();
        for child in block.get_children().iter().filter(|c| c.get_name() == "range") {
            let mut decoder = XmlDecode::new_with_root(&manager, &registry, child, 0);
            let mut props = RangeProperties::new();
            props.decode(&mut decoder)?;
            let range = Range::from_properties(&props, self.manage())?;
            out.push((Rc::clone(range.get_space()), range.get_first(), range.get_last()));
        }
        Ok(out)
    }

    /// Decode every *named* prototype model the compiler spec declares, in
    /// document order (C++ `Architecture::parseCompilerConfig`'s
    /// `ELEM_PROTOTYPE`/`ELEM_RESOLVEPROTOTYPE` -> `decodeProto`,
    /// architecture.cc:1254/1280, plus the `ELEM_MODELALIAS` arm at
    /// architecture.cc:1310).  `defaultfp` is the already-decoded
    /// `<default_proto>` model, which the later elements may reference by name.
    /// The C++ post-parse invariant "we must have a `__thiscall` calling
    /// convention" (architecture.cc:1342) is honored at the tail.
    ///
    /// Returns the models to register, in registration order.  Unlike the C++,
    /// which throws on any malformed element, a model that fails to decode (an
    /// unknown strategy, a `<pentry>` naming a register this language does not
    /// have, a `<resolveprototype>` whose constituents are not standard lists)
    /// is skipped: the cspec corpus spans every vendored processor, and one
    /// undecodable named model must not cost the architecture its default one.
    ///
    /// `<eval_current_prototype>`/`<eval_called_prototype>` are deliberately NOT
    /// applied here — they change which model every function is evaluated with,
    /// which is a behavior change this registration pass does not make.
    fn decode_named_protos(
        &self,
        root: &Rc<kuna_base::xml::Element>,
        defaultfp: &Rc<ProtoModel>,
    ) -> Vec<Rc<ProtoModel>> {
        let mut byname: std::collections::BTreeMap<String, Rc<ProtoModel>> =
            std::collections::BTreeMap::new();
        byname.insert(defaultfp.get_name().to_string(), Rc::clone(defaultfp));
        let mut out: Vec<Rc<ProtoModel>> = Vec::new();

        for child in root.get_children().iter() {
            let decoded = match child.get_name() {
                "prototype" => self.decode_proto_model(child, root).ok(),
                "resolveprototype" => self.decode_resolve_proto(child, &byname).ok(),
                "modelalias" => match (attr_str(child, "name"), attr_str(child, "parent")) {
                    (Some(nm), Some(parent)) => {
                        byname.get(&parent).and_then(|p| create_model_alias(&nm, p).ok())
                    }
                    _ => None,
                },
                _ => continue,
            };
            let Some(model) = decoded else { continue };
            // C++ throws "Duplicate ProtoModel name"; keep the first, which is the
            // default model when a spec re-declares it.
            if byname.contains_key(model.get_name()) {
                continue;
            }
            let rc = Rc::new(model);
            byname.insert(rc.get_name().to_string(), Rc::clone(&rc));
            out.push(rc);
        }
        // (kuna `swiftcall`) Swift's two models, derived from the default one
        // on a language Swift targets when the spec declares neither.
        let default_el = find_child(root, "default_proto").and_then(|dp| find_child(&dp, "prototype"));
        let regs = crate::kuna_swiftcall::swift_registers(|name| {
            self.translate.probe_register_varnode(name.as_bytes()).map(|v| v.size as int4)
        });
        if let (Some(el), Some((self_reg, error_reg))) = (default_el, regs) {
            for (name, error) in [
                (crate::kuna_swiftcall::SWIFTCALL, None),
                (crate::kuna_swiftcall::SWIFTCALL_THROWS, Some(error_reg)),
            ] {
                if byname.contains_key(name) {
                    continue;
                }
                let derived = Rc::new(crate::kuna_swiftcall::derive_model(&el, name, self_reg, error));
                if let Ok(model) = self.decode_proto_model(&derived, root) {
                    let rc = Rc::new(model);
                    byname.insert(name.to_string(), Rc::clone(&rc));
                    out.push(rc);
                }
            }
        }
        // C++ `parseCompilerConfig` tail, architecture.cc:1342 — "We must have a
        // __thiscall calling convention": when the spec declares none, clone it
        // off the default so `getModel("__thiscall")` resolves on every language.
        if !byname.contains_key("__thiscall") {
            if let Ok(m) = create_model_alias("__thiscall", defaultfp) {
                out.push(Rc::new(m));
            }
        }
        out
    }

    /// Decode one `<resolveprototype>` element into a merged model (C++
    /// `ProtoModelMerged::decode`, fspec.cc:2904): each `<model name=".."/>`
    /// child names an already-registered constituent that is folded in, then the
    /// merged input list is finalized.
    fn decode_resolve_proto(
        &self,
        el: &Rc<kuna_base::xml::Element>,
        byname: &std::collections::BTreeMap<String, Rc<ProtoModel>>,
    ) -> KunaResult<ProtoModel> {
        let name = attr_str(el, "name")
            .ok_or_else(|| KunaError::lowlevel("<resolveprototype> has no name"))?;
        let mut model = ProtoModel::new_merged(self.manage());
        model.set_name(&name);
        let mut count = 0;
        for child in el.get_children().iter() {
            if child.get_name() != "model" {
                continue;
            }
            let sub = attr_str(child, "name")
                .ok_or_else(|| KunaError::lowlevel("<model> has no name"))?;
            let constituent = byname
                .get(&sub)
                .ok_or_else(|| KunaError::lowlevel(format!("Missing prototype model: {sub}")))?;
            model.merged_push(Rc::clone(constituent))?;
            count += 1;
        }
        if count == 0 {
            return Err(KunaError::lowlevel("<resolveprototype> has no <model>"));
        }
        model.merged_finalize();
        Ok(model)
    }

    /// Decode one `<unaffected>`/`<killedbycall>`/`<returnaddress>` effect block
    /// (C++ `ProtoModel::decode`'s effect-block arms, fspec.cc): each child is a
    /// `<register>`/`<addr>`/`<varnode>` storage element decoded into an
    /// [`EffectRecord`] of the given `eff_type` and appended to the model's
    /// effect list.  Mirrors `decode_pentry_storage`'s storage resolution.
    fn decode_effect_block(
        &self,
        block: &Rc<kuna_base::xml::Element>,
        model: &mut ProtoModel,
        eff_type: u32,
    ) -> KunaResult<()> {
        for child in block.get_children().iter() {
            let vd = match child.get_name() {
                // <register name=".."/>  ->  getTrans()->getRegister(name)
                "register" => {
                    let nm = attr_str(child, "name")
                        .ok_or_else(|| KunaError::lowlevel("<register> has no name"))?;
                    self.translate.get_register_varnode(nm.as_bytes())?
                }
                // <varnode space=".." offset=".." size=".."/> or <addr .../>
                "varnode" | "addr" => {
                    let spname = attr_str(child, "space")
                        .ok_or_else(|| KunaError::lowlevel("<varnode> effect has no space"))?;
                    let space = self
                        .manage()
                        .get_space_by_name(&spname)
                        .ok_or_else(|| KunaError::lowlevel("<varnode> effect unknown space"))?
                        .clone();
                    let offset =
                        attr_str(child, "offset").and_then(|s| parse_int(&s)).unwrap_or(0);
                    let size = attr_str(child, "size")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(0);
                    kuna_num::pcoderaw::VarnodeData { space: Some(space), offset, size }
                }
                _ => continue,
            };
            model.push_effect(crate::fspec::EffectRecord::from_varnode(vd, eff_type));
        }
        Ok(())
    }

    /// Decode an `<internal_storage>` block (C++ `ProtoModel::decode`,
    /// `fspec.cc:2673`): each `<register>`/`<varnode>`/`<addr>` child is a storage
    /// `VarnodeData` appended to the model's internal-storage list (sorted by
    /// `push_internal_storage`).  Same storage resolution as `decode_effect_block`.
    fn decode_internal_storage_block(
        &self,
        block: &Rc<kuna_base::xml::Element>,
        model: &mut ProtoModel,
    ) -> KunaResult<()> {
        for child in block.get_children().iter() {
            let vd = match child.get_name() {
                "register" => {
                    let nm = attr_str(child, "name")
                        .ok_or_else(|| KunaError::lowlevel("<register> has no name"))?;
                    self.translate.get_register_varnode(nm.as_bytes())?
                }
                "varnode" | "addr" => {
                    let spname = attr_str(child, "space")
                        .ok_or_else(|| KunaError::lowlevel("<varnode> internal_storage has no space"))?;
                    let space = self
                        .manage()
                        .get_space_by_name(&spname)
                        .ok_or_else(|| KunaError::lowlevel("<varnode> internal_storage unknown space"))?
                        .clone();
                    let offset =
                        attr_str(child, "offset").and_then(|s| parse_int(&s)).unwrap_or(0);
                    let size = attr_str(child, "size")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(0);
                    kuna_num::pcoderaw::VarnodeData { space: Some(space), offset, size }
                }
                _ => continue,
            };
            model.push_internal_storage(vd);
        }
        Ok(())
    }

    /// Decode the `<pentry>`/`<group>` children of an `<input>`/`<output>`
    /// element into the model's input or output [`ParamListStandard`] (C++
    /// `ParamListStandard::decode`, `fspec.cc:1453`).  `is_input` selects the
    /// list.  Mirrors the `<pentry>`/`<group>` dispatch loop (`parsePentry`,
    /// `fspec.cc:1228`; `parseGroup`, `fspec.cc:1264`) + the `finish_decode` tail
    /// (resource boundary, `calcDelay`, `populateResolver`).
    fn decode_pentry_list(
        &self,
        list_el: &Rc<kuna_base::xml::Element>,
        model: &mut ProtoModel,
        is_input: bool,
    ) -> KunaResult<()> {
        // C++ ParamListStandard::decode: normalstack = !reverse; the model's
        // stackgrowsnegative drives it (the default cspec stack convention).
        let normalstack = true;
        // numgroup tracks the running group id, exactly as C++
        // `ParamListStandard::numgroup`.  Entries accumulate in `pentries`, which
        // doubles as the running prefix consulted by resolveFirst/resolveJoin/
        // resolveOverlap (the C++ passes its growing `entry` vector for the same
        // purpose).
        let mut numgroup: int4 = 0;
        let mut pentries: Vec<crate::fspec::ParamEntry> = Vec::new();
        for child in list_el.get_children().iter() {
            match child.get_name() {
                // C++ fspec.cc:1482-1484: a bare <pentry> is parsed at the current
                // numgroup with grouped == false.
                "pentry" => {
                    let entry = self.decode_pentry(child, numgroup, normalstack, false, &pentries)?;
                    // C++ parsePentry tail (fspec.cc:1251): numgroup advances past
                    // the entry's highest group (1 past for an exclusion entry).
                    let maxgroup = entry.get_all_groups().last().copied().unwrap_or(numgroup) + 1;
                    if maxgroup > numgroup {
                        numgroup = maxgroup;
                    }
                    pentries.push(entry);
                }
                // C++ fspec.cc:1485-1487 + parseGroup (fspec.cc:1264): every
                // <pentry> inside the <group> shares basegroup == numgroup and is
                // parsed with grouped == true.
                "group" => {
                    let basegroup = numgroup;
                    // C++ parseGroup keeps the two previous entries to enforce
                    // ParamEntry::orderWithinGroup pairwise (fspec.cc:1276-1282).
                    let mut prev1: Option<usize> = None;
                    let mut prev2: Option<usize> = None;
                    for gchild in child.get_children().iter() {
                        if gchild.get_name() != "pentry" {
                            // C++ parseGroup only ever peeks <pentry> elements
                            // inside <group>; ignore stray text/whitespace nodes.
                            continue;
                        }
                        let entry =
                            self.decode_pentry(gchild, basegroup, normalstack, true, &pentries)?;
                        if entry.get_space().get_type() == kuna_base::space::spacetype::IPTR_JOIN {
                            return Err(KunaError::lowlevel(
                                "<pentry> in the join space not allowed in <group> tag",
                            ));
                        }
                        let maxgroup =
                            entry.get_all_groups().last().copied().unwrap_or(basegroup) + 1;
                        if maxgroup > numgroup {
                            numgroup = maxgroup;
                        }
                        let cur = pentries.len();
                        pentries.push(entry);
                        // orderWithinGroup(previous1, cur) and (previous2, cur).
                        if let Some(p1) = prev1 {
                            crate::fspec::ParamEntry::order_within_group(&pentries[p1], &pentries[cur])?;
                            if let Some(p2) = prev2 {
                                crate::fspec::ParamEntry::order_within_group(
                                    &pentries[p2],
                                    &pentries[cur],
                                )?;
                            }
                        }
                        prev2 = prev1;
                        prev1 = Some(cur);
                    }
                }
                _ => {}
            }
        }
        // C++ ParamListStandard::decode (fspec.cc:1453): after the
        // `<pentry>`/`<group>` elements the loop reads any `<rule>` elements
        // (`modelRules.emplace_back(); modelRules.back().decode(decoder,this)`).
        // The rule decoders consult the populated resource (`getSpacebase`,
        // `getStackEntry`, `isBigEndian`), so the entries are pushed first; the
        // `<rule>` subtrees are then decoded against the live resource via an
        // `XmlDecode` rooted on each `<rule>` element (the modelrules ids are
        // registered on a fresh registry).
        let plist = if is_input { model.input_mut() } else { model.output_mut() };
        for e in pentries {
            plist.push_entry(e);
        }
        let rule_els: Vec<Rc<kuna_base::xml::Element>> = list_el
            .get_children()
            .iter()
            .filter(|c| c.get_name() == "rule")
            .cloned()
            .collect();
        if !rule_els.is_empty() {
            let manager = self.manage();
            let mut registry = kuna_base::marshal::IdRegistry::with_base_ids();
            crate::modelrules::register_ids(&mut registry);
            for rule_el in rule_els.iter() {
                let rule = {
                    let mut decoder = kuna_base::marshal::XmlDecode::new_with_root(
                        manager, &registry, rule_el, 0,
                    );
                    crate::modelrules::ModelRule::decode(&mut decoder, plist)?
                };
                plist.push_model_rule(rule);
            }
        }
        // (kuna) See `kuna_pointerslots` and `kuna_sharedslots`.
        match attr_str(list_el, "positional").as_deref() {
            None => {}
            Some("all") => plist.set_positional(),
            Some(other) => return Err(KunaError::lowlevel(format!("Unknown positional storage class: {other}"))),
        }
        // C++ tail: resourceStart / calcDelay / populateResolver.
        plist.finish_decode();
        // C++ fspec.cc:1507-1512: if pointermax > 0, append a trailing
        // ConvertToPointer rule (a SizeRestrictedFilter(pointermax+1,0) feeding a
        // ConvertToPointer action).  `pointermax` is the `<input>`/`<output>`
        // element attribute (default 0 => no rule).
        if let Some(pmax) = attr_str(list_el, "pointermax").and_then(|s| s.parse::<int4>().ok()) {
            if pmax > 0 {
                plist.push_pointermax_rule(pmax);
            }
        }
        Ok(())
    }

    /// Decode one `<pentry>` element into a [`ParamEntry`] (C++
    /// `ParamEntry::decode`).  Reads `minsize`/`maxsize`/`align`/`storage`/
    /// `metatype`/`extension` attributes and the `<register>`/`<addr>` storage.
    fn decode_pentry(
        &self,
        pentry: &Rc<kuna_base::xml::Element>,
        group: int4,
        normalstack: bool,
        grouped: bool,
        prev: &[crate::fspec::ParamEntry],
    ) -> KunaResult<crate::fspec::ParamEntry> {
        use crate::dtype::{string2typeclass, type_class};
        use crate::fspec::param_entry_flags;
        let mut size: int4 = -1;
        let mut minsize: int4 = -1;
        let mut alignment: int4 = 0;
        let mut type_ = type_class::TYPECLASS_GENERAL;
        let mut flags: uint4 = 0;
        if let Some(v) = attr_str(pentry, "minsize") {
            minsize = v.parse().map_err(|_| KunaError::lowlevel("bad <pentry> minsize"))?;
        }
        if let Some(v) = attr_str(pentry, "maxsize") {
            size = v.parse().map_err(|_| KunaError::lowlevel("bad <pentry> maxsize"))?;
        }
        // size="..." (old) and align="..." (new) both set alignment.
        if let Some(v) = attr_str(pentry, "size") {
            alignment = v.parse().map_err(|_| KunaError::lowlevel("bad <pentry> size"))?;
        }
        if let Some(v) = attr_str(pentry, "align") {
            alignment = v.parse().map_err(|_| KunaError::lowlevel("bad <pentry> align"))?;
        }
        if let Some(v) = attr_str(pentry, "storage").or_else(|| attr_str(pentry, "metatype")) {
            type_ = string2typeclass(&v)?;
        }
        if let Some(ext) = attr_str(pentry, "extension") {
            flags &= !(param_entry_flags::SMALLSIZE_ZEXT
                | param_entry_flags::SMALLSIZE_SEXT
                | param_entry_flags::SMALLSIZE_INTTYPE);
            match ext.as_str() {
                "sign" => flags |= param_entry_flags::SMALLSIZE_SEXT,
                "zero" => flags |= param_entry_flags::SMALLSIZE_ZEXT,
                "inttype" => flags |= param_entry_flags::SMALLSIZE_INTTYPE,
                "float" => flags |= param_entry_flags::SMALLSIZE_FLOATEXT,
                "none" => {}
                _ => return Err(KunaError::lowlevel("Bad <pentry> extension attribute")),
            }
        }
        if size == -1 || minsize == -1 {
            return Err(KunaError::lowlevel("ParamEntry not fully specified"));
        }
        // Storage address: <register name=".."/> or <addr space=".." offset=".."/>.
        let (space, mut addressbase, register) = self.decode_pentry_storage(pentry)?;
        let extension = crate::p4_calls::kuna_registerslots::decode(
            pentry, register, size, alignment, flags,
        )?;
        if let Some(extension) = &extension {
            addressbase = extension.input.offset;
        }
        flags |= crate::p4_calls::kuna_stackparamalign::decode(pentry, &space, alignment, size)?;
        let mut entry = crate::fspec::ParamEntry::seed(
            group, type_, space, addressbase, size, minsize, alignment, flags, normalstack,
            grouped, prev, self.manage(),
        )?;
        entry.register_extension = extension;
        Ok(entry)
    }

    /// Resolve storage, retaining the physical extent of a named register.
    fn decode_pentry_storage(
        &self,
        pentry: &Rc<kuna_base::xml::Element>,
    ) -> KunaResult<(Rc<kuna_base::space::AddrSpace>, uintb, Option<kuna_num::pcoderaw::VarnodeData>)> {
        for child in pentry.get_children().iter() {
            match child.get_name() {
                "register" => {
                    let nm = attr_str(child, "name")
                        .ok_or_else(|| KunaError::lowlevel("<register> has no name"))?;
                    let vd = self.translate.get_register_varnode(nm.as_bytes())?;
                    let space = vd
                        .space
                        .clone()
                        .ok_or_else(|| KunaError::lowlevel("register has no space"))?;
                    return Ok((space, vd.offset, Some(vd)));
                }
                "addr" => {
                    let spname = attr_str(child, "space")
                        .ok_or_else(|| KunaError::lowlevel("<addr> has no space"))?;
                    let space = self
                        .manage()
                        .get_space_by_name(&spname)
                        .ok_or_else(|| KunaError::lowlevel("<addr> unknown space"))?
                        .clone();
                    // C++ `VarnodeData::decodeFromAttributes` (pcoderaw.cc:33) reads the
                    // `space` attribute, then dispatches `space->decodeAttributes(...)`.
                    // For the join space that is `JoinSpace::decodeAttributes`
                    // (space.cc:539): the `<addr space="join" piece1=".." piece2=".."/>`
                    // pentry must be resolved by joining its register pieces, not read
                    // as a plain offset.  Without this dispatch the x86 struct-return
                    // (`<addr space="join" piece1="EDX" piece2="EAX"/>`) output pentry
                    // decodes to offset 0 and `decode_default_proto` fails -> empty model.
                    if space.get_type() == kuna_base::space::spacetype::IPTR_JOIN {
                        let off = self.decode_join_addr(child)?;
                        return Ok((space, off, None));
                    }
                    let off = attr_str(child, "offset")
                        .and_then(|s| parse_int(&s))
                        .unwrap_or(0);
                    return Ok((space, off, None));
                }
                _ => {}
            }
        }
        Err(KunaError::lowlevel("<pentry> has no <register>/<addr> storage"))
    }

    /// Resolve a `<addr space="join" piece1=".." piece2=".."/>` element to the
    /// unified offset within the join space (C++ `JoinSpace::decodeAttributes`,
    /// space.cc:539).
    ///
    /// "piece1" corresponds to the most significant piece.  Each piece is either
    /// a register name (no `:` — `getTrans()->getRegister(attrVal)`) or a
    /// `space:offset:size` triple.  An optional `logicalsize` attribute carries
    /// the unified size for a single-piece (float) join.  `find_add_join`
    /// (space.rs:3014) constructs the logical address; we return its unified
    /// offset (the `addr` arm has already resolved the join `AddrSpace`).
    ///
    /// This walks the XML element's attributes directly (the proto decode runs
    /// over `xml::Element`s, not a `Decoder`), reproducing the C++
    /// `getNextAttributeId` / `getIndexedAttributeId(ATTRIB_PIECE)` loop: the
    /// legacy `pieceN` attribute name maps to `ATTRIB_PIECE` index `N-1`.
    fn decode_join_addr(&self, addr_el: &Rc<kuna_base::xml::Element>) -> KunaResult<uintb> {
        use kuna_base::space::VarnodeStorage;
        let mut pieces: Vec<VarnodeStorage> = Vec::new();
        let mut logicalsize: u32 = 0;
        // C++ accumulates `sizesum` but never reads it (kept for line parity).
        let mut _sizesum: u32 = 0;
        let nattr = addr_el.get_num_attributes();
        for i in 0..nattr {
            let name = addr_el.get_attribute_name(i);
            if name == "logicalsize" {
                let raw = String::from_utf8_lossy(addr_el.get_attribute_value_at(i)).into_owned();
                logicalsize = parse_int(&raw)
                    .ok_or_else(|| KunaError::lowlevel("bad join logicalsize"))?
                    as u32; // cast: uintb -> uint4 member (C++ readUnsignedInteger)
                continue;
            }
            // The legacy indexed attribute is named "piece1", "piece2", ...; its
            // ATTRIB_PIECE index is (N-1).  Non-`piece*` attributes (e.g.
            // `space`) are skipped, matching the C++ `attribId < ATTRIB_PIECE`
            // / non-piece branches.
            let pos: i32 = match name.strip_prefix("piece") {
                Some(rest) => match rest.parse::<i32>() {
                    Ok(n) if n >= 1 => n - 1,
                    _ => continue,
                },
                None => continue,
            };
            // C++ `if (pos > MAX_PIECES) continue;` (JoinSpace::MAX_PIECES = 64,
            // space.hh:233; the constant is `pub(crate)` to kuna-base, so the
            // literal is repeated here against the same source).
            if pos > 64 {
                continue;
            }
            while pieces.len() <= pos as usize {
                // cast: int4 index -> usize, non-negative here (pos >= 0)
                pieces.push(VarnodeStorage::default());
            }
            let attr_val = String::from_utf8_lossy(addr_el.get_attribute_value_at(i)).into_owned();
            let vdat: VarnodeStorage = match attr_val.find(':') {
                None => {
                    // Register-name piece: C++ `getTrans()->getRegister(attrVal)`.
                    let vd = self.translate.get_register_varnode(attr_val.as_bytes())?;
                    VarnodeStorage { space: vd.space, offset: vd.offset, size: vd.size }
                }
                Some(offpos) => {
                    let rest = &attr_val[offpos + 1..];
                    let szrel = rest
                        .find(':')
                        .ok_or_else(|| KunaError::lowlevel("join address piece attribute is malformed"))?;
                    let szpos = offpos + 1 + szrel;
                    let spcname = &attr_val[..offpos];
                    let space = self.manage().get_space_by_name(spcname).cloned();
                    let offset = parse_int(&attr_val[offpos + 1..szpos]).unwrap_or(0);
                    let size64 = parse_int(&attr_val[szpos + 1..]).unwrap_or(0);
                    // C++ extraction into a uint4 saturates on overflow.
                    let size = if size64 > u64::from(u32::MAX) {
                        u32::MAX
                    } else {
                        size64 as u32 // cast: checked above (uintb -> uint4)
                    };
                    VarnodeStorage { space, offset, size }
                }
            };
            _sizesum = _sizesum.wrapping_add(vdat.size);
            pieces[pos as usize] = vdat; // cast: int4 index -> usize, non-negative here
        }
        let rec = self.manage().find_add_join(&pieces, logicalsize)?;
        // C++ returns `rec->getUnified().offset` (and fills `size`, which the
        // caller `ParamEntry` derives from maxsize, not this).
        Ok(rec.get_unified().offset)
    }

    /// Build the universal Action tree + the "decompile" root (C++
    /// `Architecture::buildAction` -> `allacts.universalAction(this)` +
    /// `resetDefaults()`, architecture.cc:590).  The stack space (if any) is
    /// taken from the engine so the stack-aware passes are scheduled.
    pub fn build_action(&mut self) {
        let stackspace = self.manage().get_stack_space().cloned();
        let stackspace_index = stackspace.as_ref().map(|s| s.get_index());
        let truncated = self.manage().get_default_data_space().is_some_and(|s| s.is_truncated());
        let mut rules = Vec::new();
        if self.archid.starts_with("Carmel:") {
            rules.push(crate::p3_dataflow::kuna_carmelstores::RULE);
            rules.push(crate::p3_dataflow::kuna_carmelzero::RULE);
            rules.push(crate::p3_dataflow::kuna_carmelagain::RULE);
            rules.push(crate::p3_dataflow::kuna_carmelbits::RULE);
            rules.push(crate::p3_dataflow::kuna_carmelgates::RULE);
            rules.push(crate::p3_dataflow::kuna_carmelcondition::RULE);
        }
        crate::universalaction::install_universal(
            &mut self.allacts,
            stackspace,
            stackspace_index,
            rules,
            truncated,
        );
        // C++ `Architecture::buildAction` runs `allacts.resetDefaults()`
        // (coreaction.cc `ActionDatabase::resetDefaults` -> `setCurrent(...)`),
        // which leaves the "decompile" root as the current action *before* any
        // function is decompiled.  The merged tree previously deferred the
        // `setCurrent` to the decompile drive, leaving `getCurrentName()` empty
        // at rest; that broke the `phase status`/`pipeline list (current)`
        // readers (kuna_console).  Set it here so the at-rest current name is
        // "decompile", matching upstream `resetDefaults`.
        let _ = self.allacts.set_current("decompile");
    }

    /// Register the p-code OpBehavior table (C++ `Architecture::buildInstructions`,
    /// architecture.cc:614 — `TypeOp::registerInstructions(inst,types,translate)`).
    ///
    /// Populates `glb->inst` from the ported `typeop::register_instructions`
    /// (the real `TypeOp::registerInstructions` table, indexed by op-code, with
    /// each op's property-flag word + name).  The flow/print classifiers read
    /// this through [`resolve_typeop`](Architecture::resolve_typeop).
    pub fn build_instructions(&mut self) {
        self.inst = crate::typeop::register_instructions();
        // Build the OpBehavior emulation table alongside the TypeOp metadata
        // (C++ `TypeOp::registerInstructions` attaches an `OpBehavior` to each
        // `TypeOp`; the Rust port keeps them as parallel tables).  The float
        // behaviors need a `FloatFormatProvider`; supply one that owns a clone of
        // the engine's float formats so the table is self-contained (the C++
        // passes the long-lived `Translate *`).
        let provider: Rc<dyn kuna_num::opbehavior::FloatFormatProvider> =
            Rc::new(OwnedFloatFormats::from_translate(self.translate.as_ref()));
        let mut behaviors: Vec<Option<Rc<dyn kuna_num::opbehavior::OpBehavior>>> = Vec::new();
        kuna_num::opbehavior::register_instructions(&mut behaviors, &provider);
        self.opbehaviors = behaviors;
    }

    /// Resolve an op-code to its `TypeOp` property triple (C++ `glb->inst[opc]`).
    ///
    /// Reads the populated `inst` table; falls back to the canonical
    /// [`typeop::type_op_for`](crate::typeop::type_op_for) when the table is
    /// empty (the architecture was constructed but `build_instructions` has not
    /// run yet) so the flow engine always gets the right property flags.
    pub fn resolve_typeop(&self, opc: kuna_num::opcodes::OpCode) -> crate::context::TypeOp {
        match self.inst.get(opc as usize).and_then(|o| o.as_ref()) {
            Some(info) => info.to_type_op(),
            None => crate::typeop::type_op_for(opc),
        }
    }

    /// Resolve an op-code to its emulation [`OpBehavior`](kuna_num::opbehavior::OpBehavior)
    /// (C++ `op->getOpcode()->getBehavior()` — the behavior `glb->inst[opc]`
    /// carries).  Used by `EmulateFunction::set_current_op` for jump-table
    /// emulation.  Returns `None` for an opcode with no behavior installed.
    pub fn op_behavior(
        &self,
        opc: kuna_num::opcodes::OpCode,
    ) -> Option<Rc<dyn kuna_num::opbehavior::OpBehavior>> {
        self.opbehaviors.get(opc as usize).and_then(|o| o.clone())
    }

    /// Drive the post-engine init pipeline against an already-bootstrapped
    /// engine (the `Sleigh` decoded a `.sla` and the loader/context were set —
    /// the work the XML frontend `restoreFromSpec`/`buildTranslator` did).  This
    /// is the tail of C++ `Architecture::init` (architecture.cc:1395) from
    /// `buildTypegrp` onward, with the spec-file/translator build already done
    /// by the caller:
    ///
    /// ```text
    /// buildContext      (engine owns it — context_allow_set is the surface)
    /// buildTypegrp      -> build_typegrp
    /// buildDatabase     (done in `new`)
    /// buildCoreTypes    -> build_core_types
    /// parseCompilerConfig tail -> build_default_proto + finish_typegrp
    /// buildAction       -> build_action
    /// print->initializeFromArchitecture
    /// buildInstructions -> build_instructions
    /// ```
    ///
    /// The full XML spec decode (`parseProcessorConfig`/`parseCompilerConfig`
    /// reading the pspec/cspec tags) is the W6 cspec item; this wires the
    /// subsystem *construction* + ordering so a decoded engine becomes a
    /// decompilation-ready `Architecture`.
    pub fn init_post_engine(&mut self) -> KunaResult<()> {
        // C++ `Architecture::restoreFromSpec` (architecture.cc:636-640), right
        // after `copySpaces(newtrans)`: insert the analysis-only fspec/iop/join
        // spaces into the **single** engine manager (LOSS-132).  The engine's
        // `.sla` decode populated const/register/INTMEM/unique/ram; the C++
        // appends fspec, iop, join in that order onto the *same* manager, each
        // at `numSpaces()`.  In the Rust port the engine owns that one manager
        // (shared as `glb`), so we insert through it here.
        self.insert_ir_call_spaces()?;
        // C++ `Architecture::restoreFromSpec` calls `parseProcessorConfig`
        // (architecture.cc:645) before the type/action build.  Apply the pspec
        // `<context_data>` paints now so the engine's context database steers
        // disassembly correctly (e.g. x86-64 lifts as 64-bit, not 16-bit) —
        // the context must be in place before any instruction is decoded.
        self.parse_processor_config()?;
        // C++ `Architecture::restoreFromSpec` (architecture.cc:645) calls
        // `newtrans->setDefaultFloatFormats()` immediately after
        // `parseProcessorConfig` and before `parseCompilerConfig`: if the spec
        // registered no explicit `<float_format>` it installs the IEEE-754 4- and
        // 8-byte defaults so `getFloatFormat(4)`/`getFloatFormat(8)` resolve.
        // Without this the `PrintC::push_float` path (a `float8` constant literal)
        // has no FloatFormat and renders `FLOAT_UNKNOWN` instead of `1.123…`.
        self.translate.translate_base_mut().set_default_float_formats();
        // C++ `Architecture::restoreFromSpec` runs `parseCompilerConfig`
        // (architecture.cc:647) after `parseProcessorConfig`; the cspec
        // `<stackpointer>` element (parseCompilerConfig -> ELEM_STACKPOINTER ->
        // `decodeStackPointer`, architecture.cc:1260) creates the formal stack
        // `SpacebaseSpace`.  It must run before `finish_typegrp` (which reads
        // `get_stack_space()` for the stack-pointer size) and before
        // `build_default_proto` (the rest of the cspec decode).  Without it the
        // engine has no IPTR_SPACEBASE space, `s0x…` stack addresses fail to
        // parse, and `Funcdata.localmap` stays `None`.
        self.decode_stack_pointer()?;
        // C++ `parseCompilerConfig` dispatches the cspec `<funcptr>` element
        // (ELEM_FUNCPTR -> `decodeFuncPtrAlign`, architecture.cc:1048) to record
        // how many low bits of a function pointer are alignment-encoding (the ARM
        // Thumb LSB).  Decode it here alongside the other cspec children so the
        // GH-8471 `RulePtrsubUndo` thumb-funcptr guard can read `funcptr_align`.
        self.decode_funcptr_align()?;
        self.build_typegrp();
        // C++ `TypeFactory::TypeFactory` runs `setupSizes()` (the alignment map
        // + the core sizes) in the constructor, *before* `buildCoreTypes` calls
        // `setCoreType` (which queries the alignment map via `getAlignment`).
        // Mirror that ordering here: finish the size/alignment setup first.
        self.finish_typegrp();
        self.build_core_types()?;
        // C++ parseCompilerConfig dispatches each cspec child; the <callfixup>
        // elements register their injections into pcodeinjectlib.  Run this BEFORE
        // build_default_proto, which `take()`s the cspec XML.
        self.decode_call_fixups()?;
        // (kuna) The kuna-owned compiler-helper fixups, registered right after the
        // cspec's own so `init_userops_and_fixups`'s `parse_inject_all` compiles
        // them together.  Keeps the vendored spec tree byte-identical to upstream.
        self.decode_kuna_call_fixups()?;
        // C++ restoreFromSpec: userops.initialize(this) (architecture.cc:641) +
        // the `<callotherfixup>` dispatch inside parseCompilerConfig
        // (architecture.cc:1294).  Run after the call-fixups are registered so
        // the whole inject library (callfixup + callotherfixup) is compiled
        // together by parseInject — the MIPS `setISAMode` fixup that makes the
        // dead ISA-mode-switch CALLOTHER injectable.
        crate::kuna_callmechanisms::register(
            self.cspec_xml.as_deref().map(std::str::from_utf8).transpose()
                .map_err(|_| KunaError::lowlevel("Compiler specification is not UTF-8"))?,
            self.translate.manager_rc().as_ref(),
            &mut self.pcodeinjectlib,
        )?;
        self.init_userops_and_fixups()?;
        // (kuna) Eagerly register the string-copy builtins (C++ lazy
        // `userops.registerBuiltin` is called from
        // `ArraySequence::buildStringCopy` / `Funcdata::getInternalString` during
        // the `RuleStringStore`/`RuleStringCopy` transform).  Those transforms run
        // through the per-function ArchContext (`glb`), which carries no mutable
        // `userops` handle; the printer, however, reads back the builtin
        // name/display/typed-params on *this* real architecture (`opCallother` ->
        // `userops.getOp`).  The builtin set + their typed signatures are fixed,
        // so registering them once here (after the type factory is built) is
        // equivalent to the lazy C++ registration and keeps the printer self-
        // contained.  Idempotent (`register_builtin` is a no-op on a present id).
        self.register_string_builtins()?;
        // C++ `parseCompilerConfig` dispatches the cspec `<global>` element
        // (ELEM_GLOBAL, architecture.cc:1276-1277) into a deferred `globalRanges`
        // vector, then applies it via `addToGlobalScope` (architecture.cc:1336-1337)
        // AFTER `<stackpointer>`/`<spacebase>` are parsed (so all spaces exist).
        // Seed the global scope's rangetree here, after `decode_stack_pointer`
        // created the stack `SpacebaseSpace`, so an empty `<range space="ram"/>`
        // widens to the whole ram space and global RAM Varnodes pick up
        // `mapped|addrtied|persist`.  Must run before `adjust_caches` (which only
        // resizes per-scope maptables, not the rangetree) — ordering matches C++.
        self.decode_global()?;
        // (kuna `goreg`) With the golang cspec active, make the goroutine
        // register a named, typed global (`g: runtime.g *`) — the same
        // global-scope mechanism as a cspec `<global><register/>`, applied
        // kuna-side so the vendored spec stays pristine.
        self.kuna_install_goreg()?;
        if self.archid.starts_with("Carmel:") {
            crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::install(self)?;
        }
        self.build_default_proto();
        self.kuna_go_stack_default()?;
        // Share `defaultfp` + the engine address-space manager into the type
        // factory so the C-declaration grammar's nested function-pointer
        // `buildType` path (`FunctionModifier::modType` -> `getTypeCode(
        // PrototypePieces)` -> `TypeCode::setPrototype`) can run.  The C++
        // `TypeFactory` reaches both through its `Architecture *glb`; the kuna
        // factory is standalone, so the link is established once here, right
        // after `defaultfp` is finalized.
        self.types.set_proto_context(self.translate.manager_rc());
        self.share_proto_models();
        self.build_action();
        self.print.initialize_from_architecture();
        // C++ `symboltab->adjustCaches()` (architecture.cc, end of restoreFromSpec)
        // resizes every scope's per-space `maptable` to `numSpaces()` after the
        // spec decode created new spaces.  The global scope was attached with the
        // engine's space count *before* `insert_ir_call_spaces` (fspec/iop/join)
        // and `decode_stack_pointer` (the stack `SpacebaseSpace`) appended their
        // spaces — so the maptable must now grow, or a `map addr s0x…` into the
        // higher-indexed stack space indexes past its end.
        let num_spaces = self.manage().num_spaces();
        self.symboltab.adjust_caches(num_spaces);
        // C++ `Architecture::buildSymbols(store)` (architecture.cc:1408), right
        // after `adjustCaches` and before `postSpecFile`/`buildInstructions`:
        // apply the pspec `<default_symbols>` (e.g. the 8051 SFR names `P0`@SFR:80,
        // `P1`@SFR:90) as named global symbols.  Without this an SFR write renders
        // `dat_80 = 1` instead of `P0 = 1`.
        self.build_symbols()?;
        self.build_instructions();
        // C++ `min_funcsymbol_size = translate->getAlignment()` when <= 8
        // (restoreFromSpec, architecture.cc:646).
        let align = self.translate.get_alignment();
        if align <= 8 {
            self.min_funcsymbol_size = align;
        }
        // C++ `Architecture::postSpecFile()` (architecture.cc:620-624), called once
        // the whole spec is restored: `cacheAddrSpaceProperties()`.  Run last, after
        // `decode_global` pushed the cspec `<global>` spaces and every analysis
        // space (fspec/iop/join/stack) exists, so the sort/dedup/filter sees the
        // final space set and the default data space (`ram`) leads `inferPtrSpaces`.
        self.cache_addr_space_properties();
        // C++ `initializeSegments` (end of parseCompilerConfig); run last, once the
        // inject library is compiled and the op behaviors exist for the snippets.
        self.initialize_segments()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// ArchOptionContext — wire the `option NAME VALUE` command (the most-used
// datatest command) into the real Architecture / printer / type factory.
// (w9x-arch-engine-glue, item #2)
//
// Each method is the `glb->…` body the matching `ArchOption::apply`
// (options.cc) reaches; the `// STUB(...)` markers in the options.rs trait doc
// are now wired to the real subsystems this `Architecture` owns.
// ---------------------------------------------------------------------------

impl ArchOptionContext for Architecture {
    // --- plain config fields ----------------------------------------------
    fn set_readonly_propagate(&mut self, val: bool) {
        self.readonlypropagate = val;
    }
    fn set_infer_pointers(&mut self, val: bool) {
        self.infer_pointers = val;
    }
    fn set_analyze_for_loops(&mut self, val: bool) {
        self.analyze_for_loops = val;
    }
    fn set_max_jumptable_size(&mut self, val: uint4) {
        self.max_jumptable_size = val;
    }
    fn set_max_instructions(&mut self, val: int4) {
        self.max_instructions = val as uint4;
    }
    fn alias_block_level(&self) -> int4 {
        self.alias_block_level
    }
    fn set_alias_block_level(&mut self, val: int4) {
        self.alias_block_level = val;
    }

    // --- flow option flags -------------------------------------------------
    fn flow_options(&self) -> uint4 {
        self.flowoptions
    }
    fn set_flow_options(&mut self, val: uint4) {
        if self.flowoptions != val {
            self.kuna_callwide.clear();
        }
        self.flowoptions = val;
    }

    // --- split-datatype config --------------------------------------------
    fn split_datatype_config(&self) -> uint4 {
        self.split_datatype_config
    }
    fn set_split_datatype_config(&mut self, val: uint4) {
        self.split_datatype_config = val;
    }

    // --- nan-ignore config -------------------------------------------------
    fn nan_ignore_all(&self) -> bool {
        self.nan_ignore_all
    }
    fn set_nan_ignore_all(&mut self, val: bool) {
        self.nan_ignore_all = val;
    }
    fn nan_ignore_compare(&self) -> bool {
        self.nan_ignore_compare
    }
    fn set_nan_ignore_compare(&mut self, val: bool) {
        self.nan_ignore_compare = val;
    }

    // --- prototype models (C++ defaultfp / evalfp_current) -----------------
    fn set_default_extra_pop(&mut self, expop: int4) {
        self.kuna_callwide.clear();
        // C++ `glb->defaultfp->setExtraPop(expop)` (+ eval-model spreads).
        // The registry holds the model behind `Rc`; mutate the shared model
        // (and keep the registry entry pointing at the same data via the same
        // `Rc`).  Both `defaultfp` and the registry entry are the one `Rc`.
        if let Some(fp) = self.defaultfp.as_mut() {
            Rc::make_mut(fp).set_extra_pop(expop);
            // Re-publish the (now-distinct) Rc into the registry so getModel
            // and defaultfp stay the same object (C++ shared-pointer identity).
            let name = fp.get_name().to_string();
            self.proto_models.insert(name, Rc::clone(fp));
            self.share_proto_models();
        }
    }
    fn set_function_extra_pop(&mut self, name: &str, expop: int4) -> KunaResult<()> {
        // C++ `OptionExtraPop::apply`: queryFunction(name), then
        // `getFuncProto().setExtraPop(expop)`; parked on the symbol like inline.
        let sid = self.query_global_function(name)?;
        self.kuna_callwide.clear();
        self.symboltab.set_function_extra_pop(sid, expop);
        Ok(())
    }
    fn set_default_model(&mut self, name: &str) -> KunaResult<()> {
        // C++ `glb->setDefaultModel(getModel(p1))`.
        match self.proto_models.get(name).cloned() {
            Some(model) => {
                self.set_default_model_rc(model);
                self.share_proto_models();
                Ok(())
            }
            None => Err(KunaError::lowlevel(format!("Unknown prototype model :{name}"))),
        }
    }
    fn set_eval_current_model(&mut self, name: &str) -> KunaResult<()> {
        // C++ `glb->evalfp_current = getModel(p1)`.
        match self.proto_models.get(name).cloned() {
            Some(model) => {
                if !self.evalfp_current.as_ref().is_some_and(|old| Rc::ptr_eq(old, &model)) {
                    self.kuna_callwide.clear();
                }
                self.evalfp_current = Some(model);
                Ok(())
            }
            None => Err(KunaError::parse(format!("Unknown prototype model: {name}"))),
        }
    }

    // --- per-function properties (C++ OptionInline / OptionNoReturn) -------
    fn set_function_inline(&mut self, name: &str, val: bool) -> KunaResult<()> {
        // C++ `OptionInline::apply`: query the global function, then set its proto inline flag.
        // The FunctionSymbol's lazily-built Funcdata/FuncProto is W5; the inline flag
        // is parked on the symbol (read back by FlowInfo::queryCall at flow time).
        let sid = self.query_global_function(name)?;
        self.kuna_callwide.clear();
        self.symboltab.set_function_inline(sid, val);
        Ok(())
    }
    fn set_function_no_return(&mut self, name: &str, val: bool) -> KunaResult<()> {
        // C++ `OptionNoReturn::apply`: same shape as OptionInline, but setNoReturn.
        let sid = self.query_global_function(name)?;
        self.kuna_callwide.clear();
        self.symboltab.set_function_no_return(sid, val);
        Ok(())
    }

    // --- printer (wired to the owned PrintC) -------------------------------
    fn print_is_c_language(&self) -> bool {
        self.print.get_name() == "c-language"
    }
    fn print_lang_known(&self) -> bool {
        crate::kuna_lang::OutLang::from_print_name(self.print.get_name()).is_some()
    }
    fn set_null_printing(&mut self, val: bool) {
        self.print.set_null_printing(val);
    }
    fn set_inplace_ops(&mut self, val: bool) {
        self.print.set_inplace_ops(val);
    }
    fn set_convention_printing(&mut self, val: bool) {
        self.print.set_convention_printing(val);
    }
    fn set_no_cast_printing(&mut self, val: bool) {
        self.print.set_no_cast_printing(val);
    }
    fn set_hide_implied_exts(&mut self, val: bool) {
        self.print.set_hide_implied_exts(val);
    }
    fn set_max_line_size(&mut self, val: int4) -> KunaResult<()> {
        self.print.set_max_line_size(val)
    }
    fn set_indent_increment(&mut self, val: int4) {
        self.print.set_indent_increment(val);
    }
    fn set_line_comment_indent(&mut self, val: int4) -> KunaResult<()> {
        self.print.set_line_comment_indent(val)
    }
    fn set_comment_style(&mut self, style: &str) {
        self.print.set_comment_style(style);
    }
    fn header_comment_flags(&self) -> uint4 {
        self.print.header_comment_flags()
    }
    fn set_header_comment_flags(&mut self, flags: uint4) {
        self.print.set_header_comment_flags(flags);
    }
    fn instruction_comment_flags(&self) -> uint4 {
        self.print.instruction_comment_flags()
    }
    fn set_instruction_comment_flags(&mut self, flags: uint4) {
        self.print.set_instruction_comment_flags(flags);
    }
    fn set_integer_format(&mut self, fmt: &str) {
        let _ = self.print.set_integer_format(fmt);
    }
    fn set_namespace_strategy(&mut self, strategy: NamespaceStrategy) {
        self.print.set_namespace_strategy(strategy);
    }
    fn set_brace_format(&mut self, category: BraceCategory, style: crate::options::BraceStyle) {
        self.print.set_brace_format(category, style);
    }
    fn set_print_language(&mut self, language: &str) {
        // C++ `glb->setPrintLanguage(p1)` swaps the active PrintLanguage; the
        // single owned printer records the requested name (the only datatest
        // language is "c-language").
        self.print.set_name(language);
    }

    // --- action database ---------------------------------------------------
    fn set_action_warning(&mut self, val: bool, name: &str) -> bool {
        // C++ `glb->allacts.getCurrent()->setWarning(val,p1)`.
        match self.allacts.get_current_mut() {
            Some(act) => act.set_warning(val, name),
            None => false,
        }
    }
    fn clone_action_group(&mut self, from: &str, to: &str) {
        // C++ `glb->allacts.cloneGroup(p1,p2); setCurrent(p2)`.
        if self.allacts.clone_group(from, to.to_string()).is_ok() {
            let _ = self.allacts.set_current(to);
        }
    }
    fn set_current_action(&mut self, name: &str) {
        let _ = self.allacts.set_current(name);
    }
    fn current_action_name(&self) -> String {
        self.allacts.get_current_name().to_string()
    }
    fn toggle_action(&mut self, _group: &str, _sub: &str, _val: bool) {
        // C++ `glb->allacts.toggleAction(grp,sub,val)`.
        // STUB(W5): `ActionDatabase::toggleAction` (action.cc:1036) is not yet
        // ported onto the Rust `ActionDatabase`; the plain `option NAME VALUE`
        // path (the most-used datatest command) does not reach it — only the
        // `setaction GROUP SUB on/off` form does.  Recorded as a loss.
    }
    fn enable_rule(&mut self, path: &str) -> bool {
        match self.allacts.get_current_mut() {
            Some(act) => act.enable_rule(path),
            None => false,
        }
    }
    fn disable_rule(&mut self, path: &str) -> bool {
        match self.allacts.get_current_mut() {
            Some(act) => act.disable_rule(path),
            None => false,
        }
    }
    fn has_current_action(&self) -> bool {
        self.allacts.get_current().is_some()
    }

    // --- translator (engine-owned context) ---------------------------------
    fn allow_context_set(&mut self, val: bool) {
        // C++ `glb->translate->allowContextSet(val)`.
        self.translate.allow_context_set(val);
    }
}

// ---------------------------------------------------------------------------
// InjectArchitecture / UseropArchitecture (the `Architecture *glb` slice the
// userop decode + inject-library decode reach — userop.cc:86-99 / 368-637).
// Wires `userops.initialize` + `<callotherfixup>` decode at boot.
// ---------------------------------------------------------------------------

impl crate::pcodeinject::InjectArchitecture for Architecture {
    fn get_default_code_space(&self) -> Rc<AddrSpace> {
        // C++ `glb->getDefaultCodeSpace()`.
        Rc::clone(self.manage().get_default_code_space().expect("no default code space"))
    }
    fn get_unique_space(&self) -> Rc<AddrSpace> {
        // C++ `glb->getUniqueSpace()`.
        Rc::clone(self.manage().get_unique_space().expect("no unique space"))
    }
}

impl crate::userop::UseropArchitecture for Architecture {
    fn get_user_op_names(&self) -> Vec<Vec<u8>> {
        // C++ `glb->translate->getUserOpNames(res)`.  The Sleigh translate hands
        // back display strings; convert to the byte-string form the manager keys.
        let mut res: Vec<String> = Vec::new();
        self.translate.get_user_op_names(&mut res);
        res.into_iter().map(String::into_bytes).collect()
    }

    fn decode_inject(
        &mut self,
        src: &[u8],
        suffix: &[u8],
        tp: int4,
        decoder: &mut dyn kuna_base::marshal::Decoder,
    ) -> KunaResult<int4> {
        // C++ `glb->pcodeinjectlib->decodeInject(src,suffix,tp,decoder)`.
        self.pcodeinjectlib.decode_inject(src, suffix, tp, decoder)
    }

    fn get_call_other_target(&self, injectid: int4) -> Vec<u8> {
        // C++ `glb->pcodeinjectlib->getCallOtherTarget(injectid)`.
        self.pcodeinjectlib.base.get_call_other_target(injectid)
    }

    fn payload_io_sizes(&self, injectid: int4) -> KunaResult<(int4, int4, int4, int4)> {
        // C++ `SegmentOp::decode` reads payload->sizeOutput/sizeInput plus the
        // first two input sizes after the `<pcode>` child is parsed.
        let core = self.pcodeinjectlib.get_payload(injectid).core();
        let size_output = core.size_output();
        let size_input = core.size_input();
        // get_size() is a uint4 (the InjectParameter size); narrow to int4 the
        // same way the C++ reads `getInput(k).getSize()` into an int4.
        let in0 = if size_input > 0 { core.get_input(0).get_size() as int4 } else { 0 };
        let in1 = if size_input > 1 { core.get_input(1).get_size() as int4 } else { 0 };
        Ok((size_output, size_input, in0, in1))
    }
}

/// A self-contained [`FloatFormatProvider`](kuna_num::opbehavior::FloatFormatProvider)
/// owning a clone of the engine's float formats.
///
/// The C++ `TypeOp::registerInstructions` passes the long-lived `Translate *`;
/// the Rust float behaviors store an `Rc<dyn FloatFormatProvider>` (kuna-num
/// opbehavior module docs).  The behavior table outlives any single borrow of
/// `translate`, so this provider clones the formats by value and serves
/// references to its own copies (the formats are immutable engine config).
struct OwnedFloatFormats {
    formats: Vec<kuna_num::float::FloatFormat>,
}

impl OwnedFloatFormats {
    /// Clone the engine's float formats for the standard p-code encoding sizes
    /// (the C++ candidates: 2/4/8/10/16-byte IEEE formats; the engine returns
    /// only those it actually defines).
    fn from_translate(translate: &dyn EngineTranslate) -> Self {
        let mut formats = Vec::new();
        for size in [2, 4, 8, 10, 16] {
            if let Some(fmt) = translate.get_float_format(size) {
                formats.push(fmt.clone());
            }
        }
        OwnedFloatFormats { formats }
    }
}

impl kuna_num::opbehavior::FloatFormatProvider for OwnedFloatFormats {
    fn get_float_format(&self, size: i32) -> Option<&kuna_num::float::FloatFormat> {
        self.formats.iter().find(|f| f.get_size() == size)
    }
}

/// (kuna) Adapter implementing [`UseropTypeArchitecture`] over the architecture's
/// populated [`TypeFactoryImpl`], used by [`Architecture::register_string_builtins`]
/// to build the typed builtin signatures without aliasing the `&mut userops`
/// borrow.  Maps the trait's `glb->types->...` / `glb->getDefaultDataSpace()`
/// reads onto the factory + the data-space word size captured at construction.
struct BuiltinTypeArch {
    types: Rc<TypeFactoryImpl>,
    data_word_size: int4,
}

impl crate::userop::UseropTypeArchitecture for BuiltinTypeArch {
    fn get_size_of_pointer(&self) -> int4 {
        self.types.get_size_of_pointer()
    }
    fn get_default_data_space_word_size(&self) -> int4 {
        self.data_word_size
    }
    fn get_type_void(&self) -> Rc<crate::dtype::Datatype> {
        self.types.get_type_void().expect("builtin: getTypeVoid")
    }
    fn get_type_pointer(
        &self,
        ptr_size: int4,
        base: Rc<crate::dtype::Datatype>,
        word_size: int4,
    ) -> Rc<crate::dtype::Datatype> {
        self.types
            .get_type_pointer(ptr_size, base, word_size as uint4)
            .expect("builtin: getTypePointer")
    }
    fn get_base_int(&self, size: int4) -> Rc<crate::dtype::Datatype> {
        self.types.get_base(size, type_metatype::TYPE_INT).expect("builtin: getBase(INT)")
    }
    fn get_type_char(&self) -> Rc<crate::dtype::Datatype> {
        self.types
            .get_type_char(self.types.get_size_of_char())
            .expect("builtin: getTypeChar")
    }
    fn get_type_wchar(&self) -> Rc<crate::dtype::Datatype> {
        self.types
            .get_type_char(self.types.get_size_of_wchar())
            .expect("builtin: getTypeChar(wchar)")
    }
}

#[cfg(test)]
mod tests;
